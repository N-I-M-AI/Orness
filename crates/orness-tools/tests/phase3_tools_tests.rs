use std::process::Command;
use std::sync::Arc;

use orness_core::{OrnessError, PermissionMode, estimate_tokens};
use orness_security::{
    ApprovalDecision, DenyAllApprovalHandler, ScriptedApprovalHandler, WorkspacePolicy,
};
use orness_tools::{ToolContext, ToolLimits, ToolRegistry};
use serde_json::json;
use tokio_util::sync::CancellationToken;

fn init_git_repo(dir: &std::path::Path) -> std::result::Result<(), Box<dyn std::error::Error>> {
    for args in [
        &["init", "-b", "main"][..],
        &["config", "user.name", "ORNESS Test"][..],
        &["config", "user.email", "test@orness.local"][..],
        &["config", "commit.gpgsign", "false"][..],
        &["config", "core.autocrlf", "false"][..],
    ] {
        let out = Command::new("git").current_dir(dir).args(args).output()?;
        assert!(out.status.success());
    }
    std::fs::write(dir.join("src.rs"), "pub fn v() -> i32 {\n    1\n}\n")?;
    std::fs::write(dir.join("dup.txt"), "same\nsame\n")?;
    for args in [
        &["add", "src.rs", "dup.txt"][..],
        &["commit", "-m", "initial"][..],
    ] {
        let out = Command::new("git").current_dir(dir).args(args).output()?;
        assert!(out.status.success());
    }
    Ok(())
}

