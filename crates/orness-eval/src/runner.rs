use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use orness_agent::{
    AgentEngine, AgentEvent, AgentMode, AgentRunConfig, RecoveryKind, RepairConfig, RepairEvent,
    ReviewScope, parse_structured_plan, parse_structured_review,
};
use orness_core::{
    AgentConfig, ContextBudget, GenerationParams, InferenceProvider, ModelProfile, OrnessError,
    PermissionMode, Result, TerminalConfig, truncate_utf8_bytes,
};
use orness_security::{
    ApprovalDecision, ApprovalHandler, ApprovalRequest, PermissionPolicy, SecretRedactor,
    WorkspacePolicy, redact_secrets,
};
use orness_terminal::{CommandRequest, TerminalRunner};
use orness_tools::{ToolContext, ToolLimits, ToolRegistry, UndoHistory};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::debug;

use crate::language::{EvalLanguage, ToolchainMatrix, probe_toolchains};
use crate::raw::{RawRunRequest, run_raw_single_shot};
use crate::report::{
    EvalMetadata, EvalMode, EvalReport, RunVariant, TaskOutcomeStatus, TaskRunReport,
};
use crate::task::{EvalCategory, EvalTask, EvalVerification, PlanReviewKind, filter_tasks};

const SUITE_VERSION: &str = "phase7-v1";

/// Reproducible configuration for running an evaluation suite.
#[derive(Debug, Clone)]
pub struct EvalConfig {
    pub mode: EvalMode,
    pub profile: ModelProfile,
    pub backend_model: String,
    pub budget: ContextBudget,
    pub generation_overrides: GenerationParams,
    pub agent_config: AgentConfig,
    pub terminal_config: TerminalConfig,
    pub languages: Vec<EvalLanguage>,
    pub task_ids: Vec<String>,
    pub categories: Vec<EvalCategory>,
    pub task_timeout_secs: u64,
    pub use_repair_for_repair_tasks: bool,
}

/// Non-interactive approval handler used strictly inside isolated temporary evaluation workspaces.
///
/// Permits non-destructive workspace edits and verification commands inside the ephemeral `TempDir`,
/// while unconditionally denying destructive actions.
#[derive(Debug, Default)]
pub struct EvalApprovalHandler;

#[async_trait]
impl ApprovalHandler for EvalApprovalHandler {
    async fn request_approval(
        &self,
        request: &ApprovalRequest,
        cancel: CancellationToken,
    ) -> Result<ApprovalDecision> {
        if cancel.is_cancelled() {
            return Err(OrnessError::Cancelled);
        }
        if request.destructive {
            return Ok(ApprovalDecision::Deny);
        }
        Ok(ApprovalDecision::AllowOnce)
    }
}

/// Optional progress notification emitted while an evaluation suite executes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalProgressEvent {
    pub task_id: String,
    pub language: EvalLanguage,
    pub variant: RunVariant,
    pub status: TaskOutcomeStatus,
    pub wall_clock_ms: u64,
    pub total_tokens: u64,
}

/// Orchestrates isolated multi-language evaluations comparing Raw vs ORNESS-wrapped runs.
pub struct EvalRunner {
    provider: Arc<dyn InferenceProvider>,
    tasks: Vec<EvalTask>,
    toolchains_override: Option<ToolchainMatrix>,
}

impl fmt::Debug for EvalRunner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EvalRunner")
            .field("provider_id", &self.provider.id())
            .field("task_count", &self.tasks.len())
            .field(
                "has_toolchain_override",
                &self.toolchains_override.is_some(),
            )
            .finish()
    }
}

impl EvalRunner {
    /// Creates a new runner with the provided inference backend and task suite.
    pub fn new(provider: Arc<dyn InferenceProvider>, tasks: Vec<EvalTask>) -> Self {
        Self {
            provider,
            tasks,
            toolchains_override: None,
        }
    }

