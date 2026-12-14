//! Lane CFGHOOK of 0.11.2 (register KI-429; Vesper's answers 1 to 3): the hooks and `agent check`
//! under a Git hold. A hook the repository's configuration defines, or a Git version this release
//! does not admit, holds every stop (Vesper's answer 2, item 3: "block every stop while the cause
//! stands"; no client's halt is verified in this tree), is never UNJUDGED nor a pass, runs no
//! judge, and leaves the session's state and the repository's Git directory byte for byte as they
//! were; `agent check` exits 3.
#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives the binary, real Git and temporary repositories"
)]

use deep_diff_forge_testkit::Scratch;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const ISOLATE: [(&str, &str); 2] = [
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
];

fn git(root: &Path, args: &[&str]) -> String {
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
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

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

/// Every file under `dir`, by its path, with its bytes (a link as its target).
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            out.insert(path.clone(), b"<dir>".to_vec());
            out.extend(snapshot(&path));
        } else if kind.is_symlink() {
            let to = std::fs::read_link(&path).unwrap();
            out.insert(path, to.into_os_string().into_encoded_bytes());
        } else {
            out.insert(path.clone(), std::fs::read(&path).unwrap());
        }
    }
    out
}

/// A repository with a committed change and one in its working tree, a home of its own, a
/// canary outside, and a stand-in `git` (`bin`) that is used only where a member puts it first
/// on `PATH`: it says `line` to `git version` and hands every other call to the real Git,
/// recording its subcommand in `calls` (a configuration listing as `listing`). Ruling 6 of the
/// lane, row A5: with the file `garbage` a listing is answered with bytes not in Git's form (no
/// final NUL: the Claude reviewer's case of L2); with `hookdef` it lists a hook definition beside
/// the real listing; each altered listing is recorded as `altered`. With the file `late` naming
/// one of those two, the first command that can run a hook makes that file, so the listings
/// after it (the one after that command first) are altered: a hold first met during the operation.
struct Agent {
    root: PathBuf,
    home: PathBuf,
    bin: PathBuf,
    canary: PathBuf,
    real_path: String,
    _scratch: Scratch,
}

impl Agent {
    fn new(name: &str) -> Self {
        let scratch = Scratch::new(&format!("config-hooks-agent-{name}"));
        let base = std::fs::canonicalize(scratch.path()).unwrap();
        let (home, outside, bin) = (base.join("home"), base.join("outside"), base.join("bin"));
        for dir in [&home, &outside, &bin] {
            std::fs::create_dir(dir).unwrap();
        }
        let root = base.join("repo");
        std::fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q"]);
        std::fs::write(root.join("a.rs"), "fn a() {}\n").unwrap();
        std::fs::write(root.join("t.txt"), "t\n").unwrap();
        std::fs::write(root.join("warden.toml"), "# policy\n").unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "-m", "first"]);
        std::fs::write(root.join("a.rs"), "fn a() {}\nfn b() {}\n").unwrap();
        let real_path = std::env::var("PATH").unwrap();
        let real = String::from_utf8(
            Command::new("sh")
                .args(["-c", "command -v git"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        program(
            &bin.join("git"),
            &format!(
                r#"#!/bin/sh
here='{bin}'
sub=""; take=0
for a in "$@"; do
  if [ "$take" = 1 ]; then take=0; continue; fi
  case "$a" in -c|-C) take=1;; -*) ;; *) sub=$a; break;; esac
done
if [ "$sub" = version ]; then cat "$here/line"; exit 0; fi
case " $* " in *" --list "*"--show-scope"*)
  echo listing >> "$here/calls"
  if [ -f "$here/garbage" ]; then
    echo altered >> "$here/calls"; printf 'local'; printf '\0'; printf 'core.bare'; exit 0
  fi
  if [ -f "$here/hookdef" ]; then
    echo altered >> "$here/calls"; '{real}' "$@"; rc=$?
    printf 'command'; printf '\0'; printf 'hook.ddfprobe.command'; printf '\0'; exit $rc
  fi
  exec '{real}' "$@";;
esac
printf '%s\n' "$sub" >> "$here/calls"
if [ -f "$here/late" ]; then
  case "$sub" in diff|status|add|read-tree|write-tree|update-index) : > "$here/$(cat "$here/late")";; esac
