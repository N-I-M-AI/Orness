use std::sync::Arc;

use orness_agent::ReviewScope;
use orness_core::{
    InferenceProvider, ModelProfileRegistry, OrnessError, PermissionMode, ToolAccess,
};
use orness_git::{GitClient, GitDiffRequest};
use orness_security::redact_secrets;
use orness_tools::WorkspacePolicy;
use tokio_util::sync::CancellationToken;

use crate::app::{NoticeTone, TranscriptEntry};
use crate::input::SLASH_COMMANDS;
use crate::session::ChatSession;

/// Result of dispatching a slash command inside [`crate::TuiApp`].
#[derive(Debug)]
pub enum SlashAction {
    /// Append informational/output entries to the transcript.
    Entries(Vec<TranscriptEntry>),
    /// Clear the conversation history & transcript viewport.
    ClearTranscript(TranscriptEntry),
    /// Run a one-shot bounded agent turn for the provided goal.
    LaunchAgentGoal(String),
    /// Run strictly read-only planning mode for the provided goal.
    LaunchPlan(String),
    /// Run strictly read-only review mode over the target diff or files.
    LaunchReview {
        scope: ReviewScope,
        focus: Option<String>,
    },
    /// Run bounded test-driven repair loop (`detect -> patch -> verify`).
    LaunchRepair {
        command: String,
        goal: Option<String>,
    },
    /// Spawn an async command task (e.g., `/models`, `/model <name>`, `/diff`).
    Async(AsyncSlashJob),
    /// Exit the TUI cleanly.
    Exit,
}

/// Async slash command operations that query the provider or invoke `git`.
#[derive(Debug, Clone)]
pub enum AsyncSlashJob {
    SwitchModel { selector: String },
    ListModels,
    Diff { scope: String },
}

