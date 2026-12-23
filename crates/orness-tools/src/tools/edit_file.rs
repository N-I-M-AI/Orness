use async_trait::async_trait;
use orness_core::{OrnessError, Result, ToolAccess};
use orness_security::{ApprovalRequest, PermissionGrant};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::atomic::atomic_write_string;
use crate::diff::generate_unified_diff;
use crate::traits::{Tool, ToolContext, ToolOutput};
use crate::undo::EditOperation;

/// Targeted file editor supporting search/replace and line-range replacements with unified diffs,
/// atomic writes, and in-session undo snapshots.
#[derive(Debug, Default)]
pub struct EditFileTool;

impl EditFileTool {
    pub fn new() -> Self {
        Self
    }
}

struct PreparedEdit {
    abs_path: std::path::PathBuf,
    rel_path: String,
    old_content: String,
    new_content: String,
    replacements: usize,
    diff_preview: crate::diff::DiffPreview,
}

fn prepare_edit(tool_name: &str, args: &Value, ctx: &ToolContext) -> Result<PreparedEdit> {
    let raw_path =
        args.get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| OrnessError::ToolValidation {
                tool: tool_name.to_string(),
                message: "missing required string parameter 'path'".to_string(),
            })?;
    let new_text = args
        .get("new_text")
        .and_then(Value::as_str)
        .ok_or_else(|| OrnessError::ToolValidation {
            tool: tool_name.to_string(),
            message: "missing required string parameter 'new_text'".to_string(),
        })?;

    let resolved = ctx.policy.resolve_writable_path(raw_path)?;
    if !resolved.absolute.exists() {
        return Err(OrnessError::Io {
            path: resolved.relative.clone(),
            source: std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "cannot edit missing file; use write_file to create it",
            ),
        });
    }

    let raw_bytes = std::fs::read(&resolved.absolute).map_err(|source| OrnessError::Io {
        path: resolved.relative.clone(),
        source,
    })?;
    if raw_bytes.contains(&0) {
        return Err(OrnessError::ToolExecution {
            tool: tool_name.to_string(),
            message: format!(
                "'{}' appears to be a binary file",
                resolved.relative_display()
            ),
        });
    }
    let old_content = String::from_utf8(raw_bytes).map_err(|_| OrnessError::ToolExecution {
        tool: tool_name.to_string(),
        message: format!("'{}' is not valid UTF-8 text", resolved.relative_display()),
    })?;

    let old_text = args.get("old_text").and_then(Value::as_str);
    let start_line = args
        .get("start_line")
        .and_then(Value::as_u64)
        .map(|n| n as usize);
    let end_line = args
        .get("end_line")
        .and_then(Value::as_u64)
        .map(|n| n as usize);
    let replace_all = args
        .get("replace_all")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let (new_content, replacements) = if let Some(target) = old_text {
        if start_line.is_some() || end_line.is_some() {
            return Err(OrnessError::ToolValidation {
                tool: tool_name.to_string(),
                message: "specify either old_text or start_line/end_line, not both".to_string(),
            });
        }
        if target.is_empty() {
            return Err(OrnessError::ToolValidation {
                tool: tool_name.to_string(),
                message: "old_text must not be empty".to_string(),
            });
        }
        let matches = old_content.matches(target).count();
        if matches == 0 {
            return Err(OrnessError::ToolExecution {
                tool: tool_name.to_string(),
                message: format!(
                    "old_text was not found in '{}'; call read_file to inspect exact lines before retrying, or use write_file",
                    resolved.relative_display()
                ),
            });
        }
        if matches > 1 && !replace_all {
            return Err(OrnessError::ToolExecution {
                tool: tool_name.to_string(),
                message: format!(
                    "old_text matched {matches} locations in '{}'; provide more context or set replace_all=true",
                    resolved.relative_display()
                ),
            });
        }
        let updated = if replace_all {
            old_content.replace(target, new_text)
        } else {
            old_content.replacen(target, new_text, 1)
        };
        (updated, if replace_all { matches } else { 1 })
    } else if let Some(start) = start_line {
        let end = end_line.unwrap_or(start);
        if start == 0 || end < start {
            return Err(OrnessError::ToolValidation {
                tool: tool_name.to_string(),
                message: format!("invalid line range {start}..={end}"),
            });
        }
        let lines: Vec<&str> = old_content.split_inclusive('\n').collect();
        let total = lines.len();
        if start > total || end > total {
            return Err(OrnessError::ToolExecution {
                tool: tool_name.to_string(),
                message: format!("line range {start}..={end} exceeds file length ({total} lines)"),
            });
        }
        let mut updated = String::with_capacity(old_content.len() + new_text.len());
        for line in &lines[..start - 1] {
            updated.push_str(line);
        }
        updated.push_str(new_text);
        let original_had_trailing_nl = lines[end - 1].ends_with('\n');
        if !new_text.is_empty() && !new_text.ends_with('\n') && original_had_trailing_nl {
            updated.push('\n');
        }
        for line in &lines[end..] {
            updated.push_str(line);
        }
        (updated, 1)
    } else {
        return Err(OrnessError::ToolValidation {
            tool: tool_name.to_string(),
            message: "must provide either 'old_text' or 'start_line' (with optional 'end_line')"
                .to_string(),
        });
    };

    let rel_path = resolved.relative_display();
    let diff_preview = generate_unified_diff(
        &rel_path,
        &old_content,
        &new_content,
        false,
        false,
        &ctx.redactor,
        ctx.limits.max_output_bytes,
    );

    Ok(PreparedEdit {
        abs_path: resolved.absolute,
        rel_path,
        old_content,
        new_content,
        replacements,
        diff_preview,
    })
}

