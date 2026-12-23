use std::collections::BTreeMap;
use std::path::Path;

use ignore::WalkBuilder;
use orness_core::Result;
use orness_security::{WorkspacePolicy, display_relative};
use serde::{Deserialize, Serialize};
use tracing::debug;

use crate::symbols::{CodeSymbol, SupportedLanguage, extract_symbols};

/// Bounds controlling repository indexing so small-model workspaces stay fast and memory-safe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexConfig {
    pub max_files: usize,
    pub max_file_bytes: usize,
    pub max_symbols_per_file: usize,
}

impl Default for IndexConfig {
    fn default() -> Self {
        Self {
            max_files: 512,
            max_file_bytes: 256 * 1024,
            max_symbols_per_file: 64,
        }
    }
}

/// Indexed metadata and extracted symbols for a single workspace file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexedFile {
    /// Workspace-relative forward-slash path (e.g. `crates/orness-core/src/lib.rs`).
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<SupportedLanguage>,
    pub size_bytes: u64,
    pub line_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbols: Vec<CodeSymbol>,
}

/// Summary statistics for a built [`RepoIndex`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RepoIndexStats {
    pub total_files: usize,
    pub parsed_files: usize,
    pub total_symbols: usize,
    pub skipped_sensitive_or_unsafe: usize,
    pub skipped_oversized_or_binary: usize,
    pub truncated_file_limit: bool,
    pub languages: BTreeMap<String, usize>,
}

/// Deterministic repository symbol index bounded by [`WorkspacePolicy`] and `.gitignore`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoIndex {
    pub files: Vec<IndexedFile>,
    pub stats: RepoIndexStats,
}

impl RepoIndex {
    /// Walks the workspace using `ignore::WalkBuilder` (`.gitignore`-aware) and `WorkspacePolicy`
    /// (excluding traversal, symlink escapes, and sensitive files) and extracts Tree-sitter symbols.
    pub fn build(policy: &WorkspacePolicy, config: &IndexConfig) -> Result<Self> {
        let mut builder = WalkBuilder::new(policy.root());
        builder
            .standard_filters(true)
            .hidden(true)
            .git_ignore(true)
            .git_global(true)
            .git_exclude(true)
            .follow_links(false)
            .sort_by_file_path(|a, b| a.cmp(b));

        let mut files = Vec::new();
        let mut stats = RepoIndexStats::default();

        for entry_res in builder.build() {
            let Ok(entry) = entry_res else {
                continue;
            };
            let path = entry.path();
            if path == policy.root() {
                continue;
            }
            let Some(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                continue;
            }

            let Some(rel_path) = policy.is_safe_walk_entry(path) else {
                stats.skipped_sensitive_or_unsafe =
                    stats.skipped_sensitive_or_unsafe.saturating_add(1);
                continue;
            };

            if files.len() >= config.max_files {
                stats.truncated_file_limit = true;
                break;
            }

            let rel_display = display_relative(&rel_path);
            let metadata = match std::fs::metadata(path) {
                Ok(m) => m,
                Err(_) => continue,
            };
            if !metadata.is_file() {
                continue;
            }
            let size_bytes = metadata.len();
            let language = SupportedLanguage::from_path(path);

            let (line_count, symbols) = if let Some(lang) = language {
                if size_bytes as usize > config.max_file_bytes {
                    stats.skipped_oversized_or_binary =
                        stats.skipped_oversized_or_binary.saturating_add(1);
                    (0, Vec::new())
                } else {
                    match read_utf8_source(path, config.max_file_bytes) {
                        Some(source) => {
                            let lines = source.lines().count();
                            let extracted =
                                match extract_symbols(lang, &source, config.max_symbols_per_file) {
                                    Ok(syms) => syms,
                                    Err(err) => {
                                        debug!(
                                            path = %rel_display,
                                            error = %err,
                                            "tree-sitter extraction failed; indexing path only"
                                        );
                                        Vec::new()
                                    }
                                };
                            stats.parsed_files = stats.parsed_files.saturating_add(1);
                            stats.total_symbols =
                                stats.total_symbols.saturating_add(extracted.len());
                            *stats
                                .languages
                                .entry(lang.short_name().to_string())
                                .or_insert(0) += 1;
                            (lines, extracted)
                        }
                        None => {
                            stats.skipped_oversized_or_binary =
                                stats.skipped_oversized_or_binary.saturating_add(1);
                            (0, Vec::new())
                        }
                    }
                }
            } else if is_notable_project_file(&rel_path)
                && size_bytes as usize <= config.max_file_bytes
            {
                let lines = read_utf8_source(path, config.max_file_bytes)
                    .map(|s| s.lines().count())
                    .unwrap_or(0);
                (lines, Vec::new())
            } else {
                (0, Vec::new())
            };

            files.push(IndexedFile {
                path: rel_display,
                language,
                size_bytes,
                line_count,
                symbols,
            });
        }

        files.sort_by(|a, b| a.path.cmp(&b.path));
        stats.total_files = files.len();

        Ok(Self { files, stats })
    }

    /// Looks up an indexed file by workspace-relative path.
    pub fn get(&self, rel_path: &str) -> Option<&IndexedFile> {
        self.files.iter().find(|f| f.path == rel_path)
    }

    /// Returns a compact human-readable language breakdown string (e.g. `rust=12, ts=4`).
    pub fn language_summary(&self) -> String {
        if self.stats.languages.is_empty() {
            return "none".to_string();
        }
        self.stats
            .languages
            .iter()
            .map(|(lang, count)| format!("{lang}={count}"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn read_utf8_source(path: &Path, max_bytes: usize) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() > max_bytes || bytes.contains(&0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn is_notable_project_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    matches!(
        name,
        "Cargo.toml"
            | "package.json"
            | "pyproject.toml"
            | "pom.xml"
            | "build.gradle"
            | "README.md"
            | "ORNESS.md"
            | "Makefile"
    )
}
