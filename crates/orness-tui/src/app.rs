use std::fmt;
use std::sync::Arc;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use futures::StreamExt;
use orness_agent::{
    AgentEngine, AgentEvent, AgentMode, AgentResult, AgentRunConfig, AgentState, RepairConfig,
    RepairEvent, RepairResult, ReviewScope, StructuredPlan, StructuredReview,
};
use orness_core::{
    ChatMessage, CompletionMeta, InferenceProvider, ModelInfo, ModelProfile, ModelProfileRegistry,
    OrnessError, ProviderHealth, Role, RoutingDecision, StreamEvent, TaskRole,
};
use orness_security::{ApprovalDecision, redact_secrets};
use orness_tools::{ToolContext, ToolLimits, WorkspacePolicy};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::approval::{ApprovalModalState, PendingApproval, TuiApprovalHandler};
use crate::commands::{AsyncSlashJob, SlashAction, dispatch_slash_command, run_async_slash_job};
use crate::input::PromptEditor;
use crate::session::ChatSession;
use crate::theme::{TuiTheme, detect_git_branch};

/// Tone used for structured system notices in the conversation transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeTone {
    Info,
    Ok,
    Warn,
    Error,
}

/// Structured item rendered inside the scrollable conversation & agent activity viewport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranscriptEntry {
    SystemNotice {
        tone: NoticeTone,
        title: String,
        body: String,
    },
    UserMessage {
        content: String,
    },
    AssistantMessage {
        thinking: String,
        content: String,
        streaming: bool,
        telemetry: Option<String>,
    },
    ContextNotice {
        summary: String,
        warning: bool,
    },
    ToolActivity {
        badge: String,
        ok: Option<bool>,
        summary: String,
    },
    DiffBlock {
        title: String,
        diff: String,
    },
}

impl TranscriptEntry {
    pub fn notice(tone: NoticeTone, title: impl Into<String>, body: impl Into<String>) -> Self {
        Self::SystemNotice {
            tone,
            title: title.into(),
            body: redact_secrets(&body.into()),
        }
    }
}

/// Active tab displayed in the toggleable side/overlay drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawerTab {
    Context,
    DiffUndo,
    Help,
}

impl DrawerTab {
    pub const fn title(self) -> &'static str {
        match self {
            Self::Context => "Context",
            Self::DiffUndo => "Diff / Undo",
            Self::Help => "Help",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Context => Self::DiffUndo,
            Self::DiffUndo => Self::Help,
            Self::Help => Self::Context,
        }
    }
}

/// Current execution status shown in the header bar and status line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnStatus {
    Idle,
    StreamingChat,
    RunningAgent {
        iteration: u32,
        max_iterations: u32,
        state: AgentState,
    },
    RunningPlan {
        iteration: u32,
        max_iterations: u32,
        state: AgentState,
    },
    RunningReview {
        scope: String,
        iteration: u32,
        max_iterations: u32,
        state: AgentState,
    },
    RunningRepair {
        attempt: u32,
        max_attempts: u32,
        phase: String,
    },
    AwaitingApproval {
        tool_name: String,
    },
}

impl TurnStatus {
    pub fn is_busy(&self) -> bool {
        !matches!(self, Self::Idle)
    }
}

/// Async events delivered from background chat/agent/provider tasks to [`TuiApp`].
pub enum AppEvent {
    ProviderHealth {
        health: ProviderHealth,
        installed_models: Vec<ModelInfo>,
        matched_backend_model: Option<String>,
        installed: bool,
        pull_hint: Option<String>,
    },
    ChatTrimmed {
        dropped: usize,
    },
    ChatThinkingDelta(String),
    ChatContentDelta(String),
    ChatFinished {
        prompt: String,
        thinking: String,
        content: String,
        meta: CompletionMeta,
    },
    Agent(AgentEvent),
    AgentFinished {
        goal: String,
        result: AgentResult,
        route: RoutingDecision,
    },
    PlanFinished {
        goal: String,
        result: AgentResult,
        plan: StructuredPlan,
        route: RoutingDecision,
    },
    ReviewFinished {
        result: AgentResult,
        review: StructuredReview,
        route: RoutingDecision,
    },
    Repair(RepairEvent),
    RepairFinished {
        result: RepairResult,
        route: RoutingDecision,
    },
    ApprovalRequested(PendingApproval),
    SlashCompleted {
        entries: Vec<TranscriptEntry>,
        switched_model: Option<Box<(ModelProfile, String)>>,
    },
    TurnError(String),
    TurnCancelled,
}

impl fmt::Debug for AppEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProviderHealth { health, .. } => f
                .debug_struct("ProviderHealth")
                .field("reachable", &health.reachable)
                .finish(),
            Self::ChatTrimmed { dropped } => f
                .debug_struct("ChatTrimmed")
                .field("dropped", dropped)
                .finish(),
            Self::ChatThinkingDelta(s) => {
                f.debug_tuple("ChatThinkingDelta").field(&s.len()).finish()
            }
            Self::ChatContentDelta(s) => f.debug_tuple("ChatContentDelta").field(&s.len()).finish(),
            Self::ChatFinished { .. } => f.write_str("ChatFinished"),
            Self::Agent(ev) => f.debug_tuple("Agent").field(ev).finish(),
            Self::AgentFinished { .. } => f.write_str("AgentFinished"),
            Self::PlanFinished { .. } => f.write_str("PlanFinished"),
            Self::ReviewFinished { .. } => f.write_str("ReviewFinished"),
            Self::Repair(ev) => f.debug_tuple("Repair").field(ev).finish(),
            Self::RepairFinished { .. } => f.write_str("RepairFinished"),
            Self::ApprovalRequested(p) => f.debug_tuple("ApprovalRequested").field(p).finish(),
            Self::SlashCompleted { entries, .. } => f
                .debug_struct("SlashCompleted")
                .field("entries", &entries.len())
                .finish(),
            Self::TurnError(e) => f.debug_tuple("TurnError").field(e).finish(),
            Self::TurnCancelled => f.write_str("TurnCancelled"),
        }
    }
}

/// Configuration options controlling initial TUI layout and behavior.
#[derive(Debug, Clone)]
pub struct TuiOptions {
    pub theme: TuiTheme,
    pub show_drawer: bool,
    pub tick_rate_ms: u64,
}

impl Default for TuiOptions {
    fn default() -> Self {
        Self {
            theme: TuiTheme::detect(false),
            show_drawer: false,
            tick_rate_ms: 100,
        }
    }
}

/// Core interactive TUI application state machine (testable headlessly with `TestBackend`).
pub struct TuiApp {
    pub session: ChatSession,
    pub provider: Arc<dyn InferenceProvider>,
    pub registry: ModelProfileRegistry,
    pub theme: TuiTheme,
    pub git_branch: String,
    pub transcript: Vec<TranscriptEntry>,
    pub editor: PromptEditor,
    pub status: TurnStatus,
    pub pending_approval: Option<ApprovalModalState>,
    pub drawer_open: bool,
    pub drawer_tab: DrawerTab,
    pub show_thinking: bool,
    pub scroll_offset: u16,
    pub max_scroll: u16,
    pub viewport_height: u16,
    pub auto_scroll: bool,
    pub should_exit: bool,
    pub status_banner: Option<String>,
    pub provider_reachable: Option<bool>,
    pub tick_count: u64,
    pending_ctrl_c_exit: bool,
    active_cancel: Option<CancellationToken>,
    active_assistant_idx: Option<usize>,
    event_tx: mpsc::UnboundedSender<AppEvent>,
}

