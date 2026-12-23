use std::collections::BTreeSet;
use std::io;
use std::path::Path;

use async_trait::async_trait;
use globset::{GlobBuilder, GlobMatcher};
use grep_regex::RegexMatcherBuilder;
use grep_searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkMatch};
use ignore::WalkBuilder;
use orness_core::{OrnessError, Result};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::limits::truncate_line_chars;
use crate::policy::{WorkspacePolicy, display_relative};
use crate::traits::{Tool, ToolContext, ToolOutput};

/// Ripgrep-backed regex/literal code search respecting `.gitignore`, binary detection, and bounds.
#[derive(Debug, Default)]
pub struct SearchCodeTool;

impl SearchCodeTool {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Tool for SearchCodeTool {
    fn name(&self) -> &str {
        "search_code"
    }

    fn description(&self) -> &str {
        "Search text files in the workspace using regex or literal matching (ripgrep-backed, bounded)."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "pattern": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 256,
                    "description": "Regex (or literal when literal=true) pattern to search for."
                },
                "path": {
                    "type": "string",
                    "description": "Workspace-relative file or directory path (default: '.')."
                },
                "glob": {
                    "type": "string",
                    "description": "Optional file glob filter (e.g. '*.rs')."
                },
                "literal": {
                    "type": "boolean",
                    "description": "Treat pattern as fixed literal text instead of regex (default: false)."
                },
                "case_sensitive": {
                    "type": "boolean",
                    "description": "Enable case-sensitive matching (default: false)."
                },
                "max_matches": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 150,
                    "description": "Maximum number of matching lines to return (default: 50, max: 150)."
                }
            },
            "required": ["pattern"],
            "additionalProperties": false
        })
    }

    async fn execute(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        let pattern = args
            .get("pattern")
            .and_then(Value::as_str)
            .ok_or_else(|| OrnessError::ToolValidation {
                tool: self.name().to_string(),
                message: "missing required string parameter 'pattern'".to_string(),
            })?
            .to_string();

        let raw_path = args.get("path").and_then(Value::as_str).unwrap_or(".");
        let raw_glob = args
            .get("glob")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let literal = args
            .get("literal")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let case_sensitive = args
            .get("case_sensitive")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let max_matches = args
            .get("max_matches")
            .and_then(Value::as_u64)
            .map(|n| (n as usize).min(ctx.limits.max_search_matches))
            .unwrap_or(ctx.limits.default_search_matches);

        let regex_matcher = RegexMatcherBuilder::new()
            .case_insensitive(!case_sensitive)
            .fixed_strings(literal)
            .build(&pattern)
            .map_err(|e| OrnessError::ToolValidation {
                tool: self.name().to_string(),
                message: format!("invalid search pattern '{pattern}': {e}"),
            })?;

        let match_glob_basename = raw_glob.is_some_and(|g| !g.contains('/'));
        let glob_matcher: Option<GlobMatcher> = match raw_glob {
            Some(g) => {
                let compiled = GlobBuilder::new(g)
                    .literal_separator(false)
                    .build()
                    .map_err(|e| OrnessError::ToolValidation {
                        tool: self.name().to_string(),
                        message: format!("invalid glob filter '{g}': {e}"),
                    })?;
                Some(compiled.compile_matcher())
            }
            None => None,
        };

        let resolved = ctx.policy.resolve_existing_path(raw_path)?;
        let policy = ctx.policy.clone();
        let target_rel = resolved.relative_display();
        let target_abs = resolved.absolute;
        let max_file_bytes = ctx.limits.max_read_file_bytes;
        let max_line_chars = ctx.limits.max_line_chars;
        let tool_name = self.name().to_string();

        tokio::task::spawn_blocking(move || {
            search_code_blocking(
                &tool_name,
                &policy,
                &target_abs,
                &target_rel,
                &pattern,
                &regex_matcher,
                glob_matcher.as_ref(),
                match_glob_basename,
                max_matches,
                max_file_bytes,
                max_line_chars,
                &cancel,
            )
        })
        .await
        .map_err(|e| OrnessError::ToolExecution {
            tool: self.name().to_string(),
            message: format!("search_code task failed: {e}"),
        })?
    }
}

struct MatchRecord {
    path: String,
    line_number: u64,
    text: String,
}

struct BoundedMatchSink<'a> {
    file_rel: &'a str,
    max_matches: usize,
    max_line_chars: usize,
    cancel: &'a CancellationToken,
    matches: &'a mut Vec<MatchRecord>,
    truncated: &'a mut bool,
    cancelled: &'a mut bool,
}

