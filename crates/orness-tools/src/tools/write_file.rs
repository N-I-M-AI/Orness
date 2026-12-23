use async_trait::async_trait;
use orness_core::{OrnessError, Result, ToolAccess};
use orness_security::{ApprovalRequest, PermissionGrant};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::atomic::atomic_write_string;
use crate::diff::generate_unified_diff;
use crate::traits::{Tool, ToolContext, ToolOutput};
use crate::undo::EditOperation;

/// Creates or atomically overwrites a UTF-8 text file inside the workspace with diff preview and undo.
#[derive(Debug, Default)]
pub struct WriteFileTool;

impl WriteFileTool {
    pub fn new() -> Self {
        Self
    }
}

struct PreparedWrite {
    abs_path: std::path::PathBuf,
    rel_path: String,
    create_dirs: bool,
    previous_content: Option<String>,
    new_content: String,
    operation: EditOperation,
    diff_preview: crate::diff::DiffPreview,
}

fn prepare_write(tool_name: &str, args: &Value, ctx: &ToolContext) -> Result<PreparedWrite> {
    let raw_path =
        args.get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| OrnessError::ToolValidation {
                tool: tool_name.to_string(),
                message: "missing required string parameter 'path'".to_string(),
            })?;
    let new_content = args
        .get("content")
        .and_then(Value::as_str)
        .ok_or_else(|| OrnessError::ToolValidation {
            tool: tool_name.to_string(),
            message: "missing required string parameter 'content'".to_string(),
        })?
        .to_string();
    let create_dirs = args
        .get("create_dirs")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let overwrite = args
        .get("overwrite")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let resolved = ctx.policy.resolve_writable_path(raw_path)?;
    let exists = resolved.absolute.exists();
    if exists && !overwrite {
        return Err(OrnessError::ToolExecution {
            tool: tool_name.to_string(),
            message: format!(
                "'{}' already exists and overwrite=false",
                resolved.relative_display()
            ),
        });
    }

    let previous_content = if exists {
        let bytes = std::fs::read(&resolved.absolute).map_err(|source| OrnessError::Io {
            path: resolved.relative.clone(),
            source,
        })?;
        if bytes.contains(&0) {
            return Err(OrnessError::ToolExecution {
                tool: tool_name.to_string(),
                message: format!(
                    "refusing to overwrite binary file '{}'",
                    resolved.relative_display()
                ),
            });
        }
        Some(
            String::from_utf8(bytes).map_err(|_| OrnessError::ToolExecution {
                tool: tool_name.to_string(),
                message: format!(
                    "refusing to overwrite non-UTF-8 file '{}'",
                    resolved.relative_display()
                ),
            })?,
        )
    } else {
        None
    };

    let rel_path = resolved.relative_display();
    let is_new = previous_content.is_none();
    let operation = if is_new {
        EditOperation::Create
    } else {
        EditOperation::Overwrite
    };
    let diff_preview = generate_unified_diff(
        &rel_path,
        previous_content.as_deref().unwrap_or(""),
        &new_content,
        is_new,
        false,
        &ctx.redactor,
        ctx.limits.max_output_bytes,
    );

    Ok(PreparedWrite {
        abs_path: resolved.absolute,
        rel_path,
        create_dirs,
        previous_content,
        new_content,
        operation,
        diff_preview,
    })
}

#[async_trait]
impl Tool for WriteFileTool {
    fn name(&self) -> &str {
        "write_file"
    }

    fn description(&self) -> &str {
        "Create or overwrite a workspace file."
    }

    fn access(&self) -> ToolAccess {
        ToolAccess::Write
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "minLength": 1 },
                "content": { "type": "string" },
                "create_dirs": { "type": "boolean" },
                "overwrite": { "type": "boolean" }
            },
            "required": ["path", "content"],
            "additionalProperties": false
        })
    }

    async fn prepare_approval(
        &self,
        args: &Value,
        ctx: &ToolContext,
    ) -> Result<Option<ApprovalRequest>> {
        let prepared = prepare_write(self.name(), args, ctx)?;
        let action_word = if prepared.previous_content.is_none() {
            "create"
        } else {
            "overwrite"
        };
        Ok(Some(ApprovalRequest {
            id: ctx.permission_policy.next_request_id(),
            tool_name: self.name().to_string(),
            access: ToolAccess::Write,
            summary: format!(
                "{action_word} '{}' (+{} -{})",
                prepared.rel_path, prepared.diff_preview.additions, prepared.diff_preview.deletions
            ),
            target: Some(prepared.rel_path.clone()),
            diff_preview: Some(prepared.diff_preview.unified_diff),
            command_preview: None,
            destructive: false,
            session_scope: "write:workspace".to_string(),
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

        let prepared = prepare_write(self.name(), &args, ctx)?;
        if let Some(parent) = prepared.abs_path.parent() {
            if !parent.exists() {
                if !prepared.create_dirs {
                    return Err(OrnessError::Io {
                        path: parent.to_path_buf(),
                        source: std::io::Error::new(
                            std::io::ErrorKind::NotFound,
                            "parent directory does not exist and create_dirs=false",
                        ),
                    });
                }
                std::fs::create_dir_all(parent).map_err(|source| OrnessError::Io {
                    path: parent.to_path_buf(),
                    source,
                })?;
                let canon_parent =
                    std::fs::canonicalize(parent).map_err(|source| OrnessError::Io {
                        path: parent.to_path_buf(),
                        source,
                    })?;
                if !canon_parent.starts_with(ctx.policy.root()) {
                    return Err(OrnessError::WorkspaceBoundary {
                        path: canon_parent,
                        reason: "created parent directory escaped workspace root".to_string(),
                    });
                }
            }
        }

        atomic_write_string(&prepared.abs_path, &prepared.new_content)?;

        let undo_id = ctx
            .undo_history
            .lock()
            .map(|mut h| {
                h.push(
                    prepared.rel_path.clone(),
                    prepared.operation,
                    prepared.previous_content,
                    Some(prepared.new_content),
                    prepared.diff_preview.unified_diff.clone(),
                )
            })
            .unwrap_or(0);

        let summary = format!(
            "{} {} (+{} -{}, undo #{undo_id})",
            prepared.operation,
            prepared.rel_path,
            prepared.diff_preview.additions,
            prepared.diff_preview.deletions
        );
        let content = format!("{summary}\n{}", prepared.diff_preview.unified_diff);

        Ok(ToolOutput {
            tool_name: self.name().to_string(),
            summary,
            content,
            data: json!({
                "path": prepared.rel_path,
                "operation": prepared.operation,
                "additions": prepared.diff_preview.additions,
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
