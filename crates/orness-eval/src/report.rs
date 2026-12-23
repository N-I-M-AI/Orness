use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use orness_core::{OrnessError, Result};
use orness_security::redact_secrets;
use serde::{Deserialize, Serialize};

use crate::language::{EvalLanguage, ToolchainMatrix};
use crate::task::EvalCategory;

/// Evaluation execution mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EvalMode {
    /// Direct single-shot model prompt without ORNESS tools, Tree-sitter context, or repair loop.
    Raw,
    /// ORNESS-wrapped bounded agent loop with tools, Tree-sitter context, compaction, and repair.
    Orness,
    /// Run both Raw and ORNESS-wrapped modes on every task and compute side-by-side deltas.
    #[default]
    Compare,
}

impl EvalMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Orness => "orness",
            Self::Compare => "compare",
        }
    }
}

impl fmt::Display for EvalMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for EvalMode {
    type Err = OrnessError;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "raw" => Ok(Self::Raw),
            "orness" | "wrapped" => Ok(Self::Orness),
            "compare" | "both" => Ok(Self::Compare),
            other => Err(OrnessError::InvalidArgument(format!(
                "unknown eval mode '{other}' (expected raw, orness, or compare)"
            ))),
        }
    }
}

/// Mode label for a single executed run inside a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunVariant {
    Raw,
    Orness,
}

impl fmt::Display for RunVariant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Raw => f.write_str("raw"),
            Self::Orness => f.write_str("orness"),
        }
    }
}

/// Terminal outcome status of evaluating a single task in a single variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskOutcomeStatus {
    Passed,
    Failed,
    Error,
    SkippedToolchainUnavailable,
}

impl fmt::Display for TaskOutcomeStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Passed => f.write_str("passed"),
            Self::Failed => f.write_str("failed"),
            Self::Error => f.write_str("error"),
            Self::SkippedToolchainUnavailable => f.write_str("skipped_toolchain_unavailable"),
        }
    }
}

/// Detailed telemetry for one `(task, variant)` evaluation run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskRunReport {
    pub task_id: String,
    pub language: EvalLanguage,
    pub category: EvalCategory,
    pub variant: RunVariant,
    pub status: TaskOutcomeStatus,
    pub iterations: u32,
    pub tool_calls_total: usize,
    pub tool_calls_succeeded: usize,
    pub tool_calls_failed: usize,
    pub malformed_tool_calls: u32,
    pub recoveries_triggered: u32,
    pub context_compactions: u32,
    pub context_trims: u32,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub wall_clock_ms: u64,
    pub verification_summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
}

/// Aggregated metrics across all tasks for a single variant (`raw` or `orness`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VariantSummary {
    pub variant: RunVariant,
    pub total_tasks: usize,
    pub evaluated_tasks: usize,
    pub passed: usize,
    pub failed: usize,
    pub errors: usize,
    pub skipped: usize,
    pub pass_rate_pct: f64,
    pub avg_iterations: f64,
    pub total_tool_calls: usize,
    pub tool_call_success_rate_pct: Option<f64>,
    pub total_malformed_tool_calls: u32,
    pub total_recoveries: u32,
    pub total_compactions: u32,
    pub total_prompt_tokens: u64,
    pub total_completion_tokens: u64,
    pub total_tokens: u64,
    pub avg_tokens_per_task: f64,
    pub total_wall_clock_ms: u64,
    pub avg_wall_clock_ms: f64,
}

/// Per-language breakdown of Raw vs ORNESS results.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LanguageComparison {
    pub language: EvalLanguage,
    pub toolchain_available: bool,
    pub raw_passed: usize,
    pub raw_evaluated: usize,
    pub orness_passed: usize,
    pub orness_evaluated: usize,
    pub skipped: usize,
}

/// Reproducible run metadata recorded in every benchmark report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalMetadata {
    pub suite_version: String,
    pub mode: EvalMode,
    pub provider_id: String,
    pub provider_endpoint: String,
    pub is_simulated: bool,
    pub profile_id: String,
    pub backend_model: String,
    pub context_window: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    pub task_timeout_secs: u64,
    pub max_iterations: u32,
    pub max_repair_attempts: u32,
}

/// Complete, secret-redacted Phase 7 evaluation report (serializable to JSON & Markdown).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalReport {
    pub metadata: EvalMetadata,
    pub toolchains: ToolchainMatrix,
    pub runs: Vec<TaskRunReport>,
    pub summaries: BTreeMap<RunVariant, VariantSummary>,
    pub by_language: Vec<LanguageComparison>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass_rate_delta_pct: Option<f64>,
}

