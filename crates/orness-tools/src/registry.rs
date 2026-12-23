use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::time::Instant;

use orness_core::{OrnessError, Result, ToolDefinition, estimate_tokens};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tracing::debug;

use crate::limits::truncate_utf8_bytes;
use crate::schema::validate_arguments;
use crate::tools::{FindFilesTool, ListDirectoryTool, ReadFileTool, SearchCodeTool};
use crate::traits::{Tool, ToolContext, ToolOutput};

/// Typed registry managing authorized ORNESS tools, validation, timeouts, and output caps.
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

    /// Renders a concise tool catalog sized for small-model system prompts.
    pub fn render_compact_prompt(&self, max_tokens: u32) -> String {
        let mut out = String::new();
        for tool in self.tools.values() {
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

    /// Validates, executes, times out, and bounds the output of a registered tool.
    pub async fn execute(
        &self,
        name: &str,
        args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        let tool = self.get(name).ok_or_else(|| OrnessError::ToolNotFound {
            name: name.to_string(),
        })?;

        if cancel.is_cancelled() {
            return Err(OrnessError::Cancelled);
        }

        validate_arguments(tool.name(), &tool.parameters_schema(), &args)?;

        let started = Instant::now();
        let timeout_dur = ctx.limits.execution_timeout;
        let child_cancel = cancel.child_token();

        let exec_res = tokio::select! {
            _ = cancel.cancelled() => {
                child_cancel.cancel();
                return Err(OrnessError::Cancelled);
            }
            timed = tokio::time::timeout(timeout_dur, tool.execute(args, ctx, child_cancel.clone())) => {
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
        let (bounded, was_truncated) =
            truncate_utf8_bytes(&output.content, ctx.limits.max_output_bytes);
        output.content = bounded;
        output.truncated = output.truncated || was_truncated;
        output.duration_ms = started.elapsed().as_millis() as u64;

        debug!(
            tool = %output.tool_name,
            truncated = output.truncated,
            duration_ms = output.duration_ms,
            "tool execution completed"
        );
        Ok(output)
    }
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
            props
                .iter()
                .map(|(key, val)| {
                    let kind = val.get("type").and_then(Value::as_str).unwrap_or("any");
                    let opt = if required.contains(&key.as_str()) {
                        ""
                    } else {
                        "?"
                    };
                    format!("{key}{opt}: {kind}")
                })
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();

    format!("- {}({params}): {}", tool.name(), tool.description())
}
