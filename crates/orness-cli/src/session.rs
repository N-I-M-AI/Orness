use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use orness_agent::AgentResult;
use orness_core::{
    AgentConfig, ChatMessage, ChatRequest, CompletionMeta, ContextBudget, FinishReason,
    GenerationParams, InferenceTiming, ModelProfile, PermissionMode, TerminalConfig, TokenUsage,
};
use orness_git::GitCheckpoint;
use orness_security::{PermissionPolicy, SecretRedactor};
use orness_tools::UndoHistory;

/// Stateful conversation session for streaming chat, Phase 3 agent turns, undo/checkpoints, and context accounting.
#[derive(Debug, Clone)]
pub struct ChatSession {
    pub profile: ModelProfile,
    pub backend_model: String,
    pub permission_mode: PermissionMode,
    pub permission_policy: Arc<PermissionPolicy>,
    pub undo_history: Arc<Mutex<UndoHistory>>,
    pub checkpoints: Arc<Mutex<Vec<GitCheckpoint>>>,
    pub redactor: Arc<SecretRedactor>,
    pub terminal_config: TerminalConfig,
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
    pub profile: ModelProfile,
    pub backend_model: String,
    pub permission_mode: PermissionMode,
    pub context_budget: ContextBudget,
    pub generation_overrides: GenerationParams,
    pub agent_config: AgentConfig,
    pub terminal_config: TerminalConfig,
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
            profile: cfg.profile,
            backend_model: cfg.backend_model,
            permission_mode: cfg.permission_mode,
            permission_policy: Arc::new(PermissionPolicy::new(cfg.permission_mode)),
            undo_history: Arc::new(Mutex::new(UndoHistory::new())),
            checkpoints: Arc::new(Mutex::new(Vec::new())),
            redactor: Arc::new(SecretRedactor::new()),
            terminal_config: cfg.terminal_config,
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

    /// Assembles a [`ChatRequest`] constrained to `budget.input_budget()`, trimming oldest history
    /// messages if needed. Returns the request and the number of trimmed older messages.
    pub fn build_request(&self, user_input: &str) -> (ChatRequest, usize) {
        let system_msg = ChatMessage::system(&self.profile.default_system_prompt);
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

    /// Appends a completed turn to history and updates cumulative token statistics.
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
    }

    /// Records a completed agent turn into session history and cumulative telemetry counters.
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
    }

    /// Clears conversation history while keeping model, undo stack, and parameter settings.
    pub fn clear_history(&mut self) {
        self.history.clear();
    }

    /// Returns `(estimated_used_tokens, context_window, utilization_pct)`.
    pub fn estimated_context_usage(&self) -> (u32, u32, f32) {
        let mut used = ChatMessage::system(&self.profile.default_system_prompt).estimated_tokens();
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
            profile: nim2.clone(),
            backend_model: nim2.default_ollama_tag.clone(),
            permission_mode: PermissionMode::Review,
            context_budget: ContextBudget::default(),
            generation_overrides: GenerationParams::default(),
            agent_config: AgentConfig::default(),
            terminal_config: TerminalConfig::default(),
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
