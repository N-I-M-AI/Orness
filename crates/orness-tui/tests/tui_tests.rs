use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use orness_core::{
    AgentConfig, ContextBudget, GenerationParams, MemoryConfig, ModelProfileRegistry,
    PermissionMode, TerminalConfig, ToolAccess,
};
use orness_memory::MemoryStore;
use orness_providers::{MockProvider, MockResponse};
use orness_security::{ApprovalDecision, ApprovalHandler, ApprovalRequest};
use orness_tui::{
    AppEvent, ChatSession, DrawerTab, PendingApproval, SessionConfig, TranscriptEntry, TuiApp,
    TuiApprovalHandler, TuiOptions, TuiTheme, TurnStatus, render_app,
};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::Color;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn key_mod(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

fn type_str(app: &mut TuiApp, text: &str) {
    for ch in text.chars() {
        app.handle_key_event(key(KeyCode::Char(ch)));
    }
}

fn render_to_buffer(
    app: &mut TuiApp,
    width: u16,
    height: u16,
) -> Result<Buffer, Box<dyn std::error::Error>> {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend)?;
    terminal.draw(|frame| render_app(frame, app))?;
    Ok(terminal.backend().buffer().clone())
}

fn buffer_text(buf: &Buffer) -> String {
    let area = buf.area();
    let mut out = String::new();
    for y in 0..area.height {
        for x in 0..area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn make_session(
    ws_root: PathBuf,
    permission_mode: PermissionMode,
    agent_mode: bool,
    memory_store: Option<Arc<Mutex<MemoryStore>>>,
) -> (ModelProfileRegistry, ChatSession) {
    let registry = ModelProfileRegistry::with_builtins();
    let profile = registry.resolve("nim-2-coder").clone();
    let backend_model = profile.default_ollama_tag.clone();
    let session = ChatSession::new(SessionConfig {
        session_id: Some("sess-test-phase5".to_string()),
        profile,
        backend_model,
        permission_mode,
        context_budget: ContextBudget::default(),
        generation_overrides: GenerationParams::default(),
        agent_config: AgentConfig::default(),
        terminal_config: TerminalConfig::default(),
        memory_config: MemoryConfig::default(),
        memory_store,
        workspace_instructions: None,
        inject_repo_context: true,
        agent_mode,
        workspace_root: ws_root,
        show_thinking: true,
        enable_thinking: None,
        stream: true,
    });
    (registry, session)
}

#[test]
fn tui_renders_header_context_meter_and_responsive_drawers()
-> Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    let (registry, session) =
        make_session(ws.path().to_path_buf(), PermissionMode::Review, true, None);
    let provider = Arc::new(MockProvider::new());
    let (mut app, _rx) = TuiApp::new(
        provider,
        registry,
        session,
        TuiOptions {
            theme: TuiTheme::graphite(),
            show_drawer: true,
            tick_rate_ms: 100,
        },
    );

    // Wide terminal: renders right-hand side drawer alongside viewport.
    let wide_buf = render_to_buffer(&mut app, 128, 36)?;
    let wide_text = buffer_text(&wide_buf);
    assert!(wide_text.contains("ORNESS"));
    assert!(wide_text.contains("AGENT"));
    assert!(wide_text.contains("nim-2-coder"));
    assert!(wide_text.contains("review"));
    assert!(wide_text.contains("/4096"));
    assert!(wide_text.contains("sess-test-phase5"));
    assert!(wide_text.contains("Context Budget"));
    assert!(wide_text.contains("Allocations (tokens)"));

    // Switch drawer tabs via Tab -> Diff / Undo -> Help, then close via Esc.
    app.handle_key_event(key(KeyCode::Tab));
    assert_eq!(app.drawer_tab, DrawerTab::DiffUndo);
    let diff_buf = render_to_buffer(&mut app, 128, 36)?;
    assert!(buffer_text(&diff_buf).contains("In-Session Diff & Undo"));

    app.handle_key_event(key(KeyCode::Tab));
    assert_eq!(app.drawer_tab, DrawerTab::Help);
    let help_buf = render_to_buffer(&mut app, 128, 36)?;
    assert!(buffer_text(&help_buf).contains("Keyboard Shortcuts"));

    // Narrow terminal renders drawer as overlay without panicking.
    let narrow_buf = render_to_buffer(&mut app, 76, 22)?;
    assert!(buffer_text(&narrow_buf).contains("Keyboard Shortcuts"));

    app.handle_key_event(key(KeyCode::Esc));
    assert!(!app.drawer_open);

    // Tiny terminal renders fallback message without panicking.
    let tiny_buf = render_to_buffer(&mut app, 10, 4)?;
    assert!(buffer_text(&tiny_buf).contains("Terminal"));
    Ok(())
}

#[tokio::test]
async fn tui_streaming_chat_and_collapsible_thinking_toggle()
-> Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    let (registry, session) =
        make_session(ws.path().to_path_buf(), PermissionMode::Review, false, None);
    let provider = Arc::new(MockProvider::new());
    provider.enqueue(
        MockResponse::content([
            "Here is ",
            "a function:\n```rust\nfn answer() -> u32 { 42 }\n```",
        ])
        .with_thinking_chunks(["Step 1: analyze\n", "Step 2: respond"]),
    );

    let (mut app, mut rx) = TuiApp::new(
        provider,
        registry,
        session,
        TuiOptions {
            theme: TuiTheme::graphite(),
            show_drawer: false,
            tick_rate_ms: 50,
        },
    );

    type_str(&mut app, "Write answer()");
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(app.status, TurnStatus::StreamingChat);

    // Drain async events until chat finishes.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while app.status.is_busy() && tokio::time::Instant::now() < deadline {
        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
            app.handle_app_event(ev);
        }
    }
    assert_eq!(app.status, TurnStatus::Idle);
    assert_eq!(app.session.turn_count, 1);

    // Expanded thinking by default: both reasoning and syntax-highlighted code appear.
    let expanded_buf = render_to_buffer(&mut app, 110, 32)?;
    let expanded_text = buffer_text(&expanded_buf);
    assert!(expanded_text.contains("Step 1: analyze"));
    assert!(expanded_text.contains("Step 2: respond"));
    assert!(expanded_text.contains("┌─ rust"));
    assert!(expanded_text.contains("fn answer() -> u32 { 42 }"));

    // Collapse <think> via Ctrl+T.
    app.handle_key_event(key_mod(KeyCode::Char('t'), KeyModifiers::CONTROL));
    assert!(!app.show_thinking);
    let collapsed_buf = render_to_buffer(&mut app, 110, 32)?;
    let collapsed_text = buffer_text(&collapsed_buf);
    assert!(!collapsed_text.contains("Step 1: analyze"));
    assert!(collapsed_text.contains("2 line(s) hidden"));
    assert!(collapsed_text.contains("fn answer() -> u32 { 42 }"));
    Ok(())
}