fi
exec '{real}' "$@"
"#,
                bin = bin.display(),
                real = real.trim()
            ),
        );
        Self {
            root,
            home,
            bin,
            canary: outside.join("canary.log"),
            real_path,
            _scratch: scratch,
        }
    }

    /// A configuration hook for `post-index-change` in the repository's own configuration,
    /// running the canary.
    fn define_hook(&self) {
        git(
            &self.root,
            &[
                "config",
                "hook.ddfprobe.command",
                &format!("echo ran >> '{}'", self.canary.display()),
            ],
        );
        git(
            &self.root,
            &["config", "hook.ddfprobe.event", "post-index-change"],
        );
    }

    fn touch(&self) {
        let path = self.root.join("t.txt");
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        let then = file.metadata().unwrap().modified().unwrap();
        file.set_modified(then + std::time::Duration::from_secs(7))
            .unwrap();
    }

    fn canary_runs(&self) -> usize {
        let runs = std::fs::read_to_string(&self.canary)
            .unwrap_or_default()
            .lines()
            .count();
        let _ = std::fs::remove_file(&self.canary);
        runs
    }

    /// The hooks' state and the repository's Git directory, byte for byte.
    fn written(&self) -> (BTreeMap<PathBuf, Vec<u8>>, BTreeMap<PathBuf, Vec<u8>>) {
        (snapshot(&self.home), snapshot(&self.root.join(".git")))
    }

    /// The product with `args` and `input` from the repository, in a cleared environment (with
    /// the stand-in first on `PATH` when `stand_in`): exit code, standard output and error.
    fn run(&self, args: &[&str], input: &str, stand_in: bool) -> (Option<i32>, String, String) {
        self.touch();
        let path = if stand_in {
            format!("{}:{}", self.bin.display(), self.real_path)
        } else {
            self.real_path.clone()
        };
        let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .current_dir(&self.root)
            .env_clear()
            .envs(ISOLATE)
            .env("HOME", &self.home)
            .env("PATH", path)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    fn hook(&self, event: &str, active: bool, stand_in: bool) -> String {
        let name = match event {
            "session-start" => "SessionStart",
            "post-tool" => "PostToolUse",
            _ => "Stop",
        };
        let input = json!({
            "hook_event_name": name,
            "session_id": "cfghook-session",
            "cwd": self.root,
            "stop_hook_active": active,
            "tool_name": "Bash",
            "source": "startup",
        });
        let (code, out, err) = self.run(
            &["agent", "hook", event, "--client", "claude"],
            &input.to_string(),
            stand_in,
        );
        assert_eq!(code, Some(0), "{event}: {err}");
        out
    }
}

/// Vesper's answer 2, item 3, verbatim.
const HOLD_CONFIGURATION: &str = "HOLD (this stop is blocked): the effective Git configuration defines a hook. DDF stopped before any answer-producing repository command or judge ran. Remove the hook definition, or scope it away from this repository and from DDF's Git configuration.";

/// Vesper's answers 1 (section 6) and 2 (item 3), and ruling 1 of the lane, row 6: a hook in the
/// repository's configuration holds the first stop and every stop that follows a block (no
/// client's halt is verified in this tree), with her words, never UNJUDGED nor a pass; the
/// session's start and a tool's end say HOLD; `agent check` exits 3; no hook ran; the hooks'
/// state and the repository's Git directory are byte for byte as they were. Plain Git runs the
/// same hook (the positive control).
#[test]
fn a_configuration_hook_holds_every_stop_and_writes_nothing() {
    let a = Agent::new("configuration");
    // a session with state, before the hook is defined (the control: the hooks write here)
    let _ = a.hook("session-start", false, false);
    let (state, _) = a.written();
    assert!(
        state
            .keys()
            .any(|path| path.extension().is_some_and(|e| e == "json")),
        "(control) the session's start wrote no state: {:?}",
        state.keys().collect::<Vec<_>>()
    );
    a.define_hook();
    let before = a.written();
    for (n, active) in [false, true, true].into_iter().enumerate() {
        let said: Value = serde_json::from_str(a.hook("stop", active, false).trim())
            .unwrap_or_else(|e| panic!("stop {n}: {e}"));
        assert_eq!(said["decision"], "block", "stop {n}: {said}");
        assert_eq!(said["reason"], HOLD_CONFIGURATION, "stop {n}");
        assert!(said.get("continue").is_none(), "stop {n} halted: {said}");
        assert_eq!(a.written(), before, "stop {n} wrote");
    }
    for event in ["session-start", "post-tool"] {
        let said: Value = serde_json::from_str(a.hook(event, false, false).trim()).unwrap();
        let message = said["systemMessage"].as_str().unwrap_or_default();
        assert!(
            message.starts_with("deep-diff-forge: HOLD."),
            "{event}: {said}"
        );
        assert!(!message.contains("UNJUDGED"), "{event}: {said}");
        assert_eq!(a.written(), before, "{event} wrote");
    }
    let (code, _, err) = a.run(&["agent", "check"], "", false);
    assert_eq!(code, Some(3), "agent check: {err}");
    assert!(
        err.contains("HOLD: the effective Git configuration defines a hook"),
        "{err}"
    );
    assert_eq!(a.canary_runs(), 0, "the configuration hook ran");
    assert_eq!(a.written(), before, "agent check wrote");
    // The positive control: plain Git runs it.
    a.touch();
    let _ = Command::new("git")
        .current_dir(&a.root)
        .envs(ISOLATE)
        .args(["-c", "core.hooksPath=/dev/null", "diff", "--quiet", "HEAD"])
        .status()
        .unwrap();
    assert_eq!(
        a.canary_runs(),
        1,
        "(control) plain Git did not run the hook"
    );
}

