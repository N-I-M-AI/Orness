use std::pin::Pin;

use async_trait::async_trait;
use futures::{Stream, StreamExt};
use tokio_util::sync::CancellationToken;

use crate::error::{OrnessError, Result};
use crate::types::{
    ChatMessage, ChatRequest, ChatResponse, CompletionMeta, FinishReason, InferenceTiming, ModelInfo,
    ProviderHealth, Role, RunningModelInfo, StreamEvent, TokenUsage,
};

/// Boxed asynchronous stream of provider completion events.
pub type StreamEventStream = Pin<Box<dyn Stream<Item = Result<StreamEvent>> + Send>>;

/// Provider-independent interface for local and OpenAI-compatible inference backends.
#[async_trait]
pub trait InferenceProvider: Send + Sync {
    /// Stable provider identifier (e.g., `"ollama"`, `"mock"`).
    fn id(&self) -> &str;

    /// Human-readable provider display name.
    fn display_name(&self) -> &str;

    /// Configured endpoint URL or descriptor.
    fn endpoint(&self) -> &str;

    /// Probes backend reachability, version, latency, and available model count.
    async fn health_check(&self) -> ProviderHealth;

    /// Lists models advertised by the backend.
    async fn list_models(&self) -> Result<Vec<ModelInfo>>;

    /// Fetches detailed metadata for a specific model identifier.
    async fn inspect_model(&self, model: &str) -> Result<ModelInfo>;

    /// Lists models currently loaded in memory, when supported by the backend.
    async fn list_running_models(&self) -> Result<Vec<RunningModelInfo>> {
        Ok(Vec::new())
    }

    /// Initiates a streaming chat completion.
    async fn chat_stream(
        &self,
        request: ChatRequest,
        cancel: CancellationToken,
    ) -> Result<StreamEventStream>;

    /// Executes a chat completion and collects all streamed deltas into a single response.
    async fn chat(&self, request: ChatRequest, cancel: CancellationToken) -> Result<ChatResponse> {
        let stream = self.chat_stream(request, cancel).await?;
        collect_stream(stream).await
    }
}

/// Drains a [`StreamEventStream`] into a consolidated [`ChatResponse`].
pub async fn collect_stream(mut stream: StreamEventStream) -> Result<ChatResponse> {
    let mut thinking = String::new();
    let mut content = String::new();
    let mut tool_calls = Vec::new();
    let mut meta: Option<CompletionMeta> = None;

    while let Some(item) = stream.next().await {
        match item? {
            StreamEvent::ThinkingDelta(delta) => thinking.push_str(&delta),
            StreamEvent::ContentDelta(delta) => content.push_str(&delta),
            StreamEvent::ToolCalls(calls) => tool_calls.extend(calls),
            StreamEvent::Done(done_meta) => meta = Some(done_meta),
        }
    }

    let meta = meta.ok_or_else(|| OrnessError::ProviderProtocol {
        provider: "stream".to_string(),
        message: "stream ended without a terminal Done event".to_string(),
    })?;

    let finish_reason = if !tool_calls.is_empty() && meta.finish_reason == FinishReason::Stop {
        FinishReason::ToolCalls
    } else {
        meta.finish_reason
    };

    let message = ChatMessage {
        role: Role::Assistant,
        content,
        thinking: (!thinking.is_empty()).then_some(thinking),
        tool_calls,
        tool_call_id: None,
        name: None,
    };

    Ok(ChatResponse {
        message,
        meta: CompletionMeta {
            model: meta.model,
            finish_reason,
            usage: TokenUsage {
                prompt_tokens: meta.usage.prompt_tokens,
                completion_tokens: meta.usage.completion_tokens,
            },
            timing: InferenceTiming {
                total_duration_ms: meta.timing.total_duration_ms,
                load_duration_ms: meta.timing.load_duration_ms,
                prompt_eval_duration_ms: meta.timing.prompt_eval_duration_ms,
                eval_duration_ms: meta.timing.eval_duration_ms,
            },
        },
    })
}
