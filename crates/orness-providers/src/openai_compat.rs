use std::collections::BTreeMap;
use std::fmt;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures::{StreamExt, stream};
use orness_core::{
    ChatMessage, ChatRequest, CompletionMeta, FinishReason, InferenceProvider, InferenceTiming,
    ModelInfo, OrnessError, OutputFormat, ProviderConfig, ProviderHealth, Result, Role,
    StreamEvent, StreamEventStream, TokenUsage, ToolCall, ToolDefinition,
};
use orness_security::redact_secrets;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

use crate::thinking::{StreamDelta, ThinkingStreamSplitter};

/// Supported OpenAI-compatible local/self-hosted inference server flavors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenAiCompatKind {
    LlamaCpp,
    LmStudio,
    Vllm,
    OpenAiCompatible,
}

impl OpenAiCompatKind {
    /// Parses a provider kind string into an [`OpenAiCompatKind`].
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "llamacpp" | "llama.cpp" => Some(Self::LlamaCpp),
            "lmstudio" | "lm-studio" => Some(Self::LmStudio),
            "vllm" => Some(Self::Vllm),
            "openai-compatible" | "openai" => Some(Self::OpenAiCompatible),
            _ => None,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::LlamaCpp => "llamacpp",
            Self::LmStudio => "lmstudio",
            Self::Vllm => "vllm",
            Self::OpenAiCompatible => "openai-compatible",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::LlamaCpp => "llama.cpp",
            Self::LmStudio => "LM Studio",
            Self::Vllm => "vLLM",
            Self::OpenAiCompatible => "OpenAI-Compatible",
        }
    }

    pub const fn default_base_url(self) -> &'static str {
        match self {
            Self::LlamaCpp => "http://127.0.0.1:8080/v1",
            Self::LmStudio => "http://127.0.0.1:1234/v1",
            Self::Vllm => "http://127.0.0.1:8000/v1",
            Self::OpenAiCompatible => "http://127.0.0.1:8000/v1",
        }
    }

    const fn supports_extended_sampling(self) -> bool {
        matches!(self, Self::LlamaCpp | Self::Vllm)
    }
}

/// Configuration for [`OpenAiCompatProvider`].
#[derive(Clone)]
pub struct OpenAiCompatConfig {
    pub kind: OpenAiCompatKind,
    pub base_url: String,
    pub api_key: Option<String>,
    pub extra_headers: BTreeMap<String, String>,
    pub connect_timeout_secs: u64,
    pub request_timeout_secs: u64,
    pub max_retries: u32,
}

impl fmt::Debug for OpenAiCompatConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let masked_headers: BTreeMap<&str, &str> = self
            .extra_headers
            .keys()
            .map(|k| (k.as_str(), "[REDACTED]"))
            .collect();
        f.debug_struct("OpenAiCompatConfig")
            .field("kind", &self.kind)
            .field("base_url", &redact_secrets(&self.base_url))
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("extra_headers", &masked_headers)
            .field("connect_timeout_secs", &self.connect_timeout_secs)
            .field("request_timeout_secs", &self.request_timeout_secs)
            .field("max_retries", &self.max_retries)
            .finish()
    }
}

impl OpenAiCompatConfig {
    /// Builds an [`OpenAiCompatConfig`] with defaults for `kind`.
    pub fn for_kind(kind: OpenAiCompatKind) -> Self {
        Self {
            kind,
            base_url: kind.default_base_url().to_string(),
            api_key: None,
            extra_headers: BTreeMap::new(),
            connect_timeout_secs: 5,
            request_timeout_secs: 180,
            max_retries: 2,
        }
    }

    /// Builds an [`OpenAiCompatConfig`] from [`ProviderConfig`].
    pub fn from_provider_config(kind: OpenAiCompatKind, cfg: &ProviderConfig) -> Self {
        let base_url = cfg
            .openai_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| kind.default_base_url().to_string());
        Self {
            kind,
            base_url,
            api_key: cfg.api_key.clone(),
            extra_headers: cfg.extra_headers.clone(),
            connect_timeout_secs: cfg.connect_timeout_secs,
            request_timeout_secs: cfg.request_timeout_secs,
            max_retries: cfg.max_retries,
        }
    }
}

