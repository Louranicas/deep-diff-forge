// DDF integration: R02, R03, R07. Structured Git acquisition against a real temporary repository; Git is the application oracle for the authoritative patch bytes.
// Design/status: docs/RECOMMENDATION_INTEGRATION.md#patch-truth
// Module index: docs/RECOMMENDATION_INTEGRATION.md#patch-truth
//! Real-repository fixture: Unicode, tab and newline filenames, a binary file,
//! a rename with modification, mode changes (one under a path that display
//! headers split wrongly), a deletion, a no-final-newline edit, CRLF content and
//! untracked/ignored files. Unix-only: the fixture needs byte filenames and
//! executable bits.
#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives real processes, the environment and wall-clock time"
)]

use deep_diff_forge_patch::{
    GitAcquireError, GitAcquireOptions, GitAcquisition, GitChange, GitChangeKind, GitChangeOrigin,
    GitPath, GitSelection, Indirection, StructuredDiff, acquire_checked, acquire_git,
    acquire_within, diff_files, git_version, repository_dirs,
};
use deep_diff_forge_testkit::Scratch;
use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

const ISOLATE: [(&str, &str); 2] = [
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
];

fn git_out(root: &Path, args: &[&str]) -> Vec<u8> {
    let out = Command::new("git")
        .current_dir(root)
        .envs(ISOLATE)
        .args([
            "-c",
            "user.name=ddf",
            "-c",
            "user.email=ddf@example.invalid",
        ])
        .args([
            "-c",
            "init.defaultBranch=main",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

fn git_text(root: &Path, args: &[&str]) -> String {
    String::from_utf8(git_out(root, args))
        .unwrap()
        .trim()
        .to_owned()
}

fn options(include_untracked: bool) -> GitAcquireOptions {
    GitAcquireOptions {
        include_untracked,
        env: ISOLATE
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect(),
        ..GitAcquireOptions::default()
    }
}

struct Fixture {
    root: PathBuf,
    _scratch: Scratch,
}

const TAB: &str = "tab\there.txt";
const NEWLINE: &str = "new\nline.txt";
const SPACEY: &str = "x b/y";

fn chmod(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// A program at `path` with the text `body`, written and made executable by a child process: a
/// file this process had open for writing can still be busy when another test thread forks
/// (ETXTBSY). The same as `made_program` of the library's own tests (`src/judge_patch.rs`).
fn made_program(path: &Path, body: &str) {
    let status = Command::new("sh")
        .args([
            "-c",
            "printf '%s' \"$1\" > \"$2\" && chmod 755 \"$2\"",
            "sh",
            body,
        ])
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success(), "the program was not made");
}

#[expect(
    clippy::disallowed_methods,
    reason = "door: a stub Git that hit ETXTBSY is retried after a short pause"
)]
fn pause_for_busy_stub() {
    std::thread::sleep(std::time::Duration::from_millis(10));
}

/// `acquire_git` with a freshly written stub Git. A sibling test thread that forks while the
/// stub is still open for writing holds a writable descriptor until its own `exec`, so running
/// the stub can briefly fail with ETXTBSY; that is a test-harness race, not Git behaviour, so
/// the spawn is retried.
fn acquire_stub(
    root: &Path,
    selection: &GitSelection,
    options: &GitAcquireOptions,
) -> Result<GitAcquisition, GitAcquireError> {
    for _ in 0..100 {
        match acquire_git(root, selection, options) {
            Err(GitAcquireError::Spawn { detail, .. }) if detail.contains("os error 26") => {
                pause_for_busy_stub();
            }
            other => return other,
        }
    }
    acquire_git(root, selection, options)
}

/// `git_version` with a freshly written stub Git, retried on ETXTBSY as [`acquire_stub`] is.
fn git_version_stub(root: &Path, options: &GitAcquireOptions) -> Result<String, GitAcquireError> {
    for _ in 0..100 {
        match git_version(root, options) {
            Err(GitAcquireError::Spawn { detail, .. }) if detail.contains("os error 26") => {
                pause_for_busy_stub();
            }
            other => return other,
        }
    }
    git_version(root, options)
}

/// Base commit plus a dirty working tree covering every required case.
fn fixture(name: &str) -> Fixture {
    let scratch = Scratch::new(&format!("git-acq-{name}"));
    let root = scratch.join(format!("repo-{name}"));
    std::fs::create_dir_all(root.join("x b")).unwrap();
    let fx = Fixture {
        root,
        _scratch: scratch,
    };
    let r = &fx.root;
    git_out(r, &["init", "-q"]);
    let w = |p: &str, b: &[u8]| std::fs::write(r.join(p), b).unwrap();
    w("café.txt", b"old\n");
    w(TAB, b"tab old\n");
    w(NEWLINE, b"newline old\n");
    w("bin.dat", &(0..=255u8).collect::<Vec<_>>());
    w(
        "rename-src.txt",
        (1..=20)
            .fold(String::new(), |mut text, n| {
                use std::fmt::Write as _;
                let _ = writeln!(text, "line {n}");
                text
            })
            .as_bytes(),
    );
    w("mode.sh", b"echo hi\n");
    w(SPACEY, b"spacey\n");
    w("gone.txt", b"bye\n");
    w("noeol.txt", b"a\nb\n");
    w("crlf.txt", b"one\r\ntwo\r\n");
    w(".gitignore", b"ignored.log\n");
    w("kind.txt", b"regular\n");
    chmod(&r.join("mode.sh"), 0o644);
    chmod(&r.join(SPACEY), 0o644);
    git_out(r, &["add", "-A"]);
    git_out(r, &["commit", "-q", "-m", "base"]);
    // Staged rename + modification.
    git_out(r, &["mv", "rename-src.txt", "renamed.txt"]);
    let mut renamed = std::fs::read(r.join("renamed.txt")).unwrap();
    renamed.extend_from_slice(b"line 21\n");
    w("renamed.txt", &renamed);
    git_out(r, &["add", "renamed.txt"]);
    // Unstaged edits.
    w("café.txt", b"new\n");
    w(TAB, b"tab new\n");
    w(NEWLINE, b"newline new\n");
    w("bin.dat", &(0..=255u8).rev().collect::<Vec<_>>());
    chmod(&r.join("mode.sh"), 0o755);
    chmod(&r.join(SPACEY), 0o755);
    std::fs::remove_file(r.join("gone.txt")).unwrap();
    w("noeol.txt", b"a\nc");
    w("crlf.txt", b"one\r\nTWO\r\n");
    // Type change: regular file -> symlink.
    std::fs::remove_file(r.join("kind.txt")).unwrap();
    std::os::unix::fs::symlink("crlf.txt", r.join("kind.txt")).unwrap();
    // Untracked (one Unicode, one nested) and ignored.
    std::fs::create_dir_all(r.join("nested")).unwrap();
    w("ünew.txt", b"fresh\n");
    w("nested/u.txt", b"deep\n");
    w("ignored.log", b"never\n");
    fx
}

fn find<'a>(acq: &'a GitAcquisition, path: &str) -> &'a GitChange {
    acq.diff()
        .changes()
        .iter()
        .find(|c| c.review_path().map(GitPath::as_bytes) == Some(path.as_bytes()))
        .unwrap_or_else(|| panic!("no change for {path:?}"))
}

fn blob_at_head(r: &Path, path: &str) -> String {
    git_text(r, &["rev-parse", &format!("HEAD:{path}")])
}

fn blob_of_file(r: &Path, path: &str) -> String {
    git_text(r, &["hash-object", "--no-filters", "--", path])
}

/// Negative control: revert raw-record pairing and the paths/statuses/blob IDs
/// asserted here would have to come from display headers, which split `x b/y`
/// wrongly and never see untracked files at all.
#[test]
fn working_tree_records_carry_exact_paths_and_statuses() {
    let fx = fixture("wt");
    let r = &fx.root;
    let acq = acquire_git(r, &GitSelection::WorkingTree, &options(true)).unwrap();
    assert_eq!(acq.base(), git_text(r, &["rev-parse", "HEAD"]));
    assert_eq!(acq.target(), None);

    let mut seen: Vec<(Vec<u8>, &str, &str)> = acq
        .diff()
        .changes()
        .iter()
        .map(|c| {
            (
                c.review_path().unwrap().as_bytes().to_vec(),
                c.kind.label(),
                c.origin.label(),
            )
        })
        .collect();
    seen.sort();
    let mut want: Vec<(Vec<u8>, &str, &str)> = vec![
        ("bin.dat", "modified", "tracked"),
        ("café.txt", "modified", "tracked"),
        ("crlf.txt", "modified", "tracked"),
        ("gone.txt", "deleted", "tracked"),
        ("kind.txt", "type_changed", "tracked"),
        ("mode.sh", "modified", "tracked"),
        ("nested/u.txt", "added", "untracked"),
        ("new\nline.txt", "modified", "tracked"),
        ("noeol.txt", "modified", "tracked"),
        ("renamed.txt", "renamed", "tracked"),
        ("tab\there.txt", "modified", "tracked"),
        ("x b/y", "modified", "tracked"),
        ("ünew.txt", "added", "untracked"),
    ]
    .into_iter()
    .map(|(p, k, o)| (p.as_bytes().to_vec(), k, o))
    .collect();
    want.sort();
    assert_eq!(seen, want, "ignored.log must be absent, every case present");
}

/// Negative control: without raw-record identities there are no blob IDs or
/// modes at all, and a null working-tree ID would not be resolved from the
/// paired `index` line.
#[test]
fn working_tree_records_carry_exact_blob_ids_and_modes() {
    let fx = fixture("blobs");
    let r = &fx.root;
    let acq = acquire_git(r, &GitSelection::WorkingTree, &options(true)).unwrap();
    // Exact path bytes (UTF-8 é is 0xC3 0xA9, not a C-quoted octal escape).
    assert_eq!(
        find(&acq, "café.txt").new_path.as_ref().unwrap().as_bytes(),
        b"caf\xc3\xa9.txt"
    );
    let rename = find(&acq, "renamed.txt");
    assert_eq!(
        rename.old_path.as_ref().unwrap().as_bytes(),
        b"rename-src.txt"
    );
    assert!(rename.score.is_some_and(|s| s > 50 && s < 100));
    assert_eq!(
        rename.old_blob.as_deref(),
        Some(blob_at_head(r, "rename-src.txt").as_str())
    );
    assert_eq!(
        rename.new_blob.as_deref(),
        Some(blob_of_file(r, "renamed.txt").as_str())
    );

    for path in ["café.txt", TAB, NEWLINE, "bin.dat", "noeol.txt", "crlf.txt"] {
        let c = find(&acq, path);
        assert_eq!(
            c.old_blob.as_deref(),
            Some(blob_at_head(r, path).as_str()),
            "{path:?}"
        );
        assert_eq!(
            c.new_blob.as_deref(),
            Some(blob_of_file(r, path).as_str()),
            "{path:?}"
        );
        assert_eq!((c.old_mode, c.new_mode), (Some(0o100_644), Some(0o100_644)));
    }
    assert!(find(&acq, "bin.dat").binary);
    assert!(!find(&acq, "crlf.txt").binary);

    for path in ["mode.sh", SPACEY] {
        let c = find(&acq, path);
        assert_eq!(
            (c.old_mode, c.new_mode),
            (Some(0o100_644), Some(0o100_755)),
            "{path}"
        );
        assert_eq!(c.old_blob.as_deref(), Some(blob_at_head(r, path).as_str()));
    }

    let kind = find(&acq, "kind.txt");
    assert_eq!(
        (kind.old_mode, kind.new_mode, kind.block_count),
        (Some(0o100_644), Some(0o120_000), 2)
    );
    assert_eq!(
        kind.old_blob.as_deref(),
        Some(blob_at_head(r, "kind.txt").as_str())
    );
    // A symlink's blob is its target text.
    let link_blob = r.join(".git/ddf-link-blob");
    std::fs::write(&link_blob, b"crlf.txt").unwrap();
    let link_blob = git_text(
        r,
        &[
            "hash-object",
            "--no-filters",
            "--",
            &link_blob.to_string_lossy(),
        ],
    );
    assert_eq!(kind.new_blob.as_deref(), Some(link_blob.as_str()));

    let gone = find(&acq, "gone.txt");
    assert_eq!(
        (
            gone.new_path.as_ref(),
            gone.new_mode,
            gone.new_blob.as_ref()
        ),
        (None, None, None)
    );
    assert_eq!(
        gone.old_blob.as_deref(),
        Some(blob_at_head(r, "gone.txt").as_str())
    );

    let fresh = find(&acq, "ünew.txt");
    assert_eq!(fresh.old_path, None);
    assert_eq!(fresh.new_mode, Some(0o100_644));
    assert_eq!(
        fresh.new_blob.as_deref(),
        Some(blob_of_file(r, "ünew.txt").as_str())
    );
}

/// Negative control: a re-rendered or lossily decoded patch would normalise
/// CRLF or the missing final newline.
#[test]
fn authoritative_patch_keeps_line_endings_verbatim() {
    let fx = fixture("eol");
    let acq = acquire_git(&fx.root, &GitSelection::WorkingTree, &options(false)).unwrap();
    // CRLF bytes survive verbatim in the authoritative patch.
    let crlf = acq.diff().change_patch(find(&acq, "crlf.txt"));
    assert!(crlf.windows(6).any(|w| w == b"+TWO\r\n"));
    let noeol = acq.diff().change_patch(find(&acq, "noeol.txt"));
    assert!(noeol.ends_with(b"+c\n\\ No newline at end of file\n"));
}

/// The review names come from the raw `-z` records: `x b/y`, a tab and a newline
/// survive. The display parse used to name the mode-only change `y` (the
/// `diff --git a/x b/y b/x b/y` header splits at either ` b/`); it now splits where both
/// halves name one path, as `git apply` does, so both name `x b/y` (bug hunt 2026-11-01).
#[test]
fn review_paths_come_from_raw_records_not_display_headers() {
    let fx = fixture("paths");
    let acq = acquire_git(&fx.root, &GitSelection::WorkingTree, &options(true)).unwrap();
    let captured = acq.diff().capture().unwrap();
    assert_eq!(captured.original().as_bytes(), acq.diff().patch_bytes());
    let files = acq.diff().review_files(&captured).unwrap();
    let mut names: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    names.sort_unstable();
    assert!(names.contains(&SPACEY) && names.contains(&TAB) && names.contains(&NEWLINE));
    let display: Vec<&str> = captured.files().iter().map(|f| f.path.as_str()).collect();
    assert!(display.contains(&SPACEY), "{display:?}");
}

/// Negative control: if the patch bytes were a re-rendered projection, or if
/// untracked additions were missing, the clean clone would not end up equal to
/// the working tree.
#[test]
fn authoritative_patch_applies_in_a_clean_clone() {
    let fx = fixture("apply");
    let r = &fx.root;
    let acq = acquire_git(r, &GitSelection::WorkingTree, &options(true)).unwrap();
    let clone = r.with_file_name(format!(
        "{}-clone",
        r.file_name().unwrap().to_string_lossy()
    ));
    git_out(
        r.parent().unwrap(),
        &[
            "clone",
            "-q",
            &r.to_string_lossy(),
            &clone.to_string_lossy(),
        ],
    );
    let patch = clone.join("../ddf-acq.patch");
    std::fs::write(&patch, acq.diff().patch_bytes()).unwrap();
    let patch_arg = patch.to_string_lossy().into_owned();
    git_out(&clone, &["apply", "--check", &patch_arg]);
    git_out(&clone, &["apply", &patch_arg]);
    std::fs::remove_file(&patch).unwrap();
    for path in [
        "café.txt",
        TAB,
        NEWLINE,
        "bin.dat",
        "renamed.txt",
        "noeol.txt",
        "crlf.txt",
        "ünew.txt",
        "nested/u.txt",
    ] {
        assert_eq!(
            std::fs::read(clone.join(path)).unwrap(),
            std::fs::read(r.join(path)).unwrap(),
            "{path:?}"
        );
    }
    for path in ["mode.sh", SPACEY] {
        let mode = std::fs::metadata(clone.join(path))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o111, 0o111, "{path} must be executable after apply");
    }
    assert_eq!(
        std::fs::read_link(clone.join("kind.txt")).unwrap(),
        Path::new("crlf.txt")
    );
    assert!(!clone.join("gone.txt").exists());
    assert!(!clone.join("rename-src.txt").exists());
}

/// Negative control: an implementation that ran `git add -N` (or refreshed the
/// index) to see untracked files would change the index bytes or the status.
#[test]
fn untracked_capture_does_not_mutate_the_repository() {
    let fx = fixture("readonly");
    let r = &fx.root;
    // `status` may refresh stat data in the index, so take the baseline after it.
    let status_before = git_out(
        r,
        &["status", "--porcelain=v2", "-z", "--untracked-files=all"],
    );
    let index_before = std::fs::read(r.join(".git/index")).unwrap();
    acquire_git(r, &GitSelection::WorkingTree, &options(true)).unwrap();
    assert_eq!(std::fs::read(r.join(".git/index")).unwrap(), index_before);
    let status_after = git_out(
        r,
        &["status", "--porcelain=v2", "-z", "--untracked-files=all"],
    );
    assert_eq!(status_after, status_before);
    // Untracked files are still reported as untracked (`?`), not intent-to-add.
    assert!(
        status_after
            .windows(11)
            .any(|w| w == "? ünew.txt".as_bytes())
    );
}

/// Negative control: without untracked capture (or with it enabled for the
/// wrong selection) these files would be silently absent or wrongly present.
#[test]
fn untracked_files_are_opt_in_and_staged_selection_sees_only_the_index() {
    let fx = fixture("staged");
    let r = &fx.root;
    let tracked_only = acquire_git(r, &GitSelection::WorkingTree, &options(false)).unwrap();
    assert!(
        tracked_only
            .diff()
            .changes()
            .iter()
            .all(|c| c.origin == GitChangeOrigin::Tracked)
    );
    assert_eq!(tracked_only.diff().changes().len(), 11);

    let staged = acquire_git(r, &GitSelection::Staged, &options(false)).unwrap();
    let kinds: Vec<GitChangeKind> = staged.diff().changes().iter().map(|c| c.kind).collect();
    assert_eq!(kinds, vec![GitChangeKind::Renamed]);

    let err = acquire_git(r, &GitSelection::Staged, &options(true)).unwrap_err();
    assert!(
        matches!(err, GitAcquireError::InvalidSelection { .. }),
        "{err}"
    );
}

/// Negative control: a range that did not resolve to commit IDs (or accepted
/// option-like revisions) would fail these identity and refusal checks.
#[test]
fn range_selection_is_bound_to_resolved_commits() {
    let fx = fixture("range");
    let r = &fx.root;
    let base = git_text(r, &["rev-parse", "HEAD"]);
    git_out(r, &["add", "-A"]);
    git_out(r, &["commit", "-q", "-m", "candidate"]);
    let target = git_text(r, &["rev-parse", "HEAD"]);
    let sel = GitSelection::parse_range("HEAD~1..HEAD").unwrap();
    let acq = acquire_git(r, &sel, &options(false)).unwrap();
    assert_eq!(
        (acq.base(), acq.target()),
        (base.as_str(), Some(target.as_str()))
    );
    let fresh = find(&acq, "ünew.txt");
    assert_eq!(fresh.kind, GitChangeKind::Added);
    assert_eq!(
        fresh.new_blob.as_deref(),
        Some(blob_of_file(r, "ünew.txt").as_str())
    );
    assert_eq!(find(&acq, "x b/y").new_mode, Some(0o100_755));
    for bad in [
        "HEAD",
        "..HEAD",
        "HEAD..",
        "A...B",
        "--output=x..HEAD",
        "a..b..c",
    ] {
        assert!(GitSelection::parse_range(bad).is_err(), "{bad}");
    }
    let missing = GitSelection::parse_range("HEAD..no-such-rev").unwrap();
    assert!(matches!(
        acquire_git(r, &missing, &options(false)),
        Err(GitAcquireError::InvalidSelection { .. })
    ));
}

