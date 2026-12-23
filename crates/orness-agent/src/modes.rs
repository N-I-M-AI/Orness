use std::fmt;
use std::fs;
use std::sync::Arc;

use orness_core::{Result, truncate_utf8_bytes};
use orness_git::{GitClient, GitDiffRequest};
use orness_security::{SecretRedactor, WorkspacePolicy, redact_secrets};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

/// Execution mode for [`crate::AgentEngine`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentMode {
    /// Standard bounded coding/inspection loop respecting the active `PermissionMode`.
    #[default]
    Standard,
    /// Structured read-only exploration producing a numbered implementation plan before edits.
    Plan,
    /// Structured read-only inspection of diffs/files producing severity-ranked review findings.
    Review,
}

impl AgentMode {
    /// Returns `true` when this mode strictly prohibits all file writes, command execution, and
    /// Git mutations regardless of the caller's session `PermissionMode`.
    pub const fn is_read_only(self) -> bool {
        matches!(self, Self::Plan | Self::Review)
    }
}

impl fmt::Display for AgentMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Standard => f.write_str("standard"),
            Self::Plan => f.write_str("plan"),
            Self::Review => f.write_str("review"),
        }
    }
}

/// Single numbered step inside a [`StructuredPlan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
    pub number: usize,
    pub title: String,
    #[serde(default)]
    pub affected_files: Vec<String>,
    pub details: String,
}

/// Structured, bounded step-by-step plan produced by Planning Mode (`/plan`, `--plan`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructuredPlan {
    pub goal: String,
    pub summary: String,
    pub steps: Vec<PlanStep>,
    pub affected_files: Vec<String>,
    pub risks: Vec<String>,
    pub verification: Vec<String>,
    pub raw_markdown: String,
}

impl StructuredPlan {
    /// Renders a clean, readable summary suitable for CLI or TUI display.
    pub fn render_markdown(&self) -> String {
        if !self.raw_markdown.trim().is_empty() && self.steps.is_empty() {
            return self.raw_markdown.clone();
        }
        let mut out = String::new();
        out.push_str(&format!("## Plan: {}\n\n", self.goal));
        if !self.summary.is_empty() {
            out.push_str(&format!("**Summary:** {}\n\n", self.summary));
        }
        if !self.steps.is_empty() {
            out.push_str("### Steps\n");
            for step in &self.steps {
                if step.details.is_empty() || step.details == step.title {
                    out.push_str(&format!("{}. {}\n", step.number, step.title));
                } else {
                    out.push_str(&format!(
                        "{}. **{}** — {}\n",
                        step.number, step.title, step.details
                    ));
                }
            }
            out.push('\n');
        }
        if !self.affected_files.is_empty() {
            out.push_str("### Affected Files\n");
            for f in &self.affected_files {
                out.push_str(&format!("- `{f}`\n"));
            }
            out.push('\n');
        }
        if !self.risks.is_empty() {
            out.push_str("### Risks & Edge Cases\n");
            for r in &self.risks {
                out.push_str(&format!("- {r}\n"));
            }
            out.push('\n');
        }
        if !self.verification.is_empty() {
            out.push_str("### Verification\n");
            for v in &self.verification {
                out.push_str(&format!("- {v}\n"));
            }
        }
        out.trim().to_string()
    }
}

/// Severity classification for a [`ReviewFinding`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewSeverity {
    Critical,
    High,
    Medium,
    Low,
    Info,
}

impl fmt::Display for ReviewSeverity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Critical => f.write_str("CRITICAL"),
            Self::High => f.write_str("HIGH"),
            Self::Medium => f.write_str("MEDIUM"),
            Self::Low => f.write_str("LOW"),
            Self::Info => f.write_str("INFO"),
        }
    }
}

/// Single structured finding produced by Review Mode (`/review`, `--review`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewFinding {
    pub severity: ReviewSeverity,
    pub location: String,
    pub rationale: String,
    pub suggested_fix: String,
}

/// Target scope inspected in Review Mode (`/review`, `--review`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ReviewScope {
    /// Inspect unstaged/working-tree Git changes (falling back to staged diff if clean).
    #[default]
    WorkingTree,
    /// Inspect staged Git diff (`git diff --cached`).
    Staged,
    /// Inspect one or more specific workspace-relative file paths.
    Paths(Vec<String>),
}

