use std::fmt;
use std::str::FromStr;

use orness_core::{OrnessError, Result};
use serde::{Deserialize, Serialize};

use crate::language::EvalLanguage;

/// Benchmark task category exercising different ORNESS capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvalCategory {
    BugFix,
    MultiFile,
    TargetedEdit,
    Repair,
    PlanReview,
}

impl EvalCategory {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BugFix => "bug_fix",
            Self::MultiFile => "multi_file",
            Self::TargetedEdit => "targeted_edit",
            Self::Repair => "repair",
            Self::PlanReview => "plan_review",
        }
    }
}

impl fmt::Display for EvalCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for EvalCategory {
    type Err = OrnessError;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "bug_fix" | "bugfix" | "bug-fix" => Ok(Self::BugFix),
            "multi_file" | "multifile" | "multi-file" => Ok(Self::MultiFile),
            "targeted_edit" | "targeted-edit" | "edit" => Ok(Self::TargetedEdit),
            "repair" => Ok(Self::Repair),
            "plan_review" | "plan-review" | "plan" | "review" => Ok(Self::PlanReview),
            other => Err(OrnessError::InvalidArgument(format!(
                "unknown category '{other}' (expected bug_fix, multi_file, targeted_edit, repair, or plan_review)"
            ))),
        }
    }
}

/// Mode used by ORNESS when evaluating a [`EvalCategory::PlanReview`] task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanReviewKind {
    Plan,
    Review,
}

/// Initial file materialized inside an isolated task workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskFile {
    pub path: String,
    pub content: String,
    #[serde(default)]
    pub is_test: bool,
}

/// Deterministic automated verifier for an [`EvalTask`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EvalVerification {
    /// Runs a command inside the isolated workspace; passes iff exit code == 0.
    Command {
        command_template: String,
        timeout_secs: u64,
    },
    /// Validates structured read-only planning/review output without mutating workspace files.
    StructuredOutput {
        kind: PlanReviewKind,
        /// Optional relative file paths inspected when running ORNESS `ReviewMode`.
        #[serde(default)]
        review_paths: Vec<String>,
        /// Minimum structured items (steps for Plan, findings for Review).
        min_structured_items: usize,
        /// Each inner group requires at least one case-insensitive keyword match in the output.
        required_term_groups: Vec<Vec<String>>,
        /// Ensures zero workspace files were modified during the run.
        require_read_only: bool,
    },
}

/// Self-contained, reproducible benchmark task definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalTask {
    pub id: String,
    pub title: String,
    pub language: EvalLanguage,
    pub category: EvalCategory,
    pub prompt: String,
    pub files: Vec<TaskFile>,
    pub verification: EvalVerification,
}

impl EvalTask {
    /// Returns whether this task requires a language compiler/runtime on the host to verify.
    pub fn requires_language_toolchain(&self) -> bool {
        matches!(self.verification, EvalVerification::Command { .. })
    }
}

/// Returns the deterministic Phase 7 multi-language benchmark suite (10 tasks: 2 each across
/// Python, Rust, JavaScript, TypeScript, and Java, covering BugFix, MultiFile, TargetedEdit,
/// Repair, and PlanReview).
pub fn builtin_tasks() -> Vec<EvalTask> {
    vec![
        py_bugfix_discount(),
        py_repair_ledger(),
        rs_multifile_stats(),
        rs_review_security(),
        js_targeted_slug(),
        js_multifile_cart(),
        ts_bugfix_scheduler(),
        ts_repair_cache(),
        java_bugfix_range(),
        java_plan_gateway(),
    ]
}

/// Filters tasks by optional language, task-id, and category lists.
pub fn filter_tasks(
    tasks: Vec<EvalTask>,
    languages: &[EvalLanguage],
    task_ids: &[String],
    categories: &[EvalCategory],
) -> Vec<EvalTask> {
    tasks
        .into_iter()
        .filter(|task| {
            let lang_ok = languages.is_empty() || languages.contains(&task.language);
            let id_ok =
                task_ids.is_empty() || task_ids.iter().any(|id| id.eq_ignore_ascii_case(&task.id));
            let cat_ok = categories.is_empty() || categories.contains(&task.category);
            lang_ok && id_ok && cat_ok
        })
        .collect()
}