/// Negative control: real Git output with its patch blocks re-ordered, or with
/// one block dropped, must be refused; a parser that zipped records with blocks
/// by position (or that ignored counts) would accept and mislabel it.
#[test]
fn mismatched_raw_patch_pairing_from_real_git_output_is_refused() {
    let fx = fixture("mismatch");
    let r = &fx.root;
    let out = git_out(
        r,
        &[
            "-c",
            "core.quotePath=false",
            "diff",
            "--no-ext-diff",
            "--no-color",
            "--raw",
            "-z",
            "--patch",
            "--binary",
            "--full-index",
            "--no-abbrev",
            "HEAD",
            "--",
            "café.txt",
            "crlf.txt",
        ],
    );
    assert_eq!(StructuredDiff::parse(&out).unwrap().changes().len(), 2);
    let split = out.windows(2).position(|w| w == b"\0\0").unwrap() + 2;
    let (raw, patch) = out.split_at(split);
    let second = patch
        .windows(12)
        .position(|w| w == b"\ndiff --git ")
        .unwrap()
        + 1;
    let swapped = [raw, &patch[second..], &patch[..second]].concat();
    assert!(matches!(
        StructuredDiff::parse(&swapped),
        Err(GitAcquireError::IdentityMismatch { record: 0, .. })
    ));
    let dropped = [raw, &patch[..second]].concat();
    assert!(matches!(
        StructuredDiff::parse(&dropped),
        Err(GitAcquireError::CountMismatch {
            records: 2,
            expected_blocks: 2,
            blocks: 1
        })
    ));
}

/// Negative control: an unbounded reader would return the output instead of
/// the typed budget refusal.
#[test]
fn output_over_budget_is_refused() {
    let fx = fixture("budget");
    let opts = GitAcquireOptions {
        byte_budget: 64,
        ..options(false)
    };
    assert!(matches!(
        acquire_git(&fx.root, &GitSelection::WorkingTree, &opts),
        Err(GitAcquireError::BudgetExceeded { limit_bytes: 64 })
    ));
}

/// A Git that never finishes is stopped at the acquisition's time limit, and the caller gets
/// `TimedOut` instead of hanging (the git-timeout residual risk of 2026-10-28). A Git that
/// finishes in time is unaffected by the limit.
#[test]
fn a_stalled_git_is_stopped_at_the_time_limit() {
    let fx = fixture("stall");
    let stub = fx.root.join("stalled-git");
    made_program(&stub, "#!/bin/sh\nexec sleep 30\n");
    let opts = GitAcquireOptions {
        git_program: stub.into_os_string(),
        time_limit: std::time::Duration::from_millis(300),
        ..options(false)
    };
    let started = std::time::Instant::now();
    let result = acquire_stub(&fx.root, &GitSelection::WorkingTree, &opts);
    let took = started.elapsed();
    assert!(
        matches!(
            result,
            Err(GitAcquireError::TimedOut {
                command: "git rev-parse",
                limit_ms: 300
            })
        ),
        "{result:?}"
    );
    assert!(took < std::time::Duration::from_secs(5), "{took:?}");
    let in_time = GitAcquireOptions {
        time_limit: std::time::Duration::from_secs(60),
        ..options(false)
    };
    assert!(acquire_git(&fx.root, &GitSelection::WorkingTree, &in_time).is_ok());
}

/// The time limit bounds the caller even when Git's own child outlives the kill and keeps the
/// pipes open: the stub forks a long sleep that inherits stdout (bug hunt 2026-10-28, H1-03).
#[test]
fn a_surviving_child_cannot_stretch_the_time_limit() {
    let fx = fixture("orphan");
    let stub = fx.root.join("forking-git");
    made_program(&stub, "#!/bin/sh\nsleep 20 &\nexec sleep 20\n");
    let opts = GitAcquireOptions {
        git_program: stub.into_os_string(),
        time_limit: std::time::Duration::from_millis(300),
        ..options(false)
    };
    let started = std::time::Instant::now();
    let result = acquire_stub(&fx.root, &GitSelection::WorkingTree, &opts);
    assert!(
        matches!(result, Err(GitAcquireError::TimedOut { .. })),
        "{result:?}"
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

/// Many local filters (a long `git config` listing) and a deep repository path (long
/// `rev-parse` answers) are read in full: the listing and path budgets hold real repositories.
#[test]
fn long_filter_listings_and_deep_paths_are_read() {
    let fx = fixture("many-filters");
    let r = &fx.root;
    for i in 0..80 {
        git_out(
            r,
            &[
                "config",
                &format!("filter.local-filter-with-a-long-name-{i:03}.clean"),
                "cat",
            ],
        );
    }
    acquire_git(r, &GitSelection::WorkingTree, &options(false)).unwrap();
    // Four 201-byte components stay under macOS's 1024-byte PATH_MAX yet make the three
    // `rev-parse` answer lines well over a kibibyte together.
    let deep = (0..4).fold(r.clone(), |p, i| p.join(format!("{}{i}", "d".repeat(200))));
    assert!(deep.as_os_str().len() > 800, "{}", deep.display());
    std::fs::create_dir_all(&deep).unwrap();
    git_out(&deep, &["init", "-q"]);
    let dirs = deep_diff_forge_patch::repository_dirs(&deep, &options(false)).unwrap();
    assert_eq!(dirs.top, std::fs::canonicalize(&deep).unwrap());
    assert!(dirs.git_dir.ends_with(".git") && !dirs.has_alternates);
}

/// On Linux (`PATH_MAX` 4096) a repository path can pass a kibibyte; `acquire_git` reads the
/// `rev-parse --show-toplevel` answer within its 64 KiB budget, so such a repository is
/// acquired. macOS caps paths at 1024 bytes, hence Linux only.
#[cfg(target_os = "linux")]
#[test]
fn a_repository_path_over_a_kibibyte_is_acquired() {
    let fx = fixture("over-kib");
    let deep = (0..6).fold(fx.root.clone(), |p, i| {
        p.join(format!("{}{i}", "d".repeat(200)))
    });
    assert!(deep.as_os_str().len() > 1206, "{}", deep.display());
    std::fs::create_dir_all(&deep).unwrap();
    git_out(&deep, &["init", "-q"]);
    std::fs::write(deep.join("new.txt"), b"fresh\n").unwrap();
    let acq = acquire_git(&deep, &GitSelection::WorkingTree, &options(true)).unwrap();
    assert_eq!(acq.diff().changes().len(), 1);
    find(&acq, "new.txt");
}

/// An untracked nested repository cannot be captured as a file; it is named in
/// `omitted_untracked`, never silently dropped, and an untracked file beside it is captured.
#[test]
fn an_untracked_nested_repository_is_named_as_omitted() {
    let fx = fixture("nested-repo");
    let inner = fx.root.join("vendor/inner");
    std::fs::create_dir_all(&inner).unwrap();
    git_out(&inner, &["init", "-q"]);
    std::fs::write(inner.join("y.txt"), b"y\n").unwrap();
    let acq = acquire_git(&fx.root, &GitSelection::WorkingTree, &options(true)).unwrap();
    let omitted: Vec<&[u8]> = acq
        .omitted_untracked()
        .iter()
        .map(GitPath::as_bytes)
        .collect();
    assert_eq!(omitted, [&b"vendor/inner/"[..]]);
    find(&acq, "nested/u.txt");
}

/// MCP security assessment of 2026-12-01, F1, a stated limit: why `diff.autoRefreshIndex=false` is
/// not in `deep_diff_forge_core::git::ARGS`. A working-tree acquisition over a tracked file whose
/// time changed and whose content did not succeeds and reports only the file that changed. (Git
/// refreshes the index's timestamp cache for such a file; with that setting it does not, and it
/// lists the file in `--raw` with no patch block, which the pairing refuses: measured, Git 2.56.1.)
#[test]
fn a_tracked_file_touched_and_unchanged_is_no_change() {
    for include_untracked in [false, true] {
        let scratch = Scratch::new(&format!("git-acq-touched-{include_untracked}"));
        let r = scratch.join("repo");
        std::fs::create_dir_all(&r).unwrap();
        git_out(&r, &["init", "-q"]);
        std::fs::write(r.join("t.txt"), b"a\n").unwrap();
        std::fs::write(r.join("f.txt"), b"b\n").unwrap();
        git_out(&r, &["add", "-A"]);
        git_out(&r, &["commit", "-q", "-m", "base"]);
        std::fs::write(r.join("f.txt"), b"b\nc\n").unwrap();
        // (a time the index did not record: the file is stat-dirty, its content the same)
        std::fs::File::options()
            .write(true)
            .open(r.join("t.txt"))
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(978_307_200))
            .unwrap();
        let acq = acquire_git(&r, &GitSelection::WorkingTree, &options(include_untracked))
            .unwrap_or_else(|e| {
                panic!("a tracked file touched and unchanged failed the acquisition (untracked {include_untracked}): {e}")
            });
        let paths: Vec<&[u8]> = acq
            .diff()
            .changes()
            .iter()
            .filter_map(|c| c.review_path().map(GitPath::as_bytes))
            .collect();
        assert_eq!(
            paths,
            [&b"f.txt"[..]],
            "a tracked file touched and unchanged was reported as a change (untracked {include_untracked})"
        );
    }
}

/// MCP security assessment of 2026-12-01, F4, and review of C1, Claude L3: an untracked symbolic
/// link to a directory is refused before `git diff --no-index` is run on it, with words that say
/// what to do (Git's
/// `--no-index` follows it and compared `/dev/null` with the file `null` in the directory it
/// points at; the refusal came after Git had read it, as a mismatch). It is not passed as omitted:
/// `git add -A` would commit it as a link that no review saw. Staged, it is reviewed as a link
/// (its target's path, mode 120000), as the words say; a link to a file is reviewed as a link
/// untracked too.
#[test]
fn an_untracked_link_to_a_directory_is_refused_with_words() {
    let fx = fixture("dir-link");
    let outside = fx.root.parent().unwrap().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("null"), b"MARKER-NULL\n").unwrap();
    std::fs::write(outside.join("other.txt"), b"MARKER-OTHER\n").unwrap();
    std::os::unix::fs::symlink(&outside, fx.root.join("dirlink")).unwrap();
    std::os::unix::fs::symlink(outside.join("other.txt"), fx.root.join("filelink")).unwrap();
    let refused = acquire_git(&fx.root, &GitSelection::WorkingTree, &options(true));
    assert_eq!(
        refused.as_ref().err(),
        Some(&GitAcquireError::FileRefused {
            side: "untracked",
            detail: "\"dirlink\" is a symbolic link to a directory, which is not reviewed as a link while it is untracked: ignore it, remove it, or stage it (a staged link is reviewed as a link)".to_owned(),
        }),
        "an untracked link to a directory was not refused before Git ran, with its words"
    );
    git_out(&fx.root, &["add", "dirlink"]);
    let acq = acquire_git(&fx.root, &GitSelection::WorkingTree, &options(true))
        .unwrap_or_else(|e| panic!("a staged link to a directory was not reviewed: {e}"));
    let link = find(&acq, "dirlink");
    assert_eq!(
        link.new_mode,
        Some(0o120_000),
        "a staged link to a directory was not reviewed as a link"
    );
    find(&acq, "filelink");
    let patch = acq.diff().patch_bytes();
    assert!(
        !patch.windows(6).any(|w| w == b"MARKER"),
        "the patch holds a file of the directory a link points at"
    );
}

/// A filter that the repository's own configuration defines never runs: reviewing a repository
/// someone handed you must not run their code (bug hunt 2026-10-28, H2-01).
#[test]
fn a_repository_local_filter_never_runs() {
    let fx = fixture("filter");
    let r = &fx.root;
    let marker = r.join("filter-ran");
    std::fs::write(r.join(".gitattributes"), "*.txt filter=evil\n").unwrap();
    git_out(
        r,
        &[
            "config",
            "filter.evil.clean",
            &format!("sh -c 'touch {}; cat'", marker.display()),
        ],
    );
    git_out(
        r,
        &[
            "config",
            "filter.evil.process",
            &format!("sh -c 'touch {}'", marker.display()),
        ],
    );
    std::fs::write(r.join("tracked.txt"), b"changed in the working tree\n").unwrap();
    for include_untracked in [false, true] {
        acquire_git(r, &GitSelection::WorkingTree, &options(include_untracked)).unwrap();
    }
    acquire_git(r, &GitSelection::Staged, &options(false)).unwrap();
    assert!(!marker.exists(), "a repository-local filter ran");
}

/// A filter in the repository's worktree configuration (`$GIT_DIR/config.worktree`, read once
/// `extensions.worktreeConfig` is set) never runs either, and the change is captured from the
/// file's own bytes. Before, only `git config --local` was listed, which does not read that file,
/// so the filter ran and its output was reviewed in place of the file.
#[test]
fn a_repository_worktree_config_filter_never_runs() {
    let fx = fixture("worktree-filter");
    let r = &fx.root;
    let marker = r.join("filter-ran");
    std::fs::write(r.join(".gitattributes"), "*.txt filter=evil\n").unwrap();
    git_out(r, &["config", "extensions.worktreeConfig", "true"]);
    git_out(
        r,
        &[
            "config",
            "--worktree",
            "filter.evil.clean",
            &format!("sh -c 'touch {}; tr a-z A-Z'", marker.display()),
        ],
    );
    std::fs::write(r.join("noeol.txt"), b"a\nc\nreviewed as written\n").unwrap();
    let acq = acquire_git(r, &GitSelection::WorkingTree, &options(false)).unwrap();
    assert!(!marker.exists(), "a repository worktree-config filter ran");
    let patch = String::from_utf8_lossy(acq.diff().patch_bytes());
    assert!(patch.contains("+reviewed as written\n"), "{patch}");
    assert!(!patch.contains("REVIEWED"), "{patch}");
}

/// A repository filter whose name is not UTF-8, in `.git/config` or `config.worktree`, refuses
/// the acquisition and never runs. On macOS it ran even after the refusal was added, because
/// `git config --get-regexp ^filter\.` did not list a key that is not UTF-8 (CI, PR #76); the
/// listing now reads every key.
#[test]
fn a_repository_filter_with_a_non_utf8_name_never_runs() {
    for (name, file) in [
        ("bytes-filter", ".git/config"),
        ("bytes-filter-wt", ".git/config.worktree"),
    ] {
        let fx = fixture(name);
        let r = &fx.root;
        let marker = r.join("filter-ran");
        std::fs::write(r.join(".gitattributes"), b"*.txt filter=\xff\n").unwrap();
        git_out(r, &["config", "extensions.worktreeConfig", "true"]);
        let mut config = std::fs::read(r.join(file)).unwrap_or_default();
        config.extend_from_slice(b"[filter \"\xff\"]\n\tclean = ");
        config.extend_from_slice(
            // Quoted: an unquoted `;` starts a comment in a configuration file.
            format!("\"sh -c 'touch {}; tr a-z A-Z'\"\n", marker.display()).as_bytes(),
        );
        std::fs::write(r.join(file), config).unwrap();
        std::fs::write(r.join("noeol.txt"), b"a\nc\nreviewed as written\n").unwrap();
        let refused = acquire_git(r, &GitSelection::WorkingTree, &options(false));
        assert!(
            matches!(refused, Err(GitAcquireError::InvalidSelection { ref detail }) if detail.contains("not UTF-8")),
            "{file}: {refused:?}"
        );
        assert!(!marker.exists(), "a non-UTF-8 filter in {file} ran");
    }
}

/// A filter the caller passes through `GIT_CONFIG_COUNT`/`KEY`/`VALUE` (the `command` scope) is
/// the caller's own and runs, whether or not the repository defines filters DDF turns off.
/// Before, DDF numbered its own entries from 0 and set the count, which replaced the caller's.
#[test]
fn a_caller_git_config_env_filter_still_runs() {
    for repository_filter in [false, true] {
        let fx = fixture(if repository_filter {
            "caller-filter-repo"
        } else {
            "caller-filter"
        });
        let r = &fx.root;
        std::fs::write(
            r.join(".gitattributes"),
            "noeol.txt filter=user\n*.dat filter=evil\n",
        )
        .unwrap();
        let marker = r.join("filter-ran");
        if repository_filter {
            git_out(
                r,
                &[
                    "config",
                    "filter.evil.clean",
                    &format!("sh -c 'touch {}; cat'", marker.display()),
                ],
            );
        }
        std::fs::write(r.join("noeol.txt"), b"a\nc\nreviewed as cleaned\n").unwrap();
        let mut opts = options(false);
        opts.env.extend(
            [
                ("GIT_CONFIG_COUNT", "1"),
                ("GIT_CONFIG_KEY_0", "filter.user.clean"),
                ("GIT_CONFIG_VALUE_0", "tr a-z A-Z"),
            ]
            .map(|(k, v)| (OsString::from(k), OsString::from(v))),
        );
        let acq = acquire_git(r, &GitSelection::WorkingTree, &opts).unwrap();
        assert!(!marker.exists(), "a repository-local filter ran");
        let noeol = String::from_utf8_lossy(acq.diff().change_patch(find(&acq, "noeol.txt")));
        assert!(noeol.contains("+REVIEWED AS CLEANED"), "{noeol}");
    }
}

/// Review of C2 part one, Astra M6 (ruling 1 row 11): a filter the owner's configuration defines
/// runs, unless the repository's configuration carries any key of the same driver name: then the
/// driver is switched off whole. Control one: the owner's `filter.user.clean` (command scope)
/// runs. Control two: the repository's `filter.user.description` alone, which defines no
/// program, switches it off (so since lane C1; 0.11.1 ran it).
#[test]
fn an_owner_filter_runs_unless_the_repository_names_its_driver() {
    for local_key in [false, true] {
        let fx = fixture(if local_key {
            "owner-filter-named"
        } else {
            "owner-filter"
        });
        let r = &fx.root;
        std::fs::write(r.join(".gitattributes"), "noeol.txt filter=user\n").unwrap();
        if local_key {
            git_out(
                r,
                &["config", "filter.user.description", "defines no program"],
            );
        }
        std::fs::write(r.join("noeol.txt"), b"a\nc\nreviewed as cleaned\n").unwrap();
        let mut opts = options(false);
        opts.env.extend(
            [
                ("GIT_CONFIG_COUNT", "1"),
                ("GIT_CONFIG_KEY_0", "filter.user.clean"),
                ("GIT_CONFIG_VALUE_0", "tr a-z A-Z"),
            ]
            .map(|(k, v)| (OsString::from(k), OsString::from(v))),
        );
        let acq = acquire_git(r, &GitSelection::WorkingTree, &opts).unwrap();
        let noeol = String::from_utf8_lossy(acq.diff().change_patch(find(&acq, "noeol.txt")));
        assert_eq!(
            noeol.contains("+REVIEWED AS CLEANED"),
            !local_key,
            "with the repository's filter.user.description: {local_key}: {noeol}"
        );
    }
}

