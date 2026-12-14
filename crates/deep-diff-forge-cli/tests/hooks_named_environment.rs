//! Lane HOOKS-ENV (register KI-365, ruling 0 of the lane): the hooks start their own Git from a
//! cleared environment with a named list (`deep_diff_forge_core::git::HOOKS_KEPT`, the loader's
//! `LD_`/`DYLD_` names, the caller's `GIT_CONFIG_COUNT` set when well formed) and what the product
//! sets itself. Before, their Git inherited the hook's whole environment less a list of names
//! (`ENV_REMOVED`), and an inherited variable outside it could stop the hook before its judge
//! (measured on `5960786e`: `GIT_CONFIG_COUNT=1` with no key, a malformed `GIT_CONFIG_PARAMETERS`,
//! `GIT_GLOB_PATHSPECS=1` with `GIT_NOGLOB_PATHSPECS=1`, `GIT_ALLOC_LIMIT=1`) or make it write a
//! trace of its arguments and the scratch's paths into a file the variable named (`GIT_TRACE`,
//! `GIT_TRACE2_EVENT`).
//!
//! A `git` first on `PATH` records, for every call the hooks make, the names of its environment
//! and the value of `GIT_CONFIG_KEY_0`, then runs the real Git; a stand-in judge keeps the patch it
//! is given. The members compare each answer with the control's (the same probe, no variable set).
#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives git, the binary and temp directories"
)]

use deep_diff_forge_testkit::Scratch;
use serde_json::json;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const ISOLATE: [(&str, &str); 2] = [
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
];

/// Every `GIT_*` name of Git 2.56.1's `environment.h` (copied from its source; 35 names).
const ENVIRONMENT_H: [&str; 35] = [
    "GIT_ADVICE",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_ATTR_SOURCE",
    "GIT_CEILING_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_CONFIG",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_PARAMETERS",
    "GIT_DIR",
    "GIT_EXEC_PATH",
    "GIT_GLOB_PATHSPECS",
    "GIT_GRAFT_FILE",
    "GIT_ICASE_PATHSPECS",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_LITERAL_PATHSPECS",
    "GIT_NAMESPACE",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_NO_LAZY_FETCH",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_NOTES_DISPLAY_REF",
    "GIT_NOTES_REF",
    "GIT_NOTES_REWRITE_MODE",
    "GIT_NOTES_REWRITE_REF",
    "GIT_OBJECT_DIRECTORY",
    "GIT_OPTIONAL_LOCKS",
    "GIT_PREFIX",
    "GIT_PROTOCOL",
    "GIT_QUARANTINE_PATH",
    "GIT_REFERENCE_BACKEND",
    "GIT_REPLACE_REF_BASE",
    "GIT_SHALLOW_FILE",
    "GIT_TEMPLATE_DIR",
    "GIT_TEXTDOMAINDIR",
    "GIT_WORK_TREE",
];

/// Names the product itself sets on some of the hooks' Git calls (so a recorded call may carry
/// them whatever the hook inherited): they are not looked for as having reached the hooks' Git.
const SET_BY_THE_PRODUCT: [&str; 11] = [
    "GIT_CEILING_DIRECTORIES",
    "GIT_NO_LAZY_FETCH",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_GRAFT_FILE",
    "GIT_ATTR_NOSYSTEM",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_PARAMETERS",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_FLUSH",
    "LC_ALL",
];

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(root)
        .envs(ISOLATE)
        .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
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

/// A repository with a committed policy, a second commit, a tracked change and an untracked
/// file; a home; a directory outside; the recording `git`; a stand-in judge.
struct Probe {
    base: PathBuf,
    root: PathBuf,
    home: PathBuf,
    outside: PathBuf,
    bin: PathBuf,
    log: PathBuf,
    judge: PathBuf,
    copy: PathBuf,
    _scratch: Scratch,
}

/// One recorded Git call: the names of its environment and its `GIT_CONFIG_KEY_0`.
struct Call {
    names: Vec<String>,
    key0: String,
}

