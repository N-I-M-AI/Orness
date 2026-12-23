use std::path::PathBuf;

use clap::{Parser, Subcommand};
use orness_core::PermissionMode;
use orness_eval::{EvalCategory, EvalLanguage, EvalMode};

/// ORNESS — Local-first AI coding agent harness optimized for NIM AI language models.
#[derive(Debug, Clone, Parser)]
#[command(name = "orness", version, about)]
pub struct Cli {
    /// Model alias or backend tag (e.g., nim-2-coder, nim-3-coder, or an Ollama tag).
    #[arg(short, long, global = true)]
    pub model: Option<String>,

    /// Inference provider backend (ollama, llamacpp, lmstudio, vllm, openai-compatible, mock).
    #[arg(long, global = true)]
    pub provider: Option<String>,

    /// Override the Ollama endpoint URL.
    #[arg(long, global = true)]
    pub ollama_url: Option<String>,

    /// Override the OpenAI-compatible/llama.cpp/LM Studio/vLLM base URL.
    #[arg(long, global = true)]
    pub openai_url: Option<String>,

    /// Optional API key for OpenAI-compatible endpoints (prefer ORNESS_API_KEY env var).
    #[arg(long, global = true)]
    pub api_key: Option<String>,

    /// Path to an explicit TOML configuration file.
    #[arg(long, global = true)]
    pub config: Option<PathBuf>,

    /// Permission mode controlling autonomous actions (read-only, review, workspace-auto).
    #[arg(long, global = true, conflicts_with = "readonly")]
    pub permission_mode: Option<PermissionMode>,

    /// Shorthand for `--permission-mode read-only` (no writes, commands, or git mutations).
    #[arg(long, global = true)]
    pub readonly: bool,

    /// Enable bounded agent loop with workspace inspection, editing, terminal, and Git tools.
    #[arg(long, global = true)]
    pub agent: bool,

    /// Run strictly read-only planning mode (explores workspace and outputs a numbered plan).
    #[arg(long, global = true, conflicts_with_all = ["review", "repair"])]
    pub plan: bool,

    /// Run strictly read-only code review mode (inspects diffs or files and outputs ranked findings).
    #[arg(long, global = true, conflicts_with_all = ["plan", "repair"])]
    pub review: bool,

    /// Run bounded test-driven repair loop (detect -> patch -> verify) using COMMAND.
    #[arg(
        long,
        global = true,
        value_name = "COMMAND",
        conflicts_with_all = ["plan", "review", "readonly"]
    )]
    pub repair: Option<String>,

    /// Disable connecting configured MCP servers for this invocation.
    #[arg(long, global = true)]
    pub no_mcp: bool,

    /// Override maximum agent loop iterations (minimum 1).
    #[arg(long, global = true)]
    pub max_iterations: Option<u32>,

    /// Override per-step agent timeout in seconds (minimum 1).
    #[arg(long, global = true)]
    pub step_timeout: Option<u64>,

    /// Override overall agent run timeout in seconds (minimum 1).
    #[arg(long, global = true)]
    pub total_timeout: Option<u64>,

    /// Override workspace root directory for agent tools (defaults to cwd).
    #[arg(long, global = true)]
    pub workspace: Option<PathBuf>,

    /// Resume the latest workspace session (or a specific session ID / unique prefix).
    #[arg(
        long,
        global = true,
        num_args = 0..=1,
        default_missing_value = "latest",
        value_name = "SESSION_ID",
        conflicts_with = "session"
    )]
    pub resume: Option<String>,

    /// Bind or resume a specific session identifier.
    #[arg(long, global = true, value_name = "SESSION_ID")]
    pub session: Option<String>,

    /// Disable SQLite session persistence and project memory for this invocation.
    #[arg(long, global = true)]
    pub no_memory: bool,

    /// Override the local SQLite memory database file path.
    #[arg(long, global = true, value_name = "PATH")]
    pub memory_db: Option<PathBuf>,

    /// Disable automatic Tree-sitter repository context injection in agent mode.
    #[arg(long, global = true)]
    pub no_repo_context: bool,

    /// Override the context window token limit (minimum 512).
    #[arg(long, global = true)]
    pub context_window: Option<u32>,

    /// Override sampling temperature (0.0 to 2.0).
    #[arg(long, global = true)]
    pub temperature: Option<f32>,

    /// Override maximum generated tokens per response.
    #[arg(long, global = true)]
    pub max_tokens: Option<u32>,

    /// Request backends supporting reasoning mode to disable thinking output.
    #[arg(long, global = true)]
    pub no_think: bool,

    /// Suppress rendering of <think> / reasoning blocks in terminal output.
    #[arg(long, global = true)]
    pub hide_thinking: bool,

    /// Collect the full response before printing instead of streaming chunks.
    #[arg(long, global = true)]
    pub no_stream: bool,

    /// Disable ANSI styling and colors.
    #[arg(long, global = true)]
    pub no_color: bool,

    /// Launch the interactive Ratatui terminal UI (requires an interactive TTY).
    #[arg(long, global = true, conflicts_with = "no_tui")]
    pub tui: bool,

    /// Disable the Ratatui TUI and use the line-based streaming REPL instead.
    #[arg(long, global = true)]
    pub no_tui: bool,

    /// Enable verbose diagnostic logging (debug level).
    #[arg(short, long, global = true)]
    pub verbose: bool,

    /// Emit structured JSON logs.
    #[arg(long, global = true)]
    pub log_json: bool,

    /// Optional single-shot prompt. Omit to start the interactive REPL.
    #[arg(value_name = "PROMPT")]
    pub prompt: Option<String>,

    #[command(subcommand)]
    pub command: Option<Command>,
}

