use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use orness_agent::AgentResult;
use orness_context::{CompactionConfig, CompactionResult, compact_conversation};
use orness_core::{
    AgentConfig, ChatMessage, ChatRequest, CompletionMeta, ContextBudget, FinishReason,
    GenerationParams, InferenceTiming, MemoryConfig, ModelProfile, OrnessError, PermissionMode,
    Result, Role, TerminalConfig, TokenUsage,
};
use orness_git::GitCheckpoint;
use orness_memory::{
    LoadedSession, MemoryStore, SessionRecord, WorkspaceInstructions, format_instructions_block,
    generate_session_id, store::now_unix_secs,
};
use orness_security::{PermissionPolicy, SecretRedactor};
use orness_tools::UndoHistory;
use tracing::warn;

/// Stateful conversation session for streaming chat, Phase 4 agent turns, SQLite memory,
/// `ORNESS.md` instructions, context compaction, undo/checkpoints, and context accounting.
#[derive(Debug, Clone)]
pub struct ChatSession {
    pub session_id: String,
    pub session_created_at: i64,
    pub profile: ModelProfile,
    pub backend_model: String,
    pub permission_mode: PermissionMode,
    pub permission_policy: Arc<PermissionPolicy>,
    pub undo_history: Arc<Mutex<UndoHistory>>,
    pub checkpoints: Arc<Mutex<Vec<GitCheckpoint>>>,
    pub redactor: Arc<SecretRedactor>,
    pub terminal_config: TerminalConfig,
    pub memory_config: MemoryConfig,
    pub memory_store: Option<Arc<Mutex<MemoryStore>>>,
    pub workspace_instructions: Option<WorkspaceInstructions>,
    pub inject_repo_context: bool,
    pub params: GenerationParams,
    pub budget: ContextBudget,
    pub agent_config: AgentConfig,
    pub agent_mode: bool,
    pub workspace_root: PathBuf,
    pub show_thinking: bool,
    pub enable_thinking: Option<bool>,
    pub stream: bool,
    pub history: Vec<ChatMessage>,
    pub last_meta: Option<CompletionMeta>,
    pub cumulative_prompt_tokens: u64,
    pub cumulative_completion_tokens: u64,
    pub turn_count: u32,
}

/// Parameters used to initialize a [`ChatSession`].
#[derive(Debug, Clone)]
pub struct SessionConfig {
    pub session_id: Option<String>,
    pub profile: ModelProfile,
    pub backend_model: String,
    pub permission_mode: PermissionMode,
    pub context_budget: ContextBudget,
    pub generation_overrides: GenerationParams,
    pub agent_config: AgentConfig,
    pub terminal_config: TerminalConfig,
    pub memory_config: MemoryConfig,
    pub memory_store: Option<Arc<Mutex<MemoryStore>>>,
    pub workspace_instructions: Option<WorkspaceInstructions>,
    pub inject_repo_context: bool,
    pub agent_mode: bool,
    pub workspace_root: PathBuf,
    pub show_thinking: bool,
    pub enable_thinking: Option<bool>,
    pub stream: bool,
}

impl ChatSession {
    /// Creates a new session using the selected profile and merged configuration overrides.
    pub fn new(cfg: SessionConfig) -> Self {
        let mut params = cfg
            .profile
            .default_params
            .merge_overrides(&cfg.generation_overrides);
        params.num_ctx = Some(cfg.context_budget.context_window);
        if params.max_tokens.is_none() {
            params.max_tokens = Some(cfg.context_budget.response_reserve_tokens);
        }
        Self {
            session_id: cfg.session_id.unwrap_or_else(generate_session_id),
            session_created_at: now_unix_secs(),
            profile: cfg.profile,
            backend_model: cfg.backend_model,
            permission_mode: cfg.permission_mode,
            permission_policy: Arc::new(PermissionPolicy::new(cfg.permission_mode)),
            undo_history: Arc::new(Mutex::new(UndoHistory::new())),
            checkpoints: Arc::new(Mutex::new(Vec::new())),
            redactor: Arc::new(SecretRedactor::new()),
            terminal_config: cfg.terminal_config,
            memory_config: cfg.memory_config,
            memory_store: cfg.memory_store,
            workspace_instructions: cfg.workspace_instructions,
            inject_repo_context: cfg.inject_repo_context,
            params,
            budget: cfg.context_budget,
            agent_config: cfg.agent_config,
            agent_mode: cfg.agent_mode,
            workspace_root: cfg.workspace_root,
            show_thinking: cfg.show_thinking,
            enable_thinking: cfg.enable_thinking,
            stream: cfg.stream,
            history: Vec::new(),
            last_meta: None,
            cumulative_prompt_tokens: 0,
            cumulative_completion_tokens: 0,
            turn_count: 0,
        }
    }

