pub mod engine;
pub mod guards;
pub mod modes;
pub mod parser;
pub mod prompt;
pub mod repair;
pub mod state;

pub use engine::{AgentEngine, AgentRunConfig};
pub use guards::{
    LoopGuard, RepeatCheck, canonical_action_signature, canonical_json, trim_messages_to_budget,
    trim_messages_with_goal,
};
pub use modes::{
    AgentMode, PlanStep, ReviewFinding, ReviewScope, ReviewSeverity, StructuredPlan,
    StructuredReview, collect_review_context, parse_structured_plan, parse_structured_review,
};
pub use parser::{
    ParsedToolCall, ParsedTurn, parse_model_response, parse_model_response_with_tools,
};
pub use prompt::{
    build_agent_system_prompt, build_agent_system_prompt_for_mode, build_plan_system_prompt,
    build_review_system_prompt, format_tool_observation, format_workspace_context_block,
    malformed_call_repair_prompt, repeated_action_repair_prompt, sanitize_untrusted_tool_content,
};
pub use repair::{
    RepairAttemptRecord, RepairConfig, RepairEvent, RepairResult, RepairStatus,
    extract_failure_diagnostics,
};
pub use state::{
    AgentEvent, AgentResult, AgentRunSummary, AgentState, AgentStopReason, RecoveryKind,
    ToolCallOrigin, ToolCallRecord,
};
