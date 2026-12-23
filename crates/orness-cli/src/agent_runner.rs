use std::io::{self, Write};
use std::sync::Arc;

use orness_agent::{
    AgentEngine, AgentEvent, AgentMode, AgentRunConfig, RepairConfig, RepairEvent, ReviewScope,
};
use orness_core::{InferenceProvider, ModelProfileRegistry, PermissionMode, Result, TaskRole};
use orness_security::{ApprovalHandler, redact_secrets};
use orness_tools::{ToolContext, ToolLimits, WorkspacePolicy};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::session::ChatSession;
use crate::theme::Theme;

/// Executes a bounded agent turn with permission gating, approval prompts, model routing,
/// MCP tool integration, observable stderr telemetry, and the grounded final answer on stdout.
pub async fn run_agent_turn(
    provider: Arc<dyn InferenceProvider>,
    registry: &ModelProfileRegistry,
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
    let tool_registry = Arc::new(session.tool_registry());
    let engine = AgentEngine::new(provider, tool_registry, tool_ctx);

    let (routed_profile, routed_model, route) =
        session.resolve_model_for_role(TaskRole::Coding, registry);
    session.last_route = Some(route.clone());
    if session.routing.has_custom_routes() || route.used_fallback {
        eprintln!(
            "{}",
            theme.muted(&format!(
                "[route] role={} -> {} (profile: {}{})",
                route.role,
                route.backend_model,
                route.profile_id,
                if route.used_fallback {
                    ", fallback"
                } else {
                    ""
                }
            ))
        );
    }

    let run_cfg = AgentRunConfig {
        profile: routed_profile,
        backend_model: routed_model,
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
        mode: AgentMode::Standard,
    };

    let (tx, rx) = mpsc::unbounded_channel::<AgentEvent>();
    let render_task = spawn_agent_event_renderer(rx, session.show_thinking, theme);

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

/// Executes a strictly read-only Planning Mode run (`/plan`, `--plan`) and prints the numbered plan.
pub async fn run_plan_turn(
    provider: Arc<dyn InferenceProvider>,
    registry: &ModelProfileRegistry,
    session: &mut ChatSession,
    goal: &str,
    cancel: CancellationToken,
    theme: Theme,
) -> Result<()> {
    let policy = Arc::new(WorkspacePolicy::new(&session.workspace_root)?);
    let tool_ctx =
        ToolContext::readonly(policy, ToolLimits::from_agent_config(&session.agent_config));
    let tool_registry = Arc::new(session.tool_registry());
    let engine = AgentEngine::new(provider, tool_registry, tool_ctx);

    let (routed_profile, routed_model, route) =
        session.resolve_model_for_role(TaskRole::Planning, registry);
    session.last_route = Some(route.clone());
    eprintln!(
        "{}",
        theme.muted(&format!(
            "[plan · read-only · route={} -> {} (profile: {}{})]",
            route.role,
            route.backend_model,
            route.profile_id,
            if route.used_fallback {
                ", fallback"
            } else {
                ""
            }
        ))
    );

    let run_cfg = AgentRunConfig {
        profile: routed_profile,
        backend_model: routed_model,
        permission_mode: PermissionMode::ReadOnly,
        budget: session.budget,
        generation_overrides: session.params.clone(),
        enable_thinking: session.enable_thinking,
        agent: session.agent_config.clone(),
        prior_history: session.history.clone(),
        workspace_instructions: session.instructions_block(),
        project_memories: session.project_memories_block(128),
        inject_repo_context: session.inject_repo_context,
        auto_compact_threshold_pct: session.memory_config.auto_compact_threshold_pct,
        mode: AgentMode::Plan,
    };

    let (tx, rx) = mpsc::unbounded_channel::<AgentEvent>();
    let render_task = spawn_agent_event_renderer(rx, session.show_thinking, theme);

    let outcome = engine.run_plan(goal, &run_cfg, cancel, Some(tx)).await;
    let _ = render_task.await;

    let (agent_result, plan) = outcome?;
    println!("{}", redact_secrets(&plan.render_markdown()));
    eprintln!(
        "{}",
        theme.muted(&format!(
            "[plan completed · {} step(s) · {} file(s) · {} iter(s) · {}ms]",
            plan.steps.len(),
            plan.affected_files.len(),
            agent_result.iterations,
            agent_result.total_duration_ms
        ))
    );

    session.last_plan = Some(plan);
    session.record_agent_turn(&format!("/plan {goal}"), &agent_result);
    Ok(())
}

/// Executes a strictly read-only Review Mode run (`/review`, `--review`) and prints ranked findings.
pub async fn run_review_turn(
    provider: Arc<dyn InferenceProvider>,
    registry: &ModelProfileRegistry,
    session: &mut ChatSession,
    scope: &ReviewScope,
    focus: Option<&str>,
    cancel: CancellationToken,
    theme: Theme,
) -> Result<()> {
    let policy = Arc::new(WorkspacePolicy::new(&session.workspace_root)?);
    let tool_ctx =
        ToolContext::readonly(policy, ToolLimits::from_agent_config(&session.agent_config));
    let tool_registry = Arc::new(session.tool_registry());
    let engine = AgentEngine::new(provider, tool_registry, tool_ctx);

    let (routed_profile, routed_model, route) =
        session.resolve_model_for_role(TaskRole::Review, registry);
    session.last_route = Some(route.clone());
    eprintln!(
        "{}",
        theme.muted(&format!(
            "[review ({scope}) · read-only · route={} -> {} (profile: {}{})]",
            route.role,
            route.backend_model,
            route.profile_id,
            if route.used_fallback {
                ", fallback"
            } else {
                ""
            }
        ))
    );

    let run_cfg = AgentRunConfig {
        profile: routed_profile,
        backend_model: routed_model,
        permission_mode: PermissionMode::ReadOnly,
        budget: session.budget,
        generation_overrides: session.params.clone(),
        enable_thinking: session.enable_thinking,
        agent: session.agent_config.clone(),
        prior_history: session.history.clone(),
        workspace_instructions: session.instructions_block(),
        project_memories: session.project_memories_block(128),
        inject_repo_context: session.inject_repo_context,
        auto_compact_threshold_pct: session.memory_config.auto_compact_threshold_pct,
        mode: AgentMode::Review,
    };

    let (tx, rx) = mpsc::unbounded_channel::<AgentEvent>();
    let render_task = spawn_agent_event_renderer(rx, session.show_thinking, theme);

    let outcome = engine
        .run_review(scope, focus, &run_cfg, cancel, Some(tx))
        .await;
    let _ = render_task.await;

    let (agent_result, review) = outcome?;
    println!("{}", redact_secrets(&review.render_markdown()));
    eprintln!(
        "{}",
        theme.muted(&format!(
            "[review completed · {} finding(s) · {} iter(s) · {}ms]",
            review.findings.len(),
            agent_result.iterations,
            agent_result.total_duration_ms
        ))
    );

    session.last_review = Some(review);
    session.record_agent_turn(&format!("/review {scope}"), &agent_result);
    Ok(())
}

/// Executes a bounded test-driven repair loop (`/repair`, `--repair <cmd>`).
pub async fn run_repair_turn(
    provider: Arc<dyn InferenceProvider>,
    registry: &ModelProfileRegistry,
    session: &mut ChatSession,
    repair_cfg: &RepairConfig,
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
    let tool_registry = Arc::new(session.tool_registry());
    let engine = AgentEngine::new(provider, tool_registry, tool_ctx);

    let (routed_profile, routed_model, route) =
        session.resolve_model_for_role(TaskRole::Coding, registry);
    session.last_route = Some(route.clone());
    eprintln!(
        "{}",
        theme.muted(&format!(
            "[repair · max_attempts={} · route={} -> {} (profile: {}{})]",
            repair_cfg.max_attempts,
            route.role,
            route.backend_model,
            route.profile_id,
            if route.used_fallback {
                ", fallback"
            } else {
                ""
            }
        ))
    );

    let run_cfg = AgentRunConfig {
        profile: routed_profile,
        backend_model: routed_model,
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
        mode: AgentMode::Standard,
    };

    let (tx, mut rx) = mpsc::unbounded_channel::<RepairEvent>();
    let show_thinking = session.show_thinking;
    let render_task = tokio::spawn(async move {
        let mut stderr = io::stderr();
        let mut in_thinking = false;
        while let Some(ev) = rx.recv().await {
            match ev {
                RepairEvent::CheckStarted { phase, command } => {
                    let _ = writeln!(
                        stderr,
                        "{}",
                        theme.violet(&format!("[repair:{phase}] $ {}", redact_secrets(&command)))
                    );
                }
                RepairEvent::CheckCompleted {
                    phase,
                    passed,
                    summary,
                    duration_ms,
                    ..
                } => {
                    let badge = if passed {
                        theme.ok("✓")
                    } else {
                        theme.err("✗")
                    };
                    let _ = writeln!(
                        stderr,
                        "  {badge} [repair:{phase}] {summary} · {duration_ms}ms"
                    );
                }
                RepairEvent::AttemptStarted {
                    attempt,
                    max_attempts,
                    ..
                } => {
                    let _ = writeln!(
                        stderr,
                        "{}",
                        theme.warn(&format!(
                            "[repair] starting patch attempt {attempt}/{max_attempts}"
                        ))
                    );
                }
                RepairEvent::Agent(agent_ev) => {
                    render_single_agent_event(
                        &mut stderr,
                        &mut in_thinking,
                        agent_ev,
                        show_thinking,
                        theme,
                    );
                }
                RepairEvent::Finished { .. } => {}
            }
        }
        if in_thinking {
            let _ = writeln!(stderr, "{}", theme.muted("\n</think>"));
        }
        let _ = stderr.flush();
    });

    let outcome = engine
        .run_repair(repair_cfg, &run_cfg, cancel, Some(tx))
        .await;
    let _ = render_task.await;

    let res = outcome?;
    println!("Repair status: {}", res.status);
    println!("Command:       {}", res.test_command);
    println!("Attempts:      {}", res.attempts.len());
    println!("Summary:       {}", redact_secrets(&res.final_diagnostics));
    eprintln!(
        "{}",
        theme.muted(&format!(
            "[repair {} · {} attempt(s) · in:{} out:{} · {}ms]",
            res.status,
            res.attempts.len(),
            res.total_prompt_tokens,
            res.total_completion_tokens,
            res.total_duration_ms
        ))
    );
    Ok(())
}

fn spawn_agent_event_renderer(
    mut rx: mpsc::UnboundedReceiver<AgentEvent>,
    show_thinking: bool,
    theme: Theme,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut stderr = io::stderr();
        let mut in_thinking = false;

        while let Some(ev) = rx.recv().await {
            render_single_agent_event(&mut stderr, &mut in_thinking, ev, show_thinking, theme);
        }

        if in_thinking {
            let _ = writeln!(stderr, "{}", theme.muted("\n</think>"));
        }
        let _ = stderr.flush();
    })
}

fn render_single_agent_event(
    stderr: &mut io::Stderr,
    in_thinking: &mut bool,
    ev: AgentEvent,
    show_thinking: bool,
    theme: Theme,
) {
    match ev {
        AgentEvent::IterationStarted {
            iteration,
            max_iterations,
            estimated_prompt_tokens,
            context_window,
        } => {
            if *in_thinking {
                let _ = writeln!(stderr, "{}", theme.muted("\n</think>"));
                *in_thinking = false;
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
            if !*in_thinking {
                let _ = write!(stderr, "{}", theme.muted("<think>\n"));
                *in_thinking = true;
            }
            let _ = write!(stderr, "{}", theme.muted(&text));
            let _ = stderr.flush();
        }
        AgentEvent::ToolCallRequested { call, origin, .. } => {
            if *in_thinking {
                let _ = writeln!(stderr, "{}", theme.muted("\n</think>"));
                *in_thinking = false;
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
            if *in_thinking {
                let _ = writeln!(stderr, "{}", theme.muted("\n</think>"));
                *in_thinking = false;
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
