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
//! - The per-surface matrix (her answer 0, sections 3, 8 and 10): for four ways of stopping of her
//!   S1 (a terminal's group signal, a TERM to the first controller alone, a client's kill of its
//!   hook, a signal the restarted controller ends by), a comparison of a run with a restart against
//!   a run without one, kept as regression evidence only (her answer 5: it "cannot replace the
//!   absolute no-survivor assertion"; whether a stopped command's Git outlives it is register
//!   KI-465, open, and these members do not decide it); the daemon runs in its restarted controller
//!   and answers concurrent requests, and `daemon stop` ends both controllers; a restarted hook answers and records as a clean one; `rpc` and `mcp` frame their
//!   answers identically; with `/proc` hidden every child-producing command refuses and the
//!   child-free controls answer (run where `bwrap` can make that sandbox).
//! - The hosted run's record (her answer 2, section 3): lines prefixed `PDOOR-RECORD`.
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
/// Her line C2 and reason H2 (answer 1, section 4), verbatim.
const C2: &str = "deep-diff-forge: inherited descriptors could not be checked completely; command dispatch refused";
const H2: &str = "inherited descriptors could not be checked completely";

/// A repository with one committed file changed in the work tree, a recording `git` first on
/// `PATH` (each call appends its marker, its parent's and grandparent's process ids, every
/// descriptor's target, its arguments, its own process id and the targets of its grandparent's
/// descriptors above 2 to `calls.log`, then runs the real
/// Git, or, while the file `hang` exists, sleeps for a minute in its place) and a home.
struct Fixture {
    base: PathBuf,
    root: PathBuf,
    bin: PathBuf,
    home: PathBuf,
    log: PathBuf,
    held: PathBuf,
    hang: PathBuf,
    real_path: String,
    /// How many bytes of the call log [`Fixture::calls`] has taken.
    taken: std::cell::Cell<usize>,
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
        let (scratch, _) = Scratch::for_socket(&format!("pdoor-{name}"), "d/d.sock");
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
        let hang = base.join("hang");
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
above=$(for f in /proc/$grand/fd/*; do n=${{f##*/}}; [ "$n" -gt 2 ] && readlink "$f"; done 2>/dev/null | tr '\n' ' ')
printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "${{{MARKER}-unset}}" "$PPID" "$grand" "$targets" "$*" "$$" "$above" >> '{log}'
[ -e '{hang}' ] && exec sleep 60
exec '{real}' "$@"
"#,
            log = log.display(),
            hang = hang.display(),
            real = real.trim()
        );
        program(&bin.join("git"), &script);
        Self {
            base,
            root,
            bin,
            home,
            log,
            held,
            hang,
            real_path,
            taken: std::cell::Cell::new(0),
            _scratch: scratch,
        }
    }

    /// Every Git started from now on sleeps for a minute (`true`), or runs (`false`).
    fn set_hang(&self, on: bool) {
        if on {
            std::fs::write(&self.hang, b"").unwrap();
        } else {
            let _ = std::fs::remove_file(&self.hang);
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
        let (child, pid) = self.spawn(args, extra, input, hold, false);
        (child.wait_with_output().unwrap(), pid)
    }

    /// [`Fixture::run`]'s start, without the wait: the child (its input written and closed) and
    /// its process id; with `group`, the child leads a process group of its own (as a terminal's
    /// foreground job does).
    fn spawn(
        &self,
        args: &[&str],
        extra: &[(&str, &str)],
        input: &str,
        hold: Option<&Path>,
        group: bool,
    ) -> (std::process::Child, u32) {
        use std::os::unix::process::CommandExt as _;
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
        if group {
            command.process_group(0);
        }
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
        (child, pid)
    }

    /// The recording `git`'s whole lines since the last call, taken. The log is never removed
    /// (ruling 5, A3.4: a read followed by a removal lost a line a Git appended between the two,
    /// and a member then waited for a Git that had started): what was taken is remembered by
    /// its length, and a line not yet ended is left for the next call.
    fn calls(&self) -> Vec<Vec<String>> {
        let text = std::fs::read_to_string(&self.log).unwrap_or_default();
        let new = text.get(self.taken.get()..).unwrap_or_default();
        let whole = new.rfind('\n').map_or(0, |end| end + 1);
        self.taken.set(self.taken.get() + whole);
        new[..whole]
            .lines()
            .map(|line| line.split('\t').map(str::to_owned).collect())
            .collect()
    }
}

