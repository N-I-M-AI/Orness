use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use orness_core::{OrnessError, PermissionMode, Result, estimate_tokens};
use orness_tools::{
    ReadFileTool, Tool, ToolContext, ToolLimits, ToolOutput, ToolRegistry, WorkspacePolicy,
    truncate_utf8_bytes, validate_arguments,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

fn make_ctx(root: &std::path::Path) -> Result<ToolContext> {
    Ok(ToolContext {
        policy: Arc::new(WorkspacePolicy::new(root)?),
        limits: ToolLimits::default(),
        permission_mode: PermissionMode::ReadOnly,
    })
}

fn setup_workspace() -> std::result::Result<tempfile::TempDir, Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join(".gitignore"), "target/\nignored.log\n")?;
    std::fs::create_dir_all(dir.path().join("src/nested"))?;
    std::fs::create_dir_all(dir.path().join("target/debug"))?;
    std::fs::create_dir_all(dir.path().join(".ssh"))?;
    std::fs::create_dir_all(dir.path().join(".hidden"))?;

    std::fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    )?;
    std::fs::write(
        dir.path().join("src/main.rs"),
        "fn main() {\n    println!(\"hello ORNESS 🚀\");\n}\n",
    )?;
    std::fs::write(
        dir.path().join("src/nested/lib.rs"),
        "pub fn greet(name: &str) -> String {\n    format!(\"hi {name}\")\n}\n",
    )?;
    std::fs::write(dir.path().join("ignored.log"), "secret ignored line\n")?;
    std::fs::write(dir.path().join("target/debug/app.rs"), "fn main() {}\n")?;
    std::fs::write(dir.path().join(".hidden/note.txt"), "hidden note\n")?;
    std::fs::write(dir.path().join(".env"), "API_KEY=supersecret\n")?;
    std::fs::write(dir.path().join(".env.local"), "TOKEN=local\n")?;
    std::fs::write(dir.path().join(".env.example"), "API_KEY=placeholder\n")?;
    std::fs::write(dir.path().join("private.pem"), "PEMDATA\n")?;
    std::fs::write(dir.path().join("server.key"), "KEYDATA\n")?;
    std::fs::write(dir.path().join("id_rsa"), "SSHKEY\n")?;
    std::fs::write(dir.path().join("secrets.toml"), "token = \"abc\"\n")?;
    std::fs::write(dir.path().join(".ssh/config"), "Host example\n")?;
    std::fs::write(
        dir.path().join("blob.bin"),
        [0x89, 0x50, 0x4E, 0x47, 0x00, 0x01],
    )?;
    Ok(dir)
}

#[derive(Debug)]
struct SlowTool;

#[async_trait]
impl Tool for SlowTool {
    fn name(&self) -> &str {
        "slow_tool"
    }

    fn description(&self) -> &str {
        "Sleeps for testing timeout and cancellation handling."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "delay_ms": { "type": "integer", "minimum": 1 }
            },
            "required": ["delay_ms"],
            "additionalProperties": false
        })
    }

    async fn execute(
        &self,
        args: Value,
        _ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        let ms = args.get("delay_ms").and_then(Value::as_u64).unwrap_or(500);
        tokio::select! {
            _ = cancel.cancelled() => Err(OrnessError::Cancelled),
            _ = tokio::time::sleep(Duration::from_millis(ms)) => Ok(ToolOutput {
                tool_name: self.name().to_string(),
                summary: "completed".to_string(),
                content: "ok".to_string(),
                data: json!({}),
                truncated: false,
                duration_ms: 0,
            }),
        }
    }
}