#[tokio::test]
async fn tui_approval_modal_allow_once_session_deny_and_destructive_guard()
-> Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    let (registry, session) =
        make_session(ws.path().to_path_buf(), PermissionMode::Review, true, None);
    let provider = Arc::new(MockProvider::new());
    let (mut app, _rx) = TuiApp::new(
        provider,
        registry,
        session,
        TuiOptions {
            theme: TuiTheme::graphite(),
            show_drawer: false,
            tick_rate_ms: 50,
        },
    );

    // 1. Non-destructive request -> allow once via 'y'
    let req_edit = ApprovalRequest {
        id: "apr-1".to_string(),
        tool_name: "edit_file".to_string(),
        access: ToolAccess::Write,
        summary: "Update lib.rs".to_string(),
        target: Some("src/lib.rs".to_string()),
        diff_preview: Some(
            "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-old\n+new\n".to_string(),
        ),
        command_preview: None,
        destructive: false,
        session_scope: "write:src/lib.rs".to_string(),
    };
    let (pending1, rx1) = PendingApproval::pair(req_edit.clone());
    app.handle_app_event(AppEvent::ApprovalRequested(pending1));
    assert!(matches!(app.status, TurnStatus::AwaitingApproval { .. }));
    let modal_buf = render_to_buffer(&mut app, 100, 30)?;
    let modal_text = buffer_text(&modal_buf);
    assert!(modal_text.contains("APPROVAL REQUIRED"));
    assert!(modal_text.contains("edit_file"));
    assert!(modal_text.contains("-old"));
    assert!(modal_text.contains("+new"));
    assert!(modal_text.contains("Allow session"));

    app.handle_key_event(key(KeyCode::Char('y')));
    assert!(app.pending_approval.is_none());
    assert_eq!(rx1.await?, ApprovalDecision::AllowOnce);

    // 2. Non-destructive request -> allow session via 'a'
    let (pending2, rx2) = PendingApproval::pair(req_edit.clone());
    app.handle_app_event(AppEvent::ApprovalRequested(pending2));
    app.handle_key_event(key(KeyCode::Char('a')));
    assert_eq!(rx2.await?, ApprovalDecision::AllowSession);

    // 3. Non-destructive request -> cancel via Esc -> Deny
    let (pending3, rx3) = PendingApproval::pair(req_edit);
    app.handle_app_event(AppEvent::ApprovalRequested(pending3));
    app.handle_key_event(key(KeyCode::Esc));
    assert_eq!(rx3.await?, ApprovalDecision::Deny);

    // 4. Destructive request -> 'a' MUST NOT grant session approval; renders warning; 'n' denies.
    let req_destructive = ApprovalRequest {
        id: "apr-2".to_string(),
        tool_name: "run_command".to_string(),
        access: ToolAccess::Execute,
        summary: "Execute destructive shell command".to_string(),
        target: None,
        diff_preview: None,
        command_preview: Some("rm -rf build".to_string()),
        destructive: true,
        session_scope: "exec:rm".to_string(),
    };
    let (pending4, rx4) = PendingApproval::pair(req_destructive.clone());
    app.handle_app_event(AppEvent::ApprovalRequested(pending4));
    let dest_buf = render_to_buffer(&mut app, 100, 30)?;
    let dest_text = buffer_text(&dest_buf);
    assert!(dest_text.contains("DESTRUCTIVE APPROVAL REQUIRED"));
    assert!(dest_text.contains("rm -rf build"));

    // Pressing 'a' must keep modal open and display warning notice instead of granting session.
    app.handle_key_event(key(KeyCode::Char('a')));
    assert!(app.pending_approval.is_some());
    let warn_buf = render_to_buffer(&mut app, 100, 30)?;
    assert!(buffer_text(&warn_buf).contains("Session-wide approval is disabled"));

    // Pressing 'n' cleanly denies.
    app.handle_key_event(key(KeyCode::Char('n')));
    assert!(app.pending_approval.is_none());
    assert_eq!(rx4.await?, ApprovalDecision::Deny);

    // 5. TuiApprovalHandler async bridge roundtrip + cancellation
    let (tx, mut pending_rx) = mpsc::unbounded_channel::<PendingApproval>();
    let handler = TuiApprovalHandler::new(tx);
    let handle = tokio::spawn({
        let req = req_destructive;
        async move {
            handler
                .request_approval(&req, CancellationToken::new())
                .await
        }
    });
    let incoming = pending_rx
        .recv()
        .await
        .ok_or("expected pending approval from handler")?;
    incoming.resolve(ApprovalDecision::AllowOnce);
    assert_eq!(handle.await??, ApprovalDecision::AllowOnce);
    Ok(())
}

