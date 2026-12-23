use std::time::Duration;

use futures::StreamExt;
use orness_core::{
    ChatMessage, ChatRequest, FinishReason, GenerationParams, InferenceProvider, OrnessConfig,
    OrnessError, StreamEvent, TokenUsage, ToolCall, collect_stream,
};
use orness_providers::{
    MockProvider, MockResponse, OllamaConfig, OllamaProvider, OpenAiCompatConfig, OpenAiCompatKind,
    OpenAiCompatProvider, StreamDelta, ThinkingStreamSplitter, build_provider,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn sample_request(model: &str, prompt: &str) -> ChatRequest {
    ChatRequest {
        model: model.to_string(),
        messages: vec![ChatMessage::user(prompt)],
        tools: Vec::new(),
        params: GenerationParams {
            temperature: Some(0.2),
            top_p: Some(0.95),
            num_ctx: Some(4096),
            stop: vec!["<|im_end|>".to_string()],
            ..Default::default()
        },
        stream: true,
        think: None,
        format: None,
    }
}

#[test]
fn thinking_splitter_handles_char_by_char_and_utf8() {
    let mut splitter = ThinkingStreamSplitter::new();
    let input = "pre<think>plan 🚀</think>post<thing>ok</thing>";
    let mut thinking = String::new();
    let mut content = String::new();

    for ch in input.chars() {
        let s = ch.to_string();
        for delta in splitter.push(&s) {
            match delta {
                StreamDelta::Thinking(t) => thinking.push_str(&t),
                StreamDelta::Content(c) => content.push_str(&c),
            }
        }
    }
    for delta in splitter.finish() {
        match delta {
            StreamDelta::Thinking(t) => thinking.push_str(&t),
            StreamDelta::Content(c) => content.push_str(&c),
        }
    }

    assert_eq!(thinking, "plan 🚀");
    assert_eq!(content, "prepost<thing>ok</thing>");
}

#[test]
fn thinking_splitter_flushes_unclosed_tag() {
    let mut splitter = ThinkingStreamSplitter::new();
    let mut out = splitter.push("hi <think>partial");
    out.extend(splitter.finish());

    let mut thinking = String::new();
    let mut content = String::new();
    for delta in out {
        match delta {
            StreamDelta::Thinking(t) => thinking.push_str(&t),
            StreamDelta::Content(c) => content.push_str(&c),
        }
    }
    assert_eq!(content, "hi ");
    assert_eq!(thinking, "partial");
}

#[tokio::test]
async fn mock_provider_records_streams_and_cancels() -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockProvider::new();
    mock.enqueue(
        MockResponse::content(["hello ", "world"])
            .with_thinking_chunks(["think1"])
            .with_tool_calls(vec![ToolCall {
                id: Some("t1".to_string()),
                name: "find_files".to_string(),
                arguments: json!({"pattern": "*.rs"}),
            }])
            .with_usage(TokenUsage {
                prompt_tokens: Some(12),
                completion_tokens: Some(6),
            }),
    );

    let req = sample_request("nim-2-coder", "hi");
    let resp = mock.chat(req.clone(), CancellationToken::new()).await?;
    assert_eq!(resp.message.thinking.as_deref(), Some("think1"));
    assert_eq!(resp.message.content, "hello world");
    assert_eq!(resp.message.tool_calls.len(), 1);
    assert_eq!(resp.meta.finish_reason, FinishReason::ToolCalls);
    assert_eq!(mock.recorded_requests().len(), 1);
    assert_eq!(mock.recorded_requests()[0].model, req.model);

    mock.enqueue(MockResponse::failing_with("simulated fault"));
    let err = mock
        .chat(
            sample_request("nim-2-coder", "fail"),
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(err, Err(OrnessError::ProviderProtocol { .. })));

    mock.enqueue(MockResponse::content(["a", "b", "c", "d"]).with_delay(Duration::from_millis(50)));
    let cancel = CancellationToken::new();
    let mut stream = mock
        .chat_stream(sample_request("nim-2-coder", "cancel"), cancel.clone())
        .await?;
    let _first = stream.next().await;
    cancel.cancel();
    let mut saw_cancelled = false;
    while let Some(item) = stream.next().await {
        if matches!(item, Err(OrnessError::Cancelled)) {
            saw_cancelled = true;
            break;
        }
    }
    assert!(saw_cancelled);
    Ok(())
}

