use std::sync::Arc;
use std::time::{Duration, Instant};

use orness_core::{OrnessError, PermissionMode, TerminalConfig};
use orness_security::{
    ApprovalDecision, DenyAllApprovalHandler, PermissionPolicy, ScriptedApprovalHandler,
    SecretRedactor, WorkspacePolicy,
};
use orness_terminal::{CommandRequest, TerminalRunner, detect_destructive_command};
use tokio_util::sync::CancellationToken;

fn make_runner(
    root: &std::path::Path,
    cfg: TerminalConfig,
) -> std::result::Result<TerminalRunner, Box<dyn std::error::Error>> {
    let ws = Arc::new(WorkspacePolicy::new(root)?);
    Ok(TerminalRunner::new(
        ws,
        cfg,
        Arc::new(SecretRedactor::new()),
    ))
}

#[tokio::test]
async fn permission_modes_and_destructive_command_gating()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    let runner = make_runner(ws.path(), TerminalConfig::default())?;

    let req = CommandRequest {
        command: if cfg!(windows) {
            "echo hello-terminal".to_string()
        } else {
            "printf 'hello-terminal'".to_string()
        },
        cwd: None,
        timeout_secs: Some(5),
    };

    // ReadOnly denies.
    let ro = PermissionPolicy::new(PermissionMode::ReadOnly);
    let err = runner
        .run(&req, &ro, &DenyAllApprovalHandler, CancellationToken::new())
        .await;
    assert!(matches!(err, Err(OrnessError::PermissionDenied { .. })));

    // Review obeys Deny, AllowOnce, AllowSession.
    let review = PermissionPolicy::new(PermissionMode::Review);
    let handler = ScriptedApprovalHandler::new([
        ApprovalDecision::Deny,
        ApprovalDecision::AllowOnce,
        ApprovalDecision::AllowSession,
    ]);
    let denied = runner
        .run(&req, &review, &handler, CancellationToken::new())
        .await;
    assert!(matches!(denied, Err(OrnessError::ApprovalDenied { .. })));

    let once = runner
        .run(&req, &review, &handler, CancellationToken::new())
        .await?;
    assert!(once.success);
    assert_eq!(once.stdout.trim(), "hello-terminal");

    let session = runner
        .run(&req, &review, &handler, CancellationToken::new())
        .await?;
    assert!(session.success);
    let calls_before = handler.recorded_requests().len();
    let cached = runner
        .run(&req, &review, &handler, CancellationToken::new())
        .await?;
    assert!(cached.success);
    assert_eq!(handler.recorded_requests().len(), calls_before);

    // WorkspaceAuto runs benign commands without prompting, but still gates destructive ones.
    let auto = PermissionPolicy::new(PermissionMode::WorkspaceAuto);
    let auto_handler = ScriptedApprovalHandler::new([ApprovalDecision::Deny]);
    let ok = runner
        .run(&req, &auto, &auto_handler, CancellationToken::new())
        .await?;
    assert!(ok.success);
    assert_eq!(auto_handler.recorded_requests().len(), 0);

    let destructive = CommandRequest {
        command: "rm -rf ./some_dir".to_string(),
        cwd: None,
        timeout_secs: Some(5),
    };
    assert!(detect_destructive_command(&destructive.command).is_some());
    let blocked = runner
        .run(&destructive, &auto, &auto_handler, CancellationToken::new())
        .await;
    assert!(matches!(blocked, Err(OrnessError::ApprovalDenied { .. })));
    assert_eq!(auto_handler.recorded_requests().len(), 1);
    assert!(auto_handler.recorded_requests()[0].destructive);
    Ok(())
}

#[tokio::test]
async fn workspace_cwd_boundary_enforcement() -> std::result::Result<(), Box<dyn std::error::Error>>
{
    let ws = tempfile::tempdir()?;
    std::fs::create_dir_all(ws.path().join("sub"))?;
    #[cfg(unix)]
    let _outside = {
        let outside = tempfile::tempdir()?;
        std::os::unix::fs::symlink(outside.path(), ws.path().join("escape"))?;
        outside
    };

    let runner = make_runner(ws.path(), TerminalConfig::default())?;
    let auto = PermissionPolicy::new(PermissionMode::WorkspaceAuto);
    let cwd_cmd = if cfg!(windows) { "cd" } else { "pwd" };

    let valid = runner
        .run(
            &CommandRequest {
                command: cwd_cmd.to_string(),
                cwd: Some("sub".to_string()),
                timeout_secs: Some(5),
            },
            &auto,
            &DenyAllApprovalHandler,
            CancellationToken::new(),
        )
        .await?;
    assert!(valid.success);
    assert_eq!(valid.cwd, "sub");

    let traversal = runner
        .run(
            &CommandRequest {
                command: cwd_cmd.to_string(),
                cwd: Some("..".to_string()),
                timeout_secs: Some(5),
            },
            &auto,
            &DenyAllApprovalHandler,
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(
        traversal,
        Err(OrnessError::WorkspaceBoundary { .. })
    ));

    #[cfg(unix)]
    {
        let symlink = runner
            .run(
                &CommandRequest {
                    command: cwd_cmd.to_string(),
                    cwd: Some("escape".to_string()),
                    timeout_secs: Some(5),
                },
                &auto,
                &DenyAllApprovalHandler,
                CancellationToken::new(),
            )
            .await;
        assert!(matches!(
            symlink,
            Err(OrnessError::WorkspaceBoundary { .. })
        ));
    }
    Ok(())
}