#[tokio::test]
async fn edit_write_delete_diffs_atomic_writes_and_undo_history()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    std::fs::write(ws.path().join("src.rs"), "pub fn v() -> i32 {\n    1\n}\n")?;
    std::fs::write(ws.path().join("dup.txt"), "same\nsame\n")?;
    std::fs::write(ws.path().join(".env"), "SECRET=1\n")?;

    let policy = Arc::new(WorkspacePolicy::new(ws.path())?);
    let registry = ToolRegistry::with_phase3_defaults();

    // Compact prompt lists all 14 tools within the 512-token default tool_definitions_tokens budget.
    let compact = registry.render_compact_prompt_for_mode(PermissionMode::WorkspaceAuto, 512);
    for expected in [
        "read_file",
        "list_directory",
        "find_files",
        "search_code",
        "edit_file",
        "write_file",
        "delete_file",
        "run_command",
        "git_status",
        "git_diff",
        "git_log",
        "git_branch",
        "git_commit",
        "git_checkpoint",
    ] {
        assert!(
            compact.contains(expected),
            "compact prompt missing {expected}:\n{compact}"
        );
    }
    assert!(estimate_tokens(&compact) <= 512);

    let ro_compact = registry.render_compact_prompt_for_mode(PermissionMode::ReadOnly, 512);
    assert!(!ro_compact.contains("edit_file"));
    assert!(!ro_compact.contains("run_command"));
    assert!(ro_compact.contains("git_status"));

    let ctx = ToolContext::with_mode(
        Arc::clone(&policy),
        ToolLimits::default(),
        PermissionMode::WorkspaceAuto,
        Arc::new(DenyAllApprovalHandler),
    );

    // 1. Ambiguous search/replace rejected when replace_all=false.
    let ambig = registry
        .execute(
            "edit_file",
            json!({"path": "dup.txt", "old_text": "same", "new_text": "diff"}),
            &ctx,
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(ambig, Err(OrnessError::ToolExecution { .. })));

    // 2. replace_all succeeds and produces unified diff preview.
    let replaced = registry
        .execute(
            "edit_file",
            json!({"path": "dup.txt", "old_text": "same", "new_text": "diff", "replace_all": true}),
            &ctx,
            CancellationToken::new(),
        )
        .await?;
    assert_eq!(replaced.data["replacements"], 2);
    assert!(
        replaced.data["unified_diff"]
            .as_str()
            .is_some_and(|d| d.contains("-same") && d.contains("+diff"))
    );
    assert_eq!(
        std::fs::read_to_string(ws.path().join("dup.txt"))?,
        "diff\ndiff\n"
    );

    // 3. Line-targeted edit succeeds.
    let line_edit = registry
        .execute(
            "edit_file",
            json!({"path": "src.rs", "start_line": 2, "end_line": 2, "new_text": "    42"}),
            &ctx,
            CancellationToken::new(),
        )
        .await?;
    assert!(line_edit.content.contains("-    1"));
    assert!(line_edit.content.contains("+    42"));
    assert_eq!(
        std::fs::read_to_string(ws.path().join("src.rs"))?,
        "pub fn v() -> i32 {\n    42\n}\n"
    );

    // 4. Write new nested file, reject overwrite=false, reject sensitive/traversal.
    let created = registry
        .execute(
            "write_file",
            json!({"path": "nested/hello.txt", "content": "hi\n"}),
            &ctx,
            CancellationToken::new(),
        )
        .await?;
    assert!(created.content.contains("+hi"));
    assert!(ws.path().join("nested/hello.txt").is_file());

    let no_overwrite = registry
        .execute(
            "write_file",
            json!({"path": "nested/hello.txt", "content": "bye\n", "overwrite": false}),
            &ctx,
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(
        no_overwrite,
        Err(OrnessError::ToolExecution { .. })
    ));

    assert!(matches!(
        registry
            .execute(
                "write_file",
                json!({"path": ".env", "content": "bad"}),
                &ctx,
                CancellationToken::new(),
            )
            .await,
        Err(OrnessError::WorkspaceBoundary { .. })
    ));

    // 5. Delete file and undo all mutations cleanly in LIFO order.
    let del = registry
        .execute(
            "delete_file",
            json!({"path": "src.rs"}),
            &ctx,
            CancellationToken::new(),
        )
        .await?;
    assert!(del.content.contains("-pub fn v()"));
    assert!(!ws.path().join("src.rs").exists());

    // Undo delete -> restores src.rs with edited content.
    let u1 = ctx
        .undo_history
        .lock()
        .map_err(|_| "lock")?
        .undo_last(&policy)?;
    assert_eq!(u1.path, "src.rs");
    assert_eq!(
        std::fs::read_to_string(ws.path().join("src.rs"))?,
        "pub fn v() -> i32 {\n    42\n}\n"
    );

    // Undo create -> removes nested/hello.txt.
    let u2 = ctx
        .undo_history
        .lock()
        .map_err(|_| "lock")?
        .undo_last(&policy)?;
    assert_eq!(u2.path, "nested/hello.txt");
    assert!(!ws.path().join("nested/hello.txt").exists());

    // Undo line edit -> restores src.rs to original.
    let _u3 = ctx
        .undo_history
        .lock()
        .map_err(|_| "lock")?
        .undo_last(&policy)?;
    assert_eq!(
        std::fs::read_to_string(ws.path().join("src.rs"))?,
        "pub fn v() -> i32 {\n    1\n}\n"
    );

    // Undo replace_all -> restores dup.txt.
    let _u4 = ctx
        .undo_history
        .lock()
        .map_err(|_| "lock")?
        .undo_last(&policy)?;
    assert_eq!(
        std::fs::read_to_string(ws.path().join("dup.txt"))?,
        "same\nsame\n"
    );

    Ok(())
}