#[tokio::test]
async fn ollama_health_tags_show_and_ps() -> Result<(), Box<dyn std::error::Error>> {
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/api/version"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"version": "0.40.25"})))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/api/tags"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "models": [
                {
                    "name": "hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M",
                    "size": 4683071552u64,
                    "modified_at": "2026-10-01T20:42:30Z",
                    "digest": "sha256:abc",
                    "details": {
                        "family": "qwen2",
                        "parameter_size": "7.6B",
                        "quantization_level": "Q4_K_M"
                    }
                },
                {
                    "name": "hf.co/NIM-AI/NIM-3-Coder-30B:Q4_K_M",
                    "size": 18600000000u64,
                    "details": {
                        "family": "qwen3moe",
                        "parameter_size": "30.5B",
                        "quantization_level": "Q4_K_M"
                    }
                }
            ]
        })))
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/api/show"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "details": {
                "family": "qwen3moe",
                "parameter_size": "30.5B",
                "quantization_level": "Q4_K_M"
            },
            "model_info": {
                "qwen3moe.context_length": 40960
            },
            "capabilities": ["completion", "tools", "thinking"]
        })))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/api/ps"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "models": [
                {
                    "name": "hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M",
                    "size": 4683071552u64,
                    "size_vram": 4683071552u64,
                    "expires_at": "2026-12-23T13:00:00Z"
                }
            ]
        })))
        .mount(&server)
        .await;

    let provider = OllamaProvider::new(OllamaConfig {
        base_url: server.uri(),
        ..Default::default()
    })?;

    let health = provider.health_check().await;
    assert!(health.reachable);
    assert_eq!(health.version.as_deref(), Some("0.40.25"));
    assert_eq!(health.model_count, Some(2));

    let models = provider.list_models().await?;
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].family.as_deref(), Some("qwen2"));

    let info = provider
        .inspect_model("hf.co/NIM-AI/NIM-3-Coder-30B:Q4_K_M")
        .await?;
    assert_eq!(info.context_length, Some(40_960));
    assert_eq!(info.capabilities, vec!["completion", "tools", "thinking"]);

    let running = provider.list_running_models().await?;
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].size_vram_bytes, Some(4_683_071_552));
    Ok(())
}

#[tokio::test]
async fn ollama_chat_stream_handles_thinking_tools_retries_and_errors()
-> Result<(), Box<dyn std::error::Error>> {
    let server = MockServer::start().await;

    let ndjson = concat!(
        "{\"model\":\"nim3\",\"message\":{\"role\":\"assistant\",\"thinking\":\"step1 \",\"content\":\"\"},\"done\":false}\n",
        "{\"model\":\"nim3\",\"message\":{\"role\":\"assistant\",\"content\":\"<think>in\"},\"done\":false}\n",
        "{\"model\":\"nim3\",\"message\":{\"role\":\"assistant\",\"content\":\"line</think>ok 🚀\"},\"done\":false}\n",
        "{\"model\":\"nim3\",\"message\":{\"role\":\"assistant\",\"content\":\"\",\"tool_calls\":[{\"function\":{\"name\":\"read_file\",\"arguments\":{\"path\":\"lib.rs\"}}}]},\"done\":false}\n",
        "{\"model\":\"nim3\",\"done\":true,\"done_reason\":\"stop\",\"total_duration\":1000000000,\"load_duration\":100000000,\"prompt_eval_count\":50,\"prompt_eval_duration\":100000000,\"eval_count\":40,\"eval_duration\":800000000}\n"
    );

    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(ResponseTemplate::new(503).set_body_string("busy"))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(ndjson, "application/x-ndjson"))
        .mount(&server)
        .await;

    let provider = OllamaProvider::new(OllamaConfig {
        base_url: server.uri(),
        max_retries: 2,
        ..Default::default()
    })?;

    let stream = provider
        .chat_stream(sample_request("nim3", "go"), CancellationToken::new())
        .await?;
    let resp = collect_stream(stream).await?;
    assert_eq!(resp.message.thinking.as_deref(), Some("step1 inline"));
    assert_eq!(resp.message.content, "ok 🚀");
    assert_eq!(resp.message.tool_calls.len(), 1);
    assert_eq!(resp.message.tool_calls[0].name, "read_file");
    assert_eq!(resp.meta.usage.prompt_tokens, Some(50));
    assert_eq!(resp.meta.usage.completion_tokens, Some(40));
    assert_eq!(
        resp.meta
            .timing
            .tokens_per_second(resp.meta.usage.completion_tokens),
        Some(50.0)
    );

    let err_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(
            ResponseTemplate::new(404).set_body_json(json!({"error": "model 'missing' not found"})),
        )
        .mount(&err_server)
        .await;
    let err_provider = OllamaProvider::new(OllamaConfig {
        base_url: err_server.uri(),
        ..Default::default()
    })?;
    let err = err_provider
        .chat_stream(sample_request("missing", "hi"), CancellationToken::new())
        .await;
    assert!(matches!(err, Err(OrnessError::ModelNotFound { .. })));

    let mut cfg = OrnessConfig::default();
    cfg.provider.kind = "unknown-backend".to_string();
    assert!(matches!(build_provider(&cfg), Err(OrnessError::Config(_))));
    cfg.provider.kind = "vllm".to_string();
    assert_eq!(build_provider(&cfg)?.id(), "vllm");
    cfg.provider.kind = "llamacpp".to_string();
    assert_eq!(build_provider(&cfg)?.id(), "llamacpp");
    cfg.provider.kind = "lmstudio".to_string();
    assert_eq!(build_provider(&cfg)?.id(), "lmstudio");
    cfg.provider.kind = "openai-compatible".to_string();
    assert_eq!(build_provider(&cfg)?.id(), "openai-compatible");
    cfg.provider.kind = "mock".to_string();
    assert_eq!(build_provider(&cfg)?.id(), "mock");
    Ok(())
}

