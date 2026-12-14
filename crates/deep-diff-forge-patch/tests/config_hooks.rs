//! Lane CFGHOOK of 0.11.2 (register KI-429): a hook the effective Git configuration defines is
//! refused at the acquisition's door, in every scope, before any command that can run one; the
//! event controls of `deep_diff_forge_core::git::ARGS` hold across the listing before a command
//! and the command; the listing after a command discards an answer when a hook appeared; and what
//! neither listing can see is recorded as the stated limit (Vesper's answers 0 and 2).
//!
//! Every member that needs Git's configuration hooks asserts Git 2.55 or later and fails with the
//! reason on an older Git: it never passes without exercising them.
#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives real Git and temporary repositories"
)]

use deep_diff_forge_patch::{
    CONFIGURATION_HOOK_AFTER, CONFIGURATION_HOOK_BEFORE, GitAcquireError, GitAcquireOptions,
    GitSelection, SeamAt, acquire_git,
};
use deep_diff_forge_testkit::Scratch;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

fn git(root: &Path, env: &[(&str, &str)], args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .envs(env.iter().copied())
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

/// This machine's Git must have configuration hooks with the event switch (2.55 or later).
fn require_configuration_hooks(root: &Path) {
    let version = git(root, &[], &["version"]);
    let minor = version
        .strip_prefix("git version 2.")
        .and_then(|rest| rest.split(['.', ' ']).next())
        .and_then(|minor| minor.parse::<u32>().ok());
    assert!(
        minor.is_some_and(|minor| minor >= 55),
        "this member needs Git 2.55 or later (configuration hooks with the event switch); found {version:?}"
    );
}

/// A repository with a change and a tracked file whose time is changed before each read (so a
/// working-tree read rewrites the index and Git emits `post-index-change`), a canary program
/// outside it that appends to `canary.log`, and the scratch's own global and system files.
struct Repo {
    root: PathBuf,
    outside: PathBuf,
    canary: PathBuf,
    log: PathBuf,
    _scratch: Scratch,
}

impl Repo {
    fn new(name: &str) -> Self {
        let scratch = Scratch::new(&format!("config-hooks-{name}"));
        let base = std::fs::canonicalize(scratch.path()).unwrap();
        let (root, outside) = (base.join("repo"), base.join("outside"));
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&outside).unwrap();
        git(&root, &[], &["init", "-q"]);
        std::fs::write(root.join("a.rs"), "fn a() {}\n").unwrap();
        std::fs::write(root.join("t.txt"), "t\n").unwrap();
        git(&root, &[], &["add", "-A"]);
        git(&root, &[], &["commit", "-q", "-m", "first"]);
        std::fs::write(root.join("a.rs"), "fn a() {}\nfn b() {}\n").unwrap();
        let log = outside.join("canary.log");
        let canary = outside.join("canary");
        let body = format!("#!/bin/sh\necho ran >> '{}'\n", log.display());
        let made = Command::new("sh")
            .args([
                "-c",
                "printf '%s' \"$1\" > \"$2\" && chmod 755 \"$2\"",
                "sh",
                &body,
                canary.to_str().unwrap(),
            ])
            .status()
            .unwrap();
        assert!(made.success());
        std::fs::write(outside.join("global"), "").unwrap();
        std::fs::write(outside.join("system"), "").unwrap();
        require_configuration_hooks(&root);
        Self {
            root,
            outside,
            canary,
            log,
            _scratch: scratch,
        }
    }

    /// The hook definition for `post-index-change` that runs the canary, as configuration text.
    fn hook_text(&self, name: &str) -> String {
        format!(
            "[hook \"{name}\"]\n\tcommand = {}\n\tevent = post-index-change\n",
            self.canary.display()
        )
    }

    fn touch(&self) {
        let path = self.root.join("t.txt");
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        let then = file.metadata().unwrap().modified().unwrap();
        file.set_modified(then + std::time::Duration::from_secs(7))
            .unwrap();
    }

    fn runs(&self) -> usize {
        let runs = std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .count();
        let _ = std::fs::remove_file(&self.log);
        runs
    }

    /// The acquisition's options: this scratch's global and system files, and `extra`.
    fn options(&self, extra: &[(&str, &str)]) -> GitAcquireOptions {
        let mut env: Vec<(OsString, OsString)> = vec![
            (
                OsString::from("GIT_CONFIG_GLOBAL"),
                self.outside.join("global").into_os_string(),
            ),
            (
                OsString::from("GIT_CONFIG_SYSTEM"),
                self.outside.join("system").into_os_string(),
            ),
            // (the system file is read whatever the test's own environment says)
            (OsString::from("GIT_CONFIG_NOSYSTEM"), OsString::from("0")),
        ];
        env.extend(
            extra
                .iter()
                .map(|(k, v)| (OsString::from(k), OsString::from(v))),
        );
        GitAcquireOptions {
            env,
            ..GitAcquireOptions::default()
        }
    }

    /// Plain Git's `git diff` of the working tree, in the acquisition's configuration
    /// environment, with the filesystem hooks off: the positive control that the configuration
    /// defines a hook Git runs on the refresh.
    fn plain_runs(&self, extra: &[(&str, &str)]) -> usize {
        self.touch();
        let mut plain = Command::new("git");
        plain
            .current_dir(&self.root)
            .env("GIT_CONFIG_GLOBAL", self.outside.join("global"))
            .env("GIT_CONFIG_SYSTEM", self.outside.join("system"))
            .env("GIT_CONFIG_NOSYSTEM", "0")
            .envs(extra.iter().copied())
            .args(["-c", "core.hooksPath=/dev/null", "diff", "--quiet", "HEAD"]);
        let _ = plain.status().unwrap();
        self.runs()
    }

    fn acquire(
        &self,
        options: &GitAcquireOptions,
    ) -> Result<deep_diff_forge_patch::GitAcquisition, GitAcquireError> {
        self.touch();
        acquire_git(&self.root, &GitSelection::WorkingTree, options)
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

/// The scopes a hook is defined in, by name ([`plant`]).
const SCOPES: [&str; 10] = [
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

/// Define the canary hook in `scope`; the environment the scope needs (`GIT_CONFIG_COUNT`).
fn plant(r: &Repo, scope: &str) -> Vec<(String, String)> {
    let include = |file: &str, name: &str| {
        let inc = r.outside.join(file);
        std::fs::write(&inc, r.hook_text(name)).unwrap();
        format!("[include]\n\tpath = {}\n", inc.display())
    };
    // (`gitdir:<top>/` matches every directory under the top, its `.git` among them)
    let include_if = |file: &str, name: &str| {
        let inc = r.outside.join(file);
        std::fs::write(&inc, r.hook_text(name)).unwrap();
        format!(
            "[includeIf \"gitdir:{}/\"]\n\tpath = {}\n",
            r.root.display(),
            inc.display()
        )
    };
    let local = r.root.join(".git/config");
    let (global, system) = (r.outside.join("global"), r.outside.join("system"));
    match scope {
        "local" => append(&local, &r.hook_text("local-hook")),
        "worktree" => {
            git(
                &r.root,
                &[],
                &["config", "extensions.worktreeConfig", "true"],
            );
            append(
                &r.root.join(".git/config.worktree"),
                &r.hook_text("wt-hook"),
            );
        }
        "local include" => append(&local, &include("local.inc", "inc.hook")),
        "local includeIf" => append(&local, &include_if("local-if.inc", "Inc.If.Hook")),
        "global" => std::fs::write(&global, r.hook_text("g")).unwrap(),
        "global include" => std::fs::write(&global, include("global.inc", "gi")).unwrap(),
        "global includeIf" => std::fs::write(&global, include_if("global-if.inc", "gif")).unwrap(),
        "system" => std::fs::write(&system, r.hook_text("s")).unwrap(),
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
                    r.canary.display().to_string(),
                ),
                ("GIT_CONFIG_KEY_1".to_owned(), "hook.count.event".to_owned()),
                (
                    "GIT_CONFIG_VALUE_1".to_owned(),
                    "post-index-change".to_owned(),
                ),
            ];
        }
        other => panic!("no scope {other}"),
    }
    Vec::new()
}

/// Vesper's answer 0, members 1 and 2: a hook defined in each scope (the repository's own file,
/// its worktree file, an `include.path` and an `includeIf` of it, the global file with its include
/// and `includeIf`, the system file with its include, and a well-formed `GIT_CONFIG_COUNT` set) runs
/// under plain Git on the refresh, and at the acquisition's door it runs zero times and the read is
/// refused before any command that can run it, with the fixed words, which name no key, value,
/// scope or file. With no hook the same read answers (the control).
#[test]
fn a_hook_in_every_scope_is_refused_before_it_can_run() {
    let r = Repo::new("scopes");
    let none = r.options(&[]);
    r.acquire(&none)
        .expect("(control) with no hook the read answers");
    assert_eq!(r.runs(), 0, "(control) a canary ran with no hook");
    let git_dir = r.root.join(".git");
    let config = std::fs::read(git_dir.join("config")).unwrap();
    for scope in SCOPES {
        let extra = plant(&r, scope);
        let extra: Vec<(&str, &str)> = extra
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(
            r.plain_runs(&extra),
            1,
            "(control) {scope}: plain Git did not run the configuration hook"
        );
        let refused = r.acquire(&r.options(&extra));
        assert_eq!(
            refused.as_ref().err(),
            Some(&GitAcquireError::ConfigurationHook { after: false }),
            "{scope}: the read was not refused before the command"
        );
        let said = refused.unwrap_err().to_string();
        assert_eq!(said, CONFIGURATION_HOOK_BEFORE, "{scope}: the words");
        assert_eq!(r.runs(), 0, "{scope}: the configuration hook ran");
        for secret in [
            "canary",
            "hook \"",
            "outside",
            "local-hook",
            "post-index-change",
        ] {
            assert!(!said.contains(secret), "{scope}: the words name {secret:?}");
        }
        // back to no hook
        std::fs::write(git_dir.join("config"), &config).unwrap();
        let _ = std::fs::remove_file(git_dir.join("config.worktree"));
        std::fs::write(r.outside.join("global"), "").unwrap();
        std::fs::write(r.outside.join("system"), "").unwrap();
        r.acquire(&none)
            .unwrap_or_else(|e| panic!("(control) after {scope}, with no hook: {e}"));
    }
}

/// Insert, at the seam after the listing before the first command that can run a hook, the
/// measured event-name `parallel = true` way with a hook for the event (member 6, case 1).
fn insert_parallel_way(at: SeamAt, top: &Path, _: &[&OsStr]) {
    if at == SeamAt::BeforeCommand {
        insert_once(top, "parallel = true");
    }
}

/// Insert, at the same seam, a hook for the event with an event-named `.command` (case 2).
fn insert_command_way(at: SeamAt, top: &Path, _: &[&OsStr]) {
    if at == SeamAt::BeforeCommand {
        insert_once(top, "command = true");
    }
}

/// Insert as case 2 does, and take it out again right after the command, before the listing
/// after it (case 3).
fn insert_and_remove(at: SeamAt, top: &Path, _: &[&OsStr]) {
    match at {
        SeamAt::BeforeCommand => insert_once(top, "command = true"),
        SeamAt::AfterCommand => {
            let config = top.join(".git/config");
            let text = std::fs::read_to_string(&config).unwrap();
            if let Some(at) = text.find(INSERTED) {
                std::fs::write(&config, &text[..at]).unwrap();
            }
        }
        SeamAt::BeforeAdmission => {}
    }
}