impl ReviewScope {
    /// Parses a user-supplied `/review` argument string into a [`ReviewScope`].
    pub fn parse_arg(raw: Option<&str>) -> Self {
        let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Self::WorkingTree;
        };
        let lower = trimmed.to_ascii_lowercase();
        if lower == "staged" || lower == "--staged" || lower == "cached" {
            Self::Staged
        } else if lower == "working" || lower == "diff" || lower == "all" {
            Self::WorkingTree
        } else {
            let paths = trimmed
                .split_whitespace()
                .map(ToString::to_string)
                .collect::<Vec<_>>();
            Self::Paths(paths)
        }
    }
}

impl fmt::Display for ReviewScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WorkingTree => f.write_str("working-tree"),
            Self::Staged => f.write_str("staged"),
            Self::Paths(paths) => write!(f, "files: {}", paths.join(", ")),
        }
    }
}

/// Structured read-only code review report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructuredReview {
    pub scope: String,
    pub summary: String,
    pub findings: Vec<ReviewFinding>,
    pub raw_markdown: String,
}

impl StructuredReview {
    /// Renders a structured review summary suitable for CLI or TUI display.
    pub fn render_markdown(&self) -> String {
        if self.findings.is_empty() && !self.raw_markdown.trim().is_empty() {
            return self.raw_markdown.clone();
        }
        let mut out = String::new();
        out.push_str(&format!("## Review ({})\n\n", self.scope));
        if !self.summary.is_empty() {
            out.push_str(&format!("**Summary:** {}\n\n", self.summary));
        }
        if self.findings.is_empty() {
            out.push_str("No issues found.\n");
        } else {
            out.push_str(&format!("### Findings ({})\n", self.findings.len()));
            for finding in &self.findings {
                out.push_str(&format!(
                    "- **[{}]** `{}` — {}",
                    finding.severity, finding.location, finding.rationale
                ));
                if !finding.suggested_fix.is_empty() {
                    out.push_str(&format!(" | **Fix:** {}", finding.suggested_fix));
                }
                out.push('\n');
            }
        }
        out.trim().to_string()
    }
}

/// Parses model markdown output into a bounded [`StructuredPlan`].
pub fn parse_structured_plan(goal: &str, markdown: &str) -> StructuredPlan {
    let safe_md = redact_secrets(markdown).trim().to_string();
    let mut summary = String::new();
    let mut steps: Vec<PlanStep> = Vec::new();
    let mut affected_files: Vec<String> = Vec::new();
    let mut risks: Vec<String> = Vec::new();
    let mut verification: Vec<String> = Vec::new();

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Section {
        None,
        Summary,
        Steps,
        Files,
        Risks,
        Verification,
    }

    let mut section = Section::None;
    for raw_line in safe_md.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if line.starts_with('#') {
            if lower.contains("summary") || lower.contains("overview") || lower.contains("goal") {
                section = Section::Summary;
            } else if lower.contains("step") || lower.contains("plan") {
                section = Section::Steps;
            } else if lower.contains("file") {
                section = Section::Files;
            } else if lower.contains("risk") || lower.contains("edge") {
                section = Section::Risks;
            } else if lower.contains("verif") || lower.contains("test") {
                section = Section::Verification;
            }
            continue;
        }

        // Parse numbered step lines like "1. Edit `src/lib.rs` — add helper"
        if matches!(section, Section::Steps | Section::None) {
            if let Some((num, rest)) = parse_numbered_item(line) {
                let files = extract_backtick_paths(rest);
                for f in &files {
                    if !affected_files.contains(f) {
                        affected_files.push(f.clone());
                    }
                }
                let (title, details) = split_title_and_details(rest);
                steps.push(PlanStep {
                    number: num,
                    title,
                    affected_files: files,
                    details,
                });
                continue;
            }
        }

        let item = strip_bullet(line);
        match section {
            Section::Summary => {
                if !summary.is_empty() {
                    summary.push(' ');
                }
                summary.push_str(item);
            }
            Section::Files => {
                let cleaned = item.trim_matches('`').trim().to_string();
                if !cleaned.is_empty() && !affected_files.contains(&cleaned) {
                    affected_files.push(cleaned);
                }
            }
            Section::Risks => {
                if !item.is_empty() {
                    risks.push(item.to_string());
                }
            }
            Section::Verification => {
                if !item.is_empty() {
                    verification.push(item.to_string());
                }
            }
            Section::Steps => {
                if let Some(last) = steps.last_mut() {
                    if !last.details.is_empty() {
                        last.details.push(' ');
                    }
                    last.details.push_str(item);
                }
            }
            Section::None => {
                if summary.is_empty() {
                    summary.push_str(item);
                }
            }
        }
    }

    if summary.is_empty() {
        summary = safe_md.lines().next().unwrap_or(goal).trim().to_string();
    }

    StructuredPlan {
        goal: goal.to_string(),
        summary,
        steps,
        affected_files,
        risks,
        verification,
        raw_markdown: safe_md,
    }
}

