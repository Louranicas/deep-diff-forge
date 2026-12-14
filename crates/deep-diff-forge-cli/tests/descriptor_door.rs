//! The descriptor door at the start of `main` (lane PDOOR of 0.11.2, register KI-460; Vesper's
//! answer 0 on the lane's plan, sections 1 to 4, and her answer 1, section 4).
//!
//! - A restart marker that names no waiting controller is refused on each surface before any
//!   reading or program: engine commands, `rpc`, `mcp` and `daemon start` with her line C4 alone
//!   on standard error, nothing on standard output, exit 3; a hook with her reason H4 in its
//!   event's did-not-run or UNJUDGED document, exit 0. A child-free command does not read it.
//! - A command run with an inheritable descriptor above 2 restarts once: its answer, standard
//!   error and exit code are those of a run without one; every Git it starts holds no descriptor
//!   of the caller's and no marker, and runs one process further from the caller.
#![cfg(target_os = "linux")]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives real processes, the environment and wall-clock time"
)]

use deep_diff_forge_testkit::Scratch;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_deep-diff-forge");
const MARKER: &str = "DDF_RESTARTED_BY";

/// Vesper's line C4 and reason H4 (answer 1, section 4), verbatim.
const C4: &str = "deep-diff-forge: DDF_RESTARTED_BY does not name this process's waiting controller; unset it; no program was started";
const H4: &str = "DDF_RESTARTED_BY does not name this hook's waiting controller; unset it";

/// A repository with one committed file changed in the work tree, a recording `git` first on
/// `PATH` (each call appends its marker, its parent's and grandparent's process ids and every
/// descriptor's target to `calls.log`, then runs the real Git) and a home.
struct Fixture {
    root: PathBuf,
    bin: PathBuf,
    home: PathBuf,
    log: PathBuf,
    held: PathBuf,
    real_path: String,
    _scratch: Scratch,
}

