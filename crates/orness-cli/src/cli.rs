use std::path::PathBuf;

use clap::{Parser, Subcommand};

/// ORNESS — Local-first AI coding agent harness optimized for NIM AI language models.
#[derive(Debug, Clone, Parser)]
#[command(name = "orness", version, about)]
pub struct Cli {
    /// Model alias or backend tag (e.g., nim-2-coder, nim-3-coder, or an Ollama tag).
    #[arg(short, long, global = true)]
    pub model: Option<String>,

    /// Inference provider backend (Phase 1: ollama, mock).
    #[arg(long, global = true)]
    pub provider: Option<String>,

    /// Override the Ollama endpoint URL.
    #[arg(long, global = true)]
    pub ollama_url: Option<String>,

    /// Path to an explicit TOML configuration file.
    #[arg(long, global = true)]
    pub config: Option<PathBuf>,

    /// Run in read-only mode (recorded in session state; no file writes in Phase 1).
    #[arg(long, global = true)]
    pub readonly: bool,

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
        Ok(())
    }
}