/// Parses model markdown output into a [`StructuredReview`] with severity-ranked findings.
pub fn parse_structured_review(scope: &str, markdown: &str) -> StructuredReview {
    let safe_md = redact_secrets(markdown).trim().to_string();
    let mut summary = String::new();
    let mut findings: Vec<ReviewFinding> = Vec::new();
    let mut in_summary = false;

    for raw_line in safe_md.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if line.starts_with('#') {
            in_summary = lower.contains("summary") || lower.contains("overview");
            continue;
        }

        if let Some(finding) = parse_finding_line(line) {
            findings.push(finding);
            continue;
        }

        if in_summary {
            if !summary.is_empty() {
                summary.push(' ');
            }
            summary.push_str(strip_bullet(line));
        }
    }

    findings.sort_by_key(|f| f.severity);
    if summary.is_empty() {
        summary = if findings.is_empty() {
            safe_md
                .lines()
                .find(|l| !l.trim().is_empty() && !l.trim().starts_with('#'))
                .unwrap_or("Review completed.")
                .trim()
                .to_string()
        } else {
            format!("{} finding(s) identified.", findings.len())
        };
    }

    StructuredReview {
        scope: scope.to_string(),
        summary,
        findings,
        raw_markdown: safe_md,
    }
}

/// Collects a bounded, secret-redacted, read-only diff or file snapshot for Review Mode.
pub async fn collect_review_context(
    policy: &Arc<WorkspacePolicy>,
    redactor: &Arc<SecretRedactor>,
    scope: &ReviewScope,
    max_bytes: usize,
    cancel: CancellationToken,
) -> Result<String> {
    let budget = max_bytes.max(512);
    match scope {
        ReviewScope::WorkingTree | ReviewScope::Staged => {
            let client = GitClient::new(Arc::clone(policy), Arc::clone(redactor));
            let staged = matches!(scope, ReviewScope::Staged);
            let mut blocks = Vec::new();

            if let Ok(st) = client.status(cancel.child_token()).await {
                blocks.push(format!(
                    "Git status (branch={}): staged={}, unstaged={}, untracked={}",
                    st.branch.as_deref().unwrap_or("HEAD"),
                    st.staged.len(),
                    st.unstaged.len(),
                    st.untracked.len()
                ));
            }

            match client
                .diff(
                    &GitDiffRequest {
                        staged,
                        ..Default::default()
                    },
                    cancel.child_token(),
                )
                .await
            {
                Ok(diff_out) if !diff_out.diff.trim().is_empty() => {
                    blocks.push(diff_out.diff);
                }
                Ok(_) if !staged => {
                    // Working tree clean; check staged diff as helpful fallback.
                    match client
                        .diff(
                            &GitDiffRequest {
                                staged: true,
                                ..Default::default()
                            },
                            cancel,
                        )
                        .await
                    {
                        Ok(staged_out) if !staged_out.diff.trim().is_empty() => {
                            blocks.push("[working tree clean; inspecting staged diff]".to_string());
                            blocks.push(staged_out.diff);
                        }
                        _ => {
                            blocks.push("[no unstaged or staged git diff detected]".to_string());
                        }
                    }
                }
                Ok(_) => {
                    blocks.push("[no staged git diff detected]".to_string());
                }
                Err(err) => {
                    blocks.push(format!("[git diff unavailable: {err}]"));
                }
            }

            let joined = redactor.redact(&blocks.join("\n\n"));
            Ok(truncate_utf8_bytes(&joined, budget).0)
        }
        ReviewScope::Paths(paths) => {
            let mut blocks = Vec::new();
            let per_file = (budget / paths.len().max(1)).max(256);
            for raw_path in paths {
                let resolved = policy.resolve_existing_path(raw_path)?;
                let content = fs::read_to_string(&resolved.absolute).map_err(|source| {
                    orness_core::OrnessError::Io {
                        path: resolved.absolute.clone(),
                        source,
                    }
                })?;
                let redacted = redactor.redact(&content);
                let (bounded, truncated) = truncate_utf8_bytes(&redacted, per_file);
                let numbered = bounded
                    .lines()
                    .enumerate()
                    .map(|(i, l)| format!("{:>4} | {l}", i + 1))
                    .collect::<Vec<_>>()
                    .join("\n");
                blocks.push(format!(
                    "=== {} {}===\n{numbered}",
                    resolved.relative_display(),
                    if truncated { "(truncated) " } else { "" }
                ));
            }
            let joined = blocks.join("\n\n");
            Ok(truncate_utf8_bytes(&joined, budget).0)
        }
    }
}

