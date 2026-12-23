use std::sync::Arc;

use async_trait::async_trait;
use orness_core::{OrnessError, Result, ToolAccess};
use orness_security::{ApprovalRequest, PermissionGrant};
use orness_terminal::{CommandRequest, TerminalRunner};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::traits::{Tool, ToolContext, ToolOutput};

/// Managed shell command tool enforcing workspace `cwd`, timeouts, cancellation, and secret redaction.
#[derive(Debug, Default)]
pub struct RunCommandTool;

impl RunCommandTool {
    pub fn new() -> Self {
        Self
    }

    fn build_request(&self, args: &Value) -> Result<CommandRequest> {
        let command = args
            .get("command")
            .and_then(Value::as_str)
            .ok_or_else(|| OrnessError::ToolValidation {
                tool: self.name().to_string(),
                message: "missing required string parameter 'command'".to_string(),
            })?
            .to_string();
        let cwd = args
            .get("cwd")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let timeout_secs = args.get("timeout_secs").and_then(Value::as_u64);
        Ok(CommandRequest {
            command,
            cwd,
            timeout_secs,
        })
    }

    fn runner(ctx: &ToolContext) -> TerminalRunner {
        TerminalRunner::new(
            Arc::clone(&ctx.policy),
            ctx.terminal_config.clone(),
            Arc::clone(&ctx.redactor),
        )
    }
}

#[async_trait]
impl Tool for RunCommandTool {
    fn name(&self) -> &str {
        "run_command"
    }

    fn description(&self) -> &str {
        "Run shell command inside workspace."
    }

    fn access(&self) -> ToolAccess {
        ToolAccess::Execute
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "command": { "type": "string", "minLength": 1 },
                "cwd": { "type": "string" },
                "timeout_secs": { "type": "integer", "minimum": 1, "maximum": 120 }
            },
            "required": ["command"],
            "additionalProperties": false
        })
    }

    async fn prepare_approval(
        &self,
        args: &Value,
        ctx: &ToolContext,
    ) -> Result<Option<ApprovalRequest>> {
        let req = self.build_request(args)?;
        let approval = Self::runner(ctx).prepare_approval(&req, &ctx.permission_policy)?;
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
                reason: "missing valid execute permission grant".to_string(),
            });
        };
        let req = self.build_request(&args)?;
        let out = Self::runner(ctx)
            .run_authorized(&req, grant, cancel)
            .await?;

        let exit_str = out
            .exit_code
            .map(|c| c.to_string())
            .unwrap_or_else(|| "signal".to_string());
        let summary = format!("exit {exit_str} in {}ms (cwd={})", out.duration_ms, out.cwd);

        let mut content = format!(
            "$ {}\nexit: {exit_str} ({}ms)\n",
            out.command, out.duration_ms
        );
        if !out.stdout.is_empty() {
            content.push_str("--- stdout ---\n");
            content.push_str(&out.stdout);
            if !out.stdout.ends_with('\n') {
                content.push('\n');
            }
        }
        if !out.stderr.is_empty() {
            content.push_str("--- stderr ---\n");
            content.push_str(&out.stderr);
            if !out.stderr.ends_with('\n') {
                content.push('\n');
            }
        }

        let truncated = out.stdout_truncated || out.stderr_truncated;
        Ok(ToolOutput {
            tool_name: self.name().to_string(),
            summary,
            content,
            data: json!({
                "command": out.command,
                "cwd": out.cwd,
                "exit_code": out.exit_code,
                "success": out.success,
                "stdout": out.stdout,
                "stderr": out.stderr,
                "stdout_truncated": out.stdout_truncated,
                "stderr_truncated": out.stderr_truncated,
                "duration_ms": out.duration_ms,
                "redactions": out.redactions
            }),
            truncated,
            duration_ms: out.duration_ms,
        })
    }

    async fn execute(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        let req = self.build_request(&args)?;
        let approval = Self::runner(ctx).prepare_approval(&req, &ctx.permission_policy)?;
        let grant = ctx
            .permission_policy
            .authorize(&approval, ctx.approval_handler.as_ref(), cancel.clone())
            .await?;
        self.execute_with_grant(args, ctx, Some(&grant), cancel)
            .await
    }
}
