use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use orness_core::{OrnessError, Result, TerminalConfig, ToolAccess, truncate_utf8_bytes};
use orness_security::{
    ApprovalHandler, ApprovalRequest, PermissionGrant, PermissionPolicy, SecretRedactor,
    WorkspacePolicy,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;
use tracing::debug;

use crate::safety::detect_destructive_command;

const KILL_GRACE_MS: u64 = 300;
const PIPE_DRAIN_GRACE_MS: u64 = 50;
const READ_CHUNK_BYTES: usize = 4_096;

/// Input specification for a managed terminal command execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandRequest {
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

/// Bounded, redacted result returned after a managed command terminates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandOutput {
    pub command: String,
    pub cwd: String,
    pub exit_code: Option<i32>,
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
    pub duration_ms: u64,
    pub redactions: usize,
}

/// Executes commands inside the workspace with timeouts, cancellation, output caps, and secret redaction.
///
/// Enforces application-layer permission checks and workspace `cwd` validation; does NOT provide
/// OS-level sandboxing (seccomp/Seatbelt/containers).
#[derive(Debug, Clone)]
pub struct TerminalRunner {
    workspace: Arc<WorkspacePolicy>,
    config: TerminalConfig,
    redactor: Arc<SecretRedactor>,
}

impl TerminalRunner {
    /// Creates a new runner scoped to `workspace`.
    pub fn new(
        workspace: Arc<WorkspacePolicy>,
        config: TerminalConfig,
        redactor: Arc<SecretRedactor>,
    ) -> Self {
        Self {
            workspace,
            config,
            redactor,
        }
    }

    /// Validates command parameters and constructs a redacted [`ApprovalRequest`].
    pub fn prepare_approval(
        &self,
        req: &CommandRequest,
        policy: &PermissionPolicy,
    ) -> Result<ApprovalRequest> {
        let cmd = validate_command(&req.command)?;
        let resolved_cwd = self.workspace.resolve_directory_path(req.cwd.as_deref())?;
        let destructive_reason = detect_destructive_command(cmd);
        let redacted_cmd = self.redactor.redact(cmd);
        let cwd_display = resolved_cwd.relative_display();
        let prefix = cmd.split_whitespace().next().unwrap_or("cmd");
        let scope = format!("execute:{cwd_display}:{prefix}");
        let summary = match destructive_reason {
            Some(reason) => format!("run DESTRUCTIVE command ({reason}) in '{cwd_display}'"),
            None => format!("run command in '{cwd_display}': {redacted_cmd}"),
        };

        Ok(ApprovalRequest {
            id: policy.next_request_id(),
            tool_name: "run_command".to_string(),
            access: ToolAccess::Execute,
            summary,
            target: Some(cwd_display),
            diff_preview: None,
            command_preview: Some(redacted_cmd),
            destructive: destructive_reason.is_some(),
            session_scope: scope,
        })
    }

    /// Authorizes `req` against `policy` and `handler`, then executes it.
    pub async fn run(
        &self,
        req: &CommandRequest,
        policy: &PermissionPolicy,
        handler: &dyn ApprovalHandler,
        cancel: CancellationToken,
    ) -> Result<CommandOutput> {
        let approval_req = self.prepare_approval(req, policy)?;
        let grant = policy
            .authorize(&approval_req, handler, cancel.clone())
            .await?;
        self.run_authorized(req, &grant, cancel).await
    }

    /// Executes `req` using an existing [`PermissionGrant`] issued by [`PermissionPolicy`].
    pub async fn run_authorized(
        &self,
        req: &CommandRequest,
        grant: &PermissionGrant,
        cancel: CancellationToken,
    ) -> Result<CommandOutput> {
        let cmd_str = validate_command(&req.command)?;
        let destructive = detect_destructive_command(cmd_str).is_some();
        if !grant.matches("run_command", ToolAccess::Execute, destructive) {
            return Err(OrnessError::PermissionDenied {
                action: "run_command".to_string(),
                mode: orness_core::PermissionMode::Review,
                reason: "grant does not cover this command execution".to_string(),
            });
        }

        let resolved_cwd = self.workspace.resolve_directory_path(req.cwd.as_deref())?;
        let cwd_display = resolved_cwd.relative_display();

        let timeout_secs = req
            .timeout_secs
            .unwrap_or(self.config.default_timeout_secs)
            .clamp(1, self.config.max_timeout_secs.max(1));
        let timeout_dur = Duration::from_secs(timeout_secs);
        let raw_cap = self.config.max_output_bytes.saturating_mul(4).max(32_768);

        let mut command = build_shell_command(cmd_str, self.config.shell.as_deref());
        command
            .current_dir(&resolved_cwd.absolute)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let started = Instant::now();
        let mut child = command.spawn().map_err(|e| OrnessError::CommandExecution {
            command: self.redactor.redact(cmd_str),
            message: format!("failed to spawn process: {e}"),
        })?;

        let stdout_task = child
            .stdout
            .take()
            .map(|stdout| tokio::spawn(read_stream_bounded(stdout, raw_cap)));
        let stderr_task = child
            .stderr
            .take()
            .map(|stderr| tokio::spawn(read_stream_bounded(stderr, raw_cap)));

        let wait_result = tokio::select! {
            _ = cancel.cancelled() => {
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_millis(KILL_GRACE_MS), child.wait()).await;
                abort_reader_task(stdout_task).await;
                abort_reader_task(stderr_task).await;
                return Err(OrnessError::Cancelled);
            }
            timed = tokio::time::timeout(timeout_dur, child.wait()) => {
                match timed {
                    Ok(status_res) => status_res,
                    Err(_) => {
                        let _ = child.start_kill();
                        let _ = tokio::time::timeout(Duration::from_millis(KILL_GRACE_MS), child.wait()).await;
                        abort_reader_task(stdout_task).await;
                        abort_reader_task(stderr_task).await;
                        return Err(OrnessError::Timeout {
                            secs: timeout_secs,
                            context: format!("command '{}'", self.redactor.redact(cmd_str)),
                        });
                    }
                }
            }
        };

