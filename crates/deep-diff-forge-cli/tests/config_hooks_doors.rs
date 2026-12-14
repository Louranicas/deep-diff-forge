//! Lane CFGHOOK of 0.11.2 (register KI-429), Vesper's answer 4, item 1: every answer-producing
//! repository door takes one bounded effective-configuration listing after its audited,
//! non-event-capable repository discovery and before it consumes later repository data or
//! returns an answer. `agent verify-branch`, `agent doctor --gate` and `agent policy-accept` ran
//! only commands classed as unable to run a hook, so before this they read the range, the ledger,
//! the policy and the commit with no listing at all.
//!
//! A recording `git` first on `PATH` keeps every call's arguments; a canary program outside the
//! repository is the hook's command; plain Git in the same environment is the positive control of
//! each cell (it runs the canary on a working-tree refresh).
#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives git, the binary and temp directories"
)]

use deep_diff_forge_testkit::Scratch;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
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

/// A repository with two commits and a tracked file whose time is changed before each look (a
/// refresh rewrites the index and Git emits `post-index-change`), the scratch's own global and
/// system files, a canary outside, a home and a state directory, and the recording `git`. With
/// the file `garble` in `bin`, the recording `git` answers the configuration listing with bytes
/// that are not in Git's form; with `disc-once`, its next repository discovery answers Git's plain
/// no-repository message and the later ones are Git's own; with `disc-code`, every discovery answers
/// `disc-out` and `disc-err` with that status; with `disc-sleep` or `list-sleep`, the discovery or
/// the listing outlasts its time; with `list-fail`, the listing fails.
struct Doors {
    root: PathBuf,
    outside: PathBuf,
    home: PathBuf,
    state: PathBuf,
    bin: PathBuf,
    canary: PathBuf,
    log: PathBuf,
    calls: PathBuf,
    real_path: String,
    _scratch: Scratch,
}

impl Doors {
    fn new(name: &str) -> Self {
        let scratch = Scratch::new(&format!("config-hooks-doors-{name}"));
        let base = std::fs::canonicalize(scratch.path()).unwrap();
        let (outside, home, state, bin) = (
            base.join("outside"),
            base.join("home"),
            base.join("state"),
            base.join("bin"),
        );
        for dir in [&outside, &home, &state, &bin] {
            std::fs::create_dir(dir).unwrap();
        }
        let root = base.join("repo");
        std::fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q"]);
        std::fs::write(root.join("a.rs"), "fn a() {}\n").unwrap();
        std::fs::write(root.join("t.txt"), "t\n").unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "-m", "first"]);
        std::fs::write(root.join("a.rs"), "fn a() {}\nfn b() {}\n").unwrap();
        git(&root, &["commit", "-q", "-am", "second"]);
        std::fs::write(outside.join("global"), "").unwrap();
        std::fs::write(outside.join("system"), "").unwrap();
        let log = outside.join("canary.log");
        let canary = outside.join("canary");
        program(
            &canary,
            &format!("#!/bin/sh\necho ran >> '{}'\n", log.display()),
        );
        let calls = base.join("calls.log");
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
printf '%s\n' "$*" >> '{calls}'
printf '%s\n' "${{GIT_CONFIG_PARAMETERS-unset}}" >> '{calls}.parameters'
case " $* " in
*" rev-parse --show-toplevel "*)
  if [ -f '{bin}/disc-once' ]; then
    rm -f '{bin}/disc-once'
    printf 'fatal: not a git repository (or any of the parent directories): .git\n' >&2
    exit 128
  fi
  [ -f '{bin}/disc-sleep' ] && exec sleep 60
  if [ -f '{bin}/disc-code' ]; then
    [ -f '{bin}/disc-out' ] && cat '{bin}/disc-out'
    cat '{bin}/disc-err' >&2
    exit "$(cat '{bin}/disc-code')"
  fi;;
*" config --list "*)
  [ -f '{bin}/garble' ] && {{ printf 'local'; exit 0; }}
  [ -f '{bin}/list-sleep' ] && exec sleep 60
  [ -f '{bin}/list-fail' ] && {{ echo 'fatal: the listing failed' >&2; exit 1; }};;
