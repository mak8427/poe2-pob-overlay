#![deny(unsafe_op_in_unsafe_fn)]

//! PID-reuse-safe Linux `pidfd` process handles, exit waiting, and emergency `SIGKILL`.

use std::fmt;

/// Error returned by [`PidFd::open`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PidFdOpenError {
    /// Target process no longer exists (`ESRCH`).
    Exited,
    /// PID is 0 or outside the platform `pid_t` range.
    InvalidPid,
    /// `pidfd_open(2)` is unsupported on this OS/kernel or unavailable (`ENOSYS`, `EPERM`, etc.).
    Unsupported,
}

impl fmt::Display for PidFdOpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exited => f.write_str("process already exited"),
            Self::InvalidPid => f.write_str("invalid PID"),
            Self::Unsupported => f.write_str("pidfd_open is unsupported"),
        }
    }
}

impl std::error::Error for PidFdOpenError {}

/// Result of waiting for a [`PidFd`] to become readable via `poll(2)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PidWaitOutcome {
    /// The watched process exited.
    Exited,
    /// The optional wake file descriptor became readable before the process exited.
    Woken,
    /// Polling failed or `pidfd` waiting is unsupported on this platform.
    Unsupported,
}

/// Owned Linux `pidfd` (`O_CLOEXEC`) that closes automatically on drop with zero fd leaks.
#[derive(Debug)]
pub struct PidFd {
    #[cfg(all(
        target_os = "linux",
        any(
            all(target_arch = "x86_64", target_pointer_width = "64"),
            target_arch = "aarch64",
            target_arch = "x86",
            target_arch = "arm",
            target_arch = "riscv64",
            target_arch = "riscv32",
            target_arch = "powerpc64",
            target_arch = "powerpc",
            target_arch = "s390x",
            target_arch = "loongarch64"
        )
    ))]
    fd: std::os::fd::OwnedFd,
    #[cfg(not(all(
        target_os = "linux",
        any(
            all(target_arch = "x86_64", target_pointer_width = "64"),
            target_arch = "aarch64",
            target_arch = "x86",
            target_arch = "arm",
            target_arch = "riscv64",
            target_arch = "riscv32",
            target_arch = "powerpc64",
            target_arch = "powerpc",
            target_arch = "s390x",
            target_arch = "loongarch64"
        )
    )))]
    _private: (),
}

