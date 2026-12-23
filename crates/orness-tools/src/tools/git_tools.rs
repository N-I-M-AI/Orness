use std::sync::Arc;

use async_trait::async_trait;
use orness_core::{OrnessError, Result, ToolAccess};
use orness_git::{
    GitBranchAction, GitClient, GitCommitRequest, GitDiffRequest, GitLogRequest, RollbackMode,
};
use orness_security::{ApprovalRequest, PermissionGrant};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::traits::{Tool, ToolContext, ToolOutput};

fn client(ctx: &ToolContext) -> GitClient {
    GitClient::new(Arc::clone(&ctx.policy), Arc::clone(&ctx.redactor))
        .with_timeout(ctx.limits.execution_timeout)
}

/// Read-only `git status` tool.
#[derive(Debug, Default)]
pub struct GitStatusTool;

impl GitStatusTool {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Tool for GitStatusTool {
    fn name(&self) -> &str {
        "git_status"
    }

    fn description(&self) -> &str {
        "Show Git branch and working tree status."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        })
    }

    async fn execute(
        &self,
        _args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        let status = client(ctx).status(cancel).await?;
        let branch = status.branch.as_deref().unwrap_or("detached");
        let summary = if status.is_clean {
            format!("{branch} (clean)")
        } else {
            format!(
                "{branch} (staged={}, unstaged={}, untracked={}, conflicted={})",
                status.staged.len(),
                status.unstaged.len(),
                status.untracked.len(),
                status.conflicted.len()
            )
        };
        let mut lines = vec![format!(
            "branch: {branch} (ahead {}, behind {})",
            status.ahead, status.behind
        )];
        if !status.staged.is_empty() {
            lines.push(format!("staged: {}", status.staged.join(", ")));
        }
        if !status.unstaged.is_empty() {
            lines.push(format!("unstaged: {}", status.unstaged.join(", ")));
        }
        if !status.untracked.is_empty() {
            lines.push(format!("untracked: {}", status.untracked.join(", ")));
        }
        if !status.conflicted.is_empty() {
            lines.push(format!("conflicted: {}", status.conflicted.join(", ")));
        }
        if status.is_clean {
            lines.push("working tree clean".to_string());
        }

        Ok(ToolOutput {
            tool_name: self.name().to_string(),
            summary,
            content: lines.join("\n"),
            data: serde_json::to_value(&status).unwrap_or_else(|_| json!({})),
            truncated: false,
            duration_ms: 0,
        })
    }
}

/// Read-only `git diff` tool (secret-redacted and bounded).
#[derive(Debug, Default)]
pub struct GitDiffTool;

impl GitDiffTool {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Tool for GitDiffTool {
    fn name(&self) -> &str {
        "git_diff"
    }

    fn description(&self) -> &str {
        "Show redacted Git diff."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "staged": { "type": "boolean" },
                "target_ref": { "type": "string" },
                "path": { "type": "string" }
            },
            "additionalProperties": false
        })
    }

    async fn execute(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        let req = GitDiffRequest {
            staged: args.get("staged").and_then(Value::as_bool).unwrap_or(false),
            target_ref: args
                .get("target_ref")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            path: args
                .get("path")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            max_bytes: ctx.limits.max_output_bytes,
        };
        let out = client(ctx).diff(&req, cancel).await?;
        let summary = if out.diff.trim().is_empty() {
            "no diff".to_string()
        } else {
            format!("+{} -{}", out.additions, out.deletions)
        };
        let content = if out.diff.trim().is_empty() {
            "(no changes)".to_string()
        } else {
            out.diff.clone()
        };
        Ok(ToolOutput {
            tool_name: self.name().to_string(),
            summary,
            content,
            data: json!({
                "additions": out.additions,
                "deletions": out.deletions,
                "truncated": out.truncated,
                "redactions": out.redactions
            }),
            truncated: out.truncated,
            duration_ms: 0,
        })
    }
}

/// Read-only `git log` tool.
#[derive(Debug, Default)]
pub struct GitLogTool;

impl GitLogTool {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Tool for GitLogTool {
    fn name(&self) -> &str {
        "git_log"
    }

    fn description(&self) -> &str {
        "Show recent Git commits."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "limit": { "type": "integer", "minimum": 1, "maximum": 50 },
                "path": { "type": "string" },
                "ref_name": { "type": "string" }
            },
            "additionalProperties": false
        })
    }

    async fn execute(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        let req = GitLogRequest {
            limit: args
                .get("limit")
                .and_then(Value::as_u64)
                .map(|v| v as usize)
                .unwrap_or(10),
            path: args
                .get("path")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            ref_name: args
                .get("ref_name")
                .and_then(Value::as_str)
                .map(ToString::to_string),
        };
        let out = client(ctx).log(&req, cancel).await?;
        let content = out
            .entries
            .iter()
            .map(|e| format!("{} {} ({}) {}", e.short_hash, e.date, e.author, e.subject))
            .collect::<Vec<_>>()
            .join("\n");
        let summary = format!("{} commit(s)", out.entries.len());
        Ok(ToolOutput {
            tool_name: self.name().to_string(),
            summary,
            content: if content.is_empty() {
                "(no commits)".to_string()
            } else {
                content
            },
            data: serde_json::to_value(&out).unwrap_or_else(|_| json!({})),
            truncated: false,
            duration_ms: 0,
        })
    }
}

