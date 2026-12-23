use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{OrnessError, Result};

/// Permission mode controlling what actions ORNESS may perform autonomously.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionMode {
    ReadOnly,
    #[default]
    Review,
    WorkspaceAuto,
}

impl fmt::Display for PermissionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReadOnly => f.write_str("read-only"),
            Self::Review => f.write_str("review"),
            Self::WorkspaceAuto => f.write_str("workspace-auto"),
        }
    }
}

impl FromStr for PermissionMode {
    type Err = OrnessError;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "read-only" | "readonly" | "read_only" => Ok(Self::ReadOnly),
            "review" => Ok(Self::Review),
            "workspace-auto" | "workspace_auto" | "auto" => Ok(Self::WorkspaceAuto),
            other => Err(OrnessError::InvalidArgument(format!(
                "unknown permission mode '{other}' (expected read-only, review, or workspace-auto)"
            ))),
        }
    }
}

/// Access class of a tool or operation enforced by permission policies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolAccess {
    ReadOnly,
    Write,
    Execute,
    GitWrite,
}

impl ToolAccess {
    /// Returns `true` when this access class can mutate workspace files, run commands, or alter Git state.
    pub fn is_mutating(&self) -> bool {
        !matches!(self, Self::ReadOnly)
    }
}

impl fmt::Display for ToolAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReadOnly => f.write_str("read_only"),
            Self::Write => f.write_str("write"),
            Self::Execute => f.write_str("execute"),
            Self::GitWrite => f.write_str("git_write"),
        }
    }
}

/// Conversation message role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::System => f.write_str("system"),
            Self::User => f.write_str("user"),
            Self::Assistant => f.write_str("assistant"),
            Self::Tool => f.write_str("tool"),
        }
    }
}

/// Definition of a tool passed to inference providers that support native function calling.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

/// Structured tool invocation emitted by a model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    pub arguments: Value,
}

/// Single chat message exchanged with an inference provider.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: Role,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: Role::System,
            content: content.into(),
            thinking: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            name: None,
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
            thinking: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            name: None,
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
            thinking: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            name: None,
        }
    }

    pub fn tool(name: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: Role::Tool,
            content: content.into(),
            thinking: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            name: Some(name.into()),
        }
    }

    /// Conservative token estimate including role framing overhead.
    pub fn estimated_tokens(&self) -> u32 {
        let mut tokens = estimate_tokens(&self.content).saturating_add(4);
        if let Some(thinking) = &self.thinking {
            tokens = tokens.saturating_add(estimate_tokens(thinking));
        }
        for call in &self.tool_calls {
            let serialized = call.arguments.to_string();
            tokens = tokens
                .saturating_add(estimate_tokens(&call.name))
                .saturating_add(estimate_tokens(&serialized))
                .saturating_add(4);
        }
        tokens
    }
}

/// Optional structured output constraint supported by backends like Ollama.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputFormat {
    Json,
    JsonSchema(Value),
}

/// Sampling and context parameters sent to an inference backend.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct GenerationParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_k: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_p: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat_penalty: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub num_ctx: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stop: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
}

impl GenerationParams {
    /// Returns a new parameter set where set fields in `overrides` take precedence.
    pub fn merge_overrides(&self, overrides: &GenerationParams) -> GenerationParams {
        GenerationParams {
            temperature: overrides.temperature.or(self.temperature),
            top_p: overrides.top_p.or(self.top_p),
            top_k: overrides.top_k.or(self.top_k),
            min_p: overrides.min_p.or(self.min_p),
            repeat_penalty: overrides.repeat_penalty.or(self.repeat_penalty),
            max_tokens: overrides.max_tokens.or(self.max_tokens),
            num_ctx: overrides.num_ctx.or(self.num_ctx),
            stop: if overrides.stop.is_empty() {
                self.stop.clone()
            } else {
                overrides.stop.clone()
            },
            seed: overrides.seed.or(self.seed),
        }
    }