impl PidFd {
    /// Opens a Linux `pidfd` referencing `pid` (`pidfd_open(pid, 0)`).
    pub fn open(pid: u32) -> Result<Self, PidFdOpenError> {
        if pid == 0 {
            return Err(PidFdOpenError::InvalidPid);
        }

        #[cfg(all(
            target_os = "linux",
            any(
                all(target_arch = "x86_64", target_pointer_width = "64"),
                target_arch = "aarch64",
                target_arch = "x86",
                target_arch = "arm",
                target_arch = "riscv64",
                target_arch = "riscv32",
                target_arch = "powerpc64",
                target_arch = "powerpc",
                target_arch = "s390x",
                target_arch = "loongarch64"
            )
        ))]
        {
            use std::ffi::{c_int, c_long};
            use std::io;
            use std::os::fd::{FromRawFd, OwnedFd};

            // Verified Linux ABI syscall number since kernel 5.3 (`__NR_pidfd_open = 434`).
            const SYS_PIDFD_OPEN: c_long = 434;
            const ESRCH: i32 = 3;

            let Ok(pid_i32) = c_int::try_from(pid) else {
                return Err(PidFdOpenError::InvalidPid);
            };

            unsafe extern "C" {
                fn syscall(num: c_long, ...) -> c_long;
            }

            // SAFETY: `pidfd_open(pid, 0)` takes a positive `pid_t` and flags (0) on a verified
            // Linux ABI where `__NR_pidfd_open == 434`, returning a newly created O_CLOEXEC file
            // descriptor >= 0 or -1 with `errno` set.
            let ret = unsafe { syscall(SYS_PIDFD_OPEN, c_long::from(pid_i32), c_long::from(0)) };
            if ret < 0 {
                let errno = io::Error::last_os_error().raw_os_error().unwrap_or(0);
                return if errno == ESRCH {
                    Err(PidFdOpenError::Exited)
                } else {
                    Err(PidFdOpenError::Unsupported)
                };
            }
            let Ok(raw_fd) = c_int::try_from(ret) else {
                return Err(PidFdOpenError::Unsupported);
            };
            // SAFETY: `raw_fd >= 0` is a freshly opened pidfd exclusively owned by this `OwnedFd`.
            let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
            Ok(Self { fd })
        }

        #[cfg(not(all(
            target_os = "linux",
            any(
                all(target_arch = "x86_64", target_pointer_width = "64"),
                target_arch = "aarch64",
                target_arch = "x86",
                target_arch = "arm",
                target_arch = "riscv64",
                target_arch = "riscv32",
                target_arch = "powerpc64",
                target_arch = "powerpc",
                target_arch = "s390x",
                target_arch = "loongarch64"
            )
        )))]
        {
            let _ = pid;
            Err(PidFdOpenError::Unsupported)
        }
    }

    /// Sends `SIGKILL` to the exact process referenced by this `pidfd` (`pidfd_send_signal(2)`).
    /// Returns `true` if delivered, or `false` if already exited/reaped (`ESRCH`) or unsupported.
    pub fn send_sigkill(&self) -> bool {
        #[cfg(all(
            target_os = "linux",
            any(
                all(target_arch = "x86_64", target_pointer_width = "64"),
                target_arch = "aarch64",
                target_arch = "x86",
                target_arch = "arm",
                target_arch = "riscv64",
                target_arch = "riscv32",
                target_arch = "powerpc64",
                target_arch = "powerpc",
                target_arch = "s390x",
                target_arch = "loongarch64"
            )
        ))]
        {
            use std::ffi::{c_int, c_long, c_void};
            use std::os::fd::AsRawFd;

            // Verified Linux ABI syscall number since kernel 5.1 (`__NR_pidfd_send_signal = 424`).
            const SYS_PIDFD_SEND_SIGNAL: c_long = 424;
            const SIGKILL: c_int = 9;

            unsafe extern "C" {
                fn syscall(num: c_long, ...) -> c_long;
            }

            // SAFETY: `self.fd` is a valid open pidfd on a verified Linux ABI where
            // `__NR_pidfd_send_signal == 424`; NULL `siginfo` with flags=0 is the documented
            // `pidfd_send_signal(2)` signature for SIGKILL and returns ESRCH once reaped.
            let ret = unsafe {
                syscall(
                    SYS_PIDFD_SEND_SIGNAL,
                    c_long::from(self.fd.as_raw_fd()),
                    c_long::from(SIGKILL),
                    std::ptr::null::<c_void>(),
                    c_long::from(0),
                )
            };
            ret == 0
        }

        #[cfg(not(all(
            target_os = "linux",
            any(
                all(target_arch = "x86_64", target_pointer_width = "64"),
                target_arch = "aarch64",
                target_arch = "x86",
                target_arch = "arm",
                target_arch = "riscv64",
                target_arch = "riscv32",
                target_arch = "powerpc64",
                target_arch = "powerpc",
                target_arch = "s390x",
                target_arch = "loongarch64"
            )
        )))]
        {
            false
        }
    }

    /// Blocks in `poll(2)` (retrying across `EINTR`) until the watched process exits or the
    /// optional `wake_fd` becomes readable.
    #[cfg(unix)]
    pub fn wait_exit(&self, wake_fd: Option<std::os::fd::BorrowedFd<'_>>) -> PidWaitOutcome {
        #[cfg(all(
            target_os = "linux",
            any(
                all(target_arch = "x86_64", target_pointer_width = "64"),
                target_arch = "aarch64",
                target_arch = "x86",
                target_arch = "arm",
                target_arch = "riscv64",
                target_arch = "riscv32",
                target_arch = "powerpc64",
                target_arch = "powerpc",
                target_arch = "s390x",
                target_arch = "loongarch64"
            )
        ))]
        {
            use std::ffi::{c_int, c_short, c_ulong};
            use std::io;
            use std::os::fd::AsRawFd;

            const POLLIN: c_short = 0x0001;
            const POLLNVAL: c_short = 0x0020;

            #[repr(C)]
            struct PollFd {
                fd: c_int,
                events: c_short,
                revents: c_short,
            }

            unsafe extern "C" {
                fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
            }

            let mut pfds = [
                PollFd {
                    fd: self.fd.as_raw_fd(),
                    events: POLLIN,
                    revents: 0,
                },
                PollFd {
                    fd: wake_fd.map_or(-1, |w| w.as_raw_fd()),
                    events: POLLIN,
                    revents: 0,
                },
            ];
            let nfds: c_ulong = if wake_fd.is_some() { 2 } else { 1 };

            loop {
                pfds[0].revents = 0;
                pfds[1].revents = 0;
                // SAFETY: `pfds` holds `nfds` (1 or 2) valid `PollFd` structs whose file
                // descriptors remain open for the duration of this call.
                let rc = unsafe { poll(pfds.as_mut_ptr(), nfds, -1) };
                if rc < 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    return PidWaitOutcome::Unsupported;
                }
                if rc > 0 {
                    if wake_fd.is_some() && pfds[1].revents != 0 {
                        return PidWaitOutcome::Woken;
                    }
                    if (pfds[0].revents & POLLNVAL) != 0 {
                        return PidWaitOutcome::Unsupported;
                    }
                    if pfds[0].revents != 0 {
                        return PidWaitOutcome::Exited;
                    }
                }
            }
        }

        #[cfg(not(all(
            target_os = "linux",
            any(
                all(target_arch = "x86_64", target_pointer_width = "64"),
                target_arch = "aarch64",
                target_arch = "x86",
                target_arch = "arm",
                target_arch = "riscv64",
                target_arch = "riscv32",
                target_arch = "powerpc64",
                target_arch = "powerpc",
                target_arch = "s390x",
                target_arch = "loongarch64"
            )
        )))]
        {
            let _ = wake_fd;
            PidWaitOutcome::Unsupported
        }
    }
}

