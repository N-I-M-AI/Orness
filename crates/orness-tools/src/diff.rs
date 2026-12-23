use orness_core::truncate_utf8_bytes;
use orness_security::SecretRedactor;
use serde::{Deserialize, Serialize};
use similar::TextDiff;

/// Structured, secret-redacted unified diff preview generated before applying a mutation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffPreview {
    pub path: String,
    pub unified_diff: String,
    pub additions: usize,
    pub deletions: usize,
    pub is_new_file: bool,
    pub is_deleted: bool,
    pub truncated: bool,
}

/// Generates a bounded, secret-redacted unified diff between `old` and `new`.
pub fn generate_unified_diff(
    rel_path: &str,
    old: &str,
    new: &str,
    is_new_file: bool,
    is_deleted: bool,
    redactor: &SecretRedactor,
    max_bytes: usize,
) -> DiffPreview {
    let old_header = if is_new_file {
        "/dev/null".to_string()
    } else {
        format!("a/{rel_path}")
    };
    let new_header = if is_deleted {
        "/dev/null".to_string()
    } else {
        format!("b/{rel_path}")
    };

    let diff = TextDiff::from_lines(old, new);
    let mut raw_buf = Vec::new();
    let _ = diff
        .unified_diff()
        .context_radius(3)
        .header(&old_header, &new_header)
        .missing_newline_hint(true)
        .to_writer(&mut raw_buf);
    let raw_text = String::from_utf8_lossy(&raw_buf);

    let mut additions = 0_usize;
    let mut deletions = 0_usize;
    for line in raw_text.lines() {
        if line.starts_with("+++") || line.starts_with("---") || line.starts_with("@@") {
            continue;
        }
        if line.starts_with('+') {
            additions = additions.saturating_add(1);
        } else if line.starts_with('-') {
            deletions = deletions.saturating_add(1);
        }
    }

    let redacted = redactor.redact(&raw_text);
    let (bounded, truncated) = truncate_utf8_bytes(&redacted, max_bytes.max(256));

    DiffPreview {
        path: rel_path.to_string(),
        unified_diff: bounded,
        additions,
        deletions,
        is_new_file,
        is_deleted,
        truncated,
    }
}
