//! Bare `review` in a real pseudo-terminal: the live loop as a user meets it. The terminal is put
//! in the alternate screen with mouse capture, the cockpit is drawn, a `q` typed at the keyboard
//! quits with exit 0, and the terminal is restored. The loop's other paths (bursts, resizes,
//! failing input, panics) are driven headlessly in `deep-diff-forge-tui`'s `run.rs` tests.

#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives real processes"
)]

use std::io::Write as _;
use std::process::{Command, Stdio};

const PATCH: &str = "\
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,2 +1,2 @@
 fn keep() {}
-let old = 1;
+let new = 2;
";

/// Runs the binary under `pty.fork()` (a new session whose controlling terminal is the pty, so
/// crossterm reads the keyboard there whatever terminal runs the tests), with the patch on stdin
/// and a 100x30 window. Once the alternate screen is entered and the menu bar drawn, it types `q`.
/// It prints `exit=<code> typed=<bool> timed_out=<bool>`, then everything the program wrote to the
/// terminal. A 30 s deadline kills a program that never exits.
const DRIVER: &str = r#"
import fcntl, os, pty, select, struct, sys, termios, time
binary = sys.argv[1]
patch = sys.stdin.buffer.read()
r, w = os.pipe()
pid, master = pty.fork()
if pid == 0:
    os.close(w)
    os.dup2(r, 0)
    fcntl.ioctl(1, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 100, 0, 0))
    os.execv(binary, [binary, "review"])
os.close(r)
os.write(w, patch)
os.close(w)
out, typed, timed_out = b"", False, False
deadline = time.monotonic() + 30
while True:
    if not typed and b"\x1b[?1049h" in out and b"deep-diff-forge" in out:
        os.write(master, b"q")
        typed = True
    if time.monotonic() > deadline:
        timed_out = True
        os.kill(pid, 9)
        break
    ready, _, _ = select.select([master], [], [], 0.1)
    if ready:
        try:
            chunk = os.read(master, 65536)
        except OSError:
            break
        if not chunk:
            break
        out += chunk
_, status = os.waitpid(pid, 0)
sys.stdout.write(f"exit={os.waitstatus_to_exitcode(status)} typed={typed} timed_out={timed_out}\n")
sys.stdout.flush()
sys.stdout.buffer.write(out)
"#;

#[test]
fn review_in_a_terminal_draws_the_cockpit_and_quits_on_q_restoring_the_terminal() {
    let mut child = Command::new("python3")
        .args(["-I", "-c", DRIVER, env!("CARGO_BIN_EXE_deep-diff-forge")])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("python3 runs the pty driver");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(PATCH.as_bytes())
        .expect("write the patch");
    let out = child.wait_with_output().expect("wait");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "driver failed: {stderr}");
    let text = String::from_utf8_lossy(&out.stdout);
    let (status, screen) = text.split_once('\n').expect("a status line");
    assert_eq!(
        status, "exit=0 typed=True timed_out=False",
        "terminal output: {screen:?}\nstderr: {stderr}"
    );
    let enter = screen
        .find("\x1b[?1049h")
        .expect("the alternate screen is entered");
    let drawn = screen
        .find("deep-diff-forge")
        .expect("the cockpit is drawn");
    let leave = screen
        .rfind("\x1b[?1049l")
        .expect("the alternate screen is left");
    assert!(enter < drawn && drawn < leave, "{screen:?}");
    assert!(screen.contains("\x1b[?1000h"), "mouse capture is enabled");
    assert!(
        screen[drawn..].contains("\x1b[?1000l"),
        "and disabled again"
    );
    assert!(
        screen[drawn..leave].contains("Files (ranked)"),
        "the file tree is drawn"
    );
    assert!(
        screen[drawn..leave].contains("src/lib.rs"),
        "with the patch's file"
    );
}

/// Runs the binary as `DRIVER` does, but with standard output redirected to the file named by
/// argv[2]; it types nothing. It prints `exit=<code> timed_out=<bool>`, then everything the
/// program wrote to the terminal (its stderr is the terminal). A 30 s deadline kills a program
/// that waits.
const REDIRECTED: &str = r#"
import os, pty, select, sys, time
binary, path = sys.argv[1], sys.argv[2]
patch = sys.stdin.buffer.read()
r, w = os.pipe()
pid, master = pty.fork()
if pid == 0:
    os.close(w)
    os.dup2(r, 0)
    fd = os.open(path, os.O_CREAT | os.O_WRONLY | os.O_TRUNC, 0o600)
    os.dup2(fd, 1)
    os.close(fd)
    os.execv(binary, [binary, "review"])
