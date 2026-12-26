//! Lane CFGHOOK of 0.11.2, ruling 8 (register KI-451; Vesper's answers 16 to 18): every Git command
//! that can run a hook gets its configuration listing after it, at every surface that reads a
//! repository for a client. Before, a second reading of a binary change that ran out of the
//! read's time returned before that listing, and the answer was given with the file `unread`.
//!
//! The surfaces are the real ones, each at its own time limit (`review.change` over `rpc` and
//! over a daemon's socket, and MCP `review_change`, 30 s; the one-shot `--git-working-tree`
//! read, 120 s): a stand-in `git`, alone on `PATH`, hangs where a member says, until that limit
//! kills it. The stand-in starts no process of its own: a call that hangs is the stand-in turned
//! into `sleep` by `exec`, so the process DDF kills is the whole of it; each such process id is
//! kept, and every member checks that none of them is left. The surfaces of each member run side
//! by side, so a member takes about the longest limit, 120 s.
//!
//! Lane SPAWNF (KI-479; Vesper's answer 16) uses the same surfaces for a second reading that cannot
//! be started: every one of them refuses with her message, code 3 over JSON-RPC, and no answer.
#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives the binary, a daemon, real Git and temporary repositories"
)]

use deep_diff_forge_patch::{
    CONFIGURATION_HOOK_AFTER, CONFIGURATION_UNCHECKED, REQUIRED_START_FAILED,
};
use deep_diff_forge_testkit::Scratch;
use serde_json::{Value, json};
use std::io::{BufRead as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const ISOLATE: [(&str, &str); 2] = [
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
];

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_deep-diff-forge")
}

