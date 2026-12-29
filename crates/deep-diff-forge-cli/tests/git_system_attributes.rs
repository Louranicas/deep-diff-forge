//! KI-322 (lane AGY-1 of 0.11.2; the idea from `2b94af5c` of pull request 137): every Git process
//! the product starts for a read sets `GIT_ATTR_NOSYSTEM=1` (`deep_diff_forge_core::git::ENV_SET`),
//! on the command, so an inherited `GIT_ATTR_NOSYSTEM=0` cannot switch it off and Git does not
//! read its implicit system attributes file (`$(prefix)/etc/gitattributes`). Before 0.11.2 only
//! the file-pair comparison set it: a machine-level `* -diff` turned every captured change into
//! "Binary files differ". An attributes file that configuration names with `core.attributesFile`
//! is still read (limit L2a states it for the repository's configuration; the same holds for the
//! user's and the system's): the last test holds that carve-out, so the sentence cannot grow back.
//!
//! Each surface is run with a `git` first in `PATH` that records the value it was given for every
//! call and then runs the real Git, and with `GIT_ATTR_NOSYSTEM=0` in the environment the binary
//! inherits. The surfaces of the hooks are in `agent_hook.rs` and the council's in `council.rs`
//! (they need those files' stand-ins); the start sites are two (`patch::git_acquire::Runner`
//! and `review::storage::git_command`), and each has a unit test of its own as well.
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
}

/// A repository with two commits (a Rust file gains a process spawn) and the same change again in
/// the working tree, plus a home directory; and a directory holding the recording `git`.
struct Probe {
    root: PathBuf,
    home: PathBuf,
    bin: PathBuf,
    log: PathBuf,
    _scratch: Scratch,
}

impl Probe {
    fn new(name: &str) -> Self {
        let scratch = Scratch::new(&format!("attr-nosystem-{name}"));
        let base = std::fs::canonicalize(scratch.path()).unwrap();
        let (root, home, bin) = (base.join("repo"), base.join("home"), base.join("bin"));
        for dir in [&root, &home, &bin] {
            std::fs::create_dir(dir).unwrap();
        }
        git(&root, &["init", "-q"]);
        std::fs::write(root.join("a.rs"), "fn a() {}\n").unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "-m", "base"]);
        std::fs::write(
            root.join("a.rs"),
            "fn a() {}\nfn b() { std::process::Command::new(\"sh\"); }\n",
        )
        .unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "-m", "change"]);
        std::fs::write(
            root.join("a.rs"),
            "fn a() {}\nfn b() { std::process::Command::new(\"sh\"); }\nfn c() { std::process::Command::new(\"sh\"); }\n",
        )
        .unwrap();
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
            "#!/bin/sh\nprintf '%s %s\\n' \"${{GIT_ATTR_NOSYSTEM-unset}}\" \"$*\" >> '{log}'\nexec '{real}' \"$@\"\n",
            log = log.display(),
            real = real.trim()
        );
        // Written and made executable by a child process: a file this process had open for
        // writing can still be busy when another test thread forks (ETXTBSY).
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
            home,
            bin,
            log,
            _scratch: scratch,
        }
    }

    /// The binary with `args`, `input` on stdin, the recording `git` first in `PATH` and an
    /// inherited `GIT_ATTR_NOSYSTEM=0`.
    fn run(&self, args: &[&str], input: &str) -> (i32, String, String) {
        self.run_with(args, input, &[])
    }

    /// [`Self::run`] with `extra` set last in the environment.
    fn run_with(
        &self,
        args: &[&str],
        input: &str,
        extra: &[(&str, &str)],
    ) -> (i32, String, String) {
        let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .current_dir(&self.root)
            .envs(ISOLATE)
            .env("HOME", &self.home)
            .env_remove("XDG_STATE_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_CACHE_HOME")
            .env("XDG_RUNTIME_DIR", &self.home)
            .env("GIT_ATTR_NOSYSTEM", "0")
            .env(
                "PATH",
                format!("{}:{}", self.bin.display(), std::env::var("PATH").unwrap()),
            )
            .envs(extra.iter().copied())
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
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    /// Every recorded call, read and cleared: `(value, arguments)`.
    fn calls(&self) -> Vec<(String, String)> {
        let text = std::fs::read_to_string(&self.log).unwrap_or_default();
        let _ = std::fs::remove_file(&self.log);
        text.lines()
            .map(|line| {
                let (value, args) = line.split_once(' ').unwrap_or((line, ""));
                (value.to_owned(), args.to_owned())
            })
            .collect()
    }

    /// The surface `what` started Git (positive control: at least `least` calls, one of them a
    /// `diff` where `diff` is set) and every call had the system attributes file off.
    fn every_call_has_it_off(&self, what: &str, least: usize, diff: bool) {
        let calls = self.calls();
        assert!(
            calls.len() >= least,
            "(control) {what} made {} Git calls through the recording git, not {least} or more: {calls:?}",
            calls.len()
        );
        if diff {
            assert!(
                calls.iter().any(|(_, args)| args.contains(" diff ")),
                "(control) {what} made no diff: {calls:?}"
            );
        }
        let on: Vec<_> = calls.iter().filter(|(value, _)| value != "1").collect();
        assert!(
            on.is_empty(),
            "{what}: a Git call ran without GIT_ATTR_NOSYSTEM=1 (an inherited 0 or none), so it read the system attributes file: {on:?}"
        );
    }
}

