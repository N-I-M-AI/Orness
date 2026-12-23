use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::Arc;

use futures::StreamExt;
use orness_agent::{RepairConfig, ReviewScope};
use orness_core::{
    ChatMessage, CompletionMeta, InferenceProvider, ModelProfileRegistry, OrnessError,
    PermissionMode, Result, StreamEvent, ToolAccess,
};
use orness_git::{GitClient, GitDiffRequest};
use orness_security::redact_secrets;
use orness_tools::WorkspacePolicy;
use tokio::sync::{Mutex, mpsc};
use tokio_util::sync::CancellationToken;

use crate::agent_runner::{run_agent_turn, run_plan_turn, run_repair_turn, run_review_turn};
use crate::approval::TerminalApprovalHandler;
use crate::diagnostics_cmd::{run_models, run_profiles};
use crate::session::ChatSession;
use crate::theme::{Theme, detect_git_branch, wordmark};

/// Runs a single prompt turn (streaming chat or bounded agent loop) with Ctrl-C cancel.
pub async fn execute_single_prompt(
    provider: Arc<dyn InferenceProvider>,
    registry: &ModelProfileRegistry,
    session: &mut ChatSession,
    prompt: &str,
    theme: Theme,
) -> Result<()> {
    let cancel = CancellationToken::new();
    let signal_cancel = cancel.clone();
    let sig_task = tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            signal_cancel.cancel();
        }
    });

    let approval_handler = Arc::new(TerminalApprovalHandler::from_stdin(theme));
    let result = if session.agent_mode {
        run_agent_turn(
            provider,
            registry,
            session,
            prompt,
            approval_handler,
            cancel,
            theme,
        )
        .await
    } else {
        run_turn(provider, session, prompt, cancel, theme).await
    };
    sig_task.abort();
    result
}

/// Runs a single-shot Planning Mode turn (`--plan`) with Ctrl-C cancellation.
pub async fn execute_single_plan(
    provider: Arc<dyn InferenceProvider>,
    registry: &ModelProfileRegistry,
    session: &mut ChatSession,
    goal: &str,
    theme: Theme,
) -> Result<()> {
    let cancel = CancellationToken::new();
    let signal_cancel = cancel.clone();
    let sig_task = tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            signal_cancel.cancel();
        }
    });
    let res = run_plan_turn(provider, registry, session, goal, cancel, theme).await;
    sig_task.abort();
    res
}

/// Runs a single-shot Review Mode turn (`--review`) with Ctrl-C cancellation.
pub async fn execute_single_review(
    provider: Arc<dyn InferenceProvider>,
    registry: &ModelProfileRegistry,
    session: &mut ChatSession,
    scope: &ReviewScope,
    focus: Option<&str>,
    theme: Theme,
) -> Result<()> {
    let cancel = CancellationToken::new();
    let signal_cancel = cancel.clone();
    let sig_task = tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            signal_cancel.cancel();
        }
    });
    let res = run_review_turn(provider, registry, session, scope, focus, cancel, theme).await;
    sig_task.abort();
    res
}

/// Runs a single-shot Test-Driven Repair loop (`--repair <cmd>`) with Ctrl-C cancellation.
pub async fn execute_single_repair(
    provider: Arc<dyn InferenceProvider>,
    registry: &ModelProfileRegistry,
    session: &mut ChatSession,
    command: &str,
    goal: Option<&str>,
    theme: Theme,
) -> Result<()> {
    let cancel = CancellationToken::new();
    let signal_cancel = cancel.clone();
    let sig_task = tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            signal_cancel.cancel();
        }
    });
    let approval_handler = Arc::new(TerminalApprovalHandler::from_stdin(theme));
    let mut repair_cfg = RepairConfig::new(command, session.agent_config.max_repair_attempts);
    repair_cfg.goal = goal.map(ToString::to_string);
    let res = run_repair_turn(
        provider,
        registry,
        session,
        &repair_cfg,
        approval_handler,
        cancel,
        theme,
    )
    .await;
    sig_task.abort();
    res
}