/// Engine surfaces: a stray marker refuses with line C4 alone, nothing on standard output, exit
/// 3, and no Git starts.
#[test]
fn a_stray_marker_refuses_every_engine_surface_before_any_program() {
    let f = Fixture::new("stray-engine");
    let socket = f.home.join("d");
    for args in [
        vec!["--git-working-tree"],
        vec!["rpc"],
        vec!["mcp"],
        vec!["daemon", "start", "--socket", socket.to_str().unwrap()],
        vec!["agent", "check"],
        vec!["deploy", "doctor"],
        vec!["bench", "--quick", "--workload", "rank_long_line"],
        // (row D62-DIAG: these three ask `git version`)
        vec!["doctor"],
        vec!["agent", "doctor"],
        vec!["agent", "doctor", "--json"],
        vec!["agent", "setup", "--client", "claude", "--hooks"],
        vec!["agent", "setup", "--client", "codex"],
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
    let socket = f.home.join("d");
    for args in [
        vec!["--version"],
        vec!["schema", "exit-codes"],
        vec!["council", "example"],
        vec!["daemon", "path", "--socket", socket.to_str().unwrap()],
        vec!["agent", "setup", "--client", "claude", "--json"],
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

/// Row D62-DIAG (KI-516): the three diagnostics that ask `git version` pass the same door. With
/// descriptor 7 open across `exec` each restarts once and answers as without it; its one Git holds
/// no descriptor of the caller's and no marker, and is started by the restarted controller.
#[test]
fn the_git_diagnostics_restart_once_and_hand_git_no_descriptor() {
    deep_diff_forge_testkit::clean_rerun!(
        the_git_diagnostics_restart_once_and_hand_git_no_descriptor
    );
    let f = Fixture::new("diagnostics");
    let held = f.held.to_str().unwrap().to_owned();
    for args in [
        vec!["doctor"],
        vec!["agent", "doctor"],
        vec!["agent", "doctor", "--json"],
        vec!["agent", "setup", "--client", "claude", "--hooks"],
        vec!["agent", "setup", "--client", "codex"],
    ] {
        let (clean, clean_pid) = f.run(&args, &[], "", None);
        let clean_calls = f.calls();
        let (dirty, dirty_pid) = f.run(&args, &[], "", Some(&f.held));
        let dirty_calls = f.calls();
        assert_eq!(clean.status.code(), Some(0), "{args:?}: {clean:?}");
        assert_eq!(dirty.status.code(), clean.status.code(), "{args:?}");
        assert_eq!(dirty.stdout, clean.stdout, "{args:?}");
        assert_eq!(dirty.stderr, clean.stderr, "{args:?}");
        assert_eq!(
            (clean_calls.len(), dirty_calls.len()),
            (1, 1),
            "{args:?}: one Git each: {clean_calls:?} {dirty_calls:?}"
        );
        let (clean, dirty) = (&clean_calls[0], &dirty_calls[0]);
        assert_eq!(clean[1], clean_pid.to_string(), "{args:?}: {clean:?}");
        for call in [clean, dirty] {
            assert!(call[4].ends_with("version"), "{args:?}: {call:?}");
            assert_eq!(call[0], "unset", "the marker reached Git: {call:?}");
        }
        assert!(
            !dirty[3].contains(&held),
            "{args:?}: Git held the caller's descriptor: {dirty:?}"
        );
        assert_ne!(
            dirty[1],
            dirty_pid.to_string(),
            "{args:?}: the first controller started Git: {dirty:?}"
        );
        assert_eq!(dirty[2], dirty_pid.to_string(), "one restart: {dirty:?}");
    }
}

/// Ruling 5, the manifest row of `envelope`'s start (reviewer M1, Vesper's answer 8, section 1):
/// `envelope` passes the door, so with descriptor 7 open across `exec` it restarts before it
/// starts the wrapped command. The wrapped command's own Git and that Git's grandparent (the
/// restarted `envelope`, which started the wrapped command) hold no descriptor of the caller's;
/// the answer is a run's without one. The plant that makes `envelope` child-free in the door's
/// table leaves the wrapped command's own door to restart, so Git alone would still be clean:
/// the grandparent's descriptors are what fall.
#[test]
fn the_envelope_starts_its_command_without_a_handed_descriptor() {
    deep_diff_forge_testkit::clean_rerun!(
        the_envelope_starts_its_command_without_a_handed_descriptor
    );
    let f = Fixture::new("envelope");
    let held = f.held.to_str().unwrap().to_owned();
    let args = ["envelope", "--", "--git-working-tree", "--json"];
    let (clean, _) = f.run(&args, &[], "", None);
    let clean_calls = f.calls();
    let (dirty, dirty_pid) = f.run(&args, &[], "", Some(&f.held));
    let dirty_calls = f.calls();
    assert_eq!(
        clean.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&clean.stderr)
    );
    assert_eq!(dirty.status.code(), clean.status.code());
    assert_eq!(dirty.stderr, clean.stderr);
    assert!(!dirty_calls.is_empty() && dirty_calls.len() == clean_calls.len());
    for call in &dirty_calls {
        assert_eq!(call[0], "unset", "the marker reached Git: {call:?}");
        assert!(
            !call[3].contains(&held),
            "Git held the caller's descriptor: {call:?}"
        );
        assert!(
            !call[6].contains(&held),
            "the process that started the wrapped command held the caller's descriptor: {call:?}"
        );
        assert_ne!(
            call[2],
            dirty_pid.to_string(),
            "the first envelope started the wrapped command: {call:?}"
        );
    }
}

/// The programs a child-free form must not start, each a recording stand-in first on `PATH`:
/// every child class the product starts today (Git is the fixture's recorder).
const CHILD_CLASSES: [&str; 8] = [
    "forge-warden",
    "podman",
    "tuicr",
    "codex",
    "claude",
    "sh",
    "bash",
    "cargo",
];

/// The words of the door's `CHILD_FREE` table that [`child_free_forms`] runs with no argument
/// (their bodies need none).
const BARE_WORDS: [&str; 15] = [
    "--help",
    "-h",
    "help",
    "--version",
    "-V",
    "version",
    "--self-test",
    "self-test",
    "learn",
    "--stdin-patch",
    "schema",
    "claude-code-contract",
    "chain-contract",
    "cluster-contract",
    "loom-contract",
];

/// The mark [`child_free_forms`] puts after a table word it does not know.
const UNKNOWN: &str = "\u{0}unknown";

/// The string list `name` of `src/door.rs` (`pub(crate) const NAME: &[&str] = &[…];`).
fn door_list(name: &str) -> Vec<String> {
    let door = include_str!("../src/door.rs");
    let start = door
        .find(&format!("pub(crate) const {name}: &[&str] = &["))
        .unwrap_or_else(|| panic!("{name} is not in src/door.rs"));
    let body = &door[start..];
    let body = &body[body.find("= &[").unwrap() + 4..body.find("];").unwrap()];
    body.split(',')
        .map(|word| word.trim().trim_matches('"').to_owned())
        .filter(|word| !word.is_empty())
        .collect()
}

/// The forms [`every_child_free_form_starts_no_program_with_a_handed_descriptor`] drives, with
/// the patch it gives each on standard input (the fixture's work-tree change).
fn child_free_forms(f: &Fixture) -> (Vec<Vec<String>>, String) {
    let patch_file = f.base.join("change.diff");
    let findings = f.base.join("findings.json");
    let empty = f.base.join("empty");
    let rankers = f.base.join("rankers");
    std::fs::create_dir(&empty).unwrap();
    std::fs::create_dir(&rankers).unwrap();
    std::fs::write(&findings, "[]\n").unwrap();
    let patch = String::from_utf8(
        Command::new("git")
            .current_dir(&f.root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["diff"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    std::fs::write(&patch_file, &patch).unwrap();
    let socket = f.home.join("d");
    let text = |p: &Path| p.to_str().unwrap().to_owned();
    // Each command word of the door's table, with the arguments that run its body.
    let word_forms: Vec<(String, Vec<String>)> = door_list("CHILD_FREE")
        .into_iter()
        .map(|word| {
            let rest: Vec<String> = match word.as_str() {
                "findings" => vec!["verify".into(), "--findings".into(), text(&findings)],
                "eval" => vec!["--corpus".into(), text(&empty)],
                "analyze" => vec![text(&patch_file), text(&empty), text(&empty)],
                "semantic" | "highlight" => vec!["a.rs".into()],
                "structural" => vec!["a.rs".into(), "a.rs".into()],
                "review" => vec!["--probe".into()],
                "explain" => vec!["3".into()],
                word if BARE_WORDS.contains(&word) => Vec::new(),
                // A word this member does not know runs bare and is named by the member.
                _ => vec![UNKNOWN.to_owned()],
            };
            (word, rest)
        })
        .collect();
    let mut forms: Vec<Vec<String>> = vec![Vec::new()];
    for (word, rest) in word_forms {
        forms.push(std::iter::once(word).chain(rest).collect());
    }
    for sub in door_list("DAEMON_CHILD_FREE") {
        forms.push(vec!["daemon".into(), sub, "--socket".into(), text(&socket)]);
    }
    for sub in door_list("DEPLOY_CHILD_FREE") {
        forms.push(vec!["deploy".into(), sub]);
    }
    for word in ["chain", "cluster", "loom"] {
        forms.push(vec![word.into()]);
    }
    for council in [
        &["council"][..],
        &["council", "--help"],
        &["council", "help"],
        &["council", "example"],
        &["council", "review", "--help"],
    ] {
        forms.push(council.iter().map(|word| (*word).to_owned()).collect());
    }
    forms.push(vec![
        "agent".into(),
        "setup".into(),
        "--client".into(),
        "claude".into(),
        "--json".into(),
    ]);
    forms.push(vec![
        "agent".into(),
        "hook".into(),
        "seal-rankers".into(),
        "--ranker-dir".into(),
        text(&rankers),
    ]);
    (forms, patch)
}

/// Reviewer M1, layer 1 (Vesper's answer 3, section 4, on lane PDOOR; ruling 5): every form the
/// door's classifier calls child-free, derived from its tables in `src/door.rs` (the command
/// words, the `daemon` and `deploy` subcommands) and from its fixed forms (no command, the
/// withdrawn words, `council` help and `example`, `agent setup --json`, the stop hook's seal
/// helper), runs with descriptor 7 open across `exec` (an
/// identity-bound file) and a recording stand-in first on `PATH` for every child class
/// ([`CHILD_CLASSES`] and the fixture's Git): every recorder's count is zero. Each form is given
/// the arguments that run its body (the member says which forms only reach their usage words).
/// A command word added to a table without a form here fails the member.
#[test]
fn every_child_free_form_starts_no_program_with_a_handed_descriptor() {
    deep_diff_forge_testkit::clean_rerun!(
        every_child_free_form_starts_no_program_with_a_handed_descriptor
    );
    let f = Fixture::new("child-free");
    let recorded = f.base.join("recorded.log");
    for name in CHILD_CLASSES {
        program(
            &f.bin.join(name),
            &format!(
                "#!/bin/sh\nprintf '%s\\t%s\\n' '{name}' \"$*\" >> '{log}'\nexit 0\n",
                log = recorded.display()
            ),
        );
    }
    let (forms, patch) = child_free_forms(&f);
    let mut started = Vec::new();
    let mut unknown = Vec::new();
    for form in &forms {
        let mut args: Vec<&str> = form.iter().map(String::as_str).collect();
        if args.last() == Some(&UNKNOWN) {
            args.pop();
            unknown.push(args[0].to_owned());
        }
        let (out, _) = f.run(&args, &[], &patch, Some(&f.held));
        let git = f.calls();
        let others = std::fs::read_to_string(&recorded).unwrap_or_default();
        let _ = std::fs::remove_file(&recorded);
        if !git.is_empty() || !others.is_empty() {
            started.push(format!(
                "{form:?} (exit {:?}): git {git:?}; others {others:?}",
                out.status.code()
            ));
        }
    }
    assert!(
        started.is_empty(),
        "a child-free form started a program: {started:#?}"
    );
    assert!(
        unknown.is_empty(),
        "door.rs's CHILD_FREE has words this member gives no form: {unknown:?}"
    );
    // The control: the recorders record (a doored form through the same fixture).
    let (_, _) = f.run(&["--git-working-tree"], &[], "", Some(&f.held));
    assert!(
        !f.calls().is_empty(),
        "the recording Git recorded nothing for a doored form"
    );
}

// ---- Lane PDOOR's per-surface matrix (Vesper's answer 0 on the lane's plan, sections 3, 8 and
// 10, notes 3 and 4; ruling 0, section 2.3: her stop rule holds every member below).

/// How long a process this file stops may take to be gone: the restarted controller of a
/// controller that ended (by `pdeathsig`, or by the same signal), and a Git a stopped command left.
const GONE_WITHIN: std::time::Duration = std::time::Duration::from_secs(5);

/// `pid` has ended: no such process, or a zombie no one has reaped yet.
fn gone(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).map_or(true, |stat| {
        stat.rsplit_once(") ")
            .is_some_and(|(_, rest)| rest.starts_with('Z'))
    })
}

/// Poll `done` every 10 ms until it is true or `within` has passed; whether it became true.
fn until(within: std::time::Duration, mut done: impl FnMut() -> bool) -> bool {
    let end = std::time::Instant::now() + within;
    loop {
        if done() {
            return true;
        }
        if std::time::Instant::now() >= end {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// The child's end within `within`, else `None` (it is then killed and reaped).
fn ended(
    child: &mut std::process::Child,
    within: std::time::Duration,
) -> Option<std::process::ExitStatus> {
    let mut status = None;
    until(within, || {
        status = child.try_wait().unwrap();
        status.is_some()
    });
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    status
}

/// The direct children of `pid`.
fn children_of(pid: u32) -> Vec<u32> {
    std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
        .unwrap_or_default()
        .split_whitespace()
        .map(|n| n.parse().unwrap())
        .collect()
}

/// Every descriptor target of `pid`.
fn targets_of(pid: u32) -> Vec<String> {
    std::fs::read_dir(format!("/proc/{pid}/fd"))
        .map(|entries| {
            entries
                .filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
                .map(|target| target.to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// Send `signal` to `pid`, or to its process group with `group`.
fn signal(pid: u32, signal: nix::sys::signal::Signal, group: bool) {
    let pid = nix::unistd::Pid::from_raw(i32::try_from(pid).unwrap());
    let sent = if group {
        nix::sys::signal::killpg(pid, signal)
    } else {
        nix::sys::signal::kill(pid, signal)
    };
    sent.unwrap();
}

/// What one stopped run left: the signal the caller saw, and whether the restarted controller (in
/// a run with a held descriptor) and the hung Git were still alive [`GONE_WITHIN`] later.
#[derive(Debug, PartialEq, Eq)]
struct Left {
    by: Option<i32>,
    restarted_alive: bool,
    git_alive: bool,
}

/// Start `args` (with descriptor 7 held across `exec` when `hold`), wait for its first Git, which
/// hangs; then `stop` it (given the first controller's process id and the restarted
/// controller's, the Git's parent, when there is one) and read what is left. The Git is killed
/// afterwards.
fn stopped(
    f: &Fixture,
    args: &[&str],
    input: &str,
    hold: bool,
    group: bool,
    stop: impl FnOnce(u32, Option<u32>),
) -> Left {
    use std::os::unix::process::ExitStatusExt as _;
    f.set_hang(true);
    let _ = f.calls();
    let (mut child, pid) = f.spawn(args, &[], input, hold.then_some(f.held.as_path()), group);
    let mut first = None;
    assert!(
        until(std::time::Duration::from_secs(30), || {
            first = f.calls().into_iter().next();
            first.is_some()
        }),
        "{args:?}: no Git started"
    );
    let call = first.unwrap();
    let parent: u32 = call[1].parse().unwrap();
    let git: u32 = call[5].parse().unwrap();
    let restarted = (parent != pid).then_some(parent);
    assert_eq!(
        restarted.is_some(),
        hold,
        "{args:?}: the Git's parent {call:?}"
    );
    stop(pid, restarted);
    let status = ended(&mut child, std::time::Duration::from_secs(10))
        .unwrap_or_else(|| panic!("{args:?}: the first controller did not end"));
    let left = Left {
        by: status.signal(),
        restarted_alive: restarted.is_some_and(|r| !until(GONE_WITHIN, || gone(r))),
        git_alive: !until(GONE_WITHIN, || gone(git)),
    };
    f.set_hang(false);
    if !gone(git) {
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(i32::try_from(git).unwrap()),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
    if let Some(r) = restarted.filter(|r| !gone(*r)) {
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(i32::try_from(r).unwrap()),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
    left
}

/// A comparison of one way of stopping with and without a restart, kept as regression evidence
/// (ruling 5, A0; Vesper's answer 5: a base/current equivalence "may remain as regression
/// evidence, but cannot replace the absolute no-survivor assertion"): the run with a held
/// descriptor ends as the run without one did (the same signal); its restarted controller is gone
/// within [`GONE_WITHIN`]; and its Git is left alive only where the run without a restart left its
/// own Git alive. It does not assert that no Git outlives the stop: register KI-465 (a stopped
/// command's Git and its descendants can outlive it, in both runs) is open. Each run's observation
/// is recorded as a `PDOOR-OBSERVED` line.
fn compared_with_a_run_without_a_restart(
    name: &str,
    args: &[&str],
    input: impl Fn(&Fixture) -> String,
    group: bool,
    stop: impl Fn(u32, Option<u32>),
) {
    let f = Fixture::new(name);
    let input = input(&f);
    let clean = stopped(&f, args, &input, false, group, &stop);
    let dirty = stopped(&f, args, &input, true, group, &stop);
    assert!(
        !dirty.restarted_alive,
        "{name}: the restarted controller survived: {dirty:?}"
    );
    assert_eq!(dirty.by, clean.by, "{name}: the caller's view of the end");
    assert!(
        !dirty.git_alive || clean.git_alive,
        "{name}: a Git outlived the stop only with the restart: {dirty:?} against {clean:?}"
    );
    deep_diff_forge_testkit::rerun::record(&format!(
        "PDOOR-OBSERVED {name}: without a restart {clean:?}; with one {dirty:?}"
    ));
}

/// A client's Stop event for the fixture's repository.
fn stop_input(f: &Fixture) -> String {
    serde_json::json!({
        "session_id": "pdoor",
        "cwd": f.root,
        "hook_event_name": "Stop",
        "stop_hook_active": false,
    })
    .to_string()
}

/// S1, a signal from the terminal (SIGINT to the foreground process group), with and without a
/// restart: regression evidence only, see [`compared_with_a_run_without_a_restart`].
#[test]
fn a_terminal_group_signal_compared_with_a_run_without_a_restart() {
    deep_diff_forge_testkit::clean_rerun!(
        a_terminal_group_signal_compared_with_a_run_without_a_restart
    );
    compared_with_a_run_without_a_restart(
        "s1-terminal",
        &["--git-working-tree"],
        |_| String::new(),
        true,
        |pid, _| signal(pid, nix::sys::signal::Signal::SIGINT, true),
    );
}

/// S1, a TERM to the first controller alone (its restarted controller gets its `pdeathsig`), with
/// and without a restart: regression evidence only, see [`compared_with_a_run_without_a_restart`].
#[test]
fn a_parent_only_term_compared_with_a_run_without_a_restart() {
    deep_diff_forge_testkit::clean_rerun!(a_parent_only_term_compared_with_a_run_without_a_restart);
    compared_with_a_run_without_a_restart(
        "s1-term",
        &["--git-working-tree"],
        |_| String::new(),
        false,
        |pid, _| signal(pid, nix::sys::signal::Signal::SIGTERM, false),
    );
}

/// S1, a client's kill of the hook it started (SIGKILL, which no handler sees; the restarted hook
/// ends by its `pdeathsig`), with and without a restart: regression evidence only, see
/// [`compared_with_a_run_without_a_restart`].
#[test]
fn a_client_s_hook_kill_compared_with_a_run_without_a_restart() {
    deep_diff_forge_testkit::clean_rerun!(
        a_client_s_hook_kill_compared_with_a_run_without_a_restart
    );
    compared_with_a_run_without_a_restart(
        "s1-hook",
        &["agent", "hook", "stop", "--client", "claude"],
        stop_input,
        false,
        |pid, _| signal(pid, nix::sys::signal::Signal::SIGKILL, false),
    );
}

/// S1, a signal the restarted controller ends by (option (ii): the first controller raises the
/// same signal), with and without a restart: regression evidence only, see
/// [`compared_with_a_run_without_a_restart`].
#[test]
fn a_signal_the_restarted_controller_ends_by_compared_with_a_run_without_a_restart() {
    deep_diff_forge_testkit::clean_rerun!(
        a_signal_the_restarted_controller_ends_by_compared_with_a_run_without_a_restart
    );
    compared_with_a_run_without_a_restart(
        "s1-child",
        &["--git-working-tree"],
        |_| String::new(),
        false,
        |pid, restarted| {
            signal(
                restarted.unwrap_or(pid),
                nix::sys::signal::Signal::SIGUSR1,
                false,
            );
        },
    );
}

/// Reviewer L1 (Vesper's answer 3 on lane PDOOR, section 4): a SIGSEGV or SIGBUS the restarted
/// controller ends by. Rust's runtime takes the first of either and restores the default, so each
/// stop sends it twice, 50 ms apart; the first controller raises it a second time after its own
/// runtime took the first raise: its caller sees the same signal as the caller of a run without a
/// restart. Regression evidence as [`compared_with_a_run_without_a_restart`] says.
fn a_runtime_signal_compared(name: &str, sent: nix::sys::signal::Signal) {
    compared_with_a_run_without_a_restart(
        name,
        &["--git-working-tree"],
        |_| String::new(),
        false,
        |pid, restarted| {
            let to = restarted.unwrap_or(pid);
            signal(to, sent, false);
            std::thread::sleep(std::time::Duration::from_millis(50));
            // Gone already (a zombie still takes it): no second one is owed.
            let _ = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(i32::try_from(to).unwrap()),
                sent,
            );
        },
    );
}

#[test]
fn a_segv_the_restarted_controller_ends_by_compared_with_a_run_without_a_restart() {
    deep_diff_forge_testkit::clean_rerun!(
        a_segv_the_restarted_controller_ends_by_compared_with_a_run_without_a_restart
    );
    a_runtime_signal_compared("l1-segv", nix::sys::signal::Signal::SIGSEGV);
}

#[test]
fn a_sigbus_the_restarted_controller_ends_by_compared_with_a_run_without_a_restart() {
    deep_diff_forge_testkit::clean_rerun!(
        a_sigbus_the_restarted_controller_ends_by_compared_with_a_run_without_a_restart
    );
    a_runtime_signal_compared("l1-bus", nix::sys::signal::Signal::SIGBUS);
}

// ---- The explicit loader on lane PDOOR's surfaces (ruling 5, A1; Vesper's answers 3, section 3,
// members 3 and 4, and 3a, section 3: a required restart through an explicit loader refuses).

/// Vesper's line C3 and reason H3 (her answer 4 on lane PDOOR's three readers, section 1).
const C3: &str = "deep-diff-forge: the command could not complete restart or supervision";
const H3: &str = "the hook could not complete restart or supervision";

/// One run of DDF from `cwd` for the loader matrix: through `prefix` (an explicit loader and its
/// options, or nothing), with `args` and `input`; with descriptor 7 open across `exec` when
/// `hold`; `private` first on `PATH`, then the fixture's recording Git.
fn loader_run(
    f: &Fixture,
    cwd: &Path,
    private: &Path,
    prefix: &[String],
    args: &[&str],
    input: &str,
    hold: bool,
) -> Output {
    let mut command = if hold {
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", "exec 7<\"$1\"; shift; exec \"$@\"", "sh"])
            .arg(&f.held)
            .args(prefix)
            .arg(BIN);
        command
    } else if let Some((first, rest)) = prefix.split_first() {
        let mut command = Command::new(first);
        command.args(rest).arg(BIN);
        command
    } else {
        Command::new(BIN)
    };
    let mut child = command
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", &f.home)
        .env(
            "PATH",
            format!("{}:{}:{}", private.display(), f.bin.display(), f.real_path),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::Write as _;
        let mut stdin = child.stdin.take().unwrap();
        let _ = stdin.write_all(input.as_bytes());
    }
    child.wait_with_output().unwrap()
}

/// What a refused loader case must show on `surface`: the engine's C3 alone on standard error,
/// nothing on standard output, exit 3; or the hook's Stop document with reason H3, exit 0.
fn loader_refused(case: &str, out: &Output, hook: bool) {
    if hook {
        assert_eq!(out.status.code(), Some(0), "{case}: the exit status");
        let said: serde_json::Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{case}: {e}: {:?}", String::from_utf8_lossy(&out.stdout)));
        assert_eq!(
            said,
            serde_json::json!({ "systemMessage": format!("deep-diff-forge: UNJUDGED. The stop hook did not run: {H3}. Nothing was judged; that is not a pass.") }),
            "{case}: the hook's document"
        );
    } else {
        assert_eq!(out.status.code(), Some(3), "{case}: the exit status");
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            format!("{C3}\n"),
            "{case}: standard error"
        );
        assert!(out.stdout.is_empty(), "{case}: standard output");
    }
}

/// Ruling 5, A1 (Vesper's answer 3, section 3, members 3 and 4; answer 3a, section 3): DDF run
/// through its own program interpreter as an explicit loader, by a caller that holds descriptor 7
/// open across `exec`, refuses on each of lane PDOOR's surfaces before any program: the one-shot
/// file pair (`LOADER DDF OLD NEW`, OLD an executable canary), `rpc`, `mcp`, `daemon start`,
/// `agent check` and the Stop hook give C3 (the hook its document with H3), start no Git and
/// execute no canary; canaries named `deep-diff-forge` and the first positional token stand in the
/// working directory and in a private directory first on `PATH` (also the loader's library
/// directory in the `--library-path` case). The file pair refuses the same way with
/// `--library-path DIR`, `--preload libc.so.6` and `--argv0 rpc`. Without the descriptor each
/// loader run answers as the direct run does (the daemon: it listens, and `daemon stop` ends it);
/// the direct run with the descriptor restarts once and answers as without it (the file pair).
/// One `PDOOR-L-RECORD` line per case.
#[test]
fn an_explicit_loader_run_refuses_a_required_restart_on_every_surface() {
    deep_diff_forge_testkit::clean_rerun!(
        an_explicit_loader_run_refuses_a_required_restart_on_every_surface
    );
    let program = PathBuf::from(BIN);
    let Some(loader) = deep_diff_forge_testkit::interpreter(&program) else {
        deep_diff_forge_testkit::rerun::record(&format!(
            "PDOOR-L-RECORD case=all interpreter=none arch={} exit=not-run",
            std::env::consts::ARCH
        ));
        return;
    };
    let loader = loader.to_str().unwrap().to_owned();
    let help = Command::new(&loader)
        .arg("--help")
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .unwrap_or_default();
    let f = Fixture::new("loader");
    let (cwd, private) = (f.base.join("canary-cwd"), f.base.join("canary-private"));
    for dir in [&cwd, &private] {
        std::fs::create_dir(dir).unwrap();
        for name in ["deep-diff-forge", "rpc", "mcp", "daemon", "agent", "old"] {
            let _ = deep_diff_forge_testkit::place_canary(dir, name);
        }
    }
    std::fs::write(cwd.join("new"), b"another file\n").unwrap();
    let socket = f.base.join("d").join("d.sock");
    let stop = stop_input(&f);
    let surfaces: [(&str, Vec<&str>, &str, bool); 6] = [
        ("file-pair", vec!["./old", "./new"], "", false),
        ("rpc", vec!["rpc"], "", false),
        ("mcp", vec!["mcp"], "", false),
        (
            "daemon",
            vec![
                "daemon",
                "start",
                "--foreground",
                "--socket",
                socket.to_str().unwrap(),
            ],
            "",
            false,
        ),
        ("agent-check", vec!["agent", "check"], "", false),
        (
            "hook-stop",
            vec!["agent", "hook", "stop", "--client", "claude"],
            &stop,
            true,
        ),
    ];
    let record = |case: &str, out: &Output| loader_record(&loader, case, out);
    let plain = [loader.clone()];
    let _ = f.calls();
    for (name, args, input, hook) in &surfaces {
        let case = format!("{name}/loader-dirty");
        let out = loader_run(&f, &cwd, &private, &plain, args, input, true);
        record(&case, &out);
        loader_refused(&case, &out, *hook);
        assert!(f.calls().is_empty(), "{case}: a Git started");
        let started = deep_diff_forge_testkit::canaries_started(&[&cwd, &private]);
        assert!(
            started.is_empty(),
            "{case}: a canary was executed: {started:?}"
        );
        assert!(!socket.exists(), "{case}: the daemon made its socket");
    }
    loader_option_cases(&f, &loader, &help, &cwd, &private);
    loader_clean_controls(&f, &loader, &cwd, &private, &surfaces);
    let direct_dirty = loader_run(&f, &cwd, &private, &[], &["./old", "./new"], "", true);
    let direct_clean = loader_run(&f, &cwd, &private, &[], &["./old", "./new"], "", false);
    record("file-pair/direct-dirty", &direct_dirty);
    assert_eq!(
        (
            direct_dirty.status.code(),
            &direct_dirty.stdout,
            &direct_dirty.stderr
        ),
        (
            direct_clean.status.code(),
            &direct_clean.stdout,
            &direct_clean.stderr
        ),
        "the direct run with the descriptor restarts and answers as without it"
    );
    let started = deep_diff_forge_testkit::canaries_started(&[&cwd, &private]);
    assert!(
        started.is_empty(),
        "the controls: a canary was executed: {started:?}"
    );
    loader_daemon_control(&f, &loader, &cwd, &socket);
}

/// One `PDOOR-L-RECORD` line: the case, the interpreter, the architecture and the exit.
fn loader_record(loader: &str, case: &str, out: &Output) {
    deep_diff_forge_testkit::rerun::record(&format!(
        "PDOOR-L-RECORD case={case} interpreter={loader} arch={} exit={:?}",
        std::env::consts::ARCH,
        out.status.code()
    ));
}

/// The explicit-loader member's file pair with each loader option, the descriptor handed: C3,
/// no canary. An option the loader does not list in its `--help` is recorded as not run.
fn loader_option_cases(f: &Fixture, loader: &str, help: &str, cwd: &Path, private: &Path) {
    let loader = loader.to_owned();
    let options: [(&str, Vec<String>); 3] = [
        (
            "--library-path",
            vec![
                loader.clone(),
                "--library-path".into(),
                private.to_str().unwrap().into(),
            ],
        ),
        (
            "--preload",
            vec![loader.clone(), "--preload".into(), "libc.so.6".into()],
        ),
        (
            "--argv0",
            vec![loader.clone(), "--argv0".into(), "rpc".into()],
        ),
    ];
    for (option, prefix) in &options {
        let case = format!("file-pair/loader{option}-dirty");
        if !help.contains(option) {
            deep_diff_forge_testkit::rerun::record(&format!(
                "PDOOR-L-RECORD case={case} interpreter={loader} arch={} exit=not-run (no {option})",
                std::env::consts::ARCH
            ));
            continue;
        }
        let out = loader_run(f, cwd, private, prefix, &["./old", "./new"], "", true);
        loader_record(&loader, &case, &out);
        loader_refused(&case, &out, false);
        let started = deep_diff_forge_testkit::canaries_started(&[cwd, private]);
        assert!(
            started.is_empty(),
            "{case}: a canary was executed: {started:?}"
        );
    }
}

/// The explicit-loader member's controls: without the descriptor each loader run answers as the
/// direct run (the daemon apart: [`loader_daemon_control`]).
fn loader_clean_controls(
    f: &Fixture,
    loader: &str,
    cwd: &Path,
    private: &Path,
    surfaces: &[(&str, Vec<&str>, &str, bool)],
) {
    let plain = [loader.to_owned()];
    for (name, args, input, _) in surfaces.iter().filter(|(name, ..)| *name != "daemon") {
        let direct = loader_run(f, cwd, private, &[], args, input, false);
        let _ = f.calls();
        let via = loader_run(f, cwd, private, &plain, args, input, false);
        let _ = f.calls();
        loader_record(loader, &format!("{name}/loader-clean"), &via);
        // The hook names the program it runs as (the loader, under it) in its advice.
        let named = std::fs::canonicalize(loader).unwrap();
        let as_direct =
            |bytes: &[u8]| String::from_utf8_lossy(bytes).replace(named.to_str().unwrap(), BIN);
        assert_eq!(
            (
                via.status.code(),
                as_direct(&via.stdout),
                as_direct(&via.stderr)
            ),
            (
                direct.status.code(),
                as_direct(&direct.stdout),
                as_direct(&direct.stderr)
            ),
            "{name}: the loader run without a descriptor answers as the direct run"
        );
    }
}

/// The explicit-loader member's daemon control: through the loader without a descriptor the
/// daemon listens, and `daemon stop` ends it with exit 0.
fn loader_daemon_control(f: &Fixture, loader: &str, cwd: &Path, socket: &Path) {
    let (mut child, _) = {
        let mut command = Command::new(loader);
        command
            .arg(BIN)
            .args([
                "daemon",
                "start",
                "--foreground",
                "--socket",
                socket.to_str().unwrap(),
            ])
            .current_dir(cwd)
            .env_clear()
            .env("HOME", &f.home)
            .env("PATH", format!("{}:{}", f.bin.display(), f.real_path))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = command.spawn().unwrap();
        let pid = child.id();
        (child, pid)
    };
    let listened = until(std::time::Duration::from_secs(30), || {
        std::os::unix::net::UnixStream::connect(socket).is_ok()
    });
    let stopped = Command::new(BIN)
        .args(["daemon", "stop", "--socket", socket.to_str().unwrap()])
        .env_clear()
        .env("HOME", &f.home)
        .env("PATH", &f.real_path)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let status = ended(&mut child, std::time::Duration::from_secs(20));
    assert!(listened, "daemon/loader-clean: it did not listen");
    assert_eq!(
        stopped.status.code(),
        Some(0),
        "daemon/loader-clean: the stop"
    );
    assert_eq!(
        status.and_then(|s| s.code()),
        Some(0),
        "daemon/loader-clean: its end"
    );
}

/// The daemon's two controllers (her answer 0, section 10, note 3): the first one, `pid`, has one
/// child, one thread, the caller's descriptor `held` and neither a listener nor the lock `lock`;
/// its child, the restarted controller (returned), holds the lock and a listener and not `held`.
fn daemon_controllers(pid: u32, held: &Path, lock: &Path) -> u32 {
    let restarted = children_of(pid);
    assert_eq!(
        restarted.len(),
        1,
        "the first controller's children: {restarted:?}"
    );
    let restarted = restarted[0];
    let tasks = std::fs::read_dir(format!("/proc/{pid}/task"))
        .unwrap()
        .count();
    assert_eq!(tasks, 1, "the first controller's threads");
    let (held, lock) = (held.to_str().unwrap(), lock.to_str().unwrap());
    let first = targets_of(pid);
    assert!(first.iter().any(|t| t == held), "(control) {first:?}");
    assert!(
        !first.iter().any(|t| t.starts_with("socket:") || t == lock),
        "the first controller holds a listener or a lock: {first:?}"
    );
    let own = targets_of(restarted);
    assert!(
        own.iter().any(|t| t == lock),
        "the restarted controller's lock: {own:?}"
    );
    assert!(own.iter().any(|t| t.starts_with("socket:")), "{own:?}");
    assert!(
        !own.iter().any(|t| t == held),
        "the held descriptor reached it: {own:?}"
    );
    restarted
}

/// Six clients at once (the daemon serves eight connections), each on one connection of its
/// own, four `review.change` requests each, to the daemon at `socket`: the answers.
fn concurrent_reviews(socket: &Path, root: &Path) -> Vec<serde_json::Value> {
    use std::io::{BufRead as _, Write as _};
    std::thread::scope(|scope| {
        let asks: Vec<_> = (0..6)
            .map(|n| {
                scope.spawn(move || {
                    let mut stream = std::os::unix::net::UnixStream::connect(socket).unwrap();
                    let mut answers = std::io::BufReader::new(stream.try_clone().unwrap());
                    (0..4)
                        .map(|k| {
                            let request = serde_json::json!({"jsonrpc": "2.0", "id": n * 10 + k, "method": "review.change", "params": {"repo": root, "selection": "working_tree"}});
                            writeln!(stream, "{request}").unwrap();
                            let mut line = String::new();
                            answers.read_line(&mut line).unwrap();
                            serde_json::from_str::<serde_json::Value>(&line)
                                .unwrap_or_else(|e| panic!("{e}: {line:?}"))
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        asks.into_iter()
            .flat_map(|ask| ask.join().unwrap())
            .collect()
    })
}

/// One request line to the daemon at `socket` and its answer.
fn ask_daemon(socket: &Path, request: &serde_json::Value) -> serde_json::Value {
    use std::io::{BufRead as _, Write as _};
    let mut stream = std::os::unix::net::UnixStream::connect(socket).unwrap();
    writeln!(stream, "{request}").unwrap();
    let mut line = String::new();
    std::io::BufReader::new(stream)
        .read_line(&mut line)
        .unwrap();
    serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"))
}

/// The daemon behind the door (her answer 0, section 10, note 3; S1, daemon stop; her answer 1,
/// C5): started with a held descriptor, the first controller makes no lock, listener or thread and
/// starts nothing but the restarted controller, which holds the lock and the listener and reports
/// its own process id; repeated and concurrent requests that start Git answer (the library
/// boundaries read in the concurrent mode beside the daemon's threads); `daemon stop` ends both
/// controllers with the restarted one's exit code, and each Git the answered requests started has
/// ended (they had finished; a Git a stop interrupts is register KI-465, which this member does
/// not decide).
#[test]
fn the_daemon_runs_in_its_restarted_controller_and_daemon_stop_ends_both() {
    deep_diff_forge_testkit::clean_rerun!(
        the_daemon_runs_in_its_restarted_controller_and_daemon_stop_ends_both
    );
    let f = Fixture::new("daemon");
    let socket = f.base.join("d").join("d.sock");
    let lock = f.base.join("d").join("d.sock.lock");
    let held = f.held.to_str().unwrap();
    let (mut child, pid) = f.spawn(
        &[
            "daemon",
            "start",
            "--foreground",
            "--socket",
            socket.to_str().unwrap(),
            "--allow-repo",
            f.root.to_str().unwrap(),
        ],
        &[],
        "",
        Some(&f.held),
        false,
    );
    assert!(
        until(std::time::Duration::from_secs(30), || {
            std::os::unix::net::UnixStream::connect(&socket).is_ok()
        }),
        "the daemon did not listen"
    );
    let restarted = daemon_controllers(pid, &f.held, &lock);
    for id in 1..=2 {
        let health = ask_daemon(
            &socket,
            &serde_json::json!({"id": id, "method": "daemon.health"}),
        );
        assert_eq!(
            health["result"]["pid"].as_u64(),
            Some(u64::from(restarted)),
            "{health}"
        );
    }
    let _ = f.calls();
    let answers = concurrent_reviews(&socket, &f.root);
    assert_eq!(answers.len(), 24);
    for answer in &answers {
        assert!(
            answer.get("error").is_none(),
            "a concurrent request: {answer}"
        );
    }
    let calls = f.calls();
    assert!(!calls.is_empty(), "(control) the requests started Git");
    for call in &calls {
        assert_eq!(call[1], restarted.to_string(), "a Git's parent: {call:?}");
        assert_eq!(call[0], "unset", "the marker reached Git: {call:?}");
        assert!(
            !call[3].contains(held),
            "Git held the caller's descriptor: {call:?}"
        );
    }
    let stop = Command::new(BIN)
        .args(["daemon", "stop", "--socket", socket.to_str().unwrap()])
        .env_clear()
        .env("HOME", &f.home)
        .env("PATH", &f.real_path)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(
        stop.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&stop.stderr)
    );
    let status = ended(&mut child, std::time::Duration::from_secs(20))
        .expect("the first controller did not end after the stop");
    assert_eq!(status.code(), Some(0), "the first controller's end");
    assert!(
        until(GONE_WITHIN, || gone(restarted)),
        "the restarted controller"
    );
    for call in &calls {
        let git: u32 = call[5].parse().unwrap();
        assert!(
            until(GONE_WITHIN, || gone(git)),
            "a finished request's Git is still there: {call:?}"
        );
    }
}

/// The hooks behind the door (her answer 0, section 10, note 4): with a held descriptor, each
/// event's document and exit code are those of a run without one in the same state (so the first
/// controller read none of the event: the restarted one read all of it), the state the run leaves
/// in the home is the same, and every Git runs one process further from the caller, without the
/// marker or the descriptor.
#[test]
fn a_restarted_hook_answers_and_records_as_a_clean_one() {
    deep_diff_forge_testkit::clean_rerun!(a_restarted_hook_answers_and_records_as_a_clean_one);
    let f = Fixture::new("hook");
    let held = f.held.to_str().unwrap().to_owned();
    let start = serde_json::json!({
        "session_id": "pdoor",
        "cwd": f.root,
        "hook_event_name": "SessionStart",
        "source": "startup",
    })
    .to_string();
    let stop = stop_input(&f);
    let mut runs = Vec::new();
    for hold in [None, Some(f.held.as_path())] {
        let _ = std::fs::remove_dir_all(&f.home);
        std::fs::create_dir(&f.home).unwrap();
        fresh_repository(&f.root);
        let _ = f.calls();
        let mut said = Vec::new();
        let mut pids = Vec::new();
        for (event, input) in [("session-start", &start), ("stop", &stop)] {
            let (out, pid) = f.run(
                &["agent", "hook", event, "--client", "claude"],
                &[],
                input,
                hold,
            );
            said.push((
                event,
                out.status.code(),
                String::from_utf8_lossy(&out.stdout).into_owned(),
                String::from_utf8_lossy(&out.stderr).into_owned(),
            ));
            pids.push(pid);
        }
        runs.push((said, tree(&f.home), f.calls(), pids));
    }
    let (clean, dirty) = (&runs[0], &runs[1]);
    assert_eq!(dirty.0, clean.0, "the hooks' documents and exit codes");
    assert_eq!(dirty.1, clean.1, "the state the hooks left");
    assert!(!dirty.2.is_empty(), "(control) the hooks started Git");
    for call in &dirty.2 {
        assert_eq!(call[0], "unset", "the marker reached Git: {call:?}");
        assert!(
            !call[3].contains(&held),
            "Git held the caller's descriptor: {call:?}"
        );
        assert!(
            dirty.3.iter().any(|pid| call[2] == pid.to_string()),
            "a Git not one process further from the caller: {call:?}"
        );
    }
}

/// The fixture's repository made again at `root`, the same to the byte (its ledger, in `.git`,
/// with it): one committed file at a fixed date, changed in the work tree.
fn fresh_repository(root: &Path) {
    let _ = std::fs::remove_dir_all(root);
    std::fs::create_dir(root).unwrap();
    let date = "2026-12-14T00:00:00+00:00";
    for args in [
        &["init", "-q"][..],
        &["add", "-A"][..],
        &["commit", "-q", "-m", "base"][..],
    ] {
        if args[0] == "add" {
            std::fs::write(root.join("a.rs"), "fn a() {}\n").unwrap();
        }
        let out = Command::new("git")
            .current_dir(root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_DATE", date)
            .env("GIT_COMMITTER_DATE", date)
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
    std::fs::write(root.join("a.rs"), "fn a() {}\nfn b() {}\n").unwrap();
}

/// Every name under `dir`, relative, sorted.
fn tree(dir: &Path) -> Vec<String> {
    fn walk(dir: &Path, base: &Path, names: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            names.push(path.strip_prefix(base).unwrap().display().to_string());
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                walk(&path, base, names);
            }
        }
    }
    let mut names = Vec::new();
    walk(dir, dir, &mut names);
    names.sort();
    names
}

/// `rpc` and `mcp` behind the door (her answer 0, section 10, note 3): with a held descriptor,
/// every byte each writes and its exit code are those of a run without one.
#[test]
fn rpc_and_mcp_frame_their_answers_identically_after_a_restart() {
    deep_diff_forge_testkit::clean_rerun!(
        rpc_and_mcp_frame_their_answers_identically_after_a_restart
    );
    let f = Fixture::new("framing");
    let root = f.root.to_str().unwrap();
    let review = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "review.change", "params": {"repo": f.root, "selection": "working_tree"}});
    let rpc_input = format!(
        "{review}\nnot json\n{}\n",
        serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "daemon.nonesuch"})
    );
    let mcp_input = [
        serde_json::json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}}),
        serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
        serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "review_change", "arguments": {"repo": f.root, "selection": "working_tree"}}}),
    ]
    .iter()
    .fold(String::new(), |mut input, line| {
        use std::fmt::Write as _;
        let _ = writeln!(input, "{line}");
        input
    });
    for (args, input) in [
        (vec!["rpc", "--allow-repo", root], rpc_input),
        (vec!["mcp", "--allow-repo", root], mcp_input),
    ] {
        let (clean, _) = f.run(&args, &[], &input, None);
        let clean_calls = f.calls();
        let (dirty, pid) = f.run(&args, &[], &input, Some(&f.held));
        let dirty_calls = f.calls();
        assert_eq!(clean.status.code(), Some(0), "{args:?}");
        assert_eq!(dirty.status.code(), clean.status.code(), "{args:?}");
        assert_eq!(dirty.stdout, clean.stdout, "{args:?}: the framing");
        assert_eq!(dirty.stderr, clean.stderr, "{args:?}");
        assert!(!clean_calls.is_empty() && dirty_calls.len() == clean_calls.len());
        for call in &dirty_calls {
            assert_eq!(call[2], pid.to_string(), "{args:?}: one restart: {call:?}");
        }
    }
}

/// The system part of the sandbox without `/proc`: `/usr`, its links, `/etc` and `/dev`; no
/// `--proc`.
const SANDBOX: [&str; 17] = [
    "--ro-bind",
    "/usr",
    "/usr",
    "--symlink",
    "usr/lib64",
    "/lib64",
    "--symlink",
    "usr/lib",
    "/lib",
    "--symlink",
    "usr/bin",
    "/bin",
    "--ro-bind",
    "/etc",
    "/etc",
    "--dev",
    "/dev",
];

/// A sandbox without `/proc`, made by `bwrap` as the lane's plan measured it (no `--proc`), or why
/// none can be made here.
fn without_procfs(f: &Fixture) -> Result<Command, String> {
    let probe = Command::new("bwrap")
        .args(SANDBOX)
        .args(["--", "/usr/bin/true"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output();
    match probe {
        Err(e) => return Err(format!("bwrap could not be started: {}", e.kind())),
        Ok(out) if !out.status.success() => {
            return Err(format!(
                "bwrap could not make a sandbox: {}",
                String::from_utf8_lossy(&out.stderr)
                    .lines()
                    .next()
                    .unwrap_or("")
            ));
        }
        Ok(_) => {}
    }
    let bin_dir = Path::new(BIN)
        .parent()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let base = f.base.to_str().unwrap().to_owned();
    let mut command = Command::new("bwrap");
    command.args(SANDBOX).args([
        "--bind",
        &base,
        &base,
        "--ro-bind",
        &bin_dir,
        &bin_dir,
        "--chdir",
        f.root.to_str().unwrap(),
        "--",
    ]);
    command
        .env_clear()
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", &f.home)
        .env("PATH", format!("{}:/usr/bin", f.bin.display()));
    Ok(command)
}

/// Her D8 (answer 0, section 8): with `/proc` hidden, every child-producing command refuses on its
/// surface before any program (engine commands, `bench` and `agent check` among them: her line C2,
/// nothing on standard output, exit 3; a hook: its did-not-run document with reason H2, exit 0;
/// the council: its own words, exit 4), and the child-free controls answer as they do outside.
/// `agent setup --json`, child-free too, refuses in its own words: it cannot read its own path.
/// Where no sandbox without `/proc` can be made here (no `bwrap`, or one that cannot run), it says
/// so and checks nothing, unless `DDF_PDOOR_REQUIRE_SANDBOX` is set: then it fails.
#[test]
fn hidden_procfs_refuses_child_producing_commands_and_child_free_ones_answer() {
    let f = Fixture::new("noproc");
    if let Err(why) = without_procfs(&f) {
        assert!(
            std::env::var_os("DDF_PDOOR_REQUIRE_SANDBOX").is_none(),
            "no sandbox without /proc: {why}"
        );
        deep_diff_forge_testkit::rerun::record(&format!(
            "PDOOR-OBSERVED hidden-procfs member NOT RUN: {why}"
        ));
        return;
    }
    hidden_procfs_answers(&f);
}

/// The D8 member's checks in the sandbox without `/proc` [`without_procfs`] makes.
fn hidden_procfs_answers(f: &Fixture) {
    let _ = f.calls();
    let run = |args: &[&str], input: &str| {
        let mut command = without_procfs(f).unwrap();
        let mut child = command
            .arg(BIN)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        {
            use std::io::Write as _;
            let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        }
        child.wait_with_output().unwrap()
    };
    let socket = f.home.join("d");
    let root = f.root.to_str().unwrap();
    for args in [
        vec!["--git-working-tree"],
        vec!["bench", "--quick", "--workload", "rank_long_line"],
        vec!["agent", "check"],
        vec!["agent", "doctor", "--gate"],
        vec!["rpc", "--allow-repo", root],
        vec!["mcp", "--allow-repo", root],
        vec!["deploy", "doctor"],
        vec!["daemon", "start", "--socket", socket.to_str().unwrap()],
        vec!["doctor"],
        vec!["agent", "doctor"],
        vec!["agent", "doctor", "--json"],
        vec!["agent", "setup", "--client", "claude", "--hooks"],
    ] {
        let out = run(&args, "{}\n");
        assert_eq!(out.status.code(), Some(3), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}: {:?}", out.stdout);
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            format!("{C2}\n"),
            "{args:?}"
        );
        assert!(f.calls().is_empty(), "{args:?}: a Git started");
    }
    let out = run(&["agent", "hook", "stop", "--client", "claude"], "{}");
    assert_eq!(out.status.code(), Some(0));
    let said: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        said,
        serde_json::json!({ "systemMessage": format!("deep-diff-forge: UNJUDGED. The stop hook did not run: {H2}. Nothing was judged; that is not a pass.") })
    );
    hidden_procfs_council(f, &run);
    for args in [
        vec!["--version"],
        vec!["schema", "exit-codes"],
        vec!["council", "example"],
        vec!["deploy", "status"],
        vec!["daemon", "path", "--socket", socket.to_str().unwrap()],
    ] {
        let inside = run(&args, "");
        let (outside, _) = f.run(&args, &[], "", None);
        assert_eq!(inside.status.code(), Some(0), "{args:?}");
        assert_eq!(inside.stdout, outside.stdout, "{args:?}");
    }
    // `agent setup --json` does not pass the door and still cannot answer here: it prints its own
    // path, which it reads from `/proc`. Its own refusal, not the door's.
    for args in [
        vec!["agent", "setup", "--client", "claude", "--json"],
        vec!["agent", "setup", "--client", "claude", "--hooks", "--json"],
        vec!["agent", "setup", "--json", "--client", "codex"],
    ] {
        let out = run(&args, "");
        assert_eq!(out.status.code(), Some(3), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}: {:?}", out.stdout);
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            "error: cannot find this binary's path: no /proc/self/exe available. Is /proc mounted?\n",
            "{args:?}"
        );
        assert!(f.calls().is_empty(), "{args:?}: a Git started");
    }
}

/// The council part of [`hidden_procfs_answers`], which holds at the product-wide door what lane
/// GDOOR's member `every_child_producing_command_reaches_the_strict_door_first` held at the
/// council's own door before lane PDOOR folded it in (ruling 5; GDOOR ruling 1, L2): each of the
/// seven child-producing council command names, with operands of its own shape that name nothing
/// yet (GDOOR's rows), refuses with the council's uncertainty line, exit 4, before any
/// subcommand-specific processing: nothing on standard output, no Git, nothing made in the
/// directory its operands name.
fn hidden_procfs_council(f: &Fixture, run: &dyn Fn(&[&str], &str) -> std::process::Output) {
    let scratch = f.base.join("gdoor-dispatch");
    std::fs::create_dir(&scratch).unwrap();
    let at = |name: &str| scratch.join(name).display().to_string();
    let (dir, request, report, session) = (
        at("run"),
        at("request.json"),
        at("report.json"),
        at("session.json"),
    );
    let rows: [(&str, Vec<&str>); 7] = [
        ("prepare", vec![&request, &dir]),
        ("status", vec![&dir]),
        ("review", vec![&dir, "r1", "independent", "--execute"]),
        ("gate", vec![&dir, "tests", "--execute"]),
        ("import", vec![&dir, &report]),
        ("export-tuicr", vec![&dir, "--session", &session]),
        ("import-tuicr", vec![&dir, "--session", &session]),
    ];
    for (command, operands) in rows {
        let mut args = vec!["council", command];
        args.extend(operands);
        let out = run(&args, "");
        assert_eq!(out.status.code(), Some(4), "council {command}: {out:?}");
        assert_eq!(out.stdout, Vec::<u8>::new(), "council {command}");
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            "error: council: inherited descriptors could not be checked completely; no program was started\n",
            "council {command}"
        );
        assert!(f.calls().is_empty(), "council {command}: a Git started");
        assert_eq!(
            std::fs::read_dir(&scratch).unwrap().count(),
            0,
            "council {command}: something was made before the door"
        );
    }
}

// ---- The hosted run's record (Vesper's answer 2 on lane PDOOR's door, section 3; ruling 2,
// section 3): lines prefixed `PDOOR-RECORD`, no descriptor target and no path.

/// Write one record line past the harness's capture.
fn say(line: &str) {
    deep_diff_forge_testkit::rerun::record(&format!("PDOOR-RECORD {line}"));
}

/// A descriptor of this process made open across `exec`; its identity (`st_dev:st_ino`).
fn inheritable(fd: &(impl std::os::fd::AsFd + std::os::fd::AsRawFd)) -> String {
    use nix::fcntl::{FcntlArg, FdFlag, fcntl};
    fcntl(fd, FcntlArg::F_SETFD(FdFlag::empty())).unwrap();
    identity(fd.as_raw_fd()).unwrap()
}

/// The identity (`st_dev:st_ino`) of what this process's descriptor `fd` refers to, read through
/// its `/proc/self/fd` entry.
fn identity(fd: std::os::fd::RawFd) -> Option<String> {
    use std::os::unix::fs::MetadataExt as _;
    std::fs::metadata(format!("/proc/self/fd/{fd}"))
        .ok()
        .map(|meta| format!("{}:{}", meta.dev(), meta.ino()))
}

/// This process's census: whether the shared reading completed, how many descriptors above 2 it
/// lists, how many of them are open across `exec`, and whether one of those is `expected`.
fn census(expected: Option<&str>) -> (bool, usize, usize, bool) {
    let listed = std::fs::read_dir("/proc/self/fd").map_or(0, |entries| {
        // (less the listing's own descriptor)
        entries
            .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<i32>().ok())
            .filter(|n| *n > 2)
            .count()
            .saturating_sub(1)
    });
    match deep_diff_forge_core::descriptors::inheritable(
        deep_diff_forge_core::descriptors::Mode::EntryStrict,
    ) {
        Ok(found) => {
            let passed = expected.is_some_and(|expected| {
                found
                    .iter()
                    .any(|fd| identity(*fd).as_deref() == Some(expected))
            });
            (true, listed, found.len(), passed)
        }
        Err(_) => (false, listed, 0, false),
    }
}

/// The reader's probe (item 5): run alone by [`pdoor_record_of_this_runner`] with
/// `PDOOR_RECORD_PROBE` naming a file and `PDOOR_RECORD_EXPECT` a passed descriptor's identity;
/// it writes what the reading finds at its entry, then what it finds in its clean re-run, before
/// that body goes on. Without them it does nothing.
#[test]
fn pdoor_record_probe() {
    use std::io::Write as _;
    let (Some(file), Some(expected)) = (
        std::env::var_os("PDOOR_RECORD_PROBE"),
        std::env::var("PDOOR_RECORD_EXPECT").ok(),
    ) else {
        return;
    };
    let mut out = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(&file)
        .unwrap();
    let rerun = std::env::var_os(deep_diff_forge_testkit::rerun::MARKER).is_some();
    let (complete, _, count, passed) = census(Some(&expected));
    writeln!(
        out,
        "{} complete={complete} inheritable={count} passed={passed}",
        if rerun { "body" } else { "entry" }
    )
    .unwrap();
    deep_diff_forge_testkit::clean_rerun!(pdoor_record_probe);
}

/// Run [`pdoor_record_probe`] alone with this process's descriptors (one passed one among them):
/// its two lines.
fn probe_reader(f: &Fixture, expected: &str) -> String {
    let file = f.base.join("probe.out");
    let _ = std::fs::remove_file(&file);
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["pdoor_record_probe", "--exact", "--test-threads=1"])
        .env_remove(deep_diff_forge_testkit::rerun::MARKER)
        .env("PDOOR_RECORD_PROBE", &file)
        .env("PDOOR_RECORD_EXPECT", expected)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "the probe: {out:?}");
    std::fs::read_to_string(&file).unwrap()
}

