use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use orness_core::{
    ChatMessage, ChatRequest, ContextBudget, GenerationParams, InferenceProvider, ModelProfile,
    OrnessError, Result, collect_stream, estimate_tokens, truncate_utf8_bytes,
};
use orness_security::{WorkspacePolicy, redact_secrets};
use tokio_util::sync::CancellationToken;

use crate::task::{EvalCategory, EvalTask};

/// Outcome of a single-shot raw model invocation (no ORNESS tools, context selection, or repair).
#[derive(Debug, Clone)]
pub struct RawRunOutput {
    pub response_text: String,
    pub files_written: Vec<String>,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub wall_clock_ms: u64,
}

/// Inputs for a single-shot raw model evaluation run.
#[derive(Debug)]
pub struct RawRunRequest<'a> {
    pub profile: &'a ModelProfile,
    pub backend_model: &'a str,
    pub budget: &'a ContextBudget,
    pub generation_overrides: &'a GenerationParams,
    pub task: &'a EvalTask,
    pub workspace_root: &'a Path,
    pub timeout_secs: u64,
}

/// Executes a single-shot raw model prompt under the exact same [`ContextBudget`] as ORNESS,
/// without workspace tools, Tree-sitter context selection, compaction, or test-driven repair.
pub async fn run_raw_single_shot(
    provider: &dyn InferenceProvider,
    req: &RawRunRequest<'_>,
    cancel: CancellationToken,
) -> Result<RawRunOutput> {
    let profile = req.profile;
    let backend_model = req.backend_model;
    let budget = req.budget;
    let generation_overrides = req.generation_overrides;
    let task = req.task;
    let workspace_root = req.workspace_root;
    let timeout_secs = req.timeout_secs;
    let started = Instant::now();
    let policy = WorkspacePolicy::new(workspace_root)?;

    let system_prompt = build_raw_system_prompt(task);
    let user_prompt = build_raw_user_prompt(task, workspace_root, budget, &system_prompt)?;

    let mut params = profile.default_params.merge_overrides(generation_overrides);
    params.num_ctx = Some(budget.context_window);
    if params.max_tokens.is_none() {
        params.max_tokens = Some(budget.response_reserve_tokens);
    }

    let messages = vec![
        ChatMessage::system(&system_prompt),
        ChatMessage::user(&user_prompt),
    ];
    let est_prompt_tokens: u32 = messages
        .iter()
        .map(ChatMessage::estimated_tokens)
        .fold(0_u32, u32::saturating_add);

    let request = ChatRequest {
        model: backend_model.to_string(),
        messages,
        tools: Vec::new(),
        params,
        stream: true,
        think: if profile.supports_thinking {
            Some(true)
        } else {
            None
        },
        format: None,
    };

    let timeout_dur = Duration::from_secs(timeout_secs.max(1));
    let stream_fut = async {
        let stream = provider.chat_stream(request, cancel.child_token()).await?;
        collect_stream(stream).await
    };

    let response = tokio::select! {
        _ = cancel.cancelled() => return Err(OrnessError::Cancelled),
        timed = tokio::time::timeout(timeout_dur, stream_fut) => {
            match timed {
                Ok(res) => res?,
                Err(_) => {
                    return Err(OrnessError::Timeout {
                        secs: timeout_secs.max(1),
                        context: format!("raw evaluation run for task '{}'", task.id),
                    });
                }
            }
        }
    };

    let prompt_tokens = u64::from(
        response
            .meta
            .usage
            .prompt_tokens
            .unwrap_or(est_prompt_tokens),
    );
    let completion_tokens = u64::from(
        response
            .meta
            .usage
            .completion_tokens
            .unwrap_or_else(|| estimate_tokens(&response.message.content)),
    );

    let response_text = redact_secrets(&response.message.content);
    let mut files_written = Vec::new();

    if task.category != EvalCategory::PlanReview {
        let extracted = extract_raw_file_updates(&response.message.content, task);
        for (rel_path, content) in extracted {
            if let Ok(resolved) = policy.resolve_writable_path(&rel_path) {
                if let Some(parent) = resolved.absolute.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if std::fs::write(&resolved.absolute, content).is_ok() {
                    files_written.push(resolved.relative_display());
                }
            }
        }
    }

    Ok(RawRunOutput {
        response_text,
        files_written,
        prompt_tokens,
        completion_tokens,
        wall_clock_ms: started.elapsed().as_millis() as u64,
    })
}

