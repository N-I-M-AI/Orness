use std::collections::HashMap;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures::{StreamExt, stream};
use orness_core::{
    ChatMessage, ChatRequest, CompletionMeta, FinishReason, GenerationParams, InferenceProvider,
    InferenceTiming, ModelInfo, OrnessError, OutputFormat, ProviderHealth, Result, Role,
    RunningModelInfo, StreamEvent, StreamEventStream, TokenUsage, ToolCall, ToolDefinition,
};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

use crate::thinking::{StreamDelta, ThinkingStreamSplitter};

/// Configuration for [`OllamaProvider`].
#[derive(Debug, Clone)]
pub struct OllamaConfig {
    pub base_url: String,
    pub keep_alive: String,
    pub connect_timeout_secs: u64,
    pub request_timeout_secs: u64,
    pub max_retries: u32,
}

impl Default for OllamaConfig {
    fn default() -> Self {
        Self {
            base_url: "http://127.0.0.1:11434".to_string(),
            keep_alive: "5m".to_string(),
            connect_timeout_secs: 5,
            request_timeout_secs: 180,
            max_retries: 2,
        }
    }
}

/// Local Ollama HTTP/NDJSON inference provider.
#[derive(Debug, Clone)]
pub struct OllamaProvider {
    config: OllamaConfig,
    base_url: String,
    client: Client,
}

impl OllamaProvider {
    /// Constructs a new Ollama provider after validating the base URL and building the HTTP client.
    pub fn new(config: OllamaConfig) -> Result<Self> {
        let parsed = url::Url::parse(&config.base_url).map_err(|e| {
            OrnessError::Config(format!("invalid Ollama URL '{}': {e}", config.base_url))
        })?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(OrnessError::Config(format!(
                "Ollama URL must use http or https scheme, got '{}'",
                parsed.scheme()
            )));
        }
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(config.connect_timeout_secs))
            .build()
            .map_err(|e| OrnessError::ProviderUnavailable {
                provider: "ollama".to_string(),
                endpoint: config.base_url.clone(),
                message: format!("failed to construct HTTP client: {e}"),
            })?;
        let base_url = config.base_url.trim_end_matches('/').to_string();
        Ok(Self {
            config,
            base_url,
            client,
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }

    fn metadata_timeout(&self) -> Duration {
        Duration::from_secs(self.config.request_timeout_secs.min(30))
    }

    fn map_reqwest_error(&self, err: reqwest::Error) -> OrnessError {
        if err.is_timeout() {
            OrnessError::Timeout {
                secs: self.config.request_timeout_secs,
                context: format!("Ollama request to {}", self.base_url),
            }
        } else {
            OrnessError::ProviderUnavailable {
                provider: "ollama".to_string(),
                endpoint: self.base_url.clone(),
                message: err.to_string(),
            }
        }
    }

    async fn send_chat_with_retry(
        &self,
        payload: &OllamaChatRequest,
        cancel: &CancellationToken,
    ) -> Result<reqwest::Response> {
        let endpoint = self.url("/api/chat");
        let max_retries = self.config.max_retries;

        for attempt in 0..=max_retries {
            if cancel.is_cancelled() {
                return Err(OrnessError::Cancelled);
            }

            let send_fut = self
                .client
                .post(&endpoint)
                .json(payload)
                .timeout(Duration::from_secs(self.config.request_timeout_secs))
                .send();

            let result = tokio::select! {
                _ = cancel.cancelled() => return Err(OrnessError::Cancelled),
                res = send_fut => res,
            };

            match result {
                Ok(resp) => {
                    let status = resp.status();
                    if status.is_success() {
                        return Ok(resp);
                    }
                    let code = status.as_u16();
                    let body = resp.text().await.unwrap_or_default();
                    let err = if code == 404 || body.to_ascii_lowercase().contains("not found") {
                        OrnessError::ModelNotFound {
                            provider: "ollama".to_string(),
                            model: payload.model.clone(),
                        }
                    } else {
                        OrnessError::ProviderHttp {
                            provider: "ollama".to_string(),
                            status: code,
                            body: extract_error_message(&body),
                        }
                    };
                    if err.is_retryable() && attempt < max_retries {
                        let delay_ms = 200_u64.saturating_mul(1_u64 << attempt.min(4));
                        warn!(
                            attempt = attempt + 1,
                            status = code,
                            delay_ms,
                            "retrying transient Ollama HTTP error"
                        );
                        tokio::select! {
                            _ = cancel.cancelled() => return Err(OrnessError::Cancelled),
                            _ = tokio::time::sleep(Duration::from_millis(delay_ms)) => {}
                        }
                        continue;
                    }
                    return Err(err);
                }
                Err(req_err) => {
                    let err = self.map_reqwest_error(req_err);
                    if err.is_retryable() && attempt < max_retries {
                        let delay_ms = 200_u64.saturating_mul(1_u64 << attempt.min(4));
                        warn!(
                            attempt = attempt + 1,
                            delay_ms, "retrying transient Ollama connection error"
                        );
                        tokio::select! {
                            _ = cancel.cancelled() => return Err(OrnessError::Cancelled),
                            _ = tokio::time::sleep(Duration::from_millis(delay_ms)) => {}
                        }
                        continue;
                    }
                    return Err(err);
                }
            }
        }

        Err(OrnessError::ProviderUnavailable {
            provider: "ollama".to_string(),
            endpoint: self.base_url.clone(),
            message: "exhausted retry attempts".to_string(),
        })
    }
}

