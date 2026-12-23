use std::sync::Arc;

use orness_agent::{
    AgentEngine, AgentMode, AgentRunConfig, RepairConfig, RepairEvent, RepairStatus, ReviewScope,
    ReviewSeverity, extract_failure_diagnostics,
};
use orness_core::{
    AgentConfig, ContextBudget, GenerationParams, ModelProfileRegistry, OrnessError, PermissionMode,
};
use orness_providers::{MockProvider, MockResponse};
use orness_security::{ApprovalDecision, AutoApproveHandler, ScriptedApprovalHandler};
use orness_tools::{ToolContext, ToolLimits, ToolRegistry, WorkspacePolicy};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn make_cfg(mode: PermissionMode) -> AgentRunConfig {
    let registry = ModelProfileRegistry::with_builtins();
    let profile = registry.resolve("nim-2-coder").clone();
    AgentRunConfig {
        backend_model: profile.default_ollama_tag.clone(),
        enable_thinking: None,
        profile,
        permission_mode: mode,
        budget: ContextBudget::default(),
        generation_overrides: GenerationParams::default(),
        agent: AgentConfig::default(),
        prior_history: Vec::new(),
        workspace_instructions: None,
        project_memories: None,
        inject_repo_context: false,
        auto_compact_threshold_pct: 80,
        mode: AgentMode::Standard,
    }
}

#[tokio::test]
async fn planning_mode_forces_readonly_preserves_session_policy_and_parses_structured_plan()
-> Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    std::fs::write(
        ws.path().join("lib.rs"),
        "pub fn add(a: i32, b: i32) -> i32 { a + b }\n",
    )?;
    let policy = Arc::new(WorkspacePolicy::new(ws.path())?);
    let tool_ctx = ToolContext::with_mode(
        policy,
        ToolLimits::default(),
        PermissionMode::WorkspaceAuto,
        Arc::new(AutoApproveHandler::new(ApprovalDecision::AllowOnce)),
    );
    let session_policy = Arc::clone(&tool_ctx.permission_policy);

    let mock = Arc::new(MockProvider::new());
    // Step 1: Model reads lib.rs and attempts an illegal write_file in Plan mode.
    mock.enqueue(MockResponse::content([
        "<tool_call>{\"name\":\"read_file\",\"arguments\":{\"path\":\"lib.rs\"}}</tool_call>\n\
         <tool_call>{\"name\":\"write_file\",\"arguments\":{\"path\":\"evil.txt\",\"content\":\"nope\"}}</tool_call>",
    ]));
    // Step 2: Model returns structured plan.
    mock.enqueue(MockResponse::content(["## Summary\n\
         Add checked arithmetic helper to `lib.rs`.\n\n\
         ## Steps\n\
         1. Update `lib.rs` — add `checked_add` helper using `i32::checked_add`.\n\
         2. Add unit tests in `tests/math.rs` — verify overflow handling.\n\n\
         ## Affected Files\n\
         - `lib.rs`\n\
         - `tests/math.rs`\n\n\
         ## Risks\n\
         - Overflow behavior must return `None` rather than wrap.\n\n\
         ## Verification\n\
         - cargo test\n"]));

    let engine = AgentEngine::new(
        mock,
        Arc::new(ToolRegistry::with_phase4_defaults()),
        tool_ctx,
    );
    let cfg = make_cfg(PermissionMode::WorkspaceAuto);

    let (result, plan) = engine
        .run_plan(
            "Add overflow-safe addition",
            &cfg,
            CancellationToken::new(),
            None,
        )
        .await?;

    // Must not have mutated workspace even though caller's mode was WorkspaceAuto!
    assert!(!ws.path().join("evil.txt").exists());
    // Caller's session PermissionPolicy must remain WorkspaceAuto (not clobbered to ReadOnly).
    assert_eq!(session_policy.mode(), PermissionMode::WorkspaceAuto);

    assert_eq!(result.tool_calls.len(), 2);
    assert!(result.tool_calls[0].ok);
    assert!(!result.tool_calls[1].ok);

    assert_eq!(plan.steps.len(), 2);
    assert_eq!(plan.steps[0].number, 1);
    assert!(plan.affected_files.iter().any(|f| f == "lib.rs"));
    assert_eq!(plan.risks.len(), 1);
    assert_eq!(plan.verification.len(), 1);
    Ok(())
}