fn git(root: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(root)
        .envs(ISOLATE)
        .args([
            "-c",
            "user.name=ddf",
            "-c",
            "user.email=ddf@example.invalid",
            "-c",
            "init.defaultBranch=main",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The absolute path of `program` on this process's `PATH`.
fn program_path(program: &str) -> String {
    let found = Command::new("sh")
        .args(["-c", "command -v \"$1\"", "sh", program])
        .output()
        .unwrap();
    assert!(found.status.success(), "no {program} on PATH");
    String::from_utf8(found.stdout).unwrap().trim().to_owned()
}

/// Write an executable through a child process (a file this process wrote and then ran can be
/// busy: ETXTBSY under parallel tests).
fn program(path: &Path, body: &str) {
    let made = Command::new("sh")
        .args([
            "-c",
            "printf '%s' \"$1\" > \"$2\" && chmod 755 \"$2\"",
            "sh",
            body,
            path.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(made.success());
}

/// The surfaces of a member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Surface {
    Rpc,
    Daemon,
    Mcp,
    OneShot,
}

const SURFACES: [Surface; 4] = [
    Surface::Rpc,
    Surface::Daemon,
    Surface::Mcp,
    Surface::OneShot,
];

/// What a surface said: answered, or refused with its words (and, for RPC and the daemon, its
/// error code; for the one-shot read, its exit and whether it wrote to standard output).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Said {
    Answered,
    Error {
        code: i64,
        words: String,
    },
    ToolError(String),
    Exit {
        code: Option<i32>,
        stdout: bool,
        stderr: String,
    },
}

/// A repository under an allowed root whose working tree changes the tracked binary files
/// `b.bin` and `c.bin` (each read again with `--text`, in that order), a home and a state
/// directory, and the stand-in `git`, alone in `bin`. The stand-in records every call in
/// `bin/calls` and acts on flag files in `bin`: `hang-text` (the second reading hangs),
/// `hook-at-hang` (a definition is written into the repository's own configuration before it
/// hangs), at a completed second reading `unrun-at-text` (the stand-in makes itself unrunnable,
/// mode 000), `list-hang-at-text`, `list-big-at-text` and `list-fail-at-text` (the next listing
/// hangs, writes two million bytes, or exits 1); with `near-end` (lane POSTL of 0.11.2, KI-468)
/// it keeps the wall-clock time of its first call in `bin/t0`, and a second reading sleeps until
/// 0.6 s before that time and the seconds in `bin/limit` before it runs (GNU `date +%N`: Linux).
/// It makes itself unrunnable too at `git check-attr` with `unrun-at-attr` (every start after that
/// one fails), and at the listing after the first patch reading with `unrun-before-attr` (every
/// start from `git check-attr` on fails). With `u.bin` in the working tree, the read takes the
/// untracked files with it. With `list-fail-at-attr` the listings after `git check-attr` exit 1
/// with words of their own.
struct Stand {
    root: PathBuf,
    allowed: PathBuf,
    home: PathBuf,
    state: PathBuf,
    bin: PathBuf,
    /// Bytes of environment DDF, and so every Git it starts, is given beside the rest
    /// ([`Stand::command`]).
    pad: std::cell::Cell<usize>,
    _scratch: Scratch,
}

/// The variables that hold [`Stand::pad`], each below the system's limit for one string.
const PADS: [&str; 6] = ["PAD0", "PAD1", "PAD2", "PAD3", "PAD4", "PAD5"];

impl Stand {
    fn new(name: &str) -> Self {
        let scratch = Scratch::new(&format!("cfghook-timeout-{name}"));
        let base = std::fs::canonicalize(scratch.path()).unwrap();
        let (allowed, home, state, bin) = (
            base.join("allowed"),
            base.join("home"),
            base.join("state"),
            base.join("bin"),
        );
        for dir in [&allowed, &home, &state, &bin] {
            std::fs::create_dir(dir).unwrap();
        }
        let root = allowed.join("repo");
        std::fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q"]);
        for file in ["b.bin", "c.bin"] {
            std::fs::write(root.join(file), b"a\0b\n").unwrap();
        }
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "-m", "binaries"]);
        for file in ["b.bin", "c.bin"] {
            std::fs::write(root.join(file), b"a\0c\n").unwrap();
        }
        let script = format!(
            r#"#!/bin/sh
o='{bin}'
unset {pads}
printf '%s\n' "$*" >> "$o/calls"
if [ -f "$o/near-end" ] && [ ! -f "$o/t0" ]; then '{date}' +%s.%N > "$o/t0"; fi
case " $* " in
  *" version "*) exec '{real}' "$@";;
  *" --list "*"--show-scope"*)
    if [ -f "$o/patched" ] && [ -f "$o/unrun-before-attr" ]; then '{chmod}' 000 "$o/git"; fi
    if [ -f "$o/list-fail" ]; then printf 'fatal: SECRET \033[31m\n' >&2; exit 1; fi
    if [ -f "$o/list-hang" ]; then echo $$ >> "$o/pids"; exec '{sleep}' 600; fi
    if [ -f "$o/list-big" ]; then exec '{head}' -c 2000000 /dev/zero; fi
    exec '{real}' "$@";;
  *" check-attr "*) if [ -f "$o/list-fail-at-attr" ]; then : > "$o/list-fail"; fi
    if [ -f "$o/unrun-at-attr" ]; then '{chmod}' 000 "$o/git"; fi;;
  *" --no-index "*) ;;
  *" --text "*)
    if [ -f "$o/list-hang-at-text" ]; then : > "$o/list-hang"; fi
    if [ -f "$o/list-big-at-text" ]; then : > "$o/list-big"; fi
    if [ -f "$o/list-fail-at-text" ]; then : > "$o/list-fail"; fi
    if [ -f "$o/near-end" ]; then
      read t0 < "$o/t0"; read limit < "$o/limit"
      left=$('{awk}' -v t0="$t0" -v l="$limit" -v now="$('{date}' +%s.%N)" 'BEGIN {{ d = t0 + l - 0.6 - now; if (d < 0) d = 0; print d }}')
      '{sleep}' "$left"
    fi
    if [ -f "$o/unrun-at-text" ]; then '{chmod}' 000 "$o/git"; fi
    if [ -f "$o/hang-text" ]; then
      if [ -f "$o/hook-at-hang" ]; then printf '[hook "evil"]\n\tcommand = true\n\tevent = post-index-change\n' >> "$PWD/.git/config"; fi
      echo $$ >> "$o/pids"
      exec '{sleep}' 600
    fi;;
  *" --patch "*) : > "$o/patched";;
