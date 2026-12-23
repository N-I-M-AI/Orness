use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use async_trait::async_trait;
use orness_core::{OrnessError, Result};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::limits::truncate_line_chars;
use crate::traits::{Tool, ToolContext, ToolOutput};

const BINARY_PROBE_BYTES: usize = 8_192;

/// Reads a bounded line range from a UTF-8 text file inside the workspace.
#[derive(Debug, Default)]
pub struct ReadFileTool;

impl ReadFileTool {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Tool for ReadFileTool {
    fn name(&self) -> &str {
        "read_file"
    }

    fn description(&self) -> &str {
        "Read a line range from a UTF-8 text file inside the workspace (bounded line and byte caps)."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Workspace-relative (or in-workspace) path to the file."
                },
                "start_line": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "1-based first line to read (default: 1)."
                },
                "end_line": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "1-based inclusive last line to read (capped by tool line limit)."
                }
            },
            "required": ["path"],
            "additionalProperties": false
        })
    }

    async fn execute(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        let raw_path = args
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| OrnessError::ToolValidation {
                tool: self.name().to_string(),
                message: "missing required string parameter 'path'".to_string(),
            })?
            .to_string();

        let start_line = args
            .get("start_line")
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .unwrap_or(1);

        let requested_end = args
            .get("end_line")
            .and_then(Value::as_u64)
            .map(|n| n as usize);

        if let Some(end) = requested_end {
            if end < start_line {
                return Err(OrnessError::ToolValidation {
                    tool: self.name().to_string(),
                    message: format!("end_line ({end}) must be >= start_line ({start_line})"),
                });
            }
        }

        let resolved = ctx.policy.resolve_existing_path(&raw_path)?;
        if resolved.absolute.is_dir() {
            return Err(OrnessError::ToolExecution {
                tool: self.name().to_string(),
                message: format!(
                    "'{}' is a directory; use list_directory instead",
                    resolved.relative_display()
                ),
            });
        }

        let default_lines = ctx.limits.default_read_lines;
        let max_lines = ctx.limits.max_read_lines;
        let max_file_bytes = ctx.limits.max_read_file_bytes;
        let max_line_chars = ctx.limits.max_line_chars;
        let rel_display = resolved.relative_display();
        let abs_path = resolved.absolute;
        let tool_name = self.name().to_string();

        tokio::task::spawn_blocking(move || {
            read_file_blocking(
                &tool_name,
                &abs_path,
                &rel_display,
                start_line,
                requested_end,
                default_lines,
                max_lines,
                max_file_bytes,
                max_line_chars,
                &cancel,
            )
        })
        .await
        .map_err(|e| OrnessError::ToolExecution {
            tool: self.name().to_string(),
            message: format!("blocking read task failed: {e}"),
        })?
    }
}