    /// Updates the session permission mode and underlying [`PermissionPolicy`].
    pub fn set_permission_mode(&mut self, mode: PermissionMode) {
        self.permission_mode = mode;
        self.permission_policy.set_mode(mode);
    }

    /// Formats loaded `ORNESS.md` workspace instructions if present.
    pub fn instructions_block(&self) -> Option<String> {
        self.workspace_instructions
            .as_ref()
            .map(format_instructions_block)
    }

    /// Reads bounded, redacted workspace project memories from SQLite when enabled.
    pub fn project_memories_block(&self, max_tokens: u32) -> Option<String> {
        let store_arc = self.memory_store.as_ref()?;
        let guard = store_arc.lock().ok()?;
        guard
            .format_memories_for_prompt(&self.workspace_root, max_tokens)
            .ok()
            .flatten()
    }

    fn effective_chat_system_prompt(&self) -> String {
        let mut system = self.profile.default_system_prompt.clone();
        if let Some(instr) = self.instructions_block() {
            system.push_str("\n\n");
            system.push_str(&instr);
        }
        if let Some(mem) = self.project_memories_block(128) {
            system.push_str("\n\n");
            system.push_str(&mem);
        }
        system
    }

    /// Assembles a [`ChatRequest`] constrained to `budget.input_budget()`, trimming oldest history
    /// messages if needed. Returns the request and the number of trimmed older messages.
    pub fn build_request(&self, user_input: &str) -> (ChatRequest, usize) {
        let system_msg = ChatMessage::system(self.effective_chat_system_prompt());
        let user_msg = ChatMessage::user(user_input);
        let input_budget = self.budget.input_budget();

        let base_tokens = system_msg
            .estimated_tokens()
            .saturating_add(user_msg.estimated_tokens());
        let mut remaining = input_budget.saturating_sub(base_tokens);

        let mut kept_rev: Vec<ChatMessage> = Vec::new();
        for msg in self.history.iter().rev() {
            let cost = msg.estimated_tokens();
            if cost <= remaining {
                remaining = remaining.saturating_sub(cost);
                kept_rev.push(msg.clone());
            } else {
                break;
            }
        }
        kept_rev.reverse();
        let trimmed = self.history.len().saturating_sub(kept_rev.len());

        let mut messages = Vec::with_capacity(kept_rev.len() + 2);
        messages.push(system_msg);
        messages.extend(kept_rev);
        messages.push(user_msg);

        let request = ChatRequest {
            model: self.backend_model.clone(),
            messages,
            tools: Vec::new(),
            params: self.params.clone(),
            stream: self.stream,
            think: self.enable_thinking,
            format: None,
        };
        (request, trimmed)
    }

    /// Appends a completed turn to history, updates cumulative telemetry, and persists to SQLite.
    pub fn record_turn(
        &mut self,
        user_msg: ChatMessage,
        assistant_msg: ChatMessage,
        meta: CompletionMeta,
    ) {
        self.history.push(user_msg);
        self.history.push(assistant_msg);
        if let Some(p) = meta.usage.prompt_tokens {
            self.cumulative_prompt_tokens =
                self.cumulative_prompt_tokens.saturating_add(u64::from(p));
        }
        if let Some(c) = meta.usage.completion_tokens {
            self.cumulative_completion_tokens = self
                .cumulative_completion_tokens
                .saturating_add(u64::from(c));
        }
        self.turn_count = self.turn_count.saturating_add(1);
        self.last_meta = Some(meta);
        self.persist_session();
    }

