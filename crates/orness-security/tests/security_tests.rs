use orness_core::{OrnessError, PermissionMode, ToolAccess};
use orness_security::{
    ApprovalDecision, ApprovalRequest, DenyAllApprovalHandler, PermissionPolicy, PolicyCheck,
    ScriptedApprovalHandler, SecretRedactor, WorkspacePolicy, redact_secrets,
};
use tokio_util::sync::CancellationToken;

fn sample_req(
    tool_name: &str,
    access: ToolAccess,
    destructive: bool,
    scope: &str,
) -> ApprovalRequest {
    ApprovalRequest {
        id: "apr-test".to_string(),
        tool_name: tool_name.to_string(),
        access,
        summary: format!("{tool_name} test"),
        target: Some("src/lib.rs".to_string()),
        diff_preview: None,
        command_preview: None,
        destructive,
        session_scope: scope.to_string(),
    }
}

#[tokio::test]
async fn permission_modes_and_destructive_gating()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let ro = PermissionPolicy::new(PermissionMode::ReadOnly);
    let read_req = sample_req("read_file", ToolAccess::ReadOnly, false, "read");
    let write_req = sample_req("edit_file", ToolAccess::Write, false, "write:src/lib.rs");
    let exec_req = sample_req("run_command", ToolAccess::Execute, false, "exec:cargo");
    let git_req = sample_req("git_commit", ToolAccess::GitWrite, false, "git:commit");
    let boom_req = sample_req("git_reset", ToolAccess::GitWrite, true, "git:hard_reset");

    assert_eq!(
        ro.evaluate(&read_req),
        PolicyCheck::Allowed { via_session: false }
    );
    assert!(matches!(
        ro.evaluate(&write_req),
        PolicyCheck::Denied { .. }
    ));
    assert!(matches!(ro.evaluate(&exec_req), PolicyCheck::Denied { .. }));
    assert!(matches!(ro.evaluate(&git_req), PolicyCheck::Denied { .. }));
    assert!(matches!(ro.evaluate(&boom_req), PolicyCheck::Denied { .. }));

    let err = ro
        .authorize(
            &write_req,
            &DenyAllApprovalHandler,
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(err, Err(OrnessError::PermissionDenied { .. })));

    // Review mode: Deny, AllowOnce, AllowSession.
    let review = PermissionPolicy::new(PermissionMode::Review);
    let handler = ScriptedApprovalHandler::new([
        ApprovalDecision::Deny,
        ApprovalDecision::AllowOnce,
        ApprovalDecision::AllowSession,
        ApprovalDecision::AllowSession, // Must NOT persist for destructive op
        ApprovalDecision::Deny,
    ]);

    let denied = review
        .authorize(&write_req, &handler, CancellationToken::new())
        .await;
    assert!(matches!(denied, Err(OrnessError::ApprovalDenied { .. })));

    let once = review
        .authorize(&write_req, &handler, CancellationToken::new())
        .await?;
    assert_eq!(once.decision(), ApprovalDecision::AllowOnce);
    assert!(once.matches("edit_file", ToolAccess::Write, false));
    assert!(!once.matches("edit_file", ToolAccess::Write, true));

    // AllowSession caches non-destructive scope.
    let session = review
        .authorize(&write_req, &handler, CancellationToken::new())
        .await?;
    assert_eq!(session.decision(), ApprovalDecision::AllowSession);
    assert_eq!(review.session_grants(), vec!["write:src/lib.rs"]);
    let count_before = handler.recorded_requests().len();
    let cached = review
        .authorize(&write_req, &handler, CancellationToken::new())
        .await?;
    assert_eq!(cached.decision(), ApprovalDecision::AllowSession);
    assert_eq!(handler.recorded_requests().len(), count_before);

    // Destructive actions bypass AllowSession caching and always downgrade to AllowOnce.
    let destructive_grant = review
        .authorize(&boom_req, &handler, CancellationToken::new())
        .await?;
    assert_eq!(destructive_grant.decision(), ApprovalDecision::AllowOnce);
    assert!(destructive_grant.allows_destructive());
    assert!(
        !review
            .session_grants()
            .iter()
            .any(|s| s == "git:hard_reset")
    );
    let second_destructive = review
        .authorize(&boom_req, &handler, CancellationToken::new())
        .await;
    assert!(matches!(
        second_destructive,
        Err(OrnessError::ApprovalDenied { .. })
    ));

    // Switching back to ReadOnly clears cached session grants.
    review.set_mode(PermissionMode::ReadOnly);
    assert!(review.session_grants().is_empty());

    // WorkspaceAuto allows non-destructive mutations, still prompts on destructive actions.
    let auto = PermissionPolicy::new(PermissionMode::WorkspaceAuto);
    let auto_handler = ScriptedApprovalHandler::new([ApprovalDecision::Deny]);
    let auto_write = auto
        .authorize(&write_req, &auto_handler, CancellationToken::new())
        .await?;
    assert_eq!(auto_write.decision(), ApprovalDecision::AllowOnce);
    assert_eq!(auto_handler.recorded_requests().len(), 0);
    let auto_boom = auto
        .authorize(&boom_req, &auto_handler, CancellationToken::new())
        .await;
    assert!(matches!(auto_boom, Err(OrnessError::ApprovalDenied { .. })));
    assert_eq!(auto_handler.recorded_requests().len(), 1);
    Ok(())
}