        let status = wait_result.map_err(|e| OrnessError::CommandExecution {
            command: self.redactor.redact(cmd_str),
            message: format!("failed waiting for process: {e}"),
        })?;

        let (stdout_raw, stdout_raw_cut) = collect_reader_task(stdout_task).await;
        let (stderr_raw, stderr_raw_cut) = collect_reader_task(stderr_task).await;

        let stdout_decoded = String::from_utf8_lossy(&stdout_raw);
        let stderr_decoded = String::from_utf8_lossy(&stderr_raw);

        let (stdout_redacted, stdout_redactions) = self.redactor.redact_with_count(&stdout_decoded);
        let (stderr_redacted, stderr_redactions) = self.redactor.redact_with_count(&stderr_decoded);

        let (stdout_final, stdout_cut) =
            truncate_utf8_bytes(&stdout_redacted, self.config.max_output_bytes);
        let (stderr_final, stderr_cut) =
            truncate_utf8_bytes(&stderr_redacted, self.config.max_output_bytes);

        let duration_ms = started.elapsed().as_millis() as u64;
        let exit_code = status.code();
        let success = status.success();
        let redactions = stdout_redactions.saturating_add(stderr_redactions);

        debug!(
            cwd = %cwd_display,
            exit_code = ?exit_code,
            duration_ms,
            redactions,
            stdout_truncated = stdout_raw_cut || stdout_cut,
            stderr_truncated = stderr_raw_cut || stderr_cut,
            "managed command finished"
        );

        Ok(CommandOutput {
            command: self.redactor.redact(cmd_str),
            cwd: cwd_display,
            exit_code,
            success,
            stdout: stdout_final,
            stderr: stderr_final,
            stdout_truncated: stdout_raw_cut || stdout_cut,
            stderr_truncated: stderr_raw_cut || stderr_cut,
            duration_ms,
            redactions,
        })
    }
}

fn validate_command(raw: &str) -> Result<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(OrnessError::InvalidArgument(
            "command must not be empty".to_string(),
        ));
    }
    if trimmed.contains('\0') {
        return Err(OrnessError::InvalidArgument(
            "command must not contain NUL bytes".to_string(),
        ));
    }
    Ok(trimmed)
}

fn build_shell_command(cmd_str: &str, shell_override: Option<&str>) -> Command {
    if let Some(shell) = shell_override.filter(|s| !s.trim().is_empty()) {
        let mut command = Command::new(shell);
        if cfg!(windows) && shell.to_ascii_lowercase().contains("cmd") {
            command.arg("/C").arg(cmd_str);
        } else {
            command.arg("-c").arg(cmd_str);
        }
        return command;
    }

    if cfg!(windows) {
        let mut command = Command::new("cmd");
        command.arg("/C").arg(cmd_str);
        command
    } else {
        let mut command = Command::new("sh");
        command.arg("-c").arg(cmd_str);
        command
    }
}

async fn read_stream_bounded<R: AsyncRead + Unpin>(
    mut reader: R,
    raw_cap: usize,
) -> (Vec<u8>, bool) {
    let mut captured = Vec::new();
    let mut truncated = false;
    let mut buf = [0_u8; READ_CHUNK_BYTES];

    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if captured.len() < raw_cap {
                    let remaining = raw_cap - captured.len();
                    let take = n.min(remaining);
                    captured.extend_from_slice(&buf[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
        }
    }

    (captured, truncated)
}

async fn collect_reader_task(
    task: Option<tokio::task::JoinHandle<(Vec<u8>, bool)>>,
) -> (Vec<u8>, bool) {
    let Some(mut handle) = task else {
        return (Vec::new(), false);
    };
    match tokio::time::timeout(Duration::from_millis(PIPE_DRAIN_GRACE_MS), &mut handle).await {
        Ok(Ok(pair)) => pair,
        Ok(Err(_)) => (Vec::new(), false),
        Err(_) => {
            handle.abort();
            (Vec::new(), true)
        }
    }
}

async fn abort_reader_task(task: Option<tokio::task::JoinHandle<(Vec<u8>, bool)>>) {
    let Some(mut handle) = task else {
        return;
    };
    if tokio::time::timeout(Duration::from_millis(PIPE_DRAIN_GRACE_MS), &mut handle)
        .await
        .is_err()
    {
        handle.abort();
    }
}
