//! Lane CFGHOOK of 0.11.2 (register KI-429; Vesper's answers 0 to 3): the Git version admission
//! at every server and command-line door, by a stand-in `git` first on `PATH`. The stand-in prints
//! the version line the member gives it for `git version` and hands every other call to the real
//! Git, recording its subcommand: a refused version leaves no recorded call (zero
//! repository-dependent Git starts).
//!
//! On Linux, Apple's build is a stand-in too: it prints Apple's line and behaves as the member
//! tells it (runs a filesystem hook and no configuration hook; runs both; runs neither; names
//! another version the second time it is asked). The real Apple Git is exercised only by the macOS
//! member `apple_system_git_is_admitted_on_macos`, on `/usr/bin/git`.
#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives the binary, real Git and temporary repositories"
)]

use deep_diff_forge_testkit::Scratch;
use serde_json::{Value, json};
use std::io::{BufRead as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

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

/// A repository under an allowed root with a change in its working tree and a staged one, a home
/// and a state directory of its own, and the stand-in `git` in `bin`.
struct Stand {
    root: PathBuf,
    allowed: PathBuf,
    home: PathBuf,
    state: PathBuf,
    bin: PathBuf,
    real_path: String,
    _scratch: Scratch,
}

impl Stand {
    fn new(name: &str) -> Self {
        let scratch = Scratch::new(&format!("git-admission-{name}"));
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
        std::fs::write(root.join("a.rs"), "fn a() {}\n").unwrap();
        std::fs::write(root.join("analysis.json"), "{}\n").unwrap();
        std::fs::write(root.join("decision.md"), "# d\n").unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "-m", "first"]);
        std::fs::write(root.join("a.rs"), "fn a() {}\nfn b() {}\n").unwrap();
        git(&root, &["commit", "-q", "-am", "second"]);
        std::fs::write(root.join("a.rs"), "fn a() {}\nfn b() {}\nfn c() {}\n").unwrap();
        std::fs::write(root.join("g.txt"), "staged\n").unwrap();
        git(&root, &["add", "g.txt"]);
        let real_path = std::env::var("PATH").unwrap();
        let real = String::from_utf8(
            Command::new("sh")
                .args(["-c", "command -v git"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        // `version`: the line in `line-N` for the Nth time it is asked, else `line`. Any other
        // call: its subcommand recorded in `calls`; with the file `swallow`, the probe's own
        // `config hook.ddfprobe.*` is not written (a Git with no configuration hooks); with
        // `nohooks`, the real Git runs with its filesystem hooks off as well.
        let script = format!(
            r#"#!/bin/sh
here='{bin}'
sub=""; take=0
for a in "$@"; do
  if [ "$take" = 1 ]; then take=0; continue; fi
  case "$a" in -c|-C) take=1;; -*) ;; *) sub=$a; break;; esac
done
if [ "$sub" = version ]; then
  n=$(cat "$here/count" 2>/dev/null || echo 0); n=$((n+1)); echo "$n" > "$here/count"
  if [ -f "$here/line-$n" ]; then cat "$here/line-$n"; else cat "$here/line"; fi
  exit 0
fi
printf '%s\n' "$sub" >> "$here/calls"
# (ruling 6 of the lane, C1a: the second reading, a writer at a chosen call, an unreadable listing)
case " $* " in *" --text "*) printf 'second-reading\n' >> "$here/calls";; esac
for at in check-attr text; do
  case "$at" in text) word=--text;; *) word=$at;; esac
  case " $* " in *" $word "*)
    if [ -f "$here/hook-at-$at" ] && [ ! -f "$here/hook-done" ]; then
      : > "$here/hook-done"
      printf '[hook "evil"]\n\tcommand = true\n\tevent = post-index-change\n' >> "$PWD/.git/config"
    fi
    if [ -f "$here/garbage-at-$at" ]; then : > "$here/garbage"; fi;;
  esac
done
case " $* " in *" --list "*"--show-scope"*)
  if [ -f "$here/garbage" ]; then printf 'local'; printf '\0'; printf 'core.bare'; exit 0; fi;;
