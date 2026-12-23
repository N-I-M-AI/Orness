use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use orness_core::{
    AgentConfig, ContextBudget, GenerationParams, McpConfig, McpServerConfig, MemoryConfig,
    ModelInfo, ModelProfileRegistry, PermissionMode, RoutingConfig, TerminalConfig,
};
use orness_mcp::McpManager;
use orness_providers::{MockProvider, MockResponse};
use orness_security::WorkspacePolicy;
use orness_tui::{
    AppEvent, ChatSession, DrawerTab, SessionConfig, TuiApp, TuiOptions, TuiTheme, render_app,
};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
    let buf = terminal.backend().buffer();
    let area = buf.area;
    let mut lines = Vec::new();
    for y in 0..area.height {
        let mut line = String::new();
        for x in 0..area.width {
            line.push_str(buf[(x, y)].symbol());
        }
        lines.push(line.trim_end().to_string());
    }
    lines.join("\n")
}

fn send_text(app: &mut TuiApp, text: &str) {
    for ch in text.chars() {
        app.handle_key_event(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
}

async fn drain_until_idle(
    app: &mut TuiApp,
    rx: &mut mpsc::UnboundedReceiver<AppEvent>,
) -> Result<(), Box<dyn std::error::Error>> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while app.status.is_busy() && tokio::time::Instant::now() < deadline {
        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(50), rx.recv()).await {
            app.handle_app_event(ev);
        }
    }
    while let Ok(ev) = rx.try_recv() {
        app.handle_app_event(ev);
    }
    Ok(())
}

fn write_mock_mcp_script(dir: &Path) -> Result<(String, Vec<String>), Box<dyn std::error::Error>> {
    #[cfg(unix)]
    {
        let script = dir.join("tui_mock_mcp.sh");
        let body = r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"tui-mcp","version":"1.0"}}}\n' "$id"
      ;;
    *'"method":"tools/list"'*)
      id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"ping","description":"Ping external service","inputSchema":{"type":"object","properties":{},"additionalProperties":false}}]}}\n' "$id"
      ;;
  esac
done
"#;
        std::fs::write(&script, body)?;
        Ok(("/bin/sh".to_string(), vec![script.display().to_string()]))
    }
    #[cfg(windows)]
    {
        let script = dir.join("tui_mock_mcp.ps1");
        let body = r#"[Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
while ($null -ne ($line = [Console]::In.ReadLine())) {
    if ([string]::IsNullOrWhiteSpace($line)) { continue }
    $msg = $line | ConvertFrom-Json
    $id = $msg.id
    if ($msg.method -eq 'initialize') {
        [Console]::Out.WriteLine("{`"jsonrpc`":`"2.0`",`"id`":$id,`"result`":{`"protocolVersion`":`"2024-11-05`",`"capabilities`":{`"tools`":{}},`"serverInfo`":{`"name`":`"tui-mcp`",`"version`":`"1.0`"}}}")
        [Console]::Out.Flush()
    } elseif ($msg.method -eq 'tools/list') {
        [Console]::Out.WriteLine("{`"jsonrpc`":`"2.0`",`"id`":$id,`"result`":{`"tools`":[{`"name`":`"ping`",`"description`":`"Ping external service`",`"inputSchema`":{`"type`":`"object`",`"properties`":{},`"additionalProperties`":false}}]}}")
        [Console]::Out.Flush()
    }
}
"#;
        std::fs::write(&script, body)?;
        Ok((
            "powershell".to_string(),
            vec![
                "-NoProfile".to_string(),
                "-ExecutionPolicy".to_string(),
                "Bypass".to_string(),
                "-File".to_string(),
                script.display().to_string(),
            ],
        ))
    }
}