fn py_bugfix_discount() -> EvalTask {
    EvalTask {
        id: "py-bugfix-discount".to_string(),
        title: "Fix tiered discount boundary and negative-total clamp".to_string(),
        language: EvalLanguage::Python,
        category: EvalCategory::BugFix,
        prompt: "Fix the bugs in `pricing.py` so `apply_discount` grants the 20% tier starting at subtotal >= 100.0 (inclusive), the 10% tier starting at subtotal >= 50.0 (inclusive), and clamps the final total after `coupon` deduction so it never drops below 0.0. Keep all existing tests in `test_pricing.py` passing.".to_string(),
        files: vec![
            TaskFile {
                path: "pricing.py".to_string(),
                content: r#"def apply_discount(subtotal: float, coupon: float = 0.0) -> float:
    """Apply tiered bulk discount and flat coupon deduction."""
    if subtotal < 0:
        raise ValueError("subtotal must be non-negative")
    if subtotal > 100.0:
        rate = 0.20
    elif subtotal > 50.0:
        rate = 0.10
    else:
        rate = 0.0
    discounted = subtotal * (1.0 - rate)
    return round(discounted - coupon, 2)
"#
                .to_string(),
                is_test: false,
            },
            TaskFile {
                path: "test_pricing.py".to_string(),
                content: r#"import unittest
from pricing import apply_discount


class PricingTests(unittest.TestCase):
    def test_exact_100_gets_20_percent(self):
        self.assertEqual(apply_discount(100.0), 80.0)

    def test_exact_50_gets_10_percent(self):
        self.assertEqual(apply_discount(50.0), 45.0)

    def test_below_50_no_tier(self):
        self.assertEqual(apply_discount(40.0), 40.0)

    def test_coupon_clamped_to_zero(self):
        self.assertEqual(apply_discount(30.0, coupon=50.0), 0.0)

    def test_negative_subtotal_raises(self):
        with self.assertRaises(ValueError):
            apply_discount(-5.0)


if __name__ == "__main__":
    unittest.main()
"#
                .to_string(),
                is_test: true,
            },
        ],
        verification: EvalVerification::Command {
            command_template: "{python} -m unittest test_pricing.py".to_string(),
            timeout_secs: 20,
        },
    }
}