esac
exec '{real}' "$@"
"#,
            calls = calls.display(),
            bin = bin.display(),
            real = real.trim()
        );
        program(&bin.join("git"), &script);
        let version = git(&root, &["version"]);
        let minor = version
            .strip_prefix("git version 2.")
            .and_then(|rest| rest.split(['.', ' ']).next())
            .and_then(|minor| minor.parse::<u32>().ok());
        assert!(
            minor.is_some_and(|minor| minor == 55 || minor == 56),
            "this member needs an audited Git, 2.55 or 2.56 (configuration hooks with the event switch); found {version:?}"
        );
        Self {
            root,
            outside,
            home,
            state,
            bin,
            canary,
            log,
            calls,
            real_path,
            _scratch: scratch,
        }
    }

    /// The configuration environment of every run: the scratch's global and system files.
    fn config_env(&self) -> Vec<(String, String)> {
        vec![
            (
                "GIT_CONFIG_GLOBAL".to_owned(),
                self.outside.join("global").display().to_string(),
            ),
            (
                "GIT_CONFIG_SYSTEM".to_owned(),
                self.outside.join("system").display().to_string(),
            ),
            ("GIT_CONFIG_NOSYSTEM".to_owned(), "0".to_owned()),
        ]
    }

    fn touch(&self) {
        let path = self.root.join("t.txt");
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        let then = file.metadata().unwrap().modified().unwrap();
        file.set_modified(then + std::time::Duration::from_secs(7))
            .unwrap();
    }

    /// The canary's runs since the last look, cleared.
    fn runs(&self) -> usize {
        let runs = std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .count();
        let _ = std::fs::remove_file(&self.log);
        runs
    }

    /// The recorded calls since the last look (each call's arguments), cleared.
    fn calls(&self) -> Vec<String> {
        let text = std::fs::read_to_string(&self.calls).unwrap_or_default();
        let _ = std::fs::remove_file(&self.calls);
        text.lines().map(str::to_owned).collect()
    }

    /// `GIT_CONFIG_PARAMETERS` as each recorded call saw it (`unset` where it was not set), since
    /// the last look, cleared.
    fn parameters(&self) -> Vec<String> {
        let path = self.calls.with_extension("log.parameters");
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let _ = std::fs::remove_file(&path);
        text.lines().map(str::to_owned).collect()
    }

    /// Plain Git's working-tree `git diff` with the filesystem hooks off, in the same
    /// configuration environment and `extra`: the canary's runs (the positive control).
    fn plain_runs(&self, extra: &[(String, String)]) -> usize {
        self.touch();
        let _ = Command::new("git")
            .current_dir(&self.root)
            .envs(self.config_env())
            .envs(extra.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .args(["-c", "core.hooksPath=/dev/null", "diff", "--quiet", "HEAD"])
            .status()
            .unwrap();
        self.runs()
    }

    /// The product with `args` from the repository, the recording `git` first on `PATH`.
    fn product(&self, args: &[&str], extra: &[(String, String)]) -> Output {
        self.touch();
        self.product_in(&self.root, args, extra)
    }

    /// The product with `args` from `dir`, the recording `git` first on `PATH`.
    fn product_in(&self, dir: &Path, args: &[&str], extra: &[(String, String)]) -> Output {
        let _ = self.calls();
        Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .current_dir(dir)
            .env_clear()
            .env("HOME", &self.home)
            .env("XDG_STATE_HOME", &self.state)
            .env("PATH", format!("{}:{}", self.bin.display(), self.real_path))
            .envs(self.config_env())
            .envs(extra.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .unwrap()
    }

    /// The canary hook for `post-index-change`, as configuration text.
    fn hook_text(&self, name: &str) -> String {
        format!(
            "[hook \"{name}\"]\n\tcommand = {}\n\tevent = post-index-change\n",
            self.canary.display()
        )
    }

    /// Define the canary hook in `source`; the environment the source needs.
    fn plant(&self, source: &str) -> Vec<(String, String)> {
        let include = |file: &str, name: &str| {
            let inc = self.outside.join(file);
            std::fs::write(&inc, self.hook_text(name)).unwrap();
            format!("[include]\n\tpath = {}\n", inc.display())
        };
        let include_if = |file: &str, name: &str| {
            let inc = self.outside.join(file);
            std::fs::write(&inc, self.hook_text(name)).unwrap();
            format!(
                "[includeIf \"gitdir:{}/\"]\n\tpath = {}\n",
                self.root.display(),
                inc.display()
            )
        };
        let local = self.root.join(".git/config");
        let (global, system) = (self.outside.join("global"), self.outside.join("system"));
        match source {
            "local" => append(&local, &self.hook_text("local-hook")),
            "worktree" => {
                git(&self.root, &["config", "extensions.worktreeConfig", "true"]);
                append(
                    &self.root.join(".git/config.worktree"),
                    &self.hook_text("wt-hook"),
                );
            }
            "local include" => append(&local, &include("local.inc", "inc.hook")),
            "local includeIf" => append(&local, &include_if("local-if.inc", "Inc.If.Hook")),
            "global" => std::fs::write(&global, self.hook_text("g")).unwrap(),
            "global include" => std::fs::write(&global, include("global.inc", "gi")).unwrap(),
            "global includeIf" => {
                std::fs::write(&global, include_if("global-if.inc", "gif")).unwrap();
            }
            "system" => std::fs::write(&system, self.hook_text("s")).unwrap(),
            "system include" => std::fs::write(&system, include("system.inc", "si")).unwrap(),
            "GIT_CONFIG_COUNT" => {
                return vec![
                    ("GIT_CONFIG_COUNT".to_owned(), "2".to_owned()),
                    (
                        "GIT_CONFIG_KEY_0".to_owned(),
                        "hook.count.command".to_owned(),
                    ),
                    (
                        "GIT_CONFIG_VALUE_0".to_owned(),
                        self.canary.display().to_string(),
                    ),
                    ("GIT_CONFIG_KEY_1".to_owned(), "hook.count.event".to_owned()),
                    (
                        "GIT_CONFIG_VALUE_1".to_owned(),
                        "post-index-change".to_owned(),
                    ),
                ];
            }
            "GIT_CONFIG_PARAMETERS" => {
                return vec![(
                    "GIT_CONFIG_PARAMETERS".to_owned(),
                    format!(
                        "'hook.params.command'='{}' 'hook.params.event'='post-index-change'",
                        self.canary.display()
                    ),
                )];
            }
            other => panic!("no source {other}"),
        }
        Vec::new()
    }

    /// Back to no hook in any file.
    fn unplant(&self, config: &[u8]) {
        std::fs::write(self.root.join(".git/config"), config).unwrap();
        let _ = std::fs::remove_file(self.root.join(".git/config.worktree"));
        std::fs::write(self.outside.join("global"), "").unwrap();
        std::fs::write(self.outside.join("system"), "").unwrap();
    }
}

fn append(path: &Path, text: &str) {
    use std::io::Write as _;
    std::fs::File::options()
        .append(true)
        .create(true)
        .open(path)
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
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

/// The ten effective sources, refused; the one inherited source, `GIT_CONFIG_PARAMETERS`, is
/// neutralized before Git starts (lane CFGHOOK, commit 2) and is its own cell.
const EFFECTIVE: [&str; 10] = [
    "local",
    "worktree",
    "local include",
    "local includeIf",
    "global",
    "global include",
    "global includeIf",
    "system",
    "system include",
    "GIT_CONFIG_COUNT",
];

/// The commands a door must not have started before its listing refused: the range, the ledger's
/// commits, the policy and the commit (by name).
const CONSUMING: [&str; 5] = ["merge-base", "rev-list", "ls-tree", "cat-file", "show"];

/// The structure of a door's calls with no hook: `git version` first; a listing, and before the
/// first only the discovery (`rev-parse`, and `git version`); and every call that can run a hook (by
/// `deep_diff_forge_core::git::able_to_run_a_hook`) with the listing right before and right after
/// it. `door` names it in the failure.
fn one_door_listing(door: &str, calls: &[String]) {
    let names: Vec<String> = calls.iter().map(|call| subcommand(call)).collect();
    assert_eq!(
        names.first().map(String::as_str),
        Some("version"),
        "{door}: the first Git was not `git version`: {names:?}"
    );
    let first = calls
        .iter()
        .position(|call| is_listing(call))
        .unwrap_or_else(|| panic!("{door}: no door listing: {names:?}"));
    for name in &names[..first] {
        assert!(
            name == "version" || name == "rev-parse",
            "{door}: `{name}` ran before the door listing: {names:?}"
        );
    }
    for (at, call) in calls.iter().enumerate() {
        let args: Vec<&str> = call.split(' ').collect();
        if !deep_diff_forge_core::git::able_to_run_a_hook(&args) {
            continue;
        }
        assert!(
            at > 0 && is_listing(&calls[at - 1]),
            "{door}: no listing right before {}: {names:?}",
            names[at]
        );
        assert!(
            calls.get(at + 1).is_some_and(|next| is_listing(next)),
            "{door}: no listing right after {}: {names:?}",
            names[at]
        );
    }
}

/// Vesper's answer 4, item 1, the member and plant 1, over ten effective sources refused plus one
/// inherited source neutralized before Git starts: for each of the ten sources that define a hook
/// Git honours, `agent verify-branch` takes the door listing and refuses (exit 3, no document, the
/// hold's words) before `merge-base`, `rev-list` or the ledger, and the canary does not run; the
/// same cell's plain Git runs it. The inherited `GIT_CONFIG_PARAMETERS` (Vesper's answer 6,
/// section 2: "ACCEPT. Do not refuse merely because `GIT_CONFIG_PARAMETERS` is present."): plain Git
/// with the variable runs the canary; verify-branch removes it from every Git child's final
/// environment (by the recording `git`), starts no hook, and answers byte for byte as the
/// no-variable control (exit code, stdout, stderr). With no hook the door answers (exit 7, `no_record`: no
/// ledger) with exactly one door listing and no listing around the commands classed as unable.
#[test]
fn verify_branch_lists_the_configuration_once_before_the_range_and_refuses_a_hook() {
    let d = Doors::new("verify");
    let config = std::fs::read(d.root.join(".git/config")).unwrap();
    let verify =
        |extra: &[(String, String)]| d.product(&["agent", "verify-branch", "HEAD~1..HEAD"], extra);
    let control = verify(&[]);
    let control_calls = d.calls();
    assert_eq!(
        control.status.code(),
        Some(7),
        "(control) {}",
        String::from_utf8_lossy(&control.stderr)
    );
    assert!(
        String::from_utf8_lossy(&control.stdout).contains("no_record"),
        "(control) {}",
        String::from_utf8_lossy(&control.stdout)
    );
    assert_eq!(d.runs(), 0, "(control) a canary ran with no hook");
    for source in EFFECTIVE {
        let extra = d.plant(source);
        assert_eq!(
            d.plain_runs(&extra),
            1,
            "(control) {source}: plain Git did not run the configuration hook"
        );
        let out = verify(&extra);
        let calls = d.calls();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.code() == Some(3) && out.stdout.is_empty(),
            "{source}: verify-branch answered while an effective configuration hook was defined: exit {:?}, {}{said}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout)
        );
        assert!(
            said.starts_with("error: verify-branch verified nothing: HOLD: "),
            "{source}: the words: {said}"
        );
        let names: Vec<String> = calls.iter().map(|c| subcommand(c)).collect();
        for consuming in CONSUMING {
            assert!(
                !names.iter().any(|n| n == consuming),
                "{source}: `{consuming}` ran before the refusal: {names:?}"
            );
        }
        assert_eq!(d.runs(), 0, "{source}: the configuration hook ran");
        d.unplant(&config);
    }
    let extra = d.plant("GIT_CONFIG_PARAMETERS");
    assert_eq!(
        d.plain_runs(&extra),
        1,
        "(control) GIT_CONFIG_PARAMETERS: plain Git did not run the configuration hook"
    );
    let _ = d.parameters();
    let out = verify(&extra);
    let calls = d.calls();
    let parameters = d.parameters();
    assert!(
        !calls.is_empty() && parameters.len() == calls.len(),
        "(control) GIT_CONFIG_PARAMETERS: the recording saw {} calls and {} environments",
        calls.len(),
        parameters.len()
    );
    assert_eq!(
        (out.status.code(), &out.stdout, &out.stderr),
        (control.status.code(), &control.stdout, &control.stderr),
        "GIT_CONFIG_PARAMETERS: not the answer with no hook ({})",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        parameters.iter().all(|seen| seen == "unset"),
        "GIT_CONFIG_PARAMETERS reached a Git of verify-branch: {parameters:?}"
    );
    assert_eq!(
        d.runs(),
        0,
        "GIT_CONFIG_PARAMETERS: the configuration hook ran"
    );
    // the structure with no hook (after the cells: a plant fails on its own assertion)
    let names: Vec<String> = control_calls.iter().map(|c| subcommand(c)).collect();
    assert!(
        names.iter().any(|n| n == "merge-base") && names.iter().any(|n| n == "rev-list"),
        "(control) the door read no range: {names:?}"
    );
    one_door_listing("verify-branch", &control_calls);
    assert_eq!(
        control_calls.iter().filter(|c| is_listing(c)).count(),
        1,
        "verify-branch: not exactly one door listing: {names:?}"
    );
}

/// Vesper's answer 4, item 1: a listing that is not in Git's form, or over the listing's budget,
/// refuses `agent verify-branch` (exit 3, no document) and is never read as clear.
#[test]
fn verify_branch_refuses_a_listing_it_cannot_read() {
    let d = Doors::new("verify-unreadable");
    std::fs::write(d.bin.join("garble"), "").unwrap();
    let out = d.product(&["agent", "verify-branch", "HEAD~1..HEAD"], &[]);
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.code() == Some(3) && out.stdout.is_empty(),
        "a listing not in Git's form was read as clear: exit {:?}, {said}",
        out.status.code()
    );
    assert!(
        said.starts_with("error: verify-branch verified nothing: HOLD: "),
        "malformed: {said}"
    );
    std::fs::remove_file(d.bin.join("garble")).unwrap();
    // over the budget of the listing: names of more than 1 MiB in the repository's own file
    let mut big = String::from("[ddfprobe]\n");
    for n in 0..40_000 {
        let _ = writeln!(big, "\tkey{n:05}withaname0123456789abcdef = 1");
    }
    append(&d.root.join(".git/config"), &big);
    let out = d.product(&["agent", "verify-branch", "HEAD~1..HEAD"], &[]);
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.code() == Some(3) && out.stdout.is_empty(),
        "a listing over its budget was read as clear: exit {:?}, {said}",
        out.status.code()
    );
    assert!(
        said.starts_with("error: verify-branch verified nothing: "),
        "over the budget: {said}"
    );
    let names: Vec<String> = d.calls().iter().map(|c| subcommand(c)).collect();
    for consuming in CONSUMING {
        assert!(
            !names.iter().any(|n| n == consuming),
            "over the budget: `{consuming}` ran before the refusal: {names:?}"
        );
    }
}