/// The product with `args` and with this process's descriptors: its output and what its Gits
/// show of it: restarts (Gits one process further from the caller), whether a Git held the
/// identity `passed` or the marker, and whether the first controller started a Git.
fn product_control(f: &Fixture, passed: Option<&str>) -> (Output, usize, bool, bool, bool) {
    let (out, pid) = f.run(&["--git-working-tree"], &[], "", None);
    let calls = f.calls();
    assert!(!calls.is_empty(), "(control) Git ran");
    let restarted = calls
        .iter()
        .filter(|call| call[2] == pid.to_string())
        .count();
    let held = passed.is_some_and(|passed| {
        let ino = passed.rsplit(':').next().unwrap();
        calls
            .iter()
            .any(|call| call[3].split(' ').any(|t| t.ends_with(&format!("[{ino}]"))))
    });
    let marker = calls.iter().any(|call| call[0] != "unset");
    let first_started = calls.iter().any(|call| call[1] == pid.to_string());
    (out, usize::from(restarted > 0), held, marker, first_started)
}

/// Items 1 to 4 of the record, at the test process's entry (before its clean re-run).
fn record_entry() {
    let version = |program: &str| {
        Command::new(program)
            .arg("--version")
            .stdin(Stdio::null())
            .output()
            .ok()
            .map_or_else(
                || "unavailable".to_owned(),
                |out| String::from_utf8_lossy(&out.stdout).trim().to_owned(),
            )
    };
    say(&format!(
        "item=1 commit={} arch={} kernel={} rustc=\"{}\" cargo=\"{}\" invocation=\"cargo test (this job's step; its own exit status is the step's)\" test-arguments={}",
        std::env::var("GITHUB_SHA").unwrap_or_else(|_| "not-in-ci".into()),
        std::env::consts::ARCH,
        std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .map_or_else(|_| "unreadable".into(), |text| text.trim().to_owned()),
        version("rustc"),
        version("cargo"),
        std::env::args().skip(1).collect::<Vec<_>>().join(" "),
    ));
    let (complete, listed, count, _) = census(None);
    say(&format!(
        "item=2 proc-self-fd-readable={} metadata-complete={complete}",
        std::fs::read_dir("/proc/self/fd").is_ok()
    ));
    say(&format!(
        "item=3 above-2={listed} inheritable={count} clean-rerun-of-this-member=yes (every clean re-run of the suite: lines PDOOR-RECORD clean-rerun)"
    ));
    say("item=4 the ordinary run's counts and any refusal: cargo's own lines in this job");
}