/// Runs the interactive terminal REPL (chat + Phase 6 planning/review/repair/MCP/agent mode).
pub async fn run_interactive(
    provider: Arc<dyn InferenceProvider>,
    registry: &ModelProfileRegistry,
    session: &mut ChatSession,
    cwd: &Path,
    theme: Theme,
) -> Result<()> {
    let tool_count = session.tool_registry().list().len();
    println!("{}", wordmark(theme));
    println!(
        "{} {} {}",
        theme.text("ORNESS"),
        theme.muted("v0.1.0 · Line REPL (Ratatui TUI available on interactive TTY)"),
        if provider.id() == "mock" {
            theme.warn("[MOCK PROVIDER]")
        } else {
            String::new()
        }
    );
    let branch = detect_git_branch(cwd).unwrap_or_else(|| "no-git".to_string());
    println!(
        "{}",
        theme.muted(&format!(
            "model: {} ({}) · ctx: {} · mode: {} ({}) · tools: {tool_count} · branch: {branch}",
            session.backend_model,
            session.profile.id,
            session.budget.context_window,
            session.permission_mode,
            if session.agent_mode { "agent" } else { "chat" },
        ))
    );
    let instr_label = session
        .workspace_instructions
        .as_ref()
        .map(|i| format!("{} ({} tok)", i.path, i.estimated_tokens))
        .unwrap_or_else(|| "none".to_string());
    let mem_label = if session.memory_store.is_some() {
        "sqlite"
    } else {
        "disabled"
    };
    println!(
        "{}",
        theme.muted(&format!(
            "workspace: {} · session: {} · memory: {mem_label} · instructions: {instr_label}",
            session.workspace_root.display(),
            session.session_id
        ))
    );

    let health = provider.health_check().await;
    if health.reachable {
        let installed = provider.list_models().await.unwrap_or_default();
        let matched =
            registry.match_installed_model(&session.profile, &session.backend_model, &installed);
        if matched.installed {
            session.backend_model = matched.backend_model;
            println!(
                "{} {} reachable (v{}) · {} model(s)",
                theme.ok("●"),
                health.provider_name,
                health.version.as_deref().unwrap_or("?"),
                health.model_count.unwrap_or(installed.len())
            );
        } else {
            println!(
                "{} {} reachable, but '{}' is not installed. {}",
                theme.warn("●"),
                health.provider_name,
                session.backend_model,
                matched
                    .pull_hint
                    .as_deref()
                    .map(|h| format!("Hint: {h}"))
                    .unwrap_or_default()
            );
        }
    } else {
        println!(
            "{} {} unreachable at {} ({})",
            theme.err("●"),
            health.provider_name,
            health.endpoint,
            health.error.as_deref().unwrap_or("connection failed")
        );
    }

    println!(
        "{}",
        theme.muted("Type a prompt or /help for commands. Press Ctrl-C to cancel generation.")
    );
    println!();

    let (line_tx, line_rx) = mpsc::unbounded_channel::<Option<String>>();
    let shared_line_rx = Arc::new(Mutex::new(line_rx));
    std::thread::spawn(move || {
        let stdin = io::stdin();
        let mut reader = stdin.lock();
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => {
                    let _ = line_tx.send(None);
                    break;
                }
                Ok(_) => {
                    if line_tx.send(Some(line)).is_err() {
                        break;
                    }
                }
                Err(_) => {
                    let _ = line_tx.send(None);
                    break;
                }
            }
        }
    });

    let mut pending_exit_on_ctrl_c = false;

    loop {
        let prompt_label = if session.agent_mode {
            "orness[agent]>"
        } else {
            "orness>"
        };
        print!("{} ", theme.violet(prompt_label));
        let _ = io::stdout().flush();

        let incoming = {
            let rx_clone = Arc::clone(&shared_line_rx);
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {
                    if pending_exit_on_ctrl_c {
                        println!("\n{}", theme.muted("Bye."));
                        break;
                    }
                    pending_exit_on_ctrl_c = true;
                    println!("\n{}", theme.muted("Press Ctrl-C again or type /exit to quit."));
                    continue;
                }
                msg = async move {
                    let mut guard = rx_clone.lock().await;
                    guard.recv().await
                } => msg,
            }
        };

        let Some(Some(raw)) = incoming else {
            println!();
            break;
        };
        pending_exit_on_ctrl_c = false;
        let input = raw.trim();
        if input.is_empty() {
            continue;
        }

        if input.starts_with('/') {
            let should_exit = handle_slash_command(
                input,
                Arc::clone(&provider),
                registry,
                session,
                Arc::clone(&shared_line_rx),
                theme,
            )
            .await?;
            if should_exit {
                break;
            }
            continue;
        }

        let cancel = CancellationToken::new();
        let turn_cancel = cancel.clone();
        let turn_provider = Arc::clone(&provider);
        let turn_registry = registry.clone();
        let turn_approval = Arc::new(TerminalApprovalHandler::from_channel(
            Arc::clone(&shared_line_rx),
            theme,
        ));
        let mut turn_session = session.clone();
        let prompt = input.to_string();

        let mut task = tokio::spawn(async move {
            let res = if turn_session.agent_mode {
                run_agent_turn(
                    turn_provider,
                    &turn_registry,
                    &mut turn_session,
                    &prompt,
                    turn_approval,
                    turn_cancel,
                    theme,
                )
                .await
            } else {
                run_turn(
                    turn_provider,
                    &mut turn_session,
                    &prompt,
                    turn_cancel,
                    theme,
                )
                .await
            };
            (res, turn_session)
        });

        let (result, updated_session) = tokio::select! {
            res = &mut task => match res {
                Ok(pair) => pair,
                Err(e) => {
                    eprintln!("{} internal task error: {e}", theme.err("[error]"));
                    continue;
                }
            },
            _ = tokio::signal::ctrl_c() => {
                cancel.cancel();
                match task.await {
                    Ok(pair) => pair,
                    Err(_) => {
                        eprintln!("\n{}", theme.warn("[cancelled]"));
                        continue;
                    }
                }
            }
        };

        match result {
            Ok(()) => *session = updated_session,
            Err(OrnessError::Cancelled) => {
                eprintln!("\n{}", theme.warn("[generation cancelled]"));
            }
            Err(err) => {
                eprintln!("{} {err}", theme.err("[error]"));
            }
        }
        println!();
    }

    Ok(())
}