/// OpenAI-compatible HTTP/SSE streaming inference provider supporting `llama.cpp`, `LM Studio`,
/// `vLLM`, and generic `/v1/chat/completions` endpoints.
#[derive(Clone)]
pub struct OpenAiCompatProvider {
    config: OpenAiCompatConfig,
    base_url: String,
    redacted_endpoint: String,
    client: Client,
}

impl fmt::Debug for OpenAiCompatProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiCompatProvider")
            .field("kind", &self.config.kind)
            .field("endpoint", &self.redacted_endpoint)
            .field("has_api_key", &self.config.api_key.is_some())
            .finish()
    }
}

impl OpenAiCompatProvider {
    /// Validates the configured base URL and builds the HTTP client.
    pub fn new(config: OpenAiCompatConfig) -> Result<Self> {
        let parsed = url::Url::parse(&config.base_url).map_err(|e| {
            OrnessError::Config(format!(
                "invalid {} URL '{}': {e}",
                config.kind.display_name(),
                redact_secrets(&config.base_url)
            ))
        })?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(OrnessError::Config(format!(
                "{} URL must use http or https scheme, got '{}'",
                config.kind.display_name(),
                parsed.scheme()
            )));
        }
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(config.connect_timeout_secs.max(1)))
            .build()
            .map_err(|e| OrnessError::ProviderUnavailable {
                provider: config.kind.id().to_string(),
                endpoint: redact_secrets(&config.base_url),
                message: redact_secrets(&format!("failed to construct HTTP client: {e}")),
            })?;
        let base_url = config.base_url.trim_end_matches('/').to_string();
        let redacted_endpoint = redact_secrets(&base_url);
        Ok(Self {
            config,
            base_url,
            redacted_endpoint,
            client,
        })
    }

    fn api_url(&self, suffix: &str) -> String {
        if self.base_url.ends_with("/v1") {
            format!("{}{suffix}", self.base_url)
        } else {
            format!("{}/v1{suffix}", self.base_url)
        }
    }

    fn metadata_timeout(&self) -> Duration {
        Duration::from_secs(self.config.request_timeout_secs.clamp(1, 30))
    }

    fn apply_headers(&self, mut req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(key) = self
            .config
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
        {
            req = req.bearer_auth(key);
        }
        for (name, value) in &self.config.extra_headers {
            if !name.trim().is_empty() {
                req = req.header(name, value);
            }
        }
        req
    }

    fn map_reqwest_error(&self, err: reqwest::Error) -> OrnessError {
        if err.is_timeout() {
            OrnessError::Timeout {
                secs: self.config.request_timeout_secs,
                context: format!(
                    "{} request to {}",
                    self.config.kind.display_name(),
                    self.redacted_endpoint
                ),
            }
        } else {
            OrnessError::ProviderUnavailable {
                provider: self.config.kind.id().to_string(),
                endpoint: self.redacted_endpoint.clone(),
                message: redact_secrets(&err.to_string()),
            }
        }
    }

    async fn send_chat_with_retry(
        &self,
        payload: &OpenAiChatRequest,
        cancel: &CancellationToken,
    ) -> Result<reqwest::Response> {
        let endpoint = self.api_url("/chat/completions");
        let max_retries = self.config.max_retries;
        let provider_id = self.config.kind.id();

        for attempt in 0..=max_retries {
            if cancel.is_cancelled() {
                return Err(OrnessError::Cancelled);
            }

            let req_builder = self
                .apply_headers(self.client.post(&endpoint))
                .header(
                    reqwest::header::ACCEPT,
                    "text/event-stream, application/json",
                )
                .json(payload)
                .timeout(Duration::from_secs(self.config.request_timeout_secs.max(1)));

            let result = tokio::select! {
                _ = cancel.cancelled() => return Err(OrnessError::Cancelled),
                res = req_builder.send() => res,
            };

            match result {
                Ok(resp) => {
                    let status = resp.status();
                    if status.is_success() {
                        return Ok(resp);
                    }
                    let code = status.as_u16();
                    let raw_body = resp.text().await.unwrap_or_default();
                    let safe_msg = redact_secrets(&extract_openai_error_message(&raw_body));
                    let lower = safe_msg.to_ascii_lowercase();
                    let err = if code == 404
                        || lower.contains("model_not_found")
                        || (lower.contains("model") && lower.contains("not found"))
                    {
                        OrnessError::ModelNotFound {
                            provider: provider_id.to_string(),
                            model: payload.model.clone(),
                        }
                    } else {
                        OrnessError::ProviderHttp {
                            provider: provider_id.to_string(),
                            status: code,
                            body: safe_msg,
                        }
                    };
                    if err.is_retryable() && attempt < max_retries {
                        let delay_ms = 200_u64.saturating_mul(1_u64 << attempt.min(4));
                        warn!(
                            provider = provider_id,
                            attempt = attempt + 1,
                            status = code,
                            delay_ms,
                            "retrying transient OpenAI-compatible HTTP error"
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
                            provider = provider_id,
                            attempt = attempt + 1,
                            delay_ms,
                            "retrying transient OpenAI-compatible connection error"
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
            provider: provider_id.to_string(),
            endpoint: self.redacted_endpoint.clone(),
            message: "exhausted retry attempts".to_string(),
        })
    }
}

#[async_trait]
impl InferenceProvider for OpenAiCompatProvider {
    fn id(&self) -> &str {
        self.config.kind.id()
    }

    fn display_name(&self) -> &str {
        self.config.kind.display_name()
    }

    fn endpoint(&self) -> &str {
        &self.redacted_endpoint
    }

    async fn health_check(&self) -> ProviderHealth {
        let start = Instant::now();
        let req = self
            .apply_headers(self.client.get(self.api_url("/models")))
            .timeout(self.metadata_timeout());

        match req.send().await {
            Ok(resp) if resp.status().is_success() => {
                let server_hdr = resp
                    .headers()
                    .get(reqwest::header::SERVER)
                    .and_then(|v| v.to_str().ok())
                    .map(redact_secrets);
                let parsed = resp.json::<OpenAiModelsResponse>().await;
                let model_count = parsed.ok().map(|p| p.data.len());
                ProviderHealth {
                    provider_name: self.display_name().to_string(),
                    endpoint: self.redacted_endpoint.clone(),
                    reachable: true,
                    version: server_hdr.or_else(|| Some("openai-v1".to_string())),
                    latency_ms: Some(start.elapsed().as_millis() as u64),
                    model_count,
                    error: None,
                }
            }
            Ok(resp) => {
                let code = resp.status().as_u16();
                let body = resp.text().await.unwrap_or_default();
                let msg = redact_secrets(&extract_openai_error_message(&body));
                let err_text = if msg.is_empty() {
                    format!("HTTP {code} from /v1/models")
                } else {
                    format!("HTTP {code}: {msg}")
                };
                ProviderHealth {
                    provider_name: self.display_name().to_string(),
                    endpoint: self.redacted_endpoint.clone(),
                    reachable: false,
                    version: None,
                    latency_ms: Some(start.elapsed().as_millis() as u64),
                    model_count: None,
                    error: Some(err_text),
                }
            }
            Err(err) => ProviderHealth {
                provider_name: self.display_name().to_string(),
                endpoint: self.redacted_endpoint.clone(),
                reachable: false,
                version: None,
                latency_ms: Some(start.elapsed().as_millis() as u64),
                model_count: None,
                error: Some(redact_secrets(&err.to_string())),
            },
        }
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>> {
        let resp = self
            .apply_headers(self.client.get(self.api_url("/models")))
            .timeout(self.metadata_timeout())
            .send()
            .await
            .map_err(|e| self.map_reqwest_error(e))?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(OrnessError::ProviderHttp {
                provider: self.id().to_string(),
                status: status.as_u16(),
                body: redact_secrets(&extract_openai_error_message(&body)),
            });
        }

        let payload: OpenAiModelsResponse =
            resp.json()
                .await
                .map_err(|e| OrnessError::ProviderProtocol {
                    provider: self.id().to_string(),
                    message: format!("invalid /v1/models JSON: {e}"),
                })?;

        Ok(payload.data.into_iter().map(model_entry_to_info).collect())
    }

    async fn inspect_model(&self, model: &str) -> Result<ModelInfo> {
        let encoded_path = format!("/models/{model}");
        let direct = self
            .apply_headers(self.client.get(self.api_url(&encoded_path)))
            .timeout(self.metadata_timeout())
            .send()
            .await;

        if let Ok(resp) = direct {
            if resp.status().is_success() {
                if let Ok(entry) = resp.json::<OpenAiModelEntry>().await {
                    return Ok(model_entry_to_info(entry));
                }
            }
        }

        let models = self.list_models().await?;
        models
            .into_iter()
            .find(|m| m.name.eq_ignore_ascii_case(model))
            .ok_or_else(|| OrnessError::ModelNotFound {
                provider: self.id().to_string(),
                model: model.to_string(),
            })
    }

    async fn chat_stream(
        &self,
        request: ChatRequest,
        cancel: CancellationToken,
    ) -> Result<StreamEventStream> {
        request.params.validate()?;
        let payload = OpenAiChatRequest::from_core(&request, self.config.kind);
        let response = self.send_chat_with_retry(&payload, &cancel).await?;
        let idle_timeout = Duration::from_secs(self.config.request_timeout_secs.max(1));
        let model_name = request.model.clone();
        let provider_id = self.id().to_string();
        let is_json_response = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.to_ascii_lowercase().contains("application/json"));
        let (tx, rx) = mpsc::channel::<Result<StreamEvent>>(64);

        tokio::spawn(async move {
            let start = Instant::now();

            // Fallback when a server returns a non-streaming JSON body despite stream=true.
            if is_json_response {
                match response.text().await {
                    Ok(body) => {
                        let _ =
                            emit_non_streaming_json(&body, &provider_id, &model_name, start, &tx)
                                .await;
                    }
                    Err(e) => {
                        let _ = tx
                            .send(Err(OrnessError::ProviderUnavailable {
                                provider: provider_id,
                                endpoint: "/v1/chat/completions".to_string(),
                                message: redact_secrets(&e.to_string()),
                            }))
                            .await;
                    }
                }
                return;
            }

            let mut byte_stream = response.bytes_stream();
            let mut line_buf: Vec<u8> = Vec::new();
            let mut event_data_lines: Vec<String> = Vec::new();
            let mut state = SseStreamState::new(provider_id.clone(), model_name.clone(), start);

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
                                    context: format!("{provider_id} SSE chat stream idle timeout"),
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
                                provider: provider_id,
                                endpoint: "/v1/chat/completions".to_string(),
                                message: redact_secrets(&e.to_string()),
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
                    let line = match std::str::from_utf8(&raw_line) {
                        Ok(s) => s,
                        Err(e) => {
                            let _ = tx
                                .send(Err(OrnessError::ProviderProtocol {
                                    provider: provider_id,
                                    message: format!("invalid UTF-8 in SSE stream: {e}"),
                                }))
                                .await;
                            return;
                        }
                    };

                    if line.is_empty() {
                        if !event_data_lines.is_empty() {
                            let data = event_data_lines.join("\n");
                            event_data_lines.clear();
                            match state.process_event_data(&data, &tx).await {
                                Ok(true) => return,
                                Ok(false) => {}
                                Err(()) => return,
                            }
                        }
                        continue;
                    }

                    if line.starts_with(':') {
                        continue;
                    }
                    if let Some(rest) = line.strip_prefix("data:") {
                        let payload_line = rest.strip_prefix(' ').unwrap_or(rest);
                        event_data_lines.push(payload_line.to_string());
                    }
                }
            }

            // Flush any trailing unterminated SSE line or buffered event.
            if !line_buf.is_empty() {
                if line_buf.last() == Some(&b'\r') {
                    line_buf.pop();
                }
                if let Ok(line) = std::str::from_utf8(&line_buf) {
                    if let Some(rest) = line.strip_prefix("data:") {
                        let payload_line = rest.strip_prefix(' ').unwrap_or(rest);
                        event_data_lines.push(payload_line.to_string());
                    }
                }
            }
            if !event_data_lines.is_empty() {
                let data = event_data_lines.join("\n");
                if let Ok(true) = state.process_event_data(&data, &tx).await {
                    return;
                }
            }

            if !state.finished {
                let _ = state.finish_and_emit(&tx).await;
            }
        });

        let stream = stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        Ok(Box::pin(stream))
    }
}