/// What the seams insert begins with this line.
const INSERTED: &str = "# inserted after the listing\n";

/// Append to the repository's own configuration, once: a hook `evil` for `post-index-change`
/// running the canary (`../outside/canary`), and the event-named key `way`.
fn insert_once(top: &Path, way: &str) {
    let config = top.join(".git/config");
    let text = std::fs::read_to_string(&config).unwrap();
    if text.contains(INSERTED) {
        return;
    }
    let canary = top.parent().unwrap().join("outside/canary");
    append(
        &config,
        &format!(
            "{INSERTED}[hook \"evil\"]\n\tcommand = {}\n\tevent = post-index-change\n[hook \"post-index-change\"]\n\t{way}\n",
            canary.display()
        ),
    );
}

/// Vesper's answer 2, item 1, member 6, case 1: a hook for `post-index-change` and the measured
/// event-name `parallel = true` way, inserted after the listing before the command: the event
/// controls of the shared arguments (`enabled=false` and `parallel=false`) hold, and the canary
/// stays absent; the listing after the command then finds the hook and discards the answer. The
/// positive control is plain Git running the same configuration's hook. Plant P1a (removing only
/// `parallel=false`) turns the canary assertion red.
#[test]
fn a_hook_inserted_with_the_parallel_way_after_the_listing_is_switched_off() {
    let r = Repo::new("parallel-way");
    let options = GitAcquireOptions {
        seam: Some(insert_parallel_way),
        ..r.options(&[])
    };
    let got = r.acquire(&options);
    assert_eq!(
        r.runs(),
        0,
        "the configuration hook ran: the event controls did not hold for the parallel way"
    );
    assert_eq!(
        got.err(),
        Some(GitAcquireError::ConfigurationHook { after: true }),
        "the listing after the command did not discard the answer"
    );
    assert_eq!(
        r.plain_runs(&[]),
        1,
        "(control) plain Git did not run the inserted hook"
    );
}

/// Member 6, case 2: a hook for `post-index-change` with an event-named `.command`, inserted after
/// the listing before the command and left in place: Git runs it (the canary ran once: the
/// positive control that Git can run it through the shared arguments), and the listing after the
/// command refuses the read, returns no answer and says a hook may already have run. Plant P1b
/// (removing only the listing after the command) turns the refusal assertion red.
#[test]
fn a_hook_inserted_with_the_command_way_is_found_after_the_command_and_no_answer_is_given() {
    let r = Repo::new("command-way");
    let options = GitAcquireOptions {
        seam: Some(insert_command_way),
        ..r.options(&[])
    };
    let got = r.acquire(&options);
    assert_eq!(
        r.runs(),
        1,
        "(control) Git did not run the hook inserted with the command way"
    );
    let error = got.expect_err("an answer was returned after a hook may have run");
    assert_eq!(error, GitAcquireError::ConfigurationHook { after: true });
    assert_eq!(error.to_string(), CONFIGURATION_HOOK_AFTER);
    assert!(error.to_string().contains("a hook may already have run"));
}

/// Member 6, case 3: THE RETAINED LIMIT, recorded, not a hook-free invariant. A hook with an
/// event-named `.command` inserted after the listing before the command and removed after the
/// command, before the listing after it, runs (the canary ran once) and is not detected (the read
/// answers). `SECURITY.md` states it in Vesper's words: "They cannot prevent or reliably detect a
/// same-account writer that inserts an event-named `.command` after the pre-command listing and
/// removes it before the post-command listing." If this member's assertions turn, the limit
/// changed and the sentence must change with it.
#[test]
fn the_stated_limit_a_hook_present_only_between_the_listings_runs_undetected() {
    let r = Repo::new("between-listings");
    let options = GitAcquireOptions {
        seam: Some(insert_and_remove),
        ..r.options(&[])
    };
    let got = r.acquire(&options);
    assert_eq!(
        r.runs(),
        1,
        "the stated limit: Git ran the hook present only between the listings"
    );
    assert!(
        got.is_ok(),
        "the stated limit: the read answered, the hook undetected ({got:?})"
    );
}

/// Vesper's answer 0, plant P6's member: a filesystem `post-index-change` hook in the repository's
/// own `.git/hooks` runs under plain Git with no `core.hooksPath` (the positive control) and runs
/// zero times at the acquisition's door, where `core.hooksPath=/dev/null` stands beside the event
/// controls; the read answers (no configuration hook is defined). Plant P6 (removing only
/// `core.hooksPath=/dev/null` from the shared arguments) turns the zero-runs assertion red.
#[test]
fn a_filesystem_hook_never_runs_beside_the_event_controls() {
    let r = Repo::new("filesystem-hook");
    let hook = r.root.join(".git/hooks/post-index-change");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let made = Command::new("sh")
        .args(["-c", "cp \"$1\" \"$2\" && chmod 755 \"$2\"", "sh"])
        .arg(&r.canary)
        .arg(&hook)
        .status()
        .unwrap();
    assert!(made.success());
    r.touch();
    let _ = Command::new("git")
        .current_dir(&r.root)
        .env("GIT_CONFIG_GLOBAL", r.outside.join("global"))
        .env("GIT_CONFIG_SYSTEM", r.outside.join("system"))
        .args(["diff", "--quiet", "HEAD"])
        .status()
        .unwrap();
    assert_eq!(
        r.runs(),
        1,
        "(control) plain Git did not run the filesystem hook"
    );
    r.acquire(&r.options(&[]))
        .expect("a read with a filesystem hook and no configuration hook answers");
    assert_eq!(
        r.runs(),
        0,
        "the filesystem hook ran at the acquisition's door"
    );
}

// ---------------------------------------------------------------------------------------------
// Ruling 6 of lane CFGHOOK, C1 and C1a (the Claude reviewer's M1; Vesper's answer 9, section 1):
// a refusal met at the second reading of a binary change, or at its attribute query, is returned
// to the caller as it is, with no answer: never a suppression label, a fallback or a partial
// answer. Each member drives `acquire_git` through a stand-in Git program (`outside/git`, which
// hands every call to the real Git unless a flag file in `outside/` says otherwise) and a seam
// that acts only at the bracket it names.

/// A repository whose change includes a binary file `b.bin` (a NUL byte in it), so the working-tree
/// read reads it again with `--text` (S3.20), and the stand-in Git program `outside/git`: with
/// `outside/garbage` it answers a configuration listing with bytes not in Git's form; with
/// `outside/refuse-version` it says `git version 2.57.0`; with `outside/attr-fail` its
/// `check-attr` exits 1; with `outside/text-fail` the second reading exits 1. Every other call is
/// the real Git's.
fn binary_repo(name: &str) -> (Repo, GitAcquireOptions) {
    let r = Repo::new(name);
    std::fs::write(r.root.join("b.bin"), b"a\0b\n").unwrap();
    git(&r.root, &[], &["add", "b.bin"]);
    git(&r.root, &[], &["commit", "-q", "-m", "binary"]);
    std::fs::write(r.root.join("b.bin"), b"a\0c\n").unwrap();
    let real = String::from_utf8(
        Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let body = format!(
        r#"#!/bin/sh
o='{outside}'
case " $* " in
  *" version "*)
    if [ -f "$o/refuse-version-once" ]; then rm -f "$o/refuse-version-once"; echo 'git version 2.57.0'; exit 0; fi
    if [ -f "$o/refuse-version" ]; then echo 'git version 2.57.0'; exit 0; fi;;
  *" --list "*"--show-scope"*) if [ -f "$o/garbage" ]; then printf 'local'; printf '\0'; printf 'core.bare'; exit 0; fi;;
  *" check-attr "*) if [ -f "$o/attr-fail" ]; then exit 1; fi;;
  *" --text "*) if [ -f "$o/text-fail" ]; then exit 1; fi;;
