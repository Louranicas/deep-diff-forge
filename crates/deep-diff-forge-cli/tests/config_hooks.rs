//! Lane CFGHOOK of 0.11.2 (register KI-429): a configuration hook at every door of the product.
//! A hook for `post-index-change` in the repository's own `.git/config` runs under plain Git on a
//! working-tree refresh (the positive control); at every server and command-line door
//! (`review.change` over `rpc`, `review_change` over MCP, `--git-working-tree`, `--git-staged`,
//! `--git-range`) and in the council storage it runs zero times, and the read is refused with the
//! fixed words before any command that can run it; with no hook each door answers (the control).
//! And, by a recording `git` first on `PATH`, the structure (Vesper's answer 0, member 3; ruling 0
//! of the lane, row 4): every door lists the configuration before its first Git command but the
//! discovery, and every command that can run a hook has the listing immediately before and after
//! it.
//!
//! The harness is lane C2.9's (`git_config_env.rs`), with an MCP door.
#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives git, the binary and temp directories"
)]

use deep_diff_forge_testkit::Scratch;
use serde_json::{Value, json};
use std::io::Write as _;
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
            "commit.gpgSign=false",
            "-c",
            "init.defaultBranch=main",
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

/// One recorded Git call.
#[derive(Debug, Clone)]
struct Call {
    args: String,
}

/// A repository under an allowed root (two commits, a staged change, a change in the working tree,
/// a tracked file whose time is changed before each read so that a working-tree read rewrites the
/// index), a committed policy and council inputs, a canary `post-index-change` in `.git/hooks` and
/// in a directory outside, the recording `git`, a stand-in judge.
struct Probe {
    root: PathBuf,
    allowed: PathBuf,
    outside: PathBuf,
    home: PathBuf,
    bin: PathBuf,
    log: PathBuf,
    canary: PathBuf,
    real_path: String,
    _scratch: Scratch,
}

impl Probe {
    fn new(name: &str) -> Self {
        let scratch = Scratch::new(&format!("git-config-env-{name}"));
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
        std::fs::write(root.join("a.rs"), "fn a() {}\n").unwrap();
        std::fs::write(root.join("t.txt"), "t\n").unwrap();
        std::fs::write(root.join("warden.toml"), "# policy\n").unwrap();
        std::fs::write(root.join("analysis.json"), "{}\n").unwrap();
        std::fs::write(root.join("decision.md"), "# d\n").unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "-m", "first"]);
        std::fs::write(root.join("a.rs"), "fn a() {}\nfn b() {}\n").unwrap();
        git(&root, &["commit", "-q", "-am", "second"]);
        std::fs::write(root.join("a.rs"), "fn a() {}\nfn b() {}\nfn c() {}\n").unwrap();
        std::fs::write(root.join("g.txt"), "staged\n").unwrap();
        git(&root, &["add", "g.txt"]);
        let canary = outside.join("canary");
        let hook = |dir: &Path, tag: &str| {
            std::fs::create_dir_all(dir).unwrap();
            program(
                &dir.join("post-index-change"),
                &format!("#!/bin/sh\necho {tag} >> '{}'\n", canary.display()),
            );
        };
        hook(&root.join(".git/hooks"), "default-hooks");
        hook(&outside.join("hooks"), "inherited-hooks");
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
        // The call's global options are its arguments before the first that is neither an option
        // nor the value of `-c` or `-C`; the effective value is the real Git's last answer for
        // `core.hooksPath` with them, in the call's own environment and directory.
        let script = format!(
            r#"#!/bin/sh
n=0; take=0
for a in "$@"; do
  if [ "$take" = 1 ]; then take=0; n=$((n+1)); continue; fi
  case "$a" in -c|-C) take=1; n=$((n+1));; --*) n=$((n+1));; *) break;; esac