    /// Validates parameter ranges before sending a request.
    pub fn validate(&self) -> Result<()> {
        if let Some(t) = self.temperature {
            if !(0.0..=2.0).contains(&t) || !t.is_finite() {
                return Err(OrnessError::InvalidArgument(format!(
                    "temperature must be between 0.0 and 2.0, got {t}"
                )));
            }
        }
        if let Some(top_p) = self.top_p {
            if !(0.0..=1.0).contains(&top_p) || !top_p.is_finite() {
                return Err(OrnessError::InvalidArgument(format!(
                    "top_p must be between 0.0 and 1.0, got {top_p}"
                )));
            }
        }
        if let Some(min_p) = self.min_p {
            if !(0.0..=1.0).contains(&min_p) || !min_p.is_finite() {
                return Err(OrnessError::InvalidArgument(format!(
                    "min_p must be between 0.0 and 1.0, got {min_p}"
                )));
            }
        }
        if let Some(rp) = self.repeat_penalty {
            if rp < 0.0 || !rp.is_finite() {
                return Err(OrnessError::InvalidArgument(format!(
                    "repeat_penalty must be non-negative, got {rp}"
                )));
            }
        }
        if let Some(max_tokens) = self.max_tokens {
            if max_tokens == 0 {
                return Err(OrnessError::InvalidArgument(
                    "max_tokens must be greater than 0".to_string(),
                ));
            }
        }
        if let Some(num_ctx) = self.num_ctx {
            if num_ctx < 512 {
                return Err(OrnessError::InvalidArgument(format!(
                    "num_ctx must be at least 512 tokens, got {num_ctx}"
                )));
            }
        }
        Ok(())
    }
}

/// Request sent to an [`crate::provider::InferenceProvider`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ToolDefinition>,
    #[serde(default)]
    pub params: GenerationParams,
    #[serde(default)]
    pub stream: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub think: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<OutputFormat>,
}

/// Reason generation terminated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    Stop,
    Length,
    ToolCalls,
    Cancelled,
    Unknown(String),
}

impl fmt::Display for FinishReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stop => f.write_str("stop"),
            Self::Length => f.write_str("length"),
            Self::ToolCalls => f.write_str("tool_calls"),
            Self::Cancelled => f.write_str("cancelled"),
            Self::Unknown(reason) => f.write_str(reason),
        }
    }
}

/// Token counts reported by the inference backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TokenUsage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_tokens: Option<u32>,
}

impl TokenUsage {
    pub fn total_tokens(&self) -> Option<u32> {
        match (self.prompt_tokens, self.completion_tokens) {
            (Some(p), Some(c)) => Some(p.saturating_add(c)),
            (Some(p), None) => Some(p),
            (None, Some(c)) => Some(c),
            (None, None) => None,
        }
    }
}

/// Timing breakdown reported by the inference backend (milliseconds).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct InferenceTiming {
    pub total_duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_eval_duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eval_duration_ms: Option<u64>,
}

impl InferenceTiming {
    /// Computes output generation throughput in tokens per second when timing is available.
    pub fn tokens_per_second(&self, completion_tokens: Option<u32>) -> Option<f64> {
        let tokens = completion_tokens?;
        let duration_ms = self.eval_duration_ms.filter(|ms| *ms > 0)?;
        Some(f64::from(tokens) / (duration_ms as f64 / 1000.0))
    }
}

/// Final metadata emitted at the end of a completion stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletionMeta {
    pub model: String,
    pub finish_reason: FinishReason,
    pub usage: TokenUsage,
    pub timing: InferenceTiming,
}

/// Streaming event emitted by an inference provider.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum StreamEvent {
    ThinkingDelta(String),
    ContentDelta(String),
    ToolCalls(Vec<ToolCall>),
    Done(CompletionMeta),
}

/// Complete non-streaming (or collected streaming) chat response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatResponse {
    pub message: ChatMessage,
    pub meta: CompletionMeta,
}

/// Metadata describing a model available from a provider.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ModelInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameter_size: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantization_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
}

/// Metadata describing a model currently loaded in provider memory.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RunningModelInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_vram_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

/// Health snapshot for an inference provider endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderHealth {
    pub provider_name: String,
    pub endpoint: String,
    pub reachable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Configurable token allocation across prompt components.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextBudget {
    pub context_window: u32,
    pub system_tokens: u32,
    pub user_tokens: u32,
    pub repo_tokens: u32,
    pub tool_definitions_tokens: u32,
    pub tool_results_tokens: u32,
    pub history_tokens: u32,
    pub response_reserve_tokens: u32,
}

