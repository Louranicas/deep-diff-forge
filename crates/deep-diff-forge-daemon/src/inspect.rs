// DDF integration: read-only inspection of a daemon location for `deploy doctor` (2026-10-30).
// Design/status: docs/OPERATIONS_AND_DAEMON.md#deploy-doctor
// Module index: docs/ARCHITECTURE.md#crates-as-built-030
//! What is at a daemon location, read without changing anything: the socket, its start lock and
//! the directory they live in. Each answer applies the same rule the daemon applies when it
//! starts (`serve.rs`), so a refusal here is a start or a connect that would be refused.
//!
//! Inspection never takes the start lock: holding it, even briefly, would make a concurrent
//! `daemon start` fail.

use crate::security::{SocketError, validate_private_dir};
use crate::serve::{SocketLocation, request};
use serde_json::Value;
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _};
use std::path::Path;

/// What is at the socket path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SocketState {
    /// Nothing: no daemon runs here, and a start binds a fresh socket.
    Absent,
    /// A daemon of this user answered `daemon.health`.
    Live {
        /// Its process id, as it reports it.
        pid: Option<u64>,
        /// Its version, as it reports it.
        version: Option<String>,
        /// What went wrong since it started, from `daemon.metrics`; `None` for a daemon that
        /// does not report metrics (protocol 1).
        trouble: Option<Trouble>,
    },
    /// A socket nothing answers on, left by a daemon that is gone; the next start replaces it.
    Stale,
    /// A daemon answered, but this user may not use it (it runs as another user, or the socket's
    /// mode refuses the connect).
    Foreign(String),
    /// Something other than a socket is at the path; a start refuses to delete it.
    NotASocket,
    /// The path or the daemon could not be read.
    Unreachable(String),
}

/// The counts of things that should not happen to a healthy daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Trouble {
    /// Panics inside requests, contained.
    pub panics: u64,
    /// Requests refused because their turn did not come within the admission wait.
    pub busy: u64,
    /// Times the session table was emptied after a panic held it.
    pub session_resets: u64,
}

impl Trouble {
    fn from_metrics(metrics: &Value) -> Option<Self> {
        let count = |section: &str, key: &str| metrics.get(section)?.get(key)?.as_u64();
        Some(Self {
            panics: count("engine", "panics")?,
            busy: count("admission", "busy")?,
            session_resets: count("engine", "session_resets")?,
        })
    }

    /// Whether any of the counts is above zero.
    #[must_use]
    pub const fn any(self) -> bool {
        self.panics > 0 || self.busy > 0 || self.session_resets > 0
    }
}

/// The start lock beside the socket (`<socket>.lock`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockState {
    /// Not created yet; the first start creates it.
    Absent,
    /// A regular file owned by this user: a start can take it.
    Usable,
    /// A start would refuse it, for the reason given.
    Refused(&'static str),
}

/// The directory that holds the socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirState {
    /// Not created yet; a start creates it owner-private.
    Absent,
    /// Owner-private, owned by this user, not a symlink.
    Private,
    /// A start would refuse it.
    Refused(SocketError),
}

/// Everything [`inspect`] found at one location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inspection {
    pub dir: DirState,
    pub socket: SocketState,
    pub lock: LockState,
}

/// Inspect a daemon location without changing it.
#[must_use]
pub fn inspect(location: &SocketLocation) -> Inspection {
    let path = location.path();
    Inspection {
        dir: path.parent().map_or(DirState::Absent, dir_state),
        socket: socket_state(location),
        lock: location.start_lock_path().map_or(
            LockState::Refused("the socket path has no file name"),
            |lock| lock_state(&lock),
        ),
    }
}

fn dir_state(dir: &Path) -> DirState {
    match std::fs::symlink_metadata(dir) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => DirState::Absent,
        _ => match validate_private_dir(dir) {
            Ok(()) => DirState::Private,
            Err(err) => DirState::Refused(err),
        },
    }
}