#[async_trait]
impl InferenceProvider for OllamaProvider {
    fn id(&self) -> &str {
        "ollama"
    }

    fn display_name(&self) -> &str {
        "Ollama"
    }

    fn endpoint(&self) -> &str {
        &self.base_url
    }

    async fn health_check(&self) -> ProviderHealth {
        let start = Instant::now();
        let version_resp = self
            .client
            .get(self.url("/api/version"))
            .timeout(self.metadata_timeout())
            .send()
            .await;

        let version = match version_resp {
            Ok(resp) if resp.status().is_success() => resp
                .json::<OllamaVersionResponse>()
                .await
                .ok()
                .map(|v| v.version),
            Ok(resp) => {
                let status = resp.status().as_u16();
                return ProviderHealth {
                    provider_name: self.display_name().to_string(),
                    endpoint: self.base_url.clone(),
                    reachable: false,
                    version: None,
                    latency_ms: Some(start.elapsed().as_millis() as u64),
                    model_count: None,
                    error: Some(format!("HTTP {status} from /api/version")),
                };
            }
            Err(e) => {
                return ProviderHealth {
                    provider_name: self.display_name().to_string(),
                    endpoint: self.base_url.clone(),
                    reachable: false,
                    version: None,
                    latency_ms: Some(start.elapsed().as_millis() as u64),
                    model_count: None,
                    error: Some(e.to_string()),
                };
            }
        };

        let model_count = self.list_models().await.ok().map(|m| m.len());
        ProviderHealth {
            provider_name: self.display_name().to_string(),
            endpoint: self.base_url.clone(),
            reachable: true,
            version,
            latency_ms: Some(start.elapsed().as_millis() as u64),
            model_count,
            error: None,
        }
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>> {
        let resp = self
            .client
            .get(self.url("/api/tags"))
            .timeout(self.metadata_timeout())
            .send()
            .await
            .map_err(|e| self.map_reqwest_error(e))?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(OrnessError::ProviderHttp {
                provider: "ollama".to_string(),
                status: status.as_u16(),
                body: extract_error_message(&body),
            });
        }

        let payload: OllamaTagsResponse =
            resp.json()
                .await
                .map_err(|e| OrnessError::ProviderProtocol {
                    provider: "ollama".to_string(),
                    message: format!("invalid /api/tags JSON: {e}"),
                })?;

        Ok(payload
            .models
            .into_iter()
            .map(|m| ModelInfo {
                name: m.name,
                family: m.details.as_ref().and_then(|d| d.family.clone()),
                parameter_size: m.details.as_ref().and_then(|d| d.parameter_size.clone()),
                quantization_level: m
                    .details
                    .as_ref()
                    .and_then(|d| d.quantization_level.clone()),
                size_bytes: m.size,
                context_length: None,
                modified_at: m.modified_at,
                digest: m.digest,
                capabilities: Vec::new(),
            })
            .collect())
    }

