use std::path::PathBuf;

use thiserror::Error;

use crate::types::PermissionMode;

/// Unified error type shared across ORNESS crates.
#[derive(Debug, Error)]
pub enum OrnessError {
    #[error("configuration error: {0}")]
    Config(String),

    #[error("failed to parse configuration file {path}: {source}")]
    ConfigParse {
        path: PathBuf,
        #[source]
        source: Box<toml::de::Error>,
    },

    #[error("model profile not found: {0}")]
    ProfileNotFound(String),

    #[error("provider '{provider}' is unavailable at {endpoint}: {message}")]
    ProviderUnavailable {
        provider: String,
        endpoint: String,
        message: String,
    },

    #[error("provider '{provider}' returned HTTP {status}: {body}")]
    ProviderHttp {
        provider: String,
        status: u16,
        body: String,
    },

    #[error("provider '{provider}' protocol error: {message}")]
    ProviderProtocol { provider: String, message: String },

    #[error("model '{model}' not found on provider '{provider}'")]
    ModelNotFound { provider: String, model: String },

    #[error("operation timed out after {secs}s: {context}")]
    Timeout { secs: u64, context: String },

    #[error("operation cancelled")]
    Cancelled,

    #[error("context window exceeded: {used} tokens required, limit is {limit}")]
    ContextWindowExceeded { used: u32, limit: u32 },

    #[error("invalid argument: {0}")]
    InvalidArgument(String),

    #[error("tool '{name}' is not registered")]
    ToolNotFound { name: String },

    #[error("invalid arguments for tool '{tool}': {message}")]
    ToolValidation { tool: String, message: String },

    #[error("tool '{tool}' failed: {message}")]
    ToolExecution { tool: String, message: String },

    #[error("workspace boundary violation for {path}: {reason}")]
    WorkspaceBoundary { path: PathBuf, reason: String },

    #[error("agent execution limit exceeded: {reason}")]
    AgentLimitExceeded { reason: String },

    #[error("agent loop detected: repeated action '{action}' {count} times")]
    AgentLoopDetected { action: String, count: u32 },

    #[error("permission denied for '{action}' in {mode} mode: {reason}")]
    PermissionDenied {
        action: String,
        mode: PermissionMode,
        reason: String,
    },

    #[error("approval denied for '{action}': {reason}")]
    ApprovalDenied { action: String, reason: String },

    #[error("command '{command}' failed: {message}")]
    CommandExecution { command: String, message: String },

    #[error("git '{command}' failed: {message}")]
    GitError { command: String, message: String },

    #[error("context error: {0}")]
    Context(String),

    #[error("memory storage error: {0}")]
    Memory(String),

    #[error("MCP server '{server}' error: {message}")]
    Mcp { server: String, message: String },

    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// Crate-wide result alias using [`OrnessError`].
pub type Result<T> = std::result::Result<T, OrnessError>;

impl OrnessError {
    /// Returns whether this error is typically transient and safe to retry.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::ProviderUnavailable { .. } | Self::Timeout { .. } => true,
            Self::ProviderHttp { status, .. } => matches!(*status, 502..=504),
            _ => false,
        }
    }
}