/// Git branch tool: `list` is read-only; `create`, `switch`, `delete` are gated as `git_write`.
#[derive(Debug, Default)]
pub struct GitBranchTool;

impl GitBranchTool {
    pub fn new() -> Self {
        Self
    }

    fn parse_action(&self, args: &Value) -> Result<GitBranchAction> {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
        match action {
            "list" => Ok(GitBranchAction::List),
            "create" => {
                let name = args
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| OrnessError::ToolValidation {
                        tool: self.name().to_string(),
                        message: "branch create requires 'name'".to_string(),
                    })?
                    .to_string();
                let checkout = args
                    .get("checkout")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                Ok(GitBranchAction::Create { name, checkout })
            }
            "switch" => {
                let name = args
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| OrnessError::ToolValidation {
                        tool: self.name().to_string(),
                        message: "branch switch requires 'name'".to_string(),
                    })?
                    .to_string();
                Ok(GitBranchAction::Switch { name })
            }
            "delete" => {
                let name = args
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| OrnessError::ToolValidation {
                        tool: self.name().to_string(),
                        message: "branch delete requires 'name'".to_string(),
                    })?
                    .to_string();
                let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
                Ok(GitBranchAction::Delete { name, force })
            }
            other => Err(OrnessError::ToolValidation {
                tool: self.name().to_string(),
                message: format!("unknown branch action '{other}'"),
            }),
        }
    }
}

#[async_trait]
impl Tool for GitBranchTool {
    fn name(&self) -> &str {
        "git_branch"
    }

    fn description(&self) -> &str {
        "List, create, switch, or delete branches."
    }

    fn access(&self) -> ToolAccess {
        ToolAccess::GitWrite
    }