os.close(r)
os.write(w, patch)
os.close(w)
out, timed_out = b"", False
deadline = time.monotonic() + 30
while True:
    if time.monotonic() > deadline:
        timed_out = True
        os.kill(pid, 9)
        break
    ready, _, _ = select.select([master], [], [], 0.1)
    if ready:
        try:
            chunk = os.read(master, 65536)
        except OSError:
            break
        if not chunk:
            break
        out += chunk
_, status = os.waitpid(pid, 0)
sys.stdout.write(f"exit={os.waitstatus_to_exitcode(status)} timed_out={timed_out}\n")
sys.stdout.flush()
sys.stdout.buffer.write(out)
"#;

/// Lane TUI, TUI-02: bare `review` with its standard output redirected to a file, in a terminal,
/// refuses with words and the usage exit (2, as `agent policy-accept` refuses a standard input
/// that is not a terminal) before it touches any terminal: the file stays empty and nothing but
/// the message reaches the terminal. 0.11.1 put the terminal in raw mode, wrote the alternate
/// screen and mouse capture into the file, waited for `q` and exited 0. The control is the test
/// above: with standard output on the terminal the cockpit still starts.
#[test]
fn review_with_its_output_redirected_refuses_before_touching_the_terminal() {
    let scratch = deep_diff_forge_testkit::Scratch::new("review-redirected");
    let file = scratch.join("out.txt");
    let mut child = Command::new("python3")
        .args([
            "-I",
            "-c",
            REDIRECTED,
            env!("CARGO_BIN_EXE_deep-diff-forge"),
        ])
        .arg(&file)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("python3 runs the pty driver");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(PATCH.as_bytes())
        .expect("write the patch");
    let out = child.wait_with_output().expect("wait");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "driver failed: {stderr}");
    let text = String::from_utf8_lossy(&out.stdout);
    let (status, terminal) = text.split_once('\n').expect("a status line");
    assert_eq!(status, "exit=2 timed_out=False", "terminal: {terminal:?}");
    let written = std::fs::read(&file).expect("the redirect file exists");
    assert_eq!(written.len(), 0, "the file got {written:?}");
    assert!(
        terminal.contains("standard output is not a terminal"),
        "{terminal:?}"
    );
    assert!(
        !terminal.contains('\u{1b}'),
        "an escape reached the terminal: {terminal:?}"
    );
}

/// Runs bare `review` (with the extra arguments after argv[3]) under `pty.fork()` as `DRIVER`
/// does. Once the cockpit is drawn it sends the signal named by argv[2] (a number) if it is not
/// 0, else types `q`. It prints `exit=<code> timed_out=<bool> canonical=<bool> at=<offset>`
/// (`canonical`: the terminal's line mode is back on after the program exits; `at`: how many
/// bytes had been written when the signal was sent), then everything written to the terminal.
const SIGNALLED: &str = r#"
import fcntl, os, pty, select, signal, struct, sys, termios, time
binary, sig, extra = sys.argv[1], int(sys.argv[2]), sys.argv[3:]
patch = sys.stdin.buffer.read()
r, w = os.pipe()
pid, master = pty.fork()
if pid == 0:
    os.close(w)
    os.dup2(r, 0)
    fcntl.ioctl(1, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 100, 0, 0))
    os.execv(binary, [binary, "review"] + extra)
os.close(r)
os.write(w, patch)
os.close(w)
out, sent, timed_out, at = b"", False, False, -1
deadline = time.monotonic() + 30
while True:
    if not sent and b"\x1b[?1049h" in out and b"Files (ranked)" in out:
        time.sleep(0.2)
        while select.select([master], [], [], 0)[0]:
            out += os.read(master, 65536)
        at = len(out)
        if sig:
            os.kill(pid, sig)
        else:
            os.write(master, b"q")
        sent = True
    if time.monotonic() > deadline:
        timed_out = True
        os.kill(pid, 9)
        break
    ready, _, _ = select.select([master], [], [], 0.1)
    if ready:
        try:
            chunk = os.read(master, 65536)
        except OSError:
            break
        if not chunk:
            break
        out += chunk