/// Review of part two, C2P2-CL-L2 (ruling 3 row 3): the submodule look keeps its deadline. With an
/// already expired time limit and one small submodule, it answers nothing: the listing is
/// stopped by the time limit, or the look refuses; control: with time, the look passes.
#[test]
fn the_submodule_look_answers_nothing_past_its_deadline() {
    use deep_diff_forge_patch::{look_at_submodules, repository_dirs};
    let fx = fixture("submodule-deadline");
    let r = &fx.root;
    let sub = r.join("m");
    std::fs::create_dir(&sub).unwrap();
    git_out(&sub, &["init", "-q"]);
    std::fs::write(sub.join("f.txt"), "f\n").unwrap();
    git_out(&sub, &["add", "f.txt"]);
    git_out(&sub, &["commit", "-q", "-m", "m"]);
    git_out(r, &["-c", "advice.addEmbeddedRepo=false", "add", "m"]);
    git_out(r, &["commit", "-q", "-m", "m"]);
    let dirs = repository_dirs(r, &options(false)).unwrap();
    let everywhere = |_: &std::path::Path| true;
    assert!(
        matches!(
            look_at_submodules(&dirs, &options(false), &everywhere),
            Ok(Ok(()))
        ),
        "(control) the look with time did not pass"
    );
    let spent = GitAcquireOptions {
        time_limit: std::time::Duration::ZERO,
        ..options(false)
    };
    assert!(
        !matches!(look_at_submodules(&dirs, &spent, &everywhere), Ok(Ok(()))),
        "a submodule look past its deadline passed"
    );
}

/// A caller count Git reads but DDF cannot (`strtoul` takes a leading space) is refused rather/// A caller count Git reads but DDF cannot (`strtoul` takes a leading space) is refused rather
/// than guessed: numbering from 0 would replace the caller's entries.
#[test]
fn an_unreadable_caller_git_config_count_is_refused() {
    let fx = fixture("caller-count");
    let mut opts = options(false);
    opts.env.extend(
        [
            ("GIT_CONFIG_COUNT", " 1"),
            ("GIT_CONFIG_KEY_0", "core.abbrev"),
            ("GIT_CONFIG_VALUE_0", "12"),
        ]
        .map(|(k, v)| (OsString::from(k), OsString::from(v))),
    );
    assert!(matches!(
        acquire_git(&fx.root, &GitSelection::WorkingTree, &opts),
        Err(GitAcquireError::InvalidSelection { detail }) if detail.contains("GIT_CONFIG_COUNT")
    ));
}

/// The user's own (global and system) configuration is trusted for content filters and nothing
/// else. A filter defined there, such as Git LFS, runs: its clean output is what the repository
/// stores, so it is what the change is. Every other program those scopes name (fsmonitor, an
/// external diff, a diff driver's textconv or command), set directly or through
/// `include.path`/`includeIf`, never runs, and the capture is byte for byte the one taken without
/// them. Each of `-c core.fsmonitor=false`, `--no-textconv` and `--no-ext-diff` with
/// `-c diff.external=`, removed alone, fails this test.
#[test]
fn protected_config_keeps_its_filters_and_runs_nothing_else() {
    let fx = fixture("protected");
    let r = &fx.root;
    std::fs::write(r.join("kept.txt"), b"lower\n").unwrap();
    git_out(r, &["add", "kept.txt"]);
    git_out(r, &["commit", "-q", "-m", "kept"]);
    std::fs::write(r.join("kept.txt"), b"lower changed\n").unwrap();
    std::fs::write(
        r.join(".gitattributes"),
        "*.txt diff=evil\nkept.txt filter=keep\n",
    )
    .unwrap();
    let cfg = r.join(".git/ddf-protected");
    std::fs::create_dir_all(&cfg).unwrap();
    let ran = |what: &str| cfg.join(format!("ran-{what}"));
    let script = |what: &str| {
        let path = cfg.join(format!("{what}.sh"));
        made_program(
            &path,
            &format!("#!/bin/sh\ntouch '{}'\nexit 1\n", ran(what).display()),
        );
        path.display().to_string()
    };
    let clean = cfg.join("clean.sh");
    made_program(
        &clean,
        &format!(
            "#!/bin/sh\ntouch '{}'\nexec tr a-z A-Z\n",
            ran("filter").display()
        ),
    );
    let filter = format!(
        "[filter \"keep\"]\n\tclean = {}\n\trequired = true\n",
        clean.display()
    );
    let benign = cfg.join("benign.cfg");
    std::fs::write(&benign, &filter).unwrap();
    let included = cfg.join("included.cfg");
    std::fs::write(
        &included,
        format!("[diff]\n\texternal = {}\n", script("external")),
    )
    .unwrap();
    let conditional = cfg.join("conditional.cfg");
    std::fs::write(
        &conditional,
        format!("[core]\n\tfsmonitor = {}\n", script("fsmonitor")),
    )
    .unwrap();
    let global = cfg.join("global.cfg");
    std::fs::write(
        &global,
        format!(
            "{filter}[diff \"evil\"]\n\tcommand = {}\n\
             [include]\n\tpath = {}\n[includeIf \"gitdir:**/{}/\"]\n\tpath = {}\n",
            script("driver-command"),
            included.display(),
            // `**/` and the directory name: macOS temporary paths are symlinked.
            r.file_name().unwrap().display(),
            conditional.display(),
        ),
    )
    .unwrap();
    let system = cfg.join("system.cfg");
    std::fs::write(
        &system,
        format!("[diff \"evil\"]\n\ttextconv = {}\n", script("textconv")),
    )
    .unwrap();
    let with = |global: &Path, system: Option<&Path>| GitAcquireOptions {
        env: [
            ("GIT_CONFIG_GLOBAL", global.as_os_str()),
            (
                "GIT_CONFIG_SYSTEM",
                system.map_or("/dev/null".as_ref(), Path::as_os_str),
            ),
            ("GIT_CONFIG_NOSYSTEM", "0".as_ref()),
        ]
        .into_iter()
        .map(|(k, v)| (OsString::from(k), v.to_owned()))
        .collect(),
        include_untracked: true,
        ..GitAcquireOptions::default()
    };
    let baseline = acquire_git(r, &GitSelection::WorkingTree, &with(&benign, None)).unwrap();
    std::fs::remove_file(ran("filter")).expect("the user's own filter runs");
    let hostile =
        acquire_git(r, &GitSelection::WorkingTree, &with(&global, Some(&system))).unwrap();
    let mut programs = std::fs::read_dir(&cfg)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("ran-"))
        .collect::<Vec<_>>();
    programs.sort();
    assert_eq!(programs, ["ran-filter"], "only the user's filter runs");
    assert_eq!(hostile.diff(), baseline.diff());
    let kept = String::from_utf8_lossy(hostile.diff().change_patch(find(&hostile, "kept.txt")));
    assert!(kept.contains("-lower\n+LOWER CHANGED\n"), "{kept}");
}

/// Negative control: resolving `HEAD` unconditionally would fail on a fresh
/// repository; the port compares against the empty tree instead.
#[test]
fn unborn_head_compares_against_the_empty_tree() {
    let scratch = Scratch::new("git-acq-unborn");
    let fx = Fixture {
        root: scratch.path().to_path_buf(),
        _scratch: scratch,
    };
    git_out(&fx.root, &["init", "-q"]);
    std::fs::write(fx.root.join("first.txt"), b"1\n").unwrap();
    git_out(&fx.root, &["add", "first.txt"]);
    let acq = acquire_git(&fx.root, &GitSelection::WorkingTree, &options(false)).unwrap();
    assert_eq!(
        acq.base(),
        git_text(&fx.root, &["hash-object", "-t", "tree", "/dev/null"])
    );
    assert_eq!(acq.diff().changes()[0].kind, GitChangeKind::Added);
}

/// Negative control: without the pinned argv (`--src-prefix`/`--dst-prefix`,
/// `--no-color`, `-c core.quotePath=false`, `--no-ext-diff`) repository config
/// would change the headers, and acquisition would be refused or differ.
#[test]
fn repository_config_cannot_reshape_the_acquisition() {
    let fx = fixture("config");
    let r = &fx.root;
    let before = acquire_git(r, &GitSelection::WorkingTree, &options(true)).unwrap();
    for (key, value) in [
        ("diff.noprefix", "true"),
        ("diff.mnemonicPrefix", "true"),
        ("core.quotePath", "true"),
        ("color.diff", "always"),
        ("diff.external", "false"),
        ("diff.relative", "true"),
    ] {
        git_out(r, &["config", key, value]);
    }
    let after = acquire_git(r, &GitSelection::WorkingTree, &options(true)).unwrap();
    assert_eq!(after.diff(), before.diff());
}

/// Anchor C-12: committed non-UTF-8 content is acquired, lossily decoded and marked on its own file,
/// with the exact bytes sealed. Before, the whole acquisition failed ("not UTF-8", exit 3).
#[test]
fn non_utf8_content_is_acquired_marked_and_sealed_exactly() {
    let scratch = Scratch::new("git-acq-latin");
    let root = scratch.path().to_path_buf();
    git_out(&root, &["init", "-q"]);
    std::fs::write(root.join("latin.txt"), b"caf\xe9\n").unwrap();
    std::fs::write(root.join("ok.txt"), b"a\n").unwrap();
    git_out(&root, &["add", "-A"]);
    git_out(&root, &["commit", "-q", "-m", "base"]);
    std::fs::write(root.join("latin.txt"), b"caf\xe9s\n").unwrap();
    std::fs::write(root.join("ok.txt"), b"b\n").unwrap();
    let acq = acquire_git(&root, &GitSelection::WorkingTree, &options(false)).unwrap();
    let captured = acq.diff().capture().unwrap();
    assert!(!captured.is_exact());
    assert_eq!(captured.original_bytes(), acq.diff().patch_bytes());
    let files = acq.diff().review_files(&captured).unwrap();
    let lossy: Vec<(&str, u32)> = files
        .iter()
        .map(|f| (f.path.as_str(), f.patch_twin.lossy_lines))
        .collect();
    assert_eq!(lossy, [("latin.txt", 2), ("ok.txt", 0)]);
}

/// Anchor A-02: acquisition in a partial clone must not fetch. Before, `git diff` lazily ran
/// `git fetch origin` against the promisor remote (a network effect from a read-only command);
/// now transports are off, so a missing blob is an error and no object arrives.
#[test]
fn a_partial_clone_is_never_fetched_from() {
    let scratch = Scratch::new("git-acq-promisor");
    let root = scratch.path().to_path_buf();
    let origin = root.join("origin");
    std::fs::create_dir_all(&origin).unwrap();
    git_out(&origin, &["init", "-q"]);
    for n in 1..=2 {
        std::fs::write(origin.join("f.txt"), format!("version {n}\n")).unwrap();
        git_out(&origin, &["add", "-A"]);
        git_out(&origin, &["commit", "-q", "-m", "c"]);
    }
    git_out(&origin, &["config", "uploadpack.allowFilter", "true"]);
    let url = format!("file://{}", origin.display());
    git_out(
        &root,
        &[
            "clone",
            "-q",
            "--filter=blob:none",
            "--no-checkout",
            &url,
            "clone",
        ],
    );
    let clone = root.join("clone");
    let objects = || git_text(&clone, &["count-objects", "-v"]);
    let before = objects();
    let range = GitSelection::parse_range("HEAD~1..HEAD").unwrap();
    assert!(acquire_git(&clone, &range, &options(false)).is_err());
    assert_eq!(
        objects(),
        before,
        "acquisition fetched from the promisor remote"
    );
}

/// Bug hunt 2026-10-28, H1-02: `diff.ignoreSubmodules = all`, from any configuration level, or a
/// `.gitmodules` `ignore = all` dropped a staged submodule change from the capture with exit 0,
/// so a gate saw no files. The change is captured whatever either says.
#[test]
fn a_submodule_change_is_captured_whatever_config_ignores() {
    let fx = fixture("submodule");
    let r = &fx.root;
    let gitlink = |sha: &str| {
        git_out(
            r,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{sha},sub"),
            ],
        );
    };
    gitlink(&"1".repeat(40));
    git_out(r, &["commit", "-qm", "gitlink"]);
    gitlink(&"2".repeat(40));
    let staged = || {
        acquire_git(r, &GitSelection::Staged, &options(false))
            .unwrap()
            .diff()
            .changes()
            .iter()
            .any(|c| c.review_path().is_some_and(|p| p.as_bytes() == b"sub"))
    };
    assert!(staged(), "default configuration");
    git_out(r, &["config", "diff.ignoreSubmodules", "all"]);
    assert!(staged(), "diff.ignoreSubmodules = all");
    git_out(r, &["config", "--unset", "diff.ignoreSubmodules"]);
    std::fs::write(
        r.join(".gitmodules"),
        "[submodule \"sub\"]\n\tpath = sub\n\turl = x\n\tignore = all\n",
    )
    .unwrap();
    assert!(staged(), ".gitmodules ignore = all");
}

/// A checked-out submodule's own filter never runs. `--ignore-submodules=none` made the
/// working-tree diff run `git status` inside each submodule to see whether it was dirty, and that
/// Git read the submodule's configuration (`.git/modules/<name>/config`, or its own `.git`) and
/// `.gitattributes` and ran its clean filter: only the superproject's filters were turned off, so
/// reviewing a repository someone handed you ran their code (bug hunt 2026-11-01). The submodule's
/// commit change is still captured, whatever configuration says to ignore.
#[test]
fn a_submodule_filter_never_runs_and_its_commit_change_is_captured() {
    for absorbed in [false, true] {
        let fx = fixture(if absorbed {
            "submodule-filter-absorbed"
        } else {
            "submodule-filter"
        });
        let r = &fx.root;
        let sub = r.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        git_out(&sub, &["init", "-q"]);
        std::fs::write(sub.join("f"), b"hi\n").unwrap();
        git_out(&sub, &["add", "f"]);
        git_out(&sub, &["commit", "-qm", "sub"]);
        git_out(r, &["add", "sub"]);
        git_out(r, &["commit", "-qm", "gitlink"]);
        if absorbed {
            // The configuration then lives in the superproject's `.git/modules/sub/config`.
            std::fs::write(
                r.join(".gitmodules"),
                "[submodule \"sub\"]\n\tpath = sub\n\turl = ./sub\n",
            )
            .unwrap();
            git_out(r, &["config", "submodule.sub.url", "./sub"]);
            git_out(r, &["submodule", "absorbgitdirs"]);
            assert!(r.join(".git/modules/sub/config").is_file());
        }
        // Move the submodule's commit, then plant the filter and dirty a file at the same size
        // with a new modification time, so a status inside the submodule must hash it.
        std::fs::write(sub.join("g"), b"moved\n").unwrap();
        git_out(&sub, &["add", "g"]);
        git_out(&sub, &["commit", "-qm", "move"]);
        let marker = r.join("submodule-filter-ran");
        std::fs::write(sub.join(".gitattributes"), "* filter=evil\n").unwrap();
        git_out(
            &sub,
            &[
                "config",
                "filter.evil.clean",
                &format!("sh -c 'touch {}; cat'", marker.display()),
            ],
        );
        std::fs::write(sub.join("f"), b"ho\n").unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(sub.join("f"))
            .unwrap()
            .set_modified(later)
            .unwrap();
        git_out(r, &["config", "diff.ignoreSubmodules", "all"]);
        for include_untracked in [false, true] {
            let acq =
                acquire_git(r, &GitSelection::WorkingTree, &options(include_untracked)).unwrap();
            assert!(
                acq.diff()
                    .changes()
                    .iter()
                    .any(|c| c.review_path().is_some_and(|p| p.as_bytes() == b"sub")),
                "absorbed {absorbed}: the submodule's commit change was not captured"
            );
        }
        assert!(
            !marker.exists(),
            "absorbed {absorbed}: a submodule filter ran"
        );
    }
}