async fn run_turn(
    provider: Arc<dyn InferenceProvider>,
    session: &mut ChatSession,
    prompt: &str,
    cancel: CancellationToken,
    theme: Theme,
) -> Result<()> {
    let (request, trimmed) = session.build_request(prompt);
    if trimmed > 0 {
        eprintln!(
            "{}",
            theme.warn(&format!(
                "[context] trimmed {trimmed} older message(s) to stay within {} tokens",
                session.budget.context_window
            ))
        );
    }

    if !session.stream {
        let resp = provider.chat(request, cancel).await?;
        if session.show_thinking {
            if let Some(thinking) = &resp.message.thinking {
                if !thinking.is_empty() {
                    println!("{}", theme.muted(&format!("<think>\n{thinking}\n</think>")));
                }
            }
        }
        println!("{}", resp.message.content);
        print_telemetry(&resp.meta, session, theme);
        session.record_turn(ChatMessage::user(prompt), resp.message, resp.meta);
        return Ok(());
    }

    let mut stream = provider.chat_stream(request, cancel).await?;
    let mut stdout = io::stdout();
    let mut thinking_buf = String::new();
    let mut content_buf = String::new();
    let mut in_thinking_block = false;
    let mut meta: Option<CompletionMeta> = None;

    while let Some(event) = stream.next().await {
        match event? {
            StreamEvent::ThinkingDelta(delta) => {
                thinking_buf.push_str(&delta);
                if session.show_thinking {
                    if !in_thinking_block {
                        let _ = write!(stdout, "{}", theme.muted("<think>\n"));
                        in_thinking_block = true;
                    }
                    let _ = write!(stdout, "{}", theme.muted(&delta));
                    let _ = stdout.flush();
                }
            }
            StreamEvent::ContentDelta(delta) => {
                if in_thinking_block {
                    let _ = writeln!(stdout, "{}", theme.muted("\n</think>"));
                    in_thinking_block = false;
                }
                content_buf.push_str(&delta);
                let _ = write!(stdout, "{delta}");
                let _ = stdout.flush();
            }
            StreamEvent::ToolCalls(calls) => {
                if in_thinking_block {
                    let _ = writeln!(stdout, "{}", theme.muted("\n</think>"));
                    in_thinking_block = false;
                }
                for call in calls {
                    eprintln!(
                        "{}",
                        theme.warn(&format!(
                            "[tool call ignored in Phase 1] {}({})",
                            call.name, call.arguments
                        ))
                    );
                }
            }
            StreamEvent::Done(done_meta) => {
                meta = Some(done_meta);
            }
        }
    }

    if in_thinking_block {
        let _ = writeln!(stdout, "{}", theme.muted("\n</think>"));
    }
    if !content_buf.ends_with('\n') && !content_buf.is_empty() {
        let _ = writeln!(stdout);
    }
    let _ = stdout.flush();

    let meta = meta.ok_or_else(|| OrnessError::ProviderProtocol {
        provider: provider.id().to_string(),
        message: "stream ended without completion metadata".to_string(),
    })?;

    print_telemetry(&meta, session, theme);

    let mut assistant = ChatMessage::assistant(content_buf);
    assistant.thinking = (!thinking_buf.is_empty()).then_some(thinking_buf);
    session.record_turn(ChatMessage::user(prompt), assistant, meta);
    Ok(())
}

fn print_telemetry(meta: &CompletionMeta, session: &ChatSession, theme: Theme) {
    let prompt_tok = meta
        .usage
        .prompt_tokens
        .map(|v| v.to_string())
        .unwrap_or_else(|| "?".to_string());
    let out_tok = meta
        .usage
        .completion_tokens
        .map(|v| v.to_string())
        .unwrap_or_else(|| "?".to_string());
    let tps = meta
        .timing
        .tokens_per_second(meta.usage.completion_tokens)
        .map(|v| format!("{v:.1} tok/s"))
        .unwrap_or_else(|| "n/a".to_string());
    let (_, ctx_limit, pct) = session.estimated_context_usage();
    eprintln!(
        "{}",
        theme.muted(&format!(
            "[{} · in:{prompt_tok} out:{out_tok} · {tps} · {}ms · ctx≈{pct:.0}%/{ctx_limit}]",
            meta.finish_reason, meta.timing.total_duration_ms
        ))
    );
}

