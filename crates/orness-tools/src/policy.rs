use std::path::{Component, Path, PathBuf};

use orness_core::{OrnessError, Result};

/// Workspace-checked path resolved to both its canonical absolute path and relative path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPath {
    pub absolute: PathBuf,
    pub relative: PathBuf,
}

impl ResolvedPath {
    /// Formats the workspace-relative path using forward slashes (`"."` for the workspace root).
    pub fn relative_display(&self) -> String {
        display_relative(&self.relative)
    }
}

/// Formats any relative path using forward slashes, mapping empty paths to `"."`.
pub fn display_relative(relative: &Path) -> String {
    if relative.as_os_str().is_empty() {
        return ".".to_string();
    }
    let parts: Vec<String> = relative
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
}

/// Enforces canonical workspace boundaries, symlink escape rejection, and sensitive file exclusions.
#[derive(Debug, Clone)]
pub struct WorkspacePolicy {
    root: PathBuf,
}

impl WorkspacePolicy {
    /// Constructs a policy rooted at `root`, canonicalizing it and verifying it is a directory.
    pub fn new(root: impl AsRef<Path>) -> Result<Self> {
        let raw = root.as_ref();
        let canonical = std::fs::canonicalize(raw).map_err(|source| OrnessError::Io {
            path: raw.to_path_buf(),
            source,
        })?;
        if !canonical.is_dir() {
            return Err(OrnessError::WorkspaceBoundary {
                path: canonical,
                reason: "workspace root must be a directory".to_string(),
            });
        }
        Ok(Self { root: canonical })
    }

    /// Returns the canonical workspace root directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolves a user- or model-supplied path to an existing non-sensitive path inside the workspace.
    pub fn resolve_existing_path(&self, raw: &str) -> Result<ResolvedPath> {
        if raw.contains('\0') {
            return Err(OrnessError::WorkspaceBoundary {
                path: PathBuf::from(raw),
                reason: "path contains NUL byte".to_string(),
            });
        }

        let trimmed = raw.trim();
        let candidate = if trimmed.is_empty() || trimmed == "." {
            self.root.clone()
        } else {
            let supplied = Path::new(trimmed);
            if supplied.is_absolute() {
                supplied.to_path_buf()
            } else {
                self.root.join(supplied)
            }
        };

        // Lexical containment check FIRST so traversal attempts are rejected as boundary
        // violations even when the outside target does not exist.
        let normalized = normalize_lexical(&candidate);
        if !normalized.starts_with(&self.root) {
            return Err(OrnessError::WorkspaceBoundary {
                path: PathBuf::from(raw),
                reason: "path escapes workspace root".to_string(),
            });
        }

        // If the target itself does not exist, still walk existing ancestors to catch symlinked
        // directory escapes before reporting NotFound.
        if std::fs::symlink_metadata(&candidate).is_err() {
            let mut ancestor = candidate.parent();
            while let Some(dir) = ancestor {
                if let Ok(canon_dir) = std::fs::canonicalize(dir) {
                    if !canon_dir.starts_with(&self.root) {
                        return Err(OrnessError::WorkspaceBoundary {
                            path: PathBuf::from(raw),
                            reason: "path traverses symlink outside workspace root".to_string(),
                        });
                    }
                    break;
                }
                if dir == self.root {
                    break;
                }
                ancestor = dir.parent();
            }

            if let Ok(rel) = normalized.strip_prefix(&self.root)
                && self.is_sensitive(rel)
            {
                return Err(OrnessError::WorkspaceBoundary {
                    path: PathBuf::from(raw),
                    reason: "access to sensitive file or directory is blocked".to_string(),
                });
            }

            return Err(OrnessError::Io {
                path: PathBuf::from(raw),
                source: std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "path does not exist inside workspace",
                ),
            });
        }