#[tokio::test]
async fn timeout_and_cancellation_terminate_cleanly()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    let runner = make_runner(ws.path(), TerminalConfig::default())?;
    let auto = PermissionPolicy::new(PermissionMode::WorkspaceAuto);

    let sleep_cmd = if cfg!(windows) {
        "ping -n 30 127.0.0.1 >nul"
    } else {
        "sleep 30"
    };

    let t0 = Instant::now();
    let timed = runner
        .run(
            &CommandRequest {
                command: sleep_cmd.to_string(),
                cwd: None,
                timeout_secs: Some(1),
            },
            &auto,
            &DenyAllApprovalHandler,
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(timed, Err(OrnessError::Timeout { secs: 1, .. })));
    assert!(t0.elapsed() < Duration::from_secs(5));

    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        trigger.cancel();
    });
    let t1 = Instant::now();
    let cancelled = runner
        .run(
            &CommandRequest {
                command: sleep_cmd.to_string(),
                cwd: None,
                timeout_secs: Some(10),
            },
            &auto,
            &DenyAllApprovalHandler,
            cancel,
        )
        .await;
    assert!(matches!(cancelled, Err(OrnessError::Cancelled)));
    assert!(t1.elapsed() < Duration::from_secs(4));
    Ok(())
}

#[tokio::test]
async fn utf8_truncation_and_secret_redaction_on_stdout_stderr()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    let cfg = TerminalConfig {
        max_output_bytes: 256,
        ..Default::default()
    };
    let runner = make_runner(ws.path(), cfg)?;
    let auto = PermissionPolicy::new(PermissionMode::WorkspaceAuto);

    let gh = ["ghp_", "1234567890abcdefghijklmnop"].concat();
    let aws = ["AKIA", "IOSFODNN7EXAMPLE"].concat();
    let secret_cmd = if cfg!(windows) {
        format!(
            "echo tok={gh}& echo Authorization: Bearer superSecretBearer12345 1>&2& echo aws={aws} 1>&2"
        )
    } else {
        format!(
            "printf 'tok={gh}\\n' && printf 'Authorization: Bearer superSecretBearer12345\\naws={aws}\\n' >&2"
        )
    };
    let out = runner
        .run(
            &CommandRequest {
                command: secret_cmd,
                cwd: None,
                timeout_secs: Some(5),
            },
            &auto,
            &DenyAllApprovalHandler,
            CancellationToken::new(),
        )
        .await?;
    assert!(out.success);
    assert!(out.redactions >= 3);
    assert!(!out.stdout.contains(&gh));
    assert!(out.stdout.contains("[REDACTED:github_token]"));
    assert!(!out.stderr.contains(&aws));
    assert!(!out.stderr.contains("superSecretBearer12345"));
    assert!(out.stderr.contains("[REDACTED:aws_access_key]"));
    assert!(out.stderr.contains("[REDACTED:auth_token]"));

    // Multi-byte UTF-8 truncation respects byte cap and remains valid UTF-8.
    let multibyte_cmd = if cfg!(windows) {
        std::fs::write(
            ws.path().join("emit_utf8.ps1"),
            "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)\nWrite-Output ([string]::new([char]0x2605, 180))\n",
        )?;
        "powershell -NoProfile -ExecutionPolicy Bypass -File emit_utf8.ps1"
    } else {
        "printf '%0.s🚀' $(seq 1 120)"
    };
    let multibyte = runner
        .run(
            &CommandRequest {
                command: multibyte_cmd.to_string(),
                cwd: None,
                timeout_secs: Some(10),
            },
            &auto,
            &DenyAllApprovalHandler,
            CancellationToken::new(),
        )
        .await?;
    assert!(multibyte.success);
    assert!(multibyte.stdout_truncated);
    assert!(multibyte.stdout.len() <= 256);
    assert!(multibyte.stdout.contains("[output truncated]"));
    Ok(())
}
