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

/// Lane ENV-2's variables, which the recording `git` writes after [`NAMES`].
const ENV2_NAMES: [&str; 3] = ["GIT_REFERENCE_BACKEND", "GIT_QUARANTINE_PATH", "GIT_CONFIG"];

impl Probe {
    fn new(name: &str) -> Self {
        Self::made_by(name, &["init", "-q"])
    }

    /// [`Probe::new`], its repository made by `git <init>`.
    fn made_by(name: &str, init: &[&str]) -> Self {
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
        git(&root, init);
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
            "#!/bin/sh\nprintf '%s|%s|%s|%s|%s|%s %s\\n' \"${{GIT_SHALLOW_FILE-unset}}\" \"${{GIT_REPLACE_REF_BASE-unset}}\" \"${{GIT_IMPLICIT_WORK_TREE-unset}}\" \"${{GIT_REFERENCE_BACKEND-unset}}\" \"${{GIT_QUARANTINE_PATH-unset}}\" \"${{GIT_CONFIG-unset}}\" \"$*\" >> '{log}'\nexec '{real}' \"$@\"\n",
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

    /// Every recorded call, read and cleared: the six values ([`NAMES`], then [`ENV2_NAMES`]),
    /// then the arguments.
    fn calls(&self) -> Vec<([String; 6], String)> {
        let text = std::fs::read_to_string(&self.log).unwrap_or_default();
        let _ = std::fs::remove_file(&self.log);
        text.lines()
            .map(|line| {
                let (values, args) = line.split_once(' ').unwrap_or((line, ""));
                let mut v = values.splitn(6, '|').map(str::to_owned);
                (
                    std::array::from_fn(|_| v.next().unwrap_or_default()),
                    args.to_owned(),
                )
            })
            .collect()
    }

    /// The recorded calls (read and cleared) that the variable `name` of [`ENV2_NAMES`] reached,
    /// after the positive control: the reads made Git calls through the recording `git`.
    fn env2_reached(&self, name: &str) -> Vec<String> {
        let at = NAMES.len() + ENV2_NAMES.iter().position(|n| *n == name).unwrap();
        let calls = self.calls();
        assert!(
            calls.len() >= 3,
            "(control) {name}: the reads made no Git calls through the recording git: {calls:?}"
        );
        calls
            .into_iter()
            .filter(|(values, _)| values[at] != "unset")
            .map(|(values, args)| format!("{}={} {args}", name, values[at]))
            .collect()
    }

    /// The `PATH` that puts the recording `git` first.
    fn path(&self) -> String {
        format!("{}:{}", self.bin.display(), std::env::var("PATH").unwrap())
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

/// Write the program `body` at `path` through a child process (ETXTBSY).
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

impl Probe {
    /// The policy committed (so `agent check` reads one at the base) and a change of the working
    /// tree after it: the reads of this file's later members.
    fn with_policy(name: &str) -> Self {
        Self::with_policy_made_by(name, &["init", "-q"])
    }

    /// [`Probe::with_policy`], its repository made by `git <init>`.
    fn with_policy_made_by(name: &str, init: &[&str]) -> Self {
        let p = Self::made_by(name, init);
        std::fs::write(p.root.join("warden.toml"), "# policy\n").unwrap();
        git(&p.root, &["add", "warden.toml"]);
        git(&p.root, &["commit", "-q", "-m", "policy"]);
        std::fs::write(p.root.join("h.txt"), "h\n").unwrap();
        p
    }

    /// `agent check` with a stand-in judge that keeps the patch it is given, `extra` in the
    /// hook's environment: the patch (empty when no judge ran) and what the check said.
    fn check_patch(&self, extra: &[(&str, &str)]) -> (String, String) {
        let judge = self.home.join("judge");
        let copy = self.home.join("patch-copy");
        if !judge.exists() {
            program(
                &judge,
                &format!(
                    "#!/bin/sh\nwhile [ $# -gt 0 ]; do if [ \"$1\" = --patch ]; then cat \"$2\" >> '{}'; fi; shift; done\nexit 3\n",
                    copy.display()
                ),
            );
        }
        let _ = std::fs::remove_file(&copy);
        let out = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .current_dir(&self.root)
            .envs(ISOLATE)
            .env("HOME", &self.home)
            .env("PATH", self.path())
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
    }

    /// The command line's three Git selections, each as its acquisition document, with `extra`
    /// in the environment: the exit code and the document of each.
    fn cli_selections(&self, extra: &[(&str, &str)]) -> Vec<(Option<i32>, String)> {
        let repo = self.root.to_str().unwrap();
        [
            vec!["--git-working-tree"],
            vec!["--git-staged"],
            vec!["--git-range", "HEAD~1..HEAD"],
        ]
        .iter()
        .map(|selection| {
            let out = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
                .envs(ISOLATE)
                .env("HOME", &self.home)
                .env("PATH", self.path())
                .envs(extra.iter().copied())
                .args(selection)
                .args(["--repo", repo, "--acquisition-json"])
                .stdin(Stdio::null())
                .output()
                .unwrap();
            (
                out.status.code(),
                String::from_utf8_lossy(&out.stdout).into_owned(),
            )
        })
        .collect()
    }
}

/// Lane ENV-2 of 0.11.2 (register KI-372): Git reads `GIT_CONFIG` only in `git config`, where it
/// names the one file that command reads. With it inherited, the product's listing of the filters
/// the repository's configuration defines read that file, so a filter of the repository's own
/// `.git/config` was not switched off and ran (measured on the base and on 0.11.1: a canary filter
/// over `--git-working-tree`, `review_change` and the hooks). It is removed from every Git call
/// now. Three forms of the variable (an empty file, another repository's configuration, a file
/// that defines a filter of the same name): the canary runs on no read, every answer (the three
/// selections over `mcp` and on the command line, the patch `agent check` gives its judge) is the
/// control's, and the recording `git`, first on the `PATH` of all three, records the variable
/// unset on every call.
#[test]
fn git_config_never_hides_a_filter_the_repository_defines() {
    let p = Probe::with_policy("git-config");
    let ran = p.outside.join("canary.ran");
    let canary = p.outside.join("canary");
    program(
        &canary,
        &format!("#!/bin/sh\necho ran >> '{}'\nexec cat\n", ran.display()),
    );
    std::fs::write(p.root.join(".git/info/attributes"), "*.txt filter=evil\n").unwrap();
    git(
        &p.root,
        &["config", "filter.evil.clean", canary.to_str().unwrap()],
    );
    let empty = p.outside.join("empty");
    std::fs::write(&empty, "").unwrap();
    let other = p.outside.join("other");
    std::fs::create_dir(&other).unwrap();
    git(&other, &["init", "-q"]);
    let same = p.outside.join("same-name");
    std::fs::write(&same, "[filter \"evil\"]\n\tclean = cat\n").unwrap();
    let read = |extra: &[(&str, &str)]| {
        (
            p.answers(extra),
            p.cli_selections(extra),
            p.check_patch(extra).0,
        )
    };
    let control = read(&[]);
    let _ = p.calls();
    assert!(
        !ran.exists(),
        "(control) the repository's filter ran without GIT_CONFIG"
    );
    assert!(
        control.2.contains("h.txt") && control.1.iter().all(|(code, _)| *code == Some(0)),
        "(control) {control:?}"
    );
    for form in [&empty, &other.join(".git/config"), &same] {
        let got = read(&[("GIT_CONFIG", form.to_str().unwrap())]);
        assert!(
            !ran.exists(),
            "GIT_CONFIG={} hid the repository's filter from the product's listing: it ran",
            form.display()
        );
        assert_eq!(
            got,
            control,
            "GIT_CONFIG={} changed an answer",
            form.display()
        );
        let reached = p.env2_reached("GIT_CONFIG");
        assert!(
            reached.is_empty(),
            "GIT_CONFIG reached the product's Git: {reached:?}"
        );
    }
}

/// Lane ENV-2 of 0.11.2 (register KI-373, and KI-365's second measured denial): with
/// `GIT_REFERENCE_BACKEND=reftable` inherited, an ordinary repository's `HEAD` named no commit:
/// a working-tree and a staged review compared against the empty tree (exit 0, a modified file
/// shown as added), a range was refused, and `agent check` ran no judge; with
/// `GIT_QUARANTINE_PATH` the hooks' scratch `git init` failed and no judge ran (the base and
/// 0.11.1). Both are removed from every Git call now: every answer (the three selections over
/// `mcp` and on the command line, the patch `agent check` gives its judge) is the control's, and
/// the recording `git`, first on the `PATH` of all three, records each variable unset on every
/// call (so the removal is held also on a Git that does not read the variable).
#[test]
fn git_reference_backend_and_quarantine_path_never_reach_the_products_git() {
    let p = Probe::with_policy("ref-backend");
    let quarantine = p.outside.join("quarantine");
    std::fs::create_dir(&quarantine).unwrap();
    let read = |extra: &[(&str, &str)]| {
        (
            p.answers(extra),
            p.cli_selections(extra),
            p.check_patch(extra).0,
        )
    };
    let control = read(&[]);
    let _ = p.calls();
    assert!(
        control.2.contains("h.txt") && control.1.iter().all(|(code, _)| *code == Some(0)),
        "(control) {control:?}"
    );
    for (name, value) in [
        ("GIT_REFERENCE_BACKEND", "reftable"),
        ("GIT_QUARANTINE_PATH", quarantine.to_str().unwrap()),
    ] {
        let got = read(&[(name, value)]);
        let reached = p.env2_reached(name);
        assert!(
            reached.is_empty(),
            "{name}={value} reached the product's Git: the recording git saw it: {reached:?}"
        );
        assert_eq!(
            got, control,
            "{name}={value} reached the product's Git: an answer changed"
        );
    }
}

/// Lane ENV-2 of 0.11.2: a repository that really uses reftable (`git init --ref-format=reftable`)
/// names its format in its own configuration (`extensions.refStorage`), which Git reads without
/// `GIT_REFERENCE_BACKEND`: with a committed policy and an untracked file, the command line's three
/// selections answer (exit 0) and `agent check` gives its judge the patch, and every answer (those,
/// `mcp`'s, which refuses such a repository, and `agent check`'s whole) is the same with the
/// variable set either way and without it; the recording `git` records it unset on every call.
/// Where this machine's Git cannot make such a repository (before Git 2.45), the member fails
/// where `CI` is set (CI's Git makes one) and elsewhere passes with a note on its error stream,
/// shown only with `--nocapture`.
#[test]
fn a_reftable_repository_answers_alike_with_the_variable_and_without() {
    let scratch = Scratch::new("git-local-env-reftable-probe");
    let made = Command::new("git")
        .args(["init", "-q", "--ref-format=reftable"])
        .arg(scratch.path().join("r"))
        .envs(ISOLATE)
        .output()
        .unwrap();
    if !made.status.success() {
        let why = String::from_utf8_lossy(&made.stderr).trim().to_owned();
        assert!(
            std::env::var_os("CI").is_none(),
            "this Git makes no reftable repository ({why}), and CI's Git should"
        );
        eprintln!("this Git makes no reftable repository ({why}): nothing to hold");
        return;
    }
    let p = Probe::with_policy_made_by("reftable", &["init", "-q", "--ref-format=reftable"]);
    let read = |extra: &[(&str, &str)]| {
        (
            p.answers(extra),
            p.cli_selections(extra),
            p.check_patch(extra),
        )
    };
    let control = read(&[]);
    let _ = p.calls();
    assert!(
        control.2.0.contains("h.txt") && control.1.iter().all(|(code, _)| *code == Some(0)),
        "(control) {control:?}"
    );
    for value in ["reftable", "files"] {
        let got = read(&[("GIT_REFERENCE_BACKEND", value)]);
        let reached = p.env2_reached("GIT_REFERENCE_BACKEND");
        assert!(
            reached.is_empty(),
            "GIT_REFERENCE_BACKEND={value} reached the product's Git: the recording git saw it: {reached:?}"
        );
        assert_eq!(
            got, control,
            "GIT_REFERENCE_BACKEND={value} changed what a reftable repository answers"
        );
    }
}
