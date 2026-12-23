use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use url::Url;

use crate::error::{OrnessError, Result};
use crate::profile::ModelProfileOverride;
use crate::types::{ContextBudget, GenerationParams, PermissionMode};

/// Top-level ORNESS configuration.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct OrnessConfig {
    #[serde(default)]
    pub general: GeneralConfig,
    #[serde(default)]
    pub provider: ProviderConfig,
    #[serde(default)]
    pub context: ContextBudget,
    #[serde(default)]
    pub generation: GenerationParams,
    #[serde(default)]
    pub agent: AgentConfig,
    #[serde(default)]
    pub terminal: TerminalConfig,
    #[serde(default)]
    pub memory: MemoryConfig,
    #[serde(default)]
    pub tui: TuiConfig,
    #[serde(default)]
    pub logging: LoggingConfig,
    #[serde(default)]
    pub profiles: BTreeMap<String, ModelProfileOverride>,
}

/// General CLI and session defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneralConfig {
    pub default_model: String,
    pub permission_mode: PermissionMode,
    pub stream: bool,
    pub show_thinking: bool,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            default_model: "nim-2-coder".to_string(),
            permission_mode: PermissionMode::Review,
            stream: true,
            show_thinking: true,
        }
    }
}

/// Inference backend connection settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderConfig {
    pub kind: String,
    pub ollama_url: String,
    pub keep_alive: String,
    pub connect_timeout_secs: u64,
    pub request_timeout_secs: u64,
    pub max_retries: u32,
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            kind: "ollama".to_string(),
            ollama_url: "http://127.0.0.1:11434".to_string(),
            keep_alive: "5m".to_string(),
            connect_timeout_secs: 5,
            request_timeout_secs: 180,
            max_retries: 2,
        }
    }
}

/// Bounded execution settings for the Phase 2 agent engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentConfig {
    pub max_iterations: u32,
    pub max_tool_calls_per_turn: u32,
    pub step_timeout_secs: u64,
    pub total_timeout_secs: u64,
    pub tool_timeout_secs: u64,
    pub max_malformed_retries: u32,
    pub max_repeated_actions: u32,
    pub max_tool_output_bytes: usize,
    pub max_total_tokens: u32,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            max_iterations: 8,
            max_tool_calls_per_turn: 4,
            step_timeout_secs: 120,
            total_timeout_secs: 300,
            tool_timeout_secs: 15,
            max_malformed_retries: 2,
            max_repeated_actions: 2,
            max_tool_output_bytes: 6_144,
            max_total_tokens: 24_576,
        }
    }
}

impl AgentConfig {
    /// Validates agent execution bounds.
    pub fn validate(&self) -> Result<()> {
        if self.max_iterations < 1 {
            return Err(OrnessError::Config(
                "agent.max_iterations must be at least 1".to_string(),
            ));
        }
        if self.max_tool_calls_per_turn < 1 {
            return Err(OrnessError::Config(
                "agent.max_tool_calls_per_turn must be at least 1".to_string(),
            ));
        }
        if self.step_timeout_secs < 1 {
            return Err(OrnessError::Config(
                "agent.step_timeout_secs must be at least 1".to_string(),
            ));
        }
        if self.total_timeout_secs < 1 {
            return Err(OrnessError::Config(
                "agent.total_timeout_secs must be at least 1".to_string(),
            ));
        }
        if self.tool_timeout_secs < 1 {
            return Err(OrnessError::Config(
                "agent.tool_timeout_secs must be at least 1".to_string(),
            ));
        }
        if self.max_tool_output_bytes < 256 {
            return Err(OrnessError::Config(
                "agent.max_tool_output_bytes must be at least 256".to_string(),
            ));
        }
        if self.max_total_tokens < 512 {
            return Err(OrnessError::Config(
                "agent.max_total_tokens must be at least 512".to_string(),
            ));
        }
        Ok(())
    }
}

/// Managed terminal command execution settings (Phase 3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalConfig {
    pub default_timeout_secs: u64,
    pub max_timeout_secs: u64,
    pub max_output_bytes: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
}