#[allow(clippy::too_many_arguments)]
fn read_file_blocking(
    tool_name: &str,
    abs_path: &Path,
    rel_display: &str,
    start_line: usize,
    requested_end: Option<usize>,
    default_lines: usize,
    max_lines: usize,
    max_file_bytes: u64,
    max_line_chars: usize,
    cancel: &CancellationToken,
) -> Result<ToolOutput> {
    let mut file = File::open(abs_path).map_err(|source| OrnessError::Io {
        path: abs_path.to_path_buf(),
        source,
    })?;

    let mut probe = vec![0_u8; BINARY_PROBE_BYTES];
    let n = file.read(&mut probe).map_err(|source| OrnessError::Io {
        path: abs_path.to_path_buf(),
        source,
    })?;
    probe.truncate(n);

    if probe.contains(&0) {
        return Err(OrnessError::ToolExecution {
            tool: tool_name.to_string(),
            message: format!("'{rel_display}' appears to be a binary file (NUL byte detected)"),
        });
    }
    if let Err(utf8_err) = std::str::from_utf8(&probe) {
        if utf8_err.error_len().is_some() {
            return Err(OrnessError::ToolExecution {
                tool: tool_name.to_string(),
                message: format!("'{rel_display}' appears to be binary or non-UTF-8 text"),
            });
        }
    }

    file.seek(SeekFrom::Start(0))
        .map_err(|source| OrnessError::Io {
            path: abs_path.to_path_buf(),
            source,
        })?;

    let raw_end =
        requested_end.unwrap_or_else(|| start_line.saturating_add(default_lines.saturating_sub(1)));
    let max_allowed_end = start_line.saturating_add(max_lines.saturating_sub(1));
    let effective_end = raw_end.min(max_allowed_end);
    let range_capped = requested_end.is_some_and(|e| e > max_allowed_end);

    let mut reader = BufReader::new(file);
    let mut line_buf = String::new();
    let mut current_line = 0_usize;
    let mut total_lines = 0_usize;
    let mut bytes_scanned = 0_u64;
    let mut lines_out: Vec<String> = Vec::new();
    let mut byte_cap_hit = false;
    let mut last_returned_line = 0_usize;
    let mut has_more_lines = false;

    loop {
        if cancel.is_cancelled() {
            return Err(OrnessError::Cancelled);
        }
        line_buf.clear();
        let read_bytes = reader.read_line(&mut line_buf).map_err(|e| {
            if e.kind() == std::io::ErrorKind::InvalidData {
                OrnessError::ToolExecution {
                    tool: tool_name.to_string(),
                    message: format!("'{rel_display}' contains invalid UTF-8 data"),
                }
            } else {
                OrnessError::Io {
                    path: abs_path.to_path_buf(),
                    source: e,
                }
            }
        })?;

        if read_bytes == 0 {
            break;
        }
        bytes_scanned = bytes_scanned.saturating_add(read_bytes as u64);
        if bytes_scanned > max_file_bytes {
            byte_cap_hit = true;
            has_more_lines = true;
            break;
        }

        current_line = current_line.saturating_add(1);
        total_lines = current_line;

        if current_line < start_line {
            continue;
        }
        if current_line > effective_end {
            has_more_lines = true;
            continue;
        }

        let trimmed = line_buf.trim_end_matches(['\r', '\n']);
        let display_line = truncate_line_chars(trimmed, max_line_chars);
        lines_out.push(format!("{current_line:>4} | {display_line}"));
        last_returned_line = current_line;
    }

    let truncated = range_capped || has_more_lines || byte_cap_hit;
    let returned_start = start_line;
    let returned_end = if lines_out.is_empty() {
        0
    } else {
        last_returned_line
    };

    let mut content = String::new();
    if lines_out.is_empty() {
        content.push_str(&format!(
            "File: {rel_display} ({total_lines} lines) — no lines at or after line {start_line}."
        ));
    } else {
        content.push_str(&format!(
            "File: {rel_display} (lines {returned_start}-{returned_end} of {total_lines}{})\n",
            if byte_cap_hit { "+" } else { "" }
        ));
        content.push_str(&lines_out.join("\n"));
        if truncated {
            let next_line = last_returned_line.saturating_add(1);
            content.push_str(&format!(
                "\n... [truncated; pass start_line={next_line} to continue]"
            ));
        }
    }

    let summary = if lines_out.is_empty() {
        format!("{rel_display} (0 lines returned, {total_lines} total)")
    } else {
        format!(
            "{rel_display} lines {returned_start}-{returned_end}/{total_lines}{}",
            if truncated { " (truncated)" } else { "" }
        )
    };

    Ok(ToolOutput {
        tool_name: tool_name.to_string(),
        summary,
        content,
        data: json!({
            "path": rel_display,
            "start_line": returned_start,
            "end_line": returned_end,
            "total_lines": total_lines,
            "truncated": truncated,
            "byte_cap_hit": byte_cap_hit
        }),
        truncated,
        duration_ms: 0,
    })
}