    async fn inspect_model(&self, model: &str) -> Result<ModelInfo> {
        let resp = self
            .client
            .post(self.url("/api/show"))
            .timeout(self.metadata_timeout())
            .json(&OllamaShowRequest {
                model: model.to_string(),
            })
            .send()
            .await
            .map_err(|e| self.map_reqwest_error(e))?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            if status.as_u16() == 404 || body.to_ascii_lowercase().contains("not found") {
                return Err(OrnessError::ModelNotFound {
                    provider: "ollama".to_string(),
                    model: model.to_string(),
                });
            }
            return Err(OrnessError::ProviderHttp {
                provider: "ollama".to_string(),
                status: status.as_u16(),
                body: extract_error_message(&body),
            });
        }

        let payload: OllamaShowResponse =
            resp.json()
                .await
                .map_err(|e| OrnessError::ProviderProtocol {
                    provider: "ollama".to_string(),
                    message: format!("invalid /api/show JSON: {e}"),
                })?;

        let context_length = payload.model_info.as_ref().and_then(extract_context_length);

        Ok(ModelInfo {
            name: model.to_string(),
            family: payload.details.as_ref().and_then(|d| d.family.clone()),
            parameter_size: payload
                .details
                .as_ref()
                .and_then(|d| d.parameter_size.clone()),
            quantization_level: payload
                .details
                .as_ref()
                .and_then(|d| d.quantization_level.clone()),
            size_bytes: None,
            context_length,
            modified_at: None,
            digest: None,
            capabilities: payload.capabilities.unwrap_or_default(),
        })
    }

    async fn list_running_models(&self) -> Result<Vec<RunningModelInfo>> {
        let resp = self
            .client
            .get(self.url("/api/ps"))
            .timeout(self.metadata_timeout())
            .send()
            .await
            .map_err(|e| self.map_reqwest_error(e))?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(OrnessError::ProviderHttp {
                provider: "ollama".to_string(),
                status: status.as_u16(),
                body: extract_error_message(&body),
            });
        }

        let payload: OllamaPsResponse =
            resp.json()
                .await
                .map_err(|e| OrnessError::ProviderProtocol {
                    provider: "ollama".to_string(),
                    message: format!("invalid /api/ps JSON: {e}"),
                })?;

        Ok(payload
            .models
            .into_iter()
            .map(|m| RunningModelInfo {
                name: m.name,
                size_bytes: m.size,
                size_vram_bytes: m.size_vram,
                expires_at: m.expires_at,
            })
            .collect())
    }

    async fn chat_stream(
        &self,
        request: ChatRequest,
        cancel: CancellationToken,
    ) -> Result<StreamEventStream> {
        request.params.validate()?;
        let payload = OllamaChatRequest::from_core(&request, &self.config.keep_alive);
        let response = self.send_chat_with_retry(&payload, &cancel).await?;
        let idle_timeout = Duration::from_secs(self.config.request_timeout_secs);
        let model_name = request.model.clone();
        let (tx, rx) = mpsc::channel::<Result<StreamEvent>>(64);

        tokio::spawn(async move {
            let mut byte_stream = response.bytes_stream();
            let mut line_buf: Vec<u8> = Vec::new();
            let mut splitter = ThinkingStreamSplitter::new();
            let mut saw_done = false;
            let start = Instant::now();

            loop {
                let next_chunk = tokio::select! {
                    _ = cancel.cancelled() => {
                        let _ = tx.send(Err(OrnessError::Cancelled)).await;
                        return;
                    }
                    chunk = tokio::time::timeout(idle_timeout, byte_stream.next()) => {
                        match chunk {
                            Ok(opt) => opt,
                            Err(_) => {
                                let _ = tx.send(Err(OrnessError::Timeout {
                                    secs: idle_timeout.as_secs(),
                                    context: "Ollama chat stream idle timeout".to_string(),
                                })).await;
                                return;
                            }
                        }
                    }
                };

                let Some(chunk_res) = next_chunk else {
                    break;
                };

                let bytes = match chunk_res {
                    Ok(b) => b,
                    Err(e) => {
                        let _ = tx
                            .send(Err(OrnessError::ProviderUnavailable {
                                provider: "ollama".to_string(),
                                endpoint: "/api/chat".to_string(),
                                message: e.to_string(),
                            }))
                            .await;
                        return;
                    }
                };

                line_buf.extend_from_slice(&bytes);

                while let Some(pos) = line_buf.iter().position(|b| *b == b'\n') {
                    let mut raw_line: Vec<u8> = line_buf.drain(..=pos).collect();
                    raw_line.pop(); // remove '\n'
                    if raw_line.last() == Some(&b'\r') {
                        raw_line.pop();
                    }
                    if raw_line.is_empty() {
                        continue;
                    }
                    match process_ndjson_line(&raw_line, &model_name, start, &mut splitter, &tx)
                        .await
                    {
                        Ok(done) => {
                            if done {
                                return;
                            }
                        }
                        Err(()) => return,
                    }
                }
            }

            if !line_buf.is_empty() {
                if line_buf.last() == Some(&b'\r') {
                    line_buf.pop();
                }
                if !line_buf.is_empty() {
                    if let Ok(true) =
                        process_ndjson_line(&line_buf, &model_name, start, &mut splitter, &tx).await
                    {
                        saw_done = true;
                    }
                }
            }

            if !saw_done {
                for delta in splitter.finish() {
                    let event = match delta {
                        StreamDelta::Thinking(t) => StreamEvent::ThinkingDelta(t),
                        StreamDelta::Content(c) => StreamEvent::ContentDelta(c),
                    };
                    if tx.send(Ok(event)).await.is_err() {
                        return;
                    }
                }
                let _ = tx
                    .send(Err(OrnessError::ProviderProtocol {
                        provider: "ollama".to_string(),
                        message: "chat stream closed before emitting done=true".to_string(),
                    }))
                    .await;
            }
        });

        let stream = stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        Ok(Box::pin(stream))
    }
}

