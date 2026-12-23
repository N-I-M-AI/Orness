use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use orness_core::{PermissionMode, Result, ToolDefinition};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::limits::ToolLimits;
use crate::policy::WorkspacePolicy;

/// Access class of a tool. Phase 2 strictly provides read-only workspace inspection tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolAccess {
    ReadOnly,
}

/// Shared execution context passed into every tool invocation.
#[derive(Debug, Clone)]
pub struct ToolContext {
    pub policy: Arc<WorkspacePolicy>,
    pub limits: ToolLimits,
    pub permission_mode: PermissionMode,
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

    /// Tool access classification (read-only in Phase 2).
    fn access(&self) -> ToolAccess {
        ToolAccess::ReadOnly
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

    /// Executes the tool after argument validation under `cancel` and `ctx`.
    async fn execute(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput>;
}