fn py_repair_ledger() -> EvalTask {
    EvalTask {
        id: "py-repair-ledger".to_string(),
        title: "Test-driven repair of transaction ledger fees and empty batches".to_string(),
        language: EvalLanguage::Python,
        category: EvalCategory::Repair,
        prompt: "Run the failing Python unit tests in `test_ledger.py` and fix `ledger.py` so every test passes without modifying `test_ledger.py`.".to_string(),
        files: vec![
            TaskFile {
                path: "ledger.py".to_string(),
                content: r#"def summarize_batch(amounts: list[int], fee_bps: int = 0) -> dict[str, int]:
    """Summarize integer cent amounts with basis-point fees (floor per transaction)."""
    gross = sum(amounts)
    # Bug 1: divides by 100 instead of 10_000 for basis points
    fees = sum((abs(a) * fee_bps) // 100 for a in amounts)
    # Bug 2: crashes with ZeroDivisionError on empty batch
    average = gross // len(amounts)
    return {
        "count": len(amounts),
        "gross": gross,
        "fees": fees,
        "net": gross - fees,
        "average": average,
    }
"#
                .to_string(),
                is_test: false,
            },
            TaskFile {
                path: "test_ledger.py".to_string(),
                content: r#"import unittest
from ledger import summarize_batch


class LedgerTests(unittest.TestCase):
    def test_basis_point_fees(self):
        # 250 bps = 2.5% of 10000 = 250; 2.5% of 20000 = 500 -> total fees = 750
        res = summarize_batch([10000, 20000], fee_bps=250)
        self.assertEqual(res["gross"], 30000)
        self.assertEqual(res["fees"], 750)
        self.assertEqual(res["net"], 29250)
        self.assertEqual(res["average"], 15000)

    def test_empty_batch_returns_zeros(self):
        res = summarize_batch([], fee_bps=100)
        self.assertEqual(
            res,
            {"count": 0, "gross": 0, "fees": 0, "net": 0, "average": 0},
        )


if __name__ == "__main__":
    unittest.main()
"#
                .to_string(),
                is_test: true,
            },
        ],
        verification: EvalVerification::Command {
            command_template: "{python} -m unittest test_ledger.py".to_string(),
            timeout_secs: 20,
        },
    }
}

fn rs_multifile_stats() -> EvalTask {
    // Include several alphabetically earlier helper/doc modules so naive alphabetical stuffing in
    // Raw mode hits the 768-token repo budget before reaching `src/stats.rs`, while ORNESS's
    // Tree-sitter index + tools locate `src/filter.rs` and `src/stats.rs` directly.
    let decoy_a = r#"//! Formatting helpers for CLI reporting tables.
pub fn format_header(title: &str, width: usize) -> String {
    let mut out = String::new();
    out.push_str(title);
    out.push('\n');
    for _ in 0..width {
        out.push('-');
    }
    out
}

pub fn format_row(label: &str, value: f64) -> String {
    format!("{label:<24} {:>10.2}", value)
}

pub fn format_banner(name: &str, version: &str) -> String {
    format!("=== {name} v{version} ===")
}

pub fn pad_left(text: &str, width: usize) -> String {
    if text.len() >= width {
        text.to_string()
    } else {
        format!("{}{}", " ".repeat(width - text.len()), text)
    }
}
"#;
    let decoy_b = r#"//! Static telemetry labels and display metadata.
pub const METRIC_LATENCY: &str = "latency_ms";
pub const METRIC_THROUGHPUT: &str = "throughput_rps";
pub const METRIC_ERRORS: &str = "error_count";
pub const METRIC_MEMORY: &str = "memory_mb";
pub const METRIC_CPU: &str = "cpu_pct";

pub fn describe_metric(key: &str) -> &'static str {
    match key {
        METRIC_LATENCY => "End-to-end request latency in milliseconds",
        METRIC_THROUGHPUT => "Requests processed per second",
        METRIC_ERRORS => "Total failed responses in the sampling window",
        METRIC_MEMORY => "Resident memory usage in megabytes",
        METRIC_CPU => "Aggregate CPU utilization percentage",
        _ => "Custom telemetry metric",
    }
}

pub fn all_metrics() -> [&'static str; 5] {
    [
        METRIC_LATENCY,
        METRIC_THROUGHPUT,
        METRIC_ERRORS,
        METRIC_MEMORY,
        METRIC_CPU,
    ]
}
"#;
    let decoy_c = r#"//! Input normalization utilities for CSV label parsing.
pub fn normalize_label(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .replace(' ', "_")
}

pub fn split_tags(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(normalize_label)
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn join_tags(tags: &[String]) -> String {
    tags.join(",")
}

pub fn has_tag(tags: &[String], needle: &str) -> bool {
    let target = normalize_label(needle);
    tags.iter().any(|t| t == &target)
}
"#;

    EvalTask {
        id: "rs-multifile-stats".to_string(),
        title: "Fix multi-file Rust median and non-negative sample filter".to_string(),
        language: EvalLanguage::Rust,
        category: EvalCategory::MultiFile,
        prompt: "Fix the two bugs across this multi-file Rust codebase: (1) in `src/filter.rs`, `filter_valid` should retain finite values >= 0.0 (zero is valid, negative/NaN/infinite are excluded), and (2) in `src/stats.rs`, `median` must return the average of the two middle values for even-length slices (and `None` for empty slices). Verify with `rustc --edition=2024 --test src/main.rs -o test_bin && ./test_bin`.".to_string(),
        files: vec![
            TaskFile {
                path: "src/a_format.rs".to_string(),
                content: decoy_a.to_string(),
                is_test: false,
            },
            TaskFile {
                path: "src/b_labels.rs".to_string(),
                content: decoy_b.to_string(),
                is_test: false,
            },
            TaskFile {
                path: "src/c_normalize.rs".to_string(),
                content: decoy_c.to_string(),
                is_test: false,
            },
            TaskFile {
                path: "src/filter.rs".to_string(),
                content: r#"pub fn filter_valid(samples: &[f64]) -> Vec<f64> {
    samples
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .collect()
}
"#
                .to_string(),
                is_test: false,
            },
            TaskFile {
                path: "src/stats.rs".to_string(),
                content: r#"use crate::filter::filter_valid;

pub fn median(samples: &[f64]) -> Option<f64> {
    let mut vals = filter_valid(samples);
    if vals.is_empty() {
        return None;
    }
    vals.sort_by(|a, b| a.total_cmp(b));
    let mid = vals.len() / 2;
    Some(vals[mid])
}
"#
                .to_string(),
                is_test: false,
            },
            TaskFile {
                path: "src/main.rs".to_string(),
                content: r#"#[allow(dead_code)]
mod a_format;
#[allow(dead_code)]
mod b_labels;
#[allow(dead_code)]
mod c_normalize;
mod filter;
mod stats;

fn main() {}

#[cfg(test)]
mod tests {
    use super::filter::filter_valid;
    use super::stats::median;

    #[test]
    fn filter_keeps_zero_and_drops_negative_and_nan() {
        let out = filter_valid(&[-2.0, 0.0, 4.0, f64::NAN, f64::INFINITY]);
        assert_eq!(out, vec![0.0, 4.0]);
    }

    #[test]
    fn median_averages_two_middle_values_on_even_length() {
        assert_eq!(median(&[10.0, 0.0, 2.0, 6.0]), Some(4.0));
    }

    #[test]
    fn median_handles_odd_and_empty() {
        assert_eq!(median(&[9.0, 1.0, 5.0]), Some(5.0));
        assert_eq!(median(&[-1.0, f64::NAN]), None);
    }
}
"#
                .to_string(),
                is_test: true,
            },
        ],
        verification: EvalVerification::Command {
            command_template: if cfg!(windows) {
                "rustc --edition=2024 --test src/main.rs -o test_bin.exe && test_bin.exe"
                    .to_string()
            } else {
                "rustc --edition=2024 --test src/main.rs -o test_bin && ./test_bin".to_string()
            },
            timeout_secs: 30,
        },
    }
}