#[test]
fn tui_syntax_highlighting_colored_diffs_and_no_color_theme()
-> Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    let (registry, session) =
        make_session(ws.path().to_path_buf(), PermissionMode::Review, false, None);
    let provider = Arc::new(MockProvider::new());

    // Colored graphite theme emits RGB syntax & diff colors.
    let (mut colored_app, _rx1) = TuiApp::new(
        Arc::clone(&provider) as Arc<dyn orness_core::InferenceProvider>,
        registry.clone(),
        session.clone(),
        TuiOptions {
            theme: TuiTheme::graphite(),
            show_drawer: false,
            tick_rate_ms: 50,
        },
    );
    colored_app
        .transcript
        .push(TranscriptEntry::AssistantMessage {
            thinking: String::new(),
            content:
                "```rust\npub fn demo() -> usize { 42 }\n```\n```diff\n-old_val\n+new_val\n```"
                    .to_string(),
            streaming: false,
            telemetry: None,
        });
    let colored_buf = render_to_buffer(&mut colored_app, 100, 30)?;
    let has_rgb = (0..colored_buf.area().height).any(|y| {
        (0..colored_buf.area().width).any(|x| matches!(colored_buf[(x, y)].fg, Color::Rgb(_, _, _)))
    });
    assert!(
        has_rgb,
        "expected graphite theme to emit RGB foreground colors"
    );
    let colored_text = buffer_text(&colored_buf);
    assert!(colored_text.contains("pub fn demo() -> usize { 42 }"));
    assert!(colored_text.contains("-old_val"));
    assert!(colored_text.contains("+new_val"));

    // Plain (`NO_COLOR`) theme emits ZERO Color::Rgb cells anywhere.
    let (mut plain_app, _rx2) = TuiApp::new(
        provider,
        registry,
        session,
        TuiOptions {
            theme: TuiTheme::plain(),
            show_drawer: false,
            tick_rate_ms: 50,
        },
    );
    plain_app.transcript.push(TranscriptEntry::DiffBlock {
        title: "sample.rs".to_string(),
        diff: "@@ -1 +1 @@\n-before\n+after\n".to_string(),
    });
    let plain_buf = render_to_buffer(&mut plain_app, 100, 30)?;
    let any_rgb_in_plain = (0..plain_buf.area().height).any(|y| {
        (0..plain_buf.area().width).any(|x| {
            matches!(plain_buf[(x, y)].fg, Color::Rgb(_, _, _))
                || matches!(plain_buf[(x, y)].bg, Color::Rgb(_, _, _))
        })
    });
    assert!(
        !any_rgb_in_plain,
        "NO_COLOR / plain theme must emit zero RGB colors"
    );
    Ok(())
}