done
eff=$(i=0; for a in "$@"; do shift; i=$((i+1)); [ "$i" -le "$n" ] && set -- "$@" "$a"; done; '{real}' "$@" config --get-all core.hooksPath 2>/dev/null | tail -n 1)
printf '%s\t%s\t%s\t%s\t%s\t%s\n' "${{GIT_CONFIG_PARAMETERS-unset}}" "${{GIT_CONFIG_COUNT-unset}}" "${{GIT_CONFIG_KEY_0-unset}}" "${{GIT_CONFIG_VALUE_0-unset}}" "$eff" "$*" >> '{log}'
exec '{real}' "$@"
"#,
            log = log.display(),
            real = real.trim()
        );
        program(&bin.join("git"), &script);
        let judge = outside.join("judge");
        program(
            &judge,
            &format!(
                "#!/bin/sh\nwhile [ $# -gt 0 ]; do if [ \"$1\" = --patch ]; then cat \"$2\" >> '{}'; fi; shift; done\nexit 3\n",
                outside.join("patch").display()
            ),
        );
        Self {
            root,
            allowed,
            outside,
            home,
            bin,
            log,
            canary,
            real_path,
            _scratch: scratch,
        }
    }

    /// The product with `args`, from `cwd`, in a cleared environment: the recording `git` first on
    /// `PATH`, a home, the user's and the system's configuration off, and `extra`.
    fn product(&self, cwd: &Path, args: &[&str], extra: &[(&str, &str)], input: &str) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .current_dir(cwd)
            .env_clear()
            .envs(ISOLATE)
            .env("HOME", &self.home)
            .env("PATH", format!("{}:{}", self.bin.display(), self.real_path))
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
        child.wait_with_output().unwrap()
    }

    /// Change the tracked `t.txt`'s time, not its content: a working-tree read rewrites the index.
    fn touch(&self) {
        let path = self.root.join("t.txt");
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        let then = file.metadata().unwrap().modified().unwrap();
        file.set_modified(then + std::time::Duration::from_secs(7))
            .unwrap();
    }

    /// `review_change` over `rpc` for the working tree, the index and the range: each answer, the
    /// result's text or the error's code and message.
    fn review_change(&self, extra: &[(&str, &str)]) -> Vec<Result<String, (i64, String)>> {
        self.touch();
        let repo = self.root.to_str().unwrap();
        let mut input = String::new();
        for (n, params) in [
            json!({"repo": repo, "selection": "working_tree"}),
            json!({"repo": repo, "selection": "staged"}),
            json!({"repo": repo, "selection": "range", "range": "HEAD~1..HEAD"}),
        ]
        .into_iter()
        .enumerate()
        {
            input.push_str(
                &json!({"jsonrpc": "2.0", "id": n, "method": "review.change", "params": params})
                    .to_string(),
            );
            input.push('\n');
        }
        let out = self.product(
            &self.home,
            &["rpc", "--allow-repo", self.allowed.to_str().unwrap()],
            extra,
            &input,
        );
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|line| {
                let answer: Value = serde_json::from_str(line).unwrap();
                answer.get("error").map_or_else(
                    || Ok(answer["result"].to_string()),
                    |error| {
                        Err((
                            error["code"].as_i64().unwrap(),
                            error["message"].as_str().unwrap().to_owned(),
                        ))
                    },
                )
            })
            .collect()
    }

    /// The command line's three Git selections as acquisition documents: exit code, document,
    /// error stream.
    fn cli(&self, extra: &[(&str, &str)]) -> Vec<(Option<i32>, String, String)> {
        [
            vec!["--git-working-tree"],
            vec!["--git-staged"],
            vec!["--git-range", "HEAD~1..HEAD"],
        ]
        .iter()
        .map(|selection| {
            self.touch();
            let mut args = selection.clone();
            args.extend(["--repo", self.root.to_str().unwrap(), "--acquisition-json"]);
            let out = self.product(&self.home, &args, extra, "");
            (
                out.status.code(),
                String::from_utf8_lossy(&out.stdout).into_owned(),
                String::from_utf8_lossy(&out.stderr).into_owned(),
            )
        })
        .collect()
    }

    /// `council prepare` with an analysis it does not accept: Git runs first (the source
    /// inventory), so the error after it is the analysis's where Git ran, and Git's or the
    /// refusal's where it did not. Exit code and error stream.
    fn council(&self, extra: &[(&str, &str)]) -> (Option<i32>, String) {
        let mut spec = deep_diff_forge_review::cli::example();
        spec.repository = self.root.display().to_string();
        spec.analysis_file = self.root.join("analysis.json").display().to_string();
        spec.decision_file = self.root.join("decision.md").display().to_string();
        let request = self.outside.join("request.json");
        std::fs::write(&request, serde_json::to_vec(&spec).unwrap()).unwrap();
        let run = self.outside.join("run");
        let _ = std::fs::remove_dir_all(&run);
        let out = self.product(
            &self.home,
            &[
                "council",
                "prepare",
                request.to_str().unwrap(),
                run.to_str().unwrap(),
            ],
            extra,
            "",
        );
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    /// Every recorded call since the last look, read and cleared.
    fn calls(&self) -> Vec<Call> {
        let text = std::fs::read_to_string(&self.log).unwrap_or_default();
        let _ = std::fs::remove_file(&self.log);
        text.lines()
            .map(|line| {
                let mut f = line.splitn(6, '\t').map(str::to_owned);
                let mut next = || f.next().unwrap_or_default();
                // (the variables and the effective `core.hooksPath`, which lane C2.9's members read)
                let _ = (next(), next(), next(), next(), next());
                Call { args: next() }
            })
            .collect()
    }

    /// The canary's runs since the last look, read and cleared.
    fn canary_runs(&self) -> Vec<String> {
        let text = std::fs::read_to_string(&self.canary).unwrap_or_default();
        let _ = std::fs::remove_file(&self.canary);
        text.lines().map(str::to_owned).collect()
    }
}

