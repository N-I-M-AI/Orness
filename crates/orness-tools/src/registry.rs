use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::time::Instant;

use orness_core::{
    OrnessError, PermissionMode, Result, ToolAccess, ToolDefinition, estimate_tokens,
};
use orness_mcp::McpManager;
use orness_security::{ApprovalRequest, PermissionGrant};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tracing::debug;

use crate::limits::truncate_utf8_bytes;
use crate::schema::validate_arguments;
use crate::tools::{
    DeleteFileTool, EditFileTool, FindFilesTool, GitBranchTool, GitCheckpointTool, GitCommitTool,
    GitDiffTool, GitLogTool, GitStatusTool, ListDirectoryTool, McpToolAdapter, ReadFileTool,
    RepoMapTool, RunCommandTool, SearchCodeTool, WriteFileTool,
};
use crate::traits::{Tool, ToolContext, ToolOutput};

/// Typed registry managing authorized ORNESS tools, validation, approvals, timeouts, redaction, and output caps.
pub struct ToolRegistry {
    tools: BTreeMap<String, Arc<dyn Tool>>,
}

impl fmt::Debug for ToolRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolRegistry")
            .field("tools", &self.tools.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolRegistry {
    /// Creates an empty tool registry.
    pub fn new() -> Self {
        Self {
            tools: BTreeMap::new(),
        }
    }

    /// Creates a registry populated with the 4 Phase 2 read-only inspection tools.
    pub fn with_readonly_defaults() -> Self {
        let mut registry = Self::new();
        let defaults: Vec<Arc<dyn Tool>> = vec![
            Arc::new(ReadFileTool::new()),
            Arc::new(ListDirectoryTool::new()),
            Arc::new(FindFilesTool::new()),
            Arc::new(SearchCodeTool::new()),
        ];
        for tool in defaults {
            registry.tools.insert(tool.name().to_string(), tool);
        }
        registry
    }

    /// Creates a registry populated with all 14 Phase 3 read-only, editing, terminal, and Git tools.
    pub fn with_phase3_defaults() -> Self {
        let mut registry = Self::with_readonly_defaults();
        let phase3: Vec<Arc<dyn Tool>> = vec![
            Arc::new(EditFileTool::new()),
            Arc::new(WriteFileTool::new()),
            Arc::new(DeleteFileTool::new()),
            Arc::new(RunCommandTool::new()),
            Arc::new(GitStatusTool::new()),
            Arc::new(GitDiffTool::new()),
            Arc::new(GitLogTool::new()),
            Arc::new(GitBranchTool::new()),
            Arc::new(GitCommitTool::new()),
            Arc::new(GitCheckpointTool::new()),
        ];
        for tool in phase3 {
            registry.tools.insert(tool.name().to_string(), tool);
        }
        registry
    }

    /// Creates a registry populated with all 15 Phase 4 tools (Phase 3 tools + `repo_map`).
    pub fn with_phase4_defaults() -> Self {
        let mut registry = Self::with_phase3_defaults();
        let repo_map: Arc<dyn Tool> = Arc::new(RepoMapTool::new());
        registry.tools.insert(repo_map.name().to_string(), repo_map);
        registry
    }

    /// Creates a registry populated with all 15 built-in tools plus all discovered MCP tools
    /// (`mcp:<server>:<tool>`) from `manager`, if present.
    pub fn with_phase4_and_mcp(manager: Option<Arc<McpManager>>) -> Self {
        let mut registry = Self::with_phase4_defaults();
        if let Some(mgr) = manager {
            registry.register_mcp_manager(mgr);
        }
        registry
    }

    /// Registers every tool discovered by `manager` under its unambiguous `mcp:<server>:<tool>`
    /// namespace. Returns the number of newly registered MCP tools.
    pub fn register_mcp_manager(&mut self, manager: Arc<McpManager>) -> usize {
        let discovered = manager.discovered_tools();
        let mut count = 0_usize;
        for tool_spec in discovered {
            let adapter: Arc<dyn Tool> =
                Arc::new(McpToolAdapter::new(Arc::clone(&manager), tool_spec));
            let name = adapter.name().to_string();
            if let std::collections::btree_map::Entry::Vacant(slot) = self.tools.entry(name) {
                slot.insert(adapter);
                count += 1;
            }
        }
        count
    }

    /// Registers a tool, rejecting duplicate names.
    pub fn register(&mut self, tool: Arc<dyn Tool>) -> Result<()> {
        let name = tool.name().to_string();
        if self.tools.contains_key(&name) {
            return Err(OrnessError::InvalidArgument(format!(
                "tool '{name}' is already registered"
            )));
        }
        self.tools.insert(name, tool);
        Ok(())
    }

    /// Looks up a registered tool by name.
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }

    /// Lists all registered tools in deterministic alphabetical order.
    pub fn list(&self) -> Vec<Arc<dyn Tool>> {
        self.tools.values().cloned().collect()
    }

    /// Returns native [`ToolDefinition`] schemas for all registered tools.
    pub fn definitions(&self) -> Vec<ToolDefinition> {
        self.tools.values().map(|t| t.definition()).collect()
    }

    /// Returns native [`ToolDefinition`] schemas permitted in `mode`.
    pub fn definitions_for_mode(&self, mode: PermissionMode) -> Vec<ToolDefinition> {
        self.tools
            .values()
            .filter(|t| is_tool_visible_in_mode(t.as_ref(), mode))
            .map(|t| t.definition())
            .collect()
    }

    /// Renders a concise tool catalog sized for small-model system prompts.
    pub fn render_compact_prompt(&self, max_tokens: u32) -> String {
        self.render_compact_prompt_for_mode(PermissionMode::WorkspaceAuto, max_tokens)
    }

    /// Renders a concise tool catalog filtered and annotated for `mode`.
    pub fn render_compact_prompt_for_mode(&self, mode: PermissionMode, max_tokens: u32) -> String {
        let mut out = String::new();
        for tool in self.tools.values() {
            if !is_tool_visible_in_mode(tool.as_ref(), mode) {
                continue;
            }
            let line = format_compact_signature(tool.as_ref());
            let candidate = if out.is_empty() {
                line.clone()
            } else {
                format!("{out}\n{line}")
            };
            if max_tokens > 0 && estimate_tokens(&candidate) > max_tokens {
                break;
            }
            out = candidate;
        }
        out
    }

    /// Validates arguments and prepares a structured [`ApprovalRequest`] when gating is needed.
    pub async fn prepare_approval(
        &self,
        name: &str,
        args: &Value,
        ctx: &ToolContext,
    ) -> Result<Option<ApprovalRequest>> {
        let tool = self.get(name).ok_or_else(|| OrnessError::ToolNotFound {
            name: name.to_string(),
        })?;
        validate_arguments(tool.name(), &tool.parameters_schema(), args)?;
        let access = tool.access_for_args(args);
        if let Some(req) = tool.prepare_approval(args, ctx).await? {
            return Ok(Some(req));
        }
        if access.is_mutating() {
            return Ok(Some(ApprovalRequest {
                id: ctx.permission_policy.next_request_id(),
                tool_name: tool.name().to_string(),
                access,
                summary: format!("execute '{}'", tool.name()),
                target: None,
                diff_preview: None,
                command_preview: None,
                destructive: false,
                session_scope: format!("{access}:{}", tool.name()),
            }));
        }
        Ok(None)
    }

    /// Validates, authorizes (if mutating), executes, redacts, times out, and bounds a tool call.
    pub async fn execute(
        &self,
        name: &str,
        args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        if cancel.is_cancelled() {
            return Err(OrnessError::Cancelled);
        }
        let approval = self.prepare_approval(name, &args, ctx).await?;
        let grant = match approval {
            Some(req) => Some(
                ctx.permission_policy
                    .authorize(&req, ctx.approval_handler.as_ref(), cancel.clone())
                    .await?,
            ),
            None => None,
        };
        self.execute_authorized(name, args, ctx, grant.as_ref(), cancel)
            .await
    }

    /// Validates and executes a tool using an already-issued [`PermissionGrant`] (or `None` for read-only).
    pub async fn execute_authorized(
        &self,
        name: &str,
        args: Value,
        ctx: &ToolContext,
        grant: Option<&PermissionGrant>,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        let tool = self.get(name).ok_or_else(|| OrnessError::ToolNotFound {
            name: name.to_string(),
        })?;

        if cancel.is_cancelled() {
            return Err(OrnessError::Cancelled);
        }

        validate_arguments(tool.name(), &tool.parameters_schema(), &args)?;

        let access = tool.access_for_args(&args);
        if access.is_mutating() && !grant.is_some_and(|g| g.matches(tool.name(), access, false)) {
            return Err(OrnessError::PermissionDenied {
                action: tool.name().to_string(),
                mode: ctx.permission_policy.mode(),
                reason: "missing valid permission grant for mutating tool".to_string(),
            });
        }

        let started = Instant::now();
        let timeout_dur = ctx.limits.execution_timeout;
        let child_cancel = cancel.child_token();

        let exec_res = tokio::select! {
            _ = cancel.cancelled() => {
                child_cancel.cancel();
                return Err(OrnessError::Cancelled);
            }
            timed = tokio::time::timeout(timeout_dur, tool.execute_with_grant(args, ctx, grant, child_cancel.clone())) => {
                match timed {
                    Ok(res) => res,
                    Err(_) => {
                        child_cancel.cancel();
                        return Err(OrnessError::Timeout {
                            secs: timeout_dur.as_secs(),
                            context: format!("tool '{}' execution", tool.name()),
                        });
                    }
                }
            }
        };

        let mut output = exec_res?;
        output.summary = ctx.redactor.redact(&output.summary);
        let redacted_content = ctx.redactor.redact(&output.content);
        let (bounded, was_truncated) =
            truncate_utf8_bytes(&redacted_content, ctx.limits.max_output_bytes);
        output.content = bounded;
        output.truncated = output.truncated || was_truncated;
        output.duration_ms = started.elapsed().as_millis() as u64;

        debug!(
            tool = %output.tool_name,
            access = %access,
            truncated = output.truncated,
            duration_ms = output.duration_ms,
            "tool execution completed"
        );
        Ok(output)
    }
}