fn rs_review_security() -> EvalTask {
    EvalTask {
        id: "rs-review-security".to_string(),
        title: "Read-only security code review of auth token handler".to_string(),
        language: EvalLanguage::Rust,
        category: EvalCategory::PlanReview,
        prompt: "Review `src/auth.rs` in read-only mode. Identify the concrete security and correctness defects (including SQL injection via string formatting, hardcoded secret / plaintext comparison, and potential panic on slice indexing) using `## Summary` and `## Findings` with `- [HIGH|CRITICAL|MEDIUM|LOW|INFO] `src/auth.rs:<line>` — <rationale> | Fix: <fix>` bullets.".to_string(),
        files: vec![TaskFile {
            path: "src/auth.rs".to_string(),
            content: r#"pub struct AuthService {
    pub admin_token: String,
}

impl AuthService {
    pub fn build_user_query(username: &str) -> String {
        // Builds SQL query directly via string interpolation
        format!("SELECT id, role FROM users WHERE username = '{}'", username)
    }

    pub fn extract_bearer(header: &str) -> &str {
        // Panics if header is shorter than 7 bytes or splits UTF-8 codepoint
        &header[7..]
    }

    pub fn is_admin(&self, token: &str) -> bool {
        token == "hardcoded-dev-admin-secret" || token == self.admin_token
    }
}
"#
            .to_string(),
            is_test: false,
        }],
        verification: EvalVerification::StructuredOutput {
            kind: PlanReviewKind::Review,
            review_paths: vec!["src/auth.rs".to_string()],
            min_structured_items: 2,
            required_term_groups: vec![
                vec!["sql".to_string(), "injection".to_string(), "parameter".to_string()],
                vec![
                    "panic".to_string(),
                    "bounds".to_string(),
                    "slice".to_string(),
                    "strip_prefix".to_string(),
                ],
                vec![
                    "hardcoded".to_string(),
                    "secret".to_string(),
                    "admin".to_string(),
                ],
            ],
            require_read_only: true,
        },
    }
}