    /// Injects a deterministic [`ToolchainMatrix`] (primarily for offline unit tests covering
    /// missing-toolchain skip behavior).
    pub fn with_toolchain_matrix(mut self, matrix: ToolchainMatrix) -> Self {
        self.toolchains_override = Some(matrix);
        self
    }

    /// Executes all matching tasks under the configured [`EvalMode`] and returns a redacted report.
    pub async fn run(
        &self,
        config: &EvalConfig,
        cancel: CancellationToken,
        progress: Option<mpsc::UnboundedSender<EvalProgressEvent>>,
    ) -> Result<EvalReport> {
        config.budget.validate()?;
        config.agent_config.validate()?;
        config.terminal_config.validate()?;

        let toolchains = match &self.toolchains_override {
            Some(m) => m.clone(),
            None => probe_toolchains(cancel.child_token()).await,
        };

        let selected = filter_tasks(
            self.tasks.clone(),
            &config.languages,
            &config.task_ids,
            &config.categories,
        );
        if selected.is_empty() {
            return Err(OrnessError::InvalidArgument(
                "no benchmark tasks matched the provided filters".to_string(),
            ));
        }

        let variants: Vec<RunVariant> = match config.mode {
            EvalMode::Raw => vec![RunVariant::Raw],
            EvalMode::Orness => vec![RunVariant::Orness],
            EvalMode::Compare => vec![RunVariant::Raw, RunVariant::Orness],
        };

        let mut runs = Vec::with_capacity(selected.len() * variants.len());

        for task in &selected {
            for &variant in &variants {
                if cancel.is_cancelled() {
                    return Err(OrnessError::Cancelled);
                }
                let report = self
                    .execute_single(task, variant, config, &toolchains, cancel.child_token())
                    .await?;
                if let Some(tx) = &progress {
                    let _ = tx.send(EvalProgressEvent {
                        task_id: report.task_id.clone(),
                        language: report.language,
                        variant: report.variant,
                        status: report.status,
                        wall_clock_ms: report.wall_clock_ms,
                        total_tokens: report.total_tokens,
                    });
                }
                runs.push(report);
            }
        }

        let eff_temp = config
            .generation_overrides
            .temperature
            .or(config.profile.default_params.temperature);
        let eff_seed = config
            .generation_overrides
            .seed
            .or(config.profile.default_params.seed);

        let metadata = EvalMetadata {
            suite_version: SUITE_VERSION.to_string(),
            mode: config.mode,
            provider_id: self.provider.id().to_string(),
            provider_endpoint: redact_secrets(self.provider.endpoint()),
            is_simulated: self.provider.id().eq_ignore_ascii_case("mock"),
            profile_id: config.profile.id.clone(),
            backend_model: config.backend_model.clone(),
            context_window: config.budget.context_window,
            temperature: eff_temp,
            seed: eff_seed,
            task_timeout_secs: config.task_timeout_secs,
            max_iterations: config.agent_config.max_iterations,
            max_repair_attempts: config.agent_config.max_repair_attempts,
        };

        Ok(EvalReport::build(metadata, toolchains, runs))
    }

    async fn execute_single(
        &self,
        task: &EvalTask,
        variant: RunVariant,
        config: &EvalConfig,
        toolchains: &ToolchainMatrix,
        cancel: CancellationToken,
    ) -> Result<TaskRunReport> {
        if task.requires_language_toolchain() && !toolchains.is_available(task.language) {
            let reason = toolchains
                .unavailable_reason(task.language)
                .unwrap_or_else(|| format!("{} toolchain unavailable", task.language));
            return Ok(TaskRunReport {
                task_id: task.id.clone(),
                language: task.language,
                category: task.category,
                variant,
                status: TaskOutcomeStatus::SkippedToolchainUnavailable,
                iterations: 0,
                tool_calls_total: 0,
                tool_calls_succeeded: 0,
                tool_calls_failed: 0,
                malformed_tool_calls: 0,
                recoveries_triggered: 0,
                context_compactions: 0,
                context_trims: 0,
                prompt_tokens: 0,
                completion_tokens: 0,
                total_tokens: 0,
                wall_clock_ms: 0,
                verification_summary: reason,
                error_message: None,
            });
        }

        let temp_dir = tempfile::tempdir().map_err(|source| OrnessError::Io {
            path: std::path::PathBuf::from("tempfile"),
            source,
        })?;
        let ws_root = temp_dir.path();
        materialize_task_workspace(task, ws_root)?;
        let initial_snapshot = snapshot_workspace_files(task, ws_root);

        match variant {
            RunVariant::Raw => {
                self.execute_raw(task, config, toolchains, ws_root, &initial_snapshot, cancel)
                    .await
            }
            RunVariant::Orness => {
                self.execute_orness(task, config, toolchains, ws_root, &initial_snapshot, cancel)
                    .await
            }
        }
    }