#[tokio::test]
async fn tui_plan_review_mcp_and_routing_visibility() -> Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    std::fs::write(ws.path().join("app.rs"), "pub fn run() -> i32 { 42 }\n")?;
    let (mcp_cmd, mcp_args) = write_mock_mcp_script(ws.path())?;
    let policy = Arc::new(WorkspacePolicy::new(ws.path())?);

    let mut servers = BTreeMap::new();
    servers.insert(
        "local".to_string(),
        McpServerConfig {
            command: mcp_cmd,
            args: mcp_args,
            env: BTreeMap::new(),
            cwd: None,
            enabled: true,
            timeout_secs: Some(10),
            require_approval: true,
        },
    );
    let mcp_cfg = McpConfig {
        enabled: true,
        default_timeout_secs: 10,
        max_output_bytes: 2048,
        servers,
    };
    let mgr =
        Arc::new(McpManager::connect_all(&mcp_cfg, Some(&policy), CancellationToken::new()).await);

    let registry = ModelProfileRegistry::with_builtins();
    let profile = registry.resolve("nim-2-coder").clone();
    let routing = RoutingConfig {
        default: Some("nim-2-coder".to_string()),
        planning: Some("nim-3-coder".to_string()),
        review: Some("nim-3-coder".to_string()),
        coding: Some("nim-2-coder".to_string()),
        fast: None,
        fallback: Some("nim-2-coder".to_string()),
    };
    let installed = vec![ModelInfo {
        name: "hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M".to_string(),
        ..Default::default()
    }];

    let session = ChatSession::new(SessionConfig {
        session_id: Some("tui-p6".to_string()),
        profile,
        backend_model: "hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M".to_string(),
        permission_mode: PermissionMode::Review,
        context_budget: ContextBudget::default(),
        generation_overrides: GenerationParams::default(),
        agent_config: AgentConfig::default(),
        terminal_config: TerminalConfig::default(),
        memory_config: MemoryConfig {
            enabled: false,
            ..Default::default()
        },
        memory_store: None,
        workspace_instructions: None,
        inject_repo_context: false,
        agent_mode: false,
        workspace_root: ws.path().to_path_buf(),
        show_thinking: true,
        enable_thinking: None,
        stream: true,
    })
    .with_phase6_context(routing, installed, mcp_cfg, Some(Arc::clone(&mgr)));

    let mock = Arc::new(MockProvider::new());
    // 1. Plan response
    mock.enqueue(MockResponse::content([
        "## Summary\nAdd CLI flag.\n\n## Steps\n1. Edit `app.rs` — update `run`.\n\n## Risks\n- Keep return type stable.\n\n## Verification\n- cargo test\n",
    ]));
    // 2. Review response
    mock.enqueue(MockResponse::content([
        "## Summary\nOne minor note.\n\n## Findings\n- [LOW] `app.rs:1` — Missing doc comment | Fix: Add rustdoc.\n",
    ]));

    let (mut app, mut rx) = TuiApp::new(
        mock,
        registry,
        session,
        TuiOptions {
            theme: TuiTheme::plain(),
            show_drawer: true,
            tick_rate_ms: 50,
        },
    );
    app.drawer_tab = DrawerTab::Context;

    // Dispatch /mcp and /tools
    send_text(&mut app, "/mcp");
    app.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    send_text(&mut app, "/tools");
    app.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

    // Dispatch /plan (should fallback from missing nim-3-coder -> installed nim-2-coder!)
    send_text(&mut app, "/plan Add CLI flag");
    app.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    drain_until_idle(&mut app, &mut rx).await?;
    assert!(app.session.last_plan.is_some());
    assert!(
        app.session
            .last_route
            .as_ref()
            .is_some_and(|r| r.used_fallback)
    );

    // Dispatch /review app.rs
    send_text(&mut app, "/review app.rs");
    app.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    drain_until_idle(&mut app, &mut rx).await?;
    assert_eq!(
        app.session.last_review.as_ref().map(|r| r.findings.len()),
        Some(1)
    );

    // Render TUI frame and verify routing, MCP, and structured output appear cleanly!
    let mut terminal = Terminal::new(TestBackend::new(120, 36))?;
    terminal.draw(|f| render_app(f, &mut app))?;
    let rendered = buffer_text(&terminal);
    assert!(rendered.contains("Model Routing & MCP"));
    assert!(rendered.contains("1/1 connected"));
    assert!(rendered.contains("LOW"));

    mgr.shutdown_all().await;
    Ok(())
}

#[tokio::test]
async fn tui_repair_loop_with_modal_approvals_fixes_workspace()
-> Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    let target = ws.path().join("status.txt");
    std::fs::write(&target, "bad\n")?;

    let registry = ModelProfileRegistry::with_builtins();
    let profile = registry.resolve("nim-2-coder").clone();
    let session = ChatSession::new(SessionConfig {
        session_id: Some("tui-repair".to_string()),
        profile,
        backend_model: "mock-phase6".to_string(),
        permission_mode: PermissionMode::Review,
        context_budget: ContextBudget::default(),
        generation_overrides: GenerationParams::default(),
        agent_config: AgentConfig::default(),
        terminal_config: TerminalConfig::default(),
        memory_config: MemoryConfig {
            enabled: false,
            ..Default::default()
        },
        memory_store: None,
        workspace_instructions: None,
        inject_repo_context: false,
        agent_mode: false,
        workspace_root: ws.path().to_path_buf(),
        show_thinking: true,
        enable_thinking: None,
        stream: true,
    });

    let mock = Arc::new(MockProvider::new());
    mock.enqueue(MockResponse::content([
        "<tool_call>{\"name\":\"edit_file\",\"arguments\":{\"path\":\"status.txt\",\"old_text\":\"bad\",\"new_text\":\"good\"}}</tool_call>",
    ]));
    mock.enqueue(MockResponse::content(["Updated status.txt to good."]));

    let (mut app, mut rx) = TuiApp::new(mock, registry, session, TuiOptions::default());

    let repair_cmd = if cfg!(windows) {
        "/repair findstr /C:good status.txt"
    } else {
        "/repair grep -q good status.txt"
    };
    send_text(&mut app, repair_cmd);
    app.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut modals_approved = 0_usize;
    while app.status.is_busy() && tokio::time::Instant::now() < deadline {
        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(50), rx.recv()).await {
            app.handle_app_event(ev);
        }
        if app.pending_approval.is_some() {
            modals_approved += 1;
            // First modal: test command -> allow for session ('a'); second: edit_file -> allow once ('y')
            let key = if modals_approved == 1 { 'a' } else { 'y' };
            app.handle_key_event(KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE));
        }
    }
    while let Ok(ev) = rx.try_recv() {
        app.handle_app_event(ev);
    }

    assert!(!app.status.is_busy());
    assert_eq!(modals_approved, 2);
    assert_eq!(std::fs::read_to_string(&target)?, "good\n");
    Ok(())
}
