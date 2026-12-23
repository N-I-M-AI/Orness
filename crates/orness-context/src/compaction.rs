use std::collections::BTreeSet;

use orness_core::{
    ChatMessage, ContextBudget, OrnessError, Result, Role, estimate_tokens, truncate_line_chars,
    truncate_utf8_bytes,
};
use orness_security::redact_secrets;
use serde::{Deserialize, Serialize};

/// Configuration controlling deterministic conversation compaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionConfig {
    /// Minimum number of newest non-system messages to keep verbatim when budget permits.
    pub keep_recent_messages: usize,
    /// Maximum tokens allocated to the synthesized compaction summary message.
    pub max_summary_tokens: u32,
}

impl Default for CompactionConfig {
    fn default() -> Self {
        Self {
            keep_recent_messages: 4,
            max_summary_tokens: 320,
        }
    }
}

/// Output of [`compact_conversation`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompactionResult {
    pub messages: Vec<ChatMessage>,
    pub compacted_messages: usize,
    pub tokens_before: u32,
    pub tokens_after: u32,
    pub summary_injected: bool,
    pub goal_idx: usize,
}

/// Returns `true` when `messages` has reached `threshold_pct`% of `budget.input_budget()`
/// (or exceeds `budget.input_budget()`).
pub fn should_auto_compact(
    messages: &[ChatMessage],
    budget: &ContextBudget,
    threshold_pct: u8,
) -> bool {
    let limit = budget.input_budget();
    if limit == 0 || messages.len() <= 3 {
        return false;
    }
    let used = estimate_messages_tokens(messages);
    let pct = u64::from(threshold_pct.clamp(50, 100));
    let trigger = (u64::from(limit) * pct) / 100;
    u64::from(used) >= trigger
}