    /// Records a completed agent turn into session history, cumulative telemetry, and SQLite.
    pub fn record_agent_turn(&mut self, prompt: &str, result: &AgentResult) {
        let mut assistant = ChatMessage::assistant(result.final_answer.clone());
        assistant.thinking = result.thinking.clone();
        self.history.push(ChatMessage::user(prompt));
        self.history.push(assistant);
        self.cumulative_prompt_tokens = self
            .cumulative_prompt_tokens
            .saturating_add(result.total_prompt_tokens);
        self.cumulative_completion_tokens = self
            .cumulative_completion_tokens
            .saturating_add(result.total_completion_tokens);
        self.turn_count = self.turn_count.saturating_add(1);
        self.last_meta = Some(CompletionMeta {
            model: self.backend_model.clone(),
            finish_reason: FinishReason::Stop,
            usage: TokenUsage {
                prompt_tokens: u32::try_from(result.total_prompt_tokens).ok(),
                completion_tokens: u32::try_from(result.total_completion_tokens).ok(),
            },
            timing: InferenceTiming {
                total_duration_ms: result.total_duration_ms,
                load_duration_ms: None,
                prompt_eval_duration_ms: None,
                eval_duration_ms: None,
            },
        });
        self.persist_session();
    }

    /// Persists the current session metadata and secret-redacted messages to SQLite when enabled.
    pub fn persist_session(&self) {
        let Some(store_arc) = &self.memory_store else {
            return;
        };
        let title = self
            .history
            .iter()
            .find(|m| m.role == Role::User && !m.content.starts_with("[Compacted context summary"))
            .map(|m| m.content.lines().next().unwrap_or("").trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "ORNESS session".to_string());

        let record = SessionRecord {
            id: self.session_id.clone(),
            workspace_root: self.workspace_root.display().to_string(),
            model: self.backend_model.clone(),
            profile_id: self.profile.id.clone(),
            permission_mode: self.permission_mode,
            title,
            turn_count: self.turn_count,
            prompt_tokens: self.cumulative_prompt_tokens,
            completion_tokens: self.cumulative_completion_tokens,
            created_at: self.session_created_at,
            updated_at: now_unix_secs(),
        };

        if let Ok(mut guard) = store_arc.lock()
            && let Err(err) = guard.save_session(&record, &self.history)
        {
            warn!(session_id = %self.session_id, error = %err, "failed to persist session to SQLite");
        }
    }

    /// Restores a previously persisted session from SQLite into active REPL/CLI state.
    pub fn restore_session(&mut self, loaded: LoadedSession) {
        self.session_id = loaded.record.id;
        self.session_created_at = loaded.record.created_at;
        self.history = loaded.messages;
        self.turn_count = loaded.record.turn_count;
        self.cumulative_prompt_tokens = loaded.record.prompt_tokens;
        self.cumulative_completion_tokens = loaded.record.completion_tokens;
    }

    /// Manually compacts conversation history (preserving recent turns and summarizing older turns)
    /// and synchronizes the compacted history back to SQLite.
    pub fn compact_history(&mut self) -> Result<CompactionResult> {
        if self.history.len() <= 2 {
            let tokens: u32 = self
                .history
                .iter()
                .map(ChatMessage::estimated_tokens)
                .fold(0, u32::saturating_add);
            return Ok(CompactionResult {
                messages: self.history.clone(),
                compacted_messages: 0,
                tokens_before: tokens,
                tokens_after: tokens,
                summary_injected: false,
                goal_idx: 0,
            });
        }

        let mut combined = Vec::with_capacity(self.history.len() + 1);
        combined.push(ChatMessage::system(self.effective_chat_system_prompt()));
        combined.extend(self.history.iter().cloned());

        let keep_recent = if self.history.len() <= 4 { 2 } else { 4 };
        let cfg = CompactionConfig {
            keep_recent_messages: keep_recent,
            max_summary_tokens: 256,
        };
        let compacted = compact_conversation(&combined, &self.budget, 0, &cfg)?;
        if compacted.compacted_messages > 0 {
            let new_history: Vec<ChatMessage> =
                compacted.messages.iter().skip(1).cloned().collect();
            self.history = new_history;
            self.persist_session();
        }
        Ok(compacted)
    }

