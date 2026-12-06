//! KI-019 (lane C2.4 of 0.11.2): three of the variables Git itself clears when it starts a Git
//! process in another repository (`local_repo_env` in Git 2.56.1's `environment.c`) were not
//! removed from the environment `review_change`'s Git inherits: `GIT_SHALLOW_FILE`,
//! `GIT_REPLACE_REF_BASE` and `GIT_IMPLICIT_WORK_TREE`. Measured on the base (`d4b4de4a`): a shallow
//! file outside the allowed root naming `HEAD` made a range read answer "`HEAD~1` does not name a
//! commit", and a FIFO there was opened by every read (the other two changed no answer, since
//! replace refs are already off and the acquisition names its Git directory and top level). Each
//! is in `deep_diff_forge_core::git::ENV_REMOVED` now: a `git` first in `PATH` records, for every
//! call, whether the variable reached it; one member per variable, and the shallow file's answer
//! is the answer without it.
#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives git, the binary and temp directories"
)]

use deep_diff_forge_testkit::Scratch;
use serde_json::{Value, json};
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
            "commit.gpgSign=false",
            "-c",
            "init.defaultBranch=main",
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

/// A repository under an allowed root (two commits, a change in the working tree and one
/// staged), a directory outside it, a home, and the recording `git`.
struct Probe {
    root: PathBuf,
    allowed: PathBuf,
    outside: PathBuf,
    home: PathBuf,
    bin: PathBuf,
    log: PathBuf,
    _scratch: Scratch,
}

/// The variables of this file, in the order the recording `git` writes them.
const NAMES: [&str; 3] = [
    "GIT_SHALLOW_FILE",
    "GIT_REPLACE_REF_BASE",
    "GIT_IMPLICIT_WORK_TREE",
];

impl Probe {
    fn new(name: &str) -> Self {
        let scratch = Scratch::new(&format!("git-local-env-{name}"));
        let base = std::fs::canonicalize(scratch.path()).unwrap();
        let (allowed, outside, home, bin) = (
            base.join("allowed"),
            base.join("outside"),
            base.join("home"),
            base.join("bin"),
        );
        for dir in [&allowed, &outside, &home, &bin] {
            std::fs::create_dir(dir).unwrap();
        }
        let root = allowed.join("repo");
        std::fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q"]);
        std::fs::write(root.join("f.txt"), "one\n").unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "-m", "first"]);
        std::fs::write(root.join("f.txt"), "one\ntwo\n").unwrap();
        git(&root, &["commit", "-q", "-am", "second"]);
        std::fs::write(root.join("f.txt"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(root.join("g.txt"), "staged\n").unwrap();
        git(&root, &["add", "g.txt"]);
        let log = base.join("calls.log");
        let real = String::from_utf8(
            Command::new("sh")
                .args(["-c", "command -v git"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        let script = format!(
            "#!/bin/sh\nprintf '%s|%s|%s %s\\n' \"${{GIT_SHALLOW_FILE-unset}}\" \"${{GIT_REPLACE_REF_BASE-unset}}\" \"${{GIT_IMPLICIT_WORK_TREE-unset}}\" \"$*\" >> '{log}'\nexec '{real}' \"$@\"\n",
            log = log.display(),
            real = real.trim()
        );
        // Written and made executable by a child process (ETXTBSY).
        let made = Command::new("sh")
            .args([
                "-c",
                "printf '%s' \"$1\" > \"$2\" && chmod 755 \"$2\"",
                "sh",
                &script,
                bin.join("git").to_str().unwrap(),
            ])
            .status()
            .unwrap();
        assert!(made.success());
        Self {
            root,
            allowed,
            outside,
            home,
            bin,
            log,
            _scratch: scratch,
        }
    }

    /// `review_change` over `mcp` for the range, the working tree and the index, with `extra`
    /// in the server's environment: each answer's text.
    fn answers(&self, extra: &[(&str, &str)]) -> Vec<String> {
        let repo = self.root.to_str().unwrap();
        let calls = [
            json!({"selection": "range", "range": "HEAD~1..HEAD"}),
            json!({"selection": "working_tree"}),
            json!({"selection": "staged"}),
        ];
        let mut lines = vec![
            json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}}),
        ];
        for (n, call) in calls.iter().enumerate() {
            let mut arguments = call.clone();
            arguments["repo"] = json!(repo);
            arguments["view"] = json!("hunks");
            lines.push(json!({"jsonrpc": "2.0", "id": n + 1, "method": "tools/call", "params": {"name": "review_change", "arguments": arguments}}));
        }
        let mut input = String::new();
        for line in &lines {
            input.push_str(&line.to_string());
            input.push('\n');
        }
        let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .args(["mcp", "--allow-repo", self.allowed.to_str().unwrap()])
            .envs(ISOLATE)
            .env("HOME", &self.home)
            .env(
                "PATH",
                format!("{}:{}", self.bin.display(), std::env::var("PATH").unwrap()),
            )
            .envs(extra.iter().copied())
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
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .skip(1)
            .map(|line| {
                let answer: Value = serde_json::from_str(line).unwrap();
                answer["result"]["content"][0]["text"]
                    .as_str()
                    .map_or_else(|| answer.to_string(), str::to_owned)
            })
            .collect()
    }

    /// Every recorded call, read and cleared: the three values, then the arguments.
    fn calls(&self) -> Vec<([String; 3], String)> {
        let text = std::fs::read_to_string(&self.log).unwrap_or_default();
        let _ = std::fs::remove_file(&self.log);
        text.lines()
            .map(|line| {
                let (values, args) = line.split_once(' ').unwrap_or((line, ""));
                let mut v = values.splitn(3, '|').map(str::to_owned);
                (
                    [
                        v.next().unwrap_or_default(),
                        v.next().unwrap_or_default(),
                        v.next().unwrap_or_default(),
                    ],
                    args.to_owned(),
                )
            })
            .collect()
    }
}

