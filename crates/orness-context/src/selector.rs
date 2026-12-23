use std::collections::BTreeSet;

use orness_core::{estimate_tokens, truncate_line_chars, truncate_utf8_bytes};
use orness_security::{WorkspacePolicy, redact_secrets};
use serde::{Deserialize, Serialize};

use crate::index::{IndexedFile, RepoIndex};
use crate::symbols::CodeSymbol;

/// Tuning parameters for token-aware repository context selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectionConfig {
    pub max_files: usize,
    pub max_symbols_per_file: usize,
    pub include_top_snippet: bool,
    pub max_snippets: usize,
    pub snippet_max_lines: usize,
}

impl Default for SelectionConfig {
    fn default() -> Self {
        Self {
            max_files: 16,
            max_symbols_per_file: 8,
            include_top_snippet: true,
            max_snippets: 2,
            snippet_max_lines: 18,
        }
    }
}

/// Ranked file selected for inclusion in the repository context map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScoredFile {
    pub path: String,
    pub score: u32,
    pub matched_symbols: Vec<String>,
}

/// Token-bounded repository map produced for small-model prompt injection or the `repo_map` tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextSelection {
    pub rendered: String,
    pub estimated_tokens: u32,
    pub budget_tokens: u32,
    pub selected_files: Vec<ScoredFile>,
    pub total_indexed_files: usize,
    pub total_indexed_symbols: usize,
    pub truncated: bool,
}

/// Scores and selects the most relevant files and Tree-sitter symbols for `query`, packing a
/// compact map strictly within `budget_tokens`.
///
/// When `policy` is provided and budget permits, includes a focused, redacted source snippet for
/// the highest-ranked matching symbol.
pub fn select_relevant_context(
    index: &RepoIndex,
    query: &str,
    budget_tokens: u32,
    config: &SelectionConfig,
    policy: Option<&WorkspacePolicy>,
) -> ContextSelection {
    if budget_tokens == 0 || index.files.is_empty() {
        return ContextSelection {
            rendered: String::new(),
            estimated_tokens: 0,
            budget_tokens,
            selected_files: Vec::new(),
            total_indexed_files: index.stats.total_files,
            total_indexed_symbols: index.stats.total_symbols,
            truncated: false,
        };
    }

    let query_tokens = tokenize_query(query);
    let query_lower = query.to_ascii_lowercase();

    let mut ranked: Vec<(&IndexedFile, u32, Vec<&CodeSymbol>)> = index
        .files
        .iter()
        .map(|file| score_file(file, &query_lower, &query_tokens))
        .collect();

    ranked.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| b.2.len().cmp(&a.2.len()))
            .then_with(|| a.0.path.cmp(&b.0.path))
    });

    let header = format!(
        "Repo map ({} files, {} symbols; langs: {}):",
        index.stats.total_files,
        index.stats.total_symbols,
        index.language_summary()
    );

    let mut lines = Vec::new();
    let mut selected_files = Vec::new();
    let mut truncated = false;

    if estimate_tokens(&header) <= budget_tokens {
        lines.push(header);
    }

    let mut snippet_candidates: Vec<(&IndexedFile, &CodeSymbol, u32)> = Vec::new();

    for (file, score, matched_syms) in ranked.into_iter().take(config.max_files) {
        let display_syms: Vec<&CodeSymbol> = if !matched_syms.is_empty() {
            matched_syms
                .iter()
                .copied()
                .take(config.max_symbols_per_file)
                .collect()
        } else {
            file.symbols
                .iter()
                .take(config.max_symbols_per_file)
                .collect()
        };

        if config.include_top_snippet && score >= 20 {
            if let Some(&best_sym) = matched_syms.first().or_else(|| display_syms.first()) {
                snippet_candidates.push((file, best_sym, score));
            }
        }

        let line = format_file_entry(file, &display_syms);
        let candidate = if lines.is_empty() {
            line.clone()
        } else {
            format!("{}\n{line}", lines.join("\n"))
        };
        if estimate_tokens(&candidate) > budget_tokens {
            truncated = true;
            break;
        }

        lines.push(line);
        selected_files.push(ScoredFile {
            path: file.path.clone(),
            score,
            matched_symbols: display_syms.iter().map(|s| s.qualified_name()).collect(),
        });
    }

    if let Some(ws_policy) =
        policy.filter(|_| config.include_top_snippet && config.max_snippets > 0)
    {
        // Prefer non-test implementation files ahead of test files when picking focus snippets.
        snippet_candidates.sort_by(|a, b| {
            is_test_path(&a.0.path)
                .cmp(&is_test_path(&b.0.path))
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| a.0.path.cmp(&b.0.path))
        });

        let mut added_snippets = 0_usize;
        for (file, sym, _) in snippet_candidates {
            if added_snippets >= config.max_snippets {
                break;
            }
            if let Some(snippet_block) =
                build_focused_snippet(ws_policy, file, sym, config.snippet_max_lines)
            {
                let candidate = format!("{}\n\n{snippet_block}", lines.join("\n"));
                if estimate_tokens(&candidate) <= budget_tokens {
                    lines.push(String::new());
                    lines.push(snippet_block);
                    added_snippets += 1;
                }
            }
        }
    }

    let mut rendered = lines.join("\n");
    if estimate_tokens(&rendered) > budget_tokens {
        let max_bytes = (budget_tokens as usize).saturating_mul(3).max(64);
        let (cut, was_cut) = truncate_utf8_bytes(&rendered, max_bytes);
        rendered = cut;
        truncated = truncated || was_cut;
    }

    let estimated_tokens = estimate_tokens(&rendered);
    ContextSelection {
        rendered,
        estimated_tokens,
        budget_tokens,
        selected_files,
        total_indexed_files: index.stats.total_files,
        total_indexed_symbols: index.stats.total_symbols,
        truncated,
    }
}

