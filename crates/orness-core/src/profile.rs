use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::{OrnessError, Result};
use crate::types::{ContextBudget, GenerationParams, ModelInfo};

/// Tool calling protocol strategy selected for a model family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallProtocol {
    /// Prompt-based structured JSON / XML tool calls for models without native tool templates.
    #[default]
    TextStructured,
    /// Backend native function-calling field only.
    Native,
    /// Prefer backend native function calling with text-structured recovery fallback.
    NativeWithTextFallback,
}

/// Prompt template convention used by the underlying GGUF model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptTemplateFormat {
    ChatMl,
    #[default]
    Generic,
}

/// Memory adequacy assessment for a model on a given host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryFit {
    Comfortable,
    Tight,
    Insufficient,
}

/// Hardware footprint metadata for a model profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HardwareRequirement {
    pub estimated_weights_gb: f32,
    pub min_memory_gb: f32,
    pub recommended_memory_gb: f32,
    pub notes: String,
}

/// Dedicated configuration profile tuning ORNESS for a specific model family.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelProfile {
    pub id: String,
    pub display_name: String,
    pub description: String,
    pub architecture: String,
    pub default_ollama_tag: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    pub parameter_count: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_parameters: Option<String>,
    pub quantization: String,
    pub native_context_window: u32,
    pub default_context_window: u32,
    pub prompt_format: PromptTemplateFormat,
    pub tool_call_protocol: ToolCallProtocol,
    pub supports_thinking: bool,
    pub default_system_prompt: String,
    pub default_params: GenerationParams,
    pub hardware: HardwareRequirement,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub huggingface_repo: Option<String>,
}

impl ModelProfile {
    /// Evaluates how comfortably this model fits inside the given total system memory.
    pub fn memory_fit(&self, total_ram_gb: f64) -> MemoryFit {
        if total_ram_gb >= f64::from(self.hardware.recommended_memory_gb) {
            MemoryFit::Comfortable
        } else if total_ram_gb >= f64::from(self.hardware.min_memory_gb) {
            MemoryFit::Tight
        } else {
            MemoryFit::Insufficient
        }
    }

    /// Builds a validated [`ContextBudget`] sized for this profile's default window.
    pub fn default_budget(&self) -> ContextBudget {
        ContextBudget::default().scaled_to(self.default_context_window)
    }

    /// Returns the Ollama pull command for the profile's canonical tag.
    pub fn pull_hint(&self) -> String {
        format!("ollama pull {}", self.default_ollama_tag)
    }
}

/// Partial override used in TOML configuration to customize or register a model profile.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ModelProfileOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub architecture: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_ollama_tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aliases: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameter_count: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_parameters: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantization: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_context_window: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_context_window: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_format: Option<PromptTemplateFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_protocol: Option<ToolCallProtocol>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_thinking: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_system_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_params: Option<GenerationParams>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hardware: Option<HardwareRequirement>,
}

/// Resolution result matching a requested model selector to an installed backend model name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedModel {
    pub profile_id: String,
    pub requested: String,
    pub backend_model: String,
    pub installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_hint: Option<String>,
}

/// Registry of built-in and user-configured [`ModelProfile`] definitions.
#[derive(Debug, Clone)]
pub struct ModelProfileRegistry {
    profiles: BTreeMap<String, ModelProfile>,
}

impl Default for ModelProfileRegistry {
    fn default() -> Self {
        Self::with_builtins()
    }
}