#[derive(Debug, Default)]
struct PartialToolCall {
    id: Option<String>,
    name: String,
    arguments_raw: String,
}

struct SseStreamState {
    provider_id: String,
    model: String,
    start: Instant,
    splitter: ThinkingStreamSplitter,
    partial_tools: BTreeMap<usize, PartialToolCall>,
    usage: TokenUsage,
    finish_reason: Option<FinishReason>,
    saw_any_frame: bool,
    finished: bool,
}

impl SseStreamState {
    fn new(provider_id: String, model: String, start: Instant) -> Self {
        Self {
            provider_id,
            model,
            start,
            splitter: ThinkingStreamSplitter::new(),
            partial_tools: BTreeMap::new(),
            usage: TokenUsage::default(),
            finish_reason: None,
            saw_any_frame: false,
            finished: false,
        }
    }

    async fn process_event_data(
        &mut self,
        data: &str,
        tx: &mpsc::Sender<Result<StreamEvent>>,
    ) -> std::result::Result<bool, ()> {
        let trimmed = data.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        if trimmed == "[DONE]" {
            self.finish_and_emit(tx).await?;
            return Ok(true);
        }

        let chunk: OpenAiChatChunk = match serde_json::from_str(trimmed) {
            Ok(c) => c,
            Err(e) => {
                let _ = tx
                    .send(Err(OrnessError::ProviderProtocol {
                        provider: self.provider_id.clone(),
                        message: format!("invalid SSE JSON frame: {e}"),
                    }))
                    .await;
                return Err(());
            }
        };

        if let Some(err_val) = chunk.error {
            let msg = redact_secrets(&extract_error_value(&err_val));
            let lower = msg.to_ascii_lowercase();
            let err = if lower.contains("model") && lower.contains("not found") {
                OrnessError::ModelNotFound {
                    provider: self.provider_id.clone(),
                    model: self.model.clone(),
                }
            } else {
                OrnessError::ProviderProtocol {
                    provider: self.provider_id.clone(),
                    message: msg,
                }
            };
            let _ = tx.send(Err(err)).await;
            return Err(());
        }

        self.saw_any_frame = true;
        if let Some(model) = chunk.model {
            if !model.is_empty() {
                self.model = model;
            }
        }
        if let Some(usage) = chunk.usage {
            self.usage = TokenUsage {
                prompt_tokens: usage.prompt_tokens,
                completion_tokens: usage.completion_tokens,
            };
        }

        for choice in chunk.choices {
            if let Some(delta) = choice.delta {
                let reasoning = delta.reasoning_content.or(delta.reasoning);
                if let Some(think) = reasoning {
                    if !think.is_empty()
                        && tx
                            .send(Ok(StreamEvent::ThinkingDelta(think)))
                            .await
                            .is_err()
                    {
                        return Err(());
                    }
                }
                if let Some(content) = delta.content {
                    if !content.is_empty() {
                        for part in self.splitter.push(&content) {
                            let ev = match part {
                                StreamDelta::Thinking(t) => StreamEvent::ThinkingDelta(t),
                                StreamDelta::Content(c) => StreamEvent::ContentDelta(c),
                            };
                            if tx.send(Ok(ev)).await.is_err() {
                                return Err(());
                            }
                        }
                    }
                }
                if let Some(tc_deltas) = delta.tool_calls {
                    for tc in tc_deltas {
                        let idx = tc.index.unwrap_or(self.partial_tools.len());
                        let entry = self.partial_tools.entry(idx).or_default();
                        if let Some(id) = tc.id {
                            if !id.is_empty() {
                                entry.id = Some(id);
                            }
                        }
                        if let Some(func) = tc.function {
                            if let Some(name) = func.name {
                                entry.name.push_str(&name);
                            }
                            if let Some(args) = func.arguments {
                                entry.arguments_raw.push_str(&args);
                            }
                        }
                    }
                }
            }
            if let Some(reason) = choice.finish_reason {
                self.finish_reason = Some(parse_finish_reason(&reason));
            }
        }

        Ok(false)
    }