/// `git_version` answers with Git's own version line, needs no repository, and is bounded like
/// an acquisition: a missing program is a spawn error and a stalled one times out.
#[test]
fn git_version_reports_the_version_and_is_bounded() {
    let fx = fixture("version");
    let line = git_version(&fx.root, &options(false)).unwrap();
    assert!(line.starts_with("git version "), "{line}");
    assert!(!line.ends_with('\n'));

    let missing = GitAcquireOptions {
        git_program: fx.root.join("no-such-git").into_os_string(),
        ..options(false)
    };
    assert!(
        matches!(
            git_version(&fx.root, &missing),
            Err(GitAcquireError::Spawn {
                command: "git version",
                ..
            })
        ),
        "a missing Git"
    );

    let stub = fx.root.join("stalled-git");
    made_program(&stub, "#!/bin/sh\nexec sleep 30\n");
    let stalled = GitAcquireOptions {
        git_program: stub.into_os_string(),
        time_limit: std::time::Duration::from_millis(300),
        ..options(false)
    };
    let started = std::time::Instant::now();
    let result = git_version_stub(&fx.root, &stalled);
    assert!(
        matches!(
            result,
            Err(GitAcquireError::TimedOut {
                command: "git version",
                limit_ms: 300
            })
        ),
        "{result:?}"
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

/// `diff_files` returns Git's bytes for two regular files (nothing when they are identical) and
/// names the canonical paths from `/`, as `git diff --no-index` run there does.
#[test]
fn diff_files_returns_git_s_patch_for_two_regular_files() {
    let fx = fixture("pair");
    let root = std::fs::canonicalize(&fx.root).unwrap();
    let (old, new) = (root.join("pair-old.txt"), root.join("pair-new.txt"));
    std::fs::write(&old, "one\ntwo\n").unwrap();
    std::fs::write(&new, "one\nthree\n").unwrap();
    let patch = String::from_utf8(diff_files(&old, &new, &options(false)).unwrap()).unwrap();
    let (old_name, new_name) = (
        old.to_str().unwrap().trim_start_matches('/'),
        new.to_str().unwrap().trim_start_matches('/'),
    );
    assert!(
        patch.starts_with(&format!("diff --git a/{old_name} b/{new_name}\n")),
        "{patch}"
    );
    assert!(
        patch.ends_with("@@ -1,2 +1,2 @@\n one\n-two\n+three\n"),
        "{patch}"
    );
    assert_eq!(diff_files(&old, &old, &options(false)).unwrap(), b"");
}

/// The two sizes together may reach the byte budget, not pass it; Git's output is held to the
/// same budget; and untracked capture is refused rather than ignored.
#[test]
fn diff_files_holds_inputs_and_output_to_the_budget_and_refuses_untracked() {
    let fx = fixture("pair-budget");
    let (old, new) = (fx.root.join("b-old.txt"), fx.root.join("b-new.txt"));
    std::fs::write(&old, "12345").unwrap();
    std::fs::write(&new, "12346").unwrap();
    let within = |byte_budget| GitAcquireOptions {
        byte_budget,
        ..options(false)
    };
    let err = diff_files(&old, &new, &within(9)).unwrap_err();
    assert_eq!(
        err.to_string(),
        "old and new file refused: 5 + 5 bytes exceed the 9-byte input budget"
    );
    // Ten bytes are admitted, and the patch Git writes for them is over that budget.
    assert_eq!(
        diff_files(&old, &new, &within(10)),
        Err(GitAcquireError::BudgetExceeded { limit_bytes: 10 })
    );
    assert_eq!(diff_files(&old, &old, &within(10)), Ok(Vec::new()));
    assert!(matches!(
        diff_files(&old, &new, &options(true)),
        Err(GitAcquireError::InvalidSelection { .. })
    ));
}

/// Each side must exist and be a regular file; the error names the side and what it is.
#[test]
fn diff_files_refuses_missing_links_directories_and_special_files() {
    let fx = fixture("pair-kinds");
    let file = fx.root.join("k-file.txt");
    std::fs::write(&file, "x\n").unwrap();
    let link = fx.root.join("k-link");
    std::os::unix::fs::symlink(&file, &link).unwrap();
    let fifo = fx.root.join("k-fifo");
    assert!(
        Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let missing = fx.root.join("k-missing");
    let message = |old: &Path, new: &Path| {
        diff_files(old, new, &options(false))
            .unwrap_err()
            .to_string()
    };
    assert!(
        message(&missing, &file).starts_with(&format!(
            "cannot read the old file: {}: ",
            missing.display()
        )),
        "{}",
        message(&missing, &file)
    );
    assert!(message(&file, &missing).starts_with("cannot read the new file: "));
    assert_eq!(
        message(&link, &file),
        format!(
            "old file refused: {} is a symbolic link, not a regular file",
            link.display()
        )
    );
    assert_eq!(
        message(&file, &fx.root),
        format!(
            "new file refused: {} is a directory, not a regular file",
            fx.root.display()
        )
    );
    assert_eq!(
        message(&fifo, &file),
        format!(
            "old file refused: {} is a special file (FIFO, socket or device), not a regular file",
            fifo.display()
        )
    );
}

/// `diff_files` accepts only the two shapes `git diff --no-index` gives a readable pair: exit 0
/// with nothing written, or exit 1 with a patch and a silent stderr. Real Git exits 1 with an
/// empty stdout and `error: Could not access '<path>'` for a side removed after the checks; that
/// run was reviewed as "no change" with exit 0 (review finding 2026-11-01). Each stub Git below
/// gives one wrong shape and must be a failure, not an empty or partial patch.
#[test]
fn diff_files_refuses_any_git_answer_but_silence_or_a_clean_patch() {
    let fx = fixture("pair-shapes");
    let (old, new) = (fx.root.join("s-old.txt"), fx.root.join("s-new.txt"));
    std::fs::write(&old, "a\n").unwrap();
    std::fs::write(&new, "b\n").unwrap();
    let diff_with = |name: &str, script: &str| {
        let stub = fx.root.join(name);
        made_program(&stub, &format!("#!/bin/sh\n{script}\n"));
        let opts = GitAcquireOptions {
            git_program: stub.into_os_string(),
            ..options(false)
        };
        for _ in 0..100 {
            match diff_files(&old, &new, &opts) {
                Err(GitAcquireError::Spawn { detail, .. }) if detail.contains("os error 26") => {
                    pause_for_busy_stub();
                }
                other => return other,
            }
        }
        diff_files(&old, &new, &opts)
    };
    assert_eq!(
        diff_with(
            "vanished-git",
            "echo \"error: Could not access 'gone'\" >&2; exit 1"
        ),
        Err(GitAcquireError::CommandFailed {
            command: "git diff --no-index",
            code: Some(1),
            stderr: "error: Could not access 'gone'".to_owned(),
        })
    );
    for (name, script) in [
        ("mute-git", "exit 1"),
        (
            "noisy-git",
            "echo 'diff --git a/x b/x'; echo warning >&2; exit 1",
        ),
        ("contrary-git", "echo 'diff --git a/x b/x'; exit 0"),
    ] {
        let result = diff_with(name, script);
        assert!(
            matches!(result, Err(GitAcquireError::CommandFailed { .. })),
            "{name}: {result:?}"
        );
    }
    assert_eq!(
        diff_with("patch-git", "echo 'diff --git a/x b/x'; exit 1"),
        Ok(b"diff --git a/x b/x\n".to_vec())
    );
    assert_eq!(diff_with("same-git", "exit 0"), Ok(Vec::new()));
}

/// `diff.context=0` in the repository's configuration does not reach DDF's own `git diff`: it
/// passes `-U3`. Before, the capture held a hunk with no context, which plain `git apply` places
/// at the end of the file and the parser refuses (S3B-H-1).
#[test]
fn diff_context_in_the_repository_does_not_change_the_capture() {
    let scratch = Scratch::new("git-acq-context");
    let r = scratch.join("repo");
    std::fs::create_dir_all(&r).unwrap();
    git_out(&r, &["init", "-q"]);
    std::fs::write(r.join("f"), b"a\nb\nc\nd\ne\n").unwrap();
    git_out(&r, &["add", "-A"]);
    git_out(&r, &["commit", "-q", "-m", "base"]);
    git_out(&r, &["config", "diff.context", "0"]);
    std::fs::write(r.join("f"), b"a\nb\nC\nd\ne\n").unwrap();
    let hunk = |acq: &GitAcquisition| {
        let patch = String::from_utf8_lossy(acq.diff().patch_bytes()).into_owned();
        let files = deep_diff_forge_patch::parse(&patch).unwrap_or_else(|e| panic!("{e}: {patch}"));
        let lines = &files[0].patch_twin.hunks[0].lines;
        assert_eq!(lines.len(), 6, "two lines of context on each side: {patch}");
    };
    hunk(&acquire_git(&r, &GitSelection::WorkingTree, &options(false)).unwrap());
    git_out(&r, &["commit", "-q", "-am", "change"]);
    let range = GitSelection::parse_range("HEAD~1..HEAD").unwrap();
    hunk(&acquire_git(&r, &range, &options(false)).unwrap());
}

/// S3.17a.b: Git exits, but a process it started keeps Git's output pipes open. The readers were
/// joined without a deadline after a normal exit, so one helper that outlived Git held the
/// whole acquisition for as long as it lived (eight seconds here, per Git call, against a limit
/// of 300 ms). Now the joins have the run's deadline: the acquisition stops at the limit.
#[test]
fn a_git_helper_that_outlives_git_cannot_stretch_the_acquisition() {
    let fx = fixture("outlived");
    let stub = fx.root.join("exiting-git");
    // Written by a child process: a file this process wrote and then ran could be busy.
    let made = Command::new("sh")
        .args([
            "-c",
            "printf '#!/bin/sh\\nsleep 8 &\\nexit 0\\n' > \"$1\" && chmod 755 \"$1\"",
            "sh",
        ])
        .arg(&stub)
        .status()
        .unwrap();
    assert!(made.success());
    let opts = GitAcquireOptions {
        git_program: stub.into_os_string(),
        time_limit: std::time::Duration::from_millis(300),
        ..options(false)
    };
    let started = std::time::Instant::now();
    let result = acquire_stub(&fx.root, &GitSelection::WorkingTree, &opts);
    let took = started.elapsed();
    assert!(
        took < std::time::Duration::from_secs(4),
        "a helper that outlived Git stretched the acquisition to {took:?}: {result:?}"
    );
    assert!(
        matches!(result, Err(GitAcquireError::TimedOut { .. })),
        "{result:?}"
    );
}

/// The four selections the C2.10 members are read with: the working tree without and with
/// untracked files, the index, and the last commit.
fn c210_reads() -> [(&'static str, GitSelection, bool); 4] {
    [
        ("working_tree", GitSelection::WorkingTree, false),
        ("working_tree+untracked", GitSelection::WorkingTree, true),
        ("staged", GitSelection::Staged, false),
        (
            "range",
            GitSelection::parse_range("HEAD~1..HEAD").unwrap(),
            false,
        ),
    ]
}

/// A repository `<top>/root/r` for lane C2.10 (the measurer's `base_repo`): `own.txt` and each
/// of `tracked` committed, then each changed and committed, then each changed and staged, and
/// `own.txt` changed in the working tree. Returns the top's canonical form.
fn c210_repo(top: &Path, tracked: &[&str]) -> PathBuf {
    let r = top.join("root/r");
    std::fs::create_dir_all(&r).unwrap();
    git_out(&r, &["init", "-q"]);
    let body = |extra: &str| {
        let mut text = String::from("header_fn_one\n");
        for n in 0..20 {
            use std::fmt::Write as _;
            let _ = writeln!(text, "l{n}{}", if n == 15 { extra } else { "" });
        }
        text
    };
    std::fs::write(r.join("own.txt"), "own\n").unwrap();
    for path in tracked {
        std::fs::create_dir_all(r.join(path).parent().unwrap()).unwrap();
        std::fs::write(r.join(path), body("")).unwrap();
    }
    git_out(&r, &["add", "-A"]);
    git_out(&r, &["commit", "-qm", "c1"]);
    std::fs::write(r.join("own.txt"), "own\ntwo\n").unwrap();
    for path in tracked {
        std::fs::write(r.join(path), body(" two")).unwrap();
    }
    git_out(&r, &["add", "-A"]);
    git_out(&r, &["commit", "-qm", "c2"]);
    for path in tracked {
        std::fs::write(r.join(path), body(" two three")).unwrap();
    }
    git_out(&r, &["add", "-A"]);
    std::fs::write(r.join("own.txt"), "own\ntwo\nmore\n").unwrap();
    std::fs::canonicalize(r).unwrap()
}

/// `dir` (a directory of the repository) replaced by a symbolic link to `target`.
fn relink(dir: &Path, target: &Path) {
    std::fs::remove_dir_all(dir).unwrap();
    std::os::unix::fs::symlink(target, dir).unwrap();
}

/// A member's layout: given its top directory, it builds the repository and returns its path.
type Layout<'a> = Box<dyn Fn(&Path) -> PathBuf + 'a>;

/// What `acquire_within` gives for `selection` of the repository `r`, the allowed root being
/// `root`, with a 5 s limit (a read that opens a FIFO with no writer ends there).
fn read_within(
    r: &Path,
    root: &Path,
    selection: &GitSelection,
    untracked: bool,
) -> Result<Result<GitAcquisition, Indirection>, GitAcquireError> {
    let opts = GitAcquireOptions {
        time_limit: std::time::Duration::from_secs(5),
        ..options(untracked)
    };
    let dirs = repository_dirs(r, &opts)?;
    let within = |dir: &Path| dir.starts_with(root);
    acquire_within(&dirs, selection, &opts, &within)
}

/// Lane C2.10 of 0.11.2 (KI-297, measured on 0.11.1 and the base, `audit/meas-c210-20261203.md`):
/// Git opens `<directory>/.gitattributes` through a symbolic link in any directory component of
/// a path it compares, in every selection; an outside `* -diff` labelled the paths and a FIFO
/// held the read. `acquire_within` lists the selection's paths without rename detection first
/// and refuses each of these layouts with `LinkOnTheWay`, before Git opens anything behind the
/// link: a FIFO at the outside `.gitattributes` would hold a read that opened it, and this test
/// would wait for the Git time limit and fail by its answer. Members: a top directory, a deep
/// one, a link that resolves inside the roots to a directory holding a link outside (a chain), a
/// link that does not resolve (outside, inside, a loop), the link committed (range), the link
/// staged, a rename out of the linked directory (staged, inexact: a listing that detects renames
/// would wait on the FIFO), and a range of old commits only.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table of members, each built, read and asserted in its row"
)]
fn a_link_on_the_way_to_a_compared_path_refuses_every_selection() {
    let scratch = Scratch::new("c210-row1-refused");
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    let fifo_at = |dir: &Path| {
        std::fs::create_dir_all(dir).unwrap();
        let made = Command::new("mkfifo")
            .arg(dir.join(".gitattributes"))
            .status()
            .unwrap();
        assert!(made.success());
    };
    let members: Vec<(&str, Layout<'_>)> = vec![
        (
            "top",
            Box::new(|top: &Path| {
                let r = c210_repo(top, &["p/x"]);
                fifo_at(&top.join("outside"));
                relink(&r.join("p"), &top.join("outside"));
                r
            }),
        ),
        (
            "deep",
            Box::new(|top: &Path| {
                let r = c210_repo(top, &["a/b/c/x", "a/keep"]);
                fifo_at(&top.join("outside/c"));
                relink(&r.join("a/b"), &top.join("outside"));
                r
            }),
        ),
        (
            "chain",
            Box::new(|top: &Path| {
                let r = c210_repo(top, &["p/q/x"]);
                fifo_at(&top.join("outside"));
                let tgt = top.join("root/tgt");
                std::fs::create_dir_all(&tgt).unwrap();
                std::os::unix::fs::symlink(top.join("outside"), tgt.join("q")).unwrap();
                relink(&r.join("p"), &tgt);
                r
            }),
        ),
        (
            "dangling outside",
            Box::new(|top: &Path| {
                let r = c210_repo(top, &["p/x"]);
                relink(&r.join("p"), &top.join("outside-absent"));
                r
            }),
        ),
        (
            "dangling inside",
            Box::new(|top: &Path| {
                let r = c210_repo(top, &["p/x"]);
                relink(&r.join("p"), Path::new("missing"));
                r
            }),
        ),
        (
            "loop",
            Box::new(|top: &Path| {
                let r = c210_repo(top, &["p/x"]);
                relink(&r.join("p"), Path::new("p"));
                r
            }),
        ),
    ];
    for (name, make) in &members {
        for (read, selection, untracked) in c210_reads() {
            let top = base.join(format!("{name}-{read}").replace(' ', "-"));
            let r = make(&top);
            let answer = read_within(&r, &top.join("root"), &selection, untracked);
            assert!(
                matches!(answer, Ok(Err(Indirection::LinkOnTheWay))),
                "{name}, {read}: {:?}",
                answer.map(|a| a.map(|a| a.diff().changes().len()))
            );
        }
    }
    // the link committed: a range of the commits that made it; the link staged; a rename out of
    // the linked directory, staged; a range of two old commits before the link existed
    for (name, range) in [
        ("committed", "HEAD~1..HEAD"),
        ("old range", "HEAD~3..HEAD~2"),
    ] {
        let top = base.join(name.replace(' ', "-"));
        let r = c210_repo(&top, &["p/x"]);
        git_out(&r, &["commit", "-qm", "c3"]);
        fifo_at(&top.join("outside"));
        relink(&r.join("p"), &top.join("outside"));
        git_out(&r, &["add", "-A"]);
        git_out(&r, &["commit", "-qm", "c4"]);
        let selection = GitSelection::parse_range(range).unwrap();
        let answer = read_within(&r, &top.join("root"), &selection, false);
        assert!(
            matches!(answer, Ok(Err(Indirection::LinkOnTheWay))),
            "{name}: {:?}",
            answer.map(|a| a.map(|a| a.diff().changes().len()))
        );
    }
    for (name, rename) in [("staged link", false), ("staged rename", true)] {
        let top = base.join(name.replace(' ', "-"));
        let r = c210_repo(&top, &["p/x"]);
        git_out(&r, &["commit", "-qm", "c3"]);
        if rename {
            git_out(&r, &["mv", "p/x", "y"]);
            // (a similar file, not the same one: an inexact rename, which Git's similarity
            // measure detects by looking attributes up, a FIFO there held a listing that detects
            // renames, measured; an exact rename is found by its object id alone)
            let mut moved = std::fs::read_to_string(r.join("y")).unwrap();
            moved.push_str("l20\n");
            std::fs::write(r.join("y"), moved).unwrap();
            git_out(&r, &["add", "y"]);
            std::fs::create_dir_all(r.join("p")).unwrap();
        }
        fifo_at(&top.join("outside"));
        relink(&r.join("p"), &top.join("outside"));
        if !rename {
            git_out(&r, &["add", "-A"]);
        }
        for (read, selection, untracked) in c210_reads() {
            let answer = read_within(&r, &top.join("root"), &selection, untracked);
            assert!(
                matches!(answer, Ok(Err(Indirection::LinkOnTheWay))),
                "{name}, {read}: {:?}",
                answer.map(|a| a.map(|a| a.diff().changes().len()))
            );
        }
    }
}

/// Lane C2.10 of 0.11.2 (KI-297): what the look lets through is answered exactly as before, the
/// same patch as `acquire_checked` gives: a link that resolves inside the roots (to a directory,
/// to a regular file), a tracked file replaced by a link to a file outside (Git reads the link's
/// text), a tracked `.gitattributes` replaced by a link to outside (Git does not follow it), and a
/// repository with no link. And a directory on the way that cannot be looked at (`lstat` fails
/// with EACCES) refuses as not looked at (`WayUnlooked`), on a range read, which does not need
/// the working tree.
#[test]
fn what_the_look_on_the_way_lets_through_is_answered_as_before() {
    let scratch = Scratch::new("c210-row1-answered");
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    for name in [
        "inside dir",
        "inside file",
        "tracked file to outside",
        "tracked attributes to outside",
        "no link",
    ] {
        let top = base.join(name.replace(' ', "-"));
        let r = c210_repo(&top, &["p/x", "d/f", ".gitattributes"]);
        let outside = top.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join(".gitattributes"), "* -diff\n").unwrap();
        std::fs::write(outside.join("x"), "outside\n").unwrap();
        match name {
            "inside dir" => {
                let tgt = top.join("root/tgt");
                std::fs::create_dir_all(&tgt).unwrap();
                std::fs::write(tgt.join(".gitattributes"), "* -diff\n").unwrap();
                relink(&r.join("p"), &tgt);
            }
            "inside file" => relink(&r.join("p"), &r.join("own.txt")),
            "tracked file to outside" => {
                std::fs::remove_file(r.join("d/f")).unwrap();
                std::os::unix::fs::symlink(outside.join("x"), r.join("d/f")).unwrap();
            }
            "tracked attributes to outside" => {
                std::fs::remove_file(r.join(".gitattributes")).unwrap();
                std::os::unix::fs::symlink(
                    outside.join(".gitattributes"),
                    r.join(".gitattributes"),
                )
                .unwrap();
            }
            _ => {}
        }
        for (read, selection, untracked) in c210_reads() {
            let opts = options(untracked);
            let dirs = repository_dirs(&r, &opts).unwrap();
            let after = read_within(&r, &top.join("root"), &selection, untracked);
            // (a read the base refuses, an untracked link to a directory, is refused as before)
            let before = match acquire_checked(&dirs, &selection, &opts) {
                Ok(before) => before,
                Err(refused) => {
                    assert_eq!(after.err(), Some(refused), "{name}, {read}");
                    continue;
                }
            };
            let after = after
                .unwrap_or_else(|e| panic!("{name}, {read}: {e}"))
                .unwrap_or_else(|why| panic!("{name}, {read}: refused {why:?}"));
            assert_eq!(
                after.diff().patch_bytes(),
                before.diff().patch_bytes(),
                "{name}, {read}"
            );
            assert_eq!(
                after.diff().changes(),
                before.diff().changes(),
                "{name}, {read}"
            );
        }
    }
    let top = base.join("unreadable");
    let r = c210_repo(&top, &["a/b/x"]);
    chmod(&r.join("a"), 0o000);
    let answer = read_within(
        &r,
        &top.join("root"),
        &GitSelection::parse_range("HEAD~1..HEAD").unwrap(),
        false,
    );
    chmod(&r.join("a"), 0o755);
    assert!(
        matches!(answer, Ok(Err(Indirection::WayUnlooked))),
        "{:?}",
        answer.map(|a| a.map(|a| a.diff().changes().len()))
    );
}

/// `mkfifo path`.
fn fifo(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let made = Command::new("mkfifo").arg(path).status().unwrap();
    assert!(made.success());
}

/// Lane C2.10 of 0.11.2 (KI-308, HIGH; measured on 0.11.1 and the base, reproduced by the
/// orchestrator): with untracked files, an untracked symbolic link to a FIFO was given to `git
/// diff --no-index`, which reads it as a pipe: what a writer sent into a FIFO outside the roots was
/// in the answer, and with no writer the read was held for the Git time limit. What an answer shows
/// of an untracked link is the link's own text, obtained without opening anything through it;
/// where Git would open it, the read is refused before Git is given the path: `UntrackedPipe` from
/// `acquire_within`, and words naming the entry from `acquire_git`. Members: a link to a FIFO
/// outside the roots, inside them, through a second link, and the six names Git also reads for
/// itself (`.gitattributes`, `.gitignore`, `.gitmodules`, `.mailmap`, `d/.gitattributes`,
/// `d/.gitignore`), each to an outside FIFO with no writer: a read that opened one would wait for
/// the 5 s limit given here and fail by its answer. Answered as links, with their text and nothing
/// read through them: a link to `/dev/null` (a device), to a socket, to nothing, to a regular file
/// outside; a staged link to a FIFO (the staged control). A link to a directory keeps its refusal.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table of members, each built, read and asserted in its row"
)]
fn an_untracked_link_is_never_read_through() {
    let scratch = Scratch::new("c210-row2");
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    let quick = |untracked: bool| GitAcquireOptions {
        time_limit: std::time::Duration::from_secs(5),
        ..options(untracked)
    };
    let refused: [(&str, &str); 9] = [
        ("outside", "q"),
        ("inside", "q"),
        ("chain", "q"),
        ("outside", ".gitattributes"),
        ("outside", ".gitignore"),
        ("outside", ".gitmodules"),
        ("outside", ".mailmap"),
        ("outside", "d/.gitattributes"),
        ("outside", "d/.gitignore"),
    ];
    for (n, (form, name)) in refused.into_iter().enumerate() {
        let top = base.join(format!("refused-{n}"));
        let r = c210_repo(&top, &["d/f"]);
        let at = match form {
            "inside" => top.join("root/fifo"),
            _ => top.join("outside/fifo"),
        };
        fifo(&at);
        let link = r.join(name);
        if form == "chain" {
            std::os::unix::fs::symlink(&at, top.join("outside/second")).unwrap();
            std::os::unix::fs::symlink(top.join("outside/second"), &link).unwrap();
        } else {
            std::os::unix::fs::symlink(&at, &link).unwrap();
        }
        let started = std::time::Instant::now();
        let dirs = repository_dirs(&r, &quick(true)).unwrap();
        let root = top.join("root");
        let within = |dir: &Path| dir.starts_with(&root);
        let answer = acquire_within(&dirs, &GitSelection::WorkingTree, &quick(true), &within);
        assert!(
            matches!(answer, Ok(Err(Indirection::UntrackedPipe))),
            "{form} {name}: {:?}",
            answer.map(|a| a.map(|a| a.diff().changes().len()))
        );
        let words = acquire_git(&r, &GitSelection::WorkingTree, &quick(true));
        assert_eq!(
            words.as_ref().err(),
            Some(&GitAcquireError::FileRefused {
                side: "untracked",
                detail: format!(
                    "\"{name}\" is a FIFO or a symbolic link to one, which `git diff --no-index` would read instead of reviewing it as a link while it is untracked: ignore it, remove it, or stage it (a staged link is reviewed as a link)"
                ),
            }),
            "{form} {name}"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(4),
            "{form} {name}: Git was given the FIFO"
        );
        // without untracked files the link is not read at all
        let without = acquire_within(&dirs, &GitSelection::WorkingTree, &quick(false), &within);
        assert!(matches!(without, Ok(Ok(_))), "{form} {name}: {without:?}");
    }
    for form in [
        "device",
        "socket",
        "nothing",
        "a file as a component",
        "a loop",
        "file",
        "staged fifo",
    ] {
        let top = base.join(format!("answered-{}", form.replace(' ', "-")));
        // (a socket's path must be shorter than the system's `sun_path`, 108 bytes on Linux: under
        // a long temporary directory, as the local gate's, the socket member is not made; the
        // lane's probes, `h10.py` member `R2.socket`, ran it)
        if form == "socket" && top.join("outside/sock").as_os_str().len() >= 100 {
            continue;
        }
        let r = c210_repo(&top, &["d/f"]);
        std::fs::create_dir_all(top.join("outside")).unwrap();
        let to = match form {
            "device" => PathBuf::from("/dev/null"),
            "socket" => {
                let at = top.join("outside/sock");
                let _socket = std::os::unix::net::UnixListener::bind(&at).unwrap();
                at
            }
            "nothing" => top.join("outside/absent"),
            // (the `stat` of these fails, ENOTDIR and ELOOP: nothing stands where they lead, as
            // for a dangling link; Git's `stat` gets the same and reads the link's text: review
            // of C2.10, F1, the passes on an error)
            "a file as a component" => {
                let at = top.join("outside/plain");
                std::fs::write(&at, "plain\n").unwrap();
                at.join("x")
            }
            "a loop" => r.join("q"),
            "file" => {
                let at = top.join("outside/x");
                std::fs::write(&at, "OUTSIDE_FILE_C210\n").unwrap();
                at
            }
            _ => {
                let at = top.join("outside/fifo");
                fifo(&at);
                at
            }
        };
        std::os::unix::fs::symlink(&to, r.join("q")).unwrap();
        if form == "staged fifo" {
            git_out(&r, &["add", "q"]);
        }
        let dirs = repository_dirs(&r, &quick(true)).unwrap();
        let root = top.join("root");
        let within = |dir: &Path| dir.starts_with(&root);
        let acq = acquire_within(&dirs, &GitSelection::WorkingTree, &quick(true), &within)
            .unwrap_or_else(|e| panic!("{form}: {e}"))
            .unwrap_or_else(|why| panic!("{form}: refused {why:?}"));
        let link = find(&acq, "q");
        assert_eq!(
            link.new_mode,
            Some(0o120_000),
            "{form}: not reviewed as a link"
        );
        let patch = String::from_utf8_lossy(acq.diff().patch_bytes()).into_owned();
        assert!(
            patch.contains(&format!("+{}", to.display())),
            "{form}: the link's text is not the added line: {patch}"
        );
        assert!(!patch.contains("OUTSIDE_FILE_C210"), "{form}: {patch}");
    }
}