_, status = os.waitpid(pid, 0)
try:
    canonical = bool(termios.tcgetattr(master)[3] & termios.ICANON)
except termios.error:
    canonical = "unknown"
sys.stdout.write(f"exit={os.waitstatus_to_exitcode(status)} timed_out={timed_out} canonical={canonical} at={at}\n")
sys.stdout.flush()
sys.stdout.buffer.write(out)
"#;

/// Drives `review` with `SIGNALLED`: the status line's fields and the bytes written after the
/// signal (or the `q`).
fn signalled(signal: i32, extra: &[&str]) -> (String, Vec<u8>, Vec<u8>) {
    let mut child = Command::new("python3")
        .args(["-I", "-c", SIGNALLED, env!("CARGO_BIN_EXE_deep-diff-forge")])
        .arg(signal.to_string())
        .args(extra)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("python3 runs the pty driver");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(PATCH.as_bytes())
        .expect("write the patch");
    let out = child.wait_with_output().expect("wait");
    assert!(
        out.status.success(),
        "driver failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let split = out
        .stdout
        .iter()
        .position(|&b| b == b'\n')
        .expect("a status line");
    let status = String::from_utf8_lossy(&out.stdout[..split]).into_owned();
    let terminal = out.stdout[split + 1..].to_vec();
    let at: usize = status
        .rsplit("at=")
        .next()
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("the cockpit was drawn: {status}"));
    let after = terminal[at..].to_vec();
    (status, terminal, after)
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// Lane TUI, TUI-08: SIGTERM, SIGHUP (the terminal closing) and SIGINT from outside end a live
/// review with the terminal given back as `q` gives it back: after the signal the program writes
/// mouse capture off, the cursor shown and the alternate screen left, turns raw mode off, and
/// exits with 128 plus the signal's number. 0.11.1 died at once and left the terminal raw, in the
/// alternate screen, with mouse capture on and the cursor hidden. The control is `q`.
#[test]
fn a_signal_gives_the_terminal_back_as_q_does() {
    let (status, _, after_q) = signalled(0, &[]);
    assert!(
        status.starts_with("exit=0 timed_out=False canonical=True "),
        "{status}"
    );
    for (signal, name) in [(15, "SIGTERM"), (1, "SIGHUP"), (2, "SIGINT")] {
        let (status, terminal, after) = signalled(signal, &[]);
        let exit = 128 + signal;
        assert!(
            status.starts_with(&format!("exit={exit} timed_out=False canonical=True ")),
            "{name}: {status}; terminal: {:?}",
            String::from_utf8_lossy(&terminal)
        );
        for (sequence, what) in [
            (&b"\x1b[?1000l"[..], "mouse capture off"),
            (b"\x1b[?25h", "the cursor shown"),
            (b"\x1b[?1049l", "the alternate screen left"),
        ] {
            assert!(
                contains(&after, sequence),
                "{name}: {what} after the signal: {:?}",
                String::from_utf8_lossy(&after)
            );
            assert!(contains(&after_q, sequence), "q: {what}");
        }
    }
}

/// Lane TUI, TUI-10: `--cols` and `--rows` change nothing without `--probe`; the live cockpit
/// still runs as before, and one line says so for each. The control above (bare `review`) says
/// nothing of the kind.
#[test]
fn a_probe_size_without_probe_is_noted_and_changes_nothing() {
    let (status, terminal, _) = signalled(0, &["--cols", "50", "--rows", "12"]);
    assert!(status.starts_with("exit=0 timed_out=False "), "{status}");
    let text = String::from_utf8_lossy(&terminal);
    for size in ["--cols", "--rows"] {
        assert!(
            text.contains(&format!(
                "note: {size} has no effect without --probe: the live cockpit takes the terminal's size"
            )),
            "{text:?}"
        );
    }
    let (_, control, _) = signalled(0, &[]);
    assert!(
        !String::from_utf8_lossy(&control).contains("note:"),
        "the control prints no note"
    );
}