/// Compacts older conversation turns and verbose tool observations while preserving:
/// 1. The leading system prompt (index `0`, if present),
/// 2. The active user goal at `goal_idx` (when valid),
/// 3. The newest suffix of recent turns (avoiding orphaned `Role::Tool` messages), and
/// 4. A redacted, token-bounded `[Compacted context summary]` capturing earlier goals,
///    edited/inspected files, commands, and decisions.
///
/// Guarantees the returned message list fits within `budget.input_budget()`.
pub fn compact_conversation(
    messages: &[ChatMessage],
    budget: &ContextBudget,
    goal_idx: usize,
    config: &CompactionConfig,
) -> Result<CompactionResult> {
    let limit = budget.input_budget();
    let tokens_before = estimate_messages_tokens(messages);
    if messages.is_empty() {
        return Ok(CompactionResult {
            messages: Vec::new(),
            compacted_messages: 0,
            tokens_before: 0,
            tokens_after: 0,
            summary_injected: false,
            goal_idx: 0,
        });
    }

    let has_system = messages[0].role == Role::System;
    let body_start = usize::from(has_system);
    let active_goal = (goal_idx >= body_start && goal_idx < messages.len()).then_some(goal_idx);

    let mut mandatory_tokens = if has_system {
        messages[0].estimated_tokens()
    } else {
        0
    };
    if let Some(g) = active_goal {
        mandatory_tokens = mandatory_tokens.saturating_add(messages[g].estimated_tokens());
    }
    if mandatory_tokens > limit {
        return Err(OrnessError::ContextWindowExceeded {
            used: mandatory_tokens,
            limit,
        });
    }

    // Partition indices (excluding system and active_goal) into `older` vs `recent`.
    let non_mandatory: Vec<usize> = (body_start..messages.len())
        .filter(|&i| Some(i) != active_goal)
        .collect();

    if non_mandatory.is_empty() {
        let new_goal = active_goal.unwrap_or(0);
        return Ok(CompactionResult {
            messages: messages.to_vec(),
            compacted_messages: 0,
            tokens_before,
            tokens_after: tokens_before,
            summary_injected: false,
            goal_idx: new_goal,
        });
    }

    let keep_count = config
        .keep_recent_messages
        .min(non_mandatory.len().saturating_sub(1));
    let split_at = non_mandatory.len().saturating_sub(keep_count);
    let mut older_indices: Vec<usize> = non_mandatory[..split_at].to_vec();
    let mut recent_indices: Vec<usize> = non_mandatory[split_at..].to_vec();

    // Never leave an orphaned Role::Tool at the front of `recent_indices`.
    while let Some(&first_recent) = recent_indices.first() {
        if messages[first_recent].role == Role::Tool {
            let prev_in_recent = first_recent > 0
                && messages[first_recent - 1].role == Role::Assistant
                && recent_indices.contains(&(first_recent - 1));
            if !prev_in_recent {
                older_indices.push(first_recent);
                recent_indices.remove(0);
                continue;
            }
        }
        break;
    }

    if older_indices.is_empty() && tokens_before <= limit {
        let new_goal = active_goal.unwrap_or(0);
        return Ok(CompactionResult {
            messages: messages.to_vec(),
            compacted_messages: 0,
            tokens_before,
            tokens_after: tokens_before,
            summary_injected: false,
            goal_idx: new_goal,
        });
    }

    let available_after_mandatory = limit.saturating_sub(mandatory_tokens);
    let summary_cap = config
        .max_summary_tokens
        .min(available_after_mandatory / 2)
        .max(24);

    // Ensure recent_indices fit alongside mandatory messages and (if possible) summary.
    let reserve_for_summary = if older_indices.is_empty() {
        0
    } else {
        summary_cap.min(available_after_mandatory)
    };
    let mut recent_budget = available_after_mandatory.saturating_sub(reserve_for_summary);

    let mut kept_recent: Vec<usize> = Vec::new();
    for &idx in recent_indices.iter().rev() {
        let cost = messages[idx].estimated_tokens();
        if cost <= recent_budget {
            recent_budget = recent_budget.saturating_sub(cost);
            kept_recent.push(idx);
        } else {
            older_indices.push(idx);
        }
    }
    kept_recent.reverse();

    // Re-check for orphaned Tool at front of kept_recent after trimming.
    while let Some(&first_recent) = kept_recent.first() {
        if messages[first_recent].role == Role::Tool {
            let prev_in_recent = first_recent > 0
                && messages[first_recent - 1].role == Role::Assistant
                && kept_recent.contains(&(first_recent - 1));
            if !prev_in_recent {
                older_indices.push(first_recent);
                kept_recent.remove(0);
                continue;
            }
        }
        break;
    }

    older_indices.sort_unstable();
    older_indices.dedup();

    let kept_recent_tokens: u32 = kept_recent
        .iter()
        .map(|&i| messages[i].estimated_tokens())
        .fold(0_u32, u32::saturating_add);
    let actual_summary_budget = available_after_mandatory
        .saturating_sub(kept_recent_tokens)
        .min(config.max_summary_tokens);

    let summary_msg = if !older_indices.is_empty() && actual_summary_budget >= 24 {
        let older_slice: Vec<&ChatMessage> = older_indices.iter().map(|&i| &messages[i]).collect();
        let text = synthesize_summary(&older_slice, actual_summary_budget);
        if text.is_empty() {
            None
        } else {
            let msg = ChatMessage::user(text);
            if msg.estimated_tokens() <= actual_summary_budget {
                Some(msg)
            } else {
                None
            }
        }
    } else {
        None
    };

    let summary_injected = summary_msg.is_some();

    // Rebuild messages in chronological order:
    // [system] [summary (before goal)] [recent before goal] [active goal] [recent after goal]
    let mut out = Vec::with_capacity(
        usize::from(has_system)
            + usize::from(summary_injected)
            + kept_recent.len()
            + usize::from(active_goal.is_some()),
    );

    if has_system {
        out.push(messages[0].clone());
    }
    if let Some(summary) = summary_msg {
        out.push(summary);
    }

    let mut new_goal_idx = 0_usize;
    if let Some(g) = active_goal {
        for &idx in &kept_recent {
            if idx < g {
                out.push(messages[idx].clone());
            }
        }
        new_goal_idx = out.len();
        out.push(messages[g].clone());
        for &idx in &kept_recent {
            if idx > g {
                out.push(messages[idx].clone());
            }
        }
    } else {
        for &idx in &kept_recent {
            out.push(messages[idx].clone());
        }
    }

    let tokens_after = estimate_messages_tokens(&out);
    Ok(CompactionResult {
        messages: out,
        compacted_messages: older_indices.len(),
        tokens_before,
        tokens_after,
        summary_injected,
        goal_idx: new_goal_idx,
    })
}

fn estimate_messages_tokens(messages: &[ChatMessage]) -> u32 {
    messages
        .iter()
        .map(ChatMessage::estimated_tokens)
        .fold(0_u32, u32::saturating_add)
}

