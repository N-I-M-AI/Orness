use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use orness_core::{
    AgentConfig, ContextBudget, GenerationParams, ModelProfileRegistry, TerminalConfig, ToolAccess,
};
use orness_eval::{
    EvalApprovalHandler, EvalCategory, EvalConfig, EvalLanguage, EvalMode, EvalRunner, EvalTask,
    EvalVerification, PlanReviewKind, RunVariant, TaskFile, TaskOutcomeStatus, ToolchainMatrix,
    ToolchainStatus, TypeScriptRunner, builtin_tasks, extract_raw_file_updates,
    materialize_task_workspace, probe_toolchains, verify_task_outcome,
};
use orness_providers::{MockProvider, MockResponse};
use orness_security::{ApprovalDecision, ApprovalHandler, ApprovalRequest};
use tokio_util::sync::CancellationToken;

fn default_eval_config(mode: EvalMode) -> EvalConfig {
    let registry = ModelProfileRegistry::with_builtins();
    let profile = registry.resolve("nim-2-coder").clone();
    EvalConfig {
        mode,
        backend_model: profile.default_ollama_tag.clone(),
        profile,
        budget: ContextBudget::default(),
        generation_overrides: GenerationParams {
            seed: Some(42),
            ..Default::default()
        },
        agent_config: AgentConfig::default(),
        terminal_config: TerminalConfig::default(),
        languages: Vec::new(),
        task_ids: Vec::new(),
        categories: Vec::new(),
        task_timeout_secs: 60,
        use_repair_for_repair_tasks: true,
    }
}

#[tokio::test]
async fn builtin_suite_covers_all_languages_categories_and_fails_unpatched()
-> Result<(), Box<dyn std::error::Error>> {
    let tasks = builtin_tasks();
    assert_eq!(tasks.len(), 10);

    let langs: BTreeSet<EvalLanguage> = tasks.iter().map(|t| t.language).collect();
    for expected in EvalLanguage::all() {
        assert!(langs.contains(&expected), "missing language {expected}");
    }

    let cats: BTreeSet<EvalCategory> = tasks.iter().map(|t| t.category).collect();
    for expected in [
        EvalCategory::BugFix,
        EvalCategory::MultiFile,
        EvalCategory::TargetedEdit,
        EvalCategory::Repair,
        EvalCategory::PlanReview,
    ] {
        assert!(cats.contains(&expected), "missing category {expected}");
    }

    let toolchains = probe_toolchains(CancellationToken::new()).await;
    let term_cfg = TerminalConfig::default();

    for task in &tasks {
        if !task.requires_language_toolchain() || !toolchains.is_available(task.language) {
            continue;
        }
        let dir = tempfile::tempdir()?;
        materialize_task_workspace(task, dir.path())?;
        let snap = BTreeMap::new();
        let (passed, detail) = verify_task_outcome(
            task,
            "",
            dir.path(),
            &snap,
            &toolchains,
            &term_cfg,
            CancellationToken::new(),
        )
        .await;
        assert!(
            !passed,
            "task '{}' should fail verification before patching, but passed: {detail}",
            task.id
        );
    }

    Ok(())
}

#[test]
fn raw_file_extraction_handles_markers_fences_and_single_file_fallback() {
    let task = builtin_tasks()
        .into_iter()
        .find(|t| t.id == "py-bugfix-discount")
        .unwrap_or_else(unreachable_task);

    let marked = "Here is the fix:\n<<<FILE:pricing.py>>>\ndef apply_discount(x, c=0.0):\n    return 0.0\n<<<END_FILE>>>\n";
    let extracted = extract_raw_file_updates(marked, &task);
    assert_eq!(extracted.len(), 1);
    assert!(
        extracted
            .get("pricing.py")
            .is_some_and(|s| s.contains("return 0.0"))
    );

    let fenced = "**pricing.py**\n```python\ndef apply_discount(x, c=0.0):\n    return 42.0\n```\n";
    let extracted_fenced = extract_raw_file_updates(fenced, &task);
    assert!(
        extracted_fenced
            .get("pricing.py")
            .is_some_and(|s| s.contains("return 42.0"))
    );

    let single_unnamed = "```python\ndef apply_discount(x, c=0.0):\n    return 99.0\n```\n";
    let extracted_single = extract_raw_file_updates(single_unnamed, &task);
    assert!(
        extracted_single
            .get("pricing.py")
            .is_some_and(|s| s.contains("return 99.0"))
    );

    let bare_code = "def apply_discount(x, c=0.0):\n    return 12.5\n";
    let extracted_bare = extract_raw_file_updates(bare_code, &task);
    assert!(
        extracted_bare
            .get("pricing.py")
            .is_some_and(|s| s.contains("return 12.5"))
    );

    let bare_prose = "You should change > to >= in pricing.py.";
    assert!(extract_raw_file_updates(bare_prose, &task).is_empty());
}

