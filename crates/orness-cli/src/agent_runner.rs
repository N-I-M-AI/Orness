use std::io::{self, Write};
use std::sync::Arc;

use orness_agent::{AgentEngine, AgentEvent, AgentRunConfig};
use orness_core::{InferenceProvider, Result};
use orness_security::{ApprovalHandler, redact_secrets};
use orness_tools::{ToolContext, ToolLimits, ToolRegistry, WorkspacePolicy};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::session::ChatSession;
use crate::theme::Theme;

/// Executes a bounded Phase 3 agent turn with permission gating, approval prompts,
/// observable progress/diff/command telemetry on stderr, and the grounded final answer on stdout.
pub async fn run_agent_turn(
    provider: Arc<dyn InferenceProvider>,
    session: &mut ChatSession,
    goal: &str,
    approval_handler: Arc<dyn ApprovalHandler>,
    cancel: CancellationToken,
    theme: Theme,
) -> Result<()> {
    let policy = Arc::new(WorkspacePolicy::new(&session.workspace_root)?);
    let tool_ctx = ToolContext::new(
        policy,
        ToolLimits::from_agent_config(&session.agent_config),
        Arc::clone(&session.permission_policy),
        approval_handler,
        Arc::clone(&session.redactor),
        Arc::clone(&session.undo_history),
        session.terminal_config.clone(),
        Arc::clone(&session.checkpoints),
    );
    let registry = Arc::new(ToolRegistry::with_phase4_defaults());
    let engine = AgentEngine::new(provider, registry, tool_ctx);

    let run_cfg = AgentRunConfig {
        profile: session.profile.clone(),
        backend_model: session.backend_model.clone(),
        permission_mode: session.permission_mode,
        budget: session.budget,
        generation_overrides: session.params.clone(),
        enable_thinking: session.enable_thinking,
        agent: session.agent_config.clone(),
        prior_history: session.history.clone(),
        workspace_instructions: session.instructions_block(),
        project_memories: session.project_memories_block(128),
        inject_repo_context: session.inject_repo_context,
        auto_compact_threshold_pct: session.memory_config.auto_compact_threshold_pct,
    };

    let (tx, mut rx) = mpsc::unbounded_channel::<AgentEvent>();
    let show_thinking = session.show_thinking;

    let render_task = tokio::spawn(async move {
        let mut stderr = io::stderr();
        let mut in_thinking = false;

        while let Some(ev) = rx.recv().await {
            match ev {
                AgentEvent::IterationStarted {
                    iteration,
                    max_iterations,
                    estimated_prompt_tokens,
                    context_window,
                } => {
                    if in_thinking {
                        let _ = writeln!(stderr, "{}", theme.muted("\n</think>"));
                        in_thinking = false;
                    }
                    let pct = if context_window == 0 {
                        0.0
                    } else {
                        (estimated_prompt_tokens as f32 / context_window as f32) * 100.0
                    };
                    let _ = writeln!(
                        stderr,
                        "{}",
                        theme.muted(&format!(
                            "[agent {iteration}/{max_iterations} · ctx≈{estimated_prompt_tokens}/{context_window} ({pct:.0}%)]"
                        ))
                    );
                }
                AgentEvent::ThinkingDelta { text, .. } if show_thinking => {
                    if !in_thinking {
                        let _ = write!(stderr, "{}", theme.muted("<think>\n"));
                        in_thinking = true;
                    }
                    let _ = write!(stderr, "{}", theme.muted(&text));
                    let _ = stderr.flush();
                }
                AgentEvent::ToolCallRequested { call, origin, .. } => {
                    if in_thinking {
                        let _ = writeln!(stderr, "{}", theme.muted("\n</think>"));
                        in_thinking = false;
                    }
                    let safe_args = redact_secrets(&call.arguments.to_string());
                    let _ = writeln!(
                        stderr,
                        "{} {} {} {}",
                        theme.violet("▸"),
                        theme.text(&call.name),
                        theme.muted(&safe_args),
                        theme.muted(&format!("({origin:?})"))
                    );
                }
                AgentEvent::ApprovalDecided {
                    tool_name,
                    decision,
                    ..
                } => {
                    let _ = writeln!(
                        stderr,
                        "  {}",
                        theme.muted(&format!("[approval:{decision}] {tool_name}"))
                    );
                }
                AgentEvent::DiffPreview {
                    path,
                    additions,
                    deletions,
                    ..
                } => {
                    let _ = writeln!(
                        stderr,
                        "  {}",
                        theme.muted(&format!("[diff] {path} (+{additions} -{deletions})"))
                    );
                }
                AgentEvent::CommandExecuted {
                    command,
                    cwd,
                    exit_code,
                    duration_ms,
                    truncated,
                    ..
                } => {
                    let exit = exit_code
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "signal".to_string());
                    let trunc = if truncated { " · truncated" } else { "" };
                    let _ = writeln!(
                        stderr,
                        "  {}",
                        theme.muted(&format!(
                            "[cmd] $ {} (cwd={cwd}, exit={exit}, {duration_ms}ms{trunc})",
                            redact_secrets(&command)
                        ))
                    );
                }
                AgentEvent::ToolCallCompleted {
                    tool_name,
                    summary,
                    truncated,
                    duration_ms,
                    ok,
                    ..
                } => {
                    let badge = if ok {
                        theme.ok("✓")
                    } else {
                        theme.err("✗")
                    };
                    let trunc_tag = if truncated { " · truncated" } else { "" };
                    let _ = writeln!(
                        stderr,
                        "  {badge} {tool_name}: {} · {duration_ms}ms{trunc_tag}",
                        redact_secrets(&summary)
                    );
                }
                AgentEvent::RecoveryTriggered { kind, message, .. } => {
                    if in_thinking {
                        let _ = writeln!(stderr, "{}", theme.muted("\n</think>"));
                        in_thinking = false;
                    }
                    let _ = writeln!(
                        stderr,
                        "{}",
                        theme.warn(&format!("  [recovery:{kind}] {}", redact_secrets(&message)))
                    );
                }
                AgentEvent::ContextInjected {
                    indexed_files,
                    total_symbols,
                    selected_files,
                    repo_tokens,
                    instructions_tokens,
                    memory_tokens,
                } => {
                    let _ = writeln!(
                        stderr,
                        "{}",
                        theme.muted(&format!(
                            "[context] indexed {indexed_files} file(s), {total_symbols} symbol(s) · selected {selected_files} ({repo_tokens} tok) · instructions={instructions_tokens} tok · memory={memory_tokens} tok"
                        ))
                    );
                }
                AgentEvent::ContextCompacted {
                    compacted_messages,
                    tokens_before,
                    tokens_after,
                    ..
                } => {
                    let _ = writeln!(
                        stderr,
                        "{}",
                        theme.warn(&format!(
                            "  [context] compacted {compacted_messages} older message(s) ({tokens_before} -> {tokens_after} tok)"
                        ))
                    );
                }
                AgentEvent::ContextTrimmed {
                    dropped_messages, ..
                } => {
                    let _ = writeln!(
                        stderr,
                        "{}",
                        theme.warn(&format!(
                            "  [context] trimmed {dropped_messages} older message(s) to fit budget"
                        ))
                    );
                }
                AgentEvent::ApprovalRequested { .. }
                | AgentEvent::StateChanged { .. }
                | AgentEvent::ThinkingDelta { .. }
                | AgentEvent::AssistantDelta { .. }
                | AgentEvent::StepCompleted { .. }
                | AgentEvent::Finished { .. } => {}
            }
        }

        if in_thinking {
            let _ = writeln!(stderr, "{}", theme.muted("\n</think>"));
        }
        let _ = stderr.flush();
    });

    let result = engine.run(goal, &run_cfg, cancel, Some(tx)).await;
    let _ = render_task.await;

    let agent_result = result?;
    println!("{}", agent_result.final_answer);
    eprintln!(
        "{}",
        theme.muted(&format!(
            "[agent {} · {} iter(s) · {} tool(s) · in:{} out:{} · {}ms]",
            agent_result.stop_reason,
            agent_result.iterations,
            agent_result.tool_calls.len(),
            agent_result.total_prompt_tokens,
            agent_result.total_completion_tokens,
            agent_result.total_duration_ms
        ))
    );

    session.record_agent_turn(goal, &agent_result);
    Ok(())
}