async fn handle_slash_command(
    input: &str,
    provider: Arc<dyn InferenceProvider>,
    registry: &ModelProfileRegistry,
    session: &mut ChatSession,
    shared_line_rx: Arc<Mutex<mpsc::UnboundedReceiver<Option<String>>>>,
    theme: Theme,
) -> Result<bool> {
    let mut parts = input.split_whitespace();
    let cmd = parts.next().unwrap_or("");
    let arg = parts.next();

    match cmd {
        "/exit" | "/quit" => {
            println!("{}", theme.muted("Bye."));
            return Ok(true);
        }
        "/help" => {
            println!("{}", theme.violet("ORNESS Commands (Phase 1–6)"));
            println!("  /help                           Show this command list");
            println!("  /agent [on|off|<prompt>]        Toggle or invoke bounded agent mode");
            println!(
                "  /plan <goal>                    Read-only exploration & numbered step plan"
            );
            println!("  /review [staged|working|<path>] Read-only structured code review findings");
            println!(
                "  /repair <test_command>          Bounded detect -> patch -> verify repair loop"
            );
            println!(
                "  /mcp [status|tools]             Inspect MCP server status & discovered tools"
            );
            println!(
                "  /tools                          List built-in & MCP tools with access classes"
            );
            println!("  /permissions [mode|reset]       View or switch permission mode");
            println!("  /diff [session|staged]          Show session edit diffs or Git diff");
            println!("  /undo                           Revert the most recent in-session edit");
            println!("  /memory [list|set|delete|instructions]  Manage SQLite memory & ORNESS.md");
            println!("  /compact                        Compact older turns to reclaim context");
            println!("  /resume [id|latest]             List or resume persisted SQLite sessions");
            println!("  /model <name>                   Switch active model and profile");
            println!("  /models                         List models installed on the provider");
            println!("  /profile                        Show active model profile details");
            println!("  /context                        Show context window allocation and usage");
            println!(
                "  /status                         Show session, routing, MCP, agent & provider"
            );
            println!(
                "  /settings                       Show generation, routing, agent, MCP & memory settings"
            );
            println!("  /clear                          Clear conversation history");
            println!("  /exit                           Quit ORNESS");
        }
        "/tools" => {
            let tool_reg = session.tool_registry();
            let mode = session.permission_mode;
            println!(
                "{}",
                theme.violet(&format!(
                    "Registered Tools ({} total · mode: {mode})",
                    tool_reg.list().len()
                ))
            );
            for tool in tool_reg.list() {
                let access = tool.access();
                let is_mcp = tool.name().starts_with("mcp:");
                let status = match (access, mode) {
                    (ToolAccess::ReadOnly, _) => theme.ok("allowed"),
                    (_, PermissionMode::ReadOnly) => {
                        if matches!(tool.name(), "git_branch" | "git_checkpoint") {
                            theme.warn("list-only")
                        } else {
                            theme.err("denied")
                        }
                    }
                    (_, PermissionMode::Review) => theme.warn("approval"),
                    (_, PermissionMode::WorkspaceAuto) => {
                        if is_mcp {
                            theme.warn("approval*")
                        } else {
                            theme.ok("auto*")
                        }
                    }
                };
                println!(
                    "  {:<24} [{:<9}] {:<10} {}",
                    theme.text(tool.name()),
                    access,
                    status,
                    tool.description()
                );
            }
            if mode == PermissionMode::WorkspaceAuto {
                println!(
                    "{}",
                    theme.muted("  * destructive actions and approval-gated MCP tools still require explicit approval")
                );
            }
        }
        "/permissions" => match arg {
            None => {
                let grants = session.permission_policy.session_grants();
                println!("{}", theme.violet("Permission Policy"));
                println!("  mode:           {}", session.permission_mode);
                println!(
                    "  session grants: {}",
                    if grants.is_empty() {
                        "none".to_string()
                    } else {
                        grants.join(", ")
                    }
                );
                println!(
                    "  enforcement:    {}",
                    theme.muted("application-layer only (no OS-level sandboxing)")
                );
            }
            Some("reset") | Some("clear") => {
                session.permission_policy.clear_session_grants();
                println!("{}", theme.ok("Cleared cached session approvals."));
            }
            Some(raw_mode) => match raw_mode.parse::<PermissionMode>() {
                Ok(mode) => {
                    session.set_permission_mode(mode);
                    println!("{} Permission mode set to '{}'.", theme.ok("[ OK ]"), mode);
                }
                Err(err) => {
                    println!("{} {err}", theme.err("[error]"));
                }
            },
        },
        "/diff" => {
            let scope = arg.unwrap_or("all");
            if matches!(scope, "all" | "session") {
                let session_diff = session
                    .undo_history
                    .lock()
                    .map(|h| h.combined_diff())
                    .unwrap_or_default();
                if !session_diff.is_empty() {
                    println!("{}", theme.violet("In-Session Edit Diffs"));
                    print_colored_diff(&session_diff, theme);
                } else if scope == "session" {
                    println!("{}", theme.muted("No in-session edits recorded."));
                }
            }
            if matches!(scope, "all" | "staged") {
                let staged = scope == "staged";
                match WorkspacePolicy::new(&session.workspace_root) {
                    Ok(policy) => {
                        let client =
                            GitClient::new(Arc::new(policy), Arc::clone(&session.redactor));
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
                                    println!(
                                        "{}",
                                        theme.violet(if staged {
                                            "Git Diff (staged)"
                                        } else {
                                            "Git Diff (working tree)"
                                        })
                                    );
                                    print_colored_diff(&out.diff, theme);
                                } else {
                                    println!(
                                        "{}",
                                        theme.muted(if staged {
                                            "No staged Git changes."
                                        } else {
                                            "No working tree Git diff."
                                        })
                                    );
                                }
                            }
                            Err(_) if scope == "all" => {
                                println!("{}", theme.muted("(workspace is not a Git repository)"));
                            }
                            Err(err) => {
                                println!("{} {err}", theme.warn("[warn]"));
                            }
                        }
                    }
                    Err(err) => println!("{} {err}", theme.err("[error]")),
                }
            }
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
                    Ok(u) => {
                        println!(
                            "{} Undid #{} ({} {}): {}",
                            theme.ok("[ OK ]"),
                            u.record_id,
                            u.operation,
                            u.path,
                            u.restored
                        );
                    }
                    Err(err) => println!("{} {err}", theme.warn("[warn]")),
                }
            }
            Err(err) => println!("{} {err}", theme.err("[error]")),
        },
        "/agent" => {
            let rest = input.strip_prefix("/agent").unwrap_or("").trim();
            match rest {
                "" => {
                    session.agent_mode = !session.agent_mode;
                    println!(
                        "{} Agent mode is now {}.",
                        theme.ok("[ OK ]"),
                        if session.agent_mode {
                            "ON"
                        } else {
                            "OFF (chat)"
                        }
                    );
                }
                "on" => {
                    session.agent_mode = true;
                    println!("{} Agent mode is now ON.", theme.ok("[ OK ]"));
                }
                "off" => {
                    session.agent_mode = false;
                    println!("{} Agent mode is now OFF (chat).", theme.ok("[ OK ]"));
                }
                task_prompt => {
                    let cancel = CancellationToken::new();
                    let turn_cancel = cancel.clone();
                    let turn_provider = Arc::clone(&provider);
                    let turn_registry = registry.clone();
                    let turn_approval =
                        Arc::new(TerminalApprovalHandler::from_channel(shared_line_rx, theme));
                    let mut turn_session = session.clone();
                    let goal = task_prompt.to_string();
                    let mut task = tokio::spawn(async move {
                        let res = run_agent_turn(
                            turn_provider,
                            &turn_registry,
                            &mut turn_session,
                            &goal,
                            turn_approval,
                            turn_cancel,
                            theme,
                        )
                        .await;
                        (res, turn_session)
                    });
                    let (result, updated_session) = tokio::select! {
                        res = &mut task => match res {
                            Ok(pair) => pair,
                            Err(e) => {
                                eprintln!("{} internal task error: {e}", theme.err("[error]"));
                                return Ok(false);
                            }
                        },
                        _ = tokio::signal::ctrl_c() => {
                            cancel.cancel();
                            match task.await {
                                Ok(pair) => pair,
                                Err(_) => {
                                    eprintln!("\n{}", theme.warn("[agent cancelled]"));
                                    return Ok(false);
                                }
                            }
                        }
                    };
                    match result {
                        Ok(()) => *session = updated_session,
                        Err(OrnessError::Cancelled) => {
                            eprintln!("\n{}", theme.warn("[agent cancelled]"));
                        }
                        Err(err) => {
                            eprintln!("{} {err}", theme.err("[error]"));
                        }
                    }
                }
            }
        }
        "/clear" => {
            session.clear_history();
            println!("{}", theme.ok("Conversation history cleared."));
        }
        "/model" => {
            let Some(selector) = arg else {
                println!(
                    "Current model: {} (profile: {})",
                    session.backend_model, session.profile.id
                );
                return Ok(false);
            };
            let profile = registry.resolve(selector).clone();
            let installed = provider.list_models().await.unwrap_or_default();
            let matched = registry.match_installed_model(&profile, selector, &installed);
            session.switch_model(profile, matched.backend_model.clone());
            if matched.installed || provider.id() == "mock" {
                println!(
                    "{} Switched to '{}' (profile '{}', ctx {}).",
                    theme.ok("[ OK ]"),
                    session.backend_model,
                    session.profile.id,
                    session.budget.context_window
                );
            } else {
                println!(
                    "{} Switched to '{}' (profile '{}'), not currently installed. {}",
                    theme.warn("[WARN]"),
                    session.backend_model,
                    session.profile.id,
                    matched
                        .pull_hint
                        .as_deref()
                        .map(|h| format!("Hint: {h}"))
                        .unwrap_or_default()
                );
            }
        }
        "/models" => {
            if let Err(e) = run_models(registry, provider, None, false, theme).await {
                eprintln!("{} {e}", theme.err("[error]"));
            }
        }
        "/profile" => {
            let _ = run_profiles(registry, false, theme);
        }
        "/context" => {
            let (used, limit, pct) = session.estimated_context_usage();
            let b = &session.budget;
            println!("{}", theme.violet("Context Budget"));
            println!("  estimated used:    {used} / {limit} tokens ({pct:.1}%)");
            println!(
                "  system={} user={} repo={} tools={} results={} history={} reserve={}",
                b.system_tokens,
                b.user_tokens,
                b.repo_tokens,
                b.tool_definitions_tokens,
                b.tool_results_tokens,
                b.history_tokens,
                b.response_reserve_tokens
            );
        }
        "/status" => {
            println!("{}", theme.violet("Session Status"));
            println!(
                "  provider:   {} ({})",
                provider.display_name(),
                provider.endpoint()
            );
            println!(
                "  model:      {} (profile: {})",
                session.backend_model, session.profile.id
            );
            println!(
                "  routing:    {}",
                match &session.last_route {
                    Some(r) => format!(
                        "{} -> {} (profile: {}{})",
                        r.role,
                        r.backend_model,
                        r.profile_id,
                        if r.used_fallback { ", fallback" } else { "" }
                    ),
                    None => session.routing.format_summary(&session.backend_model),
                }
            );
            println!("  mode:       {}", session.permission_mode);
            println!("  session_id: {}", session.session_id);
            println!(
                "  agent_mode: {} ({} tools · undo={})",
                if session.agent_mode { "on" } else { "off" },
                session.tool_registry().list().len(),
                session
                    .undo_history
                    .lock()
                    .map(|h| h.records().len())
                    .unwrap_or(0)
            );
            println!(
                "  mcp:        {}",
                match &session.mcp_manager {
                    Some(mgr) => format!(
                        "{} connected / {} configured ({} tool(s))",
                        mgr.connected_count(),
                        mgr.statuses().len(),
                        mgr.discovered_tools().len()
                    ),
                    None => format!("inactive ({} configured)", session.mcp_config.servers.len()),
                }
            );
            println!(
                "  memory:     {}",
                session
                    .memory_store
                    .as_ref()
                    .and_then(|s| s.lock().ok().map(|g| g.path_label().to_string()))
                    .unwrap_or_else(|| "disabled".to_string())
            );
            println!(
                "  ORNESS.md:  {}",
                session
                    .workspace_instructions
                    .as_ref()
                    .map(|i| format!("{} ({} tok)", i.path, i.estimated_tokens))
                    .unwrap_or_else(|| "none".to_string())
            );
            println!("  workspace:  {}", session.workspace_root.display());
            println!("  turns:      {}", session.turn_count);
            println!(
                "  tokens:     {} prompt / {} completion",
                session.cumulative_prompt_tokens, session.cumulative_completion_tokens
            );
            println!("  history:    {} message(s)", session.history.len());
        }
        "/settings" => {
            println!("{}", theme.violet("Generation Parameters"));
            println!("  stream:         {}", session.stream);
            println!("  show_thinking:  {}", session.show_thinking);
            println!("  think_flag:     {:?}", session.enable_thinking);
            println!("  temperature:    {:?}", session.params.temperature);
            println!("  top_p:          {:?}", session.params.top_p);
            println!("  top_k:          {:?}", session.params.top_k);
            println!("  min_p:          {:?}", session.params.min_p);
            println!("  repeat_penalty: {:?}", session.params.repeat_penalty);
            println!("  max_tokens:     {:?}", session.params.max_tokens);
            println!("  num_ctx:        {:?}", session.params.num_ctx);
            println!();
            println!("{}", theme.violet("Agent Parameters"));
            println!("  tool_protocol:  {:?}", session.profile.tool_call_protocol);
            println!("  max_iterations: {}", session.agent_config.max_iterations);
            println!(
                "  max_calls/turn: {}",
                session.agent_config.max_tool_calls_per_turn
            );
            println!(
                "  step_timeout:   {}s",
                session.agent_config.step_timeout_secs
            );
            println!(
                "  total_timeout:  {}s",
                session.agent_config.total_timeout_secs
            );
            println!(
                "  tool_timeout:   {}s",
                session.agent_config.tool_timeout_secs
            );
            println!(
                "  max_tokens_run: {}",
                session.agent_config.max_total_tokens
            );
            println!();
            println!("{}", theme.violet("Terminal Parameters"));
            println!(
                "  default_timeout: {}s",
                session.terminal_config.default_timeout_secs
            );
            println!(
                "  max_timeout:     {}s",
                session.terminal_config.max_timeout_secs
            );
            println!(
                "  max_output:      {} bytes",
                session.terminal_config.max_output_bytes
            );
            println!();
            println!("{}", theme.violet("Model Routing"));
            println!(
                "  {}",
                session.routing.format_summary(&session.backend_model)
            );
            println!();
            println!("{}", theme.violet("MCP Client"));
            println!("  enabled:         {}", session.mcp_config.enabled);
            println!("  servers:         {}", session.mcp_config.servers.len());
            println!(
                "  default_timeout: {}s",
                session.mcp_config.default_timeout_secs
            );
            println!(
                "  max_output:      {} bytes",
                session.mcp_config.max_output_bytes
            );
            println!();
            println!("{}", theme.violet("Context & Memory Parameters"));
            println!("  repo_context:    {}", session.inject_repo_context);
            println!("  memory_enabled:  {}", session.memory_store.is_some());
            println!(
                "  instr_max_tok:   {}",
                session.memory_config.instructions_max_tokens
            );
            println!(
                "  auto_compact:    {}%",
                session.memory_config.auto_compact_threshold_pct
            );
        }
        "/plan" => {
            let rest = input.strip_prefix("/plan").unwrap_or("").trim();
            if rest.is_empty() {
                if let Some(plan) = &session.last_plan {
                    println!("{}", redact_secrets(&plan.render_markdown()));
                } else {
                    println!("{}", theme.warn("Usage: /plan <goal>"));
                }
            } else {
                let cancel = CancellationToken::new();
                if let Err(err) =
                    run_plan_turn(provider, registry, session, rest, cancel, theme).await
                {
                    eprintln!("{} {err}", theme.err("[error]"));
                }
            }
        }
        "/review" => {
            let rest = input.strip_prefix("/review").unwrap_or("").trim();
            let scope = ReviewScope::parse_arg((!rest.is_empty()).then_some(rest));
            let cancel = CancellationToken::new();
            if let Err(err) =
                run_review_turn(provider, registry, session, &scope, None, cancel, theme).await
            {
                eprintln!("{} {err}", theme.err("[error]"));
            }
        }
        "/repair" => {
            let rest = input.strip_prefix("/repair").unwrap_or("").trim();
            if rest.is_empty() {
                println!("{}", theme.warn("Usage: /repair <test_command>"));
            } else {
                let cancel = CancellationToken::new();
                let approval =
                    Arc::new(TerminalApprovalHandler::from_channel(shared_line_rx, theme));
                let repair_cfg = RepairConfig::new(rest, session.agent_config.max_repair_attempts);
                if let Err(err) = run_repair_turn(
                    provider,
                    registry,
                    session,
                    &repair_cfg,
                    approval,
                    cancel,
                    theme,
                )
                .await
                {
                    eprintln!("{} {err}", theme.err("[error]"));
                }
            }
        }
        "/mcp" => {
            handle_mcp_command(arg, session, theme);
        }
        "/memory" => {
            handle_memory_command(input, session, theme);
        }
        "/compact" => match session.compact_history() {
            Ok(result) if result.compacted_messages > 0 => {
                println!(
                    "{} Compacted {} older message(s): {} -> {} estimated tokens ({} message(s) remaining).",
                    theme.ok("[ OK ]"),
                    result.compacted_messages,
                    result.tokens_before,
                    result.tokens_after,
                    session.history.len()
                );
            }
            Ok(result) => {
                println!(
                    "{}",
                    theme.muted(&format!(
                        "History is already compact ({} message(s), ~{} tokens).",
                        session.history.len(),
                        result.tokens_after
                    ))
                );
            }
            Err(err) => {
                println!("{} {err}", theme.err("[error]"));
            }
        },
        "/resume" => {
            handle_resume_command(arg, session, theme);
        }
        other => {
            println!(
                "{}",
                theme.warn(&format!(
                    "Unknown command '{other}'. Type /help for available commands."
                ))
            );
        }
    }

    Ok(false)
}