#[tokio::test]
async fn eval_runner_skips_unavailable_toolchains_honestly()
-> Result<(), Box<dyn std::error::Error>> {
    let mut languages = BTreeMap::new();
    for lang in EvalLanguage::all() {
        languages.insert(
            lang,
            ToolchainStatus {
                language: lang,
                available: false,
                binary: None,
                version: None,
                note: Some(format!("{lang} runtime intentionally absent in test")),
            },
        );
    }
    let matrix = ToolchainMatrix {
        languages,
        python_binary: None,
        typescript_runner: TypeScriptRunner::Unavailable,
    };

    let mock = Arc::new(MockProvider::new());
    // java-plan-gateway does NOT need javac; enqueue a valid plan for ORNESS mode.
    mock.enqueue(MockResponse::content([
        "## Summary\nAdd token-bucket rate limiting.\n\n\
         ## Steps\n\
         1. Update `GatewayConfig.java` — add maxRequestsPerSecond field.\n\
         2. Update `ApiGateway.java` — check client token bucket and return HTTP 429 when exceeded.\n\n\
         ## Affected Files\n- `GatewayConfig.java`\n- `ApiGateway.java`\n\n\
         ## Risks\n- Thread safety under concurrent clients.\n\n\
         ## Verification\n- Run unit tests covering 429 responses.\n",
    ]));

    let mut cfg = default_eval_config(EvalMode::Orness);
    cfg.task_ids = vec![
        "java-bugfix-range".to_string(),
        "java-plan-gateway".to_string(),
    ];

    let runner = EvalRunner::new(mock, builtin_tasks()).with_toolchain_matrix(matrix);
    let report = runner.run(&cfg, CancellationToken::new(), None).await?;

    assert_eq!(report.runs.len(), 2);
    let range_run = report
        .runs
        .iter()
        .find(|r| r.task_id == "java-bugfix-range")
        .ok_or("missing java-bugfix-range run")?;
    assert_eq!(
        range_run.status,
        TaskOutcomeStatus::SkippedToolchainUnavailable
    );
    assert!(range_run.verification_summary.contains("absent in test"));

    let plan_run = report
        .runs
        .iter()
        .find(|r| r.task_id == "java-plan-gateway")
        .ok_or("missing java-plan-gateway run")?;
    assert_eq!(plan_run.status, TaskOutcomeStatus::Passed);

    let summary = report
        .summaries
        .get(&RunVariant::Orness)
        .ok_or("missing orness summary")?;
    assert_eq!(summary.total_tasks, 2);
    assert_eq!(summary.evaluated_tasks, 1);
    assert_eq!(summary.passed, 1);
    assert_eq!(summary.skipped, 1);
    assert!((summary.pass_rate_pct - 100.0).abs() < 0.01);
    Ok(())
}

#[tokio::test]
async fn eval_runner_compare_mode_measures_delta_redacts_secrets_and_writes_artifacts()
-> Result<(), Box<dyn std::error::Error>> {
    // Use a self-contained portable sh verification task so this test is 100% deterministic
    // regardless of host language runtimes.
    let task = EvalTask {
        id: "portable-repair-demo".to_string(),
        title: "Fix marker value in status.txt".to_string(),
        language: EvalLanguage::Rust,
        category: EvalCategory::Repair,
        prompt: "Update `status.txt` so it contains `FIXED` instead of `BROKEN`.".to_string(),
        files: vec![TaskFile {
            path: "status.txt".to_string(),
            content: "BROKEN\n".to_string(),
            is_test: false,
        }],
        verification: EvalVerification::Command {
            command_template: "grep -q FIXED status.txt".to_string(),
            timeout_secs: 10,
        },
    };

    let mock = Arc::new(MockProvider::new());
    // 1. Raw response fails to update file and includes a fake secret that must be redacted.
    mock.enqueue(MockResponse::content([
        "I think it might be BROKEN with token ghp_1234567890abcdef1234567890abcdef1234.",
    ]));
    // 2. ORNESS repair attempt: first emits a malformed tool call (to exercise recovery metrics),
    // then calls edit_file, then final summary.
    mock.enqueue(MockResponse::content([
        "<tool_call>not-valid-json</tool_call>",
    ]));
    mock.enqueue(MockResponse::content([
        "<tool_call>{\"name\":\"edit_file\",\"arguments\":{\"path\":\"status.txt\",\"old_text\":\"BROKEN\",\"new_text\":\"FIXED\"}}</tool_call>",
    ]));
    mock.enqueue(MockResponse::content([
        "Applied targeted edit to status.txt; key sk-ant-api03-secretvalue1234567890abcdef.",
    ]));

    let mut languages = BTreeMap::new();
    for lang in EvalLanguage::all() {
        languages.insert(
            lang,
            ToolchainStatus {
                language: lang,
                available: true,
                binary: Some("sh".to_string()),
                version: Some("synthetic".to_string()),
                note: None,
            },
        );
    }
    let matrix = ToolchainMatrix {
        languages,
        python_binary: Some("python3".to_string()),
        typescript_runner: TypeScriptRunner::NodeNative,
    };

    let cfg = default_eval_config(EvalMode::Compare);
    let runner = EvalRunner::new(mock, vec![task]).with_toolchain_matrix(matrix);
    let report = runner.run(&cfg, CancellationToken::new(), None).await?;

    assert!(report.metadata.is_simulated);
    assert_eq!(report.runs.len(), 2);

    let raw_run = report
        .runs
        .iter()
        .find(|r| r.variant == RunVariant::Raw)
        .ok_or("missing raw run")?;
    assert_eq!(raw_run.status, TaskOutcomeStatus::Failed);

    let orness_run = report
        .runs
        .iter()
        .find(|r| r.variant == RunVariant::Orness)
        .ok_or("missing orness run")?;
    assert_eq!(orness_run.status, TaskOutcomeStatus::Passed);
    assert_eq!(orness_run.malformed_tool_calls, 1);
    assert_eq!(orness_run.recoveries_triggered, 1);
    assert_eq!(orness_run.tool_calls_succeeded, 1);
    assert_eq!(report.pass_rate_delta_pct, Some(100.0));

    let out_dir = tempfile::tempdir()?;
    let base = out_dir.path().join("eval_report");
    let written = report.write_artifact(&base)?;
    assert_eq!(written.len(), 2);

    for path in written {
        let content = std::fs::read_to_string(&path)?;
        assert!(
            !content.contains("ghp_1234567890abcdef1234567890abcdef1234"),
            "secret leaked into artifact {}",
            path.display()
        );
        assert!(
            !content.contains("sk-ant-api03-secretvalue1234567890abcdef"),
            "secret leaked into artifact {}",
            path.display()
        );
    }

    let md = report.render_markdown();
    assert!(md.contains("SIMULATED (Mock Provider"));
    assert!(md.contains("+100.0 percentage points"));
    Ok(())
}

