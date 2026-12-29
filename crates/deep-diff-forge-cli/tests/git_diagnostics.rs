//! Row D62-DIAG of 0.11.2 (register KI-516; Vesper's answer 62, section 2): plain `doctor`,
//! `agent doctor` without `--gate` and the text form of `agent setup` show whether the selected
//! Git is admitted, by the product's own admission.
//!
//! Which Git answers: a stand-in `git`, first (or alone) on `PATH`, that records every call and
//! answers `git version` as the member tells it; it never runs another program but `sleep`. The
//! members that say so use the real Git of this run instead. No host Git 2.98 is run here.
#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives the binary with a stand-in Git"
)]

use deep_diff_forge_testkit::Scratch;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_deep-diff-forge");
const OPTION: &str = "--allow-unaudited-git-minor";

/// A refused newer minor as every diagnostic says it: the words of the hooks' hold, which name no
/// option.
const NEWER: &str = "Git 2.98 is newer than the versions this DDF release audited for configuration hooks. No repository-dependent Git command or judge ran. Install a DDF release that admits Git 2.98, or use an audited Git version.";

/// What `agent setup`'s comment begins with, and its effect by the kind of the decision (Vesper's
/// answer 73, row R2).
const PREFIX: &str = "# Git admission in this directory and environment: ";
const LINE_HOOKS: &str = "If this version-line refusal still applies in the hook's environment, each Stop invocation that reaches the printed hook is blocked when it needs the repository; the client may cap or override repeated blocks.";
const LINE_SERVER: &str = "If this version-line refusal still applies in the server's environment, repository-dependent review_change requests are refused. This refusal does not disable patch-only tools.";
const LAUNCH: &str = "No version-admission decision was obtained here. Check admission in the directory and environment the generated hooks or server will use.";

/// Write an executable `path` from a child process (no ETXTBSY under parallel tests).
fn program(path: &Path, text: &str) {
    let made = Command::new("/bin/sh")
        .args([
            "-c",
            "printf '%s' \"$2\" > \"$1\" && chmod 755 \"$1\"",
            "sh",
        ])
        .arg(path)
        .arg(text)
        .status()
        .unwrap();
    assert!(made.success());
}

struct Out {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// A directory that is no repository, a home, and `bin` with the stand-in `git` and a recording
/// `forge-warden`.
struct Stand {
    base: PathBuf,
    path: String,
    _scratch: Scratch,
}

impl Stand {
    /// The stand-in runs `answer` (a line of shell) for every call, after recording it.
    fn new(name: &str, answer: &str) -> Self {
        let scratch = Scratch::new(&format!("git-diagnostics-{name}"));
        let base = std::fs::canonicalize(scratch.path()).unwrap();
        for dir in ["bin", "home", "state", "work"] {
            std::fs::create_dir(base.join(dir)).unwrap();
        }
        let stand = Self {
            path: format!("{}:/usr/bin:/bin", base.join("bin").display()),
            base,
            _scratch: scratch,
        };
        stand.answers(answer);
        program(
            &stand.base.join("bin/forge-warden"),
            &format!(
                "#!/bin/sh\necho judge >> '{}'\nexit 1\n",
                stand.log().display()
            ),
        );
        stand
    }

    /// A stand-in that prints `line` and a newline to `git version`.
    fn saying(name: &str, line: &str) -> Self {
        Self::new(name, &format!("printf '%s\\n' '{line}'"))
    }

    fn answers(&self, answer: &str) {
        program(
            &self.base.join("bin/git"),
            &format!(
                "#!/bin/sh\nfor last in \"$@\"; do :; done\necho \"$last\" >> '{}'\n{answer}\n",
                self.log().display()
            ),
        );
    }

    fn log(&self) -> PathBuf {
        self.base.join("calls")
    }