/// Vesper's answers 1 (section 6) and 2 (item 3): a Git this release does not admit holds every
/// stop with her words, starts no repository-dependent Git (the stand-in records none), writes
/// nothing, and `agent check` exits 3; there is no override for the hooks.
#[test]
fn an_unadmitted_git_holds_every_stop_with_no_repository_git() {
    let a = Agent::new("version");
    let _ = a.hook("session-start", false, false);
    for (line, words) in [
        (
            "git version 2.57.0",
            "HOLD (this stop is blocked): Git 2.57 is newer than the versions this DDF release audited for configuration hooks. No repository-dependent Git command or judge ran. Install a DDF release that admits Git 2.57, or use an audited Git version.",
        ),
        (
            "git version 2.54.1",
            "HOLD (this stop is blocked): Git 2.54.1 implements configuration hooks without an event-wide disable mechanism this DDF release admits. No repository-dependent Git command or judge ran. Use an audited Git version.",
        ),
    ] {
        std::fs::write(a.bin.join("line"), format!("{line}\n")).unwrap();
        let _ = std::fs::remove_file(a.bin.join("calls"));
        let before = a.written();
        for active in [false, true] {
            let said: Value = serde_json::from_str(a.hook("stop", active, true).trim()).unwrap();
            assert_eq!(said["decision"], "block", "{line}: {said}");
            assert_eq!(said["reason"], words, "{line}");
        }
        let (code, _, err) = a.run(&["agent", "check"], "", true);
        assert_eq!(code, Some(3), "{line}: agent check: {err}");
        assert_eq!(a.written(), before, "{line}: written");
        assert_eq!(
            std::fs::read_to_string(a.bin.join("calls")).unwrap_or_default(),
            "",
            "{line}: a repository-dependent Git ran"
        );
    }
    // (control) the stand-in with an audited line lets the hooks read
    std::fs::write(a.bin.join("line"), "git version 2.56.1\n").unwrap();
    let _ = a.hook("stop", false, true);
    assert!(
        !std::fs::read_to_string(a.bin.join("calls"))
            .unwrap_or_default()
            .is_empty(),
        "(control) the stand-in ran no Git"
    );
}

/// Lane CARRY of 0.11.3, Q-V2 (Vesper's answer 4, build consequence: "the hook surface retains its
/// event contract"): off Linux, the stand-in saying Apple's line holds every stop with the vendor
/// refusal and the strict start policy's words, starts no Git (the probe's own included), writes
/// nothing, and `agent check` exits 3; an audited line lets the hooks read (the control).
#[cfg(not(target_os = "linux"))]
#[test]
fn apples_line_holds_every_stop_under_the_strict_policy() {
    use deep_diff_forge_core::git_admission::{VENDOR_NOT_ADMITTED, probe::STRICT_REFUSAL};
    let a = Agent::new("apple-strict");
    let _ = a.hook("session-start", false, false);
    std::fs::write(a.bin.join("line"), "git version 2.39.5 (Apple Git-154)\n").unwrap();
    let _ = std::fs::remove_file(a.bin.join("calls"));
    let before = a.written();
    let words = format!(
        "HOLD (this stop is blocked): {VENDOR_NOT_ADMITTED} (`git version` said: 2.39.5 (Apple Git-154); its capability probe: {STRICT_REFUSAL}). No repository-dependent Git command or judge ran."
    );
    for active in [false, true] {
        let said: Value = serde_json::from_str(a.hook("stop", active, true).trim()).unwrap();
        assert_eq!(said["decision"], "block", "{said}");
        assert_eq!(said["reason"], words.as_str(), "{said}");
    }
    let (code, _, err) = a.run(&["agent", "check"], "", true);
    assert_eq!(code, Some(3), "agent check: {err}");
    assert_eq!(a.written(), before, "written");
    assert_eq!(
        std::fs::read_to_string(a.bin.join("calls")).unwrap_or_default(),
        "",
        "a Git ran under Apple's line"
    );
    // (control) an audited line lets the hooks read
    std::fs::write(a.bin.join("line"), "git version 2.56.1\n").unwrap();
    let _ = a.hook("stop", false, true);
    assert!(
        !std::fs::read_to_string(a.bin.join("calls"))
            .unwrap_or_default()
            .is_empty(),
        "(control) the stand-in ran no Git"
    );
}