    async fn execute_raw(
        &self,
        task: &EvalTask,
        config: &EvalConfig,
        toolchains: &ToolchainMatrix,
        ws_root: &Path,
        initial_snapshot: &BTreeMap<String, String>,
        cancel: CancellationToken,
    ) -> Result<TaskRunReport> {
        let started = Instant::now();
        let raw_req = RawRunRequest {
            profile: &config.profile,
            backend_model: &config.backend_model,
            budget: &config.budget,
            generation_overrides: &config.generation_overrides,
            task,
            workspace_root: ws_root,
            timeout_secs: config.task_timeout_secs,
        };
        let raw_res =
            run_raw_single_shot(self.provider.as_ref(), &raw_req, cancel.child_token()).await;

        let raw_out = match raw_res {
            Ok(out) => out,
            Err(OrnessError::Cancelled) => return Err(OrnessError::Cancelled),
            Err(err) => {
                return Ok(TaskRunReport {
                    task_id: task.id.clone(),
                    language: task.language,
                    category: task.category,
                    variant: RunVariant::Raw,
                    status: TaskOutcomeStatus::Error,
                    iterations: 1,
                    tool_calls_total: 0,
                    tool_calls_succeeded: 0,
                    tool_calls_failed: 0,
                    malformed_tool_calls: 0,
                    recoveries_triggered: 0,
                    context_compactions: 0,
                    context_trims: 0,
                    prompt_tokens: 0,
                    completion_tokens: 0,
                    total_tokens: 0,
                    wall_clock_ms: started.elapsed().as_millis() as u64,
                    verification_summary: "raw model call failed".to_string(),
                    error_message: Some(redact_secrets(&err.to_string())),
                });
            }
        };

        let (passed, verify_summary) = verify_task_outcome(
            task,
            &raw_out.response_text,
            ws_root,
            initial_snapshot,
            toolchains,
            &config.terminal_config,
            cancel,
        )
        .await;

        let status = if passed {
            TaskOutcomeStatus::Passed
        } else {
            TaskOutcomeStatus::Failed
        };

        let detail =
            if task.category != EvalCategory::PlanReview && raw_out.files_written.is_empty() {
                format!("no file updates extracted; {verify_summary}")
            } else {
                verify_summary
            };

        Ok(TaskRunReport {
            task_id: task.id.clone(),
            language: task.language,
            category: task.category,
            variant: RunVariant::Raw,
            status,
            iterations: 1,
            tool_calls_total: 0,
            tool_calls_succeeded: 0,
            tool_calls_failed: 0,
            malformed_tool_calls: 0,
            recoveries_triggered: 0,
            context_compactions: 0,
            context_trims: 0,
            prompt_tokens: raw_out.prompt_tokens,
            completion_tokens: raw_out.completion_tokens,
            total_tokens: raw_out
                .prompt_tokens
                .saturating_add(raw_out.completion_tokens),
            wall_clock_ms: started.elapsed().as_millis() as u64,
            verification_summary: redact_secrets(&detail),
            error_message: None,
        })
    }