/// The CLI's `--git-*` inputs, all three selections, untracked files included.
#[test]
fn the_cli_git_inputs_never_read_the_system_attributes_file() {
    let p = Probe::new("cli");
    std::fs::write(p.root.join("new.rs"), "fn n() {}\n").unwrap();
    for selection in [
        vec!["--git-range", "HEAD~1..HEAD"],
        vec!["--git-staged"],
        vec!["--git-working-tree", "--include-untracked"],
    ] {
        let mut args = selection.clone();
        args.extend(["--rank", "--json"]);
        let (code, stdout, stderr) = p.run(&args, "");
        assert_eq!(code, 0, "{selection:?}: {stderr}");
        if selection[0] != "--git-staged" {
            assert!(stdout.contains("process_spawn"), "{selection:?}: {stdout}");
        }
        p.every_call_has_it_off(&format!("{selection:?}"), 2, selection[0] != "--git-staged");
    }
}

/// `review_change` over `mcp` and `review.change` over `rpc` (the daemon socket answers through
/// the same `dispatch`, `review_change` and acquisition).
#[test]
fn review_change_over_mcp_and_rpc_never_reads_the_system_attributes_file() {
    let p = Probe::new("servers");
    let root = p.root.to_str().unwrap();
    let mcp = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "review_change", "arguments": {"repo": root, "selection": "range", "range": "HEAD~1..HEAD", "view": "outline"}}}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "review_change", "arguments": {"repo": root, "selection": "working_tree", "include_untracked": true, "view": "outline"}}}),
    ]
    .map(|line| format!("{line}\n"))
    .concat();
    let (code, stdout, stderr) = p.run(&["mcp", "--allow-repo", root], &mcp);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        stdout.contains("a.rs") && !stdout.contains("\"isError\":true"),
        "{stdout}"
    );
    p.every_call_has_it_off("review_change over mcp", 4, true);

    let rpc = [
        json!({"id": 1, "method": "engine.initialize"}),
        json!({"id": 2, "method": "review.change", "params": {"repo": root, "selection": "range", "range": "HEAD~1..HEAD", "view": "outline"}}),
    ]
    .map(|line| format!("{line}\n"))
    .concat();
    let (code, stdout, stderr) = p.run(&["rpc", "--allow-repo", root], &rpc);
    assert_eq!(code, 0, "{stderr}");
    let answers: Vec<Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(
        answers[1].get("error").is_none() && answers[1]["result"].to_string().contains("a.rs"),
        "{stdout}"
    );
    p.every_call_has_it_off("review.change over rpc", 2, true);
}