/// Vesper's four texts by cause and phase (answer 8, section 3), verbatim.
const HOLD_UNREADABLE: &str = "HOLD (this stop is blocked): DDF could not read Git's configuration listing in the expected form. It cannot tell whether the configuration defines a hook. DDF stopped before any answer-producing repository command or judge ran. Check the Git installation and configuration, then retry.";
const HOLD_LATE_DEFINITION: &str = "HOLD (this stop is blocked): DDF encountered a Git configuration hook during this operation. A hook may already have run. DDF discarded the answer. Earlier work and records may remain. Remove the hook definition, or scope it away from this repository and from DDF's Git configuration.";
const HOLD_LATE_UNREADABLE: &str = "HOLD (this stop is blocked): DDF could not read Git's configuration listing in the expected form during this operation. It cannot tell whether the configuration defines a hook, and a hook may already have run. DDF discarded the answer. Earlier work and records may remain. Check the Git installation and configuration, then retry.";
/// Her two sentences after the cause, at a session's start and a tool's end, in both phases.
const HOLD_NO_PASS: &str = "DDF recorded no pass. Each later Stop invocation that reaches this hook is blocked while the cause stands; the client may cap or override repeated blocks.";
/// Her sentence for an initial hold only.
const RECORDED_NOTHING: &str = "This hook recorded nothing.";

/// A cause as every caller but the stop says it.
fn cause(stop_words: &str) -> &str {
    stop_words
        .strip_prefix("HOLD (this stop is blocked): ")
        .unwrap()
}

impl Agent {
    /// A stand-in judge (`bin/judge`) that records each run in `bin/judge.log` and says nothing.
    fn judge(&self) -> String {
        let judge = self.bin.join("judge");
        program(
            &judge,
            &format!(
                "#!/bin/sh\nif [ \"$1\" = check ] && [ \"$2\" = --help ]; then exit 0; fi\necho ran >> '{}'\nexit 0\n",
                self.bin.join("judge.log").display()
            ),
        );
        judge.display().to_string()
    }

    fn judged(&self) -> bool {
        self.bin.join("judge.log").exists()
    }

    /// The stand-in with `version` audited and no alteration; its record emptied.
    fn plain(&self) {
        std::fs::write(self.bin.join("line"), "git version 2.56.1\n").unwrap();
        for name in ["garbage", "hookdef", "late", "calls"] {
            let _ = std::fs::remove_file(self.bin.join(name));
        }
    }

    /// Every listing from the first altered, `kind` (`garbage` or `hookdef`): an initial hold.
    fn initial(&self, kind: &str) {
        self.plain();
        std::fs::write(self.bin.join(kind), "").unwrap();
    }

    /// The listings after the first command that can run a hook altered: a late hold.
    fn late(&self, kind: &str) {
        self.plain();
        std::fs::write(self.bin.join("late"), kind).unwrap();
    }