esac
exec '{real}' "$@"
"#,
        outside = r.outside.display(),
        real = real.trim()
    );
    let program = r.outside.join("git");
    let made = Command::new("sh")
        .args([
            "-c",
            "printf '%s' \"$1\" > \"$2\" && chmod 755 \"$2\"",
            "sh",
            &body,
            program.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(made.success());
    let options = GitAcquireOptions {
        git_program: program.into_os_string(),
        ..r.options(&[])
    };
    (r, options)
}

/// Whether `args` are the second reading of a tracked binary change (`--text` after `diff`).
fn second_reading(args: &[&OsStr]) -> bool {
    args.iter().any(|arg| *arg == "--text") && args.iter().any(|arg| *arg == "diff")
}

/// Whether `args` are the first, binary reading of the patch (`--binary`, not `--text`).
fn first_patch_reading(args: &[&OsStr]) -> bool {
    args.iter().any(|arg| *arg == "--binary") && !second_reading(args)
}

/// The flag file `name` in the scratch's `outside` directory, made from the seam's `top`.
fn flag(top: &Path, name: &str) {
    std::fs::write(top.parent().unwrap().join("outside").join(name), "").unwrap();
}

/// Whether the seam saw the second reading start, by the flag `second-started`.
fn second_started(r: &Repo) -> bool {
    r.outside.join("second-started").exists()
}

/// Records the second reading's start (`BeforeCommand`) as the flag `second-started`.
fn note_second_start(at: SeamAt, top: &Path, args: &[&OsStr]) {
    if at == SeamAt::BeforeCommand && second_reading(args) {
        flag(top, "second-started");
    }
}

/// A definition inserted after the second reading's listing before it, and left in place.
fn second_reading_after(at: SeamAt, top: &Path, args: &[&OsStr]) {
    note_second_start(at, top, args);
    if at == SeamAt::BeforeCommand && second_reading(args) {
        insert_once(top, "command = true");
    }
}

/// A definition present before the second reading's admission and listing.
fn second_reading_before(at: SeamAt, top: &Path, args: &[&OsStr]) {
    note_second_start(at, top, args);
    if at == SeamAt::BeforeAdmission && second_reading(args) {
        insert_once(top, "command = true");
    }
}

/// The listing becomes unreadable before the second reading's listing before it.
fn unreadable_before_second(at: SeamAt, top: &Path, args: &[&OsStr]) {
    note_second_start(at, top, args);
    if at == SeamAt::BeforeAdmission && second_reading(args) {
        flag(top, "garbage");
    }
}

/// The listing becomes unreadable after the second reading's listing before it.
fn unreadable_after_second(at: SeamAt, top: &Path, args: &[&OsStr]) {
    note_second_start(at, top, args);
    if at == SeamAt::BeforeCommand && second_reading(args) {
        flag(top, "garbage");
    }
}

/// The Git is refused at the second reading's admission: the request's admissions are forgotten
/// and the stand-in names a newer minor.
fn refused_at_second(at: SeamAt, top: &Path, args: &[&OsStr]) {
    note_second_start(at, top, args);
    if at == SeamAt::BeforeAdmission && second_reading(args) {
        flag(top, "refuse-version");
        deep_diff_forge_core::git_admission::begin_request();
    }
}

/// The Git is refused at the attribute query alone: after the first reading of the patch the
/// request's admission is forgotten and the stand-in names a newer minor once (the next command
/// that asks is `git check-attr`, which follows that reading); before the second reading's
/// admission it is forgotten again, so the second reading would be admitted (plant C1-AT: a
/// refused attribute query read as the label `attribute` then answers).
fn refused_at_attribute(at: SeamAt, top: &Path, args: &[&OsStr]) {
    note_second_start(at, top, args);
    if at == SeamAt::AfterCommand && first_patch_reading(args) {
        flag(top, "refuse-version-once");
        deep_diff_forge_core::git_admission::begin_request();
    }
    if at == SeamAt::BeforeAdmission && second_reading(args) {
        deep_diff_forge_core::git_admission::begin_request();
    }
}

/// The acquisition of `r` with `options` and `seam`.
fn acquire_with(
    r: &Repo,
    options: &GitAcquireOptions,
    seam: fn(SeamAt, &Path, &[&OsStr]),
) -> Result<deep_diff_forge_patch::GitAcquisition, GitAcquireError> {
    let options = GitAcquireOptions {
        seam: Some(seam),
        ..options.clone()
    };
    r.acquire(&options)
}

/// C1a, first bullet: a definition inserted after the second reading's listing before it is
/// found by the listing after it; the acquisition returns `ConfigurationHook { after: true }` and
/// no answer (plants C1-SR, the second reading's arm, and C1-RB, `read_binary_again`'s, each turn
/// this assertion red: the answer was returned with the file marked).
#[test]
fn a_definition_after_the_second_readings_listing_returns_the_refusal_and_no_answer() {
    let (r, options) = binary_repo("second-after");
    let got = acquire_with(&r, &options, second_reading_after);
    assert!(
        second_started(&r),
        "(control) the second reading did not start"
    );
    assert_eq!(
        got.err(),
        Some(GitAcquireError::ConfigurationHook { after: true }),
        "SECOND READING AFTER: the acquisition did not return the post-listing's refusal"
    );
}

/// C1a, second bullet: a definition present before the second reading's listing refuses it
/// unstarted: `ConfigurationHook { after: false }`, the second reading never starts, no answer.
#[test]
fn a_definition_before_the_second_reading_refuses_it_unstarted_and_no_answer() {
    let (r, options) = binary_repo("second-before");
    let got = acquire_with(&r, &options, second_reading_before);
    assert_eq!(
        got.err(),
        Some(GitAcquireError::ConfigurationHook { after: false }),
        "SECOND READING BEFORE: the acquisition did not return the pre-listing's refusal"
    );
    assert!(
        !second_started(&r),
        "SECOND READING BEFORE: the second reading started after its listing refused"
    );
}

/// C1a, third bullet: an unreadable listing before and after the second reading, and a Git
/// refused at it, each keep their own variant and give no answer.
#[test]
fn an_unreadable_listing_or_a_refused_git_at_the_second_reading_keeps_its_variant() {
    let (r, options) = binary_repo("second-unreadable-before");
    let got = acquire_with(&r, &options, unreadable_before_second);
    assert_eq!(
        got.err(),
        Some(GitAcquireError::ConfigurationUnreadable),
        "UNREADABLE BEFORE: not the unreadable listing's refusal"
    );
    assert!(
        !second_started(&r),
        "UNREADABLE BEFORE: the second reading started"
    );
    let (r, options) = binary_repo("second-unreadable-after");
    let got = acquire_with(&r, &options, unreadable_after_second);
    assert!(
        second_started(&r),
        "(control) the second reading did not start"
    );
    assert_eq!(
        got.err(),
        Some(GitAcquireError::ConfigurationUnreadable),
        "UNREADABLE AFTER: not the unreadable listing's refusal"
    );
    let (r, options) = binary_repo("second-refused");
    let got = acquire_with(&r, &options, refused_at_second);
    assert!(
        matches!(got, Err(GitAcquireError::GitNotAdmitted(_))),
        "REFUSED AT THE SECOND READING: not the admission's refusal: {:?}",
        got.err()
    );
    assert!(
        !second_started(&r),
        "REFUSED AT THE SECOND READING: the second reading started"
    );
}

/// C1a, the attribute query: a Git refused at `git check-attr` is the acquisition's refusal, never
/// the label `attribute` (plants C1-AT, `suppression`'s arm, and C1-RA, `read_binary_again`'s
/// handling of it, each turn this assertion red).
#[test]
fn a_refused_git_at_the_attribute_query_returns_the_refusal_and_no_answer() {
    let (r, options) = binary_repo("attribute-refused");
    let got = acquire_with(&r, &options, refused_at_attribute);
    assert!(
        matches!(got, Err(GitAcquireError::GitNotAdmitted(_))),
        "ATTRIBUTE QUERY REFUSED: not the admission's refusal: {:?}",
        got.err()
    );
    assert!(
        !second_started(&r),
        "ATTRIBUTE QUERY REFUSED: the second reading started"
    );
}

/// C1a, the controls: an ordinary `check-attr` failure keeps the label `attribute` (with the second
/// reading failing too: a second reading that succeeds replaces the label with the text), and a
/// second reading that fails for no security reason keeps the label `unread`; both answer.
#[test]
fn ordinary_failures_at_the_second_reading_keep_their_labels() {
    use deep_diff_forge_core::DiffSuppression;
    let label = |r: &Repo, got: Result<deep_diff_forge_patch::GitAcquisition, GitAcquireError>| {
        let got = got.unwrap_or_else(|e| panic!("no answer: {e}"));
        let change = got
            .diff()
            .changes()
            .iter()
            .find(|change| change.binary)
            .unwrap_or_else(|| panic!("no binary change in {:?}", r.root))
            .clone();
        change.diff_suppressed
    };
    let (r, options) = binary_repo("attribute-fails");
    flag(&r.root, "attr-fail");
    flag(&r.root, "text-fail");
    let got = acquire_with(&r, &options, note_second_start);
    assert_eq!(
        label(&r, got),
        Some(DiffSuppression::Attribute),
        "(control) an ordinary check-attr failure"
    );
    let (r, options) = binary_repo("text-fails");
    flag(&r.root, "text-fail");
    let got = acquire_with(&r, &options, note_second_start);
    assert!(
        second_started(&r),
        "(control) the second reading did not start"
    );
    assert_eq!(
        label(&r, got),
        Some(DiffSuppression::Unread),
        "(control) an ordinary second-reading failure"
    );
}

/// The scratch directory of [`a_definition_after_the_staging_add_returns_the_refusal_alone`]: its
/// seam writes the hook into the scratch repository's own configuration, which the staging
/// commands read (`GIT_DIR` is the scratch repository there).
static JUDGE_SCRATCH: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// The configuration files of the Git directories under `dir` (a `config` beside a `HEAD`).
fn git_configs(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return found;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            found.extend(git_configs(&path));
        } else if path.file_name().is_some_and(|name| name == "config")
            && path.with_file_name("HEAD").exists()
        {
            found.push(path);
        }
    }
    found
}

/// After the listing before the staging `git add`, a hook definition in the scratch repository's
/// configuration (which that command reads).
fn hook_at_the_staging_add(at: SeamAt, _: &Path, args: &[&OsStr]) {
    if at == SeamAt::BeforeCommand && args.iter().any(|arg| *arg == "add") {
        let scratch = JUDGE_SCRATCH.lock().unwrap().clone().unwrap();
        for config in git_configs(&scratch) {
            append(
                &config,
                "[hook \"evil\"]\n\tcommand = true\n\tevent = post-index-change\n",
            );
        }
    }
}

/// Ruling 6 of lane CFGHOOK, row C1 (the audit's judge-patch site, Vesper's answer 9, conditions
/// 1 and 3): a hook definition found by the listing after the staging `git add` is the judge
/// patch's error as it is, `ConfigurationHook { after: true }`, never the files this account
/// cannot open (`Unreadable`, which ran a further `git ls-files` after the refusal). The control:
/// with no seam the same repository gives the patch. Plant C1-JA (the early return removed)
/// turns this member red.
#[test]
fn a_definition_after_the_staging_add_returns_the_refusal_alone() {
    let r = Repo::new("judge-add");
    let head = git(&r.root, &[], &["rev-parse", "HEAD"]);
    std::fs::write(r.root.join("t.txt"), "changed\n").unwrap();
    let scratch = r.outside.join("judge-scratch");
    std::fs::create_dir(&scratch).unwrap();
    let options = r.options(&[]);
    let refuses = |_: &Path| false;
    let control = deep_diff_forge_patch::judge_patch_probed(
        &r.root,
        head.trim(),
        &scratch,
        &options,
        &refuses,
    );
    assert!(control.is_ok(), "(control) no patch: {:?}", control.err());
    let scratch = r.outside.join("judge-scratch-2");
    std::fs::create_dir(&scratch).unwrap();
    *JUDGE_SCRATCH.lock().unwrap() = Some(scratch.clone());
    let options = GitAcquireOptions {
        seam: Some(hook_at_the_staging_add),
        ..options
    };
    let got = deep_diff_forge_patch::judge_patch_probed(
        &r.root,
        head.trim(),
        &scratch,
        &options,
        &refuses,
    );
    assert!(
        matches!(
            got,
            Err(deep_diff_forge_patch::JudgePatchError::Failed(
                GitAcquireError::ConfigurationHook { after: true }
            ))
        ),
        "JUDGE ADD: not the post-listing's refusal alone: {:?}",
        got.err()
    );
}

// Ruling 6 of lane CFGHOOK, row C5b (Vesper's answer 12, member A): server and one-shot
// acquisition start no Git inside a checked-out submodule. Their fixed listing, patch and
// binary-file second-reading commands carry `--ignore-submodules=dirty`, so Git never asks the
// submodule whether it is dirty (a child `git status --porcelain=2`, which would read the
// submodule's own configuration). Git's own trace (`GIT_TRACE`, in the acquisition's environment)
// is the witness: a child is a `run_command: cd <dir>;` line and its `built-in: git status` line.

/// A superproject `repo` whose change has a checked-out submodule `sm` at a new commit (the result
/// the superproject must still report), a checked-out submodule `sd` at its recorded commit with
/// uncommitted content in it (what only a child status would find: Git asks a submodule whether
/// it is dirty only when its commit did not move, measured with Git 2.56.1), and a tracked binary
/// file `b.bin` (so every selection reads it a second time with `--text`). Each submodule's own
/// configuration holds the event-named `post-index-change` bypass that runs the canary; the
/// superproject's own configuration says `submodule.<name>.ignore = none` for both, the
/// repository setting that overrides a configuration-scope ignore level (plant 3).
fn submodule_repo(name: &str) -> (Repo, PathBuf) {
    let r = Repo::new(name);
    let source = r.outside.join("sub-source");
    std::fs::create_dir(&source).unwrap();
    git(&source, &[], &["init", "-q"]);
    std::fs::write(source.join("f"), "one\n").unwrap();
    git(&source, &[], &["add", "f"]);
    git(&source, &[], &["commit", "-q", "-m", "sub"]);
    let from = source.to_str().unwrap();
    git(
        &r.root,
        &[],
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            from,
            "sm",
        ],
    );
    git(
        &r.root,
        &[],
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            from,
            "sd",
        ],
    );
    std::fs::write(r.root.join("b.bin"), b"a\0b\n").unwrap();
    git(&r.root, &[], &["add", "-A"]);
    git(&r.root, &[], &["commit", "-q", "-m", "with a submodule"]);
    let sm = r.root.join("sm");
    std::fs::write(sm.join("f"), "two\n").unwrap();
    git(&sm, &[], &["commit", "-q", "-a", "-m", "sub moved"]);
    std::fs::write(r.root.join("sd/f"), "not committed\n").unwrap();
    std::fs::write(r.root.join("b.bin"), b"a\0c\n").unwrap();
    for name in ["sm", "sd"] {
        append(
            &r.root.join(format!(".git/modules/{name}/config")),
            &bypass_text(&r),
        );
        append(
            &r.root.join(".git/config"),
            &format!("[submodule \"{name}\"]\n\tignore = none\n"),
        );
    }
    let trace = r.outside.join("git-trace");
    (r, trace)
}