fn score_file<'a>(
    file: &'a IndexedFile,
    query_lower: &str,
    query_tokens: &[String],
) -> (&'a IndexedFile, u32, Vec<&'a CodeSymbol>) {
    let path_lower = file.path.to_ascii_lowercase();
    let file_name = file
        .path
        .rsplit('/')
        .next()
        .unwrap_or(&file.path)
        .to_ascii_lowercase();
    let stem = file_name
        .split('.')
        .next()
        .unwrap_or(&file_name)
        .to_string();

    let mut score = 0_u32;

    if !query_lower.is_empty() && query_lower.contains(&path_lower) {
        score = score.saturating_add(120);
    } else if !query_lower.is_empty() && file_name.len() >= 4 && query_lower.contains(&file_name) {
        score = score.saturating_add(80);
    }

    let path_parts = split_identifiers(&path_lower);
    for token in query_tokens {
        if stem == *token || file_name == *token {
            score = score.saturating_add(36);
        } else if path_parts.iter().any(|p| p == token) {
            score = score.saturating_add(18);
        } else if path_lower.contains(token.as_str()) {
            score = score.saturating_add(8);
        }
    }

    let mut scored_syms: Vec<(u32, &'a CodeSymbol)> = Vec::new();
    for sym in &file.symbols {
        let name_lower = sym.name.to_ascii_lowercase();
        let sig_lower = sym.signature.to_ascii_lowercase();
        let sym_parts = split_identifiers(&name_lower);
        let mut sym_score = 0_u32;

        for token in query_tokens {
            if name_lower == *token {
                sym_score = sym_score.saturating_add(45);
            } else if sym_parts.iter().any(|p| p == token) {
                sym_score = sym_score.saturating_add(24);
            } else if name_lower.contains(token.as_str()) {
                sym_score = sym_score.saturating_add(14);
            } else if sig_lower.contains(token.as_str()) {
                sym_score = sym_score.saturating_add(6);
            }
        }

        if sym_score > 0 {
            score = score.saturating_add(sym_score.min(60));
            scored_syms.push((sym_score, sym));
        }
    }

    scored_syms.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.line.cmp(&b.1.line)));
    let matched_syms: Vec<&'a CodeSymbol> = scored_syms.into_iter().map(|(_, s)| s).collect();

    // Gentle structural prior for entry points and symbol-rich files when queries are broad.
    if is_entrypoint(&file_name) {
        score = score.saturating_add(4);
    }
    if !file.symbols.is_empty() {
        score = score.saturating_add(2);
    }

    (file, score, matched_syms)
}