    /// The stand-in's record: each call's subcommand, `listing`, and `altered` after an altered
    /// listing.
    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.bin.join("calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// Whether the first altered listing follows a command that can run a hook (a post-command
    /// listing, met during the operation) after at least one clean listing.
    fn altered_after_a_command(&self) -> bool {
        let calls = self.calls();
        let Some(at) = calls.iter().position(|call| call == "altered") else {
            return false;
        };
        at >= 2
            && calls[..at - 1].iter().any(|call| call == "listing")
            && matches!(
                calls[at - 2].as_str(),
                "diff" | "status" | "add" | "read-tree" | "write-tree" | "update-index"
            )
    }

    /// `agent hook EVENT` with the stand-in first on `PATH` and the stand-in judge, parsed.
    fn hook_json(&self, event: &str, active: bool) -> Value {
        self.hook_in(event, "cfghook-session", active)
    }

    /// [`Agent::hook_json`] for the session `session`.
    fn hook_in(&self, event: &str, session: &str, active: bool) -> Value {
        let name = match event {
            "session-start" => "SessionStart",
            "post-tool" => "PostToolUse",
            _ => "Stop",
        };
        let input = json!({
            "hook_event_name": name,
            "session_id": session,
            "cwd": self.root,
            "stop_hook_active": active,
            "tool_name": "Bash",
            "source": "startup",
        });
        let judge = self.judge();
        let mut args = vec!["agent", "hook", event, "--client", "claude"];
        if event == "stop" {
            args.extend(["--judge", judge.as_str()]);
        }
        let (code, out, err) = self.run(&args, &input.to_string(), true);
        assert_eq!(code, Some(0), "{event}: {err}");
        // (a hook that is not held may answer with plain text: Claude Code reads a start's plain
        // standard output as context; that text is kept as one JSON string)
        serde_json::from_str(out.trim()).unwrap_or(Value::String(out))
    }

    /// `agent doctor --gate` (with `--json` when `json`) with the stand-in: exit, stdout, stderr.
    fn doctor_gate(&self, json: bool) -> (Option<i32>, String, String) {
        let judge = self.judge();
        let mut args = vec!["agent", "doctor", "--gate", "--judge", judge.as_str()];
        if json {
            args.push("--json");
        }
        self.run(&args, "", true)
    }

    /// `agent check` against `HEAD` with the stand-in judge: exit, stdout, stderr.
    fn check(&self) -> (Option<i32>, String, String) {
        let judge = self.judge();
        self.run(
            &[
                "agent",
                "check",
                "--base",
                "HEAD",
                "--judge",
                judge.as_str(),
            ],
            "",
            true,
        )
    }
}

/// Ruling 6 of the lane, row A5, Vesper's member 1 (answer 8, section 3) with the Claude
/// reviewer's case of L2 as one input: a hook definition and an unreadable listing met at the
/// first look produce different words at the stop, the session's start, a tool's end, `agent
/// check`, `agent doctor --gate`, `agent verify-branch` and `agent policy-accept`; both run no
/// judge, write no document and leave the session's state and the repository's Git directory as
/// they were. Plants A5-P3 (the first look's definition read as unreadable) and A5-P4 (the first
/// look's unreadable listing read as a definition) each turn this member red on its own cause.
#[test]
fn an_initial_definition_and_an_initial_unreadable_listing_hold_with_different_words() {
    let a = Agent::new("initial-causes");
    a.plain();
    let _ = a.hook_json("session-start", false);
    let before = a.written();
    for (kind, words) in [
        ("hookdef", HOLD_CONFIGURATION),
        ("garbage", HOLD_UNREADABLE),
    ] {
        a.initial(kind);
        let said = a.hook_json("stop", false);
        assert_eq!(said["decision"], "block", "{kind}: {said}");
        assert_eq!(said["reason"], words, "INITIAL {kind}: the stop's cause");
        for event in ["session-start", "post-tool"] {
            let said = a.hook_json(event, false);
            assert_eq!(
                said["systemMessage"],
                format!(
                    "deep-diff-forge: HOLD. {} {RECORDED_NOTHING} {HOLD_NO_PASS}",
                    cause(words)
                ),
                "INITIAL {kind}: {event}'s words"
            );
        }
        let (code, out, err) = a.check();
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (
                Some(3),
                "",
                format!(
                    "error: the check returned no judgement: HOLD: {}\n",
                    cause(words)
                )
                .as_str()
            ),
            "INITIAL {kind}: agent check"
        );
        for json in [false, true] {
            let (code, out, err) = a.doctor_gate(json);
            assert_eq!(
                (code, out.as_str(), err.as_str()),
                (
                    Some(3),
                    "",
                    format!(
                        "error: agent doctor --gate could not complete its repository checks: HOLD: {}\n",
                        cause(words)
                    )
                    .as_str()
                ),
                "INITIAL {kind}: agent doctor --gate (json {json})"
            );
        }
        let (code, out, err) = a.run(&["agent", "verify-branch", "HEAD~1..HEAD"], "", true);
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (
                Some(3),
                "",
                format!(
                    "error: verify-branch verified nothing: HOLD: {}\n",
                    cause(words)
                )
                .as_str()
            ),
            "INITIAL {kind}: agent verify-branch"
        );
        let (code, _, err) = a.run(
            &[
                "agent",
                "policy-accept",
                "--commit",
                "HEAD",
                "--yes-from-pipe",
            ],
            "",
            true,
        );
        assert_eq!(
            (code, err.as_str()),
            (
                Some(3),
                format!(
                    "error: policy-accept accepted nothing: HOLD: {}\n",
                    cause(words)
                )
                .as_str()
            ),
            "INITIAL {kind}: agent policy-accept"
        );
        assert!(!a.judged(), "INITIAL {kind}: a judge ran");
        assert_eq!(
            a.written(),
            before,
            "INITIAL {kind}: state or Git directory written"
        );
    }
    assert_ne!(HOLD_CONFIGURATION, HOLD_UNREADABLE);
}