impl EvalReport {
    /// Aggregates raw `TaskRunReport` rows into summaries and per-language comparisons.
    pub fn build(
        metadata: EvalMetadata,
        toolchains: ToolchainMatrix,
        runs: Vec<TaskRunReport>,
    ) -> Self {
        let mut summaries = BTreeMap::new();
        for variant in [RunVariant::Raw, RunVariant::Orness] {
            let matching: Vec<&TaskRunReport> =
                runs.iter().filter(|r| r.variant == variant).collect();
            if !matching.is_empty() {
                summaries.insert(variant, summarize_variant(variant, &matching));
            }
        }

        let mut by_language = Vec::new();
        for lang in EvalLanguage::all() {
            let lang_runs: Vec<&TaskRunReport> =
                runs.iter().filter(|r| r.language == lang).collect();
            if lang_runs.is_empty() {
                continue;
            }
            let raw_eval = lang_runs
                .iter()
                .filter(|r| {
                    r.variant == RunVariant::Raw
                        && r.status != TaskOutcomeStatus::SkippedToolchainUnavailable
                })
                .count();
            let raw_pass = lang_runs
                .iter()
                .filter(|r| r.variant == RunVariant::Raw && r.status == TaskOutcomeStatus::Passed)
                .count();
            let orness_eval = lang_runs
                .iter()
                .filter(|r| {
                    r.variant == RunVariant::Orness
                        && r.status != TaskOutcomeStatus::SkippedToolchainUnavailable
                })
                .count();
            let orness_pass = lang_runs
                .iter()
                .filter(|r| {
                    r.variant == RunVariant::Orness && r.status == TaskOutcomeStatus::Passed
                })
                .count();
            let skipped = lang_runs
                .iter()
                .filter(|r| r.status == TaskOutcomeStatus::SkippedToolchainUnavailable)
                .count();
            by_language.push(LanguageComparison {
                language: lang,
                toolchain_available: toolchains.is_available(lang),
                raw_passed: raw_pass,
                raw_evaluated: raw_eval,
                orness_passed: orness_pass,
                orness_evaluated: orness_eval,
                skipped,
            });
        }

        let pass_rate_delta_pct = match (
            summaries.get(&RunVariant::Raw),
            summaries.get(&RunVariant::Orness),
        ) {
            (Some(raw), Some(orness)) => Some(orness.pass_rate_pct - raw.pass_rate_pct),
            _ => None,
        };

        Self {
            metadata,
            toolchains,
            runs,
            summaries,
            by_language,
            pass_rate_delta_pct,
        }
    }

    /// Serializes this report as secret-redacted pretty JSON.
    pub fn to_json_pretty(&self) -> Result<String> {
        let raw = serde_json::to_string_pretty(self)
            .map_err(|e| OrnessError::Config(format!("failed to serialize eval report: {e}")))?;
        Ok(redact_secrets(&raw))
    }