#[test]
fn secret_redactor_scrubs_credentials_without_false_positives() {
    let redactor = SecretRedactor::new();
    let gh_tok = ["ghp_", "1234567890abcdefghijklmnop"].concat();
    let aws_key = ["AKIA", "IOSFODNN7EXAMPLE"].concat();
    let openai_key = ["sk-", "proj-1234567890abcdefghijklmnop"].concat();
    let hf_key = ["hf_", "abcdefghijklmnopqrstuvwxyz1234"].concat();
    let slack_key = ["xoxb-", "1234567890-abcdefgh"].concat();
    let jwt = [
        "eyJhbGciOiJIUzI1NiJ9",
        "eyJzdWIiOiIxMjM0NTY3ODkwIn0",
        "SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c",
    ]
    .join(".");
    let pem = [
        "-----BEGIN ",
        "RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA\n-----END ",
        "RSA PRIVATE KEY-----",
    ]
    .concat();

    let sample = format!(
        "gh={gh_tok}\naws={aws_key}\napi={openai_key}\nhf={hf_key}\nslack={slack_key}\n\
         jwt={jwt}\nAuthorization: Bearer mySecretBearerToken12345\n\
         url=https://alice:supersecretpass@example.com/repo\n\
         password = \"hunter2verysecret\"\n\
         {pem}\n"
    );

    let (redacted, count) = redactor.redact_with_count(&sample);
    assert!(count >= 9);
    assert!(!redacted.contains(&gh_tok));
    assert!(!redacted.contains(&aws_key));
    assert!(!redacted.contains(&openai_key));
    assert!(!redacted.contains(&hf_key));
    assert!(!redacted.contains(&slack_key));
    assert!(!redacted.contains(&jwt));
    assert!(!redacted.contains("mySecretBearerToken12345"));
    assert!(!redacted.contains("supersecretpass"));
    assert!(!redacted.contains("hunter2verysecret"));
    assert!(!redacted.contains("MIIEowIBAAKCAQEA"));
    assert!(redacted.contains("[REDACTED:github_token]"));
    assert!(redacted.contains("[REDACTED:aws_access_key]"));
    assert!(redacted.contains("[REDACTED:api_key]"));
    assert!(redacted.contains("[REDACTED:hf_token]"));
    assert!(redacted.contains("[REDACTED:slack_token]"));
    assert!(redacted.contains("[REDACTED:jwt]"));
    assert!(redacted.contains("[REDACTED:auth_token]"));
    assert!(redacted.contains("[REDACTED:url_password]"));
    assert!(redacted.contains("[REDACTED:private_key]"));

    // Idempotent second pass does not double-redact or increment count.
    let (second, second_count) = redactor.redact_with_count(&redacted);
    assert_eq!(second, redacted);
    assert_eq!(second_count, 0);

    // Ordinary Rust code must not be mangled.
    let benign = "pub fn add(a: i32, b: i32) -> i32 { a + b }\nlet name = \"orness\";\n";
    assert_eq!(redact_secrets(benign), benign);
    assert!(!redactor.contains_secret(benign));
}

#[test]
fn workspace_policy_writable_directory_and_git_pathspec_checks()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    std::fs::create_dir_all(ws.path().join("src"))?;
    std::fs::write(ws.path().join("src/lib.rs"), "pub fn ok() {}\n")?;
    std::fs::write(ws.path().join(".env"), "SECRET=1\n")?;
    std::fs::write(outside.path().join("outside.txt"), "nope\n")?;

    let policy = WorkspacePolicy::new(ws.path())?;

    // Writable: existing file and new nested file succeed.
    let existing = policy.resolve_writable_path("src/lib.rs")?;
    assert_eq!(existing.relative_display(), "src/lib.rs");
    let nested = policy.resolve_writable_path("deep/nested/new_file.rs")?;
    assert_eq!(nested.relative_display(), "deep/nested/new_file.rs");

    // Writable: rejects root, directory, traversal, sensitive, and outside absolute paths.
    assert!(policy.resolve_writable_path("").is_err());
    assert!(policy.resolve_writable_path(".").is_err());
    assert!(policy.resolve_writable_path("src").is_err());
    assert!(policy.resolve_writable_path("../escape.txt").is_err());
    assert!(policy.resolve_writable_path(".env").is_err());
    assert!(policy.resolve_writable_path(".git/config").is_err());
    assert!(policy.resolve_writable_path("server.key").is_err());
    assert!(
        policy
            .resolve_writable_path(&outside.path().join("outside.txt").display().to_string())
            .is_err()
    );

    // Writable: symlink escape and dangling symlink rejected on Unix.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.path(), ws.path().join("escape_dir"))?;
        std::os::unix::fs::symlink(
            outside.path().join("outside.txt"),
            ws.path().join("escape_file.txt"),
        )?;
        std::os::unix::fs::symlink(
            outside.path().join("missing.txt"),
            ws.path().join("dangling.txt"),
        )?;
        assert!(policy.resolve_writable_path("escape_dir/new.txt").is_err());
        assert!(policy.resolve_writable_path("escape_file.txt").is_err());
        assert!(policy.resolve_writable_path("dangling.txt").is_err());
        assert!(policy.resolve_directory_path(Some("escape_dir")).is_err());
        assert!(policy.resolve_git_pathspec("escape_dir/foo.txt").is_err());
    }

    // Directory path check.
    assert_eq!(policy.resolve_directory_path(None)?.relative_display(), ".");
    assert_eq!(
        policy
            .resolve_directory_path(Some("src"))?
            .relative_display(),
        "src"
    );
    assert!(policy.resolve_directory_path(Some("src/lib.rs")).is_err());

    // Git pathspec checks: allows deleted/in-workspace paths, blocks flags and sensitive files.
    assert_eq!(
        policy
            .resolve_git_pathspec("src/deleted.rs")?
            .relative_display(),
        "src/deleted.rs"
    );
    assert!(policy.resolve_git_pathspec("--cached").is_err());
    assert!(policy.resolve_git_pathspec("../outside").is_err());
    assert!(policy.resolve_git_pathspec(".env").is_err());
    Ok(())
}