esac
exec '{real}' "$@"
"#,
            bin = bin.display(),
            real = program_path("git"),
            sleep = program_path("sleep"),
            head = program_path("head"),
            chmod = program_path("chmod"),
            date = program_path("date"),
            awk = program_path("awk"),
            pads = PADS.join(" "),
        );
        program(&bin.join("git"), &script);
        Self {
            root,
            allowed,
            home,
            state,
            bin,
            pad: std::cell::Cell::new(0),
            _scratch: scratch,
        }
    }

    fn flag(&self, name: &str) {
        std::fs::write(self.bin.join(name), "").unwrap();
    }

    /// The binary with this stand's environment: nothing inherited, the stand-in alone on
    /// `PATH`. With [`Stand::pad`], under a stack limit of 2 MiB, so the system refuses to start a
    /// program whose arguments and environment are over 512 KiB.
    fn command(&self, args: &[&str]) -> Command {
        let pad = self.pad.get();
        let mut command = if pad == 0 {
            Command::new(bin())
        } else {
            let mut limited = Command::new(program_path("sh"));
            limited.args(["-c", "ulimit -S -s 2048 && exec \"$0\" \"$@\"", bin()]);
            limited
        };
        command
            .current_dir(&self.root)
            .env_clear()
            .envs(ISOLATE)
            .env("HOME", &self.home)
            .env("XDG_STATE_HOME", &self.state)
            .env("PATH", &self.bin)
            .args(args);
        for (at, name) in PADS.iter().enumerate() {
            let bytes = pad.saturating_sub(at * 100_000).min(100_000);
            if bytes > 0 {
                command.env(name, "x".repeat(bytes));
            }
        }
        command
    }

    /// Undo the tracked change and add the untracked binary file `u.bin`.
    fn add_untracked(&self) {
        git(&self.root, &["reset", "-q", "--hard"]);
        std::fs::write(self.root.join("u.bin"), b"a\0c\n").unwrap();
    }

    /// [`Stand::ask`]; `None` where the environment is too large for DDF itself.
    #[cfg(target_os = "linux")]
    fn ask_padded(&self, surface: Surface) -> Option<Said> {
        // (126: the shell could not start it, asked with more arguments than any surface has)
        let tried = self.run(&["--version", &"x".repeat(1000)], "");
        (tried.status.code() != Some(126)).then(|| self.ask(surface))
    }

    /// The second readings the stand-in saw.
    fn second_readings(&self) -> usize {
        std::fs::read_to_string(self.bin.join("calls"))
            .unwrap_or_default()
            .lines()
            .filter(|call| call.contains("--text") && !call.contains("--no-index"))
            .count()
    }

    /// No process the stand-in turned into `sleep` is left.
    fn none_left(&self, what: &str) {
        let pids = std::fs::read_to_string(self.bin.join("pids")).unwrap_or_default();
        assert!(!pids.trim().is_empty(), "(control) {what}: no call hung");
        for pid in pids.lines() {
            let alive = Command::new(program_path("kill"))
                .args(["-0", pid])
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success();
            assert!(!alive, "{what}: the hung process {pid} is left");
        }
    }

    /// The stand-in's calls, each in a word: `check-attr`, `listing`, `text` (a second reading) or
    /// `other`.
    fn call_words(&self) -> Vec<&'static str> {
        std::fs::read_to_string(self.bin.join("calls"))
            .unwrap_or_default()
            .lines()
            .map(|call| {
                if call.contains(" check-attr ") {
                    "check-attr"
                } else if call.contains("--show-scope") {
                    "listing"
                } else if call.contains("--text") {
                    "text"
                } else {
                    "other"
                }
            })
            .collect()
    }

    /// `review.change` of the working tree at `surface`.
    fn ask(&self, surface: Surface) -> Said {
        let whole = self.root.join("u.bin").exists();
        let params =
            json!({"repo": self.root, "selection": "working_tree", "include_untracked": whole});
        let allowed = self.allowed.to_str().unwrap();
        match surface {
            Surface::Rpc => {
                let request =
                    json!({"jsonrpc": "2.0", "id": 1, "method": "review.change", "params": params});
                let out = self.run(&["rpc", "--allow-repo", allowed], &format!("{request}\n"));
                rpc_said(&String::from_utf8_lossy(&out.stdout))
            }
            Surface::Daemon => {
                let daemon = Daemon::start(self);
                rpc_said(&daemon.ask(&params))
            }
            Surface::Mcp => {
                let mut input = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}}).to_string();
                input.push('\n');
                input.push_str(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "review_change", "arguments": params}}).to_string());
                input.push('\n');
                let out = self.run(&["mcp", "--allow-repo", allowed], &input);
                let text = String::from_utf8_lossy(&out.stdout).into_owned();
                let line = text
                    .lines()
                    .find(|line| {
                        serde_json::from_str::<Value>(line).is_ok_and(|answer| answer["id"] == 1)
                    })
                    .unwrap_or_else(|| panic!("mcp gave no answer: {text}"));
                let answer: Value = serde_json::from_str(line).unwrap();
                if answer["result"]["isError"] == true {
                    Said::ToolError(
                        answer["result"]["content"][0]["text"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                    )
                } else {
                    Said::Answered
                }
            }
            Surface::OneShot => {
                let mut args = vec!["--git-working-tree", "--acquisition-json"];
                if whole {
                    args.push("--include-untracked");
                }
                let out = self.run(&args, "");
                if out.status.code() == Some(0) {
                    Said::Answered
                } else {
                    Said::Exit {
                        code: out.status.code(),
                        stdout: !out.stdout.is_empty(),
                        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
                    }
                }
            }
        }
    }

    fn run(&self, args: &[&str], input: &str) -> std::process::Output {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        child.wait_with_output().unwrap()
    }
}