#[test]
fn workspace_policy_blocks_traversal_sensitive_files_and_symlinks()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let ws = setup_workspace()?;
    let outside = tempfile::tempdir()?;
    let outside_file = outside.path().join("outside.txt");
    std::fs::write(&outside_file, "outside secret")?;

    let policy = WorkspacePolicy::new(ws.path())?;

    // Traversal rejected even when target does not exist.
    assert!(matches!(
        policy.resolve_existing_path("../nonexistent.txt"),
        Err(OrnessError::WorkspaceBoundary { .. })
    ));
    assert!(matches!(
        policy.resolve_existing_path(&outside_file.display().to_string()),
        Err(OrnessError::WorkspaceBoundary { .. })
    ));
    assert!(matches!(
        policy.resolve_existing_path("src/main.rs\0.txt"),
        Err(OrnessError::WorkspaceBoundary { .. })
    ));

    // Sensitive files blocked, example file allowed.
    for blocked in [
        ".env",
        ".env.local",
        "private.pem",
        "server.key",
        "id_rsa",
        "secrets.toml",
        ".ssh/config",
    ] {
        assert!(
            matches!(
                policy.resolve_existing_path(blocked),
                Err(OrnessError::WorkspaceBoundary { .. })
            ),
            "expected sensitive file to be blocked: {blocked}"
        );
    }
    let allowed = policy.resolve_existing_path(".env.example")?;
    assert_eq!(allowed.relative_display(), ".env.example");

    #[cfg(unix)]
    {
        let escape_file_link = ws.path().join("escape_file.txt");
        std::os::unix::fs::symlink(&outside_file, &escape_file_link)?;
        assert!(matches!(
            policy.resolve_existing_path("escape_file.txt"),
            Err(OrnessError::WorkspaceBoundary { .. })
        ));
        assert!(policy.is_safe_walk_entry(&escape_file_link).is_none());

        let escape_dir_link = ws.path().join("escape_dir");
        std::os::unix::fs::symlink(outside.path(), &escape_dir_link)?;
        assert!(matches!(
            policy.resolve_existing_path("escape_dir/outside.txt"),
            Err(OrnessError::WorkspaceBoundary { .. })
        ));
        assert!(matches!(
            policy.resolve_existing_path("escape_dir/missing.txt"),
            Err(OrnessError::WorkspaceBoundary { .. })
        ));
        assert!(policy.is_safe_walk_entry(&escape_dir_link).is_none());

        let internal_link = ws.path().join("alias_main.rs");
        std::os::unix::fs::symlink(ws.path().join("src/main.rs"), &internal_link)?;
        let resolved_internal = policy.resolve_existing_path("alias_main.rs")?;
        assert_eq!(resolved_internal.relative_display(), "src/main.rs");
        assert!(policy.is_safe_walk_entry(&internal_link).is_some());
    }

    Ok(())
}

#[test]
fn schema_validation_enforces_required_types_bounds_and_unknown_keys() {
    let schema = ReadFileTool::new().parameters_schema();

    assert!(validate_arguments("read_file", &schema, &json!({"path": "Cargo.toml"})).is_ok());
    assert!(
        validate_arguments(
            "read_file",
            &schema,
            &json!({"path": "Cargo.toml", "start_line": null})
        )
        .is_ok()
    );
    assert!(matches!(
        validate_arguments("read_file", &schema, &json!({})),
        Err(OrnessError::ToolValidation { .. })
    ));
    assert!(matches!(
        validate_arguments("read_file", &schema, &json!({"path": null})),
        Err(OrnessError::ToolValidation { .. })
    ));
    assert!(matches!(
        validate_arguments(
            "read_file",
            &schema,
            &json!({"path": "Cargo.toml", "extra": true})
        ),
        Err(OrnessError::ToolValidation { .. })
    ));
    assert!(matches!(
        validate_arguments(
            "read_file",
            &schema,
            &json!({"path": "Cargo.toml", "start_line": 0})
        ),
        Err(OrnessError::ToolValidation { .. })
    ));
    assert!(matches!(
        validate_arguments(
            "read_file",
            &schema,
            &json!({"path": "Cargo.toml", "start_line": "1"})
        ),
        Err(OrnessError::ToolValidation { .. })
    ));
}

#[test]
fn utf8_truncation_respects_char_boundaries() {
    let text = "hello 🚀🚀🚀🚀🚀🚀🚀 world";
    let (cut, truncated) = truncate_utf8_bytes(text, 30);
    assert!(truncated);
    assert!(cut.len() <= 30);
    assert!(cut.contains("[output truncated]"));

    let (same, not_cut) = truncate_utf8_bytes("short", 64);
    assert!(!not_cut);
    assert_eq!(same, "short");
}