fn socket_state(location: &SocketLocation) -> SocketState {
    match std::fs::symlink_metadata(location.path()) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return SocketState::Absent,
        Err(err) => return SocketState::Unreachable(err.to_string()),
        Ok(metadata) if !metadata.file_type().is_socket() => return SocketState::NotASocket,
        Ok(_) => {}
    }
    match request(
        location,
        r#"{"jsonrpc":"2.0","id":1,"method":"daemon.health"}"#,
    ) {
        Ok(line) => {
            let result = serde_json::from_str::<Value>(&line)
                .ok()
                .and_then(|reply| reply.get("result").cloned());
            match result {
                Some(health) => SocketState::Live {
                    pid: health.get("pid").and_then(Value::as_u64),
                    version: health
                        .get("version")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    trouble: request(
                        location,
                        r#"{"jsonrpc":"2.0","id":2,"method":"daemon.metrics"}"#,
                    )
                    .ok()
                    .and_then(|line| serde_json::from_str::<Value>(&line).ok())
                    .and_then(|reply| reply.get("result").and_then(Trouble::from_metrics)),
                },
                None => SocketState::Unreachable(format!(
                    "the daemon answered daemon.health without a result: {line}"
                )),
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::ConnectionRefused => SocketState::Stale,
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
            SocketState::Foreign(err.to_string())
        }
        Err(err) => SocketState::Unreachable(err.to_string()),
    }
}