/// Dispatches synchronous slash commands immediately or returns an [`AsyncSlashJob`]
/// for provider/Git queries.
pub fn dispatch_slash_command(
    input: &str,
    provider: &Arc<dyn InferenceProvider>,
    registry: &ModelProfileRegistry,
    session: &mut ChatSession,
) -> SlashAction {
    let mut parts = input.split_whitespace();
    let cmd = parts.next().unwrap_or("");
    let arg = parts.next();

    match cmd {
        "/exit" | "/quit" => SlashAction::Exit,
        "/help" => {
            let mut lines = vec!["ORNESS Commands (Phase 1–6):".to_string()];
            for spec in SLASH_COMMANDS {
                lines.push(format!("  {:<42} {}", spec.usage, spec.summary));
            }
            lines.push(String::new());
            lines.push("Keyboard Shortcuts:".to_string());
            lines.push("  Enter               Submit prompt".to_string());
            lines.push("  Alt+Enter / Ctrl+J  Insert newline (multi-line prompt)".to_string());
            lines.push("  Tab                 Autocomplete slash command".to_string());
            lines.push("  Up / Down           Prompt history (or move lines)".to_string());
            lines.push("  PgUp / PgDn / End   Scroll conversation viewport".to_string());
            lines.push("  Ctrl+T              Toggle <think> reasoning blocks".to_string());
            lines.push(
                "  Ctrl+B              Toggle side/overlay drawer (Context / Diff / Help)"
                    .to_string(),
            );
            lines.push("  F1 / F3 / F4        Open Help / Context / Diff drawer".to_string());
            lines.push(
                "  Ctrl+C              Cancel active generation/agent (twice to exit)".to_string(),
            );
            SlashAction::Entries(vec![TranscriptEntry::notice(
                NoticeTone::Info,
                "Help",
                lines.join("\n"),
            )])
        }
        "/tools" => {
            let tool_reg = session.tool_registry();
            let mode = session.permission_mode;
            let mut lines = Vec::new();
            for tool in tool_reg.list() {
                let access = tool.access();
                let is_mcp = tool.name().starts_with("mcp:");
                let status = match (access, mode) {
                    (ToolAccess::ReadOnly, _) => "allowed",
                    (_, PermissionMode::ReadOnly) => {
                        if matches!(tool.name(), "git_branch" | "git_checkpoint") {
                            "list-only"
                        } else {
                            "denied"
                        }
                    }
                    (_, PermissionMode::Review) => "approval",
                    (_, PermissionMode::WorkspaceAuto) => {
                        if is_mcp {
                            "approval*"
                        } else {
                            "auto*"
                        }
                    }
                };
                lines.push(format!(
                    "  {:<24} [{:<9}] {:<10} {}",
                    tool.name(),
                    access,
                    status,
                    tool.description()
                ));
            }
            if mode == PermissionMode::WorkspaceAuto {
                lines.push(
                    "  * destructive actions and approval-gated MCP tools still require explicit approval"
                        .to_string(),
                );
            }
            SlashAction::Entries(vec![TranscriptEntry::notice(
                NoticeTone::Info,
                format!(
                    "Registered Tools ({} total · mode: {mode})",
                    tool_reg.list().len()
                ),
                lines.join("\n"),
            )])
        }
        "/permissions" => match arg {
            None => {
                let grants = session.permission_policy.session_grants();
                let body = format!(
                    "mode:           {}\nsession grants: {}\nenforcement:    application-layer only (no OS-level sandboxing)",
                    session.permission_mode,
                    if grants.is_empty() {
                        "none".to_string()
                    } else {
                        grants.join(", ")
                    }
                );
                SlashAction::Entries(vec![TranscriptEntry::notice(
                    NoticeTone::Info,
                    "Permission Policy",
                    body,
                )])
            }
            Some("reset") | Some("clear") => {
                session.permission_policy.clear_session_grants();
                SlashAction::Entries(vec![TranscriptEntry::notice(
                    NoticeTone::Ok,
                    "Permissions",
                    "Cleared cached session approvals.".to_string(),
                )])
            }
            Some(raw_mode) => match raw_mode.parse::<PermissionMode>() {
                Ok(mode) => {
                    session.set_permission_mode(mode);
                    SlashAction::Entries(vec![TranscriptEntry::notice(
                        NoticeTone::Ok,
                        "Permissions",
                        format!("Permission mode set to '{mode}'."),
                    )])
                }
                Err(err) => SlashAction::Entries(vec![TranscriptEntry::notice(
                    NoticeTone::Error,
                    "Permissions",
                    err.to_string(),
                )]),
            },
        },
        "/diff" => {
            let scope = arg.unwrap_or("all").to_string();
            SlashAction::Async(AsyncSlashJob::Diff { scope })
        }
        "/undo" => match WorkspacePolicy::new(&session.workspace_root) {
            Ok(policy) => {
                let outcome = session
                    .undo_history
                    .lock()
                    .map_err(|_| {
                        OrnessError::InvalidArgument("undo history lock poisoned".to_string())
                    })
                    .and_then(|mut h| h.undo_last(&policy));
                match outcome {
                    Ok(u) => SlashAction::Entries(vec![TranscriptEntry::notice(
                        NoticeTone::Ok,
                        "Undo",
                        format!(
                            "Undid #{} ({} {}): {}",
                            u.record_id, u.operation, u.path, u.restored
                        ),
                    )]),
                    Err(err) => SlashAction::Entries(vec![TranscriptEntry::notice(
                        NoticeTone::Warn,
                        "Undo",
                        err.to_string(),
                    )]),
                }
            }
            Err(err) => SlashAction::Entries(vec![TranscriptEntry::notice(
                NoticeTone::Error,
                "Undo",
                err.to_string(),
            )]),
        },
        "/agent" => {
            let rest = input.strip_prefix("/agent").unwrap_or("").trim();
            match rest {
                "" => {
                    session.agent_mode = !session.agent_mode;
                    SlashAction::Entries(vec![TranscriptEntry::notice(
                        NoticeTone::Ok,
                        "Agent Mode",
                        format!(
                            "Agent mode is now {}.",
                            if session.agent_mode {
                                "ON"
                            } else {
                                "OFF (chat)"
                            }
                        ),
                    )])
                }
                "on" => {
                    session.agent_mode = true;
                    SlashAction::Entries(vec![TranscriptEntry::notice(
                        NoticeTone::Ok,
                        "Agent Mode",
                        "Agent mode is now ON.".to_string(),
                    )])
                }
                "off" => {
                    session.agent_mode = false;
                    SlashAction::Entries(vec![TranscriptEntry::notice(
                        NoticeTone::Ok,
                        "Agent Mode",
                        "Agent mode is now OFF (chat).".to_string(),
                    )])
                }
                goal => SlashAction::LaunchAgentGoal(goal.to_string()),
            }
        }
        "/clear" => {
            session.clear_history();
            SlashAction::ClearTranscript(TranscriptEntry::notice(
                NoticeTone::Ok,
                "Cleared",
                "Conversation history cleared.".to_string(),
            ))
        }
        "/model" => match arg {
            None => SlashAction::Entries(vec![TranscriptEntry::notice(
                NoticeTone::Info,
                "Model",
                format!(
                    "Current model: {} (profile: {}, ctx: {})",
                    session.backend_model, session.profile.id, session.budget.context_window
                ),
            )]),
            Some(selector) => SlashAction::Async(AsyncSlashJob::SwitchModel {
                selector: selector.to_string(),
            }),
        },
        "/models" => SlashAction::Async(AsyncSlashJob::ListModels),
        "/profile" => {
            let mut lines = Vec::new();
            for p in registry.list() {
                let marker = if p.id == session.profile.id { " *" } else { "" };
                lines.push(format!(
                    "{} ({}){marker}\n  arch: {} · params: {} · quant: {}\n  context: {} default / {} native · protocol: {:?} · thinking: {}\n  params: temp={:?} top_p={:?} top_k={:?} max_tokens={:?}\n  default tag: {}\n  hardware: {}",
                    p.id,
                    p.display_name,
                    p.architecture,
                    p.parameter_count,
                    p.quantization,
                    p.default_context_window,
                    p.native_context_window,
                    p.tool_call_protocol,
                    p.supports_thinking,
                    p.default_params.temperature,
                    p.default_params.top_p,
                    p.default_params.top_k,
                    p.default_params.max_tokens,
                    p.default_ollama_tag,
                    p.hardware.notes,
                ));
            }
            SlashAction::Entries(vec![TranscriptEntry::notice(
                NoticeTone::Info,
                "Model Profiles",
                lines.join("\n\n"),
            )])
        }
        "/context" => {
            let (used, limit, pct) = session.estimated_context_usage();
            let b = &session.budget;
            let body = format!(
                "estimated used: {used} / {limit} tokens ({pct:.1}%)\n\
                 system={} user={} repo={} tools={} results={} history={} reserve={}",
                b.system_tokens,
                b.user_tokens,
                b.repo_tokens,
                b.tool_definitions_tokens,
                b.tool_results_tokens,
                b.history_tokens,
                b.response_reserve_tokens
            );
            SlashAction::Entries(vec![TranscriptEntry::notice(
                NoticeTone::Info,
                "Context Budget",
                body,
            )])
        }
        "/status" => {
            let undo_count = session
                .undo_history
                .lock()
                .map(|h| h.records().len())
                .unwrap_or(0);
            let mem_path = session
                .memory_store
                .as_ref()
                .and_then(|s| s.lock().ok().map(|g| g.path_label().to_string()))
                .unwrap_or_else(|| "disabled".to_string());
            let instr = session
                .workspace_instructions
                .as_ref()
                .map(|i| format!("{} ({} tok)", i.path, i.estimated_tokens))
                .unwrap_or_else(|| "none".to_string());
            let tool_count = session.tool_registry().list().len();
            let mcp_summary = match &session.mcp_manager {
                Some(mgr) => format!(
                    "{} connected / {} configured ({} tool(s))",
                    mgr.connected_count(),
                    mgr.statuses().len(),
                    mgr.discovered_tools().len()
                ),
                None => format!("inactive ({} configured)", session.mcp_config.servers.len()),
            };
            let route_line = match &session.last_route {
                Some(r) => format!(
                    "{} -> {} (profile: {}{})",
                    r.role,
                    r.backend_model,
                    r.profile_id,
                    if r.used_fallback { ", fallback" } else { "" }
                ),
                None => session.routing.format_summary(&session.backend_model),
            };
            let body = format!(
                "provider:   {} ({})\n\
                 model:      {} (profile: {})\n\
                 routing:    {route_line}\n\
                 mode:       {}\n\
                 session_id: {}\n\
                 agent_mode: {} ({tool_count} tools · undo={undo_count})\n\
                 mcp:        {mcp_summary}\n\
                 memory:     {mem_path}\n\
                 ORNESS.md:  {instr}\n\
                 workspace:  {}\n\
                 turns:      {}\n\
                 tokens:     {} prompt / {} completion\n\
                 history:    {} message(s)",
                provider.display_name(),
                provider.endpoint(),
                session.backend_model,
                session.profile.id,
                session.permission_mode,
                session.session_id,
                if session.agent_mode { "on" } else { "off" },
                session.workspace_root.display(),
                session.turn_count,
                session.cumulative_prompt_tokens,
                session.cumulative_completion_tokens,
                session.history.len()
            );
            SlashAction::Entries(vec![TranscriptEntry::notice(
                NoticeTone::Info,
                "Session Status",
                body,
            )])
        }
        "/settings" => {
            let routing_summary = session.routing.format_summary(&session.backend_model);
            let body = format!(
                "Generation:\n\
                 \x20 stream={} show_thinking={} think_flag={:?}\n\
                 \x20 temp={:?} top_p={:?} top_k={:?} min_p={:?} repeat_penalty={:?} max_tokens={:?} num_ctx={:?}\n\
                 Routing:\n\
                 \x20 {routing_summary}\n\
                 Agent:\n\
                 \x20 protocol={:?} max_iter={} max_calls/turn={} repair_attempts={} step={}s total={}s tool={}s max_tokens={}\n\
                 MCP:\n\
                 \x20 enabled={} servers={} default_timeout={}s max_output={} bytes (application-layer approval gating; no OS sandboxing)\n\
                 Terminal:\n\
                 \x20 default_timeout={}s max_timeout={}s max_output={} bytes\n\
                 Context & Memory:\n\
                 \x20 repo_context={} memory_enabled={} instr_max_tok={} auto_compact={}%",
                session.stream,
                session.show_thinking,
                session.enable_thinking,
                session.params.temperature,
                session.params.top_p,
                session.params.top_k,
                session.params.min_p,
                session.params.repeat_penalty,
                session.params.max_tokens,
                session.params.num_ctx,
                session.profile.tool_call_protocol,
                session.agent_config.max_iterations,
                session.agent_config.max_tool_calls_per_turn,
                session.agent_config.max_repair_attempts,
                session.agent_config.step_timeout_secs,
                session.agent_config.total_timeout_secs,
                session.agent_config.tool_timeout_secs,
                session.agent_config.max_total_tokens,
                session.mcp_config.enabled,
                session.mcp_config.servers.len(),
                session.mcp_config.default_timeout_secs,
                session.mcp_config.max_output_bytes,
                session.terminal_config.default_timeout_secs,
                session.terminal_config.max_timeout_secs,
                session.terminal_config.max_output_bytes,
                session.inject_repo_context,
                session.memory_store.is_some(),
                session.memory_config.instructions_max_tokens,
                session.memory_config.auto_compact_threshold_pct,
            );
            SlashAction::Entries(vec![TranscriptEntry::notice(
                NoticeTone::Info,
                "Settings",
                body,
            )])
        }
        "/memory" => SlashAction::Entries(vec![handle_memory_command(input, session)]),
        "/compact" => match session.compact_history() {
            Ok(result) if result.compacted_messages > 0 => {
                SlashAction::Entries(vec![TranscriptEntry::notice(
                    NoticeTone::Ok,
                    "Compacted",
                    format!(
                        "Compacted {} older message(s): {} -> {} estimated tokens ({} message(s) remaining).",
                        result.compacted_messages,
                        result.tokens_before,
                        result.tokens_after,
                        session.history.len()
                    ),
                )])
            }
            Ok(result) => SlashAction::Entries(vec![TranscriptEntry::notice(
                NoticeTone::Info,
                "Compact",
                format!(
                    "History is already compact ({} message(s), ~{} tokens).",
                    session.history.len(),
                    result.tokens_after
                ),
            )]),
            Err(err) => SlashAction::Entries(vec![TranscriptEntry::notice(
                NoticeTone::Error,
                "Compact",
                err.to_string(),
            )]),
        },
        "/resume" => SlashAction::Entries(vec![handle_resume_command(arg, session)]),
        "/plan" => {
            let rest = input.strip_prefix("/plan").unwrap_or("").trim();
            if rest.is_empty() {
                if let Some(plan) = &session.last_plan {
                    SlashAction::Entries(vec![TranscriptEntry::notice(
                        NoticeTone::Info,
                        "Last Structured Plan",
                        plan.render_markdown(),
                    )])
                } else {
                    SlashAction::Entries(vec![TranscriptEntry::notice(
                        NoticeTone::Info,
                        "Plan Mode",
                        "Usage: /plan <goal>\nExplores the workspace strictly read-only and produces a numbered implementation plan before any edits.".to_string(),
                    )])
                }
            } else {
                SlashAction::LaunchPlan(rest.to_string())
            }
        }
        "/review" => {
            let rest = input.strip_prefix("/review").unwrap_or("").trim();
            let scope = ReviewScope::parse_arg((!rest.is_empty()).then_some(rest));
            SlashAction::LaunchReview { scope, focus: None }
        }
        "/repair" => {
            let rest = input.strip_prefix("/repair").unwrap_or("").trim();
            if rest.is_empty() {
                SlashAction::Entries(vec![TranscriptEntry::notice(
                    NoticeTone::Info,
                    "Test-Driven Repair",
                    "Usage: /repair <test_command>\nRuns a bounded detect -> patch -> verify loop respecting permissions, approvals, timeouts, and token budgets.".to_string(),
                )])
            } else {
                SlashAction::LaunchRepair {
                    command: rest.to_string(),
                    goal: None,
                }
            }
        }
        "/mcp" => SlashAction::Entries(vec![handle_mcp_command(arg, session)]),
        other => SlashAction::Entries(vec![TranscriptEntry::notice(
            NoticeTone::Warn,
            "Unknown Command",
            format!("Unknown command '{other}'. Type /help for available commands."),
        )]),
    }
}

