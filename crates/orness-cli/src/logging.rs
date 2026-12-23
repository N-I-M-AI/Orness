use std::fs::OpenOptions;
use std::io;

use orness_core::{LoggingConfig, OrnessError, Result};
use tracing_subscriber::EnvFilter;

/// Initializes structured tracing output to stderr or a configured log file.
pub fn init_logging(cfg: &LoggingConfig, verbose: bool, log_json: bool) -> Result<()> {
    let filter_str = if verbose { "debug" } else { cfg.level.as_str() };
    let env_filter = EnvFilter::try_new(filter_str)
        .map_err(|e| OrnessError::Config(format!("invalid log filter '{filter_str}': {e}")))?;

    let use_json = log_json || cfg.json;

    if let Some(path) = &cfg.file {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|source| OrnessError::Io {
                    path: parent.to_path_buf(),
                    source,
                })?;
            }
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(|source| OrnessError::Io {
                path: path.clone(),
                source,
            })?;
        let builder = tracing_subscriber::fmt()
            .with_env_filter(env_filter)
            .with_ansi(false)
            .with_writer(file);
        if use_json {
            let _ = builder.json().try_init();
        } else {
            let _ = builder.try_init();
        }
    } else {
        let builder = tracing_subscriber::fmt()
            .with_env_filter(env_filter)
            .with_writer(io::stderr);
        if use_json {
            let _ = builder.json().try_init();
        } else {
            let _ = builder.try_init();
        }
    }

    Ok(())
}
