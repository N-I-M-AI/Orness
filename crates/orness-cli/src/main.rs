mod agent_runner;
mod approval;
mod cli;
mod diagnostics_cmd;
mod eval_cmd;
mod logging;
mod repl;
mod session;
mod theme;

use std::process::ExitCode;

use clap::Parser;
use cli::{Cli, Command, ConfigCommand, EvalCommand};
use diagnostics_cmd::{
    run_config_init, run_config_paths, run_config_show, run_doctor, run_models, run_profiles,
};
use eval_cmd::{EvalRunArgs, run_eval_list, run_eval_suite};
use orness_agent::ReviewScope;
use orness_core::{ConfigLoadOptions, ModelProfileRegistry, OrnessConfig, PermissionMode, Result};
use orness_mcp::McpManager;
use orness_providers::build_provider;
use session::{ChatSession, SessionConfig};
use theme::Theme;
use tokio_util::sync::CancellationToken;

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<()> {
    let args = Cli::parse();
    let cwd = std::env::current_dir().map_err(|source| orness_core::OrnessError::Io {
        path: std::path::PathBuf::from("."),
        source,
    })?;

    let mut loaded = OrnessConfig::load(&ConfigLoadOptions {
        cwd: cwd.clone(),
        explicit_path: args.config.clone(),
        include_env: true,
    })?;

    if let Some(provider_kind) = &args.provider {
        loaded.config.provider.kind = provider_kind.clone();
    }
    if let Some(ollama_url) = &args.ollama_url {
        loaded.config.provider.ollama_url = ollama_url.clone();
    }
    if let Some(openai_url) = &args.openai_url {
        loaded.config.provider.openai_url = Some(openai_url.clone());
    }
    if let Some(api_key) = &args.api_key {
        loaded.config.provider.api_key = Some(api_key.clone());
    }
    if args.no_mcp {
        loaded.config.mcp.enabled = false;
    }
    if let Some(model) = &args.model {
        loaded.config.general.default_model = model.clone();
    }
    if let Some(mode) = args.permission_mode {
        loaded.config.general.permission_mode = mode;
    } else if args.readonly {
        loaded.config.general.permission_mode = PermissionMode::ReadOnly;
    }
    if let Some(ctx) = args.context_window {
        loaded.config.context = loaded.config.context.scaled_to(ctx);
    }
    if let Some(temp) = args.temperature {
        loaded.config.generation.temperature = Some(temp);
    }
    if let Some(max_tokens) = args.max_tokens {
        loaded.config.generation.max_tokens = Some(max_tokens);
    }
    if let Some(max_iter) = args.max_iterations {
        loaded.config.agent.max_iterations = max_iter;
    }
    if let Some(step_to) = args.step_timeout {
        loaded.config.agent.step_timeout_secs = step_to;
    }
    if let Some(total_to) = args.total_timeout {
        loaded.config.agent.total_timeout_secs = total_to;
    }
    if args.no_stream {
        loaded.config.general.stream = false;
    }
    if args.hide_thinking {
        loaded.config.general.show_thinking = false;
    }
    if args.no_memory {
        loaded.config.memory.enabled = false;
    }
    if let Some(db_path) = &args.memory_db {
        loaded.config.memory.db_path = Some(db_path.clone());
    }
    if args.tui {
        loaded.config.tui.enabled = true;
    } else if args.no_tui {
        loaded.config.tui.enabled = false;
    }

    loaded.config.validate()?;
    logging::init_logging(&loaded.config.logging, args.verbose, args.log_json)?;

    let mut registry = ModelProfileRegistry::with_builtins();
    registry.apply_overrides(&loaded.config.profiles)?;

    let theme = Theme::detect(args.no_color);
    let workspace_root = args.workspace.clone().unwrap_or_else(|| cwd.clone());

    if let Some(cmd) = &args.command {
        return match cmd {
            Command::Doctor { json } => {
                let provider = build_provider(&loaded.config)?;
                run_doctor(
                    &loaded,
                    &registry,
                    provider,
                    &workspace_root,
                    args.no_color,
                    *json,
                    theme,
                )
                .await
            }
            Command::Models { inspect, json } => {
                let provider = build_provider(&loaded.config)?;
                run_models(&registry, provider, inspect.as_deref(), *json, theme).await
            }
            Command::Profiles { json } => run_profiles(&registry, *json, theme),
            Command::Config { action } => match action {
                ConfigCommand::Show => run_config_show(&loaded),
                ConfigCommand::Paths => {
                    run_config_paths(&loaded, theme);
                    Ok(())
                }
                ConfigCommand::Init { force, local } => {
                    run_config_init(&cwd, *local, *force, theme)
                }
            },
            Command::Eval { action } => match action {
                EvalCommand::List {
                    languages,
                    categories,
                    json,
                } => run_eval_list(languages, categories, *json, theme).await,
                EvalCommand::Run {
                    mode,
                    languages,
                    tasks,
                    categories,
                    seed,
                    task_timeout,
                    no_repair,
                    output,
                    json,
                } => {
                    if *task_timeout < 5 {
                        return Err(orness_core::OrnessError::InvalidArgument(
                            "--task-timeout must be at least 5 seconds".to_string(),
                        ));
                    }
                    let provider = build_provider(&loaded.config)?;
                    run_eval_suite(
                        &loaded,
                        &registry,
                        provider,
                        EvalRunArgs {
                            mode: *mode,
                            languages: languages.clone(),
                            task_ids: tasks.clone(),
                            categories: categories.clone(),
                            seed: *seed,
                            task_timeout_secs: *task_timeout,
                            use_repair_for_repair_tasks: !*no_repair,
                            output: output.clone(),
                            json: *json,
                        },
                        theme,
                    )
                    .await
                }
            },
        };
    }

    let provider = build_provider(&loaded.config)?;
    let requested_model = loaded.config.general.default_model.clone();
    let profile = registry.resolve(&requested_model).clone();

    let installed = provider.list_models().await.unwrap_or_default();
    let matched = registry.match_installed_model(&profile, &requested_model, &installed);

    let enable_thinking = if args.no_think {
        Some(false)
    } else if profile.supports_thinking {
        Some(true)
    } else {
        None
    };

    let workspace_instructions = orness_security::WorkspacePolicy::new(&workspace_root)
        .ok()
        .and_then(|policy| {
            match orness_memory::load_workspace_instructions(
                &policy,
                loaded.config.memory.instructions_max_tokens,
            ) {
                Ok(found) => found,
                Err(err) => {
                    eprintln!("{} ORNESS.md skipped: {err}", theme.warn("[warn]"));
                    None
                }
            }
        });

    let memory_store = if loaded.config.memory.enabled {
        let db_path = loaded
            .config
            .memory
            .db_path
            .clone()
            .unwrap_or_else(orness_memory::default_memory_db_path);
        match orness_memory::MemoryStore::open(&db_path) {
            Ok(store) => Some(std::sync::Arc::new(std::sync::Mutex::new(store))),
            Err(err) => {
                if args.resume.is_some() || args.session.is_some() {
                    return Err(err);
                }
                eprintln!(
                    "{} SQLite memory disabled for this run: {err}",
                    theme.warn("[warn]")
                );
                None
            }
        }
    } else {
        if args.resume.is_some() {
            return Err(orness_core::OrnessError::InvalidArgument(
                "--resume cannot be used with --no-memory (or memory.enabled = false)".to_string(),
            ));
        }
        None
    };

    let ws_policy_arc = orness_security::WorkspacePolicy::new(&workspace_root)
        .ok()
        .map(std::sync::Arc::new);
    let mcp_manager = if loaded.config.mcp.enabled && !loaded.config.mcp.servers.is_empty() {
        Some(std::sync::Arc::new(
            McpManager::connect_all(
                &loaded.config.mcp,
                ws_policy_arc.as_ref(),
                CancellationToken::new(),
            )
            .await,
        ))
    } else {
        None
    };

    let mut session = ChatSession::new(SessionConfig {
        session_id: args.session.clone(),
        profile,
        backend_model: matched.backend_model,
        permission_mode: loaded.config.general.permission_mode,
        context_budget: loaded.config.context,
        generation_overrides: loaded.config.generation,
        agent_config: loaded.config.agent,
        terminal_config: loaded.config.terminal,
        memory_config: loaded.config.memory,
        memory_store,
        workspace_instructions,
        inject_repo_context: !args.no_repo_context,
        agent_mode: args.agent,
        workspace_root,
        show_thinking: loaded.config.general.show_thinking,
        enable_thinking,
        stream: loaded.config.general.stream,
    })
    .with_phase6_context(
        loaded.config.routing.clone(),
        installed,
        loaded.config.mcp.clone(),
        mcp_manager.clone(),
    );

    if let Some(selector) = &args.resume {
        let store_arc = session.require_memory_store()?;
        let loaded_sess = store_arc
            .lock()
            .map_err(|_| {
                orness_core::OrnessError::Memory("memory store lock poisoned".to_string())
            })?
            .resolve_session(selector, Some(&session.workspace_root))?;
        let Some(found) = loaded_sess else {
            return Err(orness_core::OrnessError::Memory(format!(
                "no saved session found matching '{selector}' for workspace {}",
                session.workspace_root.display()
            )));
        };
        let restored_turns = found.record.turn_count;
        let restored_msgs = found.messages.len();
        session.restore_session(found);
        eprintln!(
            "{}",
            theme.muted(&format!(
                "[session] resumed {} ({restored_turns} turn(s), {restored_msgs} message(s))",
                session.session_id
            ))
        );
    } else if let Some(explicit_id) = &args.session {
        let existing = session
            .memory_store
            .as_ref()
            .and_then(|store_arc| store_arc.lock().ok())
            .and_then(|guard| guard.load_session(explicit_id).ok().flatten());
        if let Some(found) = existing {
            let restored_turns = found.record.turn_count;
            let restored_msgs = found.messages.len();
            session.restore_session(found);
            eprintln!(
                "{}",
                theme.muted(&format!(
                    "[session] attached {} ({restored_turns} turn(s), {restored_msgs} message(s))",
                    session.session_id
                ))
            );
        }
    }

    let run_result = if let Some(repair_cmd) = &args.repair {
        repl::execute_single_repair(
            provider,
            &registry,
            &mut session,
            repair_cmd,
            args.prompt.as_deref(),
            theme,
        )
        .await
    } else if args.plan {
        let goal = args
            .prompt
            .as_deref()
            .unwrap_or("Inspect this workspace and propose a structured implementation plan.");
        repl::execute_single_plan(provider, &registry, &mut session, goal, theme).await
    } else if args.review {
        let scope = ReviewScope::parse_arg(args.prompt.as_deref());
        repl::execute_single_review(provider, &registry, &mut session, &scope, None, theme).await
    } else if let Some(prompt) = &args.prompt {
        repl::execute_single_prompt(provider, &registry, &mut session, prompt, theme).await
    } else {
        let readiness = orness_tui::detect_tui_readiness(args.no_color);
        if args.tui && !readiness.interactive_tty() {
            Err(orness_core::OrnessError::InvalidArgument(
                "--tui requires an interactive TTY terminal; omit --tui or pass --no-tui for the line-based REPL"
                    .to_string(),
            ))
        } else {
            let launch_tui = loaded.config.tui.enabled && readiness.interactive_tty();
            if launch_tui {
                let options = orness_tui::TuiOptions {
                    theme: orness_tui::TuiTheme::detect(args.no_color),
                    show_drawer: loaded.config.tui.show_drawer,
                    tick_rate_ms: loaded.config.tui.tick_rate_ms,
                };
                orness_tui::run_tui(provider, &registry, &mut session, options).await
            } else {
                repl::run_interactive(provider, &registry, &mut session, &cwd, theme).await
            }
        }
    };

    if let Some(mgr) = &mcp_manager {
        mgr.shutdown_all().await;
    }
    run_result
}
