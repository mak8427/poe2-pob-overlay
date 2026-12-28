//! Atomic sibling-temp-file writers and process-unique temporary path helpers.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static UNIQUE_ID_SEQ: AtomicU64 = AtomicU64::new(1);

/// Controls durability, permissions, and parent-directory creation for [`atomic_write_file_with`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtomicWriteOptions {
    /// Call `File::sync_all()` before renaming the temp file into place.
    pub durable: bool,
    /// Enforce owner-only permissions (`0o600` file, `0o700` newly created parents on Unix).
    pub owner_only: bool,
    /// Create missing parent directories before creating the sibling temp file.
    pub create_parents: bool,
}

impl AtomicWriteOptions {
    /// Durable user config/guide persistence (`sync_all`, default umask permissions, create parents).
    pub const DEFAULT: Self = Self {
        durable: true,
        owner_only: false,
        create_parents: true,
    };

    /// Durable private persistence (`sync_all`, `0o600` file + `0o700` new parents on Unix).
    pub const PRIVATE: Self = Self {
        durable: true,
        owner_only: true,
        create_parents: true,
    };

    /// Fast rebuildable cache/state writes (no `sync_all`, default umask, create parents).
    pub const CACHE: Self = Self {
        durable: false,
        owner_only: false,
        create_parents: true,
    };
}

impl Default for AtomicWriteOptions {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Returns a monotonically increasing process-unique identifier for temp files and test paths.
pub fn next_unique_id() -> u64 {
    UNIQUE_ID_SEQ.fetch_add(1, Ordering::Relaxed)
}

/// Generates a hidden sibling temp path (`.<stem>.tmp.<pid>.<seq>`) in `target`'s directory.
pub fn unique_sibling_tmp_path(target: &Path, fallback_stem: &str) -> PathBuf {
    let seq = next_unique_id();
    let stem = target
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or(fallback_stem);
    let tmp_name = format!(".{stem}.tmp.{}.{seq}", std::process::id());
    target.with_file_name(tmp_name)
}

/// Atomically writes `bytes` to `path` using [`AtomicWriteOptions::DEFAULT`].
pub fn atomic_write_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_file_with(path, bytes, AtomicWriteOptions::DEFAULT)
}

/// Atomically writes `bytes` to `path` via an exclusively created sibling temp file and rename.
/// Always cleans up the temp file if permissions, writing, fsync, or renaming fail.
pub fn atomic_write_file_with(
    path: &Path,
    bytes: &[u8],
    opts: AtomicWriteOptions,
) -> io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        #[cfg(unix)]
        let parent_existed = parent.symlink_metadata().is_ok();

        if opts.create_parents {
            #[cfg(unix)]
            if opts.owner_only {
                use std::os::unix::fs::DirBuilderExt;
                fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(parent)?;
            } else {
                fs::create_dir_all(parent)?;
            }
            #[cfg(not(unix))]
            {
                fs::create_dir_all(parent)?;
            }
        }

        // Tighten newly created parent dirs and pre-existing app-owned `poe2-pob-overlay*`
        // directories to `0o700` without touching shared system directories like `/tmp`.
        #[cfg(unix)]
        if opts.owner_only {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            let is_app_dir = parent
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("poe2-pob-overlay"));
            let created_now = opts.create_parents && !parent_existed;
            if (created_now || is_app_dir)
                && let Ok(meta) = fs::symlink_metadata(parent)
                && meta.file_type().is_dir()
                && meta.uid() == crate::platform::process::current_euid()
                && (meta.permissions().mode() & 0o777) != 0o700
            {
                fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
            }
        }
    }

    let tmp_path = unique_sibling_tmp_path(path, "file");
    let mut open_opts = OpenOptions::new();
    open_opts.write(true).create_new(true);
    #[cfg(unix)]
    if opts.owner_only {
        use std::os::unix::fs::OpenOptionsExt;
        open_opts.mode(0o600);
    }

    let mut file = open_opts.open(&tmp_path)?;

    // Enforce 0600 explicitly on the open fd regardless of process umask (avoids path TOCTOU).
    #[cfg(unix)]
    if opts.owner_only {
        use std::os::unix::fs::PermissionsExt;
        if let Err(err) = file.set_permissions(fs::Permissions::from_mode(0o600)) {
            drop(file);
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
    }

    let write_res = file.write_all(bytes).and_then(|()| {
        if opts.durable {
            file.sync_all()
        } else {
            Ok(())
        }
    });
    if let Err(err) = write_res {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    drop(file);

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}
