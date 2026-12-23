use std::collections::BTreeMap;
use std::path::Path;

use futures::stream;
use orness_core::{
    AgentConfig, ConfigLoadOptions, ContextBudget, FinishReason, GenerationParams, InferenceTiming,
    McpConfig, MemoryConfig, MemoryFit, ModelInfo, ModelProfileOverride, ModelProfileRegistry,
    OrnessConfig, PermissionMode, ProviderConfig, Role, RoutingConfig, StreamEvent, TaskRole,
    TokenUsage, ToolCall, ToolCallProtocol, TuiConfig, collect_stream, estimate_tokens,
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

#[test]
fn agent_config_defaults_merge_and_validation() -> Result<(), Box<dyn std::error::Error>> {
    let cfg = OrnessConfig::default();
    assert_eq!(cfg.agent, AgentConfig::default());
    assert_eq!(cfg.agent.max_iterations, 8);
    assert_eq!(cfg.agent.max_tool_calls_per_turn, 4);
    assert_eq!(cfg.agent.step_timeout_secs, 120);
    assert_eq!(cfg.agent.total_timeout_secs, 300);
    assert_eq!(cfg.agent.tool_timeout_secs, 15);
    assert_eq!(cfg.agent.max_malformed_retries, 2);
    assert_eq!(cfg.agent.max_repeated_actions, 2);
    assert_eq!(cfg.agent.max_tool_output_bytes, 6_144);
    assert_eq!(cfg.agent.max_total_tokens, 24_576);

    let mut merged = OrnessConfig::default();
    merged.merge_toml_str(
        r#"
[agent]
max_iterations = 5
tool_timeout_secs = 10
max_tool_output_bytes = 2048
"#,
        Path::new("agent.toml"),
    )?;
    merged.validate()?;
    assert_eq!(merged.agent.max_iterations, 5);
    assert_eq!(merged.agent.tool_timeout_secs, 10);
    assert_eq!(merged.agent.max_tool_output_bytes, 2048);
    assert_eq!(merged.agent.step_timeout_secs, 120);

    let mut bad_iter = OrnessConfig::default();
    bad_iter.agent.max_iterations = 0;
    assert!(bad_iter.validate().is_err());

    let mut bad_calls = OrnessConfig::default();
    bad_calls.agent.max_tool_calls_per_turn = 0;
    assert!(bad_calls.validate().is_err());

    let mut bad_step_to = OrnessConfig::default();
    bad_step_to.agent.step_timeout_secs = 0;
    assert!(bad_step_to.validate().is_err());

    let mut bad_total_to = OrnessConfig::default();
    bad_total_to.agent.total_timeout_secs = 0;
    assert!(bad_total_to.validate().is_err());

    let mut bad_tool_to = OrnessConfig::default();
    bad_tool_to.agent.tool_timeout_secs = 0;
    assert!(bad_tool_to.validate().is_err());

    let mut bad_bytes = OrnessConfig::default();
    bad_bytes.agent.max_tool_output_bytes = 64;
    assert!(bad_bytes.validate().is_err());

    let mut bad_tokens = OrnessConfig::default();
    bad_tokens.agent.max_total_tokens = 100;
    assert!(bad_tokens.validate().is_err());

    Ok(())
}

#[test]
fn memory_config_defaults_merge_and_validation() -> Result<(), Box<dyn std::error::Error>> {
    let cfg = OrnessConfig::default();
    assert_eq!(cfg.memory, MemoryConfig::default());
    assert!(cfg.memory.enabled);
    assert!(cfg.memory.db_path.is_none());
    assert_eq!(cfg.memory.instructions_max_tokens, 256);
    assert_eq!(cfg.memory.auto_compact_threshold_pct, 80);

    let mut merged = OrnessConfig::default();
    merged.merge_toml_str(
        r#"
[memory]
enabled = false
db_path = "/tmp/custom-orness.db"
instructions_max_tokens = 384
auto_compact_threshold_pct = 75
"#,
        Path::new("memory.toml"),
    )?;
    merged.validate()?;
    assert!(!merged.memory.enabled);
    assert_eq!(
        merged.memory.db_path.as_deref(),
        Some(Path::new("/tmp/custom-orness.db"))
    );
    assert_eq!(merged.memory.instructions_max_tokens, 384);
    assert_eq!(merged.memory.auto_compact_threshold_pct, 75);

    let mut bad_instr = OrnessConfig::default();
    bad_instr.memory.instructions_max_tokens = 16;
    assert!(bad_instr.validate().is_err());

    let mut bad_thresh = OrnessConfig::default();
    bad_thresh.memory.auto_compact_threshold_pct = 40;
    assert!(bad_thresh.validate().is_err());

    let mut bad_thresh_hi = OrnessConfig::default();
    bad_thresh_hi.memory.auto_compact_threshold_pct = 101;
    assert!(bad_thresh_hi.validate().is_err());

    Ok(())
}

#[test]
fn tui_config_defaults_merge_and_validation() -> Result<(), Box<dyn std::error::Error>> {
    let cfg = OrnessConfig::default();
    assert_eq!(cfg.tui, TuiConfig::default());
    assert!(cfg.tui.enabled);
    assert!(!cfg.tui.show_drawer);
    assert_eq!(cfg.tui.tick_rate_ms, 100);

    let mut merged = OrnessConfig::default();
    merged.merge_toml_str(
        r#"
[tui]
enabled = false
show_drawer = true
tick_rate_ms = 50
"#,
        Path::new("tui.toml"),
    )?;
    merged.validate()?;
    assert!(!merged.tui.enabled);
    assert!(merged.tui.show_drawer);
    assert_eq!(merged.tui.tick_rate_ms, 50);

    let mut bad_low = OrnessConfig::default();
    bad_low.tui.tick_rate_ms = 10;
    assert!(bad_low.validate().is_err());

    let mut bad_high = OrnessConfig::default();
    bad_high.tui.tick_rate_ms = 2000;
    assert!(bad_high.validate().is_err());

    Ok(())
}

#[test]
fn provider_routing_and_mcp_config_merge_validation_and_redaction()
-> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(
        ProviderConfig::default_openai_url_for_kind("llamacpp"),
        "http://127.0.0.1:8080/v1"
    );
    assert_eq!(
        ProviderConfig::default_openai_url_for_kind("lmstudio"),
        "http://127.0.0.1:1234/v1"
    );
    assert_eq!(
        ProviderConfig::default_openai_url_for_kind("vllm"),
        "http://127.0.0.1:8000/v1"
    );

    let mut cfg = OrnessConfig::default();
    cfg.merge_toml_str(
        r#"
[provider]
kind = "llamacpp"
openai_url = "http://127.0.0.1:9090/v1"
api_key = "sk-test-super-secret-value-1234567890"
[provider.extra_headers]
X-Custom-Auth = "secret-header-val"

[routing]
default = "nim-2-coder"
planning = "nim-3-coder"
review = "nim-3-coder"
coding = "nim-2-coder"
fast = "nim-2-coder"
fallback = "nim-2-coder"

[mcp]
enabled = true
default_timeout_secs = 20
max_output_bytes = 4096

[mcp.servers.demo_srv]
command = "echo"
args = ["hello"]
require_approval = true
[mcp.servers.demo_srv.env]
API_TOKEN = "ghp_secretTokenValue1234567890abcdef"
"#,
        Path::new("phase6.toml"),
    )?;
    cfg.validate()?;

    assert_eq!(
        cfg.provider.effective_endpoint(),
        "http://127.0.0.1:9090/v1"
    );
    let dbg_str = format!("{:?}", cfg.provider);
    assert!(!dbg_str.contains("sk-test-super-secret"));
    assert!(!dbg_str.contains("secret-header-val"));

    let mcp_dbg = format!("{:?}", cfg.mcp);
    assert!(!mcp_dbg.contains("ghp_secretTokenValue"));

    let pretty = cfg.to_toml_pretty()?;
    assert!(!pretty.contains("sk-test-super-secret"));
    assert!(!pretty.contains("secret-header-val"));
    assert!(!pretty.contains("ghp_secretTokenValue"));
    assert!(pretty.contains("[REDACTED]"));

    // Invalid MCP server name (colon forbidden to keep mcp:<server>:<tool> unambiguous)
    let mut bad_mcp = OrnessConfig {
        mcp: McpConfig::default(),
        ..Default::default()
    };
    bad_mcp.merge_toml_str(
        r#"
[mcp.servers."bad:name"]
command = "echo"
"#,
        Path::new("bad_mcp.toml"),
    )?;
    assert!(bad_mcp.validate().is_err());

    // Invalid repair attempts
    let mut bad_repair = OrnessConfig::default();
    bad_repair.agent.max_repair_attempts = 0;
    assert!(bad_repair.validate().is_err());

    Ok(())
}