impl Default for TerminalConfig {
    fn default() -> Self {
        Self {
            default_timeout_secs: 30,
            max_timeout_secs: 120,
            max_output_bytes: 4_096,
            shell: None,
        }
    }
}

impl TerminalConfig {
    /// Validates managed command execution bounds.
    pub fn validate(&self) -> Result<()> {
        if self.default_timeout_secs < 1 {
            return Err(OrnessError::Config(
                "terminal.default_timeout_secs must be at least 1".to_string(),
            ));
        }
        if self.max_timeout_secs < self.default_timeout_secs {
            return Err(OrnessError::Config(format!(
                "terminal.max_timeout_secs ({}) must be >= default_timeout_secs ({})",
                self.max_timeout_secs, self.default_timeout_secs
            )));
        }
        if self.max_output_bytes < 256 {
            return Err(OrnessError::Config(
                "terminal.max_output_bytes must be at least 256".to_string(),
            ));
        }
        Ok(())
    }
}

/// Local SQLite memory, session persistence, `ORNESS.md`, and compaction settings (Phase 4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryConfig {
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub db_path: Option<PathBuf>,
    pub instructions_max_tokens: u32,
    pub auto_compact_threshold_pct: u8,
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            db_path: None,
            instructions_max_tokens: 256,
            auto_compact_threshold_pct: 80,
        }
    }
}

impl MemoryConfig {
    /// Validates memory persistence and compaction bounds.
    pub fn validate(&self) -> Result<()> {
        if self.instructions_max_tokens < 32 {
            return Err(OrnessError::Config(
                "memory.instructions_max_tokens must be at least 32".to_string(),
            ));
        }
        if !(50..=100).contains(&self.auto_compact_threshold_pct) {
            return Err(OrnessError::Config(format!(
                "memory.auto_compact_threshold_pct must be between 50 and 100, got {}",
                self.auto_compact_threshold_pct
            )));
        }
        Ok(())
    }
}

/// Interactive Ratatui terminal UI settings (Phase 5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TuiConfig {
    pub enabled: bool,
    pub show_drawer: bool,
    pub tick_rate_ms: u64,
}

impl Default for TuiConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            show_drawer: false,
            tick_rate_ms: 100,
        }
    }
}

impl TuiConfig {
    /// Validates interactive TUI runtime bounds.
    pub fn validate(&self) -> Result<()> {
        if !(16..=1000).contains(&self.tick_rate_ms) {
            return Err(OrnessError::Config(format!(
                "tui.tick_rate_ms must be between 16 and 1000, got {}",
                self.tick_rate_ms
            )));
        }
        Ok(())
    }
}

/// Structured logging settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoggingConfig {
    pub level: String,
    pub json: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<PathBuf>,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: "warn".to_string(),
            json: false,
            file: None,
        }
    }
}

/// Inputs controlling layered config discovery.
#[derive(Debug, Clone)]
pub struct ConfigLoadOptions {
    pub cwd: PathBuf,
    pub explicit_path: Option<PathBuf>,
    pub include_env: bool,
}