/// Items 5 and 7 for one passed descriptor `fd` of `kind`, made open across `exec` here: the
/// reader finds it and the clean re-run removes it before the test body goes on; the product
/// restarts once, no Git holds it or the marker, and the first controller starts no Git. The
/// product's output.
fn passed_control(
    f: &Fixture,
    kind: &str,
    fd: &(impl std::os::fd::AsFd + std::os::fd::AsRawFd),
) -> Output {
    let passed = inheritable(fd);
    let read = probe_reader(f, &passed);
    say(&format!(
        "item=5 kind={kind} {}",
        read.trim_end().replace('\n', "; ")
    ));
    assert!(
        read.contains("entry complete=true") && read.contains("passed=true"),
        "{kind}: {read}"
    );
    assert!(
        read.contains("body complete=true inheritable=0 passed=false"),
        "{kind}: {read}"
    );
    let (out, restarts, held, marker, first_started) = product_control(f, Some(&passed));
    say(&format!(
        "item=7 kind={kind} restarts={restarts} descriptor-in-git={held} marker-in-descendants={marker} first-controller-started-git={first_started}"
    ));
    assert_eq!(
        (restarts, held, marker, first_started),
        (1, false, false, false),
        "{kind}"
    );
    out
}

/// Item 7, the hooks: with a passed pipe, a session start's document and the state it leaves are
/// those of a run without one.
fn record_hooks(f: &Fixture) {
    let start = |f: &Fixture| {
        let _ = std::fs::remove_dir_all(&f.home);
        std::fs::create_dir(&f.home).unwrap();
        fresh_repository(&f.root);
        let input = serde_json::json!({"session_id": "pdoor", "cwd": f.root, "hook_event_name": "SessionStart", "source": "startup"}).to_string();
        let (out, _) = f.run(
            &["agent", "hook", "session-start", "--client", "claude"],
            &[],
            &input,
            None,
        );
        (out.stdout, tree(&f.home))
    };
    let clean = start(f);
    let (hook_read, hook_write) = std::io::pipe().unwrap();
    let _ = inheritable(&hook_read);
    let dirty = start(f);
    drop((hook_read, hook_write));
    say(&format!(
        "item=7 hooks: session-start document-same={} state-same={}",
        dirty.0 == clean.0,
        dirty.1 == clean.1
    ));
    assert_eq!(dirty, clean, "the hook with a passed pipe");
}