#[tokio::test]
async fn ollama_stream_reports_mid_stream_error_frame() -> Result<(), Box<dyn std::error::Error>> {
    let server = MockServer::start().await;
    let ndjson = concat!(
        "{\"model\":\"m\",\"message\":{\"role\":\"assistant\",\"content\":\"partial\"},\"done\":false}\n",
        "{\"error\":\"model 'm' not found\"}\n"
    );
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(ndjson, "application/x-ndjson"))
        .mount(&server)
        .await;

    let provider = OllamaProvider::new(OllamaConfig {
        base_url: server.uri(),
        ..Default::default()
    })?;
    let mut stream = provider
        .chat_stream(sample_request("m", "hi"), CancellationToken::new())
        .await?;
    let first = stream.next().await;
    assert!(matches!(first, Some(Ok(StreamEvent::ContentDelta(_)))));
    let second = stream.next().await;
    assert!(matches!(
        second,
        Some(Err(OrnessError::ModelNotFound { .. }))
    ));
    Ok(())
}

#[tokio::test]
async fn openai_compat_models_health_and_sse_streaming_with_reasoning_and_tools()
-> Result<(), Box<dyn std::error::Error>> {
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header(
            "authorization",
            "Bearer sk-local-test-secret-1234567890",
        ))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("server", "llama.cpp-server")
                .set_body_json(json!({
                    "object": "list",
                    "data": [
                        {
                            "id": "NIM-2-Coder-7B-Q4_K_M",
                            "owned_by": "llamacpp",
                            "meta": { "n_ctx_train": 32768, "size": 4683071552u64 }
                        },
                        {
                            "id": "NIM-3-Coder-30B-Q4_K_M",
                            "owned_by": "llamacpp",
                            "max_model_len": 40960
                        }
                    ]
                })),
        )
        .mount(&server)
        .await;

    let sse_body = concat!(
        ": keepalive comment\n\n",
        "data: {\"id\":\"cmpl-1\",\"model\":\"NIM-3-Coder-30B-Q4_K_M\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"plan \"}}]}\n\n",
        "data: {\"id\":\"cmpl-1\",\"model\":\"NIM-3-Coder-30B-Q4_K_M\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"<think>deep</think>Answer \"}}]}\n\n",
        "data: {\"id\":\"cmpl-1\",\"model\":\"NIM-3-Coder-30B-Q4_K_M\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ready\",\"tool_calls\":[{\"index\":0,\"id\":\"call_abc\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n",
        "data: {\"id\":\"cmpl-1\",\"model\":\"NIM-3-Coder-30B-Q4_K_M\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"Cargo.toml\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":64,\"completion_tokens\":22}}\n\n",
        "data: [DONE]\n\n"
    );

    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(header(
            "authorization",
            "Bearer sk-local-test-secret-1234567890",
        ))
        .respond_with(ResponseTemplate::new(503).set_body_string("temporarily overloaded"))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(header(
            "authorization",
            "Bearer sk-local-test-secret-1234567890",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_raw(sse_body, "text/event-stream"))
        .mount(&server)
        .await;

    let mut cfg = OpenAiCompatConfig::for_kind(OpenAiCompatKind::LlamaCpp);
    cfg.base_url = server.uri();
    cfg.api_key = Some("sk-local-test-secret-1234567890".to_string());
    cfg.max_retries = 2;

    let dbg = format!("{cfg:?}");
    assert!(!dbg.contains("sk-local-test-secret"));

    let provider = OpenAiCompatProvider::new(cfg)?;
    assert_eq!(provider.id(), "llamacpp");
    assert_eq!(provider.display_name(), "llama.cpp");

    let health = provider.health_check().await;
    assert!(health.reachable);
    assert_eq!(health.version.as_deref(), Some("llama.cpp-server"));
    assert_eq!(health.model_count, Some(2));

    let models = provider.list_models().await?;
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].context_length, Some(32_768));

    let inspected = provider.inspect_model("NIM-3-Coder-30B-Q4_K_M").await?;
    assert_eq!(inspected.context_length, Some(40_960));

    let stream = provider
        .chat_stream(
            sample_request("NIM-3-Coder-30B-Q4_K_M", "inspect Cargo.toml"),
            CancellationToken::new(),
        )
        .await?;
    let resp = collect_stream(stream).await?;
    assert_eq!(resp.message.thinking.as_deref(), Some("plan deep"));
    assert_eq!(resp.message.content, "Answer ready");
    assert_eq!(resp.message.tool_calls.len(), 1);
    assert_eq!(resp.message.tool_calls[0].id.as_deref(), Some("call_abc"));
    assert_eq!(resp.message.tool_calls[0].name, "read_file");
    assert_eq!(
        resp.message.tool_calls[0].arguments,
        json!({"path": "Cargo.toml"})
    );
    assert_eq!(resp.meta.finish_reason, FinishReason::ToolCalls);
    assert_eq!(resp.meta.usage.prompt_tokens, Some(64));
    assert_eq!(resp.meta.usage.completion_tokens, Some(22));
    Ok(())
}