#[tokio::test]
async fn tui_slash_completion_and_commands_dispatch() -> Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    let db_dir = tempfile::tempdir()?;
    let store = MemoryStore::open(db_dir.path().join("tui-slash.db"))?;
    let (registry, session) = make_session(
        ws.path().to_path_buf(),
        PermissionMode::Review,
        false,
        Some(Arc::new(Mutex::new(store))),
    );
    let provider = Arc::new(MockProvider::new());
    let (mut app, mut rx) = TuiApp::new(
        provider,
        registry,
        session,
        TuiOptions {
            theme: TuiTheme::graphite(),
            show_drawer: false,
            tick_rate_ms: 50,
        },
    );

    // Type `/perm` -> completion popup shows `/permissions` -> Tab autocompletes.
    type_str(&mut app, "/perm");
    let popup_buf = render_to_buffer(&mut app, 100, 30)?;
    assert!(buffer_text(&popup_buf).contains("/permissions"));
    app.handle_key_event(key(KeyCode::Tab));
    assert_eq!(app.editor.text(), "/permissions ");

    // Complete command to switch permission mode
    type_str(&mut app, "workspace-auto");
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(app.session.permission_mode, PermissionMode::WorkspaceAuto);

    // Run synchronous slash commands
    for cmd in [
        "/help",
        "/tools",
        "/agent on",
        "/context",
        "/status",
        "/settings",
        "/profile",
        "/memory set lang rust-1.85",
        "/memory list",
        "/compact",
        "/resume",
    ] {
        type_str(&mut app, cmd);
        app.handle_key_event(key(KeyCode::Enter));
    }
    assert!(app.session.agent_mode);

    // Run async slash commands (/models, /model nim-3-coder, /diff)
    type_str(&mut app, "/models");
    app.handle_key_event(key(KeyCode::Enter));
    if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await {
        app.handle_app_event(ev);
    }

    type_str(&mut app, "/model nim-3-coder");
    app.handle_key_event(key(KeyCode::Enter));
    if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await {
        app.handle_app_event(ev);
    }
    assert_eq!(app.session.profile.id, "nim-3-coder");

    let rendered = buffer_text(&render_to_buffer(&mut app, 110, 40)?);
    assert!(rendered.contains("nim-3-coder"));

    // `/clear` resets transcript to single notice; `/exit` sets `should_exit`.
    type_str(&mut app, "/clear");
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(app.transcript.len(), 1);

    type_str(&mut app, "/exit");
    app.handle_key_event(key(KeyCode::Enter));
    assert!(app.should_exit);
    Ok(())
}

