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
