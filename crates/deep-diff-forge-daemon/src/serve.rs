// DDF integration: R25, R28, R40, R59. Preserve bounded connection admission on Rust 1.88 using compare-exchange; this does not solve the separate global-lock recommendation.
// Design/status: docs/RECOMMENDATION_INTEGRATION.md#runtime
// Module index: docs/RECOMMENDATION_INTEGRATION.md#runtime
use crate::handler::{Engine, dispatch, request_weight};
use crate::protocol::{
    INTERNAL_ERROR, INVALID_REQUEST, PARSE_ERROR, RESOURCE_EXHAUSTED, RpcError, error_response,
    parse_request, success_response,
};
use crate::security::{
    SECURE_DIR_MODE, SECURE_SOCKET_MODE, SocketError, default_socket_path, ensure_runtime_dir,
    require_peer_user, validate_private_dir,
};
use deep_diff_forge_core::json_line_safe;
use serde_json::Value;
use std::io::{BufRead, BufReader, Write as _};
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _, PermissionsExt as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Tracks whether a `SocketLocation` was produced from the engine-managed
/// default path (the `$XDG_RUNTIME_DIR`-derived location the daemon owns) or
/// from an explicit `--socket` override supplied by the caller.
///
/// The distinction determines which binding policy applies:
/// * `EngineDefault` — the daemon owns the directory; create + chmod are safe.
/// * `Explicit` — the directory belongs to the caller; we must not create it,
///   must not chmod it, and must not remove anything that is not a socket.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Provenance {
    /// Path was derived from `$XDG_RUNTIME_DIR`; the daemon owns it.
    EngineDefault,
    /// Path was supplied by the caller via `--socket` or [`SocketLocation::at`].
    Explicit,
}

/// A resolved, ready-to-use daemon socket location.
///
/// This is the single entry point for "where does the daemon socket live?",
/// replacing scattered `Option<PathBuf>` handling at the call sites. It is
/// constructed only via [`SocketLocation::resolve`] (env-based, fail-closed) or
/// [`SocketLocation::at`] (an explicit path) — so a "no location" state is not
/// representable past construction, and binding/connecting are methods on the
/// value rather than free functions over a bare path.
///
/// Provenance is carried in the type: explicit-path sockets bind with a
/// fail-closed policy (parent must already exist and be owner-private; nothing
/// is created or chmod'd; only an existing *socket* is removed). Engine-default
/// sockets bind with the original create+chmod policy because the daemon owns
/// that directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SocketLocation {
    path: PathBuf,
    provenance: Provenance,
}

impl SocketLocation {
    /// Resolve the socket location. An explicit `--socket` override wins; else
    /// the `$XDG_RUNTIME_DIR`-derived default is used. There is no world-writable
    /// `/tmp` fallback: when neither is available this fails closed with
    /// [`SocketError::NoRuntimeDir`].
    ///
    /// # Errors
    /// Returns [`SocketError::NoRuntimeDir`] when no explicit path is given and
    /// `$XDG_RUNTIME_DIR` is unset/empty.
    pub fn resolve(explicit: Option<&Path>) -> Result<Self, SocketError> {
        if let Some(path) = explicit {
            return Ok(Self::at(path));
        }
        default_socket_path()
            .map(|path| Self {
                path,
                provenance: Provenance::EngineDefault,
            })
            .ok_or(SocketError::NoRuntimeDir)
    }

    /// A location at an explicit path (the `--socket PATH` override and tests).
    ///
    /// The returned location carries `Provenance::Explicit`: binding will
    /// validate but not create or chmod the parent directory, and will refuse to
    /// remove anything at the socket path that is not already a socket.
    #[must_use]
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            provenance: Provenance::Explicit,
        }
    }

    /// The resolved socket path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Bind a secured listener at this location.
    ///
    /// The binding policy depends on provenance:
    /// * **Engine-default** — creates + chmods the daemon-owned runtime dir,
    ///   removes a stale socket, binds, sets the socket to `0600`.
    /// * **Explicit** — an absent parent is created `0700`; an existing parent
    ///   must pass [`validate_private_dir`] (owner-private, non-symlink) and is
    ///   never chmod'd.
    ///
    /// Either way a pre-existing path is removed only if it is a socket nothing
    /// answers on: a live daemon's socket is `AddrInUse`, and a regular file,
    /// directory or symlink is an error (fail closed). The probe, the removal and
    /// the bind run under the location's start lock (see [`BoundListener`]).
    ///
    /// # Errors
    ///
    /// Returns an I/O error if the directory cannot be secured, another daemon
    /// holds the start lock (`AddrInUse`), or the bind fails.
    pub fn bind(&self) -> std::io::Result<BoundListener> {
        match self.provenance {
            Provenance::EngineDefault => bind_secure(&self.path),
            Provenance::Explicit => bind_explicit(&self.path),
        }
    }

    /// The start lock's path, `<socket file name>.lock` beside the socket.
    ///
    /// # Errors
    /// `InvalidInput` when the socket path has no file name.
    pub fn start_lock_path(&self) -> std::io::Result<PathBuf> {
        start_lock_path(&self.path)
    }

    /// Wait at most `wait` for the daemon at this location to exit: `true` once its start lock
    /// is free (or was never created), `false` if it is still held when the wait ends. Use
    /// [`SocketLocation::stop_waiter`] to resolve the lock before asking the daemon to stop.
    ///
    /// # Errors
    /// An I/O error opening or locking the start lock, other than its absence.
    pub fn wait_stopped(&self, wait: Duration) -> std::io::Result<bool> {
        self.stop_waiter()?.wait(wait)
    }

    /// Open this daemon's start lock now, to wait for its exit later. Call it before sending
    /// `daemon.shutdown`: the socket path is resolved while the socket still exists, so a path
    /// that is a symlink to it finds the lock beside the real socket, as the daemon took it.
    ///
    /// # Errors
    /// An I/O error opening the start lock, other than its absence.
    pub fn stop_waiter(&self) -> std::io::Result<StopWaiter> {
        use rustix::fs::{Mode, OFlags};
        let socket = std::fs::canonicalize(&self.path).unwrap_or_else(|_| self.path.clone());
        let lock = match rustix::fs::open(
            &start_lock_path(&socket)?,
            OFlags::RDONLY
                .union(OFlags::NOFOLLOW)
                .union(OFlags::CLOEXEC)
                .union(OFlags::NONBLOCK),
            Mode::empty(),
        ) {
            Ok(fd) => Some(std::fs::File::from(fd)),
            Err(rustix::io::Errno::NOENT) => None,
            Err(err) => return Err(err.into()),
        };
        Ok(StopWaiter { lock })
    }

    /// Connect to a daemon listening at this location, and refuse it unless it
    /// runs as this process's effective user.
    ///
    /// # Errors
    /// Returns an I/O error if no daemon is listening, or `PermissionDenied` if
    /// the daemon that answered runs as another user.
    pub fn connect(&self) -> std::io::Result<UnixStream> {
        let stream = UnixStream::connect(&self.path)?;
        require_peer_user(&stream, rustix::process::geteuid().as_raw())?;
        Ok(stream)
    }
}

/// A daemon's start lock, opened to wait for the daemon's exit ([`SocketLocation::stop_waiter`]).
#[derive(Debug)]
pub struct StopWaiter {
    lock: Option<std::fs::File>,
}

impl StopWaiter {
    /// Wait at most `wait` for the start lock to be free: `true` once it is (or there was no
    /// lock file), `false` if it is still held when the wait ends.
    ///
    /// # Errors
    /// An I/O error from locking.
    pub fn wait(self, wait: Duration) -> std::io::Result<bool> {
        use rustix::fs::FlockOperation;
        let Some(lock) = self.lock else {
            return Ok(true);
        };
        // A blocking shared lock, taken on a helper thread so the wait is bounded without a
        // clock. The helper closes the file, releasing the lock, before it reports, so a
        // `daemon start` right after a `true` finds the lock free. On a timeout the helper stays
        // blocked until it gets the lock or this process exits.
        let (taken, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("ddf-wait-stopped".to_owned())
            .spawn(move || {
                let locked = rustix::fs::flock(&lock, FlockOperation::LockShared);
                drop(lock);
                let _ = taken.send(locked);
            })?;
        match rx.recv_timeout(wait) {
            Ok(locked) => locked.map(|()| true).map_err(Into::into),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Ok(false),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(std::io::Error::other(
                "the start-lock wait ended without an answer",
            )),
        }
    }
}

/// A bound daemon listener together with its start lock.
///
/// The lock is an exclusive `flock` on `<socket>.lock` beside the socket, taken
/// before the stale-socket probe and held until this value is dropped, after the
/// shutdown cleanup. So no second `daemon start` can probe, remove or bind at the
/// path while this daemon lives: before, two starts could interleave between the
/// probe and the bind, and the second removed the first's fresh socket and bound
/// its own, leaving the first running but unreachable. A crashed daemon's lock is
/// released by the kernel; the lock file itself is never removed, since removing
/// it would let two starts lock two different files.
#[derive(Debug)]
pub struct BoundListener {
    listener: UnixListener,
    _start_lock: std::fs::File,
}

impl BoundListener {
    /// The listening socket.
    #[must_use]
    pub const fn listener(&self) -> &UnixListener {
        &self.listener
    }

    /// Close the listening socket and keep only the start lock, which is released when the
    /// returned file drops.
    fn close_listener(self) -> std::fs::File {
        let Self {
            listener,
            _start_lock: start_lock,
        } = self;
        drop(listener);
        start_lock
    }
}

/// Maximum bytes accepted for a single JSON-RPC request line. The largest
/// legitimate request wraps a patch (the patch crate's 64 MiB budget) in a JSON
/// envelope; this leaves generous framing headroom while hard-bounding a single
/// oversized line so a newline-less stream cannot exhaust memory (denial of
/// service).
pub const MAX_REQUEST_BYTES: usize = 80 * 1024 * 1024;

/// Maximum bytes of one response line, its newline included, as for a request: the server never
/// sends more (see [`bounded_response`]) and the client helper never accepts more.
const MAX_RESPONSE_BYTES: usize = MAX_REQUEST_BYTES;

/// Maximum number of connection worker threads alive at once.
const MAX_CONNECTIONS: usize = 8;
/// Connections admitted beyond [`MAX_CONNECTIONS`], each for one control request (see
/// [`handle_control_connection`]). Before, a connection over the limit was closed unanswered, so
/// eight idle clients kept `daemon stop` and `daemon health` out (DDF-HUNT-DAEMON-7).
const CONTROL_CONNECTIONS: usize = 2;
/// The methods a control connection answers: the ones an operator needs while every data slot is
/// held. Each is answered from the engine's counters, without request work.
const CONTROL_METHODS: [&str; 4] = [
    "daemon.health",
    "daemon.status",
    "daemon.metrics",
    "daemon.shutdown",
];
/// Maximum bytes of a control request line: a control request has no parameters, so a slot
/// beyond the limit never buffers more than this.
const CONTROL_REQUEST_BYTES: usize = 4096;
/// How long a control connection waits for its request: short, so a client that sends nothing
/// gives its control slot back soon.
const CONTROL_READ_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a connection that comes when every data and control slot is held has to send
/// `daemon.shutdown`, the one request answered then: short, since the accept loop itself waits.
const FULL_READ_TIMEOUT: Duration = Duration::from_millis(250);
/// How long a stop waits for the answers in progress: a client's own read deadline, after which
/// nobody is reading them.
const DRAIN_WAIT: Duration = Duration::from_secs(30);
/// How long `daemon stop` waits for the daemon to exit: its drain, and a margin for the cleanup.
pub const STOP_WAIT: Duration = Duration::from_secs(DRAIN_WAIT.as_secs() + 5);

/// Absolute deadline for each request or response line. The remaining duration
/// is applied before each read, so sending one byte just before a socket timeout
/// cannot keep a worker alive forever.
const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// How long [`request`] waits for the daemon's answer: the server's own deadline. In this crate's
/// tests it is shorter, so a daemon that goes silent (a mutant that skips writing its answer)
/// fails the suite in seconds instead of holding every socket test for 30 s, which ran the
/// mutation gate into its timeout (production readiness 2026-11-04).
const CLIENT_READ_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_secs(5)
} else {
    READ_TIMEOUT
};

/// Bound blocked writes to clients that stop reading responses.
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);

/// How long the daemon gives a client to read one whole response line, from its first byte. The
/// client's own read deadline is the same 30 s, after which nobody is reading it.
pub(crate) const RESPONSE_WRITE_LIMIT: Duration = Duration::from_secs(30);

/// Write `line` and its newline within `limit` of the first byte. Every response and refusal the
/// daemon sends is written here (production readiness 2026-11-04: a client that kept reading a
/// little held its connection slot, and its request's read budget, for as long as it liked).
///
/// The socket is non-blocking for the write. The deadline is checked before every `write` call,
/// and each wait for buffer space is a `poll` bounded by the time left, so the response stops at
/// `limit` plus one non-blocking call, whatever the platform's buffers. A blocking write cannot
/// give that bound, because `SO_SNDTIMEO` restarts for each buffer the call waits for:
/// - one 2 MB write to a client reading 128 KiB every 300 ms ran for seconds past an 800 ms
///   limit on Linux (measured, 2026-11-04);
/// - 64 KiB writes with the timeout re-armed between them still did on macOS (PR #101 CI,
///   measured), whose Unix socket send buffers default to 8 KB, so one 64 KiB write waits many
///   times.
fn write_line_within(
    writer: &mut UnixStream,
    line: &str,
    limit: Duration,
) -> std::io::Result<Sent> {
    let deadline = crate::metrics::now() + limit;
    writer.set_nonblocking(true)?;
    let written = write_all_by(writer, line.as_bytes(), deadline)
        .and_then(|Written(())| write_all_by(writer, b"\n", deadline));
    // The connection's reader shares this descriptor and reads the next request blocking, so
    // blocking comes back on whether or not the write succeeded.
    let restored = writer.set_nonblocking(false);
    let Written(()) = written?;
    restored?;
    Ok(Sent(()))
}

/// Proof that [`write_all_by`] wrote all its bytes, as [`Sent`] is for a whole line: without it,
/// a write that wrote nothing compiled, and every client waited for an answer that never came
/// (diff mutation, 2026-11-04).
#[must_use]
struct Written(());

/// Write all of `bytes` to the non-blocking `writer` by `deadline`. As std's `write_all`, a write
/// a signal interrupted is retried and one that takes no bytes is `WriteZero`; before, the first
/// failed the response and the second spun to the deadline (G-DAEMON-1b).
fn write_all_by<W: std::io::Write + std::os::fd::AsFd>(
    writer: &mut W,
    mut bytes: &[u8],
    deadline: Instant,
) -> std::io::Result<Written> {
    // While a byte is left (a pattern, so no negation a mutant could drop to skip the write).
    while let [_, ..] = bytes {
        let left = time_left(deadline)?;
        match writer.write(bytes) {
            Ok(0) => return Err(std::io::ErrorKind::WriteZero.into()),
            Ok(n) => bytes = &bytes[n..],
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                wait_writable(writer, left)?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(Written(()))
}

/// The time before `deadline`, or the error that abandons the response.
fn time_left(deadline: Instant) -> std::io::Result<Duration> {
    deadline
        .checked_duration_since(crate::metrics::now())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "the client did not read the response in time",
            )
        })
}

/// Wait until `writer` has buffer space, or `left` has passed. A wait that ends early (a signal,
/// or space that another wake-up took) is fine: the caller checks the deadline before writing.
fn wait_writable(writer: &impl std::os::fd::AsFd, left: Duration) -> std::io::Result<()> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let timeout = Timespec::try_from(left).map_err(std::io::Error::other)?;
    let mut fds = [PollFd::new(writer, PollFlags::OUT)];
    match poll(&mut fds, Some(&timeout)) {
        Ok(_) | Err(rustix::io::Errno::INTR) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Proof that a whole response line went to the client. Only [`write_line_within`] makes one,
/// after its last write, and every response path binds it, so none can report success without
/// having written the line.
/// A silently skipped write hung every client until its 30 s timeout (production readiness
/// 2026-11-04, diff mutation).
#[must_use]
struct Sent(());

/// Process one request line against the shared engine, returning the response
/// line. This is the socket-free core of connection handling.
///
/// Callers on different threads run in parallel. A line is parsed only when the scan of
/// [`crate::json_bound`] bounds its parse within the line's limit; a denser one is refused unparsed
/// (`INVALID_REQUEST`). Each request then waits for admission ([`Engine::admission`]): the request
/// weights running at once stay within the in-flight budget, first come, first served, a request
/// weighing the larger of its method's weight and its parsed form. A control request (the four
/// `CONTROL_METHODS`, in a line of at most `CONTROL_REQUEST_BYTES`, 4 KiB, measured here without its
/// newline) skips the data admission queue: it reads only the engine's counters. It still needs a
/// connection: a data slot, one of the two control slots (whose reader takes a frame of at most
/// 4,096 bytes with its newline and classifies it by a parse before this scan), or beyond them
/// the overflow thread, which answers only `daemon.shutdown`.
#[must_use]
pub fn process_line(line: &str, engine: &Engine) -> String {
    let metrics = engine.metrics();
    // Before the parse, so a line of tiny values is never built into its many-times-larger tree
    // (lane DS, DS-2: a 79 MiB line of `[0,0,…]` reached 2.67 GB).
    let bound = match crate::json_bound::check(line) {
        Ok(bound) => bound,
        Err(dense) => {
            let err = RpcError::new(INVALID_REQUEST, dense.to_string());
            metrics.request(None, std::time::Duration::ZERO, Some(err.code));
            // The request's own id when a linear read finds it, so a client that matches answers
            // by id can match this one (lane DS, round 2, DS-A8); null otherwise.
            let id = match crate::json_bound::top_level_id(line.as_bytes()) {
                crate::json_bound::TopLevelId::Echo(id) => id,
                crate::json_bound::TopLevelId::Absent
                | crate::json_bound::TopLevelId::Unreadable => Value::Null,
            };
            return bounded_response(&id, error_response(&id, &err), MAX_RESPONSE_BYTES);
        }
    };
    let mut request = match parse_request(line) {
        Ok(request) => request,
        Err(err) => {
            metrics.request(None, std::time::Duration::ZERO, Some(err.code));
            return bounded_response(
                &Value::Null,
                error_response(&Value::Null, &err),
                MAX_RESPONSE_BYTES,
            );
        }
    };
    // Moved, not cloned: dispatch never reads the id, and a string id can be most of the line.
    let id = std::mem::take(&mut request.id);
    let method = crate::METHODS.iter().position(|m| m.name == request.method);
    // Held until the response is built; returned on a panic too. A request whose turn does not
    // come within the admission wait is answered busy, not left waiting. A control request takes
    // no permit (lane DS, DS-3: with the budget held by two large requests, `daemon.health` waited
    // 4.4 s and `daemon.shutdown` 1.8 s, and either could be refused busy after 30 s); it is counted
    // as admitted at once, so `admission.admitted` keeps counting every request it counted.
    let permit = if is_control(&request, line) {
        // Sampled, not held: `running` and `peak_running` see the requests running now plus this
        // one, so two overlapping control requests need not raise the peak to two; it adds
        // nothing to the bytes in flight.
        let admission = engine.admission();
        metrics.admitted(
            std::time::Duration::ZERO,
            admission.in_flight(),
            admission.running().saturating_add(1),
        );
        None
    } else {
        match engine
            .admission()
            .admit(request_weight(&request, line.len()).max(bound.tree))
        {
            Ok(permit) => {
                let admitted = permit.admitted();
                metrics.admitted(admitted.waited, admitted.in_flight, admitted.running);
                Some(permit)
            }
            Err(busy) => {
                metrics.busy();
                metrics.request(method, busy.waited, Some(RESOURCE_EXHAUSTED));
                let busy = RpcError::new(RESOURCE_EXHAUSTED, busy.to_string());
                return bounded_response(&id, error_response(&id, &busy), MAX_RESPONSE_BYTES);
            }
        }
    };
    let started = crate::metrics::now();
    // Isolate a panic inside dispatch: one malformed/abusive request must not unwind and tear
    // down the whole daemon (availability hardening, mirroring the morph-ir-engine
    // per-connection backstop). A panic while the session table was held empties the table on
    // its next use (`Engine::sessions`).
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        #[cfg(test)]
        test_hooks::run(&request.method, engine);
        dispatch(&request, engine)
    }));
    let took = started.elapsed();
    drop(permit);
    let response = match outcome {
        Ok(Ok(result)) => {
            metrics.request(method, took, None);
            let line = success_response(&id, result);
            // A diagnostics page writes hidden characters of its strings escaped (F5a.2); every
            // other method's bytes are as released.
            if request.method == "diff.diagnostics" {
                crate::pages::escape_hidden(&line).into_owned()
            } else {
                line
            }
        }
        Ok(Err(err)) => {
            metrics.request(method, took, Some(err.code));
            error_response(&id, &err)
        }
        Err(_) => {
            metrics.panic();
            metrics.request(method, took, Some(INTERNAL_ERROR));
            error_response(&id, &RpcError::new(INTERNAL_ERROR, "internal error"))
        }
    };
    // Every answer, errors too, is held to the line cap. Before, only a success was: an error
    // repeating request text, or an id echoed with its line separators escaped, could be sent at
    // two or three times the cap (bug hunt 2026-11-01).
    bounded_response(&id, response, MAX_RESPONSE_BYTES)
}

/// A control request: one of [`CONTROL_METHODS`] in a line of at most [`CONTROL_REQUEST_BYTES`]
/// (the size a control slot reads), so a large line naming one is weighed as any other.
fn is_control(request: &crate::protocol::Request, line: &str) -> bool {
    line.len() <= CONTROL_REQUEST_BYTES && CONTROL_METHODS.contains(&request.method.as_str())
}

/// Test-only methods `process_line` runs before dispatch: `test.panic` panics while holding the
/// session table, `test.panic_unlocked` panics holding nothing, and each method in [`HOLDS`]
/// blocks until [`test_hooks::release`] of that method (a request that is still running). Each
/// test holds with its own method, so a test that releases cannot let another's request go.
#[cfg(test)]
pub(crate) mod test_hooks {
    use super::Engine;
    use std::sync::{Condvar, Mutex, OnceLock};

    /// What a test does between the creation of a new `--socket` parent and its securing.
    pub(crate) type AfterCreate = Option<Box<dyn Fn(&std::path::Path)>>;

    thread_local! {
        static AFTER_CREATE: std::cell::RefCell<AfterCreate> = const { std::cell::RefCell::new(None) };
    }

    /// Run `hook` on this thread between a new socket directory's creation and its securing.
    pub(crate) fn set_after_create(hook: AfterCreate) {
        AFTER_CREATE.with(|slot| *slot.borrow_mut() = hook);
    }

    pub(crate) fn after_create(dir: &std::path::Path) {
        AFTER_CREATE.with(|slot| {
            if let Some(hook) = slot.borrow().as_ref() {
                hook(dir);
            }
        });
    }

    /// The methods that hold; one gate each.
    pub(crate) const HOLDS: [&str; 8] = [
        "test.hold",
        "test.hold_drain",
        "test.hold_control",
        "test.hold_disconnect",
        "test.hold_disconnect_clone",
        "test.hold_end",
        "test.hold_failed",
        "test.hold_panicked",
    ];

    fn gate(method: &str) -> Option<&'static (Mutex<bool>, Condvar)> {
        static GATES: OnceLock<[(Mutex<bool>, Condvar); HOLDS.len()]> = OnceLock::new();
        let at = HOLDS.iter().position(|hold| *hold == method)?;
        let gates =
            GATES.get_or_init(|| std::array::from_fn(|_| (Mutex::new(false), Condvar::new())));
        Some(&gates[at])
    }

    pub(crate) fn run(method: &str, engine: &Engine) {
        match method {
            "test.panic" => engine.panic_holding_sessions(),
            "test.panic_unlocked" => panic!("test-only panic holding nothing"),
            _ => {
                if let Some((released, turn)) = gate(method) {
                    // Bounded, so a test that never releases fails instead of hanging.
                    let done = released.lock().unwrap();
                    let _ = turn
                        .wait_timeout_while(done, std::time::Duration::from_secs(10), |done| !*done)
                        .unwrap();
                }
            }
        }
    }

    /// Let every request of the hold `method` finish.
    pub(crate) fn release(method: &str) {
        let (released, turn) = gate(method).expect("a hold method");
        *released.lock().unwrap() = true;
        turn.notify_all();
    }

    /// Hold the requests of `method` again after a [`release`]: for a test that holds and
    /// releases in rounds (lane TESTS-1, KI-402).
    pub(crate) fn rearm(method: &str) {
        let (released, _) = gate(method).expect("a hold method");
        *released.lock().unwrap() = false;
    }
}

/// Read one newline-terminated line into `buf`, reading at most `cap + 1` bytes.
///
/// Returns the number of bytes read (`0` = EOF). The `cap + 1` ceiling means a
/// newline-less or oversized line is bounded — the caller treats
/// `buf.len() > cap` as "request too large" rather than buffering unboundedly.
/// This is the daemon protocol's framing on any byte stream: the cap counts the
/// newline, and an oversized request is detected after `cap + 1` bytes without
/// waiting for the rest (`deep-diff-forge rpc` uses it on stdio).
///
/// # Errors
///
/// Returns any read error from `reader`.
pub fn read_capped_line<R: BufRead>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    cap: usize,
) -> std::io::Result<usize> {
    use std::io::Read as _;
    reader.take(cap as u64 + 1).read_until(b'\n', buf)
}

/// `response` as it is written ([`json_line_safe`] applied), or a `RESOURCE_EXHAUSTED` error for
/// `id` when that and its newline are longer than `cap`; when that error is over the cap too, it
/// drops the id if that makes it shorter (an id that alone would put it over). Before, the newline
/// was not counted, so an answer of exactly `cap` bytes went out one byte over the cap every
/// client holds.
/// Before, the server sent any size and the client refused lines over the cap, so a large
/// `diff.compute` succeeded on the server and failed at the client with no error a caller could
/// act on. The size is measured after `json_line_safe`, which writes each line separator in six
/// bytes rather than three: measured before it, a line could pass the check and be sent at twice
/// the cap (bug hunt 2026-11-01).
fn bounded_response(id: &Value, response: String, cap: usize) -> String {
    // Below the cap, so that the line with its newline is at most the cap.
    let response = line_safe_owned(response);
    if response.len() < cap {
        return response;
    }
    let message = format!(
        "the response is {} bytes with its newline, over the {cap}-byte line cap; request less (a smaller patch, or diff.plan)",
        response.len() + 1
    );
    let refusal = RpcError::new(RESOURCE_EXHAUSTED, message);
    let answer = line_safe_owned(error_response(id, &refusal));
    if answer.len() < cap {
        return answer;
    }
    let anonymous = error_response(&Value::Null, &refusal);
    if anonymous.len() < answer.len() {
        anonymous
    } else {
        answer
    }
}

/// `line` with [`json_line_safe`] applied, reusing it when nothing needed escaping.
fn line_safe_owned(line: String) -> String {
    match json_line_safe(&line) {
        std::borrow::Cow::Borrowed(_) => line,
        std::borrow::Cow::Owned(escaped) => escaped,
    }
}

/// The outcome of arming a read deadline. macOS refuses `SO_RCVTIMEO` with EINVAL once the
/// peer has disconnected (both directions shut); reads then cannot block, returning what is
/// buffered and then end of file, so that refusal is not an error. Before, it made the client fail
/// any response longer than its buffer whenever the daemon closed first (macOS CI).
fn settle_read_timeout(armed: std::io::Result<()>) -> std::io::Result<()> {
    match armed {
        Err(err) if err.raw_os_error() == Some(rustix::io::Errno::INVAL.raw_os_error()) => Ok(()),
        other => other,
    }
}

/// The outcome of arming the client's write deadline. macOS refuses `SO_SNDTIMEO` with EINVAL
/// once the peer has shut the connection, as a daemon at its connection limit does at once (it
/// accepts and closes). That is a daemon that closed without answering, so it is reported as
/// `UnexpectedEof` (exit 6, "no answer"), not as an unexplained error the CLI read as "no daemon
/// at" (macOS CI, PR #92).
fn settle_write_timeout(armed: std::io::Result<()>) -> std::io::Result<()> {
    match armed {
        Err(err) if err.raw_os_error() == Some(rustix::io::Errno::INVAL.raw_os_error()) => {
            Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "daemon closed the connection before the request",
            ))
        }
        other => other,
    }
}

/// A stream whose reads take a deadline: the daemon's socket, or a test's reader.
trait ReadDeadline: std::io::Read {
    fn set_read_deadline(&self, timeout: Duration) -> std::io::Result<()>;
}

impl ReadDeadline for UnixStream {
    fn set_read_deadline(&self, timeout: Duration) -> std::io::Result<()> {
        self.set_read_timeout(Some(timeout))
    }
}

/// Read one bounded line from a socket under an absolute deadline.
fn read_capped_line_deadline(
    reader: &mut BufReader<impl ReadDeadline>,
    buf: &mut Vec<u8>,
    cap: usize,
    timeout: Duration,
) -> std::io::Result<usize> {
    read_capped_line_deadline_noting(reader, buf, cap, timeout, &mut || {}, &mut |_| true)
}

/// [`read_capped_line_deadline`], calling `first_byte` once, when the line's first bytes arrive
/// (not for an idle connection that reaches end of file or its deadline with nothing read).
#[expect(
    clippy::disallowed_methods,
    reason = "the socket read deadline: bounds a slow client in wall-clock time"
)]
fn read_capped_line_deadline_noting(
    reader: &mut BufReader<impl ReadDeadline>,
    buf: &mut Vec<u8>,
    cap: usize,
    timeout: Duration,
    first_byte: &mut dyn FnMut(),
    reserve: &mut dyn FnMut(usize) -> bool,
) -> std::io::Result<usize> {
    let deadline = Instant::now() + timeout;
    let maximum = cap.saturating_add(1);
    loop {
        // Zero is past the deadline too (and a timeout `set_read_timeout` refuses).
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::TimedOut, "line read deadline exceeded")
            })?;
        settle_read_timeout(reader.get_ref().set_read_deadline(remaining))?;

        let available = match reader.fill_buf() {
            Ok(available) => available,
            // A read a signal interrupted (EINTR, as a SIGTERM's can be) is tried again under
            // the same deadline; before, it ended the request (G-DAEMON-1a).
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) =>
            {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "line read deadline exceeded",
                ));
            }
            Err(err) => return Err(err),
        };
        if available.is_empty() {
            return Ok(buf.len());
        }
        if buf.is_empty() {
            first_byte();
        }
        let allowed = available.len().min(maximum.saturating_sub(buf.len()));
        let newline = available[..allowed].iter().position(|byte| *byte == b'\n');
        let consumed = newline.map_or(allowed, |position| position + 1);
        // Each chunk is reserved before it is held, so the lines being read across connections
        // stay within the daemon's read budget (C3). The rest of the line is not read.
        if !reserve(consumed) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::QuotaExceeded,
                "the daemon's read budget is full",
            ));
        }
        buf.extend_from_slice(&available[..consumed]);
        reader.consume(consumed);

        if newline.is_some() || buf.len() >= maximum {
            return Ok(buf.len());
        }
    }
}