/// One member per variable: set in the server's environment, it reaches none of the Git calls of
/// `review_change` (positive control: the reads made Git calls, a `diff` among them), and the
/// three answers are the answers without it.
#[test]
fn the_variables_git_clears_for_another_repository_never_reach_review_changes_git() {
    let p = Probe::new("members");
    let control = p.answers(&[]);
    assert_eq!(control.len(), 3, "{control:?}");
    assert!(
        control
            .iter()
            .all(|text| text.contains("f.txt") || text.contains("g.txt")),
        "(control) {control:?}"
    );
    let _ = p.calls();
    let head = git(&p.root, &["rev-parse", "HEAD"]);
    let shallow = p.outside.join("shallow");
    std::fs::write(&shallow, format!("{head}\n")).unwrap();
    let shallow = shallow.to_str().unwrap().to_owned();
    for (at, (name, value)) in [
        (NAMES[0], shallow.as_str()),
        (NAMES[1], "refs/outside/"),
        (NAMES[2], "0"),
    ]
    .into_iter()
    .enumerate()
    {
        let answers = p.answers(&[(name, value)]);
        let calls = p.calls();
        assert!(
            calls.len() >= 3 && calls.iter().any(|(_, args)| args.contains(" diff ")),
            "(control) {name}: the reads made no Git calls through the recording git: {calls:?}"
        );
        let reached: Vec<_> = calls
            .iter()
            .filter(|(values, _)| values[at] != "unset")
            .collect();
        assert!(
            reached.is_empty(),
            "{name} reached review_change's Git: {reached:?}"
        );
        assert_eq!(
            answers, control,
            "{name} in the server's environment changed an answer"
        );
    }
}

