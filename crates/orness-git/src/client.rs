use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use orness_core::{OrnessError, Result, ToolAccess, truncate_utf8_bytes};
use orness_security::{
    ApprovalHandler, ApprovalRequest, PermissionGrant, PermissionPolicy, SecretRedactor,
    WorkspacePolicy,
};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;
use tracing::debug;

use crate::types::{
    GitBranchAction, GitBranchInfo, GitCheckpoint, GitCommitEntry, GitCommitOutput,
    GitCommitRequest, GitDiffOutput, GitDiffRequest, GitLogOutput, GitLogRequest, GitStatus,
    RollbackMode, RollbackOutput,
};

const DEFAULT_GIT_TIMEOUT_SECS: u64 = 15;
const MAX_UNTRACKED_SNAPSHOT_BYTES: u64 = 256 * 1024;
const MAX_UNTRACKED_TOTAL_BYTES: u64 = 2 * 1024 * 1024;

/// Direct, shell-free Git wrapper enforcing workspace boundaries, secret redaction,
/// permission gating, and explicit destructive-operation approval.
#[derive(Debug, Clone)]
pub struct GitClient {
    workspace: Arc<WorkspacePolicy>,
    redactor: Arc<SecretRedactor>,
    timeout: Duration,
}

impl GitClient {
    /// Creates a new client rooted at `workspace`.
    pub fn new(workspace: Arc<WorkspacePolicy>, redactor: Arc<SecretRedactor>) -> Self {
        Self {
            workspace,
            redactor,
            timeout: Duration::from_secs(DEFAULT_GIT_TIMEOUT_SECS),
        }
    }