fn parse_numbered_item(line: &str) -> Option<(usize, &str)> {
    let dot = line.find('.')?;
    if dot == 0 || dot > 3 {
        return None;
    }
    let num: usize = line[..dot].trim().parse().ok()?;
    let rest = line[dot + 1..].trim();
    if rest.is_empty() {
        return None;
    }
    Some((num, rest))
}

fn strip_bullet(line: &str) -> &str {
    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix("- ") {
        rest.trim()
    } else if let Some(rest) = trimmed.strip_prefix("* ") {
        rest.trim()
    } else {
        trimmed
    }
}

fn split_title_and_details(text: &str) -> (String, String) {
    let clean = text.replace("**", "");
    for sep in [" — ", " - ", ": "] {
        if let Some((left, right)) = clean.split_once(sep) {
            return (left.trim().to_string(), right.trim().to_string());
        }
    }
    (clean.trim().to_string(), String::new())
}

fn extract_backtick_paths(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('`') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('`') else {
            break;
        };
        let token = after[..end].trim();
        if !token.is_empty()
            && !token.contains(' ')
            && (token.contains('/') || token.contains('.'))
            && !out.iter().any(|p| p == token)
        {
            out.push(token.to_string());
        }
        rest = &after[end + 1..];
    }
    out
}

fn parse_finding_line(line: &str) -> Option<ReviewFinding> {
    let body = strip_bullet(line).replace("**", "");
    let upper = body.to_ascii_uppercase();
    let (severity, after_tag) = if let Some(rest) = strip_severity_prefix(&body, &upper, "CRITICAL")
    {
        (ReviewSeverity::Critical, rest)
    } else if let Some(rest) = strip_severity_prefix(&body, &upper, "HIGH") {
        (ReviewSeverity::High, rest)
    } else if let Some(rest) = strip_severity_prefix(&body, &upper, "MEDIUM") {
        (ReviewSeverity::Medium, rest)
    } else if let Some(rest) = strip_severity_prefix(&body, &upper, "LOW") {
        (ReviewSeverity::Low, rest)
    } else {
        let rest = strip_severity_prefix(&body, &upper, "INFO")?;
        (ReviewSeverity::Info, rest)
    };

    let (before_fix, suggested_fix) = if let Some((l, r)) = after_tag.split_once("| Fix:") {
        (l.trim(), r.trim().to_string())
    } else if let Some((l, r)) = after_tag.split_once("Fix:") {
        (l.trim(), r.trim().to_string())
    } else {
        (after_tag.trim(), String::new())
    };

    let (location, rationale) = if let Some((loc, rat)) = before_fix
        .split_once(" — ")
        .or_else(|| before_fix.split_once(" - "))
    {
        (
            loc.trim().trim_matches('`').to_string(),
            rat.trim().to_string(),
        )
    } else {
        ("workspace".to_string(), before_fix.to_string())
    };

    if rationale.is_empty() {
        return None;
    }

    Some(ReviewFinding {
        severity,
        location,
        rationale,
        suggested_fix,
    })
}

fn strip_severity_prefix<'a>(body: &'a str, upper: &str, level: &str) -> Option<&'a str> {
    let bracket = format!("[{level}]");
    if upper.starts_with(&bracket) {
        return Some(body[bracket.len()..].trim_start_matches([':', ' ', '-']));
    }
    let prefix = format!("{level}:");
    if upper.starts_with(&prefix) {
        return Some(body[prefix.len()..].trim());
    }
    None
}
