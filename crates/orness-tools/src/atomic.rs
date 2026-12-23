use std::io::Write;
use std::path::Path;

use orness_core::{OrnessError, Result};
use tempfile::NamedTempFile;

/// Atomically writes UTF-8 text to `target` via same-directory temp file, flush, fsync, and rename.
///
/// When overwriting an existing file on Unix, preserves the previous file permissions.
pub fn atomic_write_string(target: &Path, content: &str) -> Result<()> {
    let parent = target.parent().ok_or_else(|| OrnessError::Io {
        path: target.to_path_buf(),
        source: std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "target path has no parent directory",
        ),
    })?;

    let existing_perms = std::fs::metadata(target).ok().map(|m| m.permissions());

    let mut tmp = NamedTempFile::new_in(parent).map_err(|source| OrnessError::Io {
        path: parent.to_path_buf(),
        source,
    })?;
    tmp.write_all(content.as_bytes())
        .map_err(|source| OrnessError::Io {
            path: tmp.path().to_path_buf(),
            source,
        })?;
    tmp.flush().map_err(|source| OrnessError::Io {
        path: tmp.path().to_path_buf(),
        source,
    })?;
    tmp.as_file().sync_all().map_err(|source| OrnessError::Io {
        path: tmp.path().to_path_buf(),
        source,
    })?;

    if let Some(perms) = existing_perms {
        let _ = std::fs::set_permissions(tmp.path(), perms);
    }

    tmp.persist(target).map_err(|err| OrnessError::Io {
        path: target.to_path_buf(),
        source: err.error,
    })?;
    Ok(())
}
