use std::sync::Arc;

use orness_core::{InferenceProvider, OrnessConfig, OrnessError, Result};

use crate::mock::MockProvider;
use crate::ollama::{OllamaConfig, OllamaProvider};

/// Builds the configured inference provider independent of CLI or agent logic.
pub fn build_provider(config: &OrnessConfig) -> Result<Arc<dyn InferenceProvider>> {
    match config.provider.kind.trim().to_ascii_lowercase().as_str() {
        "ollama" => {
            let provider = OllamaProvider::new(OllamaConfig {
                base_url: config.provider.ollama_url.clone(),
                keep_alive: config.provider.keep_alive.clone(),
                connect_timeout_secs: config.provider.connect_timeout_secs,
                request_timeout_secs: config.provider.request_timeout_secs,
                max_retries: config.provider.max_retries,
            })?;
            Ok(Arc::new(provider))
        }
        "mock" => Ok(Arc::new(MockProvider::new())),
        other @ ("llamacpp" | "llama.cpp" | "lmstudio" | "vllm" | "openai-compatible" | "openai") => {
            Err(OrnessError::Config(format!(
                "provider '{other}' is planned for Phase 6; Phase 1 supports 'ollama' and 'mock'"
            )))
        }
        other => Err(OrnessError::Config(format!(
            "unknown provider '{other}' (supported in Phase 1: 'ollama', 'mock')"
        ))),
    }
}