/// Runs an [`AsyncSlashJob`] off the UI loop and returns entries (and optional model switch).
pub async fn run_async_slash_job(
    job: AsyncSlashJob,
    provider: Arc<dyn InferenceProvider>,
    registry: ModelProfileRegistry,
    session_snapshot: ChatSession,
) -> (
    Vec<TranscriptEntry>,
    Option<(orness_core::ModelProfile, String)>,
) {
    match job {
        AsyncSlashJob::SwitchModel { selector } => {
            let profile = registry.resolve(&selector).clone();
            let installed = provider.list_models().await.unwrap_or_default();
            let matched = registry.match_installed_model(&profile, &selector, &installed);
            let msg = if matched.installed || provider.id() == "mock" {
                TranscriptEntry::notice(
                    NoticeTone::Ok,
                    "Model Switched",
                    format!(
                        "Switched to '{}' (profile '{}', ctx {}).",
                        matched.backend_model, profile.id, profile.default_context_window
                    ),
                )
            } else {
                TranscriptEntry::notice(
                    NoticeTone::Warn,
                    "Model Switched (Not Installed)",
                    format!(
                        "Switched to '{}' (profile '{}'), not currently installed. {}",
                        matched.backend_model,
                        profile.id,
                        matched
                            .pull_hint
                            .as_deref()
                            .map(|h| format!("Hint: {h}"))
                            .unwrap_or_default()
                    ),
                )
            };
            (vec![msg], Some((profile, matched.backend_model)))
        }
        AsyncSlashJob::ListModels => match provider.list_models().await {
            Ok(models) if models.is_empty() => {
                let mut lines = vec!["No models installed on this provider.".to_string()];
                for id in ["nim-2-coder", "nim-3-coder"] {
                    if let Some(p) = registry.get(id) {
                        lines.push(format!("  {:<14} {}", p.id, p.pull_hint()));
                    }
                }
                (
                    vec![TranscriptEntry::notice(
                        NoticeTone::Info,
                        format!("Installed Models ({})", provider.display_name()),
                        lines.join("\n"),
                    )],
                    None,
                )
            }
            Ok(models) => {
                let mut lines = Vec::new();
                for m in &models {
                    let p = registry.resolve(&m.name);
                    let size = m
                        .size_bytes
                        .map(|b| format!("{:.1} GiB", b as f64 / (1024.0 * 1024.0 * 1024.0)))
                        .unwrap_or_else(|| "-".to_string());
                    let quant = m.quantization_level.as_deref().unwrap_or("-");
                    lines.push(format!(
                        "  {:<42} profile={:<13} quant={:<7} size={size}",
                        m.name, p.id, quant
                    ));
                }
                (
                    vec![TranscriptEntry::notice(
                        NoticeTone::Info,
                        format!(
                            "Installed Models ({} @ {})",
                            provider.display_name(),
                            provider.endpoint()
                        ),
                        lines.join("\n"),
                    )],
                    None,
                )
            }
            Err(err) => (
                vec![TranscriptEntry::notice(
                    NoticeTone::Error,
                    "Models",
                    err.to_string(),
                )],
                None,
            ),
        },
        AsyncSlashJob::Diff { scope } => {
            let mut entries = Vec::new();
            if matches!(scope.as_str(), "all" | "session") {
                let session_diff = session_snapshot
                    .undo_history
                    .lock()
                    .map(|h| h.combined_diff())
                    .unwrap_or_default();
                if !session_diff.is_empty() {
                    entries.push(TranscriptEntry::DiffBlock {
                        title: "In-Session Edit Diffs".to_string(),
                        diff: redact_secrets(&session_diff),
                    });
                } else if scope == "session" {
                    entries.push(TranscriptEntry::notice(
                        NoticeTone::Info,
                        "Diff",
                        "No in-session edits recorded.".to_string(),
                    ));
                }
            }
            if matches!(scope.as_str(), "all" | "staged") {
                let staged = scope == "staged";
                match WorkspacePolicy::new(&session_snapshot.workspace_root) {
                    Ok(policy) => {
                        let client = GitClient::new(
                            Arc::new(policy),
                            Arc::clone(&session_snapshot.redactor),
                        );
                        match client
                            .diff(
                                &GitDiffRequest {
                                    staged,
                                    ..Default::default()
                                },
                                CancellationToken::new(),
                            )
                            .await
                        {
                            Ok(out) => {
                                if !out.diff.trim().is_empty() {
                                    entries.push(TranscriptEntry::DiffBlock {
                                        title: if staged {
                                            "Git Diff (staged)".to_string()
                                        } else {
                                            "Git Diff (working tree)".to_string()
                                        },
                                        diff: redact_secrets(&out.diff),
                                    });
                                } else {
                                    entries.push(TranscriptEntry::notice(
                                        NoticeTone::Info,
                                        "Diff",
                                        if staged {
                                            "No staged Git changes.".to_string()
                                        } else {
                                            "No working tree Git diff.".to_string()
                                        },
                                    ));
                                }
                            }
                            Err(_) if scope == "all" => {
                                entries.push(TranscriptEntry::notice(
                                    NoticeTone::Info,
                                    "Diff",
                                    "(workspace is not a Git repository)".to_string(),
                                ));
                            }
                            Err(err) => {
                                entries.push(TranscriptEntry::notice(
                                    NoticeTone::Warn,
                                    "Diff",
                                    err.to_string(),
                                ));
                            }
                        }
                    }
                    Err(err) => entries.push(TranscriptEntry::notice(
                        NoticeTone::Error,
                        "Diff",
                        err.to_string(),
                    )),
                }
            }
            (entries, None)
        }
    }
}