#[async_trait]
impl Tool for EditFileTool {
    fn name(&self) -> &str {
        "edit_file"
    }

    fn description(&self) -> &str {
        "Edit file via search/replace or line range."
    }

    fn access(&self) -> ToolAccess {
        ToolAccess::Write
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "minLength": 1 },
                "old_text": { "type": "string" },
                "new_text": { "type": "string" },
                "replace_all": { "type": "boolean" },
                "start_line": { "type": "integer", "minimum": 1 },
                "end_line": { "type": "integer", "minimum": 1 }
            },
            "required": ["path", "new_text"],
            "additionalProperties": false
        })
    }

    async fn prepare_approval(
        &self,
        args: &Value,
        ctx: &ToolContext,
    ) -> Result<Option<ApprovalRequest>> {
        let prepared = prepare_edit(self.name(), args, ctx)?;
        Ok(Some(ApprovalRequest {
            id: ctx.permission_policy.next_request_id(),
            tool_name: self.name().to_string(),
            access: ToolAccess::Write,
            summary: format!(
                "edit '{}' (+{} -{}, {} replacement(s))",
                prepared.rel_path,
                prepared.diff_preview.additions,
                prepared.diff_preview.deletions,
                prepared.replacements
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

        let prepared = prepare_edit(self.name(), &args, ctx)?;
        if cancel.is_cancelled() {
            return Err(OrnessError::Cancelled);
        }

        atomic_write_string(&prepared.abs_path, &prepared.new_content)?;

        let undo_id = ctx
            .undo_history
            .lock()
            .map(|mut h| {
                h.push(
                    prepared.rel_path.clone(),
                    EditOperation::Edit,
                    Some(prepared.old_content),
                    Some(prepared.new_content),
                    prepared.diff_preview.unified_diff.clone(),
                )
            })
            .unwrap_or(0);

        let summary = format!(
            "edited {} (+{} -{}, undo #{undo_id})",
            prepared.rel_path, prepared.diff_preview.additions, prepared.diff_preview.deletions
        );
        let content = format!("{summary}\n{}", prepared.diff_preview.unified_diff);

        Ok(ToolOutput {
            tool_name: self.name().to_string(),
            summary,
            content,
            data: json!({
                "path": prepared.rel_path,
                "replacements": prepared.replacements,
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