async fn process_ndjson_line(
    raw_line: &[u8],
    model_name: &str,
    start: Instant,
    splitter: &mut ThinkingStreamSplitter,
    tx: &mpsc::Sender<Result<StreamEvent>>,
) -> std::result::Result<bool, ()> {
    let text = match std::str::from_utf8(raw_line) {
        Ok(s) => s,
        Err(e) => {
            let _ = tx
                .send(Err(OrnessError::ProviderProtocol {
                    provider: "ollama".to_string(),
                    message: format!("invalid UTF-8 in Ollama stream: {e}"),
                }))
                .await;
            return Err(());
        }
    };

    let frame: OllamaChatChunk = match serde_json::from_str(text) {
        Ok(f) => f,
        Err(e) => {
            let _ = tx
                .send(Err(OrnessError::ProviderProtocol {
                    provider: "ollama".to_string(),
                    message: format!("invalid NDJSON frame from Ollama: {e}"),
                }))
                .await;
            return Err(());
        }
    };

    if let Some(error_msg) = frame.error {
        let err = if error_msg.to_ascii_lowercase().contains("not found") {
            OrnessError::ModelNotFound {
                provider: "ollama".to_string(),
                model: model_name.to_string(),
            }
        } else {
            OrnessError::ProviderProtocol {
                provider: "ollama".to_string(),
                message: error_msg,
            }
        };
        let _ = tx.send(Err(err)).await;
        return Err(());
    }

    if let Some(msg) = frame.message {
        if let Some(thinking) = msg.thinking {
            if !thinking.is_empty()
                && tx
                    .send(Ok(StreamEvent::ThinkingDelta(thinking)))
                    .await
                    .is_err()
            {
                return Err(());
            }
        }
        if let Some(content) = msg.content {
            if !content.is_empty() {
                for delta in splitter.push(&content) {
                    let event = match delta {
                        StreamDelta::Thinking(t) => StreamEvent::ThinkingDelta(t),
                        StreamDelta::Content(c) => StreamEvent::ContentDelta(c),
                    };
                    if tx.send(Ok(event)).await.is_err() {
                        return Err(());
                    }
                }
            }
        }
        if let Some(calls) = msg.tool_calls {
            if !calls.is_empty() {
                let normalized = calls
                    .into_iter()
                    .map(normalize_tool_call)
                    .collect::<Vec<_>>();
                if tx
                    .send(Ok(StreamEvent::ToolCalls(normalized)))
                    .await
                    .is_err()
                {
                    return Err(());
                }
            }
        }
    }

    if frame.done {
        for delta in splitter.finish() {
            let event = match delta {
                StreamDelta::Thinking(t) => StreamEvent::ThinkingDelta(t),
                StreamDelta::Content(c) => StreamEvent::ContentDelta(c),
            };
            if tx.send(Ok(event)).await.is_err() {
                return Err(());
            }
        }

        let finish_reason = match frame.done_reason.as_deref() {
            Some("stop") | None => FinishReason::Stop,
            Some("length") => FinishReason::Length,
            Some(other) => FinishReason::Unknown(other.to_string()),
        };

        let meta = CompletionMeta {
            model: frame.model.unwrap_or_else(|| model_name.to_string()),
            finish_reason,
            usage: TokenUsage {
                prompt_tokens: frame.prompt_eval_count,
                completion_tokens: frame.eval_count,
            },
            timing: InferenceTiming {
                total_duration_ms: ns_to_ms(frame.total_duration)
                    .unwrap_or_else(|| start.elapsed().as_millis() as u64),
                load_duration_ms: ns_to_ms(frame.load_duration),
                prompt_eval_duration_ms: ns_to_ms(frame.prompt_eval_duration),
                eval_duration_ms: ns_to_ms(frame.eval_duration),
            },
        };
        debug!(model = %meta.model, reason = %meta.finish_reason, "ollama stream finished");
        let _ = tx.send(Ok(StreamEvent::Done(meta))).await;
        return Ok(true);
    }

    Ok(false)
}