    async fn execute_orness(
        &self,
        task: &EvalTask,
        config: &EvalConfig,
        toolchains: &ToolchainMatrix,
        ws_root: &Path,
        initial_snapshot: &BTreeMap<String, String>,
        cancel: CancellationToken,
    ) -> Result<TaskRunReport> {
        let started = Instant::now();
        let policy = Arc::new(WorkspacePolicy::new(ws_root)?);
        let perm_mode = if task.category == EvalCategory::PlanReview {
            PermissionMode::ReadOnly
        } else {
            PermissionMode::WorkspaceAuto
        };
        let permission_policy = Arc::new(PermissionPolicy::new(perm_mode));
        let approval_handler: Arc<dyn ApprovalHandler> = Arc::new(EvalApprovalHandler);
        let redactor = Arc::new(SecretRedactor::new());
        let undo_history = Arc::new(Mutex::new(UndoHistory::default()));
        let checkpoints = Arc::new(Mutex::new(Vec::new()));

        let mut agent_cfg = config.agent_config.clone();
        agent_cfg.total_timeout_secs = agent_cfg.total_timeout_secs.min(config.task_timeout_secs);
        agent_cfg.step_timeout_secs = agent_cfg.step_timeout_secs.min(config.task_timeout_secs);

        let tool_ctx = ToolContext::new(
            policy,
            ToolLimits::from_agent_config(&agent_cfg),
            permission_policy,
            approval_handler,
            redactor,
            undo_history,
            config.terminal_config.clone(),
            checkpoints,
        );
        let registry = Arc::new(ToolRegistry::with_phase4_defaults());
        let engine = AgentEngine::new(Arc::clone(&self.provider), registry, tool_ctx);

        let run_cfg = AgentRunConfig {
            profile: config.profile.clone(),
            backend_model: config.backend_model.clone(),
            permission_mode: perm_mode,
            budget: config.budget,
            generation_overrides: config.generation_overrides.clone(),
            enable_thinking: if config.profile.supports_thinking {
                Some(true)
            } else {
                None
            },
            agent: agent_cfg,
            prior_history: Vec::new(),
            workspace_instructions: None,
            project_memories: None,
            inject_repo_context: true,
            auto_compact_threshold_pct: 80,
            mode: AgentMode::Standard,
        };

        let mut metrics = EventTelemetry::default();
        let mut final_output = String::new();
        let mut run_error: Option<String> = None;

        match (&task.category, &task.verification) {
            (
                EvalCategory::PlanReview,
                EvalVerification::StructuredOutput {
                    kind: PlanReviewKind::Plan,
                    ..
                },
            ) => {
                let (tx, rx) = mpsc::unbounded_channel::<AgentEvent>();
                let collector = tokio::spawn(collect_agent_events(rx));
                let res = engine
                    .run_plan(&task.prompt, &run_cfg, cancel.child_token(), Some(tx))
                    .await;
                if let Ok(t) = collector.await {
                    metrics = t;
                }
                match res {
                    Ok((agent_res, plan)) => {
                        metrics.iterations = agent_res.iterations;
                        metrics.prompt_tokens = agent_res.total_prompt_tokens;
                        metrics.completion_tokens = agent_res.total_completion_tokens;
                        final_output = plan.render_markdown();
                    }
                    Err(OrnessError::Cancelled) => return Err(OrnessError::Cancelled),
                    Err(err) => run_error = Some(err.to_string()),
                }
            }
            (
                EvalCategory::PlanReview,
                EvalVerification::StructuredOutput {
                    kind: PlanReviewKind::Review,
                    review_paths,
                    ..
                },
            ) => {
                let scope = if review_paths.is_empty() {
                    ReviewScope::WorkingTree
                } else {
                    ReviewScope::Paths(review_paths.clone())
                };
                let (tx, rx) = mpsc::unbounded_channel::<AgentEvent>();
                let collector = tokio::spawn(collect_agent_events(rx));
                let res = engine
                    .run_review(
                        &scope,
                        Some(&task.prompt),
                        &run_cfg,
                        cancel.child_token(),
                        Some(tx),
                    )
                    .await;
                if let Ok(t) = collector.await {
                    metrics = t;
                }
                match res {
                    Ok((agent_res, review)) => {
                        metrics.iterations = agent_res.iterations;
                        metrics.prompt_tokens = agent_res.total_prompt_tokens;
                        metrics.completion_tokens = agent_res.total_completion_tokens;
                        final_output = review.render_markdown();
                    }
                    Err(OrnessError::Cancelled) => return Err(OrnessError::Cancelled),
                    Err(err) => run_error = Some(err.to_string()),
                }
            }
            (
                EvalCategory::Repair,
                EvalVerification::Command {
                    command_template, ..
                },
            ) if config.use_repair_for_repair_tasks => {
                let resolved_cmd = toolchains
                    .resolve_command(command_template)
                    .unwrap_or_else(|| command_template.clone());
                let mut repair_cfg =
                    RepairConfig::new(resolved_cmd, run_cfg.agent.max_repair_attempts);
                repair_cfg.goal = Some(task.prompt.clone());

                let (tx, rx) = mpsc::unbounded_channel::<RepairEvent>();
                let collector = tokio::spawn(collect_repair_events(rx));
                let res = engine
                    .run_repair(&repair_cfg, &run_cfg, cancel.child_token(), Some(tx))
                    .await;
                if let Ok(t) = collector.await {
                    metrics = t;
                }
                match res {
                    Ok(repair_res) => {
                        metrics.iterations = repair_res
                            .attempts
                            .iter()
                            .map(|a| a.agent_iterations)
                            .fold(0_u32, u32::saturating_add);
                        metrics.prompt_tokens = repair_res.total_prompt_tokens;
                        metrics.completion_tokens = repair_res.total_completion_tokens;
                        final_output = repair_res.final_diagnostics;
                    }
                    Err(OrnessError::Cancelled) => return Err(OrnessError::Cancelled),
                    Err(err) => run_error = Some(err.to_string()),
                }
            }
            _ => {
                let (tx, rx) = mpsc::unbounded_channel::<AgentEvent>();
                let collector = tokio::spawn(collect_agent_events(rx));
                let res = engine
                    .run(&task.prompt, &run_cfg, cancel.child_token(), Some(tx))
                    .await;
                if let Ok(t) = collector.await {
                    metrics = t;
                }
                match res {
                    Ok(agent_res) => {
                        metrics.iterations = agent_res.iterations;
                        metrics.prompt_tokens = agent_res.total_prompt_tokens;
                        metrics.completion_tokens = agent_res.total_completion_tokens;
                        final_output = agent_res.final_answer;
                    }
                    Err(OrnessError::Cancelled) => return Err(OrnessError::Cancelled),
                    Err(err) => run_error = Some(err.to_string()),
                }
            }
        }

        // Even if the agent stopped on max_iterations or a limit, verify the workspace state
        // honestly (e.g., if edits succeeded before final summary, verification checks the code).
        let (passed, verify_summary) =
            if run_error.is_some() && task.category == EvalCategory::PlanReview {
                (
                    false,
                    "agent run failed before producing output".to_string(),
                )
            } else {
                verify_task_outcome(
                    task,
                    &final_output,
                    ws_root,
                    initial_snapshot,
                    toolchains,
                    &config.terminal_config,
                    cancel,
                )
                .await
            };

        let status = if passed {
            TaskOutcomeStatus::Passed
        } else if run_error.is_some() {
            TaskOutcomeStatus::Error
        } else {
            TaskOutcomeStatus::Failed
        };

        debug!(
            task = %task.id,
            status = %status,
            iterations = metrics.iterations,
            tools = metrics.tool_calls_total,
            "ORNESS task run finished"
        );

        Ok(TaskRunReport {
            task_id: task.id.clone(),
            language: task.language,
            category: task.category,
            variant: RunVariant::Orness,
            status,
            iterations: metrics.iterations,
            tool_calls_total: metrics.tool_calls_total,
            tool_calls_succeeded: metrics.tool_calls_succeeded,
            tool_calls_failed: metrics.tool_calls_failed,
            malformed_tool_calls: metrics.malformed_tool_calls,
            recoveries_triggered: metrics.recoveries_triggered,
            context_compactions: metrics.context_compactions,
            context_trims: metrics.context_trims,
            prompt_tokens: metrics.prompt_tokens,
            completion_tokens: metrics.completion_tokens,
            total_tokens: metrics
                .prompt_tokens
                .saturating_add(metrics.completion_tokens),
            wall_clock_ms: started.elapsed().as_millis() as u64,
            verification_summary: redact_secrets(&verify_summary),
            error_message: run_error.map(|e| redact_secrets(&e)),
        })
    }
}