/// Ruling 6 of the lane, row A5, Vesper's members 2 and 3: a hook definition, or an unreadable
/// listing, first exposed by the listing after a command during a stop's reading gives her late
/// words (it does not say that earlier work or records are absent; the unreadable one does not say
/// that a hook exists) and the answer is discarded: the stop blocks with those words and no judge
/// verdict. Plants A5-P2 (the late phase read as initial), A5-P5 and A5-P6 (the late causes
/// swapped) each turn this member red on its own row.
#[test]
fn a_cause_first_met_after_a_command_holds_with_the_late_words() {
    let a = Agent::new("late-causes");
    a.plain();
    let _ = a.hook_json("session-start", false);
    for (kind, words) in [
        ("hookdef", HOLD_LATE_DEFINITION),
        ("garbage", HOLD_LATE_UNREADABLE),
    ] {
        a.late(kind);
        let said = a.hook_json("stop", false);
        assert!(
            a.altered_after_a_command(),
            "(control) {kind}: no listing after a command was altered: {:?}",
            a.calls()
        );
        assert_eq!(said["decision"], "block", "LATE {kind}: {said}");
        assert_eq!(said["reason"], words, "LATE {kind}: the stop's cause");
        let reason = said["reason"].as_str().unwrap();
        assert!(
            !reason.contains("recorded nothing")
                && reason.contains("Earlier work and records may remain."),
            "LATE {kind}: the words say earlier work or records are absent"
        );
        if kind == "garbage" {
            assert!(
                !reason.contains("encountered a Git configuration hook")
                    && !reason.contains("configuration defines a hook."),
                "LATE {kind}: the words say a hook exists"
            );
        }
    }
}

/// Ruling 6 of the lane, row A5, Vesper's member 4: at a session's start and a tool's end, "This
/// hook recorded nothing." is said for an initial hold and not for a late one; her two sentences
/// follow the cause in both. Plants A5-P7 (the sentence in both phases) and A5-P8 (in neither)
/// each turn this member red.
#[test]
fn session_start_and_post_tool_say_recorded_nothing_only_for_an_initial_hold() {
    let a = Agent::new("recorded-nothing");
    a.plain();
    let _ = a.hook_json("session-start", false);
    for event in ["session-start", "post-tool"] {
        a.initial("hookdef");
        let said = a.hook_json(event, false);
        assert_eq!(
            said["systemMessage"],
            format!(
                "deep-diff-forge: HOLD. {} {RECORDED_NOTHING} {HOLD_NO_PASS}",
                cause(HOLD_CONFIGURATION)
            ),
            "RECORDED NOTHING, initial {event}"
        );
        a.late("hookdef");
        let said = a.hook_json(event, false);
        assert!(
            a.altered_after_a_command(),
            "(control) {event}: no listing after a command was altered: {:?}",
            a.calls()
        );
        assert_eq!(
            said["systemMessage"],
            format!(
                "deep-diff-forge: HOLD. {} {HOLD_NO_PASS}",
                cause(HOLD_LATE_DEFINITION)
            ),
            "RECORDED NOTHING, late {event}"
        );
    }
}

/// Ruling 6 of the lane, row A5, Vesper's member 5 (answer 8) and her six assertions for `agent
/// doctor --gate` (answer 10): after a late refusal `agent check` says "error: the check returned
/// no judgement: HOLD: {cause}" with the late cause; `agent doctor --gate`, in human and `--json`
/// form, exits 3 with zero bytes on stdout and exactly one line on stderr, "error: agent doctor
/// --gate could not complete its repository checks: HOLD: {cause}" with the late cause, and no
/// `FAIL patch`, `UNJUDGED` or "chain is not ready"; the refusal was met after the door's clean
/// listing, by a listing after a command of the gate (the mark names this gate's refusal). The
/// control: an ordinary failed link still exits 7 with its document. Plants A5-P9 (the check's
/// old line) and A5-P10 (the doctor's guard removed) each turn this member red on its own rows.
#[test]
fn agent_check_and_doctor_gate_say_the_corrected_conclusion_after_a_late_refusal() {
    let a = Agent::new("late-doors");
    a.plain();
    let _ = a.hook_json("session-start", false);
    // (control) an ordinary gate failure (the stand-in judge gives no verdict): exit 7, a document
    a.plain();
    let (code, out, err) = a.doctor_gate(false);
    assert_eq!(code, Some(7), "(control) an ordinary failed link: {err}");
    assert!(
        out.contains("FAIL"),
        "(control) no document of the failed links: {out}"
    );
    for (kind, words) in [
        ("hookdef", HOLD_LATE_DEFINITION),
        ("garbage", HOLD_LATE_UNREADABLE),
    ] {
        a.late(kind);
        let (code, out, err) = a.check();
        assert!(
            a.altered_after_a_command(),
            "(control) check, {kind}: no listing after a command was altered: {:?}",
            a.calls()
        );
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (
                Some(3),
                "",
                format!(
                    "error: the check returned no judgement: HOLD: {}\n",
                    cause(words)
                )
                .as_str()
            ),
            "LATE CHECK {kind}"
        );
        for json in [false, true] {
            a.late(kind);
            let (code, out, err) = a.doctor_gate(json);
            assert!(
                a.altered_after_a_command(),
                "(control) doctor, {kind}: no listing after a command was altered: {:?}",
                a.calls()
            );
            assert_eq!(
                (code, out.as_str(), err.as_str()),
                (
                    Some(3),
                    "",
                    format!(
                        "error: agent doctor --gate could not complete its repository checks: HOLD: {}\n",
                        cause(words)
                    )
                    .as_str()
                ),
                "LATE DOCTOR {kind} (json {json})"
            );
            for absent in ["FAIL patch", "UNJUDGED", "chain is not ready"] {
                assert!(
                    !out.contains(absent) && !err.contains(absent),
                    "LATE DOCTOR {kind} (json {json}): {absent}"
                );
            }
        }
    }
}