/// Vesper's answer 4, item 1 (every answer-producing repository door): `agent doctor --gate` and
/// `agent policy-accept` read the repository with commands classed as unable to run a hook
/// (`rev-parse`, and for the gate `ls-tree` and `cat-file` of the policy) before any listing until
/// this lane. Each takes the door
/// listing first: with no hook, `git version` and the discovery only before it; with a hook in the
/// repository's own file, exit 3 and the door's words before any of those commands, and the canary
/// does not run.
#[test]
fn doctor_gate_and_policy_accept_list_the_configuration_before_the_policy() {
    let d = Doors::new("gate-accept");
    let doors: [(&str, &[&str], &str); 2] = [
        (
            "agent doctor --gate",
            &["agent", "doctor", "--gate"],
            "error: agent doctor --gate could not complete its repository checks: HOLD: ",
        ),
        (
            "agent policy-accept",
            &["agent", "policy-accept", "--commit", "HEAD"],
            "error: policy-accept accepted nothing: HOLD: ",
        ),
    ];
    // a committed policy, so both doors read it
    std::fs::write(d.root.join("warden.toml"), "schema = 1\n").unwrap();
    git(&d.root, &["add", "warden.toml"]);
    git(&d.root, &["commit", "-q", "-m", "policy"]);
    let config = std::fs::read(d.root.join(".git/config")).unwrap();
    let controls: Vec<(&str, Vec<String>, String)> = doors
        .iter()
        .map(|(door, args, _)| {
            let out = d.product(args, &[]);
            let said = String::from_utf8_lossy(&out.stderr).into_owned();
            (*door, d.calls(), said)
        })
        .collect();
    assert_eq!(d.runs(), 0, "(control) a canary ran with no hook");
    let extra = d.plant("local");
    assert_eq!(
        d.plain_runs(&extra),
        1,
        "(control) plain Git did not run the hook"
    );
    for (door, args, words) in doors {
        let out = d.product(args, &extra);
        let calls = d.calls();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.code() == Some(3) && said.starts_with(words),
            "{door} answered while an effective configuration hook was defined: exit {:?}, {said}",
            out.status.code()
        );
        let names: Vec<String> = calls.iter().map(|c| subcommand(c)).collect();
        for consuming in CONSUMING {
            assert!(
                !names.iter().any(|n| n == consuming),
                "{door}: `{consuming}` ran before the refusal: {names:?}"
            );
        }
        assert_eq!(d.runs(), 0, "{door}: the configuration hook ran");
    }
    std::fs::write(d.root.join(".git/config"), &config).unwrap();
    // the structure with no hook (after the cells: a plant fails on its own assertion)
    // (the gate reads the policy with Git after its listing; policy-accept, which since the one
    // discovery of Vesper's answer 5 asks Git nothing more before it, reads the project's ledger
    // and refuses for it, a project no hook has recorded)
    for (door, calls, said) in &controls {
        let names: Vec<String> = calls.iter().map(|c| subcommand(c)).collect();
        let listed = calls.iter().position(|call| is_listing(call));
        if *door == "agent policy-accept" {
            assert!(
                listed.is_some() && said.contains("ledger has no record of the project"),
                "(control) {door} read no ledger after its listing: {names:?}, {said}"
            );
        } else {
            assert!(
                listed.is_some_and(|at| at + 1 < calls.len()),
                "(control) {door} ran no Git after its listing: {names:?}"
            );
        }
        one_door_listing(door, calls);
    }
}

