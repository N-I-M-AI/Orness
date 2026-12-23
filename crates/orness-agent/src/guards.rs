use std::collections::{BTreeMap, HashMap, HashSet};

use orness_core::{ChatMessage, ContextBudget, OrnessError, Result, Role};
use serde_json::Value;

/// Decision returned by [`LoopGuard::check_action`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepeatCheck {
    Allow,
    WarnAndRecover { action: String, count: u32 },
    TripLoop { action: String, count: u32 },
}

/// Detects repeated identical tool calls (key-order insensitive) and 2-step ping-pong cycles.
#[derive(Debug, Clone)]
pub struct LoopGuard {
    max_repeated_actions: u32,
    counts: HashMap<String, u32>,
    warned: HashSet<String>,
    recent: Vec<String>,
}

impl LoopGuard {
    /// Creates a guard permitting up to `max_repeated_actions` occurrences before tripping.
    pub fn new(max_repeated_actions: u32) -> Self {
        Self {
            max_repeated_actions: max_repeated_actions.max(1),
            counts: HashMap::new(),
            warned: HashSet::new(),
            recent: Vec::new(),
        }
    }

    /// Evaluates a proposed tool invocation before execution.
    pub fn check_action(&mut self, tool_name: &str, args: &Value) -> RepeatCheck {
        let sig = canonical_action_signature(tool_name, args);
        let count = self.counts.entry(sig.clone()).or_insert(0);
        *count = count.saturating_add(1);
        let current_count = *count;

        self.recent.push(sig.clone());
        if self.recent.len() > 8 {
            let overflow = self.recent.len() - 8;
            self.recent.drain(..overflow);
        }

        // Detect A -> B -> A -> B ping-pong cycle.
        if self.recent.len() >= 4 {
            let n = self.recent.len();
            if self.recent[n - 4] == self.recent[n - 2]
                && self.recent[n - 3] == self.recent[n - 1]
                && self.recent[n - 4] != self.recent[n - 3]
            {
                return RepeatCheck::TripLoop {
                    action: format!("{tool_name} (ping-pong cycle)"),
                    count: 2,
                };
            }
        }

        if current_count > self.max_repeated_actions {
            return RepeatCheck::TripLoop {
                action: sig,
                count: current_count,
            };
        }

        if current_count >= 2 {
            if self.warned.contains(&sig) {
                return RepeatCheck::TripLoop {
                    action: sig,
                    count: current_count,
                };
            }
            self.warned.insert(sig.clone());
            return RepeatCheck::WarnAndRecover {
                action: sig,
                count: current_count,
            };
        }

        RepeatCheck::Allow
    }
}

/// Computes a deterministic signature for `(tool_name, args)` independent of JSON key order.
pub fn canonical_action_signature(tool_name: &str, args: &Value) -> String {
    format!("{}({})", tool_name.trim(), canonical_json(args))
}

/// Serializes JSON deterministically with recursively sorted object keys.
pub fn canonical_json(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<&String, String> =
                map.iter().map(|(k, v)| (k, canonical_json(v))).collect();
            let entries: Vec<String> = sorted
                .into_iter()
                .map(|(k, v)| {
                    let key_json = serde_json::to_string(k).unwrap_or_else(|_| "\"\"".to_string());
                    format!("{key_json}:{v}")
                })
                .collect();
            format!("{{{}}}", entries.join(","))
        }
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", inner.join(","))
        }
        other => other.to_string(),
    }
}

/// Trims conversation messages to fit within `budget.input_budget()`.
///
/// Preserves the leading system prompt and the first user goal message, keeping the newest suffix
/// of intermediate messages while avoiding orphaned `Role::Tool` messages.
pub fn trim_messages_to_budget(
    messages: &[ChatMessage],
    budget: &ContextBudget,
) -> Result<(Vec<ChatMessage>, usize)> {
    let limit = budget.input_budget();
    if messages.is_empty() {
        return Ok((Vec::new(), 0));
    }

    let system_idx = 0_usize;
    let goal_idx = messages
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, m)| m.role == Role::User)
        .map(|(idx, _)| idx);

    let mut base_tokens = messages[system_idx].estimated_tokens();
    if let Some(g) = goal_idx {
        base_tokens = base_tokens.saturating_add(messages[g].estimated_tokens());
    }

    if base_tokens > limit {
        return Err(OrnessError::ContextWindowExceeded {
            used: base_tokens,
            limit,
        });
    }

    let mut remaining = limit.saturating_sub(base_tokens);
    let mut kept_indices = Vec::new();
    let tail_start = goal_idx.map_or(1, |g| g + 1);

    for idx in (tail_start..messages.len()).rev() {
        let cost = messages[idx].estimated_tokens();
        if cost <= remaining {
            remaining = remaining.saturating_sub(cost);
            kept_indices.push(idx);
        } else {
            break;
        }
    }
    kept_indices.reverse();

    // Avoid starting the retained suffix with an orphaned Role::Tool message whose preceding
    // assistant tool_call was trimmed.
    while let Some(&first_idx) = kept_indices.first() {
        if messages[first_idx].role == Role::Tool {
            let has_prev_assistant = first_idx > 0
                && messages[first_idx - 1].role == Role::Assistant
                && kept_indices.contains(&(first_idx - 1));
            if !has_prev_assistant {
                kept_indices.remove(0);
                continue;
            }
        }
        break;
    }

    let mut out = Vec::with_capacity(kept_indices.len() + 2);
    out.push(messages[system_idx].clone());
    if let Some(g) = goal_idx {
        out.push(messages[g].clone());
    }
    for idx in kept_indices {
        out.push(messages[idx].clone());
    }

    let dropped = messages.len().saturating_sub(out.len());
    Ok((out, dropped))
}
