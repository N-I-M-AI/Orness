use std::collections::{BTreeSet, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use async_trait::async_trait;
use orness_core::{OrnessError, PermissionMode, Result, ToolAccess};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

/// User or handler decision responding to an [`ApprovalRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    AllowOnce,
    AllowSession,
    Deny,
}

impl fmt::Display for ApprovalDecision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AllowOnce => f.write_str("allow_once"),
            Self::AllowSession => f.write_str("allow_session"),
            Self::Deny => f.write_str("deny"),
        }
    }
}

/// Structured approval request presented before executing a gated mutation or command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub id: String,
    pub tool_name: String,
    pub access: ToolAccess,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_preview: Option<String>,
    pub destructive: bool,
    pub session_scope: String,
}

/// Outcome of evaluating an [`ApprovalRequest`] against the active [`PermissionPolicy`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyCheck {
    Allowed { via_session: bool },
    RequiresApproval,
    Denied { reason: String },
}

/// Proof token authorizing execution of a single tool invocation.
///
/// Fields are private so grants can only be issued by [`PermissionPolicy`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionGrant {
    tool_name: String,
    access: ToolAccess,
    allows_destructive: bool,
    decision: ApprovalDecision,
}

impl PermissionGrant {
    pub fn tool_name(&self) -> &str {
        &self.tool_name
    }

    pub fn access(&self) -> ToolAccess {
        self.access
    }

    pub fn allows_destructive(&self) -> bool {
        self.allows_destructive
    }

    pub fn decision(&self) -> ApprovalDecision {
        self.decision
    }

    /// Returns `true` when this grant covers the requested tool, access class, and destructiveness.
    pub fn matches(&self, tool_name: &str, access: ToolAccess, destructive: bool) -> bool {
        self.tool_name == tool_name
            && self.access == access
            && (!destructive || self.allows_destructive)
    }
}

/// Pluggable handler responsible for asking a user (or test double) to approve a gated operation.
#[async_trait]
pub trait ApprovalHandler: Send + Sync + fmt::Debug {
    async fn request_approval(
        &self,
        request: &ApprovalRequest,
        cancel: CancellationToken,
    ) -> Result<ApprovalDecision>;
}

/// Non-interactive approval handler that fails closed by denying every request.
#[derive(Debug, Default)]
pub struct DenyAllApprovalHandler;

#[async_trait]
impl ApprovalHandler for DenyAllApprovalHandler {
    async fn request_approval(
        &self,
        _request: &ApprovalRequest,
        _cancel: CancellationToken,
    ) -> Result<ApprovalDecision> {
        Ok(ApprovalDecision::Deny)
    }
}

/// Approval handler returning a fixed decision (intended for tests or controlled callers).
#[derive(Debug, Clone, Copy)]
pub struct AutoApproveHandler {
    pub decision: ApprovalDecision,
}

impl AutoApproveHandler {
    pub fn new(decision: ApprovalDecision) -> Self {
        Self { decision }
    }
}

#[async_trait]
impl ApprovalHandler for AutoApproveHandler {
    async fn request_approval(
        &self,
        _request: &ApprovalRequest,
        cancel: CancellationToken,
    ) -> Result<ApprovalDecision> {
        if cancel.is_cancelled() {
            return Err(OrnessError::Cancelled);
        }
        Ok(self.decision)
    }
}

/// Deterministic approval handler for tests that replays queued decisions and records requests.
#[derive(Debug, Clone, Default)]
pub struct ScriptedApprovalHandler {
    decisions: Arc<Mutex<VecDeque<ApprovalDecision>>>,
    recorded: Arc<Mutex<Vec<ApprovalRequest>>>,
}

