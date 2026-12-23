use std::fmt;

use orness_core::{OrnessError, Result};
use orness_security::WorkspacePolicy;
use serde::{Deserialize, Serialize};

use crate::atomic::atomic_write_string;

const MAX_UNDO_RECORDS: usize = 64;

/// Type of file mutation recorded in [`UndoHistory`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EditOperation {
    Edit,
    Create,
    Overwrite,
    Delete,
}

impl fmt::Display for EditOperation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Edit => f.write_str("edit"),
            Self::Create => f.write_str("create"),
            Self::Overwrite => f.write_str("overwrite"),
            Self::Delete => f.write_str("delete"),
        }
    }
}

/// Snapshot of a single in-session file mutation enabling targeted undo/rollback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoRecord {
    pub id: u64,
    pub path: String,
    pub operation: EditOperation,
    /// `None` when the file did not exist before a `Create` operation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_content: Option<String>,
    /// `None` when the file was removed by a `Delete` operation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_content: Option<String>,
    pub unified_diff: String,
}

/// Result of undoing the latest recorded file mutation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoOutcome {
    pub record_id: u64,
    pub path: String,
    pub operation: EditOperation,
    pub restored: String,
}

/// Bounded in-session stack of file mutation snapshots for `/undo` and `/diff`.
#[derive(Debug, Default)]
pub struct UndoHistory {
    records: Vec<UndoRecord>,
    next_id: u64,
}

impl UndoHistory {
    /// Creates an empty undo stack.
    pub fn new() -> Self {
        Self {
            records: Vec::new(),
            next_id: 1,
        }
    }

    /// Pushes a mutation record, evicting the oldest entry if the cap is exceeded.
    pub fn push(
        &mut self,
        path: String,
        operation: EditOperation,
        previous_content: Option<String>,
        new_content: Option<String>,
        unified_diff: String,
    ) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        if self.records.len() >= MAX_UNDO_RECORDS {
            self.records.remove(0);
        }
        self.records.push(UndoRecord {
            id,
            path,
            operation,
            previous_content,
            new_content,
            unified_diff,
        });
        id
    }

    /// Returns all retained records oldest-first.
    pub fn records(&self) -> &[UndoRecord] {
        &self.records
    }

    /// Returns the most recent record, if any.
    pub fn latest(&self) -> Option<&UndoRecord> {
        self.records.last()
    }

    /// Concatenates the redacted unified diffs of all retained records in order.
    pub fn combined_diff(&self) -> String {
        self.records
            .iter()
            .map(|r| r.unified_diff.trim_end())
            .filter(|d| !d.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// Reverts the most recent recorded mutation after re-validating its path via `policy`.
    pub fn undo_last(&mut self, policy: &WorkspacePolicy) -> Result<UndoOutcome> {
        let Some(record) = self.records.pop() else {
            return Err(OrnessError::InvalidArgument(
                "no in-session edits available to undo".to_string(),
            ));
        };

        let resolved = match policy.resolve_writable_path(&record.path) {
            Ok(p) => p,
            Err(err) => {
                // Keep record intact when undo fails validation so state isn't lost.
                self.records.push(record);
                return Err(err);
            }
        };

        let restored = match &record.previous_content {
            Some(prev) => {
                if let Some(parent) = resolved.absolute.parent() {
                    if !parent.exists() {
                        if let Err(source) = std::fs::create_dir_all(parent) {
                            let path = parent.to_path_buf();
                            self.records.push(record);
                            return Err(OrnessError::Io { path, source });
                        }
                    }
                }
                if let Err(err) = atomic_write_string(&resolved.absolute, prev) {
                    self.records.push(record);
                    return Err(err);
                }
                match record.operation {
                    EditOperation::Delete => "recreated deleted file".to_string(),
                    _ => "restored previous contents".to_string(),
                }
            }
            None => {
                if resolved.absolute.exists() {
                    if let Err(source) = std::fs::remove_file(&resolved.absolute) {
                        let path = resolved.absolute;
                        self.records.push(record);
                        return Err(OrnessError::Io { path, source });
                    }
                }
                "removed newly created file".to_string()
            }
        };

        Ok(UndoOutcome {
            record_id: record.id,
            path: record.path,
            operation: record.operation,
            restored,
        })
    }
}