/// The hosted run's record, item by item (her answer 2, section 3); the controls assert.
#[test]
fn pdoor_record_of_this_runner() {
    if std::env::var_os(deep_diff_forge_testkit::rerun::MARKER).is_none() {
        record_entry();
    }
    deep_diff_forge_testkit::clean_rerun!(pdoor_record_of_this_runner);
    let f = Fixture::new("record");
    let (pipe_read, pipe_write) = std::io::pipe().unwrap();
    let piped = passed_control(&f, "pipe", &pipe_read);
    drop((pipe_read, pipe_write));
    let (sock_one, sock_two) = std::os::unix::net::UnixStream::pair().unwrap();
    let socketed = passed_control(&f, "socket", &sock_one);
    drop((sock_one, sock_two));
    // Item 6: a close-on-exec pipe and no descriptor at all: no restart, no refusal.
    let (kept_read, kept_write) = std::io::pipe().unwrap();
    let (cloexec, restarts, _, _, first_started) = product_control(&f, None);
    drop((kept_read, kept_write));
    say(&format!(
        "item=6 kind=close-on-exec-pipe restarts={restarts} first-controller-started-git={first_started} exit={:?}",
        cloexec.status.code()
    ));
    assert_eq!((restarts, first_started), (0, true));
    let (bare, restarts, _, _, first_started) = product_control(&f, None);
    say(&format!(
        "item=6 kind=descriptor-free restarts={restarts} first-controller-started-git={first_started} exit={:?}",
        bare.status.code()
    ));
    assert_eq!((restarts, first_started), (0, true));
    for (kind, out) in [
        ("pipe", &piped),
        ("socket", &socketed),
        ("close-on-exec-pipe", &cloexec),
    ] {
        assert_eq!(out.status.code(), bare.status.code(), "{kind}");
        assert_eq!(out.stdout, bare.stdout, "{kind}");
        assert_eq!(out.stderr, bare.stderr, "{kind}");
    }
    say("item=6,7 answers identical to the descriptor-free run: yes");
    record_hooks(&f);
    if let Err(why) = without_procfs(&f) {
        say(&format!(
            "item=8 hidden-procfs control not available: {why}"
        ));
    } else {
        hidden_procfs_answers(&f);
        say(
            "item=8 hidden-procfs control ran: child-producing commands refused, child-free ones answered",
        );
    }
}
