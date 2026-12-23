use std::sync::Arc;

use orness_core::{PermissionMode, ToolAccess, estimate_tokens};
use orness_security::WorkspacePolicy;
use orness_tools::{ToolContext, ToolLimits, ToolRegistry};
use serde_json::json;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn phase4_repo_map_tool_and_compact_budget_fit()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    std::fs::create_dir_all(ws.path().join("src"))?;
    std::fs::write(
        ws.path().join("src/engine.rs"),
        "pub struct Planner;\nimpl Planner {\n    pub fn schedule_task(&self) -> bool { true }\n}\n",
    )?;
    std::fs::write(
        ws.path().join(".env"),
        "SECRET=ghp_123456789012345678901234\n",
    )?;

    let registry = ToolRegistry::with_phase4_defaults();
    assert_eq!(registry.list().len(), 15);
    let repo_map_tool = registry.get("repo_map").ok_or("missing repo_map tool")?;
    assert_eq!(repo_map_tool.access(), ToolAccess::ReadOnly);

    // All 15 Phase 4 tools must fit within the default 512-token tool_definitions_tokens budget.
    let compact = registry.render_compact_prompt_for_mode(PermissionMode::WorkspaceAuto, 512);
    assert!(compact.contains("repo_map"));
    assert!(compact.contains("edit_file"));
    assert!(compact.contains("git_checkpoint"));
    assert!(
        estimate_tokens(&compact) <= 512,
        "compact prompt tokens {} exceeded 512:\n{compact}",
        estimate_tokens(&compact)
    );

    let policy = Arc::new(WorkspacePolicy::new(ws.path())?);
    let ctx = ToolContext::readonly(policy, ToolLimits::default());
    let output = registry
        .execute(
            "repo_map",
            json!({"query": "schedule_task", "max_tokens": 256}),
            &ctx,
            CancellationToken::new(),
        )
        .await?;

    assert_eq!(output.tool_name, "repo_map");
    assert!(output.content.contains("src/engine.rs"));
    assert!(output.content.contains("schedule_task"));
    assert!(!output.content.contains(".env"));
    assert!(!output.content.contains("ghp_1234567890"));
    assert!(output.data["estimated_tokens"].as_u64().unwrap_or(999) <= 256);
    Ok(())
}
