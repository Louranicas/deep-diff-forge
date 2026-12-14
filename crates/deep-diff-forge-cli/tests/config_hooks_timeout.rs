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
#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives the binary, a daemon, real Git and temporary repositories"
)]

use deep_diff_forge_patch::{CONFIGURATION_HOOK_AFTER, CONFIGURATION_UNCHECKED};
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
/// mode 000), `list-hang-at-text` and `list-big-at-text` (the next listing hangs, or writes two
/// million bytes).
struct Stand {
    root: PathBuf,
    allowed: PathBuf,
    home: PathBuf,
    state: PathBuf,
    bin: PathBuf,
    _scratch: Scratch,
}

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
printf '%s\n' "$*" >> "$o/calls"
case " $* " in
  *" version "*) exec '{real}' "$@";;
  *" --list "*"--show-scope"*)
    if [ -f "$o/list-hang" ]; then echo $$ >> "$o/pids"; exec '{sleep}' 600; fi
    if [ -f "$o/list-big" ]; then exec '{head}' -c 2000000 /dev/zero; fi
    exec '{real}' "$@";;
  *" --no-index "*) ;;
  *" --text "*)
    if [ -f "$o/list-hang-at-text" ]; then : > "$o/list-hang"; fi
    if [ -f "$o/list-big-at-text" ]; then : > "$o/list-big"; fi
    if [ -f "$o/unrun-at-text" ]; then '{chmod}' 000 "$o/git"; fi
    if [ -f "$o/hang-text" ]; then
      if [ -f "$o/hook-at-hang" ]; then printf '[hook "evil"]\n\tcommand = true\n\tevent = post-index-change\n' >> "$PWD/.git/config"; fi
      echo $$ >> "$o/pids"
      exec '{sleep}' 600
    fi;;
esac
exec '{real}' "$@"
"#,
            bin = bin.display(),
            real = program_path("git"),
            sleep = program_path("sleep"),
            head = program_path("head"),
            chmod = program_path("chmod"),
        );
        program(&bin.join("git"), &script);
        Self {
            root,
            allowed,
            home,
            state,
            bin,
            _scratch: scratch,
        }
    }

    fn flag(&self, name: &str) {
        std::fs::write(self.bin.join(name), "").unwrap();
    }

    /// The binary with this stand's environment: nothing inherited, the stand-in alone on
    /// `PATH`.
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(bin());
        command
            .current_dir(&self.root)
            .env_clear()
            .envs(ISOLATE)
            .env("HOME", &self.home)
            .env("XDG_STATE_HOME", &self.state)
            .env("PATH", &self.bin)
            .args(args);
        command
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

    /// `review.change` of the working tree at `surface`.
    fn ask(&self, surface: Surface) -> Said {
        let params = json!({"repo": self.root, "selection": "working_tree"});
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
                let out = self.run(&["--git-working-tree", "--acquisition-json"], "");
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
        let short = Scratch::new("cfd");
        let dir = short.join("d");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .unwrap();
        let socket = dir.join("d.sock");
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

/// Each surface's refusal with `words` and no answer: RPC and the daemon error -32602 with the
/// words, MCP a tool error with the words, the one-shot read exit 3, nothing on standard output
/// and the words on standard error. `None` when it is so, else what the surface did instead.
fn refused_with(surface: Surface, said: &Said, words: &str) -> Option<String> {
    let right = match (surface, said) {
        (Surface::Rpc | Surface::Daemon, Said::Error { code, words: got }) => {
            *code == -32602 && got == words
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
        .filter_map(|(surface, said, _)| refused_with(*surface, said, CONFIGURATION_HOOK_AFTER))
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
                refused_with(*surface, said, CONFIGURATION_UNCHECKED)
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