fn handle_memory_command(input: &str, session: &ChatSession, theme: Theme) {
    let rest = input.strip_prefix("/memory").unwrap_or("").trim();
    let mut parts = rest.splitn(3, char::is_whitespace);
    let sub = parts.next().unwrap_or("").trim();

    match sub {
        "" | "status" => {
            println!("{}", theme.violet("Memory & Workspace Instructions"));
            println!("  session_id:   {}", session.session_id);
            match &session.workspace_instructions {
                Some(instr) => println!(
                    "  ORNESS.md:    {} ({} tok{})",
                    instr.path,
                    instr.estimated_tokens,
                    if instr.truncated { ", truncated" } else { "" }
                ),
                None => println!("  ORNESS.md:    none detected"),
            }
            match &session.memory_store {
                Some(store_arc) => match store_arc.lock() {
                    Ok(guard) => match guard.health_check() {
                        Ok(health) => {
                            println!(
                                "  sqlite_db:    {} (v{}, {} session(s), {} memory note(s))",
                                health.path,
                                health.schema_version,
                                health.session_count,
                                health.memory_count
                            );
                            if let Ok(mems) = guard.list_memories(&session.workspace_root, 10) {
                                if !mems.is_empty() {
                                    println!("  workspace memories:");
                                    for m in mems {
                                        println!("    - {}: {}", theme.text(&m.key), m.value);
                                    }
                                }
                            }
                        }
                        Err(err) => println!("{} {err}", theme.err("[error]")),
                    },
                    Err(_) => println!("{} memory store lock poisoned", theme.err("[error]")),
                },
                None => println!("  sqlite_db:    disabled (--no-memory)"),
            }
        }
        "instructions" => match &session.workspace_instructions {
            Some(instr) => {
                println!(
                    "{}",
                    theme.violet(&format!(
                        "Workspace Instructions ({} · {} tok)",
                        instr.path, instr.estimated_tokens
                    ))
                );
                println!("{}", instr.content);
            }
            None => println!("{}", theme.muted("No ORNESS.md loaded for this workspace.")),
        },
        "list" => match session.require_memory_store() {
            Ok(store_arc) => match store_arc
                .lock()
                .map_err(|_| OrnessError::Memory("memory store lock poisoned".to_string()))
                .and_then(|g| g.list_memories(&session.workspace_root, 25))
            {
                Ok(mems) if mems.is_empty() => {
                    println!(
                        "{}",
                        theme.muted(
                            "No project memories stored for this workspace. Use `/memory set <key> <value>`."
                        )
                    );
                }
                Ok(mems) => {
                    println!(
                        "{}",
                        theme.violet(&format!("Project Memories ({})", mems.len()))
                    );
                    for m in mems {
                        println!("  {:<20} {}", theme.text(&m.key), m.value);
                    }
                }
                Err(err) => println!("{} {err}", theme.err("[error]")),
            },
            Err(err) => println!("{} {err}", theme.warn("[warn]")),
        },
        "set" | "add" => {
            let key = parts.next().unwrap_or("").trim();
            let value = parts.next().unwrap_or("").trim();
            if key.is_empty() || value.is_empty() {
                println!("{}", theme.warn("Usage: /memory set <key> <value>"));
                return;
            }
            match session.require_memory_store() {
                Ok(store_arc) => match store_arc
                    .lock()
                    .map_err(|_| OrnessError::Memory("memory store lock poisoned".to_string()))
                    .and_then(|g| g.set_memory(&session.workspace_root, key, value, "user"))
                {
                    Ok(saved) => println!(
                        "{} Saved memory '{}' = {} (secret-redacted).",
                        theme.ok("[ OK ]"),
                        saved.key,
                        saved.value
                    ),
                    Err(err) => println!("{} {err}", theme.err("[error]")),
                },
                Err(err) => println!("{} {err}", theme.warn("[warn]")),
            }
        }
        "delete" | "rm" => {
            let key = parts.next().unwrap_or("").trim();
            if key.is_empty() {
                println!("{}", theme.warn("Usage: /memory delete <key>"));
                return;
            }
            match session.require_memory_store() {
                Ok(store_arc) => match store_arc
                    .lock()
                    .map_err(|_| OrnessError::Memory("memory store lock poisoned".to_string()))
                    .and_then(|g| g.delete_memory(&session.workspace_root, key))
                {
                    Ok(true) => println!("{} Deleted memory '{key}'.", theme.ok("[ OK ]")),
                    Ok(false) => {
                        println!("{}", theme.muted(&format!("No memory found for '{key}'.")))
                    }
                    Err(err) => println!("{} {err}", theme.err("[error]")),
                },
                Err(err) => println!("{} {err}", theme.warn("[warn]")),
            }
        }
        other => {
            println!(
                "{}",
                theme.warn(&format!(
                    "Unknown /memory subcommand '{other}'. Use: /memory [status|list|set <k> <v>|delete <k>|instructions]"
                ))
            );
        }
    }
}