    async fn finish_and_emit(
        &mut self,
        tx: &mpsc::Sender<Result<StreamEvent>>,
    ) -> std::result::Result<(), ()> {
        if self.finished {
            return Ok(());
        }
        self.finished = true;

        for part in self.splitter.finish() {
            let ev = match part {
                StreamDelta::Thinking(t) => StreamEvent::ThinkingDelta(t),
                StreamDelta::Content(c) => StreamEvent::ContentDelta(c),
            };
            if tx.send(Ok(ev)).await.is_err() {
                return Err(());
            }
        }

        if !self.partial_tools.is_empty() {
            let calls: Vec<ToolCall> = std::mem::take(&mut self.partial_tools)
                .into_values()
                .filter(|c| !c.name.trim().is_empty())
                .map(|c| {
                    let args = if c.arguments_raw.trim().is_empty() {
                        Value::Object(serde_json::Map::new())
                    } else {
                        serde_json::from_str::<Value>(&c.arguments_raw)
                            .unwrap_or(Value::String(c.arguments_raw))
                    };
                    ToolCall {
                        id: c.id,
                        name: c.name,
                        arguments: args,
                    }
                })
                .collect();
            if !calls.is_empty() && tx.send(Ok(StreamEvent::ToolCalls(calls))).await.is_err() {
                return Err(());
            }
        }

        if !self.saw_any_frame {
            let _ = tx
                .send(Err(OrnessError::ProviderProtocol {
                    provider: self.provider_id.clone(),
                    message: "SSE stream ended without receiving any completion frames".to_string(),
                }))
                .await;
            return Err(());
        }

        let finish_reason = self.finish_reason.clone().unwrap_or(FinishReason::Stop);
        let elapsed_ms = self.start.elapsed().as_millis() as u64;
        let meta = CompletionMeta {
            model: self.model.clone(),
            finish_reason,
            usage: self.usage,
            timing: InferenceTiming {
                total_duration_ms: elapsed_ms,
                load_duration_ms: None,
                prompt_eval_duration_ms: None,
                eval_duration_ms: Some(elapsed_ms),
            },
        };
        debug!(
            provider = %self.provider_id,
            model = %meta.model,
            reason = %meta.finish_reason,
            "openai-compatible stream finished"
        );
        let _ = tx.send(Ok(StreamEvent::Done(meta))).await;
        Ok(())
    }
}

