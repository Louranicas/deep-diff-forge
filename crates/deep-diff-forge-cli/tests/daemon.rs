//! CLI contract tests for the `daemon` subcommand, including a full
//! start -> health -> stop lifecycle over a real Unix socket.

#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives real processes, the environment and wall-clock time"
)]

use deep_diff_forge_testkit::Scratch;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_deep-diff-forge")
}

fn run(args: &[&str]) -> (i32, String, String) {
    run_with_runtime_dir(args, None)
}

/// Run with an explicit `$XDG_RUNTIME_DIR` (or none), never the caller's ambient value,
/// so results do not depend on the desktop session or sandbox the tests run in.
fn run_with_runtime_dir(
    args: &[&str],
    runtime_dir: Option<&std::path::Path>,
) -> (i32, String, String) {
    let mut command = Command::new(bin());
    command.args(args).env_remove("XDG_RUNTIME_DIR");
    if let Some(dir) = runtime_dir {
        command.env("XDG_RUNTIME_DIR", dir);
    }
    let out = command.output().expect("run");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// Run as [`run`] does, under `umask 077` (set by `sh`, which then execs the binary).
fn run_under_umask_077(args: &[&str]) -> (i32, String, String) {
    let out = Command::new("sh")
        .args(["-c", "umask 077 && exec \"$0\" \"$@\"", bin()])
        .args(args)
        .env_remove("XDG_RUNTIME_DIR")
        .output()
        .expect("run under umask 077");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// How many 10 ms steps a test waits for a daemon to start or to exit: 10 s. Generous, so a
/// loaded machine (a mutation run, a parallel build) is not read as a failure; a daemon that
/// never starts or never stops still fails the test. Before, 2 s.
const WAIT_STEPS: usize = 1000;

/// A spawned daemon, killed and reaped when the test ends, also when an assertion fails first. A
/// `Child` is not killed on drop: before, a failed assertion left its daemon serving, and one from
/// a mutation run was found still running 31 hours later (2026-10-30).
struct Daemon(std::process::Child);

impl Daemon {
    fn spawn(socket: &str) -> Self {
        Self(
            Command::new(bin())
                .args(["daemon", "start", "--foreground", "--socket", socket])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn daemon"),
        )
    }

    /// Wait up to 10 s for the daemon to exit on its own.
    fn exited(&mut self) -> bool {
        for _ in 0..WAIT_STEPS {
            if let Ok(Some(_)) = self.0.try_wait() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A socket path `<scratch>/<name>/d.sock` whose directory is not yet made, and the scratch
/// directory that holds it (removed when dropped). The label stays short: the path must fit
/// macOS's 104-byte socket limit.
fn temp_socket(name: &str) -> (Scratch, PathBuf) {
    let scratch = Scratch::new("clid");
    let sock = scratch.join(name).join("d.sock");
    (scratch, sock)
}

/// The longest socket path this system's `sun_path` holds with its NUL: 107 bytes on Linux, 103
/// on macOS (and the other systems whose `sun_path` has 104 bytes). The CLI reads it from the
/// system's type; this is the number a person reads in its refusal.
const SOCKET_PATH_MOST: usize = if cfg!(any(target_os = "linux", target_os = "android")) {
    107
} else {
    103
};

/// The default socket is `<XDG_RUNTIME_DIR>/deep-diff-forge/deep-diff-forge.sock`, printed. Its
/// length follows the temp directory's: under macOS's (49 characters, against Linux's 5) it was
/// 113 bytes and refused. The runtime directory is kept short; a path that still does not fit
/// this system's socket may be printed or refused as too long, never anything else.
#[test]
fn daemon_path_prints_socket() {
    let scratch = Scratch::new("clid");
    let runtime = scratch.join("r");
    let socket = runtime.join("deep-diff-forge/deep-diff-forge.sock");
    let length = socket.as_os_str().len();
    let (code, stdout, stderr) = run_with_runtime_dir(&["daemon", "path"], Some(&runtime));
    if code == 0 {
        assert_eq!(stdout.trim_end(), socket.to_str().unwrap(), "{stderr}");
        assert!(
            length <= SOCKET_PATH_MOST,
            "a path of {length} bytes was printed"
        );
    } else {
        assert!(
            length > SOCKET_PATH_MOST,
            "a path of {length} bytes was refused: {stderr}"
        );
        assert_eq!((code, stdout.as_str()), (2, ""), "{stderr}");
        assert!(
            stderr.contains(&format!("the socket path is {length} bytes")),
            "{stderr}"
        );
    }
}

#[test]
fn daemon_path_without_runtime_dir_refuses_tmp_fallback() {
    let (code, stdout, stderr) = run(&["daemon", "path"]);
    assert_eq!(code, 2);
    assert_eq!(stdout, "");
    assert!(stderr.contains("refusing an insecure world-writable /tmp socket"));
}

#[test]
fn daemon_unknown_subcommand_reports_usage_without_runtime_dir() {
    let (code, _, stderr) = run(&["daemon", "frobnicate"]);
    assert_eq!(code, 2);
    assert!(stderr.contains("usage"));
    assert!(!stderr.contains("XDG_RUNTIME_DIR"));
}

/// S3.8.c: the system holds a socket path and its NUL in `sun_path` (108 bytes on Linux, 104 on
/// macOS), so a longer path can be neither bound nor reached. `daemon path` and `daemon start`
/// refuse it with exit 2 and an empty stdout, and say the system's number (P3 of 0.11.1: it was
/// Linux's 107 everywhere); before, `daemon path` printed it with exit 0. `deploy doctor
/// --socket` agrees: its socket check fails with the same words, exit 6.
#[test]
fn daemon_path_refuses_a_path_past_sun_len() {
    let most = SOCKET_PATH_MOST;
    let path_of = |bytes: usize| format!("/{}", "s".repeat(bytes - 1));
    let (code, stdout, stderr) = run(&["daemon", "path", "--socket", &path_of(most)]);
    assert_eq!(
        (code, stdout.trim()),
        (0, path_of(most).as_str()),
        "{stderr}"
    );
    let (code, stdout, stderr) = run(&["deploy", "doctor", "--socket", &path_of(most)]);
    assert!(
        stdout.contains(&format!("  ok   socket     {}", path_of(most))),
        "{code}: {stdout}{stderr}"
    );
    let (code, stdout, stderr) = run(&["deploy", "doctor", "--socket", &path_of(most + 1)]);
    assert_eq!(code, 6, "{stdout}{stderr}");
    assert!(
        stdout.contains(&format!(
            "  fail socket     the socket path is {} bytes; a Unix socket path is at most {most}: daemon path and daemon start refuse it",
            most + 1
        )),
        "{stdout}"
    );
    for bytes in [most + 1, 160] {
        let (code, stdout, stderr) = run(&["daemon", "path", "--socket", &path_of(bytes)]);
        assert_eq!((code, stdout.as_str()), (2, ""), "{bytes} bytes: {stderr}");
        assert!(stderr.contains(&format!("is {bytes} bytes")), "{stderr}");
    }
    let scratch = Scratch::new("sunlen");
    let long = scratch.join("s".repeat(108)).join("d.sock");
    let (code, stdout, stderr) = run(&["daemon", "start", "--socket", long.to_str().unwrap()]);
    assert_eq!((code, stdout.as_str()), (2, ""), "{stderr}");
    assert!(
        stderr.contains(&format!("a Unix socket path is at most {most}")),
        "{stderr}"
    );
}

#[test]
fn daemon_path_respects_socket_flag() {
    let (code, stdout, _) = run(&["daemon", "path", "--socket", "/tmp/custom.sock"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("/tmp/custom.sock"));
}

#[test]
fn daemon_health_without_daemon_exits_6() {
    let (_scratch, sock) = temp_socket("nohealth");
    let (code, _, stderr) = run(&["daemon", "health", "--socket", sock.to_str().unwrap()]);
    assert_eq!(code, 6);
    assert!(stderr.contains("no daemon"));
}

/// The subcommand is the positional, wherever `--socket PATH` stands: before, `daemon --socket
/// PATH health` took PATH as the subcommand and failed with a usage error.
#[test]
fn daemon_subcommand_follows_or_precedes_the_socket_option() {
    let (_scratch, sock) = temp_socket("order");
    let path = sock.to_str().unwrap();
    let (code, stdout, stderr) = run(&["daemon", "--socket", path, "path"]);
    assert_eq!((code, stdout.trim()), (0, path), "{stderr}");
    let (code, _, stderr) = run(&["daemon", "--socket", path, "health"]);
    assert_eq!(code, 6, "no daemon, not a usage error: {stderr}");
}

/// `start` always serves in the foreground; the flag that says so is refused anywhere else.
#[test]
fn foreground_belongs_to_start_alone() {
    for sub in ["path", "health", "status", "stop"] {
        let (code, stdout, stderr) =
            run(&["daemon", sub, "--foreground", "--socket", "/tmp/x.sock"]);
        assert_eq!((code, stdout.as_str()), (2, ""), "{sub}: {stderr}");
        assert!(stderr.contains("--foreground applies only to"), "{stderr}");
    }
}

#[test]
fn daemon_unknown_subcommand_exits_2() {
    let (code, _, stderr) = run(&["daemon", "frobnicate"]);
    assert_eq!(code, 2);
    assert!(stderr.contains("usage"));
}

#[test]
fn daemon_full_lifecycle_start_health_stop() {
    let (_scratch, sock) = temp_socket("life");

    // Start the daemon as a child process (run_server blocks until shutdown).
    let mut child = Daemon::spawn(sock.to_str().unwrap());

    // Wait for the socket to appear.
    let mut ready = false;
    for _ in 0..WAIT_STEPS {
        if sock.exists() {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(ready, "daemon socket never appeared");

    let (hcode, hout, _) = run(&["daemon", "health", "--socket", sock.to_str().unwrap()]);
    assert_eq!(hcode, 0);
    assert!(hout.contains("\"status\":\"ok\""));

    let (scode, sout, _) = run(&["daemon", "stop", "--socket", sock.to_str().unwrap()]);
    assert_eq!(scode, 0);
    assert!(sout.contains("\"stopping\":true"));

    // The server exits shortly after shutdown.
    assert!(child.exited(), "the daemon kept running after daemon stop");
    drop(child);
}

/// A socket this user may not connect to is reported as unusable, not as absent. A mode-000
/// socket refuses the connect with EACCES (root bypasses modes); a daemon of another user is
/// refused the same way.
#[test]
fn a_daemon_this_user_may_not_use_is_not_reported_absent() {
    let (_scratch, sock) = temp_socket("unusable");
    std::fs::create_dir_all(sock.parent().unwrap()).unwrap();
    if std::os::unix::fs::MetadataExt::uid(&std::fs::metadata(sock.parent().unwrap()).unwrap()) == 0
    {
        return;
    }
    let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    std::fs::set_permissions(&sock, std::os::unix::fs::PermissionsExt::from_mode(0o000)).unwrap();
    let (code, _, stderr) = run(&["daemon", "health", "--socket", sock.to_str().unwrap()]);
    assert_eq!(code, 6);
    assert!(stderr.contains("cannot use the daemon at"), "{stderr}");
    drop(listener);
}

/// When a pair of silent connections is looked at: 4 s after it was made. A control slot holds a
/// silent connection for 5 s from its admission; one given no slot is closed unanswered by the
/// overflow within 250 ms.
const PAIR_LOOK: Duration = Duration::from_secs(4);
/// The holders' and the silent pairs' retries end this long after the first holder was answered:
/// the daemon closes an idle data connection after 30 s, and every holder must still hold its slot
/// when the last answer is judged.
const SETTLE: Duration = Duration::from_secs(20);

/// Whether the daemon has closed neither of the silent `connections` (made at `made`): each is
/// read without blocking once [`PAIR_LOOK`] has passed since they were made (after a wait when
/// that is still ahead, at once when it has passed). The end of a stream stays readable, so a
/// connection the daemon closed before then is seen as closed.
fn pair_open(connections: &[std::os::unix::net::UnixStream], made: std::time::Instant) -> bool {
    use std::io::Read as _;
    std::thread::sleep((made + PAIR_LOOK).saturating_duration_since(std::time::Instant::now()));
    connections.iter().all(|connection| {
        connection.set_nonblocking(true).unwrap();
        let mut byte = [0u8; 1];
        match (&*connection).read(&mut byte) {
            Ok(0) => false,
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => false,
            Ok(_) => panic!("the daemon wrote to a connection that sent nothing"),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => true,
            Err(error) => panic!("reading a silent connection: {error}"),
        }
    })
}

/// Whether a slot holder's answer to `daemon.nonesuch` (id 1) shows a data slot: its error
/// -32601 (method not found) with that id does; a control slot's refusal (code 8 with a null id,
/// as `serve.rs`'s `refusal` writes it) or a connection closed unanswered past
/// every slot (an empty line) does not. Anything else fails the test, by the holder's number.
fn holder_on_a_data_slot(line: &str, holder: usize) -> bool {
    if line.is_empty() {
        return false;
    }
    let answer: serde_json::Value = serde_json::from_str(line.trim()).unwrap_or_default();
    match (answer["error"]["code"].as_i64(), &answer["id"]) {
        (Some(-32_601), id) if *id == 1 => return true,
        (Some(8), id) if id.is_null() || *id == 1 => return false,
        _ => {}
    }
    panic!(
        "holder {holder}: daemon.nonesuch was answered with neither its error nor busy: {line:?}"
    );
}

/// The two helpers of [`a_daemon_at_its_connection_limit_is_not_reported_absent`] (lane GATE of
/// 0.11.2, ruling 1, rows 1 and 3): a pair is judged by what the daemon did to it whenever the
/// answer came, before or after [`PAIR_LOOK`]; a holder's answer by its id and error code.
#[test]
fn a_silent_pair_and_a_holders_answer_are_read_by_what_they_are() {
    let now = std::time::Instant::now;
    let pair = || {
        let (one, one_peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let (two, two_peer) = std::os::unix::net::UnixStream::pair().unwrap();
        ([one, two], [one_peer, two_peer])
    };
    // an early answer: looked at 4 s after the pair was made, both still open
    let (silent, _peers) = pair();
    let made = now().checked_sub(Duration::from_millis(3_900)).unwrap();
    assert!(pair_open(&silent, made));
    assert!(made.elapsed() >= PAIR_LOOK);
    // a late answer: past the 4 s, looked at at once, both still open: still open
    let (silent, _peers) = pair();
    let made = now().checked_sub(Duration::from_millis(4_100)).unwrap();
    let before = now();
    assert!(pair_open(&silent, made));
    assert!(before.elapsed() < Duration::from_secs(1));
    // a silent connection the daemon closed: the attempt does not hold both control slots
    let (silent, [first, _second]) = pair();
    drop(first);
    assert!(!pair_open(&silent, now().checked_sub(PAIR_LOOK).unwrap()));
    // a holder's answer
    let nonesuch = r#"{"id":1,"jsonrpc":"2.0","error":{"code":-32601,"message":"method not found: daemon.nonesuch"}}"#;
    let busy = r#"{"error":{"code":8,"message":"the daemon is at its connection limit"},"id":null,"jsonrpc":"2.0"}"#;
    assert!(holder_on_a_data_slot(&format!("{nonesuch}\n"), 1));
    assert!(!holder_on_a_data_slot(busy, 1));
    assert!(!holder_on_a_data_slot(
        &busy.replace(r#""id":null,"#, ""),
        1
    ));
    assert!(!holder_on_a_data_slot("", 1));
    for wrong in [
        r#"{"id":1,"jsonrpc":"2.0","result":"method not found"}"#.to_owned(),
        nonesuch.replace(r#""id":1"#, r#""id":2"#),
        "not json".to_owned(),
    ] {
        let said = std::panic::catch_unwind(|| holder_on_a_data_slot(&wrong, 3))
            .expect_err(&wrong)
            .downcast::<String>()
            .unwrap();
        assert!(
            said.starts_with("holder 3: daemon.nonesuch was answered with neither"),
            "{said}"
        );
    }
}

/// Eight connections to the daemon at `sock`, each answered on a data slot, so every data slot is
/// held; and when the first of them was answered.
fn hold_every_data_slot(
    sock: &std::path::Path,
) -> (Vec<std::os::unix::net::UnixStream>, std::time::Instant) {
    use std::io::{BufRead as _, Write as _};
    // Eight connections, each answered on a data slot, so every data slot is held. A control
    // slot answers health too, and closes after its one answer: so each proves its data slot
    // with a method there is none of, which a data slot answers with its error (and stays open)
    // and a control slot refuses as busy (and closes); then health on the same connection shows
    // it still serves. A connection the daemon is still letting go of (the readiness checks'
    // own: its worker ends after it reads the end of the stream) can hold a data slot when a
    // holder comes; that holder is refused busy, or closed unanswered past every slot, and comes
    // again, until [`SETTLE`] after the first holder was answered. (Before, a holder answered on
    // a control slot was taken for one on a data slot, a data slot came free, and the health
    // below was answered: lane GATE of 0.11.2, KI-331.)
    let began = std::time::Instant::now();
    let mut first_answered: Option<std::time::Instant> = None;
    let mut holders = Vec::new();
    while holders.len() < 8 {
        let holder = holders.len() + 1;
        let mut held = std::os::unix::net::UnixStream::connect(sock).unwrap();
        held.set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut ask = |line: &str, what: &str| {
            let mut answer = String::new();
            match writeln!(held, "{line}").and_then(|()| {
                std::io::BufReader::new(held.try_clone().unwrap()).read_line(&mut answer)
            }) {
                Ok(_) => answer,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
                    ) =>
                {
                    String::new()
                }
                Err(error) => panic!("holder {holder}: {what} had no answer: {error}"),
            }
        };
        let line = ask(r#"{"id":1,"method":"daemon.nonesuch"}"#, "daemon.nonesuch");
        if !holder_on_a_data_slot(&line, holder) {
            assert!(
                first_answered.unwrap_or(began).elapsed() < SETTLE,
                "a data slot was not given back in 20 s: holder {holder} read {line:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        let again = ask(
            r#"{"id":2,"method":"daemon.health"}"#,
            "health on its data slot",
        );
        let served: serde_json::Value = serde_json::from_str(again.trim()).unwrap_or_default();
        assert!(
            served["id"] == 2 && served["result"]["status"] == "ok",
            "holder {holder}: its data slot did not serve health after: {again:?}"
        );
        first_answered.get_or_insert_with(std::time::Instant::now);
        holders.push(held);
    }
    (holders, first_answered.unwrap())
}

/// Bug hunt 2026-11-01: a daemon with every slot held closes a further connection unanswered,
/// and the CLI says so (exit 6) instead of saying there is no daemon. Before, `daemon health` and
/// `daemon stop` said "no daemon at" while it ran. Since DDF-HUNT-DAEMON-7 a daemon whose eight
/// data slots are held still answers `daemon health` and `daemon stop` on a control slot, so
/// every slot here means the data slots and both control slots.
#[test]
fn a_daemon_at_its_connection_limit_is_not_reported_absent() {
    let (_scratch, sock) = temp_socket("at-limit");
    let path = sock.to_str().unwrap();
    let mut daemon = Daemon::spawn(path);
    let mut ready = false;
    for _ in 0..WAIT_STEPS {
        if run(&["daemon", "health", "--socket", path]).0 == 0 {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(ready, "the daemon never answered");
    let (holders, first_answered) = hold_every_data_slot(&sock);
    // With only the data slots held, the control path answers health.
    let (code, stdout, stderr) = run(&["daemon", "health", "--socket", path]);
    assert_eq!(code, 0, "health at the data limit: {stderr}");
    assert!(stdout.contains("\"status\":\"ok\""), "{stdout}");
    // Two silent connections take both control slots; the next is closed unanswered. One that
    // comes while the health above still holds its control slot (its worker gives it back after
    // its answer) is given no slot and is closed at once; the next is then answered on the control
    // slot left free. An answer is judged by the silent pair whenever it came ([`pair_open`]):
    // both open, it is against the daemon; one closed by the daemon, the attempt is inconclusive
    // and made again (earlier inconclusive attempts are printed when the pair check fails or
    // exhausts its retries), until [`SETTLE`] after the first holder was answered.
    let mut inconclusive: Vec<String> = Vec::new();
    let (control, code, stdout, stderr, seen) = loop {
        assert!(
            first_answered.elapsed() < SETTLE && inconclusive.len() < 10,
            "inconclusive: no pair of silent connections held both control slots until health was judged, in {} attempts: {inconclusive:?}",
            inconclusive.len()
        );
        let made = std::time::Instant::now();
        let control: Vec<_> = (0..2)
            .map(|_| std::os::unix::net::UnixStream::connect(&sock).unwrap())
            .collect();
        // Since S3.8.a only `daemon stop` is answered beyond every slot (serve.rs
        // ten_idle_connections_do_not_delay_a_stop_past_one_second); health is closed
        // unanswered.
        let (code, stdout, stderr) = run(&["daemon", "health", "--socket", path]);
        let seen = made.elapsed();
        if code == 0 && !pair_open(&control, made) {
            inconclusive.push(format!(
                "attempt {}: health answered {:.2} s after the pair was made, and the daemon had closed a silent connection: {stdout}",
                inconclusive.len() + 1,
                seen.as_secs_f64()
            ));
            continue;
        }
        break (control, code, stdout, stderr, seen);
    };
    assert_eq!(
        (code, stdout.as_str()),
        (6, ""),
        "health, {:.2} s after the silent pair was made (pair checked on successful health replies; inconclusive attempts before: {inconclusive:?}): {stderr}",
        seen.as_secs_f64()
    );
    assert!(
        stderr.contains("no answer from the daemon at")
            && stderr.contains("(it may be at its connection limit; retry)"),
        "health: {stderr}"
    );
    assert!(!stderr.contains("no daemon at"), "health: {stderr}");
    assert!(daemon.0.try_wait().unwrap().is_none(), "the daemon stopped");
    drop(control);
    // The data slots are still held: `daemon stop` gets in on a control slot.
    let mut stopped = false;
    for _ in 0..WAIT_STEPS {
        if run(&["daemon", "stop", "--socket", path]).0 == 0 {
            stopped = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        stopped,
        "daemon stop did not get in with the data slots held"
    );
    assert!(daemon.exited(), "the daemon kept running after daemon stop");
    drop(holders);
    drop(daemon);
}

/// A second `daemon start` on a running daemon's socket exits 6 and leaves that daemon serving.
#[test]
fn a_second_start_is_refused_and_the_first_keeps_serving() {
    let (_scratch, sock) = temp_socket("second-start");
    let path = sock.to_str().unwrap();
    let mut first = Daemon::spawn(path);
    let mut ready = false;
    for _ in 0..WAIT_STEPS {
        if run(&["daemon", "health", "--socket", path]).0 == 0 {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(ready, "the first daemon never answered");

    let (code, _, stderr) = run(&["daemon", "start", "--foreground", "--socket", path]);
    assert_eq!(code, 6, "{stderr}");
    assert!(
        stderr.contains("another daemon is running or starting on this socket"),
        "{stderr}"
    );
    let (code, stdout, _) = run(&["daemon", "health", "--socket", path]);
    assert_eq!(code, 0);
    assert!(stdout.contains("\"status\":\"ok\""));

    assert_eq!(run(&["daemon", "stop", "--socket", path]).0, 0);
    assert!(first.exited(), "the daemon kept running after daemon stop");
    drop(first);
}

/// `daemon metrics` reads a live daemon's counters: the requests it served are there, by method.
#[test]
fn daemon_metrics_reports_what_the_daemon_served() {
    let (_scratch, sock) = temp_socket("metrics");
    let path = sock.to_str().unwrap();
    let mut daemon = Daemon::spawn(path);
    let mut ready = false;
    for _ in 0..WAIT_STEPS {
        if run(&["daemon", "health", "--socket", path]).0 == 0 {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(ready, "the daemon never answered");
    assert_eq!(run(&["daemon", "status", "--socket", path]).0, 0);
    let (code, stdout, stderr) = run(&["daemon", "metrics", "--socket", path]);
    assert_eq!(code, 0, "{stderr}");
    let reply: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let m = &reply["result"];
    assert_eq!(m["schema"], "deep-diff-forge.daemon-metrics.v0");
    assert!(m["methods"]["daemon.health"]["requests"].as_u64().unwrap() >= 1);
    assert_eq!(m["methods"]["daemon.status"]["requests"], 1);
    assert!(m["connections"]["accepted"].as_u64().unwrap() >= 3);
    // deploy doctor reads the same metrics: a clean daemon is ok.
    let (code, stdout, _) = run(&["deploy", "doctor", "--socket", path]);
    assert_eq!(code, 0, "{stdout}");
    assert!(stdout.contains("ok   daemon     running, pid "), "{stdout}");
    assert_eq!(run(&["daemon", "stop", "--socket", path]).0, 0);
    assert!(daemon.exited(), "the daemon kept running after daemon stop");
    drop(daemon);
}

#[test]
fn log_format_belongs_to_start_and_takes_text_or_json() {
    let (code, _, stderr) = run(&["daemon", "health", "--log-format", "json"]);
    assert_eq!(code, 2);
    assert!(
        stderr.contains("--log-format applies only to `daemon start`"),
        "{stderr}"
    );
    let (code, _, stderr) = run(&[
        "daemon",
        "start",
        "--log-format",
        "xml",
        "--socket",
        "/dev/null/d.sock",
    ]);
    assert_eq!(code, 2);
    assert!(
        stderr.contains("--log-format takes text or json"),
        "{stderr}"
    );
    for format in ["text", "json"] {
        let (code, _, _) = run(&[
            "daemon",
            "start",
            "--log-format",
            format,
            "--socket",
            "/dev/null/d.sock",
        ]);
        assert_eq!(
            code, 6,
            "{format}: admitted, then the unbindable socket ends the start"
        );
    }
}

/// `--log-format json`: a client that hangs up before reading its answer makes the daemon's write
/// fail, and the daemon logs that as one `connection_error` JSON object on stderr.
#[test]
fn json_logs_are_one_object_per_line() {
    use std::io::{Read as _, Write as _};
    let (_scratch, sock) = temp_socket("jsonlog");
    std::fs::create_dir_all(sock.parent().unwrap()).unwrap();
    std::fs::set_permissions(
        sock.parent().unwrap(),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    let log = sock.with_file_name("stderr.log");
    let path = sock.to_str().unwrap();
    let child = Command::new(bin())
        .args(["daemon", "start", "--log-format", "json", "--socket", path])
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&log).unwrap())
        .spawn()
        .expect("spawn daemon");
    let mut daemon = Daemon(child);
    let mut ready = false;
    for _ in 0..WAIT_STEPS {
        if run(&["daemon", "health", "--socket", path]).0 == 0 {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(ready, "the daemon never answered");
    // A large answer to a request whose client is already gone: the write fails. Retried, since
    // a fast daemon can answer before the client has closed. Each attempt waits up to 3 s for
    // the log line before the next is sent, so a slow daemon is not buried in more work; one
    // that drops the connection (at its connection limit) fails this client's own write, and
    // that attempt is skipped, not a failure (seen on macOS).
    let body = (0..20_000).fold(String::new(), |mut body, i| {
        use std::fmt::Write as _;
        let _ = writeln!(body, "+line {i}");
        body
    });
    let request = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "diff.compute",
        "params": {"patch": format!("--- a/x\n+++ b/x\n@@ -0,0 +1,20000 @@\n{body}")},
    })
    .to_string();
    let mut text = String::new();
    'attempts: for _ in 0..10 {
        let mut client = std::os::unix::net::UnixStream::connect(path).unwrap();
        let sent = client
            .write_all(request.as_bytes())
            .and_then(|()| client.write_all(b"\n"));
        drop(client);
        if let Err(err) = sent {
            use std::io::ErrorKind::{BrokenPipe, ConnectionReset};
            assert!(matches!(err.kind(), BrokenPipe | ConnectionReset), "{err}");
        }
        for _ in 0..60 {
            std::thread::sleep(Duration::from_millis(50));
            text.clear();
            std::fs::File::open(&log)
                .unwrap()
                .read_to_string(&mut text)
                .unwrap();
            if text.contains("connection_error") {
                break 'attempts;
            }
        }
    }
    let line = text
        .lines()
        .find(|l| l.contains("connection_error"))
        .unwrap_or_else(|| panic!("no connection_error logged: {text}"));
    let event: serde_json::Value = serde_json::from_str(line).unwrap();
    assert_eq!(
        (event["event"].as_str(), event["level"].as_str()),
        (Some("connection_error"), Some("warn"))
    );
    assert!(
        event["message"]
            .as_str()
            .unwrap()
            .starts_with("connection error: ")
    );
    assert!(event["ts_ms"].as_u64().is_some());
    assert_eq!(run(&["daemon", "stop", "--socket", path]).0, 0);
    assert!(daemon.exited());
    drop(daemon);
}

/// `daemon stop` returns only once the daemon has exited: with a large request still being
/// answered, a `daemon start` right after `stop` binds the same socket instead of finding the
/// old daemon in the way (exit 6), and the request in progress is still answered in full.
#[test]
fn stop_returns_after_the_daemon_has_exited() {
    use std::io::{BufRead as _, BufReader, Write as _};
    let (_scratch, sock) = temp_socket("stopwait");
    let dir = sock.parent().unwrap().to_path_buf();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let path = sock.to_str().unwrap().to_owned();
    let mut first = Daemon::spawn(&path);
    let ready = (0..WAIT_STEPS).any(|_| {
        let up = run(&["daemon", "health", "--socket", &path]).0 == 0;
        if !up {
            std::thread::sleep(Duration::from_millis(10));
        }
        up
    });
    assert!(ready, "the daemon never answered");
    let body = (0..200_000).fold(String::new(), |mut body, i| {
        use std::fmt::Write as _;
        let _ = writeln!(body, "+line {i}");
        body
    });
    let request = serde_json::json!({
        "jsonrpc": "2.0", "id": 9, "method": "diff.compute",
        "params": {"patch": format!("--- a/x\n+++ b/x\n@@ -0,0 +1,200000 @@\n{body}")},
    })
    .to_string();
    let mut client = std::os::unix::net::UnixStream::connect(&sock).unwrap();
    client.write_all(request.as_bytes()).unwrap();
    client.write_all(b"\n").unwrap();
    let reader = std::thread::spawn({
        let client = client.try_clone().unwrap();
        move || {
            let mut answer = String::new();
            BufReader::new(client)
                .read_line(&mut answer)
                .map(|_| answer)
        }
    });
    // The large request is in progress once the daemon has admitted its bytes.
    let admitted = (0..WAIT_STEPS).any(|_| {
        let (_, metrics, _) = run(&["daemon", "metrics", "--socket", &path]);
        let metrics: serde_json::Value = serde_json::from_str(&metrics).unwrap_or_default();
        let big = metrics["result"]["admission"]["peak_in_flight_bytes"].as_u64() > Some(1 << 20);
        if !big {
            std::thread::sleep(Duration::from_millis(10));
        }
        big
    });
    let (stopped, _, stop_err) = run(&["daemon", "stop", "--socket", &path]);
    let mut second = Daemon::spawn(&path);
    let second_up = (0..WAIT_STEPS).any(|_| {
        if let Ok(Some(_)) = second.0.try_wait() {
            return false;
        }
        let up = run(&["daemon", "health", "--socket", &path]).0 == 0;
        if !up {
            std::thread::sleep(Duration::from_millis(10));
        }
        up
    });
    let second_alive = second.0.try_wait().is_ok_and(|status| status.is_none());
    let _ = run(&["daemon", "stop", "--socket", &path]);
    let answer = reader.join().unwrap().unwrap();
    assert!(admitted, "the large request was never admitted");
    assert_eq!(stopped, 0, "{stop_err}");
    assert!(first.exited(), "the first daemon had not exited");
    assert!(
        second_up && second_alive,
        "a start right after `stop` did not run: the old daemon was still in the way"
    );
    let answer: serde_json::Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(answer["id"], 9);
    assert!(
        answer.get("result").is_some(),
        "the request in progress was not answered"
    );
    assert!(second.exited());
}

/// `--format` belongs to `daemon metrics` and takes json or prometheus; `--out` needs the
/// Prometheus text. Refusals exit 2 before any daemon is asked.
#[test]
fn metrics_format_and_out_are_admitted_only_where_they_apply() {
    for (args, refusal) in [
        (
            &["daemon", "health", "--format", "prometheus"][..],
            "--format applies only to `daemon metrics`",
        ),
        (
            &["daemon", "metrics", "--format", "openmetrics"][..],
            "--format takes json or prometheus, not openmetrics",
        ),
        (
            &["daemon", "metrics", "--out", "x.prom"][..],
            "--out applies only to `daemon metrics --format prometheus`",
        ),
        (
            &["daemon", "metrics", "--format", "json", "--out", "x.prom"][..],
            "--out applies only to `daemon metrics --format prometheus`",
        ),
        (
            &["daemon", "status", "--out", "x.prom"][..],
            "--out applies only to `daemon metrics --format prometheus`",
        ),
    ] {
        let (code, stdout, stderr) = run(args);
        assert_eq!(code, 2, "{args:?}: {stderr}");
        assert_eq!(stdout, "", "{args:?}");
        assert!(stderr.contains(refusal), "{args:?}: {stderr}");
    }
    // No daemon: exit 6, and the textfile is left as it was.
    let (_scratch, sock) = temp_socket("prom-absent");
    let dir = sock.parent().unwrap();
    std::fs::create_dir_all(dir).unwrap();
    let out = dir.join("ddf.prom");
    std::fs::write(&out, "ddf_daemon_uptime_seconds 1\n").unwrap();
    let (code, stdout, stderr) = run(&[
        "daemon",
        "metrics",
        "--format",
        "prometheus",
        "--out",
        out.to_str().unwrap(),
        "--socket",
        sock.to_str().unwrap(),
    ]);
    assert_eq!((code, stdout.as_str()), (6, ""), "{stderr}");
    assert!(stderr.contains("no daemon at"), "{stderr}");
    assert_eq!(
        std::fs::read_to_string(&out).unwrap(),
        "ddf_daemon_uptime_seconds 1\n"
    );
}

/// `daemon metrics --format prometheus` renders the same counters as the JSON answer, on stdout
/// or, with `--out`, as a whole `0644` file and no temporary left beside it; a symlink at the
/// path is refused (exit 3) and its target kept.
#[test]
fn prometheus_metrics_match_the_json_and_write_a_textfile() {
    use std::os::unix::fs::PermissionsExt as _;
    let (_scratch, sock) = temp_socket("prometheus");
    let dir = sock.parent().unwrap().to_path_buf();
    let path = sock.to_str().unwrap();
    let mut daemon = Daemon::spawn(path);
    let mut ready = false;
    for _ in 0..WAIT_STEPS {
        if run(&["daemon", "health", "--socket", path]).0 == 0 {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(ready, "the daemon never answered");
    assert_eq!(run(&["daemon", "status", "--socket", path]).0, 0);
    let (code, json, _) = run(&["daemon", "metrics", "--format", "json", "--socket", path]);
    assert_eq!(code, 0);
    let reply: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        reply["result"]["schema"],
        "deep-diff-forge.daemon-metrics.v0"
    );
    assert_eq!(reply["result"]["methods"]["daemon.status"]["requests"], 1);

    let (code, text, stderr) = run(&[
        "daemon",
        "metrics",
        "--format",
        "prometheus",
        "--socket",
        path,
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        text.contains("\nddf_daemon_requests_total{method=\"daemon.status\"} 1\n"),
        "{text}"
    );
    // The JSON request above is counted too: one daemon.metrics before this one.
    assert!(
        text.contains("\nddf_daemon_requests_total{method=\"daemon.metrics\"} 1\n"),
        "{text}"
    );
    assert!(text.contains("# TYPE ddf_daemon_request_duration_seconds histogram\n"));
    assert!(text.contains(&format!(
        "ddf_daemon_build_info{{version=\"{}\"}} 1\n",
        env!("CARGO_PKG_VERSION")
    )));
    assert!(text.starts_with("# HELP ") && text.ends_with('\n') && !text.contains("# EOF"));

    // Under umask 077, as a cron or systemd job may run: the file is still 0644, which only the
    // explicit set_permissions gives (the inherited 022 alone turns the create mode into 0644).
    let out = dir.join("ddf.prom");
    let (code, stdout, stderr) = run_under_umask_077(&[
        "daemon",
        "metrics",
        "--format",
        "prometheus",
        "--out",
        out.to_str().unwrap(),
        "--socket",
        path,
    ]);
    assert_eq!((code, stdout.as_str()), (0, ""), "{stderr}");
    let written = std::fs::read_to_string(&out).unwrap();
    assert!(
        written.contains("\nddf_daemon_requests_total{method=\"daemon.metrics\"} 2\n"),
        "{written}"
    );
    assert_eq!(
        std::fs::metadata(&out).unwrap().permissions().mode() & 0o777,
        0o644
    );
    // Beside the daemon's own socket and lock, only the textfile: no temporary is left.
    let others: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with("d.sock"))
        .collect();
    assert_eq!(others, ["ddf.prom"]);

    let target = dir.join("target");
    std::fs::write(&target, "keep\n").unwrap();
    let link = dir.join("link.prom");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let (code, _, stderr) = run(&[
        "daemon",
        "metrics",
        "--format",
        "prometheus",
        "--out",
        link.to_str().unwrap(),
        "--socket",
        path,
    ]);
    assert_eq!(code, 3, "{stderr}");
    assert!(
        stderr.contains("is a symlink; refusing to replace it"),
        "{stderr}"
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep\n");

    assert_eq!(run(&["daemon", "stop", "--socket", path]).0, 0);
    assert!(daemon.exited(), "the daemon kept running after daemon stop");
    drop(daemon);
}

/// A daemon that answers no metrics document (an RPC error, as a protocol 1 daemon gives, or a
/// result of another shape) exits 6 with the reason, and no text is written.
#[test]
fn prometheus_metrics_refuse_an_answer_that_is_not_a_metrics_document() {
    use std::io::{BufRead as _, Write as _};
    for (answer, reason) in [
        (
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32601,"message":"method not found"}}"#,
            "the daemon refused daemon.metrics: method not found",
        ),
        (
            r#"{"jsonrpc":"2.0","id":1,"result":{"schema":"deep-diff-forge.daemon-status.v0"}}"#,
            "not a deep-diff-forge.daemon-metrics.v0 document",
        ),
    ] {
        let (_scratch, sock) = temp_socket("prom-refused");
        let dir = sock.parent().unwrap();
        std::fs::create_dir_all(dir).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let fake = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            std::io::BufReader::new(&stream)
                .read_line(&mut line)
                .unwrap();
            assert!(line.contains("daemon.metrics"), "{line}");
            writeln!(&stream, "{answer}").unwrap();
        });
        let out = dir.join("ddf.prom");
        let (code, stdout, stderr) = run(&[
            "daemon",
            "metrics",
            "--format",
            "prometheus",
            "--out",
            out.to_str().unwrap(),
            "--socket",
            sock.to_str().unwrap(),
        ]);
        // Assert before joining: a CLI that never connects (one that refuses the options) must
        // fail this test, not leave it waiting on the fake's accept.
        assert_eq!((code, stdout.as_str()), (6, ""), "{stderr}");
        assert!(stderr.contains(reason), "{stderr}");
        fake.join().unwrap();
        assert!(!out.exists());
    }
}

/// A daemon started at `<scratch>/<label>/d.sock` that has answered `health`.
fn ready_daemon(label: &str) -> (Scratch, PathBuf, Daemon) {
    let (scratch, sock) = temp_socket(label);
    let dir = sock.parent().unwrap().to_path_buf();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let path = sock.to_str().unwrap().to_owned();
    let daemon = Daemon::spawn(&path);
    let ready = (0..WAIT_STEPS).any(|_| {
        let up = run(&["daemon", "health", "--socket", &path]).0 == 0;
        if !up {
            std::thread::sleep(Duration::from_millis(10));
        }
        up
    });
    assert!(ready, "{label}: the daemon never answered");
    (scratch, sock, daemon)
}

/// CPU seconds used by `pid`. On Linux from `/proc/<pid>/stat` (user and system clock ticks,
/// fields 14 and 15, at the usual 100 a second): `ps` there reports whole seconds, too coarse
/// for a loaded runner. Elsewhere from `ps -o time=` (`[[dd-]hh:]mm:ss[.ff]`).
fn cpu_seconds(pid: u32) -> f64 {
    if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        // Fields after the command name, which is in parentheses and may hold spaces.
        let fields: Vec<&str> = stat
            .rsplit_once(')')
            .expect("a stat line")
            .1
            .split_whitespace()
            .collect();
        let ticks: f64 = fields[11].parse::<f64>().unwrap() + fields[12].parse::<f64>().unwrap();
        return ticks / 100.0;
    }
    let out = Command::new("ps")
        .args(["-o", "time=", "-p", &pid.to_string()])
        .output()
        .expect("run ps");
    let text = String::from_utf8_lossy(&out.stdout);
    let time = text.trim().rsplit('-').next().unwrap_or_default();
    time.split(':')
        .map(|part| part.parse::<f64>().expect("a ps time field"))
        .fold(0.0, |total, part| total * 60.0 + part)
}

/// The accept loop waits in `poll` for a client or a stop. The listener is non-blocking, so a
/// loop that skipped the wait would spin on `WouldBlock`: every request still answered, every
/// stop still seen, and a whole core burnt while idle (diff mutation of PR #108 found no test
/// that noticed).
#[test]
fn an_idle_daemon_uses_no_cpu() {
    let (_scratch, _sock, daemon) = ready_daemon("idle");
    let before = cpu_seconds(daemon.0.id());
    std::thread::sleep(Duration::from_secs(2));
    let used = cpu_seconds(daemon.0.id()) - before;
    assert!(used < 0.5, "an idle daemon used {used} s of CPU in 2 s");
}

/// How a signal member starts its daemon (lane PDOOR ruling 5; Vesper's answers 8 and 8a on the
/// lane, section 2 and (a) to (c)): `Clean`, no descriptor above 2 passed, so the started process
/// serves (the descriptor-free control); `Handed` (Linux), descriptor 7 open across `exec`, so the
/// product's entry door restarts once: the started process (the first controller) waits under
/// the default signal dispositions, and its child, the restarted daemon, serves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Clean,
    #[cfg(target_os = "linux")]
    Handed,
}

/// The modes a signal member runs: both on Linux, where the entry door is built.
const MODES: &[Mode] = &[
    Mode::Clean,
    #[cfg(target_os = "linux")]
    Mode::Handed,
];

/// How a process ended: its exit code, or the signal that ended it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ended {
    Code(i32),
    Signal(i32),
}

/// A daemon a signal member started: the process the member started (`first`), the process
/// that serves (`serving`: the same in `Clean`; the restarted daemon in `Handed`), and the file
/// its standard error goes to. Dropped: both are killed and reaped.
struct Served {
    mode: Mode,
    first: Daemon,
    serving: u32,
    err: PathBuf,
    sock: PathBuf,
    path: String,
    _scratch: Scratch,
}

impl Served {
    fn start(label: &str, mode: Mode) -> Self {
        let (scratch, sock) = temp_socket(label);
        let dir = sock.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .unwrap();
        let path = sock.to_str().unwrap().to_owned();
        let err = dir.join("err");
        let mut command = match mode {
            Mode::Clean => Command::new(bin()),
            #[cfg(target_os = "linux")]
            Mode::Handed => {
                // The restarted daemon becomes this process's child when its first controller
                // ends, so its own exit status can be read.
                nix::sys::prctl::set_child_subreaper(true).unwrap();
                let held = dir.join("held");
                std::fs::write(&held, b"").unwrap();
                let mut command = Command::new("/bin/sh");
                command
                    .args(["-c", "exec 7<\"$1\"; shift; exec \"$@\"", "sh"])
                    .arg(&held)
                    .arg(bin());
                command
            }
        };
        let first = Daemon(
            command
                .args(["daemon", "start", "--foreground", "--socket", &path])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(std::fs::File::create(&err).unwrap())
                .spawn()
                .expect("spawn daemon"),
        );
        let ready = (0..WAIT_STEPS).any(|_| {
            let up = run(&["daemon", "health", "--socket", &path]).0 == 0;
            if !up {
                std::thread::sleep(Duration::from_millis(10));
            }
            up
        });
        assert!(ready, "{label} ({mode:?}): the daemon never answered");
        let serving = match mode {
            Mode::Clean => first.0.id(),
            #[cfg(target_os = "linux")]
            Mode::Handed => {
                let id = first.0.id();
                let children =
                    std::fs::read_to_string(format!("/proc/{id}/task/{id}/children")).unwrap();
                let children: Vec<u32> = children
                    .split_whitespace()
                    .map(|child| child.parse().unwrap())
                    .collect();
                assert_eq!(
                    children.len(),
                    1,
                    "{label}: the first controller did not restart once"
                );
                children[0]
            }
        };
        Self {
            mode,
            first,
            serving,
            err,
            sock,
            path,
            _scratch: scratch,
        }
    }

    /// Send `signal` (`TERM`, `INT`) to `pid`.
    fn signal(pid: u32, signal: &str) {
        let sent = Command::new("kill")
            .args([&format!("-{signal}"), &pid.to_string()])
            .status()
            .expect("run kill");
        assert!(sent.success(), "SIG{signal}: kill failed");
    }

    /// How the first controller ended, waiting up to 10 s.
    fn first_ended(&mut self) -> Option<Ended> {
        use std::os::unix::process::ExitStatusExt as _;
        if !self.first.exited() {
            return None;
        }
        let status = self.first.0.try_wait().ok().flatten()?;
        status
            .code()
            .map(Ended::Code)
            .or(status.signal().map(Ended::Signal))
    }

    /// How the serving process ended, waiting up to 10 s (in `Handed`, after its first
    /// controller has ended, so that it is this process's child).
    fn serving_ended(&mut self) -> Option<Ended> {
        match self.mode {
            Mode::Clean => self.first_ended(),
            #[cfg(target_os = "linux")]
            Mode::Handed => {
                use nix::sys::wait::{WaitPidFlag, WaitStatus, waitpid};
                let pid = nix::unistd::Pid::from_raw(i32::try_from(self.serving).unwrap());
                for _ in 0..WAIT_STEPS {
                    match waitpid(pid, Some(WaitPidFlag::WNOHANG)) {
                        Ok(WaitStatus::Exited(_, code)) => return Some(Ended::Code(code)),
                        Ok(WaitStatus::Signaled(_, signal, _)) => {
                            return Some(Ended::Signal(signal as i32));
                        }
                        _ => std::thread::sleep(Duration::from_millis(10)),
                    }
                }
                None
            }
        }
    }

    /// The serving process has not ended (without reaping it).
    fn serving_alive(&mut self) -> bool {
        match self.mode {
            Mode::Clean => self.first.0.try_wait().unwrap().is_none(),
            #[cfg(target_os = "linux")]
            Mode::Handed => {
                let stat = std::fs::read_to_string(format!("/proc/{}/stat", self.serving))
                    .unwrap_or_default();
                stat.rsplit_once(')')
                    .is_some_and(|(_, rest)| !rest.trim_start().starts_with('Z'))
            }
        }
    }

    /// No process `serving` remains (after it was reaped).
    fn serving_gone(&self) -> bool {
        !Path::new(&format!("/proc/{}", self.serving)).exists() || cfg!(not(target_os = "linux"))
    }

    /// The daemon's standard error so far.
    fn log(&self) -> String {
        std::fs::read_to_string(&self.err).unwrap_or_default()
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        if self.mode == Mode::Handed {
            let pid = nix::unistd::Pid::from_raw(i32::try_from(self.serving).unwrap());
            let _ = nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGKILL);
            let _ = nix::sys::wait::waitpid(pid, None);
        }
    }
}

/// The signal's number, as the daemon names it in its log.
fn number(signal: &str) -> i32 {
    match signal {
        "TERM" => 15,
        "INT" => 2,
        other => panic!("{other}"),
    }
}

/// What the first stop signal is in the serving process: the signal itself in `Clean`; in
/// `Handed` the restarted daemon's parent-death signal, TERM, whatever ended its first
/// controller (Vesper's answer 8, section 2).
fn serving_first_signal(mode: Mode, signal: &str) -> i32 {
    match mode {
        Mode::Clean => number(signal),
        #[cfg(target_os = "linux")]
        Mode::Handed => 15,
    }
}

/// The substantive request of [`stop_returns_after_the_daemon_has_exited`] (`diff.compute`, id
/// 9, of a 200,000-line patch, the size lane PDOOR's probe measured), sent whole on `client`; returns once the daemon has admitted its
/// bytes (`daemon metrics`: `admission.peak_in_flight_bytes` above 1 MiB), or panics.
fn send_working_request(client: &std::os::unix::net::UnixStream, path: &str) {
    use std::io::Write as _;
    let body = (0..200_000).fold(String::new(), |mut body, i| {
        use std::fmt::Write as _;
        let _ = writeln!(body, "+line {i}");
        body
    });
    let request = serde_json::json!({
        "jsonrpc": "2.0", "id": 9, "method": "diff.compute",
        "params": {"patch": format!("--- a/x\n+++ b/x\n@@ -0,0 +1,200000 @@\n{body}")},
    })
    .to_string();
    let mut client = client;
    client.write_all(request.as_bytes()).unwrap();
    client.write_all(b"\n").unwrap();
    let admitted = (0..WAIT_STEPS).any(|_| {
        let (_, metrics, _) = run(&["daemon", "metrics", "--socket", path]);
        let metrics: serde_json::Value = serde_json::from_str(&metrics).unwrap_or_default();
        let big = metrics["result"]["admission"]["peak_in_flight_bytes"].as_u64() > Some(1 << 20);
        if !big {
            std::thread::sleep(Duration::from_millis(10));
        }
        big
    });
    assert!(admitted, "the working request was never admitted");
}

/// Wait until `sock` is gone (the stop has begun), up to 10 s.
fn socket_removed(sock: &Path) -> bool {
    (0..WAIT_STEPS).any(|_| {
        let gone = !sock.exists();
        if !gone {
            std::thread::sleep(Duration::from_millis(10));
        }
        gone
    })
}

/// Low-severity finding of the 2026-11-04 assessment: a signal woke the accept loop by
/// connecting to the socket path. Once that path was gone (removed by hand, or by a cleaner of
/// the runtime directory), the connection failed and the daemon waited for a client that could
/// no longer arrive. It now wakes through a private socket pair. Restart-aware (lane PDOOR ruling
/// 5, Vesper's answer 8, section 2, member 2): with the path removed and the signal sent to the
/// process the member started, the serving process (the restarted daemon in `Handed`) exits 0,
/// the path is absent at its exit, and no serving process remains; in `Handed` the first
/// controller ends by the signal.
#[test]
fn a_signal_stops_the_daemon_after_its_socket_path_is_gone() {
    for signal in ["TERM", "INT"] {
        for &mode in MODES {
            let mut d = Served::start(&format!("gone-{signal}"), mode);
            std::fs::remove_file(&d.sock).unwrap();
            Served::signal(d.first.0.id(), signal);
            if mode != Mode::Clean {
                assert_eq!(
                    d.first_ended(),
                    Some(Ended::Signal(number(signal))),
                    "SIG{signal} ({mode:?}): the first controller"
                );
            }
            assert_eq!(
                d.serving_ended(),
                Some(Ended::Code(0)),
                "SIG{signal} ({mode:?}): the daemon did not exit once its socket path was gone: {}",
                d.log()
            );
            assert!(
                !d.sock.exists(),
                "SIG{signal} ({mode:?}): the path came back"
            );
            assert!(
                d.serving_gone(),
                "SIG{signal} ({mode:?}): a restarted daemon remains"
            );
        }
    }
}

/// The request in progress when a member's first stop signal comes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InProgress {
    /// The substantive `diff.compute` of [`send_working_request`], admitted: the binding case
    /// (Vesper's answer 8a, section (b)).
    Working,
    /// One request answered, then the first byte of another: a connection in the shutdown state
    /// that holds no accepted request (the earlier member's case, kept as a regression control).
    PartialLine,
}

/// Low-severity finding of the 2026-11-04 assessment: a second signal during the drain was
/// ignored, so a second Ctrl-C waited out the drain (up to 30 s). It now exits at once, with
/// 128 plus the signal's number. Restart-aware (lane PDOOR ruling 5; Vesper's answer 8, section
/// 2, member 3, and her answer 8a, section (b)): the binding case is [`InProgress::Working`]:
/// after the first signal to the process the member started has begun a real drain (the socket
/// is gone, no byte of the answer is readable yet), the second signal goes to the identified
/// serving process (the restarted daemon in `Handed`), which exits at once with 128 plus the
/// signal's number and the daemon's fixed "exiting without waiting for the answers in progress"
/// line; the client gets end of file without a completed result; the socket is gone and no
/// serving process remains. [`InProgress::PartialLine`] is run beside it as a control and is not
/// the member that proves the sentence.
#[test]
fn a_second_signal_during_the_drain_exits_at_once() {
    for shape in [InProgress::Working, InProgress::PartialLine] {
        second_signal_during_the_drain(shape);
    }
}

fn second_signal_during_the_drain(shape: InProgress) {
    use std::io::{BufRead as _, Read as _, Write as _};
    for (signal, code) in [("TERM", 143), ("INT", 130)] {
        for &mode in MODES {
            let case = format!("SIG{signal} ({mode:?}, {shape:?})");
            let mut d = Served::start(&format!("twice-{signal}"), mode);
            let stream = std::os::unix::net::UnixStream::connect(&d.sock).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            match shape {
                InProgress::Working => send_working_request(&stream, &d.path),
                InProgress::PartialLine => {
                    writeln!(&stream, r#"{{"id":1,"method":"daemon.health"}}"#).unwrap();
                    let mut line = String::new();
                    std::io::BufReader::new(&stream)
                        .read_line(&mut line)
                        .unwrap();
                    assert!(line.contains(r#""id":1"#), "{case}: {line}");
                    write!(&stream, "{{").unwrap();
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
            Served::signal(d.first.0.id(), signal);
            if mode != Mode::Clean {
                assert_eq!(
                    d.first_ended(),
                    Some(Ended::Signal(number(signal))),
                    "{case}: the first controller"
                );
            }
            assert!(
                socket_removed(&d.sock),
                "{case}: the first signal did not stop the daemon"
            );
            std::thread::sleep(Duration::from_millis(300));
            stream.set_nonblocking(true).unwrap();
            let mut early = [0_u8; 1];
            let answered_early = matches!((&stream).read(&mut early), Ok(n) if n > 0);
            stream.set_nonblocking(false).unwrap();
            assert!(
                !answered_early,
                "{case}: the request was answered before the second signal"
            );
            assert!(
                d.serving_alive(),
                "{case}: the daemon exited without waiting for the request in progress"
            );
            Served::signal(d.serving, signal);
            let sent = std::time::Instant::now();
            assert_eq!(
                d.serving_ended(),
                Some(Ended::Code(code)),
                "{case}: {}",
                d.log()
            );
            assert!(
                sent.elapsed() < Duration::from_secs(5),
                "{case}: the second signal took {:?}",
                sent.elapsed()
            );
            let log = d.log();
            assert!(
                log.contains(&format!(
                    "signal {} received while stopping; exiting without waiting for the answers in progress",
                    number(signal)
                )),
                "{case}: {log}"
            );
            let mut rest = Vec::new();
            let _ = (&stream).read_to_end(&mut rest);
            assert!(
                !String::from_utf8_lossy(&rest).contains("\"result\""),
                "{case}: the client got a completed result"
            );
            assert!(!d.sock.exists(), "{case}: the socket was left behind");
            assert!(d.serving_gone(), "{case}: a serving process remains");
            drop(stream);
        }
    }
}

/// DDF-HUNT-DAEMON-7: SIGTERM (what `launchctl bootout` and a plain `kill` send) and SIGINT
/// (Ctrl-C on a foreground daemon) stop the daemon as `daemon stop` does: it exits 0 and removes
/// its socket. Before, the signal killed it and the socket file was left behind. Restart-aware
/// (lane PDOOR ruling 5; Vesper's answer 8, section 2, member 1, with the busy case her
/// pre-acceptance condition measured): a working request is in progress on a retained client
/// when the signal comes to the process the member started. In `Clean` that process exits 0. In
/// `Handed` the first controller ends by that signal's wait status while the restarted daemon
/// still serves; the restarted daemon then receives its parent-death TERM, answers the request
/// in progress on the retained client, logs "1 request(s) in progress were answered before
/// exit", removes its socket, exits 0 and is gone.
#[test]
fn sigterm_and_sigint_stop_the_daemon_and_remove_its_socket() {
    use std::io::{BufRead as _, BufReader};
    for signal in ["TERM", "INT"] {
        for &mode in MODES {
            let case = format!("SIG{signal} ({mode:?})");
            let mut d = Served::start(&format!("signal-{signal}"), mode);
            let client = std::os::unix::net::UnixStream::connect(&d.sock).unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(60)))
                .unwrap();
            send_working_request(&client, &d.path);
            Served::signal(d.first.0.id(), signal);
            if mode != Mode::Clean {
                assert_eq!(
                    d.first_ended(),
                    Some(Ended::Signal(number(signal))),
                    "{case}: the first controller"
                );
                assert!(
                    d.serving_alive(),
                    "{case}: the restarted daemon ended with its first controller"
                );
            }
            let mut answer = String::new();
            BufReader::new(&client).read_line(&mut answer).unwrap();
            let answer: serde_json::Value = serde_json::from_str(&answer).unwrap();
            assert_eq!(answer["id"], 9, "{case}");
            assert!(
                answer.get("result").is_some(),
                "{case}: the request in progress was not answered: {answer}"
            );
            assert_eq!(
                d.serving_ended(),
                Some(Ended::Code(0)),
                "{case}: {}",
                d.log()
            );
            let log = d.log();
            for line in [
                format!(
                    "signal {} received; stopping",
                    serving_first_signal(mode, signal)
                ),
                "1 request(s) in progress were answered before exit".to_owned(),
            ] {
                assert!(log.contains(&line), "{case}: no {line:?} in {log}");
            }
            assert!(!d.sock.exists(), "{case}: the socket was left behind");
            assert!(d.serving_gone(), "{case}: a serving process remains");
        }
    }
}