/// Vesper's words for a range whose base a later hook recorded (answer 11), up to `{short}`.
const RANGE_RECORDED: &str = "which HEAD named when the project/base now kept for this session was recorded; commits already present before that record are outside this session's judged range; this includes commits pulled or made by others since then";
/// The start of her missing-start note (answer 11).
const START_NOT_RECORDED: &str = "This session's start was not recorded: the project/base now kept for it was recorded when a later hook first completed the baseline record, so work committed before that record is judged only where the project's ledger has it as made after the project was first recorded and with no stop's verdict; otherwise it was not judged. To have work judged from the session's start, resolve any Git hold and start a new session with the session-start hook installed before the session begins (";

impl Agent {
    /// The one session state the hooks keep under the home: its project's `base` and
    /// `by_start`, or `None` when no state names a project.
    fn kept_project(&self) -> Option<(String, bool)> {
        let mut found = Vec::new();
        for (path, bytes) in snapshot(&self.home) {
            let Ok(text) = String::from_utf8(bytes) else {
                continue;
            };
            for line in text.lines() {
                let Ok(value) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
                if let Some(project) = value.get("project").filter(|p| p.is_object()) {
                    found.push((
                        path.clone(),
                        project["base"].as_str().unwrap_or_default().to_owned(),
                        project["by_start"].as_bool().unwrap_or(true),
                    ));
                }
            }
        }
        assert!(found.len() <= 1, "more than one session state: {found:?}");
        found.pop().map(|(_, base, by_start)| (base, by_start))
    }

    /// A commit of everything in the working tree with plain Git (not the stand-in), named
    /// `message`: its id.
    fn commit_all(&self, message: &str) -> String {
        git(&self.root, &["add", "-A"]);
        git(&self.root, &["commit", "-q", "-m", message]);
        git(&self.root, &["rev-parse", "HEAD"]).trim().to_owned()
    }

    /// What a stop says, whichever field it is in.
    fn stop_words(&self, session: &str) -> String {
        let said = self.hook_in("stop", session, false);
        format!(
            "{} {}",
            said["reason"].as_str().unwrap_or_default(),
            said["systemMessage"].as_str().unwrap_or_default()
        )
    }
}