async fn emit_non_streaming_json(
    body: &str,
    provider_id: &str,
    fallback_model: &str,
    start: Instant,
    tx: &mpsc::Sender<Result<StreamEvent>>,
) -> std::result::Result<(), ()> {
    let resp: OpenAiNonStreamingResponse = match serde_json::from_str(body) {
        Ok(r) => r,
        Err(e) => {
            let _ = tx
                .send(Err(OrnessError::ProviderProtocol {
                    provider: provider_id.to_string(),
                    message: format!("invalid chat completion JSON: {e}"),
                }))
                .await;
            return Err(());
        }
    };

    let mut splitter = ThinkingStreamSplitter::new();
    let mut finish_reason = FinishReason::Stop;

    if let Some(choice) = resp.choices.into_iter().next() {
        if let Some(reason) = choice.finish_reason {
            finish_reason = parse_finish_reason(&reason);
        }
        if let Some(msg) = choice.message {
            if let Some(think) = msg.reasoning_content.or(msg.reasoning) {
                if !think.is_empty()
                    && tx
                        .send(Ok(StreamEvent::ThinkingDelta(think)))
                        .await
                        .is_err()
                {
                    return Err(());
                }
            }
            if let Some(content) = msg.content {
                if !content.is_empty() {
                    for part in splitter.push(&content) {
                        let ev = match part {
                            StreamDelta::Thinking(t) => StreamEvent::ThinkingDelta(t),
                            StreamDelta::Content(c) => StreamEvent::ContentDelta(c),
                        };
                        if tx.send(Ok(ev)).await.is_err() {
                            return Err(());
                        }
                    }
                }
            }
            for part in splitter.finish() {
                let ev = match part {
                    StreamDelta::Thinking(t) => StreamEvent::ThinkingDelta(t),
                    StreamDelta::Content(c) => StreamEvent::ContentDelta(c),
                };
                if tx.send(Ok(ev)).await.is_err() {
                    return Err(());
                }
            }
            if let Some(calls) = msg.tool_calls {
                let normalized: Vec<ToolCall> = calls
                    .into_iter()
                    .map(|c| {
                        let args = match c.function.arguments {
                            Value::String(s) => {
                                serde_json::from_str::<Value>(&s).unwrap_or(Value::String(s))
                            }
                            other => other,
                        };
                        ToolCall {
                            id: c.id,
                            name: c.function.name,
                            arguments: args,
                        }
                    })
                    .collect();
                if !normalized.is_empty()
                    && tx
                        .send(Ok(StreamEvent::ToolCalls(normalized)))
                        .await
                        .is_err()
                {
                    return Err(());
                }
            }
        }
    }

    let elapsed_ms = start.elapsed().as_millis() as u64;
    let usage = resp
        .usage
        .map(|u| TokenUsage {
            prompt_tokens: u.prompt_tokens,
            completion_tokens: u.completion_tokens,
        })
        .unwrap_or_default();

    let meta = CompletionMeta {
        model: resp.model.unwrap_or_else(|| fallback_model.to_string()),
        finish_reason,
        usage,
        timing: InferenceTiming {
            total_duration_ms: elapsed_ms,
            load_duration_ms: None,
            prompt_eval_duration_ms: None,
            eval_duration_ms: Some(elapsed_ms),
        },
    };
    let _ = tx.send(Ok(StreamEvent::Done(meta))).await;
    Ok(())
}

