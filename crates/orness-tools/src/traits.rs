use std::fmt;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use orness_core::{PermissionMode, Result, TerminalConfig, ToolDefinition};
use orness_git::GitCheckpoint;
use orness_security::{
    ApprovalHandler, ApprovalRequest, DenyAllApprovalHandler, PermissionGrant, PermissionPolicy,
    SecretRedactor, WorkspacePolicy,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::limits::ToolLimits;
use crate::undo::UndoHistory;

pub use orness_core::ToolAccess;

/// Shared execution context passed into every tool invocation.
#[derive(Debug, Clone)]
pub struct ToolContext {
    pub policy: Arc<WorkspacePolicy>,
    pub limits: ToolLimits,
    pub permission_mode: PermissionMode,
    pub permission_policy: Arc<PermissionPolicy>,
    pub approval_handler: Arc<dyn ApprovalHandler>,
    pub redactor: Arc<SecretRedactor>,
    pub undo_history: Arc<Mutex<UndoHistory>>,
    pub terminal_config: TerminalConfig,
    pub checkpoints: Arc<Mutex<Vec<GitCheckpoint>>>,
}

impl ToolContext {
    /// Creates a Phase 3 tool context with explicit permission policy, approval handler, and shared stores.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        policy: Arc<WorkspacePolicy>,
        limits: ToolLimits,
        permission_policy: Arc<PermissionPolicy>,
        approval_handler: Arc<dyn ApprovalHandler>,
        redactor: Arc<SecretRedactor>,
        undo_history: Arc<Mutex<UndoHistory>>,
        terminal_config: TerminalConfig,
        checkpoints: Arc<Mutex<Vec<GitCheckpoint>>>,
    ) -> Self {
        let permission_mode = permission_policy.mode();
        Self {
            policy,
            limits,
            permission_mode,
            permission_policy,
            approval_handler,
            redactor,
            undo_history,
            terminal_config,
            checkpoints,
        }
    }

    /// Creates a strictly read-only context failing closed on any mutating or executing tool.
    pub fn readonly(policy: Arc<WorkspacePolicy>, limits: ToolLimits) -> Self {
        Self::new(
            policy,
            limits,
            Arc::new(PermissionPolicy::new(PermissionMode::ReadOnly)),
            Arc::new(DenyAllApprovalHandler),
            Arc::new(SecretRedactor::new()),
            Arc::new(Mutex::new(UndoHistory::new())),
            TerminalConfig::default(),
            Arc::new(Mutex::new(Vec::new())),
        )
    }

    /// Creates a context for a given [`PermissionMode`] and [`ApprovalHandler`] with fresh session stores.
    pub fn with_mode(
        policy: Arc<WorkspacePolicy>,
        limits: ToolLimits,
        mode: PermissionMode,
        approval_handler: Arc<dyn ApprovalHandler>,
    ) -> Self {
        Self::new(
            policy,
            limits,
            Arc::new(PermissionPolicy::new(mode)),
            approval_handler,
            Arc::new(SecretRedactor::new()),
            Arc::new(Mutex::new(UndoHistory::new())),
            TerminalConfig::default(),
            Arc::new(Mutex::new(Vec::new())),
        )
    }
}

/// Bounded structured result returned by a tool execution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolOutput {
    pub tool_name: String,
    pub summary: String,
    pub content: String,
    pub data: Value,
    pub truncated: bool,
    pub duration_ms: u64,
}

/// Typed interface implemented by all ORNESS tools.
#[async_trait]
pub trait Tool: Send + Sync + fmt::Debug {
    /// Stable tool identifier (e.g., `"read_file"`).
    fn name(&self) -> &str;

    /// Concise description used in prompts and tool listings.
    fn description(&self) -> &str;

    /// Default tool access classification.
    fn access(&self) -> ToolAccess {
        ToolAccess::ReadOnly
    }

    /// Argument-dependent access class (e.g. `git_branch` with `action="list"` is read-only).
    fn access_for_args(&self, _args: &Value) -> ToolAccess {
        self.access()
    }

    /// JSON Schema describing accepted input parameters.
    fn parameters_schema(&self) -> Value;

    /// Builds the provider-independent [`ToolDefinition`] for native function calling.
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: self.name().to_string(),
            description: self.description().to_string(),
            parameters: self.parameters_schema(),
        }
    }

    /// Builds a structured [`ApprovalRequest`] (including diff/command preview) when gating is needed.
    async fn prepare_approval(
        &self,
        _args: &Value,
        _ctx: &ToolContext,
    ) -> Result<Option<ApprovalRequest>> {
        Ok(None)
    }

    /// Executes the tool using an already-issued [`PermissionGrant`] (or `None` for read-only calls).
    async fn execute_with_grant(
        &self,
        args: Value,
        ctx: &ToolContext,
        _grant: Option<&PermissionGrant>,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        self.execute(args, ctx, cancel).await
    }

    /// Executes the tool after argument validation under `cancel` and `ctx`.
    async fn execute(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput>;
}
