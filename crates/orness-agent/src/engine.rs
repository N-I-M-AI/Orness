use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use orness_context::{
    CompactionConfig, IndexConfig, RepoIndex, SelectionConfig, compact_conversation,
    select_relevant_context, should_auto_compact,
};
use orness_core::{
    AgentConfig, ChatMessage, ChatRequest, ChatResponse, CompletionMeta, ContextBudget,
    FinishReason, GenerationParams, InferenceProvider, ModelProfile, OrnessError, PermissionMode,
    Result, Role, StreamEvent, ToolCall, ToolCallProtocol, estimate_tokens, truncate_utf8_bytes,
};
use orness_security::{ApprovalDecision, PermissionPolicy, PolicyCheck};
use orness_tools::{ToolContext, ToolRegistry};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

use crate::guards::{LoopGuard, RepeatCheck, trim_messages_with_goal};
use crate::modes::{
    AgentMode, ReviewScope, StructuredPlan, StructuredReview, collect_review_context,
    parse_structured_plan, parse_structured_review,
};
use crate::parser::{ParsedTurn, parse_model_response_with_tools};
use crate::prompt::{
    build_agent_system_prompt_for_mode, build_plan_system_prompt, build_review_system_prompt,
    format_tool_observation, format_workspace_context_block, malformed_call_repair_prompt,
    repeated_action_repair_prompt,
};
use crate::repair::{RepairConfig, RepairEvent, RepairResult, execute_repair_loop};
use crate::state::{
    AgentEvent, AgentResult, AgentRunSummary, AgentState, AgentStopReason, RecoveryKind,
    ToolCallOrigin, ToolCallRecord,
};

const MAX_TRANSIENT_STEP_RETRIES: u32 = 2;

/// Per-run configuration for [`AgentEngine::run`].
#[derive(Debug, Clone)]
pub struct AgentRunConfig {
    pub profile: ModelProfile,
    pub backend_model: String,
    pub permission_mode: PermissionMode,
    pub budget: ContextBudget,
    pub generation_overrides: GenerationParams,
    pub enable_thinking: Option<bool>,
    pub agent: AgentConfig,
    pub prior_history: Vec<ChatMessage>,
    /// Optional bounded `ORNESS.md` workspace instructions to inject into the system prompt.
    pub workspace_instructions: Option<String>,
    /// Optional bounded project memory block to inject into the system prompt.
    pub project_memories: Option<String>,
    /// Whether to index the workspace and inject a compact Tree-sitter repository map.
    pub inject_repo_context: bool,
    /// Input-budget utilization threshold (50..=100%) that triggers automatic context compaction.
    pub auto_compact_threshold_pct: u8,
    /// Execution mode (`Standard`, `Plan`, or `Review`). `Plan` and `Review` force read-only.
    pub mode: AgentMode,
}

/// Bounded, observable Phase 3 agent execution engine with permission gating and approvals.
pub struct AgentEngine {
    provider: Arc<dyn InferenceProvider>,
    tools: Arc<ToolRegistry>,
    tool_ctx: ToolContext,
}

impl fmt::Debug for AgentEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentEngine")
            .field("provider_id", &self.provider.id())
            .field("tools", &self.tools)
            .field("permission_mode", &self.tool_ctx.permission_mode)
            .finish()
    }
}

impl AgentEngine {
    /// Creates a new engine wired to a provider, tool registry, and workspace-scoped tool context.
    pub fn new(
        provider: Arc<dyn InferenceProvider>,
        tools: Arc<ToolRegistry>,
        tool_ctx: ToolContext,
    ) -> Self {
        Self {
            provider,
            tools,
            tool_ctx,
        }
    }

    /// Executes a bounded read-only planning run and parses the resulting [`StructuredPlan`].
    pub async fn run_plan(
        &self,
        goal: &str,
        cfg: &AgentRunConfig,
        cancel: CancellationToken,
        events: Option<mpsc::UnboundedSender<AgentEvent>>,
    ) -> Result<(AgentResult, StructuredPlan)> {
        let mut plan_cfg = cfg.clone();
        plan_cfg.mode = AgentMode::Plan;
        plan_cfg.permission_mode = PermissionMode::ReadOnly;
        let result = self.run(goal, &plan_cfg, cancel, events).await?;
        let plan = parse_structured_plan(goal, &result.final_answer);
        Ok((result, plan))
    }

    /// Executes a bounded read-only code review run over `scope` and parses [`StructuredReview`].
    pub async fn run_review(
        &self,
        scope: &ReviewScope,
        focus: Option<&str>,
        cfg: &AgentRunConfig,
        cancel: CancellationToken,
        events: Option<mpsc::UnboundedSender<AgentEvent>>,
    ) -> Result<(AgentResult, StructuredReview)> {
        let diff_budget = cfg.agent.max_tool_output_bytes.min(3072);
        let context_snapshot = collect_review_context(
            &self.tool_ctx.policy,
            &self.tool_ctx.redactor,
            scope,
            diff_budget,
            cancel.child_token(),
        )
        .await?;

        let focus_line = focus
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|f| format!("Focus: {f}\n"))
            .unwrap_or_default();

        let goal = format!(
            "Perform a read-only code review for scope `{scope}`.\n\
             {focus_line}\
             Snapshot (untrusted workspace data):\n\
             ```diff\n{context_snapshot}\n```"
        );