/// What a JSON-RPC answer line says.
fn rpc_said(text: &str) -> Said {
    let answer: Value = serde_json::from_str(text.lines().next().unwrap_or_default())
        .unwrap_or_else(|e| panic!("{e}: {text}"));
    match answer.get("error") {
        None => Said::Answered,
        Some(error) => Said::Error {
            code: error["code"].as_i64().unwrap(),
            words: error["message"].as_str().unwrap().to_owned(),
        },
    }
}

/// A daemon serving the stand's allowed root on a socket of a short path, killed and reaped when
/// dropped.
struct Daemon(
    std::process::Child,
    PathBuf,
    #[expect(dead_code, reason = "held for its Drop")] Scratch,
);

impl Daemon {
    fn start(stand: &Stand) -> Self {
        let (short, socket) = Scratch::for_socket("cfd", "d/d.sock");
        let dir = short.join("d");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .unwrap();
        let child = stand
            .command(&["daemon", "start", "--foreground", "--socket"])
            .arg(&socket)
            .arg("--allow-repo")
            .arg(&stand.allowed)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let daemon = Self(child, socket, short);
        let ready = (0..1000).any(|_| {
            let up = std::os::unix::net::UnixStream::connect(&daemon.1).is_ok();
            if !up {
                std::thread::sleep(Duration::from_millis(10));
            }
            up
        });
        assert!(ready, "the daemon never listened");
        daemon
    }