fn git(root: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args([
            "-c",
            "user.name=ddf",
            "-c",
            "user.email=ddf@example.invalid",
        ])
        .args(["-c", "commit.gpgSign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
}

/// Write an executable `path` from a child process, so this process never holds it open for
/// writing (no ETXTBSY for a concurrent test's start).
fn program(path: &Path, text: &str) {
    let made = Command::new("/bin/sh")
        .args([
            "-c",
            "printf '%s' \"$2\" > \"$1\" && chmod 700 \"$1\"",
            "sh",
        ])
        .arg(path)
        .arg(text)
        .status()
        .unwrap();
    assert!(made.success());
}

impl Fixture {
    fn new(name: &str) -> Self {
        let scratch = Scratch::new(&format!("pdoor-{name}"));
        let base = std::fs::canonicalize(scratch.path()).unwrap();
        let (root, bin, home) = (base.join("repo"), base.join("bin"), base.join("home"));
        for dir in [&root, &bin, &home] {
            std::fs::create_dir(dir).unwrap();
        }
        git(&root, &["init", "-q"]);
        std::fs::write(root.join("a.rs"), "fn a() {}\n").unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "-m", "base"]);
        std::fs::write(root.join("a.rs"), "fn a() {}\nfn b() {}\n").unwrap();
        let held = base.join("held-by-the-caller");
        std::fs::write(&held, b"").unwrap();
        let log = base.join("calls.log");
        let real_path = std::env::var("PATH").unwrap();
        let real = String::from_utf8(
            Command::new("sh")
                .args(["-c", "command -v git"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        let script = format!(
            r#"#!/bin/sh
grand=$(awk '{{print $4}}' /proc/$PPID/stat)
targets=$(for f in /proc/$$/fd/*; do n=${{f##*/}}; [ "$n" -gt 2 ] && readlink "$f"; done | tr '\n' ' ')
printf '%s\t%s\t%s\t%s\t%s\n' "${{{MARKER}-unset}}" "$PPID" "$grand" "$targets" "$*" >> '{log}'
exec '{real}' "$@"
"#,
            log = log.display(),
            real = real.trim()
        );
        program(&bin.join("git"), &script);
        Self {
            root,
            bin,
            home,
            log,
            held,
            real_path,
            _scratch: scratch,
        }
    }

    /// The product with `args` from the repository, in a cleared environment with `extra`, its
    /// standard input `input`; when `hold` is given, a shell opens it as descriptor 7 (open across
    /// `exec`) and then replaces itself with the product. Returns the output and the process id
    /// the caller started.
    fn run(
        &self,
        args: &[&str],
        extra: &[(&str, &str)],
        input: &str,
        hold: Option<&Path>,
    ) -> (Output, u32) {
        let mut command = match hold {
            Some(path) => {
                let mut command = Command::new("/bin/sh");
                command
                    .args(["-c", "exec 7<\"$1\"; shift; exec \"$@\"", "sh"])
                    .arg(path)
                    .arg(BIN);
                command
            }
            None => Command::new(BIN),
        };
        let mut child = command
            .args(args)
            .current_dir(&self.root)
            .env_clear()
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("HOME", &self.home)
            .env("PATH", format!("{}:{}", self.bin.display(), self.real_path))
            .envs(extra.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        {
            use std::io::Write as _;
            let mut stdin = child.stdin.take().unwrap();
            let _ = stdin.write_all(input.as_bytes());
        }
        (child.wait_with_output().unwrap(), pid)
    }

    /// The recording `git`'s lines since the last call, taken.
    fn calls(&self) -> Vec<Vec<String>> {
        let text = std::fs::read_to_string(&self.log).unwrap_or_default();
        let _ = std::fs::remove_file(&self.log);
        text.lines()
            .map(|line| line.split('\t').map(str::to_owned).collect())
            .collect()
    }
}

/// Engine surfaces: a stray marker refuses with line C4 alone, nothing on standard output, exit
/// 3, and no Git starts.
#[test]
fn a_stray_marker_refuses_every_engine_surface_before_any_program() {
    let f = Fixture::new("stray-engine");
    let socket = f.home.join("d.sock");
    for args in [
        vec!["--git-working-tree"],
        vec!["rpc"],
        vec!["mcp"],
        vec!["daemon", "start", "--socket", socket.to_str().unwrap()],
        vec!["agent", "check"],
        vec!["deploy", "doctor"],
    ] {
        for marker in ["1", "", "x"] {
            let (out, _) = f.run(&args, &[(MARKER, marker)], "", None);
            assert_eq!(out.status.code(), Some(3), "{args:?} {marker:?}");
            assert!(out.stdout.is_empty(), "{args:?}: {:?}", out.stdout);
            assert_eq!(
                String::from_utf8_lossy(&out.stderr),
                format!("{C4}\n"),
                "{args:?} {marker:?}"
            );
        }
        assert!(f.calls().is_empty(), "{args:?}: a Git started");
    }
}

/// The hook surface: a stray marker gives the event's did-not-run document with reason H4, exit
/// 0, and no Git starts.
#[test]
fn a_stray_marker_gives_each_hook_event_its_did_not_run_document() {
    let f = Fixture::new("stray-hook");
    for (event, message) in [
        (
            "stop",
            format!(
                "deep-diff-forge: UNJUDGED. The stop hook did not run: {H4}. Nothing was judged; that is not a pass."
            ),
        ),
        (
            "session-start",
            format!("deep-diff-forge: the hook did not run: {H4}. Nothing was judged."),
        ),
        (
            "post-tool",
            format!("deep-diff-forge: the hook did not run: {H4}. Nothing was judged."),
        ),
    ] {
        let (out, _) = f.run(
            &["agent", "hook", event, "--client", "claude"],
            &[(MARKER, "1")],
            "{}",
            None,
        );
        assert_eq!(out.status.code(), Some(0), "{event}");
        assert!(
            out.stderr.is_empty(),
            "{event}: {:?}",
            String::from_utf8_lossy(&out.stderr)
        );
        let said: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            said,
            serde_json::json!({ "systemMessage": message }),
            "{event}"
        );
        assert!(f.calls().is_empty(), "{event}: a Git started");
    }
}

/// A child-free command does not pass the door: a stray marker changes nothing.
#[test]
fn a_child_free_command_does_not_read_the_marker() {
    let f = Fixture::new("child-free");
    let socket = f.home.join("d.sock");
    for args in [
        vec!["--version"],
        vec!["schema", "exit-codes"],
        vec!["council", "example"],
        vec!["daemon", "path", "--socket", socket.to_str().unwrap()],
        vec!["agent", "doctor", "--json"],
    ] {
        let (with, _) = f.run(&args, &[(MARKER, "1")], "", None);
        let (without, _) = f.run(&args, &[], "", None);
        assert_eq!(with.status.code(), without.status.code(), "{args:?}");
        assert_eq!(with.stdout, without.stdout, "{args:?}");
        assert!(
            !String::from_utf8_lossy(&with.stderr).contains(MARKER),
            "{args:?}"
        );
    }
}

/// One restart, transparent: with descriptor 7 open across `exec`, `--git-working-tree` answers
/// as without it (standard output, standard error, exit code); every Git holds no descriptor of
/// the caller's and no marker, and runs one process further from the caller (the first controller
/// started none; it waited for one restarted controller).
#[test]
fn a_held_descriptor_costs_one_restart_and_changes_no_answer() {
    // This test's own process holds no inheritable descriptor (a test binary may inherit the
    // runner's): the clean run below is clean.
    deep_diff_forge_testkit::clean_rerun!(
        a_held_descriptor_costs_one_restart_and_changes_no_answer
    );
    let f = Fixture::new("restart");
    let held = f.held.to_str().unwrap().to_owned();
    let (clean, clean_pid) = f.run(&["--git-working-tree"], &[], "", None);
    let clean_calls = f.calls();
    let (dirty, dirty_pid) = f.run(&["--git-working-tree"], &[], "", Some(&f.held));
    let dirty_calls = f.calls();
    assert_eq!(clean.status.code(), Some(0));
    assert_eq!(dirty.status.code(), clean.status.code());
    assert_eq!(dirty.stdout, clean.stdout);
    assert_eq!(dirty.stderr, clean.stderr);
    assert!(!clean_calls.is_empty() && dirty_calls.len() == clean_calls.len());
    for call in &clean_calls {
        assert_eq!(
            call[1],
            clean_pid.to_string(),
            "a clean run's Git: {call:?}"
        );
    }
    for call in &dirty_calls {
        assert_eq!(call[0], "unset", "the marker reached Git: {call:?}");
        assert!(
            !call[3].contains(&held),
            "Git held the caller's descriptor: {call:?}"
        );
        assert_ne!(
            call[1],
            dirty_pid.to_string(),
            "the first controller started Git: {call:?}"
        );
        assert_eq!(call[2], dirty_pid.to_string(), "one restart: {call:?}");
    }
}
