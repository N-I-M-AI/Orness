use async_trait::async_trait;
use orness_context::{IndexConfig, RepoIndex, SelectionConfig, select_relevant_context};
use orness_core::{OrnessError, Result};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::traits::{Tool, ToolContext, ToolOutput};

const DEFAULT_MAX_TOKENS: u32 = 512;
const MAX_ALLOWED_TOKENS: u32 = 1024;
const MIN_ALLOWED_TOKENS: u32 = 64;

/// Read-only inspection tool producing a compact Tree-sitter repository symbol map.
#[derive(Debug, Default)]
pub struct RepoMapTool;

impl RepoMapTool {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Tool for RepoMapTool {
    fn name(&self) -> &str {
        "repo_map"
    }

    fn description(&self) -> &str {
        "Compact Tree-sitter symbol map of the workspace, ranked for an optional query."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Optional keywords, symbol names, or file paths to prioritize."
                },
                "max_tokens": {
                    "type": "integer",
                    "minimum": 64,
                    "maximum": 1024,
                    "description": "Maximum token budget for the returned symbol map (default: 512)."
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
        if cancel.is_cancelled() {
            return Err(OrnessError::Cancelled);
        }

        let query = args
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let max_tokens = args
            .get("max_tokens")
            .and_then(Value::as_u64)
            .map(|n| (n as u32).clamp(MIN_ALLOWED_TOKENS, MAX_ALLOWED_TOKENS))
            .unwrap_or(DEFAULT_MAX_TOKENS);

        let policy = ctx.policy.clone();
        let tool_name = self.name().to_string();

        tokio::task::spawn_blocking(move || {
            if cancel.is_cancelled() {
                return Err(OrnessError::Cancelled);
            }
            let index = RepoIndex::build(&policy, &IndexConfig::default())?;
            if cancel.is_cancelled() {
                return Err(OrnessError::Cancelled);
            }
            let selection = select_relevant_context(
                &index,
                &query,
                max_tokens,
                &SelectionConfig::default(),
                Some(&policy),
            );
            let content = if selection.rendered.is_empty() {
                "Workspace contains no indexable source files.".to_string()
            } else {
                selection.rendered.clone()
            };
            let summary = format!(
                "{} of {} file(s), {} symbol(s), ~{} tok",
                selection.selected_files.len(),
                selection.total_indexed_files,
                selection.total_indexed_symbols,
                selection.estimated_tokens
            );
            Ok(ToolOutput {
                tool_name,
                summary,
                content,
                data: json!({
                    "query": query,
                    "indexed_files": selection.total_indexed_files,
                    "total_symbols": selection.total_indexed_symbols,
                    "selected_files": selection.selected_files,
                    "estimated_tokens": selection.estimated_tokens,
                    "budget_tokens": selection.budget_tokens,
                    "truncated": selection.truncated,
                }),
                truncated: selection.truncated,
                duration_ms: 0,
            })
        })
        .await
        .map_err(|e| OrnessError::ToolExecution {
            tool: self.name().to_string(),
            message: format!("repo_map task failed: {e}"),
        })?
    }
}