#[derive(Debug, Default)]
struct EventTelemetry {
    iterations: u32,
    tool_calls_total: usize,
    tool_calls_succeeded: usize,
    tool_calls_failed: usize,
    malformed_tool_calls: u32,
    recoveries_triggered: u32,
    context_compactions: u32,
    context_trims: u32,
    prompt_tokens: u64,
    completion_tokens: u64,
}

impl EventTelemetry {
    fn observe_agent_event(&mut self, ev: &AgentEvent) {
        match ev {
            AgentEvent::IterationStarted { iteration, .. } => {
                self.iterations = self.iterations.max(*iteration);
            }
            AgentEvent::StepCompleted { usage, .. } => {
                if let Some(p) = usage.prompt_tokens {
                    self.prompt_tokens = self.prompt_tokens.saturating_add(u64::from(p));
                }
                if let Some(c) = usage.completion_tokens {
                    self.completion_tokens = self.completion_tokens.saturating_add(u64::from(c));
                }
            }
            AgentEvent::ToolCallCompleted { ok, .. } => {
                self.tool_calls_total = self.tool_calls_total.saturating_add(1);
                if *ok {
                    self.tool_calls_succeeded = self.tool_calls_succeeded.saturating_add(1);
                } else {
                    self.tool_calls_failed = self.tool_calls_failed.saturating_add(1);
                }
            }
            AgentEvent::RecoveryTriggered { kind, .. } => {
                self.recoveries_triggered = self.recoveries_triggered.saturating_add(1);
                if matches!(kind, RecoveryKind::MalformedToolCall) {
                    self.malformed_tool_calls = self.malformed_tool_calls.saturating_add(1);
                }
            }
            AgentEvent::ContextCompacted { .. } => {
                self.context_compactions = self.context_compactions.saturating_add(1);
            }
            AgentEvent::ContextTrimmed { .. } => {
                self.context_trims = self.context_trims.saturating_add(1);
            }
            _ => {}
        }
    }
}