#[tokio::test]
async fn tui_keyboard_editing_history_scrolling_and_ctrl_c_cancel()
-> Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    let (registry, session) =
        make_session(ws.path().to_path_buf(), PermissionMode::Review, false, None);
    let provider = Arc::new(MockProvider::new());
    provider.enqueue(MockResponse::content(["first done"]));
    provider.enqueue(
        MockResponse::content(["slow1 ", "slow2 ", "slow3 ", "slow4 "])
            .with_delay(Duration::from_millis(80)),
    );

    let (mut app, mut rx) = TuiApp::new(
        provider,
        registry,
        session,
        TuiOptions {
            theme: TuiTheme::graphite(),
            show_drawer: false,
            tick_rate_ms: 50,
        },
    );

    // Multi-line editing + cursor movement + backspace + delete
    type_str(&mut app, "hello world");
    app.handle_key_event(key_mod(KeyCode::Char('j'), KeyModifiers::CONTROL));
    type_str(&mut app, "line two");
    assert_eq!(app.editor.line_count(), 2);
    assert_eq!(app.editor.text(), "hello world\nline two");

    // Move left, delete char, Home, End
    app.handle_key_event(key(KeyCode::Home));
    app.handle_key_event(key(KeyCode::Delete));
    assert_eq!(app.editor.text(), "hello world\nine two");
    app.handle_key_event(key(KeyCode::Char('L')));
    assert_eq!(app.editor.text(), "hello world\nLine two");

    // Submit first prompt and wait for completion
    app.handle_key_event(key(KeyCode::Enter));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while app.status.is_busy() && tokio::time::Instant::now() < deadline {
        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
            app.handle_app_event(ev);
        }
    }
    assert_eq!(app.status, TurnStatus::Idle);

    // History recall with Up & draft preservation with Down
    type_str(&mut app, "draft text");
    app.handle_key_event(key(KeyCode::Up));
    assert_eq!(app.editor.text(), "hello world\nLine two");
    app.handle_key_event(key(KeyCode::Down));
    // First Down moves from line 1 to line 2 inside the multi-line entry; second restores draft.
    if app.editor.text() != "draft text" {
        app.handle_key_event(key(KeyCode::Down));
    }
    assert_eq!(app.editor.text(), "draft text");

    // Viewport scrolling PgUp pauses auto_scroll; Ctrl+End resumes bottom
    for i in 0..30 {
        app.transcript.push(TranscriptEntry::UserMessage {
            content: format!("filler line {i}"),
        });
    }
    let _ = render_to_buffer(&mut app, 90, 20)?;
    assert!(app.max_scroll > 0);
    app.handle_key_event(key(KeyCode::PageUp));
    assert!(!app.auto_scroll);
    app.handle_key_event(key_mod(KeyCode::End, KeyModifiers::CONTROL));
    assert!(app.auto_scroll);

    // Active streaming cancellation via Ctrl+C
    app.editor.clear();
    type_str(&mut app, "cancel me");
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(app.status, TurnStatus::StreamingChat);

    // Immediately press Ctrl+C while streaming
    app.handle_key_event(key_mod(KeyCode::Char('c'), KeyModifiers::CONTROL));
    let cancel_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while app.status.is_busy() && tokio::time::Instant::now() < cancel_deadline {
        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
            app.handle_app_event(ev);
        }
    }
    assert_eq!(app.status, TurnStatus::Idle);
    assert!(!app.should_exit);

    // Idle empty input: double Ctrl+C exits cleanly
    app.handle_key_event(key_mod(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(!app.should_exit);
    app.handle_key_event(key_mod(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(app.should_exit);
    Ok(())
}

#[test]
fn tui_redacts_secrets_in_rendered_viewport_and_approval_modal()
-> Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    let (registry, session) =
        make_session(ws.path().to_path_buf(), PermissionMode::Review, true, None);
    let provider = Arc::new(MockProvider::new());
    let (mut app, _rx) = TuiApp::new(
        provider,
        registry,
        session,
        TuiOptions {
            theme: TuiTheme::graphite(),
            show_drawer: false,
            tick_rate_ms: 50,
        },
    );

    let fake_gh = "ghp_1234567890abcdefghijklmnopqrstuv";
    let fake_aws = "AKIAIOSFODNN7EXAMPLE";
    let fake_openai = "sk-proj-1234567890abcdefghijklmnop";

    app.transcript.push(TranscriptEntry::AssistantMessage {
        thinking: format!("checking token {fake_gh}"),
        content: format!("Found key {fake_aws}\n```sh\nexport KEY={fake_openai}\n```"),
        streaming: false,
        telemetry: None,
    });
    let main_text = buffer_text(&render_to_buffer(&mut app, 110, 32)?);
    assert!(!main_text.contains(fake_gh));
    assert!(!main_text.contains(fake_aws));
    assert!(!main_text.contains(fake_openai));
    assert!(main_text.contains("[REDACTED:"));

    let (pending, _rx) = PendingApproval::pair(ApprovalRequest {
        id: "apr-sec".to_string(),
        tool_name: "run_command".to_string(),
        access: ToolAccess::Execute,
        summary: format!("Run curl with {fake_gh}"),
        target: None,
        diff_preview: Some(format!("+TOKEN={fake_aws}\n")),
        command_preview: Some(format!("curl -H 'Authorization: Bearer {fake_openai}'")),
        destructive: false,
        session_scope: "exec:curl".to_string(),
    });
    app.handle_app_event(AppEvent::ApprovalRequested(pending));
    let modal_text = buffer_text(&render_to_buffer(&mut app, 110, 32)?);
    assert!(!modal_text.contains(fake_gh));
    assert!(!modal_text.contains(fake_aws));
    assert!(!modal_text.contains(fake_openai));
    assert!(modal_text.contains("[REDACTED:"));
    Ok(())
}

#[tokio::test]
async fn tui_end_to_end_agent_edit_approval_undo_and_sqlite_persistence()
-> Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    std::fs::write(ws.path().join("greet.txt"), "hello world\n")?;
    let db_dir = tempfile::tempdir()?;
    let db_path = db_dir.path().join("agent-e2e.db");
    let store = MemoryStore::open(&db_path)?;

    let (registry, session) = make_session(
        ws.path().to_path_buf(),
        PermissionMode::Review,
        true,
        Some(Arc::new(Mutex::new(store))),
    );
    let provider = Arc::new(MockProvider::new());
    provider.enqueue(MockResponse::content([
        "<tool_call>{\"name\":\"edit_file\",\"arguments\":{\"path\":\"greet.txt\",\"old_text\":\"hello world\",\"new_text\":\"hello ORNESS\"}}</tool_call>",
    ]));
    provider.enqueue(MockResponse::content([
        "Updated greet.txt to hello ORNESS.",
    ]));

    let (mut app, mut rx) = TuiApp::new(
        provider,
        registry,
        session,
        TuiOptions {
            theme: TuiTheme::graphite(),
            show_drawer: false,
            tick_rate_ms: 50,
        },
    );

    type_str(&mut app, "Update greet.txt");
    app.handle_key_event(key(KeyCode::Enter));

    let mut saw_approval_modal = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while app.status.is_busy() && tokio::time::Instant::now() < deadline {
        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
            app.handle_app_event(ev);
            if app.pending_approval.is_some() {
                saw_approval_modal = true;
                let buf = render_to_buffer(&mut app, 110, 32)?;
                let text = buffer_text(&buf);
                assert!(text.contains("edit_file"));
                assert!(text.contains("-hello world"));
                assert!(text.contains("+hello ORNESS"));
                app.handle_key_event(key(KeyCode::Char('y')));
            }
        }
    }

    assert!(
        saw_approval_modal,
        "expected approval modal for edit_file in review mode"
    );
    assert_eq!(app.status, TurnStatus::Idle);
    assert_eq!(
        std::fs::read_to_string(ws.path().join("greet.txt"))?,
        "hello ORNESS\n"
    );

    // Diff drawer shows the in-session diff
    app.handle_key_event(key(KeyCode::F(4)));
    assert!(app.drawer_open);
    assert_eq!(app.drawer_tab, DrawerTab::DiffUndo);
    let drawer_text = buffer_text(&render_to_buffer(&mut app, 128, 34)?);
    assert!(drawer_text.contains("Undo stack: 1 edit(s)"));
    assert!(drawer_text.contains("+hello ORNESS"));

    // `/undo` restores original file content
    app.handle_key_event(key(KeyCode::Esc));
    type_str(&mut app, "/undo");
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(
        std::fs::read_to_string(ws.path().join("greet.txt"))?,
        "hello world\n"
    );

    // Verify turn was persisted to SQLite
    let reopened = MemoryStore::open(&db_path)?;
    let loaded = reopened
        .load_session("sess-test-phase5")?
        .ok_or("expected persisted session in SQLite")?;
    assert_eq!(loaded.record.turn_count, 1);
    assert_eq!(loaded.messages.len(), 2);
    Ok(())
}