fn ns_to_ms(ns: Option<u64>) -> Option<u64> {
    ns.map(|v| v / 1_000_000)
}

fn extract_context_length(info: &HashMap<String, Value>) -> Option<u32> {
    info.iter()
        .find(|(k, _)| k.ends_with(".context_length"))
        .and_then(|(_, v)| v.as_u64())
        .and_then(|n| u32::try_from(n).ok())
}

fn extract_error_message(body: &str) -> String {
    if let Ok(val) = serde_json::from_str::<Value>(body) {
        if let Some(msg) = val.get("error").and_then(Value::as_str) {
            return msg.to_string();
        }
    }
    body.trim().to_string()
}

fn normalize_tool_call(call: OllamaToolCall) -> ToolCall {
    let args = match call.function.arguments {
        Value::String(s) => serde_json::from_str::<Value>(&s).unwrap_or(Value::String(s)),
        other => other,
    };
    ToolCall {
        id: call.id,
        name: call.function.name,
        arguments: args,
    }
}

#[derive(Debug, Deserialize)]
struct OllamaVersionResponse {
    version: String,
}

#[derive(Debug, Deserialize)]
struct OllamaTagsResponse {
    #[serde(default)]
    models: Vec<OllamaTagModel>,
}

#[derive(Debug, Deserialize)]
struct OllamaTagModel {
    name: String,
    modified_at: Option<String>,
    size: Option<u64>,
    digest: Option<String>,
    details: Option<OllamaModelDetails>,
}

#[derive(Debug, Deserialize)]
struct OllamaModelDetails {
    family: Option<String>,
    parameter_size: Option<String>,
    quantization_level: Option<String>,
}

#[derive(Debug, Serialize)]
struct OllamaShowRequest {
    model: String,
}

