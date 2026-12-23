use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Parsed working-tree status snapshot returned by `git status --porcelain=v1 -b`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GitStatus {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub staged: Vec<String>,
    pub unstaged: Vec<String>,
    pub untracked: Vec<String>,
    pub conflicted: Vec<String>,
    pub is_clean: bool,
}

/// Request options for `git diff`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitDiffRequest {
    #[serde(default)]
    pub staged: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default = "default_diff_max_bytes")]
    pub max_bytes: usize,
}

fn default_diff_max_bytes() -> usize {
    6_144
}

impl Default for GitDiffRequest {
    fn default() -> Self {
        Self {
            staged: false,
            target_ref: None,
            path: None,
            max_bytes: default_diff_max_bytes(),
        }
    }
}

/// Bounded, secret-redacted output returned by `git diff`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitDiffOutput {
    pub diff: String,
    pub additions: usize,
    pub deletions: usize,
    pub truncated: bool,
    pub redactions: usize,
}

/// Request options for `git log`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitLogRequest {
    #[serde(default = "default_log_limit")]
    pub limit: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_name: Option<String>,
}

fn default_log_limit() -> usize {
    10
}

impl Default for GitLogRequest {
    fn default() -> Self {
        Self {
            limit: default_log_limit(),
            path: None,
            ref_name: None,
        }
    }
}

/// Single commit metadata entry returned by `git log`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitCommitEntry {
    pub hash: String,
    pub short_hash: String,
    pub author: String,
    pub date: String,
    pub subject: String,
}

/// Bounded list of commit entries returned by `git log`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitLogOutput {
    pub entries: Vec<GitCommitEntry>,
}

/// Metadata for a local Git branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitBranchInfo {
    pub name: String,
    pub current: bool,
    pub short_hash: String,
}

/// Operations supported by [`crate::GitClient::branch`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitBranchAction {
    List,
    Create { name: String, checkout: bool },
    Switch { name: String },
    Delete { name: String, force: bool },
}

/// Parameters for creating a controlled commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitCommitRequest {
    pub message: String,
    #[serde(default)]
    pub paths: Vec<String>,
}

/// Result of a completed commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitCommitOutput {
    pub hash: String,
    pub short_hash: String,
    pub message: String,
    pub files: Vec<String>,
}

/// Recorded workspace/Git checkpoint usable for rollback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitCheckpoint {
    pub id: String,
    pub label: String,
    pub head_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stash_hash: Option<String>,
    /// Snapshots of non-sensitive untracked files captured at checkpoint creation time.
    #[serde(default)]
    pub untracked_files: BTreeMap<String, Vec<u8>>,
    pub skipped_untracked: usize,
}

/// Strategy used when restoring a [`GitCheckpoint`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RollbackMode {
    /// Restores tracked files and captured untracked files without rewriting commit history.
    RestoreFiles,
    /// Resets HEAD hard to `checkpoint.head_hash` before restoring dirty state (DESTRUCTIVE).
    HardReset,
}

/// Result of rolling back to a [`GitCheckpoint`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RollbackOutput {
    pub checkpoint_id: String,
    pub mode: RollbackMode,
    pub head_hash: String,
    pub restored_untracked: usize,
}