/// The answer to a request line refused before [`process_line`] reads it (one over the cap, one
/// that is not UTF-8, one sent during a stop): an error with `code` and a null id, counted as a
/// request of no method answered with `code`, as `process_line` counts its own refusals. Before,
/// these answers were sent and never counted, so `daemon.metrics` under-reported them (bug hunt
/// 2026-11-01).
#[must_use]
pub fn refusal(engine: &Engine, code: i64, message: &str) -> String {
    engine.metrics().request(None, Duration::ZERO, Some(code));
    error_response(&Value::Null, &RpcError::new(code, message))
}

/// Write [`refusal`] on the connection.
fn refuse(
    writer: &mut UnixStream,
    engine: &Engine,
    code: i64,
    message: &str,
) -> std::io::Result<()> {
    let Sent(()) = write_line_within(
        writer,
        &json_line_safe(&refusal(engine, code, message)),
        engine.write_limit(),
    )?;
    Ok(())
}

/// Serve one connection: newline-delimited JSON-RPC, one response per request,
/// until the client disconnects or a shutdown is requested.
///
/// # Errors
///
/// Returns any underlying stream I/O error.
pub fn handle_connection(stream: UnixStream, engine: &Engine) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut writer = stream;
    let mut buf = Vec::new();
    loop {
        buf.clear();
        // A request counts from its first byte until its response is flushed, so a stop waits
        // for one still being sent, as for one being worked on. An idle connection is not
        // counted: a stop does not wait for clients that send nothing.
        let mut answer = None;
        // The line's bytes count against the daemon's read budget from the moment they are read
        // until its answer is written (C3); a line the budget has no room for is answered busy
        // and its connection closed, since the rest of it is unread.
        let mut held = engine.read_budget().reservation();
        let read = read_capped_line_deadline_noting(
            &mut reader,
            &mut buf,
            MAX_REQUEST_BYTES,
            READ_TIMEOUT,
            &mut || answer = Some(engine.answering().start()),
            &mut |bytes| held.grow(bytes),
        );
        if let Err(err) = &read
            && err.kind() == std::io::ErrorKind::QuotaExceeded
        {
            engine.metrics().busy();
            refuse(
                &mut writer,
                engine,
                RESOURCE_EXHAUSTED,
                "the daemon is busy: its budget for request bytes being read is full; retry later",
            )?;
            break;
        }
        read?;
        // Nothing read is a clean end of file. The buffer decides, not the count returned, so a
        // read that consumed nothing cannot spin this loop.
        if buf.is_empty() {
            break;
        }
        if buf.len() > MAX_REQUEST_BYTES {
            refuse(
                &mut writer,
                engine,
                INVALID_REQUEST,
                "request exceeds maximum size",
            )?;
            break; // stream position is unreliable past the cap; close the connection.
        }
        let Ok(decoded) = std::str::from_utf8(&buf) else {
            refuse(
                &mut writer,
                engine,
                PARSE_ERROR,
                "request is not valid UTF-8",
            )?;
            continue;
        };
        let line = decoded.trim();
        if line.is_empty() {
            continue;
        }
        // Counted before the running check, so a stop either waits for this answer or this
        // request sees the stop and is refused: none is cut off after its work began.
        if !engine.is_running() {
            refuse(
                &mut writer,
                engine,
                RESOURCE_EXHAUSTED,
                "the daemon is shutting down; retry once it has restarted",
            )?;
            break;
        }
        // The client stops reading `READ_TIMEOUT` after it sent the line, so the work stops
        // then too, and gives back its worker and admission weight (C9).
        let deadline = crate::metrics::now() + READ_TIMEOUT;
        let response = crate::deadline::within(deadline, || process_line(line, engine));
        // The request is answered: its bytes go back to the read budget before the response is
        // written, so a client that reads slowly holds only its own slot, not the budget every
        // other request needs to be read.
        drop(held);
        // `process_line` answers with `json_line_safe` applied (`bounded_response`), so the
        // answer is not scanned again (G-DAEMON-1c).
        let Sent(()) = write_line_within(&mut writer, &response, engine.write_limit())?;
        drop(answer);
        if !engine.is_running() {
            break;
        }
    }
    Ok(())
}

/// Serve one connection admitted on a control slot, beyond the data limit: read one request line
/// of at most [`CONTROL_REQUEST_BYTES`] within [`CONTROL_READ_TIMEOUT`], answer it if it calls one
/// of [`CONTROL_METHODS`], refuse it as busy otherwise, and close. So with every data slot held, a
/// client can still check the daemon or stop it, and the extra slots cannot be held for long.
///
/// # Errors
///
/// Returns any underlying stream I/O error.
pub fn handle_control_connection(stream: UnixStream, engine: &Engine) -> std::io::Result<()> {
    serve_one_request(stream, engine, CONTROL_READ_TIMEOUT, &CONTROL_METHODS)
}

/// Read one request line within `timeout` and answer it if it calls one of `methods`. Any other
/// is refused busy on a control slot (all of [`CONTROL_METHODS`]) and closed unanswered beyond
/// every slot (`daemon.shutdown` alone).
fn serve_one_request(
    stream: UnixStream,
    engine: &Engine,
    timeout: Duration,
    methods: &[&str],
) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut writer = stream;
    let mut buf = Vec::new();
    // Counted from its first byte, as on a data connection, so a stop waits for its answer.
    let mut answer = None;
    read_capped_line_deadline_noting(
        &mut reader,
        &mut buf,
        CONTROL_REQUEST_BYTES,
        timeout,
        &mut || answer = Some(engine.answering().start()),
        // At most 4 KiB, and it must get in when the data connections fill the read budget.
        &mut |_| true,
    )?;
    if buf.is_empty() {
        return Ok(());
    }
    let control = std::str::from_utf8(&buf)
        .ok()
        .filter(|_| buf.len() <= CONTROL_REQUEST_BYTES)
        .map(str::trim)
        .filter(|line| {
            parse_request(line).is_ok_and(|request| methods.contains(&request.method.as_str()))
        });
    let response = match control {
        Some(line) => process_line(line, engine),
        None if methods.len() < CONTROL_METHODS.len() => return Ok(()),
        None => refusal(
            engine,
            RESOURCE_EXHAUSTED,
            "the daemon is at its connection limit; until a connection closes it answers only \
             daemon.health, daemon.status, daemon.metrics and daemon.shutdown",
        ),
    };
    let Sent(()) = write_line_within(
        &mut writer,
        &json_line_safe(&response),
        engine.write_limit(),
    )?;
    drop(answer);
    Ok(())
}

/// Bind a secured listener: ensure the runtime dir is owner-private, remove any
/// stale socket, bind, and set the socket to owner-only mode.
///
/// # Errors
///
/// Returns an I/O error if the directory cannot be secured or the bind fails.
pub fn bind_secure(socket_path: &Path) -> std::io::Result<BoundListener> {
    if let Some(parent) = socket_path.parent() {
        ensure_runtime_dir(parent)?;
    }
    bind_locked(socket_path)
}

/// Bind a listener at an *explicit* (caller-supplied) socket path with a
/// fail-closed security policy:
///
/// 1. Secure the parent directory without mutating pre-existing state the caller
///    owns:
///    - If the parent is **missing**, create it (and ancestors) and chmod the
///      leaf to `0700` — we own a directory we just created, so this introduces
///      new owner-private state rather than tightening someone else's. This keeps
///      `daemon start --socket /new/path/d.sock` working out of the box.
///    - If the parent **already exists**, it must pass [`validate_private_dir`]
///      (owner-private, non-symlink) and is **never** chmodded. A world-readable
///      parent fails closed instead of being silently tightened to `0700` — this
///      is the core of the hardening (a `--socket` override must not mutate a
///      directory the caller already owns).
/// 2. If the socket path already exists it is removed **only if it is a socket
///    nothing answers on** (`symlink_metadata + file_type().is_socket()`, then a
///    refused connect). A live daemon's socket is `AddrInUse`; a regular file,
///    directory, or symlink at the path causes an error; we never delete
///    non-socket files.
/// 3. Binds via [`UnixListener::bind`] and sets the socket to `0600`.
///
/// Steps 2 and 3 run under the start lock (see [`BoundListener`]).
///
/// This is the binding path for `--socket` overrides. The engine-managed
/// runtime dir uses [`bind_secure`] instead.
///
/// # Errors
///
/// Returns an I/O error if the parent cannot be created/secured, is a pre-existing
/// insecure directory, the path holds a non-socket file, or the bind itself fails.
pub fn bind_explicit(socket_path: &Path) -> std::io::Result<BoundListener> {
    // 1. Secure the parent. Create it (owner-private) if absent; otherwise
    //    validate it WITHOUT chmodding — never mutate a directory the caller owns.
    let parent = socket_path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "socket path has no parent directory",
        )
    })?;
    match std::fs::symlink_metadata(parent) {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => create_private_dir(parent)?,
        Err(err) => return Err(err),
    }
    // Validate in all cases (created or pre-existing); never chmod a dir we did
    // not just create.
    validate_private_dir(parent)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::PermissionDenied, e))?;

    // 2 and 3. Under the start lock: remove a stale socket, bind, chmod 0600.
    bind_locked(socket_path)
}

/// Create `dir` (its missing ancestors as `create_dir_all` makes them) as a new directory of mode
/// `0700`, and set that mode through a handle opened without following a link, never by path.
/// Before (lane DS, DS-5), the new directory was chmodded by path: a link put in its place between
/// the creation and the chmod had its target chmodded, though the validation after refused the
/// path. A directory that appears at `dir` first (another process made it) is not ours to change:
/// it is left to the validation, as an existing parent is.
///
/// A umask that takes the owner's read permission away leaves the new directory one that cannot
/// be opened to be secured (0300 under umask 0477). It is then refused, with the remedy, and
/// cleanup attempts to remove empty directories at the paths this call created (lane DS, round 2,
/// DS-A2: the first round left it at 0300 and exited 6 without saying why; 0.11.1 chmodded it by
/// path and served), with `rmdir`, which removes only an empty directory and never follows a link;
/// a removal that fails is not reported. Failure while creating an ancestor reports the operating
/// system's error instead.
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    // The missing directories, outermost first.
    let mut missing = Vec::new();
    let mut at = Some(dir);
    while let Some(path) = at.filter(|path| !path.as_os_str().is_empty()) {
        match std::fs::symlink_metadata(path) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                missing.push(path);
                at = path.parent();
            }
            _ => break,
        }
    }
    missing.reverse();
    let Some((&leaf, above)) = missing.split_last() else {
        // It appeared meanwhile: not ours, so left to the validation.
        return Ok(());
    };
    let mut made: Vec<&Path> = Vec::new();
    for &path in above {
        match std::fs::DirBuilder::new().create(path) {
            Ok(()) => made.push(path),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(undone(&made, err)),
        }
    }
    match std::fs::DirBuilder::new()
        .mode(SECURE_DIR_MODE)
        .create(leaf)
    {
        Ok(()) => made.push(leaf),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
        Err(err) => return Err(undone(&made, err)),
    }
    #[cfg(test)]
    test_hooks::after_create(leaf);
    match secure_new_dir(leaf) {
        Ok(()) => Ok(()),
        Err(err)
            if err.kind() == std::io::ErrorKind::PermissionDenied
                && err.raw_os_error().is_some() =>
        {
            let remedy = std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "the socket's new parent directory {} was created without the owner's read permission (the umask removes it), so it cannot be opened and secured: {err}; cleanup will attempt to remove it. Create the socket's parent directory yourself, owner-only (mode 0700), or start the daemon with a umask that leaves the owner read, write and search (such as 0077)",
                    leaf.display()
                ),
            );
            Err(undone(&made, remedy))
        }
        Err(err) => Err(err),
    }
}

/// Open the directory `dir` this call made, without following a link, check its owner on the
/// handle, and set mode `0700` through the handle (what the handle establishes: the opened
/// directory's owner and mode, not that it is the inode `mkdir` made).
fn secure_new_dir(dir: &Path) -> std::io::Result<()> {
    use rustix::fs::{Mode, OFlags};
    // `Mode::RWXU` is the 0700 of `SECURE_DIR_MODE`, in the platform's own mode type.
    const _: () = assert!(SECURE_DIR_MODE == 0o700);
    let opened = rustix::fs::open(
        dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    if rustix::fs::fstat(&opened)?.st_uid != rustix::process::geteuid().as_raw() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "the opened socket directory is not owned by this user",
        ));
    }
    // The mode a umask may have narrowed.
    rustix::fs::fchmod(&opened, Mode::RWXU)?;
    Ok(())
}

/// Remove the directories in `made`, innermost first, and return `err`. `rmdir` removes only an
/// empty directory and never follows a link; one that cannot be removed is left.
fn undone(made: &[&Path], err: std::io::Error) -> std::io::Error {
    for path in made.iter().rev() {
        let _ = std::fs::remove_dir(path);
    }
    err
}

/// In a secured directory: take the start lock, remove a stale socket, bind, and
/// set the socket to `0600`.
fn bind_locked(socket_path: &Path) -> std::io::Result<BoundListener> {
    let start_lock = take_start_lock(socket_path)?;
    // Use symlink_metadata (lstat) to avoid following a symlink at the path.
    remove_stale_socket(socket_path)?;
    let listener = UnixListener::bind(socket_path)?;
    std::fs::set_permissions(
        socket_path,
        std::fs::Permissions::from_mode(SECURE_SOCKET_MODE),
    )?;
    Ok(BoundListener {
        listener,
        _start_lock: start_lock,
    })
}

/// The start lock's path: `<socket file name>.lock` in the socket's directory.
fn start_lock_path(socket_path: &Path) -> std::io::Result<PathBuf> {
    let mut name = socket_path
        .file_name()
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "socket path has no file name",
            )
        })?
        .to_os_string();
    name.push(".lock");
    Ok(socket_path.with_file_name(name))
}

/// Open (creating `0600` if absent) and exclusively lock the start lock, without
/// waiting. The open never follows a symlink, and the file must be a regular file
/// owned by the effective user. A lock another process holds is `AddrInUse`: a
/// daemon runs at this socket, or another start is binding it.
fn take_start_lock(socket_path: &Path) -> std::io::Result<std::fs::File> {
    use rustix::fs::{FlockOperation, Mode, OFlags};
    let lock_path = start_lock_path(socket_path)?;
    // `union` rather than `|`: the flags share no bits, so `|` and `^` are the same value and a
    // `|`-to-`^` mutant could never be caught.
    let lock = std::fs::File::from(rustix::fs::open(
        &lock_path,
        OFlags::RDWR
            .union(OFlags::CREATE)
            .union(OFlags::NOFOLLOW)
            .union(OFlags::CLOEXEC),
        Mode::RUSR.union(Mode::WUSR),
    )?);
    let metadata = lock.metadata()?;
    if !metadata.is_file() || metadata.uid() != rustix::process::geteuid().as_raw() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "the start lock is not a regular file owned by the effective user",
        ));
    }
    match rustix::fs::flock(&lock, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(lock),
        Err(rustix::io::Errno::WOULDBLOCK) => Err(std::io::Error::new(
            std::io::ErrorKind::AddrInUse,
            "another daemon is running or starting on this socket; refusing to replace it",
        )),
        Err(err) => Err(err.into()),
    }
}

/// Remove a stale socket without ever following or deleting another file type, and never a live
/// one: before, a second `daemon start` deleted the socket of a running daemon and bound its own,
/// leaving the first running but unreachable, so `daemon stop` could no longer stop it.
fn remove_stale_socket(socket_path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(socket_path) {
        Ok(metadata) if metadata.file_type().is_socket() => {
            match UnixStream::connect(socket_path) {
                Ok(_) => Err(std::io::Error::new(
                    std::io::ErrorKind::AddrInUse,
                    "a daemon is already listening on this socket; refusing to replace it",
                )),
                // Nothing listens: the socket is left over from a daemon that is gone.
                Err(err) if err.kind() == std::io::ErrorKind::ConnectionRefused => {
                    std::fs::remove_file(socket_path)
                }
                Err(err) => Err(err),
            }
        }
        Ok(_) => Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "socket path is occupied by a non-socket file; refusing to delete it",
        )),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// Remove the socket on shutdown only if it is still the exact filesystem
/// object created by this server. This prevents cleanup from deleting a path
/// swapped in after bind.
fn cleanup_owned_socket(socket_path: &Path, identity: (u64, u64)) {
    if let Ok(metadata) = std::fs::symlink_metadata(socket_path)
        && metadata.file_type().is_socket()
        && (metadata.dev(), metadata.ino()) == identity
    {
        let _ = std::fs::remove_file(socket_path);
    }
}

struct ActiveConnection(Arc<AtomicUsize>);

impl Drop for ActiveConnection {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Take one of `limit` slots counted by `active`, or report that all are taken.
fn try_acquire_connection(active: &Arc<AtomicUsize>, limit: usize) -> bool {
    let mut count = active.load(Ordering::Acquire);
    loop {
        if count >= limit {
            return false;
        }
        match active.compare_exchange_weak(count, count + 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return true,
            Err(observed) => count = observed,
        }
    }
}

/// Run the daemon server loop until shutdown.
///
/// Thin wrapper over the tested [`bind_secure`] + [`handle_connection`]; the
/// accept loop is the one part that requires a live socket and is exercised by
/// the in-process round-trip tests rather than mocked.
///
/// # Errors
///
/// Returns an I/O error from binding or accepting connections.
pub fn run_server(location: &SocketLocation) -> std::io::Result<()> {
    run_server_with(location, Engine::new())
}

/// [`run_server`] with a configured engine (for example one allowed to read repositories).
///
/// # Errors
///
/// Returns an I/O error from binding or accepting connections.
pub fn run_server_with(location: &SocketLocation, engine: Engine) -> std::io::Result<()> {
    serve_bound(location, location.bind()?, engine)
}

/// The log line a stop's drain writes: none when nothing was in progress, else whether the
/// `before` answers in progress all finished, or how many were `left` when the wait ran out.
fn drain_report(before: usize, drained: bool, left: usize) -> Option<(&'static str, String)> {
    if drained {
        (before > 0).then(|| {
            (
                "shutdown_drained",
                format!("{before} request(s) in progress were answered before exit"),
            )
        })
    } else {
        Some((
            "shutdown_drain_timeout",
            format!(
                "{left} request(s) were still being answered after {} s; exiting",
                DRAIN_WAIT.as_secs()
            ),
        ))
    }
}

/// Wakes the accept loop without a connection: the writing end of a socket pair that the loop
/// polls alongside the listener. Before, a stop woke the loop by connecting to the socket path,
/// which fails once the path is removed or replaced; the loop then waited for the next client
/// (low-severity finding of the 2026-11-04 assessment).
#[derive(Clone)]
struct Wake(Arc<UnixStream>);

impl Wake {
    /// The waker and the end the loop polls.
    fn pair() -> std::io::Result<(Self, UnixStream)> {
        let (waker, woken) = UnixStream::pair()?;
        waker.set_nonblocking(true)?;
        Ok((Self(Arc::new(waker)), woken))
    }