/// Top-level subcommands supported in Phase 1.
#[derive(Debug, Clone, Subcommand)]
pub enum Command {
    /// Inspect hardware, configuration, provider health, and NIM model readiness.
    Doctor {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// List models available on the configured provider and inspect metadata.
    Models {
        /// Fetch detailed metadata for a specific model via the provider API.
        #[arg(long)]
        inspect: Option<String>,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show built-in and custom ORNESS model profiles.
    Profiles {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Inspect or initialize ORNESS TOML configuration files.
    Config {
        #[command(subcommand)]
        action: ConfigCommand,
    },
    /// Run or inspect reproducible multi-language evaluation benchmarks (Raw vs ORNESS).
    Eval {
        #[command(subcommand)]
        action: EvalCommand,
    },
}

/// Actions under `orness eval`.
#[derive(Debug, Clone, Subcommand)]
pub enum EvalCommand {
    /// List built-in multi-language benchmark tasks and detected host toolchains.
    List {
        /// Filter tasks by language (repeatable: python, java, javascript, typescript, rust).
        #[arg(long = "lang")]
        languages: Vec<EvalLanguage>,
        /// Filter tasks by category (repeatable: bug_fix, multi_file, targeted_edit, repair, plan_review).
        #[arg(long = "category")]
        categories: Vec<EvalCategory>,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Execute isolated multi-language benchmarks comparing Raw vs ORNESS-wrapped runs.
    Run {
        /// Evaluation mode: raw, orness, or compare (default: compare).
        #[arg(long, default_value = "compare")]
        mode: EvalMode,
        /// Filter tasks by language (repeatable: python, java, javascript, typescript, rust).
        #[arg(long = "lang")]
        languages: Vec<EvalLanguage>,
        /// Filter tasks by exact task ID (repeatable).
        #[arg(long = "task")]
        tasks: Vec<String>,
        /// Filter tasks by category (repeatable: bug_fix, multi_file, targeted_edit, repair, plan_review).
        #[arg(long = "category")]
        categories: Vec<EvalCategory>,
        /// Optional deterministic sampling seed passed to the inference provider.
        #[arg(long)]
        seed: Option<u64>,
        /// Per-task wall-clock timeout in seconds (minimum 5).
        #[arg(long, default_value_t = 180)]
        task_timeout: u64,
        /// Disable specialized `run_repair` loop on repair tasks (use standard agent loop instead).
        #[arg(long)]
        no_repair: bool,
        /// Write redacted evaluation report artifact(s) to PATH (.json, .md, or base path for both).
        #[arg(short, long, value_name = "PATH")]
        output: Option<PathBuf>,
        /// Print machine-readable JSON report to stdout instead of Markdown summary tables.
        #[arg(long)]
        json: bool,
    },
}

/// Actions under `orness config`.
#[derive(Debug, Clone, Subcommand)]
pub enum ConfigCommand {
    /// Print the effective merged configuration as TOML.
    Show,
    /// Print configuration search paths and loaded files.
    Paths,
    /// Write an example configuration file.
    Init {
        /// Overwrite an existing file.
        #[arg(long)]
        force: bool,
        /// Write `.orness/config.toml` inside the current directory instead of global config.
        #[arg(long)]
        local: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_core_cli_invocations() -> Result<(), clap::Error> {
        let bare = Cli::try_parse_from(["orness"])?;
        assert!(bare.prompt.is_none());
        assert!(bare.command.is_none());

        let m2 = Cli::try_parse_from(["orness", "--model", "nim-2-coder"])?;
        assert_eq!(m2.model.as_deref(), Some("nim-2-coder"));

        let ro = Cli::try_parse_from(["orness", "--readonly", "Explain this repository"])?;
        assert!(ro.readonly);
        assert_eq!(ro.prompt.as_deref(), Some("Explain this repository"));

        let doc = Cli::try_parse_from(["orness", "doctor", "--json"])?;
        assert!(matches!(doc.command, Some(Command::Doctor { json: true })));

        let cfg = Cli::try_parse_from(["orness", "config", "show"])?;
        assert!(matches!(
            cfg.command,
            Some(Command::Config {
                action: ConfigCommand::Show
            })
        ));

        let ag = Cli::try_parse_from([
            "orness",
            "--agent",
            "--readonly",
            "--max-iterations",
            "5",
            "--step-timeout",
            "60",
            "--total-timeout",
            "180",
            "--workspace",
            "/tmp/demo",
            "Inspect Cargo.toml",
        ])?;
        assert!(ag.agent);
        assert!(ag.readonly);
        assert_eq!(ag.max_iterations, Some(5));
        assert_eq!(ag.step_timeout, Some(60));
        assert_eq!(ag.total_timeout, Some(180));
        assert_eq!(ag.workspace, Some(PathBuf::from("/tmp/demo")));
        assert_eq!(ag.prompt.as_deref(), Some("Inspect Cargo.toml"));

        let pm = Cli::try_parse_from(["orness", "--permission-mode", "workspace-auto", "--agent"])?;
        assert_eq!(pm.permission_mode, Some(PermissionMode::WorkspaceAuto));
        assert!(
            Cli::try_parse_from(["orness", "--readonly", "--permission-mode", "review"]).is_err()
        );

        let res_latest = Cli::try_parse_from(["orness", "--resume"])?;
        assert_eq!(res_latest.resume.as_deref(), Some("latest"));

        let res_id = Cli::try_parse_from(["orness", "--resume", "s-abc", "Continue task"])?;
        assert_eq!(res_id.resume.as_deref(), Some("s-abc"));
        assert_eq!(res_id.prompt.as_deref(), Some("Continue task"));

        let sess = Cli::try_parse_from([
            "orness",
            "--session",
            "custom-1",
            "--memory-db",
            "/tmp/orness.db",
            "--no-repo-context",
        ])?;
        assert_eq!(sess.session.as_deref(), Some("custom-1"));
        assert_eq!(sess.memory_db, Some(PathBuf::from("/tmp/orness.db")));
        assert!(sess.no_repo_context);

        let no_mem = Cli::try_parse_from(["orness", "--no-memory"])?;
        assert!(no_mem.no_memory);
        assert!(Cli::try_parse_from(["orness", "--resume", "--session", "x"]).is_err());

        let tui_flag = Cli::try_parse_from(["orness", "--tui"])?;
        assert!(tui_flag.tui);
        assert!(!tui_flag.no_tui);

        let no_tui_flag = Cli::try_parse_from(["orness", "--no-tui"])?;
        assert!(no_tui_flag.no_tui);
        assert!(!no_tui_flag.tui);

        assert!(Cli::try_parse_from(["orness", "--tui", "--no-tui"]).is_err());

        let plan_flag = Cli::try_parse_from(["orness", "--plan", "Add retry helper"])?;
        assert!(plan_flag.plan);
        assert_eq!(plan_flag.prompt.as_deref(), Some("Add retry helper"));

        let review_flag = Cli::try_parse_from(["orness", "--review", "staged"])?;
        assert!(review_flag.review);
        assert_eq!(review_flag.prompt.as_deref(), Some("staged"));

        let repair_flag = Cli::try_parse_from([
            "orness",
            "--repair",
            "cargo test",
            "--openai-url",
            "http://127.0.0.1:8080/v1",
            "--no-mcp",
        ])?;
        assert_eq!(repair_flag.repair.as_deref(), Some("cargo test"));
        assert_eq!(
            repair_flag.openai_url.as_deref(),
            Some("http://127.0.0.1:8080/v1")
        );
        assert!(repair_flag.no_mcp);

        assert!(Cli::try_parse_from(["orness", "--plan", "--review"]).is_err());
        assert!(Cli::try_parse_from(["orness", "--repair", "cargo test", "--readonly"]).is_err());

        let eval_list = Cli::try_parse_from([
            "orness", "eval", "list", "--lang", "python", "--lang", "rust", "--json",
        ])?;
        assert!(matches!(
            eval_list.command,
            Some(Command::Eval {
                action: EvalCommand::List { json: true, .. }
            })
        ));

        let eval_run = Cli::try_parse_from([
            "orness",
            "--provider",
            "mock",
            "eval",
            "run",
            "--mode",
            "compare",
            "--lang",
            "rust",
            "--task",
            "rs-multifile-stats",
            "--seed",
            "42",
            "--task-timeout",
            "90",
            "--output",
            "/tmp/report.json",
            "--json",
        ])?;
        assert!(matches!(
            eval_run.command,
            Some(Command::Eval {
                action: EvalCommand::Run {
                    mode: EvalMode::Compare,
                    seed: Some(42),
                    task_timeout: 90,
                    json: true,
                    ..
                }
            })
        ));
        Ok(())
    }
}
