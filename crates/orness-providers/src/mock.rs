use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::stream;
use orness_core::{
    ChatRequest, CompletionMeta, FinishReason, InferenceProvider, InferenceTiming, ModelInfo,
    OrnessError, ProviderHealth, Result, StreamEvent, StreamEventStream, TokenUsage, ToolCall,
    estimate_tokens,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Scripted response returned by [`MockProvider`].
#[derive(Debug, Clone)]
pub enum MockResponse {
    Success {
        thinking_chunks: Vec<String>,
        content_chunks: Vec<String>,
        tool_calls: Vec<ToolCall>,
        delay: Duration,
        usage: Option<TokenUsage>,
        finish_reason: FinishReason,
    },
    Error {
        message: String,
    },
}

impl MockResponse {
    /// Creates a plain content response split into the provided chunks.
    pub fn content(chunks: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self::Success {
            thinking_chunks: Vec::new(),
            content_chunks: chunks.into_iter().map(Into::into).collect(),
            tool_calls: Vec::new(),
            delay: Duration::ZERO,
            usage: None,
            finish_reason: FinishReason::Stop,
        }
    }

    /// Creates a failing response.
    pub fn failing_with(message: impl Into<String>) -> Self {
        Self::Error {
            message: message.into(),
        }
    }

    pub fn with_thinking_chunks(
        mut self,
        chunks: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        if let Self::Success {
            thinking_chunks, ..
        } = &mut self
        {
            *thinking_chunks = chunks.into_iter().map(Into::into).collect();
        }
        self
    }

    pub fn with_tool_calls(mut self, calls: Vec<ToolCall>) -> Self {
        if let Self::Success { tool_calls, .. } = &mut self {
            *tool_calls = calls;
        }
        self
    }

    pub fn with_delay(mut self, chunk_delay: Duration) -> Self {
        if let Self::Success { delay, .. } = &mut self {
            *delay = chunk_delay;
        }
        self
    }

    pub fn with_usage(mut self, usage: TokenUsage) -> Self {
        if let Self::Success { usage: u, .. } = &mut self {
            *u = Some(usage);
        }
        self
    }

    pub fn with_finish_reason(mut self, reason: FinishReason) -> Self {
        if let Self::Success { finish_reason, .. } = &mut self {
            *finish_reason = reason;
        }
        self
    }
}

/// Deterministic in-process mock inference provider for tests and offline demos.
#[derive(Debug, Clone)]
pub struct MockProvider {
    models: Vec<ModelInfo>,
    queue: Arc<Mutex<VecDeque<MockResponse>>>,
    recorded: Arc<Mutex<Vec<ChatRequest>>>,
}

impl Default for MockProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl MockProvider {
    /// Creates a mock provider advertising synthetic NIM-2 Coder 7B and NIM-3 Coder 30B entries.
    pub fn new() -> Self {
        Self {
            models: default_mock_models(),
            queue: Arc::new(Mutex::new(VecDeque::new())),
            recorded: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Replaces advertised models.
    pub fn with_models(mut self, models: Vec<ModelInfo>) -> Self {
        self.models = models;
        self
    }

    /// Enqueues a scripted response to be consumed FIFO by `chat_stream`.
    pub fn enqueue(&self, response: MockResponse) {
        if let Ok(mut guard) = self.queue.lock() {
            guard.push_back(response);
        }
    }

    /// Returns a snapshot of every [`ChatRequest`] received so far.
    pub fn recorded_requests(&self) -> Vec<ChatRequest> {
        self.recorded
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    fn fallback_response(request: &ChatRequest) -> MockResponse {
        let last_user = request
            .messages
            .iter()
            .rev()
            .find(|m| m.role == orness_core::Role::User)
            .map(|m| m.content.as_str())
            .unwrap_or("");
        let prompt_tokens: u32 = request
            .messages
            .iter()
            .map(|m| m.estimated_tokens())
            .fold(0_u32, u32::saturating_add);
        let reply = format!(
            "[MOCK] Deterministic Phase 7 response for model '{}'. Received: \"{}\". \
             Phase 7 adds the reproducible isolated multi-language evaluation harness (orness-eval & `orness eval`), \
             small-model tool-calling & context optimizations validated on live local NIM-2 Coder 7B, \
             streaming inference across Ollama and OpenAI-compatible/llama.cpp/LM Studio/vLLM providers, \
             model profiles & deterministic task-based routing, planning & review modes, bounded test-driven repair, \
             MCP JSON-RPC stdio client with strict approval gating, targeted file editing with diffs/undo, \
             permission modes, secret redaction, managed command execution, Git operations, Tree-sitter indexing, \
             compaction, ORNESS.md, SQLite memory, and the interactive Ratatui TUI.",
            request.model, last_user
        );
        let completion_tokens = estimate_tokens(&reply);
        let chunks = reply
            .split_inclusive(' ')
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        MockResponse::Success {
            thinking_chunks: Vec::new(),
            content_chunks: chunks,
            tool_calls: Vec::new(),
            delay: Duration::from_millis(2),
            usage: Some(TokenUsage {
                prompt_tokens: Some(prompt_tokens),
                completion_tokens: Some(completion_tokens),
            }),
            finish_reason: FinishReason::Stop,
        }
    }
}

#[async_trait]
impl InferenceProvider for MockProvider {
    fn id(&self) -> &str {
        "mock"
    }

    fn display_name(&self) -> &str {
        "Mock Provider (simulated)"
    }

    fn endpoint(&self) -> &str {
        "mock://local"
    }

    async fn health_check(&self) -> ProviderHealth {
        ProviderHealth {
            provider_name: self.display_name().to_string(),
            endpoint: self.endpoint().to_string(),
            reachable: true,
            version: Some("mock-phase7".to_string()),
            latency_ms: Some(0),
            model_count: Some(self.models.len()),
            error: None,
        }
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>> {
        Ok(self.models.clone())
    }

    async fn inspect_model(&self, model: &str) -> Result<ModelInfo> {
        self.models
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(model))
            .cloned()
            .ok_or_else(|| OrnessError::ModelNotFound {
                provider: "mock".to_string(),
                model: model.to_string(),
            })
    }

    async fn chat_stream(
        &self,
        request: ChatRequest,
        cancel: CancellationToken,
    ) -> Result<StreamEventStream> {
        request.params.validate()?;
        if let Ok(mut recorded) = self.recorded.lock() {
            recorded.push(request.clone());
        }

        let scripted = self
            .queue
            .lock()
            .ok()
            .and_then(|mut q| q.pop_front())
            .unwrap_or_else(|| Self::fallback_response(&request));

        let (tx, rx) = mpsc::channel::<Result<StreamEvent>>(64);
        let model = request.model.clone();

        tokio::spawn(async move {
            match scripted {
                MockResponse::Error { message } => {
                    let _ = tx
                        .send(Err(OrnessError::ProviderProtocol {
                            provider: "mock".to_string(),
                            message,
                        }))
                        .await;
                }
                MockResponse::Success {
                    thinking_chunks,
                    content_chunks,
                    tool_calls,
                    delay,
                    usage,
                    finish_reason,
                } => {
                    let mut completion_chars = 0_usize;
                    for chunk in thinking_chunks {
                        if cancel.is_cancelled() {
                            let _ = tx.send(Err(OrnessError::Cancelled)).await;
                            return;
                        }
                        if !delay.is_zero() {
                            tokio::select! {
                                _ = cancel.cancelled() => {
                                    let _ = tx.send(Err(OrnessError::Cancelled)).await;
                                    return;
                                }
                                _ = tokio::time::sleep(delay) => {}
                            }
                        }
                        completion_chars = completion_chars.saturating_add(chunk.chars().count());
                        if tx
                            .send(Ok(StreamEvent::ThinkingDelta(chunk)))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }

                    for chunk in content_chunks {
                        if cancel.is_cancelled() {
                            let _ = tx.send(Err(OrnessError::Cancelled)).await;
                            return;
                        }
                        if !delay.is_zero() {
                            tokio::select! {
                                _ = cancel.cancelled() => {
                                    let _ = tx.send(Err(OrnessError::Cancelled)).await;
                                    return;
                                }
                                _ = tokio::time::sleep(delay) => {}
                            }
                        }
                        completion_chars = completion_chars.saturating_add(chunk.chars().count());
                        if tx.send(Ok(StreamEvent::ContentDelta(chunk))).await.is_err() {
                            return;
                        }
                    }

                    if !tool_calls.is_empty()
                        && tx
                            .send(Ok(StreamEvent::ToolCalls(tool_calls)))
                            .await
                            .is_err()
                    {
                        return;
                    }

                    let resolved_usage = usage.unwrap_or(TokenUsage {
                        prompt_tokens: Some(0),
                        completion_tokens: Some(if completion_chars == 0 {
                            0
                        } else {
                            (completion_chars / 4).saturating_add(1) as u32
                        }),
                    });

                    let meta = CompletionMeta {
                        model,
                        finish_reason,
                        usage: resolved_usage,
                        timing: InferenceTiming {
                            total_duration_ms: 10,
                            load_duration_ms: Some(0),
                            prompt_eval_duration_ms: Some(2),
                            eval_duration_ms: Some(8),
                        },
                    };
                    let _ = tx.send(Ok(StreamEvent::Done(meta))).await;
                }
            }
        });

        let stream = stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        Ok(Box::pin(stream))
    }
}

fn default_mock_models() -> Vec<ModelInfo> {
    vec![
        ModelInfo {
            name: "hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M".to_string(),
            family: Some("qwen2".to_string()),
            parameter_size: Some("7.6B".to_string()),
            quantization_level: Some("Q4_K_M".to_string()),
            size_bytes: Some(4_683_071_552),
            context_length: Some(32_768),
            modified_at: None,
            digest: Some("mock-nim-2".to_string()),
            capabilities: vec!["completion".to_string()],
        },
        ModelInfo {
            name: "hf.co/NIM-AI/NIM-3-Coder-30B:Q4_K_M".to_string(),
            family: Some("qwen3moe".to_string()),
            parameter_size: Some("30.5B".to_string()),
            quantization_level: Some("Q4_K_M".to_string()),
            size_bytes: Some(18_600_000_000),
            context_length: Some(40_960),
            modified_at: None,
            digest: Some("mock-nim-3".to_string()),
            capabilities: vec![
                "completion".to_string(),
                "tools".to_string(),
                "thinking".to_string(),
            ],
        },
    ]
}