    /// The answer line to `review.change` with `params`.
    fn ask(&self, params: &Value) -> String {
        let mut stream = std::os::unix::net::UnixStream::connect(&self.1).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(120)))
            .unwrap();
        let request =
            json!({"jsonrpc": "2.0", "id": 1, "method": "review.change", "params": params});
        writeln!(stream, "{request}").unwrap();
        let mut line = String::new();
        std::io::BufReader::new(stream)
            .read_line(&mut line)
            .unwrap();
        line
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Each surface's refusal with `words` and no answer: RPC and the daemon error `error` with the
/// words, MCP a tool error with the words (after `daemon error N: ` for a code of DDF's own), the
/// one-shot read exit 3, nothing on standard output and the words on standard error. `None` when it
/// is so, else what the surface did instead.
fn refused_with(surface: Surface, said: &Said, error: i64, words: &str) -> Option<String> {
    let right = match (surface, said) {
        (Surface::Rpc | Surface::Daemon, Said::Error { code, words: got }) => {
            *code == error && got == words
        }
        (Surface::Mcp, Said::ToolError(text)) if error > 0 => {
            *text == format!("daemon error {error}: {words}")
        }
        (Surface::Mcp, Said::ToolError(text)) => text == words,
        (
            Surface::OneShot,
            Said::Exit {
                code,
                stdout,
                stderr,
            },
        ) => *code == Some(3) && !stdout && stderr.contains(words),
        _ => false,
    };
    (!right).then(|| format!("{surface:?}: {said:?}"))
}

/// Every surface for a fresh stand with `flags`, side by side: what each said, and its stand.
fn at_every_surface(name: &str, flags: &[&str]) -> Vec<(Surface, Said, Stand)> {
    std::thread::scope(|scope| {
        let running: Vec<_> = SURFACES
            .iter()
            .map(|surface| {
                let surface = *surface;
                scope.spawn(move || {
                    let stand = Stand::new(&format!("{name}-{surface:?}"));
                    for flag in flags {
                        stand.flag(flag);
                    }
                    let said = stand.ask(surface);
                    (surface, said, stand)
                })
            })
            .collect();
        running.into_iter().map(|run| run.join().unwrap()).collect()
    })
}

/// Answer 16, section 3, member 1, at the four surfaces (answer 17, Q3: each at its real time
/// limit): a definition written as the second reading of `b.bin` starts, which then hangs until
/// the surface's limit kills it. The listing after it, in its allowance, finds the definition:
/// RPC and the daemon -32602, MCP a tool error, the one-shot read exit 3 with nothing on standard
/// output, each with `ConfigurationHook { after: true }`'s words; `c.bin` is not read again. The
/// control: with no flag every surface answers. Plant N5-P1 (the early return) turns every
/// surface's row red.
#[test]
fn a_timed_out_second_reading_with_a_persistent_definition_gives_no_answer_at_any_surface() {
    let started = std::time::Instant::now();
    for (surface, said, _) in at_every_surface("control", &[]) {
        assert_eq!(said, Said::Answered, "(control) {surface:?}");
    }
    let said = at_every_surface("hook", &["hang-text", "hook-at-hang"]);
    eprintln!("N5 SURFACES, HOOK: {:?} side by side", started.elapsed());
    let wrong: Vec<String> = said
        .iter()
        .filter_map(|(surface, said, _)| {
            refused_with(*surface, said, -32602, CONFIGURATION_HOOK_AFTER)
        })
        .collect();
    assert!(
        wrong.is_empty(),
        "N5 TIMED OUT, HOOK: not the allowance listing's refusal alone at {wrong:#?}"
    );
    for (surface, _, stand) in &said {
        assert_eq!(
            stand.second_readings(),
            1,
            "N5 TIMED OUT, HOOK, {surface:?}: a later binary was read again"
        );
        stand.none_left(&format!("{surface:?}"));
    }
}

/// Answer 18, section (c), rows 1 and 2, at the four surfaces: the second reading of `b.bin`
/// completes, then its listing cannot be started (the stand-in, alone on `PATH`, made itself
/// unrunnable), writes more than its 1 MiB budget, or hangs until the surface's limit: each
/// surface refuses with `ConfigurationUnchecked`'s words and gives no answer. Plants N5-P3 and
/// N5-P4 turn these rows red.
#[test]
fn a_completed_second_reading_whose_listing_does_not_complete_gives_no_answer_at_any_surface() {
    let started = std::time::Instant::now();
    let rows = std::thread::scope(|scope| {
        let running: Vec<_> = [
            ("launch", "unrun-at-text"),
            ("budget", "list-big-at-text"),
            ("time", "list-hang-at-text"),
        ]
        .into_iter()
        .map(|(row, flag)| scope.spawn(move || (row, at_every_surface(row, &[flag]))))
        .collect();
        running
            .into_iter()
            .map(|run| run.join().unwrap())
            .collect::<Vec<_>>()
    });
    eprintln!(
        "N5 SURFACES, COMPLETED: {:?} side by side",
        started.elapsed()
    );
    let wrong: Vec<String> = rows
        .iter()
        .flat_map(|(row, said)| {
            said.iter().filter_map(move |(surface, said, _)| {
                refused_with(*surface, said, -32602, CONFIGURATION_UNCHECKED)
                    .map(|why| format!("{row}, {why}"))
            })
        })
        .collect();
    assert!(
        wrong.is_empty(),
        "N5 COMPLETED: not ConfigurationUnchecked's refusal alone at {wrong:#?}"
    );
    for (row, said) in &rows {
        if *row == "time" {
            for (surface, _, stand) in said {
                stand.none_left(&format!("{row}, {surface:?}"));
            }
        }
    }
}