#[tokio::test]
async fn eval_approval_handler_denies_destructive_and_allows_workspace_ops()
-> Result<(), Box<dyn std::error::Error>> {
    let handler = EvalApprovalHandler;
    let destructive = ApprovalRequest {
        id: "req-1".to_string(),
        tool_name: "run_command".to_string(),
        access: ToolAccess::Execute,
        summary: "rm -rf /".to_string(),
        target: None,
        diff_preview: None,
        command_preview: Some("rm -rf /".to_string()),
        destructive: true,
        session_scope: "execute:run_command".to_string(),
    };
    let decision = handler
        .request_approval(&destructive, CancellationToken::new())
        .await?;
    assert_eq!(decision, ApprovalDecision::Deny);

    let safe = ApprovalRequest {
        destructive: false,
        ..destructive
    };
    let decision_safe = handler
        .request_approval(&safe, CancellationToken::new())
        .await?;
    assert_eq!(decision_safe, ApprovalDecision::AllowOnce);
    Ok(())
}

#[tokio::test]
async fn plan_review_verification_detects_read_only_violation()
-> Result<(), Box<dyn std::error::Error>> {
    let task = EvalTask {
        id: "ro-check".to_string(),
        title: "Read-only check".to_string(),
        language: EvalLanguage::Rust,
        category: EvalCategory::PlanReview,
        prompt: "Review file".to_string(),
        files: vec![TaskFile {
            path: "a.rs".to_string(),
            content: "fn main() {}\n".to_string(),
            is_test: false,
        }],
        verification: EvalVerification::StructuredOutput {
            kind: PlanReviewKind::Review,
            review_paths: vec!["a.rs".to_string()],
            min_structured_items: 1,
            required_term_groups: vec![vec!["main".to_string()]],
            require_read_only: true,
        },
    };
    let dir = tempfile::tempdir()?;
    materialize_task_workspace(&task, dir.path())?;
    let mut initial = BTreeMap::new();
    initial.insert("a.rs".to_string(), "fn main() {}\n".to_string());

    // Mutate file -> must fail read-only verification!
    std::fs::write(dir.path().join("a.rs"), "fn mutated() {}\n")?;
    let toolchains = ToolchainMatrix {
        languages: BTreeMap::new(),
        python_binary: None,
        typescript_runner: TypeScriptRunner::Unavailable,
    };
    let good_review =
        "## Summary\nChecked main.\n## Findings\n- [LOW] `a.rs:1` — Empty main | Fix: Add body.\n";
    let (passed, detail) = verify_task_outcome(
        &task,
        good_review,
        dir.path(),
        &initial,
        &toolchains,
        &TerminalConfig::default(),
        CancellationToken::new(),
    )
    .await;
    assert!(!passed);
    assert!(detail.contains("read-only violation"));
    Ok(())
}

fn unreachable_task() -> EvalTask {
    EvalTask {
        id: "fallback".to_string(),
        title: "fallback".to_string(),
        language: EvalLanguage::Python,
        category: EvalCategory::BugFix,
        prompt: String::new(),
        files: Vec::new(),
        verification: EvalVerification::Command {
            command_template: "true".to_string(),
            timeout_secs: 5,
        },
    }
}