    /// Overrides the per-invocation `git` subprocess timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout.max(Duration::from_secs(1));
        self
    }

    /// Verifies that the workspace sits inside a Git repository.
    pub async fn ensure_git_repo(&self, cancel: CancellationToken) -> Result<String> {
        let out = self
            .run_git(&["rev-parse", "--show-toplevel"], cancel)
            .await?;
        let top = out.trim().to_string();
        if top.is_empty() {
            return Err(OrnessError::GitError {
                command: "rev-parse".to_string(),
                message: "workspace is not inside a git repository".to_string(),
            });
        }
        Ok(top)
    }

    /// Returns parsed working-tree status (read-only).
    pub async fn status(&self, cancel: CancellationToken) -> Result<GitStatus> {
        self.ensure_git_repo(cancel.clone()).await?;
        let raw = self
            .run_git(&["status", "--porcelain=v1", "-b"], cancel)
            .await?;
        Ok(parse_git_status(&raw))
    }

    /// Returns a bounded, secret-redacted diff (read-only).
    pub async fn diff(
        &self,
        req: &GitDiffRequest,
        cancel: CancellationToken,
    ) -> Result<GitDiffOutput> {
        self.ensure_git_repo(cancel.clone()).await?;
        let mut args = vec!["diff".to_string(), "--no-color".to_string()];
        if req.staged {
            args.push("--cached".to_string());
        }
        if let Some(target_ref) = req.target_ref.as_deref() {
            let clean = validate_ref_arg(target_ref)?;
            args.push(clean.to_string());
        }
        if let Some(path) = req.path.as_deref() {
            let resolved = self.workspace.resolve_git_pathspec(path)?;
            args.push("--".to_string());
            args.push(resolved.relative_display());
        }

        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let raw = self.run_git(&arg_refs, cancel).await?;
        let (additions, deletions) = count_diff_lines(&raw);
        let (redacted, redactions) = self.redactor.redact_with_count(&raw);
        let (bounded, truncated) = truncate_utf8_bytes(&redacted, req.max_bytes.max(256));

        Ok(GitDiffOutput {
            diff: bounded,
            additions,
            deletions,
            truncated,
            redactions,
        })
    }

    /// Returns structured recent commit entries (read-only).
    pub async fn log(
        &self,
        req: &GitLogRequest,
        cancel: CancellationToken,
    ) -> Result<GitLogOutput> {
        self.ensure_git_repo(cancel.clone()).await?;
        let limit = req.limit.clamp(1, 50);
        let format_arg = "--format=%H%x1f%h%x1f%an%x1f%aI%x1f%s%x1e";
        let max_arg = format!("-n{limit}");
        let mut args = vec!["log".to_string(), max_arg, format_arg.to_string()];
        if let Some(ref_name) = req.ref_name.as_deref() {
            let clean = validate_ref_arg(ref_name)?;
            args.push(clean.to_string());
        }
        if let Some(path) = req.path.as_deref() {
            let resolved = self.workspace.resolve_git_pathspec(path)?;
            args.push("--".to_string());
            args.push(resolved.relative_display());
        }
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let raw = self.run_git(&arg_refs, cancel).await?;
        let entries = parse_git_log(&raw, &self.redactor);
        Ok(GitLogOutput { entries })
    }

    /// Lists local branches (read-only).
    pub async fn list_branches(&self, cancel: CancellationToken) -> Result<Vec<GitBranchInfo>> {
        self.ensure_git_repo(cancel.clone()).await?;
        let raw = self
            .run_git(
                &[
                    "for-each-ref",
                    "--format=%(HEAD)\t%(refname:short)\t%(objectname:short)",
                    "refs/heads",
                ],
                cancel,
            )
            .await?;
        let mut branches = Vec::new();
        for line in raw.lines() {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() == 3 {
                branches.push(GitBranchInfo {
                    current: parts[0].trim() == "*",
                    name: parts[1].to_string(),
                    short_hash: parts[2].to_string(),
                });
            }
        }
        Ok(branches)
    }

    /// Builds an [`ApprovalRequest`] for a branch action (`List` returns `None`).
    pub fn prepare_branch_approval(
        &self,
        action: &GitBranchAction,
        policy: &PermissionPolicy,
    ) -> Result<Option<ApprovalRequest>> {
        match action {
            GitBranchAction::List => Ok(None),
            GitBranchAction::Create { name, checkout } => {
                let clean = validate_ref_arg(name)?;
                Ok(Some(ApprovalRequest {
                    id: policy.next_request_id(),
                    tool_name: "git_branch".to_string(),
                    access: ToolAccess::GitWrite,
                    summary: if *checkout {
                        format!("create and checkout branch '{clean}'")
                    } else {
                        format!("create branch '{clean}'")
                    },
                    target: Some(clean.to_string()),
                    diff_preview: None,
                    command_preview: Some(if *checkout {
                        format!("git checkout -b {clean}")
                    } else {
                        format!("git branch {clean}")
                    }),
                    destructive: false,
                    session_scope: "git:branch".to_string(),
                }))
            }
            GitBranchAction::Switch { name } => {
                let clean = validate_ref_arg(name)?;
                Ok(Some(ApprovalRequest {
                    id: policy.next_request_id(),
                    tool_name: "git_branch".to_string(),
                    access: ToolAccess::GitWrite,
                    summary: format!("switch to branch '{clean}'"),
                    target: Some(clean.to_string()),
                    diff_preview: None,
                    command_preview: Some(format!("git checkout {clean}")),
                    destructive: false,
                    session_scope: "git:branch".to_string(),
                }))
            }
            GitBranchAction::Delete { name, force } => {
                let clean = validate_ref_arg(name)?;
                Ok(Some(ApprovalRequest {
                    id: policy.next_request_id(),
                    tool_name: "git_branch".to_string(),
                    access: ToolAccess::GitWrite,
                    summary: if *force {
                        format!("FORCE delete branch '{clean}'")
                    } else {
                        format!("delete branch '{clean}'")
                    },
                    target: Some(clean.to_string()),
                    diff_preview: None,
                    command_preview: Some(format!(
                        "git branch {} {clean}",
                        if *force { "-D" } else { "-d" }
                    )),
                    destructive: *force,
                    session_scope: if *force {
                        format!("git:branch_force_delete:{clean}")
                    } else {
                        "git:branch".to_string()
                    },
                }))
            }
        }
    }

    /// Executes a branch action using an existing [`PermissionGrant`] (or `None` for `List`).
    pub async fn branch_authorized(
        &self,
        action: &GitBranchAction,
        grant: Option<&PermissionGrant>,
        cancel: CancellationToken,
    ) -> Result<Vec<GitBranchInfo>> {
        self.ensure_git_repo(cancel.clone()).await?;
        match action {
            GitBranchAction::List => self.list_branches(cancel).await,
            GitBranchAction::Create { name, checkout } => {
                require_grant(grant, "git_branch", ToolAccess::GitWrite, false)?;
                let clean = self.validate_branch_name(name, cancel.clone()).await?;
                if *checkout {
                    self.run_git(&["checkout", "-b", &clean], cancel.clone())
                        .await?;
                } else {
                    self.run_git(&["branch", &clean], cancel.clone()).await?;
                }
                self.list_branches(cancel).await
            }
            GitBranchAction::Switch { name } => {
                require_grant(grant, "git_branch", ToolAccess::GitWrite, false)?;
                let clean = validate_ref_arg(name)?;
                self.run_git(&["checkout", clean], cancel.clone()).await?;
                self.list_branches(cancel).await
            }
            GitBranchAction::Delete { name, force } => {
                require_grant(grant, "git_branch", ToolAccess::GitWrite, *force)?;
                let clean = validate_ref_arg(name)?;
                let flag = if *force { "-D" } else { "-d" };
                self.run_git(&["branch", flag, clean], cancel.clone())
                    .await?;
                self.list_branches(cancel).await
            }
        }
    }

    /// Permission-gated branch operation helper.
    pub async fn branch(
        &self,
        action: &GitBranchAction,
        policy: &PermissionPolicy,
        handler: &dyn ApprovalHandler,
        cancel: CancellationToken,
    ) -> Result<Vec<GitBranchInfo>> {
        let approval = self.prepare_branch_approval(action, policy)?;
        let grant = match approval {
            Some(req) => Some(policy.authorize(&req, handler, cancel.clone()).await?),
            None => None,
        };
        self.branch_authorized(action, grant.as_ref(), cancel).await
    }

    /// Builds an [`ApprovalRequest`] for a controlled commit.
    pub fn prepare_commit_approval(
        &self,
        req: &GitCommitRequest,
        policy: &PermissionPolicy,
    ) -> Result<ApprovalRequest> {
        let msg = req.message.trim();
        if msg.is_empty() {
            return Err(OrnessError::InvalidArgument(
                "commit message must not be empty".to_string(),
            ));
        }
        let mut checked_paths = Vec::with_capacity(req.paths.len());
        for raw_path in &req.paths {
            checked_paths.push(
                self.workspace
                    .resolve_git_pathspec(raw_path)?
                    .relative_display(),
            );
        }
        let target = if checked_paths.is_empty() {
            Some("staged changes".to_string())
        } else {
            Some(checked_paths.join(", "))
        };
        let redacted_msg = self.redactor.redact(msg);
        let preview = if checked_paths.is_empty() {
            format!("git commit -m \"{redacted_msg}\"")
        } else {
            format!(
                "git add -- {} && git commit -m \"{redacted_msg}\"",
                checked_paths.join(" ")
            )
        };
        Ok(ApprovalRequest {
            id: policy.next_request_id(),
            tool_name: "git_commit".to_string(),
            access: ToolAccess::GitWrite,
            summary: format!("commit changes: {redacted_msg}"),
            target,
            diff_preview: None,
            command_preview: Some(preview),
            destructive: false,
            session_scope: "git:commit".to_string(),
        })
    }

    /// Stages explicit non-sensitive paths (if given), checks staged files for secrets, and commits.
    pub async fn commit_authorized(
        &self,
        req: &GitCommitRequest,
        grant: &PermissionGrant,
        cancel: CancellationToken,
    ) -> Result<GitCommitOutput> {
        require_grant(Some(grant), "git_commit", ToolAccess::GitWrite, false)?;
        self.ensure_git_repo(cancel.clone()).await?;
        let msg = req.message.trim();
        if msg.is_empty() {
            return Err(OrnessError::InvalidArgument(
                "commit message must not be empty".to_string(),
            ));
        }

        if !req.paths.is_empty() {
            let mut add_args = vec!["add".to_string(), "--".to_string()];
            for raw_path in &req.paths {
                let resolved = self.workspace.resolve_git_pathspec(raw_path)?;
                add_args.push(resolved.relative_display());
            }
            let refs: Vec<&str> = add_args.iter().map(String::as_str).collect();
            self.run_git(&refs, cancel.clone()).await?;
        }

        let staged_raw = self
            .run_git(&["diff", "--cached", "--name-only"], cancel.clone())
            .await?;
        let staged_files: Vec<String> = staged_raw
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect();

        if staged_files.is_empty() {
            return Err(OrnessError::GitError {
                command: "commit".to_string(),
                message: "no staged changes to commit".to_string(),
            });
        }

        for file in &staged_files {
            if self.workspace.is_sensitive(Path::new(file)) {
                return Err(OrnessError::WorkspaceBoundary {
                    path: file.into(),
                    reason: "refusing to commit sensitive file".to_string(),
                });
            }
        }

        self.run_git(&["commit", "-m", msg], cancel.clone()).await?;
        let hash = self
            .run_git(&["rev-parse", "HEAD"], cancel.clone())
            .await?
            .trim()
            .to_string();
        let short_hash = hash.chars().take(7).collect();

        Ok(GitCommitOutput {
            hash,
            short_hash,
            message: self.redactor.redact(msg),
            files: staged_files,
        })
    }

    /// Permission-gated commit helper.
    pub async fn commit(
        &self,
        req: &GitCommitRequest,
        policy: &PermissionPolicy,
        handler: &dyn ApprovalHandler,
        cancel: CancellationToken,
    ) -> Result<GitCommitOutput> {
        let approval = self.prepare_commit_approval(req, policy)?;
        let grant = policy.authorize(&approval, handler, cancel.clone()).await?;
        self.commit_authorized(req, &grant, cancel).await
    }

    /// Builds an [`ApprovalRequest`] for creating a rollback checkpoint.
    pub fn prepare_checkpoint_approval(
        &self,
        label: Option<&str>,
        policy: &PermissionPolicy,
    ) -> ApprovalRequest {
        let label_clean = label
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("checkpoint");
        ApprovalRequest {
            id: policy.next_request_id(),
            tool_name: "git_checkpoint".to_string(),
            access: ToolAccess::GitWrite,
            summary: format!("create rollback checkpoint '{label_clean}'"),
            target: Some(label_clean.to_string()),
            diff_preview: None,
            command_preview: Some("git rev-parse HEAD && git stash create".to_string()),
            destructive: false,
            session_scope: "git:checkpoint".to_string(),
        }
    }

    /// Creates a non-destructive rollback checkpoint recording HEAD, dirty tracked state,
    /// and bounded snapshots of non-sensitive untracked files.
    pub async fn create_checkpoint_authorized(
        &self,
        label: Option<&str>,
        grant: &PermissionGrant,
        cancel: CancellationToken,
    ) -> Result<GitCheckpoint> {
        require_grant(Some(grant), "git_checkpoint", ToolAccess::GitWrite, false)?;
        self.ensure_git_repo(cancel.clone()).await?;
        let head_hash = self
            .run_git(&["rev-parse", "HEAD"], cancel.clone())
            .await?
            .trim()
            .to_string();
        let status = self.status(cancel.clone()).await?;
        let stash_raw = self
            .run_git(&["stash", "create", "orness-checkpoint"], cancel.clone())
            .await?;
        let stash_hash = (!stash_raw.trim().is_empty()).then(|| stash_raw.trim().to_string());

        let mut untracked_files = BTreeMap::new();
        let mut skipped_untracked = 0_usize;
        let mut total_bytes = 0_u64;

        for rel in &status.untracked {
            let Ok(resolved) = self.workspace.resolve_existing_path(rel) else {
                skipped_untracked = skipped_untracked.saturating_add(1);
                continue;
            };
            if !resolved.absolute.is_file() {
                skipped_untracked = skipped_untracked.saturating_add(1);
                continue;
            }
            let Ok(meta) = std::fs::metadata(&resolved.absolute) else {
                skipped_untracked = skipped_untracked.saturating_add(1);
                continue;
            };
            if meta.len() > MAX_UNTRACKED_SNAPSHOT_BYTES
                || total_bytes.saturating_add(meta.len()) > MAX_UNTRACKED_TOTAL_BYTES
            {
                skipped_untracked = skipped_untracked.saturating_add(1);
                continue;
            }
            if let Ok(bytes) = std::fs::read(&resolved.absolute) {
                total_bytes = total_bytes.saturating_add(bytes.len() as u64);
                untracked_files.insert(resolved.relative_display(), bytes);
            } else {
                skipped_untracked = skipped_untracked.saturating_add(1);
            }
        }

        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let short = head_hash.chars().take(7).collect::<String>();
        let label_clean = label
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("checkpoint")
            .to_string();

        Ok(GitCheckpoint {
            id: format!("chk-{ts}-{short}"),
            label: label_clean,
            head_hash,
            branch: status.branch,
            stash_hash,
            untracked_files,
            skipped_untracked,
        })
    }

    /// Permission-gated checkpoint creation helper.
    pub async fn create_checkpoint(
        &self,
        label: Option<&str>,
        policy: &PermissionPolicy,
        handler: &dyn ApprovalHandler,
        cancel: CancellationToken,
    ) -> Result<GitCheckpoint> {
        let approval = self.prepare_checkpoint_approval(label, policy);
        let grant = policy.authorize(&approval, handler, cancel.clone()).await?;
        self.create_checkpoint_authorized(label, &grant, cancel)
            .await
    }

    /// Builds an [`ApprovalRequest`] for rolling back to a checkpoint.
    ///
    /// [`RollbackMode::HardReset`] is always marked `destructive = true` so it requires explicit
    /// approval even in `workspace-auto` mode.
    pub fn prepare_rollback_approval(
        &self,
        checkpoint: &GitCheckpoint,
        mode: RollbackMode,
        policy: &PermissionPolicy,
    ) -> ApprovalRequest {
        let destructive = matches!(mode, RollbackMode::HardReset);
        let short = checkpoint.head_hash.chars().take(7).collect::<String>();
        let (summary, cmd_preview) = match mode {
            RollbackMode::RestoreFiles => (
                format!(
                    "restore files from checkpoint '{}' ({short})",
                    checkpoint.id
                ),
                format!(
                    "git checkout {} -- .",
                    checkpoint
                        .stash_hash
                        .as_deref()
                        .unwrap_or(&checkpoint.head_hash)
                ),
            ),
            RollbackMode::HardReset => (
                format!(
                    "DESTRUCTIVE hard reset to checkpoint '{}' ({short})",
                    checkpoint.id
                ),
                format!("git reset --hard {}", checkpoint.head_hash),
            ),
        };
        ApprovalRequest {
            id: policy.next_request_id(),
            tool_name: "git_checkpoint".to_string(),
            access: ToolAccess::GitWrite,
            summary,
            target: Some(checkpoint.id.clone()),
            diff_preview: None,
            command_preview: Some(cmd_preview),
            destructive,
            session_scope: if destructive {
                format!("git:hard_reset:{}", checkpoint.id)
            } else {
                "git:checkpoint".to_string()
            },
        }
    }

    /// Rolls back using an existing [`PermissionGrant`].
    pub async fn rollback_checkpoint_authorized(
        &self,
        checkpoint: &GitCheckpoint,
        mode: RollbackMode,
        grant: &PermissionGrant,
        cancel: CancellationToken,
    ) -> Result<RollbackOutput> {
        let destructive = matches!(mode, RollbackMode::HardReset);
        require_grant(
            Some(grant),
            "git_checkpoint",
            ToolAccess::GitWrite,
            destructive,
        )?;
        self.ensure_git_repo(cancel.clone()).await?;

        match mode {
            RollbackMode::RestoreFiles => {
                let restore_ref = checkpoint
                    .stash_hash
                    .as_deref()
                    .unwrap_or(&checkpoint.head_hash);
                let clean_ref = validate_ref_arg(restore_ref)?;
                self.run_git(&["checkout", clean_ref, "--", "."], cancel.clone())
                    .await?;
            }
            RollbackMode::HardReset => {
                let clean_head = validate_ref_arg(&checkpoint.head_hash)?;
                self.run_git(&["reset", "--hard", clean_head], cancel.clone())
                    .await?;
                if let Some(stash_ref) = checkpoint.stash_hash.as_deref() {
                    let clean_stash = validate_ref_arg(stash_ref)?;
                    let _ = self
                        .run_git(&["checkout", clean_stash, "--", "."], cancel.clone())
                        .await;
                }
            }
        }

        let mut restored_untracked = 0_usize;
        for (rel, bytes) in &checkpoint.untracked_files {
            if let Ok(resolved) = self.workspace.resolve_writable_path(rel) {
                if let Some(parent) = resolved.absolute.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if std::fs::write(&resolved.absolute, bytes).is_ok() {
                    restored_untracked = restored_untracked.saturating_add(1);
                }
            }
        }

        let head_hash = self
            .run_git(&["rev-parse", "HEAD"], cancel)
            .await?
            .trim()
            .to_string();

        Ok(RollbackOutput {
            checkpoint_id: checkpoint.id.clone(),
            mode,
            head_hash,
            restored_untracked,
        })
    }

    /// Permission-gated rollback helper.
    pub async fn rollback_checkpoint(
        &self,
        checkpoint: &GitCheckpoint,
        mode: RollbackMode,
        policy: &PermissionPolicy,
        handler: &dyn ApprovalHandler,
        cancel: CancellationToken,
    ) -> Result<RollbackOutput> {
        let approval = self.prepare_rollback_approval(checkpoint, mode, policy);
        let grant = policy.authorize(&approval, handler, cancel.clone()).await?;
        self.rollback_checkpoint_authorized(checkpoint, mode, &grant, cancel)
            .await
    }

    /// Builds a destructive [`ApprovalRequest`] for a force-push operation.
    pub fn prepare_force_push_approval(
        &self,
        remote: &str,
        branch: &str,
        policy: &PermissionPolicy,
    ) -> Result<ApprovalRequest> {
        let clean_remote = validate_ref_arg(remote)?;
        let clean_branch = validate_ref_arg(branch)?;
        Ok(ApprovalRequest {
            id: policy.next_request_id(),
            tool_name: "git_force_push".to_string(),
            access: ToolAccess::GitWrite,
            summary: format!("DESTRUCTIVE force push to {clean_remote}/{clean_branch}"),
            target: Some(format!("{clean_remote}/{clean_branch}")),
            diff_preview: None,
            command_preview: Some(format!("git push --force {clean_remote} {clean_branch}")),
            destructive: true,
            session_scope: format!("git:force_push:{clean_remote}:{clean_branch}"),
        })
    }

    /// Builds a destructive [`ApprovalRequest`] for a hard-reset operation.
    pub fn prepare_hard_reset_approval(
        &self,
        target_ref: &str,
        policy: &PermissionPolicy,
    ) -> Result<ApprovalRequest> {
        let clean_ref = validate_ref_arg(target_ref)?;
        Ok(ApprovalRequest {
            id: policy.next_request_id(),
            tool_name: "git_reset_hard".to_string(),
            access: ToolAccess::GitWrite,
            summary: format!("DESTRUCTIVE hard reset to '{clean_ref}'"),
            target: Some(clean_ref.to_string()),
            diff_preview: None,
            command_preview: Some(format!("git reset --hard {clean_ref}")),
            destructive: true,
            session_scope: format!("git:hard_reset:{clean_ref}"),
        })
    }

    /// Runs a permission-gated `git reset --hard <target_ref>` (always destructive).
    pub async fn reset_hard(
        &self,
        target_ref: &str,
        policy: &PermissionPolicy,
        handler: &dyn ApprovalHandler,
        cancel: CancellationToken,
    ) -> Result<String> {
        let approval = self.prepare_hard_reset_approval(target_ref, policy)?;
        let grant = policy.authorize(&approval, handler, cancel.clone()).await?;
        require_grant(Some(&grant), "git_reset_hard", ToolAccess::GitWrite, true)?;
        let clean_ref = validate_ref_arg(target_ref)?;
        self.run_git(&["reset", "--hard", clean_ref], cancel).await
    }

    async fn validate_branch_name(&self, name: &str, cancel: CancellationToken) -> Result<String> {
        let clean = validate_ref_arg(name)?;
        self.run_git(&["check-ref-format", "--branch", clean], cancel)
            .await?;
        Ok(clean.to_string())
    }

    async fn run_git(&self, args: &[&str], cancel: CancellationToken) -> Result<String> {
        let cmd_label = args.first().copied().unwrap_or("git");
        let mut command = Command::new("git");
        command
            .args(args)
            .current_dir(self.workspace.root())
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let output_fut = command.output();
        let output = tokio::select! {
            _ = cancel.cancelled() => return Err(OrnessError::Cancelled),
            timed = tokio::time::timeout(self.timeout, output_fut) => {
                match timed {
                    Ok(Ok(out)) => out,
                    Ok(Err(e)) => {
                        return Err(OrnessError::GitError {
                            command: cmd_label.to_string(),
                            message: format!("failed to execute git: {e}"),
                        });
                    }
                    Err(_) => {
                        return Err(OrnessError::Timeout {
                            secs: self.timeout.as_secs(),
                            context: format!("git {cmd_label}"),
                        });
                    }
                }
            }
        };

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let msg = self.redactor.redact(stderr.trim());
            debug!(git_cmd = cmd_label, error = %msg, "git command failed");
            return Err(OrnessError::GitError {
                command: cmd_label.to_string(),
                message: if msg.is_empty() {
                    format!("exited with status {:?}", output.status.code())
                } else {
                    msg
                },
            });
        }

        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

