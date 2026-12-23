use std::path::Path;

use async_trait::async_trait;
use globset::{GlobBuilder, GlobMatcher};
use ignore::WalkBuilder;
use orness_core::{OrnessError, Result};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::policy::{WorkspacePolicy, display_relative};
use crate::traits::{Tool, ToolContext, ToolOutput};

/// Finds regular files inside the workspace using `.gitignore` rules and optional glob matching.
#[derive(Debug, Default)]
pub struct FindFilesTool;

impl FindFilesTool {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Tool for FindFilesTool {
    fn name(&self) -> &str {
        "find_files"
    }

    fn description(&self) -> &str {
        "Find files in the workspace matching an optional glob pattern, respecting .gitignore."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "pattern": {
                    "type": "string",
                    "description": "Optional glob pattern (e.g. '*.rs', 'src/**/*.toml'). Matches basename if no '/' is present."
                },
                "path": {
                    "type": "string",
                    "description": "Workspace-relative search root directory (default: '.')."
                },
                "max_results": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 300,
                    "description": "Maximum number of matching file paths (default: 100, max: 300)."
                },
                "include_hidden": {
                    "type": "boolean",
                    "description": "Include dotfiles (default: false; sensitive files remain blocked)."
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
        let raw_pattern = args
            .get("pattern")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let match_basename_only = raw_pattern.is_some_and(|p| !p.contains('/'));
        let matcher: Option<GlobMatcher> = match raw_pattern {
            Some(pat) => {
                let glob = GlobBuilder::new(pat)
                    .literal_separator(false)
                    .build()
                    .map_err(|e| OrnessError::ToolValidation {
                        tool: self.name().to_string(),
                        message: format!("invalid glob pattern '{pat}': {e}"),
                    })?;
                Some(glob.compile_matcher())
            }
            None => None,
        };

        let raw_path = args.get("path").and_then(Value::as_str).unwrap_or(".");
        let max_results = args
            .get("max_results")
            .and_then(Value::as_u64)
            .map(|n| (n as usize).min(ctx.limits.max_find_results))
            .unwrap_or(ctx.limits.default_find_results);
        let include_hidden = args
            .get("include_hidden")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let resolved = ctx.policy.resolve_existing_path(raw_path)?;
        if !resolved.absolute.is_dir() {
            return Err(OrnessError::ToolExecution {
                tool: self.name().to_string(),
                message: format!("'{}' is not a directory", resolved.relative_display()),
            });
        }

        let policy = ctx.policy.clone();
        let dir_rel = resolved.relative_display();
        let dir_abs = resolved.absolute;
        let pattern_label = raw_pattern.map(ToString::to_string);
        let tool_name = self.name().to_string();

        tokio::task::spawn_blocking(move || {
            find_files_blocking(
                &tool_name,
                &policy,
                &dir_abs,
                &dir_rel,
                matcher.as_ref(),
                match_basename_only,
                pattern_label.as_deref(),
                max_results,
                include_hidden,
                &cancel,
            )
        })
        .await
        .map_err(|e| OrnessError::ToolExecution {
            tool: self.name().to_string(),
            message: format!("find_files task failed: {e}"),
        })?
    }
}

#[allow(clippy::too_many_arguments)]
fn find_files_blocking(
    tool_name: &str,
    policy: &WorkspacePolicy,
    dir_abs: &Path,
    dir_rel: &str,
    matcher: Option<&GlobMatcher>,
    match_basename_only: bool,
    pattern_label: Option<&str>,
    max_results: usize,
    include_hidden: bool,
    cancel: &CancellationToken,
) -> Result<ToolOutput> {
    let mut builder = WalkBuilder::new(dir_abs);
    builder
        .hidden(!include_hidden)
        .git_ignore(true)
        .git_exclude(true)
        .git_global(false)
        .require_git(false)
        .follow_links(false)
        .sort_by_file_path(|a, b| a.cmp(b));

    let mut matches: Vec<String> = Vec::new();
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

        let is_file = std::fs::metadata(path).is_ok_and(|m| m.is_file());
        if !is_file {
            continue;
        }

        let rel_str = display_relative(&relative);
        if let Some(glob) = matcher {
            let matched = glob.is_match(&rel_str)
                || (match_basename_only
                    && path.file_name().is_some_and(|name| glob.is_match(name)));
            if !matched {
                continue;
            }
        }

        if matches.len() >= max_results {
            truncated = true;
            break;
        }
        matches.push(rel_str);
    }

    let mut content = String::new();
    if matches.is_empty() {
        content.push_str(&format!(
            "No files matched under {dir_rel}{}.",
            pattern_label
                .map(|p| format!(" for pattern '{p}'"))
                .unwrap_or_default()
        ));
    } else {
        content.push_str(&format!(
            "Found {} file(s) under {dir_rel}{}\n",
            matches.len(),
            pattern_label
                .map(|p| format!(" matching '{p}'"))
                .unwrap_or_default()
        ));
        content.push_str(&matches.join("\n"));
        if truncated {
            content.push_str(&format!(
                "\n... [truncated at {max_results} results; refine pattern or path]"
            ));
        }
    }

    let summary = format!(
        "{} file(s){}",
        matches.len(),
        if truncated { " (truncated)" } else { "" }
    );

    Ok(ToolOutput {
        tool_name: tool_name.to_string(),
        summary,
        content,
        data: json!({
            "path": dir_rel,
            "pattern": pattern_label,
            "files": matches,
            "truncated": truncated
        }),
        truncated,
        duration_ms: 0,
    })
}
