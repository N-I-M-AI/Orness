use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Arc;

use orness_core::{InferenceProvider, LoadedConfig, ModelProfileRegistry, OrnessError, Result};
use orness_eval::{
    EvalCategory, EvalConfig, EvalLanguage, EvalMode, EvalProgressEvent, EvalRunner,
    TaskOutcomeStatus, builtin_tasks, filter_tasks, probe_toolchains,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::theme::Theme;

/// Arguments for `orness eval run`.
#[derive(Debug, Clone)]
pub struct EvalRunArgs {
    pub mode: EvalMode,
    pub languages: Vec<EvalLanguage>,
    pub task_ids: Vec<String>,
    pub categories: Vec<EvalCategory>,
    pub seed: Option<u64>,
    pub task_timeout_secs: u64,
    pub use_repair_for_repair_tasks: bool,
    pub output: Option<PathBuf>,
    pub json: bool,
}

/// Lists built-in Phase 7 evaluation tasks and host language toolchain availability.
pub async fn run_eval_list(
    languages: &[EvalLanguage],
    categories: &[EvalCategory],
    json: bool,
    theme: Theme,
) -> Result<()> {
    let toolchains = probe_toolchains(CancellationToken::new()).await;
    let tasks = filter_tasks(builtin_tasks(), languages, &[], categories);

    if json {
        let payload = serde_json::json!({
            "toolchains": toolchains,
            "tasks": tasks.iter().map(|t| serde_json::json!({
                "id": t.id,
                "title": t.title,
                "language": t.language,
                "category": t.category,
                "files": t.files.len(),
                "toolchain_available": !t.requires_language_toolchain() || toolchains.is_available(t.language),
            })).collect::<Vec<_>>(),
        });
        let rendered = serde_json::to_string_pretty(&payload)
            .map_err(|e| OrnessError::Config(format!("failed to serialize eval task list: {e}")))?;
        println!("{rendered}");
        return Ok(());
    }

    println!("{}", theme.violet("ORNESS Evaluation Suite (Phase 7)"));
    println!(
        "{}",
        theme.muted("────────────────────────────────────────")
    );
    println!("Host Toolchains:");
    for lang in EvalLanguage::all() {
        if let Some(st) = toolchains.languages.get(&lang) {
            let badge = if st.available {
                theme.ok("[ OK ]")
            } else {
                theme.warn("[SKIP]")
            };
            let detail = st
                .version
                .as_deref()
                .or(st.note.as_deref())
                .unwrap_or("unavailable");
            println!("  {badge} {:<11} {detail}", lang.display_name());
        }
    }
    println!();
    println!("Benchmark Tasks ({}):", tasks.len());
    for task in &tasks {
        let avail = if !task.requires_language_toolchain() || toolchains.is_available(task.language)
        {
            theme.ok("ready")
        } else {
            theme.warn("skip ")
        };
        println!(
            "  [{avail}] {:<22} {:<10} {:<13} {}",
            task.id,
            task.language.as_str(),
            task.category.as_str(),
            task.title
        );
    }
    Ok(())
}

/// Runs the isolated multi-language benchmark suite comparing Raw vs ORNESS-wrapped models.
pub async fn run_eval_suite(
    loaded: &LoadedConfig,
    registry: &ModelProfileRegistry,
    provider: Arc<dyn InferenceProvider>,
    args: EvalRunArgs,
    theme: Theme,
) -> Result<()> {
    let requested_model = loaded.config.general.default_model.clone();
    let profile = registry.resolve(&requested_model).clone();
    let installed = provider.list_models().await.unwrap_or_default();
    let matched = registry.match_installed_model(&profile, &requested_model, &installed);

    let mut generation_overrides = loaded.config.generation.clone();
    if let Some(seed) = args.seed {
        generation_overrides.seed = Some(seed);
    }

    let eval_cfg = EvalConfig {
        mode: args.mode,
        profile,
        backend_model: matched.backend_model.clone(),
        budget: loaded.config.context,
        generation_overrides,
        agent_config: loaded.config.agent.clone(),
        terminal_config: loaded.config.terminal.clone(),
        languages: args.languages,
        task_ids: args.task_ids,
        categories: args.categories,
        task_timeout_secs: args.task_timeout_secs,
        use_repair_for_repair_tasks: args.use_repair_for_repair_tasks,
    };

    let is_sim = provider.id().eq_ignore_ascii_case("mock");
    eprintln!(
        "{}",
        theme.muted(&format!(
            "[eval · {} · provider={} · model={} · mode={} · ctx={}]",
            if is_sim { "SIMULATED" } else { "LIVE" },
            provider.id(),
            matched.backend_model,
            args.mode,
            loaded.config.context.context_window,
        ))
    );

    let cancel = CancellationToken::new();
    let cancel_sig = cancel.clone();
    let sig_handle = tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            cancel_sig.cancel();
        }
    });

    let (tx, mut rx) = mpsc::unbounded_channel::<EvalProgressEvent>();
    let progress_task = tokio::spawn(async move {
        let mut stderr = io::stderr();
        while let Some(ev) = rx.recv().await {
            let badge = match ev.status {
                TaskOutcomeStatus::Passed => theme.ok("PASS"),
                TaskOutcomeStatus::Failed => theme.err("FAIL"),
                TaskOutcomeStatus::Error => theme.err("ERR "),
                TaskOutcomeStatus::SkippedToolchainUnavailable => theme.warn("SKIP"),
            };
            let _ = writeln!(
                stderr,
                "  [{badge}] {:<22} {:<10} {:<6} tok={:<6} {}ms",
                ev.task_id, ev.language, ev.variant, ev.total_tokens, ev.wall_clock_ms
            );
            let _ = stderr.flush();
        }
    });

    let runner = EvalRunner::new(provider, builtin_tasks());
    let report = runner.run(&eval_cfg, cancel, Some(tx)).await;
    sig_handle.abort();
    let _ = progress_task.await;
    let report = report?;

    if let Some(out_path) = &args.output {
        let written = report.write_artifact(out_path)?;
        for path in written {
            eprintln!(
                "{}",
                theme.muted(&format!("[eval] wrote report artifact: {}", path.display()))
            );
        }
    }

    if args.json {
        println!("{}", report.to_json_pretty()?);
    } else {
        println!("{}", report.render_markdown());
    }
    Ok(())
}