        let canonical = std::fs::canonicalize(&candidate).map_err(|source| OrnessError::Io {
            path: PathBuf::from(raw),
            source,
        })?;
        if !canonical.starts_with(&self.root) {
            return Err(OrnessError::WorkspaceBoundary {
                path: PathBuf::from(raw),
                reason: "resolved symlink escapes workspace root".to_string(),
            });
        }

        let relative = canonical
            .strip_prefix(&self.root)
            .map_err(|_| OrnessError::WorkspaceBoundary {
                path: PathBuf::from(raw),
                reason: "resolved path is outside workspace root".to_string(),
            })?
            .to_path_buf();

        if self.is_sensitive(&relative) {
            return Err(OrnessError::WorkspaceBoundary {
                path: relative,
                reason: "access to sensitive file or directory is blocked".to_string(),
            });
        }

        Ok(ResolvedPath {
            absolute: canonical,
            relative,
        })
    }

    /// Returns `true` when a workspace-relative path refers to credentials, keys, or VCS internals.
    pub fn is_sensitive(&self, relative: &Path) -> bool {
        let components: Vec<String> = relative
            .components()
            .filter_map(|c| match c {
                Component::Normal(s) => Some(s.to_string_lossy().to_ascii_lowercase()),
                _ => None,
            })
            .collect();

        if components.is_empty() {
            return false;
        }

        // Block sensitive directories anywhere in the workspace tree.
        if components
            .iter()
            .any(|c| matches!(c.as_str(), ".git" | ".ssh" | ".aws"))
        {
            return true;
        }

        let Some(name) = components.last() else {
            return false;
        };

        // Explicitly allow non-secret example/template env files.
        if matches!(
            name.as_str(),
            ".env.example" | ".env.sample" | ".env.template"
        ) {
            return false;
        }

        if name == ".env" || name.starts_with(".env.") {
            return true;
        }

        if matches!(
            name.as_str(),
            "id_rsa"
                | "id_ed25519"
                | "id_ecdsa"
                | "id_dsa"
                | ".npmrc"
                | ".pypirc"
                | ".netrc"
                | "credentials.json"
                | "secrets.toml"
                | "secrets.yaml"
                | "secrets.yml"
                | "secrets.json"
        ) || name.starts_with("id_rsa.")
            || name.starts_with("id_ed25519.")
        {
            return true;
        }

        matches!(
            Path::new(name)
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase)
                .as_deref(),
            Some("pem" | "key" | "p12" | "pfx" | "jks" | "kdbx" | "keystore")
        )
    }

    /// Validates a filesystem walk entry and returns its workspace-relative path if safe to expose.
    ///
    /// Rejects entries outside the workspace root, `.git`, sensitive files, and symlinks that are
    /// broken or resolve outside the workspace or to sensitive targets.
    pub fn is_safe_walk_entry(&self, path: &Path) -> Option<PathBuf> {
        let meta = std::fs::symlink_metadata(path).ok()?;
        let canonical_parent = path
            .parent()
            .and_then(|p| std::fs::canonicalize(p).ok())
            .unwrap_or_else(|| self.root.clone());
        let file_name = path.file_name()?;
        let normalized_path = canonical_parent.join(file_name);

        let relative = if meta.file_type().is_symlink() {
            let canonical = std::fs::canonicalize(path).ok()?;
            if !canonical.starts_with(&self.root) {
                return None;
            }
            let target_rel = canonical.strip_prefix(&self.root).ok()?.to_path_buf();
            if self.is_sensitive(&target_rel) {
                return None;
            }
            let link_rel = normalized_path.strip_prefix(&self.root).ok()?.to_path_buf();
            if self.is_sensitive(&link_rel) {
                return None;
            }
            link_rel
        } else {
            let rel = normalized_path.strip_prefix(&self.root).ok()?.to_path_buf();
            if self.is_sensitive(&rel) {
                return None;
            }
            rel
        };

        Some(relative)
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(component.as_os_str());
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    normalized
}
