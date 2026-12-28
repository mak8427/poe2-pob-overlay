//! Isolated OS & platform abstraction layer (`pdx-tools` sibling module style).
//!
//! Pure Rust with zero `gtk4`, `glib`, or external error-crate dependencies. Quarantines all OS/FFI
//! `unsafe` behind safe RAII handles and audited leaf helpers.

pub mod fs;
pub mod fs_lock;
pub mod memory;
pub mod process;
pub mod time;

pub use fs::{
    AtomicWriteOptions, atomic_write_file, atomic_write_file_with, next_unique_id,
    unique_sibling_tmp_path,
};
pub use fs_lock::FileLock;
pub use memory::{configure_glibc_allocator, trim_process_heap};

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs as std_fs;
    use std::path::PathBuf;

    fn test_temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "poe2_platform_{tag}_{}_{}",
            std::process::id(),
            next_unique_id()
        ));
        std_fs::create_dir_all(&dir).expect("create platform test temp dir");
        dir
    }

    #[test]
    fn file_lock_acquire_contention_and_drop_release() {
        let dir = test_temp_dir("flock");
        let target = dir.join("config.toml");
        assert_eq!(
            FileLock::lock_path_for(&target),
            dir.join("config.toml.lock")
        );

        let lock1 = FileLock::acquire(&target).expect("acquire initial exclusive lock");
        #[cfg(unix)]
        {
            let contended = FileLock::try_acquire(&target)
                .expect("non-blocking probe should not error while contended");
            assert!(
                contended.is_none(),
                "second try_acquire must observe contention while lock1 is held"
            );
        }

        drop(lock1);

        let lock2 = FileLock::try_acquire(&target)
            .expect("try_acquire after drop should succeed")
            .expect("lock must be released immediately on Drop");
        drop(lock2);

        let _ = std_fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_write_file_with_modes_permissions_and_error_cleanup() {
        let dir = test_temp_dir("atomic_fs");

        // 1. DEFAULT (durable)
        let default_path = dir.join("nested_default").join("guide.json");
        atomic_write_file(&default_path, b"{\"ok\":true}").expect("default atomic write");
        assert_eq!(std_fs::read(&default_path).unwrap(), b"{\"ok\":true}");

        // 2. PRIVATE (durable + 0o600 file + 0o700 newly created parent dir on Unix)
        let private_dir = dir.join("nested_private");
        let private_path = private_dir.join("wallet.json");
        atomic_write_file_with(&private_path, b"secret-token", AtomicWriteOptions::PRIVATE)
            .expect("private atomic write");
        assert_eq!(std_fs::read(&private_path).unwrap(), b"secret-token");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let fmode = std_fs::metadata(&private_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            let dmode = std_fs::metadata(&private_dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(fmode, 0o600, "PRIVATE file must have 0600 permissions");
            assert_eq!(
                dmode, 0o700,
                "PRIVATE parent dir must have 0700 permissions"
            );
        }

        // 3. CACHE (fast non-fsync overwrite)
        let cache_path = dir.join("nested_cache").join("economy.json");
        atomic_write_file_with(&cache_path, b"v1", AtomicWriteOptions::CACHE)
            .expect("cache write v1");
        atomic_write_file_with(&cache_path, b"v2-updated", AtomicWriteOptions::CACHE)
            .expect("cache write v2");
        assert_eq!(std_fs::read(&cache_path).unwrap(), b"v2-updated");

        // 4. Error cleanup: renaming a regular file over an existing directory fails
        //    and must leave zero stray `.tmp.*` sibling files behind.
        let blocked_dir = dir.join("target_is_dir");
        std_fs::create_dir_all(&blocked_dir).unwrap();
        let err = atomic_write_file_with(&blocked_dir, b"nope", AtomicWriteOptions::DEFAULT);
        assert!(
            err.is_err(),
            "atomic write onto an existing directory must fail"
        );
        let stray_tmps: Vec<_> = std_fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(
            stray_tmps.is_empty(),
            "failed atomic write must remove its sibling temp file; found {stray_tmps:?}"
        );

        let _ = std_fs::remove_dir_all(&dir);
    }

    #[test]
    fn time_days_from_civil_and_local_utc_round_trip() {
        assert_eq!(time::days_from_civil(1970, 1, 1), 0);
        assert_eq!(time::days_from_civil(1970, 1, 2), 1);
        assert_eq!(time::days_from_civil(1969, 12, 31), -1);
        assert_eq!(time::days_from_civil(2024, 2, 29), 19_782);
        assert_eq!(time::days_from_civil(2024, 3, 1), 19_783);

        // Out-of-range inputs rejected
        assert_eq!(
            time::local_civil_to_utc_epoch(1969, 12, 31, 23, 59, 59),
            None
        );
        assert_eq!(time::local_civil_to_utc_epoch(2025, 13, 1, 0, 0, 0), None);
        assert_eq!(time::local_civil_to_utc_epoch(2025, 6, 15, 24, 0, 0), None);

        let now = time::now_epoch_secs();
        assert!(now > 1_700_000_000);
        let (y, m, d, hh, mm, ss) =
            time::utc_epoch_to_local_civil(now).expect("utc_epoch_to_local_civil for now");
        let round_trip = time::local_civil_to_utc_epoch(y, m, d, hh, mm, ss)
            .expect("local_civil_to_utc_epoch round-trip");
        assert_eq!(
            round_trip, now,
            "local_civil_to_utc_epoch(utc_epoch_to_local_civil(now)) must round-trip exactly"
        );
    }

    #[test]
    fn pidfd_open_self_and_process_handle_lifecycle() {
        assert_eq!(
            process::PidFd::open(0).unwrap_err(),
            process::PidFdOpenError::InvalidPid
        );

        let self_pid = std::process::id();
        match process::PidFd::open(self_pid) {
            Ok(self_fd) => {
                // Live Linux kernel >= 5.3: verify wake_fd wakeup + child SIGKILL + wait_exit.
                #[cfg(target_os = "linux")]
                {
                    use std::io::Write;
                    use std::os::fd::AsFd;
                    use std::process::{Command, Stdio};

                    let (rx, mut tx) = std::io::pipe().expect("create wake pipe");
                    tx.write_all(&[1]).expect("write wake byte");
                    assert_eq!(
                        self_fd.wait_exit(Some(rx.as_fd())),
                        process::PidWaitOutcome::Woken,
                        "wait_exit must return Woken immediately when wake_fd is readable"
                    );

                    let mut child = Command::new("sleep")
                        .arg("30")
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()
                        .expect("spawn sleep child");
                    let handle = process::ProcessHandle::for_pid(child.id());
                    assert_eq!(handle.pid(), child.id());
                    let watch_fd = process::PidFd::open(child.id()).expect("open child pidfd");

                    assert!(
                        handle.send_sigkill(),
                        "ProcessHandle::send_sigkill must kill live child"
                    );
                    assert_eq!(
                        watch_fd.wait_exit(None),
                        process::PidWaitOutcome::Exited,
                        "wait_exit must report Exited after SIGKILL"
                    );
                    let status = child.wait().expect("reap killed child");
                    assert!(!status.success());
                    assert!(
                        !handle.send_sigkill(),
                        "send_sigkill must fail (ESRCH) once child is reaped"
                    );
                }
            }
            Err(process::PidFdOpenError::Unsupported) => {
                // Acceptable on non-Linux or pre-5.3 kernels.
            }
            Err(other) => panic!("unexpected PidFd::open(self) error: {other}"),
        }

        // PID <= 1 must never be signalled.
        let init_handle = process::ProcessHandle::for_pid(1);
        assert_eq!(init_handle.pid(), 1);
        assert!(!init_handle.send_sigkill());
    }
}
