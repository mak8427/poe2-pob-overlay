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
#[cfg(unix)]
pub use process::{current_euid, unix_stream_peer_uid};
pub use time::{local_civil_to_utc_epoch_after, local_civil_to_utc_epoch_near};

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

    #[cfg(unix)]
    #[test]
    fn private_atomic_write_tightens_existing_app_parent_dir_only() {
        use std::os::unix::fs::PermissionsExt;

        let root = test_temp_dir("private_parent");
        let app_dir = root.join("poe2-pob-overlay-test");
        std_fs::create_dir_all(&app_dir).unwrap();
        std_fs::set_permissions(&app_dir, std_fs::Permissions::from_mode(0o755)).unwrap();

        let other_dir = root.join("shared_other_dir");
        std_fs::create_dir_all(&other_dir).unwrap();
        std_fs::set_permissions(&other_dir, std_fs::Permissions::from_mode(0o755)).unwrap();

        atomic_write_file_with(
            &app_dir.join("session.json"),
            b"secret",
            AtomicWriteOptions::PRIVATE,
        )
        .expect("write into existing app dir");
        atomic_write_file_with(
            &other_dir.join("session.json"),
            b"secret",
            AtomicWriteOptions::PRIVATE,
        )
        .expect("write into existing non-app dir");

        let app_mode = std_fs::metadata(&app_dir).unwrap().permissions().mode() & 0o777;
        let other_mode = std_fs::metadata(&other_dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            app_mode, 0o700,
            "existing poe2-pob-overlay* dir owned by current_euid must be tightened to 0700"
        );
        assert_eq!(
            other_mode, 0o755,
            "existing non-app directory must not have its permissions modified"
        );
        assert_eq!(
            current_euid(),
            std::os::unix::fs::MetadataExt::uid(&std_fs::metadata(&app_dir).unwrap())
        );

        let _ = std_fs::remove_dir_all(&root);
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
        assert_eq!(
            local_civil_to_utc_epoch_near(1969, 12, 31, 23, 59, 59, 0),
            None
        );
        assert_eq!(
            local_civil_to_utc_epoch_near(2025, 13, 1, 0, 0, 0, 1_700_000_000),
            None
        );

        let now = time::now_epoch_secs();
        assert!(now > 1_700_000_000);
        let (y, m, d, hh, mm, ss) =
            time::utc_epoch_to_local_civil(now).expect("utc_epoch_to_local_civil for now");
        let round_trip = local_civil_to_utc_epoch_near(y, m, d, hh, mm, ss, now)
            .expect("local_civil_to_utc_epoch_near round-trip");
        assert_eq!(
            round_trip, now,
            "local_civil_to_utc_epoch_near(utc_epoch_to_local_civil(now), now) must round-trip exactly"
        );

        // Sweep every hour of 2024 (including any local DST fall-back repeated hour) to verify
        // `local_civil_to_utc_epoch_near` disambiguates repeated civil hours via `ref_epoch`.
        let jan1_2024: u64 = 1_704_067_200;
        for h in 0..8784u64 {
            let epoch = jan1_2024 + h * 3600 + 1800;
            let (yy, mm, dd, hr, mn, sc) =
                time::utc_epoch_to_local_civil(epoch).expect("utc_epoch_to_local_civil 2024");
            let recovered = local_civil_to_utc_epoch_near(yy, mm, dd, hr, mn, sc, epoch + 60)
                .expect("local_civil_to_utc_epoch_near 2024");
            assert_eq!(
                recovered, epoch,
                "failed to disambiguate {yy:04}-{mm:02}-{dd:02} {hr:02}:{mn:02}:{sc:02} near {epoch}"
            );
        }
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

        #[cfg(unix)]
        {
            let (a, b) = std::os::unix::net::UnixStream::pair().expect("UnixStream::pair");
            let me = current_euid();
            assert_eq!(unix_stream_peer_uid(&a), Some(me));
            assert_eq!(unix_stream_peer_uid(&b), Some(me));
        }
    }
}
