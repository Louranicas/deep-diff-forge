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
/// recording its subcommand in `calls`.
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
printf '%s\n' "$sub" >> "$here/calls"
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