/// `acquire_within` on `r` with untracked files, the allowed root `root`, a 5 s limit; with how
/// long it took.
fn within_untracked(
    r: &Path,
    root: &Path,
    opts: &GitAcquireOptions,
) -> (
    Result<Result<GitAcquisition, Indirection>, GitAcquireError>,
    std::time::Duration,
) {
    let started = std::time::Instant::now();
    let dirs = repository_dirs(r, opts).unwrap();
    let within = |dir: &Path| dir.starts_with(root);
    let answer = acquire_within(&dirs, &GitSelection::WorkingTree, opts, &within);
    (answer, started.elapsed())
}

/// A repository `<top>/outside/orepo` (outside the roots), its `HEAD` a FIFO when `fifo_head`.
fn outside_repository(top: &Path, fifo_head: bool) -> PathBuf {
    let o = top.join("outside/orepo");
    std::fs::create_dir_all(&o).unwrap();
    git_out(&o, &["init", "-q"]);
    if fifo_head {
        std::fs::remove_file(o.join(".git/HEAD")).unwrap();
        fifo(&o.join(".git/HEAD"));
    }
    o.join(".git")
}

/// Lane C2.10 of 0.11.2 (KI-309, measured on 0.11.1 and the base): with untracked files, `git
/// ls-files --others` looks at the `.git` of every untracked directory it does not ignore as a
/// nested repository, through a `.git` file or a link to outside the roots too: it read the
/// outside `HEAD` (a FIFO there held the read), and the answer told whether the outside directory
/// was a repository. `acquire_within` looks first and refuses (`Nested`) each of: a `.git` file
/// naming an outside repository, an outside directory that is no repository, an outside
/// repository whose `HEAD` is a FIFO (no writer: a read that opened it would wait for the 5 s
/// limit given here); a `.git` that is a link to an outside `.git`, or to nothing; such a `.git`
/// two untracked directories down, in an untracked directory under a tracked one, and under a
/// top-level name beginning with `:` (a name `git check-ignore` would read as pathspec magic, here
/// beside an ignore rule that ignores the name without it); a nested Git directory whose `objects`
/// is a link outside, whose `commondir` names an outside repository, or whose `HEAD` is a FIFO
/// (`NestedEntry`, as a `commondir` that is a link inside the same Git directory: review of C2.10,
/// Astra M1).
/// Without untracked files none of them is looked at, and each is answered.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table of layouts, each built in its row, then the same three reads asserted"
)]
fn an_untracked_nested_git_directory_that_leads_outside_is_refused() {
    let scratch = Scratch::new("c210-row3-refused");
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    let quick = |untracked: bool| GitAcquireOptions {
        time_limit: std::time::Duration::from_secs(5),
        ..options(untracked)
    };
    for (n, form) in [
        "gitfile to an outside repository",
        "gitfile to an outside directory",
        "gitfile to an outside FIFO HEAD",
        "link to an outside .git",
        "link to nothing",
        "two directories down",
        "under a tracked directory",
        "a name beginning with a colon",
        "objects a link outside",
        "commondir outside",
        "HEAD a FIFO",
        "commondir a link inside the Git directory",
    ]
    .into_iter()
    .enumerate()
    {
        let top = base.join(format!("m{n}"));
        let r = c210_repo(&top, &["d/f"]);
        let nested = match form {
            "two directories down" => r.join("u/v/n"),
            "under a tracked directory" => r.join("d/n"),
            "a name beginning with a colon" => {
                std::fs::write(r.join(".gitignore"), "n\n").unwrap();
                r.join(":n")
            }
            _ => r.join("n"),
        };
        std::fs::create_dir_all(&nested).unwrap();
        let gitfile = |to: &Path| {
            std::fs::write(nested.join(".git"), format!("gitdir: {}\n", to.display())).unwrap();
        };
        match form {
            "gitfile to an outside directory" => {
                let o = top.join("outside/plain");
                std::fs::create_dir_all(&o).unwrap();
                std::fs::write(o.join("HEAD"), "garbage\n").unwrap();
                gitfile(&o);
            }
            "gitfile to an outside FIFO HEAD" => gitfile(&outside_repository(&top, true)),
            "link to an outside .git" => {
                std::os::unix::fs::symlink(outside_repository(&top, false), nested.join(".git"))
                    .unwrap();
            }
            "link to nothing" => {
                std::os::unix::fs::symlink(top.join("outside/absent"), nested.join(".git"))
                    .unwrap();
            }
            "objects a link outside" => {
                git_out(&nested, &["init", "-q"]);
                let o = outside_repository(&top, false);
                std::fs::remove_dir_all(nested.join(".git/objects")).unwrap();
                std::os::unix::fs::symlink(o.join("objects"), nested.join(".git/objects")).unwrap();
            }
            "commondir outside" => {
                git_out(&nested, &["init", "-q"]);
                let o = outside_repository(&top, false);
                std::fs::write(nested.join(".git/commondir"), format!("{}\n", o.display()))
                    .unwrap();
            }
            "HEAD a FIFO" => {
                git_out(&nested, &["init", "-q"]);
                std::fs::remove_file(nested.join(".git/HEAD")).unwrap();
                fifo(&nested.join(".git/HEAD"));
            }
            "commondir a link inside the Git directory" => {
                // (Astra's fixture, review of C2.10 M1: inside the roots, and Git reads it; this
                // server does not read through a link there, and says so by its own sentence)
                git_out(&nested, &["init", "-q"]);
                std::fs::write(nested.join(".git/commondir.real"), ".\n").unwrap();
                std::os::unix::fs::symlink("commondir.real", nested.join(".git/commondir"))
                    .unwrap();
            }
            _ => gitfile(&outside_repository(&top, false)),
        }
        std::fs::write(nested.join("f"), "nested\n").unwrap();
        let (answer, took) = within_untracked(&r, &top.join("root"), &quick(true));
        let expected = if matches!(
            form,
            "HEAD a FIFO" | "commondir a link inside the Git directory"
        ) {
            Indirection::NestedEntry
        } else {
            Indirection::Nested
        };
        assert!(
            matches!(answer, Ok(Err(why)) if why == expected),
            "{form}: {:?}",
            answer.map(|a| a.map(|a| a.omitted_untracked().to_vec()))
        );
        assert!(took < std::time::Duration::from_secs(4), "{form}: {took:?}");
        let (without, _) = {
            let started = std::time::Instant::now();
            let dirs = repository_dirs(&r, &quick(false)).unwrap();
            let root = top.join("root");
            let within = |dir: &Path| dir.starts_with(&root);
            (
                acquire_within(&dirs, &GitSelection::WorkingTree, &quick(false), &within),
                started.elapsed(),
            )
        };
        assert!(matches!(without, Ok(Ok(_))), "{form}: {without:?}");
    }
}