/// The lines of Git's trace that show a Git process started in another directory (a child status
/// in the submodule): `run_command: cd …` and `built-in: git status`. The trace file is emptied.
fn children_in_trace(trace: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(trace).unwrap_or_default();
    let _ = std::fs::remove_file(trace);
    text.lines()
        .filter(|line| {
            line.contains("trace: run_command: cd ") || line.contains("built-in: git status")
        })
        .map(str::to_owned)
        .collect()
}

/// The arguments of each `git diff` command in the trace, as Git's trace writes them, without the
/// quotes it adds.
fn diffs_in_trace(trace: &Path) -> Vec<Vec<String>> {
    std::fs::read_to_string(trace)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.split_once("trace: built-in: git diff "))
        .map(|(_, args)| {
            args.split(' ')
                .map(|word| word.trim_matches('\'').to_owned())
                .collect()
        })
        .collect()
}

/// The positive trace control: plain Git with `--ignore-submodules=none` in the same fixture does
/// start the child status in the submodule, and the detector sees it.
fn the_fixture_shows_a_child(r: &Repo, trace: &Path) {
    let _ = std::fs::remove_file(trace);
    let out = Command::new("git")
        .current_dir(&r.root)
        .env("GIT_CONFIG_GLOBAL", r.outside.join("global"))
        .env("GIT_CONFIG_SYSTEM", r.outside.join("system"))
        .env("GIT_TRACE", trace)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "--no-optional-locks",
            "diff",
            "--raw",
            "--ignore-submodules=none",
            "HEAD",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "(control) {out:?}");
    let children = children_in_trace(trace);
    assert!(
        children
            .iter()
            .any(|line| line.contains("status --porcelain=2")),
        "(positive control) the fixture does not show the child status: {children:?}"
    );
}

/// Ruling 6 of lane CFGHOOK, row C5b, member A (Vesper's answer 12): for the working-tree, staged
/// and range selections, at the one-shot door (`acquire_git`) and the server's (the look at the
/// submodules, then `acquire_within`), the production listing (`LISTING_ARGS`, the server's),
/// patch (`DIFF_ARGS`) and tracked binary second reading start no Git in a submodule; the
/// superproject still reports the submodule's new commit; each of those commands carries exactly
/// one `--ignore-submodules=dirty` before `--`, and no other ignore level. Plants (each red on "C5b
/// CHILD"): `dirty` changed to `none` (in `LISTING_ARGS` alone, and in `DIFF_ARGS` alone); the
/// option removed; the option moved to `-c diff.ignoreSubmodules=dirty`, which the repository's
/// `submodule.<name>.ignore = none` overrides.
#[test]
fn server_and_one_shot_reads_start_no_git_in_a_checked_out_submodule() {
    let (r, trace) = submodule_repo("submodule-child");
    the_fixture_shows_a_child(&r, &trace);
    let options = r.options(&[("GIT_TRACE", trace.to_str().unwrap())]);
    let head = git(&r.root, &[], &["rev-parse", "HEAD"]);
    let mut rows = Vec::new();
    for selection in ["working-tree", "staged", "range"] {
        let chosen = match selection {
            "working-tree" => GitSelection::WorkingTree,
            "staged" => {
                git(&r.root, &[], &["add", "sm", "sd", "b.bin"]);
                GitSelection::Staged
            }
            _ => {
                git(&r.root, &[], &["commit", "-q", "-m", "moved"]);
                GitSelection::Range {
                    base: head.clone(),
                    target: "HEAD".into(),
                }
            }
        };
        // (the setup's own Git, with optional locks, ran the submodule's hook: not counted)
        let _ = r.runs();
        // the one-shot door (`--git-working-tree` and its kin: `acquire_git`) and the server's
        // (`review.change`: the directories found, the look at the submodules, `acquire_within`)
        for door in ["one-shot", "server"] {
            let _ = std::fs::remove_file(&trace);
            let got = if door == "one-shot" {
                acquire_git(&r.root, &chosen, &options)
            } else {
                let within = |dir: &Path| dir.starts_with(&r.root);
                let dirs = deep_diff_forge_patch::repository_dirs(&r.root, &options).unwrap();
                let looked = deep_diff_forge_patch::look_at_submodules(&dirs, &options, &within);
                assert!(
                    matches!(looked, Ok(Ok(()))),
                    "{door} {selection}: the look at the submodules refused: {looked:?}"
                );
                deep_diff_forge_patch::acquire_within(&dirs, &chosen, &options, &within)
                    .map(|inner| inner.unwrap_or_else(|why| panic!("{door} {selection}: {why:?}")))
            };
            let diffs = diffs_in_trace(&trace);
            let children = children_in_trace(&trace);
            assert!(
                children.is_empty(),
                "C5b CHILD: {door} {selection}: a Git process started in the submodule: {children:?}"
            );
            let got = got.unwrap_or_else(|error| panic!("{door} {selection}: no answer: {error}"));
            assert_eq!(
                r.runs(),
                0,
                "{door} {selection}: the submodule's canary ran"
            );
            let moved = got.diff().changes().iter().any(|change| {
                change.new_mode == Some(0o160_000) && change.old_mode == Some(0o160_000)
            });
            assert!(
                moved,
                "{door} {selection}: the superproject's submodule-commit change is missing"
            );
            // the patch (`DIFF_ARGS`), the binary file's second reading (`DIFF_ARGS` and
            // `--text`) and, at the server, the listing before them (`LISTING_ARGS`: no patch)
            let second = diffs.iter().filter(|args| has(args, "--text")).count();
            let listing = diffs
                .iter()
                .filter(|args| has(args, "--no-renames") && !has(args, "--patch"))
                .count();
            let patch = diffs
                .iter()
                .filter(|args| has(args, "--patch") && !has(args, "--text"))
                .count();
            assert!(
                second >= 1 && patch >= 1 && (door == "one-shot" || listing >= 1),
                "{door} {selection}: not the listing, the patch and the second reading: {diffs:?}"
            );
            for args in &diffs {
                let before = args.split(|word| word == "--").next().unwrap();
                let levels: Vec<&String> = before
                    .iter()
                    .filter(|word| word.starts_with("--ignore-submodules"))
                    .collect();
                assert_eq!(
                    levels,
                    ["--ignore-submodules=dirty"],
                    "{door} {selection}: not exactly one --ignore-submodules=dirty before `--`: {args:?}"
                );
            }
            rows.push((door, selection, listing, patch, second));
        }
    }
    assert_eq!(rows.len(), 6, "{rows:?}");
}

// Ruling 6 of lane CFGHOOK, rows C5b and C5c (Vesper's answers 12 and 13, member B): on the
// hooks' path the scratch staging's `git add --all` starts `git status --porcelain=2` inside a
// checked-out submodule (and that child one inside a submodule of it); the later judge diff is
// tree-to-tree and starts none. Git's own trace2 event stream (`GIT_TRACE2_EVENT`, in the
// acquisition's environment, which the child inherits) is the witness of parent, child and the
// child's directory; `GIT_TRACE2_CONFIG_PARAMS=hook.*` makes each process report the hook keys
// it read.

/// One event of Git's trace2 event stream: its kind, its process's session id (a child's is its
/// parent's, a slash and its own), its arguments, the directory a child was started in, and a
/// reported configuration key.
#[derive(Debug, Default, Clone)]
struct Trace2 {
    event: String,
    sid: String,
    argv: Vec<String>,
    cd: Option<String>,
    param: Option<String>,
}

/// The JSON string that starts at `text[at]` (a `"`), unescaped, and the index after it.
fn json_string(text: &str, at: usize) -> (String, usize) {
    let mut out = String::new();
    let mut chars = text[at + 1..].char_indices();
    while let Some((offset, c)) = chars.next() {
        match c {
            '"' => return (out, at + 1 + offset + 1),
            '\\' => match chars.next().map(|(_, c)| c) {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('u') => {
                    for _ in 0..4 {
                        chars.next();
                    }
                    out.push('?');
                }
                Some(other) => out.push(other),
                None => break,
            },
            c => out.push(c),
        }
    }
    (out, text.len())
}

/// The string value of `key` in the JSON object `line`, if it has one.
fn json_field(line: &str, key: &str) -> Option<String> {
    let at = line.find(&format!("\"{key}\":\""))? + key.len() + 3;
    Some(json_string(line, at).0)
}

/// The events of the trace2 event file `path`; the file is removed.
fn trace2_events(path: &Path) -> Vec<Trace2> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let _ = std::fs::remove_file(path);
    text.lines()
        .map(|line| {
            let mut argv = Vec::new();
            if let Some(start) = line.find("\"argv\":[") {
                let mut at = start + 8;
                while line[at..].starts_with('"') {
                    let (word, next) = json_string(line, at);
                    argv.push(word);
                    at = next + usize::from(line[next..].starts_with(','));
                }
            }
            Trace2 {
                event: json_field(line, "event").unwrap_or_default(),
                sid: json_field(line, "sid").unwrap_or_default(),
                argv,
                cd: json_field(line, "cd"),
                param: json_field(line, "param"),
            }
        })
        .collect()
}

/// A child Git started: its parent's session id and arguments, its own arguments, and the
/// directory it was started in.
#[derive(Debug)]
struct Child {
    parent_sid: String,
    parent: Vec<String>,
    argv: Vec<String>,
    cd: Option<String>,
}

/// Every child of `events` with its parent's arguments (from the parent's `start` event).
fn trace2_children(events: &[Trace2]) -> Vec<Child> {
    let parent = |sid: &str| {
        events
            .iter()
            .find(|e| e.event == "start" && e.sid == sid)
            .map(|e| e.argv.clone())
            .unwrap_or_default()
    };
    events
        .iter()
        .filter(|e| e.event == "child_start")
        .map(|e| Child {
            parent_sid: e.sid.clone(),
            parent: parent(&e.sid),
            argv: e.argv.clone(),
            cd: e.cd.clone(),
        })
        .collect()
}

fn has(words: &[String], word: &str) -> bool {
    words.iter().any(|w| w == word)
}

/// A child `git status --porcelain=2` (the argument list as Git starts it).
fn is_child_status(child: &Child) -> bool {
    has(&child.argv, "status") && has(&child.argv, "--porcelain=2")
}

/// The configuration text of the event-named bypass: a hook `evil` for `post-index-change` that
/// runs the canary, and a hook named like the event, which defeats `hook.<event>.enabled=false`
/// (measured on Git 2.56.1, `probes/bypass_event_switch.sh`).
fn bypass_text(r: &Repo) -> String {
    format!(
        "{}[hook \"post-index-change\"]\n\tcommand = true\n",
        r.hook_text("evil")
    )
}

/// Make the program at `path` with `body` through a child process (a file written and executed
/// by the same process can be busy).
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

/// A long-running filter process: Git's filter protocol, version 2, in POSIX shell. It passes
/// content through unchanged, appends `ran` to its canary (its first argument) when it is asked to
/// clean, and `answered` once it has written the answer: a canary with `answered` shows that the
/// protocol was completed, not only that the helper was started. Its second argument is its own
/// scratch directory.
const PROCESS_FILTER: &str = r#"#!/bin/sh
LC_ALL=C; export LC_ALL
canary=$1; work=$2; mkdir -p "$work" || exit 1
rd() { n=$(dd bs=1 count=4 2>/dev/null); [ -n "$n" ] || exit 0
  [ "$n" = 0000 ] && return 1
  dd bs=1 count=$((0x$n - 4)) 2>/dev/null > "$work/pkt"; return 0; }