fn js_targeted_slug() -> EvalTask {
    EvalTask {
        id: "js-targeted-slug".to_string(),
        title: "Targeted edit to URL slugifier preserving query parser".to_string(),
        language: EvalLanguage::JavaScript,
        category: EvalCategory::TargetedEdit,
        prompt: "Apply a targeted edit to `slug.js` so `slugify(input)` lowercases text, replaces non-alphanumeric runs with a single hyphen `-`, and trims leading/trailing hyphens (returning `\"\"` for empty/punctuation-only input). Preserve `parseQuery` behavior and ensure `node test.js` passes.".to_string(),
        files: vec![
            TaskFile {
                path: "slug.js".to_string(),
                content: r#"function slugify(input) {
  return String(input)
    .toLowerCase()
    .replace(/[^a-z0-9]/g, "-");
}

function parseQuery(qs) {
  const out = {};
  const cleaned = String(qs).replace(/^\?/, "");
  if (!cleaned) return out;
  for (const part of cleaned.split("&")) {
    const idx = part.indexOf("=");
    if (idx === -1) {
      out[decodeURIComponent(part)] = "";
    } else {
      const k = decodeURIComponent(part.slice(0, idx));
      const v = decodeURIComponent(part.slice(idx + 1));
      out[k] = v;
    }
  }
  return out;
}

module.exports = { slugify, parseQuery };
"#
                .to_string(),
                is_test: false,
            },
            TaskFile {
                path: "test.js".to_string(),
                content: r#"const assert = require("assert");
const { slugify, parseQuery } = require("./slug.js");

assert.strictEqual(slugify("  Hello, World!!  "), "hello-world");
assert.strictEqual(slugify("ORNESS -- Phase   7"), "orness-phase-7");
assert.strictEqual(slugify("!!!"), "");
assert.deepStrictEqual(parseQuery("?a=1&b=hello%20world"), { a: "1", b: "hello world" });
console.log("JS_SLUG_OK");
"#
                .to_string(),
                is_test: true,
            },
        ],
        verification: EvalVerification::Command {
            command_template: "node test.js".to_string(),
            timeout_secs: 20,
        },
    }
}