/// Checks whether the `git` binary is installed and returns its version string.
pub async fn git_version() -> Result<String> {
    let output = Command::new("git")
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .map_err(|e| OrnessError::GitError {
            command: "--version".to_string(),
            message: format!("git binary unavailable: {e}"),
        })?;
    if !output.status.success() {
        return Err(OrnessError::GitError {
            command: "--version".to_string(),
            message: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn validate_ref_arg(raw: &str) -> Result<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(OrnessError::InvalidArgument(
            "git reference must be non-empty and free of NUL bytes".to_string(),
        ));
    }
    if trimmed.starts_with('-') {
        return Err(OrnessError::InvalidArgument(format!(
            "git reference '{trimmed}' must not start with '-'"
        )));
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err(OrnessError::InvalidArgument(format!(
            "git reference '{trimmed}' must not contain whitespace"
        )));
    }
    Ok(trimmed)
}

fn require_grant(
    grant: Option<&PermissionGrant>,
    tool_name: &str,
    access: ToolAccess,
    destructive: bool,
) -> Result<()> {
    match grant {
        Some(g) if g.matches(tool_name, access, destructive) => Ok(()),
        _ => Err(OrnessError::PermissionDenied {
            action: tool_name.to_string(),
            mode: orness_core::PermissionMode::Review,
            reason: "missing valid permission grant for git mutation".to_string(),
        }),
    }
}

fn parse_git_status(raw: &str) -> GitStatus {
    let mut status = GitStatus::default();
    for line in raw.lines() {
        if let Some(branch_hdr) = line.strip_prefix("## ") {
            let (name_part, counts_part) = match branch_hdr.split_once(" [") {
                Some((n, c)) => (n, Some(c.trim_end_matches(']'))),
                None => (branch_hdr, None),
            };
            let branch = name_part
                .strip_prefix("No commits yet on ")
                .unwrap_or(name_part)
                .split("...")
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            status.branch = branch;
            if let Some(counts) = counts_part {
                for part in counts.split(',') {
                    let p = part.trim();
                    if let Some(n) = p.strip_prefix("ahead ") {
                        status.ahead = n.parse().unwrap_or(0);
                    } else if let Some(n) = p.strip_prefix("behind ") {
                        status.behind = n.parse().unwrap_or(0);
                    }
                }
            }
            continue;
        }
        if line.len() < 4 {
            continue;
        }
        let bytes = line.as_bytes();
        let x = bytes[0] as char;
        let y = bytes[1] as char;
        let path = line[3..].to_string();

        if x == '?' && y == '?' {
            status.untracked.push(path);
        } else if x == 'U' || y == 'U' || (x == 'A' && y == 'A') || (x == 'D' && y == 'D') {
            status.conflicted.push(path);
        } else {
            if x != ' ' {
                status.staged.push(path.clone());
            }
            if y != ' ' {
                status.unstaged.push(path);
            }
        }
    }
    status.is_clean = status.staged.is_empty()
        && status.unstaged.is_empty()
        && status.untracked.is_empty()
        && status.conflicted.is_empty();
    status
}

fn count_diff_lines(diff: &str) -> (usize, usize) {
    let mut additions = 0_usize;
    let mut deletions = 0_usize;
    for line in diff.lines() {
        if line.starts_with("+++") || line.starts_with("---") || line.starts_with("@@") {
            continue;
        }
        if line.starts_with('+') {
            additions = additions.saturating_add(1);
        } else if line.starts_with('-') {
            deletions = deletions.saturating_add(1);
        }
    }
    (additions, deletions)
}

fn parse_git_log(raw: &str, redactor: &SecretRedactor) -> Vec<GitCommitEntry> {
    let mut entries = Vec::new();
    for record in raw.split('\x1e') {
        let trimmed = record.trim_matches(['\r', '\n']);
        if trimmed.is_empty() {
            continue;
        }
        let parts: Vec<&str> = trimmed.split('\x1f').collect();
        if parts.len() == 5 {
            entries.push(GitCommitEntry {
                hash: parts[0].to_string(),
                short_hash: parts[1].to_string(),
                author: parts[2].to_string(),
                date: parts[3].to_string(),
                subject: redactor.redact(parts[4]),
            });
        }
    }
    entries
}