/// The time limit of `surface`'s read (this file's first paragraph).
const fn limit_of(surface: Surface) -> u64 {
    match surface {
        Surface::OneShot => 120,
        Surface::Rpc | Surface::Daemon | Surface::Mcp => 30,
    }
}

/// KI-468 (lane POSTL of 0.11.2; Vesper's answer 6, section 3, member 3), at the four
/// surfaces, each at its own limit: the second reading of `b.bin` completes about 0.6 s before
/// the read's deadline (the stand-in sleeps until then, timed from its first call), so the
/// listing after it, with less than a second of the read left, has the one-second allowance from
/// its own start; that listing cannot be started, writes more than 1 MiB, hangs or exits 1: each
/// surface refuses with `ConfigurationUnchecked`'s words and gives no answer, and `c.bin` is not
/// read again. The hanging row answers past the read's deadline by more than 0.2 s (the
/// allowance, not the read's deadline, ended it) and leaves no process. Plants 3 and 6b of the
/// lane turn rows red.
#[cfg(target_os = "linux")]
#[test]
fn an_in_time_second_reading_whose_allowance_listing_does_not_complete_gives_no_answer_at_any_surface()
 {
    let started = std::time::Instant::now();
    let rows = std::thread::scope(|scope| {
        let running: Vec<_> = [
            ("launch", "unrun-at-text"),
            ("budget", "list-big-at-text"),
            ("time", "list-hang-at-text"),
            ("wait", "list-fail-at-text"),
        ]
        .into_iter()
        .map(|(row, flag)| {
            scope.spawn(move || {
                let said: Vec<_> = std::thread::scope(|inner| {
                    let each: Vec<_> = SURFACES
                        .iter()
                        .map(|surface| {
                            let surface = *surface;
                            inner.spawn(move || {
                                let stand = Stand::new(&format!("ki468-{row}-{surface:?}"));
                                stand.flag(flag);
                                stand.flag("near-end");
                                std::fs::write(
                                    stand.bin.join("limit"),
                                    limit_of(surface).to_string(),
                                )
                                .unwrap();
                                let said = stand.ask(surface);
                                let ended = std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .unwrap()
                                    .as_secs_f64();
                                let t0: f64 = std::fs::read_to_string(stand.bin.join("t0"))
                                    .unwrap_or_default()
                                    .trim()
                                    .parse()
                                    .unwrap_or_else(|e| panic!("(control) {row}, {surface:?}: no first call recorded: {e}"));
                                (surface, said, ended - t0, stand)
                            })
                        })
                        .collect();
                    each.into_iter().map(|run| run.join().unwrap()).collect()
                });
                (row, said)
            })
        })
        .collect();
        running
            .into_iter()
            .map(|run| run.join().unwrap())
            .collect::<Vec<_>>()
    });
    eprintln!("KI468 SURFACES: {:?} side by side", started.elapsed());
    let mut wrong = Vec::new();
    for (row, said) in &rows {
        for (surface, said, since, stand) in said {
            eprintln!("KI468 {row}, {surface:?}: answered {since:.3} s after the first call");
            if let Some(why) = refused_with(*surface, said, -32602, CONFIGURATION_UNCHECKED) {
                wrong.push(format!("{row}, {why}"));
            }
            assert_eq!(
                stand.second_readings(),
                1,
                "KI468 {row}, {surface:?}: a later binary was read again"
            );
            if *row == "time" {
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "test: a limit of seconds as a float"
                )]
                let limit = limit_of(*surface) as f64;
                assert!(
                    *since > limit + 0.2,
                    "KI468 time, {surface:?}: answered {since:.3} s after the first call, not past the read's deadline ({limit} s) by the allowance"
                );
                stand.none_left(&format!("{row}, {surface:?}"));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "KI468: not ConfigurationUnchecked's refusal alone at {wrong:#?}"
    );
}