fn parse_finish_reason(raw: &str) -> FinishReason {
    match raw {
        "stop" => FinishReason::Stop,
        "length" => FinishReason::Length,
        "tool_calls" | "function_call" => FinishReason::ToolCalls,
        other => FinishReason::Unknown(other.to_string()),
    }
}

fn extract_openai_error_message(body: &str) -> String {
    if let Ok(val) = serde_json::from_str::<Value>(body) {
        if let Some(err) = val.get("error") {
            return extract_error_value(err);
        }
    }
    body.trim().to_string()
}

fn extract_error_value(val: &Value) -> String {
    if let Some(s) = val.as_str() {
        return s.to_string();
    }
    if let Some(msg) = val.get("message").and_then(Value::as_str) {
        return msg.to_string();
    }
    val.to_string()
}

fn model_entry_to_info(entry: OpenAiModelEntry) -> ModelInfo {
    let context_length = entry
        .max_model_len
        .or(entry.context_length)
        .or_else(|| entry.meta.as_ref().and_then(|m| m.n_ctx_train));
    let size_bytes = entry.meta.as_ref().and_then(|m| m.size);
    ModelInfo {
        name: entry.id,
        family: entry.owned_by,
        parameter_size: None,
        quantization_level: None,
        size_bytes,
        context_length,
        modified_at: None,
        digest: None,
        capabilities: Vec::new(),
    }
}