    /// Clears conversation history while keeping model, undo stack, and parameter settings.
    pub fn clear_history(&mut self) {
        self.history.clear();
        if self.turn_count > 0 {
            self.persist_session();
        }
    }

    /// Returns `(estimated_used_tokens, context_window, utilization_pct)`.
    pub fn estimated_context_usage(&self) -> (u32, u32, f32) {
        let mut used = ChatMessage::system(self.effective_chat_system_prompt()).estimated_tokens();
        for msg in &self.history {
            used = used.saturating_add(msg.estimated_tokens());
        }
        (
            used,
            self.budget.context_window,
            self.budget.utilization_pct(used),
        )
    }

    /// Switches the active profile and backend model tag, rescaling context budget cleanly.
    pub fn switch_model(&mut self, profile: ModelProfile, backend_model: String) {
        let new_window = profile.default_context_window;
        self.budget = self.budget.scaled_to(new_window);
        self.params = profile.default_params.clone();
        self.params.num_ctx = Some(new_window);
        if self.params.max_tokens.is_none() {
            self.params.max_tokens = Some(self.budget.response_reserve_tokens);
        }
        self.profile = profile;
        self.backend_model = backend_model;
    }

    /// Ensures the memory store is active and returns an error if disabled.
    pub fn require_memory_store(&self) -> Result<Arc<Mutex<MemoryStore>>> {
        self.memory_store.clone().ok_or_else(|| {
            OrnessError::Memory(
                "local SQLite memory is disabled (--no-memory or memory.enabled = false)"
                    .to_string(),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orness_core::{FinishReason, InferenceTiming, ModelProfileRegistry, TokenUsage};

    #[test]
    fn trims_oldest_history_within_4096_budget_and_tracks_usage() {
        let registry = ModelProfileRegistry::with_builtins();
        let nim2 = registry.resolve("nim-2-coder").clone();
        let mut session = ChatSession::new(SessionConfig {
            session_id: None,
            profile: nim2.clone(),
            backend_model: nim2.default_ollama_tag.clone(),
            permission_mode: PermissionMode::Review,
            context_budget: ContextBudget::default(),
            generation_overrides: GenerationParams::default(),
            agent_config: AgentConfig::default(),
            terminal_config: TerminalConfig::default(),
            memory_config: MemoryConfig::default(),
            memory_store: None,
            workspace_instructions: None,
            inject_repo_context: true,
            agent_mode: false,
            workspace_root: PathBuf::from("."),
            show_thinking: true,
            enable_thinking: None,
            stream: true,
        });

        let large = "a".repeat(5_000);
        for i in 0..5 {
            let meta = CompletionMeta {
                model: session.backend_model.clone(),
                finish_reason: FinishReason::Stop,
                usage: TokenUsage {
                    prompt_tokens: Some(100),
                    completion_tokens: Some(50),
                },
                timing: InferenceTiming::default(),
            };
            session.record_turn(
                ChatMessage::user(format!("turn-{i}-{large}")),
                ChatMessage::assistant(format!("reply-{i}-{large}")),
                meta,
            );
        }

        let (req, trimmed) = session.build_request("latest");
        assert!(trimmed > 0);
        let total_est: u32 = req
            .messages
            .iter()
            .map(|m| m.estimated_tokens())
            .fold(0, u32::saturating_add);
        assert!(total_est <= session.budget.input_budget());
        assert_eq!(session.cumulative_prompt_tokens, 500);
        assert_eq!(session.cumulative_completion_tokens, 250);
        assert_eq!(session.turn_count, 5);

        let nim3 = registry.resolve("nim-3-coder").clone();
        session.switch_model(nim3.clone(), nim3.default_ollama_tag.clone());
        assert_eq!(session.profile.id, "nim-3-coder");
        assert_eq!(session.params.temperature, Some(0.6));
    }
}
