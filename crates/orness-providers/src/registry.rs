use std::sync::Arc;

use orness_core::{InferenceProvider, OrnessConfig, OrnessError, Result};

use crate::mock::MockProvider;
use crate::ollama::{OllamaConfig, OllamaProvider};
use crate::openai_compat::{OpenAiCompatConfig, OpenAiCompatKind, OpenAiCompatProvider};

/// Builds the configured inference provider independent of CLI or agent logic.
pub fn build_provider(config: &OrnessConfig) -> Result<Arc<dyn InferenceProvider>> {
    let raw_kind = config.provider.kind.trim();
    match raw_kind.to_ascii_lowercase().as_str() {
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
        other => {
            if let Some(compat_kind) = OpenAiCompatKind::parse(other) {
                let compat_cfg =
                    OpenAiCompatConfig::from_provider_config(compat_kind, &config.provider);
                let provider = OpenAiCompatProvider::new(compat_cfg)?;
                Ok(Arc::new(provider))
            } else {
                Err(OrnessError::Config(format!(
                    "unknown provider '{other}' (supported: 'ollama', 'llamacpp', 'lmstudio', 'vllm', 'openai-compatible', 'mock')"
                )))
            }
        }
    }
}