impl fmt::Debug for TuiApp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TuiApp")
            .field("session_id", &self.session.session_id)
            .field("model", &self.session.backend_model)
            .field("status", &self.status)
            .field("drawer_open", &self.drawer_open)
            .field("drawer_tab", &self.drawer_tab)
            .field("show_thinking", &self.show_thinking)
            .field("transcript_len", &self.transcript.len())
            .field("should_exit", &self.should_exit)
            .finish()
    }
}

impl TuiApp {
    /// Constructs a new [`TuiApp`] paired with the async [`AppEvent`] receiver channel.
    pub fn new(
        provider: Arc<dyn InferenceProvider>,
        registry: ModelProfileRegistry,
        session: ChatSession,
        options: TuiOptions,
    ) -> (Self, mpsc::UnboundedReceiver<AppEvent>) {
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let git_branch =
            detect_git_branch(&session.workspace_root).unwrap_or_else(|| "no-git".to_string());
        let show_thinking = session.show_thinking;

        let mut app = Self {
            session,
            provider,
            registry,
            theme: options.theme,
            git_branch,
            transcript: Vec::new(),
            editor: PromptEditor::new(),
            status: TurnStatus::Idle,
            pending_approval: None,
            drawer_open: options.show_drawer,
            drawer_tab: DrawerTab::Context,
            show_thinking,
            scroll_offset: 0,
            max_scroll: 0,
            viewport_height: 20,
            auto_scroll: true,
            should_exit: false,
            status_banner: None,
            provider_reachable: None,
            tick_count: 0,
            pending_ctrl_c_exit: false,
            active_cancel: None,
            active_assistant_idx: None,
            event_tx,
        };

        app.push_startup_entries();
        (app, event_rx)
    }

    fn push_startup_entries(&mut self) {
        let tool_count = self.session.tool_registry().list().len();
        let instr_label = self
            .session
            .workspace_instructions
            .as_ref()
            .map(|i| format!("{} ({} tok)", i.path, i.estimated_tokens))
            .unwrap_or_else(|| "none".to_string());
        let mem_label = if self.session.memory_store.is_some() {
            "sqlite"
        } else {
            "disabled"
        };
        let mcp_label = match &self.session.mcp_manager {
            Some(mgr) if !mgr.statuses().is_empty() => {
                format!("{}/{} srv", mgr.connected_count(), mgr.statuses().len())
            }
            _ => "off".to_string(),
        };
        let mock_tag = if self.provider.id() == "mock" {
            " [MOCK PROVIDER]"
        } else {
            ""
        };
        let summary = format!(
            "ORNESS v0.1.0 · Interactive Terminal UI{mock_tag}\n\
             model: {} ({}) · ctx: {} · mode: {} ({}) · tools: {tool_count} · mcp: {mcp_label}\n\
             memory: {mem_label} · instructions: {instr_label} · /plan /review /repair /mcp · F1 help",
            self.session.backend_model,
            self.session.profile.id,
            self.session.budget.context_window,
            self.session.permission_mode,
            if self.session.agent_mode {
                "agent"
            } else {
                "chat"
            },
        );
        self.transcript
            .push(TranscriptEntry::notice(NoticeTone::Info, "Ready", summary));

        // Seed transcript with any restored session messages so `--resume` feels immediate.
        if !self.session.history.is_empty() {
            self.seed_transcript_from_history();
        }
    }

    fn seed_transcript_from_history(&mut self) {
        for msg in &self.session.history {
            match msg.role {
                Role::User => self.transcript.push(TranscriptEntry::UserMessage {
                    content: redact_secrets(&msg.content),
                }),
                Role::Assistant => self.transcript.push(TranscriptEntry::AssistantMessage {
                    thinking: msg
                        .thinking
                        .as_deref()
                        .map(redact_secrets)
                        .unwrap_or_default(),
                    content: redact_secrets(&msg.content),
                    streaming: false,
                    telemetry: None,
                }),
                Role::System | Role::Tool => {}
            }
        }
    }

    /// Fires a non-blocking startup provider health check onto the app's event channel.
    pub fn spawn_health_check(&self) {
        let provider = Arc::clone(&self.provider);
        let registry = self.registry.clone();
        let profile = self.session.profile.clone();
        let backend_model = self.session.backend_model.clone();
        let tx = self.event_tx.clone();
        tokio::spawn(async move {
            let health = provider.health_check().await;
            let (installed_models, matched_backend_model, installed, pull_hint) =
                if health.reachable {
                    let models = provider.list_models().await.unwrap_or_default();
                    let matched = registry.match_installed_model(&profile, &backend_model, &models);
                    (
                        models,
                        Some(matched.backend_model),
                        matched.installed,
                        matched.pull_hint,
                    )
                } else {
                    (Vec::new(), None, false, None)
                };
            let _ = tx.send(AppEvent::ProviderHealth {
                health,
                installed_models,
                matched_backend_model,
                installed,
                pull_hint,
            });
        });
    }

    /// Advances periodic spinner animation state.
    pub fn on_tick(&mut self) {
        self.tick_count = self.tick_count.wrapping_add(1);
    }