/// The three doors, each with its arguments and its refusal's words.
const THREE: [(&str, &[&str], &str); 3] = [
    (
        "agent verify-branch",
        &["agent", "verify-branch", "HEAD~1..HEAD"],
        "error: verify-branch verified nothing: ",
    ),
    (
        "agent doctor --gate",
        &["agent", "doctor", "--gate", "--json"],
        "error: agent doctor --gate could not complete its repository checks: ",
    ),
    (
        "agent policy-accept",
        &["agent", "policy-accept", "--commit", "HEAD"],
        "error: policy-accept accepted nothing: ",
    ),
];

/// Whether a recorded call is the door's repository discovery.
fn is_discovery(args: &str) -> bool {
    args.ends_with("rev-parse --show-toplevel --absolute-git-dir --git-common-dir")
}

/// After a discovery that found no repository or was refused: besides `git version`, the door
/// started no Git but the discovery (no listing, no second discovery that went on, no command that
/// reads the range, the ledger's commits, the policy or the commit), and exactly one discovery.
fn nothing_after_the_discovery(case: &str, door: &str, calls: &[String]) {
    let names: Vec<String> = calls.iter().map(|call| subcommand(call)).collect();
    assert!(
        calls
            .iter()
            .all(|call| is_discovery(call) || subcommand(call) == "version"),
        "{case}: no repository data was read after the failed door discovery: {door} ran {names:?}"
    );
    assert_eq!(
        calls.iter().filter(|call| is_discovery(call)).count(),
        1,
        "{case}: {door} did not start exactly one discovery: {names:?}"
    );
}