/// `deploy doctor` and `agent doctor --gate` ask Git for its version as an acquisition would.
#[test]
fn the_doctors_never_read_the_system_attributes_file() {
    let p = Probe::new("doctors");
    let (_, stdout, _) = p.run(&["deploy", "doctor", "--json"], "");
    assert!(stdout.contains("git version"), "{stdout}");
    p.every_call_has_it_off("deploy doctor", 1, false);
    let (_, stdout, _) = p.run(&["agent", "doctor", "--gate", "--json"], "");
    assert!(stdout.contains("git version"), "{stdout}");
    p.every_call_has_it_off("agent doctor --gate", 1, false);
}

/// The file pair (`diff_files`) had the variable before 0.11.2 too: the control that the probe
/// reads it from the file-pair door as well.
#[test]
fn the_file_pair_never_reads_the_system_attributes_file() {
    let p = Probe::new("pair");
    let old = p.home.join("old.rs");
    std::fs::write(&old, "fn a() {}\n").unwrap();
    let (code, stdout, stderr) = p.run(
        &[
            old.to_str().unwrap(),
            p.root.join("a.rs").to_str().unwrap(),
            "--rank",
            "--json",
        ],
        "",
    );
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("process_spawn"), "{stdout}");
    p.every_call_has_it_off("the file pair", 1, true);
}

/// Ruling 1 row 2 of lane AGY-1 (Vesper L1 and the Claude reviewer's F1, measured): the variable
/// stops Git's implicit system attributes file only. An attributes file that configuration names
/// with `core.attributesFile` is read, whichever file it is: one named by the system's
/// configuration and one named by the repository's own configuration put `diff_suppressed` on the
/// change (limit L2a states it for the repository's configuration; the same holds for the user's
/// and the system's). Control: with neither, the same change has no such label.
#[test]
fn an_attributes_file_configuration_names_is_still_read() {
    let p = Probe::new("named");
    let attributes = p.home.join("attributes");
    std::fs::write(&attributes, "*.rs -diff\n").unwrap();
    let system = p.home.join("system-config");
    std::fs::write(
        &system,
        format!("[core]\n\tattributesFile = {}\n", attributes.display()),
    )
    .unwrap();
    let labels = |extra: &[(&str, &str)]| -> Vec<String> {
        let (code, stdout, stderr) = p.run_with(
            &["--git-range", "HEAD~1..HEAD", "--rank", "--json"],
            "",
            extra,
        );
        assert_eq!(code, 0, "{stderr}");
        let doc: Value = serde_json::from_str(&stdout).unwrap();
        let entry = doc["ranked"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["path"] == "a.rs")
            .cloned()
            .unwrap_or_else(|| panic!("a.rs not ranked: {doc}"));
        entry["signals"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap().to_owned())
            .collect()
    };
    let plain = labels(&[]);
    assert!(
        plain.contains(&"process_spawn".to_owned())
            && !plain.contains(&"diff_suppressed".to_owned()),
        "(control) {plain:?}"
    );
    let by_system = labels(&[
        ("GIT_CONFIG_NOSYSTEM", "0"),
        ("GIT_CONFIG_SYSTEM", system.to_str().unwrap()),
    ]);
    assert!(
        by_system.contains(&"diff_suppressed".to_owned()),
        "an attributes file the system's configuration names was not read, so the sentence that it is read (limit L2a) is false: {by_system:?}"
    );
    git(
        &p.root,
        &[
            "config",
            "core.attributesFile",
            attributes.to_str().unwrap(),
        ],
    );
    let by_repository = labels(&[]);
    assert!(
        by_repository.contains(&"diff_suppressed".to_owned()),
        "an attributes file the repository's configuration names was not read, so the sentence that it is read (limit L2a) is false: {by_repository:?}"
    );
}