fn handle_memory_command(input: &str, session: &ChatSession) -> TranscriptEntry {
    let rest = input.strip_prefix("/memory").unwrap_or("").trim();
    let mut parts = rest.splitn(3, char::is_whitespace);
    let sub = parts.next().unwrap_or("").trim();

    match sub {
        "" | "status" => {
            let mut lines = vec![format!("session_id: {}", session.session_id)];
            match &session.workspace_instructions {
                Some(instr) => lines.push(format!(
                    "ORNESS.md:  {} ({} tok{})",
                    instr.path,
                    instr.estimated_tokens,
                    if instr.truncated { ", truncated" } else { "" }
                )),
                None => lines.push("ORNESS.md:  none detected".to_string()),
            }
            match &session.memory_store {
                Some(store_arc) => match store_arc.lock() {
                    Ok(guard) => match guard.health_check() {
                        Ok(health) => {
                            lines.push(format!(
                                "sqlite_db:  {} (v{}, {} session(s), {} memory note(s))",
                                health.path,
                                health.schema_version,
                                health.session_count,
                                health.memory_count
                            ));
                            if let Ok(mems) = guard.list_memories(&session.workspace_root, 10) {
                                if !mems.is_empty() {
                                    lines.push("workspace memories:".to_string());
                                    for m in mems {
                                        lines.push(format!("  - {}: {}", m.key, m.value));
                                    }
                                }
                            }
                        }
                        Err(err) => return TranscriptEntry::notice(NoticeTone::Error, "Memory", err.to_string()),
                    },
                    Err(_) => {
                        return TranscriptEntry::notice(
                            NoticeTone::Error,
                            "Memory",
                            "memory store lock poisoned".to_string(),
                        );
                    }
                },
                None => lines.push("sqlite_db:  disabled (--no-memory)".to_string()),
            }
            TranscriptEntry::notice(NoticeTone::Info, "Memory & Instructions", lines.join("\n"))
        }
        "instructions" => match &session.workspace_instructions {
            Some(instr) => TranscriptEntry::notice(
                NoticeTone::Info,
                format!("Workspace Instructions ({} · {} tok)", instr.path, instr.estimated_tokens),
                redact_secrets(&instr.content),
            ),
            None => TranscriptEntry::notice(
                NoticeTone::Info,
                "Instructions",
                "No ORNESS.md loaded for this workspace.".to_string(),
            ),
        },
        "list" => match session.require_memory_store() {
            Ok(store_arc) => match store_arc
                .lock()
                .map_err(|_| OrnessError::Memory("memory store lock poisoned".to_string()))
                .and_then(|g| g.list_memories(&session.workspace_root, 25))
            {
                Ok(mems) if mems.is_empty() => TranscriptEntry::notice(
                    NoticeTone::Info,
                    "Project Memories",
                    "No project memories stored for this workspace. Use `/memory set <key> <value>`."
                        .to_string(),
                ),
                Ok(mems) => {
                    let lines: Vec<String> = mems
                        .iter()
                        .map(|m| format!("  {:<20} {}", m.key, m.value))
                        .collect();
                    TranscriptEntry::notice(
                        NoticeTone::Info,
                        format!("Project Memories ({})", mems.len()),
                        lines.join("\n"),
                    )
                }
                Err(err) => TranscriptEntry::notice(NoticeTone::Error, "Memory", err.to_string()),
            },
            Err(err) => TranscriptEntry::notice(NoticeTone::Warn, "Memory", err.to_string()),
        },
        "set" | "add" => {
            let key = parts.next().unwrap_or("").trim();
            let value = parts.next().unwrap_or("").trim();
            if key.is_empty() || value.is_empty() {
                return TranscriptEntry::notice(
                    NoticeTone::Warn,
                    "Memory",
                    "Usage: /memory set <key> <value>".to_string(),
                );
            }
            match session.require_memory_store() {
                Ok(store_arc) => match store_arc
                    .lock()
                    .map_err(|_| OrnessError::Memory("memory store lock poisoned".to_string()))
                    .and_then(|g| g.set_memory(&session.workspace_root, key, value, "user"))
                {
                    Ok(saved) => TranscriptEntry::notice(
                        NoticeTone::Ok,
                        "Memory",
                        format!(
                            "Saved memory '{}' = {} (secret-redacted).",
                            saved.key, saved.value
                        ),
                    ),
                    Err(err) => {
                        TranscriptEntry::notice(NoticeTone::Error, "Memory", err.to_string())
                    }
                },
                Err(err) => TranscriptEntry::notice(NoticeTone::Warn, "Memory", err.to_string()),
            }
        }
        "delete" | "rm" => {
            let key = parts.next().unwrap_or("").trim();
            if key.is_empty() {
                return TranscriptEntry::notice(
                    NoticeTone::Warn,
                    "Memory",
                    "Usage: /memory delete <key>".to_string(),
                );
            }
            match session.require_memory_store() {
                Ok(store_arc) => match store_arc
                    .lock()
                    .map_err(|_| OrnessError::Memory("memory store lock poisoned".to_string()))
                    .and_then(|g| g.delete_memory(&session.workspace_root, key))
                {
                    Ok(true) => TranscriptEntry::notice(
                        NoticeTone::Ok,
                        "Memory",
                        format!("Deleted memory '{key}'."),
                    ),
                    Ok(false) => TranscriptEntry::notice(
                        NoticeTone::Info,
                        "Memory",
                        format!("No memory found for '{key}'."),
                    ),
                    Err(err) => {
                        TranscriptEntry::notice(NoticeTone::Error, "Memory", err.to_string())
                    }
                },
                Err(err) => TranscriptEntry::notice(NoticeTone::Warn, "Memory", err.to_string()),
            }
        }
        other => TranscriptEntry::notice(
            NoticeTone::Warn,
            "Memory",
            format!(
                "Unknown /memory subcommand '{other}'. Use: /memory [status|list|set <k> <v>|delete <k>|instructions]"
            ),
        ),
    }
}