/// The `repository` check of `agent doctor --gate --json`: whether it passed, and its words.
fn repository_check(stdout: &[u8]) -> (bool, String) {
    let doc: serde_json::Value = serde_json::from_slice(stdout)
        .unwrap_or_else(|e| panic!("doctor --json: {e}: {}", String::from_utf8_lossy(stdout)));
    let check = doc["checks"]
        .as_array()
        .and_then(|checks| checks.iter().find(|c| c["name"] == "repository"))
        .unwrap_or_else(|| panic!("no repository check: {doc}"));
    (
        check["ok"] == true,
        check["detail"].as_str().unwrap_or_default().to_owned(),
    )
}

/// Vesper's answer 6, section 2 (and answer 5 (a)), the places Git accepts as none: a plain
/// directory, an empty `.git/` and a repository whose `objects` is gone are `NoRepositoryAccepted`
/// under the admitted Git: each door starts exactly one discovery and no listing, no later Git,
/// no read of the range, the ledger, the policy or the commit, and writes nothing; each keeps its
/// ordinary outside-repository outcome (verify-branch exit 7 with the document's reason,
/// doctor --gate a failed repository check, policy-accept exit 3), and the three places answer
/// alike.
#[test]
fn a_place_git_accepts_as_no_repository_reads_nothing_at_any_door() {
    let d = Doors::new("no-repository");
    let base = d.root.parent().unwrap().to_path_buf();
    let plain = base.join("plain");
    let empty = base.join("empty-dot-git");
    let gone = base.join("objects-gone");
    std::fs::create_dir(&plain).unwrap();
    std::fs::create_dir_all(empty.join(".git")).unwrap();
    std::fs::create_dir(&gone).unwrap();
    git(&gone, &["init", "-q"]);
    std::fs::remove_dir_all(gone.join(".git/objects")).unwrap();
    let mut first: Vec<(Option<i32>, String, String)> = Vec::new();
    for (case, dir) in [
        ("a plain directory", &plain),
        ("an empty .git", &empty),
        ("a repository without objects", &gone),
    ] {
        let said = Command::new("git")
            .current_dir(dir)
            .env("LC_ALL", "C")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["rev-parse", "--show-toplevel"])
            .output()
            .unwrap();
        assert_eq!(
            said.status.code(),
            Some(128),
            "(control) {case}: plain Git found a repository: {}",
            String::from_utf8_lossy(&said.stdout)
        );
        for (at, (door, args, _)) in THREE.into_iter().enumerate() {
            let out = d.product_in(dir, args, &[]);
            let calls = d.calls();
            nothing_after_the_discovery(case, door, &calls);
            let (stdout, stderr) = (
                String::from_utf8_lossy(&out.stdout).into_owned(),
                String::from_utf8_lossy(&out.stderr).into_owned(),
            );
            match door {
                "agent verify-branch" => assert!(
                    out.status.code() == Some(7) && stdout.contains("is not in a Git repository"),
                    "{case}: {door} lost its ordinary outcome: exit {:?}, {stdout}{stderr}",
                    out.status.code()
                ),
                "agent doctor --gate" => {
                    let (ok, words) = repository_check(&out.stdout);
                    assert!(
                        !ok && words == "this directory is not in a Git repository",
                        "{case}: {door} lost its ordinary outcome: {words}"
                    );
                }
                _ => assert!(
                    out.status.code() == Some(3) && stderr.contains("is not in a Git repository"),
                    "{case}: {door} lost its ordinary outcome: exit {:?}, {stderr}",
                    out.status.code()
                ),
            }
            assert!(
                !dir.join(".git/deep-diff-forge").exists(),
                "{case}: {door} wrote into the place"
            );
            // the three places answer alike, but for the directory's name
            let shown = dir.display().to_string();
            let outcome = (
                out.status.code(),
                stdout.replace(&shown, "DIR"),
                stderr.replace(&shown, "DIR"),
            );
            match first.get(at) {
                None => first.push(outcome),
                Some(plain) => assert_eq!(
                    &outcome, plain,
                    "{case}: {door} did not answer as in a plain directory"
                ),
            }
        }
        assert_eq!(d.runs(), 0, "{case}: a canary ran");
    }
}