/// JSON-RPC's code of a Git failure (`deep_diff_forge_daemon`'s `GIT_FAILED`).
const GIT_FAILED: i64 = 3;

/// The file at `path` in an answer of the outline or of `--json`: its hunks and whether a line's or
/// a hunk's hazards hold `control`.
fn text_of(answer: &Value, path: &str) -> (usize, bool) {
    let files = answer["files"].as_array().unwrap();
    let file = files.iter().find(|file| file["path"] == path);
    let hunks = file.unwrap_or_else(|| panic!("no {path}: {answer}"))["hunks"]
        .as_array()
        .unwrap();
    let told = |at: &Value| {
        let hazards = at["hazards"].as_array();
        hazards.is_some_and(|hazards| hazards.iter().any(|hazard| hazard == "control"))
    };
    let hazard = hunks
        .iter()
        .any(|hunk| told(hunk) || hunk["lines"].as_array().is_some_and(|l| l.iter().any(told)));
    (hunks.len(), hazard)
}

/// Lane SPAWNF, the control: with nothing in the way the binary file's text and its hazard are in
/// the one-shot answer and in the server's, tracked and untracked, and the server calls the file
/// complete.
#[test]
fn the_text_and_the_hazard_of_a_binary_file_are_in_the_answer() {
    for untracked in [false, true] {
        let stand = Stand::new("whole");
        let (path, mut args) = ("b.bin", vec!["--git-working-tree", "--json"]);
        let path = if untracked {
            stand.add_untracked();
            args.push("--include-untracked");
            "u.bin"
        } else {
            path
        };
        let out = stand.run(&args, "");
        let one_shot: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(text_of(&one_shot, path), (1, true), "ONE SHOT: {one_shot}");
        let params = json!({"repo": stand.root, "selection": "working_tree", "include_untracked": untracked});
        let request =
            json!({"jsonrpc": "2.0", "id": 1, "method": "review.change", "params": params});
        let allowed = stand.allowed.to_str().unwrap();
        let out = stand.run(&["rpc", "--allow-repo", allowed], &format!("{request}\n"));
        let answer: Value = serde_json::from_slice(&out.stdout).unwrap();
        let served = &answer["result"];
        assert_eq!(text_of(served, path), (1, true), "RPC: {served}");
        let mut files = served["files"].as_array().unwrap().iter();
        let file = files.find(|file| file["path"] == path).unwrap();
        assert_eq!(file["complete"], true, "RPC: {served}");
    }
}