fn handle_resume_command(arg: Option<&str>, session: &mut ChatSession) -> TranscriptEntry {
    let store_arc = match session.require_memory_store() {
        Ok(s) => s,
        Err(err) => return TranscriptEntry::notice(NoticeTone::Warn, "Resume", err.to_string()),
    };

    match arg {
        None => match store_arc
            .lock()
            .map_err(|_| OrnessError::Memory("memory store lock poisoned".to_string()))
            .and_then(|g| g.list_sessions(Some(&session.workspace_root), 15))
        {
            Ok(sessions) if sessions.is_empty() => TranscriptEntry::notice(
                NoticeTone::Info,
                "Sessions",
                "No persisted sessions found for this workspace.".to_string(),
            ),
            Ok(sessions) => {
                let mut lines: Vec<String> = sessions
                    .iter()
                    .map(|s| {
                        let active = if s.id == session.session_id { " *" } else { "" };
                        format!(
                            "  {:<18} turns={:<3} model={:<14} {}{active}",
                            s.id, s.turn_count, s.profile_id, s.title
                        )
                    })
                    .collect();
                lines.push(
                    "Use `/resume <id>` or `/resume latest` to restore a session.".to_string(),
                );
                TranscriptEntry::notice(
                    NoticeTone::Info,
                    format!("Persisted Workspace Sessions ({})", sessions.len()),
                    lines.join("\n"),
                )
            }
            Err(err) => TranscriptEntry::notice(NoticeTone::Error, "Resume", err.to_string()),
        },
        Some(selector) => match store_arc
            .lock()
            .map_err(|_| OrnessError::Memory("memory store lock poisoned".to_string()))
            .and_then(|g| g.resolve_session(selector, Some(&session.workspace_root)))
        {
            Ok(Some(loaded)) => {
                let turns = loaded.record.turn_count;
                let msgs = loaded.messages.len();
                let id = loaded.record.id.clone();
                session.restore_session(loaded);
                TranscriptEntry::notice(
                    NoticeTone::Ok,
                    "Session Resumed",
                    format!("Resumed session '{id}' ({turns} turn(s), {msgs} message(s))."),
                )
            }
            Ok(None) => TranscriptEntry::notice(
                NoticeTone::Warn,
                "Resume",
                format!("No session found matching '{selector}'."),
            ),
            Err(err) => TranscriptEntry::notice(NoticeTone::Error, "Resume", err.to_string()),
        },
    }
}

