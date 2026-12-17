// DDF integration: R02, R03, R07. CLI contract for structured Git selections, exercised through the compiled binary against a real temporary repository.
// Design/status: docs/RECOMMENDATION_INTEGRATION.md#patch-truth
// Module index: docs/RECOMMENDATION_INTEGRATION.md#patch-truth
//! `--git-working-tree`, `--git-staged`, `--git-range`: flag conflicts are
//! usage errors, outputs reuse the `--stdin-patch` documents, and paths come
//! from raw records.
#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives real processes, the environment and wall-clock time"
)]

use deep_diff_forge_testkit::Scratch;
use std::path::{Path, PathBuf};
use std::process::Command;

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
        ])
        .args(["-c", "commit.gpgSign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn ddf(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .envs(ISOLATE)
        .args(args)
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// A repository path and the scratch directory that holds it, removed on drop.
struct Repo(
    PathBuf,
    #[expect(dead_code, reason = "held for its Drop, which removes the directory")] Scratch,
);

impl Repo {
    fn arg(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

/// Committed base, then a Unicode edit, a mode-only change under `x b/y`, and
/// an untracked file.
fn repo(name: &str, dirty: bool) -> Repo {
    use std::os::unix::fs::PermissionsExt as _;
    let scratch = Scratch::new(&format!("cli-git-{name}"));
    std::fs::create_dir_all(scratch.join("x b")).unwrap();
    let r = Repo(scratch.path().to_owned(), scratch);
    git(&r.0, &["init", "-q"]);
    std::fs::write(r.0.join("café.txt"), b"old\n").unwrap();
    std::fs::write(r.0.join("x b/y"), b"y\n").unwrap();
    std::fs::set_permissions(r.0.join("x b/y"), std::fs::Permissions::from_mode(0o644)).unwrap();
    git(&r.0, &["add", "-A"]);
    git(&r.0, &["commit", "-q", "-m", "base"]);
    if dirty {
        std::fs::write(r.0.join("café.txt"), b"new\n").unwrap();
        std::fs::set_permissions(r.0.join("x b/y"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        std::fs::write(r.0.join("untracked.txt"), b"u\n").unwrap();
    }
    r
}

fn json(text: &str) -> serde_json::Value {
    serde_json::from_str(text).unwrap_or_else(|e| panic!("{e}: {text}"))
}

/// Negative control: without the explicit check these combinations would run
/// one input source and silently ignore the other flag.
#[test]
fn conflicting_input_flags_are_usage_errors() {
    for args in [
        &["--stdin-patch", "--git-staged"][..],
        &["--stdin-patch", "--json", "--git-working-tree"],
        &["--git-staged", "--stdin-patch"],
        &["--git-staged", "--git-working-tree"],
        &["--git-range"],
        &["--git-range", "--json"],
        &["--git-range", "HEAD"],
        &["--git-staged", "--include-untracked"],
        &["--git-working-tree", "--repo"],
    ] {
        let (code, stdout, stderr) = ddf(args);
        assert_eq!(code, 2, "{args:?}: {stderr}");
        assert!(stdout.is_empty(), "{args:?}");
        assert!(stderr.starts_with("error: "), "{args:?}: {stderr}");
    }
}

/// Negative control: if `--git-working-tree` were stdin capture, the untracked file would be
/// missing (and, before the 2026-11-01 header split, `x b/y` would have been named `y`).
#[test]
fn working_tree_json_names_raw_paths_and_includes_untracked() {
    let r = repo("wt", true);
    let (code, stdout, stderr) = ddf(&[
        "--git-working-tree",
        "--include-untracked",
        "--repo",
        r.arg(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stderr}");
    let doc = json(&stdout);
    assert_eq!(doc["schema"], "deep-diff-forge.review.v0");
    let mut paths: Vec<&str> = doc["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    paths.sort_unstable();
    assert_eq!(paths, ["café.txt", "untracked.txt", "x b/y"]);

    // The acquisition document seals the same bytes as the review document.
    let (code, meta, stderr) = ddf(&[
        "--git-working-tree",
        "--include-untracked",
        "--repo",
        r.arg(),
        "--acquisition-json",
    ]);
    assert_eq!(code, 0, "{stderr}");
    let meta = json(&meta);
    assert_eq!(meta["schema"], "deep-diff-forge.git-acquisition.v0");
    assert_eq!(meta["input_sha256"], doc["input_sha256"]);
    let spacey = meta["changes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["new_path"]["utf8"] == "x b/y")
        .unwrap();
    assert_eq!(spacey["new_path"]["hex"], "7820622f79");
    assert_eq!(
        (spacey["old_mode"].as_str(), spacey["new_mode"].as_str()),
        (Some("100644"), Some("100755"))
    );
    let untracked = meta["changes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["origin"] == "untracked")
        .unwrap();
    assert_eq!(untracked["status"], "added");

    // Without --include-untracked the file is absent; rank uses the same files.
    let (code, ranked, _) = ddf(&["--git-working-tree", "--repo", r.arg(), "--rank", "--json"]);
    assert_eq!(code, 0);
    let ranked = json(&ranked);
    assert_eq!(ranked["schema"], "deep-diff-forge.rank.v0");
    assert_eq!(ranked["ranked"].as_array().unwrap().len(), 2);
}

/// Negative control: without the guards a clean tree would look like a
/// zero-risk review.
#[test]
fn clean_tree_with_require_hunks_is_refused() {
    let r = repo("clean", false);
    let (code, stdout, stderr) = ddf(&["--git-working-tree", "--repo", r.arg(), "--require-hunks"]);
    assert_eq!(code, 7, "{stderr}");
    assert_eq!(stdout, "");
    let (code, stdout, _) = ddf(&["--git-staged", "--repo", r.arg()]);
    assert_eq!(code, 0);
    assert!(stdout.contains("0 file(s) changed"));
}

#[test]
fn range_selection_reviews_commits_and_bad_revisions_fail() {
    let r = repo("range", true);
    git(&r.0, &["add", "-A"]);
    git(&r.0, &["commit", "-q", "-m", "candidate"]);
    let (code, stdout, stderr) = ddf(&["--git-range", "HEAD~1..HEAD", "--repo", r.arg()]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("3 file(s) changed"), "{stdout}");
    let (code, _, stderr) = ddf(&["--git-range", "HEAD..nope", "--repo", r.arg()]);
    assert_eq!(code, 2, "{stderr}");
}

#[test]
fn outside_a_repository_is_an_acquisition_failure() {
    let scratch = Scratch::new("cli-git-none");
    let ceiling = scratch.path().to_owned();
    let dir = Repo(scratch.join("none"), scratch);
    std::fs::create_dir_all(&dir.0).unwrap();
    // Stop discovery at the scratch directory so an enclosing repo cannot leak in.
    let out = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .envs(ISOLATE)
        .env("GIT_CEILING_DIRECTORIES", ceiling)
        .args(["--git-staged", "--repo", dir.arg()])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(3), "{stderr}");
    assert!(stdout.is_empty());
    assert!(stderr.contains("structured Git acquisition failed"));
}

/// A filter the caller's inherited `GIT_CONFIG_COUNT`/`KEY`/`VALUE` define is the caller's own
/// and runs beside a repository filter DDF turns off. Before, DDF's own entries were numbered
/// from 0, so they replaced the caller's.
#[test]
fn an_inherited_git_config_env_filter_runs_and_the_repository_filter_does_not() {
    let r = repo("inherited-config", true);
    let ran = |who: &str| r.0.join(format!(".git/ran-{who}"));
    let marker = |who: &str| format!("sh -c 'touch \"{}\"; cat'", ran(who).display());
    std::fs::write(
        r.0.join(".gitattributes"),
        "café.txt filter=user\nx*/* filter=evil\n",
    )
    .unwrap();
    git(
        &r.0,
        &["config", "filter.evil.clean", &marker("repository")],
    );
    let out = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .envs(ISOLATE)
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "filter.user.clean")
        .env("GIT_CONFIG_VALUE_0", marker("caller"))
        .args(["--git-working-tree", "--repo", r.arg(), "--json"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        ran("caller").exists(),
        "the caller's own filter did not run"
    );
    assert!(!ran("repository").exists(), "a repository filter ran");
}

/// Bug hunt 2026-11-01: `--acquisition-json` with a review mode printed the acquisition and
/// dropped the mode, and a second `--repo` was never read, each with exit 0.
#[test]
fn a_second_mode_or_a_repeated_repo_is_a_usage_error() {
    let r = repo("modes", true);
    for (args, message) in [
        (
            vec![
                "--git-working-tree",
                "--repo",
                r.arg(),
                "--acquisition-json",
                "--rank",
            ],
            "--acquisition-json and --rank are separate modes",
        ),
        (
            vec![
                "--git-staged",
                "--repo",
                r.arg(),
                "--acquisition-json",
                "--layout",
                "inline",
            ],
            "--acquisition-json and --layout are separate modes",
        ),
        (
            vec![
                "--git-working-tree",
                "--repo",
                r.arg(),
                "--repo",
                "/nonexistent",
                "--json",
            ],
            "--repo given more than once",
        ),
    ] {
        let (code, stdout, stderr) = ddf(&args);
        assert_eq!((code, stdout.as_str()), (2, ""), "{args:?}: {stderr}");
        assert!(stderr.contains(message), "{args:?}: {stderr}");
    }
}

/// Production readiness 2026-11-04: a changed file whose name is not UTF-8 is refused when its
/// `diff --git` header is read (`LossyHeader`). The exit code was 3 then; 0.10.0 makes it 4
/// (`change_input`, S3.27.f), for 3 says "may be transient, retry" and a retry never helps.
/// Linux only: macOS file systems refuse a name that is not UTF-8.
#[cfg(target_os = "linux")]
#[test]
fn a_changed_file_whose_name_is_not_utf8_exits_4() {
    use std::os::unix::ffi::OsStrExt as _;
    let scratch = Scratch::new("cli-git-latin1");
    let r = Repo(scratch.path().to_owned(), scratch);
    git(&r.0, &["init", "-q"]);
    let name = r.0.join(std::ffi::OsStr::from_bytes(b"caf\xe9.txt"));
    std::fs::write(&name, b"old\n").unwrap();
    git(&r.0, &["add", "-A"]);
    git(&r.0, &["commit", "-q", "-m", "base"]);
    std::fs::write(&name, b"new\n").unwrap();
    let (code, stdout, stderr) = ddf(&["--git-working-tree", "--repo", r.arg(), "--json"]);
    assert_eq!(code, 4, "{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("is not UTF-8"), "{stderr}");
}

/// A repository with `a.txt` and `b.rs` committed, then a change to `a.txt` staged and a change
/// to `b.rs` left unstaged, and a pre-commit hook that runs `--git-staged --json` and records
/// its exit code, standard output and standard error in `.git/ddf-*`.
fn hooked_repo(name: &str) -> Repo {
    let scratch = Scratch::new(&format!("cli-git-hook-{name}"));
    let r = Repo(scratch.path().to_owned(), scratch);
    git(&r.0, &["init", "-q"]);
    std::fs::write(r.0.join("a.txt"), b"a\n").unwrap();
    std::fs::write(r.0.join("b.rs"), b"fn main() {}\n").unwrap();
    git(&r.0, &["add", "-A"]);
    git(&r.0, &["commit", "-q", "-m", "base"]);
    std::fs::write(r.0.join("a.txt"), b"a\nmore\n").unwrap();
    git(&r.0, &["add", "a.txt"]);
    std::fs::write(
        r.0.join("b.rs"),
        b"fn main() { std::process::Command::new(\"sh\").spawn().ok(); }\n",
    )
    .unwrap();
    let hook = r.0.join(".git/hooks/pre-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    write_program(
        &hook,
        &format!(
            "#!/bin/sh\n'{}' --git-staged --json >.git/ddf-out 2>.git/ddf-err\necho $? >.git/ddf-code\n",
            env!("CARGO_BIN_EXE_deep-diff-forge")
        ),
    );
    r
}

/// Write an executable script through a child process (a file this process had open for
/// writing can still be busy when another test thread forks: ETXTBSY, KI-443).
fn write_program(path: &Path, body: &str) {
    use std::io::Write as _;
    let mut writer = Command::new("sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    writer
        .stdin
        .take()
        .unwrap()
        .write_all(body.as_bytes())
        .unwrap();
    assert!(writer.wait().unwrap().success());
}

/// What the hook recorded: exit code, standard output, standard error.
fn hook_answer(r: &Repo) -> (String, String, String) {
    let read = |name: &str| std::fs::read_to_string(r.0.join(".git").join(name)).unwrap();
    (
        read("ddf-code").trim().to_owned(),
        read("ddf-out"),
        read("ddf-err"),
    )
}

/// `git commit -a` hands its pre-commit hook a temporary index (`GIT_INDEX_FILE`), and that index
/// is what the commit records. `--git-staged` reads the repository's own index, so in that hook it
/// reviewed `a.txt` alone, exit 0, while the commit also recorded the process spawn in `b.rs`. It
/// is refused instead, as a selection this process cannot read, and names the pipe that can.
#[test]
fn a_staged_review_in_a_hook_given_another_index_is_refused_not_answered_from_the_repositorys() {
    let r = hooked_repo("commit-all");
    git(&r.0, &["commit", "-q", "-a", "-m", "all"]);
    let (code, stdout, stderr) = hook_answer(&r);
    assert_eq!(code, "2", "stdout: {stdout}\nstderr: {stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("GIT_INDEX_FILE"), "{stderr}");
    assert!(stderr.contains("git diff --cached"), "{stderr}");
}

/// A plain `git commit` also names the index to its hook (`.git/index`, relative to the working
/// tree's top), and that is the repository's own: the review is answered, both staged files and
/// nothing else.
/// An inherited `GIT_INDEX_FILE` that names an index outside the repository's Git directory is
/// not a commit hook's: the staged read is answered from the repository's own index, not refused
/// and not read from the index named.
#[test]
fn a_staged_review_given_another_repositorys_index_is_answered_from_its_own() {
    let own = repo("own-index", false);
    let other = repo("other-index", false);
    std::fs::write(own.0.join("café.txt"), b"staged\n").unwrap();
    git(&own.0, &["add", "café.txt"]);
    std::fs::write(other.0.join("other.txt"), b"other\n").unwrap();
    git(&other.0, &["add", "other.txt"]);
    let out = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .envs(ISOLATE)
        .env("GIT_INDEX_FILE", other.0.join(".git/index"))
        .args(["--git-staged", "--repo", own.arg(), "--json"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    let doc = json(&String::from_utf8_lossy(&out.stdout));
    let files = doc["files"].as_array().expect("files");
    assert_eq!(files.len(), 1, "{doc}");
    assert!(doc.to_string().contains("café.txt"), "{doc}");
    assert!(!doc.to_string().contains("other.txt"), "{doc}");
}

#[test]
fn a_staged_review_in_a_hook_given_the_repositorys_own_index_is_answered() {
    let r = hooked_repo("plain");
    git(&r.0, &["add", "b.rs"]);
    git(&r.0, &["commit", "-q", "-m", "plain"]);
    let (code, stdout, stderr) = hook_answer(&r);
    assert_eq!(code, "0", "stderr: {stderr}");
    let doc = json(&stdout);
    let files = doc["files"].as_array().expect("files");
    assert_eq!(files.len(), 2, "{doc}");
}