/// Ruling 6 of lane CFGHOOK, row C7 (Vesper's answer 11, section 3): a held session start, a
/// commit made while it is held, the hold removed. Step 1: the start says HOLD and writes nothing.
/// Steps 2 and 3: the first unheld hook (a tool's end) records the commit `C` made during the
/// hold as the base, with `by_start` false. Step 4: a stop after a further change names the range
/// from `C` in her words, says her missing-start note, and says neither "when this session's hooks
/// first ran" nor "changes since this session began"; `C` and what came before it are not named as
/// judged. Plants C7-P1a and C7-P1b restore the old wording, C7-P2 changes the baseline flag,
/// C7-P3 omits the clean-stop note and C7-P4 removes the clause excluding commits already present.
/// Each fails a named assertion.
#[test]
fn a_held_start_then_a_later_hook_records_the_base_where_head_then_was() {
    let a = Agent::new("held-start");
    a.judge();
    a.commit_all("work before the session");
    // 1: the held start writes nothing
    a.initial("hookdef");
    let before = a.written();
    let said = a.hook_in("session-start", "held", false);
    assert!(
        said["systemMessage"]
            .as_str()
            .is_some_and(|m| m.starts_with("deep-diff-forge: HOLD. ")),
        "C7 STEP 1: the held start did not say HOLD: {said}"
    );
    assert_eq!(a.written(), before, "C7 STEP 1: the held start wrote state");
    assert_eq!(a.kept_project(), None, "C7 STEP 1: a project was kept");
    // 2: a commit while the hold stands, then the cause removed
    std::fs::write(a.root.join("c.rs"), "fn c() {}\n").unwrap();
    let c = a.commit_all("made while the start was held");
    a.plain();
    // 3: the first unheld hook records C, not by the start
    let _ = a.hook_in("post-tool", "held", false);
    assert_eq!(
        a.kept_project(),
        Some((c.clone(), false)),
        "C7 STEP 3: the first unheld hook did not record C with by_start false"
    );
    // 4: a stop after a distinct change: the range from C in her words, her note
    std::fs::write(a.root.join("d.rs"), "fn d() {}\n").unwrap();
    let said = a.stop_words("held");
    assert!(
        said.contains(&format!(
            "changes since commit {}, {RANGE_RECORDED}",
            &c[..7]
        )),
        "C7 STEP 4 RANGE: not the range from C in her words: {said}"
    );
    assert!(
        said.contains(START_NOT_RECORDED),
        "C7 STEP 4 NOTE: not her missing-start note: {said}"
    );
    for old in [
        "when this session's hooks first ran",
        "changes since this session began",
    ] {
        assert!(!said.contains(old), "C7 STEP 4 OLD WORDS: {old}: {said}");
    }
}

/// Ruling 6 of lane CFGHOOK, row C7, step 5: a stop that is the first unheld hook after a held
/// start, on a clean tree, still says her missing-start note (the recovery never passes in
/// silence), and records the base with `by_start` false. Plant C7-P3 (no note on a clean first
/// stop) turns this member red.
#[test]
fn a_stop_that_is_the_first_unheld_hook_on_a_clean_tree_says_the_start_was_not_recorded() {
    let a = Agent::new("held-start-stop");
    a.judge();
    a.commit_all("work before the session");
    a.initial("hookdef");
    let _ = a.hook_in("session-start", "held", false);
    std::fs::write(a.root.join("c.rs"), "fn c() {}\n").unwrap();
    let c = a.commit_all("made while the start was held");
    a.plain();
    let said = a.stop_words("held");
    assert!(
        said.contains(START_NOT_RECORDED),
        "C7 STEP 5 NOTE: a clean first stop did not say the start was not recorded: {said}"
    );
    assert_eq!(
        a.kept_project(),
        Some((c, false)),
        "C7 STEP 5: the stop did not record C with by_start false"
    );
}

/// Ruling 6 of lane CFGHOOK, row C7, her two controls: with no session-start hook at all, the
/// first tool's end records the base with `by_start` false and a stop says the corrected words;
/// a fresh session whose unheld start ran records `by_start` true and says "changes since this
/// session began".
#[test]
fn the_missing_start_recovery_and_a_recorded_start_keep_their_records() {
    let a = Agent::new("no-start");
    a.judge();
    let head = a.commit_all("work before the session");
    a.plain();
    let _ = a.hook_in("post-tool", "none", false);
    assert_eq!(
        a.kept_project(),
        Some((head.clone(), false)),
        "C7 CONTROL 1: no start hook, by_start false"
    );
    std::fs::write(a.root.join("d.rs"), "fn d() {}\n").unwrap();
    let said = a.stop_words("none");
    assert!(
        said.contains(&format!(
            "changes since commit {}, {RANGE_RECORDED}",
            &head[..7]
        )) && said.contains(START_NOT_RECORDED),
        "C7 CONTROL 1: the corrected words: {said}"
    );
    let b = Agent::new("recorded-start");
    b.judge();
    let head = b.commit_all("work before the session");
    b.plain();
    let _ = b.hook_in("session-start", "started", false);
    assert_eq!(
        b.kept_project(),
        Some((head.clone(), true)),
        "C7 CONTROL 2: an unheld start records by_start true"
    );
    std::fs::write(b.root.join("d.rs"), "fn d() {}\n").unwrap();
    let said = b.stop_words("started");
    // (the ordinary range in the words of lane CLI of 0.11.3, register KI-362: carried by lane
    // CARRY)
    assert!(
        said.contains(&format!(
            "changes measured from commit {}, where this session began",
            &head[..7]
        )) && !said.contains(START_NOT_RECORDED),
        "C7 CONTROL 2: the ordinary range: {said}"
    );
}