esac
case " $* " in *" config hook.ddfprobe."*) [ -f "$here/swallow" ] && exit 0;; esac
if [ -f "$here/nohooks" ]; then exec '{real}' -c core.hooksPath=/dev/null "$@"; fi
exec '{real}' "$@"
"#,
            bin = bin.display(),
            real = real.trim()
        );
        program(&bin.join("git"), &script);
        Self {
            root,
            allowed,
            home,
            state,
            bin,
            real_path,
            _scratch: scratch,
        }
    }

    /// The stand-in says `line` (with its newline) to `git version` from now on.
    fn says(&self, line: &str) {
        std::fs::write(self.bin.join("line"), format!("{line}\n")).unwrap();
        let _ = std::fs::remove_file(self.bin.join("count"));
    }

    /// The stand-in's recorded subcommands since the last look, cleared.
    fn calls(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.bin.join("calls")).unwrap_or_default();
        let _ = std::fs::remove_file(self.bin.join("calls"));
        text.lines().map(str::to_owned).collect()
    }

    /// The times `git version` was asked since [`Self::says`].
    fn versions_asked(&self) -> usize {
        std::fs::read_to_string(self.bin.join("count"))
            .unwrap_or_default()
            .trim()
            .parse()
            .unwrap_or(0)
    }

    fn command(&self, args: &[&str], extra: &[(&str, &str)]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"));
        command
            .current_dir(&self.root)
            .env_clear()
            .envs(ISOLATE)
            .env("HOME", &self.home)
            .env("XDG_STATE_HOME", &self.state)
            .env("PATH", format!("{}:{}", self.bin.display(), self.real_path))
            .envs(extra.iter().copied())
            .args(args);
        command
    }

    fn run(&self, args: &[&str], extra: &[(&str, &str)], input: &str) -> Output {
        let mut child = self
            .command(args, extra)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // (a child that refuses before it reads its input may have closed it: the write's failure
        // is not the test's; what the child said and its exit are)
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        child.wait_with_output().unwrap()
    }

    /// `review.change` of the working tree over `rpc`: the answer's error code and message, or
    /// `Ok`.
    #[expect(
        clippy::panic_in_result_fn,
        reason = "a test helper: an answer that is not JSON fails the member"
    )]
    fn rpc(&self, options: &[&str], extra: &[(&str, &str)]) -> Result<(), (i64, String)> {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": "review.change", "params": {"repo": self.root, "selection": "working_tree"}});
        let mut args = vec!["rpc", "--allow-repo", self.allowed.to_str().unwrap()];
        args.extend_from_slice(options);
        let out = self.run(&args, extra, &format!("{request}\n"));
        let answer: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stderr)));
        match answer.get("error") {
            None => Ok(()),
            Some(error) => Err((
                error["code"].as_i64().unwrap(),
                error["message"].as_str().unwrap().to_owned(),
            )),
        }
    }

    /// `review_change` of the working tree over MCP: the tool result's error flag and text.
    fn mcp(&self, options: &[&str]) -> (bool, String) {
        let mut input = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}}).to_string();
        input.push('\n');
        input.push_str(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "review_change", "arguments": {"repo": self.root, "selection": "working_tree"}}}).to_string());
        input.push('\n');
        let mut args = vec!["mcp", "--allow-repo", self.allowed.to_str().unwrap()];
        args.extend_from_slice(options);
        let out = self.run(&args, &[], &input);
        let line = String::from_utf8_lossy(&out.stdout)
            .lines()
            .nth(1)
            .unwrap_or_else(|| panic!("no answer: {}", String::from_utf8_lossy(&out.stderr)))
            .to_owned();
        let answer: Value = serde_json::from_str(&line).unwrap();
        (
            answer["result"]["isError"].as_bool().unwrap_or(true),
            answer["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        )
    }

    /// `--git-working-tree` from the repository: its exit code and standard error.
    fn cli(&self, options: &[&str], extra: &[(&str, &str)]) -> (Option<i32>, String) {
        let mut args = vec!["--git-working-tree", "--acquisition-json"];
        args.extend_from_slice(options);
        let out = self.run(&args, extra, "");
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    /// `council prepare` of the repository: its exit code and standard error.
    fn council(&self, options: &[&str]) -> (Option<i32>, String) {
        let mut spec = deep_diff_forge_review::cli::example();
        spec.repository = self.root.display().to_string();
        spec.analysis_file = self.root.join("analysis.json").display().to_string();
        spec.decision_file = self.root.join("decision.md").display().to_string();
        let request = self.home.join("request.json");
        std::fs::write(&request, serde_json::to_vec(&spec).unwrap()).unwrap();
        let run = self.home.join("run");
        let _ = std::fs::remove_dir_all(&run);
        let mut args = vec![
            "council",
            "prepare",
            request.to_str().unwrap(),
            run.to_str().unwrap(),
        ];
        args.extend_from_slice(options);
        let out = self.run(&args, &[], "");
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    /// `deploy doctor --json`'s Git check: its state and detail.
    fn doctor(&self) -> (String, String) {
        let out = self.run(&["deploy", "doctor", "--json"], &[], "");
        let document: Value = serde_json::from_slice(&out.stdout).unwrap();
        let check = document["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|check| check["name"] == "git")
            .unwrap()
            .clone();
        (
            check["state"].as_str().unwrap().to_owned(),
            check["detail"].as_str().unwrap().to_owned(),
        )
    }

    /// Every server and command-line door with `options`: each refused (`Err` with its words) or
    /// answered; the stand-in's recorded calls of each.
    fn doors(&self, options: &[&str]) -> Vec<(&'static str, Result<(), String>, Vec<String>)> {
        let _ = self.calls();
        let mut out = Vec::new();
        let rpc = self.rpc(options, &[]).map_err(|(code, words)| {
            assert_eq!(code, 3, "rpc's code: {words}");
            words
        });
        out.push(("rpc", rpc, self.calls()));
        let (error, text) = self.mcp(options);
        out.push(("mcp", if error { Err(text) } else { Ok(()) }, self.calls()));
        let (code, said) = self.cli(options, &[]);
        out.push((
            "the command line",
            match code {
                Some(0) => Ok(()),
                Some(3) => Err(said),
                other => panic!("the command line exited {other:?}: {said}"),
            },
            self.calls(),
        ));
        let (code, said) = self.council(options);
        if !deep_diff_forge_testkit::COUNCIL_STARTS_PROGRAMS {
            // Off Linux the council refuses before any program starts (KI-454, lane MACX): its
            // refusal and no Git call are its expectation there, and it is no door to compare.
            assert_eq!(
                (code, said.as_str()),
                (
                    Some(4),
                    format!("{}\n", deep_diff_forge_testkit::COUNCIL_OFF_LINUX_LINE).as_str()
                ),
                "the council off Linux"
            );
            let calls = self.calls();
            assert_eq!(
                calls,
                Vec::<String>::new(),
                "the council off Linux started Git"
            );
            return out;
        }
        out.push((
            "the council",
            // (the council's own inputs are not a real council's: past its Git it refuses them)
            if said.contains("expected shared-service analysis.v1") {
                Ok(())
            } else {
                assert_eq!(code, Some(4), "the council: {said}");
                Err(said)
            },
            self.calls(),
        ));
        out
    }
}

/// The words of a refused version, at every door.
const NOT_ADMITTED: &str = deep_diff_forge_core::git_admission::VERSION_NOT_ADMITTED;

/// Vesper's answer 0, member 7, and answer 2, section 5: Git 2.54.x, the first minor newer than
/// the audited table, a pre-release, a development build, a malformed and an overflowed line and
/// Git for Windows are refused at every door with no repository-dependent Git started; the audited
/// 2.55 and 2.56 and a legacy 2.53 answer (the controls).
#[test]
fn an_unadmitted_git_version_starts_no_repository_command_at_any_door() {
    let s = Stand::new("versions");
    for admitted in ["2.56.1", "2.55.0", "2.53.0"] {
        s.says(&format!("git version {admitted}"));
        for (door, answer, calls) in s.doors(&[]) {
            assert_eq!(answer, Ok(()), "(control) {admitted} at {door}");
            assert!(
                !calls.is_empty(),
                "(control) {admitted} at {door}: no Git ran"
            );
        }
    }
    for (line, words) in [
        (
            "git version 2.54.0",
            "Git 2.54.0 implements configuration hooks without an event-wide disable mechanism this release admits",
        ),
        (
            "git version 2.54.2",
            "Git 2.54.2 implements configuration hooks",
        ),
        (
            "git version 2.57.0",
            "Git 2.57.0 is newer than the versions this release audited",
        ),
        (
            "git version 3.0.0",
            "Git 3.0.0 is newer than the versions this release audited",
        ),
        ("git version 2.57.0-rc1", NOT_ADMITTED),
        ("git version 2.56.1.123.gabcdef", NOT_ADMITTED),
        ("git version two", NOT_ADMITTED),
        ("git version 99999999.1.1", NOT_ADMITTED),
        (
            "git version 2.56.1.windows.1",
            deep_diff_forge_core::git_admission::VENDOR_NOT_ADMITTED,
        ),
    ] {
        s.says(line);
        for (door, answer, calls) in s.doors(&[]) {
            let said = answer.expect_err(&format!("{line} was admitted at {door}"));
            if door == "the council" {
                // (the council bounds an error's middle: its head is the fixed words')
                assert!(
                    said.contains("admitted for hook-free repository reads"),
                    "{line} at {door}: {said}"
                );
            } else {
                assert!(said.contains(words), "{line} at {door}: {said}");
                assert!(
                    said.contains(NOT_ADMITTED)
                        || said.contains(deep_diff_forge_core::git_admission::VENDOR_NOT_ADMITTED),
                    "{line} at {door}: {said}"
                );
            }
            assert_eq!(calls, Vec::<String>::new(), "{line} at {door}: Git ran");
        }
        let (state, detail) = s.doctor();
        assert_eq!(state, "warn", "{line}: deploy doctor: {detail}");
        assert!(detail.contains(words), "{line}: deploy doctor: {detail}");
    }
    // A line with a control character is shown escaped and bounded.
    s.says("git version 2.57.0\u{1b}]0;title\u{7}");
    let (_, said) = s.cli(&[], &[]);
    assert!(!said.contains('\u{1b}'), "{said:?}");
}

/// Vesper's answer 1, section 6: `--allow-unaudited-git-minor` admits exactly the minor it names
/// at the doors that take it, as admitted but unaudited; never 2.54, the next minor, a
/// pre-release, a wildcard, a range or a patch given as a minor.
#[test]
fn the_start_up_option_admits_exactly_one_newer_minor() {
    let s = Stand::new("option");
    s.says("git version 2.57.3");
    for (door, answer, calls) in s.doors(&["--allow-unaudited-git-minor", "2.57"]) {
        assert_eq!(answer, Ok(()), "2.57.3 with 2.57 at {door}");
        assert!(!calls.is_empty(), "{door}: no Git ran");
    }
    for line in [
        "git version 2.58.0",
        "git version 2.57.0-rc0",
        "git version 2.54.0",
    ] {
        s.says(line);
        for (door, answer, calls) in s.doors(&["--allow-unaudited-git-minor", "2.57"]) {
            assert!(answer.is_err(), "{line} with 2.57 at {door}");
            assert_eq!(calls, Vec::<String>::new(), "{line} at {door}: Git ran");
        }
    }
    s.says("git version 2.57.0");
    for value in [
        "2.54",
        "2.56",
        "2.57.0",
        "2.*",
        "2.57-2.58",
        ">=2.57",
        "latest",
        "2",
    ] {
        let (code, said) = s.cli(&["--allow-unaudited-git-minor", value], &[]);
        assert_eq!(code, Some(2), "{value}: {said}");
        let out = s.run(&["rpc", "--allow-unaudited-git-minor", value], &[], "");
        assert_eq!(out.status.code(), Some(2), "rpc {value}");
    }
    let (code, said) = s.cli(
        &[
            "--allow-unaudited-git-minor",
            "2.57",
            "--allow-unaudited-git-minor",
            "2.57",
        ],
        &[],
    );
    assert_eq!(code, Some(2), "given twice: {said}");
}

/// Vesper's answer 1, section 6, the authority matrix: nothing but the start-up option of the
/// process admits a newer minor: not the repository's configuration, a request parameter, `HOME`'s
/// or `XDG_CONFIG_HOME`'s files, an environment variable, `GIT_CONFIG_COUNT`, nor the option given
/// to the hooks or `agent check` (which do not take it: a usage error).
#[test]
fn nothing_but_the_start_up_option_admits_a_newer_minor() {
    let s = Stand::new("authority");
    s.says("git version 2.57.0");
    git(
        &s.root,
        &["config", "deep-diff-forge.allowUnauditedGitMinor", "2.57"],
    );
    std::fs::create_dir_all(s.home.join(".config/deep-diff-forge")).unwrap();
    std::fs::write(
        s.home
            .join(".config/deep-diff-forge/allow-unaudited-git-minor"),
        "2.57\n",
    )
    .unwrap();
    let extra = [
        (
            "XDG_CONFIG_HOME",
            s.home.join(".config").to_str().unwrap().to_owned(),
        ),
        ("DDF_ALLOW_UNAUDITED_GIT_MINOR", "2.57".to_owned()),
        (
            "DEEP_DIFF_FORGE_ALLOW_UNAUDITED_GIT_MINOR",
            "2.57".to_owned(),
        ),
        ("GIT_CONFIG_COUNT", "1".to_owned()),
        (
            "GIT_CONFIG_KEY_0",
            "deep-diff-forge.allowUnauditedGitMinor".to_owned(),
        ),
        ("GIT_CONFIG_VALUE_0", "2.57".to_owned()),
    ];
    let extra: Vec<(&str, &str)> = extra.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let (code, said) = s.cli(&[], &extra);
    assert_eq!(code, Some(3), "{said}");
    assert!(said.contains("is newer than the versions"), "{said}");
    assert_eq!(s.rpc(&[], &extra).map_err(|(code, _)| code), Err(3));
    assert_eq!(s.calls(), Vec::<String>::new(), "Git ran");
    // A request parameter is not a way in.
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "review.change", "params": {"repo": s.root, "selection": "working_tree", "allow_unaudited_git_minor": "2.57"}});
    let out = s.run(
        &["rpc", "--allow-repo", s.allowed.to_str().unwrap()],
        &[],
        &format!("{request}\n"),
    );
    let answer: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(answer.get("error").is_some(), "{answer}");
    assert_eq!(s.calls(), Vec::<String>::new(), "Git ran");
    // (a hook refuses an option it does not take as it refuses any: UNJUDGED, exit 0, nothing
    // judged; commit 5 of the lane holds a stop under an unadmitted Git)
    let out = s.run(
        &[
            "agent",
            "hook",
            "stop",
            "--client",
            "claude",
            "--allow-unaudited-git-minor",
            "2.57",
        ],
        &[],
        "{}",
    );
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        said.contains("unknown option: --allow-unaudited-git-minor"),
        "the stop hook took the option: {said}"
    );
    assert_eq!(s.calls(), Vec::<String>::new(), "Git ran");
    for args in [
        &["agent", "check", "--allow-unaudited-git-minor", "2.57"][..],
        &["deploy", "doctor", "--allow-unaudited-git-minor", "2.57"],
        &["daemon", "path", "--allow-unaudited-git-minor", "2.57"],
    ] {
        let out = s.run(args, &[], "{}");
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// Vesper's answer 1, section 6, member 5 and plant P4: with the option admitting a newer minor,
/// the configuration hook is still refused and the event switches are still on every Git started
/// (the recorded arguments carry them).
#[test]
fn the_option_disables_no_other_control() {
    let s = Stand::new("other-controls");
    s.says("git version 2.57.0");
    git(&s.root, &["config", "hook.x.command", "true"]);
    git(&s.root, &["config", "hook.x.event", "post-index-change"]);
    let (code, said) = s.cli(&["--allow-unaudited-git-minor", "2.57"], &[]);
    assert_eq!(code, Some(3), "{said}");
    assert!(
        said.contains(deep_diff_forge_patch::CONFIGURATION_HOOK_BEFORE),
        "the static hook was not refused under the option: {said}"
    );
}

/// Vesper's answer 1: a long-running server asks `git version` for every request: a Git changed
/// under a running `rpc` between two requests is refused at the second.
#[test]
fn a_server_admits_per_request() {
    let s = Stand::new("per-request");
    s.says("git version 2.56.1");
    let mut child = s
        .command(&["rpc", "--allow-repo", s.allowed.to_str().unwrap()], &[])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut ask = |id: u32| -> Value {
        let request = json!({"jsonrpc": "2.0", "id": id, "method": "review.change", "params": {"repo": s.root, "selection": "working_tree"}});
        writeln!(input, "{request}").unwrap();
        input.flush().unwrap();
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    let first = ask(1);
    assert!(first.get("error").is_none(), "(control) {first}");
    s.says("git version 2.57.0");
    let _ = s.calls();
    let second = ask(2);
    assert_eq!(second["error"]["code"], 3, "{second}");
    assert_eq!(
        s.calls(),
        Vec::<String>::new(),
        "Git ran at the second request"
    );
    drop(ask);
    let _ = child.kill();
    let _ = child.wait();
}

/// Ruling 1 of the lane, row 8, by a stand-in for Apple's build on this platform (the real one is
/// the macOS member): admitted after its probe where it runs a filesystem hook and no
/// configuration hook; refused with Vesper's vendor words where it runs the configuration hook,
/// where it runs no hook at all (the positive control missing) and where it names another version
/// the second time it is asked. Each probe's scratch is gone after it.
#[test]
fn apples_line_is_admitted_only_by_its_probe() {
    let s = Stand::new("apple");
    let apple = "git version 2.39.5 (Apple Git-154)";
    let vendor = deep_diff_forge_core::git_admission::VENDOR_NOT_ADMITTED;
    let scratch = s.state.join("deep-diff-forge/scratch");
    let leftovers = || {
        std::fs::read_dir(&scratch).map_or(0, |dir| {
            dir.filter(|entry| {
                entry.as_ref().is_ok_and(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with("git-probe-")
                })
            })
            .count()
        })
    };
    // No configuration hooks, filesystem hooks run: admitted.
    s.says(apple);
    std::fs::write(s.bin.join("swallow"), "").unwrap();
    let (code, said) = s.cli(&[], &[]);
    assert_eq!(
        code,
        Some(0),
        "a stand-in that runs no configuration hook: {said}"
    );
    assert!(
        s.calls().iter().any(|call| call == "add"),
        "(control) the probe did not run"
    );
    assert_eq!(
        s.versions_asked(),
        2,
        "the line was not asked again after the probe"
    );
    let (state, detail) = s.doctor();
    assert_eq!(state, "ok", "{detail}");
    assert!(detail.contains("capability probe"), "{detail}");
    assert_eq!(leftovers(), 0, "a probe's scratch was left");
    // The configuration hook runs: refused.
    s.says(apple);
    std::fs::remove_file(s.bin.join("swallow")).unwrap();
    let (code, said) = s.cli(&[], &[]);
    assert_eq!(code, Some(3), "{said}");
    assert!(said.contains(vendor), "{said}");
    assert!(
        said.contains("a configuration hook for post-index-change ran"),
        "{said}"
    );
    assert_eq!(leftovers(), 0, "a probe's scratch was left");
    // No hook runs at all: the positive control is missing: refused.
    s.says(apple);
    std::fs::write(s.bin.join("swallow"), "").unwrap();
    std::fs::write(s.bin.join("nohooks"), "").unwrap();
    let (code, said) = s.cli(&[], &[]);
    assert_eq!(code, Some(3), "{said}");
    assert!(said.contains(vendor), "{said}");
    assert!(
        said.contains("filesystem post-index-change hook did not run"),
        "{said}"
    );
    std::fs::remove_file(s.bin.join("nohooks")).unwrap();
    // Another version the second time: refused.
    s.says(apple);
    std::fs::write(s.bin.join("line-2"), "git version 2.39.6 (Apple Git-155)\n").unwrap();
    let (code, said) = s.cli(&[], &[]);
    assert_eq!(code, Some(3), "{said}");
    assert!(said.contains("version line changed"), "{said}");
    std::fs::remove_file(s.bin.join("line-2")).unwrap();
    // Apple's line above its row, and another vendor: refused with no probe.
    for line in [
        "git version 2.54.0 (Apple Git-1)",
        "git version 2.56.1 (Vendor Git-1)",
    ] {
        s.says(line);
        let _ = s.calls();
        let (code, said) = s.cli(&[], &[]);
        assert_eq!(code, Some(3), "{line}: {said}");
        assert!(said.contains(vendor), "{line}: {said}");
        assert_eq!(s.calls(), Vec::<String>::new(), "{line}: Git ran");
    }
}

/// Row D62-DIAG of 0.11.2 (KI-516; Vesper's answer 73, row R2): the three diagnostics by the same
/// stand-in for Apple's build. From a directory beside the state directory its probe admits it;
/// from one above it the same Git is refused, because the probe's scratch would lie under the
/// current directory. Each surface then keeps the version and the probe's own reason, says what a
/// failed probe does and does not establish, and predicts no hold and no refusal of a server; the
/// settings and the JSON document are the same in both. This tests the integration and the words,
/// not Apple's implementation.
#[test]
fn the_diagnostics_show_a_failed_probe_as_one_and_predict_nothing_from_it() {
    const PREFIX: &str = "# Git admission in this directory and environment: ";
    let s = Stand::new("apple-diagnostics");
    s.says("git version 2.39.5 (Apple Git-154)");
    std::fs::write(s.bin.join("swallow"), "").unwrap();
    let above = s.state.parent().unwrap();
    let admitted =
        "admitted: Git 2.39.5 (Apple's build, admitted after its capability probe) [program: git]";
    let refused = "not usable: `git version` said: 2.39.5 (Apple Git-154); its capability probe: its scratch place lies inside an allowed root or the current directory. This capability probe did not establish admission here. Its result depends on the probe conditions; check admission in the directory and environment the generated hooks or server will use. [program: git]";
    let run = |from: &Path, args: &[&str]| {
        let out = s.command(args, &[]).current_dir(from).output().unwrap();
        (out.status.code(), String::from_utf8(out.stdout).unwrap())
    };
    let mut settings = Vec::new();
    for (from, said, exit, asked) in [(s.root.as_path(), admitted, 0, 2), (above, refused, 7, 1)] {
        s.says("git version 2.39.5 (Apple Git-154)");
        let (code, text) = run(from, &["doctor"]);
        assert_eq!(code, Some(0), "doctor's exit: {text}");
        assert_eq!(
            text.lines().last().unwrap(),
            format!("git={said}"),
            "doctor from {from:?}"
        );
        assert_eq!(s.versions_asked(), asked, "from {from:?}");
        let (code, text) = run(from, &["agent", "doctor"]);
        assert_eq!(code, Some(exit), "agent doctor's exit: {text}");
        let mark = if exit == 0 { "ok  " } else { "FAIL" };
        assert_eq!(
            text.lines().last().unwrap(),
            format!("{mark}  {:<22} {said}", "git")
        );
        let (code, text) = run(from, &["agent", "doctor", "--json"]);
        assert_eq!(code, Some(exit), "agent doctor --json's exit: {text}");
        let document: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(document["checks"][5]["name"], "git", "{document}");
        assert_eq!(document["checks"][5]["detail"], said, "{document}");
        let mut printed = Vec::new();
        for options in [
            &["--client", "claude", "--hooks"][..],
            &["--client", "claude"],
            &["--client", "codex"],
        ] {
            let (code, text) = run(from, &[&["agent", "setup"][..], options].concat());
            assert_eq!(code, Some(0), "setup's exit: {text}");
            let (comment, rest) = text.split_once('\n').unwrap();
            assert_eq!(comment, format!("{PREFIX}{said}"), "setup {options:?}");
            printed.push(rest.to_owned());
            s.says("git version 2.39.5 (Apple Git-154)");
            let _ = s.calls();
            let (code, text) = run(from, &[&["agent", "setup", "--json"][..], options].concat());
            assert_eq!(code, Some(0), "setup --json's exit: {text}");
            assert_eq!((s.versions_asked(), s.calls()), (0, Vec::new()));
            printed.push(text);
        }
        settings.push(printed);
    }
    assert_eq!(
        settings[0], settings[1],
        "the settings under a failed probe"
    );
    let left = std::fs::read_dir(s.state.join("deep-diff-forge/scratch"))
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("git-probe-"))
        .count();
    assert_eq!(left, 0, "a probe's scratch was left");
}

/// Ruling 1 of the lane, row 8: on macOS, `/usr/bin/git` (Apple's build, from the Command Line
/// Tools) is admitted after its capability probe, and a review reads through it. Where the Command
/// Line Tools are absent, this member fails and says so; it is never skipped.
#[cfg(target_os = "macos")]
#[test]
fn apple_system_git_is_admitted_on_macos() {
    let s = Stand::new("macos-apple");
    let line = Command::new("/usr/bin/git").arg("version").output();
    let line = match line {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).into_owned(),
        other => panic!(
            "/usr/bin/git did not answer `git version` (are the Command Line Tools installed? `xcode-select --install`): {other:?}"
        ),
    };
    assert!(
        line.contains("(Apple Git-"),
        "/usr/bin/git is not Apple's build: {line}"
    );
    let out = s.run(
        &["--git-working-tree", "--acquisition-json"],
        &[("PATH", "/usr/bin:/bin")],
        "",
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "Apple's Git ({line}) was not admitted: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A binary file `b.bin` changed in the working tree of `s`, so a working-tree read reads it again
/// with `--text` (S3.20); the stand-in's flags of an earlier member are gone.
fn with_binary_change(s: &Stand) {
    for name in ["hook-done", "garbage", "hook-at-check-attr", "hook-at-text"] {
        let _ = std::fs::remove_file(s.bin.join(name));
    }
    std::fs::write(s.root.join("b.bin"), b"a\0b\n").unwrap();
    git(&s.root, &["add", "b.bin"]);
    git(&s.root, &["commit", "-q", "-m", "binary"]);
    std::fs::write(s.root.join("b.bin"), b"a\0c\n").unwrap();
}

/// Undo what a writer at the second reading left: its hook definition and the stand-in's flags.
fn without_writer(s: &Stand) {
    let config = s.root.join(".git/config");
    let text = std::fs::read_to_string(&config).unwrap();
    if let Some(at) = text.find("[hook \"evil\"]") {
        std::fs::write(&config, &text[..at]).unwrap();
    }
    for name in [
        "hook-done",
        "garbage",
        "hook-at-check-attr",
        "hook-at-text",
        "garbage-at-check-attr",
        "garbage-at-text",
    ] {
        let _ = std::fs::remove_file(s.bin.join(name));
    }
}

/// `--git-working-tree` from the repository: exit code, standard output and standard error.
fn one_shot(s: &Stand) -> (Option<i32>, Vec<u8>, String) {
    let out = s.run(&["--git-working-tree", "--acquisition-json"], &[], "");
    (
        out.status.code(),
        out.stdout,
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// Ruling 6 of the lane, C1 and C1a (the Claude reviewer's M1; Vesper's answer 9, section 1, the
/// four doors): a writer at the second reading of a binary change: a definition inserted at that
/// command, after its listing before it (found by the listing after it: the words that a hook may
/// already have run), or inserted at the attribute query just before it (found by its listing
/// before it: the second reading never starts); an unreadable listing at either place. Each door
/// gives no answer: RPC and the daemon's `review.change` error -32602 with the refusal's own
/// words, MCP `isError`, the one-shot read exit 3 with nothing on standard output. The control:
/// with no writer, each door answers. Plants C1-SR and C1-RB turn the rows `after` red on their
/// own door's assertion.
#[test]
fn a_refusal_at_the_second_reading_gives_no_answer_at_any_door() {
    use deep_diff_forge_patch::{
        CONFIGURATION_HOOK_AFTER, CONFIGURATION_HOOK_BEFORE, CONFIGURATION_UNREADABLE,
    };
    let s = Stand::new("second-reading");
    s.says("git version 2.56.1");
    with_binary_change(&s);
    // (control) no writer: every door answers, and the second reading ran
    let _ = s.calls();
    assert_eq!(s.rpc(&[], &[]), Ok(()), "(control) rpc");
    assert!(
        s.calls().iter().any(|call| call == "second-reading"),
        "(control) no second reading at rpc"
    );
    assert!(!s.mcp(&[]).0, "(control) mcp");
    let (code, stdout, said) = one_shot(&s);
    assert_eq!(code, Some(0), "(control) the one-shot read: {said}");
    assert!(
        !stdout.is_empty(),
        "(control) the one-shot read said nothing"
    );
    for (row, flag, words, started) in [
        ("after", "hook-at-text", CONFIGURATION_HOOK_AFTER, true),
        (
            "before",
            "hook-at-check-attr",
            CONFIGURATION_HOOK_BEFORE,
            false,
        ),
        (
            "unreadable after",
            "garbage-at-text",
            CONFIGURATION_UNREADABLE,
            true,
        ),
        (
            "unreadable before",
            "garbage-at-check-attr",
            CONFIGURATION_UNREADABLE,
            false,
        ),
    ] {
        let at = |door: &str| {
            without_writer(&s);
            std::fs::write(s.bin.join(flag), "").unwrap();
            let _ = s.calls();
            door.to_owned()
        };
        let door = at("rpc");
        let answer = s.rpc(&[], &[]);
        assert_eq!(
            answer,
            Err((-32602, words.to_owned())),
            "{row}, {door}: not the refusal's own error"
        );
        assert_eq!(
            s.calls().iter().any(|call| call == "second-reading"),
            started,
            "{row}, {door}: the second reading's start"
        );
        let door = at("mcp");
        let (error, text) = s.mcp(&[]);
        assert!(error, "{row}, {door}: an answer was returned: {text}");
        let door = at("the one-shot read");
        let (code, stdout, said) = one_shot(&s);
        assert_eq!(code, Some(3), "{row}, {door}: {said}");
        assert!(
            stdout.is_empty(),
            "{row}, {door}: an answer was written: {}",
            String::from_utf8_lossy(&stdout)
        );
    }
    without_writer(&s);
}

/// Ruling 6 of the lane, C4 (the Claude reviewer's L3): one MCP server admits per request: the
/// first `review_change` with an audited Git answers; the second, after the Git names a newer
/// minor, is a tool error with no repository-dependent Git started. Both routes of the tool:
/// `view: diagnostics` reaches the review from `mcp.rs` alone, the other views through the
/// daemon's dispatch, which begins a request of its own (`handler.rs`). Plant MCP-REQ (no
/// `begin_request()` in `mcp.rs`) turns the diagnostics row's second request red; plant
/// MCP-DAEMON-REQ is held by `a_server_admits_per_request`.
#[test]
fn an_mcp_server_admits_per_request() {
    let s = Stand::new("mcp-per-request");
    let mut child = s
        .command(&["mcp", "--allow-repo", s.allowed.to_str().unwrap()], &[])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut send = |request: &Value| -> Value {
        writeln!(input, "{request}").unwrap();
        input.flush().unwrap();
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    let _ = send(
        &json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}}),
    );
    // (the diagnostics view first: no request of the dispatch has cleared the admission yet)
    for (row, view) in [
        ("diagnostics view", Some("diagnostics")),
        ("outline view", None),
    ] {
        let call = |id: u32| {
            let mut arguments = json!({"repo": s.root, "selection": "working_tree"});
            if let Some(view) = view {
                arguments["view"] = json!(view);
            }
            json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "review_change", "arguments": arguments}})
        };
        s.says("git version 2.56.1");
        let first = send(&call(1));
        assert_eq!(
            first["result"]["isError"].as_bool(),
            Some(false),
            "(control) {row}: the first request: {first}"
        );
        s.says("git version 2.57.0");
        let _ = s.calls();
        let second = send(&call(2));
        assert_eq!(
            second["result"]["isError"].as_bool(),
            Some(true),
            "MCP PER REQUEST: {row}: the second request was answered with the first request's admission: {second}"
        );
        assert_eq!(
            s.calls(),
            Vec::<String>::new(),
            "MCP PER REQUEST: {row}: Git ran at the second request"
        );
    }
    drop(send);
    let _ = child.kill();
    let _ = child.wait();
}