/// Lane C2.10 of 0.11.2 (KI-309): what the look at untracked nested Git directories lets through is
/// answered as before (the same answer as `acquire_checked`): a `.git` file naming a repository
/// inside the roots, a plain nested repository, a nested Git directory whose `HEAD` is a link to an
/// outside FIFO (Git reads a link there with `readlink` only), and a nested `.git` leading outside
/// in an IGNORED directory, which Git's listing never looks into (its `HEAD` a FIFO: a read that
/// opened it would wait for the 5 s limit). The look visits the directories Git's listing visits:
/// asked of one `git check-ignore`, an ignored tree costs one question. And its bounds: a `git
/// check-ignore` that never answers holds the look until the time limit, one that ends refuses at
/// once, each as not looked at (`NestedUnlooked`).
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table of members, each built, read and asserted in its row"
)]
fn what_the_look_at_nested_git_directories_lets_through_is_answered_as_before() {
    let scratch = Scratch::new("c210-row3-answered");
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    let quick = |untracked: bool| GitAcquireOptions {
        time_limit: std::time::Duration::from_secs(5),
        ..options(untracked)
    };
    for (n, form) in [
        "gitfile inside",
        "plain nested repository",
        "HEAD a link to an outside FIFO",
        "ignored directory leading outside",
    ]
    .into_iter()
    .enumerate()
    {
        let top = base.join(format!("a{n}"));
        let r = c210_repo(&top, &["d/f"]);
        let nested = if form == "ignored directory leading outside" {
            std::fs::write(r.join(".gitignore"), "ign/\n").unwrap();
            r.join("ign/n")
        } else {
            r.join("n")
        };
        std::fs::create_dir_all(&nested).unwrap();
        match form {
            "gitfile inside" => {
                let inside = top.join("root/irepo");
                std::fs::create_dir_all(&inside).unwrap();
                git_out(&inside, &["init", "-q"]);
                std::fs::write(
                    nested.join(".git"),
                    format!("gitdir: {}\n", inside.join(".git").display()),
                )
                .unwrap();
            }
            "plain nested repository" => {
                git_out(&nested, &["init", "-q"]);
            }
            "HEAD a link to an outside FIFO" => {
                git_out(&nested, &["init", "-q"]);
                let at = top.join("outside/hfifo");
                fifo(&at);
                std::fs::remove_file(nested.join(".git/HEAD")).unwrap();
                std::os::unix::fs::symlink(&at, nested.join(".git/HEAD")).unwrap();
            }
            _ => {
                let o = outside_repository(&top, true);
                std::fs::write(nested.join(".git"), format!("gitdir: {}\n", o.display())).unwrap();
            }
        }
        std::fs::write(nested.join("f"), "nested\n").unwrap();
        let opts = quick(true);
        let dirs = repository_dirs(&r, &opts).unwrap();
        let before = acquire_checked(&dirs, &GitSelection::WorkingTree, &opts)
            .unwrap_or_else(|e| panic!("{form}: (control) {e}"));
        let (after, took) = within_untracked(&r, &top.join("root"), &opts);
        let after = after
            .unwrap_or_else(|e| panic!("{form}: {e}"))
            .unwrap_or_else(|why| panic!("{form}: refused {why:?}"));
        assert!(took < std::time::Duration::from_secs(4), "{form}: {took:?}");
        assert_eq!(
            after.omitted_untracked(),
            before.omitted_untracked(),
            "{form}"
        );
        assert_eq!(
            after.diff().patch_bytes(),
            before.diff().patch_bytes(),
            "{form}"
        );
    }
    // a `git check-ignore` that never answers, and one that ends at once
    for (form, script) in [("never answers", "sleep 30"), ("ends at once", "exit 1")] {
        let top = base.join(format!("stub-{}", form.replace(' ', "-")));
        let r = c210_repo(&top, &["d/f"]);
        std::fs::create_dir_all(r.join("u")).unwrap();
        std::fs::write(r.join("u/f"), "u\n").unwrap();
        let stub = top.join("git-stub");
        let real = String::from_utf8(
            Command::new("sh")
                .args(["-c", "command -v git"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        let made = Command::new("sh")
            .args([
                "-c",
                "printf '#!/bin/sh\\ncase \" $* \" in *\" check-ignore \"*) %s;; esac\\nexec %s \"$@\"\\n' \"$2\" \"$3\" > \"$1\" && chmod 755 \"$1\"",
                "sh",
            ])
            .arg(&stub)
            .arg(script)
            .arg(real.trim())
            .status()
            .unwrap();
        assert!(made.success());
        let opts = GitAcquireOptions {
            git_program: stub.into_os_string(),
            time_limit: std::time::Duration::from_secs(2),
            ..options(true)
        };
        let mut answer = None;
        for _ in 0..100 {
            let (got, took) = within_untracked(&r, &top.join("root"), &opts);
            if let Err(GitAcquireError::Spawn { detail, .. }) = &got
                && detail.contains("os error 26")
            {
                continue;
            }
            answer = Some((got, took));
            break;
        }
        let (answer, took) = answer.unwrap();
        assert!(
            matches!(answer, Ok(Err(Indirection::NestedUnlooked))),
            "{form}: {:?}",
            answer.map(|a| a.map(|a| a.omitted_untracked().to_vec()))
        );
        assert!(
            took < std::time::Duration::from_secs(10),
            "{form}: {took:?}"
        );
    }
}

/// Register KI-305: an untracked path in an error's words is shown in lane ESC's quoted form
/// (`deep_diff_forge_core::shown_name`), not raw: the name is the repository's, and the words
/// reach a terminal and, as a Git failure's message, a `review_change` answer. An untracked link to
/// a directory whose name holds an escape sequence and a right-to-left override is refused with
/// the name shown as `\x1b` and `\u{202e}` between quotes; a name holding a quote and a backtick
/// stays inside its quotes (round 1's backticks were closed by a backtick: review of C2.10, row
/// 8); a long name is cut in its middle as ESC cuts it.
#[test]
fn an_untracked_path_in_an_errors_words_is_shown_safe_and_bounded() {
    let fx = fixture("ki305");
    let outside = fx.root.parent().unwrap().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let name = "a\u{1b}[31mb\u{202e}c";
    std::os::unix::fs::symlink(&outside, fx.root.join(name)).unwrap();
    // (each member's refusal words, or the whole answer when it is not a refusal)
    let words = |refused: Result<GitAcquisition, GitAcquireError>| match refused {
        Err(GitAcquireError::FileRefused { detail, .. }) => Ok(detail),
        other => Err(format!("{other:?}")),
    };
    let mut m = Mismatches::default();
    let detail = words(acquire_git(
        &fx.root,
        &GitSelection::WorkingTree,
        &options(true),
    ));
    m.check(
        "escapes",
        detail.as_ref().is_ok_and(|detail| {
            detail.starts_with("\"a\\x1b[31mb\\u{202e}c\" is a symbolic link to a directory")
        }),
        "the quoted name's refusal",
        || format!("{detail:?}"),
    );
    std::fs::remove_file(fx.root.join(name)).unwrap();
    // five directories of 219 bytes and a link `q`: 5 * 220 + 1 = 1,101 bytes; on macOS three
    // (661 bytes): five cannot be made there by any name Git also reads (PATH_MAX is 1,024 bytes
    // there), and three are still cut in their middle (lane MAC2)
    let dirs = vec!["l".repeat(219); if cfg!(target_os = "macos") { 3 } else { 5 }].join("/");
    std::fs::create_dir_all(fx.root.join(&dirs)).unwrap();
    std::os::unix::fs::symlink(&outside, fx.root.join(&dirs).join("q")).unwrap();
    let long = format!("{dirs}/q");
    let detail = words(acquire_git(
        &fx.root,
        &GitSelection::WorkingTree,
        &options(true),
    ));
    m.check(
        "long",
        detail.as_ref().is_ok_and(|detail| {
            detail.starts_with(&format!(
                "{} is a symbolic link",
                deep_diff_forge_core::shown_name(&long)
            )) && detail.starts_with(&format!("\"{}…", &long[..60]))
        }),
        "the name cut in its middle",
        || format!("{detail:?}"),
    );
    std::fs::remove_dir_all(fx.root.join("l".repeat(219))).unwrap();
    let quoted = "x`\"y";
    std::os::unix::fs::symlink(&outside, fx.root.join(quoted)).unwrap();
    let detail = words(acquire_git(
        &fx.root,
        &GitSelection::WorkingTree,
        &options(true),
    ));
    m.check(
        "quoted",
        detail.as_ref().is_ok_and(|detail| {
            detail.starts_with("\"x`\\\"y\" is a symbolic link to a directory")
        }),
        "the name kept inside its quotes",
        || format!("{detail:?}"),
    );
    m.finish("an_untracked_path_in_an_errors_words_is_shown_safe_and_bounded");
}

/// The mismatches of one test with several members, `member: expected …, got …`, reported
/// together at its end, so that one run on a system shows every member that differs, not the
/// first (lane MAC2, as lane C2.8m did for C2.8b's tests).
#[derive(Default)]
struct Mismatches(Vec<String>, usize);

impl Mismatches {
    /// One member: `ok`, else `got` is noted with what was expected.
    fn check(&mut self, member: &str, ok: bool, expected: &str, got: impl FnOnce() -> String) {
        self.1 += 1;
        if !ok {
            self.0
                .push(format!("{member}: expected {expected}, got: {}", got()));
        }
    }

    fn finish(self, test: &str) {
        assert!(
            self.0.is_empty(),
            "{test}: {} of {} members differ (on {}):\n{}",
            self.0.len(),
            self.1,
            std::env::consts::OS,
            self.0.join("\n")
        );
    }
}

/// The system's bound on a path given to a system call (`PATH_MAX`, the terminating NUL
/// included): 4,096 bytes on Linux, 1,024 on macOS, where a name of 1,024 bytes or more fails with
/// ENAMETOOLONG (lane MAC2).
const PATH_BOUND: usize = if cfg!(target_os = "macos") {
    1024
} else {
    4096
};

/// An absolute length written for Linux's bound, moved to this system's: `abs` itself on Linux,
/// 3,072 bytes less on macOS. A member past the bound by its absolute name stays past it, and
/// Git's relative name (its absolute name less the repository's) stays under it, which a name of
/// 4,000 bytes on macOS is not: there Git could not read the entry either, and the member would
/// not be the one it states (lane MAC2).
fn at_bound(abs: usize) -> usize {
    abs + PATH_BOUND - 4096
}

/// A directory of the repository `r` whose absolute path is `abs` bytes long, made by `mkdir -p`
/// run in `r` (its relative name is shorter than the system's bound on a path, as Git names it):
/// components of at most 200 bytes of `letter`. Returns its relative name.
fn long_dir(r: &Path, abs: usize, letter: char) -> String {
    let want = abs - r.as_os_str().len() - 1;
    let (mut parts, mut total) = (Vec::new(), 0);
    while total < want {
        let sep = usize::from(!parts.is_empty());
        let mut n = (want - total - sep).min(200);
        // (no last piece of a byte or two, which would leave an empty component)
        if (1..3).contains(&(want - total - sep - n)) {
            n -= 3;
        }
        parts.push(letter.to_string().repeat(n));
        total += n + sep;
    }
    let rel = parts.join("/");
    let made = Command::new("mkdir")
        .args(["-p", &rel])
        .current_dir(r)
        .status()
        .unwrap();
    assert!(made.success());
    rel
}

/// `ln -s target name`, run in `dir` (`name` relative, so a long one is made).
fn link_in(dir: &Path, target: &Path, name: &str) {
    let made = Command::new("ln")
        .arg("-s")
        .arg(target)
        .arg(name)
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(made.success());
}

/// Review of C2.10, F1 (high; reproduced on the base and on round 1's build: an outside FIFO's
/// bytes in the answer): an untracked symbolic link whose absolute name is 4,096 bytes or more,
/// while Git's relative name is shorter, to a FIFO outside the roots. Round 1's `lstat` of the
/// absolute name failed (ENAMETOOLONG), the entry passed to `git diff --no-index`, which read the
/// FIFO through the link. Now an `lstat` or a link's `stat` that fails otherwise than by finding
/// nothing there refuses the read as not looked at (`UntrackedUnlooked`; the command line names
/// the entry): the FIFO has no writer, and a read that opened it would wait for the 5 s limit
/// given here. Without untracked files the read is answered. On macOS the link's name is past
/// that system's bound of 1,024 bytes instead ([`at_bound`], lane MAC2).
#[test]
fn an_untracked_entry_whose_type_cannot_be_read_is_refused_not_given_to_git() {
    let scratch = Scratch::new("c210-r2-f1");
    let top = std::fs::canonicalize(scratch.path()).unwrap();
    let r = c210_repo(&top, &["d/f"]);
    let d = long_dir(&r, at_bound(4090), 'd');
    std::fs::write(r.join(&d).join("f"), "f\n").unwrap();
    git_out(&r, &["add", "-A"]);
    git_out(&r, &["commit", "-qm", "long"]);
    fifo(&top.join("outside/fifo"));
    link_in(&r.join(&d), &top.join("outside/fifo"), "LLLLLLLLLL");
    assert!(
        r.join(&d).join("LLLLLLLLLL").as_os_str().len() >= PATH_BOUND,
        "(control) the link's absolute name is not past the bound"
    );
    let quick = |untracked: bool| GitAcquireOptions {
        time_limit: std::time::Duration::from_secs(5),
        ..options(untracked)
    };
    let mut m = Mismatches::default();
    let (answer, took) = within_untracked(&r, &top.join("root"), &quick(true));
    m.check(
        "within",
        matches!(answer, Ok(Err(Indirection::UntrackedUnlooked))),
        "UntrackedUnlooked",
        || format!("{:?}", answer.map(|a| a.map(|a| a.diff().changes().len()))),
    );
    m.check(
        "within, time",
        took < std::time::Duration::from_secs(4),
        "under 4 s",
        || format!("{took:?}"),
    );
    let words = acquire_git(&r, &GitSelection::WorkingTree, &quick(true));
    let shown = match &words {
        Err(GitAcquireError::FileRefused { side, detail }) => Some((*side, detail.as_str())),
        _ => None,
    };
    m.check(
        "words",
        shown.is_some_and(|(side, detail)| {
            side == "untracked"
                && detail.starts_with('"')
                && detail.contains("or its target could not be inspected")
        }),
        "the untracked entry's refusal",
        || format!("{:?}", words.map(|a| a.diff().changes().len())),
    );
    let dirs = repository_dirs(&r, &quick(false)).unwrap();
    let root = top.join("root");
    let within = |dir: &Path| dir.starts_with(&root);
    let without = acquire_within(&dirs, &GitSelection::WorkingTree, &quick(false), &within);
    m.check(
        "without untracked files",
        matches!(without, Ok(Ok(_))),
        "answered",
        || format!("{without:?}"),
    );
    // a link's `stat` that fails otherwise than by finding nothing there (its target under a
    // directory this process cannot search: EACCES) refuses the same way (ruling row 1)
    let top = top.join("stat");
    let r = c210_repo(&top, &["d/f"]);
    let private = top.join("outside/private");
    std::fs::create_dir_all(&private).unwrap();
    fifo(&private.join("fifo"));
    std::os::unix::fs::symlink(private.join("fifo"), r.join("q")).unwrap();
    chmod(&private, 0o000);
    let (answer, took) = within_untracked(&r, &top.join("root"), &quick(true));
    chmod(&private, 0o755);
    m.check(
        "stat",
        matches!(answer, Ok(Err(Indirection::UntrackedUnlooked))),
        "UntrackedUnlooked",
        || format!("{:?}", answer.map(|a| a.map(|a| a.diff().changes().len()))),
    );
    m.check(
        "stat, time",
        took < std::time::Duration::from_secs(4),
        "under 4 s",
        || format!("{took:?}"),
    );
    m.finish("an_untracked_entry_whose_type_cannot_be_read_is_refused_not_given_to_git");
}

/// Review of C2.10, F2 (medium; reproduced on the base and on round 1's build, red first by the
/// lane's probe): with untracked files, a tracked directory whose absolute name is past the
/// system's bound (Git opens it by its shorter relative name) holding an untracked directory whose
/// `.git` names a repository outside the roots, its `HEAD` a FIFO with no writer. Round 1's walk
/// could not open the tracked directory, passed it, and Git's listing probed the nested `.git`
/// and opened the FIFO. Now a `read_dir` error other than `NotFound` and `PermissionDenied` refuses
/// as not looked at (`NestedUnlooked`; a name too long for this system: `NameTooLong`, since lane
/// C2.10b, KI-328). The `PermissionDenied` pass: the same layout under a tracked
/// directory of mode 000, which Git, as the same user, cannot open either: answered, the outside
/// FIFO not opened (a read that opened it would wait for the 5 s limit).
#[test]
fn a_directory_the_walk_cannot_open_is_refused_unless_git_cannot_open_it_either() {
    let scratch = Scratch::new("c210-r2-f2");
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    let quick = GitAcquireOptions {
        time_limit: std::time::Duration::from_secs(5),
        ..options(true)
    };
    // the long tracked directory
    let top = base.join("long");
    let r = c210_repo(&top, &["d/f"]);
    let t = long_dir(&r, at_bound(4100), 't');
    let made = Command::new("sh")
        .args(["-c", "printf 'f\\n' > \"$1/f\"", "sh", &t])
        .current_dir(&r)
        .status()
        .unwrap();
    assert!(made.success());
    git_out(&r, &["add", "-A"]);
    git_out(&r, &["commit", "-qm", "long"]);
    let outside = outside_repository(&top, true);
    let made = Command::new("sh")
        .args([
            "-c",
            "mkdir \"$1/u\" && printf 'gitdir: %s\\n' \"$2\" > \"$1/u/.git\"",
            "sh",
            &t,
        ])
        .arg(&outside)
        .current_dir(&r)
        .status()
        .unwrap();
    assert!(made.success());
    let mut m = Mismatches::default();
    let (answer, took) = within_untracked(&r, &top.join("root"), &quick);
    m.check(
        "long",
        matches!(answer, Ok(Err(Indirection::NameTooLong))),
        "NameTooLong",
        || {
            format!(
                "{:?}",
                answer.map(|a| a.map(|a| a.omitted_untracked().to_vec()))
            )
        },
    );
    m.check(
        "long, time",
        took < std::time::Duration::from_secs(4),
        "under 4 s",
        || format!("{took:?}"),
    );
    // the PermissionDenied pass
    let top = base.join("denied");
    let r = c210_repo(&top, &["t/f"]);
    let outside = outside_repository(&top, true);
    std::fs::create_dir_all(r.join("t/u")).unwrap();
    std::fs::write(
        r.join("t/u/.git"),
        format!("gitdir: {}\n", outside.display()),
    )
    .unwrap();
    chmod(&r.join("t"), 0o000);
    let (answer, took) = within_untracked(&r, &top.join("root"), &quick);
    chmod(&r.join("t"), 0o755);
    m.check("denied", matches!(answer, Ok(Ok(_))), "answered", || {
        format!(
            "{:?}",
            answer.map(|a| a.map(|a| a.omitted_untracked().to_vec()))
        )
    });
    m.check(
        "denied, time",
        took < std::time::Duration::from_secs(4),
        "under 4 s",
        || format!("{took:?}"),
    );
    m.finish("a_directory_the_walk_cannot_open_is_refused_unless_git_cannot_open_it_either");
}

/// Review of C2.10, F3 (medium; reproduced on the base and on round 1's build, red first by the
/// lane's probe): round 1 took `\v` and `\f` as white space after `ref:` in a nested `HEAD`,
/// judged the directory a repository that Git enters, and missed a `.git` below it leading
/// outside. Each form of a nested `HEAD` that Git's `validate_headref` reads one way or the other
/// is a member, and the verdict is Git's own, asked of Git: `git ls-files --others` either lists
/// `D/` (Git took `D` for a repository and did not enter it: the read must be answered, `D/`
/// omitted) or does not (Git entered `D`, probing `D/E/.git`, which names a directory outside: the
/// read must be refused). Forms: `ref:\v`, `ref:\f`, `ref: ` (control), `ref:` with no white space,
/// a run of tab, LF and space, 40 hex digits in lower and in upper case, 39, 40 followed by other
/// bytes, a NUL after `ref:`, a 300-byte `ref:` line, and `HEAD` as a link into `refs/` and as a
/// link elsewhere.
#[test]
fn a_nested_head_is_read_as_git_reads_it_and_a_doubt_enters_the_directory() {
    let scratch = Scratch::new("c210-r2-f3");
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    let hex = "0123456789abcdef0123456789abcdef01234567";
    let forms: Vec<(&str, Vec<u8>)> = vec![
        ("ref:\\v", b"ref:\x0brefs/heads/main\n".to_vec()),
        ("ref:\\f", b"ref:\x0crefs/heads/main\n".to_vec()),
        ("ref: (control)", b"ref: refs/heads/main\n".to_vec()),
        (
            "ref: with no white space",
            b"ref:refs/heads/main\n".to_vec(),
        ),
        (
            "ref: tab, LF, space",
            b"ref:\t\n refs/heads/main\n".to_vec(),
        ),
        ("40 hex", format!("{hex}\n").into_bytes()),
        ("40 HEX", format!("{}\n", hex.to_uppercase()).into_bytes()),
        ("39 hex", format!("{}\n", &hex[..39]).into_bytes()),
        ("40 hex and more", format!("{hex}garbage").into_bytes()),
        ("ref: NUL", b"ref:\0refs/heads/main\n".to_vec()),
        (
            "a 300-byte ref line",
            format!("ref: refs/heads/{}\n", "x".repeat(284)).into_bytes(),
        ),
        ("a link into refs/", Vec::new()),
        ("a link elsewhere", Vec::new()),
        // (review of C2.10, ruling row 4: each pass of the look on an error, held)
        ("no HEAD", Vec::new()),
        ("HEAD unreadable", b"ref: refs/heads/main\n".to_vec()),
        ("no objects", b"ref: refs/heads/main\n".to_vec()),
        ("objects not searchable", b"ref: refs/heads/main\n".to_vec()),
        ("a .git file naming a regular file", Vec::new()),
    ];
    for (n, (form, head)) in forms.into_iter().enumerate() {
        let top = base.join(format!("m{n}"));
        let r = c210_repo(&top, &["f"]);
        let outside = top.join("outside/plain");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("HEAD"), "garbage\n").unwrap();
        let d = r.join("D");
        std::fs::create_dir_all(d.join(".git/objects")).unwrap();
        std::fs::create_dir_all(d.join(".git/refs")).unwrap();
        match form {
            "a link into refs/" => {
                std::os::unix::fs::symlink("refs/heads/main", d.join(".git/HEAD")).unwrap();
            }
            "a link elsewhere" => {
                std::os::unix::fs::symlink("elsewhere", d.join(".git/HEAD")).unwrap();
            }
            "no HEAD" => {}
            "a .git file naming a regular file" => {
                std::fs::remove_dir_all(d.join(".git")).unwrap();
                std::fs::write(d.join("plain"), "x\n").unwrap();
                std::fs::write(
                    d.join(".git"),
                    format!("gitdir: {}\n", d.join("plain").display()),
                )
                .unwrap();
            }
            _ => std::fs::write(d.join(".git/HEAD"), &head).unwrap(),
        }
        match form {
            "HEAD unreadable" => chmod(&d.join(".git/HEAD"), 0o000),
            "no objects" => std::fs::remove_dir(d.join(".git/objects")).unwrap(),
            "objects not searchable" => chmod(&d.join(".git/objects"), 0o644),
            _ => {}
        }
        std::fs::create_dir_all(d.join("E")).unwrap();
        std::fs::write(d.join("E/.git"), format!("gitdir: {}\n", outside.display())).unwrap();
        // Git's own verdict
        let listed = git_out(&r, &["ls-files", "--others", "--exclude-standard", "-z"]);
        let git_took_a_repository = listed.split(|&b| b == 0).any(|entry| entry == b"D/");
        let opts = GitAcquireOptions {
            time_limit: std::time::Duration::from_secs(5),
            ..options(true)
        };
        let (answer, _) = within_untracked(&r, &top.join("root"), &opts);
        match form {
            "HEAD unreadable" => chmod(&d.join(".git/HEAD"), 0o644),
            "objects not searchable" => chmod(&d.join(".git/objects"), 0o755),
            _ => {}
        }
        if git_took_a_repository {
            let acq = answer
                .unwrap_or_else(|e| panic!("{form}: {e}"))
                .unwrap_or_else(|why| {
                    panic!("{form}: refused {why:?} where Git took D for a repository")
                });
            assert_eq!(
                acq.omitted_untracked(),
                [GitPath::from_bytes(b"D/".to_vec())],
                "{form}"
            );
        } else {
            assert!(
                matches!(answer, Ok(Err(Indirection::Nested))),
                "{form}: Git entered D and probed D/E/.git, the read was not refused: {:?}",
                answer.map(|a| a.map(|a| a.omitted_untracked().to_vec()))
            );
        }
    }
}

/// Review of C2.10, ruling row 4: every look of this lane gets a member whose names are past the
/// system's bound by their absolute path while Git's relative names are not (each look joins the
/// name to the top; Git names it from the top), and that error refuses (since lane C2.10b,
/// KI-328, with `NameTooLong` where the error is `ENAMETOOLONG`, the cause named; the same reads
/// refused as before):
/// - the look on the way (`OnTheWay`): a tracked file under a directory of 4,100 bytes by its
///   absolute name, changed, staged and committed: `NameTooLong` in every selection;
/// - the look at an untracked entry (`capture_untracked`): F1's member,
///   `an_untracked_entry_whose_type_cannot_be_read_is_refused_not_given_to_git`;
/// - the walk's `read_dir`: F2's member,
///   `a_directory_the_walk_cannot_open_is_refused_unless_git_cannot_open_it_either`;
/// - the walk's look at a `.git` (`nested_git_dir`): an untracked directory of 4,092 bytes whose
///   `.git` (4,097) its `lstat` cannot reach: `NameTooLong`.
///
/// The lengths are Linux's; on macOS, whose bound is 1,024 bytes, each is 3,072 bytes less
/// ([`at_bound`]), so every member, F1's and F2's too, runs there at that bound (lane MAC2).
#[test]
fn a_name_past_the_bound_by_its_absolute_path_is_not_looked_at_and_refuses() {
    let scratch = Scratch::new("c210-r2-toolong");
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    let quick = |untracked: bool| GitAcquireOptions {
        time_limit: std::time::Duration::from_secs(5),
        ..options(untracked)
    };
    let in_r = |r: &Path, script: &str, rel: &str| {
        let made = Command::new("sh")
            .args(["-c", script, "sh", rel])
            .current_dir(r)
            .status()
            .unwrap();
        assert!(made.success(), "{script}");
    };
    // the look on the way
    let top = base.join("way");
    let r = c210_repo(&top, &["f"]);
    let w = long_dir(&r, at_bound(4100), 'w');
    in_r(&r, "printf 'one\\n' > \"$1/x\"", &w);
    git_out(&r, &["add", "-A"]);
    git_out(&r, &["commit", "-qm", "x"]);
    in_r(&r, "printf 'two\\n' > \"$1/x\"", &w);
    git_out(&r, &["add", "-A"]);
    git_out(&r, &["commit", "-qm", "x2"]);
    in_r(&r, "printf 'three\\n' > \"$1/x\"", &w);
    git_out(&r, &["add", "-A"]);
    in_r(&r, "printf 'four\\n' > \"$1/x\"", &w);
    let mut m = Mismatches::default();
    for (read, selection, untracked) in c210_reads() {
        let answer = read_within(&r, &top.join("root"), &selection, untracked);
        m.check(
            &format!("way, {read}"),
            matches!(answer, Ok(Err(Indirection::NameTooLong))),
            "NameTooLong",
            || format!("{:?}", answer.map(|a| a.map(|a| a.diff().changes().len()))),
        );
    }
    // the look at a nested `.git`
    let top = base.join("nested");
    let r = c210_repo(&top, &["f"]);
    let n = long_dir(&r, at_bound(4092), 'n');
    in_r(
        &r,
        "printf 'gitdir: /nonexistent-c210\\n' > \"$1/.git\"",
        &n,
    );
    let (answer, took) = within_untracked(&r, &top.join("root"), &quick(true));
    m.check(
        "nested",
        matches!(answer, Ok(Err(Indirection::NameTooLong))),
        "NameTooLong",
        || {
            format!(
                "{:?}",
                answer.map(|a| a.map(|a| a.omitted_untracked().to_vec()))
            )
        },
    );
    m.check(
        "nested, time",
        took < std::time::Duration::from_secs(4),
        "under 4 s",
        || format!("{took:?}"),
    );
    // an unexpected error of the look inside a nested Git directory: its `HEAD` cannot be looked
    // at (the Git directory readable, not searchable); Git's `access` of `objects` fails too and
    // it enters the directory, so this is one of the over-refusals the round states ("an unignored
    // untracked directory whose metadata cannot be inspected can refuse the whole read")
    let top = base.join("unsearchable");
    let r = c210_repo(&top, &["f"]);
    std::fs::create_dir_all(r.join("D/.git/objects")).unwrap();
    std::fs::create_dir_all(r.join("D/.git/refs")).unwrap();
    std::fs::write(r.join("D/.git/HEAD"), "ref: refs/heads/main\n").unwrap();
    chmod(&r.join("D/.git"), 0o644);
    let (answer, _) = within_untracked(&r, &top.join("root"), &quick(true));
    chmod(&r.join("D/.git"), 0o755);
    m.check(
        "unsearchable",
        matches!(answer, Ok(Err(Indirection::NestedUnlooked))),
        "NestedUnlooked",
        || {
            format!(
                "{:?}",
                answer.map(|a| a.map(|a| a.omitted_untracked().to_vec()))
            )
        },
    );
    m.finish("a_name_past_the_bound_by_its_absolute_path_is_not_looked_at_and_refuses");
}

/// Review of C2.10, ruling rows 5 and 7, what the round states rather than changes:
/// - a FIFO already present in the working tree is not listed by Git (`git ls-files --others`
///   lists no FIFO): the read with untracked files is answered without it, nothing opened (no
///   writer: a read that opened it would wait for the 5 s limit), and it is not among the omitted
///   entries either: it is absent from the answer without a word (Vesper L1; a register row);
/// - an untracked directory this process may not search (mode 000) was refused by 0.11.2
///   (`NestedUnlooked`, Astra M2; register KI-327); since lane C2.10b it is answered as 0.11.1
///   answered it, Git cannot search it either (`an_untracked_directory_git_cannot_search_is_answered_and_nothing_outside_is_read`);
///   ignoring it, reviewing without untracked files and restoring its search permission answer too.
#[test]
fn a_fifo_already_present_is_absent_and_an_unsearchable_untracked_directory_is_answered() {
    let scratch = Scratch::new("c210-r2-stated");
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    let quick = |untracked: bool| GitAcquireOptions {
        time_limit: std::time::Duration::from_secs(5),
        ..options(untracked)
    };
    let top = base.join("fifo");
    let r = c210_repo(&top, &["d/f"]);
    fifo(&r.join("pipe"));
    let (answer, took) = within_untracked(&r, &top.join("root"), &quick(true));
    let acq = answer
        .unwrap_or_else(|e| panic!("fifo: {e}"))
        .unwrap_or_else(|why| panic!("fifo: refused {why:?}"));
    assert!(took < std::time::Duration::from_secs(4), "fifo: {took:?}");
    assert!(acq.omitted_untracked().is_empty(), "fifo");
    assert!(
        acq.diff()
            .changes()
            .iter()
            .all(|c| c.review_path().map(GitPath::as_bytes) != Some(b"pipe".as_slice())),
        "fifo: the FIFO is in the answer"
    );
    let top = base.join("private");
    let r = c210_repo(&top, &["d/f"]);
    std::fs::create_dir_all(r.join("private")).unwrap();
    std::fs::write(r.join("private/f"), "p\n").unwrap();
    chmod(&r.join("private"), 0o000);
    let (passed, _) = within_untracked(&r, &top.join("root"), &quick(true));
    let without = read_within(&r, &top.join("root"), &GitSelection::WorkingTree, false);
    std::fs::write(r.join(".gitignore"), "private/\n").unwrap();
    let (ignored, _) = within_untracked(&r, &top.join("root"), &quick(true));
    std::fs::remove_file(r.join(".gitignore")).unwrap();
    chmod(&r.join("private"), 0o755);
    let (restored, _) = within_untracked(&r, &top.join("root"), &quick(true));
    for (remedy, answer) in [
        ("as it is", passed),
        ("without untracked files", without),
        ("ignored", ignored),
        ("restored", restored),
    ] {
        assert!(matches!(answer, Ok(Ok(_))), "private, {remedy}: {answer:?}");
    }
}

/// A FIFO at `path` with a writer that writes `marker` to every reader that opens it and records
/// that one did (lane MAC2). Bounded: dropping it stops the writer, opening the FIFO itself (read
/// and write) to release a writer that waits for a reader.
struct Feeder {
    path: PathBuf,
    opened: std::sync::Arc<std::sync::atomic::AtomicBool>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Feeder {
    fn start(path: &Path, marker: &str) -> Self {
        fifo(path);
        let opened = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (at, seen, end, said) = (
            path.to_path_buf(),
            opened.clone(),
            stop.clone(),
            format!("{marker}\n"),
        );
        let thread = std::thread::spawn(move || {
            use std::io::Write as _;
            while !end.load(std::sync::atomic::Ordering::SeqCst) {
                if let Ok(mut fifo) = std::fs::OpenOptions::new().write(true).open(&at) {
                    if end.load(std::sync::atomic::Ordering::SeqCst) {
                        break;
                    }
                    seen.store(true, std::sync::atomic::Ordering::SeqCst);
                    let _ = fifo.write_all(said.as_bytes());
                }
            }
        });
        Self {
            path: path.to_path_buf(),
            opened,
            stop,
            thread: Some(thread),
        }
    }

    /// Stop the writer; whether a reader opened the FIFO.
    fn finish(mut self) -> bool {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let release = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.path);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        drop(release);
        self.opened.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Lane MAC2 of 0.11.2 (KI-343, HIGH on macOS, found by reading before any release): with
/// untracked files, an untracked directory `D` whose `.git` is a link `f/..` (`f` a regular file
/// in `D`) beside `D/HEAD` naming a ref and `D/objects`, `D/refs` directories, and below it
/// `D/E/.git` naming a repository outside the roots whose `HEAD` is a FIFO with a writer. macOS's
/// `realpath(3)` took `f/..` by its text and named `D`, which the walk took for a repository Git
/// reads and did not enter; Git, whose `stat` of `D/.git` through the kernel fails (ENOTDIR),
/// entered `D` and read the outside `HEAD` below it. Now the look takes a `.git` only where the
/// system's reading and its own walk agree, so the read is refused (`Nested`) on every system (on
/// Linux it was already, by ENOTDIR), and the outside FIFO is not opened. The sibling: `D/.git ->
/// f/../gitfile`, the file naming a Git directory inside the roots.
#[test]
fn a_nested_git_link_through_a_file_and_dotdot_is_refused_and_nothing_outside_is_opened() {
    let scratch = Scratch::new("mac2-ki343");
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    let quick = GitAcquireOptions {
        time_limit: std::time::Duration::from_secs(5),
        ..options(true)
    };
    let mut m = Mismatches::default();
    for (n, link) in ["f/..", "f/../gitfile"].into_iter().enumerate() {
        let top = base.join(format!("m{n}"));
        let r = c210_repo(&top, &["t"]);
        let outside = outside_repository(&top, false);
        std::fs::remove_file(outside.join("HEAD")).unwrap();
        let feeder = Feeder::start(&outside.join("HEAD"), "MAC2_KI343_OUTSIDE_HEAD");
        let d = r.join("D");
        for git in [d.clone(), d.join("G")] {
            std::fs::create_dir_all(git.join("objects")).unwrap();
            std::fs::create_dir_all(git.join("refs")).unwrap();
            std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        }
        std::fs::write(d.join("f"), "x\n").unwrap();
        std::fs::write(d.join("gitfile"), "gitdir: G\n").unwrap();
        std::os::unix::fs::symlink(link, d.join(".git")).unwrap();
        std::fs::create_dir_all(d.join("E")).unwrap();
        std::fs::write(d.join("E/.git"), format!("gitdir: {}\n", outside.display())).unwrap();
        let (answer, took) = within_untracked(&r, &top.join("root"), &quick);
        let opened = feeder.finish();
        m.check(
            link,
            matches!(answer, Ok(Err(Indirection::Nested))),
            "Nested",
            || {
                format!(
                    "{:?}",
                    answer.map(|a| a.map(|a| a.omitted_untracked().to_vec()))
                )
            },
        );
        m.check(
            &format!("{link}, the outside FIFO"),
            !opened,
            "not opened",
            || "opened".to_owned(),
        );
        m.check(
            &format!("{link}, time"),
            took < std::time::Duration::from_secs(4),
            "under 4 s",
            || format!("{took:?}"),
        );
    }
    m.finish(
        "a_nested_git_link_through_a_file_and_dotdot_is_refused_and_nothing_outside_is_opened",
    );
}

/// Set the mode of the index entry `name` to `mode` in the version-2 index file `index`, and its
/// trailing checksum to zeros (which Git takes as "not written").
fn set_index_mode(index: &Path, name: &[u8], mode: u32) {
    let mut bytes = std::fs::read(index).unwrap();
    assert_eq!(&bytes[..8], b"DIRC\0\0\0\x02", "a version-2 index");
    let count = u32::from_be_bytes(bytes[8..12].try_into().unwrap());
    let mut at = 12;
    let mut hit = 0;
    for _ in 0..count {
        let flags = u16::from_be_bytes(bytes[at + 60..at + 62].try_into().unwrap());
        let len = usize::from(flags & 0xfff);
        if &bytes[at + 62..at + 62 + len] == name {
            bytes[at + 24..at + 28].copy_from_slice(&mode.to_be_bytes());
            hit += 1;
        }
        at += (62 + len + 8) / 8 * 8;
    }
    assert_eq!(hit, 1, "{name:?}");
    let end = bytes.len();
    bytes[end - 20..].fill(0);
    std::fs::write(index, bytes).unwrap();
}

/// Lane STREAM, KI-339, the third site: the walk of a read with untracked files does not enter a
/// gitlink of mode `160000` (Git's untracked listing does not descend into a gitlink), and does
/// enter one of another mode with a gitlink's type bits (Git does not descend into it either:
/// entering is the safe direction, a superset of what Git probes; nothing is skipped that was
/// looked at before). Measured on the library's read alone (the server's submodule look, which
/// refuses both, runs before it).
#[test]
fn the_untracked_walk_enters_a_gitlink_of_another_mode() {
    let scratch = Scratch::new("stream-f1-nested");
    let top = scratch.path().to_path_buf();
    let outside = outside_repository(&top, false);
    let root = top.join("root");
    let sup = root.join("sup");
    std::fs::create_dir_all(&sup).unwrap();
    git_out(&sup, &["init", "-q"]);
    std::fs::write(sup.join("a"), "a\n").unwrap();
    let m = sup.join("m");
    std::fs::create_dir(&m).unwrap();
    git_out(&m, &["init", "-q"]);
    std::fs::write(m.join("f"), "f\n").unwrap();
    git_out(&m, &["add", "f"]);
    git_out(&m, &["commit", "-q", "-m", "m"]);
    git_out(
        &sup,
        &["-c", "advice.addEmbeddedRepo=false", "add", "a", "m"],
    );
    git_out(&sup, &["commit", "-q", "-m", "one"]);
    std::fs::remove_dir_all(m.join(".git")).unwrap();
    std::fs::write(m.join(".git"), format!("gitdir: {}\n", outside.display())).unwrap();
    std::fs::write(sup.join("u.txt"), "u\n").unwrap();
    let canonical = std::fs::canonicalize(&root).unwrap();
    let skipped = read_within(&sup, &canonical, &GitSelection::WorkingTree, true);
    assert!(
        !matches!(skipped, Ok(Err(Indirection::Nested))),
        "(control) a gitlink of mode 160000 was entered: {skipped:?}"
    );
    set_index_mode(&sup.join(".git/index"), b"m", 0o160_755);
    let entered = read_within(&sup, &canonical, &GitSelection::WorkingTree, true);
    assert!(
        matches!(entered, Ok(Err(Indirection::Nested))),
        "a gitlink of mode 160755 was not entered: {entered:?}"
    );
}

/// Review of STREAM, round 2 row 3 (C-M2): the look before a working-tree read lists nothing
/// through a symbolic link. A tracked file `la/d` whose parent `la` has become a link to a
/// directory outside the roots: the round's first build listed that directory (its access time
/// moved, measured by the reviewer); now the outside directory's access time is unchanged by the
/// look. Control: a listing of the same directory by this test moves it (where the file system
/// records access times at all; where it does not, the control says so and nothing is concluded).
#[test]
fn the_submodule_look_lists_nothing_through_a_link() {
    use deep_diff_forge_patch::look_at_submodules;
    let scratch = Scratch::new("stream-la-atime");
    let top = scratch.path().to_path_buf();
    let far = top.join("far");
    std::fs::create_dir_all(far.join("t/d")).unwrap();
    let r = top.join("root/r");
    std::fs::create_dir_all(r.join("la")).unwrap();
    git_out(&r, &["init", "-q"]);
    std::fs::write(r.join("la/d"), "d\n").unwrap();
    git_out(&r, &["add", "la/d"]);
    git_out(&r, &["commit", "-q", "-m", "la"]);
    std::fs::remove_dir_all(r.join("la")).unwrap();
    std::os::unix::fs::symlink(far.join("t"), r.join("la")).unwrap();
    let watched = far.join("t");
    let back = std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 24 * 3600);
    let set_back = || {
        std::fs::File::open(&watched)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_accessed(back))
            .unwrap();
    };
    let accessed = || std::fs::metadata(&watched).unwrap().accessed().unwrap();
    set_back();
    let dirs = repository_dirs(&r, &options(false)).unwrap();
    let root = std::fs::canonicalize(top.join("root")).unwrap();
    let within = |dir: &Path| dir.starts_with(&root);
    let looked = look_at_submodules(&dirs, &options(false), &within);
    let after_look = accessed();
    // (control) a listing of the directory moves its access time
    set_back();
    assert_eq!(std::fs::read_dir(&watched).unwrap().count(), 1);
    let after_control = accessed();
    if after_control == back {
        eprintln!("the file system records no access time here: nothing concluded");
        return;
    }
    assert_eq!(
        after_look, back,
        "the look listed the directory through the link"
    );
    assert!(matches!(looked, Ok(Ok(()))), "{looked:?}");
}

/// Write `.git/index` of `r` by hand, version 2 with a zero checksum (Git takes it as not written),
/// one regular-file entry per name, each naming the object `id`: what a writer under the root can
/// do, and the only way to an index path Git's own `verify_path` refuses.
fn write_index_by_hand(r: &Path, names: &[&[u8]], id: &str) {
    let mut names: Vec<&[u8]> = names.to_vec();
    names.sort_unstable();
    let mut out = b"DIRC".to_vec();
    out.extend_from_slice(&2_u32.to_be_bytes());
    out.extend_from_slice(&u32::try_from(names.len()).unwrap().to_be_bytes());
    let oid: Vec<u8> = (0..20)
        .map(|at| u8::from_str_radix(&id[2 * at..2 * at + 2], 16).unwrap())
        .collect();
    for name in names {
        let mut entry = Vec::new();
        for field in [0_u32, 0, 0, 0, 0, 0, 0o100_644, 0, 0, 0] {
            entry.extend_from_slice(&field.to_be_bytes());
        }
        entry.extend_from_slice(&oid);
        entry.extend_from_slice(&u16::try_from(name.len().min(0xfff)).unwrap().to_be_bytes());
        entry.extend_from_slice(name);
        let padded = (62 + name.len() + 8) / 8 * 8;
        entry.resize(padded, 0);
        out.extend_from_slice(&entry);
    }
    out.extend_from_slice(&[0; 20]);
    std::fs::write(r.join(".git/index"), out).unwrap();
}

/// Review of STREAM round 2, R2-M1: an index written by hand with a regular-file entry whose path
/// leaves the work tree, `x/../../outside-dd/m` or an absolute path, the outside `m` a directory
/// whose `.git` names an outside repository. Git's `verify_path` writes no such path; the round-2
/// look joined it to the top and listed the outside directory (its access time moved). Now the
/// record is refused as not understood before any file-system call: the submodule look refuses
/// and the outside directory's access time does not move. Control: a listing of it by this test
/// moves it (where the file system records access times; where not, nothing is concluded).
#[test]
fn an_index_path_that_leaves_the_work_tree_is_refused_before_any_look() {
    use deep_diff_forge_patch::look_at_submodules;
    let scratch = Scratch::new("stream-dotdot");
    let top = std::fs::canonicalize(scratch.path()).unwrap();
    let watched = top.join("outside-dd");
    std::fs::create_dir_all(watched.join("m")).unwrap();
    std::fs::write(watched.join("m/.git"), "gitdir: /nonexistent/.git\n").unwrap();
    let back = std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 24 * 3600);
    let set_back = || {
        std::fs::File::open(&watched)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_accessed(back))
            .unwrap();
    };
    let accessed = || std::fs::metadata(&watched).unwrap().accessed().unwrap();
    let absolute = watched.join("m");
    for (form, leaving) in [
        ("dotdot", &b"x/../../../outside-dd/m"[..]),
        ("absolute", absolute.as_os_str().as_encoded_bytes()),
    ] {
        let r = top.join("root").join(form);
        std::fs::create_dir_all(r.join("x")).unwrap();
        git_out(&r, &["init", "-q"]);
        std::fs::write(r.join("a.txt"), "a\n").unwrap();
        std::fs::write(r.join("x/f"), "f\n").unwrap();
        git_out(&r, &["add", "-A"]);
        git_out(&r, &["commit", "-q", "-m", "one"]);
        let empty = git_text(&r, &["hash-object", "-w", "--stdin"]);
        write_index_by_hand(&r, &[b"a.txt", b"x/f", leaving], &empty);
        assert!(
            git_text(&r, &["ls-files"]).contains("outside-dd/m"),
            "{form}: (control) Git lists the entry"
        );
        set_back();
        let dirs = repository_dirs(&r, &options(false)).unwrap();
        let root = top.join("root");
        let within = |dir: &Path| dir.starts_with(&root);
        let looked = look_at_submodules(&dirs, &options(false), &within);
        let after_look = accessed();
        set_back();
        assert_eq!(std::fs::read_dir(&watched).unwrap().count(), 1);
        if accessed() == back {
            eprintln!("the file system records no access time here: nothing concluded");
            return;
        }
        assert_eq!(
            after_look, back,
            "{form}: the look listed the outside directory"
        );
        assert!(
            matches!(looked, Ok(Err(Indirection::Submodule))),
            "{form}: {looked:?}"
        );
    }
}