impl Default for ContextBudget {
    /// Default 4,096-token budget tuned for NIM-2 Coder 7B and constrained local hardware.
    fn default() -> Self {
        Self {
            context_window: 4096,
            system_tokens: 384,
            user_tokens: 512,
            repo_tokens: 768,
            tool_definitions_tokens: 512,
            tool_results_tokens: 512,
            history_tokens: 512,
            response_reserve_tokens: 896,
        }
    }
}

impl ContextBudget {
    /// Sum of all component budgets.
    pub fn allocated_tokens(&self) -> u32 {
        self.system_tokens
            .saturating_add(self.user_tokens)
            .saturating_add(self.repo_tokens)
            .saturating_add(self.tool_definitions_tokens)
            .saturating_add(self.tool_results_tokens)
            .saturating_add(self.history_tokens)
            .saturating_add(self.response_reserve_tokens)
    }

    /// Tokens available for all input messages after reserving generation capacity.
    pub fn input_budget(&self) -> u32 {
        self.context_window
            .saturating_sub(self.response_reserve_tokens)
    }

    /// Validates that the total allocation fits within `context_window`.
    pub fn validate(&self) -> Result<()> {
        if self.context_window < 512 {
            return Err(OrnessError::Config(format!(
                "context_window must be at least 512 tokens, got {}",
                self.context_window
            )));
        }
        let allocated = self.allocated_tokens();
        if allocated > self.context_window {
            return Err(OrnessError::Config(format!(
                "context budget allocations ({allocated}) exceed context_window ({})",
                self.context_window
            )));
        }
        if self.response_reserve_tokens == 0 {
            return Err(OrnessError::Config(
                "response_reserve_tokens must be greater than 0".to_string(),
            ));
        }
        Ok(())
    }

    /// Proportionally scales this budget to a new context window size.
    pub fn scaled_to(&self, new_window: u32) -> Self {
        if new_window == self.context_window || self.context_window == 0 {
            return *self;
        }
        let ratio = f64::from(new_window) / f64::from(self.context_window);
        let scale = |v: u32| (f64::from(v) * ratio).floor() as u32;
        Self {
            context_window: new_window,
            system_tokens: scale(self.system_tokens),
            user_tokens: scale(self.user_tokens),
            repo_tokens: scale(self.repo_tokens),
            tool_definitions_tokens: scale(self.tool_definitions_tokens),
            tool_results_tokens: scale(self.tool_results_tokens),
            history_tokens: scale(self.history_tokens),
            response_reserve_tokens: scale(self.response_reserve_tokens).max(1),
        }
    }

    /// Percentage of the context window currently utilized.
    pub fn utilization_pct(&self, used_tokens: u32) -> f32 {
        if self.context_window == 0 {
            return 0.0;
        }
        (used_tokens as f32 / self.context_window as f32) * 100.0
    }
}

/// Conservative local token estimator (chars / 4 + 1 for non-empty text).
///
/// Exact tokenizer integration can be layered in later phases without changing callers.
pub fn estimate_tokens(text: &str) -> u32 {
    if text.is_empty() {
        return 0;
    }
    let chars = text.chars().count();
    ((chars / 4).saturating_add(1)) as u32
}

/// Truncates `text` safely at a UTF-8 character boundary so the returned string fits within
/// `max_bytes` (including a compact truncation notice when truncated).
///
/// Uses an explicit `is_char_boundary` loop for Rust 1.85 compatibility.
pub fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_string(), false);
    }

    let notice = "\n... [output truncated]";
    let content_budget = max_bytes.saturating_sub(notice.len());
    let mut end = content_budget.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }

    let mut out = String::with_capacity(end.saturating_add(notice.len()));
    out.push_str(&text[..end]);
    if out.len().saturating_add(notice.len()) <= max_bytes {
        out.push_str(notice);
    } else if out.is_empty() && max_bytes > 0 {
        let mut fallback = max_bytes.min(text.len());
        while fallback > 0 && !text.is_char_boundary(fallback) {
            fallback -= 1;
        }
        out.push_str(&text[..fallback]);
    }
    (out, true)
}

/// Truncates a single line to at most `max_chars` Unicode scalar values, appending `"..."` if cut.
pub fn truncate_line_chars(line: &str, max_chars: usize) -> String {
    let mut chars = line.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}...")
    } else {
        prefix
    }
}
