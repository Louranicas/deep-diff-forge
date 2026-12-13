//! Lane C2.9 of 0.11.3 (Vesper's answer 1, item 1): the inherited Git configuration at every Git
//! launcher of the product: `review_change` (here over `rpc`), the command line's Git input
//! (`--git-*`), `deploy doctor` (its Git check), the council storage (`council prepare`'s Git) and
//! the hooks (`agent check`). `GIT_CONFIG_PARAMETERS` reaches none of them; a well-formed inherited
//! `GIT_CONFIG_COUNT` set reaches Git unchanged; a malformed set starts no Git at any of them, with
//! the hooks' words; `safe.directory` given by a well-formed set still answers; attributes given by
//! one can still change the answer; the product's fixed `core.hooksPath=/dev/null` stays the
//! effective value whatever is inherited, and the `post-index-change` canary runs zero times.
//!
//! Measured on the base (`d8acb3f7`): `GIT_CONFIG_PARAMETERS` reached every Git call of the four
//! launchers that start Git from the caller's environment; a malformed set reached Git there, which
//! refused some forms itself (`GIT_CONFIG_COUNT=x`, a count with no pair: Git's words in the
//! command line's answer, none in `review_change`'s) and read the others its own way (a stray pair
//! above the count, pairs with no count, a count `+1`: answered); `deploy doctor`'s `git version`
//! passed every form.
//!
//! A `git` first on `PATH` records, for every call, `GIT_CONFIG_PARAMETERS`, `GIT_CONFIG_COUNT`,
//! `GIT_CONFIG_KEY_0`, `GIT_CONFIG_VALUE_0` and the effective `core.hooksPath` (the real Git asked
//! `config --get-all core.hooksPath` with the call's own global options, its last value), then runs
//! the real Git.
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
    parameters: String,
    count: String,
    key0: String,
    value0: String,
    hooks_path: String,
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

    /// `deploy doctor --json`'s Git check: its state and detail.
    fn doctor(&self, extra: &[(&str, &str)]) -> (String, String) {
        let out = self.product(&self.root, &["deploy", "doctor", "--json"], extra, "");
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        let check = doc["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|check| check["name"] == "git")
            .unwrap()
            .clone();
        (
            check["state"].as_str().unwrap_or_default().to_owned(),
            check["detail"].as_str().unwrap_or_default().to_owned(),
        )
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

    /// `agent check` with the stand-in judge: the patch it was given (empty when none ran) and
    /// what the check said.
    fn hooks(&self, extra: &[(&str, &str)]) -> (String, String) {
        self.touch();
        let patch = self.outside.join("patch");
        let _ = std::fs::remove_file(&patch);
        let judge = self.outside.join("judge");
        let out = self.product(
            &self.root,
            &["agent", "check", "--judge", judge.to_str().unwrap()],
            extra,
            "",
        );
        (
            std::fs::read_to_string(&patch).unwrap_or_default(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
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
                Call {
                    parameters: next(),
                    count: next(),
                    key0: next(),
                    value0: next(),
                    hooks_path: next(),
                    args: next(),
                }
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

/// The launchers that start Git from the caller's environment, by name, each run once with `extra`:
/// a comparable answer, and the calls it made.
fn inherited_launchers(
    p: &Probe,
    extra: &[(&str, &str)],
) -> Vec<(&'static str, String, Vec<Call>)> {
    let _ = p.calls();
    let mut got = Vec::new();
    got.push((
        "review_change",
        format!("{:?}", p.review_change(extra)),
        p.calls(),
    ));
    got.push(("command line", format!("{:?}", p.cli(extra)), p.calls()));
    got.push(("doctor", format!("{:?}", p.doctor(extra)), p.calls()));
    got.push(("council", format!("{:?}", p.council(extra)), p.calls()));
    got
}

/// Vesper's answer 1, item 1: "PARAMETERS is absent". With an inherited `GIT_CONFIG_PARAMETERS`
/// (naming a `core.hooksPath` and a key no Git reads), no Git call of any launcher sees it (the
/// hooks' own scratch calls set it empty themselves), and every answer is the control's. Positive
/// control: every launcher made Git calls.
#[test]
fn git_config_parameters_reaches_no_git_of_any_launcher() {
    let p = Probe::new("parameters");
    let inherited = format!(
        "'core.hooksPath'='{}' 'ddfprobe.parameters'='yes'",
        p.outside.join("hooks").display()
    );
    let control = inherited_launchers(&p, &[]);
    let got = inherited_launchers(&p, &[("GIT_CONFIG_PARAMETERS", &inherited)]);
    for ((name, answer, calls), (_, control, _)) in got.iter().zip(&control) {
        assert!(!calls.is_empty(), "(control) {name} made no Git call");
        let reached: Vec<_> = calls
            .iter()
            .filter(|call| call.parameters != "unset")
            .collect();
        assert!(
            reached.is_empty(),
            "{name}: GIT_CONFIG_PARAMETERS reached Git: {reached:?}"
        );
        assert_eq!(answer, control, "{name}: the answer changed");
    }
    let _ = p.calls();
    let (patch, said) = p.hooks(&[("GIT_CONFIG_PARAMETERS", &inherited)]);
    let calls = p.calls();
    assert!(patch.contains("a.rs"), "(control) no judge ran: {said}");
    assert!(
        calls
            .iter()
            .all(|call| call.parameters == "unset" || call.parameters.is_empty()),
        "the hooks: GIT_CONFIG_PARAMETERS reached Git: {calls:?}"
    );
}

/// "A valid COUNT set reaches Git unchanged": a well-formed set (a key no Git reads) reaches every
/// Git call of the four launchers as given (the product numbers its own entries after it), and
/// every answer is the control's. The hooks keep it too (lane HOOKS-ENV's member,
/// `a_config_count_set_is_kept_when_well_formed_and_refused_by_name_when_not`).
#[test]
fn a_well_formed_config_count_set_reaches_every_launchers_git_unchanged() {
    let p = Probe::new("well-formed");
    let control = inherited_launchers(&p, &[]);
    let set = [
        ("GIT_CONFIG_COUNT", "1"),
        ("GIT_CONFIG_KEY_0", "ddfprobe.kept"),
        ("GIT_CONFIG_VALUE_0", "yes"),
    ];
    for ((name, answer, calls), (_, control, _)) in
        inherited_launchers(&p, &set).iter().zip(&control)
    {
        assert!(!calls.is_empty(), "(control) {name} made no Git call");
        let changed: Vec<_> = calls
            .iter()
            .filter(|call| {
                call.key0 != "ddfprobe.kept" || call.value0 != "yes" || call.count == "unset"
            })
            .collect();
        assert!(
            changed.is_empty(),
            "{name}: the set did not reach Git as given: {changed:?}"
        );
        assert_eq!(answer, control, "{name}: the answer changed");
    }
}

/// "Malformed COUNT refuses", at every launcher, where the base passed the set to Git: five forms
/// (a count that is not digits, a count with no pair, a stray pair above the count, pairs with no
/// count, a count `+1`). Each starts no Git (the recording `git` saw no call) and says the hooks'
/// words with "deep-diff-forge starts": `review_change` (code 3), the command line (exit 2, its
/// code for a refused Git input, as for a caller count it cannot read since before this lane),
/// `deploy doctor`'s Git check (a warning), `council prepare` (exit 4, its error). No value is
/// echoed.
#[test]
fn a_malformed_config_count_set_starts_no_git_at_any_launcher() {
    let p = Probe::new("malformed");
    let control = inherited_launchers(&p, &[]);
    for (name, _, calls) in &control {
        assert!(!calls.is_empty(), "(control) {name} made no Git call");
    }
    for (set, words) in [
        (
            vec![("GIT_CONFIG_COUNT", "x")],
            "GIT_CONFIG_COUNT must contain unsigned decimal digits and fit the platform count, so deep-diff-forge starts no Git with it",
        ),
        (
            vec![("GIT_CONFIG_COUNT", "1")],
            "GIT_CONFIG_COUNT=1 and GIT_CONFIG_KEY_0 is not set, so deep-diff-forge starts no Git with it",
        ),
        (
            vec![
                ("GIT_CONFIG_COUNT", "1"),
                ("GIT_CONFIG_KEY_0", "ddfprobe.kept"),
                ("GIT_CONFIG_VALUE_0", "secret-value"),
                ("GIT_CONFIG_KEY_1", "c.d"),
            ],
            "GIT_CONFIG_KEY_1 is set beside GIT_CONFIG_COUNT=1, outside the numbered pairs Git reads for that count, so deep-diff-forge starts no Git with it",
        ),
        (
            vec![
                ("GIT_CONFIG_KEY_0", "ddfprobe.kept"),
                ("GIT_CONFIG_VALUE_0", "secret-value"),
            ],
            "GIT_CONFIG_KEY_0 is set and GIT_CONFIG_COUNT is absent or empty, so deep-diff-forge starts no Git with it",
        ),
        (
            vec![
                ("GIT_CONFIG_COUNT", "+1"),
                ("GIT_CONFIG_KEY_0", "ddfprobe.kept"),
                ("GIT_CONFIG_VALUE_0", "secret-value"),
            ],
            "GIT_CONFIG_COUNT must contain unsigned decimal digits and fit the platform count, so deep-diff-forge starts no Git with it",
        ),
    ] {
        let _ = p.calls();
        let answers = p.review_change(&set);
        assert_eq!(answers.len(), 3, "{set:?}: {answers:?}");
        for answer in &answers {
            let (code, message) = answer.as_ref().expect_err(&format!("{set:?}: answered"));
            assert!(
                *code == 3 && message.contains(words),
                "{set:?}: review_change said {code} {message}"
            );
        }
        let cli = p.cli(&set);
        for (code, _, stderr) in &cli {
            assert!(
                *code == Some(2) && stderr.contains(words),
                "{set:?}: the command line exited {code:?}: {stderr}"
            );
        }
        let (state, detail) = p.doctor(&set);
        assert!(
            state == "warn" && detail.contains(words),
            "{set:?}: doctor's Git check said {state}: {detail}"
        );
        // (the council prints a long error with its middle elided, by its bounded display: the
        // words' head, up to who starts no Git, is asked of it; that no Git ran, below)
        let (code, stderr) = p.council(&set);
        let head = words.split(", so ").next().unwrap();
        assert!(
            code == Some(4) && stderr.starts_with(&format!("error: {head}")),
            "{set:?}: council prepare exited {code:?}: {stderr}"
        );
        let calls = p.calls();
        assert!(
            calls.is_empty(),
            "{set:?}: Git was started on a malformed set: {calls:?}"
        );
        let all = format!("{answers:?}{cli:?}{detail}{stderr}");
        assert!(!all.contains("secret-value"), "{set:?}: a value was echoed");
    }
}

/// "safe.directory via COUNT still answers": with Git told the repository has another owner
/// (`GIT_TEST_ASSUME_DIFFERENT_OWNER=1`; positive control: `review_change` and the command line
/// refuse it), `safe.directory=*` in a well-formed `GIT_CONFIG_COUNT` set answers as the control
/// does, and the same setting in `GIT_CONFIG_PARAMETERS` no longer applies (the base answered:
/// changed behaviour, stated).
#[test]
fn safe_directory_by_config_count_still_answers_and_by_parameters_no_longer() {
    let p = Probe::new("safe-directory");
    let owner = ("GIT_TEST_ASSUME_DIFFERENT_OWNER", "1");
    let control = (p.review_change(&[]), p.cli(&[]));
    assert!(
        control.0.iter().all(Result::is_ok) && control.1.iter().all(|(c, _, _)| *c == Some(0)),
        "(control) {control:?}"
    );
    let refused = (p.review_change(&[owner]), p.cli(&[owner]));
    assert!(
        refused.0.iter().all(Result::is_err) && refused.1.iter().all(|(c, _, _)| *c != Some(0)),
        "(control) this Git does not take GIT_TEST_ASSUME_DIFFERENT_OWNER: {refused:?}"
    );
    let count = [
        owner,
        ("GIT_CONFIG_COUNT", "1"),
        ("GIT_CONFIG_KEY_0", "safe.directory"),
        ("GIT_CONFIG_VALUE_0", "*"),
    ];
    let by_count = (p.review_change(&count), p.cli(&count));
    assert_eq!(by_count, control, "safe.directory by GIT_CONFIG_COUNT");
    let parameters = [owner, ("GIT_CONFIG_PARAMETERS", "'safe.directory'='*'")];
    let by_parameters = (p.review_change(&parameters), p.cli(&parameters));
    assert!(
        by_parameters.0.iter().all(Result::is_err)
            && by_parameters.1.iter().all(|(c, _, _)| *c != Some(0)),
        "safe.directory by GIT_CONFIG_PARAMETERS still applies: {by_parameters:?}"
    );
}

/// "Attributes via COUNT can still change the answer as stated": `core.attributesFile` in a
/// well-formed set naming a file outside the repository (`*.rs -diff`) changes the working-tree
/// answer of `review_change` and of the command line (the caller's command-scope configuration is
/// trusted as the user's protected configuration is); the index's answer, which compares no `.rs`
/// file, is the control's.
#[test]
fn attributes_by_config_count_still_change_the_answer() {
    let p = Probe::new("attributes");
    let attributes = p.outside.join("attributes");
    std::fs::write(&attributes, "*.rs -diff\n").unwrap();
    let set = [
        ("GIT_CONFIG_COUNT", "1"),
        ("GIT_CONFIG_KEY_0", "core.attributesFile"),
        ("GIT_CONFIG_VALUE_0", attributes.to_str().unwrap()),
    ];
    let (control, with) = (p.review_change(&[]), p.review_change(&set));
    assert!(control.iter().all(Result::is_ok), "(control) {control:?}");
    assert_ne!(with[0], control[0], "review_change, working tree");
    assert_eq!(with[1], control[1], "review_change, staged");
    let (control, with) = (p.cli(&[]), p.cli(&set));
    assert_ne!(with[0], control[0], "the command line, working tree");
    assert_eq!(with[1], control[1], "the command line, staged");
}

/// "Fixed controls still win with multiple values": with `core.hooksPath` naming the outside
/// canary's directory twice in a well-formed set, once in `GIT_CONFIG_PARAMETERS` and once in the
/// repository's own configuration, every Git call of every launcher (the hooks' among them) has
/// `/dev/null` as its effective `core.hooksPath`, and the canary `post-index-change` (a hook file
/// in a hooks directory) runs zero times, while the working-tree read rewrites the index.
/// Positive control: plain Git, without the product's options and with the same environment, runs
/// the canary on the same refresh.
#[test]
fn the_fixed_hooks_path_wins_over_every_inherited_value() {
    let p = Probe::new("fixed-controls");
    let hooks = p.outside.join("hooks");
    let hooks = hooks.to_str().unwrap();
    git(&p.root, &["config", "core.hooksPath", hooks]);
    let parameters = format!("'core.hooksPath'='{hooks}'");
    let set = [
        ("GIT_CONFIG_COUNT", "2"),
        ("GIT_CONFIG_KEY_0", "core.hooksPath"),
        ("GIT_CONFIG_VALUE_0", hooks),
        ("GIT_CONFIG_KEY_1", "core.hooksPath"),
        ("GIT_CONFIG_VALUE_1", hooks),
        ("GIT_CONFIG_PARAMETERS", parameters.as_str()),
    ];
    p.touch();
    let plain = Command::new("git")
        .current_dir(&p.root)
        .envs(ISOLATE)
        .envs(set)
        .args(["diff", "--quiet", "HEAD"])
        .status()
        .unwrap();
    assert!(!plain.success(), "(control) plain git diff saw no change");
    assert_eq!(
        p.canary_runs(),
        ["inherited-hooks"],
        "(control) plain Git did not run the inherited hooks' canary on the refresh"
    );
    let index = p.root.join(".git/index");
    let before = std::fs::metadata(&index).unwrap().modified().unwrap();
    let mut seen = Vec::new();
    for (name, answer, calls) in inherited_launchers(&p, &set) {
        seen.push((name, answer, calls));
    }
    let after = std::fs::metadata(&index).unwrap().modified().unwrap();
    assert_ne!(before, after, "(control) no read rewrote the index");
    let (patch, said) = p.hooks(&set);
    assert!(patch.contains("a.rs"), "(control) no judge ran: {said}");
    seen.push(("the hooks", said, p.calls()));
    for (name, _, calls) in &seen {
        assert!(!calls.is_empty(), "(control) {name} made no Git call");
        let other: Vec<_> = calls
            .iter()
            .filter(|call| call.hooks_path != "/dev/null")
            .map(|call| format!("{} for {}", call.hooks_path, call.args))
            .collect();
        assert!(
            other.is_empty(),
            "{name}: core.hooksPath was not /dev/null: {other:?}"
        );
    }
    assert_eq!(
        p.canary_runs(),
        Vec::<String>::new(),
        "a post-index-change hook ran"
    );
}