    /// Returns the active spinner glyph when busy.
    pub fn spinner_char(&self) -> &'static str {
        const FRAMES: [&str; 8] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];
        FRAMES[(self.tick_count as usize) % FRAMES.len()]
    }

    /// Handles a bracketed paste event into the prompt editor (ignored while approval modal is active).
    pub fn handle_paste(&mut self, text: &str) {
        if self.pending_approval.is_some() {
            return;
        }
        self.pending_ctrl_c_exit = false;
        self.editor.insert_str(text);
    }

    /// Processes a single keyboard event, updating editor, scroll, drawer, approval modal,
    /// slash commands, or turn submission.
    pub fn handle_key_event(&mut self, key: KeyEvent) {
        // Ctrl+C always takes top priority for cancellation / safe exit.
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.handle_ctrl_c();
            return;
        }

        // Modal approval dialog intercepts all keys while active.
        if self.pending_approval.is_some() {
            self.handle_approval_key(key);
            return;
        }

        self.pending_ctrl_c_exit = false;

        // Global shortcuts
        match (key.code, key.modifiers) {
            (KeyCode::Char('t'), m) if m.contains(KeyModifiers::CONTROL) => {
                self.show_thinking = !self.show_thinking;
                self.session.show_thinking = self.show_thinking;
                self.status_banner = Some(if self.show_thinking {
                    "<think> blocks expanded (Ctrl+T to collapse)".to_string()
                } else {
                    "<think> blocks collapsed (Ctrl+T to expand)".to_string()
                });
                return;
            }
            (KeyCode::Char('b'), m) if m.contains(KeyModifiers::CONTROL) => {
                self.drawer_open = !self.drawer_open;
                return;
            }
            (KeyCode::F(1), _) => {
                self.toggle_or_switch_drawer(DrawerTab::Help);
                return;
            }
            (KeyCode::F(2), _) => {
                self.show_thinking = !self.show_thinking;
                self.session.show_thinking = self.show_thinking;
                return;
            }
            (KeyCode::F(3), _) => {
                self.toggle_or_switch_drawer(DrawerTab::Context);
                return;
            }
            (KeyCode::F(4), _) => {
                self.toggle_or_switch_drawer(DrawerTab::DiffUndo);
                return;
            }
            (KeyCode::Esc, _) if self.drawer_open => {
                self.drawer_open = false;
                return;
            }
            (KeyCode::Tab, _) if self.drawer_open && self.editor.slash_completions().is_empty() => {
                self.drawer_tab = self.drawer_tab.next();
                return;
            }
            (KeyCode::PageUp, _) => {
                self.scroll_up(self.viewport_height.saturating_sub(2).max(1));
                return;
            }
            (KeyCode::PageDown, _) => {
                self.scroll_down(self.viewport_height.saturating_sub(2).max(1));
                return;
            }
            (KeyCode::Up, m) if m.contains(KeyModifiers::CONTROL) => {
                self.scroll_up(3);
                return;
            }
            (KeyCode::Down, m) if m.contains(KeyModifiers::CONTROL) => {
                self.scroll_down(3);
                return;
            }
            (KeyCode::End, m) if m.contains(KeyModifiers::CONTROL) => {
                self.jump_to_bottom();
                return;
            }
            _ => {}
        }

        let has_completions = !self.editor.slash_completions().is_empty();

        // Editor & submission keys
        match (key.code, key.modifiers) {
            (KeyCode::Tab, _) if has_completions => {
                self.editor.apply_selected_completion();
            }
            (KeyCode::Up, KeyModifiers::NONE) if has_completions => {
                self.editor.completion_prev();
            }
            (KeyCode::Down, KeyModifiers::NONE) if has_completions => {
                self.editor.completion_next();
            }
            (KeyCode::Char('n'), m) if m.contains(KeyModifiers::CONTROL) && has_completions => {
                self.editor.completion_next();
            }
            (KeyCode::Char('p'), m) if m.contains(KeyModifiers::CONTROL) && has_completions => {
                self.editor.completion_prev();
            }
            (KeyCode::Enter, m)
                if m.contains(KeyModifiers::SHIFT) || m.contains(KeyModifiers::ALT) =>
            {
                self.editor.insert_newline();
            }
            (KeyCode::Char('j'), m) if m.contains(KeyModifiers::CONTROL) => {
                self.editor.insert_newline();
            }
            (KeyCode::Enter, _) => {
                self.submit_current_input();
            }
            (KeyCode::Backspace, _) => {
                self.editor.backspace();
            }
            (KeyCode::Delete, _) => {
                self.editor.delete();
            }
            (KeyCode::Left, _) => {
                self.editor.move_left();
            }
            (KeyCode::Right, _) => {
                self.editor.move_right();
            }
            (KeyCode::Home, _) => {
                self.editor.move_line_start();
            }
            (KeyCode::End, _) => {
                self.editor.move_line_end();
            }
            (KeyCode::Char('a'), m) if m.contains(KeyModifiers::CONTROL) => {
                self.editor.move_line_start();
            }
            (KeyCode::Char('e'), m) if m.contains(KeyModifiers::CONTROL) => {
                self.editor.move_line_end();
            }
            (KeyCode::Char('u'), m) if m.contains(KeyModifiers::CONTROL) => {
                self.editor.clear();
            }
            (KeyCode::Char('w'), m) if m.contains(KeyModifiers::CONTROL) => {
                self.editor.delete_word_backward();
            }
            (KeyCode::Up, _) => {
                if !self.editor.move_up_line() {
                    self.editor.history_prev();
                }
            }
            (KeyCode::Down, _) => {
                if !self.editor.move_down_line() {
                    self.editor.history_next();
                }
            }
            (KeyCode::Char(ch), m)
                if !m.contains(KeyModifiers::CONTROL) && !m.contains(KeyModifiers::ALT) =>
            {
                self.editor.insert_char(ch);
            }
            _ => {}
        }
    }

    fn toggle_or_switch_drawer(&mut self, tab: DrawerTab) {
        if self.drawer_open && self.drawer_tab == tab {
            self.drawer_open = false;
        } else {
            self.drawer_tab = tab;
            self.drawer_open = true;
        }
    }

    fn handle_ctrl_c(&mut self) {
        if let Some(cancel) = self.active_cancel.take() {
            cancel.cancel();
            if let Some(modal) = self.pending_approval.take() {
                modal.finish(ApprovalDecision::Deny);
            }
            self.status_banner = Some("Cancelling active run...".to_string());
            return;
        }

        if !self.editor.is_empty() {
            self.editor.clear();
            self.status_banner =
                Some("Input cleared. Press Ctrl+C again or type /exit to quit.".to_string());
            self.pending_ctrl_c_exit = true;
            return;
        }

        if self.pending_ctrl_c_exit {
            self.should_exit = true;
        } else {
            self.pending_ctrl_c_exit = true;
            self.status_banner = Some("Press Ctrl+C again or type /exit to quit.".to_string());
        }
    }

    fn handle_approval_key(&mut self, key: KeyEvent) {
        let Some(modal) = self.pending_approval.as_mut() else {
            return;
        };
        let destructive = modal.pending.request.destructive;

        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                modal.scroll_up(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                modal.scroll_down(1);
            }
            KeyCode::PageUp => {
                modal.scroll_up(8);
            }
            KeyCode::PageDown => {
                modal.scroll_down(8);
            }
            KeyCode::Char('y' | 'Y') => {
                if let Some(m) = self.pending_approval.take() {
                    let tool = m.pending.request.tool_name.clone();
                    m.finish(ApprovalDecision::AllowOnce);
                    self.status_banner = Some(format!("Approved once: {tool}"));
                    self.restore_busy_status_after_approval();
                }
            }
            KeyCode::Char('a' | 'A' | 's' | 'S') => {
                if destructive {
                    modal.notice = Some(
                        "Session-wide approval is disabled for destructive actions. Press [y] once or [n]/[Esc] to deny."
                            .to_string(),
                    );
                } else if let Some(m) = self.pending_approval.take() {
                    let tool = m.pending.request.tool_name.clone();
                    m.finish(ApprovalDecision::AllowSession);
                    self.status_banner = Some(format!("Approved for session: {tool}"));
                    self.restore_busy_status_after_approval();
                }
            }
            KeyCode::Char('n' | 'N') | KeyCode::Esc => {
                if let Some(m) = self.pending_approval.take() {
                    let tool = m.pending.request.tool_name.clone();
                    m.finish(ApprovalDecision::Deny);
                    self.status_banner = Some(format!("Denied: {tool}"));
                    self.restore_busy_status_after_approval();
                }
            }
            _ => {}
        }
    }

    fn restore_busy_status_after_approval(&mut self) {
        if matches!(self.status, TurnStatus::AwaitingApproval { .. }) {
            self.status = TurnStatus::RunningAgent {
                iteration: 1,
                max_iterations: self.session.agent_config.max_iterations,
                state: AgentState::ExecutingTool,
            };
        }
    }

    /// Submits the current prompt editor text (either dispatching a slash command or launching
    /// a streaming chat / bounded agent turn).
    pub fn submit_current_input(&mut self) {
        if self.status.is_busy() {
            self.status_banner =
                Some("Generation in progress — press Ctrl+C to cancel first.".to_string());
            return;
        }
        let Some(input) = self.editor.submit() else {
            return;
        };
        self.status_banner = None;
        self.jump_to_bottom();

        if input.starts_with('/') {
            let action =
                dispatch_slash_command(&input, &self.provider, &self.registry, &mut self.session);
            match action {
                SlashAction::Exit => {
                    self.should_exit = true;
                }
                SlashAction::Entries(entries) => {
                    self.transcript.extend(entries);
                    self.jump_to_bottom();
                }
                SlashAction::ClearTranscript(notice) => {
                    self.transcript.clear();
                    self.transcript.push(notice);
                    self.scroll_offset = 0;
                    self.auto_scroll = true;
                }
                SlashAction::LaunchAgentGoal(goal) => {
                    self.start_agent_turn(goal);
                }
                SlashAction::LaunchPlan(goal) => {
                    self.start_plan_turn(goal);
                }
                SlashAction::LaunchReview { scope, focus } => {
                    self.start_review_turn(scope, focus);
                }
                SlashAction::LaunchRepair { command, goal } => {
                    self.start_repair_turn(command, goal);
                }
                SlashAction::Async(job) => {
                    self.spawn_async_slash(job);
                }
            }
            return;
        }

        if self.session.agent_mode {
            self.start_agent_turn(input);
        } else {
            self.start_chat_turn(input);
        }
    }

    fn spawn_async_slash(&mut self, job: AsyncSlashJob) {
        let provider = Arc::clone(&self.provider);
        let registry = self.registry.clone();
        let snapshot = self.session.clone();
        let tx = self.event_tx.clone();
        tokio::spawn(async move {
            let (entries, switched_model) =
                run_async_slash_job(job, provider, registry, snapshot).await;
            let _ = tx.send(AppEvent::SlashCompleted {
                entries,
                switched_model: switched_model.map(Box::new),
            });
        });
    }

    /// Starts an asynchronous streaming chat turn.
    pub fn start_chat_turn(&mut self, prompt: String) {
        self.transcript.push(TranscriptEntry::UserMessage {
            content: redact_secrets(&prompt),
        });
        self.transcript.push(TranscriptEntry::AssistantMessage {
            thinking: String::new(),
            content: String::new(),
            streaming: true,
            telemetry: None,
        });
        self.active_assistant_idx = Some(self.transcript.len() - 1);
        self.status = TurnStatus::StreamingChat;
        self.jump_to_bottom();

        let cancel = CancellationToken::new();
        self.active_cancel = Some(cancel.clone());

        let (request, trimmed) = self.session.build_request(&prompt);
        let stream_enabled = self.session.stream;
        let provider = Arc::clone(&self.provider);
        let tx = self.event_tx.clone();

        tokio::spawn(async move {
            if trimmed > 0 {
                let _ = tx.send(AppEvent::ChatTrimmed { dropped: trimmed });
            }
            if !stream_enabled {
                match provider.chat(request, cancel).await {
                    Ok(resp) => {
                        let thinking = resp.message.thinking.unwrap_or_default();
                        let _ = tx.send(AppEvent::ChatFinished {
                            prompt,
                            thinking,
                            content: resp.message.content,
                            meta: resp.meta,
                        });
                    }
                    Err(OrnessError::Cancelled) => {
                        let _ = tx.send(AppEvent::TurnCancelled);
                    }
                    Err(err) => {
                        let _ = tx.send(AppEvent::TurnError(err.to_string()));
                    }
                }
                return;
            }

            let mut stream = match provider.chat_stream(request, cancel).await {
                Ok(s) => s,
                Err(OrnessError::Cancelled) => {
                    let _ = tx.send(AppEvent::TurnCancelled);
                    return;
                }
                Err(err) => {
                    let _ = tx.send(AppEvent::TurnError(err.to_string()));
                    return;
                }
            };

            let mut thinking_buf = String::new();
            let mut content_buf = String::new();
            let mut final_meta: Option<CompletionMeta> = None;

            while let Some(item) = stream.next().await {
                match item {
                    Ok(StreamEvent::ThinkingDelta(delta)) => {
                        thinking_buf.push_str(&delta);
                        let _ = tx.send(AppEvent::ChatThinkingDelta(delta));
                    }
                    Ok(StreamEvent::ContentDelta(delta)) => {
                        content_buf.push_str(&delta);
                        let _ = tx.send(AppEvent::ChatContentDelta(delta));
                    }
                    Ok(StreamEvent::ToolCalls(_)) => {}
                    Ok(StreamEvent::Done(meta)) => {
                        final_meta = Some(meta);
                    }
                    Err(OrnessError::Cancelled) => {
                        let _ = tx.send(AppEvent::TurnCancelled);
                        return;
                    }
                    Err(err) => {
                        let _ = tx.send(AppEvent::TurnError(err.to_string()));
                        return;
                    }
                }
            }

            match final_meta {
                Some(meta) => {
                    let _ = tx.send(AppEvent::ChatFinished {
                        prompt,
                        thinking: thinking_buf,
                        content: content_buf,
                        meta,
                    });
                }
                None => {
                    let _ = tx.send(AppEvent::TurnError(
                        "stream ended without completion metadata".to_string(),
                    ));
                }
            }
        });
    }

    /// Starts an asynchronous bounded agent turn wired to [`TuiApprovalHandler`].
    pub fn start_agent_turn(&mut self, goal: String) {
        self.transcript.push(TranscriptEntry::UserMessage {
            content: redact_secrets(&goal),
        });
        self.active_assistant_idx = None;
        self.status = TurnStatus::RunningAgent {
            iteration: 1,
            max_iterations: self.session.agent_config.max_iterations,
            state: AgentState::Understanding,
        };
        self.jump_to_bottom();

        let cancel = CancellationToken::new();
        self.active_cancel = Some(cancel.clone());

        let provider = Arc::clone(&self.provider);
        let session = self.session.clone();
        let (routed_profile, routed_model, route) =
            session.resolve_model_for_role(TaskRole::Coding, &self.registry);
        self.session.last_route = Some(route.clone());
        let tx = self.event_tx.clone();

        tokio::spawn(async move {
            let policy = match WorkspacePolicy::new(&session.workspace_root) {
                Ok(p) => Arc::new(p),
                Err(err) => {
                    let _ = tx.send(AppEvent::TurnError(err.to_string()));
                    return;
                }
            };

            let (approval_tx, mut approval_rx) = mpsc::unbounded_channel::<PendingApproval>();
            let tx_approval = tx.clone();
            let approval_fwd = tokio::spawn(async move {
                while let Some(pending) = approval_rx.recv().await {
                    if tx_approval
                        .send(AppEvent::ApprovalRequested(pending))
                        .is_err()
                    {
                        break;
                    }
                }
            });

            let approval_handler = Arc::new(TuiApprovalHandler::new(approval_tx));
            let tool_ctx = ToolContext::new(
                policy,
                ToolLimits::from_agent_config(&session.agent_config),
                Arc::clone(&session.permission_policy),
                approval_handler,
                Arc::clone(&session.redactor),
                Arc::clone(&session.undo_history),
                session.terminal_config.clone(),
                Arc::clone(&session.checkpoints),
            );
            let registry = Arc::new(session.tool_registry());
            let engine = AgentEngine::new(provider, registry, tool_ctx);

            let run_cfg = AgentRunConfig {
                profile: routed_profile,
                backend_model: routed_model,
                permission_mode: session.permission_mode,
                budget: session.budget,
                generation_overrides: session.params.clone(),
                enable_thinking: session.enable_thinking,
                agent: session.agent_config.clone(),
                prior_history: session.history.clone(),
                workspace_instructions: session.instructions_block(),
                project_memories: session.project_memories_block(128),
                inject_repo_context: session.inject_repo_context,
                auto_compact_threshold_pct: session.memory_config.auto_compact_threshold_pct,
                mode: AgentMode::Standard,
            };

            let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<AgentEvent>();
            let tx_events = tx.clone();
            let event_fwd = tokio::spawn(async move {
                while let Some(ev) = ev_rx.recv().await {
                    if tx_events.send(AppEvent::Agent(ev)).is_err() {
                        break;
                    }
                }
            });

            let outcome = engine.run(&goal, &run_cfg, cancel, Some(ev_tx)).await;
            drop(engine);
            let _ = event_fwd.await;
            let _ = approval_fwd.await;

            match outcome {
                Ok(result) => {
                    let _ = tx.send(AppEvent::AgentFinished {
                        goal,
                        result,
                        route,
                    });
                }
                Err(OrnessError::Cancelled) => {
                    let _ = tx.send(AppEvent::TurnCancelled);
                }
                Err(err) => {
                    let _ = tx.send(AppEvent::TurnError(err.to_string()));
                }
            }
        });
    }

    /// Starts an asynchronous strictly read-only Planning Mode turn (`/plan`).
    pub fn start_plan_turn(&mut self, goal: String) {
        self.transcript.push(TranscriptEntry::UserMessage {
            content: redact_secrets(&format!("/plan {goal}")),
        });
        self.active_assistant_idx = None;
        self.status = TurnStatus::RunningPlan {
            iteration: 1,
            max_iterations: self.session.agent_config.max_iterations,
            state: AgentState::Understanding,
        };
        self.jump_to_bottom();

        let cancel = CancellationToken::new();
        self.active_cancel = Some(cancel.clone());

        let provider = Arc::clone(&self.provider);
        let session = self.session.clone();
        let (routed_profile, routed_model, route) =
            session.resolve_model_for_role(TaskRole::Planning, &self.registry);
        self.session.last_route = Some(route.clone());
        let tx = self.event_tx.clone();

        tokio::spawn(async move {
            let policy = match WorkspacePolicy::new(&session.workspace_root) {
                Ok(p) => Arc::new(p),
                Err(err) => {
                    let _ = tx.send(AppEvent::TurnError(err.to_string()));
                    return;
                }
            };
            let tool_ctx =
                ToolContext::readonly(policy, ToolLimits::from_agent_config(&session.agent_config));
            let registry = Arc::new(session.tool_registry());
            let engine = AgentEngine::new(provider, registry, tool_ctx);

            let run_cfg = AgentRunConfig {
                profile: routed_profile,
                backend_model: routed_model,
                permission_mode: orness_core::PermissionMode::ReadOnly,
                budget: session.budget,
                generation_overrides: session.params.clone(),
                enable_thinking: session.enable_thinking,
                agent: session.agent_config.clone(),
                prior_history: session.history.clone(),
                workspace_instructions: session.instructions_block(),
                project_memories: session.project_memories_block(128),
                inject_repo_context: session.inject_repo_context,
                auto_compact_threshold_pct: session.memory_config.auto_compact_threshold_pct,
                mode: AgentMode::Plan,
            };

            let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<AgentEvent>();
            let tx_events = tx.clone();
            let event_fwd = tokio::spawn(async move {
                while let Some(ev) = ev_rx.recv().await {
                    if tx_events.send(AppEvent::Agent(ev)).is_err() {
                        break;
                    }
                }
            });

            let outcome = engine.run_plan(&goal, &run_cfg, cancel, Some(ev_tx)).await;
            drop(engine);
            let _ = event_fwd.await;

            match outcome {
                Ok((result, plan)) => {
                    let _ = tx.send(AppEvent::PlanFinished {
                        goal,
                        result,
                        plan,
                        route,
                    });
                }
                Err(OrnessError::Cancelled) => {
                    let _ = tx.send(AppEvent::TurnCancelled);
                }
                Err(err) => {
                    let _ = tx.send(AppEvent::TurnError(err.to_string()));
                }
            }
        });
    }

    /// Starts an asynchronous strictly read-only Review Mode turn (`/review`).
    pub fn start_review_turn(&mut self, scope: ReviewScope, focus: Option<String>) {
        let scope_label = scope.to_string();
        self.transcript.push(TranscriptEntry::UserMessage {
            content: redact_secrets(&format!("/review {scope_label}")),
        });
        self.active_assistant_idx = None;
        self.status = TurnStatus::RunningReview {
            scope: scope_label,
            iteration: 1,
            max_iterations: self.session.agent_config.max_iterations,
            state: AgentState::Understanding,
        };
        self.jump_to_bottom();

        let cancel = CancellationToken::new();
        self.active_cancel = Some(cancel.clone());

        let provider = Arc::clone(&self.provider);
        let session = self.session.clone();
        let (routed_profile, routed_model, route) =
            session.resolve_model_for_role(TaskRole::Review, &self.registry);
        self.session.last_route = Some(route.clone());
        let tx = self.event_tx.clone();

        tokio::spawn(async move {
            let policy = match WorkspacePolicy::new(&session.workspace_root) {
                Ok(p) => Arc::new(p),
                Err(err) => {
                    let _ = tx.send(AppEvent::TurnError(err.to_string()));
                    return;
                }
            };
            let tool_ctx =
                ToolContext::readonly(policy, ToolLimits::from_agent_config(&session.agent_config));
            let registry = Arc::new(session.tool_registry());
            let engine = AgentEngine::new(provider, registry, tool_ctx);

            let run_cfg = AgentRunConfig {
                profile: routed_profile,
                backend_model: routed_model,
                permission_mode: orness_core::PermissionMode::ReadOnly,
                budget: session.budget,
                generation_overrides: session.params.clone(),
                enable_thinking: session.enable_thinking,
                agent: session.agent_config.clone(),
                prior_history: session.history.clone(),
                workspace_instructions: session.instructions_block(),
                project_memories: session.project_memories_block(128),
                inject_repo_context: session.inject_repo_context,
                auto_compact_threshold_pct: session.memory_config.auto_compact_threshold_pct,
                mode: AgentMode::Review,
            };

            let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<AgentEvent>();
            let tx_events = tx.clone();
            let event_fwd = tokio::spawn(async move {
                while let Some(ev) = ev_rx.recv().await {
                    if tx_events.send(AppEvent::Agent(ev)).is_err() {
                        break;
                    }
                }
            });

            let outcome = engine
                .run_review(&scope, focus.as_deref(), &run_cfg, cancel, Some(ev_tx))
                .await;
            drop(engine);
            let _ = event_fwd.await;

            match outcome {
                Ok((result, review)) => {
                    let _ = tx.send(AppEvent::ReviewFinished {
                        result,
                        review,
                        route,
                    });
                }
                Err(OrnessError::Cancelled) => {
                    let _ = tx.send(AppEvent::TurnCancelled);
                }
                Err(err) => {
                    let _ = tx.send(AppEvent::TurnError(err.to_string()));
                }
            }
        });
    }

    /// Starts an asynchronous bounded test-driven repair loop (`/repair`).
    pub fn start_repair_turn(&mut self, command: String, goal: Option<String>) {
        self.transcript.push(TranscriptEntry::UserMessage {
            content: redact_secrets(&format!("/repair {command}")),
        });
        self.active_assistant_idx = None;
        let max_attempts = self.session.agent_config.max_repair_attempts;
        self.status = TurnStatus::RunningRepair {
            attempt: 0,
            max_attempts,
            phase: "detect".to_string(),
        };
        self.jump_to_bottom();

        let cancel = CancellationToken::new();
        self.active_cancel = Some(cancel.clone());

        let provider = Arc::clone(&self.provider);
        let session = self.session.clone();
        let (routed_profile, routed_model, route) =
            session.resolve_model_for_role(TaskRole::Coding, &self.registry);
        self.session.last_route = Some(route.clone());
        let tx = self.event_tx.clone();

        tokio::spawn(async move {
            let policy = match WorkspacePolicy::new(&session.workspace_root) {
                Ok(p) => Arc::new(p),
                Err(err) => {
                    let _ = tx.send(AppEvent::TurnError(err.to_string()));
                    return;
                }
            };

            let (approval_tx, mut approval_rx) = mpsc::unbounded_channel::<PendingApproval>();
            let tx_approval = tx.clone();
            let approval_fwd = tokio::spawn(async move {
                while let Some(pending) = approval_rx.recv().await {
                    if tx_approval
                        .send(AppEvent::ApprovalRequested(pending))
                        .is_err()
                    {
                        break;
                    }
                }
            });

            let approval_handler = Arc::new(TuiApprovalHandler::new(approval_tx));
            let tool_ctx = ToolContext::new(
                policy,
                ToolLimits::from_agent_config(&session.agent_config),
                Arc::clone(&session.permission_policy),
                approval_handler,
                Arc::clone(&session.redactor),
                Arc::clone(&session.undo_history),
                session.terminal_config.clone(),
                Arc::clone(&session.checkpoints),
            );
            let registry = Arc::new(session.tool_registry());
            let engine = AgentEngine::new(provider, registry, tool_ctx);

            let run_cfg = AgentRunConfig {
                profile: routed_profile,
                backend_model: routed_model,
                permission_mode: session.permission_mode,
                budget: session.budget,
                generation_overrides: session.params.clone(),
                enable_thinking: session.enable_thinking,
                agent: session.agent_config.clone(),
                prior_history: session.history.clone(),
                workspace_instructions: session.instructions_block(),
                project_memories: session.project_memories_block(128),
                inject_repo_context: session.inject_repo_context,
                auto_compact_threshold_pct: session.memory_config.auto_compact_threshold_pct,
                mode: AgentMode::Standard,
            };

            let mut repair_cfg = RepairConfig::new(command, max_attempts);
            repair_cfg.goal = goal;

            let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<RepairEvent>();
            let tx_events = tx.clone();
            let event_fwd = tokio::spawn(async move {
                while let Some(ev) = ev_rx.recv().await {
                    if tx_events.send(AppEvent::Repair(ev)).is_err() {
                        break;
                    }
                }
            });

            let outcome = engine
                .run_repair(&repair_cfg, &run_cfg, cancel, Some(ev_tx))
                .await;
            drop(engine);
            let _ = event_fwd.await;
            let _ = approval_fwd.await;

            match outcome {
                Ok(result) => {
                    let _ = tx.send(AppEvent::RepairFinished { result, route });
                }
                Err(OrnessError::Cancelled) => {
                    let _ = tx.send(AppEvent::TurnCancelled);
                }
                Err(err) => {
                    let _ = tx.send(AppEvent::TurnError(err.to_string()));
                }
            }
        });
    }

    /// Applies an incoming [`AppEvent`] to TUI state.
    pub fn handle_app_event(&mut self, event: AppEvent) {
        match event {
            AppEvent::ProviderHealth {
                health,
                installed_models,
                matched_backend_model,
                installed,
                pull_hint,
            } => {
                self.provider_reachable = Some(health.reachable);
                if health.reachable {
                    self.session.installed_models = installed_models;
                    if installed {
                        if let Some(model) = matched_backend_model {
                            self.session.backend_model = model;
                        }
                    }
                    let msg = if installed || self.provider.id() == "mock" {
                        format!(
                            "{} reachable (v{}) · {} model(s)",
                            health.provider_name,
                            health.version.as_deref().unwrap_or("?"),
                            health.model_count.unwrap_or(0)
                        )
                    } else {
                        format!(
                            "{} reachable, but '{}' is not installed. {}",
                            health.provider_name,
                            self.session.backend_model,
                            pull_hint
                                .as_deref()
                                .map(|h| format!("Hint: {h}"))
                                .unwrap_or_default()
                        )
                    };
                    self.transcript.push(TranscriptEntry::notice(
                        if installed || self.provider.id() == "mock" {
                            NoticeTone::Ok
                        } else {
                            NoticeTone::Warn
                        },
                        "Provider",
                        msg,
                    ));
                } else {
                    self.transcript.push(TranscriptEntry::notice(
                        NoticeTone::Error,
                        "Provider Unreachable",
                        format!(
                            "{} unreachable at {} ({})",
                            health.provider_name,
                            health.endpoint,
                            health.error.as_deref().unwrap_or("connection failed")
                        ),
                    ));
                }
            }
            AppEvent::ChatTrimmed { dropped } => {
                self.transcript.push(TranscriptEntry::ContextNotice {
                    summary: format!(
                        "trimmed {dropped} older message(s) to fit {} tokens",
                        self.session.budget.context_window
                    ),
                    warning: true,
                });
            }
            AppEvent::ChatThinkingDelta(delta) => {
                let idx = self.ensure_active_assistant_entry();
                if let Some(TranscriptEntry::AssistantMessage { thinking, .. }) =
                    self.transcript.get_mut(idx)
                {
                    thinking.push_str(&redact_secrets(&delta));
                }
            }
            AppEvent::ChatContentDelta(delta) => {
                let idx = self.ensure_active_assistant_entry();
                if let Some(TranscriptEntry::AssistantMessage { content, .. }) =
                    self.transcript.get_mut(idx)
                {
                    content.push_str(&redact_secrets(&delta));
                }
            }
            AppEvent::ChatFinished {
                prompt,
                thinking,
                content,
                meta,
            } => {
                let mut assistant = ChatMessage::assistant(content.clone());
                assistant.thinking = (!thinking.is_empty()).then_some(thinking.clone());
                self.session
                    .record_turn(ChatMessage::user(prompt), assistant, meta.clone());

                let telemetry = format_chat_telemetry(&meta, &self.session);
                let idx = self.ensure_active_assistant_entry();
                if let Some(TranscriptEntry::AssistantMessage {
                    thinking: t,
                    content: c,
                    streaming,
                    telemetry: tel,
                }) = self.transcript.get_mut(idx)
                {
                    *t = redact_secrets(&thinking);
                    *c = redact_secrets(&content);
                    *streaming = false;
                    *tel = Some(telemetry);
                }
                self.active_assistant_idx = None;
                self.active_cancel = None;
                self.status = TurnStatus::Idle;
                self.status_banner = None;
            }
            AppEvent::Agent(ev) => {
                self.handle_agent_event(ev);
            }
            AppEvent::AgentFinished {
                goal,
                result,
                route,
            } => {
                self.session.last_route = Some(route.clone());
                self.session.record_agent_turn(&goal, &result);
                let route_tag = if route.used_fallback {
                    format!(" · route={}->{}[fallback]", route.role, route.profile_id)
                } else {
                    String::new()
                };
                let telemetry = format!(
                    "agent {} · {} iter(s) · {} tool(s) · in:{} out:{} · {}ms{route_tag}",
                    result.stop_reason,
                    result.iterations,
                    result.tool_calls.len(),
                    result.total_prompt_tokens,
                    result.total_completion_tokens,
                    result.total_duration_ms
                );
                let thinking = result
                    .thinking
                    .as_deref()
                    .map(redact_secrets)
                    .unwrap_or_default();
                let final_answer = redact_secrets(&result.final_answer);

                let updated_existing = if let Some(idx) = self.active_assistant_idx.take() {
                    if let Some(TranscriptEntry::AssistantMessage {
                        thinking: t,
                        content: c,
                        streaming,
                        telemetry: tel,
                    }) = self.transcript.get_mut(idx)
                    {
                        if !thinking.is_empty() {
                            *t = thinking.clone();
                        }
                        *c = final_answer.clone();
                        *streaming = false;
                        *tel = Some(telemetry.clone());
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if !updated_existing {
                    self.transcript.push(TranscriptEntry::AssistantMessage {
                        thinking,
                        content: final_answer,
                        streaming: false,
                        telemetry: Some(telemetry),
                    });
                }

                self.active_cancel = None;
                self.pending_approval = None;
                self.status = TurnStatus::Idle;
                self.status_banner = None;
            }
            AppEvent::PlanFinished {
                goal,
                result,
                plan,
                route,
            } => {
                self.session.last_route = Some(route.clone());
                self.session.last_plan = Some(plan.clone());
                self.session
                    .record_agent_turn(&format!("/plan {goal}"), &result);
                let telemetry = format!(
                    "plan (read-only) · {} step(s) · {} file(s) · route={}->{} · {}ms",
                    plan.steps.len(),
                    plan.affected_files.len(),
                    route.role,
                    route.profile_id,
                    result.total_duration_ms
                );
                let rendered = redact_secrets(&plan.render_markdown());
                let thinking = result
                    .thinking
                    .as_deref()
                    .map(redact_secrets)
                    .unwrap_or_default();
                self.finish_streaming_entry_as_incomplete();
                self.transcript.push(TranscriptEntry::AssistantMessage {
                    thinking,
                    content: rendered,
                    streaming: false,
                    telemetry: Some(telemetry),
                });
                self.active_cancel = None;
                self.pending_approval = None;
                self.status = TurnStatus::Idle;
                self.status_banner = None;
            }
            AppEvent::ReviewFinished {
                result,
                review,
                route,
            } => {
                self.session.last_route = Some(route.clone());
                self.session.last_review = Some(review.clone());
                self.session
                    .record_agent_turn(&format!("/review {}", review.scope), &result);
                let telemetry = format!(
                    "review (read-only) · {} finding(s) · route={}->{} · {}ms",
                    review.findings.len(),
                    route.role,
                    route.profile_id,
                    result.total_duration_ms
                );
                let rendered = redact_secrets(&review.render_markdown());
                let thinking = result
                    .thinking
                    .as_deref()
                    .map(redact_secrets)
                    .unwrap_or_default();
                self.finish_streaming_entry_as_incomplete();
                self.transcript.push(TranscriptEntry::AssistantMessage {
                    thinking,
                    content: rendered,
                    streaming: false,
                    telemetry: Some(telemetry),
                });
                self.active_cancel = None;
                self.pending_approval = None;
                self.status = TurnStatus::Idle;
                self.status_banner = None;
            }
            AppEvent::Repair(ev) => {
                self.handle_repair_event(ev);
            }
            AppEvent::RepairFinished { result, route } => {
                self.session.last_route = Some(route.clone());
                self.finish_streaming_entry_as_incomplete();
                let tone = match result.status {
                    orness_agent::RepairStatus::Fixed
                    | orness_agent::RepairStatus::AlreadyPassing => NoticeTone::Ok,
                    orness_agent::RepairStatus::Exhausted => NoticeTone::Warn,
                };
                let body = format!(
                    "status:   {}\ncommand:  {}\nattempts: {}\ntokens:   in:{} out:{} ({}ms)\nroute:    {} -> {}\nsummary:  {}",
                    result.status,
                    result.test_command,
                    result.attempts.len(),
                    result.total_prompt_tokens,
                    result.total_completion_tokens,
                    result.total_duration_ms,
                    route.role,
                    route.profile_id,
                    redact_secrets(&result.final_diagnostics),
                );
                self.transcript
                    .push(TranscriptEntry::notice(tone, "Test-Driven Repair", body));
                self.active_cancel = None;
                self.pending_approval = None;
                self.status = TurnStatus::Idle;
                self.status_banner = None;
            }
            AppEvent::ApprovalRequested(pending) => {
                let tool_name = pending.request.tool_name.clone();
                self.status = TurnStatus::AwaitingApproval { tool_name };
                self.pending_approval = Some(ApprovalModalState::new(pending));
            }
            AppEvent::SlashCompleted {
                entries,
                switched_model,
            } => {
                if let Some(boxed) = switched_model {
                    let (profile, backend_model) = *boxed;
                    self.session.switch_model(profile, backend_model);
                }
                self.transcript.extend(entries);
            }
            AppEvent::TurnError(msg) => {
                self.finish_streaming_entry_as_incomplete();
                self.transcript.push(TranscriptEntry::notice(
                    NoticeTone::Error,
                    "Error",
                    redact_secrets(&msg),
                ));
                self.active_cancel = None;
                self.pending_approval = None;
                self.status = TurnStatus::Idle;
                self.status_banner = None;
            }
            AppEvent::TurnCancelled => {
                self.finish_streaming_entry_as_incomplete();
                self.transcript.push(TranscriptEntry::notice(
                    NoticeTone::Warn,
                    "Cancelled",
                    "Active generation/agent run cancelled.".to_string(),
                ));
                self.active_cancel = None;
                self.pending_approval = None;
                self.status = TurnStatus::Idle;
                self.status_banner = None;
            }
        }
    }

    fn handle_repair_event(&mut self, ev: RepairEvent) {
        match ev {
            RepairEvent::CheckStarted { phase, command } => {
                if let TurnStatus::RunningRepair {
                    attempt,
                    max_attempts,
                    ..
                } = self.status
                {
                    self.status = TurnStatus::RunningRepair {
                        attempt,
                        max_attempts,
                        phase: phase.clone(),
                    };
                }
                self.transcript.push(TranscriptEntry::ToolActivity {
                    badge: format!("repair:{phase}"),
                    ok: None,
                    summary: format!("$ {}", redact_secrets(&command)),
                });
            }
            RepairEvent::CheckCompleted {
                phase,
                passed,
                summary,
                duration_ms,
                ..
            } => {
                self.transcript.push(TranscriptEntry::ToolActivity {
                    badge: format!("repair:{phase}"),
                    ok: Some(passed),
                    summary: format!("{summary} · {duration_ms}ms"),
                });
            }
            RepairEvent::AttemptStarted {
                attempt,
                max_attempts,
                diagnostics_preview,
            } => {
                self.status = TurnStatus::RunningRepair {
                    attempt,
                    max_attempts,
                    phase: "patch".to_string(),
                };
                self.transcript.push(TranscriptEntry::ContextNotice {
                    summary: format!(
                        "repair attempt {attempt}/{max_attempts}: {}",
                        redact_secrets(&diagnostics_preview)
                    ),
                    warning: false,
                });
            }
            RepairEvent::Agent(agent_ev) => {
                self.handle_agent_event(agent_ev);
            }
            RepairEvent::Finished { .. } => {}
        }
    }

    fn handle_agent_event(&mut self, ev: AgentEvent) {
        match ev {
            AgentEvent::StateChanged { iteration, to, .. } => {
                if !matches!(self.status, TurnStatus::AwaitingApproval { .. }) {
                    self.status = TurnStatus::RunningAgent {
                        iteration,
                        max_iterations: self.session.agent_config.max_iterations,
                        state: to,
                    };
                }
            }
            AgentEvent::IterationStarted {
                iteration,
                max_iterations,
                estimated_prompt_tokens,
                context_window,
            } => {
                self.status = TurnStatus::RunningAgent {
                    iteration,
                    max_iterations,
                    state: AgentState::Planning,
                };
                let pct = if context_window == 0 {
                    0.0
                } else {
                    (estimated_prompt_tokens as f32 / context_window as f32) * 100.0
                };
                self.transcript.push(TranscriptEntry::ToolActivity {
                    badge: format!("iter {iteration}/{max_iterations}"),
                    ok: None,
                    summary: format!("ctx≈{estimated_prompt_tokens}/{context_window} ({pct:.0}%)"),
                });
            }
            AgentEvent::ThinkingDelta { text, .. } => {
                let idx = self.ensure_active_assistant_entry();
                if let Some(TranscriptEntry::AssistantMessage { thinking, .. }) =
                    self.transcript.get_mut(idx)
                {
                    thinking.push_str(&redact_secrets(&text));
                }
            }
            AgentEvent::AssistantDelta { text, .. } => {
                let idx = self.ensure_active_assistant_entry();
                if let Some(TranscriptEntry::AssistantMessage { content, .. }) =
                    self.transcript.get_mut(idx)
                {
                    content.push_str(&redact_secrets(&text));
                }
            }
            AgentEvent::ToolCallRequested { call, origin, .. } => {
                self.finish_streaming_entry_as_incomplete();
                let safe_args = redact_secrets(&call.arguments.to_string());
                self.transcript.push(TranscriptEntry::ToolActivity {
                    badge: "▸ tool".to_string(),
                    ok: None,
                    summary: format!("{} {safe_args} ({origin:?})", call.name),
                });
            }
            AgentEvent::ApprovalDecided {
                tool_name,
                decision,
                ..
            } => {
                self.transcript.push(TranscriptEntry::ToolActivity {
                    badge: format!("approval:{decision}"),
                    ok: Some(decision != ApprovalDecision::Deny),
                    summary: tool_name,
                });
            }
            AgentEvent::DiffPreview {
                path,
                unified_diff,
                additions,
                deletions,
                ..
            } => {
                self.transcript.push(TranscriptEntry::DiffBlock {
                    title: format!("{path} (+{additions} -{deletions})"),
                    diff: redact_secrets(&unified_diff),
                });
            }
            AgentEvent::CommandExecuted {
                command,
                cwd,
                exit_code,
                duration_ms,
                truncated,
                ..
            } => {
                let exit = exit_code
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "signal".to_string());
                let trunc = if truncated { " · truncated" } else { "" };
                self.transcript.push(TranscriptEntry::ToolActivity {
                    badge: "cmd".to_string(),
                    ok: Some(exit_code == Some(0)),
                    summary: format!(
                        "$ {} (cwd={cwd}, exit={exit}, {duration_ms}ms{trunc})",
                        redact_secrets(&command)
                    ),
                });
            }
            AgentEvent::ToolCallCompleted {
                tool_name,
                summary,
                truncated,
                duration_ms,
                ok,
                ..
            } => {
                let trunc = if truncated { " · truncated" } else { "" };
                self.transcript.push(TranscriptEntry::ToolActivity {
                    badge: if ok {
                        "✓".to_string()
                    } else {
                        "✗".to_string()
                    },
                    ok: Some(ok),
                    summary: format!(
                        "{tool_name}: {} · {duration_ms}ms{trunc}",
                        redact_secrets(&summary)
                    ),
                });
            }
            AgentEvent::RecoveryTriggered { kind, message, .. } => {
                self.transcript.push(TranscriptEntry::ContextNotice {
                    summary: format!("recovery:{kind} — {}", redact_secrets(&message)),
                    warning: true,
                });
            }
            AgentEvent::ContextInjected {
                indexed_files,
                total_symbols,
                selected_files,
                repo_tokens,
                instructions_tokens,
                memory_tokens,
            } => {
                self.transcript.push(TranscriptEntry::ContextNotice {
                    summary: format!(
                        "indexed {indexed_files} file(s), {total_symbols} symbol(s) · selected {selected_files} ({repo_tokens} tok) · instructions={instructions_tokens} tok · memory={memory_tokens} tok"
                    ),
                    warning: false,
                });
            }
            AgentEvent::ContextCompacted {
                compacted_messages,
                tokens_before,
                tokens_after,
                ..
            } => {
                self.transcript.push(TranscriptEntry::ContextNotice {
                    summary: format!(
                        "compacted {compacted_messages} older message(s) ({tokens_before} -> {tokens_after} tok)"
                    ),
                    warning: true,
                });
            }
            AgentEvent::ContextTrimmed {
                dropped_messages, ..
            } => {
                self.transcript.push(TranscriptEntry::ContextNotice {
                    summary: format!("trimmed {dropped_messages} older message(s) to fit budget"),
                    warning: true,
                });
            }
            AgentEvent::ApprovalRequested { .. }
            | AgentEvent::StepCompleted { .. }
            | AgentEvent::Finished { .. } => {}
        }
    }

    fn ensure_active_assistant_entry(&mut self) -> usize {
        if let Some(idx) = self.active_assistant_idx {
            if matches!(
                self.transcript.get(idx),
                Some(TranscriptEntry::AssistantMessage { .. })
            ) {
                return idx;
            }
        }
        self.transcript.push(TranscriptEntry::AssistantMessage {
            thinking: String::new(),
            content: String::new(),
            streaming: true,
            telemetry: None,
        });
        let idx = self.transcript.len() - 1;
        self.active_assistant_idx = Some(idx);
        idx
    }

    fn finish_streaming_entry_as_incomplete(&mut self) {
        if let Some(idx) = self.active_assistant_idx.take() {
            if let Some(TranscriptEntry::AssistantMessage {
                thinking,
                content,
                streaming,
                ..
            }) = self.transcript.get_mut(idx)
            {
                *streaming = false;
                if thinking.is_empty() && content.is_empty() {
                    self.transcript.remove(idx);
                }
            }
        }
    }

    pub fn scroll_up(&mut self, lines: u16) {
        self.auto_scroll = false;
        self.scroll_offset = self.scroll_offset.saturating_sub(lines);
    }

    pub fn scroll_down(&mut self, lines: u16) {
        self.scroll_offset = self
            .scroll_offset
            .saturating_add(lines)
            .min(self.max_scroll);
        if self.scroll_offset >= self.max_scroll {
            self.auto_scroll = true;
        }
    }

    pub fn jump_to_bottom(&mut self) {
        self.auto_scroll = true;
        self.scroll_offset = self.max_scroll;
    }

    /// Synchronizes computed scroll bounds after each render frame.
    pub fn update_viewport_metrics(&mut self, total_lines: usize, visible_height: u16) {
        self.viewport_height = visible_height;
        let max_s = total_lines
            .saturating_sub(usize::from(visible_height))
            .min(usize::from(u16::MAX)) as u16;
        self.max_scroll = max_s;
        if self.auto_scroll {
            self.scroll_offset = max_s;
        } else if self.scroll_offset > max_s {
            self.scroll_offset = max_s;
            self.auto_scroll = true;
        }
    }
}

fn format_chat_telemetry(meta: &CompletionMeta, session: &ChatSession) -> String {
    let prompt_tok = meta
        .usage
        .prompt_tokens
        .map(|v| v.to_string())
        .unwrap_or_else(|| "?".to_string());
    let out_tok = meta
        .usage
        .completion_tokens
        .map(|v| v.to_string())
        .unwrap_or_else(|| "?".to_string());
    let tps = meta
        .timing
        .tokens_per_second(meta.usage.completion_tokens)
        .map(|v| format!("{v:.1} tok/s"))
        .unwrap_or_else(|| "n/a".to_string());
    let (_, ctx_limit, pct) = session.estimated_context_usage();
    format!(
        "{} · in:{prompt_tok} out:{out_tok} · {tps} · {}ms · ctx≈{pct:.0}%/{ctx_limit}",
        meta.finish_reason, meta.timing.total_duration_ms
    )
}