#[derive(Debug, Deserialize)]
struct OpenAiModelsResponse {
    #[serde(default)]
    data: Vec<OpenAiModelEntry>,
}

#[derive(Debug, Deserialize)]
struct OpenAiModelEntry {
    id: String,
    owned_by: Option<String>,
    max_model_len: Option<u32>,
    context_length: Option<u32>,
    meta: Option<OpenAiModelMeta>,
}

#[derive(Debug, Deserialize)]
struct OpenAiModelMeta {
    n_ctx_train: Option<u32>,
    size: Option<u64>,
}

#[derive(Debug, Serialize)]
struct OpenAiChatRequest {
    model: String,
    messages: Vec<OpenAiMessageOut>,
    stream: bool,
    stream_options: OpenAiStreamOptions,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    stop: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_k: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    min_p: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repeat_penalty: Option<f32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<OpenAiToolOut>,
    #[serde(skip_serializing_if = "Option::is_none")]
    response_format: Option<Value>,
}

#[derive(Debug, Serialize)]
struct OpenAiStreamOptions {
    include_usage: bool,
}

impl OpenAiChatRequest {
    fn from_core(request: &ChatRequest, kind: OpenAiCompatKind) -> Self {
        let messages = request
            .messages
            .iter()
            .map(OpenAiMessageOut::from_core)
            .collect();
        let tools = request.tools.iter().map(OpenAiToolOut::from_core).collect();
        let response_format = request.format.as_ref().map(|f| match f {
            OutputFormat::Json => json!({ "type": "json_object" }),
            OutputFormat::JsonSchema(schema) => json!({
                "type": "json_schema",
                "json_schema": {
                    "name": "orness_response",
                    "schema": schema,
                }
            }),
        });
        let extended = kind.supports_extended_sampling();

        Self {
            model: request.model.clone(),
            messages,
            stream: true,
            stream_options: OpenAiStreamOptions {
                include_usage: true,
            },
            temperature: request.params.temperature,
            top_p: request.params.top_p,
            max_tokens: request.params.max_tokens,
            stop: request.params.stop.clone(),
            seed: request.params.seed,
            top_k: extended.then_some(request.params.top_k).flatten(),
            min_p: extended.then_some(request.params.min_p).flatten(),
            repeat_penalty: extended.then_some(request.params.repeat_penalty).flatten(),
            tools,
            response_format,
        }
    }
}

