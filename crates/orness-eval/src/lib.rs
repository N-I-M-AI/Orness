#![forbid(unsafe_code)]

//! Reproducible isolated multi-language evaluation and benchmark harness for ORNESS (Phase 7).
//!
//! Evaluates **Raw Model** (direct single-shot prompt) vs **ORNESS-Wrapped** (bounded agent loop
//! with workspace tools, Tree-sitter context injection, compaction, and optional test-driven
//! repair) under identical 4,096-token `ContextBudget` constraints across Python, Java,
//! JavaScript, TypeScript, and Rust.

pub mod language;
pub mod raw;
pub mod report;
pub mod runner;
pub mod task;

pub use language::{
    EvalLanguage, ToolchainMatrix, ToolchainStatus, TypeScriptRunner, probe_toolchains,
};
pub use raw::{RawRunOutput, RawRunRequest, extract_raw_file_updates, run_raw_single_shot};
pub use report::{
    EvalMetadata, EvalMode, EvalReport, LanguageComparison, RunVariant, TaskOutcomeStatus,
    TaskRunReport, VariantSummary,
};
pub use runner::{
    EvalApprovalHandler, EvalConfig, EvalProgressEvent, EvalRunner, materialize_task_workspace,
    verify_task_outcome,
};
pub use task::{
    EvalCategory, EvalTask, EvalVerification, PlanReviewKind, TaskFile, builtin_tasks, filter_tasks,
};