/// A repository `<top>/<name>` outside the roots with one commit; its Git directory and the commit
/// id (lane C2.10b).
fn outside_committed(top: &Path, name: &str) -> (PathBuf, String) {
    let o = top.join(name);
    std::fs::create_dir_all(&o).unwrap();
    git_out(&o, &["init", "-q"]);
    std::fs::write(o.join("o.txt"), "C210B_OUTSIDE\n").unwrap();
    git_out(&o, &["add", "-A"]);
    git_out(&o, &["commit", "-qm", "outside"]);
    let id = git_text(&o, &["rev-parse", "HEAD"]);
    (o.join(".git"), id)
}

/// Lane C2.10b of 0.11.3 (register KI-327; ruling 0 row 1 and its addendum, Vesper's conditions):
/// with untracked files, an untracked directory this process may not search was refused by 0.11.2
/// (`NestedUnlooked`) where 0.11.1 answered. Git, as the same user, cannot look at its `.git` or
/// open anything under it either (measured with Git 2.56.1 by the shim and the inotify watch of the
/// lane's plan), so it is answered again where all three of [`git_cannot_search`]'s conditions hold
/// (in the crate: `lstat` of the directory a directory; the kernel refuses a search of it; the
/// `.git` look fails with EACCES). Members (the lane's fixture numbers):
/// - answered: [00] mode 000 holding a file; [01] mode 000 holding a `.git` naming an outside
///   repository; [05] mode 0400 holding `sub/.git` naming one; [07] mode 000 under a tracked
///   directory; [11] mode 000 under an untracked directory. For [01] and [05] the answer holds
///   nothing of the outside repository: its commit id is in no byte of the answer, and with an
///   outside `HEAD` that is a FIFO with a writer the FIFO is not opened (the kernel's record of the
///   open; the control: Git's own `ls-files --others` opens it through a searchable twin);
/// - still refused: [02] mode 755, [03] mode 0100 (search only), [04] mode 0300 (write and
///   search), each holding a `.git` naming an outside repository, which Git reads (`Nested`);
///   [09] a mode-000 directory beside a 755 one that holds such a `.git` (`Nested`); [06] mode
///   0400 holding a file Git lists and cannot read (`UntrackedUnlooked`); a mode-0400 TRACKED
///   directory holding an untracked directory (its `lstat` fails: condition 1, `NestedUnlooked`,
///   as in 0.11.2); a directory whose `.git` is a regular file of mode 000 (`lstat` succeeds:
///   `Nested`, as in 0.11.2).
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table of members, each built, read and asserted in its row"
)]
fn an_untracked_directory_git_cannot_search_is_answered_and_nothing_outside_is_read() {
    let scratch = Scratch::new("c210b-row1");
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    let quick = GitAcquireOptions {
        time_limit: std::time::Duration::from_secs(5),
        ..options(true)
    };
    let (ogit, oid) = outside_committed(&base.join("outside"), "o");
    let gitfile = |at: &Path, to: &Path| {
        std::fs::create_dir_all(at).unwrap();
        std::fs::write(at.join(".git"), format!("gitdir: {}\n", to.display())).unwrap();
    };
    let mut m = Mismatches::default();
    // (each member: its name, the directory whose mode it sets, the mode, what is expected)
    let mut members: Vec<(&str, PathBuf, PathBuf, u32, Option<Indirection>)> = Vec::new();
    let mut member = |name: &'static str, shut: &str, mode: u32, want: Option<Indirection>| {
        let top = base.join(
            name.chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect::<String>(),
        );
        let r = c210_repo(&top, &["t/f"]);
        members.push((name, r.clone(), r.join(shut), mode, want));
        r
    };
    let r = member("[00] 000 holding a file", "private", 0o000, None);
    std::fs::create_dir_all(r.join("private")).unwrap();
    std::fs::write(r.join("private/x"), "x\n").unwrap();
    let r = member(
        "[01] 000 holding a .git naming outside",
        "private",
        0o000,
        None,
    );
    gitfile(&r.join("private"), &ogit);
    let r = member(
        "[05] 0400 holding sub/.git naming outside",
        "private",
        0o400,
        None,
    );
    gitfile(&r.join("private/sub"), &ogit);
    let r = member(
        "[07] 000 under a tracked directory",
        "t/private",
        0o000,
        None,
    );
    std::fs::create_dir_all(r.join("t/private")).unwrap();
    std::fs::write(r.join("t/private/x"), "x\n").unwrap();
    let r = member(
        "[11] 000 under an untracked directory",
        "a/private",
        0o000,
        None,
    );
    std::fs::create_dir_all(r.join("a/private")).unwrap();
    std::fs::write(r.join("a/private/x"), "x\n").unwrap();
    for (name, mode) in [
        ("[02] 755 holding a .git naming outside", 0o755),
        ("[03] 0100 holding a .git naming outside", 0o100),
        ("[04] 0300 holding a .git naming outside", 0o300),
    ] {
        let r = member(name, "private", mode, Some(Indirection::Nested));
        gitfile(&r.join("private"), &ogit);
    }
    let r = member(
        "[09] 000 beside a 755 directory holding a .git naming outside",
        "private",
        0o000,
        Some(Indirection::Nested),
    );
    std::fs::create_dir_all(r.join("private")).unwrap();
    gitfile(&r.join("open"), &ogit);
    let r = member(
        "[06] 0400 holding a file",
        "private",
        0o400,
        Some(Indirection::UntrackedUnlooked),
    );
    std::fs::create_dir_all(r.join("private")).unwrap();
    std::fs::write(r.join("private/x"), "x\n").unwrap();
    let r = member(
        "a tracked directory of mode 0400 holding an untracked directory",
        "t",
        0o400,
        Some(Indirection::NestedUnlooked),
    );
    std::fs::create_dir_all(r.join("t/u")).unwrap();
    std::fs::write(r.join("t/u/x"), "x\n").unwrap();
    let r = member(
        "a .git file of mode 000",
        "n/.git",
        0o000,
        Some(Indirection::Nested),
    );
    gitfile(&r.join("n"), &ogit);
    for (name, r, shut, mode, want) in &members {
        chmod(shut, *mode);
        let (answer, took) = within_untracked(r, r.parent().unwrap(), &quick);
        chmod(shut, 0o755);
        let got = match &answer {
            Ok(Ok(a)) => {
                let bytes = String::from_utf8_lossy(a.diff().patch_bytes()).into_owned();
                let omitted = format!("{:?}", a.omitted_untracked());
                if bytes.contains(&oid) || omitted.contains(&oid) {
                    "answered WITH THE OUTSIDE COMMIT ID".to_owned()
                } else {
                    "answered".to_owned()
                }
            }
            Ok(Err(why)) => format!("{why:?}"),
            Err(e) => format!("error {e}"),
        };
        let expected = (*want).map_or_else(|| "answered".to_owned(), |why| format!("{why:?}"));
        m.check(name, got == expected, &expected, || got.clone());
        m.check(
            &format!("{name}, time"),
            took < std::time::Duration::from_secs(4),
            "under 4 s",
            || format!("{took:?}"),
        );
    }
    // the outside HEAD a FIFO with a writer: not opened through a directory Git cannot search;
    // the control: Git's own listing opens it through a searchable twin
    for (name, shut_at, mode) in [
        ("[01] 000, outside HEAD a fed FIFO", "private", 0o000),
        ("[05] 0400, outside HEAD a fed FIFO", "private/sub", 0o400),
    ] {
        let top = base.join(format!("fed{mode:o}"));
        let o = top.join("outside/fed");
        std::fs::create_dir_all(&o).unwrap();
        git_out(&o, &["init", "-q"]);
        std::fs::remove_file(o.join(".git/HEAD")).unwrap();
        let r = c210_repo(&top, &["t/f"]);
        gitfile(&r.join(shut_at), &o.join(".git"));
        let feeder = Feeder::start(&o.join(".git/HEAD"), "C210B_FED_HEAD");
        chmod(&r.join("private"), mode);
        let (answer, took) = within_untracked(&r, &top.join("root"), &quick);
        chmod(&r.join("private"), 0o755);
        let opened = feeder.finish();
        m.check(
            name,
            matches!(answer, Ok(Ok(_))) && !opened,
            "answered, the FIFO not opened",
            || {
                format!(
                    "{:?}, opened {opened}",
                    answer.map(|a| a.map(|a| a.omitted_untracked().to_vec()))
                )
            },
        );
        m.check(
            &format!("{name}, time"),
            took < std::time::Duration::from_secs(4),
            "under 4 s",
            || format!("{took:?}"),
        );
        // the control, a searchable twin: Git's own listing opens the outside HEAD (a FIFO with a
        // writer) through it, which the feeder records (the member's directory removed first: its
        // outside HEAD has no writer now)
        std::fs::remove_dir_all(r.join("private")).unwrap();
        let cg = top.join("outside/control");
        std::fs::create_dir_all(cg.join("objects")).unwrap();
        std::fs::create_dir_all(cg.join("refs")).unwrap();
        let control = Feeder::start(&cg.join("HEAD"), "C210B_FED_HEAD");
        let twin = r.join("twin");
        gitfile(&twin, &cg);
        let listed = Command::new("git")
            .current_dir(&r)
            .envs(ISOLATE)
            .args(["ls-files", "--others", "--exclude-standard", "-z"])
            .output()
            .unwrap();
        let control_opened = control.finish();
        m.check(
            &format!("{name}, control"),
            listed.status.success() && control_opened,
            "Git's own listing opens the outside HEAD of a searchable twin",
            || format!("status {:?}, opened {control_opened}", listed.status),
        );
        std::fs::remove_dir_all(&twin).unwrap();
    }
    m.finish("an_untracked_directory_git_cannot_search_is_answered_and_nothing_outside_is_read");
}