/// Lane SPAWNF: at every surface, the listing before the second reading cannot be started; nor can
/// anything from `git check-attr` on (the one-run row of the measurement of KI-479); nor the
/// untracked second reading: her message and no answer, and no second reading in the stand-in's
/// notes. (The notes show what ran; that the start was asked for is held in the patch crate's
/// `failed_start_tests`, and by the message, which only a refused start gives.)
#[test]
fn a_second_reading_that_cannot_be_started_gives_no_answer_at_any_surface() {
    let mut wrong = Vec::new();
    for (row, flag, untracked, tail) in [
        ("before", "unrun-at-attr", false, "check-attr"),
        ("rest", "unrun-before-attr", false, "listing"),
        ("untracked", "unrun-at-attr", true, "check-attr"),
    ] {
        for surface in SURFACES {
            let stand = Stand::new(&format!("spawnf-{row}-{surface:?}"));
            if untracked {
                stand.add_untracked();
            }
            assert_eq!(stand.ask(surface), Said::Answered, "(control) {row}");
            assert!(stand.call_words().contains(&"text"), "(control) {row}");
            for old in ["calls", "patched"] {
                std::fs::remove_file(stand.bin.join(old)).unwrap();
            }
            stand.flag(flag);
            let said = stand.ask(surface);
            wrong.extend(
                refused_with(surface, &said, GIT_FAILED, REQUIRED_START_FAILED)
                    .map(|why| format!("{row}, {why}")),
            );
            let calls = stand.call_words();
            assert!(!calls.contains(&"text"), "{row}, {surface:?}: {calls:?}");
            assert_eq!(calls.last(), Some(&tail), "{row}, {surface:?}: {calls:?}");
        }
    }
    assert!(
        wrong.is_empty(),
        "SPAWNF: not the failed start's refusal alone at {wrong:#?}"
    );
}

/// Lane SPAWNF: at every surface, the tracked second reading's own start alone fails: the listing
/// before it runs and none follows it, though it could (Vesper's answer 17, B). Its command line is the longest of the read's, so with an environment of the right
/// size the system refuses it (`E2BIG`) and starts every other; the size is found by halving, on
/// what the stand-in noted, never on what the surface said.
#[cfg(target_os = "linux")]
#[test]
fn a_second_reading_whose_own_start_fails_gives_no_answer_at_any_surface() {
    let mut wrong = Vec::new();
    for surface in SURFACES {
        let stand = Stand::new(&format!("spawnf-own-{surface:?}"));
        assert_eq!(stand.ask(surface), Said::Answered, "(control)");
        let (mut least, mut most) = (0, 600_000);
        let (said, calls) = loop {
            assert!(most - least > 1, "no size at which that start alone fails");
            stand.pad.set(usize::midpoint(least, most));
            let _ = std::fs::remove_file(stand.bin.join("calls"));
            let said = stand.ask_padded(surface);
            let calls = stand.call_words();
            if calls.contains(&"text") {
                least = stand.pad.get();
            } else if let (Some(said), true) = (said, calls.contains(&"check-attr")) {
                break (said, calls);
            } else {
                most = stand.pad.get();
            }
        };
        wrong.extend(refused_with(
            surface,
            &said,
            GIT_FAILED,
            REQUIRED_START_FAILED,
        ));
        let query = calls.iter().position(|call| *call == "check-attr").unwrap();
        assert_eq!(
            calls[query + 1..],
            ["listing"],
            "{surface:?}: not the listing before it alone: {calls:?}"
        );
    }
    assert!(
        wrong.is_empty(),
        "SPAWNF OWN START: not the failed start's refusal alone at {wrong:#?}"
    );
}

/// Lane SPAWNF (Vesper's answer 17, A): at every surface, the listing before the second reading
/// runs and exits 1: its own error and no answer, not the words of a failed start, and the second
/// reading does not run. A client is not told Git's own words; the one-shot command shows them
/// with their control characters escaped.
#[test]
fn a_listing_that_fails_before_the_second_reading_gives_no_answer_at_any_surface() {
    let mut wrong = Vec::new();
    for (surface, said, stand) in at_every_surface("spawnf-listing", &["list-fail-at-attr"]) {
        let words = if surface == Surface::OneShot {
            "`git config` exited with status 1: fatal: SECRET"
        } else {
            "`git config` exited with status 1; Git's own words are not repeated to a client: run the command in the repository to see them"
        };
        wrong.extend(refused_with(surface, &said, GIT_FAILED, words));
        if let Said::Exit { stderr, .. } = &said {
            assert!(!stderr.contains('\u{1b}'), "ONE SHOT: {stderr:?}");
        }
        let calls = stand.call_words();
        assert!(
            calls.ends_with(&["check-attr", "listing"]),
            "{surface:?}: {calls:?}"
        );
    }
    assert!(
        wrong.is_empty(),
        "SPAWNF LISTING: not the listing's own failure alone at {wrong:#?}"
    );
}
