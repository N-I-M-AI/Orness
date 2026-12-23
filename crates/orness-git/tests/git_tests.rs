use std::process::Command;
use std::sync::Arc;

use orness_core::{OrnessError, PermissionMode};
use orness_git::{
    GitBranchAction, GitClient, GitCommitRequest, GitDiffRequest, GitLogRequest, RollbackMode,
};
use orness_security::{
    ApprovalDecision, DenyAllApprovalHandler, PermissionPolicy, ScriptedApprovalHandler,
    SecretRedactor, WorkspacePolicy,
};
use tokio_util::sync::CancellationToken;

fn run_cmd(
    dir: &std::path::Path,
    args: &[&str],
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let out = Command::new("git").current_dir(dir).args(args).output()?;
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}

fn setup_repo() -> std::result::Result<(tempfile::TempDir, GitClient), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    run_cmd(dir.path(), &["init", "-b", "main"])?;
    run_cmd(dir.path(), &["config", "user.name", "ORNESS Test"])?;
    run_cmd(dir.path(), &["config", "user.email", "test@orness.local"])?;
    run_cmd(dir.path(), &["config", "commit.gpgsign", "false"])?;
    run_cmd(dir.path(), &["config", "core.autocrlf", "false"])?;
    std::fs::write(dir.path().join("README.md"), "hello\n")?;
    run_cmd(dir.path(), &["add", "README.md"])?;
    run_cmd(dir.path(), &["commit", "-m", "initial commit"])?;
    let ws = Arc::new(WorkspacePolicy::new(dir.path())?);
    let client = GitClient::new(ws, Arc::new(SecretRedactor::new()));
    Ok((dir, client))
}

#[tokio::test]
async fn inspection_status_diff_log_redaction_and_sensitive_rejection()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (dir, client) = setup_repo()?;
    let gh = ["ghp_", "1234567890abcdefghijklmnop"].concat();
    std::fs::write(dir.path().join("README.md"), format!("hello\ntoken={gh}\n"))?;
    std::fs::write(dir.path().join("notes.txt"), "new note\n")?;

    let status = client.status(CancellationToken::new()).await?;
    assert_eq!(status.branch.as_deref(), Some("main"));
    assert!(!status.is_clean);
    assert!(status.unstaged.iter().any(|p| p == "README.md"));
    assert!(status.untracked.iter().any(|p| p == "notes.txt"));

    let diff = client
        .diff(&GitDiffRequest::default(), CancellationToken::new())
        .await?;
    assert!(diff.additions >= 1);
    assert!(diff.redactions >= 1);
    assert!(!diff.diff.contains(&gh));
    assert!(diff.diff.contains("[REDACTED:github_token]"));

    // Sensitive path and flag injection rejected.
    assert!(
        client
            .diff(
                &GitDiffRequest {
                    path: Some(".env".to_string()),
                    ..Default::default()
                },
                CancellationToken::new(),
            )
            .await
            .is_err()
    );
    assert!(
        client
            .diff(
                &GitDiffRequest {
                    target_ref: Some("--exec=echo".to_string()),
                    ..Default::default()
                },
                CancellationToken::new(),
            )
            .await
            .is_err()
    );

    let log = client
        .log(&GitLogRequest::default(), CancellationToken::new())
        .await?;
    assert_eq!(log.entries.len(), 1);
    assert_eq!(log.entries[0].subject, "initial commit");
    Ok(())
}