fn is_tool_visible_in_mode(tool: &dyn Tool, mode: PermissionMode) -> bool {
    if mode != PermissionMode::ReadOnly {
        return true;
    }
    // Tools whose default is read-only OR that have safe read-only sub-actions (git_branch list, git_checkpoint list)
    matches!(tool.access(), ToolAccess::ReadOnly)
        || matches!(tool.name(), "git_branch" | "git_checkpoint")
}

fn format_compact_signature(tool: &dyn Tool) -> String {
    let schema = tool.parameters_schema();
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();

    let params = schema
        .get("properties")
        .and_then(Value::as_object)
        .map(|props| {
            let mut req_keys = Vec::new();
            let mut opt_keys = Vec::new();
            for key in props.keys() {
                if required.contains(&key.as_str()) {
                    req_keys.push(key.as_str().to_string());
                } else {
                    opt_keys.push(format!("{key}?"));
                }
            }
            req_keys.extend(opt_keys);
            req_keys.join(", ")
        })
        .unwrap_or_default();

    if params.is_empty() {
        format!(
            "- {} [{}]: {}",
            tool.name(),
            tool.access(),
            tool.description()
        )
    } else {
        format!(
            "- {} [{}]: {} args: {params}",
            tool.name(),
            tool.access(),
            tool.description()
        )
    }
}