fn handle_mcp_command(arg: Option<&str>, session: &ChatSession) -> TranscriptEntry {
    let sub = arg.unwrap_or("status").trim().to_ascii_lowercase();
    let Some(mgr) = &session.mcp_manager else {
        let configured = session.mcp_config.servers.len();
        let body = if configured == 0 {
            "No MCP servers configured. Add `[mcp.servers.<name>]` entries in `.orness/config.toml`.\nTrust boundary: application-layer JSON Schema validation, explicit approval gating, secret redaction, and untrusted output isolation (no OS-level sandboxing).".to_string()
        } else {
            format!(
                "MCP client is disabled (--no-mcp or mcp.enabled = false) · {configured} server(s) configured."
            )
        };
        return TranscriptEntry::notice(NoticeTone::Info, "MCP Servers", body);
    };

    match sub.as_str() {
        "" | "status" => {
            let statuses = mgr.statuses();
            if statuses.is_empty() {
                return TranscriptEntry::notice(
                    NoticeTone::Info,
                    "MCP Servers",
                    "No MCP servers configured. Add `[mcp.servers.<name>]` entries in `.orness/config.toml`.".to_string(),
                );
            }
            let mut lines = Vec::new();
            for st in statuses {
                let state = if !st.enabled {
                    "disabled"
                } else if st.connected {
                    "connected"
                } else {
                    "failed"
                };
                let info = st
                    .server_info
                    .as_ref()
                    .map(|i| {
                        format!(
                            "{}{}",
                            i.name,
                            i.version
                                .as_deref()
                                .map(|v| format!(" v{v}"))
                                .unwrap_or_default()
                        )
                    })
                    .unwrap_or_else(|| st.command.clone());
                let approval_tag = if st.require_approval {
                    "approval-gated"
                } else {
                    "workspace-auto-allowed"
                };
                lines.push(format!(
                    "  {:<16} [{:<9}] tools={:<3} ({approval_tag}) · {info}",
                    st.name, state, st.tool_count
                ));
                if let Some(err) = &st.error {
                    lines.push(format!("    error: {}", redact_secrets(err)));
                }
            }
            lines.push(
                "  trust: application-layer approval gating & secret redaction (no OS-level sandboxing)"
                    .to_string(),
            );
            TranscriptEntry::notice(
                NoticeTone::Info,
                format!(
                    "MCP Servers ({} connected / {} total)",
                    mgr.connected_count(),
                    statuses.len()
                ),
                lines.join("\n"),
            )
        }
        "tools" => {
            let discovered = mgr.discovered_tools();
            if discovered.is_empty() {
                return TranscriptEntry::notice(
                    NoticeTone::Info,
                    "MCP Tools",
                    "No external MCP tools currently discovered.".to_string(),
                );
            }
            let lines: Vec<String> = discovered
                .iter()
                .map(|t| format!("  {:<28} {}", t.namespaced_name, t.spec.description))
                .collect();
            TranscriptEntry::notice(
                NoticeTone::Info,
                format!("Discovered MCP Tools ({})", discovered.len()),
                lines.join("\n"),
            )
        }
        other => TranscriptEntry::notice(
            NoticeTone::Warn,
            "MCP",
            format!("Unknown /mcp subcommand '{other}'. Use: /mcp [status|tools]"),
        ),
    }
}