#[tokio::test]
async fn branch_commit_and_permission_gating() -> std::result::Result<(), Box<dyn std::error::Error>>
{
    let (dir, client) = setup_repo()?;
    let ro = PermissionPolicy::new(PermissionMode::ReadOnly);

    // List allowed in read-only; mutations denied.
    let branches = client
        .branch(
            &GitBranchAction::List,
            &ro,
            &DenyAllApprovalHandler,
            CancellationToken::new(),
        )
        .await?;
    assert!(branches.iter().any(|b| b.name == "main" && b.current));
    let denied_create = client
        .branch(
            &GitBranchAction::Create {
                name: "feature".to_string(),
                checkout: true,
            },
            &ro,
            &DenyAllApprovalHandler,
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(
        denied_create,
        Err(OrnessError::PermissionDenied { .. })
    ));

    // Review mode: Deny then Approve branch create & commit.
    let review = PermissionPolicy::new(PermissionMode::Review);
    let handler = ScriptedApprovalHandler::new([
        ApprovalDecision::Deny,
        ApprovalDecision::AllowOnce,
        ApprovalDecision::AllowOnce,
    ]);
    assert!(matches!(
        client
            .branch(
                &GitBranchAction::Create {
                    name: "feat".to_string(),
                    checkout: true,
                },
                &review,
                &handler,
                CancellationToken::new(),
            )
            .await,
        Err(OrnessError::ApprovalDenied { .. })
    ));
    let after_create = client
        .branch(
            &GitBranchAction::Create {
                name: "feat".to_string(),
                checkout: true,
            },
            &review,
            &handler,
            CancellationToken::new(),
        )
        .await?;
    assert!(after_create.iter().any(|b| b.name == "feat" && b.current));

    // Refuse committing sensitive file.
    std::fs::write(dir.path().join(".env"), "SECRET=1\n")?;
    let env_err = client
        .commit(
            &GitCommitRequest {
                message: "bad".to_string(),
                paths: vec![".env".to_string()],
            },
            &review,
            &handler,
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(
        env_err,
        Err(OrnessError::WorkspaceBoundary { .. })
    ));

    std::fs::write(dir.path().join("src.txt"), "feature work\n")?;
    let commit = client
        .commit(
            &GitCommitRequest {
                message: "add src".to_string(),
                paths: vec!["src.txt".to_string()],
            },
            &review,
            &handler,
            CancellationToken::new(),
        )
        .await?;
    assert_eq!(commit.files, vec!["src.txt"]);

    // Force delete branch requires explicit approval even in WorkspaceAuto.
    let auto = PermissionPolicy::new(PermissionMode::WorkspaceAuto);
    let auto_handler = ScriptedApprovalHandler::new([ApprovalDecision::Deny]);
    client
        .branch(
            &GitBranchAction::Switch {
                name: "main".to_string(),
            },
            &auto,
            &auto_handler,
            CancellationToken::new(),
        )
        .await?;
    assert_eq!(auto_handler.recorded_requests().len(), 0);
    let force_del = client
        .branch(
            &GitBranchAction::Delete {
                name: "feat".to_string(),
                force: true,
            },
            &auto,
            &auto_handler,
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(force_del, Err(OrnessError::ApprovalDenied { .. })));
    assert_eq!(auto_handler.recorded_requests().len(), 1);
    assert!(auto_handler.recorded_requests()[0].destructive);
    Ok(())
}

#[tokio::test]
async fn checkpoint_restore_and_destructive_hard_reset_gating()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (dir, client) = setup_repo()?;
    let auto = PermissionPolicy::new(PermissionMode::WorkspaceAuto);
    let ro = PermissionPolicy::new(PermissionMode::ReadOnly);

    std::fs::write(dir.path().join("README.md"), "checkpointed content\n")?;
    std::fs::write(dir.path().join("scratch.txt"), "keep me\n")?;

    let checkpoint = client
        .create_checkpoint(
            Some("before-edit"),
            &auto,
            &DenyAllApprovalHandler,
            CancellationToken::new(),
        )
        .await?;

    // Mutate tracked & untracked files.
    std::fs::write(dir.path().join("README.md"), "broken content\n")?;
    std::fs::remove_file(dir.path().join("scratch.txt"))?;

    // RestoreFiles works non-destructively in WorkspaceAuto.
    let restored = client
        .rollback_checkpoint(
            &checkpoint,
            RollbackMode::RestoreFiles,
            &auto,
            &DenyAllApprovalHandler,
            CancellationToken::new(),
        )
        .await?;
    assert_eq!(restored.restored_untracked, 1);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("README.md"))?,
        "checkpointed content\n"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("scratch.txt"))?,
        "keep me\n"
    );

    // HardReset is denied in ReadOnly and requires explicit approval even in WorkspaceAuto.
    let ro_reset = client
        .rollback_checkpoint(
            &checkpoint,
            RollbackMode::HardReset,
            &ro,
            &DenyAllApprovalHandler,
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(
        ro_reset,
        Err(OrnessError::PermissionDenied { .. })
    ));

    let deny_handler = ScriptedApprovalHandler::new([ApprovalDecision::Deny]);
    let auto_reset = client
        .rollback_checkpoint(
            &checkpoint,
            RollbackMode::HardReset,
            &auto,
            &deny_handler,
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(
        auto_reset,
        Err(OrnessError::ApprovalDenied { .. })
    ));
    assert_eq!(deny_handler.recorded_requests().len(), 1);
    assert!(deny_handler.recorded_requests()[0].destructive);

    let force_push_req = client.prepare_force_push_approval("origin", "main", &auto)?;
    assert!(force_push_req.destructive);
    assert!(matches!(
        ro.authorize(
            &force_push_req,
            &DenyAllApprovalHandler,
            CancellationToken::new()
        )
        .await,
        Err(OrnessError::PermissionDenied { .. })
    ));
    Ok(())
}
