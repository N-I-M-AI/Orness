use std::path::Path;
use std::sync::Arc;

use orness_core::{
    DiagnosticCheck, DiagnosticReport, DiagnosticStatus, InferenceProvider, LoadedConfig,
    MemoryFit, ModelProfile, ModelProfileRegistry, ModelReadiness, OrnessConfig, OrnessError,
    Result, SystemInfo, TaskRole,
};
use orness_mcp::McpManager;
use tokio_util::sync::CancellationToken;

use crate::theme::Theme;

/// Runs environment, config, context, memory, provider, and NIM model readiness diagnostics.
pub async fn run_doctor(
    loaded: &LoadedConfig,
    registry: &ModelProfileRegistry,
    provider: Arc<dyn InferenceProvider>,
    workspace_root: &Path,
    no_color_flag: bool,
    json: bool,
    theme: Theme,
) -> Result<()> {
    let active_model = &loaded.config.general.default_model;
    let system = SystemInfo::collect();
    let health = provider.health_check().await;
    let installed_models = if health.reachable {
        provider.list_models().await.unwrap_or_default()
    } else {
        Vec::new()
    };

    let mut checks = Vec::new();
    let ram_summary = match system.total_memory_gib() {
        Some(gib) => format!(
            "{}/{} · {} cores · {:.1} GiB RAM",
            system.os,
            system.arch,
            system.cpu_cores.unwrap_or(0),
            gib
        ),
        None => format!(
            "{}/{} · {} cores · RAM unknown",
            system.os,
            system.arch,
            system.cpu_cores.unwrap_or(0)
        ),
    };
    checks.push(DiagnosticCheck {
        name: "system".to_string(),
        status: DiagnosticStatus::Ok,
        summary: ram_summary,
        hint: None,
    });

    let cfg_summary = if loaded.loaded_files.is_empty() {
        "using built-in defaults (no config file loaded)".to_string()
    } else {
        format!(
            "loaded {} file(s): {}",
            loaded.loaded_files.len(),
            loaded
                .loaded_files
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    checks.push(DiagnosticCheck {
        name: "config".to_string(),
        status: DiagnosticStatus::Ok,
        summary: cfg_summary,
        hint: if loaded.loaded_files.is_empty() {
            Some("Run `orness config init --local` to create .orness/config.toml".to_string())
        } else {
            None
        },
    });

    let active_profile = registry.resolve(active_model);
    checks.push(DiagnosticCheck {
        name: "profile".to_string(),
        status: DiagnosticStatus::Ok,
        summary: format!(
            "active '{}' -> profile '{}' (context {} tokens, protocol {:?})",
            active_model,
            active_profile.id,
            loaded.config.context.context_window,
            active_profile.tool_call_protocol
        ),
        hint: None,
    });

    // Model routing visibility check (deterministic; never downloads models).
    let routing_cfg = &loaded.config.routing;
    let routing_catalog = health.reachable.then_some(installed_models.as_slice());
    let mut route_parts = Vec::new();
    let mut any_fallback = false;
    for role in TaskRole::all() {
        let dec = routing_cfg.resolve(role, active_model, routing_catalog, registry);
        if dec.used_fallback {
            any_fallback = true;
        }
        let fb = if dec.used_fallback { "[fb]" } else { "" };
        route_parts.push(format!("{role}->{}{fb}", dec.profile_id));
    }
    checks.push(DiagnosticCheck {
        name: "routing".to_string(),
        status: if any_fallback {
            DiagnosticStatus::Warn
        } else {
            DiagnosticStatus::Ok
        },
        summary: format!(
            "{} · {}",
            if routing_cfg.has_custom_routes() {
                "custom [routing]"
            } else {
                "default (single model)"
            },
            route_parts.join(", ")
        ),
        hint: Some(
            "Configure `[routing]` in TOML (default, planning, review, coding, fast, fallback). Never pulls weights automatically."
                .to_string(),
        ),
    });

    // MCP server readiness check (with bounded connection & clean teardown).
    let ws_policy_arc = orness_security::WorkspacePolicy::new(workspace_root)
        .ok()
        .map(Arc::new);
    let mcp_mgr = if loaded.config.mcp.servers.is_empty() {
        None
    } else {
        Some(Arc::new(
            McpManager::connect_all(
                &loaded.config.mcp,
                ws_policy_arc.as_ref(),
                CancellationToken::new(),
            )
            .await,
        ))
    };

    let all_tools = orness_tools::ToolRegistry::with_phase4_and_mcp(mcp_mgr.clone()).list();
    let mut ro_count = 0_usize;
    let mut write_count = 0_usize;
    let mut exec_count = 0_usize;
    let mut git_write_count = 0_usize;
    let mut mcp_tool_count = 0_usize;
    for t in &all_tools {
        if t.name().starts_with("mcp:") {
            mcp_tool_count += 1;
        }
        match t.access() {
            orness_core::ToolAccess::ReadOnly => ro_count += 1,
            orness_core::ToolAccess::Write => write_count += 1,
            orness_core::ToolAccess::Execute => exec_count += 1,
            orness_core::ToolAccess::GitWrite => git_write_count += 1,
        }
    }
    checks.push(DiagnosticCheck {
        name: "agent".to_string(),
        status: DiagnosticStatus::Ok,
        summary: format!(
            "{} tools registered (read_only={ro_count}, write={write_count}, execute={exec_count}, git_write={git_write_count}, mcp={mcp_tool_count}) · max_iterations={} · max_repair_attempts={} · step_timeout={}s · total_timeout={}s",
            all_tools.len(),
            loaded.config.agent.max_iterations,
            loaded.config.agent.max_repair_attempts,
            loaded.config.agent.step_timeout_secs,
            loaded.config.agent.total_timeout_secs,
        ),
        hint: Some("Use `--agent`, `--plan`, `--review`, or `--repair <cmd>` with `--permission-mode <read-only|review|workspace-auto>`.".to_string()),
    });

    match &mcp_mgr {
        None => {
            checks.push(DiagnosticCheck {
                name: "mcp".to_string(),
                status: DiagnosticStatus::Ok,
                summary: "no MCP servers configured (add [mcp.servers.<name>] in TOML)".to_string(),
                hint: Some(
                    "External MCP tools are namespaced `mcp:<server>:<tool>` and require explicit approval by default (application-layer only; no OS sandboxing)."
                        .to_string(),
                ),
            });
        }
        Some(mgr) => {
            let total = mgr.statuses().len();
            let connected = mgr.connected_count();
            let failed = mgr
                .statuses()
                .iter()
                .filter(|s| s.enabled && !s.connected)
                .count();
            let status = if failed > 0 {
                DiagnosticStatus::Warn
            } else {
                DiagnosticStatus::Ok
            };
            checks.push(DiagnosticCheck {
                name: "mcp".to_string(),
                status,
                summary: format!(
                    "{connected}/{total} server(s) connected · {mcp_tool_count} MCP tool(s) discovered · approval-gated (application-layer only; no OS sandboxing)"
                ),
                hint: if failed > 0 {
                    Some("Run `/mcp` in REPL/TUI to inspect per-server errors.".to_string())
                } else {
                    None
                },
            });
            mgr.shutdown_all().await;
        }
    }

    checks.push(DiagnosticCheck {
        name: "security".to_string(),
        status: DiagnosticStatus::Ok,
        summary: format!(
            "permission_mode={} · secret redaction active · workspace boundary checks active (application-layer only; no OS-level sandboxing)",
            loaded.config.general.permission_mode
        ),
        hint: Some("Use `/permissions` or `--readonly` to tighten autonomous tool access.".to_string()),
    });

    checks.push(DiagnosticCheck {
        name: "terminal".to_string(),
        status: DiagnosticStatus::Ok,
        summary: format!(
            "default_timeout={}s · max_timeout={}s · max_output={} bytes",
            loaded.config.terminal.default_timeout_secs,
            loaded.config.terminal.max_timeout_secs,
            loaded.config.terminal.max_output_bytes,
        ),
        hint: None,
    });

    let tui_ready = orness_tui::detect_tui_readiness(no_color_flag);
    let tty_label = if tui_ready.interactive_tty() {
        match tui_ready.terminal_size {
            Some((cols, rows)) => format!("interactive TTY ({cols}x{rows})"),
            None => "interactive TTY".to_string(),
        }
    } else {
        "non-TTY (auto-falls back to line REPL)".to_string()
    };
    let color_label = if tui_ready.color_enabled {
        "color=enabled"
    } else if no_color_flag {
        "color=disabled (--no-color)"
    } else if tui_ready.no_color_env {
        "color=disabled (NO_COLOR)"
    } else {
        "color=disabled (non-TTY)"
    };
    let tui_mode_label = if loaded.config.tui.enabled {
        "enabled"
    } else {
        "disabled (--no-tui / config)"
    };
    checks.push(DiagnosticCheck {
        name: "tui".to_string(),
        status: DiagnosticStatus::Ok,
        summary: format!(
            "ratatui TUI ready ({tui_mode_label}) · {tty_label} · {color_label}"
        ),
        hint: Some(
            "Interactive TTY launches Ratatui TUI by default; pass `--no-tui` for the line-based REPL."
                .to_string(),
        ),
    });

    match orness_git::git_version().await {
        Ok(ver) => checks.push(DiagnosticCheck {
            name: "git".to_string(),
            status: DiagnosticStatus::Ok,
            summary: format!("{ver} available"),
            hint: None,
        }),
        Err(err) => checks.push(DiagnosticCheck {
            name: "git".to_string(),
            status: DiagnosticStatus::Warn,
            summary: format!("git unavailable: {err}"),
            hint: Some("Install git to enable git_status, git_diff, git_log, git_branch, git_commit, and checkpoints.".to_string()),
        }),
    }

    match orness_security::WorkspacePolicy::new(workspace_root) {
        Ok(ws_policy) => {
            match orness_context::RepoIndex::build(
                &ws_policy,
                &orness_context::IndexConfig::default(),
            ) {
                Ok(index) => checks.push(DiagnosticCheck {
                    name: "context".to_string(),
                    status: DiagnosticStatus::Ok,
                    summary: format!(
                        "tree-sitter ready (rust/python/ts/tsx/js/java) · {} file(s), {} symbol(s) ({}) · repo_tokens={}",
                        index.stats.total_files,
                        index.stats.total_symbols,
                        index.language_summary(),
                        loaded.config.context.repo_tokens,
                    ),
                    hint: None,
                }),
                Err(err) => checks.push(DiagnosticCheck {
                    name: "context".to_string(),
                    status: DiagnosticStatus::Warn,
                    summary: format!("repository indexing failed: {err}"),
                    hint: None,
                }),
            }

            match orness_memory::load_workspace_instructions(
                &ws_policy,
                loaded.config.memory.instructions_max_tokens,
            ) {
                Ok(Some(instr)) => checks.push(DiagnosticCheck {
                    name: "instructions".to_string(),
                    status: DiagnosticStatus::Ok,
                    summary: format!(
                        "{} detected ({} tok / max {}{})",
                        instr.path,
                        instr.estimated_tokens,
                        loaded.config.memory.instructions_max_tokens,
                        if instr.truncated { ", truncated" } else { "" }
                    ),
                    hint: None,
                }),
                Ok(None) => checks.push(DiagnosticCheck {
                    name: "instructions".to_string(),
                    status: DiagnosticStatus::Ok,
                    summary: "no ORNESS.md detected in workspace".to_string(),
                    hint: Some(
                        "Create ORNESS.md (or .orness/ORNESS.md) to supply bounded workspace instructions."
                            .to_string(),
                    ),
                }),
                Err(err) => checks.push(DiagnosticCheck {
                    name: "instructions".to_string(),
                    status: DiagnosticStatus::Warn,
                    summary: format!("ORNESS.md rejected: {err}"),
                    hint: Some(
                        "Ensure ORNESS.md stays inside the workspace root and is not an escaping symlink."
                            .to_string(),
                    ),
                }),
            }
        }
        Err(err) => checks.push(DiagnosticCheck {
            name: "context".to_string(),
            status: DiagnosticStatus::Warn,
            summary: format!("workspace policy initialization failed: {err}"),
            hint: None,
        }),
    }

    if loaded.config.memory.enabled {
        let db_path = loaded
            .config
            .memory
            .db_path
            .clone()
            .unwrap_or_else(orness_memory::default_memory_db_path);
        match orness_memory::MemoryStore::open(&db_path).and_then(|store| store.health_check()) {
            Ok(mem_health) => checks.push(DiagnosticCheck {
                name: "memory".to_string(),
                status: DiagnosticStatus::Ok,
                summary: format!(
                    "SQLite ready at {} (schema v{}, {} session(s), {} memory note(s); secret-redacted)",
                    mem_health.path,
                    mem_health.schema_version,
                    mem_health.session_count,
                    mem_health.memory_count,
                ),
                hint: Some(
                    "Use `/memory`, `/compact`, `/resume`, or `--resume` / `--no-memory`."
                        .to_string(),
                ),
            }),
            Err(err) => checks.push(DiagnosticCheck {
                name: "memory".to_string(),
                status: DiagnosticStatus::Warn,
                summary: format!("SQLite store unavailable at {}: {err}", db_path.display()),
                hint: Some(
                    "Set `--memory-db <path>`, `memory.db_path`, or `--no-memory`.".to_string(),
                ),
            }),
        }
    } else {
        checks.push(DiagnosticCheck {
            name: "memory".to_string(),
            status: DiagnosticStatus::Ok,
            summary: "SQLite persistence disabled (--no-memory or memory.enabled = false)"
                .to_string(),
            hint: None,
        });
    }

    if health.reachable {
        let ver = health.version.as_deref().unwrap_or("unknown");
        let latency = health.latency_ms.unwrap_or(0);
        let count = health.model_count.unwrap_or(installed_models.len());
        checks.push(DiagnosticCheck {
            name: "provider".to_string(),
            status: DiagnosticStatus::Ok,
            summary: format!(
                "{} reachable at {} (v{ver}, {latency}ms, {count} model(s))",
                health.provider_name, health.endpoint
            ),
            hint: None,
        });
    } else {
        checks.push(DiagnosticCheck {
            name: "provider".to_string(),
            status: DiagnosticStatus::Fail,
            summary: format!(
                "{} unreachable at {}: {}",
                health.provider_name,
                health.endpoint,
                health.error.as_deref().unwrap_or("connection failed")
            ),
            hint: Some(
                "Verify your local server (`ollama serve`, `llama-server`, LM Studio, or vLLM) and URL (`provider.ollama_url` / `provider.openai_url`), or use `--provider mock` for offline testing."
                    .to_string(),
            ),
        });
    }

    let ram_gib = system.total_memory_gib();
    let mut models_readiness = Vec::new();
    for id in ["nim-2-coder", "nim-3-coder"] {
        if let Some(profile) = registry.get(id) {
            let matched = registry.match_installed_model(profile, &profile.id, &installed_models);
            let fit = ram_gib.map(|g| profile.memory_fit(g));
            let fit_label = match fit {
                Some(MemoryFit::Comfortable) => "comfortable",
                Some(MemoryFit::Tight) => "tight",
                Some(MemoryFit::Insufficient) => "insufficient",
                None => "unknown",
            };
            let note = match fit {
                Some(MemoryFit::Insufficient) => Some(profile.hardware.notes.clone()),
                Some(MemoryFit::Tight) => Some(profile.hardware.notes.clone()),
                _ => None,
            };
            let status = if !health.reachable {
                DiagnosticStatus::Warn
            } else if matched.installed {
                if matches!(fit, Some(MemoryFit::Insufficient)) {
                    DiagnosticStatus::Warn
                } else {
                    DiagnosticStatus::Ok
                }
            } else {
                DiagnosticStatus::Warn
            };
            let summary = if matched.installed {
                format!(
                    "{} installed as '{}' (memory fit: {fit_label})",
                    profile.display_name, matched.backend_model
                )
            } else {
                format!(
                    "{} not installed (memory fit: {fit_label}, ~{:.1} GB Q4_K_M)",
                    profile.display_name, profile.hardware.estimated_weights_gb
                )
            };
            let hint = if matched.installed {
                note.clone()
            } else {
                Some(match &note {
                    Some(n) => format!("{} — {n}", profile.pull_hint()),
                    None => profile.pull_hint(),
                })
            };
            checks.push(DiagnosticCheck {
                name: format!("model:{id}"),
                status,
                summary,
                hint,
            });
            models_readiness.push(ModelReadiness {
                profile_id: profile.id.clone(),
                display_name: profile.display_name.clone(),
                default_tag: profile.default_ollama_tag.clone(),
                installed: matched.installed,
                memory_fit: fit_label.to_string(),
                note,
                pull_hint: matched.pull_hint,
            });
        }
    }

    let healthy = health.reachable && !checks.iter().any(|c| c.status == DiagnosticStatus::Fail);

    let report = DiagnosticReport {
        system,
        provider_health: health,
        checks,
        models_readiness,
        healthy,
    };

    if json {
        let out = serde_json::to_string_pretty(&report)
            .map_err(|e| OrnessError::Config(format!("failed to serialize doctor report: {e}")))?;
        println!("{out}");
    } else {
        println!("{}", theme.violet("ORNESS Doctor"));
        println!(
            "{}",
            theme.muted("────────────────────────────────────────")
        );
        for check in &report.checks {
            let badge = match check.status {
                DiagnosticStatus::Ok => theme.ok("[ OK ]"),
                DiagnosticStatus::Warn => theme.warn("[WARN]"),
                DiagnosticStatus::Fail => theme.err("[FAIL]"),
            };
            println!("{badge} {:<18} {}", check.name, check.summary);
            if let Some(hint) = &check.hint {
                println!("       {}", theme.muted(&format!("hint: {hint}")));
            }
        }
        println!();
        let footer = if report.healthy {
            theme.ok("Environment reachable. No model weights are downloaded automatically.")
        } else {
            theme.err("Provider check failed. See hints above.")
        };
        println!("{footer}");
    }

    Ok(())
}

/// Lists models advertised by the provider or inspects one model in detail.
pub async fn run_models(
    registry: &ModelProfileRegistry,
    provider: Arc<dyn InferenceProvider>,
    inspect: Option<&str>,
    json: bool,
    theme: Theme,
) -> Result<()> {
    if let Some(model) = inspect {
        let info = provider.inspect_model(model).await?;
        let profile = registry.resolve(&info.name);
        if json {
            let payload = serde_json::json!({
                "model": info,
                "matched_profile": profile.id,
            });
            let out = serde_json::to_string_pretty(&payload).map_err(|e| {
                OrnessError::Config(format!("failed to serialize model metadata: {e}"))
            })?;
            println!("{out}");
        } else {
            println!("{}", theme.violet(&format!("Model: {}", info.name)));
            println!("  Profile:       {}", profile.id);
            println!(
                "  Family:        {}",
                info.family.as_deref().unwrap_or("unknown")
            );
            println!(
                "  Parameters:    {}",
                info.parameter_size.as_deref().unwrap_or("unknown")
            );
            println!(
                "  Quantization:  {}",
                info.quantization_level.as_deref().unwrap_or("unknown")
            );
            println!(
                "  Context Len:   {}",
                info.context_length
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "unknown".to_string())
            );
            if !info.capabilities.is_empty() {
                println!("  Capabilities:  {}", info.capabilities.join(", "));
            }
        }
        return Ok(());
    }

    let models = provider.list_models().await?;
    if json {
        let entries: Vec<_> = models
            .iter()
            .map(|m| {
                let p = registry.resolve(&m.name);
                serde_json::json!({
                    "name": m.name,
                    "matched_profile": p.id,
                    "family": m.family,
                    "parameter_size": m.parameter_size,
                    "quantization_level": m.quantization_level,
                    "size_bytes": m.size_bytes,
                    "context_length": m.context_length,
                    "capabilities": m.capabilities,
                })
            })
            .collect();
        let out = serde_json::to_string_pretty(&serde_json::json!({
            "provider": provider.id(),
            "endpoint": provider.endpoint(),
            "models": entries,
        }))
        .map_err(|e| OrnessError::Config(format!("failed to serialize models list: {e}")))?;
        println!("{out}");
        return Ok(());
    }

    println!(
        "{} ({})",
        theme.violet("Installed Models"),
        theme.muted(&format!(
            "{} @ {}",
            provider.display_name(),
            provider.endpoint()
        ))
    );
    println!(
        "{}",
        theme.muted("────────────────────────────────────────")
    );
    if models.is_empty() {
        println!("{}", theme.muted("No models installed on this provider."));
        println!();
        println!("Target NIM profiles (run manually if you want to pull weights):");
        for id in ["nim-2-coder", "nim-3-coder"] {
            if let Some(p) = registry.get(id) {
                println!("  {:<14} {}", p.id, theme.muted(&p.pull_hint()));
            }
        }
        return Ok(());
    }

    for m in &models {
        let profile = registry.resolve(&m.name);
        let size = m
            .size_bytes
            .map(|b| format!("{:.1} GiB", b as f64 / (1024.0 * 1024.0 * 1024.0)))
            .unwrap_or_else(|| "-".to_string());
        let quant = m.quantization_level.as_deref().unwrap_or("-");
        println!(
            "  {:<42} profile={:<13} quant={:<7} size={}",
            m.name, profile.id, quant, size
        );
    }
    Ok(())
}

/// Prints built-in and user-customized model profiles.
pub fn run_profiles(registry: &ModelProfileRegistry, json: bool, theme: Theme) -> Result<()> {
    let profiles: Vec<&ModelProfile> = registry.list();
    if json {
        let out = serde_json::to_string_pretty(&profiles)
            .map_err(|e| OrnessError::Config(format!("failed to serialize profiles: {e}")))?;
        println!("{out}");
        return Ok(());
    }

    println!("{}", theme.violet("ORNESS Model Profiles"));
    println!(
        "{}",
        theme.muted("────────────────────────────────────────")
    );
    for p in profiles {
        println!("{} ({})", theme.text(&p.id), p.display_name);
        println!(
            "  arch: {} · params: {} · quant: {}",
            p.architecture, p.parameter_count, p.quantization
        );
        println!(
            "  context: {} default / {} native · tool protocol: {:?} · thinking: {}",
            p.default_context_window,
            p.native_context_window,
            p.tool_call_protocol,
            p.supports_thinking
        );
        println!(
            "  params: temp={:?} top_p={:?} top_k={:?} max_tokens={:?}",
            p.default_params.temperature,
            p.default_params.top_p,
            p.default_params.top_k,
            p.default_params.max_tokens
        );
        println!("  default tag: {}", theme.muted(&p.default_ollama_tag));
        println!("  hardware: {}", theme.muted(&p.hardware.notes));
        println!();
    }
    Ok(())
}

/// Shows active config, search paths, or initializes an example TOML config file.
pub fn run_config_show(loaded: &LoadedConfig) -> Result<()> {
    print!("{}", loaded.config.to_toml_pretty()?);
    Ok(())
}

pub fn run_config_paths(loaded: &LoadedConfig, theme: Theme) {
    println!("{}", theme.violet("Configuration Search Paths"));
    for path in &loaded.search_paths {
        let status = if loaded.loaded_files.contains(path) {
            theme.ok("[loaded]")
        } else {
            theme.muted("[absent]")
        };
        println!("  {status} {}", path.display());
    }
}

pub fn run_config_init(cwd: &Path, local: bool, force: bool, theme: Theme) -> Result<()> {
    let target = if local {
        cwd.join(".orness").join("config.toml")
    } else {
        OrnessConfig::global_config_path().ok_or_else(|| {
            OrnessError::Config(
                "could not resolve OS global config directory; try `orness config init --local`"
                    .to_string(),
            )
        })?
    };

    if target.exists() && !force {
        return Err(OrnessError::Config(format!(
            "config file already exists at {} (pass --force to overwrite)",
            target.display()
        )));
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|source| OrnessError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    std::fs::write(&target, OrnessConfig::example_toml()).map_err(|source| OrnessError::Io {
        path: target.clone(),
        source,
    })?;
    println!(
        "{} Wrote example configuration to {}",
        theme.ok("[ OK ]"),
        target.display()
    );
    Ok(())
}
