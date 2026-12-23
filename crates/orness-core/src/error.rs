use std::path::PathBuf;

use thiserror::Error;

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