#[test]
fn deterministic_model_routing_selects_role_and_explicit_fallback() {
    let registry = ModelProfileRegistry::with_builtins();
    let routing = RoutingConfig {
        default: Some("nim-2-coder".to_string()),
        planning: Some("nim-3-coder".to_string()),
        review: Some("nim-3-coder".to_string()),
        coding: Some("nim-2-coder".to_string()),
        fast: None,
        fallback: Some("nim-2-coder".to_string()),
    };

    let only_nim2 = vec![ModelInfo {
        name: "hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M".to_string(),
        ..Default::default()
    }];

    // Planning requests nim-3-coder, which is missing -> explicitly falls back to installed nim-2-coder.
    let plan_route = routing.resolve(
        TaskRole::Planning,
        "nim-2-coder",
        Some(&only_nim2),
        &registry,
    );
    assert_eq!(plan_route.role, TaskRole::Planning);
    assert_eq!(plan_route.requested_model, "nim-3-coder");
    assert_eq!(plan_route.profile_id, "nim-2-coder");
    assert!(plan_route.installed);
    assert!(plan_route.used_fallback);

    // Coding requests nim-2-coder, which IS installed -> primary selected directly.
    let code_route = routing.resolve(TaskRole::Coding, "nim-2-coder", Some(&only_nim2), &registry);
    assert_eq!(code_route.profile_id, "nim-2-coder");
    assert!(code_route.installed);
    assert!(!code_route.used_fallback);

    // Fast is unset -> inherits routing.default ("nim-2-coder").
    let fast_route = routing.resolve(TaskRole::Fast, "generic-local", Some(&only_nim2), &registry);
    assert_eq!(fast_route.profile_id, "nim-2-coder");
    assert!(!fast_route.used_fallback);

    // When both nim-2 and nim-3 are installed, planning uses nim-3-coder with no fallback.
    let both = vec![
        ModelInfo {
            name: "hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M".to_string(),
            ..Default::default()
        },
        ModelInfo {
            name: "hf.co/NIM-AI/NIM-3-Coder-30B:Q4_K_M".to_string(),
            ..Default::default()
        },
    ];
    let plan_both = routing.resolve(TaskRole::Planning, "nim-2-coder", Some(&both), &registry);
    assert_eq!(plan_both.profile_id, "nim-3-coder");
    assert!(plan_both.installed);
    assert!(!plan_both.used_fallback);
}
