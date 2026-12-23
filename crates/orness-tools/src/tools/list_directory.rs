use std::path::Path;

use async_trait::async_trait;
use ignore::WalkBuilder;
use orness_core::{OrnessError, Result};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::policy::display_relative;
use crate::traits::{Tool, ToolContext, ToolOutput};

/// Lists files and directories inside the workspace with depth and entry caps.
#[derive(Debug, Default)]
pub struct ListDirectoryTool;

impl ListDirectoryTool {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Tool for ListDirectoryTool {
    fn name(&self) -> &str {
        "list_directory"
    }

    fn description(&self) -> &str {
        "List files and subdirectories inside a workspace directory respecting .gitignore and bounds."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Workspace-relative directory path (default: '.')."
                },
                "max_depth": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 6,
                    "description": "Maximum traversal depth (default: 2, max: 6)."
                },
                "max_entries": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 300,
                    "description": "Maximum number of entries to return (default: 100, max: 300)."
                },
                "include_hidden": {
                    "type": "boolean",
                    "description": "Include dotfiles/directories (default: false; sensitive files remain blocked)."
                }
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
        let raw_path = args.get("path").and_then(Value::as_str).unwrap_or(".");
        let max_depth = args
            .get("max_depth")
            .and_then(Value::as_u64)
            .map(|n| (n as usize).min(ctx.limits.max_list_depth))
            .unwrap_or(ctx.limits.default_list_depth);
        let max_entries = args
            .get("max_entries")
            .and_then(Value::as_u64)
            .map(|n| (n as usize).min(ctx.limits.max_list_entries))
            .unwrap_or(ctx.limits.default_list_entries);
        let include_hidden = args
            .get("include_hidden")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let resolved = ctx.policy.resolve_existing_path(raw_path)?;
        if !resolved.absolute.is_dir() {
            return Err(OrnessError::ToolExecution {
                tool: self.name().to_string(),
                message: format!(
                    "'{}' is not a directory; use read_file instead",
                    resolved.relative_display()
                ),
            });
        }

        let policy = ctx.policy.clone();
        let dir_rel = resolved.relative_display();
        let dir_abs = resolved.absolute;
        let tool_name = self.name().to_string();

        tokio::task::spawn_blocking(move || {
            list_directory_blocking(
                &tool_name,
                &policy,
                &dir_abs,
                &dir_rel,
                max_depth,
                max_entries,
                include_hidden,
                &cancel,
            )
        })
        .await
        .map_err(|e| OrnessError::ToolExecution {
            tool: self.name().to_string(),
            message: format!("directory listing task failed: {e}"),
        })?
    }
}

#[allow(clippy::too_many_arguments)]
fn list_directory_blocking(
    tool_name: &str,
    policy: &crate::policy::WorkspacePolicy,
    dir_abs: &Path,
    dir_rel: &str,
    max_depth: usize,
    max_entries: usize,
    include_hidden: bool,
    cancel: &CancellationToken,
) -> Result<ToolOutput> {
    let mut builder = WalkBuilder::new(dir_abs);
    builder
        .max_depth(Some(max_depth))
        .hidden(!include_hidden)
        .git_ignore(true)
        .git_exclude(true)
        .git_global(false)
        .require_git(false)
        .follow_links(false)
        .sort_by_file_name(|a, b| a.cmp(b));

    let mut entries = Vec::new();
    let mut lines = Vec::new();
    let mut truncated = false;

    for result in builder.build() {
        if cancel.is_cancelled() {
            return Err(OrnessError::Cancelled);
        }
        let Ok(entry) = result else {
            continue;
        };
        let path = entry.path();
        if path == dir_abs {
            continue;
        }
        let Some(relative) = policy.is_safe_walk_entry(path) else {
            continue;
        };

        if entries.len() >= max_entries {
            truncated = true;
            break;
        }

        let rel_str = display_relative(&relative);
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            continue;
        };
        let is_symlink = meta.file_type().is_symlink();
        let is_dir = if is_symlink {
            std::fs::metadata(path).is_ok_and(|m| m.is_dir())
        } else {
            meta.is_dir()
        };
        let size_bytes = if is_dir {
            None
        } else {
            std::fs::metadata(path).ok().map(|m| m.len())
        };

        if is_dir {
            lines.push(format!("{rel_str}/"));
        } else if let Some(size) = size_bytes {
            lines.push(format!("{rel_str} ({size} B)"));
        } else {
            lines.push(rel_str.clone());
        }

        entries.push(json!({
            "path": rel_str,
            "kind": if is_dir { "directory" } else { "file" },
            "size_bytes": size_bytes,
            "symlink": is_symlink
        }));
    }

    let mut content = String::new();
    if lines.is_empty() {
        content.push_str(&format!("Directory: {dir_rel} (empty or filtered)"));
    } else {
        content.push_str(&format!(
            "Directory: {dir_rel} ({} entries, max_depth={max_depth})\n",
            entries.len()
        ));
        content.push_str(&lines.join("\n"));
        if truncated {
            content.push_str(&format!(
                "\n... [truncated at {max_entries} entries; narrow path or lower max_depth]"
            ));
        }
    }

    let summary = format!(
        "{dir_rel} ({} entries{})",
        entries.len(),
        if truncated { ", truncated" } else { "" }
    );

    Ok(ToolOutput {
        tool_name: tool_name.to_string(),
        summary,
        content,
        data: json!({
            "path": dir_rel,
            "max_depth": max_depth,
            "entries": entries,
            "truncated": truncated
        }),
        truncated,
        duration_ms: 0,
    })
}