fn handle_resume_command(arg: Option<&str>, session: &mut ChatSession, theme: Theme) {
    let store_arc = match session.require_memory_store() {
        Ok(s) => s,
        Err(err) => {
            println!("{} {err}", theme.warn("[warn]"));
            return;
        }
    };

    match arg {
        None => match store_arc
            .lock()
            .map_err(|_| OrnessError::Memory("memory store lock poisoned".to_string()))
            .and_then(|g| g.list_sessions(Some(&session.workspace_root), 15))
        {
            Ok(sessions) if sessions.is_empty() => {
                println!(
                    "{}",
                    theme.muted("No persisted sessions found for this workspace.")
                );
            }
            Ok(sessions) => {
                println!(
                    "{}",
                    theme.violet(&format!(
                        "Persisted Workspace Sessions ({})",
                        sessions.len()
                    ))
                );
                for s in sessions {
                    let active = if s.id == session.session_id { " *" } else { "" };
                    println!(
                        "  {:<18} turns={:<3} model={:<14} {}{}",
                        theme.text(&s.id),
                        s.turn_count,
                        s.profile_id,
                        s.title,
                        theme.ok(active)
                    );
                }
                println!(
                    "{}",
                    theme.muted("Use `/resume <id>` or `/resume latest` to restore a session.")
                );
            }
            Err(err) => println!("{} {err}", theme.err("[error]")),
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
                println!(
                    "{} Resumed session '{}' ({turns} turn(s), {msgs} message(s)).",
                    theme.ok("[ OK ]"),
                    id
                );
            }
            Ok(None) => println!(
                "{}",
                theme.warn(&format!("No session found matching '{selector}'."))
            ),
            Err(err) => println!("{} {err}", theme.err("[error]")),
        },
    }
}