impl Probe {
    fn new(name: &str) -> Self {
        let scratch = Scratch::new(&format!("hooks-named-env-{name}"));
        let base = std::fs::canonicalize(scratch.path()).unwrap();
        let (root, home, outside, bin) = (
            base.join("repo"),
            base.join("home"),
            base.join("outside"),
            base.join("bin"),
        );
        for dir in [&root, &home, &outside, &bin] {
            std::fs::create_dir(dir).unwrap();
        }
        git(&root, &["init", "-q"]);
        std::fs::write(root.join("warden.toml"), "# policy\n").unwrap();
        std::fs::write(root.join("a.rs"), "fn a() {}\n").unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "-m", "first"]);
        std::fs::write(root.join("a.rs"), "fn a() {}\nfn b() {}\n").unwrap();
        git(&root, &["commit", "-q", "-am", "second"]);
        std::fs::write(root.join("a.rs"), "fn a() {}\nfn b() {}\nfn c() {}\n").unwrap();
        std::fs::write(root.join("h.rs"), "fn h() {}\n").unwrap();
        let real = String::from_utf8(
            Command::new("sh")
                .args(["-c", "command -v git"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        let log = base.join("calls.log");
        program(
            &bin.join("git"),
            &format!(
                "#!/bin/sh\n{{ printf 'KEY0=%s NAMES' \"${{GIT_CONFIG_KEY_0-unset}}\"; awk 'BEGIN {{ for (k in ENVIRON) printf \" %s\", k }}'; printf '\\n'; }} >> '{log}'\nexec '{real}' \"$@\"\n",
                log = log.display(),
                real = real.trim()
            ),
        );
        let (judge, copy) = (base.join("judge"), base.join("patch-copy"));
        program(
            &judge,
            &format!(
                "#!/bin/sh\nif [ \"$1\" = check ] && [ \"$2\" = --help ]; then exit 0; fi\nwhile [ $# -gt 0 ]; do if [ \"$1\" = --patch ]; then cat \"$2\" >> '{}'; fi; shift; done\nexit 3\n",
                copy.display()
            ),
        );
        Self {
            base,
            root,
            home,
            outside,
            bin,
            log,
            judge,
            copy,
            _scratch: scratch,
        }
    }

    /// This binary with `args` and `stdin`, from the repository, `extra` in its environment:
    /// what it printed on standard output, and the patches the judge was given since.
    fn run(&self, args: &[&str], stdin: &str, extra: &[(&str, &str)]) -> (String, String) {
        let out = self.output(args, stdin, extra);
        (
            String::from_utf8_lossy(&out.stdout).into_owned(),
            std::fs::read_to_string(&self.copy).unwrap_or_default(),
        )
    }

    /// [`Self::run`]'s process, its standard output and error both kept.
    fn output(&self, args: &[&str], stdin: &str, extra: &[(&str, &str)]) -> std::process::Output {
        let _ = std::fs::remove_file(&self.copy);
        let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .current_dir(&self.root)
            .envs(ISOLATE)
            .env("HOME", &self.home)
            .env(
                "PATH",
                format!("{}:{}", self.bin.display(), std::env::var("PATH").unwrap()),
            )
            .env_remove("XDG_STATE_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("CLAUDE_PROJECT_DIR")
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
            .write_all(stdin.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    /// `agent check` with the stand-in judge: what it said and the patch the judge was given.
    fn check(&self, extra: &[(&str, &str)]) -> (String, String) {
        self.run(
            &["agent", "check", "--judge", self.judge.to_str().unwrap()],
            "",
            extra,
        )
    }

    /// Every recorded call, read and cleared.
    fn calls(&self) -> Vec<Call> {
        let text = std::fs::read_to_string(&self.log).unwrap_or_default();
        let _ = std::fs::remove_file(&self.log);
        text.lines()
            .filter_map(|line| {
                let rest = line.strip_prefix("KEY0=")?;
                let (key0, names) = rest.split_once(" NAMES")?;
                Some(Call {
                    names: names.split_whitespace().map(str::to_owned).collect(),
                    key0: key0.to_owned(),
                })
            })
            .collect()
    }

    /// The names of `hostile` that reached a recorded call (read and cleared), after the positive
    /// control: the hooks made Git calls through the recording `git`, each with `PATH` and `HOME`.
    fn reached(&self, hostile: &[&str], what: &str) -> Vec<String> {
        let calls = self.calls();
        assert!(
            !calls.is_empty()
                && calls
                    .iter()
                    .all(|call| call.names.iter().any(|n| n == "PATH")
                        && call.names.iter().any(|n| n == "HOME")),
            "(control) {what}: the hooks made no Git call through the recording git, or one \
             without PATH and HOME"
        );
        let mut reached: Vec<String> = calls
            .iter()
            .flat_map(|call| call.names.iter())
            .filter(|name| hostile.contains(&name.as_str()))
            .cloned()
            .collect();
        reached.sort();
        reached.dedup();
        reached
    }

    /// The generated hostile environment: every name of [`ENVIRONMENT_H`] that the hooks' Git does
    /// not keep (and not `GIT_CONFIG_COUNT`, held by its own member), each with a value that
    /// changed or stopped an answer on the base or points outside, and some names Git reads
    /// elsewhere.
    fn hostile(&self) -> Vec<(&'static str, String)> {
        let o = self.outside.display().to_string();
        std::fs::create_dir_all(self.outside.join("quarantine")).unwrap();
        std::fs::create_dir_all(self.outside.join("template/info")).unwrap();
        std::fs::write(self.outside.join("template/info/exclude"), "*\n").unwrap();
        std::fs::write(self.outside.join("cfg"), "").unwrap();
        let mut set: Vec<(&'static str, String)> = ENVIRONMENT_H
            .iter()
            .filter(|name| {
                !deep_diff_forge_core::git::HOOKS_KEPT.contains(name)
                    && **name != "GIT_CONFIG_COUNT"
            })
            .map(|name| {
                let value = match *name {
                    "GIT_REFERENCE_BACKEND" => "reftable".to_owned(),
                    "GIT_QUARANTINE_PATH" => format!("{o}/quarantine"),
                    "GIT_TEMPLATE_DIR" => format!("{o}/template"),
                    "GIT_CONFIG" | "GIT_GRAFT_FILE" | "GIT_SHALLOW_FILE" => format!("{o}/cfg"),
                    "GIT_CONFIG_PARAMETERS" | "GIT_NOTES_REWRITE_MODE" => "bogus".to_owned(),
                    "GIT_ATTR_SOURCE" => "HEAD".to_owned(),
                    "GIT_NO_LAZY_FETCH" | "GIT_NO_REPLACE_OBJECTS" | "GIT_IMPLICIT_WORK_TREE" => {
                        "0".to_owned()
                    }
                    "GIT_PREFIX" => "sub/".to_owned(),
                    "GIT_NAMESPACE" => "x".to_owned(),
                    "GIT_PROTOCOL" => "version=2".to_owned(),
                    "GIT_CEILING_DIRECTORIES" => o.clone(),
                    name if name.ends_with("_REF") => "refs/notes/x".to_owned(),
                    name if name.ends_with("PATHSPECS")
                        || name == "GIT_ADVICE"
                        || name == "GIT_OPTIONAL_LOCKS" =>
                    {
                        "1".to_owned()
                    }
                    _ => o.clone(),
                };
                (*name, value)
            })
            .collect();
        set.extend([
            ("GIT_ALLOC_LIMIT", "1".to_owned()),
            ("GIT_TRACE", format!("{o}/trace")),
            ("GIT_TRACE2_EVENT", format!("{o}/trace2")),
            ("GIT_DEFAULT_HASH", "sha256".to_owned()),
            ("GIT_INDEX_VERSION", "4".to_owned()),
            ("LANGUAGE", "de".to_owned()),
        ]);
        set
    }
}

/// Every name of `set` but the ones the product sets on some call itself.
fn looked_for<'a>(set: &'a [(&'static str, String)]) -> Vec<&'a str> {
    set.iter()
        .map(|(name, _)| *name)
        .filter(|name| !SET_BY_THE_PRODUCT.contains(name))
        .collect()
}

/// The generated member: every `GIT_*` name of Git 2.56.1's `environment.h` the hooks' Git does
/// not keep, set at once to a hostile value (with `GIT_ALLOC_LIMIT=1`, two trace files and three
/// more names Git reads elsewhere): `agent check`'s judge receives the control's patch byte for
/// byte, no such name reaches a Git call of the hooks, and no trace is written. On the base the
/// judge ran no time under this set.
#[test]
fn every_variable_outside_the_named_list_never_reaches_the_hooks_git() {
    let p = Probe::new("generated");
    let (said, control) = p.check(&[]);
    assert!(
        control.contains("h.rs") && control.contains("a.rs"),
        "(control) no patch reached the judge: {said}"
    );
    let _ = p.calls();
    let set = p.hostile();
    let extra: Vec<(&str, &str)> = set.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let (said, patch) = p.check(&extra);
    let reached = p.reached(&looked_for(&set), "generated");
    assert!(
        reached.is_empty(),
        "these inherited variables reached the hooks' Git: {reached:?}"
    );
    assert_eq!(
        patch, control,
        "under the generated set the judge did not receive the control's patch: {said}"
    );
    assert!(
        !p.outside.join("trace").exists() && !p.outside.join("trace2").exists(),
        "the hooks' Git wrote a trace into a file an inherited variable named"
    );
}

/// One member per inherited form that changed or stopped a hook on the base: KI-365's three
/// (`GIT_REFERENCE_BACKEND=reftable`, `GIT_QUARANTINE_PATH`, `GIT_ATTR_SOURCE=HEAD`), and the four
/// stated in 0.11.2 (`GIT_CONFIG_PARAMETERS` malformed, `GIT_GLOB_PATHSPECS=1` with
/// `GIT_NOGLOB_PATHSPECS=1`, `GIT_ALLOC_LIMIT=1`; `GIT_CONFIG_COUNT` has its own member) and the
/// trace: each alone, the judge receives the control's patch and the name reaches no call.
#[test]
fn each_measured_form_alone_leaves_the_judge_its_patch() {
    let p = Probe::new("forms");
    let (_, control) = p.check(&[]);
    assert!(control.contains("h.rs"), "(control) no patch");
    let _ = p.calls();
    let o = p.outside.display().to_string();
    std::fs::create_dir_all(p.outside.join("quarantine")).unwrap();
    let forms: Vec<Vec<(&str, String)>> = vec![
        vec![("GIT_REFERENCE_BACKEND", "reftable".to_owned())],
        vec![("GIT_QUARANTINE_PATH", format!("{o}/quarantine"))],
        vec![("GIT_ATTR_SOURCE", "HEAD".to_owned())],
        vec![("GIT_CONFIG_PARAMETERS", "bogus".to_owned())],
        vec![
            ("GIT_GLOB_PATHSPECS", "1".to_owned()),
            ("GIT_NOGLOB_PATHSPECS", "1".to_owned()),
        ],
        vec![("GIT_ALLOC_LIMIT", "1".to_owned())],
        vec![("GIT_TRACE", format!("{o}/trace"))],
    ];
    for form in &forms {
        let extra: Vec<(&str, &str)> = form.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let (said, patch) = p.check(&extra);
        let names: Vec<&str> = form
            .iter()
            .map(|(k, _)| *k)
            .filter(|name| !SET_BY_THE_PRODUCT.contains(name))
            .collect();
        let reached = p.reached(&names, &format!("{form:?}"));
        assert!(
            reached.is_empty(),
            "{form:?} reached the hooks' Git: {reached:?}"
        );
        assert_eq!(
            patch, control,
            "{form:?}: the judge did not receive the control's patch: {said}"
        );
    }
    assert!(
        !p.outside.join("trace").exists(),
        "the hooks' Git wrote a trace into the file GIT_TRACE named"
    );
}

/// Ruling 0 of lane HOOKS-ENV, row 4: the caller's `GIT_CONFIG_COUNT` with its pairs is the
/// operator's command-scope configuration, kept when well formed (here a key no Git reads,
/// recorded on the hooks' Git calls; the judge receives the control's patch), and refused by name
/// when not: the hook says which variable and what is wrong, starts no Git, and does not echo the
/// configuration key or its value.
#[test]
fn a_config_count_set_is_kept_when_well_formed_and_refused_by_name_when_not() {
    let p = Probe::new("config-count");
    let (_, control) = p.check(&[]);
    assert!(control.contains("h.rs"), "(control) no patch");
    let _ = p.calls();
    let well = [
        ("GIT_CONFIG_COUNT", "1"),
        ("GIT_CONFIG_KEY_0", "ddfprobe.kept"),
        ("GIT_CONFIG_VALUE_0", "yes"),
    ];
    let (said, patch) = p.check(&well);
    let calls = p.calls();
    assert!(
        calls.iter().any(|call| call.key0 == "ddfprobe.kept"),
        "a well-formed GIT_CONFIG_COUNT set did not reach the hooks' Git ({} calls): {said}",
        calls.len()
    );
    assert_eq!(
        patch, control,
        "a well-formed set changed the patch: {said}"
    );
    for (set, words) in [
        (
            vec![("GIT_CONFIG_COUNT", "1")],
            "GIT_CONFIG_COUNT=1 and GIT_CONFIG_KEY_0 is not set",
        ),
        (
            vec![("GIT_CONFIG_COUNT", "one")],
            "GIT_CONFIG_COUNT must contain unsigned decimal digits and fit the platform count",
        ),
        (
            vec![
                ("GIT_CONFIG_COUNT", "1"),
                ("GIT_CONFIG_KEY_0", "a.b"),
                ("GIT_CONFIG_VALUE_0", "secret-value"),
                ("GIT_CONFIG_KEY_1", "c.d"),
            ],
            "GIT_CONFIG_KEY_1 is set beside GIT_CONFIG_COUNT=1",
        ),
    ] {
        let (said, patch) = p.check(&set);
        let calls = p.calls();
        assert!(
            said.contains(words)
                && !said.contains("secret-value")
                && !said.contains("Git could not say which repository"),
            "{set:?}: the hook did not refuse by name, or named a Git it did not start: {said}"
        );
        assert!(
            patch.is_empty() && calls.is_empty(),
            "{set:?}: a Git or the judge was started on a malformed set ({} Git calls)",
            calls.len()
        );
    }
}

/// The merge's composition at the three doors (lane CARRY, the Claude reviewer's L2 on
/// `b4d3abf7`): `agent verify-branch`, `agent doctor --gate` and `agent policy-accept` take the
/// door that refuses a caller's `GIT_CONFIG_COUNT` set that is not well formed first, in its own
/// words (lane HOOKS-ENV's finding 5, carried onto the door by lane CARRY): with
/// `GIT_CONFIG_COUNT=1` and no key, each says which variable and what is wrong, never "Git could
/// not say which repository", and starts no Git. The control: each starts Git with no such set.
#[test]
fn the_three_doors_refuse_a_malformed_config_count_by_name_and_start_no_git() {
    let p = Probe::new("doors-count");
    let judge = p.judge.to_str().unwrap().to_owned();
    let doors: [(&str, Vec<&str>); 3] = [
        (
            "agent verify-branch",
            vec!["agent", "verify-branch", "HEAD~1..HEAD"],
        ),
        (
            "agent doctor --gate",
            vec!["agent", "doctor", "--gate", "--judge", &judge],
        ),
        (
            "agent policy-accept",
            vec![
                "agent",
                "policy-accept",
                "--commit",
                "HEAD",
                "--judge",
                &judge,
            ],
        ),
    ];
    for (what, args) in &doors {
        let _ = p.calls();
        let out = p.output(args, "", &[]);
        assert!(
            !p.calls().is_empty(),
            "(control) {what}: no Git started: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let out = p.output(args, "", &[("GIT_CONFIG_COUNT", "1")]);
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let calls = p.calls();
        assert!(
            said.contains("GIT_CONFIG_COUNT=1 and GIT_CONFIG_KEY_0 is not set")
                && !said.contains("Git could not say which repository"),
            "{what}: the door did not refuse the malformed set by name: {said}"
        );
        assert!(
            calls.is_empty(),
            "{what}: a Git was started on a malformed set ({} Git calls): {said}",
            calls.len()
        );
    }
}

/// What `said` says, comparable across two probes: the probe's own path written `<P>`, and every
/// line that holds a probe's path (`<P>`) or a path cut to fit (`…`) kept up to its first quote:
/// a path's length differs between the probes (the process's directory counter can cross 9 to
/// 10 between them), so one probe's line can be cut where the other's is not (the Claude
/// reviewer's register item B of the confirming read).
fn comparable(said: &str, p: &Probe) -> String {
    said.replace(p.base.to_str().unwrap(), "<P>")
        .lines()
        .map(|line| {
            if line.contains('…') || line.contains("<P>") {
                line.split('"').next().unwrap_or(line).to_owned()
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// One entry point of the hooks, run in a probe with an environment: what it said.
type Entry = Box<dyn Fn(&Probe, &[(&str, &str)]) -> String>;

/// One member per entry point of the hooks that starts Git: a session's start, advice and stop,
/// `agent check`, `agent doctor --gate`, `agent verify-branch` and `agent policy-accept`, each run
/// in two probes made alike (the same commits), one with the generated set of
/// [`every_variable_outside_the_named_list_never_reaches_the_hooks_git`] and one without it: the
/// answers are the same ([`comparable`]) and no name of the set reaches a Git call.
#[test]
fn every_entry_point_starts_its_git_from_the_named_environment() {
    let judge_arg = |p: &Probe| p.judge.to_str().unwrap().to_owned();
    let entries: Vec<(&str, Entry)> = vec![
        (
            "a session (start, advice, stop)",
            Box::new(move |p: &Probe, extra: &[(&str, &str)]| {
                let _ = std::fs::remove_dir_all(p.home.join(".local/state/deep-diff-forge"));
                let j = judge_arg(p);
                let mut said = String::new();
                for (event, name) in [
                    ("session-start", "SessionStart"),
                    ("post-tool", "PostToolUse"),
                    ("stop", "Stop"),
                ] {
                    let input = json!({"hook_event_name": name, "session_id": "s1",
                        "cwd": p.root, "stop_hook_active": false, "tool_name": "Bash"});
                    let (out, patch) = p.run(
                        &["agent", "hook", event, "--client", "claude", "--judge", &j],
                        &input.to_string(),
                        extra,
                    );
                    said.push_str(&out);
                    said.push_str(&patch);
                }
                said
            }),
        ),
        (
            "agent check",
            Box::new(|p: &Probe, extra: &[(&str, &str)]| {
                let (said, patch) = p.check(extra);
                said + &patch
            }),
        ),
        (
            "agent doctor --gate",
            Box::new(move |p: &Probe, extra: &[(&str, &str)]| {
                let j = judge_arg(p);
                p.run(&["agent", "doctor", "--gate", "--judge", &j], "", extra)
                    .0
            }),
        ),
        (
            "agent verify-branch",
            Box::new(|p: &Probe, extra: &[(&str, &str)]| {
                p.run(&["agent", "verify-branch", "HEAD~1..HEAD"], "", extra)
                    .0
            }),
        ),
        (
            "agent policy-accept",
            Box::new(move |p: &Probe, extra: &[(&str, &str)]| {
                let j = judge_arg(p);
                p.run(
                    &["agent", "policy-accept", "--commit", "HEAD", "--judge", &j],
                    "",
                    extra,
                )
                .0
            }),
        ),
    ];
    for (what, entry) in &entries {
        let c = Probe::new("entries-ctl");
        let control = comparable(&entry(&c, &[]), &c);
        let p = Probe::new("entries-hst");
        let set = p.hostile();
        let extra: Vec<(&str, &str)> = set.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let got = comparable(&entry(&p, &extra), &p);
        let reached = p.reached(&looked_for(&set), what);
        assert!(
            reached.is_empty(),
            "{what}: these inherited variables reached the hooks' Git: {reached:?}"
        );
        assert_eq!(
            got, control,
            "{what}: the answer under the generated set differs from the control's"
        );
    }
}