/// The rule `take_start_lock` applies: opened without following a symlink, a regular file,
/// owned by the effective user.
fn lock_state(lock: &Path) -> LockState {
    match std::fs::symlink_metadata(lock) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => LockState::Absent,
        Err(_) => LockState::Refused("the start lock cannot be read"),
        Ok(metadata) if metadata.file_type().is_symlink() => {
            LockState::Refused("the start lock is a symlink")
        }
        Ok(metadata) if !metadata.is_file() => {
            LockState::Refused("the start lock is not a regular file")
        }
        Ok(metadata) if metadata.uid() != rustix::process::geteuid().as_raw() => {
            LockState::Refused("the start lock is owned by another user")
        }
        Ok(_) => LockState::Usable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::serve::run_server;
    use crate::test_wait::{BOUND, finished};
    use deep_diff_forge_testkit::Scratch;
    use std::os::unix::fs::PermissionsExt as _;

    /// A daemon serving `location` in this process until `daemon.shutdown`. It is retried only
    /// until it listens; a daemon that listens and does not answer fails at once. Retrying the
    /// health request instead waited 500 client timeouts for a daemon that never answers (a
    /// silent-write mutant, 2026-11-04).
    fn serve(location: &SocketLocation) -> std::thread::JoinHandle<std::io::Result<()>> {
        let at = SocketLocation::at(location.path());
        let server = std::thread::spawn(move || run_server(&at));
        for _ in 0..500 {
            if std::os::unix::net::UnixStream::connect(location.path()).is_ok() {
                request(location, r#"{"id":1,"method":"daemon.health"}"#)
                    .expect("the test daemon listens but did not answer daemon.health");
                return server;
            }
            std::thread::yield_now();
            std::thread::park_timeout(std::time::Duration::from_millis(10));
        }
        panic!("the test daemon never listened");
    }

    fn private_dir(name: &str) -> Scratch {
        let (dir, _) = Scratch::for_socket(&format!("in-{name}"), "s/d.sock");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        dir
    }

    #[test]
    fn a_fresh_location_has_nothing_yet() {
        let dir = private_dir("fresh");
        let location = SocketLocation::at(dir.join("s").join("d.sock"));
        assert_eq!(
            inspect(&location),
            Inspection {
                dir: DirState::Absent,
                socket: SocketState::Absent,
                lock: LockState::Absent,
            }
        );
    }

    #[test]
    fn a_running_daemon_is_live_and_its_lock_usable() {
        let dir = private_dir("live");
        let location = SocketLocation::at(dir.join("d.sock"));
        let server = serve(&location);
        let found = inspect(&location);
        assert_eq!(found.dir, DirState::Private);
        assert_eq!(found.lock, LockState::Usable);
        assert_eq!(
            found.socket,
            SocketState::Live {
                pid: Some(u64::from(std::process::id())),
                version: Some(env!("CARGO_PKG_VERSION").to_owned()),
                trouble: Some(Trouble::default()),
            }
        );
        request(&location, r#"{"id":2,"method":"daemon.shutdown"}"#).unwrap();
        // Bounded (lane S1): under an engine per connection (lane T3b's plant S080-P2) the stop
        // reaches another engine and the server never returns; the test hung past 900 s.
        finished(
            server,
            BOUND,
            "the daemon's return after its daemon.shutdown was answered",
        )
        .expect("the daemon stopped cleanly");
    }

    #[test]
    fn trouble_is_read_from_the_metrics_document() {
        let metrics = serde_json::json!({
            "engine": {"panics": 2, "session_resets": 1},
            "admission": {"busy": 0},
        });
        let trouble = Trouble::from_metrics(&metrics).unwrap();
        assert_eq!(
            trouble,
            Trouble {
                panics: 2,
                busy: 0,
                session_resets: 1
            }
        );
        assert!(trouble.any());
        for (section, key) in [
            ("engine", "panics"),
            ("admission", "busy"),
            ("engine", "session_resets"),
        ] {
            let one = |n: u64| {
                let mut m = serde_json::json!({"engine": {"panics": 0, "session_resets": 0}, "admission": {"busy": 0}});
                m[section][key] = serde_json::json!(n);
                Trouble::from_metrics(&m).unwrap().any()
            };
            assert!(!one(0) && one(1), "{section}.{key}");
        }
        assert_eq!(
            Trouble::from_metrics(&serde_json::json!({"engine": {}})),
            None
        );
    }

    /// On Linux only (lane PDOOR, ruling 18): the socket is close-on-exec from its creation, not
    /// made so later (Vesper's answer 12, section 1), so that no Git another test starts is
    /// refused for it; macOS has no flag for that. [`a_socket_an_ended_process_left_is_stale`]
    /// asserts the same of a socket this process never held, on macOS too.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_socket_nothing_answers_on_is_stale() {
        let dir = private_dir("stale");
        let path = dir.join("d.sock");
        // A socket bound and never listened on: a connection to it is refused whoever holds its
        // descriptor. A listener that was dropped was not: a process another test thread forked
        // held it open until its exec, the connection was queued and then reset, and the test
        // read "Connection reset by peer (os error 104)" (lane P5b's run A2 of 0.11.1;
        // reproduced on 0.11.0 with a child that holds the listener and exits unaccepted).
        let socket = rustix::net::socket_with(
            rustix::net::AddressFamily::UNIX,
            rustix::net::SocketType::STREAM,
            rustix::net::SocketFlags::CLOEXEC,
            None,
        )
        .unwrap();
        rustix::net::bind(&socket, &rustix::net::SocketAddrUnix::new(&path).unwrap()).unwrap();
        drop(socket);
        assert_eq!(socket_state(&SocketLocation::at(&path)), SocketState::Stale);
    }

    /// The socket path [`stale_socket_helper`] binds; set only by the test that starts it.
    const STALE_SOCKET_ENV: &str = "DDF_TEST_STALE_SOCKET";
    /// The one way [`stale_socket_helper`] is started: that test alone, by its exact name.
    const STALE_SOCKET_ARGS: [&str; 4] = [
        "--exact",
        "inspect::tests::stale_socket_helper",
        "--ignored",
        "--test-threads=1",
    ];
    /// The helper's socket is close-on-exec from its creation where the system has a flag for
    /// that. On macOS it may be inheritable: no other test runs in the helper's process, and it
    /// starts no program (Vesper's answer 25).
    #[cfg(target_os = "linux")]
    const STALE_SOCKET_FLAGS: rustix::net::SocketFlags = rustix::net::SocketFlags::CLOEXEC;
    #[cfg(not(target_os = "linux"))]
    const STALE_SOCKET_FLAGS: rustix::net::SocketFlags = rustix::net::SocketFlags::empty();

    /// The device and inode of the socket at `path`, itself and not what a link names.
    fn socket_identity(path: &Path) -> (u64, u64) {
        use std::os::unix::fs::MetadataExt as _;
        let found = std::fs::symlink_metadata(path).expect("a socket at the path");
        assert!(found.file_type().is_socket(), "not a socket: {found:?}");
        (found.dev(), found.ino())
    }

    // Child half of `a_socket_an_ended_process_left_is_stale`: it binds a socket, never listens on
    // it, writes down its process and the socket it bound, and ends. It starts nothing, and it
    // refuses to make its socket in a process that may run another test.
    #[test]
    #[ignore = "run only as the child of a_socket_an_ended_process_left_is_stale"]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: the child half reads its socket path from the environment"
    )]
    fn stale_socket_helper() {
        let Some(path) = std::env::var_os(STALE_SOCKET_ENV).map(std::path::PathBuf::from) else {
            return;
        };
        let args: Vec<String> = std::env::args().skip(1).collect();
        assert_eq!(args, STALE_SOCKET_ARGS, "the helper was not started alone");
        let socket = rustix::net::socket_with(
            rustix::net::AddressFamily::UNIX,
            rustix::net::SocketType::STREAM,
            STALE_SOCKET_FLAGS,
            None,
        )
        .unwrap();
        rustix::net::bind(&socket, &rustix::net::SocketAddrUnix::new(&path).unwrap()).unwrap();
        let (device, inode) = socket_identity(&path);
        let bound = format!("{} {device} {inode}", std::process::id());
        std::fs::write(path.with_extension("bound"), bound).unwrap();
    }

    /// A socket bound and never listened on by a process that has ended is stale (lane PDOOR,
    /// ruling 19; Vesper's answer 25). The process is [`stale_socket_helper`], alone in this test
    /// binary started again, so this process, whose other tests start Git, never holds the
    /// socket. Its end is waited for under a bound and reaped before the socket is read; that it
    /// ran, and bound this socket, is read from what it wrote down.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: starts this test binary again as the helper, under a bound"
    )]
    fn a_socket_an_ended_process_left_is_stale() {
        use deep_diff_forge_core::process::{Limits, run_bounded};
        let dir = private_dir("left");
        let path = dir.join("d.sock");
        let limits = Limits {
            time: BOUND,
            stdout_bytes: 64 * 1024,
            stderr_bytes: 64 * 1024,
        };
        let mut helper = std::process::Command::new(std::env::current_exe().unwrap());
        helper.args(STALE_SOCKET_ARGS).env(STALE_SOCKET_ENV, &path);
        let done = run_bounded(&mut helper, b"", limits)
            .unwrap_or_else(|stopped| panic!("the helper did not end by itself: {stopped}"));
        let said = String::from_utf8_lossy(&done.stdout);
        assert!(done.status.success(), "the helper failed: {said}");
        assert!(
            said.contains("test result: ok. 1 passed;"),
            "the helper's run ran no helper: {said}"
        );
        let bound = std::fs::read_to_string(path.with_extension("bound"))
            .expect("the helper wrote down no socket");
        let (device, inode) = socket_identity(&path);
        let (pid, socket) = bound.split_once(' ').unwrap();
        assert_eq!(
            socket,
            format!("{device} {inode}"),
            "the socket at the path is not the one the helper bound"
        );
        let process = rustix::process::Pid::from_raw(pid.parse().unwrap()).unwrap();
        assert_eq!(
            rustix::process::test_kill_process(process),
            Err(rustix::io::Errno::SRCH),
            "the helper has not ended"
        );
        assert_eq!(socket_state(&SocketLocation::at(&path)), SocketState::Stale);
        deep_diff_forge_testkit::rerun::record(&format!(
            "PDOOR-OBSERVED stale-socket os={}: one start of this test binary, helper {pid} ran 1 test, bound the socket and ended ({}); the socket it left reads Stale",
            std::env::consts::OS,
            done.status
        ));
    }

    #[test]
    fn a_file_at_the_socket_path_is_not_a_socket() {
        let dir = private_dir("file");
        let path = dir.join("d.sock");
        std::fs::write(&path, b"").unwrap();
        assert_eq!(
            socket_state(&SocketLocation::at(&path)),
            SocketState::NotASocket
        );
    }

    #[test]
    fn a_socket_this_user_may_not_connect_to_is_foreign() {
        let dir = private_dir("foreign");
        let path = dir.join("d.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Root bypasses the mode, so the check only means something for an ordinary user.
        if rustix::process::geteuid().is_root() {
            return;
        }
        assert!(matches!(
            socket_state(&SocketLocation::at(&path)),
            SocketState::Foreign(_)
        ));
    }

    #[test]
    fn a_start_lock_a_start_would_refuse_is_refused() {
        let dir = private_dir("lock");
        let link = dir.join("link.lock");
        std::os::unix::fs::symlink(dir.join("elsewhere"), &link).unwrap();
        assert_eq!(
            lock_state(&link),
            LockState::Refused("the start lock is a symlink")
        );
        let not_file = dir.join("dir.lock");
        std::fs::create_dir(&not_file).unwrap();
        assert_eq!(
            lock_state(&not_file),
            LockState::Refused("the start lock is not a regular file")
        );
        let usable = dir.join("ok.lock");
        std::fs::write(&usable, b"").unwrap();
        assert_eq!(lock_state(&usable), LockState::Usable);
    }

    /// A path that cannot be read for a reason other than "missing" (here: a component is a
    /// file) is never reported absent.
    #[test]
    fn an_unreadable_path_is_not_absent() {
        let dir = private_dir("unreadable");
        let file = dir.join("file");
        std::fs::write(&file, b"").unwrap();
        let under = file.join("d.sock");
        assert_eq!(
            dir_state(&file.join("sub")),
            DirState::Refused(SocketError::Missing)
        );
        assert!(matches!(
            socket_state(&SocketLocation::at(&under)),
            SocketState::Unreachable(_)
        ));
        assert_eq!(
            lock_state(&file.join("d.sock.lock")),
            LockState::Refused("the start lock cannot be read")
        );
    }

    /// A socket whose listener closes without answering is unreachable, not another user's.
    #[test]
    fn a_daemon_that_closes_unanswered_is_unreachable() {
        let dir = private_dir("closes");
        let path = dir.join("d.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let closer = std::thread::spawn(move || drop(listener.accept()));
        let found = socket_state(&SocketLocation::at(&path));
        // Wake the accept if `socket_state` never connected, so the join cannot hang.
        let _ = std::os::unix::net::UnixStream::connect(&path);
        finished(closer, BOUND, "the fake daemon's accept");
        assert!(matches!(found, SocketState::Unreachable(_)), "{found:?}");
    }

    /// A start lock owned by another user is refused (checked with a root-owned file; root
    /// owns everything it would compare against, so the check is skipped as root).
    #[test]
    fn a_start_lock_of_another_user_is_refused() {
        if rustix::process::geteuid().is_root() {
            return;
        }
        assert_eq!(
            lock_state(Path::new("/etc/passwd")),
            LockState::Refused("the start lock is owned by another user")
        );
    }

    #[test]
    fn a_shared_directory_is_refused() {
        let dir = private_dir("shared");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            dir_state(dir.path()),
            DirState::Refused(SocketError::TooPermissive)
        );
    }
}