/// The subcommand of a recorded call: its first argument that is not a global option.
fn subcommand(args: &str) -> String {
    let mut words = args.split(' ');
    while let Some(word) = words.next() {
        if word == "-c" || word == "-C" {
            let _ = words.next();
        } else if !word.starts_with('-') {
            return word.to_owned();
        }
    }
    String::new()
}

/// Whether a recorded call is the configuration listing.
fn is_listing(args: &str) -> bool {
    args.ends_with("config --list --includes --show-scope --null --name-only")
}

impl Probe {
    /// `review_change` over MCP for the working tree, the index and the range: each tool result's
    /// error flag and text.
    fn mcp(&self, extra: &[(&str, &str)]) -> Vec<(bool, String)> {
        self.touch();
        let repo = self.root.to_str().unwrap();
        let mut input = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}}).to_string();
        input.push('\n');
        for (n, arguments) in [
            json!({"repo": repo, "selection": "working_tree"}),
            json!({"repo": repo, "selection": "staged"}),
            json!({"repo": repo, "selection": "range", "range": "HEAD~1..HEAD"}),
        ]
        .into_iter()
        .enumerate()
        {
            input.push_str(
                &json!({"jsonrpc": "2.0", "id": n + 1, "method": "tools/call", "params": {"name": "review_change", "arguments": arguments}})
                    .to_string(),
            );
            input.push('\n');
        }
        let out = self.product(
            &self.home,
            &["mcp", "--allow-repo", self.allowed.to_str().unwrap()],
            extra,
            &input,
        );
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .skip(1)
            .map(|line| {
                let answer: Value = serde_json::from_str(line).unwrap();
                let result = &answer["result"];
                (
                    result["isError"].as_bool().unwrap_or(true),
                    result["content"][0]["text"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                )
            })
            .collect()
    }

    /// A hook for `post-index-change` that runs the outside canary, in the repository's own
    /// configuration.
    fn define_hook(&self) {
        git(
            &self.root,
            &[
                "config",
                "hook.ddfprobe.command",
                &format!("echo config-hook >> '{}'", self.canary.display()),
            ],
        );
        git(
            &self.root,
            &["config", "hook.ddfprobe.event", "post-index-change"],
        );
    }
}