#[tokio::test]
async fn openai_compat_redacts_secrets_in_errors_and_handles_not_found()
-> Result<(), Box<dyn std::error::Error>> {
    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({
            "error": {
                "message": "Invalid credentials for Bearer sk-leaked-secret-key-9876543210abcdef"
            }
        })))
        .mount(&server)
        .await;

    let mut cfg = OpenAiCompatConfig::for_kind(OpenAiCompatKind::Vllm);
    cfg.base_url = format!("{}/v1", server.uri());
    cfg.api_key = Some("sk-leaked-secret-key-9876543210abcdef".to_string());
    cfg.max_retries = 0;

    let provider = OpenAiCompatProvider::new(cfg)?;
    let err = provider
        .chat_stream(sample_request("demo", "hi"), CancellationToken::new())
        .await;
    match err {
        Err(OrnessError::ProviderHttp { status, body, .. }) => {
            assert_eq!(status, 401);
            assert!(!body.contains("sk-leaked-secret-key"));
            assert!(body.contains("[REDACTED:"));
        }
        Err(other) => {
            return Err(format!("expected ProviderHttp 401, got {other:?}").into());
        }
        Ok(_) => {
            return Err("expected ProviderHttp 401, got Ok stream".into());
        }
    }

    let missing_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({
            "error": { "message": "model 'nope' not found", "code": "model_not_found" }
        })))
        .mount(&missing_server)
        .await;

    let mut cfg2 = OpenAiCompatConfig::for_kind(OpenAiCompatKind::LmStudio);
    cfg2.base_url = missing_server.uri();
    let provider2 = OpenAiCompatProvider::new(cfg2)?;
    let err2 = provider2
        .chat_stream(sample_request("nope", "hi"), CancellationToken::new())
        .await;
    assert!(matches!(err2, Err(OrnessError::ModelNotFound { .. })));
    Ok(())
}