fn synthesize_summary(older: &[&ChatMessage], budget_tokens: u32) -> String {
    let mut prior_goals: Vec<String> = Vec::new();
    let mut files_touched: BTreeSet<String> = BTreeSet::new();
    let mut tools_used: BTreeSet<String> = BTreeSet::new();
    let mut key_notes: Vec<String> = Vec::new();

    for msg in older {
        // Carry forward concise facts from any previous compaction summary.
        if msg.content.starts_with("[Compacted context summary") {
            for line in msg.content.lines().skip(1).take(4) {
                let clean = redact_secrets(line.trim());
                if !clean.is_empty() && key_notes.len() < 4 {
                    key_notes.push(truncate_line_chars(&clean, 90));
                }
            }
            continue;
        }

        // Extract files/tools from structured tool calls.
        for call in &msg.tool_calls {
            tools_used.insert(call.name.clone());
            if let Some(path) = call.arguments.get("path").and_then(|v| v.as_str()) {
                files_touched.insert(redact_secrets(path));
            }
        }

        // Extract tool observation headers & paths from `<tool_result ...>` envelopes.
        if msg.role == Role::Tool || msg.content.starts_with("<tool_result ") {
            if let Some(tool_name) = extract_attr(&msg.content, "tool") {
                tools_used.insert(tool_name);
            }
            for line in msg.content.lines().take(12) {
                if let Some(path) = extract_diff_path(line) {
                    files_touched.insert(redact_secrets(&path));
                }
            }
            continue;
        }

        match msg.role {
            Role::User => {
                let first_line = msg
                    .content
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("")
                    .trim();
                if !first_line.is_empty() && prior_goals.len() < 3 {
                    prior_goals.push(truncate_line_chars(&redact_secrets(first_line), 80));
                }
            }
            Role::Assistant => {
                // Skip raw text-structured tool-call-only turns in key_notes, but still extract paths.
                if msg.content.contains("<tool_call>") {
                    extract_json_paths(&msg.content, &mut files_touched);
                    continue;
                }
                let first_line = msg
                    .content
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("")
                    .trim();
                if !first_line.is_empty() && key_notes.len() < 3 {
                    key_notes.push(truncate_line_chars(&redact_secrets(first_line), 96));
                }
            }
            Role::System | Role::Tool => {}
        }
    }

    let mut sections = Vec::new();
    sections.push(format!(
        "[Compacted context summary of {} earlier message(s)]",
        older.len()
    ));

    if !prior_goals.is_empty() {
        sections.push(format!("Earlier requests: {}", prior_goals.join(" | ")));
    }
    if !files_touched.is_empty() {
        let files: Vec<String> = files_touched.into_iter().take(10).collect();
        sections.push(format!("Files referenced/edited: {}", files.join(", ")));
    }
    if !tools_used.is_empty() {
        let tools: Vec<String> = tools_used.into_iter().take(8).collect();
        sections.push(format!("Tools used: {}", tools.join(", ")));
    }
    if !key_notes.is_empty() {
        sections.push(format!("Key notes: {}", key_notes.join(" ; ")));
    }

    let joined = sections.join("\n");
    let max_bytes = (budget_tokens.saturating_sub(8) as usize)
        .saturating_mul(3)
        .max(64);
    let (bounded, _) = truncate_utf8_bytes(&joined, max_bytes);
    if estimate_tokens(&bounded).saturating_add(4) <= budget_tokens {
        bounded
    } else {
        let tighter = (budget_tokens.saturating_sub(10) as usize)
            .saturating_mul(2)
            .max(32);
        truncate_utf8_bytes(&joined, tighter).0
    }
}

fn extract_attr(text: &str, attr: &str) -> Option<String> {
    let needle = format!("{attr}=\"");
    let start = text.find(&needle)? + needle.len();
    let rest = &text[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn extract_diff_path(line: &str) -> Option<String> {
    if let Some(rest) = line.strip_prefix("+++ b/") {
        return Some(rest.trim().to_string());
    }
    if let Some(rest) = line.strip_prefix("+++ ") {
        let clean = rest.trim();
        if clean != "/dev/null" && !clean.is_empty() {
            return Some(clean.to_string());
        }
    }
    None
}

fn extract_json_paths(text: &str, out: &mut BTreeSet<String>) {
    let needle = "\"path\":\"";
    let mut cursor = 0_usize;
    while let Some(rel) = text[cursor..].find(needle) {
        let start = cursor + rel + needle.len();
        if let Some(end) = text[start..].find('"') {
            let val = &text[start..start + end];
            if !val.is_empty() {
                out.insert(redact_secrets(val));
            }
            cursor = start + end + 1;
        } else {
            break;
        }
    }
}