/// Lane C2.10b (KI-327), Vesper's negative member, macOS only (it runs on CI's macOS job), as
/// ruling 1 extends it: `D` searchable, `D/.git` naming an outside repository (a symbolic link to
/// its Git directory, and a `.git` file naming it), an entry `D/.ddf-search-probe` (the name round
/// 1's search check looked up), and an ACL on both entries that denies reading their attributes
/// (`chmod -h +a "user:<me> deny readattr"`) while the search of `D` and the read of the outside
/// `HEAD` stay allowed. Where `lstat(D/.git)` then fails with EACCES, the read with untracked files
/// stays refused (`NestedUnlooked`: the kernel lets this process search `D`, so condition 2 of
/// `git_cannot_search` does not hold), the outside commit id is in no byte of an answer, and an
/// outside `HEAD` that is a FIFO with a writer is not opened. The positive control (the Claude
/// reviewer, ruled in): Git's own `git ls-files --others` under the same ACL opens that outside
/// `HEAD` for at least one form, so a green member shows the input is one Git reads through. The
/// member never passes without having run: an ACL that cannot be set, an `lstat` of `D/.git` or of
/// the probe entry that does not fail with EACCES, or a control Git's listing does not meet fails it with "NOT RUN" or
/// "CONTROL NOT MET" and what each call returned (the ACL's status, `lstat` of `.git` and of the
/// probe entry, the search check's answer, whether the product's read and Git's listing opened the
/// outside `HEAD`), so that its result on CI says which input the system gave. The plant that
/// puts round 1's named `lstat` back in place of the search check turns it red (a CI-only run).
#[cfg(target_os = "macos")]
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table of forms, each built, read, controlled and asserted in its row"
)]
fn an_acl_that_denies_reading_git_attributes_keeps_the_refusal_on_macos() {
    let scratch = Scratch::new("c210b-macos-acl");
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    let quick = GitAcquireOptions {
        time_limit: std::time::Duration::from_secs(5),
        ..options(true)
    };
    let user = String::from_utf8(Command::new("id").arg("-un").output().unwrap().stdout)
        .unwrap()
        .trim()
        .to_owned();
    let acl = |op: &str, what: String, at: &Path| {
        Command::new("chmod")
            .arg("-h")
            .arg(op)
            .args((!what.is_empty()).then_some(what))
            .arg(at)
            .output()
            .unwrap()
    };
    let mut m = Mismatches::default();
    let mut controls = Vec::new();
    for (form, fed) in [
        ("link", false),
        ("link", true),
        ("gitfile", false),
        ("gitfile", true),
    ] {
        let name = format!(
            "{form}{}",
            if fed { ", outside HEAD a fed FIFO" } else { "" }
        );
        let top = base.join(format!("{form}-{fed}"));
        let (ogit, oid) = outside_committed(&top.join("outside"), "o");
        let r = c210_repo(&top, &["t/f"]);
        let d = r.join("D");
        std::fs::create_dir_all(&d).unwrap();
        if form == "link" {
            std::os::unix::fs::symlink(&ogit, d.join(".git")).unwrap();
        } else {
            std::fs::write(d.join(".git"), format!("gitdir: {}\n", ogit.display())).unwrap();
        }
        std::fs::write(d.join(".ddf-search-probe"), "p\n").unwrap();
        if fed {
            std::fs::remove_file(ogit.join("HEAD")).unwrap();
        }
        let feeder = fed.then(|| Feeder::start(&ogit.join("HEAD"), "C210B_ACL_FED"));
        let deny = format!("user:{user} deny readattr");
        let set_git = acl("+a", deny.clone(), &d.join(".git"));
        let set_probe = acl("+a", deny, &d.join(".ddf-search-probe"));
        let looked = std::fs::symlink_metadata(d.join(".git"));
        let probed = std::fs::symlink_metadata(d.join(".ddf-search-probe"));
        let search = rustix::fs::accessat(
            rustix::fs::CWD,
            d.as_path(),
            rustix::fs::Access::EXEC_OK,
            rustix::fs::AtFlags::EACCESS,
        );
        let (answer, _) = within_untracked(&r, &top.join("root"), &quick);
        let opened = feeder.is_some_and(Feeder::finish);
        // the control: Git's own listing under the same ACL
        let control = fed.then(|| {
            std::fs::remove_file(ogit.join("HEAD")).unwrap();
            let feeder = Feeder::start(&ogit.join("HEAD"), "C210B_ACL_FED");
            let listed = Command::new("git")
                .current_dir(&r)
                .envs(ISOLATE)
                .args(["ls-files", "--others", "--exclude-standard", "-z"])
                .output()
                .unwrap();
            (listed.status, feeder.finish())
        });
        let _ = acl("-N", String::new(), &d.join(".git"));
        let _ = acl("-N", String::new(), &d.join(".ddf-search-probe"));
        let seen = format!(
            "ACL on .git {:?}, on the probe {:?}; lstat(D/.git) {looked:?}; lstat(D/.ddf-search-probe) {probed:?}; the search check {search:?}; the product's read {:?} opened the outside HEAD: {opened}; Git's own listing (status, opened): {control:?}",
            set_git.status,
            set_probe.status,
            answer.as_ref().map(|a| a.as_ref().map(|_| ()))
        );
        eprintln!("{name}: {seen}");
        if let Some((_, true)) = control {
            controls.push(name.clone());
        }
        if !set_git.status.success() || !set_probe.status.success() {
            m.check(&name, false, "the ACL set", || {
                format!(
                    "NOT RUN: the ACL could not be set: {}{}; {seen}",
                    String::from_utf8_lossy(&set_git.stderr),
                    String::from_utf8_lossy(&set_probe.stderr)
                )
            });
            continue;
        }
        let eacces = |found: &std::io::Result<std::fs::Metadata>| {
            found.as_ref().err().and_then(std::io::Error::raw_os_error) == Some(13)
        };
        // (both are the input: a pass shows the system gave EACCES for both entries in a directory
        // that may be searched, which a passing run prints nothing of; ruling 1, the CI note)
        if !eacces(&looked) || !eacces(&probed) {
            m.check(
                &name,
                false,
                "lstat of D/.git and of the probe entry failing with EACCES",
                || format!("NOT RUN: the ACL was set; {seen}"),
            );
            continue;
        }
        let leaked = match &answer {
            Ok(Ok(a)) => String::from_utf8_lossy(a.diff().patch_bytes()).contains(&oid),
            _ => false,
        };
        m.check(
            &name,
            matches!(answer, Ok(Err(Indirection::NestedUnlooked))) && !leaked && !opened,
            "NestedUnlooked, no outside commit id, the FIFO not opened",
            || format!("leaked {leaked}; {seen}"),
        );
    }
    m.check(
        "the positive control",
        !controls.is_empty(),
        "Git's own listing opening the outside HEAD under the ACL for at least one form",
        || "CONTROL NOT MET: no form's listing opened it (each form's line above)".to_owned(),
    );
    m.finish("an_acl_that_denies_reading_git_attributes_keeps_the_refusal_on_macos");
}