fn build_raw_system_prompt(task: &EvalTask) -> String {
    match task.category {
        EvalCategory::PlanReview => {
            "You are a concise software engineer. Answer directly in markdown based only on the provided workspace files.".to_string()
        }
        _ => concat!(
            "You are a concise software engineer. You do not have interactive tools. ",
            "Return every modified file using exact markers:\n",
            "<<<FILE:relative/path>>>\n",
            "<complete updated file contents>\n",
            "<<<END_FILE>>>\n",
            "Output complete file contents for each changed file so it can be written directly."
        )
        .to_string(),
    }
}

/// Packs the task prompt plus a naive alphabetical dump of workspace files bounded strictly to
/// the same `ContextBudget` (`repo_tokens` + `user_tokens`), without Tree-sitter relevance scoring.
fn build_raw_user_prompt(
    task: &EvalTask,
    workspace_root: &Path,
    budget: &ContextBudget,
    system_prompt: &str,
) -> Result<String> {
    let sys_tokens = ChatMessage::system(system_prompt).estimated_tokens();
    let max_user_tokens = budget
        .input_budget()
        .saturating_sub(sys_tokens)
        .saturating_sub(32);

    let mut out = String::new();
    out.push_str(&task.prompt);
    out.push_str("\n\nWorkspace files (truncated to fit context budget):\n");

    let mut files: Vec<&str> = task.files.iter().map(|f| f.path.as_str()).collect();
    files.sort_unstable();

    // Naive alphabetical dump bounded by `repo_tokens` (simulating raw context stuffing without
    // Tree-sitter symbol selection or interactive read_file/search_code tools).
    let file_dump_budget_tokens = budget
        .repo_tokens
        .min(max_user_tokens.saturating_sub(estimate_tokens(&out)));
    let max_dump_bytes = (file_dump_budget_tokens as usize)
        .saturating_mul(3)
        .max(256);
    let mut dump = String::new();

    for rel_path in files {
        let full = workspace_root.join(rel_path);
        let Ok(content) = std::fs::read_to_string(&full) else {
            continue;
        };
        let block = format!("\n--- {rel_path} ---\n{content}\n");
        if dump.len().saturating_add(block.len()) > max_dump_bytes {
            let remaining = max_dump_bytes.saturating_sub(dump.len());
            if remaining > 64 {
                let (cut, _) = truncate_utf8_bytes(&block, remaining);
                dump.push_str(&cut);
            }
            break;
        }
        dump.push_str(&block);
    }

    out.push_str(&dump);

    // Final hard safety cap against budget.input_budget().
    if ChatMessage::user(&out).estimated_tokens() > max_user_tokens {
        let cap_bytes = (max_user_tokens as usize).saturating_mul(3).max(256);
        let (cut, _) = truncate_utf8_bytes(&out, cap_bytes);
        out = cut;
    }

    Ok(out)
}