fn print_colored_diff(diff: &str, theme: Theme) {
    for line in diff.lines() {
        let styled = if line.starts_with('+') && !line.starts_with("+++") {
            theme.ok(line)
        } else if line.starts_with('-') && !line.starts_with("---") {
            theme.err(line)
        } else if line.starts_with("@@") {
            theme.violet(line)
        } else {
            theme.muted(line)
        };
        println!("{styled}");
    }
}

fn handle_mcp_command(arg: Option<&str>, session: &ChatSession, theme: Theme) {
    let sub = arg.unwrap_or("status").trim().to_ascii_lowercase();
    let Some(mgr) = &session.mcp_manager else {
        println!("{}", theme.violet("MCP Servers"));
        if session.mcp_config.servers.is_empty() {
            println!(
                "  {}",
                theme
                    .muted("No MCP servers configured. Add `[mcp.servers.<name>]` in config.toml.")
            );
        } else {
            println!(
                "  {}",
                theme.muted(&format!(
                    "MCP client disabled (--no-mcp or mcp.enabled = false) · {} server(s) configured.",
                    session.mcp_config.servers.len()
                ))
            );
        }
        return;
    };

    match sub.as_str() {
        "" | "status" => {
            let statuses = mgr.statuses();
            println!(
                "{}",
                theme.violet(&format!(
                    "MCP Servers ({} connected / {} total)",
                    mgr.connected_count(),
                    statuses.len()
                ))
            );
            if statuses.is_empty() {
                println!("  {}", theme.muted("No MCP servers configured."));
            }
            for st in statuses {
                let badge = if !st.enabled {
                    theme.muted("[disabled ]")
                } else if st.connected {
                    theme.ok("[connected]")
                } else {
                    theme.err("[failed   ]")
                };
                println!(
                    "  {:<16} {badge} tools={:<3} approval={}",
                    theme.text(&st.name),
                    st.tool_count,
                    if st.require_approval {
                        "required"
                    } else {
                        "auto-ok"
                    }
                );
                if let Some(err) = &st.error {
                    println!("    {}", theme.err(&redact_secrets(err)));
                }
            }
            println!(
                "  {}",
                theme.muted(
                    "trust: application-layer approval gating & secret redaction (no OS-level sandboxing)"
                )
            );
        }
        "tools" => {
            let tools = mgr.discovered_tools();
            println!(
                "{}",
                theme.violet(&format!("Discovered MCP Tools ({})", tools.len()))
            );
            if tools.is_empty() {
                println!("  {}", theme.muted("No external MCP tools discovered."));
            }
            for t in tools {
                println!(
                    "  {:<28} {}",
                    theme.text(&t.namespaced_name),
                    t.spec.description
                );
            }
        }
        other => println!(
            "{}",
            theme.warn(&format!(
                "Unknown /mcp subcommand '{other}'. Use: /mcp [status|tools]"
            ))
        ),
    }
}
