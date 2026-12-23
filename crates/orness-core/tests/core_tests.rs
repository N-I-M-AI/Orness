use std::collections::BTreeMap;
use std::path::Path;

use futures::stream;
use orness_core::{
    ConfigLoadOptions, ContextBudget, FinishReason, GenerationParams, InferenceTiming, MemoryFit,
    ModelInfo, ModelProfileOverride, ModelProfileRegistry, OrnessConfig, PermissionMode, Role,
    StreamEvent, TokenUsage, ToolCall, ToolCallProtocol, collect_stream, estimate_tokens,
};
use serde_json::json;

#[test]
fn default_config_is_valid_and_uses_4096_context() -> Result<(), Box<dyn std::error::Error>> {
    let cfg = OrnessConfig::default();
    cfg.validate()?;
    assert_eq!(cfg.context.context_window, 4096);
    assert_eq!(cfg.context.allocated_tokens(), 4096);
    assert_eq!(cfg.general.permission_mode, PermissionMode::Review);
    assert_eq!(cfg.provider.kind, "ollama");
    let rendered = cfg.to_toml_pretty()?;
    let mut reparsed = OrnessConfig::default();
    reparsed.merge_toml_str(&rendered, Path::new("roundtrip.toml"))?;
    assert_eq!(reparsed, cfg);
    Ok(())
}

#[test]
fn layered_config_precedence_and_partial_merge() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let project_cfg = tmp.path().join("orness.toml");
    std::fs::write(
        &project_cfg,
        r#"
[general]
default_model = "nim-3-coder"
[context]
context_window = 8192
"#,
    )?;
    let explicit_cfg = tmp.path().join("override.toml");
    std::fs::write(
        &explicit_cfg,
        r#"
[provider]
ollama_url = "http://127.0.0.1:22434"
[generation]
temperature = 0.1
"#,
    )?;

    let loaded = OrnessConfig::load(&ConfigLoadOptions {
        cwd: tmp.path().to_path_buf(),
        explicit_path: Some(explicit_cfg.clone()),
        include_env: false,
    })?;
    assert_eq!(loaded.config.general.default_model, "nim-3-coder");
    assert_eq!(loaded.config.context.context_window, 8192);
    assert_eq!(loaded.config.context.allocated_tokens(), 8192);
    assert_eq!(loaded.config.provider.ollama_url, "http://127.0.0.1:22434");
    assert_eq!(loaded.config.generation.temperature, Some(0.1));
    assert!(loaded.loaded_files.contains(&project_cfg));
    assert!(loaded.loaded_files.contains(&explicit_cfg));
    Ok(())
}

#[test]
fn invalid_config_rejected() {
    let mut bad_url = OrnessConfig::default();
    bad_url.provider.ollama_url = "ftp://localhost:11434".to_string();
    assert!(bad_url.validate().is_err());

    let mut bad_budget = OrnessConfig::default();
    bad_budget.context.system_tokens = 2000;
    assert!(bad_budget.validate().is_err());

    let mut bad_temp = OrnessConfig::default();
    bad_temp.generation.temperature = Some(3.0);
    assert!(bad_temp.validate().is_err());
}

#[test]
fn profile_registry_resolves_nim_aliases_and_overrides() -> Result<(), Box<dyn std::error::Error>> {
    let mut registry = ModelProfileRegistry::with_builtins();

    for alias in [
        "nim-2-coder",
        "nim2",
        "NIM-AI/NIM-2-Coder-7B",
        "hf.co/N-I-M-AI/NIM-2-Coder-7B:NIM-2-Coder-7B-Q4_K_M.gguf",
        "hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M",
    ] {
        let profile = registry.resolve(alias);
        assert_eq!(profile.id, "nim-2-coder", "alias failed: {alias}");
        assert_eq!(profile.tool_call_protocol, ToolCallProtocol::TextStructured);
        assert!(!profile.supports_thinking);
        assert_eq!(profile.default_params.temperature, Some(0.2));
        assert_eq!(profile.memory_fit(16.0), MemoryFit::Comfortable);
        assert_eq!(profile.memory_fit(8.0), MemoryFit::Tight);
    }

    for alias in [
        "nim-3-coder",
        "nim3",
        "NIM-AI/NIM-3-Coder-30B",
        "hf.co/NIM-AI/NIM-3-Coder-30B:Q4_K_M",
    ] {
        let profile = registry.resolve(alias);
        assert_eq!(profile.id, "nim-3-coder", "alias failed: {alias}");
        assert_eq!(
            profile.tool_call_protocol,
            ToolCallProtocol::NativeWithTextFallback
        );
        assert!(profile.supports_thinking);
        assert_eq!(profile.default_params.temperature, Some(0.6));
        assert_eq!(profile.default_params.top_k, Some(20));
        assert_eq!(profile.memory_fit(16.0), MemoryFit::Insufficient);
        assert_eq!(profile.memory_fit(32.0), MemoryFit::Comfortable);
    }

    assert_eq!(registry.resolve("some-other:7b").id, "generic-local");

    let mut overrides = BTreeMap::new();
    overrides.insert(
        "nim-2-coder".to_string(),
        ModelProfileOverride {
            default_context_window: Some(8192),
            default_params: Some(GenerationParams {
                temperature: Some(0.15),
                ..Default::default()
            }),
            ..Default::default()
        },
    );
    registry.apply_overrides(&overrides)?;
    let updated = registry.resolve("nim-2-coder");
    assert_eq!(updated.default_context_window, 8192);
    assert_eq!(updated.default_params.temperature, Some(0.15));
    assert_eq!(updated.default_params.num_ctx, Some(8192));
    Ok(())
}