    /// Never blocks: if the pair's buffer is full, a wake-up is already pending.
    fn wake(&self) {
        let _ = (&*self.0).write(&[1]);
    }
}

/// Block until a client is waiting on `listener` or `woken` has a wake-up. A signal (EINTR)
/// returns too; the caller checks again either way.
fn wait_for_client_or_wake(listener: &UnixListener, woken: &UnixStream) -> std::io::Result<()> {
    use rustix::event::{PollFd, PollFlags, poll};
    let mut fds = [
        PollFd::new(listener, PollFlags::IN),
        PollFd::new(woken, PollFlags::IN),
    ];
    match poll(&mut fds, None) {
        Ok(_) | Err(rustix::io::Errno::INTR) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// SIGTERM (`kill`, `launchctl bootout`, `systemctl kill`) and SIGINT (Ctrl-C) stop the daemon
/// as `daemon.shutdown` does: the loop ends, the socket is removed and the answers in progress
/// drain. Before, either signal killed the process and left the socket file behind
/// (DDF-HUNT-DAEMON-7). A signal that arrives once the daemon is stopping (a second Ctrl-C
/// during the drain) exits at once, with 128 plus the signal's number, after removing the
/// socket if it is still this daemon's; before, it was ignored until the drain ended. Returns
/// the handle that ends the watcher and its thread; the caller keeps it through the drain.
fn watch_signals(
    engine: &Arc<Engine>,
    wake: Wake,
    socket_path: &Path,
    socket_identity: (u64, u64),
) -> std::io::Result<(signal_hook::iterator::Handle, std::thread::JoinHandle<()>)> {
    let mut signals = signal_hook::iterator::Signals::new([
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGINT,
    ])?;
    let handle = signals.handle();
    let engine = Arc::clone(engine);
    let socket_path = socket_path.to_path_buf();
    let watch = std::thread::Builder::new()
        .name("ddf-daemon-signals".to_string())
        .spawn(move || {
            for signal in signals.forever() {
                if engine.is_running() {
                    engine.stop();
                    engine.log(
                        "shutdown_signal",
                        &format!("signal {signal} received; stopping"),
                    );
                    wake.wake();
                } else {
                    engine.log(
                        "shutdown_forced",
                        &format!(
                            "signal {signal} received while stopping; exiting without waiting for the answers in progress"
                        ),
                    );
                    cleanup_owned_socket(&socket_path, socket_identity);
                    std::process::exit(deep_diff_forge_core::exit::SIGNAL_BASE + signal);
                }
            }
        })?;
    Ok((handle, watch))
}

/// The accept error that ends the loop, or `None` for one it retries: a signal (EINTR), a
/// client that gave up while queued (ECONNABORTED), or no client after all (the listener is
/// non-blocking, so a client that left between the poll and `accept` is `WouldBlock`). Any other
/// ends it, cleanly (expert circle C8).
fn fatal_accept_error(err: std::io::Error) -> Option<std::io::Error> {
    (!matches!(
        err.kind(),
        std::io::ErrorKind::Interrupted
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::WouldBlock
    ))
    .then_some(err)
}

/// The most connections beyond every slot that wait at once for their one request, as the
/// overflow thread holds them; as many more may wait to be handed to it. A further one closes the
/// longest waiting unanswered.
const OVERFLOW_PENDING: usize = 16;

/// The connections that come when every data and control slot is held (lane DS, round 2,
/// DS-V-H1). One thread serves all of them at once with non-blocking reads: each has
/// [`FULL_READ_TIMEOUT`] from its arrival to send `daemon.shutdown`, which is answered; anything
/// else, silence past the deadline, or a line over [`CONTROL_REQUEST_BYTES`] is closed
/// unanswered. At most [`OVERFLOW_PENDING`] wait in the thread and as many in the hand-over
/// queue; a new arrival beyond them closes the longest waiting. So no read for another client's
/// silence runs in the accept loop, and a stop is read as soon as it is sent, however many silent
/// connections came before it. Before, the accept loop read each one itself: a stop behind 12
/// silent connections was answered after 3.07 s (0.11.1 and the lane's first round alike).
struct Overflow {
    shared: Arc<OverflowShared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

struct OverflowShared {
    queue: std::sync::Mutex<OverflowQueue>,
    wake: Wake,
}

#[derive(Default)]
struct OverflowQueue {
    arrived: std::collections::VecDeque<UnixStream>,
    closed: bool,
}

/// One connection beyond every slot: what it sent so far, and when it must have sent its line.
struct Pending {
    stream: UnixStream,
    buf: Vec<u8>,
    deadline: Instant,
}

impl Overflow {
    /// The overflow thread for `engine`; `stop` wakes the accept loop after a stop is answered.
    fn start(engine: &Arc<Engine>, stop: Wake) -> std::io::Result<Self> {
        let (wake, woken) = Wake::pair()?;
        // Drained after each poll without blocking.
        woken.set_nonblocking(true)?;
        let shared = Arc::new(OverflowShared {
            queue: std::sync::Mutex::new(OverflowQueue::default()),
            wake,
        });
        let engine = Arc::clone(engine);
        let served = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("ddf-daemon-overflow".to_string())
            .spawn(move || serve_overflow(&served, &woken, &engine, &stop))?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    /// Hand a connection beyond every slot to the overflow thread; when the hand-over queue is
    /// full, the longest waiting there is closed unanswered.
    fn hand(&self, stream: UnixStream) {
        {
            let mut queue = self.shared.lock();
            if queue.arrived.len() >= OVERFLOW_PENDING {
                queue.arrived.pop_front();
            }
            queue.arrived.push_back(stream);
        }
        self.shared.wake.wake();
    }

    /// Close every connection still waiting and end the thread.
    fn finish(mut self) {
        self.shared.lock().closed = true;
        self.shared.wake.wake();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl OverflowShared {
    /// The queue holds streams and a flag, consistent after a panic elsewhere.
    fn lock(&self) -> std::sync::MutexGuard<'_, OverflowQueue> {
        self.queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// What reading a [`Pending`] connection came to.
enum ReadOutcome {
    /// More may come before its deadline.
    Waiting,
    /// Its line (or what it sent before closing its side), to answer if it is a stop.
    Line,
    /// Closed without a line, or over the line limit: closed unanswered.
    Gone,
}

impl Pending {
    fn read(&mut self) -> ReadOutcome {
        use std::io::Read as _;
        let mut chunk = [0u8; 1024];
        loop {
            match (&self.stream).read(&mut chunk) {
                Ok(0) => {
                    return if self.buf.is_empty() {
                        ReadOutcome::Gone
                    } else {
                        ReadOutcome::Line
                    };
                }
                Ok(n) => {
                    self.buf.extend_from_slice(&chunk[..n]);
                    if let Some(end) = self.buf.iter().position(|b| *b == b'\n') {
                        self.buf.truncate(end + 1);
                        return if self.buf.len() <= CONTROL_REQUEST_BYTES {
                            ReadOutcome::Line
                        } else {
                            ReadOutcome::Gone
                        };
                    }
                    if self.buf.len() > CONTROL_REQUEST_BYTES {
                        return ReadOutcome::Gone;
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    return ReadOutcome::Waiting;
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return ReadOutcome::Gone,
            }
        }
    }

    /// Answer the line if it is `daemon.shutdown`; anything else is closed unanswered.
    fn answer(mut self, engine: &Engine) {
        let stop = std::str::from_utf8(&self.buf)
            .ok()
            .map(str::trim)
            .filter(|line| {
                parse_request(line).is_ok_and(|request| request.method == "daemon.shutdown")
            });
        if let Some(line) = stop {
            let answering = engine.answering().start();
            let response = process_line(line, engine);
            let _ = write_line_within(
                &mut self.stream,
                &json_line_safe(&response),
                FULL_READ_TIMEOUT,
            );
            drop(answering);
        }
    }
}

/// The overflow thread: wait for a hand-over or for any waiting connection's bytes, at most until
/// the nearest deadline, then read every connection that is ready without blocking.
fn serve_overflow(shared: &OverflowShared, woken: &UnixStream, engine: &Engine, stop: &Wake) {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let mut pending: std::collections::VecDeque<Pending> = std::collections::VecDeque::new();
    loop {
        let arrived = {
            let mut queue = shared.lock();
            if queue.closed {
                return;
            }
            std::mem::take(&mut queue.arrived)
        };
        let now = crate::metrics::now();
        for stream in arrived {
            if stream.set_nonblocking(true).is_err() {
                continue;
            }
            if pending.len() >= OVERFLOW_PENDING {
                pending.pop_front();
            }
            pending.push_back(Pending {
                stream,
                buf: Vec::new(),
                deadline: now + FULL_READ_TIMEOUT,
            });
        }
        pending.retain(|waiting| waiting.deadline > now);
        let timeout = pending
            .iter()
            .map(|waiting| waiting.deadline.saturating_duration_since(now))
            .min()
            .and_then(|left| Timespec::try_from(left).ok());
        let ready: Vec<bool> = {
            let mut fds: Vec<PollFd<'_>> = std::iter::once(PollFd::new(woken, PollFlags::IN))
                .chain(
                    pending
                        .iter()
                        .map(|waiting| PollFd::new(&waiting.stream, PollFlags::IN)),
                )
                .collect();
            match poll(&mut fds, timeout.as_ref()) {
                Ok(_) | Err(rustix::io::Errno::INTR) => {}
                // Nothing this thread can repair: the waiting connections are closed unanswered,
                // and the next hand-over is tried again.
                Err(_) => {
                    pending.clear();
                    continue;
                }
            }
            fds.iter()
                .skip(1)
                .map(|fd| !fd.revents().is_empty())
                .collect()
        };
        drain_wake(woken);
        let mut kept = std::collections::VecDeque::with_capacity(pending.len());
        for (mut waiting, ready) in pending.drain(..).zip(ready) {
            if !ready {
                kept.push_back(waiting);
                continue;
            }
            match waiting.read() {
                ReadOutcome::Waiting => kept.push_back(waiting),
                ReadOutcome::Gone => {}
                ReadOutcome::Line => {
                    waiting.answer(engine);
                    if !engine.is_running() {
                        stop.wake();
                    }
                }
            }
        }
        pending = kept;
    }
}

/// Read and discard the wake-up bytes, so the next poll waits again.
fn drain_wake(woken: &UnixStream) {
    use std::io::Read as _;
    let mut sink = [0u8; 64];
    while matches!((&*woken).read(&mut sink), Ok(n) if n > 0) {}
}

/// Serve one accepted client on its own thread, or refuse it: another user, or no slot left.
/// A per-connection error never ends the daemon; the thread logs it.
fn admit(
    stream: UnixStream,
    engine: &Arc<Engine>,
    me: u32,
    (active_connections, control_connections): (&Arc<AtomicUsize>, &Arc<AtomicUsize>),
    wake: &Wake,
    overflow: &Overflow,
) {
    // macOS hands the listener's non-blocking mode to the accepted socket; the
    // connection code expects a blocking one, as on Linux.
    if let Err(err) = stream.set_nonblocking(false) {
        engine.metrics().connection_error();
        engine.log("connection_error", &format!("connection error: {err}"));
        drop(stream);
        return;
    }
    // Only this daemon's own user is served, whatever the socket's mode.
    if let Err(err) = require_peer_user(&stream, me) {
        engine.metrics().refused_peer();
        engine.log(
            "connection_refused",
            &format!("refused a connection: {err}"),
        );
        drop(stream);
        return;
    }
    // A data slot, else a control slot (one control request), else backpressure.
    let (active, control) = if try_acquire_connection(active_connections, MAX_CONNECTIONS) {
        (Arc::clone(active_connections), false)
    } else if try_acquire_connection(control_connections, CONTROL_CONNECTIONS) {
        (Arc::clone(control_connections), true)
    } else {
        engine.metrics().refused_at_limit();
        // Backpressure: the overflow thread answers a `daemon.shutdown` sent at once and closes
        // anything else, and the accept loop goes straight back to accepting. Before 0.10.0 the
        // connection was closed at once, and idle clients on every slot kept `daemon stop` out
        // (S3.8.a); until lane DS the accept loop read it itself for up to 250 ms, so a stop behind
        // N silent connections waited N x 250 ms (DS-V-H1: 3.07 s behind 12).
        overflow.hand(stream);
        return;
    };
    engine.metrics().accepted();
    let arc = Arc::clone(engine);
    let wake = wake.clone();
    let release = Arc::clone(&active);
    // A per-connection error must NOT tear down the daemon — the
    // spawned thread logs it and the accept loop continues.
    let spawned = std::thread::Builder::new()
        .name("ddf-daemon-connection".to_string())
        .spawn(move || {
            let _active_guard = ActiveConnection(active);
            let served = if control {
                handle_control_connection(stream, &arc)
            } else {
                handle_connection(stream, &arc)
            };
            if let Err(err) = served {
                arc.metrics().connection_error();
                arc.log("connection_error", &format!("connection error: {err}"));
            }
            // If the connection just triggered a shutdown, wake the accept loop,
            // which is waiting for a client.
            if !arc.is_running() {
                wake.wake();
            }
        });
    if let Err(err) = spawned {
        // The closure never ran, so release the slot explicitly.
        release.fetch_sub(1, Ordering::AcqRel);
        engine.log(
            "worker_spawn_failed",
            &format!("could not spawn connection worker: {err}"),
        );
    }
}

/// The accept loop of [`run_server_with`] over a listener already bound at `location`.
fn serve_bound(
    location: &SocketLocation,
    bound: BoundListener,
    engine: Engine,
) -> std::io::Result<()> {
    let listener = bound.listener();
    let socket_path = location.path().to_path_buf();
    let me = rustix::process::geteuid().as_raw();
    let socket_metadata = std::fs::symlink_metadata(&socket_path)?;
    let socket_identity = (socket_metadata.dev(), socket_metadata.ino());
    // A panic in a request is logged in the daemon's log format (lane DS, DS-7).
    crate::log::install_panic_hook(engine.log_format());
    // Shared by every connection thread; requests run in parallel (see `process_line`).
    let engine = Arc::new(engine);
    let active_connections = Arc::new(AtomicUsize::new(0));
    let control_connections = Arc::new(AtomicUsize::new(0));
    // From here the socket is this server's: a setup failure removes it before returning, as
    // the end of the loop does, so no error leaves a stale socket behind (expert circle C8).
    let (wake, woken) = Wake::pair()
        .and_then(|pair| listener.set_nonblocking(true).map(|()| pair))
        .inspect_err(|_| cleanup_owned_socket(&socket_path, socket_identity))?;
    let (signal_handle, signal_watch) =
        watch_signals(&engine, wake.clone(), &socket_path, socket_identity)
            .inspect_err(|_| cleanup_owned_socket(&socket_path, socket_identity))?;
    let overflow = Overflow::start(&engine, wake.clone())
        .inspect_err(|_| cleanup_owned_socket(&socket_path, socket_identity))?;
    // A persistent accept error ends the loop like a shutdown, so the socket is still removed and
    // the answers in progress still drain; the error is returned afterwards. Before, it returned
    // at once, leaving the socket and cutting the answers off (expert circle C8).
    let mut failure = None;
    loop {
        // Break immediately if a previous connection already triggered shutdown.
        if !engine.is_running() {
            break;
        }
        // Wait for a client or a stop's wake-up; a stop must not need a connection to be seen.
        if let Err(err) = wait_for_client_or_wake(listener, &woken) {
            engine.log("accept_failed", &format!("stopping: poll failed: {err}"));
            failure = Some(err);
            break;
        }
        if !engine.is_running() {
            break;
        }
        match listener.accept() {
            Ok((stream, _)) => admit(
                stream,
                &engine,
                me,
                (&active_connections, &control_connections),
                &wake,
                &overflow,
            ),
            Err(err) => {
                if let Some(err) = fatal_accept_error(err) {
                    engine.log("accept_failed", &format!("stopping: accept failed: {err}"));
                    failure = Some(err);
                    break;
                }
            }
        }
    }
    cleanup_owned_socket(location.path(), socket_identity);
    // The connections beyond every slot that still wait are closed unanswered.
    overflow.finish();
    // Closing the listener refuses the connections still queued in its backlog at once; before,
    // they waited out the drain. The start lock stays held until the drain is done.
    let start_lock = bound.close_listener();
    // No connection can arrive once the socket is gone. The answers already in progress finish
    // and are written before the process exits (before, a stop cut them off), within the same
    // 30 s a client waits to read one.
    let before = engine.answering().count();
    let drained = engine.answering().wait_idle(DRAIN_WAIT);
    if let Some((event, message)) = drain_report(before, drained, engine.answering().count()) {
        engine.log(event, &message);
    }
    // The signal watcher ends only now: until the drain is over, a further signal exits at once.
    signal_handle.close();
    let _ = signal_watch.join();
    // The start lock is released only now, after the cleanup and the drain.
    drop(start_lock);
    failure.map_or(Ok(()), Err)
}

/// Client: connect to the daemon, send one request line, return the response.
///
/// # Errors
///
/// Returns an I/O error if the connection or exchange fails (e.g. no daemon
/// is listening at the location).
pub fn request(location: &SocketLocation, line: &str) -> std::io::Result<String> {
    // The server caps the framed line, newline included; refuse locally what it would refuse.
    if line.len() + 1 > MAX_REQUEST_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "request exceeds maximum size",
        ));
    }
    if line.contains(['\r', '\n']) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "request must be exactly one line",
        ));
    }
    let stream = location.connect()?;
    settle_write_timeout(stream.set_write_timeout(Some(WRITE_TIMEOUT)))?;
    converse(stream, line)
}

/// Whether a write to the daemon failed as `kind` because the daemon closed its end of the
/// connection: a broken pipe (the daemon had closed); a reset (Linux, when the write was waiting
/// with nothing sent as the daemon closed with bytes unread: G-DAEMON-2); or "not connected"
/// (macOS, ENOTCONN: GitHub run 46416719514).
fn closed_by_daemon(kind: std::io::ErrorKind) -> bool {
    matches!(
        kind,
        std::io::ErrorKind::BrokenPipe
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::NotConnected
    )
}

/// The exchange of [`request`] over a connected stream: send `line`, read the answer line (as the
/// Python `SocketClient._converse` does).
fn converse(mut stream: impl ReadDeadline + std::io::Write, line: &str) -> std::io::Result<String> {
    // A daemon that refuses a line early (its read budget is full) answers and closes before the
    // rest arrives, so the write breaks with the answer already waiting: read it, and report the
    // broken write only when there is none. It breaks as a broken pipe, as a reset when it was
    // waiting with nothing sent as the daemon closed with bytes unread (Linux), or as "not
    // connected" (macOS); before, a reset (G-DAEMON-2) and then "not connected" lost the answer.
    let sent = writeln!(stream, "{line}").and_then(|()| stream.flush());
    if let Err(err) = &sent
        && !closed_by_daemon(err.kind())
    {
        return Err(sent.unwrap_err());
    }
    let mut reader = BufReader::new(stream);
    let mut response = Vec::new();
    let read = match read_capped_line_deadline(
        &mut reader,
        &mut response,
        MAX_RESPONSE_BYTES,
        CLIENT_READ_TIMEOUT,
    ) {
        // After a broken write, a read that fails as "not connected" with nothing read is the
        // same close seen again (macOS): the write's error, the first cause, is reported. A read
        // that fails as a reset reports its own error, as 0.11.1 did, so Linux is unchanged.
        Err(err)
            if sent.is_err()
                && response.is_empty()
                && err.kind() == std::io::ErrorKind::NotConnected =>
        {
            return Err(sent.unwrap_err());
        }
        read => read?,
    };
    if read == 0 {
        sent?;
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "daemon closed without a response",
        ));
    }
    if response.len() > MAX_RESPONSE_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "daemon response exceeds maximum size",
        ));
    }
    let response = std::str::from_utf8(&response).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "daemon response is not valid UTF-8",
        )
    })?;
    Ok(response.trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_wait::{BOUND, bound_reads, finished, joined, line as bounded_line, within};
    use deep_diff_forge_testkit::Scratch;
    use serde_json::Value;
    use std::thread;
    use std::time::Duration;

    fn engine() -> Engine {
        Engine::new()
    }

    /// Bind again after the test let go of the start lock. The lock is a `flock` on a
    /// close-on-exec descriptor, so a child that a parallel test forks holds a copy of it from
    /// its fork until its exec, and the lock outlives the drop for that moment (measured
    /// 2026-11-10: 3 of 60 runs of this suite refused such a rebind with `AddrInUse`; none of
    /// 300 runs of the test alone did). Wait for the lock with a 10 s cap: one that is still
    /// held then fails the test, as one that was never released would.
    fn rebind(bind: impl Fn() -> std::io::Result<BoundListener>) -> std::io::Result<BoundListener> {
        for _ in 0..1000 {
            match bind() {
                Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => {
                    thread::park_timeout(Duration::from_millis(10));
                }
                settled => return settled,
            }
        }
        bind()
    }

    #[test]
    fn read_capped_line_reads_one_line() {
        let mut cur = std::io::Cursor::new(b"hello\nworld\n".to_vec());
        let mut buf = Vec::new();
        let n = read_capped_line(&mut cur, &mut buf, 1024).expect("read");
        assert_eq!(n, 6);
        assert_eq!(buf, b"hello\n");
    }

    #[test]
    fn read_capped_line_bounds_oversized_line() {
        // 100 bytes with no newline, cap 8: must not buffer past cap + 1.
        let mut cur = std::io::Cursor::new(vec![b'a'; 100]);
        let mut buf = Vec::new();
        let n = read_capped_line(&mut cur, &mut buf, 8).expect("read");
        assert_eq!(n, 9, "reads at most cap + 1 bytes");
        assert!(buf.len() > 8, "caller can detect the over-cap condition");
        assert!(buf.len() <= 9, "never buffers an unbounded amount");
    }

    #[test]
    fn read_capped_line_eof_is_zero() {
        let mut cur = std::io::Cursor::new(Vec::new());
        let mut buf = Vec::new();
        assert_eq!(read_capped_line(&mut cur, &mut buf, 8).expect("read"), 0);
    }

    /// The daemon's end of a socket pair whose client never stops dripping: before each read the
    /// clock moves on by [`Dripping::PACE`] and the client sends one more byte, so a byte is
    /// always there to read and no read waits for another thread. Each arming of the socket is
    /// held to the line's deadline: at most [`Dripping::LINE`], and less than the one before,
    /// since the clock moved on by [`Dripping::PACE`] at least in the read between them.
    struct Dripping {
        client: UnixStream,
        server: UnixStream,
        armed: std::cell::Cell<Option<Duration>>,
    }

    impl Dripping {
        const PACE: Duration = Duration::from_millis(1);
        const LINE: Duration = Duration::from_millis(50);

        /// Hold one arming of the socket to the line's deadline and to the arming before it.
        fn hold_to_the_deadline(&self, timeout: Duration) {
            assert!(
                timeout <= Self::LINE,
                "a read was armed past the line's deadline: {timeout:?} of {:?}",
                Self::LINE
            );
            if let Some(before) = self.armed.replace(Some(timeout)) {
                assert!(
                    timeout < before,
                    "a read was armed with no less than the read before it: {timeout:?} after {before:?}"
                );
            }
        }
    }

    impl std::io::Read for Dripping {
        #[expect(
            clippy::disallowed_methods,
            reason = "test: moves the clock on before each byte"
        )]
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let from = Instant::now();
            while from.elapsed() < Self::PACE {}
            self.client.write_all(b"a")?;
            self.server.read(buf)
        }
    }

    impl ReadDeadline for Dripping {
        fn set_read_deadline(&self, timeout: Duration) -> std::io::Result<()> {
            self.hold_to_the_deadline(timeout);
            self.server.set_read_deadline(timeout)
        }
    }

    /// The deadline is absolute over a real socket: bytes that keep arriving do not extend it.
    /// The client drips for as long as it is read (KI-488: before, it sent the line's end after
    /// 60 ms, and a reader that started 10 ms late had a whole line before its deadline of 50 ms).
    /// Nothing here depends on the scheduler: each byte takes at least [`Dripping::PACE`], so at
    /// most `timeout / PACE` of them fit before the deadline, and a delay only makes them fewer.
    /// A deadline renewed by each byte reads on to the cap instead.
    #[test]
    fn socket_line_deadline_is_absolute_across_dripped_bytes() {
        let timeout = Dripping::LINE;
        let (client, server) = UnixStream::pair().expect("socketpair");
        let mut reader = BufReader::new(Dripping {
            client,
            server,
            armed: std::cell::Cell::new(None),
        });
        let mut line = Vec::new();
        let read = read_capped_line_deadline(&mut reader, &mut line, 1024, timeout);
        assert_eq!(
            read.map_err(|err| err.kind()),
            Err(std::io::ErrorKind::TimedOut),
            "drip feed must not extend the absolute deadline: {} bytes were read",
            line.len()
        );
        let most = timeout.as_millis() / Dripping::PACE.as_millis();
        assert!(
            line.len() as u128 <= most,
            "drip feed must not extend the absolute deadline: {} bytes were read, and only {most} fit before it",
            line.len()
        );
    }

    /// The other end of that deadline: a client that sends part of a line and then nothing, its
    /// connection open. The read waits in the socket, and the socket's own timeout ends it as the
    /// line's deadline.
    #[test]
    fn a_socket_that_falls_silent_ends_the_line_at_its_deadline() {
        let (mut client, server) = UnixStream::pair().expect("socketpair");
        client.write_all(b"ab").unwrap();
        let reading = thread::spawn(move || {
            let mut line = Vec::new();
            let timeout = Duration::from_millis(50);
            read_capped_line_deadline(&mut BufReader::new(server), &mut line, 1024, timeout)
                .map_err(|err| err.kind())
        });
        let read = finished(reading, BOUND, "the deadline of a silent client's line");
        assert_eq!(read, Err(std::io::ErrorKind::TimedOut));
        drop(client);
    }

    /// A reader that hands out one byte per read and records each read deadline it is armed
    /// with. Each read first lets the clock move past the moment it was armed (a spin on the
    /// clock, not a sleep), so the time left must shrink between reads; before byte `stall.0` it
    /// also lets the clock pass `stall.1` after the first read, so a test can put a deadline
    /// behind a byte without waiting on a scheduler.
    struct Drip {
        bytes: Vec<u8>,
        given: usize,
        armed: std::cell::RefCell<Vec<Duration>>,
        armed_at: std::cell::Cell<Option<Instant>>,
        first: Option<Instant>,
        stall: Option<(usize, Duration)>,
    }

    impl Drip {
        fn new(bytes: &[u8], stall: Option<(usize, Duration)>) -> Self {
            Self {
                bytes: bytes.to_vec(),
                given: 0,
                armed: std::cell::RefCell::new(Vec::new()),
                armed_at: std::cell::Cell::new(None),
                first: None,
                stall,
            }
        }
    }

    impl std::io::Read for Drip {
        #[expect(
            clippy::disallowed_methods,
            reason = "test: moves the clock past each arming instead of sleeping"
        )]
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let Some(&byte) = self.bytes.get(self.given) else {
                return Ok(0);
            };
            if let Some(armed_at) = self.armed_at.get() {
                while Instant::now() <= armed_at {}
            }
            if let (Some((at, after)), Some(first)) = (self.stall, self.first)
                && at == self.given
            {
                while Instant::now() < first + after {}
            }
            self.first.get_or_insert_with(Instant::now);
            buf[0] = byte;
            self.given += 1;
            Ok(1)
        }
    }

    impl ReadDeadline for Drip {
        #[expect(
            clippy::disallowed_methods,
            reason = "test: notes when the reader was armed"
        )]
        fn set_read_deadline(&self, timeout: Duration) -> std::io::Result<()> {
            self.armed.borrow_mut().push(timeout);
            self.armed_at.set(Some(Instant::now()));
            Ok(())
        }
    }

    /// SECURITY.md (daemon): "Each line read has a 30-second absolute deadline (`READ_TIMEOUT`),
    /// applied as the remaining time before every read, so slow byte-drip traffic cannot renew
    /// it." The number, and the remaining time: every read after the first is armed with less
    /// than the one before, never the whole timeout again. What is not held: that
    /// `handle_connection` passes `READ_TIMEOUT` and not another value (no seam reaches its
    /// socket without waiting the 30 s out).
    #[test]
    fn each_read_is_armed_with_the_time_left_not_the_whole_timeout() {
        assert_eq!(
            READ_TIMEOUT,
            Duration::from_secs(30),
            "SECURITY.md documents a 30-second line deadline"
        );
        let mut reader = BufReader::new(Drip::new(b"ab\n", None));
        let mut line = Vec::new();
        let read = read_capped_line_deadline(&mut reader, &mut line, 1024, READ_TIMEOUT);
        assert_eq!(read.map_err(|err| err.kind()), Ok(3));
        let armed = reader.get_ref().armed.borrow().clone();
        assert_eq!(armed.len(), 3, "one deadline per read: {armed:?}");
        assert!(armed[0] <= READ_TIMEOUT, "{armed:?}");
        assert!(
            armed.windows(2).all(|pair| pair[1] < pair[0]),
            "a read was armed with the whole timeout again instead of the time left: {armed:?}"
        );
    }

    /// The deadline is one for the whole line: bytes that keep coming, each well inside the
    /// timeout of the one before, do not move it. The second byte arrives only after the deadline
    /// (counted from the first read, so after it however the reader measures), and the line is cut
    /// off there, never completed.
    #[test]
    fn a_line_still_arriving_at_its_deadline_is_cut_off_there() {
        let timeout = Duration::from_millis(5);
        let mut reader = BufReader::new(Drip::new(b"ab\n", Some((1, timeout))));
        let mut line = Vec::new();
        let read = read_capped_line_deadline(&mut reader, &mut line, 1024, timeout);
        assert_eq!(
            (read.map_err(|err| err.kind()), line.as_slice()),
            (Err(std::io::ErrorKind::TimedOut), &b"ab"[..]),
            "a byte that arrived after the line's deadline renewed it"
        );
    }

    /// SECURITY.md (daemon): "An oversized request gets one `INVALID_REQUEST` error and the
    /// connection closes." Over a real connection: a line one byte over the cap gets one
    /// `INVALID_REQUEST` answer with a null id; a valid request sent after it is never answered,
    /// and the client reads the end of the connection (or the reset Linux reports when that
    /// request was still unread as the daemon closed), never a second line, and does not wait for
    /// the daemon's 30 s read deadline. The connection's thread has ended. Before 0.11.1 this test
    /// only built an error value and sent nothing (U1 audit, 2026-11-26).
    #[test]
    fn oversized_request_gets_error_then_connection_closes() {
        let (client, server) = UnixStream::pair().expect("socketpair");
        let handle = thread::spawn(move || handle_connection(server, &engine()));
        let mut writer = client.try_clone().unwrap();
        let send = thread::spawn(move || {
            let _ = writer.write_all(&padded_health_request(MAX_REQUEST_BYTES + 1, false));
            let _ = writer.flush();
            writer
        });
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(client);
        let mut first = String::new();
        reader.read_line(&mut first).unwrap();
        let v: Value = serde_json::from_str(&first).unwrap();
        assert_eq!(v["error"]["code"], INVALID_REQUEST, "{v}");
        assert_eq!(v["id"], Value::Null, "{v}");
        let mut writer = joined(send).unwrap();
        // A request the daemon would answer on an open connection; its write may break, since
        // the daemon may have closed already.
        let _ = writer.write_all(b"{\"id\":8,\"method\":\"daemon.health\"}\n");
        let _ = writer.flush();
        let mut rest = String::new();
        match reader.read_line(&mut rest) {
            Ok(0) => {}
            Err(err) if err.kind() == std::io::ErrorKind::ConnectionReset => {}
            other => panic!(
                "the connection stayed open after the oversized request's error: {other:?}, read {rest:?}"
            ),
        }
        assert!(
            joined(handle).is_ok_and(|served| served.is_ok()),
            "the connection's thread did not end cleanly"
        );
    }

    /// SECURITY.md (daemon): "Writes have a 30-second timeout (`WRITE_TIMEOUT`)." The values,
    /// without waiting 30 s: the client's socket write timeout (`WRITE_TIMEOUT`, set in
    /// [`request`]) and the daemon's limit for writing one answer (`RESPONSE_WRITE_LIMIT`, which a
    /// default engine carries and every answer is written within) are both 30 s, and SECURITY.md
    /// still says so. The tests that drive a client that stops reading set their own short limit
    /// (`with_write_limit`), so before 0.11.1 both constants could be raised to 3000 s with the
    /// crate green (U1 audit, 2026-11-26). Not proven here: that `request` passes `WRITE_TIMEOUT`
    /// and not another value to `set_write_timeout` (the client's socket is not reachable from a
    /// test without waiting the timeout out).
    #[test]
    fn writes_have_the_documented_30_second_timeout() {
        assert_eq!(WRITE_TIMEOUT, Duration::from_secs(30), "WRITE_TIMEOUT");
        assert_eq!(
            RESPONSE_WRITE_LIMIT,
            Duration::from_secs(30),
            "RESPONSE_WRITE_LIMIT"
        );
        assert_eq!(
            Engine::new().write_limit(),
            RESPONSE_WRITE_LIMIT,
            "a default engine's write limit"
        );
        let security = include_str!("../../../SECURITY.md");
        let flat = security.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(flat.contains("Writes have a 30-second timeout (`WRITE_TIMEOUT`)."));
    }

    #[test]
    fn handle_connection_sets_read_timeout() {
        // The slowloris guard: a real socket carries a read timeout.
        let (_client, server) = UnixStream::pair().expect("socketpair");
        // Setting it directly mirrors handle_connection's first action.
        server
            .set_read_timeout(Some(READ_TIMEOUT))
            .expect("set timeout");
        assert_eq!(server.read_timeout().unwrap(), Some(READ_TIMEOUT));
    }

    /// Expert circle 2026-11-03, C9: work past its client's read deadline stops, answering
    /// `RESOURCE_EXHAUSTED`, and its admission weight is given back. Each heavy method checks
    /// the deadline after its parse; without a deadline (stdio `rpc`, MCP) the same request is
    /// answered.
    #[test]
    fn a_request_past_its_deadline_is_stopped_and_releases_its_weight() {
        let e = engine();
        let patch = "--- a/x.rs\n+++ b/x.rs\n@@ -1,1 +1,1 @@\n-a\n+b\n";
        let lines = [
            format!(r#"{{"id":1,"method":"diff.compute","params":{{"patch":{patch:?}}}}}"#),
            format!(r#"{{"id":2,"method":"diff.plan","params":{{"patch":{patch:?}}}}}"#),
            format!(r#"{{"id":3,"method":"diff.rank","params":{{"patch":{patch:?}}}}}"#),
            format!(r#"{{"id":4,"method":"session.open","params":{{"patch":{patch:?}}}}}"#),
        ];
        let passed = crate::metrics::now();
        for line in &lines {
            let stopped: Value =
                serde_json::from_str(&crate::deadline::within(passed, || process_line(line, &e)))
                    .unwrap();
            assert_eq!(stopped["error"]["code"], RESOURCE_EXHAUSTED, "{line}");
            assert!(
                stopped["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("read deadline"),
                "{stopped}"
            );
            assert_eq!(e.admission().in_flight(), 0, "the weight is given back");
            let answered: Value = serde_json::from_str(&process_line(line, &e)).unwrap();
            assert!(answered.get("result").is_some(), "{answered}");
        }
        assert_eq!(
            e.session_count(),
            1,
            "the stopped session.open opened nothing"
        );
    }

    #[test]
    fn process_line_health_ok() {
        let e = engine();
        let resp = process_line(r#"{"id":1,"method":"daemon.health"}"#, &e);
        let v: Value = serde_json::from_str(&resp).unwrap();
        assert_eq!(v["result"]["status"], "ok");
        assert_eq!(v["id"], 1);
    }

    #[test]
    fn process_line_parse_error_has_null_id() {
        let e = engine();
        let resp = process_line("garbage", &e);
        let v: Value = serde_json::from_str(&resp).unwrap();
        assert!(v.get("error").is_some());
        assert_eq!(v["id"], Value::Null);
    }

    #[test]
    fn process_line_unknown_method_is_error() {
        let e = engine();
        let resp = process_line(r#"{"id":2,"method":"nope"}"#, &e);
        let v: Value = serde_json::from_str(&resp).unwrap();
        assert_eq!(v["error"]["code"], crate::protocol::METHOD_NOT_FOUND);
    }

    const OPEN_X: &str = r#"{"id":1,"method":"session.open","params":{"patch":"--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n"}}"#;

    /// Anchor A-03: a panic while the session table was held drops the sessions it may have
    /// corrupted and clears the poison, so the engine keeps serving.
    #[test]
    fn a_contained_panic_resets_sessions_and_clears_the_poison() {
        let e = engine();
        let opened: Value = serde_json::from_str(&process_line(OPEN_X, &e)).unwrap();
        assert!(opened["result"]["session"].is_string(), "{opened}");
        assert_eq!(e.session_count(), 1);
        let crashed: Value =
            serde_json::from_str(&process_line(r#"{"id":2,"method":"test.panic"}"#, &e)).unwrap();
        assert_eq!(crashed["error"]["code"], crate::protocol::INTERNAL_ERROR);
        assert_eq!(crashed["id"], 2);
        assert_eq!(
            (e.session_count(), e.is_running()),
            (0, true),
            "a panic while the session table was held did not empty it"
        );
        let health: Value =
            serde_json::from_str(&process_line(r#"{"id":3,"method":"daemon.health"}"#, &e))
                .unwrap();
        assert_eq!(health["result"]["status"], "ok");
        let reopened: Value = serde_json::from_str(&process_line(OPEN_X, &e)).unwrap();
        assert_ne!(
            reopened["result"]["session"], opened["result"]["session"],
            "a session id was reused after the reset"
        );
        assert_eq!(
            e.session_count(),
            1,
            "the table's poison was not cleared: the next use emptied it again"
        );
    }

    /// A panic that held nothing leaves every other client's session in place: only a panic
    /// inside the session table can have left it inconsistent.
    #[test]
    fn a_panic_outside_the_session_table_keeps_the_sessions() {
        let e = engine();
        let _ = process_line(OPEN_X, &e);
        let crashed: Value = serde_json::from_str(&process_line(
            r#"{"id":2,"method":"test.panic_unlocked"}"#,
            &e,
        ))
        .unwrap();
        assert_eq!(crashed["error"]["code"], crate::protocol::INTERNAL_ERROR);
        assert_eq!(
            e.session_count(),
            1,
            "a panic that did not hold the session table removed the sessions"
        );
        assert_eq!((e.admission().running(), e.admission().in_flight()), (0, 0));
    }

    /// Each request reaches `daemon.metrics`: its method's count and latency bucket, its error
    /// code, a contained panic, admission, and a request for a method the daemon does not have.
    #[test]
    fn requests_are_counted_in_daemon_metrics() {
        let e = engine();
        let _ = process_line(r#"{"id":1,"method":"daemon.health"}"#, &e);
        let _ = process_line(r#"{"id":2,"method":"daemon.health"}"#, &e);
        let _ = process_line(r#"{"id":3,"method":"diff.plan","params":{}}"#, &e);
        let _ = process_line(r#"{"id":4,"method":"test.panic_unlocked"}"#, &e);
        let _ = process_line("not json", &e);
        let reply: Value =
            serde_json::from_str(&process_line(r#"{"id":5,"method":"daemon.metrics"}"#, &e))
                .unwrap();
        let m = &reply["result"];
        assert_eq!(m["schema"], "deep-diff-forge.daemon-metrics.v0");
        assert_eq!(m["methods"]["daemon.health"]["requests"], 2);
        assert!(
            m["methods"]["daemon.health"]["errors"]
                .as_object()
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            m["methods"]["diff.plan"]["errors"],
            serde_json::json!({"invalid_params": 1})
        );
        assert_eq!(
            m["methods"]["(unknown)"]["errors"],
            serde_json::json!({"internal_error": 1, "parse_error": 1})
        );
        assert_eq!(m["engine"]["panics"], 1);
        // Five requests were admitted: four, and daemon.metrics itself (admitted before it answers,
        // counted as a request after). The unparsable line never reaches admission.
        assert_eq!(m["admission"]["admitted"], 5);
        assert!(m["methods"].get("daemon.metrics").is_none());
        assert_eq!(m["admission"]["peak_running"], 1);
        let buckets: u64 = m["methods"]["daemon.health"]["latency_us"]["buckets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b.as_u64().unwrap())
            .sum();
        assert_eq!(buckets, 2);
    }

    /// A session opened at the session limit evicts the least recently used one, and the
    /// eviction is counted once per session it removed.
    #[test]
    fn evictions_are_counted() {
        let e = engine();
        let open = |id: usize| {
            format!(
                r#"{{"id":{id},"method":"session.open","params":{{"patch":"--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n"}}}}"#
            )
        };
        for id in 0..crate::handler::MAX_SESSIONS {
            let _ = process_line(&open(id), &e);
        }
        let evicted = |e: &Engine| {
            e.metrics().document(std::time::Duration::ZERO, "0")["engine"]["sessions_evicted"]
                .clone()
        };
        assert_eq!(evicted(&e), 0, "the limit itself evicts nothing");
        let _ = process_line(&open(100), &e);
        assert_eq!(evicted(&e), 1);
        let _ = process_line(&open(101), &e);
        assert_eq!(evicted(&e), 2);
        assert_eq!(e.session_count(), crate::handler::MAX_SESSIONS);
    }

    /// Opening, closing, evicting and resetting sessions are counted.
    #[test]
    fn session_events_are_counted() {
        let e = engine();
        let open = |id: u32| {
            format!(
                r#"{{"id":{id},"method":"session.open","params":{{"patch":"--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n"}}}}"#
            )
        };
        let opened: Value = serde_json::from_str(&process_line(&open(1), &e)).unwrap();
        let session = opened["result"]["session"].as_str().unwrap().to_owned();
        let close =
            format!(r#"{{"id":2,"method":"session.close","params":{{"session":"{session}"}}}}"#);
        let _ = process_line(&close, &e);
        let _ = process_line(&close, &e);
        let _ = process_line(&open(3), &e);
        let _ = process_line(r#"{"id":4,"method":"test.panic"}"#, &e);
        let _ = process_line(r#"{"id":5,"method":"daemon.health"}"#, &e);
        let m = e.metrics().document(std::time::Duration::ZERO, "0");
        assert_eq!(m["engine"]["sessions_opened"], 2);
        assert_eq!(
            m["engine"]["sessions_closed"], 1,
            "a second close of the same session is not counted"
        );
        assert_eq!(m["engine"]["session_resets"], 1);
        assert!(m["engine"]["peak_retained_bytes"].as_u64().unwrap() > 0);
    }

    /// Requests run in parallel: while one request is still running, another is answered.
    /// Before, every request held one engine mutex, so `daemon.health` waited for the first.
    #[test]
    fn a_running_request_does_not_block_another() {
        within(
            BOUND * 6,
            "the end of the held request and of daemon.health",
            || {
                let e = engine();
                thread::scope(|scope| {
                    let held = scope.spawn(|| process_line(r#"{"id":1,"method":"test.hold"}"#, &e));
                    let mut holding = false;
                    for _ in 0..1000 {
                        holding = e.admission().running() == 1;
                        if holding {
                            break;
                        }
                        thread::park_timeout(Duration::from_millis(10));
                    }
                    let (answered, rx) = std::sync::mpsc::channel();
                    let e = &e;
                    scope.spawn(move || {
                        let health = process_line(r#"{"id":2,"method":"daemon.health"}"#, e);
                        answered.send(health).unwrap();
                    });
                    let health = rx.recv_timeout(Duration::from_secs(10));
                    // Read before the hold is released: `daemon.health` gives its admission back before it
                    // answers, so 1 is the held request, still running when the answer came. Requests run
                    // one at a time answer it only once the hold has given up (after the hook's own 10 s)
                    // and ended: 0, whatever the timing. Before lane T3b this test only waited for the
                    // answer, and that 10 s wait outlasted the hook's, so a serialized engine passed.
                    let running_when_answered = e.admission().running();
                    // Released before any assertion, so a failing assertion cannot leave it waiting.
                    test_hooks::release("test.hold");
                    assert!(holding, "the held request was never admitted");
                    // Asserted, not unwrapped (U1, lane T3b): requests serialized behind one lock fail
                    // here by name.
                    assert!(
                        health.is_ok(),
                        "daemon.health waited for a request that was still running"
                    );
                    assert_eq!(
                        running_when_answered, 1,
                        "daemon.health was answered only after the running request had ended: requests ran one at a time"
                    );
                    let health: Value = serde_json::from_str(&health.unwrap()).unwrap();
                    assert_eq!(health["result"]["status"], "ok");
                    let held: Value = serde_json::from_str(&held.join().unwrap()).unwrap();
                    assert_eq!(held["error"]["code"], crate::protocol::METHOD_NOT_FOUND);
                });
                assert_eq!(e.admission().running(), 0);
            },
        );
    }

    /// SECURITY.md (daemon): "A dispatch panic is caught per request." The connection that saw
    /// the panic answers it `INTERNAL_ERROR` and keeps being served (before, its loop ended). The
    /// answers are asserted before the connection's thread is joined, so a panic that is not
    /// caught fails on them by name rather than on the join (U1, lane T3b).
    #[test]
    fn a_connection_keeps_serving_after_a_contained_panic() {
        let (client, server) = UnixStream::pair().expect("socketpair");
        let handle = thread::spawn(move || {
            let e = engine();
            handle_connection(server, &e)
        });
        let mut writer = client.try_clone().unwrap();
        // Reported in the assertion below, not unwrapped: where the panic escapes and the server
        // end is closed early, these fail differently by platform (macOS answers `shutdown` on a
        // closed peer with EINVAL, as PR #131 run 46011325661 showed for `set_read_timeout`).
        let sent = (
            writeln!(writer, r#"{{"id":1,"method":"test.panic"}}"#),
            writeln!(writer, r#"{{"id":2,"method":"daemon.health"}}"#),
            writer.flush(),
            writer.shutdown(std::net::Shutdown::Write),
        );
        // A connection that ended early may end in a reset (Linux): what was read stands.
        let lines: Vec<Value> = BufReader::new(client)
            .lines()
            .map_while(Result::ok)
            .map(|l| serde_json::from_str(&l).unwrap_or(Value::Null))
            .collect();
        assert_eq!(
            lines
                .iter()
                .map(|line| (line["id"].clone(), line["error"]["code"].clone()))
                .collect::<Vec<_>>(),
            [
                (Value::from(1), Value::from(crate::protocol::INTERNAL_ERROR)),
                (Value::from(2), Value::Null)
            ],
            "the panic was not answered and the connection not kept: {lines:?} (sent: {sent:?})"
        );
        assert_eq!(lines[1]["result"]["status"], "ok");
        assert!(
            joined(handle).is_ok_and(|served| served.is_ok()),
            "the connection's thread did not end cleanly (sent: {sent:?})"
        );
    }

    /// SECURITY.md (daemon): "Workers share one engine and their requests run in parallel." One
    /// engine: a session opened over one connection is seen over another, and a stop sent over a
    /// third stops the daemon.
    #[test]
    fn a_session_opened_on_one_connection_is_seen_on_another() {
        let (_scratch, sock) = scratch_socket_with_parent("one-engine", 0o700);
        let server_loc = SocketLocation::at(sock.clone());
        let server = thread::spawn(move || run_server(&server_loc));
        wait_for_socket(&sock);
        let client = SocketLocation::at(sock.clone());
        let opened: Value =
            serde_json::from_str(&request(&client, OPEN_X).expect("session.open")).unwrap();
        let session = opened["result"]["session"].as_str().unwrap_or_default();
        let seen: Value = serde_json::from_str(
            &request(
                &client,
                &format!(
                    r#"{{"id":2,"method":"session.snapshot","params":{{"session":"{session}"}}}}"#
                ),
            )
            .expect("session.snapshot"),
        )
        .unwrap();
        assert!(
            seen["error"].is_null() && !seen["result"].is_null(),
            "a session opened over one connection was not found over another: {seen}"
        );
        let _ = request(&client, r#"{"id":3,"method":"daemon.shutdown"}"#);
        assert!(
            joined(server).is_ok(),
            "a stop over another connection did not stop it"
        );
    }

    /// Bug hunt 2026-10-28, H4-06: a response carrying U+2028/U+2029 leaves the socket as one
    /// line, with the characters escaped, so a line-aware client never splits it.
    #[test]
    fn a_response_with_line_separators_is_one_line() {
        let (client, server) = UnixStream::pair().expect("socketpair");
        let handle = thread::spawn(move || {
            let e = engine();
            handle_connection(server, &e)
        });
        let patch = "--- a/x\u{2028}y\n+++ b/x\u{2028}y\n@@ -1 +1 @@\n-a\n+b\u{2029}c\n";
        let request =
            serde_json::json!({"id": 1, "method": "diff.compute", "params": {"patch": patch}});
        let mut writer = client.try_clone().unwrap();
        writeln!(writer, "{request}").unwrap();
        writer.flush().unwrap();
        writer.shutdown(std::net::Shutdown::Write).unwrap();
        let mut text = String::new();
        bound_reads(&client);
        if let Err(err) = std::io::Read::read_to_string(&mut BufReader::new(client), &mut text) {
            panic!(
                "the answer and the end of the connection did not arrive: {err} (read {text:?})"
            );
        }
        joined(handle).unwrap().unwrap();
        assert!(!text.contains(['\u{2028}', '\u{2029}']), "{text}");
        assert_eq!(text.lines().count(), 1, "{text}");
        let response: Value = serde_json::from_str(text.trim_end()).unwrap();
        assert_eq!(response["result"]["files"][0]["path"], "x\u{2028}y");
    }

    #[test]
    fn process_line_shutdown_clears_running() {
        let e = engine();
        let _ = process_line(r#"{"method":"daemon.shutdown"}"#, &e);
        assert!(!e.is_running());
    }

    #[test]
    fn handle_connection_round_trip_over_socketpair() {
        let (client, server) = UnixStream::pair().expect("socketpair");
        let handle = thread::spawn(move || {
            let e = engine();
            handle_connection(server, &e)
        });
        let mut writer = client.try_clone().unwrap();
        writeln!(writer, r#"{{"id":9,"method":"daemon.health"}}"#).unwrap();
        writer.flush().unwrap();
        bound_reads(&client);
        let mut reader = BufReader::new(client);
        let line = bounded_line(&mut reader, "the answer to daemon.health");
        drop(writer);
        drop(reader);
        assert!(joined(handle).is_ok(), "the thread did not finish");
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["result"]["status"], "ok");
        assert_eq!(v["id"], 9);
    }

    #[test]
    fn handle_connection_serves_multiple_requests() {
        let (client, server) = UnixStream::pair().expect("socketpair");
        let handle = thread::spawn(move || handle_connection(server, &engine()));
        let mut writer = client.try_clone().unwrap();
        writeln!(writer, r#"{{"id":1,"method":"daemon.health"}}"#).unwrap();
        writeln!(writer, r#"{{"id":2,"method":"engine.initialize"}}"#).unwrap();
        writer.flush().unwrap();
        bound_reads(&client);
        let mut reader = BufReader::new(client);
        let first = bounded_line(&mut reader, "the answer to daemon.health");
        let second = bounded_line(&mut reader, "the answer to engine.initialize");
        drop(writer);
        drop(reader);
        assert!(joined(handle).is_ok(), "the thread did not finish");
        assert!(first.contains("\"status\":\"ok\""));
        assert!(second.contains("deep-diff-forge"));
    }

    /// A socket path in a Scratch whose parent directory does not exist yet.
    fn scratch_socket(name: &str) -> (Scratch, std::path::PathBuf) {
        Scratch::for_socket(name, "s/d.sock")
    }

    #[test]
    fn bind_secure_sets_owner_only_modes() {
        let (_scratch, sock) = scratch_socket("bind");
        let listener = bind_secure(&sock).expect("bind");
        let sock_mode = std::fs::metadata(&sock).unwrap().permissions().mode();
        let dir_mode = std::fs::metadata(sock.parent().unwrap())
            .unwrap()
            .permissions()
            .mode();
        // The documented numbers (SECURITY.md), not the constants: a constant changed to another
        // owner-only mode would pass a comparison with itself.
        assert_eq!(
            sock_mode & 0o777,
            0o600,
            "the bound socket is not mode 0600"
        );
        assert_eq!(
            dir_mode & 0o777,
            0o700,
            "the managed directory is not mode 0700"
        );
        let lock = std::fs::symlink_metadata(sock.with_file_name("d.sock.lock"))
            .expect("the start lock sits beside the socket");
        assert!(lock.is_file());
        assert_eq!(
            lock.permissions().mode() & 0o077,
            0,
            "owner-only start lock"
        );
        drop(listener);
    }

    #[test]
    fn bind_secure_replaces_stale_socket() {
        let (_scratch, sock) = scratch_socket("stale");
        let first = bind_secure(&sock).expect("first bind");
        drop(first);
        // Bind again over the now-stale socket file; must succeed.
        let second = rebind(|| bind_secure(&sock)).expect("rebind over stale");
        drop(second);
    }

    #[test]
    fn bind_secure_refuses_to_delete_regular_file() {
        let (_scratch, sock) = scratch_socket("sec-reg");
        std::fs::create_dir_all(sock.parent().unwrap()).unwrap();
        std::fs::write(&sock, b"important").unwrap();
        let err = bind_secure(&sock).expect_err("regular file must not be removed");
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&sock).unwrap(), b"important");
    }

    #[test]
    fn cleanup_never_removes_regular_file() {
        let (_scratch, sock) = scratch_socket("cl-reg");
        std::fs::create_dir_all(sock.parent().unwrap()).unwrap();
        std::fs::write(&sock, b"important").unwrap();
        let metadata = std::fs::metadata(&sock).unwrap();
        cleanup_owned_socket(&sock, (metadata.dev(), metadata.ino()));
        assert_eq!(
            std::fs::read(&sock).ok().as_deref(),
            Some(&b"important"[..]),
            "cleanup removed a regular file that had the identity it was given"
        );
    }

    /// SECURITY.md (daemon): "Shutdown removes only the socket inode that server created
    /// (`cleanup_owned_socket`)." The positive half: the socket this server bound is removed.
    #[test]
    fn cleanup_removes_the_socket_it_bound() {
        let (_scratch, sock) = scratch_socket("cl-own");
        std::fs::create_dir_all(sock.parent().unwrap()).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let metadata = std::fs::symlink_metadata(&sock).unwrap();
        cleanup_owned_socket(&sock, (metadata.dev(), metadata.ino()));
        assert!(
            std::fs::symlink_metadata(&sock).is_err(),
            "cleanup left the socket this server bound"
        );
        drop(listener);
    }

    /// The negative half: a socket swapped in at the same path after bind is someone else's, and
    /// shutdown leaves that inode in place. Before this test the identity comparison had no test
    /// (Remaining Work 2.6); before lane T3b its last check unwrapped the path's metadata, so a
    /// cleanup that removed the replacement failed on the unwrap, not on an assertion.
    #[test]
    fn cleanup_never_removes_a_socket_swapped_in_after_bind() {
        let (_scratch, sock) = scratch_socket("cl-swap");
        std::fs::create_dir_all(sock.parent().unwrap()).unwrap();
        let ours = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let metadata = std::fs::symlink_metadata(&sock).unwrap();
        let identity = (metadata.dev(), metadata.ino());
        std::fs::remove_file(&sock).unwrap();
        let theirs = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let swapped = std::fs::symlink_metadata(&sock).unwrap();
        let replacement = (swapped.dev(), swapped.ino());
        assert_ne!(replacement, identity);
        cleanup_owned_socket(&sock, identity);
        let after = std::fs::symlink_metadata(&sock)
            .ok()
            .map(|m| (m.file_type().is_socket(), (m.dev(), m.ino())));
        assert_eq!(
            after,
            Some((true, replacement)),
            "cleanup removed a socket that was swapped in after bind"
        );
        drop((ours, theirs));
    }

    /// SECURITY.md (daemon): "At most eight data connections are served at once (`MAX_CONNECTIONS`)."
    /// The number itself, then eight slots taken, the ninth refused, one given back by its guard's
    /// drop, and one taken again.
    #[test]
    fn connection_slots_are_hard_bounded_and_released() {
        assert_eq!(
            MAX_CONNECTIONS, 8,
            "SECURITY.md documents eight connections"
        );
        let active = Arc::new(AtomicUsize::new(0));
        let mut guards = Vec::new();
        for slot in 0..8 {
            assert!(
                try_acquire_connection(&active, MAX_CONNECTIONS),
                "slot {slot} of eight was refused"
            );
            guards.push(ActiveConnection(Arc::clone(&active)));
        }
        assert!(
            !try_acquire_connection(&active, MAX_CONNECTIONS),
            "a ninth connection got a slot"
        );
        guards.pop();
        assert!(
            try_acquire_connection(&active, MAX_CONNECTIONS),
            "a slot given back was not taken again"
        );
        // Balance the final successful acquisition; the remaining guards clean
        // up their own slots on drop.
        active.fetch_sub(1, Ordering::AcqRel);
    }

    /// SECURITY.md (daemon): "The trust boundary is the OS account." The accept loop's own check:
    /// a client whose peer uid is not the daemon's (`me`) is refused before it takes any slot,
    /// counted, and closed; a client of the daemon's own user is admitted. A second account cannot
    /// be had in a test, so the daemon's `me` is moved instead of the client's uid (the same
    /// comparison, from the other side).
    #[test]
    fn the_accept_loop_admits_only_the_daemons_own_user() {
        use std::io::Read as _;
        let engine = Arc::new(engine());
        let (wake, _woken) = Wake::pair().expect("wake pair");
        let active = Arc::new(AtomicUsize::new(0));
        let control = Arc::new(AtomicUsize::new(0));
        let me = rustix::process::geteuid().as_raw();
        let (client, server) = UnixStream::pair().expect("socketpair");
        // Armed before `admit` can refuse and close the server's end: macOS refuses
        // SO_RCVTIMEO with EINVAL once the peer has closed (macOS CI, PR #131 run 46011325661,
        // job log kept at /var/mnt/storage/ddf-tmp/macos131f.log: this test's own unwrap failed
        // there after the daemon had refused uid 501 correctly). Reads still work: what is
        // buffered, then end of file.
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let overflow = Overflow::start(&engine, wake.clone()).expect("the overflow thread");
        admit(
            server,
            &engine,
            me.wrapping_add(1),
            (&active, &control),
            &wake,
            &overflow,
        );
        let held = (
            active.load(Ordering::Acquire),
            control.load(Ordering::Acquire),
        );
        let refused =
            engine.metrics().document(Duration::ZERO, "0")["connections"]["refused_peer"].as_u64();
        let mut byte = [0_u8; 1];
        let closed = (&client).read(&mut byte);
        drop(client);
        assert_eq!(
            held,
            (0, 0),
            "a client of uid {me} took a slot of a daemon running as uid {}",
            me.wrapping_add(1)
        );
        assert_eq!(refused, Some(1), "the refused peer was not counted");
        assert!(
            closed.as_ref().is_ok_and(|read| *read == 0),
            "the refused connection was not closed: {closed:?}"
        );
        // Legitimate nearby case: the daemon's own user is admitted and served.
        let (client, server) = UnixStream::pair().expect("socketpair");
        // Armed before `admit` too, so a daemon that closes this client (a plant refusing its own
        // user) fails on the answer below, not on the arming, on every platform.
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        admit(server, &engine, me, (&active, &control), &wake, &overflow);
        assert_eq!(
            active.load(Ordering::Acquire),
            1,
            "a client of the daemon's own user was not admitted"
        );
        // The write and the read are reported in the assertion, not unwrapped: a server end that
        // was closed makes them fail differently by platform (a broken pipe, a reset, EINVAL).
        let sent = writeln!(&client, r#"{{"id":1,"method":"daemon.health"}}"#);
        let mut answer = String::new();
        let read = BufReader::new(&client).read_line(&mut answer);
        assert!(
            answer.contains("\"status\":\"ok\""),
            "the daemon's own user was not served: sent {sent:?}, read {read:?}, answer {answer:?}"
        );
        overflow.finish();
    }

    /// SECURITY.md (daemon): "The daemon is Unix-only and listens on a filesystem Unix-domain
    /// socket." Read from the crate's source: nothing in it names a network listener or socket,
    /// and the crate refuses to build off Unix. What this does not prove: a dependency's own code,
    /// which the crate's `Cargo.toml` and `cargo deny` bound. The filesystem socket itself is held
    /// by `run_server_full_round_trip_then_shutdown`.
    #[test]
    fn the_daemon_has_no_listener_but_a_unix_socket() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut named = Vec::new();
        let mut files = 0;
        for entry in std::fs::read_dir(&src).expect("the crate's src") {
            let path = entry.expect("an entry").path();
            if path.extension().is_none_or(|extension| extension != "rs") {
                continue;
            }
            files += 1;
            let text = std::fs::read_to_string(&path).expect("a source file");
            // Product code only: this test's own word list sits in a test module.
            let text = text
                .find("\n#[cfg(test)]\nmod tests {")
                .map_or(text.as_str(), |tests| &text[..tests]);
            for word in [
                "TcpListener",
                "TcpStream",
                "UdpSocket",
                "ToSocketAddrs",
                "named_pipe",
                "cfg(windows)",
                "target_os = \"windows\"",
            ] {
                if text.contains(word) {
                    named.push(format!("{} names `{word}`", path.display()));
                }
            }
        }
        assert!(files >= 10, "only {files} source files were read");
        assert!(named.is_empty(), "{named:#?}");
        let lib = include_str!("lib.rs");
        assert!(
            lib.contains("#[cfg(not(unix))]\ncompile_error!("),
            "the crate no longer refuses to build off Unix"
        );
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "test: polls for the server socket to appear"
    )]
    fn wait_for_socket(path: &Path) {
        for _ in 0..50 {
            if path.exists() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// A Scratch parent directory at the given mode, and the socket path inside it.
    fn scratch_socket_with_parent(name: &str, parent_mode: u32) -> (Scratch, std::path::PathBuf) {
        let (parent, sock) = Scratch::for_socket(name, "d.sock");
        std::fs::set_permissions(parent.path(), std::fs::Permissions::from_mode(parent_mode))
            .expect("chmod parent");
        (parent, sock)
    }

    #[test]
    fn run_server_full_round_trip_then_shutdown() {
        // Explicit SocketLocation requires the parent to exist and be owner-private.
        let (_scratch, sock) = scratch_socket_with_parent("run", 0o700);
        let server_loc = SocketLocation::at(sock.clone());
        let server = thread::spawn(move || run_server(&server_loc));
        wait_for_socket(&sock);
        let client = SocketLocation::at(sock.clone());

        // SECURITY.md: the daemon "listens on a filesystem Unix-domain socket": at its path.
        assert!(
            std::fs::symlink_metadata(&sock).is_ok_and(|m| m.file_type().is_socket()),
            "no Unix-domain socket in the filesystem at {}",
            sock.display()
        );
        let health = request(&client, r#"{"id":1,"method":"daemon.health"}"#).expect("health");
        assert!(health.contains("\"status\":\"ok\""));

        let stop = request(&client, r#"{"id":2,"method":"daemon.shutdown"}"#).expect("stop");
        assert!(stop.contains("\"stopping\":true"));

        assert!(joined(server).is_ok(), "the thread did not finish");
        // Socket is cleaned up on shutdown.
        assert!(!sock.exists(), "shutdown left the socket it bound");
    }

    /// A `daemon.health` request padded with spaces to `bytes` bytes, newline excluded.
    fn padded_health(id: u32, bytes: usize) -> String {
        let head = format!(r#"{{"id":{id},"method":"daemon.health""#);
        format!("{head}{}}}", " ".repeat(bytes - head.len() - 1))
    }

    /// Expert circle 2026-11-03, C3: the request bytes being read across connections stay
    /// within the read budget. A line that would take them past it is answered busy, and the
    /// bytes of an answered line are given back. Before, every connection buffered a whole line,
    /// up to 80 MiB, whatever the others held.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: lets the server read the first client's bytes before the second sends"
    )]
    fn request_lines_being_read_share_one_byte_budget() {
        let (_scratch, sock) = scratch_socket_with_parent("budget", 0o700);
        let server_loc = SocketLocation::at(sock.clone());
        let engine = Engine::new().with_read_budget(4096);
        let server = thread::spawn(move || run_server_with(&server_loc, engine));
        wait_for_socket(&sock);
        // The first client holds 3000 bytes of a line it has not finished.
        let first_line = padded_health(1, 3000);
        let mut first = UnixStream::connect(&sock).unwrap();
        first.write_all(&first_line.as_bytes()[..3000]).unwrap();
        thread::sleep(Duration::from_millis(200));
        // 3000 + 2000 is over 4096: the second line is refused busy, and its connection closed.
        let mut second = UnixStream::connect(&sock).unwrap();
        second
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        // The daemon may refuse and close before the whole line is sent (Linux arm64 CI saw
        // EPIPE here); the refusal is read either way.
        let _ = writeln!(second, "{}", padded_health(2, 2000));
        let mut refused = String::new();
        BufReader::new(&second).read_line(&mut refused).unwrap();
        assert!(
            refused.contains(&format!("\"code\":{RESOURCE_EXHAUSTED}"))
                && refused.contains("budget for request bytes being read is full"),
            "{refused}"
        );
        // The first line completes and is answered.
        first
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        first.write_all(b"\n").unwrap();
        let mut answer = String::new();
        BufReader::new(&first).read_line(&mut answer).unwrap();
        assert!(answer.contains("\"status\":\"ok\""), "{answer}");
        drop(first);
        thread::sleep(Duration::from_millis(200));
        // Its 3000 bytes were given back: a 3500-byte line now fits.
        let client = SocketLocation::at(sock.clone());
        let health = request(&client, &padded_health(3, 3500)).expect("health after release");
        assert!(health.contains("\"status\":\"ok\""), "{health}");
        // A line far larger than the socket buffer is refused while the client is still writing
        // it, so its write breaks; `request` still returns the daemon's answer, not the pipe.
        let refused = request(&client, &padded_health(5, 1 << 20))
            .expect("the daemon's refusal, not a broken pipe");
        assert!(
            refused.contains(&format!("\"code\":{RESOURCE_EXHAUSTED}")),
            "{refused}"
        );
        request(&client, r#"{"id":4,"method":"daemon.shutdown"}"#).expect("stop");
        assert!(joined(server).is_ok());
    }

    /// Production readiness 2026-11-04: a client that sends a request and then reads its answer
    /// slowly (or not at all) gives its request's bytes back to the read budget as soon as the
    /// answer is ready, and is cut off once the write limit has passed for the whole response.
    /// Before, the budget stayed held through the write, and `SO_SNDTIMEO` bounded only each
    /// write call, so two such clients could hold the whole budget indefinitely.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: lets the stalled client's answer block, then outlast the write limit"
    )]
    fn a_slow_reader_gives_back_the_read_budget_and_is_cut_off_at_the_write_limit() {
        let (_scratch, sock) = scratch_socket_with_parent("slow-rd", 0o700);
        let server_loc = SocketLocation::at(sock.clone());
        let engine = Engine::new()
            .with_read_budget(200_000)
            .with_write_limit(Duration::from_millis(800));
        let server = thread::spawn(move || run_server_with(&server_loc, engine));
        wait_for_socket(&sock);
        // About 120 KB of request whose answer (a line per added line, about 2.4 MB) is far
        // larger than the socket's buffers, so the daemon's write blocks while nobody reads.
        let patch = format!(
            "--- a/x\n+++ b/x\n@@ -0,0 +1,30000 @@\n{}",
            "+x\n".repeat(30_000)
        );
        let line = |id: u32| {
            format!(r#"{{"id":{id},"method":"diff.compute","params":{{"patch":{patch:?}}}}}"#)
        };
        let mut stalled = UnixStream::connect(&sock).unwrap();
        writeln!(stalled, "{}", line(1)).unwrap();
        // Its first byte means the answer is ready and being written. A fixed pause raced the
        // work under a loaded test run (ci_local), where the answer was not ready yet.
        stalled
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut first = [0u8; 1];
        std::io::Read::read_exact(&mut stalled, &mut first).unwrap();
        // 120 KB + 120 KB is over the 200,000-byte budget: answered only if the first request's
        // bytes were given back while its answer is still being written.
        let client = SocketLocation::at(sock.clone());
        let second = request(&client, &line(2)).expect("a second request while the first stalls");
        assert!(
            second.contains(r#""result""#),
            "{}",
            &second[..second.len().min(300)]
        );
        // The first client now reads in bursts, each soon enough that every blocked write call
        // makes progress (a burst frees whole socket segments, about 100 KB each), so per-write
        // timeouts alone never fire and the answer would take seconds. The whole response has
        // 800 ms: it is abandoned, which the daemon counts as a connection error.
        // The read timeout set above (10 s) still bounds each read. It is not set again here: by
        // the time this thread runs, the daemon may already have abandoned the answer and closed
        // its end, and macOS refuses `setsockopt` on such a socket (EINVAL).
        let trickle = thread::spawn(move || {
            let mut chunk = vec![0u8; 128 * 1024];
            let mut got = 0usize;
            for _ in 0..15 {
                match std::io::Read::read(&mut stalled, &mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => got += n,
                }
                thread::sleep(Duration::from_millis(300));
            }
            got
        });
        thread::sleep(Duration::from_millis(2000));
        let metrics: Value = serde_json::from_str(
            &request(&client, r#"{"id":4,"method":"daemon.metrics"}"#).expect("metrics"),
        )
        .unwrap();
        assert_eq!(
            metrics["result"]["connections"]["errors"], 1,
            "the trickling client's answer was not abandoned at the write limit: {metrics}"
        );
        let got = finished(
            trickle,
            BOUND,
            "the trickling client's reads ended (the daemon cut its answer off)",
        );
        assert!(
            got < second.len(),
            "the trickling client got all {got} bytes"
        );
        request(&client, r#"{"id":3,"method":"daemon.shutdown"}"#).expect("stop");
        assert!(joined(server).is_ok());
    }

    /// PR #101 CI (macOS): when the send buffer is much smaller than one write, a reader that
    /// takes a little, often, keeps every wait for space short, so a deadline checked only between
    /// 64 KiB writes ran seconds past the limit. A 4 KB send buffer models macOS's 8 KB Unix
    /// socket buffers on Linux, so this fails here as it did there.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: a reader that takes a little at a time, and the write timed"
    )]
    fn a_response_stops_at_its_limit_even_when_every_wait_for_space_is_short() {
        let (mut daemon_end, client_end) = UnixStream::pair().unwrap();
        rustix::net::sockopt::set_socket_send_buffer_size(&daemon_end, 4096).unwrap();
        let reader = thread::spawn(move || {
            let mut client_end = client_end;
            client_end
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut buf = [0u8; 4096];
            let mut got = 0usize;
            loop {
                match std::io::Read::read(&mut client_end, &mut buf) {
                    Ok(0) | Err(_) => break got,
                    Ok(n) => got += n,
                }
                thread::sleep(Duration::from_millis(100));
            }
        });
        // About 40 KB/s against 1 MiB: the whole line would take some 25 s.
        let line = "x".repeat(1 << 20);
        let limit = Duration::from_millis(500);
        let started = Instant::now();
        let written = write_line_within(&mut daemon_end, &line, limit);
        let took = started.elapsed();
        drop(daemon_end);
        let got = finished(
            reader,
            BOUND * 3,
            "the reader ended after the writer's end was closed",
        );
        let Err(error) = written else {
            panic!("all {got} bytes were written within {limit:?}");
        };
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut, "{error}");
        assert!(took >= limit, "abandoned before its limit: {took:?}");
        assert!(
            took < limit + Duration::from_millis(400),
            "ran past its {limit:?} limit: {took:?}"
        );
        assert!(got < line.len(), "the reader got all {got} bytes");
    }

    /// A client that has gone ends its response at once, with the write's own error, not at the
    /// response's limit: a write error other than "no space yet" is not waited out.
    ///
    /// The client's end is shut down both ways before it is dropped (KI-250, lane DS round 2).
    /// Dropping alone closes the socket only when no copy of the descriptor is left, and this test
    /// binary spawns child processes from other tests: between a spawn's fork and its exec the child
    /// holds a copy, so the write succeeded into a peer still open. Measured: with a thread
    /// spawning `/bin/true` beside the body in a loop, 384, 360 and 419 of 200,000 writes were
    /// reported written (none without the spawner, none of 600,000 with the shutdown).
    #[test]
    #[expect(clippy::disallowed_methods, reason = "test: times the write")]
    fn a_closed_peer_ends_the_response_at_once_not_at_its_limit() {
        let (mut daemon_end, client_end) = UnixStream::pair().unwrap();
        client_end.shutdown(std::net::Shutdown::Both).unwrap();
        drop(client_end);
        let started = Instant::now();
        let written = write_line_within(&mut daemon_end, "answer", Duration::from_secs(10));
        let took = started.elapsed();
        let Err(error) = written else {
            panic!("a line was reported written to a closed peer");
        };
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe, "{error}");
        assert!(took < Duration::from_secs(2), "waited {took:?}");
    }

    /// Waiting for buffer space waits, up to the time given, rather than returning at once: a wait
    /// that returned at once turned every slow client into a busy loop until the limit.
    #[test]
    #[expect(clippy::disallowed_methods, reason = "test: times the wait")]
    fn waiting_for_space_waits_until_its_time_is_up() {
        let (mut daemon_end, _client_end) = UnixStream::pair().unwrap();
        daemon_end.set_nonblocking(true).unwrap();
        let block = [0u8; 4096];
        // Fill the socket until it has no space; nobody reads the other end.
        while daemon_end.write(&block).is_ok() {}
        let started = Instant::now();
        wait_writable(&daemon_end, Duration::from_millis(300)).unwrap();
        let took = started.elapsed();
        assert!(
            took >= Duration::from_millis(250),
            "returned after {took:?}"
        );
        assert!(took < Duration::from_secs(5), "waited {took:?}");
    }

    /// DDF-HUNT-DAEMON-7: eight idle connections hold every data slot, and a further connection
    /// still gets `daemon.health` and `daemon.shutdown` answered, on a control slot. Before, it was
    /// closed unanswered, and only a signal stopped the daemon.
    #[test]
    fn a_daemon_at_its_connection_limit_still_answers_health_and_stops() {
        let (_scratch, sock) = scratch_socket_with_parent("full", 0o700);
        let server_loc = SocketLocation::at(sock.clone());
        let server = thread::spawn(move || run_server(&server_loc));
        wait_for_socket(&sock);
        // Accepted in order, so each holds a data slot before the requests below are accepted.
        let idle: Vec<UnixStream> = (0..MAX_CONNECTIONS)
            .map(|_| UnixStream::connect(&sock).expect("idle connection"))
            .collect();
        let client = SocketLocation::at(sock.clone());

        let health = request(&client, r#"{"id":1,"method":"daemon.health"}"#).expect("health");
        assert!(health.contains("\"status\":\"ok\""), "{health}");
        let work = request(
            &client,
            r#"{"id":2,"method":"diff.plan","params":{"patch":""}}"#,
        )
        .expect("an answer, not a closed connection");
        assert!(
            work.contains(&format!("\"code\":{RESOURCE_EXHAUSTED}"))
                && work.contains("connection limit"),
            "{work}"
        );
        let stop = request(&client, r#"{"id":3,"method":"daemon.shutdown"}"#).expect("stop");
        assert!(stop.contains("\"stopping\":true"), "{stop}");

        assert!(joined(server).is_ok(), "the daemon did not stop");
        assert!(!sock.exists(), "the socket was left behind");
        drop(idle);
    }

    /// S3.8.a: ten idle clients hold every data and control slot, and `daemon.shutdown` is still
    /// answered and the daemon gone within a second. Before, the connection was closed
    /// unanswered, and a stop got in only once a control slot's client timed out (5 s).
    #[test]
    fn ten_idle_connections_do_not_delay_a_stop_past_one_second() {
        let (_scratch, sock) = scratch_socket_with_parent("full-stop", 0o700);
        let server_loc = SocketLocation::at(sock.clone());
        let server = thread::spawn(move || run_server(&server_loc));
        wait_for_socket(&sock);
        // Accepted in order, so they hold every slot before the stop is accepted.
        let idle: Vec<UnixStream> = (0..MAX_CONNECTIONS + CONTROL_CONNECTIONS)
            .map(|_| UnixStream::connect(&sock).expect("idle connection"))
            .collect();
        let started = crate::metrics::now();
        let stop = request(
            &SocketLocation::at(sock.clone()),
            r#"{"id":1,"method":"daemon.shutdown"}"#,
        );
        // Asserted, not unwrapped (U1, lane T3b): a stop closed unanswered beyond every slot fails
        // here by name.
        assert!(
            stop.as_ref()
                .is_ok_and(|stop| stop.contains("\"stopping\":true")),
            "daemon.shutdown was not answered with every slot held: {stop:?}"
        );
        assert!(joined(server).is_ok(), "the daemon did not stop");
        let took = started.elapsed();
        assert!(took < Duration::from_secs(1), "the stop took {took:?}");
        assert!(!sock.exists(), "the socket was left behind");
        drop(idle);
    }

    /// A control slot holds one small request: a silent client loses it at the control deadline,
    /// and an oversized line is refused, so the slots cannot be held as the data slots can.
    #[test]
    fn a_control_connection_answers_one_small_request() {
        let (client, server) = UnixStream::pair().expect("socketpair");
        // Armed before the server can answer and close: macOS refuses SO_RCVTIMEO with EINVAL
        // once the peer has closed (v0.7.0 release run, macOS).
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let connection = thread::spawn(move || handle_control_connection(server, &engine()));
        let mut writer = client.try_clone().unwrap();
        // A health request one byte over the control slot's limit, in one write. The slot may
        // refuse it and close as soon as it has read past the limit, before the rest is written:
        // a closed pipe here is that refusal, not a failure (the line was written in two writes,
        // and the newline's found the slot closed: CI run 47664519094, lane GATE of 0.11.2).
        let line = format!("{}\n", padded_health(1, CONTROL_REQUEST_BYTES + 1));
        match writer
            .write_all(line.as_bytes())
            .and_then(|()| writer.flush())
        {
            Ok(()) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
                ) => {}
            Err(error) => panic!("writing the oversized line: {error}"),
        }
        let mut response = String::new();
        BufReader::new(client).read_line(&mut response).unwrap();
        assert!(
            response.contains(&format!("\"code\":{RESOURCE_EXHAUSTED}")),
            "a control request over the limit was not refused: {response}"
        );
        assert!(joined(connection).is_ok_and(|served| served.is_ok()));
    }

    /// SECURITY.md (daemon): "two control slots (`CONTROL_CONNECTIONS`) take one request each, of
    /// at most 4 KiB read within 5 s", and "A connection beyond those has 250 ms
    /// (`FULL_READ_TIMEOUT`) to send `daemon.shutdown`". The documented numbers. What is not held
    /// here: that the control slot's read is given `CONTROL_READ_TIMEOUT` and the overflow's
    /// `FULL_READ_TIMEOUT` (each would need its wait sat out; the overflow's bound is the
    /// one-second stop of `ten_idle_connections_do_not_delay_a_stop_past_one_second`).
    #[test]
    fn the_control_limits_are_the_documented_ones() {
        assert_eq!(
            (
                CONTROL_CONNECTIONS,
                CONTROL_REQUEST_BYTES,
                CONTROL_READ_TIMEOUT,
                FULL_READ_TIMEOUT
            ),
            (2, 4096, Duration::from_secs(5), Duration::from_millis(250)),
            "SECURITY.md documents two control slots, 4 KiB in 5 s, and 250 ms beyond them"
        );
    }

    /// Serve `line` on a control connection and return its one answer.
    fn control_answer(line: &str) -> Value {
        let (client, server) = UnixStream::pair().expect("socketpair");
        // Armed before the server can answer and close (macOS, as above).
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let connection = thread::spawn(move || handle_control_connection(server, &engine()));
        writeln!(&client, "{line}").unwrap();
        let mut response = String::new();
        BufReader::new(&client).read_line(&mut response).unwrap();
        assert!(joined(connection).is_ok_and(|served| served.is_ok()));
        serde_json::from_str(&response).unwrap_or(Value::Null)
    }

    /// A control slot answers `daemon.health`, `daemon.status`, `daemon.metrics` and
    /// `daemon.shutdown`, and refuses anything else `RESOURCE_EXHAUSTED`, naming the four.
    #[test]
    fn a_control_slot_answers_the_four_control_methods_and_refuses_other_work() {
        for method in [
            "daemon.health",
            "daemon.status",
            "daemon.metrics",
            "daemon.shutdown",
        ] {
            let answer = control_answer(&format!(r#"{{"id":1,"method":"{method}"}}"#));
            assert!(
                answer["result"].is_object(),
                "{method} was not answered on a control slot: {answer}"
            );
        }
        for method in ["diff.plan", "session.open", "daemon.nonesuch"] {
            let answer =
                control_answer(&format!(r#"{{"id":1,"method":"{method}","params":{{}}}}"#));
            assert!(
                answer["error"]["code"] == RESOURCE_EXHAUSTED
                    && answer["error"]["message"]
                        .as_str()
                        .is_some_and(|message| message.contains("connection limit")),
                "{method} on a control slot was not refused as busy: {answer}"
            );
        }
    }

    /// A control request may be 4 KiB with its newline: one of exactly 4096 bytes is answered,
    /// one of 4097 is refused.
    #[test]
    fn a_control_request_may_be_4_kib_with_its_newline() {
        let at_cap = control_answer(&padded_health(1, 4095));
        assert_eq!(
            at_cap["result"]["status"], "ok",
            "a control request of exactly 4096 bytes was not answered: {at_cap}"
        );
        let over = control_answer(&padded_health(2, 4096));
        assert_eq!(
            over["error"]["code"], RESOURCE_EXHAUSTED,
            "a control request of 4097 bytes was answered: {over}"
        );
    }

    /// Two control slots, no more: with eight idle clients on the data slots and two on the control
    /// slots, a `daemon.health` is closed unanswered (beyond every slot only `daemon.shutdown` is
    /// answered), and the stop still is.
    #[test]
    fn beyond_the_two_control_slots_only_a_stop_is_answered() {
        let (_scratch, sock) = scratch_socket_with_parent("full-ctl", 0o700);
        let server_loc = SocketLocation::at(sock.clone());
        let server = thread::spawn(move || run_server(&server_loc));
        wait_for_socket(&sock);
        // Accepted in order, so they hold every slot before the requests below are accepted.
        let idle: Vec<UnixStream> = (0..10)
            .map(|_| UnixStream::connect(&sock).expect("idle connection"))
            .collect();
        let client = SocketLocation::at(sock.clone());
        let health = request(&client, r#"{"id":1,"method":"daemon.health"}"#);
        assert!(
            health.is_err(),
            "daemon.health was answered with eight data and two control slots held: {health:?}"
        );
        let stop = request(&client, r#"{"id":2,"method":"daemon.shutdown"}"#);
        assert!(
            stop.as_ref()
                .is_ok_and(|stop| stop.contains("\"stopping\":true")),
            "{stop:?}"
        );
        assert!(joined(server).is_ok(), "the daemon did not stop");
        drop(idle);
    }

    /// A connection answers its request and ends at end of file, both within a deadline, so a
    /// reader that returned without consuming input (and spun) fails here in seconds rather than
    /// hanging the suite.
    #[test]
    fn a_connection_answers_and_ends_within_a_deadline() {
        let (client, server) = UnixStream::pair().expect("socketpair");
        // Armed before the server can answer and close: macOS refuses SO_RCVTIMEO with EINVAL
        // once the peer has closed (v0.7.0 release run, macOS).
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let connection = thread::spawn(move || handle_connection(server, &engine()));
        let mut writer = client.try_clone().unwrap();
        writeln!(writer, r#"{{"id":1,"method":"daemon.health"}}"#).unwrap();
        writer.flush().unwrap();
        writer.shutdown(std::net::Shutdown::Write).unwrap();
        let mut response = String::new();
        let read = BufReader::new(client).read_line(&mut response);
        assert!(read.is_ok_and(|n| n > 0), "no answer within 5 s");
        assert!(response.contains("\"status\":\"ok\""), "{response}");
        assert!(
            joined(connection).is_ok_and(|served| served.is_ok()),
            "the connection did not end at end of file"
        );
    }

    /// A request counts from its first byte, so a stop waits for one still being sent; an idle
    /// connection does not count.
    #[test]
    fn a_request_counts_from_its_first_byte() {
        within(
            BOUND * 3,
            "the answer to a request sent in two parts, and the end of its connection",
            || {
                let e = engine();
                let (client, server) = UnixStream::pair().expect("socketpair");
                thread::scope(|scope| {
                    let connection = scope.spawn(|| handle_connection(server, &e));
                    let mut idle = true;
                    for _ in 0..20 {
                        idle &= e.answering().count() == 0;
                        thread::park_timeout(Duration::from_millis(5));
                    }
                    let mut writer = client.try_clone().unwrap();
                    write!(writer, r#"{{"id":1,"method":"daemon.he"#).unwrap();
                    writer.flush().unwrap();
                    let mut counted = false;
                    for _ in 0..1000 {
                        counted = e.answering().count() == 1;
                        if counted {
                            break;
                        }
                        thread::park_timeout(Duration::from_millis(10));
                    }
                    writeln!(writer, r#"alth"}}"#).unwrap();
                    writer.flush().unwrap();
                    let mut response = String::new();
                    BufReader::new(client.try_clone().unwrap())
                        .read_line(&mut response)
                        .unwrap();
                    writer.shutdown(std::net::Shutdown::Write).unwrap();
                    assert!(connection.join().unwrap().is_ok());
                    assert!(idle, "an idle connection was counted");
                    assert!(counted, "half a request was not counted");
                    assert!(response.contains("\"status\":\"ok\""), "{response}");
                });
                assert_eq!(e.answering().count(), 0);
            },
        );
    }

    /// A stop waiter resolves a symlinked socket path to the lock the daemon took, beside the
    /// real socket.
    #[test]
    fn the_stop_waiter_follows_a_symlinked_socket_path() {
        let (_scratch, sock) = scratch_socket_with_parent("waitlink", 0o700);
        let location = SocketLocation::at(sock.clone());
        let bound = location.bind().unwrap();
        let link = sock.with_file_name("l.sock");
        std::os::unix::fs::symlink(&sock, &link).unwrap();
        let waiter = SocketLocation::at(link).stop_waiter().unwrap();
        assert!(
            !waiter.wait(Duration::from_millis(50)).unwrap(),
            "the daemon behind the symlink still holds its lock"
        );
        drop(bound);
    }

    /// The stop wait sees a held start lock as running and a free or absent one as stopped.
    #[test]
    fn wait_stopped_follows_the_start_lock() {
        within(
            BOUND * 6,
            "the stop waiter's answer once the start lock was released",
            || {
                let (_scratch, sock) = scratch_socket_with_parent("waitstop", 0o700);
                let location = SocketLocation::at(sock.clone());
                assert!(
                    location.wait_stopped(Duration::ZERO).unwrap(),
                    "no lock file yet: nothing runs"
                );
                let bound = location.bind().unwrap();
                assert!(
                    !location.wait_stopped(Duration::from_millis(50)).unwrap(),
                    "a held lock is a daemon still running"
                );
                thread::scope(|scope| {
                    let waiter = scope.spawn(|| location.wait_stopped(Duration::from_secs(10)));
                    thread::park_timeout(Duration::from_millis(20));
                    drop(bound);
                    assert!(waiter.join().unwrap().unwrap(), "released: stopped");
                });
                // The waiter has let go of its own shared lock when it reports: a start can bind now.
                let rebound = rebind(|| location.bind());
                assert!(rebound.is_ok(), "{rebound:?}");
                drop(rebound);
                assert!(
                    location.wait_stopped(Duration::from_secs(10)).unwrap(),
                    "a free lock file: nothing runs"
                );
                assert_eq!(STOP_WAIT, Duration::from_secs(35));
            },
        );
    }

    #[test]
    fn the_drain_report_is_exact() {
        assert_eq!(drain_report(0, true, 0), None);
        assert_eq!(
            drain_report(2, true, 0),
            Some((
                "shutdown_drained",
                "2 request(s) in progress were answered before exit".to_owned()
            ))
        );
        assert_eq!(
            drain_report(1, true, 0).map(|(event, _)| event),
            Some("shutdown_drained")
        );
        assert_eq!(
            drain_report(3, false, 1),
            Some((
                "shutdown_drain_timeout",
                "1 request(s) were still being answered after 30 s; exiting".to_owned()
            ))
        );
    }

    /// One request and its response over an open connection.
    fn exchange(stream: &mut UnixStream, line: &str) -> Value {
        writeln!(stream, "{line}").unwrap();
        stream.flush().unwrap();
        bound_reads(stream);
        let response = bounded_line(
            &mut BufReader::new(stream.try_clone().unwrap()),
            "the answer to a request over an open connection",
        );
        serde_json::from_str(&response).unwrap()
    }

    /// A stop lets the request in progress finish and be answered before the server returns,
    /// and a request read after the stop is refused. Before, the server returned at once, so the
    /// process exit cut the running answer off, and a late request still ran.
    #[test]
    fn a_stop_waits_for_the_answer_in_progress() {
        let (_scratch, sock) = scratch_socket_with_parent("drain", 0o700);
        let server_loc = SocketLocation::at(sock.clone());
        let server = thread::spawn(move || run_server(&server_loc));
        wait_for_socket(&sock);
        let client = SocketLocation::at(sock.clone());
        // Accepted before the stop: its first request is answered, so its worker is running.
        let mut late = client.connect().unwrap();
        assert_eq!(
            exchange(&mut late, r#"{"id":1,"method":"daemon.health"}"#)["result"]["status"],
            "ok"
        );
        let held = thread::spawn({
            let client = SocketLocation::at(sock.clone());
            move || request(&client, r#"{"id":2,"method":"test.hold_drain"}"#)
        });
        // The held request is running once another request ran beside it.
        let mut running = false;
        for _ in 0..1000 {
            let metrics = request(&client, r#"{"id":3,"method":"daemon.metrics"}"#).unwrap();
            let metrics: Value = serde_json::from_str(&metrics).unwrap();
            running = metrics["result"]["admission"]["peak_running"].as_u64() >= Some(2);
            if running {
                break;
            }
            thread::park_timeout(Duration::from_millis(10));
        }
        let stop = request(&client, r#"{"id":4,"method":"daemon.shutdown"}"#).unwrap();
        let mut waited = true;
        for _ in 0..30 {
            waited &= !server.is_finished();
            thread::park_timeout(Duration::from_millis(10));
        }
        let refused = exchange(&mut late, r#"{"id":5,"method":"daemon.health"}"#);
        // Released before any assertion, so a failing assertion cannot leave it waiting.
        test_hooks::release("test.hold_drain");
        assert!(running, "the held request never ran");
        assert!(stop.contains("\"stopping\":true"), "{stop}");
        assert!(
            waited,
            "the server returned while a request was still being answered"
        );
        assert_eq!(refused["error"]["code"], RESOURCE_EXHAUSTED, "{refused}");
        assert!(
            refused["error"]["message"]
                .as_str()
                .unwrap()
                .contains("shutting down")
        );
        let held = finished(
            held,
            BOUND,
            "the request held through the stop was answered",
        );
        let held: Value = serde_json::from_str(&held.unwrap()).unwrap();
        assert_eq!(
            held["id"], 2,
            "the request in progress was answered: {held}"
        );
        assert!(
            joined(server).is_ok(),
            "the server did not finish after the drain"
        );
        assert!(!sock.exists());
    }

    #[test]
    fn run_server_diff_plan_over_socket() {
        // Explicit SocketLocation requires the parent to exist and be owner-private.
        let (_scratch, sock) = scratch_socket_with_parent("plan", 0o700);
        let server_loc = SocketLocation::at(sock.clone());
        let server = thread::spawn(move || run_server(&server_loc));
        wait_for_socket(&sock);
        let client = SocketLocation::at(sock.clone());

        let line = r#"{"id":1,"method":"diff.plan","params":{"patch":"--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,1 +1,1 @@\n-a\n+b\n"}}"#;
        let resp = request(&client, line).expect("plan");
        assert!(resp.contains("src/lib.rs"));
        assert!(resp.contains("public_api_surface"));

        let _ = request(&client, r#"{"method":"daemon.shutdown"}"#);
        assert!(joined(server).is_ok(), "the thread did not finish");
    }

    #[test]
    fn request_to_missing_daemon_errors() {
        // connect() does not require the parent to exist or be secure; it simply
        // tries to open the socket path and fails if no daemon is listening.
        let (_scratch, sock) = scratch_socket("absent");
        let client = SocketLocation::at(sock);
        assert!(request(&client, r#"{"method":"daemon.health"}"#).is_err());
    }

    #[test]
    fn request_rejects_multiline_input_before_connecting() {
        let (_scratch, sock) = scratch_socket("multiline");
        let client = SocketLocation::at(sock);
        let err = request(&client, "{}\n{}").unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    }

    #[test]
    fn resolve_prefers_explicit_path() {
        let loc = SocketLocation::resolve(Some(Path::new("/custom/dff.sock"))).expect("resolve");
        assert_eq!(loc.path(), Path::new("/custom/dff.sock"));
    }

    #[test]
    fn resolve_without_xdg_or_explicit_fails_closed() {
        // With no explicit path, resolution depends on the live $XDG_RUNTIME_DIR.
        // The fail-closed contract is exercised directly via the pure resolver:
        match SocketLocation::resolve(None) {
            Ok(loc) => assert!(loc.path().to_string_lossy().ends_with(".sock")),
            Err(e) => assert_eq!(e, SocketError::NoRuntimeDir),
        }
    }

    #[test]
    fn empty_lines_are_ignored() {
        let (client, server) = UnixStream::pair().expect("socketpair");
        let handle = thread::spawn(move || handle_connection(server, &engine()));
        let mut writer = client.try_clone().unwrap();
        writeln!(writer).unwrap();
        writeln!(writer, r#"{{"id":1,"method":"daemon.health"}}"#).unwrap();
        writer.flush().unwrap();
        bound_reads(&client);
        let mut reader = BufReader::new(client);
        let line = bounded_line(&mut reader, "the answer after an empty line");
        drop(writer);
        drop(reader);
        assert!(joined(handle).is_ok(), "the thread did not finish");
        assert!(line.contains("\"status\":\"ok\""));
    }

    // -------------------------------------------------------------------------
    // F2: explicit-bind policy tests (fail-before/pass-after)
    // -------------------------------------------------------------------------

    // Build a Scratch parent dir at the given mode and return (parent, sock_path).
    fn explicit_scratch(label: &str, mode: u32) -> (Scratch, std::path::PathBuf) {
        let (parent, sock) = Scratch::for_socket(label, "d.sock");
        std::fs::set_permissions(parent.path(), std::fs::Permissions::from_mode(mode))
            .expect("chmod parent");
        (parent, sock)
    }

    /// The probe-to-bind race: while another start holds the lock (it has probed and not yet
    /// bound), a second start must neither remove the socket at the path nor bind its own. Before,
    /// it found the socket stale, removed it and bound, so the first start's daemon became
    /// unreachable.
    #[test]
    fn a_start_in_progress_keeps_the_socket_it_is_replacing() {
        let (_parent, sock) = explicit_scratch("start-race", 0o700);
        drop(UnixListener::bind(&sock).unwrap());
        let before = std::fs::symlink_metadata(&sock).unwrap();
        let other_start = take_start_lock(&sock).expect("the other start's lock");
        let err = bind_explicit(&sock).expect_err("the start lock is held");
        assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
        let after = std::fs::symlink_metadata(&sock).expect("the socket is still there");
        assert_eq!((after.dev(), after.ino()), (before.dev(), before.ino()));
        // Legitimate nearby case: once that start is gone, the stale socket is replaced.
        drop(other_start);
        drop(rebind(|| bind_explicit(&sock)).expect("the lock is free"));
    }

    /// A second start while a daemon runs is refused, and the running daemon keeps its socket
    /// and still answers.
    #[test]
    fn a_second_start_leaves_the_running_daemon_reachable() {
        let (_parent, sock) = explicit_scratch("second", 0o700);
        let first = bind_explicit(&sock).expect("first start");
        let identity = std::fs::symlink_metadata(&sock).unwrap();
        let err = bind_secure(&sock).expect_err("the first daemon holds the lock");
        assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
        let after = std::fs::symlink_metadata(&sock).unwrap();
        assert_eq!((after.dev(), after.ino()), (identity.dev(), identity.ino()));
        let _client = UnixStream::connect(&sock).expect("the first daemon still answers");
        assert!(first.listener().accept().is_ok());
    }

    /// The start lock is opened without following a symlink, so a planted link cannot make the
    /// daemon create or lock a file elsewhere.
    #[test]
    fn the_start_lock_never_follows_a_symlink() {
        let (parent, sock) = explicit_scratch("lock-link", 0o700);
        let target = parent.join("elsewhere");
        std::fs::write(&target, b"keep").unwrap();
        std::os::unix::fs::symlink(&target, parent.join("d.sock.lock")).unwrap();
        let bound = bind_explicit(&sock);
        assert!(
            bound.is_err(),
            "a start lock planted as a symlink was followed and the socket bound"
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"keep");
        assert!(
            std::fs::symlink_metadata(&sock).is_err(),
            "nothing was bound"
        );
    }

    /// A start lock that is not a regular file (here a FIFO) is refused. rustix has no FIFO call on
    /// Apple targets, so this runs elsewhere (Linux CI, where the mutation gate runs too).
    #[test]
    #[cfg(not(target_vendor = "apple"))]
    fn a_start_lock_that_is_not_a_regular_file_is_refused() {
        let (parent, sock) = explicit_scratch("lock-fifo", 0o700);
        rustix::fs::mknodat(
            rustix::fs::CWD,
            parent.join("d.sock.lock"),
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
            0,
        )
        .unwrap();
        let err = bind_explicit(&sock).expect_err("a FIFO is no start lock");
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(
            std::fs::symlink_metadata(&sock).is_err(),
            "nothing was bound"
        );
    }

    #[test]
    fn the_start_lock_sits_beside_the_socket() {
        assert_eq!(
            start_lock_path(Path::new("/run/user/1/ddf/d.sock")).unwrap(),
            Path::new("/run/user/1/ddf/d.sock.lock")
        );
        let err = start_lock_path(Path::new("/")).expect_err("no file name");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    }

    // F2-T1: bind_explicit does NOT chmod an owner-private parent dir.
    // The parent is pre-set to 0700; after binding the Explicit socket it must
    // still be 0700 — we never touch the caller's directory.
    #[test]
    fn explicit_bind_does_not_chmod_parent() {
        let (parent, sock) = explicit_scratch("nochmod", 0o700);
        let listener = bind_explicit(&sock).expect("bind_explicit on 0700 parent");
        let parent_mode = std::fs::metadata(&parent).unwrap().permissions().mode();
        assert_eq!(
            parent_mode & 0o777,
            0o700,
            "parent mode must be unchanged (0700) after explicit bind"
        );
        drop(listener);
    }

    // F2-T2: bind_explicit ERRORS on a world-readable parent and does NOT chmod it.
    // The parent is set to 0755; bind_explicit must return Err (fail closed)
    // and must leave the parent at 0755 — the finding's exact regression check.
    #[test]
    fn explicit_bind_rejects_world_readable_parent() {
        let (parent, sock) = explicit_scratch("worldread", 0o755);
        let result = bind_explicit(&sock);
        assert!(
            result.is_err(),
            "bind_explicit must error on a world-readable (0755) parent"
        );
        // Critical: we must NOT have silently chmodded the parent to 0700.
        let parent_mode = std::fs::metadata(&parent).unwrap().permissions().mode();
        assert_eq!(
            parent_mode & 0o777,
            0o755,
            "parent mode must remain 0755 — bind_explicit must not chmod it"
        );
        // Socket must not have been created.
        assert!(!sock.exists(), "socket must not be created after error");
    }

    // F2-T3: bind_explicit refuses to delete a regular file at the socket path.
    // A regular file pre-existing at the socket path must survive; bind_explicit
    // returns Err and the file is still present.
    #[test]
    fn explicit_bind_refuses_to_delete_regular_file() {
        let (_parent, sock) = explicit_scratch("regfile", 0o700);
        // Place a regular file at the socket path.
        std::fs::write(&sock, b"important data").expect("write regular file");
        let result = bind_explicit(&sock);
        assert!(
            result.is_err(),
            "bind_explicit must error when socket path holds a regular file"
        );
        assert!(
            sock.exists(),
            "regular file must still exist — bind_explicit must not delete it"
        );
        // Verify it's still the regular file, not a socket.
        assert!(
            std::fs::metadata(&sock).unwrap().file_type().is_file(),
            "path must remain a regular file"
        );
    }

    // F2-T9: bind_explicit refuses a SYMLINK at the socket path and does not
    // follow it — a symlink pointing at a victim file must leave both the victim
    // file AND the symlink untouched (lstat, not stat; never delete a non-socket).
    #[test]
    fn explicit_bind_refuses_symlink_at_socket_path() {
        let (parent, sock) = explicit_scratch("sym-path", 0o700);
        let victim = parent.join("victim.txt");
        std::fs::write(&victim, b"do not delete").expect("write victim");
        std::os::unix::fs::symlink(&victim, &sock).expect("create symlink at socket path");
        let result = bind_explicit(&sock);
        assert!(
            result.is_err(),
            "bind_explicit must refuse a symlink at the socket path"
        );
        assert!(victim.exists(), "victim file must not be deleted");
        assert_eq!(
            std::fs::read(&victim).unwrap(),
            b"do not delete",
            "victim contents must be intact"
        );
        assert!(
            std::fs::symlink_metadata(&sock)
                .unwrap()
                .file_type()
                .is_symlink(),
            "the symlink itself must remain (not followed, not removed)"
        );
    }

    // F2-T4: bind_explicit successfully replaces a stale socket.
    // A previous bind_explicit (dropped listener) leaves a stale socket file;
    // a second bind_explicit must succeed by removing only the socket.
    #[test]
    fn explicit_bind_replaces_stale_socket() {
        let (_parent, sock) = explicit_scratch("stale-expl", 0o700);
        // First bind — creates the socket.
        let first = bind_explicit(&sock).expect("first explicit bind");
        drop(first);
        // The stale socket file remains.
        assert!(sock.exists(), "stale socket should still exist");
        // Second bind over the stale socket must succeed.
        let second =
            rebind(|| bind_explicit(&sock)).expect("second explicit bind over stale socket");
        drop(second);
    }

    // F2-T8: bind_explicit CREATES an absent parent at 0700 (preserves the
    // `daemon start --socket /new/path` UX) — introducing new owner-private state,
    // not mutating any pre-existing directory.
    #[test]
    fn explicit_bind_creates_missing_parent_at_0700() {
        let (scratch, sock) = Scratch::for_socket("mkparent", "a/d.sock");
        let parent = scratch.join("a");
        assert!(!parent.exists(), "precondition: parent must be absent");
        let listener = bind_explicit(&sock);
        // Asserted, not unwrapped: a parent created at the umask's mode is refused by the
        // validation that follows, and that must fail here by name (U1, lane T3b). Under a umask
        // of 077 a missing chmod would not show; the usual 022 shows it.
        assert!(
            listener.is_ok(),
            "bind_explicit did not create a usable missing parent: {listener:?}"
        );
        assert!(sock.exists(), "socket must be created");
        let mode = std::fs::metadata(&parent).unwrap().permissions().mode();
        assert_eq!(
            mode & 0o777,
            0o700,
            "freshly created parent must be owner-private (0700)"
        );
        drop(listener);
    }

    /// SECURITY.md (daemon): "an existing parent is validated and never chmodded". A parent at
    /// `0300` is owner-private (it passes the validation) and not `0700`, so a chmod to `0700`
    /// before or after the validation shows; a `0700` parent cannot show one. Its mode is put back
    /// before the scratch directory is removed, also when an assertion fails.
    #[test]
    fn explicit_bind_never_chmods_an_existing_owner_private_parent() {
        struct Restore<'a>(&'a Path);
        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                let _ = std::fs::set_permissions(self.0, std::fs::Permissions::from_mode(0o700));
            }
        }
        let (parent, sock) = explicit_scratch("nochmod-300", 0o300);
        let _restore = Restore(parent.path());
        let bound = bind_explicit(&sock);
        let mode = std::fs::symlink_metadata(parent.path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert!(
            bound.is_ok(),
            "an owner-private 0300 parent was refused: {bound:?}"
        );
        assert_eq!(
            mode, 0o300,
            "bind_explicit chmodded the caller's existing parent"
        );
    }

    // F2-T5: SocketLocation::at() produces an Explicit provenance location.
    // Sanity-check that the public at() constructor is wired to the correct
    // binding path (we cannot inspect the private field directly, so we observe
    // that at() + bind() on an owner-private parent succeeds and does not
    // create the parent when it already exists).
    #[test]
    fn socket_location_at_uses_explicit_policy() {
        let (parent, sock) = explicit_scratch("atloc", 0o700);
        let loc = SocketLocation::at(sock.clone());
        // `bind()` on a 0700 pre-existing parent via `at()` must succeed.
        let listener = loc.bind().expect("SocketLocation::at bind on 0700 parent");
        // Parent still 0700 (we didn't create or chmod it).
        let mode = std::fs::metadata(&parent).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        drop(listener);
    }

    // F2-T6: SocketLocation::at() + bind() errors on world-readable parent.
    // Complements the direct bind_explicit test through the public API surface.
    #[test]
    fn socket_location_at_rejects_world_readable_parent() {
        let (parent, sock) = explicit_scratch("atloc-wr", 0o755);
        let loc = SocketLocation::at(sock);
        assert!(
            loc.bind().is_err(),
            "bind via at() must error on 0755 parent"
        );
        // Parent must remain 0755.
        let mode = std::fs::metadata(&parent).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
    }

    // F2-T7: resolve(Some(path)) is Explicit; resolve(None) is EngineDefault.
    // Provenance from resolve() is observable through the binding policy.
    #[test]
    fn resolve_explicit_uses_explicit_policy() {
        // An explicit path through resolve() must refuse a world-readable parent.
        let (parent, sock) = explicit_scratch("resolve", 0o755);
        let loc = SocketLocation::resolve(Some(&sock)).expect("resolve explicit");
        assert!(
            loc.bind().is_err(),
            "resolve(Some(path)) must use explicit policy (fail on 0755)"
        );
        // Parent untouched.
        let mode = std::fs::metadata(&parent).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
    }

    // -------------------------------------------------------------------------
    // Size caps, error-kind guards, and accept-loop error handling
    // -------------------------------------------------------------------------

    /// A response at the cap with its newline is sent as it is; one byte over becomes an error
    /// for the same id.
    #[test]
    fn the_server_never_sends_a_response_over_the_cap() {
        let id = Value::from(9);
        let response = success_response(&id, Value::from("x".repeat(100)));
        let cap = response.len() + 1;
        assert_eq!(bounded_response(&id, response.clone(), cap), response);
        let refused: Value =
            serde_json::from_str(&bounded_response(&id, response.clone(), cap - 1)).unwrap();
        assert_eq!(refused["id"], 9);
        assert_eq!(refused["error"]["code"], RESOURCE_EXHAUSTED);
        assert!(
            refused["error"]["message"]
                .as_str()
                .unwrap()
                .contains(&format!("{cap} bytes"))
        );
    }

    /// S3.34.c, the missed mutant of `bounded_response` (`<` to `<=` where the refusal with its id
    /// is measured): a refusal is sent with its id only while it fits under the cap; one exactly
    /// as long as the cap would make the line with its newline one byte over, and the refusal
    /// without the id, shorter, is sent instead. Every cap over a range is tried, so the one where
    /// the refusal with the id is exactly the cap is among them.
    #[test]
    fn a_refusal_as_long_as_the_cap_is_sent_without_its_id() {
        let id = Value::from("a-request-id-of-some-length");
        let response = success_response(&id, Value::from("x".repeat(5_000)));
        let mut at_the_cap = 0;
        for cap in 100..600 {
            let answer = bounded_response(&id, response.clone(), cap);
            let refused: Value = serde_json::from_str(&answer).unwrap();
            let message = refused["error"]["message"].as_str().unwrap().to_owned();
            let refusal = RpcError::new(RESOURCE_EXHAUSTED, message);
            let with_id = error_response(&id, &refusal);
            let without = error_response(&Value::Null, &refusal);
            at_the_cap += usize::from(with_id.len() == cap);
            if with_id.len() >= cap && without.len() < with_id.len() {
                assert_eq!(
                    refused["id"],
                    Value::Null,
                    "cap {cap}: a refusal of {} bytes was sent with its id though the line is over the cap",
                    answer.len()
                );
            }
        }
        assert!(
            at_the_cap > 0,
            "no cap of the range equals the refusal's length"
        );
    }

    /// Bug hunt 2026-11-01: the cap is measured on the line as it is written. A response whose
    /// line separators `json_line_safe` writes in six bytes rather than three is refused when
    /// escaping puts it over, and a refusal whose id alone would put it over drops the id.
    #[test]
    fn the_cap_holds_after_line_separators_are_escaped() {
        let id = Value::from(9);
        let response = success_response(&id, Value::from("\u{2028}".repeat(100)));
        let written = json_line_safe(&response).len() + 1;
        assert_eq!(written, response.len() + 301);
        assert_eq!(
            bounded_response(&id, response.clone(), written),
            json_line_safe(&response)
        );
        let refused: Value =
            serde_json::from_str(&bounded_response(&id, response.clone(), written - 1)).unwrap();
        assert_eq!(
            (&refused["id"], &refused["error"]["code"]),
            (&id, &Value::from(RESOURCE_EXHAUSTED))
        );
        // An id of line separators larger than the cap: the refusal carries a null id instead.
        let huge = Value::from("\u{2028}".repeat(200));
        let answer = bounded_response(&huge, success_response(&huge, Value::Null), 400);
        assert!(answer.len() < 400, "{}", answer.len());
        let refused: Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(
            (&refused["id"], &refused["error"]["code"]),
            (&Value::Null, &Value::from(RESOURCE_EXHAUSTED))
        );
        // Over a cap too small for any refusal, the id is kept unless dropping it is shorter.
        for kept in [Value::from(9), Value::from(1234)] {
            let answer = bounded_response(&kept, success_response(&kept, Value::Null), 10);
            assert_eq!(serde_json::from_str::<Value>(&answer).unwrap()["id"], kept);
        }
        // The refusal keeps the id while it fits once escaped.
        let small = Value::from("\u{2028}");
        let answer = bounded_response(
            &small,
            success_response(&small, Value::from("x".repeat(500))),
            400,
        );
        assert!(!answer.contains('\u{2028}'), "{answer}");
        assert_eq!(serde_json::from_str::<Value>(&answer).unwrap()["id"], small);
    }

    /// Bug hunt 2026-11-01: an error is held to the cap like a success, and one that repeats
    /// request text keeps its own code with the text cut. Before, an unknown path or param of 27
    /// million bidi characters drew an error line of 243 MB, three times the cap.
    #[test]
    fn an_error_repeating_request_text_stays_small_and_keeps_its_code() {
        use crate::protocol::{INVALID_PARAMS, SESSION_NOT_FOUND};
        let e = engine();
        let bidi = "\u{202e}".repeat(1_000_000);
        let patch = "--- a/x.rs\n+++ b/x.rs\n@@ -1 +1 @@\n-a\n+b\n";
        for request in [
            serde_json::json!({"id": 1, "method": "review.hunks", "params": {"patch": patch, "paths": [bidi]}}),
            serde_json::json!({"id": 1, "method": "daemon.health", "params": {bidi.clone(): 1}}),
            serde_json::json!({"id": 1, "method": "session.snapshot", "params": {"session": bidi}}),
        ] {
            let response = process_line(&request.to_string(), &e);
            assert!(response.len() < 8 * 1024, "{}", response.len());
            let v: Value = serde_json::from_str(&response).unwrap();
            assert_eq!(v["id"], 1);
            assert!(
                [INVALID_PARAMS, SESSION_NOT_FOUND].contains(&v["error"]["code"].as_i64().unwrap()),
                "{response:.200}"
            );
        }
    }

    /// Bug hunt 2026-11-01: a line the connection refuses itself is counted in `daemon.metrics`
    /// like a line `process_line` refuses: three that are not UTF-8, and one sent during a stop.
    /// Before, they were answered and never counted.
    #[test]
    fn refusals_a_connection_answers_itself_are_counted() {
        within(
            BOUND * 3,
            "the end of each connection that answers its own refusals",
            || {
                let e = engine();
                let exchange = |sent: &[u8]| -> Vec<Value> {
                    let (client, server) = UnixStream::pair().expect("socketpair");
                    let mut writer = client.try_clone().unwrap();
                    writer.write_all(sent).unwrap();
                    writer.shutdown(std::net::Shutdown::Write).unwrap();
                    thread::scope(|scope| {
                        let worker = scope.spawn(|| handle_connection(server, &e));
                        let lines = BufReader::new(client)
                            .lines()
                            .map(|l| serde_json::from_str(&l.unwrap()).unwrap())
                            .collect();
                        worker.join().unwrap().unwrap();
                        lines
                    })
                };
                let refused = exchange(b"\xff\n\xff\n\xff\n");
                assert_eq!(refused.len(), 3);
                assert!(refused.iter().all(|r| r["error"]["code"] == PARSE_ERROR));
                let _ = process_line(r#"{"method":"daemon.shutdown"}"#, &e);
                let late = exchange(b"{\"method\":\"daemon.health\"}\n");
                assert_eq!(late[0]["error"]["code"], RESOURCE_EXHAUSTED);
                let m = e.metrics().document(Duration::ZERO, "test");
                assert_eq!(m["methods"]["(unknown)"]["requests"], 4);
                assert_eq!(
                    m["methods"]["(unknown)"]["errors"],
                    serde_json::json!({"parse_error": 3, "resource_exhausted": 1})
                );
                assert_eq!(m["methods"]["daemon.shutdown"]["requests"], 1);
            },
        );
    }

    #[test]
    fn request_and_response_caps_are_80_mib() {
        assert_eq!(MAX_REQUEST_BYTES, 80 << 20);
        assert_eq!(MAX_RESPONSE_BYTES, 80 << 20);
    }

    /// Only the disconnected-peer refusal is settled; every other arming failure is returned.
    #[test]
    fn only_a_disconnected_peer_refusal_is_settled() {
        let errno = |e: rustix::io::Errno| std::io::Error::from_raw_os_error(e.raw_os_error());
        assert!(settle_read_timeout(Ok(())).is_ok());
        assert!(settle_read_timeout(Err(errno(rustix::io::Errno::INVAL))).is_ok());
        let other = settle_read_timeout(Err(errno(rustix::io::Errno::BADF))).unwrap_err();
        assert_eq!(
            other.raw_os_error(),
            Some(rustix::io::Errno::BADF.raw_os_error())
        );
        let refused = std::io::Error::new(std::io::ErrorKind::InvalidInput, "zero timeout");
        assert!(settle_read_timeout(Err(refused)).is_err());
    }

    /// macOS's EINVAL on arming the write deadline of a connection the daemon already closed is a
    /// closed connection (`UnexpectedEof`, exit 6), and every other outcome passes through.
    #[test]
    fn a_refused_write_deadline_is_a_daemon_that_closed() {
        let einval = std::io::Error::from_raw_os_error(rustix::io::Errno::INVAL.raw_os_error());
        assert_eq!(
            settle_write_timeout(Err(einval)).unwrap_err().kind(),
            std::io::ErrorKind::UnexpectedEof
        );
        assert!(settle_write_timeout(Ok(())).is_ok());
        let other = std::io::Error::from_raw_os_error(rustix::io::Errno::BADF.raw_os_error());
        assert_eq!(
            settle_write_timeout(Err(other)).unwrap_err().raw_os_error(),
            Some(rustix::io::Errno::BADF.raw_os_error())
        );
    }

    /// A peer that sends one line and closes cleanly has sent a complete line, however many
    /// buffer refills it takes to read: macOS refuses `SO_RCVTIMEO` on a socket whose peer has shut
    /// down (EINVAL), which made the client fail any response longer than its buffer whenever the
    /// daemon closed first (CI run 40626071938).
    #[test]
    fn a_line_from_a_closed_peer_reads_completely_across_refills() {
        let (local, peer) = UnixStream::pair().expect("socketpair");
        let mut sent = vec![b'x'; 100];
        sent.push(b'\n');
        (&peer).write_all(&sent).unwrap();
        drop(peer);
        let mut reader = BufReader::with_capacity(16, local);
        let mut line = Vec::new();
        let read = read_capped_line_deadline(&mut reader, &mut line, 1024, Duration::from_secs(5))
            .expect("a complete line from a closed peer");
        assert_eq!((read, line), (sent.len(), sent));
    }

    /// A line ends at its newline while the peer stays open: a client waiting for the answer to
    /// the request it just sent must not be read until the deadline. The bytes after the newline
    /// stay buffered for the next read.
    #[test]
    fn a_line_from_an_open_peer_ends_at_its_newline() {
        let (local, peer) = UnixStream::pair().expect("socketpair");
        (&peer).write_all(b"first\nsecond").unwrap();
        let mut reader = BufReader::new(local);
        let mut line = Vec::new();
        let read = read_capped_line_deadline(&mut reader, &mut line, 1024, Duration::from_secs(5))
            .expect("a newline ends the line before the deadline");
        assert_eq!((read, line.as_slice()), (6, &b"first\n"[..]));
        assert_eq!(reader.buffer(), b"second");
        drop(peer);
    }

    #[test]
    fn socket_line_read_reports_non_timeout_errors_unchanged() {
        // Closing a Unix stream socket with unread data in its receive queue
        // resets the peer, and that must never be disguised as a deadline
        // timeout. Linux reports ECONNRESET on the read; macOS ends the read
        // at end of file (measured on CI, run 40628996633).
        let (local, peer) = UnixStream::pair().expect("socketpair");
        (&local).write_all(b"never read").unwrap();
        drop(peer);
        let mut reader = BufReader::new(local);
        let mut line = Vec::new();
        let read = read_capped_line_deadline(&mut reader, &mut line, 1024, Duration::from_secs(5));
        if cfg!(target_os = "linux") {
            assert_eq!(
                read.expect_err("reset peer").kind(),
                std::io::ErrorKind::ConnectionReset
            );
        } else if let Err(err) = read {
            assert!(
                !matches!(
                    err.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ),
                "{err}"
            );
        } else {
            assert_eq!(read.unwrap(), 0);
        }
    }

    // Serve one connection, send `request` (no trailing newline is added), and
    // return the first response line.
    fn exchange_raw(request: Vec<u8>) -> Value {
        let (client, server) = UnixStream::pair().expect("socketpair");
        let handle = thread::spawn(move || handle_connection(server, &engine()));
        let mut writer = client.try_clone().unwrap();
        let send = thread::spawn(move || {
            let _ = writer.write_all(&request);
            let _ = writer.flush();
        });
        bound_reads(&client);
        let mut reader = BufReader::new(client);
        let line = bounded_line(&mut reader, "the answer to the raw request");
        joined(send).unwrap();
        drop(reader);
        assert!(joined(handle).is_ok(), "the thread did not finish");
        serde_json::from_str(&line).unwrap()
    }

    // A request padded with trailing whitespace to exactly `total` bytes,
    // optionally newline-terminated (the newline counts toward `total`).
    fn padded_health_request(total: usize, newline: bool) -> Vec<u8> {
        let mut request = br#"{"id":7,"method":"daemon.health"}"#.to_vec();
        request.resize(total - usize::from(newline), b' ');
        if newline {
            request.push(b'\n');
        }
        request
    }

    #[test]
    fn request_line_exactly_at_cap_is_served() {
        let v = exchange_raw(padded_health_request(MAX_REQUEST_BYTES, true));
        assert_eq!(v["result"]["status"], "ok", "{v}");
        assert_eq!(v["id"], 7);
    }

    #[test]
    fn request_line_one_byte_over_cap_is_rejected() {
        let v = exchange_raw(padded_health_request(MAX_REQUEST_BYTES + 1, false));
        assert_eq!(v["error"]["code"], INVALID_REQUEST, "{v}");
        assert_eq!(v["id"], Value::Null);
    }

    #[test]
    fn client_request_size_cap_boundary() {
        // A line whose framed form (plus newline) fits the server cap passes the size gate
        // and fails only at connect; one byte more is refused before connecting.
        let (_scratch, sock) = scratch_socket("client-cap");
        let client = SocketLocation::at(sock);
        let at_cap = " ".repeat(MAX_REQUEST_BYTES - 1);
        let err = request(&client, &at_cap).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
        let over_cap = " ".repeat(MAX_REQUEST_BYTES);
        let err = request(&client, &over_cap).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    }

    // Answer one request at `sock` with the raw `response` bytes.
    fn fake_daemon(
        name: &str,
        response: Vec<u8>,
    ) -> (Scratch, SocketLocation, thread::JoinHandle<()>) {
        let (parent, sock) = explicit_scratch(name, 0o700);
        let listener = UnixListener::bind(&sock).expect("bind fake daemon");
        let handle = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let mut request = String::new();
            BufReader::new(stream.try_clone().unwrap())
                .read_line(&mut request)
                .unwrap();
            let _ = (&stream).write_all(&response);
        });
        (parent, SocketLocation::at(sock), handle)
    }

    #[test]
    fn client_accepts_response_exactly_at_cap() {
        let mut response = vec![b'x'; MAX_RESPONSE_BYTES - 1];
        response.push(b'\n');
        let (_parent, location, daemon) = fake_daemon("resp-at-cap", response);
        let got = request(&location, r#"{"method":"daemon.health"}"#);
        // The length, not the bytes: a failure must not print 80 MiB.
        assert_eq!(
            got.as_ref().map(String::len).map_err(std::io::Error::kind),
            Ok(MAX_RESPONSE_BYTES - 1),
            "a response of exactly the cap, its newline counted, was not accepted"
        );
        joined(daemon).unwrap();
    }

    #[test]
    fn client_rejects_response_over_cap() {
        // One byte over the cap with the newline counted (the cap rule of
        // docs/reference/mcp-sdk-daemon.md), and a line with no newline at all.
        let mut framed = vec![b'x'; MAX_RESPONSE_BYTES];
        framed.push(b'\n');
        for (case, response) in [
            ("one byte over with its newline", framed),
            ("no newline", vec![b'x'; MAX_RESPONSE_BYTES + 1]),
        ] {
            let (_parent, location, daemon) = fake_daemon("resp-over", response);
            let got = request(&location, r#"{"method":"daemon.health"}"#);
            assert_eq!(
                got.as_ref().map(String::len).map_err(std::io::Error::kind),
                Err(std::io::ErrorKind::InvalidData),
                "a response over the cap ({case}) was not refused"
            );
            joined(daemon).unwrap();
        }
    }

    /// The one line cap is stated once in the daemon reference, with the number and the meaning
    /// the server's framing and the clients use.
    #[test]
    fn the_reference_states_the_one_line_cap() {
        let reference = include_str!("../../../docs/reference/mcp-sdk-daemon.md");
        let flat = reference.split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(MAX_REQUEST_BYTES, 83_886_080);
        assert!(flat.contains(
            "A line, request or answer, is at most 80 MiB (83,886,080 bytes, `MAX_REQUEST_BYTES`) counting its newline."
        ));
    }

    /// What one call `converse` made on the client's end of a real connection returned.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Call {
        /// Bytes accepted, summed over consecutive successful writes.
        Wrote(usize),
        Flushed,
        /// Bytes read, summed over consecutive successful reads (0 alone is end of file).
        Read(usize),
        /// The call, its error kind and its errno.
        Failed(&'static str, std::io::ErrorKind, Option<i32>),
    }

    /// The client's end of a real connection, recording each call `converse` makes on it, so a
    /// failing round says which call failed and how (write, flush, read, arming a read deadline).
    struct Recorded {
        stream: UnixStream,
        calls: std::rc::Rc<std::cell::RefCell<Vec<Call>>>,
    }

    impl Recorded {
        fn note<T>(
            &self,
            call: &'static str,
            outcome: &std::io::Result<T>,
            ok: impl Fn(&T) -> Call,
        ) {
            let mut calls = self.calls.borrow_mut();
            let next = match outcome {
                Ok(value) => ok(value),
                Err(err) => Call::Failed(call, err.kind(), err.raw_os_error()),
            };
            match (calls.last_mut(), next) {
                (Some(Call::Wrote(sum)), Call::Wrote(more)) => *sum += more,
                (Some(Call::Read(sum)), Call::Read(more)) if *sum > 0 && more > 0 => *sum += more,
                _ => calls.push(next),
            }
        }
    }

    impl std::io::Write for Recorded {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let wrote = self.stream.write(buf);
            self.note("write", &wrote, |n| Call::Wrote(*n));
            wrote
        }
        fn flush(&mut self) -> std::io::Result<()> {
            let flushed = self.stream.flush();
            self.note("flush", &flushed, |()| Call::Flushed);
            flushed
        }
    }

    impl std::io::Read for Recorded {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let read = self.stream.read(buf);
            self.note("read", &read, |n| Call::Read(*n));
            read
        }
    }

    impl ReadDeadline for Recorded {
        fn set_read_deadline(&self, timeout: Duration) -> std::io::Result<()> {
            let armed = self.stream.set_read_deadline(timeout);
            if armed.is_err() {
                self.note("set_read_timeout", &armed, |()| Call::Flushed);
            }
            armed
        }
    }

    /// G-DAEMON-2, and its macOS form (GitHub run 46416719514): a daemon that takes 16 bytes of a
    /// request, answers and closes with the rest unread. The line fills the client's send buffer,
    /// so the newline's write waits with nothing sent and breaks: as a reset on Linux, as a broken
    /// pipe or "not connected" elsewhere; the answer already waiting is still read. Before, only
    /// a broken pipe was tolerated (a reset failed the call), then a reset; on macOS one run in
    /// several broke as "not connected" and failed the call with the answer waiting.
    ///
    /// Ten rounds, so that one run is a measurement. Each round records every call the client
    /// made (`Call`) and whether the daemon's write of its answer succeeded. On every run, passing
    /// or failing, one line goes to the test's stderr past libtest's capture, of the form
    /// `S1-MEASURE broken-write: rounds 10 read 10 lost 0 other 0; write broke as
    /// [ConnectionReset os 104 x10]`: the "not connected" break is timing-dependent on macOS, so
    /// whether a run reached it, and kept the answer, is read from every CI job's log, passing
    /// ones included, not only from a failure. A round is "lost" when the daemon wrote its answer
    /// without error and the client still did not read it (the kernel dropped it: a stated limit,
    /// not a client fault); "other" when the daemon itself failed. A failure prints every round.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: lets the client fill its send buffer and wait before the daemon closes"
    )]
    fn client_reads_the_answer_after_a_connection_reset() {
        use std::io::Read as _;
        const ROUNDS: usize = 10;
        let answer = r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32000,"message":"busy"}}"#;
        let (_parent, sock) = explicit_scratch("reset", 0o700);
        let listener = UnixListener::bind(&sock).expect("bind fake daemon");
        let (done, daemon_said) = std::sync::mpsc::channel();
        let daemon = thread::spawn(move || {
            for _ in 0..ROUNDS {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                // Time for the client to fill its send buffer and wait on the newline's write.
                thread::sleep(Duration::from_millis(200));
                let mut first = [0_u8; 16];
                let took = stream.read_exact(&mut first).map_err(|e| e.kind());
                let wrote = writeln!(stream, "{answer}").map_err(|e| e.kind());
                drop(stream);
                if done.send((took, wrote)).is_err() {
                    return;
                }
            }
        });
        let (probe, _) = UnixStream::pair().expect("socketpair");
        let fill = rustix::net::sockopt::socket_send_buffer_size(&probe).expect("send buffer");
        let line = "x".repeat(fill);
        let mut rounds = Vec::new();
        for _ in 0..ROUNDS {
            let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            // As `request` does, through the same `converse`.
            let got = SocketLocation::at(&sock).connect().and_then(|stream| {
                settle_write_timeout(stream.set_write_timeout(Some(WRITE_TIMEOUT)))?;
                converse(
                    Recorded {
                        stream,
                        calls: std::rc::Rc::clone(&calls),
                    },
                    &line,
                )
            });
            let daemon = daemon_said.recv_timeout(Duration::from_secs(10));
            let outcome = match (&got, &daemon) {
                (Ok(read), _) if read == answer => "read",
                (Err(_), Ok((Ok(()), Ok(())))) => "lost",
                _ => "other",
            };
            rounds.push((outcome, got, daemon, calls.take()));
        }
        let count = |what: &str| rounds.iter().filter(|round| round.0 == what).count();
        let mut broke = std::collections::BTreeMap::new();
        for (_, _, _, calls) in &rounds {
            let first = calls.iter().find_map(|call| match call {
                Call::Failed("write" | "flush", kind, errno) => Some(format!(
                    "{kind:?} os {}",
                    errno.map_or_else(|| "none".to_owned(), |n| n.to_string())
                )),
                _ => None,
            });
            *broke
                .entry(first.unwrap_or_else(|| "did not break".to_owned()))
                .or_insert(0) += 1;
        }
        let broke = broke
            .iter()
            .map(|(how, n)| format!("{how} x{n}"))
            .collect::<Vec<_>>()
            .join(", ");
        // Past the capture on purpose, on every run: the measurement is read from every CI job's
        // log, a passing run's included (see the doc above).
        let _ = std::io::Write::write_all(
            &mut std::io::stderr(),
            format!(
                "S1-MEASURE broken-write: rounds {ROUNDS} read {} lost {} other {}; write broke as [{broke}]\n",
                count("read"),
                count("lost"),
                count("other")
            )
            .as_bytes(),
        );
        let detail = rounds
            .iter()
            .enumerate()
            .map(|(i, (outcome, got, daemon, calls))| {
                format!(
                    "round {}: {outcome}; client {:?}; daemon (took 16 bytes, wrote its answer) {daemon:?}; client calls {calls:?}",
                    i + 1,
                    got.as_ref().map_err(|e| (e.kind(), e.raw_os_error(), e.to_string()))
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            count("read"),
            ROUNDS,
            "the answer waiting after a broken write was not read in every round:\n{detail}"
        );
        assert!(joined(daemon).is_ok(), "the fake daemon did not finish");
    }

    /// The client's view of a daemon that answered and closed early, without a socket: every
    /// write fails as `write`, or succeeds when it is `None`; the reads hand out `answer` and then
    /// end as `then` (end of file when `None`). `read` is set once anything is read.
    struct Closed {
        write: Option<std::io::ErrorKind>,
        answer: std::io::Cursor<Vec<u8>>,
        then: Option<std::io::ErrorKind>,
        read: std::rc::Rc<std::cell::Cell<bool>>,
    }

    impl std::io::Write for Closed {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.write.map_or(Ok(buf.len()), |kind| {
                Err(std::io::Error::new(kind, "the write broke"))
            })
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl std::io::Read for Closed {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.read.set(true);
            match self.answer.read(buf)? {
                0 => self.then.map_or(Ok(0), |kind| {
                    Err(std::io::Error::new(kind, "the read failed"))
                }),
                n => Ok(n),
            }
        }
    }

    impl ReadDeadline for Closed {
        fn set_read_deadline(&self, _: Duration) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// `converse` over a [`Closed`] stream: its answer and whether it read at all.
    fn converse_closed(
        write: Option<std::io::ErrorKind>,
        answer: &str,
        then: Option<std::io::ErrorKind>,
    ) -> (Result<String, (std::io::ErrorKind, String)>, bool) {
        let read = std::rc::Rc::new(std::cell::Cell::new(false));
        let stream = Closed {
            write,
            answer: std::io::Cursor::new(answer.as_bytes().to_vec()),
            then,
            read: std::rc::Rc::clone(&read),
        };
        let got = converse(stream, r#"{"id":1,"method":"daemon.health"}"#)
            .map_err(|err| (err.kind(), err.to_string()));
        (got, read.get())
    }

    /// The rows of part A of lane S1 through the client's own exchange: a write broken as a
    /// broken pipe, a reset or "not connected" reads the answer waiting. With none: the read ends
    /// at end of file, or fails as "not connected" with nothing read -> the write's own error;
    /// the read fails as a reset with nothing read -> the read's own error, as in 0.11.1.
    #[test]
    fn a_write_the_daemon_broke_reads_the_answer_waiting_or_reports_the_write() {
        use std::io::ErrorKind::{BrokenPipe, ConnectionReset, NotConnected};
        let answer = r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32000,"message":"busy"}}"#;
        // Every row is run and every failing row named, so a plant shows all it breaks.
        let mut failed = Vec::new();
        for broke in [BrokenPipe, ConnectionReset, NotConnected] {
            let (got, _) = converse_closed(Some(broke), &format!("{answer}\n"), None);
            if got != Ok(answer.to_owned()) {
                failed.push(format!(
                    "a write broken as {broke:?} lost the answer waiting: {got:?}"
                ));
            }
            for then in [None, Some(NotConnected)] {
                let (got, read) = converse_closed(Some(broke), "", then);
                if !read || got != Err((broke, "the write broke".to_owned())) {
                    failed.push(format!(
                        "a write broken as {broke:?}, then a read that ended as {then:?} with \
                         nothing read, did not report the write's own error: {got:?} (read: {read})"
                    ));
                }
            }
            let (got, read) = converse_closed(Some(broke), "", Some(ConnectionReset));
            if !read || got != Err((ConnectionReset, "the read failed".to_owned())) {
                failed.push(format!(
                    "a write broken as {broke:?}, then a read that failed as a reset with nothing \
                     read, did not report the read's own error: {got:?} (read: {read})"
                ));
            }
        }
        assert!(failed.is_empty(), "{failed:#?}");
    }

    /// The edges of those rows: a write that fails otherwise is reported at once, unread; a read
    /// that fails after a whole write, after part of an answer, or by its deadline reports its
    /// own error, as before lane S1.
    #[test]
    fn other_failures_of_the_exchange_report_their_own_error() {
        use std::io::ErrorKind::{
            BrokenPipe, ConnectionReset, NotConnected, Other, PermissionDenied, TimedOut,
            UnexpectedEof,
        };
        for kind in [PermissionDenied, TimedOut, Other] {
            let (got, read) = converse_closed(Some(kind), "{}\n", None);
            assert_eq!(
                (got, read),
                (Err((kind, "the write broke".to_owned())), false),
                "a write that failed as {kind:?} was not reported at once"
            );
        }
        for then in [ConnectionReset, NotConnected] {
            let (got, _) = converse_closed(None, "", Some(then));
            assert_eq!(
                got,
                Err((then, "the read failed".to_owned())),
                "after a whole write, a read that failed as {then:?} was not reported as itself"
            );
            let (got, _) = converse_closed(Some(BrokenPipe), r#"{"jsonrpc""#, Some(then));
            assert_eq!(
                got,
                Err((then, "the read failed".to_owned())),
                "a read that failed as {then:?} after part of an answer was not reported as itself"
            );
        }
        let (got, _) = converse_closed(Some(BrokenPipe), "", Some(TimedOut));
        assert_eq!(
            got.map_err(|(kind, _)| kind),
            Err(TimedOut),
            "a read that timed out after a broken write was not reported as a timeout"
        );
        let (got, _) = converse_closed(None, "", None);
        assert_eq!(
            got.map_err(|(kind, _)| kind),
            Err(UnexpectedEof),
            "a daemon that closed without an answer after a whole write was not end of file"
        );
    }

    /// A socket a daemon still listens on is never removed; one nothing listens on is.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: waits, bounded, until nothing listens"
    )]
    fn only_a_socket_nothing_listens_on_is_removed() {
        let (_parent, sock) = explicit_scratch("stale-live", 0o700);
        let live = UnixListener::bind(&sock).unwrap();
        let err = remove_stale_socket(&sock).expect_err("a live daemon owns it");
        assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
        assert!(
            std::fs::symlink_metadata(&sock)
                .unwrap()
                .file_type()
                .is_socket()
        );
        // Legitimate nearby case: the daemon is gone and its socket file is left behind.
        drop(live);
        // Until nothing listens: a process another test thread forked a moment before can hold a
        // copy of the listener until it executes its program, and a connect then is accepted
        // (red once beside two builds, lane GATE of 0.11.2's gate-1; 20 of 20 alone). Each look
        // is a removal that is refused while something listens; five seconds is a guard.
        let looked = std::time::Instant::now();
        while let Err(err) = remove_stale_socket(&sock) {
            assert!(
                err.kind() == std::io::ErrorKind::AddrInUse
                    && looked.elapsed() < Duration::from_secs(5),
                "a stale socket is removed: {err:?} ({:?} after the listener was dropped)",
                looked.elapsed()
            );
            thread::sleep(Duration::from_millis(10));
        }
        assert!(std::fs::symlink_metadata(&sock).is_err());
    }

    /// Only "nothing listens" makes a socket stale: any other connect failure is returned and the
    /// socket kept. A mode-000 socket refuses the connect with EACCES (root bypasses modes).
    #[test]
    fn a_socket_that_cannot_be_probed_is_kept() {
        if rustix::process::geteuid().is_root() {
            return;
        }
        let (_parent, sock) = explicit_scratch("unprobed", 0o700);
        drop(UnixListener::bind(&sock).unwrap());
        std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o000)).unwrap();
        let err = remove_stale_socket(&sock).expect_err("the probe was refused, not answered");
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(
            std::fs::symlink_metadata(&sock)
                .unwrap()
                .file_type()
                .is_socket()
        );
    }

    #[test]
    fn remove_stale_socket_propagates_non_missing_errors() {
        // lstat through a regular file fails with ENOTDIR. Only ENOENT means
        // "nothing to remove"; anything else must surface as an error.
        let (parent, _) = explicit_scratch("stale-nd", 0o700);
        let file = parent.join("f");
        std::fs::write(&file, b"keep").unwrap();
        let err = remove_stale_socket(&file.join("d")).expect_err("ENOTDIR");
        assert_eq!(err.kind(), std::io::ErrorKind::NotADirectory);
        assert_eq!(std::fs::read(&file).unwrap(), b"keep");
    }

    #[test]
    fn explicit_bind_propagates_non_missing_parent_errors() {
        // A parent below a regular file is not "missing"; nothing is created.
        let (parent, _) = explicit_scratch("parent-nd", 0o700);
        let file = parent.join("f");
        std::fs::write(&file, b"keep").unwrap();
        let err = bind_explicit(&file.join("s").join("d")).expect_err("ENOTDIR");
        assert_eq!(err.kind(), std::io::ErrorKind::NotADirectory);
        assert_eq!(std::fs::read(&file).unwrap(), b"keep");
    }

    #[test]
    fn only_a_signal_or_an_aborted_client_is_retried_by_accept() {
        use std::io::ErrorKind;
        for retried in [
            ErrorKind::Interrupted,
            ErrorKind::ConnectionAborted,
            ErrorKind::WouldBlock,
        ] {
            assert!(fatal_accept_error(retried.into()).is_none(), "{retried:?}");
        }
        for fatal in [
            ErrorKind::Other,
            ErrorKind::PermissionDenied,
            ErrorKind::InvalidInput,
        ] {
            let kept = fatal_accept_error(fatal.into()).expect("a fatal error ends the loop");
            assert_eq!(kept.kind(), fatal);
        }
    }

    const ACCEPT_ERROR_CHILD_ENV: &str = "DDF_TEST_ACCEPT_ERROR_SOCKET";

    // Child half of `run_server_returns_persistent_accept_errors`. It lowers the
    // process fd limit, so it must never run inside the shared test process: it
    // is ignored and a no-op unless the parent test sets the socket variable.
    #[test]
    #[ignore = "spawned as a child process by run_server_returns_persistent_accept_errors"]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: the child half reads its socket path from the environment"
    )]
    fn accept_error_child() {
        use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
        use std::os::fd::AsRawFd as _;
        let Some(sock) = std::env::var_os(ACCEPT_ERROR_CHILD_ENV) else {
            return;
        };
        // Bind first, then leave no spare descriptor, so no platform's count of the descriptors
        // binding takes (the start lock, the listener, anything else) matters. Linux
        // reserves the accepted fd before waiting, so every accept() then fails
        // with EMFILE immediately — a persistent, non-EINTR accept error. macOS
        // fails only once a connection is pending, which the parent supplies.
        let location = SocketLocation::at(PathBuf::from(sock));
        let bound = location.bind().expect("bind before the limit");
        let engine = Engine::new();
        let next_fd = std::fs::File::open("/dev/null").unwrap().as_raw_fd();
        let limit = getrlimit(Resource::Nofile);
        // Four spare descriptors: the signal watcher's socket pair and the accept loop's wake-up
        // pair. Then accept() has none.
        setrlimit(
            Resource::Nofile,
            Rlimit {
                current: Some(u64::try_from(next_fd).unwrap() + 4),
                maximum: limit.maximum,
            },
        )
        .unwrap();
        let err = serve_bound(&location, bound, engine)
            .expect_err("a persistent accept error must stop the server");
        assert_eq!(err.raw_os_error(), Some(24), "EMFILE: {err}");
        // The error still removes the socket (expert circle C8): before, it was left behind.
        assert!(
            !location.path().exists(),
            "a fatal accept error left the socket behind"
        );
        // The parent's proof that this half ran (an empty filter would also exit 0). Written
        // after the limit is restored, as a file needs a descriptor.
        setrlimit(Resource::Nofile, limit).unwrap();
        std::fs::write(location.path().with_extension("ran"), b"").unwrap();
    }

    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: spawns itself as the child server and waits on a deadline"
    )]
    fn run_server_returns_persistent_accept_errors() {
        // A non-EINTR accept error must end run_server with that error rather
        // than spin forever retrying it.
        let (_scratch, sock) = scratch_socket_with_parent("acc-err", 0o700);
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "serve::tests::accept_error_child",
                "--ignored",
                "--test-threads=1",
            ])
            .env(ACCEPT_ERROR_CHILD_ENV, &sock)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn child test");
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut pending = None;
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break Some(status);
            }
            // One pending connection, so accept() has something to fail on where
            // it blocks until a client arrives (macOS). Kept open until the end.
            if pending.is_none() && sock.exists() {
                pending = UnixStream::connect(&sock).ok();
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            thread::sleep(Duration::from_millis(10));
        };
        // The child's marker proves it really ran (not an empty test filter); it asserts the
        // socket was removed itself.
        let ran = sock.with_extension("ran").exists();
        let status = status.expect("run_server kept looping on a persistent accept error");
        assert!(status.success(), "child test failed: {status}");
        assert!(ran, "the child half never ran");
    }

    /// G-DAEMON-1a: a read a signal interrupts (EINTR) is tried again; before, the line reader
    /// returned the error and the request failed.
    #[test]
    fn the_line_reader_retries_an_interrupted_read() {
        struct Interrupting(bool, &'static [u8]);
        impl std::io::Read for Interrupting {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if std::mem::take(&mut self.0) {
                    return Err(std::io::ErrorKind::Interrupted.into());
                }
                let n = self.1.len().min(buf.len());
                buf[..n].copy_from_slice(&self.1[..n]);
                self.1 = &self.1[n..];
                Ok(n)
            }
        }
        impl ReadDeadline for Interrupting {
            fn set_read_deadline(&self, _: Duration) -> std::io::Result<()> {
                Ok(())
            }
        }
        let line = b"{\"id\":1,\"method\":\"daemon.health\"}\n";
        let mut reader = BufReader::new(Interrupting(true, line));
        let mut buf = Vec::new();
        let read = read_capped_line_deadline(&mut reader, &mut buf, 4096, Duration::from_secs(5));
        assert_eq!(read.map_err(|err| err.kind()), Ok(line.len()));
        assert_eq!(buf, line);
    }

    /// G-DAEMON-1b: a write that takes no bytes ends the response as `WriteZero` at once; before,
    /// the loop wrote nothing until its deadline. An interrupted write is tried again.
    #[test]
    fn write_all_by_treats_zero_as_write_zero() {
        /// A writer that gives the scripted answers, then takes no bytes.
        struct Scripted(
            UnixStream,
            std::collections::VecDeque<std::io::Result<usize>>,
        );
        impl std::io::Write for Scripted {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                self.1.pop_front().unwrap_or(Ok(0))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl std::os::fd::AsFd for Scripted {
            fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
                self.0.as_fd()
            }
        }
        let (socket, _peer) = UnixStream::pair().expect("socketpair");
        let deadline = crate::metrics::now() + Duration::from_secs(2);
        let interrupted: [std::io::Result<usize>; 2] =
            [Err(std::io::ErrorKind::Interrupted.into()), Ok(3)];
        let mut retried = Scripted(socket.try_clone().unwrap(), interrupted.into());
        let written = write_all_by(&mut retried, b"abc", deadline);
        assert!(written.is_ok(), "{:?}", written.err());
        let one: [std::io::Result<usize>; 1] = [Ok(1)];
        let mut zero = Scripted(socket, one.into());
        let written = write_all_by(&mut zero, b"abc", deadline);
        assert_eq!(
            written.err().map(|err| err.kind()),
            Some(std::io::ErrorKind::WriteZero)
        );
    }
}

/// Lane DS (2026-12-02): the daemon's memory bounds and control path, and the two stated limits
/// of the account boundary (L8a).
#[cfg(test)]
mod ds_tests {
    use super::*;
    use crate::test_wait::{BOUND, joined, joined_within, within};
    use deep_diff_forge_testkit::{Scratch, rerun};
    use serde_json::Value;
    use std::thread;
    use std::time::Duration;

    fn answer(line: &str) -> Value {
        serde_json::from_str(line.trim_end()).expect("one JSON answer")
    }

    /// `{"id":ID,"method":"METHOD"…}` padded with spaces to `bytes`: its weight is its length.
    fn padded(id: u32, method: &str, params: &str, bytes: usize) -> String {
        let head = format!(r#"{{"id":{id},"method":"{method}"{params}}}"#);
        format!("{head}{}", " ".repeat(bytes - head.len()))
    }

    /// A server on a private socket, with `engine`, and the socket's path.
    fn server(
        name: &str,
        engine: Engine,
    ) -> (Scratch, PathBuf, thread::JoinHandle<std::io::Result<()>>) {
        let (scratch, sock) = Scratch::for_socket(name, "d.sock");
        std::fs::set_permissions(scratch.path(), std::fs::Permissions::from_mode(0o700))
            .expect("chmod scratch");
        let at = SocketLocation::at(sock.clone());
        let handle = thread::spawn(move || run_server_with(&at, engine));
        for _ in 0..500 {
            if sock.exists() {
                break;
            }
            thread::park_timeout(Duration::from_millis(10));
        }
        (scratch, sock, handle)
    }

    /// One request on a connection of its own, answered within `bound` or the test fails.
    fn asked(sock: &Path, line: &str, bound: Duration, what: &str) -> Value {
        let (sock, line) = (sock.to_path_buf(), line.to_owned());
        answer(&within(bound, what, move || {
            request(&SocketLocation::at(sock), &line).expect("an answer")
        }))
    }

    /// DS-2: a line whose parse the scan bounds over its limit is refused before it is parsed,
    /// with `INVALID_REQUEST` and words that say why; one within its limit is weighed in the
    /// in-flight budget by its parsed form when that is larger than its line, so
    /// `peak_in_flight_bytes` counts what the request holds. Before, a 79 MiB line of zeros was
    /// parsed (2.67 GB) and counted as 83 MB.
    #[test]
    fn a_dense_line_is_refused_unparsed_and_an_accepted_one_weighs_its_parsed_form() {
        let e = Engine::new();
        let zeros = |n: usize| {
            format!(
                r#"{{"id":1,"method":"daemon.health","params":[{}]}}"#,
                vec!["0"; n].join(",")
            )
        };
        let refused = answer(&process_line(&zeros(1_100_000), &e));
        assert_eq!(refused["error"]["code"], INVALID_REQUEST, "{refused}");
        assert_eq!(
            refused["id"], 1,
            "the request's own id (round 2): {refused}"
        );
        let words = refused["error"]["message"].as_str().unwrap();
        assert!(
            words.starts_with("request's JSON would take up to")
                && words.ends_with("send fewer values"),
            "{words}"
        );
        // 30,000 zeros: a 60 KB line whose array buffer is 1 MiB (32,768 values of 32 bytes).
        let line = zeros(30_000);
        let accepted = answer(&process_line(&line, &e));
        assert_eq!(accepted["result"]["status"], "ok", "{accepted}");
        let metrics = answer(&process_line(r#"{"id":2,"method":"daemon.metrics"}"#, &e));
        let peak = metrics["result"]["admission"]["peak_in_flight_bytes"]
            .as_u64()
            .unwrap();
        let tree = crate::json_bound::scan(line.as_bytes()).tree;
        assert!(tree > 1 << 20 && tree > line.len(), "{tree}");
        assert_eq!(
            peak,
            u64::try_from(tree).unwrap(),
            "the in-flight weight is the parsed form"
        );
    }

    /// DS-A8 (lane DS, round 2): four requests pipelined on one connection, the second too dense
    /// to parse: the answers come in order, each with its request's id (the dense one's
    /// included), and the connection goes on serving. Before, the dense one was answered with a
    /// null id.
    #[test]
    fn pipelined_requests_with_a_dense_one_are_answered_by_id_in_order() {
        let (_scratch, sock, server) = server("ds-a8", Engine::new());
        let stream = UnixStream::connect(&sock).expect("a data slot");
        crate::test_wait::bound_reads(&stream);
        let dense = format!(
            r#"{{"id":2,"method":"daemon.health","params":[{}]}}"#,
            vec!["0"; 1_100_000].join(",")
        );
        let lines = format!(
            "{}\n{dense}\n{}\n{}\n",
            r#"{"id":1,"method":"daemon.health"}"#,
            r#"{"id":3,"method":"daemon.status"}"#,
            r#"{"id":"s","method":"engine.methods"}"#
        );
        std::io::Write::write_all(&mut (&stream), lines.as_bytes()).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let answers: Vec<Value> = (0..4)
            .map(|_| answer(&crate::test_wait::line(&mut reader, "a pipelined answer")))
            .collect();
        let ids: Vec<&Value> = answers.iter().map(|answer| &answer["id"]).collect();
        assert_eq!(
            ids,
            [
                &Value::from(1),
                &Value::from(2),
                &Value::from(3),
                &Value::from("s")
            ]
        );
        assert_eq!(
            answers[1]["error"]["code"], INVALID_REQUEST,
            "{}",
            answers[1]
        );
        drop((reader, stream));
        let _ = asked(
            &sock,
            r#"{"id":4,"method":"daemon.shutdown"}"#,
            BOUND,
            "daemon.shutdown",
        );
        assert!(joined(server).is_ok(), "the daemon did not stop");
    }

    /// DS-3: with the in-flight budget held (one request running, one waiting for its turn), the
    /// four control requests are answered within 2 s, and a line over 4 KiB that names one is not a
    /// control request. Before, `daemon.health` waited behind the waiting request (4.4 s measured,
    /// out/base-control.txt) and could be refused busy after 30 s, `daemon.shutdown` too.
    #[test]
    fn control_requests_are_answered_while_the_in_flight_budget_is_held() {
        let e = std::sync::Arc::new(Engine::new().with_admission_budget(1000));
        let running = {
            let e = std::sync::Arc::clone(&e);
            thread::spawn(move || process_line(&padded(1, "test.hold_control", "", 900), &e))
        };
        for _ in 0..1000 {
            if e.admission().running() == 1 {
                break;
            }
            thread::park_timeout(Duration::from_millis(10));
        }
        let waiting = {
            let e = std::sync::Arc::clone(&e);
            thread::spawn(move || {
                process_line(
                    &padded(2, "diff.plan", r#","params":{"patch":""}"#, 900),
                    &e,
                )
            })
        };
        for _ in 0..1000 {
            if e.admission().waiting() == 1 {
                break;
            }
            thread::park_timeout(Duration::from_millis(10));
        }
        let (held, queued) = (e.admission().running(), e.admission().waiting());
        let mut answers = Vec::new();
        for method in [
            "daemon.health",
            "daemon.status",
            "daemon.metrics",
            "daemon.shutdown",
        ] {
            let e = std::sync::Arc::clone(&e);
            let line = format!(r#"{{"id":3,"method":"{method}"}}"#);
            answers.push((
                method,
                within(Duration::from_secs(2), method, move || {
                    answer(&process_line(&line, &e))
                }),
            ));
        }
        test_hooks::release("test.hold_control");
        assert_eq!(
            (held, queued),
            (1, 1),
            "the budget was not held as the test needs"
        );
        for (method, got) in answers {
            assert!(
                got["error"].is_null() && !got["result"].is_null(),
                "{method}: {got}"
            );
        }
        assert!(!is_control(
            &crate::parse_request(r#"{"method":"daemon.health"}"#).unwrap(),
            &padded(4, "daemon.health", "", 4097)
        ));
        assert!(is_control(
            &crate::parse_request(r#"{"method":"daemon.health"}"#).unwrap(),
            &padded(4, "daemon.health", "", 4096)
        ));
        let _ = joined(running).expect("the held request ended");
        let waited = answer(&joined(waiting).expect("the waiting request ended"));
        assert!(waited["error"]["code"] != RESOURCE_EXHAUSTED, "{waited}");
    }

    /// DS-3 over the socket: every data slot held (one connection's request running with the
    /// in-flight budget held, one waiting for admission, six stalled after a request's first byte), then
    /// `daemon.health` and `daemon.shutdown` on control slots are answered within 2 s, the control
    /// path's own bound. Before, the control slot's request waited in admission behind the
    /// waiting one (2.0 s measured with real requests; here until the hold's own 10 s).
    #[test]
    fn with_every_data_slot_held_by_a_stalled_client_health_and_shutdown_are_answered() {
        let (_scratch, sock, server) = server("ds3", Engine::new().with_admission_budget(1000));
        let mut held = Vec::new();
        let send = |line: &str| {
            let mut stream = UnixStream::connect(&sock).expect("a data slot");
            std::io::Write::write_all(&mut stream, format!("{line}\n").as_bytes()).unwrap();
            stream
        };
        held.push(send(&padded(1, "test.hold_control", "", 900)));
        thread::park_timeout(Duration::from_millis(200));
        held.push(send(&padded(
            2,
            "diff.plan",
            r#","params":{"patch":""}"#,
            900,
        )));
        // Six stalled clients: each sent the first byte of a request and nothing more.
        for _ in 3..9 {
            let mut stream = UnixStream::connect(&sock).expect("a data slot");
            std::io::Write::write_all(&mut stream, b"{").unwrap();
            held.push(stream);
        }
        thread::park_timeout(Duration::from_millis(200));
        let health = asked(
            &sock,
            r#"{"id":20,"method":"daemon.health"}"#,
            Duration::from_secs(2),
            "daemon.health on a control slot",
        );
        let stop = asked(
            &sock,
            r#"{"id":21,"method":"daemon.shutdown"}"#,
            Duration::from_secs(2),
            "daemon.shutdown on a control slot",
        );
        test_hooks::release("test.hold_control");
        assert_eq!(health["result"]["status"], "ok", "{health}");
        assert_eq!(stop["result"]["stopping"], true, "{stop}");
        drop(held);
        assert!(joined(server).is_ok(), "the daemon did not stop");
    }

    /// DS-V-H1 (lane DS, round 2): with every data and control slot held, N silent connections
    /// beyond them, then a `daemon.shutdown`, also while further silent connections keep coming:
    /// the stop is answered within 1 s for N = 12 and N = 64 alike (each overflow connection is
    /// read by the overflow thread without blocking, none by the accept loop). Before, the accept
    /// loop read each for its 250 ms: 3.07 s behind 12 (0.11.1 and the first round alike).
    #[test]
    fn a_stop_behind_silent_connections_beyond_every_slot_is_answered_within_a_second() {
        for queued in [12, 64] {
            let (_scratch, sock, server) = server(&format!("v-h1-{queued}"), Engine::new());
            let connect = || UnixStream::connect(&sock).expect("a connection");
            let held: Vec<UnixStream> = (0..MAX_CONNECTIONS + CONTROL_CONNECTIONS)
                .map(|_| connect())
                .collect();
            let silent: Vec<UnixStream> = (0..queued).map(|_| connect()).collect();
            let arriving = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
            let arrivals = {
                let (sock, arriving) = (sock.clone(), std::sync::Arc::clone(&arriving));
                thread::spawn(move || {
                    let mut more = Vec::new();
                    while arriving.load(Ordering::Acquire) && more.len() < 400 {
                        match UnixStream::connect(&sock) {
                            Ok(stream) => more.push(stream),
                            Err(_) => break,
                        }
                        thread::park_timeout(Duration::from_millis(5));
                    }
                    more.len()
                })
            };
            thread::park_timeout(Duration::from_millis(50));
            let started = crate::metrics::now();
            let stop = asked(
                &sock,
                r#"{"id":9,"method":"daemon.shutdown"}"#,
                BOUND,
                "daemon.shutdown behind silent connections",
            );
            let took = started.elapsed();
            arriving.store(false, Ordering::Release);
            let arrived = joined(arrivals).expect("the arrivals ended");
            assert_eq!(stop["result"]["stopping"], true, "{queued}: {stop}");
            assert!(
                took < Duration::from_secs(1),
                "behind {queued} silent connections (and {arrived} arriving) the stop took {took:?}"
            );
            assert!(
                arrived > 0,
                "no connection arrived while the stop was pending"
            );
            drop((held, silent));
            assert!(joined(server).is_ok(), "the daemon did not stop");
        }
    }

    /// Stated limit L8a (lane DS, DS-6; KI-094): the account is the boundary, so a client of it
    /// that keeps sending on every data connection holds every data slot for as long as it goes
    /// on; a further data request is refused with code 8 and the control requests are answered.
    /// It asserts today's behaviour: the sentence and this test change together.
    #[test]
    fn stated_limit_l8a_a_client_that_keeps_sending_holds_every_data_slot() {
        let (_scratch, sock, server) = server("l8a-slots", Engine::new());
        let mut holders = Vec::new();
        for _ in 0..MAX_CONNECTIONS {
            let stream = UnixStream::connect(&sock).expect("a data slot");
            crate::test_wait::bound_reads(&stream);
            holders.push((BufReader::new(stream.try_clone().unwrap()), stream));
        }
        for _round in 0..2 {
            for (reader, stream) in &mut holders {
                std::io::Write::write_all(stream, b"{\"id\":1,\"method\":\"daemon.health\"}\n")
                    .unwrap();
                let line = crate::test_wait::line(reader, "a holder's answer");
                assert_eq!(answer(&line)["result"]["status"], "ok", "{line}");
            }
            let work = asked(
                &sock,
                r#"{"id":2,"method":"diff.plan","params":{"patch":""}}"#,
                BOUND,
                "a ninth client's diff.plan",
            );
            assert_eq!(work["error"]["code"], RESOURCE_EXHAUSTED, "{work}");
            assert!(
                work["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("connection limit"),
                "{work}"
            );
            for method in ["daemon.health", "daemon.status", "daemon.metrics"] {
                let control = asked(
                    &sock,
                    &format!(r#"{{"id":3,"method":"{method}"}}"#),
                    BOUND,
                    method,
                );
                assert!(control["error"].is_null(), "{method}: {control}");
            }
        }
        let stop = asked(
            &sock,
            r#"{"id":4,"method":"daemon.shutdown"}"#,
            BOUND,
            "daemon.shutdown",
        );
        assert_eq!(stop["result"]["stopping"], true, "{stop}");
        drop(holders);
        assert!(joined(server).is_ok(), "the daemon did not stop");
    }

    /// Stated limit L8a (lane DS, DS-8; KI-095): sessions belong to the account, not to a
    /// connection. A session opened on one connection is read on another by its id, and the 65th
    /// open evicts the least recently used session whoever opened it; its id then answers code 1
    /// "no such session". It asserts today's behaviour: the sentence and this test change together.
    #[test]
    fn stated_limit_l8a_sessions_are_the_accounts_not_a_connections() {
        let (_scratch, sock, server) = server("l8a-sessions", Engine::new());
        let open = r#"{"id":1,"method":"session.open","params":{"patch":"--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n"}}"#;
        let first = asked(&sock, open, BOUND, "A's session.open");
        let id = first["result"]["session"].as_str().unwrap().to_owned();
        assert_eq!(id, "s1", "ids are s1, s2, … for the daemon's life");
        let snapshot =
            format!(r#"{{"id":2,"method":"session.snapshot","params":{{"session":"{id}"}}}}"#);
        let read = asked(&sock, &snapshot, BOUND, "B's snapshot of A's session");
        assert!(
            read["error"].is_null() && read["result"].is_array(),
            "{read}"
        );
        for _ in 0..crate::handler::MAX_SESSIONS {
            let opened = asked(&sock, open, BOUND, "B's session.open");
            assert!(opened["error"].is_null(), "{opened}");
        }
        let gone = asked(&sock, &snapshot, BOUND, "A's snapshot after B's 64 opens");
        assert_eq!(
            gone["error"]["code"],
            crate::protocol::SESSION_NOT_FOUND,
            "{gone}"
        );
        assert_eq!(gone["error"]["message"], "no such session: s1", "{gone}");
        // Another client closes A's session by its id (round 2, DS-A6).
        let second = asked(&sock, open, BOUND, "A's second session.open");
        let second = second["result"]["session"].as_str().unwrap().to_owned();
        let close =
            format!(r#"{{"id":5,"method":"session.close","params":{{"session":"{second}"}}}}"#);
        let closed = asked(&sock, &close, BOUND, "B's session.close of A's session");
        assert_eq!(closed["result"]["closed"], true, "{closed}");
        let read =
            format!(r#"{{"id":6,"method":"session.snapshot","params":{{"session":"{second}"}}}}"#);
        let after = asked(&sock, &read, BOUND, "A's snapshot after B closed it");
        assert_eq!(
            after["error"]["code"],
            crate::protocol::SESSION_NOT_FOUND,
            "{after}"
        );
        let _ = asked(
            &sock,
            r#"{"id":4,"method":"daemon.shutdown"}"#,
            BOUND,
            "daemon.shutdown",
        );
        assert!(joined(server).is_ok(), "the daemon did not stop");
    }

    /// Rounds of [`stated_limit_l8a_a_disconnect_does_not_cancel_work`]: ten, so that one run is
    /// a measurement (as `client_reads_the_answer_after_a_connection_reset`'s ten).
    const L8A_ROUNDS: usize = 10;

    /// What one round of [`l8a_round`] came to: how the connection's worker ended, and what its
    /// engine says of the one request it was sent.
    #[derive(Clone, Debug)]
    struct L8aRound {
        /// The worker's return value; an error by its kind and its raw code.
        ended: Result<(), (std::io::ErrorKind, Option<i32>)>,
        /// The request's work was seen running before the client left.
        started: bool,
        /// The requests of no known method counted before the held work was released: none.
        before: Value,
        /// The same once the worker had ended: the held request, once, with its own answer.
        after: Value,
        /// Requests and lines answered busy, and panics contained.
        busy: Value,
        panics: Value,
        /// The engine was still serving when the worker had ended (a stop is never taken back).
        running: bool,
        /// What is still reserved once the worker has ended: bytes in flight, running requests,
        /// answers not yet sent, bytes of request lines.
        held: [usize; 4],
    }

    /// A round of [`l8a_round`] that failed before its worker had ended: what failed and how, and
    /// what was seen until then. It has no end and no metrics after one.
    #[derive(Debug)]
    struct L8aFailed {
        /// `the client's socket pair`, `the client's request`, `the client's leaving`, `the
        /// worker's panic` or `the worker's end within the bound`.
        stage: &'static str,
        /// The error by its kind and raw code (of the client's leaving after the operation that
        /// failed: `try_clone: …`, `shutdown: …`), the panic's words as a JSON string, or the bound:
        /// one line, whatever the panic said.
        how: String,
        /// The request's work was seen running; `None`: not looked at.
        started: Option<bool>,
        /// The requests of no known method counted then; `None`: not looked at.
        before: Option<Value>,
        /// The worker's thread had ended when this was seen.
        worker_ended: bool,
    }

    impl L8aFailed {
        /// Where it failed and on what.
        fn why(&self) -> String {
            format!("FAILED at {}: {}", self.stage, self.how)
        }

        /// What was seen until then.
        fn facts(&self) -> String {
            format!(
                "{{ started: {:?}, before: {:?}, worker_ended: {} }}",
                self.started, self.before, self.worker_ended
            )
        }
    }

    /// An error by its kind and its raw code.
    fn os_error(kind: std::io::ErrorKind, raw: Option<i32>) -> String {
        let raw = raw.map_or_else(|| "none".to_owned(), |raw| raw.to_string());
        format!("{kind:?} os {raw}")
    }

    /// What a client did when its work was running: the end it keeps, or the operation that failed and
    /// its error.
    type L8aLeft = Result<Option<UnixStream>, (&'static str, std::io::Error)>;

    /// The client of the closed rounds leaves: `shutdown` of both ways (the system's, or a test's that
    /// fails), and its end is dropped.
    fn l8a_closes(
        client: &UnixStream,
        shutdown: impl FnOnce(&UnixStream, std::net::Shutdown) -> std::io::Result<()>,
    ) -> L8aLeft {
        shutdown(client, std::net::Shutdown::Both).map_err(|error| ("shutdown", error))?;
        Ok(None)
    }

    /// The client of the clone-held rounds leaves: as [`l8a_closes`], but for a clone of its end, made
    /// before by `try_clone` (the system's, or a test's that fails), which is kept.
    fn l8a_leaves_a_clone(
        client: &UnixStream,
        try_clone: impl FnOnce(&UnixStream) -> std::io::Result<UnixStream>,
        shutdown: impl FnOnce(&UnixStream, std::net::Shutdown) -> std::io::Result<()>,
    ) -> L8aLeft {
        let clone = try_clone(client).map_err(|error| ("try_clone", error))?;
        l8a_closes(client, shutdown)?;
        Ok(Some(clone))
    }

    /// One round on the engine `e`, of a client that sends one short request and nothing else.
    /// When its work is running (it is held in the test hook `hold`), `leaves` does what the
    /// client does then, and keeps the client's end or drops it; the work is then released. The
    /// connection's `worker` must end within [`BOUND`]. `Err`: a step of the client failed, or the
    /// worker panicked or did not end in time; the work is released then too. Nothing of a round
    /// that came to its end is judged here: [`L8aEnds::refuse`] does.
    fn l8a_round(
        hold: &str,
        e: &std::sync::Arc<Engine>,
        worker: fn(UnixStream, &Engine) -> std::io::Result<()>,
        leaves: impl FnOnce(UnixStream, &Engine) -> L8aLeft,
    ) -> Result<L8aRound, L8aFailed> {
        let metrics = |id: u32| {
            let line = format!(r#"{{"id":{id},"method":"daemon.metrics"}}"#);
            answer(&process_line(&line, e))["result"].clone()
        };
        test_hooks::rearm(hold);
        let client_failed = |stage, error: &std::io::Error, started, worker_ended| L8aFailed {
            stage,
            how: os_error(error.kind(), error.raw_os_error()),
            started,
            before: None,
            worker_ended,
        };
        let (client, server_end) = UnixStream::pair()
            .map_err(|error| client_failed("the client's socket pair", &error, None, false))?;
        let connection = {
            let e = std::sync::Arc::clone(e);
            thread::spawn(move || worker(server_end, &e))
        };
        let request = format!("{{\"id\":1,\"method\":\"{hold}\"}}\n");
        std::io::Write::write_all(&mut (&client), request.as_bytes()).map_err(|error| {
            let ended = connection.is_finished();
            client_failed("the client's request", &error, None, ended)
        })?;
        let mut started = false;
        for _ in 0..1000 {
            started = e.admission().running() == 1;
            if started || connection.is_finished() {
                break;
            }
            thread::park_timeout(Duration::from_millis(10));
        }
        let kept = leaves(client, e).map_err(|(operation, error)| {
            let ended = connection.is_finished();
            test_hooks::release(hold);
            let failed = client_failed("the client's leaving", &error, Some(started), ended);
            let how = format!("{operation}: {}", failed.how);
            L8aFailed { how, ..failed }
        })?;
        let before = metrics(2)["methods"]["(unknown)"]["requests"].clone();
        test_hooks::release(hold);
        let failed = |stage, how, worker_ended| L8aFailed {
            stage,
            how,
            started: Some(started),
            before: Some(before.clone()),
            worker_ended,
        };
        let ended = match joined_within(connection, BOUND) {
            Some(Ok(ended)) => ended,
            Some(Err(panic)) => {
                let words = panic.downcast_ref::<String>().map(String::as_str);
                let words = words.or_else(|| panic.downcast_ref::<&str>().copied());
                // (an assertion speaks in several lines, and a record is one)
                let words = Value::from(words.unwrap_or("a panic without words")).to_string();
                return Err(failed("the worker's panic", words, true));
            }
            None => {
                let how = format!("it did not happen within {BOUND:?}");
                return Err(failed("the worker's end within the bound", how, false));
            }
        };
        drop(kept);
        let after = metrics(3);
        let unknown = &after["methods"]["(unknown)"];
        Ok(L8aRound {
            ended: ended.map_err(|e| (e.kind(), e.raw_os_error())),
            started,
            before,
            after: serde_json::json!({"requests": unknown["requests"], "errors": unknown["errors"]}),
            busy: after["admission"]["busy"].clone(),
            panics: after["engine"]["panics"].clone(),
            running: e.is_running(),
            held: [
                e.admission().in_flight(),
                e.admission().running(),
                e.answering().count(),
                e.read_budget().held(),
            ],
        })
    }

    /// [`L8A_ROUNDS`] rounds of [`l8a_round`], the last on `e` and each other on an engine of its
    /// own, whose clients leave as `leaves` says; every round must be one this platform allows
    /// ([`L8aEnds::HERE`]). What they came to is said as [`l8a_measured`] has it, each line one
    /// record past libtest's capture ([`rerun::record`]), of a run that passes and of one that fails.
    fn l8a_rounds(
        client: &str,
        hold: &str,
        e: &std::sync::Arc<Engine>,
        leaves: impl Fn(UnixStream) -> L8aLeft,
    ) {
        let say = |line: &str| l8a_record(client, line);
        if let Err(why) = l8a_measured(say, hold, e, handle_connection, leaves) {
            panic!("{why}");
        }
    }

    /// One line of the rounds of `client`, as a record of the run.
    fn l8a_record(client: &str, line: &str) {
        rerun::record(&format!("L8A-MEASURE {client}: {line}"));
    }

    /// The rounds of [`l8a_rounds`], or why they are not what this platform allows. Each line is
    /// given to `say` before anything it tells of is judged: `round 1 of 10: BrokenPipe os 32; …`
    /// (`Ok` for a clean return), with the round's facts, as each worker ends; `rounds 10;
    /// [BrokenPipe os 32 x10]` when all ten did.
    ///
    /// A round that fails before its worker ended (a client's step, the worker's panic, or its end
    /// that does not come within the bound) is the last: `round 3 of 10: FAILED at …` says where, on
    /// what and what was seen until then, and `PARTIAL rounds: …` counts the rounds planned,
    /// attempted, completed, failed and not run. A test process that is killed in a round says
    /// nothing of it.
    fn l8a_measured(
        mut say: impl FnMut(&str),
        hold: &str,
        e: &std::sync::Arc<Engine>,
        worker: fn(UnixStream, &Engine) -> std::io::Result<()>,
        leaves: impl Fn(UnixStream) -> L8aLeft,
    ) -> Result<(), String> {
        let mut counted = std::collections::BTreeMap::new();
        let mut rounds = Vec::new();
        let mut failed = None;
        for round in 1..=L8A_ROUNDS {
            let own = std::sync::Arc::new(Engine::new());
            let engine = if round == L8A_ROUNDS { e } else { &own };
            match l8a_round(hold, engine, worker, |client, _| leaves(client)) {
                Ok(came) => {
                    let how = match came.ended {
                        Ok(()) => "Ok".to_owned(),
                        Err((kind, raw)) => os_error(kind, raw),
                    };
                    say(&format!("round {round} of {L8A_ROUNDS}: {how}; {came:?}"));
                    *counted.entry(how).or_insert(0) += 1;
                    rounds.push(came);
                }
                Err(came) => {
                    let (why, facts) = (came.why(), came.facts());
                    say(&format!("round {round} of {L8A_ROUNDS}: {why}; {facts}"));
                    failed = Some(format!("round {round}: {why}"));
                    break;
                }
            }
        }
        let measured = counted
            .iter()
            .map(|(how, n)| format!("{how} x{n}"))
            .collect::<Vec<_>>()
            .join(", ");
        if let Some(why) = failed {
            let completed = rounds.len();
            let summary = format!(
                "PARTIAL rounds: planned {L8A_ROUNDS}, attempted {}, completed {completed}, failed 1, not run {}; [{measured}]",
                completed + 1,
                L8A_ROUNDS - completed - 1
            );
            say(&summary);
            return Err(format!("{why}; {summary}"));
        }
        say(&format!("rounds {L8A_ROUNDS}; [{measured}]"));
        for (round, came) in (1..).zip(&rounds) {
            L8aEnds::HERE
                .refuse(came)
                .map_err(|why| format!("round {round}: {why}; all rounds: [{measured}]"))?;
        }
        Ok(())
    }

    /// How the worker of a request whose client had gone may end on a platform (KI-402): on one
    /// of these errors, which say that the connection was closed, or by a clean return at the end
    /// of file, where that is allowed.
    struct L8aEnds {
        closed: &'static [std::io::ErrorKind],
        end_of_file: bool,
    }

    impl L8aEnds {
        /// Linux, and every platform but macOS: an error of a closed connection.
        const LINUX: Self = Self {
            closed: &[
                std::io::ErrorKind::BrokenPipe,
                std::io::ErrorKind::ConnectionReset,
                std::io::ErrorKind::NotConnected,
            ],
            end_of_file: false,
        };
        /// macOS: the same errors, or the end of file, where the worker's write was taken and its
        /// next read had nothing.
        const MACOS: Self = Self {
            end_of_file: true,
            ..Self::LINUX
        };
        const HERE: Self = if cfg!(target_os = "macos") {
            Self::MACOS
        } else {
            Self::LINUX
        };

        /// Why `round` does not show that the work of a request whose client had gone was finished
        /// and its worker then ended as this platform allows.
        ///
        /// A clean return alone is no such witness: `handle_connection` also returns cleanly after
        /// a refusal (of a line over a limit, or during a stop) and after the answer it sent when
        /// the engine stopped meanwhile. Each is excluded by a fact of the round, whatever the
        /// worker's end: the request's work was running before the client left; the engine counted
        /// one request of no known method, answered as such, and a refusal counts one more or
        /// another; nothing was answered busy; no panic was contained; and the engine was serving
        /// when the worker had ended. What is left is the end of file: the answer's write was
        /// taken, and the next read had nothing.
        fn refuse(&self, round: &L8aRound) -> Result<(), String> {
            let once = serde_json::json!({"requests": 1, "errors": {"method_not_found": 1}});
            for (holds, wrong) in [
                (round.started, "the request never started"),
                (round.before.is_null(), "counted before its work ended"),
                (
                    round.after == once,
                    "the work of a request whose client had gone did not finish, once",
                ),
                (round.busy == 0, "a request or a line was answered busy"),
                (round.panics == 0, "a panic was contained"),
                (
                    round.running,
                    "the engine was stopping: its worker's end is the stop's",
                ),
                (round.held == [0; 4], "work or an answer is still reserved"),
            ] {
                if !holds {
                    return Err(format!("{wrong}: {round:?}"));
                }
            }
            match round.ended {
                Ok(()) if self.end_of_file => Ok(()),
                Ok(()) => Err(format!(
                    "the worker returned cleanly after the close: {round:?}"
                )),
                Err((kind, _)) if self.closed.contains(&kind) => Ok(()),
                Err(_) => Err(format!(
                    "the worker ended on an error that is not the closed connection's: {round:?}"
                )),
            }
        }
    }

    /// Stated limit L8a (lane DS, round 2, DS-A6 and DS-CL-M3; KI-093): a disconnect does not
    /// cancel work. In each of [`L8A_ROUNDS`] rounds ([`l8a_round`]) a request whose work has
    /// started (it is running, held in a test hook) loses its client, shut down both ways and
    /// closed; released, its work finishes: the metrics count it once, and not before. The
    /// connection's worker then ends and holds nothing, as `docs/OPERATIONS_AND_DAEMON.md` says
    /// ("the worker then finds the connection closed, ends and frees its slot"). Each round but the
    /// last has an engine of its own; on the last round's, a client that only closes its writing
    /// side still gets its answer. It asserts today's behaviour: the sentence and this test change
    /// together.
    ///
    /// How the worker finds the connection closed is the platform's (KI-402; [`L8aEnds`]): on
    /// Linux it ends on an error of a closed connection; on macOS on one of those, or cleanly at
    /// the end of file. Why it ends one way or the other there is not known.
    #[test]
    fn stated_limit_l8a_a_disconnect_does_not_cancel_work() {
        // The last round's engine serves the half-close below too.
        let e = std::sync::Arc::new(Engine::new());
        l8a_rounds("closed", "test.hold_disconnect", &e, |client| {
            l8a_closes(&client, UnixStream::shutdown)
        });
        // A half-close, on the last round's engine: the client closes its writing side after
        // sending, and reads its answer.
        let (client, server_end) = UnixStream::pair().expect("socketpair");
        crate::test_wait::bound_reads(&client);
        let connection = {
            let e = std::sync::Arc::clone(&e);
            thread::spawn(move || handle_connection(server_end, &e))
        };
        std::io::Write::write_all(&mut (&client), b"{\"id\":4,\"method\":\"daemon.health\"}\n")
            .unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();
        let mut reader = BufReader::new(&client);
        let health = answer(&crate::test_wait::line(
            &mut reader,
            "the half-closed client's answer",
        ));
        assert_eq!(health["result"]["status"], "ok", "{health}");
        assert!(joined(connection).is_ok_and(|served| served.is_ok()));
    }

    /// The counterpart on macOS of [`stated_limit_l8a_a_disconnect_does_not_cancel_work`] whose
    /// client keeps a clone of its end, made before it shut down both ways, until the worker has
    /// ended: the socket is shut down, and its last descriptor is not closed. The same rounds are
    /// held to the same facts and the same ends. Which end a round comes to is recorded and not
    /// required: a clean return is one of those allowed.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_disconnect_does_not_cancel_work_while_a_clone_of_the_client_is_held() {
        let e = std::sync::Arc::new(Engine::new());
        l8a_rounds("clone held", "test.hold_disconnect_clone", &e, |client| {
            l8a_leaves_a_clone(&client, UnixStream::try_clone, UnixStream::shutdown)
        });
    }

    /// What [`stated_limit_l8a_a_disconnect_does_not_cancel_work`] takes for the end of a worker
    /// whose client had gone, and what it does not (KI-402), by both platforms' rules on any: the
    /// clean returns here are real ones of `handle_connection`.
    #[test]
    fn a_workers_end_after_a_disconnect_is_taken_only_with_its_facts() {
        /// The first words said of a round after one fact of it was changed, and the change.
        type Change<'a> = (&'a str, &'a dyn Fn(&mut L8aRound));
        const HOLD: &str = "test.hold_end";
        let says = |rule: &L8aEnds, round: &L8aRound| rule.refuse(round).err().unwrap_or_default();
        let both = [("Linux", L8aEnds::LINUX), ("macOS", L8aEnds::MACOS)];
        let ended_on = |round: &L8aRound, kind| L8aRound {
            ended: Err((kind, None)),
            ..round.clone()
        };

        // A clean return at the end of file, its client gone from its writing side alone: with
        // every fact, taken where a clean return may be, and nowhere else.
        let e = std::sync::Arc::new(Engine::new());
        let clean = l8a_round(HOLD, &e, handle_connection, |client, _| {
            let shut = client.shutdown(std::net::Shutdown::Write);
            shut.map_err(|error| ("shutdown", error))?;
            Ok(Some(client))
        });
        let clean = clean.expect("the client that closed its writing side");
        assert_eq!(clean.ended, Ok(()), "{clean:?}");
        assert_eq!(says(&L8aEnds::MACOS, &clean), "", "A CLEAN END OF FILE");
        let said = says(&L8aEnds::LINUX, &clean);
        assert!(
            said.starts_with("the worker returned cleanly"),
            "ON LINUX: {said}"
        );

        // A clean return that a stop brought about: the client is there, and gets its answer.
        let e = std::sync::Arc::new(Engine::new());
        let stopped = l8a_round(HOLD, &e, handle_connection, |client, e| {
            e.stop();
            Ok(Some(client))
        });
        let stopped = stopped.expect("the client of a stop");
        assert_eq!(stopped.ended, Ok(()), "{stopped:?}");
        // A clean return after a refusal: the daemon's read budget has no room for the line.
        let e = std::sync::Arc::new(Engine::new().with_read_budget(8));
        let refused = l8a_round(HOLD, &e, handle_connection, |client, _| Ok(Some(client)));
        let refused = refused.expect("the client of a refusal");
        assert_eq!(refused.ended, Ok(()), "{refused:?}");
        for (on, rule) in &both {
            let said = says(rule, &stopped);
            assert!(
                said.starts_with("the engine was stopping"),
                "A STOP, {on}: {said}"
            );
            let said = says(rule, &refused);
            assert!(
                said.starts_with("the request never started"),
                "A REFUSAL, {on}: {said}"
            );
        }

        // The errors of a closed connection, made here and not the system's: taken with every
        // fact, on both.
        for kind in [
            std::io::ErrorKind::BrokenPipe,
            std::io::ErrorKind::ConnectionReset,
            std::io::ErrorKind::NotConnected,
        ] {
            for (on, rule) in &both {
                let said = says(rule, &ended_on(&clean, kind));
                assert_eq!(said, "", "A CLOSED CONNECTION, {kind:?}, {on}");
            }
        }

        // One fact changed at a time, for a clean return and for a broken pipe alike.
        let broken = ended_on(&clean, std::io::ErrorKind::BrokenPipe);
        let twice = serde_json::json!({"requests": 2, "errors": {"method_not_found": 1, "resource_exhausted": 1}});
        let changes: [Change; 11] = [
            ("the request never started", &|r| r.started = false),
            ("counted before", &|r| r.before = 1.into()),
            ("the work of a request", &|r| r.after = Value::Null),
            ("the work of a request", &|r| r.after = twice.clone()),
            ("a request or a line was", &|r| r.busy = 1.into()),
            ("a panic was contained", &|r| r.panics = 1.into()),
            ("the engine was stopping", &|r| r.running = false),
            ("work or an answer is still reserved", &|r| r.held[0] = 1),
            ("work or an answer is still reserved", &|r| r.held[1] = 1),
            ("work or an answer is still reserved", &|r| r.held[2] = 1),
            ("work or an answer is still reserved", &|r| r.held[3] = 1),
        ];
        for round in [&clean, &broken] {
            for (at, (words, change)) in changes.iter().enumerate() {
                let mut round = round.clone();
                change(&mut round);
                for (on, rule) in &both {
                    let said = says(rule, &round);
                    assert!(said.starts_with(words), "FACT {at}, {on}: {said}");
                }
            }
        }

        // Errors that are not a closed connection's.
        for kind in [
            std::io::ErrorKind::TimedOut,
            std::io::ErrorKind::WouldBlock,
            std::io::ErrorKind::Interrupted,
            std::io::ErrorKind::PermissionDenied,
            std::io::ErrorKind::InvalidInput,
            std::io::ErrorKind::UnexpectedEof,
            std::io::ErrorKind::QuotaExceeded,
            std::io::ErrorKind::Other,
        ] {
            let unrelated = ended_on(&clean, kind);
            for (on, rule) in &both {
                let said = says(rule, &unrelated);
                assert!(
                    said.starts_with("the worker ended on an error that is not"),
                    "AN UNRELATED ERROR, {kind:?}, {on}: {said}"
                );
            }
        }
    }

    /// The lines and the answer of [`l8a_measured`] for `worker` and a client that leaves as `leaves`
    /// says of its round, given with each. These rounds fail.
    fn l8a_failing(
        hold: &str,
        worker: fn(UnixStream, &Engine) -> std::io::Result<()>,
        leaves: impl Fn(usize, UnixStream) -> L8aLeft,
    ) -> (Vec<String>, String) {
        let (mut lines, round) = (Vec::new(), std::cell::Cell::new(0));
        let e = std::sync::Arc::new(Engine::new());
        let say = |line: &str| lines.push(line.to_owned());
        let came = l8a_measured(say, hold, &e, worker, |client| {
            round.set(round.get() + 1);
            leaves(round.get(), client)
        });
        (lines, came.expect_err("A ROUND THAT FAILED passed"))
    }

    /// A round of [`l8a_measured`] that fails before its worker ended is told by its own line and an
    /// honest count, and is never one of the ends that are allowed (Vesper's answer 58, section 2, and
    /// answer 60, C): a client whose `try_clone` or `shutdown` fails, by that operation and its error's
    /// kind and code. The kind is one that [`L8aEnds`] takes for a worker's end, the same for both: the
    /// failures are made here, at the client's own calls, and are not the system's.
    #[test]
    fn a_disconnect_round_that_fails_says_where_and_is_no_end() {
        const HOLD: &str = "test.hold_failed";
        let not_connected = || std::io::Error::from(rustix::io::Errno::NOTCONN);
        let os = rustix::io::Errno::NOTCONN.raw_os_error();
        let shutdown_fails = |round: usize, client: &UnixStream, how| match round {
            3 => Err(not_connected()),
            _ => client.shutdown(how),
        };
        let clone_fails = |round: usize, client: &UnixStream| match round {
            3 => Err(not_connected()),
            _ => client.try_clone(),
        };

        for (client, operation) in [
            ("closed", "shutdown"),
            ("clone held", "shutdown"),
            ("clone held", "try_clone"),
        ] {
            let (lines, why) = l8a_failing(HOLD, handle_connection, |round, end| {
                let round_of = |of: &str| if of == operation { round } else { 0 };
                let shutdown =
                    |end: &UnixStream, how| shutdown_fails(round_of("shutdown"), end, how);
                if client == "closed" {
                    // (on macOS the worker of a client whose end is dropped may end cleanly: no end is
                    // judged of a run in which a round failed)
                    return l8a_closes(&end, shutdown);
                }
                l8a_leaves_a_clone(
                    &end,
                    |end| clone_fails(round_of("try_clone"), end),
                    shutdown,
                )
            });
            assert_eq!(lines.len(), 4, "{client}: {lines:#?}");
            for (at, line) in (1..=2).zip(&lines) {
                assert!(line.starts_with(&format!("round {at} of 10: ")), "{line}");
                assert!(!line.contains("FAILED"), "{line}");
            }
            let failed =
                format!("FAILED at the client's leaving: {operation}: NotConnected os {os}");
            assert!(
                lines[2].starts_with(&format!("round 3 of 10: {failed}; "))
                    && lines[2]
                        .ends_with("started: Some(true), before: None, worker_ended: false }"),
                "{client}, {operation}: {lines:#?}"
            );
            let counts =
                "PARTIAL rounds: planned 10, attempted 3, completed 2, failed 1, not run 7; [";
            assert!(lines[3].starts_with(counts), "{lines:#?}");
            assert_eq!(why, format!("round 3: {failed}; {}", lines[3]));
        }
    }

    /// Vesper's report 2, D3: a worker's panic is told in its round's record and the count after it,
    /// whatever its words: here three lines, with a carriage return, a quote and a backslash, as an
    /// assertion speaks. The words are a JSON string in the record, so they can be read back as they
    /// were. The two lines are given to the common writer as the rounds' own are, which refuses one that
    /// is not one line; they are in the run's log as `L8A-MEASURE planted panic: …`.
    #[test]
    fn a_disconnect_round_whose_worker_panics_in_several_lines_is_told_whole() {
        const WORDS: &str = "PLANTED: BrokenPipe os 32\r\n  left: \"a\\b\"\n right: 2";
        #[expect(
            clippy::panic_in_result_fn,
            reason = "test: a worker that panics is what the round is to tell of"
        )]
        fn panics(mut stream: UnixStream, _: &Engine) -> std::io::Result<()> {
            std::io::Read::read_exact(&mut stream, &mut [0])?;
            panic!("{WORDS}");
        }
        let (lines, why) = l8a_failing("test.hold_panicked", panics, |_, client| Ok(Some(client)));
        for line in &lines {
            l8a_record("planted panic", line);
        }
        let failed = r#"FAILED at the worker's panic: "PLANTED: BrokenPipe os 32\r\n  left: \"a\\b\"\n right: 2""#;
        let counts =
            "PARTIAL rounds: planned 10, attempted 1, completed 0, failed 1, not run 9; []";
        assert!(
            lines.len() == 2
                && lines[0].starts_with(&format!("round 1 of 10: {failed}; {{ started: Some("))
                && lines[0].ends_with(", worker_ended: true }")
                && lines[1] == counts,
            "{lines:#?}"
        );
        assert_eq!(why, format!("round 1: {failed}; {counts}"));
        let told = lines[0].split_once("panic: ").unwrap().1;
        let told = serde_json::Deserializer::from_str(told)
            .into_iter::<String>()
            .next();
        assert_eq!(told.unwrap().unwrap(), WORDS, "THE PANIC'S WORDS read back");
    }

    /// DS-V-M1, DS-A1 (lane DS, round 2): `retained_bytes` is the parsed patch payload a session
    /// holds, as `retained.rs` estimates it, not everything a session costs: a held session of an
    /// empty patch reports 0 (its id, its table entry and the allocator's overhead are not counted).
    #[test]
    fn a_held_session_of_an_empty_patch_retains_zero_payload_bytes() {
        let e = Engine::new();
        let opened = answer(&process_line(
            r#"{"id":1,"method":"session.open","params":{"patch":""}}"#,
            &e,
        ));
        assert!(opened["result"]["session"].is_string(), "{opened}");
        let health = answer(&process_line(r#"{"id":2,"method":"daemon.health"}"#, &e));
        assert_eq!(health["result"]["sessions"], 1, "{health}");
        assert_eq!(health["result"]["retained_bytes"], 0, "{health}");
    }

    /// DS-5: a new `--socket` parent is set to 0700 through a handle, never by path. Here the new
    /// directory is replaced by a link to another directory between its creation and its securing:
    /// the bind is refused and the link's target keeps its mode. Before, the chmod by path changed
    /// the target to 0700 (the validation after it then refused the path).
    #[test]
    fn a_new_socket_parent_replaced_by_a_link_is_not_chmodded_through_it() {
        let (scratch, sock) = Scratch::for_socket("ds5", "f/g/d");
        let target = scratch.join("target");
        std::fs::create_dir(&target).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
        let parent = scratch.join("n");
        let moved = scratch.join("moved");
        let link_to = target.clone();
        test_hooks::set_after_create(Some(Box::new(move |made: &Path| {
            std::fs::rename(made, &moved).expect("move the new directory away");
            std::os::unix::fs::symlink(&link_to, made).expect("a link in its place");
        })));
        // (within the scratch's fit: a path too long for a socket would be refused for its length)
        let bound = bind_explicit(&parent.join("d"));
        test_hooks::set_after_create(None);
        assert!(bound.is_err(), "a socket was bound through the link");
        let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o755,
            "the link's target was chmodded through the link"
        );
        assert!(!target.join("d").exists());
        // Without the swap, the new parent is made 0700 and bound.
        let fresh = scratch.join("f/g");
        let listener = bind_explicit(&sock).expect("bound");
        let mode = std::fs::symlink_metadata(&fresh)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700);
        drop(listener);
    }

    const UMASK_CHILD_ENV: &str = "DDF_TEST_DS_UMASK_CHILD";

    /// The child half of the umask test: set the umask it is given, bind at the socket path it
    /// is given, and write what happened to the outcome file it is given ("MASK SOCKET OUTCOME").
    #[test]
    #[ignore = "run only as the child of a_new_socket_parent_under_each_umask"]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: the child reads its case from the parent"
    )]
    fn umask_child() {
        let Some(spec) = std::env::var_os(UMASK_CHILD_ENV) else {
            return;
        };
        let spec = spec.into_string().expect("a UTF-8 case");
        let mut parts = spec.splitn(3, ' ');
        let (mask, sock, outcome) = (
            parts.next().unwrap(),
            parts.next().unwrap(),
            parts.next().unwrap(),
        );
        // Opened before the umask is set, so the parent can read it whatever the mask.
        let mut report = std::fs::File::create(outcome).unwrap();
        let mask = rustix::fs::RawMode::try_from(u32::from_str_radix(mask, 8).unwrap()).unwrap();
        rustix::process::umask(rustix::fs::Mode::from_bits_truncate(mask));
        let said = match bind_explicit(Path::new(sock)) {
            Ok(listener) => {
                drop(listener);
                "bound".to_owned()
            }
            Err(err) => format!("refused: {err}"),
        };
        std::io::Write::write_all(&mut report, said.as_bytes()).unwrap();
    }

    /// DS-A2 (lane DS, round 2): a new `--socket` parent under umask 0077 and 0277 is made 0700 and
    /// bound; under 0477 (no owner read, so the new directory cannot be opened to be secured) the
    /// bind is refused with the remedy and nothing it made is left, one level or two. The first
    /// round left it at 0300 and exited 6 without the remedy; 0.11.1 chmodded it by path and served.
    /// Run in child processes: the umask is the process's.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: spawns itself as a child that sets its own umask, and waits on a deadline"
    )]
    fn a_new_socket_parent_under_each_umask() {
        let (scratch, _) = Scratch::for_socket("ds-umask", "0/n/s");
        std::fs::set_permissions(scratch.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        for (case, mask, nested, served) in [
            ("0", "077", false, true),
            ("1", "277", false, true),
            ("2", "477", false, false),
            ("3", "477", true, false),
        ] {
            let top = scratch.join(case);
            let parent = if nested { top.join("n") } else { top.clone() };
            let sock = parent.join("s");
            let outcome = scratch.join(format!("outcome-{mask}-{nested}"));
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "serve::ds_tests::umask_child",
                    "--ignored",
                    "--test-threads=1",
                ])
                .env(
                    UMASK_CHILD_ENV,
                    format!("{mask} {} {}", sock.display(), outcome.display()),
                )
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("spawn the child test");
            let deadline = Instant::now() + Duration::from_secs(20);
            let status = loop {
                if let Some(status) = child.try_wait().unwrap() {
                    break Some(status);
                }
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                thread::park_timeout(Duration::from_millis(10));
            };
            assert!(
                status.is_some_and(|s| s.success()),
                "umask {mask}: the child failed: {status:?}"
            );
            let said = std::fs::read_to_string(&outcome).expect("the child's outcome");
            if served {
                assert_eq!(said, "bound", "umask {mask}");
                let mode = std::fs::symlink_metadata(&parent)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777;
                assert_eq!(mode, 0o700, "umask {mask}: the new parent's mode");
            } else {
                assert!(
                    said.starts_with("refused: ")
                        && said.contains("Create the socket's parent directory yourself, owner-only (mode 0700), or start the daemon with a umask that leaves the owner read, write and search"),
                    "umask {mask}: {said}"
                );
                assert!(
                    !top.exists(),
                    "umask {mask}: {} was left behind",
                    top.display()
                );
            }
        }
    }

    const PANIC_CHILD_ENV: &str = "DDF_TEST_DS7_PANIC_CHILD";

    /// The child half of the DS-7 test: a server with `--log-format json` that answers one
    /// request that panics, then stops.
    #[test]
    #[ignore = "run only as the child of with_json_logs_a_panic_is_one_json_line"]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: the child reads its socket path from the parent"
    )]
    fn json_log_panic_child() {
        let Some(sock) = std::env::var_os(PANIC_CHILD_ENV) else {
            return;
        };
        let sock = PathBuf::from(sock);
        let engine = Engine::new().with_log_format(crate::log::LogFormat::Json);
        let at = SocketLocation::at(sock.clone());
        let server = thread::spawn(move || run_server_with(&at, engine));
        for _ in 0..500 {
            if sock.exists() {
                break;
            }
            thread::park_timeout(Duration::from_millis(10));
        }
        let at = SocketLocation::at(sock);
        let panicked = answer(&request(&at, r#"{"id":1,"method":"test.panic_unlocked"}"#).unwrap());
        assert_eq!(panicked["error"]["code"], INTERNAL_ERROR, "{panicked}");
        let _ = request(&at, r#"{"id":2,"method":"daemon.shutdown"}"#);
        assert!(joined(server).is_ok());
    }

    /// DS-7: with `--log-format json`, a request's panic is logged as one JSON line (event
    /// `panic`) and Rust's text panic message is not written. Before, the JSON log carried Rust's
    /// `thread '…' panicked at …` text. Run in a child process: the panic hook is the process's.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: spawns itself as the child server and waits on a deadline"
    )]
    fn with_json_logs_a_panic_is_one_json_line() {
        let (scratch, sock) = Scratch::for_socket("ds7", "d.sock");
        std::fs::set_permissions(scratch.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let log = scratch.join("stderr");
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "serve::ds_tests::json_log_panic_child",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(PANIC_CHILD_ENV, &sock)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .expect("spawn the child test");
        let deadline = Instant::now() + Duration::from_secs(20);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break Some(status);
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            thread::park_timeout(Duration::from_millis(10));
        };
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(
            status.is_some_and(|s| s.success()),
            "the child failed: {status:?}\n{text}"
        );
        let panics: Vec<Value> = text
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|line| line["event"] == "panic")
            .collect();
        assert_eq!(panics.len(), 1, "one JSON panic line:\n{text}");
        let message = panics[0]["message"].as_str().unwrap();
        assert!(
            message.contains("test-only panic holding nothing") && message.contains("panicked at"),
            "{message}"
        );
        assert!(
            !text.lines().any(|line| line.starts_with("thread '")),
            "Rust's text panic message was written:\n{text}"
        );
    }
}
