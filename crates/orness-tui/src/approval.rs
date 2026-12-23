use std::fmt;

use async_trait::async_trait;
use orness_core::{OrnessError, Result};
use orness_security::{ApprovalDecision, ApprovalHandler, ApprovalRequest};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

/// Approval prompt forwarded from the async agent engine to the TUI event loop.
pub struct PendingApproval {
    pub request: ApprovalRequest,
    respond: Option<oneshot::Sender<ApprovalDecision>>,
}

impl fmt::Debug for PendingApproval {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingApproval")
            .field("request", &self.request)
            .field("pending", &self.respond.is_some())
            .finish()
    }
}

impl PendingApproval {
    /// Creates a pending approval pair for tests or channel wiring.
    pub fn pair(request: ApprovalRequest) -> (Self, oneshot::Receiver<ApprovalDecision>) {
        let (tx, rx) = oneshot::channel();
        (
            Self {
                request,
                respond: Some(tx),
            },
            rx,
        )
    }

    /// Resolves this approval request with a user decision.
    /// Destructive operations are never elevated to `AllowSession`.
    pub fn resolve(mut self, decision: ApprovalDecision) -> ApprovalDecision {
        let effective = if self.request.destructive && decision == ApprovalDecision::AllowSession {
            ApprovalDecision::Deny
        } else {
            decision
        };
        if let Some(tx) = self.respond.take() {
            let _ = tx.send(effective);
        }
        effective
    }
}

impl Drop for PendingApproval {
    fn drop(&mut self) {
        // Fail closed if dismissed or dropped without an explicit decision.
        if let Some(tx) = self.respond.take() {
            let _ = tx.send(ApprovalDecision::Deny);
        }
    }
}

/// Interactive modal state held by [`crate::TuiApp`] while awaiting user confirmation.
#[derive(Debug)]
pub struct ApprovalModalState {
    pub pending: PendingApproval,
    pub scroll: u16,
    pub notice: Option<String>,
}

impl ApprovalModalState {
    pub fn new(pending: PendingApproval) -> Self {
        Self {
            pending,
            scroll: 0,
            notice: None,
        }
    }

    pub fn scroll_down(&mut self, lines: u16) {
        self.scroll = self.scroll.saturating_add(lines);
    }

    pub fn scroll_up(&mut self, lines: u16) {
        self.scroll = self.scroll.saturating_sub(lines);
    }

    /// Consumes the modal state and delivers the chosen decision back to the awaiting task.
    pub fn finish(self, decision: ApprovalDecision) -> ApprovalDecision {
        self.pending.resolve(decision)
    }
}

/// Async channel-based [`ApprovalHandler`] wired into the Ratatui event loop so approval
/// modals never contend with raw-mode terminal input.
pub struct TuiApprovalHandler {
    tx: mpsc::UnboundedSender<PendingApproval>,
}

impl fmt::Debug for TuiApprovalHandler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TuiApprovalHandler").finish_non_exhaustive()
    }
}

impl TuiApprovalHandler {
    /// Creates a new handler sending approval requests onto `tx`.
    pub fn new(tx: mpsc::UnboundedSender<PendingApproval>) -> Self {
        Self { tx }
    }
}

#[async_trait]
impl ApprovalHandler for TuiApprovalHandler {
    async fn request_approval(
        &self,
        request: &ApprovalRequest,
        cancel: CancellationToken,
    ) -> Result<ApprovalDecision> {
        if cancel.is_cancelled() {
            return Err(OrnessError::Cancelled);
        }

        let (pending, rx) = PendingApproval::pair(request.clone());
        if self.tx.send(pending).is_err() {
            return Ok(ApprovalDecision::Deny);
        }

        tokio::select! {
            _ = cancel.cancelled() => Err(OrnessError::Cancelled),
            res = rx => match res {
                Ok(decision) => Ok(decision),
                Err(_) => Ok(ApprovalDecision::Deny),
            }
        }
    }
}