    /// Renders a clean, secret-redacted Markdown report with comparison tables.
    pub fn render_markdown(&self) -> String {
        let mut md = String::new();
        let kind_label = if self.metadata.is_simulated {
            "SIMULATED (Mock Provider — NOT a real local NIM measurement)"
        } else {
            "LIVE LOCAL INFERENCE"
        };

        md.push_str("# ORNESS Evaluation Report\n\n");
        md.push_str(&format!("- **Run Type:** {kind_label}\n"));
        md.push_str(&format!(
            "- **Provider:** `{}` (`{}`)\n",
            self.metadata.provider_id,
            redact_secrets(&self.metadata.provider_endpoint)
        ));
        md.push_str(&format!(
            "- **Model / Profile:** `{}` (`{}`)\n",
            self.metadata.backend_model, self.metadata.profile_id
        ));
        md.push_str(&format!(
            "- **Mode:** `{}` | **Context Budget:** `{} tokens` | **Temp:** `{}` | **Seed:** `{}`\n",
            self.metadata.mode,
            self.metadata.context_window,
            self.metadata
                .temperature
                .map(|t| format!("{t:.2}"))
                .unwrap_or_else(|| "profile-default".to_string()),
            self.metadata
                .seed
                .map(|s| s.to_string())
                .unwrap_or_else(|| "unset".to_string())
        ));
        md.push_str(&format!(
            "- **Bounds:** `max_iterations={}`, `max_repair_attempts={}`, `task_timeout={}s`\n\n",
            self.metadata.max_iterations,
            self.metadata.max_repair_attempts,
            self.metadata.task_timeout_secs
        ));

        md.push_str("## Local Toolchains\n\n");
        md.push_str("| Language | Available | Runner / Binary | Version / Notes |\n");
        md.push_str("| --- | --- | --- | --- |\n");
        for lang in EvalLanguage::all() {
            if let Some(st) = self.toolchains.languages.get(&lang) {
                let avail = if st.available { "Yes" } else { "No (skipped)" };
                let bin = st.binary.as_deref().unwrap_or("-");
                let detail = st.version.as_deref().or(st.note.as_deref()).unwrap_or("-");
                md.push_str(&format!(
                    "| {} | {} | `{}` | {} |\n",
                    lang.display_name(),
                    avail,
                    bin,
                    redact_secrets(detail)
                ));
            }
        }
        md.push('\n');

        md.push_str("## Summary Comparison\n\n");
        md.push_str("| Variant | Passed / Eval (Skip) | Pass Rate | Avg Iter | Tool Calls (OK%) | Malformed / Recoveries | Total Tokens (Avg) | Avg Latency |\n");
        md.push_str("| --- | --- | --- | --- | --- | --- | --- | --- |\n");
        for summary in self.summaries.values() {
            let tool_str = match summary.tool_call_success_rate_pct {
                Some(pct) => format!("{} ({pct:.1}%)", summary.total_tool_calls),
                None => format!("{} (-)", summary.total_tool_calls),
            };
            md.push_str(&format!(
                "| `{}` | {}/{} ({}) | {:.1}% | {:.2} | {} | {} / {} | {} ({:.0}) | {:.0} ms |\n",
                summary.variant,
                summary.passed,
                summary.evaluated_tasks,
                summary.skipped,
                summary.pass_rate_pct,
                summary.avg_iterations,
                tool_str,
                summary.total_malformed_tool_calls,
                summary.total_recoveries,
                summary.total_tokens,
                summary.avg_tokens_per_task,
                summary.avg_wall_clock_ms
            ));
        }
        if let Some(delta) = self.pass_rate_delta_pct {
            let sign = if delta >= 0.0 { "+" } else { "" };
            md.push_str(&format!(
                "\n**ORNESS vs Raw Pass-Rate Delta:** `{sign}{delta:.1} percentage points`\n"
            ));
        }
        md.push('\n');

        if !self.by_language.is_empty() {
            md.push_str("## Breakdown by Language\n\n");
            md.push_str("| Language | Toolchain | Raw | ORNESS | Skipped Runs |\n");
            md.push_str("| --- | --- | --- | --- | --- |\n");
            for lc in &self.by_language {
                let raw_cell = if lc.raw_evaluated > 0 {
                    format!("{}/{}", lc.raw_passed, lc.raw_evaluated)
                } else {
                    "-".to_string()
                };
                let orness_cell = if lc.orness_evaluated > 0 {
                    format!("{}/{}", lc.orness_passed, lc.orness_evaluated)
                } else {
                    "-".to_string()
                };
                md.push_str(&format!(
                    "| {} | {} | {} | {} | {} |\n",
                    lc.language.display_name(),
                    if lc.toolchain_available {
                        "ready"
                    } else {
                        "unavailable"
                    },
                    raw_cell,
                    orness_cell,
                    lc.skipped
                ));
            }
            md.push('\n');
        }

        md.push_str("## Per-Task Results\n\n");
        md.push_str("| Task | Lang | Category | Variant | Status | Iter | Tools (OK/Tot) | Tokens | Time (ms) | Verification |\n");
        md.push_str("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |\n");
        for r in &self.runs {
            let note = r
                .error_message
                .as_deref()
                .unwrap_or(&r.verification_summary)
                .replace('|', "/")
                .replace('\n', " ");
            let safe_note = redact_secrets(&note);
            let clipped = if safe_note.chars().count() > 80 {
                let prefix: String = safe_note.chars().take(77).collect();
                format!("{prefix}...")
            } else {
                safe_note
            };
            md.push_str(&format!(
                "| `{}` | {} | `{}` | `{}` | `{}` | {} | {}/{} | {} | {} | {} |\n",
                r.task_id,
                r.language,
                r.category,
                r.variant,
                r.status,
                r.iterations,
                r.tool_calls_succeeded,
                r.tool_calls_total,
                r.total_tokens,
                r.wall_clock_ms,
                clipped
            ));
        }

        redact_secrets(&md)
    }