#[tokio::test]
async fn read_file_supports_ranges_truncation_binary_and_dir_rejection()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let ws = setup_workspace()?;
    let mut long_lines = String::new();
    for i in 1..=300 {
        long_lines.push_str(&format!("line-{i:03} content 🚀\n"));
    }
    std::fs::write(ws.path().join("many.txt"), long_lines)?;

    let ctx = make_ctx(ws.path())?;
    let registry = ToolRegistry::with_readonly_defaults();

    let out = registry
        .execute(
            "read_file",
            json!({"path": "src/main.rs", "start_line": 1, "end_line": 2}),
            &ctx,
            CancellationToken::new(),
        )
        .await?;
    assert!(out.content.contains("fn main()"));
    assert!(out.content.contains("hello ORNESS 🚀"));
    assert!(out.truncated);
    assert_eq!(out.data["end_line"], 2);

    let mut wide_ctx = make_ctx(ws.path())?;
    wide_ctx.limits.max_output_bytes = 16_384;
    let capped = registry
        .execute(
            "read_file",
            json!({"path": "many.txt", "start_line": 1, "end_line": 300}),
            &wide_ctx,
            CancellationToken::new(),
        )
        .await?;
    assert!(capped.truncated);
    assert_eq!(capped.data["end_line"], 250);
    assert!(capped.content.contains("start_line=251"));

    let bad_range = registry
        .execute(
            "read_file",
            json!({"path": "Cargo.toml", "start_line": 5, "end_line": 2}),
            &ctx,
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(bad_range, Err(OrnessError::ToolValidation { .. })));

    let binary = registry
        .execute(
            "read_file",
            json!({"path": "blob.bin"}),
            &ctx,
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(binary, Err(OrnessError::ToolExecution { .. })));

    let dir_err = registry
        .execute(
            "read_file",
            json!({"path": "src"}),
            &ctx,
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(dir_err, Err(OrnessError::ToolExecution { .. })));
    Ok(())
}

#[tokio::test]
async fn list_directory_and_find_files_respect_gitignore_caps_and_policy()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let ws = setup_workspace()?;
    let outside = tempfile::tempdir()?;
    std::fs::write(outside.path().join("outside.rs"), "pub fn secret() {}")?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        outside.path().join("outside.rs"),
        ws.path().join("escaped.rs"),
    )?;

    let ctx = make_ctx(ws.path())?;
    let registry = ToolRegistry::with_readonly_defaults();

    let listed = registry
        .execute(
            "list_directory",
            json!({"path": ".", "max_depth": 1, "max_entries": 20}),
            &ctx,
            CancellationToken::new(),
        )
        .await?;
    assert!(listed.content.contains("Cargo.toml"));
    assert!(listed.content.contains("src/"));
    assert!(!listed.content.contains("ignored.log"));
    assert!(!listed.content.contains("target/"));
    assert!(!listed.content.contains(".env\n"));
    assert!(!listed.content.contains("private.pem"));
    assert!(!listed.content.contains("escaped.rs"));
    assert!(!listed.content.contains("nested/lib.rs"));

    let listed_hidden = registry
        .execute(
            "list_directory",
            json!({"path": ".", "max_depth": 2, "include_hidden": true}),
            &ctx,
            CancellationToken::new(),
        )
        .await?;
    assert!(listed_hidden.content.contains(".hidden/note.txt"));
    assert!(listed_hidden.content.contains(".env.example"));
    assert!(!listed_hidden.content.contains(".ssh/config"));
    assert!(!listed_hidden.content.contains("secrets.toml"));

    let limited = registry
        .execute(
            "list_directory",
            json!({"path": ".", "max_depth": 3, "max_entries": 2}),
            &ctx,
            CancellationToken::new(),
        )
        .await?;
    assert!(limited.truncated);

    let found_rs = registry
        .execute(
            "find_files",
            json!({"pattern": "*.rs"}),
            &ctx,
            CancellationToken::new(),
        )
        .await?;
    assert!(found_rs.content.contains("src/main.rs"));
    assert!(found_rs.content.contains("src/nested/lib.rs"));
    assert!(!found_rs.content.contains("target/debug/app.rs"));
    assert!(!found_rs.content.contains("escaped.rs"));

    let bad_glob = registry
        .execute(
            "find_files",
            json!({"pattern": "[invalid"}),
            &ctx,
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(bad_glob, Err(OrnessError::ToolValidation { .. })));

    let found_capped = registry
        .execute(
            "find_files",
            json!({"pattern": "*.rs", "max_results": 1}),
            &ctx,
            CancellationToken::new(),
        )
        .await?;
    assert!(found_capped.truncated);
    Ok(())
}

