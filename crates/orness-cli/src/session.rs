pub use orness_tui::session::{ChatSession, SessionConfig};

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use orness_core::{
        AgentConfig, ChatMessage, CompletionMeta, ContextBudget, FinishReason, GenerationParams,
        InferenceTiming, MemoryConfig, ModelProfileRegistry, PermissionMode, TerminalConfig,
        TokenUsage,
    };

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