fn format_file_entry(file: &IndexedFile, symbols: &[&CodeSymbol]) -> String {
    let lang_tag = file
        .language
        .map(|l| format!(" [{}]", l.short_name()))
        .unwrap_or_default();
    if symbols.is_empty() {
        return format!("- {}{lang_tag} ({} lines)", file.path, file.line_count);
    }

    let sym_list = symbols
        .iter()
        .map(|sym| format!("{} {}@L{}", sym.kind, sym.qualified_name(), sym.line))
        .collect::<Vec<_>>()
        .join(", ");
    format!("- {}{lang_tag}: {sym_list}", file.path)
}

fn build_focused_snippet(
    policy: &WorkspacePolicy,
    file: &IndexedFile,
    sym: &CodeSymbol,
    max_lines: usize,
) -> Option<String> {
    let resolved = policy.resolve_existing_path(&file.path).ok()?;
    let raw = std::fs::read_to_string(&resolved.absolute).ok()?;
    let all_lines: Vec<&str> = raw.lines().collect();
    if all_lines.is_empty() {
        return None;
    }

    let start_idx = sym.line.saturating_sub(1).min(all_lines.len());
    let end_idx = sym
        .end_line
        .min(start_idx.saturating_add(max_lines))
        .min(all_lines.len());
    if start_idx >= end_idx {
        return None;
    }

    let mut out = String::new();
    out.push_str(&format!(
        "Focus snippet {}:L{}-L{} ({}):\n",
        file.path,
        start_idx + 1,
        end_idx,
        sym.qualified_name()
    ));
    for (offset, line) in all_lines[start_idx..end_idx].iter().enumerate() {
        let line_no = start_idx + offset + 1;
        let safe_line = redact_secrets(&truncate_line_chars(line, 100));
        out.push_str(&format!("{line_no:>4} | {safe_line}\n"));
    }
    Some(out.trim_end().to_string())
}

fn tokenize_query(query: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for part in split_identifiers(query) {
        if part.len() < 2 || is_stop_word(&part) {
            continue;
        }
        if seen.insert(part.clone()) {
            out.push(part);
        }
    }
    out
}

fn split_identifiers(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut prev_lower = false;

    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            if ch.is_ascii_uppercase() && prev_lower && !current.is_empty() {
                tokens.push(current.to_ascii_lowercase());
                current.clear();
            }
            prev_lower = ch.is_ascii_lowercase();
            current.push(ch);
        } else {
            if !current.is_empty() {
                tokens.push(current.to_ascii_lowercase());
                current.clear();
            }
            prev_lower = false;
        }
    }
    if !current.is_empty() {
        tokens.push(current.to_ascii_lowercase());
    }
    tokens
}

fn is_stop_word(word: &str) -> bool {
    matches!(
        word,
        "the"
            | "and"
            | "for"
            | "with"
            | "this"
            | "that"
            | "from"
            | "into"
            | "about"
            | "what"
            | "where"
            | "when"
            | "how"
            | "why"
            | "does"
            | "file"
            | "code"
            | "repo"
            | "workspace"
            | "please"
            | "show"
            | "find"
            | "check"
            | "update"
            | "change"
            | "make"
    )
}

fn is_test_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let file_name = lower.rsplit('/').next().unwrap_or(&lower);
    file_name.starts_with("test_")
        || file_name == "test.js"
        || file_name == "test.ts"
        || file_name.contains(".test.")
        || file_name.contains(".spec.")
        || file_name.ends_with("_test.rs")
        || file_name.ends_with("test.java")
        || lower.starts_with("tests/")
}

fn is_entrypoint(file_name: &str) -> bool {
    matches!(
        file_name,
        "lib.rs"
            | "main.rs"
            | "mod.rs"
            | "cargo.toml"
            | "index.ts"
            | "index.tsx"
            | "index.js"
            | "app.py"
            | "__init__.py"
            | "main.py"
            | "main.java"
            | "package.json"
            | "pyproject.toml"
    )
}