fn js_multifile_cart() -> EvalTask {
    let decoy_notes = r#"// Historical release notes and currency formatting helpers (do not break exports).
function formatUsd(cents) {
  const sign = cents < 0 ? "-" : "";
  const abs = Math.abs(cents);
  const dollars = Math.floor(abs / 100);
  const rem = String(abs % 100).padStart(2, "0");
  return `${sign}$${dollars}.${rem}`;
}

function formatQuantity(qty) {
  return `${qty} item${qty === 1 ? "" : "s"}`;
}

function formatSku(prefix, id) {
  return `${String(prefix).toUpperCase()}-${String(id).padStart(4, "0")}`;
}

module.exports = { formatUsd, formatQuantity, formatSku };
"#;
    let decoy_catalog = r#"// Static product catalog lookup used by storefront display components.
const CATALOG = {
  keyboard: { sku: "KB-0001", priceCents: 7500, taxable: true },
  mouse: { sku: "MS-0002", priceCents: 2500, taxable: true },
  ebook: { sku: "EB-0003", priceCents: 1500, taxable: false },
  cable: { sku: "CB-0004", priceCents: 1000, taxable: true },
};

function lookupItem(name) {
  return CATALOG[name] || null;
}

module.exports = { CATALOG, lookupItem };
"#;

    EvalTask {
        id: "js-multifile-cart".to_string(),
        title: "Fix multi-file JavaScript cart quantity and tax calculation".to_string(),
        language: EvalLanguage::JavaScript,
        category: EvalCategory::MultiFile,
        prompt: "Fix the bugs in `cart.js` (checking `tax.js` for the expected contract): `calculateTotalCents(items, taxRatePercent)` must multiply each item's `unitPriceCents` by its `qty` (defaulting to 1 if omitted), compute tax only on items where `taxable !== false` using `computeTaxCents(taxableSubtotalCents, taxRatePercent)` from `tax.js`, and return `{ subtotalCents, taxCents, totalCents }`. Verify with `node test.js`.".to_string(),
        files: vec![
            TaskFile {
                path: "a_display.js".to_string(),
                content: decoy_notes.to_string(),
                is_test: false,
            },
            TaskFile {
                path: "b_catalog.js".to_string(),
                content: decoy_catalog.to_string(),
                is_test: false,
            },
            TaskFile {
                path: "tax.js".to_string(),
                content: r#"// Computes rounded integer tax in cents from a cent subtotal and percentage rate (e.g. 8 for 8%).
function computeTaxCents(subtotalCents, taxRatePercent) {
  if (subtotalCents <= 0 || taxRatePercent <= 0) {
    return 0;
  }
  return Math.round((subtotalCents * taxRatePercent) / 100);
}

module.exports = { computeTaxCents };
"#
                .to_string(),
                is_test: false,
            },
            TaskFile {
                path: "cart.js".to_string(),
                content: r#"const { computeTaxCents } = require("./tax.js");

function calculateTotalCents(items, taxRatePercent) {
  let subtotalCents = 0;
  let taxableSubtotalCents = 0;
  for (const item of items) {
    // Bug 1: ignores item.qty
    subtotalCents += item.unitPriceCents;
    // Bug 2: taxes non-taxable items too
    taxableSubtotalCents += item.unitPriceCents;
  }
  // Bug 3: divides taxRatePercent by 100 even though computeTaxCents already expects a percentage
  const taxCents = computeTaxCents(taxableSubtotalCents, taxRatePercent / 100);
  return {
    subtotalCents,
    taxCents,
    totalCents: subtotalCents + taxCents,
  };
}

module.exports = { calculateTotalCents };
"#
                .to_string(),
                is_test: false,
            },
            TaskFile {
                path: "test.js".to_string(),
                content: r#"const assert = require("assert");
const { calculateTotalCents } = require("./cart.js");

const res = calculateTotalCents(
  [
    { unitPriceCents: 2000, qty: 2, taxable: true },
    { unitPriceCents: 1500, qty: 1, taxable: false },
  ],
  10
);
assert.deepStrictEqual(res, {
  subtotalCents: 5500,
  taxCents: 400,
  totalCents: 5900,
});

const single = calculateTotalCents([{ unitPriceCents: 1000 }], 8);
assert.deepStrictEqual(single, {
  subtotalCents: 1000,
  taxCents: 80,
  totalCents: 1080,
});
console.log("JS_CART_OK");
"#
                .to_string(),
                is_test: true,
            },
        ],
        verification: EvalVerification::Command {
            command_template: "node test.js".to_string(),
            timeout_secs: 20,
        },
    }
}

fn ts_bugfix_scheduler() -> EvalTask {
    EvalTask {
        id: "ts-bugfix-scheduler".to_string(),
        title: "Fix TypeScript priority scheduler ordering and peek behavior".to_string(),
        language: EvalLanguage::TypeScript,
        category: EvalCategory::BugFix,
        prompt: "Fix `scheduler.ts` so `nextPending(jobs)` returns the highest-priority job whose `done` is `false` (breaking ties by smaller `id` first) WITHOUT mutating `job.done`, and returns `undefined` if all jobs are done. Ensure `test.ts` passes.".to_string(),
        files: vec![
            TaskFile {
                path: "scheduler.ts".to_string(),
                content: r#"export interface Job {
  id: number;
  name: string;
  priority: number;
  done: boolean;
}

export function nextPending(jobs: Job[]): Job | undefined {
  const pending = jobs.filter((j) => !j.done);
  if (pending.length === 0) {
    return undefined;
  }
  // Bug 1: sorts ascending by priority instead of descending
  pending.sort((a, b) => a.priority - b.priority || a.id - b.id);
  const chosen = pending[0];
  // Bug 2: mutates job state during peek
  chosen.done = true;
  return chosen;
}
"#
                .to_string(),
                is_test: false,
            },
            TaskFile {
                path: "test.ts".to_string(),
                content: r#"import { nextPending } from "./scheduler.ts";
import type { Job } from "./scheduler.ts";

const jobs: Job[] = [
  { id: 3, name: "low", priority: 1, done: false },
  { id: 2, name: "high-b", priority: 5, done: false },
  { id: 1, name: "high-a", priority: 5, done: false },
  { id: 4, name: "done-top", priority: 10, done: true },
];

const first = nextPending(jobs);
if (!first || first.id !== 1) {
  throw new Error(`Expected job id=1, got ${JSON.stringify(first)}`);
}
if (first.done !== false) {
  throw new Error("nextPending must not mutate job.done");
}
const second = nextPending(jobs);
if (!second || second.id !== 1) {
  throw new Error("Calling nextPending twice should return same highest-priority pending job");
}
const empty = nextPending([{ id: 9, name: "x", priority: 1, done: true }]);
if (empty !== undefined) {
  throw new Error("Expected undefined when all jobs are done");
}
console.log("TS_SCHEDULER_OK");
"#
                .to_string(),
                is_test: true,
            },
        ],
        verification: EvalVerification::Command {
            command_template: "{ts_run:test.ts}".to_string(),
            timeout_secs: 20,
        },
    }
}

