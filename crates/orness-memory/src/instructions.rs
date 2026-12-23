use std::io::ErrorKind;

use orness_core::{OrnessError, Result, estimate_tokens, truncate_utf8_bytes};
use orness_security::{SecretRedactor, WorkspacePolicy};
use serde::{Deserialize, Serialize};

const CANDIDATE_PATHS: &[&str] = &["ORNESS.md", ".orness/ORNESS.md"];

/// Bounded, secret-redacted workspace instructions discovered from `ORNESS.md`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceInstructions {
    /// Workspace-relative path (e.g. `ORNESS.md` or `.orness/ORNESS.md`).
    pub path: String,
    pub content: String,
    pub estimated_tokens: u32,
    pub truncated: bool,
    pub redacted_count: usize,
}

/// Discovers and loads `ORNESS.md` (or `.orness/ORNESS.md`) strictly through [`WorkspacePolicy`],
/// redacting secrets and bounding the loaded text to `max_tokens` so it cannot overflow small
/// 4,096-token prompt budgets.
pub fn load_workspace_instructions(
    policy: &WorkspacePolicy,
    max_tokens: u32,
) -> Result<Option<WorkspaceInstructions>> {
    if max_tokens == 0 {
        return Ok(None);
    }

    let mut resolved = None;
    for candidate in CANDIDATE_PATHS {
        match policy.resolve_existing_path(candidate) {
            Ok(path) if path.absolute.is_file() => {
                resolved = Some(path);
                break;
            }
            Ok(_) => continue,
            Err(OrnessError::Io { source, .. }) if source.kind() == ErrorKind::NotFound => {
                continue;
            }
            Err(err) => return Err(err),
        }
    }

    let Some(found) = resolved else {
        return Ok(None);
    };

    let raw = std::fs::read_to_string(&found.absolute).map_err(|source| OrnessError::Io {
        path: found.relative.clone(),
        source,
    })?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }

    let redactor = SecretRedactor::new();
    let (redacted, redacted_count) = redactor.redact_with_count(trimmed);

    let mut content = redacted;
    let mut truncated = false;
    let mut byte_cap = (max_tokens as usize).saturating_mul(4).max(32);

    while estimate_tokens(&content) > max_tokens && byte_cap >= 16 {
        let (cut, was_cut) = truncate_utf8_bytes(&content, byte_cap);
        content = cut;
        truncated = truncated || was_cut;
        if estimate_tokens(&content) <= max_tokens {
            break;
        }
        byte_cap = byte_cap.saturating_mul(3) / 4;
    }

    let estimated_tokens = estimate_tokens(&content);
    Ok(Some(WorkspaceInstructions {
        path: found.relative_display(),
        content,
        estimated_tokens,
        truncated,
        redacted_count,
    }))
}

/// Wraps loaded [`WorkspaceInstructions`] in a compact prompt block.
pub fn format_instructions_block(instructions: &WorkspaceInstructions) -> String {
    format!(
        "Workspace instructions ({}):\n{}",
        instructions.path, instructions.content
    )
}