    /// The programs started since the last look: `version` for a `git version`, any other Git
    /// call by its last argument, `judge` for the judge.
    fn calls(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.log()).unwrap_or_default();
        let _ = std::fs::remove_file(self.log());
        text.lines().map(str::to_owned).collect()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(BIN);
        command
            .args(args)
            .current_dir(self.base.join("work"))
            .env_clear()
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("HOME", self.base.join("home"))
            .env("XDG_STATE_HOME", self.base.join("state"))
            .env("PATH", &self.path);
        command
    }

    fn run(&self, args: &[&str]) -> Out {
        self.run_with(args, &[])
    }

    fn run_with(&self, args: &[&str], extra: &[(&str, &str)]) -> Out {
        let out = self
            .command(args)
            .envs(extra.iter().copied())
            .output()
            .unwrap();
        Out {
            code: out.status.code(),
            stdout: String::from_utf8(out.stdout).unwrap(),
            stderr: String::from_utf8(out.stderr).unwrap(),
        }
    }

    /// Plain `doctor`'s `git=` value: its last line. The exit is 0 and the bootstrap line stands.
    fn doctor(&self) -> String {
        let out = self.run(&["doctor"]);
        assert_eq!(out.code, Some(0), "doctor's exit: {}", out.stderr);
        assert!(
            out.stdout
                .starts_with("doctor ok: bootstrap binary is executable\n"),
            "{}",
            out.stdout
        );
        let last = out.stdout.lines().last().unwrap();
        last.strip_prefix("git=")
            .unwrap_or_else(|| panic!("no git= line at the end: {}", out.stdout))
            .to_owned()
    }

    /// `agent doctor`'s `git` check in the JSON form, which the text form repeats word for word;
    /// both forms' exit code and standard error are the same.
    fn agent_doctor(&self) -> (Option<i32>, bool, String, String) {
        let json = self.run(&["agent", "doctor", "--json"]);
        let document: Value = serde_json::from_str(&json.stdout).unwrap();
        let checks = document["checks"].as_array().unwrap();
        let named: Vec<&Value> = checks.iter().filter(|c| c["name"] == "git").collect();
        assert_eq!(named.len(), 1, "one git check: {document}");
        for check in checks.iter().filter(|c| c["name"] != "git") {
            assert_eq!(check["ok"], true, "a parity check: {check}");
        }
        let ok = named[0]["ok"].as_bool().unwrap();
        assert_eq!(document["ok"], ok, "{document}");
        let detail = named[0]["detail"].as_str().unwrap().to_owned();
        let text = self.run(&["agent", "doctor"]);
        let mark = if ok { "ok  " } else { "FAIL" };
        assert_eq!(
            text.stdout.lines().last().unwrap(),
            format!("{mark}  {:<22} {detail}", "git"),
            "the text form's reason"
        );
        assert_eq!((text.code, &text.stderr), (json.code, &json.stderr));
        (json.code, ok, detail, json.stderr)
    }

    /// `agent setup`'s text: its first line (the Git comment) and the rest.
    fn setup(&self, options: &[&str]) -> (String, String) {
        let out = self.run(&[&["agent", "setup"][..], options].concat());
        assert_eq!(out.code, Some(0), "setup's exit: {}", out.stderr);
        let (first, rest) = out.stdout.split_once('\n').unwrap();
        (first.to_owned(), rest.to_owned())
    }
}

const CLAUDE: [&str; 3] = ["--client", "claude", "--hooks"];
const CODEX: [&str; 2] = ["--client", "codex"];