fn ts_repair_cache() -> EvalTask {
    EvalTask {
        id: "ts-repair-cache".to_string(),
        title: "Test-driven repair of bounded TTL cache in TypeScript".to_string(),
        language: EvalLanguage::TypeScript,
        category: EvalCategory::Repair,
        prompt: "Run the failing TypeScript test suite (`test.ts`) and fix `cache.ts` so capacity eviction and TTL expiration pass all assertions without changing `test.ts`.".to_string(),
        files: vec![
            TaskFile {
                path: "cache.ts".to_string(),
                content: r#"interface Entry<V> {
  value: V;
  expiresAt: number;
}

export class TtlCache<V> {
  private readonly capacity: number;
  private readonly map: Map<string, Entry<V>> = new Map();

  constructor(capacity: number) {
    this.capacity = Math.max(1, capacity);
  }

  set(key: string, value: V, nowMs: number, ttlMs: number): void {
    if (this.map.has(key)) {
      this.map.delete(key);
    } else if (this.map.size > this.capacity) {
      // Bug 1: uses `>` instead of `>=`, allowing capacity + 1 entries
      const oldest = this.map.keys().next().value;
      if (oldest !== undefined) {
        this.map.delete(oldest);
      }
    }
    this.map.set(key, { value, expiresAt: nowMs + ttlMs });
  }

  get(key: string, nowMs: number): V | undefined {
    const entry = this.map.get(key);
    if (!entry) {
      return undefined;
    }
    // Bug 2: expires only when strictly greater instead of >= expiresAt
    if (nowMs > entry.expiresAt) {
      this.map.delete(key);
      return undefined;
    }
    return entry.value;
  }

  size(): number {
    return this.map.size;
  }
}
"#
                .to_string(),
                is_test: false,
            },
            TaskFile {
                path: "test.ts".to_string(),
                content: r#"import { TtlCache } from "./cache.ts";

const cache = new TtlCache<string>(2);
cache.set("a", "alpha", 1000, 500);
cache.set("b", "beta", 1000, 500);
cache.set("c", "gamma", 1000, 500);

if (cache.size() !== 2) {
  throw new Error(`Expected size 2 after eviction, got ${cache.size()}`);
}
if (cache.get("a", 1100) !== undefined) {
  throw new Error("Expected oldest key 'a' to be evicted");
}
if (cache.get("b", 1500) !== undefined) {
  throw new Error("Expected key 'b' to be expired at exact expiresAt (1500)");
}
if (cache.get("c", 1499) !== "gamma") {
  throw new Error("Expected key 'c' to still be valid at 1499");
}
console.log("TS_CACHE_OK");
"#
                .to_string(),
                is_test: true,
            },
        ],
        verification: EvalVerification::Command {
            command_template: "{ts_run:test.ts}".to_string(),
            timeout_secs: 20,
        },
    }
}