    /// Writes a report artifact to `path` (`.json` writes pretty JSON; `.md` writes Markdown;
    /// any other extension writes JSON and also writes a sibling `.md` summary).
    pub fn write_artifact(&self, path: &Path) -> Result<Vec<std::path::PathBuf>> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|source| OrnessError::Io {
                    path: parent.to_path_buf(),
                    source,
                })?;
            }
        }

        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        let mut written = Vec::new();

        match ext.as_deref() {
            Some("md") => {
                std::fs::write(path, self.render_markdown()).map_err(|source| OrnessError::Io {
                    path: path.to_path_buf(),
                    source,
                })?;
                written.push(path.to_path_buf());
            }
            Some("json") => {
                std::fs::write(path, self.to_json_pretty()?).map_err(|source| OrnessError::Io {
                    path: path.to_path_buf(),
                    source,
                })?;
                written.push(path.to_path_buf());
            }
            _ => {
                let json_path = path.with_extension("json");
                let md_path = path.with_extension("md");
                std::fs::write(&json_path, self.to_json_pretty()?).map_err(|source| {
                    OrnessError::Io {
                        path: json_path.clone(),
                        source,
                    }
                })?;
                std::fs::write(&md_path, self.render_markdown()).map_err(|source| {
                    OrnessError::Io {
                        path: md_path.clone(),
                        source,
                    }
                })?;
                written.push(json_path);
                written.push(md_path);
            }
        }

        Ok(written)
    }
}

fn summarize_variant(variant: RunVariant, runs: &[&TaskRunReport]) -> VariantSummary {
    let total_tasks = runs.len();
    let skipped = runs
        .iter()
        .filter(|r| r.status == TaskOutcomeStatus::SkippedToolchainUnavailable)
        .count();
    let evaluated: Vec<&&TaskRunReport> = runs
        .iter()
        .filter(|r| r.status != TaskOutcomeStatus::SkippedToolchainUnavailable)
        .collect();
    let evaluated_tasks = evaluated.len();
    let passed = evaluated
        .iter()
        .filter(|r| r.status == TaskOutcomeStatus::Passed)
        .count();
    let failed = evaluated
        .iter()
        .filter(|r| r.status == TaskOutcomeStatus::Failed)
        .count();
    let errors = evaluated
        .iter()
        .filter(|r| r.status == TaskOutcomeStatus::Error)
        .count();

    let pass_rate_pct = if evaluated_tasks > 0 {
        (passed as f64 / evaluated_tasks as f64) * 100.0
    } else {
        0.0
    };

    let total_iterations: u64 = evaluated.iter().map(|r| u64::from(r.iterations)).sum();
    let avg_iterations = if evaluated_tasks > 0 {
        total_iterations as f64 / evaluated_tasks as f64
    } else {
        0.0
    };

    let total_tool_calls: usize = evaluated.iter().map(|r| r.tool_calls_total).sum();
    let total_tool_ok: usize = evaluated.iter().map(|r| r.tool_calls_succeeded).sum();
    let tool_call_success_rate_pct = if total_tool_calls > 0 {
        Some((total_tool_ok as f64 / total_tool_calls as f64) * 100.0)
    } else {
        None
    };

    let total_malformed_tool_calls: u32 = evaluated
        .iter()
        .map(|r| r.malformed_tool_calls)
        .fold(0_u32, u32::saturating_add);
    let total_recoveries: u32 = evaluated
        .iter()
        .map(|r| r.recoveries_triggered)
        .fold(0_u32, u32::saturating_add);
    let total_compactions: u32 = evaluated
        .iter()
        .map(|r| r.context_compactions)
        .fold(0_u32, u32::saturating_add);

    let total_prompt_tokens: u64 = evaluated
        .iter()
        .map(|r| r.prompt_tokens)
        .fold(0_u64, u64::saturating_add);
    let total_completion_tokens: u64 = evaluated
        .iter()
        .map(|r| r.completion_tokens)
        .fold(0_u64, u64::saturating_add);
    let total_tokens: u64 = evaluated
        .iter()
        .map(|r| r.total_tokens)
        .fold(0_u64, u64::saturating_add);
    let avg_tokens_per_task = if evaluated_tasks > 0 {
        total_tokens as f64 / evaluated_tasks as f64
    } else {
        0.0
    };

    let total_wall_clock_ms: u64 = evaluated
        .iter()
        .map(|r| r.wall_clock_ms)
        .fold(0_u64, u64::saturating_add);
    let avg_wall_clock_ms = if evaluated_tasks > 0 {
        total_wall_clock_ms as f64 / evaluated_tasks as f64
    } else {
        0.0
    };

    VariantSummary {
        variant,
        total_tasks,
        evaluated_tasks,
        passed,
        failed,
        errors,
        skipped,
        pass_rate_pct,
        avg_iterations,
        total_tool_calls,
        tool_call_success_rate_pct,
        total_malformed_tool_calls,
        total_recoveries,
        total_compactions,
        total_prompt_tokens,
        total_completion_tokens,
        total_tokens,
        avg_tokens_per_task,
        total_wall_clock_ms,
        avg_wall_clock_ms,
    }
}