    fn access_for_args(&self, args: &Value) -> ToolAccess {
        if args.get("action").and_then(Value::as_str).unwrap_or("list") == "list" {
            ToolAccess::ReadOnly
        } else {
            ToolAccess::GitWrite
        }
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["list", "create", "switch", "delete"] },
                "name": { "type": "string" },
                "checkout": { "type": "boolean" },
                "force": { "type": "boolean" }
            },
            "additionalProperties": false
        })
    }

    async fn prepare_approval(
        &self,
        args: &Value,
        ctx: &ToolContext,
    ) -> Result<Option<ApprovalRequest>> {
        let action = self.parse_action(args)?;
        client(ctx).prepare_branch_approval(&action, &ctx.permission_policy)
    }

    async fn execute_with_grant(
        &self,
        args: Value,
        ctx: &ToolContext,
        grant: Option<&PermissionGrant>,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        let action = self.parse_action(&args)?;
        let branches = client(ctx)
            .branch_authorized(&action, grant, cancel)
            .await?;
        let content = branches
            .iter()
            .map(|b| {
                format!(
                    "{} {} ({})",
                    if b.current { "*" } else { " " },
                    b.name,
                    b.short_hash
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let summary = format!("{} branch(es)", branches.len());
        Ok(ToolOutput {
            tool_name: self.name().to_string(),
            summary,
            content,
            data: serde_json::to_value(&branches).unwrap_or_else(|_| json!({})),
            truncated: false,
            duration_ms: 0,
        })
    }

    async fn execute(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        let action = self.parse_action(&args)?;
        let branches = client(ctx)
            .branch(
                &action,
                &ctx.permission_policy,
                ctx.approval_handler.as_ref(),
                cancel,
            )
            .await?;
        let content = branches
            .iter()
            .map(|b| {
                format!(
                    "{} {} ({})",
                    if b.current { "*" } else { " " },
                    b.name,
                    b.short_hash
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        Ok(ToolOutput {
            tool_name: self.name().to_string(),
            summary: format!("{} branch(es)", branches.len()),
            content,
            data: serde_json::to_value(&branches).unwrap_or_else(|_| json!({})),
            truncated: false,
            duration_ms: 0,
        })
    }
}

/// Controlled Git commit tool blocking sensitive files and requiring `git_write` permission.
#[derive(Debug, Default)]
pub struct GitCommitTool;

impl GitCommitTool {
    pub fn new() -> Self {
        Self
    }

    fn parse_request(&self, args: &Value) -> Result<GitCommitRequest> {
        let message = args
            .get("message")
            .and_then(Value::as_str)
            .ok_or_else(|| OrnessError::ToolValidation {
                tool: self.name().to_string(),
                message: "missing required string parameter 'message'".to_string(),
            })?
            .to_string();
        let paths = args
            .get("paths")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        Ok(GitCommitRequest { message, paths })
    }
}

#[async_trait]
impl Tool for GitCommitTool {
    fn name(&self) -> &str {
        "git_commit"
    }

    fn description(&self) -> &str {
        "Stage safe paths and create commit."
    }

    fn access(&self) -> ToolAccess {
        ToolAccess::GitWrite
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "message": { "type": "string", "minLength": 1 },
                "paths": {
                    "type": "array",
                    "items": { "type": "string", "minLength": 1 }
                }
            },
            "required": ["message"],
            "additionalProperties": false
        })
    }

    async fn prepare_approval(
        &self,
        args: &Value,
        ctx: &ToolContext,
    ) -> Result<Option<ApprovalRequest>> {
        let req = self.parse_request(args)?;
        let approval = client(ctx).prepare_commit_approval(&req, &ctx.permission_policy)?;
        Ok(Some(approval))
    }

    async fn execute_with_grant(
        &self,
        args: Value,
        ctx: &ToolContext,
        grant: Option<&PermissionGrant>,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        let Some(grant) = grant else {
            return Err(OrnessError::PermissionDenied {
                action: self.name().to_string(),
                mode: ctx.permission_policy.mode(),
                reason: "missing valid git_write permission grant".to_string(),
            });
        };
        let req = self.parse_request(&args)?;
        let out = client(ctx).commit_authorized(&req, grant, cancel).await?;
        let summary = format!("committed {} ({} file(s))", out.short_hash, out.files.len());
        let content = format!(
            "commit {} — {}\nfiles: {}",
            out.short_hash,
            out.message,
            out.files.join(", ")
        );
        Ok(ToolOutput {
            tool_name: self.name().to_string(),
            summary,
            content,
            data: serde_json::to_value(&out).unwrap_or_else(|_| json!({})),
            truncated: false,
            duration_ms: 0,
        })
    }

    async fn execute(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        let req = self.parse_request(&args)?;
        let approval = client(ctx).prepare_commit_approval(&req, &ctx.permission_policy)?;
        let grant = ctx
            .permission_policy
            .authorize(&approval, ctx.approval_handler.as_ref(), cancel.clone())
            .await?;
        self.execute_with_grant(args, ctx, Some(&grant), cancel)
            .await
    }
}

/// Git checkpoint tool supporting `list` (read-only), `create`, and `rollback`.
#[derive(Debug, Default)]
pub struct GitCheckpointTool;

impl GitCheckpointTool {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Tool for GitCheckpointTool {
    fn name(&self) -> &str {
        "git_checkpoint"
    }

    fn description(&self) -> &str {
        "List, create, or restore Git checkpoints."
    }

    fn access(&self) -> ToolAccess {
        ToolAccess::GitWrite
    }

    fn access_for_args(&self, args: &Value) -> ToolAccess {
        if args.get("action").and_then(Value::as_str).unwrap_or("list") == "list" {
            ToolAccess::ReadOnly
        } else {
            ToolAccess::GitWrite
        }
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["list", "create", "rollback"] },
                "label": { "type": "string" },
                "checkpoint_id": { "type": "string" },
                "mode": { "type": "string", "enum": ["restore_files", "hard_reset"] }
            },
            "additionalProperties": false
        })
    }

    async fn prepare_approval(
        &self,
        args: &Value,
        ctx: &ToolContext,
    ) -> Result<Option<ApprovalRequest>> {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
        match action {
            "list" => Ok(None),
            "create" => Ok(Some(client(ctx).prepare_checkpoint_approval(
                args.get("label").and_then(Value::as_str),
                &ctx.permission_policy,
            ))),
            "rollback" => {
                let id = args.get("checkpoint_id").and_then(Value::as_str);
                let mode = parse_rollback_mode(args.get("mode").and_then(Value::as_str))?;
                let checkpoint = lookup_checkpoint(ctx, id)?;
                Ok(Some(client(ctx).prepare_rollback_approval(
                    &checkpoint,
                    mode,
                    &ctx.permission_policy,
                )))
            }
            other => Err(OrnessError::ToolValidation {
                tool: self.name().to_string(),
                message: format!("unknown checkpoint action '{other}'"),
            }),
        }
    }

    async fn execute_with_grant(
        &self,
        args: Value,
        ctx: &ToolContext,
        grant: Option<&PermissionGrant>,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
        match action {
            "list" => {
                let list = ctx
                    .checkpoints
                    .lock()
                    .map(|g| g.clone())
                    .unwrap_or_default();
                let content = if list.is_empty() {
                    "(no checkpoints recorded)".to_string()
                } else {
                    list.iter()
                        .map(|c| {
                            format!(
                                "{} · {} · head={} · untracked={}",
                                c.id,
                                c.label,
                                c.head_hash.chars().take(7).collect::<String>(),
                                c.untracked_files.len()
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                Ok(ToolOutput {
                    tool_name: self.name().to_string(),
                    summary: format!("{} checkpoint(s)", list.len()),
                    content,
                    data: json!({
                        "count": list.len(),
                        "ids": list.iter().map(|c| c.id.clone()).collect::<Vec<_>>()
                    }),
                    truncated: false,
                    duration_ms: 0,
                })
            }
            "create" => {
                let Some(grant) = grant else {
                    return Err(OrnessError::PermissionDenied {
                        action: self.name().to_string(),
                        mode: ctx.permission_policy.mode(),
                        reason: "missing valid git_write permission grant".to_string(),
                    });
                };
                let label = args.get("label").and_then(Value::as_str);
                let cp = client(ctx)
                    .create_checkpoint_authorized(label, grant, cancel)
                    .await?;
                let id = cp.id.clone();
                let short: String = cp.head_hash.chars().take(7).collect();
                let untracked = cp.untracked_files.len();
                if let Ok(mut store) = ctx.checkpoints.lock() {
                    store.push(cp);
                }
                Ok(ToolOutput {
                    tool_name: self.name().to_string(),
                    summary: format!("created checkpoint {id} ({short})"),
                    content: format!(
                        "checkpoint {id} created at {short} ({untracked} untracked file(s) captured)"
                    ),
                    data: json!({
                        "checkpoint_id": id,
                        "head_short": short,
                        "untracked_captured": untracked
                    }),
                    truncated: false,
                    duration_ms: 0,
                })
            }
            "rollback" => {
                let Some(grant) = grant else {
                    return Err(OrnessError::PermissionDenied {
                        action: self.name().to_string(),
                        mode: ctx.permission_policy.mode(),
                        reason: "missing valid git_write permission grant".to_string(),
                    });
                };
                let id = args.get("checkpoint_id").and_then(Value::as_str);
                let mode = parse_rollback_mode(args.get("mode").and_then(Value::as_str))?;
                let checkpoint = lookup_checkpoint(ctx, id)?;
                let out = client(ctx)
                    .rollback_checkpoint_authorized(&checkpoint, mode, grant, cancel)
                    .await?;
                let short: String = out.head_hash.chars().take(7).collect();
                Ok(ToolOutput {
                    tool_name: self.name().to_string(),
                    summary: format!("rolled back to {} ({short})", out.checkpoint_id),
                    content: format!(
                        "restored checkpoint {} (mode={:?}, head={short}, untracked={})",
                        out.checkpoint_id, out.mode, out.restored_untracked
                    ),
                    data: serde_json::to_value(&out).unwrap_or_else(|_| json!({})),
                    truncated: false,
                    duration_ms: 0,
                })
            }
            other => Err(OrnessError::ToolValidation {
                tool: self.name().to_string(),
                message: format!("unknown checkpoint action '{other}'"),
            }),
        }
    }

    async fn execute(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        let approval = self.prepare_approval(&args, ctx).await?;
        let grant = match approval {
            Some(req) => Some(
                ctx.permission_policy
                    .authorize(&req, ctx.approval_handler.as_ref(), cancel.clone())
                    .await?,
            ),
            None => None,
        };
        self.execute_with_grant(args, ctx, grant.as_ref(), cancel)
            .await
    }
}

fn parse_rollback_mode(raw: Option<&str>) -> Result<RollbackMode> {
    match raw.unwrap_or("restore_files") {
        "restore_files" => Ok(RollbackMode::RestoreFiles),
        "hard_reset" => Ok(RollbackMode::HardReset),
        other => Err(OrnessError::InvalidArgument(format!(
            "unknown rollback mode '{other}' (expected restore_files or hard_reset)"
        ))),
    }
}

fn lookup_checkpoint(ctx: &ToolContext, id: Option<&str>) -> Result<orness_git::GitCheckpoint> {
    let store = ctx
        .checkpoints
        .lock()
        .map_err(|_| OrnessError::ToolExecution {
            tool: "git_checkpoint".to_string(),
            message: "checkpoint store lock poisoned".to_string(),
        })?;
    match id {
        Some(target_id) => store
            .iter()
            .find(|c| c.id == target_id)
            .cloned()
            .ok_or_else(|| {
                OrnessError::InvalidArgument(format!("checkpoint '{target_id}' not found"))
            }),
        None => store.last().cloned().ok_or_else(|| {
            OrnessError::InvalidArgument("no checkpoints recorded in this session".to_string())
        }),
    }
}