#[derive(Debug, Deserialize)]
struct OllamaShowResponse {
    details: Option<OllamaModelDetails>,
    model_info: Option<HashMap<String, Value>>,
    capabilities: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct OllamaPsResponse {
    #[serde(default)]
    models: Vec<OllamaPsModel>,
}

#[derive(Debug, Deserialize)]
struct OllamaPsModel {
    name: String,
    size: Option<u64>,
    size_vram: Option<u64>,
    expires_at: Option<String>,
}

#[derive(Debug, Serialize)]
struct OllamaChatRequest {
    model: String,
    messages: Vec<OllamaMessage>,
    stream: bool,
    keep_alive: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    options: Option<OllamaOptions>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<OllamaTool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    think: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    format: Option<Value>,
}

impl OllamaChatRequest {
    fn from_core(request: &ChatRequest, keep_alive: &str) -> Self {
        let messages = request
            .messages
            .iter()
            .map(OllamaMessage::from_core)
            .collect();
        let tools = request.tools.iter().map(OllamaTool::from_core).collect();
        let options = OllamaOptions::from_core(&request.params);
        let format = request.format.as_ref().map(|f| match f {
            OutputFormat::Json => Value::String("json".to_string()),
            OutputFormat::JsonSchema(schema) => schema.clone(),
        });

        Self {
            model: request.model.clone(),
            messages,
            stream: true,
            keep_alive: keep_alive.to_string(),
            options,
            tools,
            think: request.think,
            format,
        }
    }
}

#[derive(Debug, Serialize)]
struct OllamaMessage {
    role: String,
    content: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tool_calls: Vec<OllamaToolCallOut>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_name: Option<String>,
}

impl OllamaMessage {
    fn from_core(msg: &ChatMessage) -> Self {
        let role = match msg.role {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        };
        let tool_calls = msg
            .tool_calls
            .iter()
            .map(|c| OllamaToolCallOut {
                function: OllamaToolCallFunctionOut {
                    name: c.name.clone(),
                    arguments: c.arguments.clone(),
                },
            })
            .collect();
        Self {
            role: role.to_string(),
            content: msg.content.clone(),
            tool_calls,
            tool_name: msg.name.clone(),
        }
    }
}

#[derive(Debug, Serialize)]
struct OllamaToolCallOut {
    function: OllamaToolCallFunctionOut,
}

#[derive(Debug, Serialize)]
struct OllamaToolCallFunctionOut {
    name: String,
    arguments: Value,
}

#[derive(Debug, Serialize)]
struct OllamaTool {
    #[serde(rename = "type")]
    kind: &'static str,
    function: OllamaToolFunction,
}

#[derive(Debug, Serialize)]
struct OllamaToolFunction {
    name: String,
    description: String,
    parameters: Value,
}

impl OllamaTool {
    fn from_core(def: &ToolDefinition) -> Self {
        Self {
            kind: "function",
            function: OllamaToolFunction {
                name: def.name.clone(),
                description: def.description.clone(),
                parameters: def.parameters.clone(),
            },
        }
    }
}

#[derive(Debug, Serialize)]
struct OllamaOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_k: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    min_p: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repeat_penalty: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    num_predict: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    num_ctx: Option<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    stop: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<u64>,
}

impl OllamaOptions {
    fn from_core(params: &GenerationParams) -> Option<Self> {
        let opts = Self {
            temperature: params.temperature,
            top_p: params.top_p,
            top_k: params.top_k,
            min_p: params.min_p,
            repeat_penalty: params.repeat_penalty,
            num_predict: params.max_tokens,
            num_ctx: params.num_ctx,
            stop: params.stop.clone(),
            seed: params.seed,
        };
        let is_empty = opts.temperature.is_none()
            && opts.top_p.is_none()
            && opts.top_k.is_none()
            && opts.min_p.is_none()
            && opts.repeat_penalty.is_none()
            && opts.num_predict.is_none()
            && opts.num_ctx.is_none()
            && opts.stop.is_empty()
            && opts.seed.is_none();
        (!is_empty).then_some(opts)
    }
}

#[derive(Debug, Deserialize)]
struct OllamaChatChunk {
    model: Option<String>,
    message: Option<OllamaChunkMessage>,
    #[serde(default)]
    done: bool,
    done_reason: Option<String>,
    total_duration: Option<u64>,
    load_duration: Option<u64>,
    prompt_eval_count: Option<u32>,
    prompt_eval_duration: Option<u64>,
    eval_count: Option<u32>,
    eval_duration: Option<u64>,
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OllamaChunkMessage {
    content: Option<String>,
    thinking: Option<String>,
    tool_calls: Option<Vec<OllamaToolCall>>,
}

#[derive(Debug, Deserialize)]
struct OllamaToolCall {
    id: Option<String>,
    function: OllamaToolCallFunction,
}

#[derive(Debug, Deserialize)]
struct OllamaToolCallFunction {
    name: String,
    arguments: Value,
}