/// Vesper's answer 6, section 2, the forbidden second discovery: a stand-in whose first
/// discovery answers Git's plain no-repository message and whose every later discovery is real
/// Git in a repository with a committed policy and a canary in its configuration. Each door
/// starts the discovery exactly once and reads nothing of that repository (by the recording
/// `git` and by its words). The plant that adds a second discovery or fallback fails here.
#[test]
fn a_door_never_asks_again_after_its_discovery_found_no_repository() {
    let d = Doors::new("second-discovery");
    std::fs::write(d.root.join("warden.toml"), "# CANARY-POLICY\nschema = 1\n").unwrap();
    git(&d.root, &["add", "warden.toml"]);
    git(&d.root, &["commit", "-q", "-m", "policy"]);
    append(
        &d.root.join(".git/config"),
        "[ddfcanary]\n\tword = CANARY-CONFIG\n",
    );
    for (door, args, _) in THREE {
        std::fs::write(d.bin.join("disc-once"), "").unwrap();
        let out = d.product(args, &[]);
        let calls = d.calls();
        assert!(
            !d.bin.join("disc-once").exists(),
            "(control) {door}: the stand-in's first discovery was not asked"
        );
        nothing_after_the_discovery("the stand-in's no-repository answer", door, &calls);
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            !said.contains("CANARY") && !d.root.join(".git/deep-diff-forge").exists(),
            "{door}: no repository data was read after the failed door discovery: {said}"
        );
    }
}