#[tokio::test]
async fn review_mode_inspects_files_readonly_and_parses_ranked_findings()
-> Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    std::fs::write(
        ws.path().join("auth.rs"),
        "pub fn check(token: &str) -> bool { token == \"hardcoded\" }\n",
    )?;
    let policy = Arc::new(WorkspacePolicy::new(ws.path())?);
    let tool_ctx = ToolContext::with_mode(
        policy,
        ToolLimits::default(),
        PermissionMode::WorkspaceAuto,
        Arc::new(AutoApproveHandler::new(ApprovalDecision::AllowOnce)),
    );

    let mock = Arc::new(MockProvider::new());
    mock.enqueue(MockResponse::content([
        "## Summary\n\
         Found hardcoded credential comparison and missing constant-time check.\n\n\
         ## Findings\n\
         - [LOW] `auth.rs:1` — Function lacks doc comment | Fix: Add concise rustdoc comment.\n\
         - [HIGH] `auth.rs:1` — Hardcoded token literal in source | Fix: Load secret from environment and redact logs.\n",
    ]));

    let engine = AgentEngine::new(
        mock,
        Arc::new(ToolRegistry::with_phase4_defaults()),
        tool_ctx,
    );
    let cfg = make_cfg(PermissionMode::WorkspaceAuto);

    let (_res, review) = engine
        .run_review(
            &ReviewScope::Paths(vec!["auth.rs".to_string()]),
            Some("security"),
            &cfg,
            CancellationToken::new(),
            None,
        )
        .await?;

    assert_eq!(review.findings.len(), 2);
    // Findings are sorted by severity (High before Low).
    assert_eq!(review.findings[0].severity, ReviewSeverity::High);
    assert_eq!(review.findings[0].location, "auth.rs:1");
    assert!(review.findings[0].suggested_fix.contains("environment"));
    assert_eq!(review.findings[1].severity, ReviewSeverity::Low);
    Ok(())
}

#[tokio::test]
async fn test_driven_repair_detects_patches_and_verifies_fix_respecting_approvals()
-> Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    let target_file = ws.path().join("value.txt");
    std::fs::write(&target_file, "broken\n")?;

    let policy = Arc::new(WorkspacePolicy::new(ws.path())?);
    // Review mode requires approvals for:
    // 1. Initial detect command (`grep -q fixed value.txt`) -> AllowSession (so verify doesn't re-prompt)
    // 2. Patch `edit_file` -> AllowOnce
    let scripted = Arc::new(ScriptedApprovalHandler::new([
        ApprovalDecision::AllowSession,
        ApprovalDecision::AllowOnce,
    ]));
    let tool_ctx = ToolContext::with_mode(
        policy,
        ToolLimits::default(),
        PermissionMode::Review,
        scripted.clone(),
    );

    let mock = Arc::new(MockProvider::new());
    mock.enqueue(MockResponse::content([
        "<tool_call>{\"name\":\"edit_file\",\"arguments\":{\"path\":\"value.txt\",\"old_text\":\"broken\",\"new_text\":\"fixed\"}}</tool_call>",
    ]));
    mock.enqueue(MockResponse::content([
        "Replaced `broken` with `fixed` in `value.txt`.",
    ]));

    let engine = AgentEngine::new(
        mock,
        Arc::new(ToolRegistry::with_phase4_defaults()),
        tool_ctx,
    );

    // Read-only mode must reject repair cleanly before running any command.
    let ro_cfg = make_cfg(PermissionMode::ReadOnly);
    let ro_err = engine
        .run_repair(
            &RepairConfig::new("grep -q fixed value.txt", 2),
            &ro_cfg,
            CancellationToken::new(),
            None,
        )
        .await;
    assert!(matches!(ro_err, Err(OrnessError::PermissionDenied { .. })));

    // Review mode executes detect -> patch -> verify and succeeds!
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<RepairEvent>();
    let review_cfg = make_cfg(PermissionMode::Review);
    let verify_cmd = if cfg!(windows) {
        "findstr /C:\"fixed\" value.txt >nul || (echo error: expected fixed 1>&2 & exit /b 1)"
    } else {
        "grep -q fixed value.txt || (echo 'error: expected fixed' >&2; exit 1)"
    };
    let repair_res = engine
        .run_repair(
            &RepairConfig::new(verify_cmd, 3),
            &review_cfg,
            CancellationToken::new(),
            Some(ev_tx),
        )
        .await?;

    assert_eq!(repair_res.status, RepairStatus::Fixed);
    assert_eq!(repair_res.attempts.len(), 1);
    assert!(repair_res.attempts[0].verification_passed);
    assert_eq!(std::fs::read_to_string(&target_file)?, "fixed\n");
    assert_eq!(scripted.recorded_requests().len(), 2);

    let mut saw_finished = false;
    while let Ok(ev) = ev_rx.try_recv() {
        if matches!(
            ev,
            RepairEvent::Finished {
                status: RepairStatus::Fixed,
                ..
            }
        ) {
            saw_finished = true;
        }
    }
    assert!(saw_finished);

    // Running repair again now short-circuits as AlreadyPassing!
    let second = engine
        .run_repair(
            &RepairConfig::new("grep -q fixed value.txt", 2),
            &review_cfg,
            CancellationToken::new(),
            None,
        )
        .await?;
    assert_eq!(second.status, RepairStatus::AlreadyPassing);
    assert!(second.attempts.is_empty());

    // Diagnostic extractor scrubs secrets and extracts high-signal error lines.
    let diag = extract_failure_diagnostics(
        "running 1 test\ntest foo ... FAILED\n",
        "error[E0308]: mismatched types with sk-proj-secretKeyValue1234567890abcdef\n --> src/lib.rs:4:5\n",
        1024,
    );
    assert!(diag.contains("error[E0308]"));
    assert!(!diag.contains("sk-proj-secretKeyValue"));
    assert!(diag.contains("[REDACTED:api_key]"));

    Ok(())
}