/// Returns the effective user ID of the calling process via POSIX `geteuid(2)`.
#[cfg(unix)]
pub fn current_euid() -> u32 {
    unsafe extern "C" {
        fn geteuid() -> u32;
    }

    // SAFETY: POSIX `geteuid(2)` takes no arguments, is thread-safe, and never fails.
    unsafe { geteuid() }
}

/// Queries the kernel-authenticated effective user ID of the peer connected to a Unix domain
/// stream socket (`SO_PEERCRED` via `getsockopt(2)` on Linux, `getpeereid(3)` on macOS/BSD).
/// Returns `None` if the platform does not support peer credentials or the call fails.
#[cfg(unix)]
pub fn unix_stream_peer_uid(stream: &std::os::unix::net::UnixStream) -> Option<u32> {
    #[cfg(all(
        target_os = "linux",
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "x86",
            target_arch = "arm",
            target_arch = "riscv64",
            target_arch = "riscv32",
            target_arch = "powerpc64",
            target_arch = "powerpc",
            target_arch = "s390x",
            target_arch = "loongarch64"
        )
    ))]
    {
        use std::ffi::{c_int, c_void};
        use std::os::fd::AsRawFd;

        const SOL_SOCKET: c_int = 1;
        #[cfg(any(target_arch = "powerpc", target_arch = "powerpc64"))]
        const SO_PEERCRED: c_int = 21;
        #[cfg(not(any(target_arch = "powerpc", target_arch = "powerpc64")))]
        const SO_PEERCRED: c_int = 17;

        #[repr(C)]
        struct UCred {
            pid: c_int,
            uid: u32,
            gid: u32,
        }

        unsafe extern "C" {
            fn getsockopt(
                sockfd: c_int,
                level: c_int,
                optname: c_int,
                optval: *mut c_void,
                optlen: *mut u32,
            ) -> c_int;
        }

        let mut cred = UCred {
            pid: 0,
            uid: 0,
            gid: 0,
        };
        let mut len = std::mem::size_of::<UCred>() as u32;
        // SAFETY: `stream` is an open Unix stream socket FD, `cred` is a properly aligned
        // `struct ucred` buffer matching the Linux `SO_PEERCRED` ABI on the guarded target
        // architectures, and `len` is initialized to `sizeof(UCred)`.
        let rc = unsafe {
            getsockopt(
                stream.as_raw_fd(),
                SOL_SOCKET,
                SO_PEERCRED,
                (&mut cred as *mut UCred).cast::<c_void>(),
                &mut len,
            )
        };
        if rc == 0 && len as usize == std::mem::size_of::<UCred>() {
            Some(cred.uid)
        } else {
            None
        }
    }

    #[cfg(any(
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    {
        use std::ffi::c_int;
        use std::os::fd::AsRawFd;

        unsafe extern "C" {
            fn getpeereid(s: c_int, euid: *mut u32, egid: *mut u32) -> c_int;
        }

        let mut euid: u32 = 0;
        let mut egid: u32 = 0;
        // SAFETY: `stream` is an open Unix stream socket FD, and `euid`/`egid` are valid
        // writable `uid_t`/`gid_t` (`u32`) out-pointers for BSD/macOS `getpeereid(3)`.
        let rc = unsafe { getpeereid(stream.as_raw_fd(), &mut euid, &mut egid) };
        if rc == 0 { Some(euid) } else { None }
    }

    #[cfg(not(any(
        all(
            target_os = "linux",
            any(
                target_arch = "x86_64",
                target_arch = "aarch64",
                target_arch = "x86",
                target_arch = "arm",
                target_arch = "riscv64",
                target_arch = "riscv32",
                target_arch = "powerpc64",
                target_arch = "powerpc",
                target_arch = "s390x",
                target_arch = "loongarch64"
            )
        ),
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    )))]
    {
        let _ = stream;
        None
    }
}