/// A stand-in discovery's standard output, standard error and status; `None`: real Git.
type StandIn<'a> = Option<(&'a [u8], &'a [u8], &'a str)>;

/// Vesper's answers 5 (a) and 6, section 2, the refused discoveries at the doors: a garbage
/// gitfile (real Git), dubious ownership, an arbitrary exit-128 fatal, the plain message with a
/// suffix byte, the plain message with a byte on the standard output, and output not in the
/// discovery's form with a control byte (a stand-in each) are refused: `verify-branch` and
/// `policy-accept` exit 3 with their words and nothing on the standard output, `doctor --gate`
/// reports a failed, display-safe repository check and runs no repository-dependent check; and
/// none starts any Git after its one discovery.
#[test]
fn a_refused_discovery_reads_nothing_and_never_reads_as_no_repository() {
    let d = Doors::new("refused-discovery");
    let gitfile = d.root.parent().unwrap().join("garbage-gitfile");
    std::fs::create_dir(&gitfile).unwrap();
    std::fs::write(gitfile.join(".git"), "garbage\n").unwrap();
    let stand_ins: [(&str, &[u8], &[u8], &str); 5] = [
        (
            "dubious ownership",
            b"",
            b"fatal: detected dubious ownership in repository at '/r'\n",
            "128",
        ),
        ("an arbitrary exit-128 fatal", b"", b"fatal: boom\n", "128"),
        (
            "the plain message with a suffix byte",
            b"",
            b"fatal: not a git repository (or any of the parent directories): .git\nx",
            "128",
        ),
        (
            "the plain message with a byte on the standard output",
            b"x",
            b"fatal: not a git repository (or any of the parent directories): .git\n",
            "128",
        ),
        (
            "output not in the discovery's form, with a control byte",
            b"/r\x1b[2J\n",
            b"",
            "0",
        ),
    ];
    let mut cases: Vec<(&str, StandIn<'_>)> = vec![("a garbage gitfile", None)];
    cases.extend(
        stand_ins
            .iter()
            .map(|(case, out, err, code)| (*case, Some((*out, *err, *code)))),
    );
    for (case, stand_in) in cases {
        let dir = match stand_in {
            None => &gitfile,
            Some((out, err, code)) => {
                std::fs::write(d.bin.join("disc-out"), out).unwrap();
                std::fs::write(d.bin.join("disc-err"), err).unwrap();
                std::fs::write(d.bin.join("disc-code"), code).unwrap();
                &d.root
            }
        };
        for (door, args, words) in THREE {
            let out = d.product_in(dir, args, &[]);
            let calls = d.calls();
            let said = String::from_utf8_lossy(&out.stderr).into_owned();
            if door == "agent doctor --gate" {
                let (ok, detail) = repository_check(&out.stdout);
                assert!(
                    !ok && detail.starts_with("Git could not say which repository"),
                    "{case}: {door} did not report a failed discovery: {detail}"
                );
                assert!(
                    !out.stdout.iter().any(|b| *b < 0x20 && *b != b'\n'),
                    "{case}: {door} wrote a control byte"
                );
            } else {
                assert!(
                    out.status.code() == Some(3)
                        && out.stdout.is_empty()
                        && said.starts_with(words),
                    "{case}: {door} did not refuse: exit {:?}, {said}",
                    out.status.code()
                );
            }
            nothing_after_the_discovery(case, door, &calls);
            assert!(
                !dir.join(".git/deep-diff-forge").exists(),
                "{case}: {door} wrote into the place"
            );
        }
        for file in ["disc-out", "disc-err", "disc-code"] {
            let _ = std::fs::remove_file(d.bin.join(file));
        }
    }
}

/// Vesper's answer 5 (a) and (b): a discovery that outlasts its time, and a configuration listing
/// that fails or outlasts its time after a discovery that found the repository, are refused at
/// every door with exit 3 and its words (`doctor --gate` too: a timeout or a failed listing keeps
/// its bounded refusal), and no Git reads the range, the ledger, the policy or the commit. The
/// six runs are side by side, each in its own scratch: two of them wait out the door's bound.
#[test]
fn a_late_discovery_or_a_failed_listing_refuses_at_every_door() {
    let runs: Vec<_> = THREE
        .into_iter()
        .flat_map(|door| {
            [
                (door, "disc-sleep"),
                (door, "list-sleep"),
                (door, "list-fail"),
            ]
        })
        .enumerate()
        .map(|(n, ((door, args, words), mode))| {
            std::thread::spawn(move || {
                let d = Doors::new(&format!("late-{n}"));
                std::fs::write(d.bin.join(mode), "").unwrap();
                let out = d.product(args, &[]);
                let calls = d.calls();
                let said = String::from_utf8_lossy(&out.stderr).into_owned();
                assert!(
                    out.status.code() == Some(3) && said.starts_with(words),
                    "{mode}: {door} did not refuse: exit {:?}, {said}",
                    out.status.code()
                );
                let names: Vec<String> = calls.iter().map(|c| subcommand(c)).collect();
                for consuming in CONSUMING {
                    assert!(
                        !names.iter().any(|name| name == consuming),
                        "{mode}: {door}: `{consuming}` ran: {names:?}"
                    );
                }
            })
        })
        .collect();
    for run in runs {
        run.join().unwrap();
    }
}