impl ModelProfileRegistry {
    /// Creates a registry populated with verified NIM-2, NIM-3, and generic fallback profiles.
    pub fn with_builtins() -> Self {
        let mut profiles = BTreeMap::new();

        let nim2 = ModelProfile {
            id: "nim-2-coder".to_string(),
            display_name: "NIM-2 Coder 7B".to_string(),
            description: "Dense 7.6B Qwen2-based coding model tuned for consumer GPUs and 16 GB Apple Silicon.".to_string(),
            architecture: "qwen2".to_string(),
            default_ollama_tag: "hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M".to_string(),
            aliases: vec![
                "nim-2-coder-7b".to_string(),
                "nim2".to_string(),
                "nim2-coder".to_string(),
                "nim2-coder-7b".to_string(),
                "hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M".to_string(),
                "hf.co/NIM-AI/NIM-2-Coder-7B:NIM-2-Coder-7B-Q4_K_M.gguf".to_string(),
                "hf.co/N-I-M-AI/NIM-2-Coder-7B:NIM-2-Coder-7B-Q4_K_M.gguf".to_string(),
                "NIM-AI/NIM-2-Coder-7B".to_string(),
                "N-I-M-AI/NIM-2-Coder-7B".to_string(),
            ],
            parameter_count: "7.6B".to_string(),
            active_parameters: None,
            quantization: "Q4_K_M".to_string(),
            native_context_window: 32_768,
            default_context_window: 4_096,
            prompt_format: PromptTemplateFormat::ChatMl,
            tool_call_protocol: ToolCallProtocol::TextStructured,
            supports_thinking: false,
            default_system_prompt: "You are ORNESS running NIM-2 Coder 7B, a concise local software engineering assistant. Be direct, accurate, and avoid placeholders. Never claim you ran commands or edited files unless tool output confirms it.".to_string(),
            default_params: GenerationParams {
                temperature: Some(0.2),
                top_p: Some(0.95),
                top_k: None,
                min_p: None,
                repeat_penalty: None,
                max_tokens: Some(896),
                num_ctx: Some(4_096),
                stop: vec!["<|im_start|>".to_string(), "<|im_end|>".to_string()],
                seed: None,
            },
            hardware: HardwareRequirement {
                estimated_weights_gb: 4.7,
                min_memory_gb: 8.0,
                recommended_memory_gb: 12.0,
                notes: "Fits comfortably on Apple M2 16 GB unified memory and RTX 4060 8 GB VRAM with Q4_K_M.".to_string(),
            },
            github_repo: Some("https://github.com/N-I-M-AI/NIM-2-Coder-7B".to_string()),
            huggingface_repo: Some("https://huggingface.co/NIM-AI/NIM-2-Coder-7B".to_string()),
        };

        let nim3 = ModelProfile {
            id: "nim-3-coder".to_string(),
            display_name: "NIM-3 Coder 30B MoE".to_string(),
            description: "Sparse MoE Qwen3 model (30.5B total / ~3.0B active) with <think> reasoning and native tool tags.".to_string(),
            architecture: "qwen3_moe".to_string(),
            default_ollama_tag: "hf.co/NIM-AI/NIM-3-Coder-30B:Q4_K_M".to_string(),
            aliases: vec![
                "nim-3-coder-30b".to_string(),
                "nim-3-coder-30b-moe".to_string(),
                "nim3".to_string(),
                "nim3-coder".to_string(),
                "nim3-coder-30b".to_string(),
                "hf.co/NIM-AI/NIM-3-Coder-30B:Q4_K_M".to_string(),
                "hf.co/NIM-AI/NIM-3-Coder-30B:Qwen3-30B-A3B.Q4_K_M.gguf".to_string(),
                "hf.co/N-I-M-AI/NIM-3-Coder-30B:Q4_K_M".to_string(),
                "NIM-AI/NIM-3-Coder-30B".to_string(),
                "N-I-M-AI/NIM-3-Coder-30B".to_string(),
            ],
            parameter_count: "30.5B".to_string(),
            active_parameters: Some("~3.0B".to_string()),
            quantization: "Q4_K_M".to_string(),
            native_context_window: 40_960,
            default_context_window: 4_096,
            prompt_format: PromptTemplateFormat::ChatMl,
            tool_call_protocol: ToolCallProtocol::NativeWithTextFallback,
            supports_thinking: true,
            default_system_prompt: "You are ORNESS running NIM-3 Coder 30B MoE, a deliberate local software engineering assistant. Reason carefully, check edge cases, and keep final answers concise. Never claim you ran commands or edited files unless tool output confirms it.".to_string(),
            default_params: GenerationParams {
                temperature: Some(0.6),
                top_p: Some(0.95),
                top_k: Some(20),
                min_p: Some(0.0),
                repeat_penalty: Some(1.0),
                max_tokens: Some(896),
                num_ctx: Some(4_096),
                stop: vec!["<|im_end|>".to_string(), "<|im_start|>".to_string()],
                seed: None,
            },
            hardware: HardwareRequirement {
                estimated_weights_gb: 18.6,
                min_memory_gb: 24.0,
                recommended_memory_gb: 32.0,
                notes: "Q4_K_M weights (~18.6 GB) exceed 16 GB unified memory and 8 GB VRAM; requires heavier quantization or partial offload on constrained hosts.".to_string(),
            },
            github_repo: Some("https://github.com/N-I-M-AI/NIM-3-Coder-30B".to_string()),
            huggingface_repo: Some("https://huggingface.co/NIM-AI/NIM-3-Coder-30B".to_string()),
        };

        let generic = ModelProfile {
            id: "generic-local".to_string(),
            display_name: "Generic Local Model".to_string(),
            description: "Conservative fallback profile for arbitrary local models without a dedicated ORNESS profile.".to_string(),
            architecture: "generic".to_string(),
            default_ollama_tag: "generic-local".to_string(),
            aliases: vec!["generic".to_string()],
            parameter_count: "unknown".to_string(),
            active_parameters: None,
            quantization: "unknown".to_string(),
            native_context_window: 8_192,
            default_context_window: 4_096,
            prompt_format: PromptTemplateFormat::Generic,
            tool_call_protocol: ToolCallProtocol::TextStructured,
            supports_thinking: false,
            default_system_prompt: "You are ORNESS, a concise local software engineering assistant. Be accurate, direct, and never claim unverified tool execution.".to_string(),
            default_params: GenerationParams {
                temperature: Some(0.2),
                top_p: Some(0.95),
                top_k: None,
                min_p: None,
                repeat_penalty: None,
                max_tokens: Some(896),
                num_ctx: Some(4_096),
                stop: Vec::new(),
                seed: None,
            },
            hardware: HardwareRequirement {
                estimated_weights_gb: 4.0,
                min_memory_gb: 8.0,
                recommended_memory_gb: 16.0,
                notes: "Actual memory requirements depend on the selected model and quantization.".to_string(),
            },
            github_repo: None,
            huggingface_repo: None,
        };

        profiles.insert(nim2.id.clone(), nim2);
        profiles.insert(nim3.id.clone(), nim3);
        profiles.insert(generic.id.clone(), generic);
        Self { profiles }
    }