#[tokio::test]
async fn run_command_and_git_tools_enforce_permissions_and_redact()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    init_git_repo(ws.path())?;
    let policy = Arc::new(WorkspacePolicy::new(ws.path())?);
    let registry = ToolRegistry::with_phase3_defaults();

    // In ReadOnly mode, git_status/diff/log/branch(list)/checkpoint(list) work; mutations fail.
    let ro_ctx = ToolContext::readonly(Arc::clone(&policy), ToolLimits::default());
    let status = registry
        .execute("git_status", json!({}), &ro_ctx, CancellationToken::new())
        .await?;
    assert!(status.content.contains("main"));
    let log = registry
        .execute(
            "git_log",
            json!({"limit": 5}),
            &ro_ctx,
            CancellationToken::new(),
        )
        .await?;
    assert!(log.content.contains("initial"));
    let branches = registry
        .execute(
            "git_branch",
            json!({"action": "list"}),
            &ro_ctx,
            CancellationToken::new(),
        )
        .await?;
    assert!(branches.content.contains("* main"));
    let cp_list = registry
        .execute(
            "git_checkpoint",
            json!({"action": "list"}),
            &ro_ctx,
            CancellationToken::new(),
        )
        .await?;
    assert!(cp_list.summary.contains("0 checkpoint"));

    assert!(matches!(
        registry
            .execute(
                "run_command",
                json!({"command": "echo hi"}),
                &ro_ctx,
                CancellationToken::new(),
            )
            .await,
        Err(OrnessError::PermissionDenied { .. })
    ));
    assert!(matches!(
        registry
            .execute(
                "git_commit",
                json!({"message": "nope"}),
                &ro_ctx,
                CancellationToken::new(),
            )
            .await,
        Err(OrnessError::PermissionDenied { .. })
    ));

    // In WorkspaceAuto, run_command redacts secrets and git checkpoint/commit work.
    let auto_handler = Arc::new(ScriptedApprovalHandler::new([ApprovalDecision::Deny]));
    let auto_ctx = ToolContext::with_mode(
        Arc::clone(&policy),
        ToolLimits::default(),
        PermissionMode::WorkspaceAuto,
        auto_handler.clone(),
    );

    let gh = ["ghp_", "1234567890abcdefghijklmnop"].concat();
    let echo_cmd = if cfg!(windows) {
        format!("echo token={gh}")
    } else {
        format!("printf 'token={gh}'")
    };
    let cmd_out = registry
        .execute(
            "run_command",
            json!({"command": echo_cmd}),
            &auto_ctx,
            CancellationToken::new(),
        )
        .await?;
    assert!(!cmd_out.content.contains(&gh));
    assert!(cmd_out.content.contains("[REDACTED:github_token]"));

    let cp_create = registry
        .execute(
            "git_checkpoint",
            json!({"action": "create", "label": "pre-change"}),
            &auto_ctx,
            CancellationToken::new(),
        )
        .await?;
    let cp_id = cp_create.data["checkpoint_id"]
        .as_str()
        .unwrap_or("")
        .to_string();
    assert!(!cp_id.is_empty());

    std::fs::write(ws.path().join("added.txt"), "new file\n")?;
    let diff = registry
        .execute("git_diff", json!({}), &auto_ctx, CancellationToken::new())
        .await?;
    assert!(diff.content.contains("(no changes)"));

    let commit = registry
        .execute(
            "git_commit",
            json!({"message": "add added.txt", "paths": ["added.txt"]}),
            &auto_ctx,
            CancellationToken::new(),
        )
        .await?;
    assert!(commit.summary.contains("1 file(s)"));

    let branch_create = registry
        .execute(
            "git_branch",
            json!({"action": "create", "name": "topic", "checkout": false}),
            &auto_ctx,
            CancellationToken::new(),
        )
        .await?;
    assert!(branch_create.content.contains("topic"));

    // Hard-reset rollback requires explicit approval even in WorkspaceAuto.
    let denied_hard = registry
        .execute(
            "git_checkpoint",
            json!({"action": "rollback", "checkpoint_id": cp_id, "mode": "hard_reset"}),
            &auto_ctx,
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(
        denied_hard,
        Err(OrnessError::ApprovalDenied { .. })
    ));
    assert_eq!(auto_handler.recorded_requests().len(), 1);
    Ok(())
}