#[tokio::test]
async fn search_code_supports_regex_literal_glob_single_file_and_caps()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let ws = setup_workspace()?;
    let ctx = make_ctx(ws.path())?;
    let registry = ToolRegistry::with_readonly_defaults();

    let regex_out = registry
        .execute(
            "search_code",
            json!({"pattern": "fn (main|greet)", "glob": "*.rs"}),
            &ctx,
            CancellationToken::new(),
        )
        .await?;
    assert!(regex_out.content.contains("src/main.rs:1:"));
    assert!(regex_out.content.contains("src/nested/lib.rs:1:"));
    assert!(!regex_out.content.contains("target/debug/app.rs"));
    assert!(!regex_out.content.contains("supersecret"));

    let literal_out = registry
        .execute(
            "search_code",
            json!({"pattern": "println!(\"hello", "literal": true, "case_sensitive": true}),
            &ctx,
            CancellationToken::new(),
        )
        .await?;
    assert!(literal_out.content.contains("src/main.rs:2:"));

    let case_miss = registry
        .execute(
            "search_code",
            json!({"pattern": "orness", "case_sensitive": true}),
            &ctx,
            CancellationToken::new(),
        )
        .await?;
    assert!(case_miss.content.contains("No matches"));

    let single_file = registry
        .execute(
            "search_code",
            json!({"pattern": "demo", "path": "Cargo.toml"}),
            &ctx,
            CancellationToken::new(),
        )
        .await?;
    assert!(single_file.content.contains("Cargo.toml:2:"));

    let capped = registry
        .execute(
            "search_code",
            json!({"pattern": "fn ", "max_matches": 1}),
            &ctx,
            CancellationToken::new(),
        )
        .await?;
    assert!(capped.truncated);

    let bad_regex = registry
        .execute(
            "search_code",
            json!({"pattern": "(unclosed"}),
            &ctx,
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(bad_regex, Err(OrnessError::ToolValidation { .. })));

    let env_blocked = registry
        .execute(
            "search_code",
            json!({"pattern": "supersecret", "path": ".env"}),
            &ctx,
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(
        env_blocked,
        Err(OrnessError::WorkspaceBoundary { .. })
    ));
    Ok(())
}

#[tokio::test]
async fn registry_enforces_timeouts_cancellation_unknown_tools_and_compact_prompt()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let ws = setup_workspace()?;
    let mut registry = ToolRegistry::with_readonly_defaults();
    let prompt = registry.render_compact_prompt(512);
    assert!(prompt.contains("read_file"));
    assert!(prompt.contains("list_directory"));
    assert!(prompt.contains("find_files"));
    assert!(prompt.contains("search_code"));
    assert!(estimate_tokens(&prompt) < 512);

    registry.register(Arc::new(SlowTool))?;

    let mut ctx = make_ctx(ws.path())?;
    ctx.limits.execution_timeout = Duration::from_millis(60);

    let unknown = registry
        .execute("write_file", json!({}), &ctx, CancellationToken::new())
        .await;
    assert!(matches!(unknown, Err(OrnessError::ToolNotFound { .. })));

    let timed = registry
        .execute(
            "slow_tool",
            json!({"delay_ms": 500}),
            &ctx,
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(timed, Err(OrnessError::Timeout { .. })));

    ctx.limits.execution_timeout = Duration::from_secs(5);
    let cancel = CancellationToken::new();
    let cancel_child = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        cancel_child.cancel();
    });
    let cancelled = registry
        .execute("slow_tool", json!({"delay_ms": 500}), &ctx, cancel)
        .await;
    assert!(matches!(cancelled, Err(OrnessError::Cancelled)));
    Ok(())
}