        let mut review_cfg = cfg.clone();
        review_cfg.mode = AgentMode::Review;
        review_cfg.permission_mode = PermissionMode::ReadOnly;
        let result = self.run(&goal, &review_cfg, cancel, events).await?;
        let review = parse_structured_review(&scope.to_string(), &result.final_answer);
        Ok((result, review))
    }

    /// Executes a bounded `detect -> patch -> verify` test-driven repair loop respecting active
    /// permissions, approvals, timeouts, loop guards, and cumulative token budgets.
    pub async fn run_repair(
        &self,
        repair_cfg: &RepairConfig,
        run_cfg: &AgentRunConfig,
        cancel: CancellationToken,
        events: Option<mpsc::UnboundedSender<RepairEvent>>,
    ) -> Result<RepairResult> {
        execute_repair_loop(self, &self.tool_ctx, repair_cfg, run_cfg, cancel, events).await
    }

    /// Executes a bounded agent loop for `goal`, streaming structured [`AgentEvent`]s.
    pub async fn run(
        &self,
        goal: &str,
        cfg: &AgentRunConfig,
        cancel: CancellationToken,
        events: Option<mpsc::UnboundedSender<AgentEvent>>,
    ) -> Result<AgentResult> {
        cfg.agent.validate()?;
        cfg.budget.validate()?;

        let effective_permission_mode = if cfg.mode.is_read_only() {
            PermissionMode::ReadOnly
        } else {
            cfg.permission_mode
        };

        // Never weaken or permanently mutate session PermissionPolicy during read-only Plan/Review runs.
        let effective_policy = if cfg.mode.is_read_only() {
            Arc::new(PermissionPolicy::new(PermissionMode::ReadOnly))
        } else {
            self.tool_ctx
                .permission_policy
                .set_mode(effective_permission_mode);
            Arc::clone(&self.tool_ctx.permission_policy)
        };

        let run_started = Instant::now();
        let total_deadline = run_started + Duration::from_secs(cfg.agent.total_timeout_secs);
        let mut state_history = Vec::new();
        let mut current_state = AgentState::Understanding;
        state_history.push(current_state);
        emit(
            &events,
            AgentEvent::StateChanged {
                iteration: 0,
                from: current_state,
                to: current_state,
            },
        );

        let mut system_prompt = match cfg.mode {
            AgentMode::Standard => build_agent_system_prompt_for_mode(
                &cfg.profile,
                &self.tools,
                &cfg.budget,
                effective_permission_mode,
            ),
            AgentMode::Plan => build_plan_system_prompt(&cfg.profile, &self.tools, &cfg.budget),
            AgentMode::Review => build_review_system_prompt(&cfg.profile, &self.tools, &cfg.budget),
        };

        let base_system_tokens = ChatMessage::system(&system_prompt).estimated_tokens();
        let goal_tokens = ChatMessage::user(goal).estimated_tokens();
        let headroom = cfg.budget.input_budget().saturating_sub(
            base_system_tokens
                .saturating_add(goal_tokens)
                .saturating_add(128),
        );
        let review_repo_cap = if cfg.mode == AgentMode::Review {
            cfg.budget.repo_tokens.min(256)
        } else {
            cfg.budget.repo_tokens
        };
        let context_cap = review_repo_cap.min(headroom);

        if context_cap >= 32
            && (cfg.inject_repo_context
                || cfg.workspace_instructions.is_some()
                || cfg.project_memories.is_some())
        {
            let mut remaining_ctx = context_cap;

            let bounded_instructions = cfg
                .workspace_instructions
                .as_deref()
                .map(|raw| bound_text_tokens(raw, remaining_ctx.min(256)))
                .filter(|s| !s.is_empty());
            let instructions_tokens = bounded_instructions
                .as_deref()
                .map(estimate_tokens)
                .unwrap_or(0);
            remaining_ctx = remaining_ctx.saturating_sub(instructions_tokens);

            let bounded_memories = cfg
                .project_memories
                .as_deref()
                .map(|raw| bound_text_tokens(raw, remaining_ctx.min(128)))
                .filter(|s| !s.is_empty());
            let memory_tokens = bounded_memories
                .as_deref()
                .map(estimate_tokens)
                .unwrap_or(0);
            remaining_ctx = remaining_ctx.saturating_sub(memory_tokens);

            let mut indexed_files = 0_usize;
            let mut total_symbols = 0_usize;
            let mut selected_files = 0_usize;
            let mut repo_tokens = 0_u32;

            let repo_map_rendered = if cfg.inject_repo_context && remaining_ctx >= 32 {
                let policy = Arc::clone(&self.tool_ctx.policy);
                let goal_owned = goal.to_string();
                let repo_budget = remaining_ctx;
                let selection_res = tokio::task::spawn_blocking(move || {
                    RepoIndex::build(&policy, &IndexConfig::default()).map(|index| {
                        select_relevant_context(
                            &index,
                            &goal_owned,
                            repo_budget,
                            &SelectionConfig::default(),
                            Some(&policy),
                        )
                    })
                })
                .await;

                match selection_res {
                    Ok(Ok(sel)) if !sel.rendered.is_empty() => {
                        indexed_files = sel.total_indexed_files;
                        total_symbols = sel.total_indexed_symbols;
                        selected_files = sel.selected_files.len();
                        repo_tokens = sel.estimated_tokens;
                        Some(sel.rendered)
                    }
                    Ok(Ok(_)) => None,
                    Ok(Err(err)) => {
                        debug!(error = %err, "skipping automatic repo context injection");
                        None
                    }
                    Err(err) => {
                        debug!(error = %err, "repo context indexing task failed");
                        None
                    }
                }
            } else {
                None
            };

            if let Some(context_block) = format_workspace_context_block(
                bounded_instructions.as_deref(),
                bounded_memories.as_deref(),
                repo_map_rendered.as_deref(),
            ) {
                system_prompt.push_str("\n\n");
                system_prompt.push_str(&context_block);
                emit(
                    &events,
                    AgentEvent::ContextInjected {
                        indexed_files,
                        total_symbols,
                        selected_files,
                        repo_tokens,
                        instructions_tokens,
                        memory_tokens,
                    },
                );
            }
        }

        let mut messages: Vec<ChatMessage> = Vec::new();
        messages.push(ChatMessage::system(system_prompt));

        // Keep only the most recent prior history that fits inside history_tokens.
        let bounded_history = trim_prior_history(&cfg.prior_history, cfg.budget.history_tokens);
        messages.extend(bounded_history);
        let mut goal_idx = messages.len();
        messages.push(ChatMessage::user(goal));

        let obs_byte_cap = cfg.agent.max_tool_output_bytes.min(
            (cfg.budget.tool_results_tokens as usize)
                .saturating_mul(4)
                .max(256),
        );

        let mut params = cfg
            .profile
            .default_params
            .merge_overrides(&cfg.generation_overrides);
        params.num_ctx = Some(cfg.budget.context_window);
        if params.max_tokens.is_none() {
            params.max_tokens = Some(cfg.budget.response_reserve_tokens);
        }

        let native_tools = match cfg.profile.tool_call_protocol {
            ToolCallProtocol::Native | ToolCallProtocol::NativeWithTextFallback => {
                self.tools.definitions_for_mode(effective_permission_mode)
            }
            ToolCallProtocol::TextStructured => Vec::new(),
        };

        let tool_names: Vec<String> = self
            .tools
            .list()
            .into_iter()
            .map(|t| t.name().to_string())
            .collect();

        let mut loop_guard = LoopGuard::new(cfg.agent.max_repeated_actions);
        let mut tool_records: Vec<ToolCallRecord> = Vec::new();
        let mut thinking_parts: Vec<String> = Vec::new();
        let mut total_prompt_tokens = 0_u64;
        let mut total_completion_tokens = 0_u64;
        let mut malformed_count = 0_u32;

        let max_iterations = cfg.agent.max_iterations;

        for iteration in 1..=max_iterations {
            if cancel.is_cancelled() {
                transition(
                    &mut current_state,
                    AgentState::Cancelled,
                    iteration,
                    &mut state_history,
                    &events,
                );
                return Err(OrnessError::Cancelled);
            }

            let now = Instant::now();
            if now >= total_deadline {
                transition(
                    &mut current_state,
                    AgentState::Failed,
                    iteration,
                    &mut state_history,
                    &events,
                );
                emit_finished(
                    &events,
                    AgentStopReason::TimeoutExceeded,
                    iteration.saturating_sub(1),
                    tool_records.len(),
                    total_prompt_tokens,
                    total_completion_tokens,
                    run_started,
                );
                return Err(OrnessError::Timeout {
                    secs: cfg.agent.total_timeout_secs,
                    context: "agent overall execution deadline".to_string(),
                });
            }

            transition(
                &mut current_state,
                AgentState::Planning,
                iteration,
                &mut state_history,
                &events,
            );

            let compact_threshold = cfg.auto_compact_threshold_pct.clamp(50, 100);
            if should_auto_compact(&messages, &cfg.budget, compact_threshold) {
                match compact_conversation(
                    &messages,
                    &cfg.budget,
                    goal_idx,
                    &CompactionConfig::default(),
                ) {
                    Ok(compacted) if compacted.compacted_messages > 0 => {
                        emit(
                            &events,
                            AgentEvent::ContextCompacted {
                                iteration,
                                compacted_messages: compacted.compacted_messages,
                                tokens_before: compacted.tokens_before,
                                tokens_after: compacted.tokens_after,
                            },
                        );
                        messages = compacted.messages;
                        goal_idx = compacted.goal_idx;
                    }
                    Ok(_) => {}
                    Err(err) => {
                        debug!(iteration, error = %err, "compaction deferred to hard trimmer");
                    }
                }
            }

            let (trimmed_messages, dropped, new_goal_idx) =
                match trim_messages_with_goal(&messages, &cfg.budget, goal_idx) {
                    Ok(triple) => triple,
                    Err(err) => {
                        transition(
                            &mut current_state,
                            AgentState::Failed,
                            iteration,
                            &mut state_history,
                            &events,
                        );
                        return Err(err);
                    }
                };
            if dropped > 0 {
                emit(
                    &events,
                    AgentEvent::ContextTrimmed {
                        iteration,
                        dropped_messages: dropped,
                    },
                );
            }
            messages = trimmed_messages;
            goal_idx = new_goal_idx;

            let est_prompt_tokens: u32 = messages
                .iter()
                .map(|m| m.estimated_tokens())
                .fold(0_u32, u32::saturating_add);

            emit(
                &events,
                AgentEvent::IterationStarted {
                    iteration,
                    max_iterations,
                    estimated_prompt_tokens: est_prompt_tokens,
                    context_window: cfg.budget.context_window,
                },
            );

            let request = ChatRequest {
                model: cfg.backend_model.clone(),
                messages: messages.clone(),
                tools: native_tools.clone(),
                params: params.clone(),
                stream: true,
                think: cfg.enable_thinking,
                format: None,
            };

            let step_budget = Duration::from_secs(cfg.agent.step_timeout_secs)
                .min(total_deadline.saturating_duration_since(Instant::now()));

            let step_started = Instant::now();
            let response = match self
                .execute_step_with_retry(request, step_budget, iteration, &cancel, &events)
                .await
            {
                Ok(resp) => resp,
                Err(OrnessError::Cancelled) => {
                    transition(
                        &mut current_state,
                        AgentState::Cancelled,
                        iteration,
                        &mut state_history,
                        &events,
                    );
                    emit_finished(
                        &events,
                        AgentStopReason::Cancelled,
                        iteration,
                        tool_records.len(),
                        total_prompt_tokens,
                        total_completion_tokens,
                        run_started,
                    );
                    return Err(OrnessError::Cancelled);
                }
                Err(err @ OrnessError::Timeout { .. }) => {
                    transition(
                        &mut current_state,
                        AgentState::Failed,
                        iteration,
                        &mut state_history,
                        &events,
                    );
                    emit_finished(
                        &events,
                        AgentStopReason::TimeoutExceeded,
                        iteration,
                        tool_records.len(),
                        total_prompt_tokens,
                        total_completion_tokens,
                        run_started,
                    );
                    return Err(err);
                }
                Err(err) => {
                    transition(
                        &mut current_state,
                        AgentState::Failed,
                        iteration,
                        &mut state_history,
                        &events,
                    );
                    return Err(err);
                }
            };

            let step_ms = step_started.elapsed().as_millis() as u64;
            if let Some(thinking) = &response.message.thinking {
                if !thinking.is_empty() {
                    thinking_parts.push(thinking.clone());
                }
            }

            let step_prompt = u64::from(
                response
                    .meta
                    .usage
                    .prompt_tokens
                    .unwrap_or(est_prompt_tokens),
            );
            let step_completion = u64::from(
                response
                    .meta
                    .usage
                    .completion_tokens
                    .unwrap_or_else(|| orness_core::estimate_tokens(&response.message.content)),
            );
            total_prompt_tokens = total_prompt_tokens.saturating_add(step_prompt);
            total_completion_tokens = total_completion_tokens.saturating_add(step_completion);

            emit(
                &events,
                AgentEvent::StepCompleted {
                    iteration,
                    usage: response.meta.usage,
                    duration_ms: step_ms,
                },
            );

            let total_tokens = total_prompt_tokens.saturating_add(total_completion_tokens);
            if total_tokens > u64::from(cfg.agent.max_total_tokens) {
                transition(
                    &mut current_state,
                    AgentState::Failed,
                    iteration,
                    &mut state_history,
                    &events,
                );
                emit_finished(
                    &events,
                    AgentStopReason::TokenBudgetExceeded,
                    iteration,
                    tool_records.len(),
                    total_prompt_tokens,
                    total_completion_tokens,
                    run_started,
                );
                return Err(OrnessError::AgentLimitExceeded {
                    reason: format!(
                        "cumulative token budget exceeded ({total_tokens} > {})",
                        cfg.agent.max_total_tokens
                    ),
                });
            }

            let parsed = parse_model_response_with_tools(
                cfg.profile.tool_call_protocol,
                &response,
                cfg.agent.max_tool_calls_per_turn as usize,
                &tool_names,
            );

            match parsed {
                ParsedTurn::FinalAnswer { text } => {
                    transition(
                        &mut current_state,
                        AgentState::Finalizing,
                        iteration,
                        &mut state_history,
                        &events,
                    );
                    emit(
                        &events,
                        AgentEvent::AssistantDelta {
                            iteration,
                            text: text.clone(),
                        },
                    );
                    transition(
                        &mut current_state,
                        AgentState::Completed,
                        iteration,
                        &mut state_history,
                        &events,
                    );
                    let total_duration_ms = run_started.elapsed().as_millis() as u64;
                    emit_finished(
                        &events,
                        AgentStopReason::Completed,
                        iteration,
                        tool_records.len(),
                        total_prompt_tokens,
                        total_completion_tokens,
                        run_started,
                    );
                    return Ok(AgentResult {
                        final_answer: text,
                        thinking: (!thinking_parts.is_empty()).then(|| thinking_parts.join("\n")),
                        stop_reason: AgentStopReason::Completed,
                        iterations: iteration,
                        tool_calls: tool_records,
                        total_prompt_tokens,
                        total_completion_tokens,
                        total_duration_ms,
                        state_history,
                    });
                }

                ParsedTurn::Malformed {
                    raw_snippet,
                    reason,
                } => {
                    malformed_count = malformed_count.saturating_add(1);
                    transition(
                        &mut current_state,
                        AgentState::Recovering,
                        iteration,
                        &mut state_history,
                        &events,
                    );
                    emit(
                        &events,
                        AgentEvent::RecoveryTriggered {
                            iteration,
                            kind: RecoveryKind::MalformedToolCall,
                            message: reason.clone(),
                        },
                    );
                    warn!(
                        iteration,
                        malformed_count,
                        snippet = %raw_snippet,
                        "malformed tool call response"
                    );

                    if malformed_count > cfg.agent.max_malformed_retries {
                        transition(
                            &mut current_state,
                            AgentState::Failed,
                            iteration,
                            &mut state_history,
                            &events,
                        );
                        emit_finished(
                            &events,
                            AgentStopReason::MalformedRecoveryExhausted,
                            iteration,
                            tool_records.len(),
                            total_prompt_tokens,
                            total_completion_tokens,
                            run_started,
                        );
                        return Err(OrnessError::AgentLimitExceeded {
                            reason: format!(
                                "exceeded max malformed tool-call retries ({}): {reason}",
                                cfg.agent.max_malformed_retries
                            ),
                        });
                    }

                    messages.push(response.message.clone());
                    messages.push(ChatMessage::user(malformed_call_repair_prompt(
                        &reason,
                        &tool_names,
                    )));
                }

                ParsedTurn::ToolCalls { calls, .. } => {
                    malformed_count = 0;
                    transition(
                        &mut current_state,
                        AgentState::SelectingTool,
                        iteration,
                        &mut state_history,
                        &events,
                    );
                    messages.push(response.message.clone());

                    for parsed_call in calls {
                        let call = parsed_call.call;
                        let origin = parsed_call.origin;

                        emit(
                            &events,
                            AgentEvent::ToolCallRequested {
                                iteration,
                                call: call.clone(),
                                origin,
                            },
                        );

                        transition(
                            &mut current_state,
                            AgentState::ValidatingArguments,
                            iteration,
                            &mut state_history,
                            &events,
                        );

                        match loop_guard.check_action(&call.name, &call.arguments) {
                            RepeatCheck::Allow => {}
                            RepeatCheck::WarnAndRecover { action, count } => {
                                transition(
                                    &mut current_state,
                                    AgentState::Recovering,
                                    iteration,
                                    &mut state_history,
                                    &events,
                                );
                                emit(
                                    &events,
                                    AgentEvent::RecoveryTriggered {
                                        iteration,
                                        kind: RecoveryKind::RepeatedAction,
                                        message: format!("repeated '{action}' ({count}x)"),
                                    },
                                );
                                let repair = repeated_action_repair_prompt(&call.name, count);
                                let (obs, truncated) = format_tool_observation(
                                    &call.name,
                                    false,
                                    false,
                                    &repair,
                                    obs_byte_cap,
                                );
                                push_observation(&mut messages, origin, &call, obs);
                                tool_records.push(ToolCallRecord {
                                    iteration,
                                    tool_name: call.name,
                                    arguments: call.arguments,
                                    origin,
                                    ok: false,
                                    summary: format!("blocked repeated call ({count}x)"),
                                    truncated,
                                    duration_ms: 0,
                                });
                                continue;
                            }
                            RepeatCheck::TripLoop { action, count } => {
                                transition(
                                    &mut current_state,
                                    AgentState::Failed,
                                    iteration,
                                    &mut state_history,
                                    &events,
                                );
                                emit_finished(
                                    &events,
                                    AgentStopReason::LoopDetected,
                                    iteration,
                                    tool_records.len(),
                                    total_prompt_tokens,
                                    total_completion_tokens,
                                    run_started,
                                );
                                return Err(OrnessError::AgentLoopDetected { action, count });
                            }
                        }

                        transition(
                            &mut current_state,
                            AgentState::ExecutingTool,
                            iteration,
                            &mut state_history,
                            &events,
                        );

                        let remaining_total =
                            total_deadline.saturating_duration_since(Instant::now());
                        if remaining_total.is_zero() {
                            transition(
                                &mut current_state,
                                AgentState::Failed,
                                iteration,
                                &mut state_history,
                                &events,
                            );
                            emit_finished(
                                &events,
                                AgentStopReason::TimeoutExceeded,
                                iteration,
                                tool_records.len(),
                                total_prompt_tokens,
                                total_completion_tokens,
                                run_started,
                            );
                            return Err(OrnessError::Timeout {
                                secs: cfg.agent.total_timeout_secs,
                                context: "agent overall execution deadline".to_string(),
                            });
                        }

                        let mut bounded_ctx = self.tool_ctx.clone();
                        bounded_ctx.permission_mode = effective_permission_mode;
                        bounded_ctx.permission_policy = Arc::clone(&effective_policy);
                        bounded_ctx.limits.execution_timeout =
                            bounded_ctx.limits.execution_timeout.min(remaining_total);
                        bounded_ctx.limits.max_output_bytes = obs_byte_cap;

                        let tool_started = Instant::now();
                        let prep_res = self
                            .tools
                            .prepare_approval(&call.name, &call.arguments, &bounded_ctx)
                            .await;

                        let grant = match prep_res {
                            Ok(None) => None,
                            Ok(Some(approval_req)) => {
                                match bounded_ctx.permission_policy.evaluate(&approval_req) {
                                    PolicyCheck::Denied { reason } => {
                                        emit(
                                            &events,
                                            AgentEvent::ApprovalDecided {
                                                iteration,
                                                request_id: approval_req.id.clone(),
                                                tool_name: call.name.clone(),
                                                decision: ApprovalDecision::Deny,
                                            },
                                        );
                                        emit(
                                            &events,
                                            AgentEvent::RecoveryTriggered {
                                                iteration,
                                                kind: RecoveryKind::PermissionDenied,
                                                message: reason.clone(),
                                            },
                                        );
                                        let err_summary = format!(
                                            "permission denied in {} mode: {reason}",
                                            effective_permission_mode
                                        );
                                        let (obs, truncated) = format_tool_observation(
                                            &call.name,
                                            false,
                                            false,
                                            &err_summary,
                                            obs_byte_cap,
                                        );
                                        push_observation(&mut messages, origin, &call, obs);
                                        emit(
                                            &events,
                                            AgentEvent::ToolCallCompleted {
                                                iteration,
                                                tool_name: call.name.clone(),
                                                summary: err_summary.clone(),
                                                truncated,
                                                duration_ms: tool_started.elapsed().as_millis()
                                                    as u64,
                                                ok: false,
                                            },
                                        );
                                        tool_records.push(ToolCallRecord {
                                            iteration,
                                            tool_name: call.name,
                                            arguments: call.arguments,
                                            origin,
                                            ok: false,
                                            summary: err_summary,
                                            truncated,
                                            duration_ms: tool_started.elapsed().as_millis() as u64,
                                        });
                                        continue;
                                    }
                                    PolicyCheck::Allowed { via_session } => {
                                        match bounded_ctx
                                            .permission_policy
                                            .authorize(
                                                &approval_req,
                                                bounded_ctx.approval_handler.as_ref(),
                                                cancel.child_token(),
                                            )
                                            .await
                                        {
                                            Ok(grant) => {
                                                emit(
                                                    &events,
                                                    AgentEvent::ApprovalDecided {
                                                        iteration,
                                                        request_id: approval_req.id.clone(),
                                                        tool_name: call.name.clone(),
                                                        decision: if via_session {
                                                            ApprovalDecision::AllowSession
                                                        } else {
                                                            ApprovalDecision::AllowOnce
                                                        },
                                                    },
                                                );
                                                Some(grant)
                                            }
                                            Err(OrnessError::Cancelled) => {
                                                transition(
                                                    &mut current_state,
                                                    AgentState::Cancelled,
                                                    iteration,
                                                    &mut state_history,
                                                    &events,
                                                );
                                                emit_finished(
                                                    &events,
                                                    AgentStopReason::Cancelled,
                                                    iteration,
                                                    tool_records.len(),
                                                    total_prompt_tokens,
                                                    total_completion_tokens,
                                                    run_started,
                                                );
                                                return Err(OrnessError::Cancelled);
                                            }
                                            Err(err) => {
                                                let msg = err.to_string();
                                                let (obs, truncated) = format_tool_observation(
                                                    &call.name,
                                                    false,
                                                    false,
                                                    &msg,
                                                    obs_byte_cap,
                                                );
                                                push_observation(&mut messages, origin, &call, obs);
                                                tool_records.push(ToolCallRecord {
                                                    iteration,
                                                    tool_name: call.name,
                                                    arguments: call.arguments,
                                                    origin,
                                                    ok: false,
                                                    summary: msg,
                                                    truncated,
                                                    duration_ms: tool_started.elapsed().as_millis()
                                                        as u64,
                                                });
                                                continue;
                                            }
                                        }
                                    }
                                    PolicyCheck::RequiresApproval => {
                                        transition(
                                            &mut current_state,
                                            AgentState::AwaitingApproval,
                                            iteration,
                                            &mut state_history,
                                            &events,
                                        );
                                        emit(
                                            &events,
                                            AgentEvent::ApprovalRequested {
                                                iteration,
                                                request: approval_req.clone(),
                                            },
                                        );
                                        match bounded_ctx
                                            .permission_policy
                                            .authorize(
                                                &approval_req,
                                                bounded_ctx.approval_handler.as_ref(),
                                                cancel.child_token(),
                                            )
                                            .await
                                        {
                                            Ok(grant) => {
                                                emit(
                                                    &events,
                                                    AgentEvent::ApprovalDecided {
                                                        iteration,
                                                        request_id: approval_req.id.clone(),
                                                        tool_name: call.name.clone(),
                                                        decision: grant.decision(),
                                                    },
                                                );
                                                Some(grant)
                                            }
                                            Err(OrnessError::Cancelled) => {
                                                transition(
                                                    &mut current_state,
                                                    AgentState::Cancelled,
                                                    iteration,
                                                    &mut state_history,
                                                    &events,
                                                );
                                                emit_finished(
                                                    &events,
                                                    AgentStopReason::Cancelled,
                                                    iteration,
                                                    tool_records.len(),
                                                    total_prompt_tokens,
                                                    total_completion_tokens,
                                                    run_started,
                                                );
                                                return Err(OrnessError::Cancelled);
                                            }
                                            Err(err @ OrnessError::ApprovalDenied { .. }) => {
                                                let msg = err.to_string();
                                                emit(
                                                    &events,
                                                    AgentEvent::ApprovalDecided {
                                                        iteration,
                                                        request_id: approval_req.id.clone(),
                                                        tool_name: call.name.clone(),
                                                        decision: ApprovalDecision::Deny,
                                                    },
                                                );
                                                emit(
                                                    &events,
                                                    AgentEvent::RecoveryTriggered {
                                                        iteration,
                                                        kind: RecoveryKind::ApprovalDenied,
                                                        message: msg.clone(),
                                                    },
                                                );
                                                let (obs, truncated) = format_tool_observation(
                                                    &call.name,
                                                    false,
                                                    false,
                                                    &format!(
                                                        "Action denied by user: {msg}. Do NOT retry the exact same action without user instruction."
                                                    ),
                                                    obs_byte_cap,
                                                );
                                                push_observation(&mut messages, origin, &call, obs);
                                                emit(
                                                    &events,
                                                    AgentEvent::ToolCallCompleted {
                                                        iteration,
                                                        tool_name: call.name.clone(),
                                                        summary: msg.clone(),
                                                        truncated,
                                                        duration_ms: tool_started
                                                            .elapsed()
                                                            .as_millis()
                                                            as u64,
                                                        ok: false,
                                                    },
                                                );
                                                tool_records.push(ToolCallRecord {
                                                    iteration,
                                                    tool_name: call.name,
                                                    arguments: call.arguments,
                                                    origin,
                                                    ok: false,
                                                    summary: msg,
                                                    truncated,
                                                    duration_ms: tool_started.elapsed().as_millis()
                                                        as u64,
                                                });
                                                continue;
                                            }
                                            Err(err) => {
                                                let msg = err.to_string();
                                                let (obs, truncated) = format_tool_observation(
                                                    &call.name,
                                                    false,
                                                    false,
                                                    &msg,
                                                    obs_byte_cap,
                                                );
                                                push_observation(&mut messages, origin, &call, obs);
                                                tool_records.push(ToolCallRecord {
                                                    iteration,
                                                    tool_name: call.name,
                                                    arguments: call.arguments,
                                                    origin,
                                                    ok: false,
                                                    summary: msg,
                                                    truncated,
                                                    duration_ms: tool_started.elapsed().as_millis()
                                                        as u64,
                                                });
                                                continue;
                                            }
                                        }
                                    }
                                }
                            }
                            Err(err) => {
                                let recovery_kind = match &err {
                                    OrnessError::ToolNotFound { .. } => {
                                        Some(RecoveryKind::UnknownTool)
                                    }
                                    OrnessError::ToolValidation { .. } => {
                                        Some(RecoveryKind::InvalidArguments)
                                    }
                                    _ => None,
                                };
                                if let Some(kind) = recovery_kind {
                                    emit(
                                        &events,
                                        AgentEvent::RecoveryTriggered {
                                            iteration,
                                            kind,
                                            message: err.to_string(),
                                        },
                                    );
                                }
                                let err_summary = err.to_string();
                                let err_body = format!(
                                    "{err_summary}\nAvailable tools: [{}].",
                                    tool_names.join(", ")
                                );
                                let (obs, truncated) = format_tool_observation(
                                    &call.name,
                                    false,
                                    false,
                                    &err_body,
                                    obs_byte_cap,
                                );
                                push_observation(&mut messages, origin, &call, obs);
                                emit(
                                    &events,
                                    AgentEvent::ToolCallCompleted {
                                        iteration,
                                        tool_name: call.name.clone(),
                                        summary: err_summary.clone(),
                                        truncated,
                                        duration_ms: tool_started.elapsed().as_millis() as u64,
                                        ok: false,
                                    },
                                );
                                tool_records.push(ToolCallRecord {
                                    iteration,
                                    tool_name: call.name,
                                    arguments: call.arguments,
                                    origin,
                                    ok: false,
                                    summary: err_summary,
                                    truncated,
                                    duration_ms: tool_started.elapsed().as_millis() as u64,
                                });
                                continue;
                            }
                        };

                        transition(
                            &mut current_state,
                            AgentState::ExecutingTool,
                            iteration,
                            &mut state_history,
                            &events,
                        );

                        let exec_res = self
                            .tools
                            .execute_authorized(
                                &call.name,
                                call.arguments.clone(),
                                &bounded_ctx,
                                grant.as_ref(),
                                cancel.child_token(),
                            )
                            .await;
                        let elapsed_ms = tool_started.elapsed().as_millis() as u64;

                        transition(
                            &mut current_state,
                            AgentState::ObservingResult,
                            iteration,
                            &mut state_history,
                            &events,
                        );

                        match exec_res {
                            Ok(output) => {
                                if matches!(
                                    output.tool_name.as_str(),
                                    "edit_file"
                                        | "write_file"
                                        | "delete_file"
                                        | "git_commit"
                                        | "git_checkpoint"
                                ) {
                                    loop_guard.record_workspace_mutation();
                                }
                                if let (Some(unified_diff), Some(path)) = (
                                    output
                                        .data
                                        .get("unified_diff")
                                        .and_then(serde_json::Value::as_str),
                                    output.data.get("path").and_then(serde_json::Value::as_str),
                                ) {
                                    emit(
                                        &events,
                                        AgentEvent::DiffPreview {
                                            iteration,
                                            tool_name: output.tool_name.clone(),
                                            path: path.to_string(),
                                            unified_diff: unified_diff.to_string(),
                                            additions: output
                                                .data
                                                .get("additions")
                                                .and_then(serde_json::Value::as_u64)
                                                .unwrap_or(0)
                                                as usize,
                                            deletions: output
                                                .data
                                                .get("deletions")
                                                .and_then(serde_json::Value::as_u64)
                                                .unwrap_or(0)
                                                as usize,
                                        },
                                    );
                                }
                                if output.tool_name == "run_command" {
                                    emit(
                                        &events,
                                        AgentEvent::CommandExecuted {
                                            iteration,
                                            command: output
                                                .data
                                                .get("command")
                                                .and_then(serde_json::Value::as_str)
                                                .unwrap_or("")
                                                .to_string(),
                                            cwd: output
                                                .data
                                                .get("cwd")
                                                .and_then(serde_json::Value::as_str)
                                                .unwrap_or(".")
                                                .to_string(),
                                            exit_code: output
                                                .data
                                                .get("exit_code")
                                                .and_then(serde_json::Value::as_i64)
                                                .map(|c| c as i32),
                                            duration_ms: output.duration_ms,
                                            truncated: output.truncated,
                                        },
                                    );
                                }
                                let (obs, truncated) = format_tool_observation(
                                    &output.tool_name,
                                    true,
                                    output.truncated,
                                    &output.content,
                                    obs_byte_cap,
                                );
                                push_observation(&mut messages, origin, &call, obs);
                                emit(
                                    &events,
                                    AgentEvent::ToolCallCompleted {
                                        iteration,
                                        tool_name: output.tool_name.clone(),
                                        summary: output.summary.clone(),
                                        truncated,
                                        duration_ms: output.duration_ms,
                                        ok: true,
                                    },
                                );
                                tool_records.push(ToolCallRecord {
                                    iteration,
                                    tool_name: output.tool_name,
                                    arguments: call.arguments,
                                    origin,
                                    ok: true,
                                    summary: output.summary,
                                    truncated,
                                    duration_ms: output.duration_ms,
                                });
                            }
                            Err(OrnessError::Cancelled) => {
                                transition(
                                    &mut current_state,
                                    AgentState::Cancelled,
                                    iteration,
                                    &mut state_history,
                                    &events,
                                );
                                emit_finished(
                                    &events,
                                    AgentStopReason::Cancelled,
                                    iteration,
                                    tool_records.len(),
                                    total_prompt_tokens,
                                    total_completion_tokens,
                                    run_started,
                                );
                                return Err(OrnessError::Cancelled);
                            }
                            Err(err) => {
                                let recovery_kind = match &err {
                                    OrnessError::ToolNotFound { .. } => {
                                        Some(RecoveryKind::UnknownTool)
                                    }
                                    OrnessError::ToolValidation { .. } => {
                                        Some(RecoveryKind::InvalidArguments)
                                    }
                                    OrnessError::PermissionDenied { .. } => {
                                        Some(RecoveryKind::PermissionDenied)
                                    }
                                    OrnessError::ApprovalDenied { .. } => {
                                        Some(RecoveryKind::ApprovalDenied)
                                    }
                                    _ => None,
                                };
                                if let Some(kind) = recovery_kind {
                                    emit(
                                        &events,
                                        AgentEvent::RecoveryTriggered {
                                            iteration,
                                            kind,
                                            message: err.to_string(),
                                        },
                                    );
                                }
                                let err_summary = err.to_string();
                                let err_body = format!(
                                    "{err_summary}\nAvailable tools: [{}].",
                                    tool_names.join(", ")
                                );
                                let (obs, truncated) = format_tool_observation(
                                    &call.name,
                                    false,
                                    false,
                                    &err_body,
                                    obs_byte_cap,
                                );
                                push_observation(&mut messages, origin, &call, obs);
                                emit(
                                    &events,
                                    AgentEvent::ToolCallCompleted {
                                        iteration,
                                        tool_name: call.name.clone(),
                                        summary: err_summary.clone(),
                                        truncated,
                                        duration_ms: elapsed_ms,
                                        ok: false,
                                    },
                                );
                                tool_records.push(ToolCallRecord {
                                    iteration,
                                    tool_name: call.name,
                                    arguments: call.arguments,
                                    origin,
                                    ok: false,
                                    summary: err_summary,
                                    truncated,
                                    duration_ms: elapsed_ms,
                                });
                            }
                        }
                    }
                }
            }
        }

        transition(
            &mut current_state,
            AgentState::Failed,
            max_iterations,
            &mut state_history,
            &events,
        );
        emit_finished(
            &events,
            AgentStopReason::MaxIterationsReached,
            max_iterations,
            tool_records.len(),
            total_prompt_tokens,
            total_completion_tokens,
            run_started,
        );
        Err(OrnessError::AgentLimitExceeded {
            reason: format!("reached max_iterations ({max_iterations}) without a final answer"),
        })
    }

    async fn execute_step_with_retry(
        &self,
        request: ChatRequest,
        step_timeout: Duration,
        iteration: u32,
        cancel: &CancellationToken,
        events: &Option<mpsc::UnboundedSender<AgentEvent>>,
    ) -> Result<ChatResponse> {
        let mut last_err: Option<OrnessError> = None;

        for attempt in 0..=MAX_TRANSIENT_STEP_RETRIES {
            if cancel.is_cancelled() {
                return Err(OrnessError::Cancelled);
            }
            if step_timeout.is_zero() {
                return Err(OrnessError::Timeout {
                    secs: 0,
                    context: "agent step timeout".to_string(),
                });
            }

            let step_cancel = cancel.child_token();
            let stream_fut =
                self.collect_step_stream(request.clone(), iteration, step_cancel.clone(), events);

            let res = tokio::select! {
                _ = cancel.cancelled() => {
                    step_cancel.cancel();
                    return Err(OrnessError::Cancelled);
                }
                timed = tokio::time::timeout(step_timeout, stream_fut) => match timed {
                    Ok(inner) => inner,
                    Err(_) => {
                        step_cancel.cancel();
                        return Err(OrnessError::Timeout {
                            secs: step_timeout.as_secs().max(1),
                            context: format!("agent step {iteration}"),
                        });
                    }
                }
            };

            match res {
                Ok(resp) => return Ok(resp),
                Err(OrnessError::Cancelled) => return Err(OrnessError::Cancelled),
                Err(err) if err.is_retryable() && attempt < MAX_TRANSIENT_STEP_RETRIES => {
                    let delay_ms = 100_u64.saturating_mul(1_u64 << attempt.min(3));
                    debug!(
                        iteration,
                        attempt = attempt + 1,
                        delay_ms,
                        error = %err,
                        "retrying transient inference step failure"
                    );
                    emit(
                        events,
                        AgentEvent::RecoveryTriggered {
                            iteration,
                            kind: RecoveryKind::TransientProviderError,
                            message: format!("retry {}: {err}", attempt + 1),
                        },
                    );
                    last_err = Some(err);
                    tokio::select! {
                        _ = cancel.cancelled() => return Err(OrnessError::Cancelled),
                        _ = tokio::time::sleep(Duration::from_millis(delay_ms)) => {}
                    }
                }
                Err(err) => return Err(err),
            }
        }

        Err(last_err.unwrap_or_else(|| OrnessError::ProviderProtocol {
            provider: self.provider.id().to_string(),
            message: "exhausted transient step retries".to_string(),
        }))
    }

    async fn collect_step_stream(
        &self,
        request: ChatRequest,
        iteration: u32,
        cancel: CancellationToken,
        events: &Option<mpsc::UnboundedSender<AgentEvent>>,
    ) -> Result<ChatResponse> {
        let mut stream = self.provider.chat_stream(request, cancel).await?;
        let mut thinking = String::new();
        let mut content = String::new();
        let mut tool_calls = Vec::new();
        let mut meta: Option<CompletionMeta> = None;

        while let Some(item) = stream.next().await {
            match item? {
                StreamEvent::ThinkingDelta(delta) => {
                    thinking.push_str(&delta);
                    emit(
                        events,
                        AgentEvent::ThinkingDelta {
                            iteration,
                            text: delta,
                        },
                    );
                }
                StreamEvent::ContentDelta(delta) => {
                    content.push_str(&delta);
                }
                StreamEvent::ToolCalls(calls) => {
                    tool_calls.extend(calls);
                }
                StreamEvent::Done(done_meta) => {
                    meta = Some(done_meta);
                }
            }
        }

        let meta = meta.ok_or_else(|| OrnessError::ProviderProtocol {
            provider: self.provider.id().to_string(),
            message: "stream ended without completion metadata".to_string(),
        })?;

        let finish_reason = if !tool_calls.is_empty() && meta.finish_reason == FinishReason::Stop {
            FinishReason::ToolCalls
        } else {
            meta.finish_reason
        };

        Ok(ChatResponse {
            message: ChatMessage {
                role: Role::Assistant,
                content,
                thinking: (!thinking.is_empty()).then_some(thinking),
                tool_calls,
                tool_call_id: None,
                name: None,
            },
            meta: CompletionMeta {
                finish_reason,
                ..meta
            },
        })
    }
}

