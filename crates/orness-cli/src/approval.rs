use std::fmt;
use std::io::{self, BufRead, Write};
use std::sync::Arc;

use async_trait::async_trait;
use orness_core::{OrnessError, Result};
use orness_security::{ApprovalDecision, ApprovalHandler, ApprovalRequest, redact_secrets};
use tokio::sync::{Mutex, mpsc};
use tokio_util::sync::CancellationToken;

use crate::theme::Theme;

enum InputSource {
    Stdin,
    Channel(Arc<Mutex<mpsc::UnboundedReceiver<Option<String>>>>),
}

impl fmt::Debug for InputSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stdin => f.write_str("Stdin"),
            Self::Channel(_) => f.write_str("Channel"),
        }
    }
}

/// Interactive terminal approval prompt rendering unified diffs or command previews to stderr
/// and reading user decisions without racing the REPL's stdin reader thread.
#[derive(Debug)]
pub struct TerminalApprovalHandler {
    source: InputSource,
    theme: Theme,
}

impl TerminalApprovalHandler {
    /// Reads approval lines directly from stdin (used for single-shot CLI invocations).
    pub fn from_stdin(theme: Theme) -> Self {
        Self {
            source: InputSource::Stdin,
            theme,
        }
    }

    /// Reads approval lines from the interactive REPL's shared input channel.
    pub fn from_channel(
        rx: Arc<Mutex<mpsc::UnboundedReceiver<Option<String>>>>,
        theme: Theme,
    ) -> Self {
        Self {
            source: InputSource::Channel(rx),
            theme,
        }
    }

    fn render_prompt(&self, request: &ApprovalRequest) {
        let mut stderr = io::stderr();
        let header = if request.destructive {
            self.theme.err("⚠ [DESTRUCTIVE APPROVAL REQUIRED]")
        } else {
            self.theme.warn("? [APPROVAL REQUIRED]")
        };
        let _ = writeln!(
            stderr,
            "\n{header} {} ({})",
            self.theme.text(&request.tool_name),
            self.theme.muted(&format!("{}", request.access))
        );
        let _ = writeln!(stderr, "  {}", redact_secrets(&request.summary));
        if let Some(target) = &request.target {
            let _ = writeln!(
                stderr,
                "  target: {}",
                self.theme.muted(&redact_secrets(target))
            );
        }
        if let Some(cmd) = &request.command_preview {
            let _ = writeln!(
                stderr,
                "  {}",
                self.theme.violet(&format!("$ {}", redact_secrets(cmd)))
            );
        }
        if let Some(diff) = &request.diff_preview {
            for line in diff.lines() {
                let painted = if line.starts_with('+') && !line.starts_with("+++") {
                    self.theme.ok(line)
                } else if line.starts_with('-') && !line.starts_with("---") {
                    self.theme.err(line)
                } else if line.starts_with("@@") {
                    self.theme.violet(line)
                } else {
                    self.theme.muted(line)
                };
                let _ = writeln!(stderr, "  {painted}");
            }
        }

        let choices = if request.destructive {
            "[y] allow once / [n] deny (default: deny): "
        } else {
            "[y] allow once / [s] allow session / [n] deny (default: deny): "
        };
        let _ = write!(stderr, "  {choices}");
        let _ = stderr.flush();
    }

    async fn read_line_cancellable(&self, cancel: CancellationToken) -> Result<Option<String>> {
        match &self.source {
            InputSource::Stdin => {
                let read_task = tokio::task::spawn_blocking(|| {
                    let stdin = io::stdin();
                    let mut line = String::new();
                    match stdin.lock().read_line(&mut line) {
                        Ok(0) => Ok(None),
                        Ok(_) => Ok(Some(line)),
                        Err(e) => Err(e),
                    }
                });
                tokio::select! {
                    _ = cancel.cancelled() => Err(OrnessError::Cancelled),
                    joined = read_task => match joined {
                        Ok(Ok(opt)) => Ok(opt),
                        Ok(Err(_)) | Err(_) => Ok(None),
                    }
                }
            }
            InputSource::Channel(rx_mutex) => {
                let mut guard = rx_mutex.lock().await;
                tokio::select! {
                    _ = cancel.cancelled() => Err(OrnessError::Cancelled),
                    msg = guard.recv() => Ok(msg.flatten()),
                }
            }
        }
    }
}

#[async_trait]
impl ApprovalHandler for TerminalApprovalHandler {
    async fn request_approval(
        &self,
        request: &ApprovalRequest,
        cancel: CancellationToken,
    ) -> Result<ApprovalDecision> {
        if cancel.is_cancelled() {
            return Err(OrnessError::Cancelled);
        }
        self.render_prompt(request);
        let Some(raw) = self.read_line_cancellable(cancel).await? else {
            let _ = writeln!(io::stderr(), "{}", self.theme.warn("  [eof -> denied]"));
            return Ok(ApprovalDecision::Deny);
        };
        let decision = parse_approval_input(&raw, request.destructive);
        Ok(decision)
    }
}

/// Parses interactive approval responses, failing closed to [`ApprovalDecision::Deny`].
pub fn parse_approval_input(raw: &str, destructive: bool) -> ApprovalDecision {
    match raw.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" | "once" => ApprovalDecision::AllowOnce,
        "s" | "session" | "allow-session" if !destructive => ApprovalDecision::AllowSession,
        _ => ApprovalDecision::Deny,
    }
}