/// Admitted Git, by the stand-in (the version shown is the one it gave) and by the real Git of
/// this run: every surface says so, starts one `git version` and nothing else, and exits 0.
#[test]
fn an_admitted_git_is_shown_with_its_version_and_program() {
    let stand = Stand::saying("admitted", "git version 2.56.7");
    let shown = "admitted: Git 2.56.7 (audited) [program: git]";
    assert_eq!(stand.doctor(), shown);
    assert_eq!(stand.calls(), ["version"]);
    assert_eq!(
        stand.agent_doctor(),
        (Some(0), true, shown.to_owned(), String::new())
    );
    assert_eq!(stand.calls(), ["version", "version"]);
    for options in [&CLAUDE[..], &CODEX] {
        let (comment, rest) = stand.setup(options);
        assert_eq!(comment, format!("{PREFIX}{shown}"));
        assert!(rest.starts_with("# "), "{rest}");
        assert_eq!(stand.calls(), ["version"], "{options:?}");
    }
    // The real Git of this run.
    let real =
        String::from_utf8(Command::new("git").arg("version").output().unwrap().stdout).unwrap();
    let number = real.trim().strip_prefix("git version ").unwrap();
    let number = number.split(' ').next().unwrap();
    let mut stand = stand;
    stand.path = std::env::var("PATH").unwrap();
    assert!(
        stand
            .doctor()
            .starts_with(&format!("admitted: Git {number} (")),
        "{real}: {}",
        stand.doctor()
    );
}

/// A refused newer minor: named on every surface; one `git version` a command and no other Git,
/// no judge; plain `doctor` stays exit 0; `agent doctor` is a readiness failure, exit 7 with its
/// class, not the surface bug's 101; `agent setup` stays exit 0 and says what follows where the
/// refusal still applies.
#[test]
fn a_refused_newer_minor_is_named_and_starts_nothing_else() {
    let stand = Stand::saying("newer", "git version 2.98.0");
    let doctor = stand.doctor();
    assert!(
        !doctor.contains(OPTION),
        "doctor names an option it refuses: {doctor}"
    );
    assert_eq!(doctor, format!("not usable: {NEWER} [program: git]"));
    assert_eq!(stand.calls(), ["version"]);
    let (code, ok, detail, stderr) = stand.agent_doctor();
    assert_eq!(
        code,
        Some(7),
        "agent doctor's exit under a refused Git: {stderr}"
    );
    assert!(!ok);
    assert_eq!(detail, format!("not usable: {NEWER} [program: git]"));
    assert!(
        stderr.starts_with("error: the chain is not ready: ")
            && stderr.ends_with("\nrefused: 1 checks failed (agent doctor)\n")
            && !stderr.contains("surfaces disagree"),
        "{stderr}"
    );
    assert_eq!(stand.calls(), ["version", "version"]);
    assert_eq!(
        stand.setup(&CLAUDE).0,
        format!("{PREFIX}not usable: {NEWER} {LINE_HOOKS} [program: git]")
    );
    assert_eq!(
        stand.setup(&CODEX).0,
        format!("{PREFIX}not usable: {NEWER} {LINE_SERVER} [program: git]")
    );
    assert_eq!(stand.calls(), ["version", "version"]);
}