impl Sink for BoundedMatchSink<'_> {
    type Error = io::Error;

    fn matched(&mut self, _searcher: &Searcher, mat: &SinkMatch<'_>) -> io::Result<bool> {
        if self.cancel.is_cancelled() {
            *self.cancelled = true;
            return Ok(false);
        }
        if self.matches.len() >= self.max_matches {
            *self.truncated = true;
            return Ok(false);
        }

        let line_number = mat.line_number().unwrap_or(0);
        let raw_text = String::from_utf8_lossy(mat.bytes());
        let trimmed = raw_text.trim_end_matches(['\r', '\n']);
        let text = truncate_line_chars(trimmed, self.max_line_chars);

        self.matches.push(MatchRecord {
            path: self.file_rel.to_string(),
            line_number,
            text,
        });

        Ok(self.matches.len() < self.max_matches)
    }
}

#[allow(clippy::too_many_arguments)]
fn search_code_blocking(
    tool_name: &str,
    policy: &WorkspacePolicy,
    target_abs: &Path,
    target_rel: &str,
    pattern: &str,
    regex_matcher: &grep_regex::RegexMatcher,
    glob_matcher: Option<&GlobMatcher>,
    match_glob_basename: bool,
    max_matches: usize,
    max_file_bytes: u64,
    max_line_chars: usize,
    cancel: &CancellationToken,
) -> Result<ToolOutput> {
    let mut searcher = SearcherBuilder::new()
        .binary_detection(BinaryDetection::quit(b'\x00'))
        .line_number(true)
        .build();

    let mut matches: Vec<MatchRecord> = Vec::new();
    let mut truncated = false;
    let mut cancelled = false;

    if target_abs.is_file() {
        if let Ok(meta) = std::fs::metadata(target_abs) {
            if meta.len() <= max_file_bytes {
                let mut sink = BoundedMatchSink {
                    file_rel: target_rel,
                    max_matches,
                    max_line_chars,
                    cancel,
                    matches: &mut matches,
                    truncated: &mut truncated,
                    cancelled: &mut cancelled,
                };
                let _ = searcher.search_path(regex_matcher, target_abs, &mut sink);
            }
        }
    } else {
        let mut builder = WalkBuilder::new(target_abs);
        builder
            .hidden(false)
            .git_ignore(true)
            .git_exclude(true)
            .git_global(false)
            .require_git(false)
            .follow_links(false)
            .sort_by_file_path(|a, b| a.cmp(b));

        for result in builder.build() {
            if cancel.is_cancelled() || cancelled {
                return Err(OrnessError::Cancelled);
            }
            if matches.len() >= max_matches {
                truncated = true;
                break;
            }
            let Ok(entry) = result else {
                continue;
            };
            let path = entry.path();
            if path == target_abs {
                continue;
            }
            let Some(relative) = policy.is_safe_walk_entry(path) else {
                continue;
            };
            let Ok(meta) = std::fs::metadata(path) else {
                continue;
            };
            if !meta.is_file() || meta.len() > max_file_bytes {
                continue;
            }

            let file_rel = display_relative(&relative);
            if let Some(glob) = glob_matcher {
                let matched = glob.is_match(&file_rel)
                    || (match_glob_basename
                        && path.file_name().is_some_and(|name| glob.is_match(name)));
                if !matched {
                    continue;
                }
            }

            let mut sink = BoundedMatchSink {
                file_rel: &file_rel,
                max_matches,
                max_line_chars,
                cancel,
                matches: &mut matches,
                truncated: &mut truncated,
                cancelled: &mut cancelled,
            };
            let _ = searcher.search_path(regex_matcher, path, &mut sink);
        }
    }

    if cancelled || cancel.is_cancelled() {
        return Err(OrnessError::Cancelled);
    }

    let files_matched: BTreeSet<&str> = matches.iter().map(|m| m.path.as_str()).collect();
    let files_count = files_matched.len();

    let mut content = String::new();
    if matches.is_empty() {
        content.push_str(&format!("No matches for '{pattern}' under {target_rel}."));
    } else {
        content.push_str(&format!(
            "Found {} match(es) across {files_count} file(s) for '{pattern}'\n",
            matches.len()
        ));
        for m in &matches {
            content.push_str(&format!("{}:{}: {}\n", m.path, m.line_number, m.text));
        }
        if truncated {
            content.push_str(&format!(
                "... [truncated at {max_matches} matches; narrow pattern, path, or glob]"
            ));
        } else if content.ends_with('\n') {
            content.pop();
        }
    }

    let json_matches: Vec<Value> = matches
        .iter()
        .map(|m| {
            json!({
                "path": m.path,
                "line": m.line_number,
                "text": m.text
            })
        })
        .collect();

    let summary = format!(
        "{} match(es) in {files_count} file(s){}",
        matches.len(),
        if truncated { " (truncated)" } else { "" }
    );

    Ok(ToolOutput {
        tool_name: tool_name.to_string(),
        summary,
        content,
        data: json!({
            "pattern": pattern,
            "path": target_rel,
            "files_matched": files_count,
            "matches": json_matches,
            "truncated": truncated
        }),
        truncated,
        duration_ms: 0,
    })
}