#[cfg(unix)]
fn send_sigkill_pid(pid: u32) -> bool {
    use std::ffi::c_int;

    if pid <= 1 {
        return false;
    }
    let Ok(pid_i32) = c_int::try_from(pid) else {
        return false;
    };
    const SIGKILL: c_int = 9;

    unsafe extern "C" {
        fn kill(pid: c_int, sig: c_int) -> c_int;
    }

    // SAFETY: `pid_i32 > 1` so `kill` targets only a specific process (never 0, -1, or init),
    // and is invoked only when `pidfd_open` was unsupported while the caller prevents reaping.
    unsafe { kill(pid_i32, SIGKILL) == 0 }
}

/// Managed process handle that prefers a PID-reuse-proof [`PidFd`] and falls back to
/// `kill(pid, SIGKILL)` ONLY when `pidfd_open` was unsupported by the OS/kernel.
#[derive(Debug)]
pub struct ProcessHandle {
    pid: u32,
    pidfd: Option<PidFd>,
    pidfd_unsupported: bool,
}

impl ProcessHandle {
    /// Captures a handle for a live child PID. Never opens or signals PID `<= 1`.
    pub fn for_pid(pid: u32) -> Self {
        if pid <= 1 {
            return Self {
                pid,
                pidfd: None,
                pidfd_unsupported: false,
            };
        }
        match PidFd::open(pid) {
            Ok(fd) => Self {
                pid,
                pidfd: Some(fd),
                pidfd_unsupported: false,
            },
            Err(PidFdOpenError::Exited) | Err(PidFdOpenError::InvalidPid) => Self {
                pid,
                pidfd: None,
                pidfd_unsupported: false,
            },
            Err(PidFdOpenError::Unsupported) => Self {
                pid,
                pidfd: None,
                pidfd_unsupported: true,
            },
        }
    }

    /// Returns the recorded OS process ID.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Sends `SIGKILL` via [`PidFd::send_sigkill`] when available, falling back to
    /// `kill(pid, SIGKILL)` ONLY when `pidfd_open` was unsupported.
    pub fn send_sigkill(&self) -> bool {
        if self.pid <= 1 {
            return false;
        }
        if let Some(ref fd) = self.pidfd {
            return fd.send_sigkill();
        }
        if self.pidfd_unsupported {
            #[cfg(unix)]
            {
                return send_sigkill_pid(self.pid);
            }
        }
        false
    }
}
