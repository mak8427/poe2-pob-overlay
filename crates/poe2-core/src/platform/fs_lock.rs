#![deny(unsafe_op_in_unsafe_fn)]

//! Advisory sibling file locking (`flock(2)` on Unix) with RAII unlock on drop.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use std::ffi::c_int;
#[cfg(unix)]
use std::fs::File;
#[cfg(unix)]
use std::os::unix::io::AsRawFd;

#[cfg(unix)]
const LOCK_EX: c_int = 2;
#[cfg(unix)]
const LOCK_NB: c_int = 4;
#[cfg(unix)]
const LOCK_UN: c_int = 8;

#[cfg(unix)]
unsafe extern "C" {
    fn flock(fd: c_int, operation: c_int) -> c_int;
}

/// RAII advisory exclusive lock on `<target>.lock`, releasing automatically on drop.
#[derive(Debug)]
pub struct FileLock {
    #[cfg(unix)]
    file: File,
    #[cfg(not(unix))]
    _private: (),
}

impl FileLock {
    /// Returns the sibling lock-file path (`<filename>.lock`) for `target`.
    pub fn lock_path_for(target: &Path) -> PathBuf {
        let mut lock_name = target
            .file_name()
            .map(|n| n.to_os_string())
            .unwrap_or_else(|| OsString::from("file"));
        lock_name.push(".lock");
        target.with_file_name(lock_name)
    }

    fn open_lock_file(target: &Path) -> io::Result<std::fs::File> {
        if let Some(parent) = target.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let lock_path = Self::lock_path_for(target);
        OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
    }

    /// Acquires an exclusive advisory lock on `<target>.lock`, blocking until available
    /// and retrying across `EINTR`.
    pub fn acquire(target: &Path) -> io::Result<Self> {
        let file = Self::open_lock_file(target)?;
        #[cfg(unix)]
        {
            loop {
                // SAFETY: `file.as_raw_fd()` is a valid open file descriptor owned by `file`.
                let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX) };
                if rc == 0 {
                    return Ok(Self { file });
                }
                let err = io::Error::last_os_error();
                if err.kind() != io::ErrorKind::Interrupted {
                    return Err(err);
                }
            }
        }
        #[cfg(not(unix))]
        {
            let _ = file;
            Ok(Self { _private: () })
        }
    }

    /// Attempts to acquire an exclusive advisory lock on `<target>.lock` without blocking.
    /// Returns `Ok(None)` when another open file description currently holds the lock.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn try_acquire(target: &Path) -> io::Result<Option<Self>> {
        let file = Self::open_lock_file(target)?;
        #[cfg(unix)]
        {
            loop {
                // SAFETY: `file.as_raw_fd()` is a valid open file descriptor owned by `file`.
                let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
                if rc == 0 {
                    return Ok(Some(Self { file }));
                }
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                if err.kind() == io::ErrorKind::WouldBlock {
                    return Ok(None);
                }
                return Err(err);
            }
        }
        #[cfg(not(unix))]
        {
            let _ = file;
            Ok(Some(Self { _private: () }))
        }
    }
}

#[cfg(unix)]
impl Drop for FileLock {
    fn drop(&mut self) {
        // SAFETY: `self.file` remains open until after `flock(LOCK_UN)` returns.
        unsafe {
            let _ = flock(self.file.as_raw_fd(), LOCK_UN);
        }
    }
}