/// Lane C2.4 of 0.11.2 (ruling 0, Q2): two of Git's pathspec variables changed what the hooks'
/// Git read (measured: `GIT_LITERAL_PATHSPECS=1` made `agent check` say "the base commit has no
/// policy file" where it has one, `GIT_ICASE_PATHSPECS=1` made the policy's `git ls-tree` fail).
/// Each is removed from every Git call now: with it in the environment `agent check` reads the
/// policy and runs the judge, as it does without (the control).
#[test]
fn the_pathspec_variables_never_reach_the_hooks_git() {
    let p = Probe::new("pathspec");
    std::fs::write(p.root.join("warden.toml"), "# policy\n").unwrap();
    git(&p.root, &["add", "warden.toml"]);
    git(&p.root, &["commit", "-q", "-m", "policy"]);
    std::fs::write(p.root.join("h.rs"), "fn h() {}\n").unwrap();
    let judge = p.home.join("judge");
    let made = Command::new("sh")
        .args([
            "-c",
            "printf '#!/bin/sh\\nexit 3\\n' > \"$1\" && chmod 755 \"$1\"",
            "sh",
            judge.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(made.success());
    let check = |extra: &[(&str, &str)]| {
        let out = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .current_dir(&p.root)
            .envs(ISOLATE)
            .env("HOME", &p.home)
            .env_remove("XDG_STATE_HOME")
            .env_remove("CLAUDE_PROJECT_DIR")
            .envs(extra.iter().copied())
            .args(["agent", "check", "--judge", judge.to_str().unwrap()])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let control = check(&[]);
    assert!(
        control.contains("the judge could not read its inputs or its environment (exit 3)"),
        "(control) {control}"
    );
    for name in ["GIT_LITERAL_PATHSPECS", "GIT_ICASE_PATHSPECS"] {
        let said = check(&[(name, "1")]);
        assert!(
            said.contains("the judge could not read its inputs or its environment (exit 3)")
                && !said.contains("has no policy file")
                && !said.contains("git ls-tree"),
            "{name} reached the hooks' Git: {said}"
        );
    }
}

/// Lane C2.4 of 0.11.2, ruling 1 row 2 (Vesper's V-M1): `GIT_ATTR_SOURCE=HEAD` in the hooks'
/// environment made the staging in their scratch repository (which has no `HEAD`) fail: `git
/// add` exited 128 and no judge ran (0.11.1 too). It is removed from every Git call now: with it
/// set, the judge of `agent check` receives the same patch as without it (the control).
#[test]
fn git_attr_source_never_reaches_the_hooks_git() {
    let p = Probe::new("attr-source");
    std::fs::write(p.root.join("warden.toml"), "# policy\n").unwrap();
    git(&p.root, &["add", "warden.toml"]);
    git(&p.root, &["commit", "-q", "-m", "policy"]);
    std::fs::write(p.root.join("h.rs"), "fn h() {}\n").unwrap();
    let judge = p.home.join("judge");
    let copy = p.home.join("patch-copy");
    let made = Command::new("sh")
        .args([
            "-c",
            "printf '#!/bin/sh\\nwhile [ $# -gt 0 ]; do if [ \"$1\" = --patch ]; then cat \"$2\" >> %s; fi; shift; done\\nexit 3\\n' \"$2\" > \"$1\" && chmod 755 \"$1\"",
            "sh",
            judge.to_str().unwrap(),
            copy.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(made.success());
    let patch = |extra: &[(&str, &str)]| {
        let _ = std::fs::remove_file(&copy);
        let out = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .current_dir(&p.root)
            .envs(ISOLATE)
            .env("HOME", &p.home)
            .env_remove("XDG_STATE_HOME")
            .env_remove("CLAUDE_PROJECT_DIR")
            .envs(extra.iter().copied())
            .args(["agent", "check", "--judge", judge.to_str().unwrap()])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        (
            std::fs::read_to_string(&copy).unwrap_or_default(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )
    };
    let (control, said) = patch(&[]);
    assert!(
        control.contains("h.rs"),
        "(control) no patch reached the judge: {said}"
    );
    let (with, said) = patch(&[("GIT_ATTR_SOURCE", "HEAD")]);
    assert_eq!(
        with, control,
        "GIT_ATTR_SOURCE reached the hooks' Git: the judge did not receive the normal patch: {said}"
    );
}
