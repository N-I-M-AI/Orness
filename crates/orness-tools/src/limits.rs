use std::time::Duration;

use orness_core::AgentConfig;

/// Execution and output caps applied to read-only tools to protect small context windows.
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

/// Truncates `text` safely at a UTF-8 character boundary so the returned string fits within
/// `max_bytes` (including a compact truncation notice when truncated).
///
/// Uses an explicit `is_char_boundary` loop for Rust 1.85 compatibility.
pub fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_string(), false);
    }

    let notice = "\n... [output truncated]";
    let content_budget = max_bytes.saturating_sub(notice.len());
    let mut end = content_budget.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }

    let mut out = String::with_capacity(end.saturating_add(notice.len()));
    out.push_str(&text[..end]);
    if out.len().saturating_add(notice.len()) <= max_bytes {
        out.push_str(notice);
    } else if out.is_empty() && max_bytes > 0 {
        let mut fallback = max_bytes.min(text.len());
        while fallback > 0 && !text.is_char_boundary(fallback) {
            fallback -= 1;
        }
        out.push_str(&text[..fallback]);
    }
    (out, true)
}

/// Truncates a single line to at most `max_chars` Unicode scalar values, appending `"..."` if cut.
pub fn truncate_line_chars(line: &str, max_chars: usize) -> String {
    let mut chars = line.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}...")
    } else {
        prefix
    }
}