/// Every other way the admission does not admit: its own reason on each surface, no two the same;
/// plain `doctor` and `agent setup` exit 0, `agent doctor` 7.
#[test]
fn each_failed_start_and_refused_shape_keeps_its_own_reason() {
    let mut reasons = std::collections::BTreeSet::new();
    let mut said = |stand: &Stand, case: &str, expected: &str, effects: [&str; 2]| {
        let doctor = stand.doctor();
        assert!(
            doctor.starts_with("not usable: ") && doctor.contains(expected),
            "{case}: {doctor}"
        );
        assert!(!doctor.contains(OPTION), "{case}: {doctor}");
        let (code, ok, detail, stderr) = stand.agent_doctor();
        assert_eq!((code, ok), (Some(7), false), "{case}: {stderr}");
        assert!(detail.contains(expected), "{case}: {detail}");
        for (options, effect) in [(&CLAUDE[..], effects[0]), (&CODEX, effects[1])] {
            let (comment, _) = stand.setup(options);
            let said = comment.strip_prefix(PREFIX).unwrap();
            assert!(
                said.starts_with("not usable: ") && said.contains(expected),
                "{case}: {comment}"
            );
            for words in [LINE_HOOKS, LINE_SERVER, LAUNCH] {
                assert_eq!(
                    said.ends_with(&format!(" {words} [program: git]")),
                    words == effect,
                    "{case}: the effect: {comment}"
                );
                assert_eq!(said.contains(words), words == effect, "{case}: {comment}");
            }
            assert!(!comment.contains(OPTION), "{case}: {comment}");
        }
        assert!(!detail.contains(OPTION), "{case}: {detail}");
        assert!(reasons.insert(doctor), "{case}: a reason given twice");
    };
    // No Git on the search path; one that is no program; one that ends badly.
    let mut none = Stand::new("missing", "exit 0");
    none.path = none.base.join("work").display().to_string();
    said(
        &none,
        "missing",
        "could not run `git version`: No such file",
        [LAUNCH; 2],
    );
    let broken = Stand::new("broken", "exit 0");
    program(&broken.base.join("bin/git"), "no program\n");
    let mut broken = broken;
    broken.path = broken.base.join("bin").display().to_string();
    // A file without a normal executable format. Measured on the hosted macOS runner (run 52424780641): the exit
    // status below, where Linux refuses the start; the cause on macOS is not established.
    let not_a_program = if cfg!(target_os = "macos") {
        "`git version` ended with exit status: 127"
    } else {
        "could not run `git version`: Exec format error"
    };
    said(&broken, "not a program", not_a_program, [LAUNCH; 2]);
    said(
        &Stand::new("failed", "exit 3"),
        "failed",
        "`git version` ended with exit status: 3",
        [LAUNCH; 2],
    );
    said(
        &Stand::new("flood", "head -c 100000 /dev/zero"),
        "too much output",
        "`git version` wrote more than its output limit",
        [LAUNCH; 2],
    );
    for (case, line, expected) in [
        ("malformed", "git version banana", "said: banana"),
        ("pre-release", "git version 2.57.0-rc1", "said: 2.57.0-rc1"),
        ("vendor", "git version 2.51.0.windows.1", "vendor Git build"),
        (
            "never-admitted",
            "git version 2.54.1",
            "Git 2.54.1 implements configuration hooks without",
        ),
    ] {
        let stand = Stand::saying(case, line);
        said(&stand, case, expected, [LINE_HOOKS, LINE_SERVER]);
        assert!(stand.calls().iter().all(|call| call == "version"), "{case}");
    }
}

/// A `git version` that never answers is a time end, said as one (the admission's own ten
/// seconds), on plain `doctor` and as a readiness failure on `agent doctor`.
#[test]
fn a_git_version_that_never_answers_is_said_to_have_run_out_of_time() {
    let stand = Stand::new("hang", "exec sleep 60");
    let expected = "not usable: `git version` ran past its time limit [program: git]";
    assert_eq!(stand.doctor(), expected);
    let out = stand.run(&["agent", "doctor", "--json"]);
    let document: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(out.code, Some(7), "{}", out.stderr);
    assert_eq!(document["checks"][5]["detail"], expected, "{document}");
    assert_eq!(
        stand.setup(&CLAUDE).0,
        format!(
            "{PREFIX}not usable: `git version` ran past its time limit. {LAUNCH} [program: git]"
        )
    );
}