    /// Returns all registered profiles ordered by ID.
    pub fn list(&self) -> Vec<&ModelProfile> {
        self.profiles.values().collect()
    }

    /// Looks up a profile by exact ID.
    pub fn get(&self, id: &str) -> Option<&ModelProfile> {
        self.profiles.get(id)
    }

    /// Applies user TOML overrides, updating existing profiles or inserting new ones.
    pub fn apply_overrides(
        &mut self,
        overrides: &BTreeMap<String, ModelProfileOverride>,
    ) -> Result<()> {
        for (id, ov) in overrides {
            let base = self
                .profiles
                .get(id)
                .cloned()
                .or_else(|| self.profiles.get("generic-local").cloned())
                .ok_or_else(|| OrnessError::ProfileNotFound("generic-local".to_string()))?;

            let mut updated = base;
            updated.id = id.clone();
            if let Some(v) = &ov.display_name {
                updated.display_name = v.clone();
            }
            if let Some(v) = &ov.description {
                updated.description = v.clone();
            }
            if let Some(v) = &ov.architecture {
                updated.architecture = v.clone();
            }
            if let Some(v) = &ov.default_ollama_tag {
                updated.default_ollama_tag = v.clone();
            }
            if let Some(v) = &ov.aliases {
                updated.aliases = v.clone();
            }
            if let Some(v) = &ov.parameter_count {
                updated.parameter_count = v.clone();
            }
            if let Some(v) = &ov.active_parameters {
                updated.active_parameters = Some(v.clone());
            }
            if let Some(v) = &ov.quantization {
                updated.quantization = v.clone();
            }
            if let Some(v) = ov.native_context_window {
                updated.native_context_window = v;
            }
            if let Some(v) = ov.default_context_window {
                if v < 512 {
                    return Err(OrnessError::Config(format!(
                        "profile '{id}' default_context_window must be >= 512, got {v}"
                    )));
                }
                updated.default_context_window = v;
                updated.default_params.num_ctx = Some(v);
            }
            if let Some(v) = ov.prompt_format {
                updated.prompt_format = v;
            }
            if let Some(v) = ov.tool_call_protocol {
                updated.tool_call_protocol = v;
            }
            if let Some(v) = ov.supports_thinking {
                updated.supports_thinking = v;
            }
            if let Some(v) = &ov.default_system_prompt {
                updated.default_system_prompt = v.clone();
            }
            if let Some(params) = &ov.default_params {
                params.validate()?;
                updated.default_params = updated.default_params.merge_overrides(params);
            }
            if let Some(hw) = &ov.hardware {
                updated.hardware = hw.clone();
            }
            updated.default_params.validate()?;
            self.profiles.insert(id.clone(), updated);
        }
        Ok(())
    }