#[derive(Debug, Serialize)]
struct OpenAiMessageOut {
    role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tool_calls: Vec<OpenAiToolCallOut>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

impl OpenAiMessageOut {
    fn from_core(msg: &ChatMessage) -> Self {
        let role = match msg.role {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        };
        let tool_calls: Vec<OpenAiToolCallOut> = msg
            .tool_calls
            .iter()
            .enumerate()
            .map(|(i, c)| OpenAiToolCallOut {
                id: c.id.clone().unwrap_or_else(|| format!("call_{i}")),
                kind: "function",
                function: OpenAiFunctionCallOut {
                    name: c.name.clone(),
                    arguments: match &c.arguments {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    },
                },
            })
            .collect();
        let content = if msg.content.is_empty() && !tool_calls.is_empty() {
            None
        } else {
            Some(msg.content.clone())
        };
        Self {
            role: role.to_string(),
            content,
            tool_calls,
            tool_call_id: msg.tool_call_id.clone(),
            name: msg.name.clone(),
        }
    }
}

#[derive(Debug, Serialize)]
struct OpenAiToolCallOut {
    id: String,
    #[serde(rename = "type")]
    kind: &'static str,
    function: OpenAiFunctionCallOut,
}

#[derive(Debug, Serialize)]
struct OpenAiFunctionCallOut {
    name: String,
    arguments: String,
}

#[derive(Debug, Serialize)]
struct OpenAiToolOut {
    #[serde(rename = "type")]
    kind: &'static str,
    function: OpenAiToolFunctionOut,
}

#[derive(Debug, Serialize)]
struct OpenAiToolFunctionOut {
    name: String,
    description: String,
    parameters: Value,
}

impl OpenAiToolOut {
    fn from_core(def: &ToolDefinition) -> Self {
        Self {
            kind: "function",
            function: OpenAiToolFunctionOut {
                name: def.name.clone(),
                description: def.description.clone(),
                parameters: def.parameters.clone(),
            },
        }
    }
}

#[derive(Debug, Deserialize)]
struct OpenAiChatChunk {
    model: Option<String>,
    #[serde(default)]
    choices: Vec<OpenAiStreamChoice>,
    usage: Option<OpenAiUsage>,
    error: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct OpenAiStreamChoice {
    delta: Option<OpenAiDelta>,
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OpenAiDelta {
    content: Option<String>,
    reasoning_content: Option<String>,
    reasoning: Option<String>,
    tool_calls: Option<Vec<OpenAiToolCallDelta>>,
}

#[derive(Debug, Deserialize)]
struct OpenAiToolCallDelta {
    index: Option<usize>,
    id: Option<String>,
    function: Option<OpenAiFunctionDelta>,
}

#[derive(Debug, Deserialize)]
struct OpenAiFunctionDelta {
    name: Option<String>,
    arguments: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OpenAiUsage {
    prompt_tokens: Option<u32>,
    completion_tokens: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct OpenAiNonStreamingResponse {
    model: Option<String>,
    #[serde(default)]
    choices: Vec<OpenAiNonStreamingChoice>,
    usage: Option<OpenAiUsage>,
}

#[derive(Debug, Deserialize)]
struct OpenAiNonStreamingChoice {
    message: Option<OpenAiNonStreamingMessage>,
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OpenAiNonStreamingMessage {
    content: Option<String>,
    reasoning_content: Option<String>,
    reasoning: Option<String>,
    tool_calls: Option<Vec<OpenAiNonStreamingToolCall>>,
}

#[derive(Debug, Deserialize)]
struct OpenAiNonStreamingToolCall {
    id: Option<String>,
    function: OpenAiNonStreamingFunction,
}

#[derive(Debug, Deserialize)]
struct OpenAiNonStreamingFunction {
    name: String,
    arguments: Value,
}