#[test]
fn match_installed_model_handles_present_and_missing() {
    let registry = ModelProfileRegistry::with_builtins();
    let nim2 = registry.resolve("nim-2-coder");
    let installed = vec![ModelInfo {
        name: "hf.co/N-I-M-AI/NIM-2-Coder-7B:NIM-2-Coder-7B-Q4_K_M.gguf".to_string(),
        ..Default::default()
    }];

    let matched = registry.match_installed_model(nim2, "nim-2-coder", &installed);
    assert!(matched.installed);
    assert_eq!(matched.backend_model, installed[0].name);
    assert!(matched.pull_hint.is_none());

    let missing = registry.match_installed_model(nim2, "nim-2-coder", &[]);
    assert!(!missing.installed);
    assert_eq!(missing.backend_model, "hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M");
    assert_eq!(
        missing.pull_hint.as_deref(),
        Some("ollama pull hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M")
    );
}

#[test]
fn context_budget_scaling_and_token_estimation() -> Result<(), Box<dyn std::error::Error>> {
    let budget = ContextBudget::default();
    assert_eq!(budget.input_budget(), 3200);
    let scaled = budget.scaled_to(16_384);
    scaled.validate()?;
    assert_eq!(scaled.context_window, 16_384);
    assert_eq!(estimate_tokens(""), 0);
    assert!(estimate_tokens("hello world") >= 3);
    assert!((budget.utilization_pct(2048) - 50.0).abs() < 0.01);
    Ok(())
}

#[tokio::test]
async fn collect_stream_assembles_thinking_content_tool_calls_and_tps()
-> Result<(), Box<dyn std::error::Error>> {
    let timing = InferenceTiming {
        total_duration_ms: 1200,
        load_duration_ms: Some(100),
        prompt_eval_duration_ms: Some(100),
        eval_duration_ms: Some(1000),
    };
    let events = vec![
        Ok(StreamEvent::ThinkingDelta("plan ".to_string())),
        Ok(StreamEvent::ThinkingDelta("step".to_string())),
        Ok(StreamEvent::ContentDelta("done".to_string())),
        Ok(StreamEvent::ToolCalls(vec![ToolCall {
            id: Some("call_1".to_string()),
            name: "read_file".to_string(),
            arguments: json!({ "path": "Cargo.toml" }),
        }])),
        Ok(StreamEvent::Done(orness_core::CompletionMeta {
            model: "nim-3-coder".to_string(),
            finish_reason: FinishReason::Stop,
            usage: TokenUsage {
                prompt_tokens: Some(40),
                completion_tokens: Some(25),
            },
            timing,
        })),
    ];

    let response = collect_stream(Box::pin(stream::iter(events))).await?;
    assert_eq!(response.message.role, Role::Assistant);
    assert_eq!(response.message.thinking.as_deref(), Some("plan step"));
    assert_eq!(response.message.content, "done");
    assert_eq!(response.message.tool_calls.len(), 1);
    assert_eq!(response.meta.finish_reason, FinishReason::ToolCalls);
    assert_eq!(response.meta.usage.total_tokens(), Some(65));
    assert_eq!(
        response
            .meta
            .timing
            .tokens_per_second(response.meta.usage.completion_tokens),
        Some(25.0)
    );
    Ok(())
}
