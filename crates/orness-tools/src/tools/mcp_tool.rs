use std::sync::Arc;

use async_trait::async_trait;
use orness_core::{OrnessError, Result, ToolAccess, truncate_line_chars};
use orness_mcp::{DiscoveredMcpTool, McpManager};
use orness_security::{ApprovalRequest, PermissionGrant};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::traits::{Tool, ToolContext, ToolOutput};

/// Adapter exposing a discovered external MCP server tool as a typed, permission-gated ORNESS
/// [`Tool`] under the unambiguous namespace `mcp:<server>:<tool>`.
///
/// Trust boundaries enforced at the application layer:
/// - Classified as [`ToolAccess::Execute`] (denied in `read-only` mode).
/// - Strict JSON Schema validation runs before approval or RPC dispatch.
/// - Requires explicit [`orness_security::ApprovalHandler`] confirmation in `review` mode and
///   (by default, `require_approval = true`) even in `workspace-auto` mode via `mcp-gated:` scope.
/// - Redacts secrets in approval previews and tool outputs, neutralizes untrusted closing tags,
///   and bounds output bytes safely on UTF-8 boundaries.
/// - Does NOT claim OS-level sandboxing for the external MCP server process.
#[derive(Debug)]
pub struct McpToolAdapter {
    manager: Arc<McpManager>,
    server_name: String,
    remote_tool_name: String,
    namespaced_name: String,
    description: String,
    schema: Value,
    require_approval: bool,
}

impl McpToolAdapter {
    pub fn new(manager: Arc<McpManager>, discovered: DiscoveredMcpTool) -> Self {
        let base_desc = discovered.spec.description.trim();
        let concise = if base_desc.is_empty() {
            format!(
                "[MCP:{}] external tool '{}'",
                discovered.server_name, discovered.spec.name
            )
        } else {
            format!(
                "[MCP:{}] {}",
                discovered.server_name,
                truncate_line_chars(base_desc, 120)
            )
        };
        let schema = discovered.spec.normalized_schema();
        Self {
            manager,
            server_name: discovered.server_name,
            remote_tool_name: discovered.spec.name,
            namespaced_name: discovered.namespaced_name,
            description: concise,
            schema,
            require_approval: discovered.require_approval,
        }
    }

    pub fn server_name(&self) -> &str {
        &self.server_name
    }

    pub fn remote_tool_name(&self) -> &str {
        &self.remote_tool_name
    }

    fn session_scope(&self) -> String {
        if self.require_approval {
            format!("mcp-gated:{}:{}", self.server_name, self.remote_tool_name)
        } else {
            format!("mcp:{}:{}", self.server_name, self.remote_tool_name)
        }
    }
}

#[async_trait]
impl Tool for McpToolAdapter {
    fn name(&self) -> &str {
        &self.namespaced_name
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn access(&self) -> ToolAccess {
        ToolAccess::Execute
    }

    fn parameters_schema(&self) -> Value {
        self.schema.clone()
    }

    async fn prepare_approval(
        &self,
        args: &Value,
        ctx: &ToolContext,
    ) -> Result<Option<ApprovalRequest>> {
        let redacted_args = ctx.redactor.redact(&args.to_string());
        let preview = truncate_line_chars(&redacted_args, 240);
        Ok(Some(ApprovalRequest {
            id: ctx.permission_policy.next_request_id(),
            tool_name: self.namespaced_name.clone(),
            access: ToolAccess::Execute,
            summary: format!(
                "call external MCP tool '{}' on server '{}'",
                self.remote_tool_name, self.server_name
            ),
            target: Some(format!("mcp:{}", self.server_name)),
            diff_preview: None,
            command_preview: Some(format!(
                "mcp:{}:{}({})",
                self.server_name, self.remote_tool_name, preview
            )),
            destructive: false,
            session_scope: self.session_scope(),
        }))
    }

    async fn execute_with_grant(
        &self,
        args: Value,
        ctx: &ToolContext,
        grant: Option<&PermissionGrant>,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        if !grant.is_some_and(|g| g.matches(&self.namespaced_name, ToolAccess::Execute, false)) {
            return Err(OrnessError::PermissionDenied {
                action: self.namespaced_name.clone(),
                mode: ctx.permission_policy.mode(),
                reason: "missing valid permission grant for external MCP tool".to_string(),
            });
        }

        let res = self
            .manager
            .call_tool(&self.server_name, &self.remote_tool_name, args, cancel)
            .await?;

        if res.is_error {
            return Err(OrnessError::ToolExecution {
                tool: self.namespaced_name.clone(),
                message: if res.text.trim().is_empty() {
                    "MCP server returned isError=true".to_string()
                } else {
                    res.text
                },
            });
        }

        Ok(ToolOutput {
            tool_name: self.namespaced_name.clone(),
            summary: format!(
                "mcp:{}:{} completed ({} bytes)",
                self.server_name,
                self.remote_tool_name,
                res.text.len()
            ),
            content: res.text,
            data: json!({
                "mcp_server": self.server_name,
                "mcp_tool": self.remote_tool_name,
                "truncated": res.truncated,
            }),
            truncated: res.truncated,
            duration_ms: res.duration_ms,
        })
    }

    async fn execute(
        &self,
        _args: Value,
        ctx: &ToolContext,
        _cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        Err(OrnessError::PermissionDenied {
            action: self.namespaced_name.clone(),
            mode: ctx.permission_policy.mode(),
            reason: "external MCP tools require an explicit PermissionGrant".to_string(),
        })
    }
}