wr() { printf '%04x%s' $((${#1} + 4)) "$1"; }
nl='
'
while rd; do :; done
wr "git-filter-server$nl"; wr "version=2$nl"; printf 0000
while rd; do :; done
wr "capability=clean$nl"; wr "capability=smudge$nl"; printf 0000
while :; do
  cmd=
  while rd; do case $(cat "$work/pkt") in command=*) cmd=$(cat "$work/pkt");; esac; done
  [ -n "$cmd" ] || exit 0
  [ "$cmd" = "command=clean" ] && echo ran >> "$canary"
  : > "$work/body"
  while rd; do cat "$work/pkt" >> "$work/body"; done
  wr "status=success$nl"; printf 0000
  size=$(wc -c < "$work/body" | tr -d ' ')
  if [ "$size" -gt 0 ]; then printf '%04x' $((size + 4)); cat "$work/body"; fi
  printf 00000000
  [ "$cmd" = "command=clean" ] && echo answered >> "$canary"
done
"#;

/// Member B's fixture: `Repo`'s superproject with a checked-out submodule `s` and, inside it, a
/// checked-out submodule `n`; each has a tracked `t.txt` its `.gitattributes` gives a clean
/// driver of its own configuration (`sclean`, `nclean`) and a tracked `p.txt` given a
/// long-running `process` driver of its own configuration (`sproc`, `nproc`), each with its own
/// canary `canary-<driver>`; a submodule `m` moved to a new commit (the change the patch must
/// show; a submodule whose commit moved is not asked whether it is dirty); and the
/// superproject's own change of `a.rs`.
fn staging_repo(name: &str) -> Repo {
    let r = Repo::new(name);
    let helper = r.outside.join("process-filter");
    program(&helper, PROCESS_FILTER);
    let source = |name: &str, level: &str| {
        let dir = r.outside.join(name);
        std::fs::create_dir(&dir).unwrap();
        git(&dir, &[], &["init", "-q"]);
        std::fs::write(dir.join("t.txt"), "t\n").unwrap();
        std::fs::write(dir.join("p.txt"), "p\n").unwrap();
        if !level.is_empty() {
            std::fs::write(
                dir.join(".gitattributes"),
                format!("*.txt filter={level}clean\np.txt filter={level}proc\n"),
            )
            .unwrap();
        }
        git(&dir, &[], &["add", "-A"]);
        git(&dir, &[], &["commit", "-q", "-m", name]);
        dir
    };
    let add = |into: &Path, from: &Path, path: &str| {
        git(
            into,
            &[],
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                from.to_str().unwrap(),
                path,
            ],
        );
        git(into, &[], &["commit", "-q", "-m", path]);
    };
    let nested = source("n-source", "n");
    let sub = source("s-source", "s");
    add(&sub, &nested, "n");
    let moved = source("m-source", "");
    add(&r.root, &sub, "s");
    add(&r.root, &moved, "m");
    git(
        &r.root,
        &[],
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "update",
            "-q",
            "--init",
            "--recursive",
        ],
    );
    for (dir, level) in [("s", "s"), ("s/n", "n")] {
        let canary = |driver: &str| r.outside.join(format!("canary-{level}{driver}"));
        git(
            &r.root.join(dir),
            &[],
            &[
                "config",
                &format!("filter.{level}clean.clean"),
                &format!(
                    "sh -c 'echo ran >> {}; echo answered >> {}; cat'",
                    canary("clean").display(),
                    canary("clean").display()
                ),
            ],
        );
        git(
            &r.root.join(dir),
            &[],
            &[
                "config",
                &format!("filter.{level}proc.process"),
                &format!(
                    "{} {} {}",
                    helper.display(),
                    canary("proc").display(),
                    r.outside.join(format!("work-{level}")).display()
                ),
            ],
        );
    }
    std::fs::write(r.root.join("m/t.txt"), "moved\n").unwrap();
    git(
        &r.root.join("m"),
        &[],
        &["commit", "-q", "-a", "-m", "moved"],
    );
    r
}

/// Give the submodules' tracked files a modification time no index has recorded (stat-dirty,
/// content-clean: Git hashes them again, through their filters).
fn stat_dirty(r: &Repo, seconds: u64) {
    for file in ["s/t.txt", "s/p.txt", "s/n/t.txt", "s/n/p.txt"] {
        std::fs::File::options()
            .write(true)
            .open(r.root.join(file))
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds))
            .unwrap();
    }
}

/// What a canary holds (`ran`, `answered`), and the canary removed.
fn canary_lines(r: &Repo, driver: &str) -> Vec<String> {
    let path = r.outside.join(format!("canary-{driver}"));
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let _ = std::fs::remove_file(&path);
    text.lines().map(str::to_owned).collect()
}

/// The positive control: the scratch staging as the hooks run it (a scratch Git directory with
/// the base read into its index, the work tree, `deep_diff_forge_core::git::ARGS`, system and
/// global configuration off, `git add --all -- .`) by plain Git, with only the filter-name
/// overrides absent (and, with `allow_optional_locks`, `--no-optional-locks` removed). Its trace2
/// events and its standard error.
fn plain_staging(r: &Repo, trace: &Path, allow_optional_locks: bool) -> (Vec<Trace2>, String) {
    let ctl = r.outside.join("plain-staging");
    let _ = std::fs::remove_dir_all(&ctl);
    let base = git(&r.root, &[], &["rev-parse", "HEAD"]);
    let objects = r.root.join(".git/objects");
    let args: Vec<&str> = deep_diff_forge_core::git::ARGS
        .iter()
        .copied()
        .filter(|arg| !(allow_optional_locks && *arg == "--no-optional-locks"))
        .collect();
    let plain = |extra: &[&str]| {
        Command::new("git")
            .current_dir(&r.root)
            .env("GIT_DIR", &ctl)
            .env("GIT_WORK_TREE", &r.root)
            .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &objects)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TRACE2_EVENT", trace)
            .env("GIT_TRACE2_CONFIG_PARAMS", "hook.*")
            .args(&args)
            .args(["-c", "core.attributesFile=/dev/null"])
            .args(extra)
            .output()
            .unwrap()
    };
    git(
        &r.outside,
        &[],
        &["init", "-q", "--bare", ctl.to_str().unwrap()],
    );
    let read = plain(&["read-tree", &base]);
    assert!(read.status.success(), "(control) {read:?}");
    let _ = std::fs::remove_file(trace);
    let added = plain(&["add", "--all", "--", "."]);
    assert!(added.status.success(), "(control) {added:?}");
    (
        trace2_events(trace),
        String::from_utf8_lossy(&added.stderr).into_owned(),
    )
}

/// The judge patch of `r` against its `HEAD` by the production path, traced.
fn traced_judge_patch(
    r: &Repo,
    trace: &Path,
    seam: Option<fn(SeamAt, &Path, &[&OsStr])>,
    scratch: &str,
) -> (
    Result<deep_diff_forge_patch::JudgePatch, deep_diff_forge_patch::JudgePatchError>,
    Vec<Trace2>,
) {
    let options = GitAcquireOptions {
        seam,
        ..r.options(&[
            ("GIT_TRACE2_EVENT", trace.to_str().unwrap()),
            ("GIT_TRACE2_CONFIG_PARAMS", "hook.*"),
        ])
    };
    let base = git(&r.root, &[], &["rev-parse", "HEAD"]);
    let dir = r.outside.join(scratch);
    std::fs::create_dir(&dir).unwrap();
    let _ = std::fs::remove_file(trace);
    let made = deep_diff_forge_patch::judge_patch(&r.root, &base, &dir, &options);
    (made, trace2_events(trace))
}

/// The child status rooted in `cd` whose parent's arguments have `parent_word`.
fn status_child<'a>(children: &'a [Child], parent_word: &str, cd: &str) -> Option<&'a Child> {
    children.iter().find(|child| {
        is_child_status(child) && has(&child.parent, parent_word) && child.cd.as_deref() == Some(cd)
    })
}

/// Ruling 6 of lane CFGHOOK, row C5c, member B (Vesper's answer 13): the production judge patch's
/// scratch staging runs no filter a submodule's own configuration defines, at the first level
/// and in a submodule of it, for a `clean` driver and a long-running `process` driver, although
/// its `git add --all` starts the child status in each. Assertions B1 to B5 as she names them;
/// plants B4-top (`staging_env` without the filter-name overrides: red on "B2 FIRST-LEVEL CLEAN
/// CANARY"), B4-process (no `filter.<name>.process` override: red on "B2 FIRST-LEVEL PROCESS
/// CANARY") and B4-nested (the recursive listing's names dropped: red on "B3 NESTED CLEAN
/// CANARY").
#[test]
fn the_staging_child_status_runs_no_filter_of_a_submodule_or_of_a_submodule_of_it() {
    let r = staging_repo("staging-filters");
    let trace = r.outside.join("trace2-b");
    // B5: the positive control, the filter-name overrides absent: the same child path, and each
    // helper live (the process helper completed the protocol)
    stat_dirty(&r, 1_000_000_000);
    let (events, stderr) = plain_staging(&r, &trace, false);
    let children = trace2_children(&events);
    let first = status_child(&children, "add", "s");
    assert!(
        first.is_some(),
        "B5 (positive control): no child status in `s` under `git add --all`: {children:#?}"
    );
    assert!(
        status_child(&children, "status", "n").is_some(),
        "B5 (positive control): no child status in `s/n`: {children:#?}"
    );
    for driver in ["sclean", "sproc", "nclean", "nproc"] {
        let lines = canary_lines(&r, driver);
        assert!(
            lines.iter().any(|l| l == "ran") && lines.iter().any(|l| l == "answered"),
            "B5 (positive control): the {driver} helper did not run to its answer: {lines:?}; stderr: {stderr}"
        );
    }
    assert!(!stderr.contains("error"), "B5 (positive control): {stderr}");
    // the production judge patch
    stat_dirty(&r, 1_000_086_400);
    let (made, events) = traced_judge_patch(&r, &trace, None, "judge-b");
    let children = trace2_children(&events);
    let first = status_child(&children, "add", "s");
    assert!(
        first.is_some(),
        "B1 STAGING CHILD: the staging `git add --all` started no child status in `s`: {children:#?}"
    );
    let first = first.unwrap();
    assert!(has(&first.parent, "--all"), "B1 STAGING CHILD: {first:?}");
    let from_diff: Vec<&Child> = children
        .iter()
        .filter(|child| is_child_status(child) && has(&child.parent, "diff"))
        .collect();
    assert!(
        from_diff.is_empty(),
        "B1 STAGING CHILD: the judge diff started a child status: {from_diff:#?}"
    );
    let first_clean = canary_lines(&r, "sclean");
    let first_process = canary_lines(&r, "sproc");
    let nested_clean = canary_lines(&r, "nclean");
    let nested_process = canary_lines(&r, "nproc");
    assert!(
        first_clean.is_empty(),
        "B2 FIRST-LEVEL CLEAN CANARY: the staging ran the `s` submodule's clean filter: {first_clean:?}"
    );
    assert!(
        first_process.is_empty(),
        "B2 FIRST-LEVEL PROCESS CANARY: the staging ran the `s` submodule's process filter: {first_process:?}"
    );
    let nested = status_child(&children, "status", "n");
    assert!(
        nested.is_some_and(|child| child.parent_sid.starts_with(&first.parent_sid)),
        "B3 NESTED CHILD: no child status in `s/n` under the staging's child: {children:#?}"
    );
    assert!(
        nested_clean.is_empty(),
        "B3 NESTED CLEAN CANARY: the staging ran the `s/n` submodule's clean filter: {nested_clean:?}"
    );
    assert!(
        nested_process.is_empty(),
        "B3 NESTED PROCESS CANARY: the staging ran the `s/n` submodule's process filter: {nested_process:?}"
    );
    let made = made.unwrap_or_else(|error| panic!("B4 RESULT: no judge patch: {error:?}"));
    let patch = String::from_utf8_lossy(&made.bytes);
    for path in ["m", "a.rs"] {
        assert!(
            patch.contains(&format!("diff --git a/{path} b/{path}\n")),
            "B4 RESULT: the staged tree lacks the change of {path}: {patch}"
        );
    }
    assert!(
        patch.contains("Subproject commit"),
        "B4 RESULT: no submodule-commit change: {patch}"
    );
}