impl ScriptedApprovalHandler {
    pub fn new(decisions: impl IntoIterator<Item = ApprovalDecision>) -> Self {
        Self {
            decisions: Arc::new(Mutex::new(decisions.into_iter().collect())),
            recorded: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Returns all approval requests seen by this handler so far.
    pub fn recorded_requests(&self) -> Vec<ApprovalRequest> {
        self.recorded
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }
}

#[async_trait]
impl ApprovalHandler for ScriptedApprovalHandler {
    async fn request_approval(
        &self,
        request: &ApprovalRequest,
        cancel: CancellationToken,
    ) -> Result<ApprovalDecision> {
        if cancel.is_cancelled() {
            return Err(OrnessError::Cancelled);
        }
        if let Ok(mut rec) = self.recorded.lock() {
            rec.push(request.clone());
        }
        let decision = self
            .decisions
            .lock()
            .ok()
            .and_then(|mut q| q.pop_front())
            .unwrap_or(ApprovalDecision::Deny);
        Ok(decision)
    }
}

#[derive(Debug)]
struct PermissionState {
    mode: PermissionMode,
    session_grants: BTreeSet<String>,
}

/// Application-layer permission policy enforcing `read-only`, `review`, and `workspace-auto`.
#[derive(Debug)]
pub struct PermissionPolicy {
    state: RwLock<PermissionState>,
    next_id: AtomicU64,
}

impl Default for PermissionPolicy {
    fn default() -> Self {
        Self::new(PermissionMode::Review)
    }
}

impl PermissionPolicy {
    /// Creates a policy enforcing the specified [`PermissionMode`].
    pub fn new(mode: PermissionMode) -> Self {
        Self {
            state: RwLock::new(PermissionState {
                mode,
                session_grants: BTreeSet::new(),
            }),
            next_id: AtomicU64::new(1),
        }
    }

    /// Returns the active [`PermissionMode`].
    pub fn mode(&self) -> PermissionMode {
        self.state
            .read()
            .map(|s| s.mode)
            .unwrap_or(PermissionMode::ReadOnly)
    }

    /// Updates the active mode; switching to `ReadOnly` clears all cached session grants.
    pub fn set_mode(&self, mode: PermissionMode) {
        if let Ok(mut state) = self.state.write() {
            state.mode = mode;
            if mode == PermissionMode::ReadOnly {
                state.session_grants.clear();
            }
        }
    }

    /// Returns a snapshot of cached non-destructive session grant scopes.
    pub fn session_grants(&self) -> Vec<String> {
        self.state
            .read()
            .map(|s| s.session_grants.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Clears all cached session approvals.
    pub fn clear_session_grants(&self) {
        if let Ok(mut state) = self.state.write() {
            state.session_grants.clear();
        }
    }

    /// Generates a monotonically increasing request identifier for approval tracking.
    pub fn next_request_id(&self) -> String {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        format!("apr-{id}")
    }

    /// Evaluates whether `req` is allowed immediately, requires approval, or is denied.
    pub fn evaluate(&self, req: &ApprovalRequest) -> PolicyCheck {
        if req.access == ToolAccess::ReadOnly && !req.destructive {
            return PolicyCheck::Allowed { via_session: false };
        }

        let Ok(state) = self.state.read() else {
            return PolicyCheck::Denied {
                reason: "permission state lock poisoned".to_string(),
            };
        };

        match state.mode {
            PermissionMode::ReadOnly => PolicyCheck::Denied {
                reason: format!(
                    "operation '{}' ({}) is disabled in read-only mode",
                    req.tool_name, req.access
                ),
            },
            PermissionMode::Review => {
                if !req.destructive && state.session_grants.contains(&req.session_scope) {
                    PolicyCheck::Allowed { via_session: true }
                } else {
                    PolicyCheck::RequiresApproval
                }
            }
            PermissionMode::WorkspaceAuto => {
                if req.destructive {
                    PolicyCheck::RequiresApproval
                } else if req.session_scope.starts_with("mcp-gated:") {
                    if state.session_grants.contains(&req.session_scope) {
                        PolicyCheck::Allowed { via_session: true }
                    } else {
                        PolicyCheck::RequiresApproval
                    }
                } else {
                    PolicyCheck::Allowed { via_session: false }
                }
            }
        }
    }

    /// Issues an authorization grant for a non-mutating read-only tool invocation.
    pub fn grant_readonly(&self, tool_name: impl Into<String>) -> PermissionGrant {
        PermissionGrant {
            tool_name: tool_name.into(),
            access: ToolAccess::ReadOnly,
            allows_destructive: false,
            decision: ApprovalDecision::AllowOnce,
        }
    }

    /// Enforces `req` against the active mode, invoking `handler` only when approval is required.
    pub async fn authorize(
        &self,
        req: &ApprovalRequest,
        handler: &dyn ApprovalHandler,
        cancel: CancellationToken,
    ) -> Result<PermissionGrant> {
        if cancel.is_cancelled() {
            return Err(OrnessError::Cancelled);
        }

        match self.evaluate(req) {
            PolicyCheck::Allowed { via_session } => Ok(PermissionGrant {
                tool_name: req.tool_name.clone(),
                access: req.access,
                allows_destructive: false,
                decision: if via_session {
                    ApprovalDecision::AllowSession
                } else {
                    ApprovalDecision::AllowOnce
                },
            }),
            PolicyCheck::Denied { reason } => Err(OrnessError::PermissionDenied {
                action: req.tool_name.clone(),
                mode: self.mode(),
                reason,
            }),
            PolicyCheck::RequiresApproval => {
                let decision = handler.request_approval(req, cancel).await?;
                match decision {
                    ApprovalDecision::Deny => Err(OrnessError::ApprovalDenied {
                        action: req.tool_name.clone(),
                        reason: format!("user denied '{}'", req.summary),
                    }),
                    ApprovalDecision::AllowOnce => Ok(PermissionGrant {
                        tool_name: req.tool_name.clone(),
                        access: req.access,
                        allows_destructive: req.destructive,
                        decision: ApprovalDecision::AllowOnce,
                    }),
                    ApprovalDecision::AllowSession => {
                        // Destructive actions are never cached as session-wide grants.
                        if !req.destructive {
                            if let Ok(mut state) = self.state.write() {
                                state.session_grants.insert(req.session_scope.clone());
                            }
                        }
                        Ok(PermissionGrant {
                            tool_name: req.tool_name.clone(),
                            access: req.access,
                            allows_destructive: req.destructive,
                            decision: if req.destructive {
                                ApprovalDecision::AllowOnce
                            } else {
                                ApprovalDecision::AllowSession
                            },
                        })
                    }
                }
            }
        }
    }
}