/// Configuration result paired with discovery metadata for diagnostics.
#[derive(Debug, Clone)]
pub struct LoadedConfig {
    pub config: OrnessConfig,
    pub loaded_files: Vec<PathBuf>,
    pub search_paths: Vec<PathBuf>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct OrnessConfigLayer {
    #[serde(default)]
    general: Option<GeneralConfigLayer>,
    #[serde(default)]
    provider: Option<ProviderConfigLayer>,
    #[serde(default)]
    context: Option<ContextBudgetLayer>,
    #[serde(default)]
    generation: Option<GenerationParams>,
    #[serde(default)]
    agent: Option<AgentConfigLayer>,
    #[serde(default)]
    terminal: Option<TerminalConfigLayer>,
    #[serde(default)]
    memory: Option<MemoryConfigLayer>,
    #[serde(default)]
    tui: Option<TuiConfigLayer>,
    #[serde(default)]
    logging: Option<LoggingConfigLayer>,
    #[serde(default)]
    profiles: BTreeMap<String, ModelProfileOverride>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct GeneralConfigLayer {
    default_model: Option<String>,
    permission_mode: Option<PermissionMode>,
    stream: Option<bool>,
    show_thinking: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct ProviderConfigLayer {
    kind: Option<String>,
    ollama_url: Option<String>,
    keep_alive: Option<String>,
    connect_timeout_secs: Option<u64>,
    request_timeout_secs: Option<u64>,
    max_retries: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct ContextBudgetLayer {
    context_window: Option<u32>,
    system_tokens: Option<u32>,
    user_tokens: Option<u32>,
    repo_tokens: Option<u32>,
    tool_definitions_tokens: Option<u32>,
    tool_results_tokens: Option<u32>,
    history_tokens: Option<u32>,
    response_reserve_tokens: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct AgentConfigLayer {
    max_iterations: Option<u32>,
    max_tool_calls_per_turn: Option<u32>,
    step_timeout_secs: Option<u64>,
    total_timeout_secs: Option<u64>,
    tool_timeout_secs: Option<u64>,
    max_malformed_retries: Option<u32>,
    max_repeated_actions: Option<u32>,
    max_tool_output_bytes: Option<usize>,
    max_total_tokens: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct TerminalConfigLayer {
    default_timeout_secs: Option<u64>,
    max_timeout_secs: Option<u64>,
    max_output_bytes: Option<usize>,
    shell: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct MemoryConfigLayer {
    enabled: Option<bool>,
    db_path: Option<PathBuf>,
    instructions_max_tokens: Option<u32>,
    auto_compact_threshold_pct: Option<u8>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct TuiConfigLayer {
    enabled: Option<bool>,
    show_drawer: Option<bool>,
    tick_rate_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct LoggingConfigLayer {
    level: Option<String>,
    json: Option<bool>,
    file: Option<PathBuf>,
}

impl OrnessConfig {
    /// Returns the default global configuration file path, if the OS exposes a config dir.
    pub fn global_config_path() -> Option<PathBuf> {
        dirs::config_dir().map(|dir| dir.join("orness").join("config.toml"))
    }

    /// Loads configuration with precedence: defaults < global < project < explicit < env.
    pub fn load(options: &ConfigLoadOptions) -> Result<LoadedConfig> {
        let mut config = Self::default();
        let mut loaded_files = Vec::new();
        let mut search_paths = Vec::new();

        if let Some(global) = Self::global_config_path() {
            search_paths.push(global.clone());
            if global.is_file() {
                config.merge_file(&global)?;
                loaded_files.push(global);
            }
        }

        let project_dot = options.cwd.join(".orness").join("config.toml");
        let project_root = options.cwd.join("orness.toml");
        search_paths.push(project_dot.clone());
        search_paths.push(project_root.clone());

        if project_dot.is_file() {
            config.merge_file(&project_dot)?;
            loaded_files.push(project_dot);
        } else if project_root.is_file() {
            config.merge_file(&project_root)?;
            loaded_files.push(project_root);
        }

        if let Some(explicit) = &options.explicit_path {
            search_paths.push(explicit.clone());
            if !explicit.is_file() {
                return Err(OrnessError::Config(format!(
                    "explicit config file does not exist: {}",
                    explicit.display()
                )));
            }
            config.merge_file(explicit)?;
            loaded_files.push(explicit.clone());
        }

        if options.include_env {
            config.apply_env_overrides()?;
        }

        config.validate()?;
        Ok(LoadedConfig {
            config,
            loaded_files,
            search_paths,
        })
    }

    /// Parses and merges a partial TOML layer from disk.
    pub fn merge_file(&mut self, path: &Path) -> Result<()> {
        let content = fs::read_to_string(path).map_err(|source| OrnessError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        self.merge_toml_str(&content, path)
    }

    /// Parses and merges a partial TOML string with source path attribution.
    pub fn merge_toml_str(&mut self, toml_str: &str, path: &Path) -> Result<()> {
        let layer: OrnessConfigLayer =
            toml::from_str(toml_str).map_err(|source| OrnessError::ConfigParse {
                path: path.to_path_buf(),
                source: Box::new(source),
            })?;
        self.apply_layer(layer);
        Ok(())
    }

    fn apply_layer(&mut self, layer: OrnessConfigLayer) {
        if let Some(g) = layer.general {
            if let Some(v) = g.default_model {
                self.general.default_model = v;
            }
            if let Some(v) = g.permission_mode {
                self.general.permission_mode = v;
            }
            if let Some(v) = g.stream {
                self.general.stream = v;
            }
            if let Some(v) = g.show_thinking {
                self.general.show_thinking = v;
            }
        }
        if let Some(p) = layer.provider {
            if let Some(v) = p.kind {
                self.provider.kind = v;
            }
            if let Some(v) = p.ollama_url {
                self.provider.ollama_url = v;
            }
            if let Some(v) = p.keep_alive {
                self.provider.keep_alive = v;
            }
            if let Some(v) = p.connect_timeout_secs {
                self.provider.connect_timeout_secs = v;
            }
            if let Some(v) = p.request_timeout_secs {
                self.provider.request_timeout_secs = v;
            }
            if let Some(v) = p.max_retries {
                self.provider.max_retries = v;
            }
        }
        if let Some(c) = layer.context {
            let explicit_sub_budget = c.system_tokens.is_some()
                || c.user_tokens.is_some()
                || c.repo_tokens.is_some()
                || c.tool_definitions_tokens.is_some()
                || c.tool_results_tokens.is_some()
                || c.history_tokens.is_some()
                || c.response_reserve_tokens.is_some();

            if let Some(window) = c.context_window
                && !explicit_sub_budget
            {
                self.context = self.context.scaled_to(window);
            } else {
                if let Some(v) = c.context_window {
                    self.context.context_window = v;
                }
                if let Some(v) = c.system_tokens {
                    self.context.system_tokens = v;
                }
                if let Some(v) = c.user_tokens {
                    self.context.user_tokens = v;
                }
                if let Some(v) = c.repo_tokens {
                    self.context.repo_tokens = v;
                }
                if let Some(v) = c.tool_definitions_tokens {
                    self.context.tool_definitions_tokens = v;
                }
                if let Some(v) = c.tool_results_tokens {
                    self.context.tool_results_tokens = v;
                }
                if let Some(v) = c.history_tokens {
                    self.context.history_tokens = v;
                }
                if let Some(v) = c.response_reserve_tokens {
                    self.context.response_reserve_tokens = v;
                }
            }
        }
        if let Some(gen_layer) = layer.generation {
            self.generation = self.generation.merge_overrides(&gen_layer);
        }
        if let Some(a) = layer.agent {
            if let Some(v) = a.max_iterations {
                self.agent.max_iterations = v;
            }
            if let Some(v) = a.max_tool_calls_per_turn {
                self.agent.max_tool_calls_per_turn = v;
            }
            if let Some(v) = a.step_timeout_secs {
                self.agent.step_timeout_secs = v;
            }
            if let Some(v) = a.total_timeout_secs {
                self.agent.total_timeout_secs = v;
            }
            if let Some(v) = a.tool_timeout_secs {
                self.agent.tool_timeout_secs = v;
            }
            if let Some(v) = a.max_malformed_retries {
                self.agent.max_malformed_retries = v;
            }
            if let Some(v) = a.max_repeated_actions {
                self.agent.max_repeated_actions = v;
            }
            if let Some(v) = a.max_tool_output_bytes {
                self.agent.max_tool_output_bytes = v;
            }
            if let Some(v) = a.max_total_tokens {
                self.agent.max_total_tokens = v;
            }
        }
        if let Some(t) = layer.terminal {
            if let Some(v) = t.default_timeout_secs {
                self.terminal.default_timeout_secs = v;
            }
            if let Some(v) = t.max_timeout_secs {
                self.terminal.max_timeout_secs = v;
            }
            if let Some(v) = t.max_output_bytes {
                self.terminal.max_output_bytes = v;
            }
            if let Some(v) = t.shell {
                self.terminal.shell = Some(v);
            }
        }
        if let Some(m) = layer.memory {
            if let Some(v) = m.enabled {
                self.memory.enabled = v;
            }
            if let Some(v) = m.db_path {
                self.memory.db_path = Some(v);
            }
            if let Some(v) = m.instructions_max_tokens {
                self.memory.instructions_max_tokens = v;
            }
            if let Some(v) = m.auto_compact_threshold_pct {
                self.memory.auto_compact_threshold_pct = v;
            }
        }
        if let Some(t) = layer.tui {
            if let Some(v) = t.enabled {
                self.tui.enabled = v;
            }
            if let Some(v) = t.show_drawer {
                self.tui.show_drawer = v;
            }
            if let Some(v) = t.tick_rate_ms {
                self.tui.tick_rate_ms = v;
            }
        }
        if let Some(l) = layer.logging {
            if let Some(v) = l.level {
                self.logging.level = v;
            }
            if let Some(v) = l.json {
                self.logging.json = v;
            }
            if let Some(v) = l.file {
                self.logging.file = Some(v);
            }
        }
        for (id, ov) in layer.profiles {
            self.profiles.insert(id, ov);
        }
    }

    /// Applies supported `ORNESS_*` environment variables on top of file configuration.
    pub fn apply_env_overrides(&mut self) -> Result<()> {
        if let Ok(v) = env::var("ORNESS_MODEL")
            && !v.trim().is_empty()
        {
            self.general.default_model = v;
        }
        if let Ok(v) = env::var("ORNESS_PROVIDER")
            && !v.trim().is_empty()
        {
            self.provider.kind = v;
        }
        if let Ok(v) = env::var("ORNESS_OLLAMA_URL")
            && !v.trim().is_empty()
        {
            self.provider.ollama_url = v;
        }
        if let Ok(v) = env::var("ORNESS_CONTEXT_WINDOW")
            && !v.trim().is_empty()
        {
            let parsed = v.parse::<u32>().map_err(|e| {
                OrnessError::Config(format!("invalid ORNESS_CONTEXT_WINDOW '{v}': {e}"))
            })?;
            self.context = self.context.scaled_to(parsed);
        }
        if let Ok(v) = env::var("ORNESS_PERMISSION_MODE")
            && !v.trim().is_empty()
        {
            self.general.permission_mode = v.parse()?;
        }
        if let Ok(v) = env::var("ORNESS_LOG")
            && !v.trim().is_empty()
        {
            self.logging.level = v;
        }
        if let Ok(v) = env::var("ORNESS_MAX_ITERATIONS")
            && !v.trim().is_empty()
        {
            let parsed = v.parse::<u32>().map_err(|e| {
                OrnessError::Config(format!("invalid ORNESS_MAX_ITERATIONS '{v}': {e}"))
            })?;
            self.agent.max_iterations = parsed;
        }
        if let Ok(v) = env::var("ORNESS_MEMORY_DB")
            && !v.trim().is_empty()
        {
            self.memory.db_path = Some(PathBuf::from(v));
        }
        if let Ok(v) = env::var("ORNESS_NO_MEMORY") {
            let trimmed = v.trim().to_ascii_lowercase();
            if matches!(trimmed.as_str(), "1" | "true" | "yes") {
                self.memory.enabled = false;
            }
        }
        if let Ok(v) = env::var("ORNESS_NO_TUI") {
            let trimmed = v.trim().to_ascii_lowercase();
            if matches!(trimmed.as_str(), "1" | "true" | "yes") {
                self.tui.enabled = false;
            }
        }
        Ok(())
    }

    /// Validates all fields across every configuration section.
    pub fn validate(&self) -> Result<()> {
        if self.general.default_model.trim().is_empty() {
            return Err(OrnessError::Config(
                "general.default_model must not be empty".to_string(),
            ));
        }
        if self.provider.kind.trim().is_empty() {
            return Err(OrnessError::Config(
                "provider.kind must not be empty".to_string(),
            ));
        }
        let parsed_url = Url::parse(&self.provider.ollama_url).map_err(|e| {
            OrnessError::Config(format!(
                "invalid provider.ollama_url '{}': {e}",
                self.provider.ollama_url
            ))
        })?;
        if !matches!(parsed_url.scheme(), "http" | "https") {
            return Err(OrnessError::Config(format!(
                "provider.ollama_url must use http or https scheme, got '{}'",
                parsed_url.scheme()
            )));
        }
        if self.provider.connect_timeout_secs == 0 {
            return Err(OrnessError::Config(
                "provider.connect_timeout_secs must be greater than 0".to_string(),
            ));
        }
        if self.provider.request_timeout_secs == 0 {
            return Err(OrnessError::Config(
                "provider.request_timeout_secs must be greater than 0".to_string(),
            ));
        }
        self.context.validate()?;
        self.generation.validate()?;
        self.agent.validate()?;
        self.terminal.validate()?;
        self.memory.validate()?;
        self.tui.validate()?;
        let level_lc = self.logging.level.trim().to_ascii_lowercase();
        let valid_level = matches!(
            level_lc.as_str(),
            "trace" | "debug" | "info" | "warn" | "error" | "off"
        ) || level_lc.contains('=');
        if !valid_level {
            return Err(OrnessError::Config(format!(
                "invalid logging.level '{}'",
                self.logging.level
            )));
        }
        Ok(())
    }

    /// Serializes the active configuration as pretty-printed TOML.
    pub fn to_toml_pretty(&self) -> Result<String> {
        toml::to_string_pretty(self)
            .map_err(|e| OrnessError::Config(format!("failed to serialize config: {e}")))
    }

    /// Returns a documented example configuration file suitable for `orness config init`.
    pub fn example_toml() -> &'static str {
        r#"# ORNESS configuration (Phase 5)
# Precedence: defaults < global config < project (.orness/config.toml or orness.toml) < --config < ORNESS_* env < CLI flags

[general]
default_model = "nim-2-coder"
permission_mode = "review" # read-only | review | workspace-auto
stream = true
show_thinking = true

[provider]
kind = "ollama" # ollama | mock (llamacpp, lmstudio, vllm, openai-compatible scheduled for Phase 6)
ollama_url = "http://127.0.0.1:11434"
keep_alive = "5m"
connect_timeout_secs = 5
request_timeout_secs = 180
max_retries = 2

[context]
context_window = 4096
system_tokens = 384
user_tokens = 512
repo_tokens = 768
tool_definitions_tokens = 512
tool_results_tokens = 512
history_tokens = 512
response_reserve_tokens = 896

[generation]
# Optional global overrides layered on top of the selected model profile.
# temperature = 0.2
# top_p = 0.95
# max_tokens = 896

[agent]
max_iterations = 8
max_tool_calls_per_turn = 4
step_timeout_secs = 120
total_timeout_secs = 300
tool_timeout_secs = 15
max_malformed_retries = 2
max_repeated_actions = 2
max_tool_output_bytes = 6144
max_total_tokens = 24576

[terminal]
default_timeout_secs = 30
max_timeout_secs = 120
max_output_bytes = 4096
# Optional shell override (defaults to `sh` on Unix, `cmd` on Windows)
# shell = "/bin/sh"

[memory]
enabled = true
# Optional SQLite database override (defaults to OS local data dir: orness/memory.db)
# db_path = "/path/to/memory.db"
instructions_max_tokens = 256
auto_compact_threshold_pct = 80

[tui]
enabled = true
show_drawer = false
tick_rate_ms = 100

[logging]
level = "warn" # trace | debug | info | warn | error | off
json = false
# file = "orness.log"

# Example custom profile override:
# [profiles.nim-2-coder]
# default_context_window = 8192
# default_params = { temperature = 0.15 }
"#
    }
}