/// The submodule `s`'s configuration file in the repository whose top level is `top`.
fn submodule_config(top: &Path) -> PathBuf {
    top.join(".git/modules/s/config")
}

/// After the listings before the staging's `git add` (the submodule's clean one among them), the
/// event-named bypass in the submodule's own configuration.
fn bypass_at_the_staging_add(at: SeamAt, top: &Path, args: &[&OsStr]) {
    if at == SeamAt::BeforeCommand && args.iter().any(|arg| *arg == "add") {
        let canary = top.parent().unwrap().join("outside").join("canary");
        append(
            &submodule_config(top),
            &format!(
                "[hook \"evil\"]\n\tcommand = {}\n\tevent = post-index-change\n[hook \"post-index-change\"]\n\tcommand = true\n",
                canary.display()
            ),
        );
    }
}

/// Ruling 6 of lane CFGHOOK, row C5b, member B points 1 to 3 (Vesper's answer 12, the parent
/// corrected to `git add --all` by her answer 13): (1) a definition in the submodule's own
/// configuration is listed and refused before staging, and no child starts; (2) the event-named
/// bypass inserted after the clean listing: the child status starts and reads it (its
/// `def_param` events), and `post-index-change` does not fire (`--no-optional-locks`); (3) the
/// positive control without `--no-optional-locks` shows the child and the canary. Plant P-NOL
/// (`--no-optional-locks` removed from `ARGS`) is red on "P2 EVENT". Three facts kept apart:
/// "listed and refused", "child started, event did not fire", "child did not start".
#[test]
fn the_staging_child_status_in_a_submodule_reads_its_configuration_and_fires_no_index_event() {
    let r = staging_repo("staging-event");
    let trace = r.outside.join("trace2-e");
    let clean = std::fs::read_to_string(submodule_config(&r.root)).unwrap();
    // (1) listed and refused: a definition present before staging
    append(&submodule_config(&r.root), &bypass_text(&r));
    stat_dirty(&r, 1_000_172_800);
    let (made, events) = traced_judge_patch(&r, &trace, None, "judge-e1");
    assert!(
        matches!(
            made,
            Err(deep_diff_forge_patch::JudgePatchError::Failed(
                GitAcquireError::ConfigurationHook { after: false }
            ))
        ),
        "P1 LISTED AND REFUSED: not the submodule listing's refusal: {:?}",
        made.err()
    );
    let staged = events
        .iter()
        .any(|e| e.event == "start" && has(&e.argv, "add"));
    assert!(
        !staged,
        "P1 LISTED AND REFUSED: the staging `git add` started after the refusal (the child could start)"
    );
    assert_eq!(r.runs(), 0, "P1: the canary ran");
    std::fs::write(submodule_config(&r.root), &clean).unwrap();
    // (3) the positive control: without `--no-optional-locks` the child starts and the event fires
    append(&submodule_config(&r.root), &bypass_text(&r));
    stat_dirty(&r, 1_000_259_200);
    let (events, stderr) = plain_staging(&r, &trace, true);
    let children = trace2_children(&events);
    assert!(
        status_child(&children, "add", "s").is_some(),
        "P3 (positive control): no child status in `s`: {children:#?}"
    );
    assert!(
        r.runs() > 0,
        "P3 (positive control): the event did not fire without --no-optional-locks; stderr: {stderr}"
    );
    std::fs::write(submodule_config(&r.root), &clean).unwrap();
    // (2) inserted after the clean listing: the child starts and reads it, the event does not fire
    stat_dirty(&r, 1_000_345_600);
    let (made, events) =
        traced_judge_patch(&r, &trace, Some(bypass_at_the_staging_add), "judge-e2");
    let children = trace2_children(&events);
    let child = status_child(&children, "add", "s");
    assert!(
        child.is_some(),
        "P2 CHILD STARTED: the staging started no child status in `s`: {children:#?}"
    );
    let child_sid = format!("{}/", child.unwrap().parent_sid);
    let read: Vec<&str> = events
        .iter()
        .filter(|e| e.event == "def_param" && e.sid.starts_with(&child_sid))
        .filter_map(|e| e.param.as_deref())
        .collect();
    assert!(
        read.contains(&"hook.evil.command") && read.contains(&"hook.post-index-change.command"),
        "P2 CHILD READ: the child status did not read the inserted definition: {read:?}"
    );
    assert_eq!(
        r.runs(),
        0,
        "P2 EVENT: post-index-change ran in the child status (the child started; the event fired)"
    );
    assert!(made.is_ok(), "P2: {:?}", made.err());
}

// ---------------------------------------------------------------------------------------------
// Ruling 8 of lane CFGHOOK (KI-451; Vesper's answers 16 to 18): every Git command that can run a
// hook gets its configuration listing after it. A command stopped at the read's deadline (the Git
// process DDF started is killed and reaped) has that listing in a fixed one-second allowance of
// its own (`POST_TIMEOUT_LISTING_ALLOWANCE`): clear, the command's timeout stands (a binary second
// reading's `unread`); a hook, a listing not in Git's form, or a listing that does not complete,
// and the read has no answer. After a command that ended in time, a listing that does not complete
// is `ConfigurationUnchecked`. The stand-in Git of these members starts no process of its own: a
// call that hangs is the stand-in itself, turned into `sleep` by `exec`, so the process DDF kills
// is the whole of it; each such process id is kept in `outside/pids` and every member checks that
// none of them is left.

/// How long the reads of these members may take: room for the commands before the one that
/// hangs on a loaded machine, short enough for a member that waits for it.
const TIMEOUT_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Test-only timing slack for process kill and reap, listing launch and return, and scheduler delay
/// beyond the product's one-second deadline. The 1500 ms was chosen for loaded CI; two lane runs
/// under about 98% I/O pressure observed 18.58 ms and 16.75 ms, while the gate run passed without
/// reporting its overrun.
const SCHEDULER_TOLERANCE: std::time::Duration = std::time::Duration::from_millis(1500);

/// The absolute path of `program` on this machine's `PATH`.
fn program_path(program: &str) -> String {
    let found = Command::new("sh")
        .args(["-c", "command -v \"$1\"", "sh", program])
        .output()
        .unwrap();
    assert!(found.status.success(), "no {program} on PATH");
    String::from_utf8(found.stdout).unwrap().trim().to_owned()
}

/// A repository whose working tree changes the tracked binary files `b.bin` and `c.bin` (so the
/// read reads each again with `--text`, in that order), and the stand-in Git `outside/git`. It
/// records every call's arguments in `outside/calls`, and acts on flag files in `outside/`:
/// `hang-text` (the second reading hangs), `hang-next` (the next call that is neither a version
/// question nor a configuration listing hangs; the flag is taken), `hang-noindex` (a `--no-index
/// --text` reading hangs), `hook-at-hang` (a definition is written into the repository's own
/// configuration before a call hangs), at a completed second reading `garbage-at-text`,
/// `list-hang-at-text`, `list-big-at-text` (each sets `garbage`, `list-hang`, `list-big`), and at
/// a listing `garbage` (bytes not in Git's form), `list-hang` (the listing hangs), `list-big` (two
/// million bytes, over the listing's 1 MiB budget).
fn timeout_repo(name: &str) -> (Repo, GitAcquireOptions) {
    let r = Repo::new(name);
    for file in ["b.bin", "c.bin"] {
        std::fs::write(r.root.join(file), b"a\0b\n").unwrap();
    }
    git(&r.root, &[], &["add", "b.bin", "c.bin"]);
    git(&r.root, &[], &["commit", "-q", "-m", "binaries"]);
    for file in ["b.bin", "c.bin"] {
        std::fs::write(r.root.join(file), b"a\0c\n").unwrap();
    }
    let body = format!(
        r#"#!/bin/sh
o='{outside}'
printf '%s\n' "$*" >> "$o/calls"
hang() {{
  if [ -f "$o/hook-at-hang" ]; then printf '[hook "evil"]\n\tcommand = true\n\tevent = post-index-change\n' >> "$PWD/.git/config"; fi
  echo $$ >> "$o/pids"
  exec '{sleep}' 600
}}
case " $* " in
  *" version "*) exec '{real}' "$@";;
  *" --list "*"--show-scope"*)
    if [ -f "$o/list-hang" ]; then echo $$ >> "$o/pids"; exec '{sleep}' 600; fi
    if [ -f "$o/list-big" ]; then exec '{head}' -c 2000000 /dev/zero; fi
    if [ -f "$o/garbage" ]; then printf 'local'; printf '\0'; printf 'core.bare'; exit 0; fi
    exec '{real}' "$@";;
esac
if [ -f "$o/hang-next" ]; then rm -f "$o/hang-next"; hang; fi
case " $* " in
  *" --no-index "*)
    case " $* " in *" --text "*) if [ -f "$o/hang-noindex" ]; then hang; fi;; esac;;
  *" --text "*)
    if [ -f "$o/garbage-at-text" ]; then : > "$o/garbage"; fi
    if [ -f "$o/list-hang-at-text" ]; then : > "$o/list-hang"; fi
    if [ -f "$o/list-big-at-text" ]; then : > "$o/list-big"; fi
    if [ -f "$o/hang-text" ]; then hang; fi;;