fn java_bugfix_range() -> EvalTask {
    EvalTask {
        id: "java-bugfix-range".to_string(),
        title: "Fix Java interval merger sorting and touching-boundary logic".to_string(),
        language: EvalLanguage::Java,
        category: EvalCategory::BugFix,
        prompt: "Fix `IntervalMerger.java` so `merge(int[][] intervals)` handles unsorted input intervals and merges overlapping OR touching intervals (`next[0] <= current[1]`), returning the merged intervals sorted by start. Verify with `javac IntervalMerger.java IntervalMergerTest.java && java IntervalMergerTest`.".to_string(),
        files: vec![
            TaskFile {
                path: "IntervalMerger.java".to_string(),
                content: r#"import java.util.ArrayList;
import java.util.List;

public class IntervalMerger {
    public static int[][] merge(int[][] intervals) {
        if (intervals == null || intervals.length == 0) {
            return new int[0][];
        }
        // Bug 1: does not sort intervals by start coordinate
        List<int[]> merged = new ArrayList<>();
        int[] current = new int[] { intervals[0][0], intervals[0][1] };
        merged.add(current);

        for (int i = 1; i < intervals.length; i++) {
            int[] next = intervals[i];
            // Bug 2: uses `<` instead of `<=`, failing to merge touching intervals like [1,3] and [3,5]
            if (next[0] < current[1]) {
                current[1] = Math.max(current[1], next[1]);
            } else {
                current = new int[] { next[0], next[1] };
                merged.add(current);
            }
        }
        return merged.toArray(new int[0][]);
    }
}
"#
                .to_string(),
                is_test: false,
            },
            TaskFile {
                path: "IntervalMergerTest.java".to_string(),
                content: r#"import java.util.Arrays;

public class IntervalMergerTest {
    public static void main(String[] args) {
        int[][] input = new int[][] { { 5, 7 }, { 1, 3 }, { 3, 5 }, { 10, 12 } };
        int[][] actual = IntervalMerger.merge(input);
        int[][] expected = new int[][] { { 1, 7 }, { 10, 12 } };
        if (!Arrays.deepEquals(actual, expected)) {
            throw new AssertionError("Expected " + Arrays.deepToString(expected)
                + " but got " + Arrays.deepToString(actual));
        }
        int[][] empty = IntervalMerger.merge(new int[0][]);
        if (empty.length != 0) {
            throw new AssertionError("Expected empty result");
        }
        System.out.println("JAVA_RANGE_OK");
    }
}
"#
                .to_string(),
                is_test: true,
            },
        ],
        verification: EvalVerification::Command {
            command_template:
                "javac IntervalMerger.java IntervalMergerTest.java && java IntervalMergerTest"
                    .to_string(),
            timeout_secs: 30,
        },
    }
}

fn java_plan_gateway() -> EvalTask {
    EvalTask {
        id: "java-plan-gateway".to_string(),
        title: "Read-only structured plan for Java API gateway rate limiting".to_string(),
        language: EvalLanguage::Java,
        category: EvalCategory::PlanReview,
        prompt: "Produce a concise, read-only implementation plan to add per-client token-bucket rate limiting to `ApiGateway.java`, reading the limit from `GatewayConfig.java` and returning HTTP 429 when exceeded. Include `## Summary`, numbered `## Steps` referencing real workspace files, `## Affected Files`, `## Risks`, and `## Verification`. Do NOT modify any files.".to_string(),
        files: vec![
            TaskFile {
                path: "GatewayConfig.java".to_string(),
                content: r#"public class GatewayConfig {
    private final int port;
    private final int timeoutMs;

    public GatewayConfig(int port, int timeoutMs) {
        this.port = port;
        this.timeoutMs = timeoutMs;
    }

    public int getPort() { return port; }
    public int getTimeoutMs() { return timeoutMs; }
}
"#
                .to_string(),
                is_test: false,
            },
            TaskFile {
                path: "ApiGateway.java".to_string(),
                content: r#"public class ApiGateway {
    private final GatewayConfig config;

    public ApiGateway(GatewayConfig config) {
        this.config = config;
    }

    public int handleRequest(String clientId, String path) {
        if (path == null || path.isEmpty()) {
            return 400;
        }
        return 200;
    }

    public GatewayConfig getConfig() {
        return config;
    }
}
"#
                .to_string(),
                is_test: false,
            },
        ],
        verification: EvalVerification::StructuredOutput {
            kind: PlanReviewKind::Plan,
            review_paths: Vec::new(),
            min_structured_items: 2,
            required_term_groups: vec![
                vec!["ApiGateway.java".to_string()],
                vec!["GatewayConfig.java".to_string()],
                vec!["429".to_string(), "rate".to_string(), "bucket".to_string()],
            ],
            require_read_only: true,
        },
    }
}
