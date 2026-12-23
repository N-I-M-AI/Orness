use std::time::Duration;

use orness_core::AgentConfig;

pub use orness_core::{truncate_line_chars, truncate_utf8_bytes};

/// Execution and output caps applied to tools to protect small context windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolLimits {
    pub max_output_bytes: usize,
    pub max_read_file_bytes: u64,
    pub default_read_lines: usize,
    pub max_read_lines: usize,
    pub default_list_depth: usize,
    pub max_list_depth: usize,
    pub default_list_entries: usize,
    pub max_list_entries: usize,
    pub default_find_results: usize,
    pub max_find_results: usize,
    pub default_search_matches: usize,
    pub max_search_matches: usize,
    pub max_line_chars: usize,
    pub execution_timeout: Duration,
}

impl Default for ToolLimits {
    fn default() -> Self {
        Self {
            max_output_bytes: 6_144,
            max_read_file_bytes: 2 * 1024 * 1024,
            default_read_lines: 120,
            max_read_lines: 250,
            default_list_depth: 2,
            max_list_depth: 6,
            default_list_entries: 100,
            max_list_entries: 300,
            default_find_results: 100,
            max_find_results: 300,
            default_search_matches: 50,
            max_search_matches: 150,
            max_line_chars: 240,
            execution_timeout: Duration::from_secs(15),
        }
    }
}

impl ToolLimits {
    /// Derives tool execution limits from an [`AgentConfig`].
    pub fn from_agent_config(cfg: &AgentConfig) -> Self {
        Self {
            max_output_bytes: cfg.max_tool_output_bytes,
            execution_timeout: Duration::from_secs(cfg.tool_timeout_secs),
            ..Self::default()
        }
    }
}