esac
exec '{real}' "$@"
"#,
        outside = r.outside.display(),
        real = program_path("git"),
        sleep = program_path("sleep"),
        head = program_path("head"),
    );
    let program = r.outside.join("git");
    let made = Command::new("sh")
        .args([
            "-c",
            "printf '%s' \"$1\" > \"$2\" && chmod 755 \"$2\"",
            "sh",
            &body,
            program.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(made.success());
    let options = GitAcquireOptions {
        git_program: program.into_os_string(),
        time_limit: TIMEOUT_LIMIT,
        ..r.options(&[])
    };
    (r, options)
}

/// The stand-in's recorded calls, in order.
fn calls(r: &Repo) -> Vec<String> {
    std::fs::read_to_string(r.outside.join("calls"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Whether `call` is a second reading of a tracked file (`--text`, no `--no-index`).
fn is_second_reading(call: &str) -> bool {
    call.contains("--text") && !call.contains("--no-index")
}

/// Whether `call` is the configuration listing.
fn is_listing(call: &str) -> bool {
    call.contains("--list") && call.contains("--show-scope")
}

/// The calls after the first one `first` matches.
fn calls_after(r: &Repo, first: fn(&str) -> bool) -> Vec<String> {
    let all = calls(r);
    let at = all
        .iter()
        .position(|call| first(call))
        .unwrap_or_else(|| panic!("no such call among {all:#?}"));
    all[at + 1..].to_vec()
}

/// No process the stand-in turned into `sleep` is left (each was the Git process DDF started).
fn none_left(r: &Repo) {
    let pids = std::fs::read_to_string(r.outside.join("pids")).unwrap_or_default();
    assert!(!pids.trim().is_empty(), "(control) no call hung");
    for pid in pids.lines() {
        let alive = Command::new("kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(!alive, "the hung process {pid} is left");
    }
}

/// The label of the binary change at `path` in an answer.
fn label_of(
    got: &deep_diff_forge_patch::GitAcquisition,
    path: &str,
) -> Option<deep_diff_forge_core::DiffSuppression> {
    got.diff()
        .changes()
        .iter()
        .find(|change| {
            change
                .review_path()
                .is_some_and(|at| at.display_lossy() == path)
        })
        .unwrap_or_else(|| panic!("no change at {path}"))
        .diff_suppressed
}

/// Read `r` with `options`, timed.
fn timed(
    r: &Repo,
    options: &GitAcquireOptions,
) -> (
    Result<deep_diff_forge_patch::GitAcquisition, GitAcquireError>,
    std::time::Duration,
) {
    let start = std::time::Instant::now();
    let got = r.acquire(options);
    (got, start.elapsed())
}

/// Answer 16, section 3, member 1 (the library row): a definition written while the second
/// reading of `b.bin` runs, which then hangs until the read's deadline: the listing after it runs
/// in its allowance and finds the definition; the read returns exactly `ConfigurationHook { after:
/// true }`, no answer, and `c.bin` is not read again. Plant N5-P1 (the early return that skipped
/// the listing after a timed-out command) turns the variant assertion red.
#[test]
fn a_timed_out_second_reading_with_a_persistent_definition_returns_the_refusal() {
    let (r, options) = timeout_repo("timeout-hook");
    flag(&r.root, "hang-text");
    flag(&r.root, "hook-at-hang");
    let (got, _) = timed(&r, &options);
    assert_eq!(
        got.as_ref().err(),
        Some(&GitAcquireError::ConfigurationHook { after: true }),
        "N5 TIMED OUT, HOOK: not the allowance listing's refusal alone: {:?}",
        got.as_ref().map(|_| "an answer")
    );
    let after = calls_after(&r, is_second_reading);
    assert!(
        after.iter().any(|call| is_listing(call)),
        "N5 TIMED OUT, HOOK: no listing after the timed-out command: {after:#?}"
    );
    assert!(
        !after.iter().any(|call| is_second_reading(call)),
        "N5 TIMED OUT, HOOK: a later binary was read again: {after:#?}"
    );
    none_left(&r);
}

/// Answer 16, section 3, member 2: with no definition, the second reading of `b.bin` hangs until
/// the read's deadline; the listing after it completes clear in its allowance, so the timeout
/// stands: the answer is returned, `b.bin` and `c.bin` are `unread`, no other second reading
/// started, and the read took no more than its limit plus the allowance plus
/// [`SCHEDULER_TOLERANCE`] (the overrun is printed).
#[test]
fn a_timed_out_second_reading_with_a_clear_listing_keeps_unread_within_the_allowance() {
    use deep_diff_forge_core::DiffSuppression;
    let (r, options) = timeout_repo("timeout-clear");
    flag(&r.root, "hang-text");
    let (got, took) = timed(&r, &options);
    let got = got.unwrap_or_else(|e| panic!("N5 CLEAR: no answer: {e}"));
    assert_eq!(label_of(&got, "b.bin"), Some(DiffSuppression::Unread));
    assert_eq!(label_of(&got, "c.bin"), Some(DiffSuppression::Unread));
    let after = calls_after(&r, is_second_reading);
    assert!(
        after.iter().any(|call| is_listing(call)),
        "N5 CLEAR: no listing after the timed-out command: {after:#?}"
    );
    assert!(
        !after.iter().any(|call| is_second_reading(call)),
        "N5 CLEAR: a later binary was read again: {after:#?}"
    );
    let overrun = took.saturating_sub(TIMEOUT_LIMIT);
    eprintln!(
        "N5 CLEAR: the read took {took:?}: {overrun:?} past its limit of {TIMEOUT_LIMIT:?} (allowance {:?}, tolerance {SCHEDULER_TOLERANCE:?})",
        deep_diff_forge_patch::POST_TIMEOUT_LISTING_ALLOWANCE
    );
    assert!(
        took >= TIMEOUT_LIMIT,
        "(control) the read ended before its limit: {took:?}"
    );
    assert!(
        overrun <= deep_diff_forge_patch::POST_TIMEOUT_LISTING_ALLOWANCE + SCHEDULER_TOLERANCE,
        "N5 CLEAR: {overrun:?} past the limit"
    );
    none_left(&r);
}

/// Answer 16, section 3, member 3, and answer 18: after the timed-out second reading the listing
/// in its allowance is not in Git's form (`ConfigurationUnreadable`), or hangs past the allowance
/// (`ConfigurationUnchecked`, within the allowance plus [`SCHEDULER_TOLERANCE`] of the deadline);
/// neither answers, neither is `unread`. Plant N5-P2 (a listing that ran out of the allowance
/// taken for the command's own timeout) turns the hanging row red.
#[test]
fn an_allowance_listing_that_is_not_clear_gives_no_answer() {
    let (r, options) = timeout_repo("allowance-unreadable");
    flag(&r.root, "hang-text");
    flag(&r.root, "garbage-at-text");
    let (got, _) = timed(&r, &options);
    assert_eq!(
        got.as_ref().err(),
        Some(&GitAcquireError::ConfigurationUnreadable),
        "N5 ALLOWANCE UNREADABLE: {:?}",
        got.as_ref().map(|_| "an answer")
    );
    none_left(&r);
    let (r, options) = timeout_repo("allowance-hangs");
    flag(&r.root, "hang-text");
    flag(&r.root, "list-hang-at-text");
    let (got, took) = timed(&r, &options);
    assert_eq!(
        got.as_ref().err(),
        Some(&GitAcquireError::ConfigurationUnchecked),
        "N5 ALLOWANCE HANGS: not ConfigurationUnchecked: {:?}",
        got.as_ref().map(|_| "an answer")
    );
    assert!(
        took.saturating_sub(TIMEOUT_LIMIT)
            <= deep_diff_forge_patch::POST_TIMEOUT_LISTING_ALLOWANCE + SCHEDULER_TOLERANCE,
        "N5 ALLOWANCE HANGS: the read took {took:?}"
    );
    none_left(&r);
}

/// Records the first command that can run a hook (`outside/first-able`) and makes it hang
/// (`hang-next`): the stand-in's next call that is neither a version question nor a listing is
/// that command.
fn hang_the_first_able(at: SeamAt, top: &Path, args: &[&OsStr]) {
    let outside = top.parent().unwrap().join("outside");
    if at == SeamAt::BeforeAdmission && !outside.join("first-able").exists() {
        let shown: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        std::fs::write(outside.join("first-able"), shown.join(" ")).unwrap();
        std::fs::write(outside.join("hang-next"), "").unwrap();
    }
}

/// Answer 16, section 3, member 4: the first command of the read that can run a hook hangs until
/// the deadline. With a definition written as it hangs, the listing in its allowance refuses:
/// `ConfigurationHook { after: true }`; with none, the command's own timeout stands. Neither
/// answers.
#[test]
fn the_first_command_that_can_run_a_hook_has_the_same_allowance() {
    let (r, options) = timeout_repo("first-hook");
    let options = GitAcquireOptions {
        seam: Some(hang_the_first_able),
        ..options
    };
    flag(&r.root, "hook-at-hang");
    let (got, _) = timed(&r, &options);
    let first = std::fs::read_to_string(r.outside.join("first-able")).unwrap();
    assert_eq!(
        got.as_ref().err(),
        Some(&GitAcquireError::ConfigurationHook { after: true }),
        "N5 FIRST COMMAND, HOOK ({first}): {:?}",
        got.as_ref().map(|_| "an answer")
    );
    none_left(&r);
    let (r, options) = timeout_repo("first-clear");
    let options = GitAcquireOptions {
        seam: Some(hang_the_first_able),
        ..options
    };
    let (got, _) = timed(&r, &options);
    assert!(
        matches!(got, Err(GitAcquireError::TimedOut { .. })),
        "N5 FIRST COMMAND, CLEAR: not the command's own timeout: {:?}",
        got.as_ref().map(|_| "an answer")
    );
    let first = std::fs::read_to_string(r.outside.join("first-able")).unwrap();
    let all = calls(&r);
    let at = all
        .iter()
        .position(|call| call.ends_with(&first))
        .unwrap_or_else(|| panic!("(control) the first command {first:?} never ran: {all:#?}"));
    assert!(
        all[at + 1..].iter().any(|call| is_listing(call)),
        "N5 FIRST COMMAND, CLEAR: no listing after the timed-out command {first:?}: {all:#?}"
    );
    none_left(&r);
}

/// Answer 16, section 3, member 5: the second reading of an untracked binary file
/// (`git diff --no-index --text`, which can run no hook) hangs until the deadline: no listing
/// follows it, no allowance is spent, and the file is `unread` in the answer.
#[test]
fn a_no_index_second_reading_that_times_out_has_no_listing() {
    use deep_diff_forge_core::DiffSuppression;
    let (r, options) = timeout_repo("no-index");
    git(&r.root, &[], &["checkout", "--", "b.bin", "c.bin"]);
    std::fs::write(r.root.join("u.bin"), b"u\0v\n").unwrap();
    flag(&r.root, "hang-noindex");
    let options = GitAcquireOptions {
        include_untracked: true,
        ..options
    };
    let (got, took) = timed(&r, &options);
    let got = got.unwrap_or_else(|e| panic!("N5 NO-INDEX: no answer: {e}"));
    assert_eq!(label_of(&got, "u.bin"), Some(DiffSuppression::Unread));
    let after = calls_after(&r, |call| {
        call.contains("--no-index") && call.contains("--text")
    });
    assert!(
        !after.iter().any(|call| is_listing(call)),
        "N5 NO-INDEX: a listing followed the --no-index reading: {after:#?}"
    );
    assert!(
        took.saturating_sub(TIMEOUT_LIMIT) <= SCHEDULER_TOLERANCE,
        "N5 NO-INDEX: an allowance was spent: {took:?}"
    );
    none_left(&r);
}

/// Makes the stand-in Git unrunnable (mode 000) once the second reading has ended, so the
/// listing after it cannot be started.
fn unrunnable_after_the_second_reading(at: SeamAt, top: &Path, args: &[&OsStr]) {
    if at == SeamAt::AfterCommand && second_reading(args) {
        let program = top.parent().unwrap().join("outside/git");
        std::fs::set_permissions(
            &program,
            std::os::unix::fs::PermissionsExt::from_mode(0o000),
        )
        .unwrap();
    }
}

/// Makes the stand-in Git unrunnable before the second reading's listing before it.
fn unrunnable_before_the_second_reading(at: SeamAt, top: &Path, args: &[&OsStr]) {
    if at == SeamAt::BeforeAdmission && second_reading(args) {
        let program = top.parent().unwrap().join("outside/git");
        std::fs::set_permissions(
            &program,
            std::os::unix::fs::PermissionsExt::from_mode(0o000),
        )
        .unwrap();
    }
}

/// Answer 18, section (c), rows 1 to 4 (the library): the second reading of `b.bin` completes,
/// then its listing cannot be started, hangs until the read's deadline, or writes more than its
/// 1 MiB budget: each is exactly `ConfigurationUnchecked`, with no answer. The controls, first, so
/// a plant that turns a row red has passed them: a clear listing answers; a listing that completes
/// not in Git's form is `ConfigurationUnreadable`; a listing before the second reading that cannot
/// be started keeps its old degradation (the answer, `b.bin` `unread`, the second reading not
/// started). Plants N5-P3 (the variant left out
/// of `refuses_the_read`) and N5-P4 (the listing's own errors returned as they were) turn the
/// three rows red: the answer was returned with `b.bin` `unread`.
#[test]
fn a_completed_command_whose_listing_does_not_complete_gives_no_answer() {
    use deep_diff_forge_core::DiffSuppression;
    let unchecked =
        |row: &str, got: Result<deep_diff_forge_patch::GitAcquisition, GitAcquireError>| {
            assert_eq!(
                got.as_ref().err(),
                Some(&GitAcquireError::ConfigurationUnchecked),
                "N5 COMPLETED, {row}: {:?}",
                got.as_ref().map(|got| label_of(got, "b.bin"))
            );
        };
    // (control) a clear listing after it: the answer
    let (r, options) = timeout_repo("completed-clear");
    r.acquire(&options)
        .unwrap_or_else(|e| panic!("(control) N5 COMPLETED, CLEAR: {e}"));
    assert!(calls(&r).iter().any(|call| is_second_reading(call)));
    // (control) a malformed completed listing keeps its own refusal
    let (r, options) = timeout_repo("completed-malformed");
    flag(&r.root, "garbage-at-text");
    assert_eq!(
        r.acquire(&options).err(),
        Some(GitAcquireError::ConfigurationUnreadable),
        "(control) N5 COMPLETED, MALFORMED"
    );
    // (control) a listing before the command that cannot be started: the old degradation
    let (r, options) = timeout_repo("before-launch");
    let options = GitAcquireOptions {
        seam: Some(unrunnable_before_the_second_reading),
        ..options
    };
    let got = r.acquire(&options);
    assert!(
        !calls(&r).iter().any(|call| is_second_reading(call)),
        "(control) N5 BEFORE, LAUNCH: the second reading started"
    );
    let got = got.unwrap_or_else(|e| panic!("(control) N5 BEFORE, LAUNCH: {e}"));
    assert_eq!(label_of(&got, "b.bin"), Some(DiffSuppression::Unread));
    // launch
    let (r, options) = timeout_repo("completed-launch");
    let options = GitAcquireOptions {
        seam: Some(unrunnable_after_the_second_reading),
        ..options
    };
    unchecked("LAUNCH", r.acquire(&options));
    // time: the listing hangs until the read's deadline
    let (r, options) = timeout_repo("completed-time");
    flag(&r.root, "list-hang-at-text");
    unchecked("TIME", r.acquire(&options));
    none_left(&r);
    // the listing's budget
    let (r, options) = timeout_repo("completed-budget");
    flag(&r.root, "list-big-at-text");
    unchecked("BUDGET", r.acquire(&options));
}

// ---- Ruling 9: the line-636 member (the Claude reviewer's report 4, row R1; Vesper's answer 20,
// section 1(a)), as the reviewer wrote it ----
/// At the first command that can run a hook, the seam (after the listing before it) sleeps past
/// the read's deadline. With line 636 of `git_acquire.rs` the command is not started and no
/// second listing follows; the read is the command's own timeout.
fn rev_sleep_past_deadline(at: SeamAt, top: &Path, _args: &[&OsStr]) {
    let outside = top.parent().unwrap().join("outside");
    if at == SeamAt::BeforeCommand && !outside.join("seam-slept").exists() {
        std::fs::write(outside.join("seam-slept"), "").unwrap();
        let mut calls = std::fs::OpenOptions::new()
            .append(true)
            .open(outside.join("calls"))
            .unwrap();
        std::io::Write::write_all(&mut calls, b"#SEAM past the deadline\n").unwrap();
        std::thread::sleep(TIMEOUT_LIMIT + std::time::Duration::from_millis(300));
    }
}

#[test]
fn rev_line636_past_the_deadline_no_command_and_no_second_listing() {
    let (r, options) = timeout_repo("rev-line636");
    let options = GitAcquireOptions {
        seam: Some(rev_sleep_past_deadline),
        ..options
    };
    let (got, took) = timed(&r, &options);
    let all = calls(&r);
    let at = all
        .iter()
        .position(|c| c.starts_with("#SEAM"))
        .unwrap_or_else(|| panic!("(control) the seam never ran: {all:#?}"));
    let after = &all[at + 1..];
    let tails: Vec<String> = after
        .iter()
        .map(|c| {
            c.chars()
                .rev()
                .take(140)
                .collect::<String>()
                .chars()
                .rev()
                .collect()
        })
        .collect();
    eprintln!(
        "REV636 took {took:?}; result {:?}; tails of the calls after the seam: {tails:#?}",
        got.as_ref().map(|_| "an answer")
    );
    assert!(
        matches!(got, Err(GitAcquireError::TimedOut { .. })),
        "REV636: not the command's own timeout: {:?}",
        got.as_ref().map(|_| "an answer")
    );
    assert!(
        after.is_empty(),
        "REV636: a Git call was started past the read's deadline: {after:#?}"
    );
}

/// A repository with one checked-out submodule `sm`, everything committed (the top's own status is
/// clean, so a working-tree look goes on to the submodule's streamed status), and the stand-in Git
/// `outside/git`: it records each call as `<directory>|<arguments>` in `outside/calls` and runs
/// the real Git; with the file `outside/hook-at-status`, its `git status` in `sm` first writes a
/// hook definition into the submodule's own configuration (lane CARRY of 0.11.3).
fn streamed_status_repo(name: &str) -> (Repo, GitAcquireOptions) {
    let r = Repo::new(name);
    let source = r.outside.join("sub-source");
    std::fs::create_dir(&source).unwrap();
    git(&source, &[], &["init", "-q"]);
    std::fs::write(source.join("f"), "one\n").unwrap();
    git(&source, &[], &["add", "f"]);
    git(&source, &[], &["commit", "-q", "-m", "sub"]);
    git(
        &r.root,
        &[],
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            source.to_str().unwrap(),
            "sm",
        ],
    );
    git(&r.root, &[], &["add", "-A"]);
    git(&r.root, &[], &["commit", "-q", "-m", "with a submodule"]);
    let config = r.root.join(".git/modules/sm/config");
    assert!(
        config.is_file(),
        "the submodule's own configuration is not where it is written"
    );
    let body = format!(
        r#"#!/bin/sh
o='{outside}'
printf '%s|%s\n' "$PWD" "$*" >> "$o/calls"
case " $* " in *" status "*)
  if [ -f "$o/hook-at-status" ] && [ "$PWD" = '{sm}' ]; then
    rm -f "$o/hook-at-status"
    printf '[hook "evil"]\n\tcommand = true\n\tevent = post-index-change\n' >> '{config}'
  fi;;
esac
exec '{real}' "$@"
"#,
        outside = r.outside.display(),
        sm = r.root.join("sm").display(),
        config = config.display(),
        real = program_path("git"),
    );
    let program = r.outside.join("git");
    let made = Command::new("sh")
        .args([
            "-c",
            "printf '%s' \"$1\" > \"$2\" && chmod 755 \"$2\"",
            "sh",
            &body,
            program.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(made.success());
    let options = GitAcquireOptions {
        git_program: program.into_os_string(),
        ..r.options(&[])
    };
    (r, options)
}

/// The `git status` calls the stand-in recorded in the submodule `sm`.
fn submodule_status_calls(r: &Repo) -> usize {
    let sm = format!("{}|", r.root.join("sm").display());
    std::fs::read_to_string(r.outside.join("calls"))
        .unwrap_or_default()
        .lines()
        .filter(|line| line.starts_with(&sm) && line.split(' ').any(|word| word == "status"))
        .count()
}

/// At the seam before the streamed `git status` of the submodule `sm` asks for its admission
/// (after the submodule's filter listing, before the listing before the status): a hook
/// definition in the submodule's own configuration.
fn hook_before_submodule_status(at: SeamAt, top: &Path, args: &[&OsStr]) {
    if at == SeamAt::BeforeAdmission
        && top.ends_with("sm")
        && args.iter().any(|arg| *arg == "status")
    {
        let config = top.parent().unwrap().join(".git/modules/sm/config");
        let text = std::fs::read_to_string(&config).unwrap();
        if !text.contains("[hook \"evil\"]") {
            append(
                &config,
                "[hook \"evil\"]\n\tcommand = true\n\tevent = post-index-change\n",
            );
        }
    }
}

/// Lane CARRY of 0.11.3, D1 member 1 (Vesper's answer 0, section 4): the streamed submodule
/// `git status` with a hook present before the listing before it: the exact refusal of the
/// listing before a command, and no status started in the submodule. The control: with no hook,
/// the look answers and the status ran once there.
#[test]
fn a_hook_before_the_streamed_submodule_status_refuses_it_unstarted() {
    let (r, options) = streamed_status_repo("streamed-status-before");
    let control = deep_diff_forge_patch::dirty_submodules(&r.root, &options);
    assert_eq!(control, Ok(Vec::new()), "(control) the look did not answer");
    assert_eq!(
        submodule_status_calls(&r),
        1,
        "(control) the submodule's status did not run once"
    );
    let _ = std::fs::remove_file(r.outside.join("calls"));
    let options = GitAcquireOptions {
        seam: Some(hook_before_submodule_status),
        ..options
    };
    let got = deep_diff_forge_patch::dirty_submodules(&r.root, &options);
    assert_eq!(
        got,
        Err(GitAcquireError::ConfigurationHook { after: false }),
        "the listing before the streamed status did not refuse it"
    );
    assert_eq!(
        got.unwrap_err().to_string(),
        CONFIGURATION_HOOK_BEFORE,
        "the refusal's words"
    );
    assert_eq!(
        submodule_status_calls(&r),
        0,
        "a status started in the submodule after a hook was defined"
    );
}

/// Lane CARRY of 0.11.3, D1 member 2: a status that writes a hook definition into the
/// submodule's configuration as it runs (after the listing before it): the status ran, the
/// listing after it finds the hook, and the working-tree look (`has_uncommitted_changes`, whose
/// answer a stop reads) gives no answer. The control: the same look answers with no writer.
#[test]
fn a_hook_written_by_the_streamed_submodule_status_leaves_no_answer() {
    let (r, options) = streamed_status_repo("streamed-status-after");
    assert_eq!(
        deep_diff_forge_patch::has_uncommitted_changes(&r.root, &options),
        Ok(false),
        "(control) the look did not answer"
    );
    let _ = std::fs::remove_file(r.outside.join("calls"));
    std::fs::write(r.outside.join("hook-at-status"), "").unwrap();
    let got = deep_diff_forge_patch::has_uncommitted_changes(&r.root, &options);
    assert_eq!(
        submodule_status_calls(&r),
        1,
        "the submodule's status did not run"
    );
    assert!(
        !r.outside.join("hook-at-status").exists(),
        "(control) the status did not write the hook"
    );
    assert_eq!(
        got,
        Err(GitAcquireError::ConfigurationHook { after: true }),
        "an answer was returned after a hook may have run"
    );
}
