use std::fmt;

use orness_core::{TokenUsage, ToolCall};
use orness_security::{ApprovalDecision, ApprovalRequest};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Explicit lifecycle states traversed during a bounded agent run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    Understanding,
    Planning,
    SelectingTool,
    ValidatingArguments,
    AwaitingApproval,
    ExecutingTool,
    ObservingResult,
    Recovering,
    Finalizing,
    Completed,
    Failed,
    Cancelled,
}

impl fmt::Display for AgentState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Understanding => f.write_str("understanding"),
            Self::Planning => f.write_str("planning"),
            Self::SelectingTool => f.write_str("selecting_tool"),
            Self::ValidatingArguments => f.write_str("validating_arguments"),
            Self::AwaitingApproval => f.write_str("awaiting_approval"),
            Self::ExecutingTool => f.write_str("executing_tool"),
            Self::ObservingResult => f.write_str("observing_result"),
            Self::Recovering => f.write_str("recovering"),
            Self::Finalizing => f.write_str("finalizing"),
            Self::Completed => f.write_str("completed"),
            Self::Failed => f.write_str("failed"),
            Self::Cancelled => f.write_str("cancelled"),
        }
    }
}

/// Terminal stop reason for an agent run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStopReason {
    Completed,
    MaxIterationsReached,
    TokenBudgetExceeded,
    TimeoutExceeded,
    LoopDetected,
    MalformedRecoveryExhausted,
    Cancelled,
}

impl fmt::Display for AgentStopReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Completed => f.write_str("completed"),
            Self::MaxIterationsReached => f.write_str("max_iterations_reached"),
            Self::TokenBudgetExceeded => f.write_str("token_budget_exceeded"),
            Self::TimeoutExceeded => f.write_str("timeout_exceeded"),
            Self::LoopDetected => f.write_str("loop_detected"),
            Self::MalformedRecoveryExhausted => f.write_str("malformed_recovery_exhausted"),
            Self::Cancelled => f.write_str("cancelled"),
        }
    }
}

/// Origin protocol of a parsed tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallOrigin {
    Native,
    TextStructured,
}

/// Category of bounded recovery triggered during an agent loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryKind {
    MalformedToolCall,
    UnknownTool,
    InvalidArguments,
    RepeatedAction,
    PermissionDenied,
    ApprovalDenied,
    TransientProviderError,
}

impl fmt::Display for RecoveryKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MalformedToolCall => f.write_str("malformed_tool_call"),
            Self::UnknownTool => f.write_str("unknown_tool"),
            Self::InvalidArguments => f.write_str("invalid_arguments"),
            Self::RepeatedAction => f.write_str("repeated_action"),
            Self::PermissionDenied => f.write_str("permission_denied"),
            Self::ApprovalDenied => f.write_str("approval_denied"),
            Self::TransientProviderError => f.write_str("transient_provider_error"),
        }
    }
}

/// Audit record of a single tool invocation attempted during an agent run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallRecord {
    pub iteration: u32,
    pub tool_name: String,
    pub arguments: Value,
    pub origin: ToolCallOrigin,
    pub ok: bool,
    pub summary: String,
    pub truncated: bool,
    pub duration_ms: u64,
}

/// Final telemetry summary emitted at completion of an agent run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRunSummary {
    pub stop_reason: AgentStopReason,
    pub iterations: u32,
    pub tool_calls_count: usize,
    pub total_prompt_tokens: u64,
    pub total_completion_tokens: u64,
    pub total_duration_ms: u64,
}

/// Structured event stream emitted by [`crate::AgentEngine`] for observable CLI/UI rendering.
#[derive(Debug, Clone, PartialEq)]
pub enum AgentEvent {
    StateChanged {
        iteration: u32,
        from: AgentState,
        to: AgentState,
    },
    IterationStarted {
        iteration: u32,
        max_iterations: u32,
        estimated_prompt_tokens: u32,
        context_window: u32,
    },
    ThinkingDelta {
        iteration: u32,
        text: String,
    },
    AssistantDelta {
        iteration: u32,
        text: String,
    },
    ToolCallRequested {
        iteration: u32,
        call: ToolCall,
        origin: ToolCallOrigin,
    },
    ApprovalRequested {
        iteration: u32,
        request: ApprovalRequest,
    },
    ApprovalDecided {
        iteration: u32,
        request_id: String,
        tool_name: String,
        decision: ApprovalDecision,
    },
    DiffPreview {
        iteration: u32,
        tool_name: String,
        path: String,
        unified_diff: String,
        additions: usize,
        deletions: usize,
    },
    CommandExecuted {
        iteration: u32,
        command: String,
        cwd: String,
        exit_code: Option<i32>,
        duration_ms: u64,
        truncated: bool,
    },
    ToolCallCompleted {
        iteration: u32,
        tool_name: String,
        summary: String,
        truncated: bool,
        duration_ms: u64,
        ok: bool,
    },
    RecoveryTriggered {
        iteration: u32,
        kind: RecoveryKind,
        message: String,
    },
    ContextInjected {
        indexed_files: usize,
        total_symbols: usize,
        selected_files: usize,
        repo_tokens: u32,
        instructions_tokens: u32,
        memory_tokens: u32,
    },
    ContextCompacted {
        iteration: u32,
        compacted_messages: usize,
        tokens_before: u32,
        tokens_after: u32,
    },
    ContextTrimmed {
        iteration: u32,
        dropped_messages: usize,
    },
    StepCompleted {
        iteration: u32,
        usage: TokenUsage,
        duration_ms: u64,
    },
    Finished {
        summary: AgentRunSummary,
    },
}

/// Final result returned by a completed agent execution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentResult {
    pub final_answer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    pub stop_reason: AgentStopReason,
    pub iterations: u32,
    pub tool_calls: Vec<ToolCallRecord>,
    pub total_prompt_tokens: u64,
    pub total_completion_tokens: u64,
    pub total_duration_ms: u64,
    pub state_history: Vec<AgentState>,
}
