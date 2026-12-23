use async_trait::async_trait;
use orness_core::{OrnessError, Result, ToolAccess};
use orness_security::{ApprovalRequest, PermissionGrant};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::diff::generate_unified_diff;
use crate::traits::{Tool, ToolContext, ToolOutput};
use crate::undo::EditOperation;

/// Deletes a regular file inside the workspace after diff preview and records an undo snapshot.
#[derive(Debug, Default)]
pub struct DeleteFileTool;

impl DeleteFileTool {
    pub fn new() -> Self {
        Self
    }
}

struct PreparedDelete {
    abs_path: std::path::PathBuf,
    rel_path: String,
    previous_content: Option<String>,
    diff_preview: crate::diff::DiffPreview,
}

fn prepare_delete(tool_name: &str, args: &Value, ctx: &ToolContext) -> Result<PreparedDelete> {
    let raw_path =
        args.get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| OrnessError::ToolValidation {
                tool: tool_name.to_string(),
                message: "missing required string parameter 'path'".to_string(),
            })?;

    let resolved = ctx.policy.resolve_writable_path(raw_path)?;
    if !resolved.absolute.exists() {
        return Err(OrnessError::Io {
            path: resolved.relative.clone(),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "file does not exist"),
        });
    }
    if resolved.absolute.is_dir() {
        return Err(OrnessError::ToolExecution {
            tool: tool_name.to_string(),
            message: format!(
                "refusing to delete directory '{}'",
                resolved.relative_display()
            ),
        });
    }

    let bytes = std::fs::read(&resolved.absolute).map_err(|source| OrnessError::Io {
        path: resolved.relative.clone(),
        source,
    })?;
    let previous_content = if !bytes.contains(&0) {
        String::from_utf8(bytes).ok()
    } else {
        None
    };

    let rel_path = resolved.relative_display();
    let diff_preview = generate_unified_diff(
        &rel_path,
        previous_content.as_deref().unwrap_or(""),
        "",
        false,
        true,
        &ctx.redactor,
        ctx.limits.max_output_bytes,
    );

    Ok(PreparedDelete {
        abs_path: resolved.absolute,
        rel_path,
        previous_content,
        diff_preview,
    })
}

#[async_trait]
impl Tool for DeleteFileTool {
    fn name(&self) -> &str {
        "delete_file"
    }

    fn description(&self) -> &str {
        "Delete a regular file inside workspace."
    }

    fn access(&self) -> ToolAccess {
        ToolAccess::Write
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "minLength": 1 }
            },
            "required": ["path"],
            "additionalProperties": false
        })
    }

    async fn prepare_approval(
        &self,
        args: &Value,
        ctx: &ToolContext,
    ) -> Result<Option<ApprovalRequest>> {
        let prepared = prepare_delete(self.name(), args, ctx)?;
        Ok(Some(ApprovalRequest {
            id: ctx.permission_policy.next_request_id(),
            tool_name: self.name().to_string(),
            access: ToolAccess::Write,
            summary: format!(
                "delete '{}' (-{})",
                prepared.rel_path, prepared.diff_preview.deletions
            ),
            target: Some(prepared.rel_path.clone()),
            diff_preview: Some(prepared.diff_preview.unified_diff),
            command_preview: None,
            destructive: false,
            session_scope: "write:delete".to_string(),
        }))
    }

    async fn execute_with_grant(
        &self,
        args: Value,
        ctx: &ToolContext,
        grant: Option<&PermissionGrant>,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        if cancel.is_cancelled() {
            return Err(OrnessError::Cancelled);
        }
        if !grant.is_some_and(|g| g.matches(self.name(), ToolAccess::Write, false)) {
            return Err(OrnessError::PermissionDenied {
                action: self.name().to_string(),
                mode: ctx.permission_policy.mode(),
                reason: "missing valid write permission grant".to_string(),
            });
        }

        let prepared = prepare_delete(self.name(), &args, ctx)?;
        std::fs::remove_file(&prepared.abs_path).map_err(|source| OrnessError::Io {
            path: prepared.abs_path.clone(),
            source,
        })?;

        let undo_id = if prepared.previous_content.is_some() {
            ctx.undo_history
                .lock()
                .map(|mut h| {
                    h.push(
                        prepared.rel_path.clone(),
                        EditOperation::Delete,
                        prepared.previous_content,
                        None,
                        prepared.diff_preview.unified_diff.clone(),
                    )
                })
                .unwrap_or(0)
        } else {
            0
        };

        let summary = if undo_id > 0 {
            format!("deleted {} (undo #{undo_id})", prepared.rel_path)
        } else {
            format!("deleted {} (binary, no text undo)", prepared.rel_path)
        };
        let content = format!("{summary}\n{}", prepared.diff_preview.unified_diff);

        Ok(ToolOutput {
            tool_name: self.name().to_string(),
            summary,
            content,
            data: json!({
                "path": prepared.rel_path,
                "additions": 0,
                "deletions": prepared.diff_preview.deletions,
                "unified_diff": prepared.diff_preview.unified_diff,
                "undo_id": undo_id
            }),
            truncated: prepared.diff_preview.truncated,
            duration_ms: 0,
        })
    }

    async fn execute(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        let Some(req) = self.prepare_approval(&args, ctx).await? else {
            return Err(OrnessError::ToolExecution {
                tool: self.name().to_string(),
                message: "failed to construct approval request".to_string(),
            });
        };
        let grant = ctx
            .permission_policy
            .authorize(&req, ctx.approval_handler.as_ref(), cancel.clone())
            .await?;
        self.execute_with_grant(args, ctx, Some(&grant), cancel)
            .await
    }
}