/// Extracts file updates from a raw model's single-shot text output.
///
/// Supports:
/// 1. Explicit `<<<FILE:path>>> ... <<<END_FILE>>>` blocks (primary requested format).
/// 2. Markdown code fences tagged with a known workspace path (e.g., ```` ```src/lib.rs ````) or
///    preceded by a line mentioning a single known workspace file path.
/// 3. As a fallback for single-source-file tasks, a single fenced code block if only one non-test
///    file exists in the task.
pub fn extract_raw_file_updates(text: &str, task: &EvalTask) -> BTreeMap<String, String> {
    let mut updates = BTreeMap::new();

    // Strategy 1: <<<FILE:path>>> ... <<<END_FILE>>>
    let mut rest = text;
    while let Some(start) = rest.find("<<<FILE:") {
        let after_marker = &rest[start + "<<<FILE:".len()..];
        let Some(header_end) = after_marker.find(">>>") else {
            break;
        };
        let path = after_marker[..header_end].trim().trim_matches('`');
        let body_start = &after_marker[header_end + ">>>".len()..];
        let body_trimmed_leading = body_start
            .strip_prefix("\r\n")
            .or_else(|| body_start.strip_prefix('\n'))
            .unwrap_or(body_start);

        if let Some(end_idx) = body_trimmed_leading.find("<<<END_FILE>>>") {
            let body = &body_trimmed_leading[..end_idx];
            if !path.is_empty() {
                updates.insert(path.to_string(), body.to_string());
            }
            rest = &body_trimmed_leading[end_idx + "<<<END_FILE>>>".len()..];
        } else {
            // Tolerate missing closing marker if it's the final file block.
            if !path.is_empty() {
                updates.insert(
                    path.to_string(),
                    body_trimmed_leading.trim_end().to_string(),
                );
            }
            break;
        }
    }

    if !updates.is_empty() {
        return updates;
    }

    // Strategy 2: Markdown fenced blocks preceded by or tagged with a known task file path.
    let known_paths: Vec<&str> = task.files.iter().map(|f| f.path.as_str()).collect();
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0_usize;
    let mut unnamed_blocks: Vec<String> = Vec::new();

    while i < lines.len() {
        let trimmed = lines[i].trim();
        if let Some(fence_info) = trimmed.strip_prefix("```") {
            let info = fence_info.trim();
            let mut target_path = find_matching_path(info, &known_paths);
            if target_path.is_none() && i > 0 {
                // Check previous 2 non-empty lines for a path header like `**pricing.py**` or `File: pricing.py`.
                for back in 1..=2 {
                    if i >= back {
                        let prev = lines[i - back].trim();
                        if let Some(found) = find_matching_path(prev, &known_paths) {
                            target_path = Some(found);
                            break;
                        }
                    }
                }
            }

            let mut body_lines = Vec::new();
            i += 1;
            while i < lines.len() && !lines[i].trim().starts_with("```") {
                body_lines.push(lines[i]);
                i += 1;
            }
            let block_body = format!("{}\n", body_lines.join("\n"));
            if let Some(path) = target_path {
                updates.insert(path.to_string(), block_body);
            } else if !body_lines.is_empty() {
                unnamed_blocks.push(block_body);
            }
        }
        i += 1;
    }

    // Strategy 3: If no explicit path matched and there is exactly one code block + one primary
    // editable file in the task, apply it to that file so raw models are evaluated fairly.
    let editable: Vec<&str> = task
        .files
        .iter()
        .filter(|f| !f.is_test)
        .map(|f| f.path.as_str())
        .collect();
    if updates.is_empty()
        && unnamed_blocks.len() == 1
        && editable.len() == 1
        && let Some(only_block) = unnamed_blocks.into_iter().next()
    {
        updates.insert(editable[0].to_string(), only_block);
    }

    // Strategy 4: Fair fallback for single-editable-file tasks where a raw code model emits
    // complete bare source code directly without markdown fences or file markers.
    if updates.is_empty() && editable.len() == 1 {
        let trimmed = text.trim();
        if looks_like_bare_source_file(trimmed) {
            updates.insert(editable[0].to_string(), format!("{trimmed}\n"));
        }
    }

    updates
}

fn looks_like_bare_source_file(text: &str) -> bool {
    if text.is_empty() || text.contains("```") || text.starts_with('#') {
        return false;
    }
    let first_line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("//") && !l.starts_with("/*"))
        .unwrap_or("");
    let code_starters = [
        "def ",
        "class ",
        "import ",
        "from ",
        "function ",
        "export ",
        "interface ",
        "const ",
        "let ",
        "pub ",
        "fn ",
        "use ",
        "struct ",
        "public ",
        "package ",
    ];
    code_starters
        .iter()
        .any(|prefix| first_line.starts_with(prefix))
}

fn find_matching_path<'a>(line: &str, known_paths: &[&'a str]) -> Option<&'a str> {
    let mut best: Option<&'a str> = None;
    for &path in known_paths {
        if line.contains(path) && best.is_none_or(|b| path.len() > b.len()) {
            best = Some(path);
        }
    }
    best
}