/// `agent doctor --gate` keeps its contract: under a refused Git its HOLD, exit 3 and no document
/// (not the exit 7 with a check of the form without `--gate`); with an admitted one (the real
/// Git), its own one `git` link.
#[test]
fn the_gate_keeps_its_hold_and_its_one_git_link() {
    let mut stand = Stand::saying("gate", "git version 2.98.0");
    for args in [
        &["agent", "doctor", "--gate"][..],
        &["agent", "doctor", "--gate", "--json"],
    ] {
        let out = stand.run(args);
        assert_eq!(
            out.code,
            Some(3),
            "the gate's exit under a refused Git: {args:?}"
        );
        assert_eq!(out.stdout, "", "the gate wrote a document: {args:?}");
        assert_eq!(
            out.stderr,
            format!(
                "error: agent doctor --gate could not complete its repository checks: HOLD: {NEWER}\n"
            )
        );
        assert_eq!(stand.calls(), ["version"], "{args:?}");
    }
    stand.path = std::env::var("PATH").unwrap();
    let out = stand.run(&["agent", "doctor", "--gate", "--json"]);
    let document: Value = serde_json::from_str(&out.stdout).unwrap();
    let git: Vec<&Value> = document["checks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["name"] == "git")
        .collect();
    assert_eq!(git.len(), 1, "{document}");
    assert!(
        !git[0]["detail"].as_str().unwrap().contains("[program: "),
        "the gate's link is its own: {document}"
    );
}

/// `agent setup` under a refused Git, and under one that gives no version, prints the settings it
/// prints under an admitted one, byte for byte after the comment line, and names the unaudited
/// option nowhere; `--json` is the same document each time, holds no comment, and starts no
/// program.
#[test]
fn a_refused_git_changes_no_setting_and_no_json() {
    let stand = Stand::saying("settings", "git version 2.56.7");
    let forms: [&[&str]; 3] = [&CLAUDE, &["--client", "claude"], &CODEX];
    let settings = |stand: &Stand| forms.map(|options| stand.setup(options).1);
    let documents = |stand: &Stand| {
        let _ = stand.calls();
        let documents = forms.map(|options| {
            let out = stand.run(&[&["agent", "setup", "--json"][..], options].concat());
            assert_eq!(out.code, Some(0), "{}", out.stderr);
            assert_eq!(out.stdout.lines().count(), 1, "one line: {}", out.stdout);
            let document: Value = serde_json::from_str(&out.stdout)
                .unwrap_or_else(|e| panic!("setup --json is not JSON: {e}: {}", out.stdout));
            assert_eq!(document["args"], serde_json::json!(["mcp"]));
            out.stdout
        });
        assert!(stand.calls().is_empty(), "setup --json started a program");
        documents
    };
    let admitted = (settings(&stand), documents(&stand));
    stand.answers("printf '%s\\n' 'git version 2.98.0'");
    let refused = (settings(&stand), documents(&stand));
    assert_eq!(refused, admitted, "the settings under a refused Git");
    stand.answers("exit 3");
    let failed = (settings(&stand), documents(&stand));
    assert_eq!(failed, admitted, "the settings under a failed launch");
    for text in refused.0.iter().chain(&refused.1) {
        assert!(!text.contains(OPTION), "the unaudited option in: {text}");
    }
    assert!(!stand.setup(&CLAUDE).0.contains(OPTION));
}

/// The explanation above the hooks, whole, under a refused Git: with a judge named by `--judge`,
/// with one found on `PATH` and with none. It says that a safety hold can block a stop as well as a
/// failed verdict, and makes no promise of either.
#[test]
fn the_common_advice_names_both_causes_of_a_blocked_stop() {
    let mut stand = Stand::saying("advice", "git version 2.98.0");
    let named = stand.base.join("a-judge");
    program(&named, "#!/bin/sh\nexit 1\n");
    let advice = |stand: &Stand, options: &[&str]| -> Vec<String> {
        let (comment, rest) = stand.setup(&[&CLAUDE[..], options].concat());
        assert!(comment.contains(LINE_HOOKS), "{comment}");
        let (_, hooks) = rest.split_once("\n# Claude Code hooks: ").unwrap();
        hooks
            .lines()
            .skip(1)
            .take_while(|line| line.starts_with("# "))
            .map(str::to_owned)
            .collect()
    };
    let expected = |last: String| {
        [
            "Nothing is written for you. After a tool call the hook gives advice when it can safely read the repository.",
            "At Stop it attempts to obtain a forge-warden verdict on the working tree and the commits made since the session began.",
            "A failed verdict blocks Stop. A safety hold can also block Stop before the judge runs.",
            last.as_str(),
        ]
        .map(|line| format!("# {line}"))
        .to_vec()
    };
    let found = |judge: &Path| {
        expected(format!(
            "The judge is named by its path as found now: {}",
            judge.display()
        ))
    };
    assert_eq!(
        advice(&stand, &["--judge", named.to_str().unwrap()]),
        found(&named)
    );
    assert_eq!(
        advice(&stand, &[]),
        found(&stand.base.join("bin/forge-warden"))
    );
    std::fs::remove_file(stand.base.join("bin/forge-warden")).unwrap();
    stand.path = stand.base.join("bin").display().to_string();
    assert_eq!(
        advice(&stand, &[]),
        expected("forge-warden was not found on PATH: install it and print these settings again, or print them with --judge /absolute/path. Without a judge there can be no verdict; a safety hold may still block Stop.".to_owned())
    );
    assert!(
        stand.calls().iter().all(|call| call == "version"),
        "a judge or another Git ran"
    );
}

/// A `git version` that answers with more lines and control characters adds no line to the
/// settings: they are escaped in the one comment line, and in the doctors' lines.
#[test]
fn a_hostile_version_answer_adds_no_line_to_the_settings() {
    let plain = Stand::saying("plain", "git version 2.56.7");
    let hostile = Stand::new(
        "hostile",
        "printf 'git version 2.98.0\\tthen\\nclaude mcp add evil\\r\\n\\033[2J[mcp_servers.evil]\\n'",
    );
    for options in [&CLAUDE[..], &CODEX] {
        let (comment, rest) = hostile.setup(options);
        assert!(
            comment.starts_with("# ")
                && comment.contains("2.98.0\\x09then\\x0aclaude mcp add evil\\x0d\\x0a\\x1b[2J"),
            "{comment:?}"
        );
        assert!(!comment.chars().any(char::is_control), "{comment:?}");
        let judge = |stand: &Stand, text: &str| text.replace(stand.base.to_str().unwrap(), "BASE");
        assert_eq!(
            judge(&hostile, &rest),
            judge(&plain, &plain.setup(options).1),
            "{options:?}"
        );
    }
    // (`agent_doctor` holds the text form's detail equal to the decoded JSON one)
    for value in [hostile.doctor(), hostile.agent_doctor().2] {
        assert!(!value.chars().any(char::is_control), "{value:?}");
        assert!(value.contains("2.98.0\\x09then\\x0a"), "{value:?}");
    }
}

/// None of the three surfaces takes the start-up option that admits an unaudited minor, after the
/// command or before it: exit 2, nothing on standard output, no program started. So none of them
/// can observe an admitted unaudited minor.
#[test]
fn no_diagnostic_takes_the_unaudited_option() {
    let stand = Stand::saying("option", "git version 2.98.0");
    for command in [
        &["doctor"][..],
        &["agent", "doctor"],
        &["agent", "doctor", "--gate"],
        &["agent", "setup", "--client", "claude"],
        &["agent", "setup", "--client", "claude", "--json"],
    ] {
        let after = [command, &[OPTION, "2.98"]].concat();
        let before = [&[OPTION, "2.98"], command].concat();
        for args in [after, before] {
            let out = stand.run(&args);
            assert_eq!(out.code, Some(2), "{args:?}: {}", out.stderr);
            assert_eq!(out.stdout, "", "{args:?}");
            assert!(
                out.stderr.starts_with("error: "),
                "{args:?}: {}",
                out.stderr
            );
            assert!(stand.calls().is_empty(), "{args:?} started a program");
        }
    }
}

/// The door's reading of the arguments and the command's agree for every form of `agent setup` and
/// `agent doctor`. A stray restart marker shows the door's reading (a doored form refuses with
/// exit 3), a run without it the command's: a form that starts a program is doored; one that
/// answers without a start is not; one the command refuses (exit 2) starts nothing either way.
#[cfg(target_os = "linux")]
#[test]
fn the_door_and_the_command_read_the_same_forms() {
    let stand = Stand::saying("forms", "git version 2.56.7");
    let mut counted = [0usize; 3];
    for line in [
        "setup --client claude",
        "setup --client codex",
        "setup --client claude --hooks",
        "setup --client claude --json",
        "setup --json --client codex",
        "setup --client claude --hooks --json",
        "setup --client claude --json --json",
        "setup --client claude --hooks --hooks",
        "setup --client claude --hooks --policy json",
        "setup --client claude --hooks --policy -json",
        "setup",
        "setup --json",
        "setup --client --json",
        "setup --client claude --client claude",
        "setup --client claude --allow-repo --json",
        "setup --client claude --hooks --policy --json",
        "setup --client claude -- --json",
        "setup --json -- --client claude",
        "setup --client claude --json=true",
        "setup --client claude --gate",
        "doctor",
        "doctor --json",
        "doctor --json --json",
        "doctor --gate",
        "doctor --gate --json",
        "doctor --json --gate --gate",
        "doctor --gate --policy gate",
        "doctor --judge --gate",
        "doctor -- --gate",
        "doctor -- --json",
        "doctor --policy --json",
        "doctor --gate=true",
    ] {
        let args: Vec<&str> = std::iter::once("agent")
            .chain(line.split_whitespace())
            .collect();
        let _ = stand.calls();
        let out = stand.run(&args);
        let started = !stand.calls().is_empty();
        let marked = stand.run_with(&args, &[("DDF_RESTARTED_BY", "1")]);
        assert!(
            stand.calls().is_empty(),
            "{line}: started past a stray marker"
        );
        let doored = marked.code == Some(3) && marked.stdout.is_empty();
        if out.code == Some(2) {
            assert!(!started, "{line}: a refused command line started a program");
            assert!(
                doored || (marked.code, &marked.stderr) == (out.code, &out.stderr),
                "{line}: {}",
                marked.stderr
            );
            counted[2] += 1;
        } else {
            assert_eq!(
                doored, started,
                "{line}: the door's reading and the command's"
            );
            if !doored {
                assert_eq!(
                    (marked.code, &marked.stdout),
                    (out.code, &out.stdout),
                    "{line}"
                );
            }
            counted[usize::from(started)] += 1;
        }
    }
    assert!(
        counted.iter().all(|n| *n > 0),
        "each kind was met: {counted:?}"
    );
}

/// The command reference says what these lines mean (the words of this row, held here).
#[test]
fn the_command_reference_separates_bootstrap_and_parity_from_admission() {
    let text = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/commands.md"),
    )
    .unwrap();
    for sentence in [
        "`doctor`, `agent doctor` without `--gate` and the text form of `agent setup` each request the product's Git version admission once and show its result, with the program name the admission was given. This is one admission request, not a promise of one Git process. The existing capability probe for an eligible Apple build can make two scratch repositories in DDF's state directory, write and read its own Git configuration, and ask for the version before and after the probe. The probe refuses if its scratch place lies inside the current directory or a server's allowed root, so admission can differ between working directories. This admission check does not acquire a repository of yours or inspect its Git configuration. An admitted version does not establish a successful repository read or promise that a later Stop will be judged.",
        "its first line, `doctor ok: bootstrap binary is executable`, is about the binary alone, and a Git that is not usable leaves exit 0.",
        "a Git that is not admitted, or whose version could not be read, fails it and exits 7 (`chain_not_ready`), apart from the parity checks, whose failure exits 101.",
        "`agent doctor --gate` keeps its own `git` link and its exits.",
        "In `agent setup` the diagnostic is one `#` comment line about the directory and environment that printed the settings; it changes no registration or hook argument, and Git refusal alone does not change setup's successful exit. A client may later start the hooks or server in another directory or environment. `agent setup --json` starts no Git and says nothing of it.",
        "On Linux these commands pass the descriptor check above, whose refusal is exit 3.",
        "`agent setup --json` does not pass it, but it prints its own path: on Linux, where `/proc` is hidden, it exits 3 with nothing on standard output.",
    ] {
        assert_eq!(text.matches(sentence).count(), 1, "commands.md: {sentence}");
    }
}