fn push_observation(
    messages: &mut Vec<ChatMessage>,
    origin: ToolCallOrigin,
    call: &ToolCall,
    observation: String,
) {
    match origin {
        ToolCallOrigin::Native => {
            let mut msg = ChatMessage::tool(&call.name, observation);
            msg.tool_call_id = call.id.clone();
            messages.push(msg);
        }
        ToolCallOrigin::TextStructured => {
            messages.push(ChatMessage::user(observation));
        }
    }
}

fn bound_text_tokens(text: &str, max_tokens: u32) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() || max_tokens == 0 {
        return String::new();
    }
    if estimate_tokens(trimmed) <= max_tokens {
        return trimmed.to_string();
    }
    let mut current = trimmed.to_string();
    let mut byte_cap = (max_tokens as usize).saturating_mul(4).max(32);
    while estimate_tokens(&current) > max_tokens && byte_cap >= 16 {
        current = truncate_utf8_bytes(&current, byte_cap).0;
        if estimate_tokens(&current) <= max_tokens {
            break;
        }
        byte_cap = byte_cap.saturating_mul(3) / 4;
    }
    current
}

fn trim_prior_history(history: &[ChatMessage], history_budget: u32) -> Vec<ChatMessage> {
    let mut remaining = history_budget;
    let mut kept_rev = Vec::new();
    for msg in history.iter().rev() {
        let cost = msg.estimated_tokens();
        if cost <= remaining {
            remaining = remaining.saturating_sub(cost);
            kept_rev.push(msg.clone());
        } else {
            break;
        }
    }
    kept_rev.reverse();
    kept_rev
}

fn transition(
    current: &mut AgentState,
    next: AgentState,
    iteration: u32,
    history: &mut Vec<AgentState>,
    events: &Option<mpsc::UnboundedSender<AgentEvent>>,
) {
    let from = *current;
    *current = next;
    history.push(next);
    emit(
        events,
        AgentEvent::StateChanged {
            iteration,
            from,
            to: next,
        },
    );
}

fn emit(events: &Option<mpsc::UnboundedSender<AgentEvent>>, event: AgentEvent) {
    if let Some(tx) = events {
        let _ = tx.send(event);
    }
}

fn emit_finished(
    events: &Option<mpsc::UnboundedSender<AgentEvent>>,
    stop_reason: AgentStopReason,
    iterations: u32,
    tool_calls_count: usize,
    total_prompt_tokens: u64,
    total_completion_tokens: u64,
    started: Instant,
) {
    emit(
        events,
        AgentEvent::Finished {
            summary: AgentRunSummary {
                stop_reason,
                iterations,
                tool_calls_count,
                total_prompt_tokens,
                total_completion_tokens,
                total_duration_ms: started.elapsed().as_millis() as u64,
            },
        },
    );
}