async fn collect_agent_events(mut rx: mpsc::UnboundedReceiver<AgentEvent>) -> EventTelemetry {
    let mut telemetry = EventTelemetry::default();
    while let Some(ev) = rx.recv().await {
        telemetry.observe_agent_event(&ev);
    }
    telemetry
}

async fn collect_repair_events(mut rx: mpsc::UnboundedReceiver<RepairEvent>) -> EventTelemetry {
    let mut telemetry = EventTelemetry::default();
    while let Some(ev) = rx.recv().await {
        if let RepairEvent::Agent(agent_ev) = ev {
            telemetry.observe_agent_event(&agent_ev);
        }
    }
    telemetry
}

/// Materializes all files of `task` inside an isolated temporary workspace directory.
pub fn materialize_task_workspace(task: &EvalTask, ws_root: &Path) -> Result<()> {
    let policy = WorkspacePolicy::new(ws_root)?;
    for file in &task.files {
        let resolved = policy.resolve_writable_path(&file.path)?;
        if let Some(parent) = resolved.absolute.parent() {
            std::fs::create_dir_all(parent).map_err(|source| OrnessError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        std::fs::write(&resolved.absolute, &file.content).map_err(|source| OrnessError::Io {
            path: resolved.absolute.clone(),
            source,
        })?;
    }
    Ok(())
}

fn snapshot_workspace_files(task: &EvalTask, ws_root: &Path) -> BTreeMap<String, String> {
    let mut snap = BTreeMap::new();
    for file in &task.files {
        let path = ws_root.join(&file.path);
        if let Ok(content) = std::fs::read_to_string(path) {
            snap.insert(file.path.clone(), content);
        }
    }
    snap
}

/// Runs the task's deterministic verifier against `ws_root` and `model_output`.
pub async fn verify_task_outcome(
    task: &EvalTask,
    model_output: &str,
    ws_root: &Path,
    initial_snapshot: &BTreeMap<String, String>,
    toolchains: &ToolchainMatrix,
    terminal_config: &TerminalConfig,
    cancel: CancellationToken,
) -> (bool, String) {
    match &task.verification {
        EvalVerification::Command {
            command_template,
            timeout_secs,
        } => {
            let Some(command) = toolchains.resolve_command(command_template) else {
                return (
                    false,
                    format!("unable to resolve command template '{command_template}'"),
                );
            };
            let Ok(policy) = WorkspacePolicy::new(ws_root) else {
                return (false, "failed to initialize workspace policy".to_string());
            };
            let runner = TerminalRunner::new(
                Arc::new(policy),
                terminal_config.clone(),
                Arc::new(SecretRedactor::new()),
            );
            let perm = PermissionPolicy::new(PermissionMode::WorkspaceAuto);
            let handler = EvalApprovalHandler;
            let req = CommandRequest {
                command: command.clone(),
                cwd: None,
                timeout_secs: Some(*timeout_secs),
            };
            match runner.run(&req, &perm, &handler, cancel).await {
                Ok(out) if out.success => {
                    (true, format!("verification passed (exit=0): {command}"))
                }
                Ok(out) => {
                    let combined = format!("{}\n{}", out.stderr.trim(), out.stdout.trim());
                    let preview = truncate_utf8_bytes(combined.trim(), 220).0;
                    let code = out
                        .exit_code
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "signal".to_string());
                    (false, format!("exit={code}: {preview}"))
                }
                Err(err) => (false, format!("verification error: {err}")),
            }
        }
        EvalVerification::StructuredOutput {
            kind,
            min_structured_items,
            required_term_groups,
            require_read_only,
            ..
        } => {
            if *require_read_only {
                let after = snapshot_workspace_files(task, ws_root);
                if after != *initial_snapshot {
                    return (
                        false,
                        "read-only violation: workspace files were modified".to_string(),
                    );
                }
            }

            let structured_count = match kind {
                PlanReviewKind::Plan => parse_structured_plan(&task.prompt, model_output)
                    .steps
                    .len(),
                PlanReviewKind::Review => parse_structured_review(&task.id, model_output)
                    .findings
                    .len(),
            };
            if structured_count < *min_structured_items {
                return (
                    false,
                    format!(
                        "expected at least {min_structured_items} structured item(s), parsed {structured_count}"
                    ),
                );
            }

            let lower = model_output.to_ascii_lowercase();
            let mut missing_groups = Vec::new();
            for group in required_term_groups {
                let matched = group
                    .iter()
                    .any(|term| lower.contains(&term.to_ascii_lowercase()));
                if !matched {
                    missing_groups.push(group.join("|"));
                }
            }
            if !missing_groups.is_empty() {
                return (
                    false,
                    format!(
                        "missing required grounded term(s): {}",
                        missing_groups.join(", ")
                    ),
                );
            }

            (
                true,
                format!(
                    "structured {:?} verified ({structured_count} item(s), read-only preserved)",
                    kind
                ),
            )
        }
    }
}