/// Vesper's answer 0, members 1 and 3: a configuration hook in the repository's own file is
/// refused at every server and command-line door and in the council storage, and runs zero times;
/// plain Git runs it (the positive control); with no hook every door answers (the control).
#[test]
fn a_configuration_hook_is_refused_at_every_server_and_command_line_door() {
    let p = Probe::new("doors");
    let version = git(&p.root, &["version"]);
    let minor = version
        .strip_prefix("git version 2.")
        .and_then(|rest| rest.split(['.', ' ']).next())
        .and_then(|minor| minor.parse::<u32>().ok());
    assert!(
        minor.is_some_and(|minor| minor >= 55),
        "this member needs Git 2.55 or later (configuration hooks with the event switch); found {version:?}"
    );
    let control = (p.review_change(&[]), p.mcp(&[]), p.cli(&[]), p.council(&[]));
    // Off Linux the council refuses before any program starts (KI-454, lane MACX), here and below.
    let council_off_linux = (
        Some(4),
        format!("{}\n", deep_diff_forge_testkit::COUNCIL_OFF_LINUX_LINE),
    );
    assert!(
        control.0.iter().all(Result::is_ok),
        "(control) rpc: {:?}",
        control.0
    );
    assert!(
        control.1.iter().all(|(error, _)| !error),
        "(control) mcp: {:?}",
        control.1
    );
    assert!(
        control.2.iter().all(|(code, _, _)| *code == Some(0)),
        "(control) the command line: {:?}",
        control.2
    );
    assert!(
        if deep_diff_forge_testkit::COUNCIL_STARTS_PROGRAMS {
            control.3.1.contains("expected shared-service analysis.v1")
        } else {
            control.3 == council_off_linux
        },
        "(control) the council did not get past its Git: {:?}",
        control.3
    );
    assert_eq!(
        p.canary_runs(),
        Vec::<String>::new(),
        "(control) a hook ran with none defined"
    );
    p.define_hook();
    p.touch();
    let plain = Command::new("git")
        .current_dir(&p.root)
        .envs(ISOLATE)
        .args(["-c", "core.hooksPath=/dev/null", "diff", "--quiet", "HEAD"])
        .status()
        .unwrap();
    assert!(!plain.success(), "(control) plain git diff saw no change");
    // (Git appends the event's two arguments to the hook's command: `config-hook 0 0`)
    let runs = p.canary_runs();
    assert!(
        runs.len() == 1 && runs[0].starts_with("config-hook"),
        "(control) plain Git did not run the configuration hook: {runs:?}"
    );
    let words = deep_diff_forge_patch::CONFIGURATION_HOOK_BEFORE;
    for (n, answer) in p.review_change(&[]).into_iter().enumerate() {
        assert_eq!(
            answer,
            Err((-32602, words.to_owned())),
            "rpc, selection {n}"
        );
    }
    for (n, (error, text)) in p.mcp(&[]).into_iter().enumerate() {
        assert!(error && text.contains(words), "mcp, selection {n}: {text}");
    }
    for (n, (code, out, err)) in p.cli(&[]).into_iter().enumerate() {
        assert_eq!(code, Some(3), "the command line, selection {n}: {err}");
        assert!(
            out.is_empty(),
            "the command line, selection {n}, answered: {out}"
        );
        assert_eq!(
            err.trim_end(),
            format!("error: structured Git acquisition failed: {words}"),
            "the command line, selection {n}"
        );
    }
    let (code, said) = p.council(&[]);
    assert_ne!(code, Some(0), "the council: {said}");
    // (the council bounds an error's middle: `[N bytes omitted]`; its head and its tail are the
    // fixed words')
    assert!(
        if deep_diff_forge_testkit::COUNCIL_STARTS_PROGRAMS {
            said.starts_with(&format!("error: {}", &words[..60]))
                && said.trim_end().ends_with(&words[words.len() - 60..])
        } else {
            (code, said.clone()) == council_off_linux
        },
        "the council ({code:?}): {said}"
    );
    assert_eq!(
        p.canary_runs(),
        Vec::<String>::new(),
        "the configuration hook ran at a door of the product"
    );
}