    /// Resolves a user model selector to the best matching profile, falling back to `generic-local`.
    pub fn resolve(&self, query: &str) -> &ModelProfile {
        let normalized = query.trim().to_ascii_lowercase();

        if let Some(exact) = self.profiles.get(query) {
            return exact;
        }
        if let Some(profile) = self
            .profiles
            .values()
            .find(|p| p.id.to_ascii_lowercase() == normalized)
        {
            return profile;
        }
        if let Some(profile) = self.profiles.values().find(|p| {
            p.default_ollama_tag.to_ascii_lowercase() == normalized
                || p.aliases
                    .iter()
                    .any(|a| a.to_ascii_lowercase() == normalized)
        }) {
            return profile;
        }
        if let Some(profile) = self.profiles.values().find(|p| {
            p.id != "generic-local"
                && (normalized.contains(&p.id.to_ascii_lowercase())
                    || (p.id == "nim-2-coder"
                        && (normalized.contains("nim-2") || normalized.contains("nim2")))
                    || (p.id == "nim-3-coder"
                        && (normalized.contains("nim-3") || normalized.contains("nim3"))))
        }) {
            return profile;
        }
        self.profiles
            .get("generic-local")
            .or_else(|| self.profiles.values().next())
            // Safe only because callers construct via `with_builtins()`, so we handle cleanly via static fallback below.
            .unwrap_or_else(|| unreachable_fallback())
    }

    /// Matches a requested selector and profile against models reported as installed by a provider.
    pub fn match_installed_model(
        &self,
        profile: &ModelProfile,
        requested: &str,
        installed: &[ModelInfo],
    ) -> ResolvedModel {
        let req_lc = requested.trim().to_ascii_lowercase();
        let tag_lc = profile.default_ollama_tag.to_ascii_lowercase();
        let alias_lcs: Vec<String> = profile
            .aliases
            .iter()
            .map(|a| a.to_ascii_lowercase())
            .collect();

        if let Some(found) = installed
            .iter()
            .find(|m| m.name.to_ascii_lowercase() == req_lc)
        {
            return ResolvedModel {
                profile_id: profile.id.clone(),
                requested: requested.to_string(),
                backend_model: found.name.clone(),
                installed: true,
                pull_hint: None,
            };
        }

        if let Some(found) = installed.iter().find(|m| {
            let name_lc = m.name.to_ascii_lowercase();
            name_lc == tag_lc || alias_lcs.contains(&name_lc)
        }) {
            return ResolvedModel {
                profile_id: profile.id.clone(),
                requested: requested.to_string(),
                backend_model: found.name.clone(),
                installed: true,
                pull_hint: None,
            };
        }

        if profile.id != "generic-local" {
            if let Some(found) = installed.iter().find(|m| {
                let name_lc = m.name.to_ascii_lowercase();
                (profile.id == "nim-2-coder"
                    && (name_lc.contains("nim-2") || name_lc.contains("nim2")))
                    || (profile.id == "nim-3-coder"
                        && (name_lc.contains("nim-3") || name_lc.contains("nim3")))
            }) {
                return ResolvedModel {
                    profile_id: profile.id.clone(),
                    requested: requested.to_string(),
                    backend_model: found.name.clone(),
                    installed: true,
                    pull_hint: None,
                };
            }
        }

        let is_alias_of_profile = profile.id != "generic-local"
            && (req_lc == profile.id.to_ascii_lowercase() || alias_lcs.contains(&req_lc));
        let backend_model = if is_alias_of_profile {
            profile.default_ollama_tag.clone()
        } else {
            requested.to_string()
        };

        ResolvedModel {
            profile_id: profile.id.clone(),
            requested: requested.to_string(),
            pull_hint: Some(format!("ollama pull {backend_model}")),
            backend_model,
            installed: false,
        }
    }
}

fn unreachable_fallback() -> &'static ModelProfile {
    static FALLBACK: std::sync::OnceLock<ModelProfile> = std::sync::OnceLock::new();
    FALLBACK.get_or_init(|| ModelProfile {
        id: "generic-local".to_string(),
        display_name: "Generic Local Model".to_string(),
        description: "Fallback profile".to_string(),
        architecture: "generic".to_string(),
        default_ollama_tag: "generic-local".to_string(),
        aliases: Vec::new(),
        parameter_count: "unknown".to_string(),
        active_parameters: None,
        quantization: "unknown".to_string(),
        native_context_window: 8_192,
        default_context_window: 4_096,
        prompt_format: PromptTemplateFormat::Generic,
        tool_call_protocol: ToolCallProtocol::TextStructured,
        supports_thinking: false,
        default_system_prompt: "You are ORNESS, a local software engineering assistant."
            .to_string(),
        default_params: GenerationParams::default(),
        hardware: HardwareRequirement {
            estimated_weights_gb: 4.0,
            min_memory_gb: 8.0,
            recommended_memory_gb: 16.0,
            notes: "Fallback profile.".to_string(),
        },
        github_repo: None,
        huggingface_repo: None,
    })
}