/// Ruling 0 of the lane, row 4, and Vesper's answer 2, item 1, shown by a recording `git`: at
/// `rpc`, MCP, the command line and the council, with no hook, the first Git call of each request
/// after its discovery (`rev-parse --show-toplevel`; the council has none) is the configuration
/// listing; and every call that can run a hook (by
/// `deep_diff_forge_core::git::able_to_run_a_hook`) has the listing as the call right before it
/// and the call right after it.
#[test]
fn every_door_lists_first_and_around_every_command_that_can_run_a_hook() {
    let p = Probe::new("structure");
    let _ = p.calls();
    let doors: Vec<(&str, Vec<Call>)> = vec![
        ("rpc", {
            let _ = p.review_change(&[]);
            p.calls()
        }),
        ("mcp", {
            let _ = p.mcp(&[]);
            p.calls()
        }),
        ("the command line", {
            let _ = p.cli(&[]);
            p.calls()
        }),
        ("the council", {
            let _ = p.council(&[]);
            p.calls()
        }),
    ];
    for (door, calls) in &doors {
        if *door == "the council" && !deep_diff_forge_testkit::COUNCIL_STARTS_PROGRAMS {
            // Off Linux the council refuses before any program starts (KI-454, lane MACX).
            assert!(
                calls.is_empty(),
                "the council off Linux started Git: {calls:?}"
            );
            continue;
        }
        let names: Vec<String> = calls.iter().map(|call| subcommand(&call.args)).collect();
        assert!(
            names.iter().any(|name| name == "config"),
            "{door}: no listing at all: {names:?}"
        );
        let able = calls
            .iter()
            .filter(|call| {
                let args: Vec<&str> = call.args.split(' ').collect();
                deep_diff_forge_core::git::able_to_run_a_hook(&args)
            })
            .count();
        if *door != "the council" {
            assert!(able > 0, "(control) {door}: no command that can run a hook");
        }
        for (at, call) in calls.iter().enumerate() {
            let args: Vec<&str> = call.args.split(' ').collect();
            if !deep_diff_forge_core::git::able_to_run_a_hook(&args) {
                continue;
            }
            assert!(
                at > 0 && is_listing(&calls[at - 1].args),
                "{door}: no listing right before {}: {names:?}",
                names[at]
            );
            assert!(
                calls.get(at + 1).is_some_and(|next| is_listing(&next.args)),
                "{door}: no listing right after {}: {names:?}",
                names[at]
            );
        }
        // every request: discovery, then the listing, before anything else
        // The admission comes first (lane CFGHOOK of 0.11.2, commit 4): `git version` before any
        // other Git of the door.
        assert_eq!(
            names.first().map(String::as_str),
            Some("version"),
            "{door}: the first Git was not `git version`: {names:?}"
        );
        let mut seen_listing = false;
        for (call, name) in calls.iter().zip(&names) {
            if call.args.contains("--show-toplevel") && !door.contains("council") {
                // (a request's discovery: the next request begins)
                seen_listing = false;
                continue;
            }
            match name.as_str() {
                "config" => seen_listing = true,
                // (the admission's question, from `/`: no repository is read)
                "version" => {}
                other => assert!(
                    seen_listing,
                    "{door}: `{other}` ran before the first listing: {names:?}"
                ),
            }
        }
    }
}
