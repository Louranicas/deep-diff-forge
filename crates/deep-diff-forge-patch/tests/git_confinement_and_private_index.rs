// DDF security hardening: M-04 (private ephemeral index copy across all index layouts) and H-04
// (Linux bubblewrap kernel confinement + immutable configuration snapshots).
//! Integration tests for M-04 (zero `.git/index` and `sharedindex.*` mutation across normal,
//! split-index, sparse-checkout, linked-worktree, untracked-cache, and unborn layouts) and H-04
//! (fail-closed `GitConfinement::Required`, read-only repository confinement, config-swap TOCTOU
//! immunity, and outside-repo symlink isolation).
#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives real git and bwrap processes, temp paths and wall-clock checks"
)]

use deep_diff_forge_patch::{
    GitAcquireError, GitAcquireOptions, GitConfinement, GitPath, GitSelection, acquire_checked,
    acquire_git, repository_dirs,
};
use deep_diff_forge_testkit::Scratch;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, UNIX_EPOCH};

const ISOLATE: [(&str, &str); 2] = [
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
];

const PLAIN_DIFF_ARGS: &[&str] = &[
    "--no-optional-locks",
    "--no-replace-objects",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "protocol.allow=never",
    "-c",
    "diff.external=",
    "-c",
    "core.quotePath=false",
    "diff",
    "--no-ext-diff",
    "--no-color",
    "--patch",
    "-U3",
    "--binary",
    "--full-index",
    "--no-abbrev",
    "--no-textconv",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--no-relative",
    "--submodule=short",
    "--ignore-submodules=dirty",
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

fn plain_diff_patch(root: &Path, selection_args: &[&str]) -> Vec<u8> {
    let mut args: Vec<&str> = PLAIN_DIFF_ARGS.to_vec();
    args.extend_from_slice(selection_args);
    args.push("--");
    git_out(root, &args)
}

fn isolated_options(include_untracked: bool, confinement: GitConfinement) -> GitAcquireOptions {
    GitAcquireOptions {
        include_untracked,
        confinement,
        env: ISOLATE
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect(),
        ..GitAcquireOptions::default()
    }
}

#[derive(Debug, PartialEq, Eq)]
struct FileStamp {
    ino: u64,
    len: u64,
    mtime_sec: i64,
    mtime_nsec: i64,
    bytes: Vec<u8>,
}

fn stamp_file(path: &Path) -> FileStamp {
    let meta = std::fs::symlink_metadata(path).unwrap();
    let bytes = std::fs::read(path).unwrap();
    FileStamp {
        ino: meta.ino(),
        len: meta.len(),
        mtime_sec: meta.mtime(),
        mtime_nsec: meta.mtime_nsec(),
        bytes,
    }
}

fn stamp_index_files(git_dir: &Path) -> BTreeMap<String, FileStamp> {
    let mut out = BTreeMap::new();
    for entry in std::fs::read_dir(git_dir).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "index" || name.starts_with("sharedindex.") || name == "index.lock" {
            out.insert(name, stamp_file(&entry.path()));
        }
    }
    out
}

fn touch_old(path: &Path) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(978_307_200))
        .unwrap();
}

fn init_two_file_repo(name: &str) -> (Scratch, PathBuf) {
    let scratch = Scratch::new(name);
    let repo = scratch.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git_out(&repo, &["init", "-q"]);
    std::fs::write(repo.join("keep.txt"), b"keep\n").unwrap();
    std::fs::write(repo.join("edit.txt"), b"old\n").unwrap();
    git_out(&repo, &["add", "-A"]);
    git_out(&repo, &["commit", "-q", "-m", "base"]);
    (scratch, repo)
}

/// M-04 (layout 1/5 — normal index): touching a tracked file makes it stat-dirty; working-tree
/// acquisition must match plain `git diff` byte-for-byte while leaving `.git/index` inode, mtime,
/// and bytes untouched and creating no `index.lock`.
#[test]
fn m04_normal_index_matches_plain_diff_without_mutating_index() {
    let (_scratch, repo) = init_two_file_repo("m04-normal");
    std::fs::write(repo.join("edit.txt"), b"new\n").unwrap();
    touch_old(&repo.join("keep.txt"));
    std::thread::sleep(Duration::from_millis(20));

    let git_dir = repo.join(".git");
    let before = stamp_index_files(&git_dir);
    assert!(before.contains_key("index"));

    let opts = isolated_options(false, GitConfinement::BestEffort);
    let acq = acquire_git(&repo, &GitSelection::WorkingTree, &opts).unwrap();
    let dirs = repository_dirs(&repo, &opts).unwrap();
    let acq_checked = acquire_checked(&dirs, &GitSelection::WorkingTree, &opts).unwrap();

    let after = stamp_index_files(&git_dir);
    assert_eq!(after, before, ".git/index was mutated during acquisition");
    assert!(!git_dir.join("index.lock").exists());

    let expected = plain_diff_patch(&repo, &["HEAD"]);
    assert_eq!(acq.diff().patch_bytes(), expected.as_slice());
    assert_eq!(acq_checked.diff().patch_bytes(), expected.as_slice());
}

/// M-04 (layout 2/5 — split index): with `core.splitIndex=true`, acquisition must match plain
/// `git diff` byte-for-byte while leaving `.git/index` AND every `sharedindex.*` untouched (no
/// mtime freshening, no new `sharedindex.*`, no `index.lock`).
#[test]
fn m04_split_index_matches_plain_diff_without_mutating_index_or_sharedindex() {
    let (_scratch, repo) = init_two_file_repo("m04-split");
    git_out(&repo, &["config", "core.splitIndex", "true"]);
    git_out(&repo, &["update-index", "--split-index"]);
    std::fs::write(repo.join("edit.txt"), b"split-new\n").unwrap();
    touch_old(&repo.join("keep.txt"));
    std::thread::sleep(Duration::from_millis(20));

    let git_dir = repo.join(".git");
    let before = stamp_index_files(&git_dir);
    assert!(
        before.keys().any(|k| k.starts_with("sharedindex.")),
        "expected a sharedindex.* file in {before:?}"
    );

    let opts = isolated_options(false, GitConfinement::BestEffort);
    let acq = acquire_git(&repo, &GitSelection::WorkingTree, &opts).unwrap();
    let dirs = repository_dirs(&repo, &opts).unwrap();
    let acq_checked = acquire_checked(&dirs, &GitSelection::WorkingTree, &opts).unwrap();
    let _staged = acquire_git(&repo, &GitSelection::Staged, &opts).unwrap();

    let after = stamp_index_files(&git_dir);
    assert_eq!(
        after, before,
        "split-index .git/index or sharedindex.* was mutated"
    );
    assert!(!git_dir.join("index.lock").exists());

    let expected = plain_diff_patch(&repo, &["HEAD"]);
    assert_eq!(acq.diff().patch_bytes(), expected.as_slice());
    assert_eq!(acq_checked.diff().patch_bytes(), expected.as_slice());
}

/// M-04 (layout 3/5 — sparse checkout): acquisition on a sparse checkout matches plain `git diff`
/// byte-for-byte and leaves `.git/index` untouched.
#[test]
fn m04_sparse_checkout_matches_plain_diff_without_mutating_index() {
    let scratch = Scratch::new("m04-sparse");
    let repo = scratch.join("repo");
    std::fs::create_dir_all(repo.join("keep")).unwrap();
    std::fs::create_dir_all(repo.join("skip")).unwrap();
    git_out(&repo, &["init", "-q"]);
    std::fs::write(repo.join("keep/a.txt"), b"a1\n").unwrap();
    std::fs::write(repo.join("keep/touch.txt"), b"t1\n").unwrap();
    std::fs::write(repo.join("skip/b.txt"), b"b1\n").unwrap();
    git_out(&repo, &["add", "-A"]);
    git_out(&repo, &["commit", "-q", "-m", "base"]);
    git_out(&repo, &["sparse-checkout", "set", "keep"]);
    std::fs::write(repo.join("keep/a.txt"), b"a2\n").unwrap();
    touch_old(&repo.join("keep/touch.txt"));
    std::thread::sleep(Duration::from_millis(20));

    let git_dir = repo.join(".git");
    let before = stamp_index_files(&git_dir);
    let opts = isolated_options(false, GitConfinement::BestEffort);
    let acq = acquire_git(&repo, &GitSelection::WorkingTree, &opts).unwrap();

    let after = stamp_index_files(&git_dir);
    assert_eq!(after, before, "sparse-checkout .git/index was mutated");

    let expected = plain_diff_patch(&repo, &["HEAD"]);
    assert_eq!(acq.diff().patch_bytes(), expected.as_slice());
}

/// M-04 (layout 4/5 — linked worktree): acquisition on a linked worktree matches plain `git diff`
/// byte-for-byte and leaves the worktree's private `index` under `common_dir/worktrees/<name>`
/// untouched.
#[test]
fn m04_linked_worktree_matches_plain_diff_without_mutating_worktree_index() {
    let (scratch, main_repo) = init_two_file_repo("m04-worktree");
    let wt = scratch.join("linked-wt");
    git_out(
        &main_repo,
        &["worktree", "add", "-q", "-b", "feat", wt.to_str().unwrap()],
    );
    std::fs::write(wt.join("edit.txt"), b"worktree-edit\n").unwrap();
    touch_old(&wt.join("keep.txt"));
    std::thread::sleep(Duration::from_millis(20));

    let opts = isolated_options(false, GitConfinement::BestEffort);
    let dirs = repository_dirs(&wt, &opts).unwrap();
    assert_ne!(dirs.git_dir, dirs.common_dir);
    let before = stamp_index_files(&dirs.git_dir);

    let acq = acquire_git(&wt, &GitSelection::WorkingTree, &opts).unwrap();
    let acq_checked = acquire_checked(&dirs, &GitSelection::WorkingTree, &opts).unwrap();

    let after = stamp_index_files(&dirs.git_dir);
    assert_eq!(after, before, "linked worktree index was mutated");

    let expected = plain_diff_patch(&wt, &["HEAD"]);
    assert_eq!(acq.diff().patch_bytes(), expected.as_slice());
    assert_eq!(acq_checked.diff().patch_bytes(), expected.as_slice());
}

/// M-04 (layout 5/5 — untracked cache): with `git update-index --untracked-cache` and
/// `include_untracked: true`, acquisition captures tracked + untracked changes while leaving
/// `.git/index` untouched.
#[test]
fn m04_untracked_cache_captures_untracked_without_mutating_index() {
    let (_scratch, repo) = init_two_file_repo("m04-untracked-cache");
    git_out(&repo, &["update-index", "--untracked-cache"]);
    std::fs::write(repo.join("edit.txt"), b"uc-edit\n").unwrap();
    std::fs::write(repo.join("fresh.txt"), b"untracked-body\n").unwrap();
    touch_old(&repo.join("keep.txt"));
    std::thread::sleep(Duration::from_millis(20));

    let git_dir = repo.join(".git");
    let before = stamp_index_files(&git_dir);

    let opts = isolated_options(true, GitConfinement::BestEffort);
    let acq = acquire_git(&repo, &GitSelection::WorkingTree, &opts).unwrap();

    let after = stamp_index_files(&git_dir);
    assert_eq!(after, before, "untracked-cache .git/index was mutated");

    let paths: Vec<&[u8]> = acq
        .diff()
        .changes()
        .iter()
        .filter_map(|c| c.review_path().map(GitPath::as_bytes))
        .collect();
    assert!(paths.contains(&&b"edit.txt"[..]), "{paths:?}");
    assert!(paths.contains(&&b"fresh.txt"[..]), "{paths:?}");

    let expected = plain_diff_patch(&repo, &["HEAD"]);
    let tracked_change = acq
        .diff()
        .changes()
        .iter()
        .find(|c| c.review_path().map(GitPath::as_bytes) == Some(b"edit.txt"))
        .unwrap();
    assert_eq!(acq.diff().change_patch(tracked_change), expected.as_slice());
}

/// M-04 (unborn empty repo): when `.git/index` does not exist yet, acquisition succeeds cleanly
/// and never creates `.git/index`.
#[test]
fn m04_unborn_empty_repo_without_index_succeeds_cleanly() {
    let scratch = Scratch::new("m04-unborn");
    let repo = scratch.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git_out(&repo, &["init", "-q"]);
    std::fs::write(repo.join("untracked.txt"), b"hello\n").unwrap();
    assert!(!repo.join(".git/index").exists());

    let opts_tracked = isolated_options(false, GitConfinement::BestEffort);
    let wt_empty = acquire_git(&repo, &GitSelection::WorkingTree, &opts_tracked).unwrap();
    assert!(wt_empty.diff().changes().is_empty());

    let staged_empty = acquire_git(&repo, &GitSelection::Staged, &opts_tracked).unwrap();
    assert!(staged_empty.diff().changes().is_empty());

    let opts_untracked = isolated_options(true, GitConfinement::BestEffort);
    let wt_untracked = acquire_git(&repo, &GitSelection::WorkingTree, &opts_untracked).unwrap();
    assert_eq!(wt_untracked.diff().changes().len(), 1);
    assert_eq!(
        wt_untracked.diff().changes()[0]
            .review_path()
            .map(GitPath::as_bytes),
        Some(&b"untracked.txt"[..])
    );
    assert!(
        !repo.join(".git/index").exists(),
        "acquisition must not create .git/index in an unborn repo"
    );
}

/// H-04: `GitConfinement::Required` fails closed with `GitAcquireError::ConfinementUnavailable`
/// when `bwrap_program` is missing, relative, a directory, or non-executable.
#[test]
fn h04_required_confinement_fails_closed_on_invalid_bwrap_program() {
    let (scratch, repo) = init_two_file_repo("h04-fail-closed");
    let dirs = repository_dirs(&repo, &isolated_options(false, GitConfinement::Off)).unwrap();

    let non_exec = scratch.join("not-executable-bwrap");
    std::fs::write(&non_exec, b"#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&non_exec, std::fs::Permissions::from_mode(0o644)).unwrap();

    let dir_path = scratch.join("bwrap-is-a-dir");
    std::fs::create_dir(&dir_path).unwrap();

    for (label, bad_bwrap) in [
        ("missing", scratch.join("no-such-bwrap").into_os_string()),
        ("relative", OsString::from("bwrap")),
        ("empty", OsString::new()),
        ("directory", dir_path.into_os_string()),
        ("non-executable", non_exec.into_os_string()),
    ] {
        let mut opts = isolated_options(false, GitConfinement::Required);
        opts.bwrap_program = bad_bwrap;

        let err_acquire = acquire_git(&repo, &GitSelection::WorkingTree, &opts).unwrap_err();
        assert!(
            matches!(err_acquire, GitAcquireError::ConfinementUnavailable { .. }),
            "{label} (acquire): expected ConfinementUnavailable, got {err_acquire:?}"
        );
        let err_checked = acquire_checked(&dirs, &GitSelection::WorkingTree, &opts).unwrap_err();
        assert!(
            matches!(err_checked, GitAcquireError::ConfinementUnavailable { .. }),
            "{label} (acquire_checked): expected ConfinementUnavailable, got {err_checked:?}"
        );
    }
}

#[cfg(target_os = "linux")]
mod live_bwrap_tests {
    use super::*;

    /// Returns true only when `/usr/bin/bwrap` is present AND can actually create a mount/network
    /// namespace on this host (skips cleanly inside nested containers without user namespaces,
    /// and executes live on the Kinoite host).
    fn live_bwrap_available() -> bool {
        let bwrap = Path::new("/usr/bin/bwrap");
        if !bwrap.is_file() {
            return false;
        }
        let mut args = vec![
            "--unshare-net",
            "--die-with-parent",
            "--new-session",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--ro-bind",
            "/usr",
            "/usr",
        ];
        let mut owned: Vec<String> = Vec::new();
        for sys_path in ["/bin", "/lib", "/lib64"] {
            if let Ok(meta) = std::fs::symlink_metadata(sys_path) {
                if meta.file_type().is_symlink() {
                    if let Ok(target) = std::fs::read_link(sys_path) {
                        owned.push("--symlink".to_owned());
                        owned.push(target.to_string_lossy().into_owned());
                        owned.push(sys_path.to_owned());
                    }
                } else {
                    owned.push("--ro-bind".to_owned());
                    owned.push(sys_path.to_owned());
                    owned.push(sys_path.to_owned());
                }
            }
        }
        args.extend(owned.iter().map(String::as_str));
        args.extend(["--", "/usr/bin/true"]);
        Command::new(bwrap)
            .args(args)
            .status()
            .is_ok_and(|s| s.success())
    }

    fn write_exec_script(path: &Path, body: &str) {
        let mut child = Command::new("sh")
            .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
            .arg(path)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(child.stdin.as_mut().unwrap(), body.as_bytes()).unwrap();
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
    }

    /// H-04 (live bwrap): `GitConfinement::Required` succeeds on a real repo and prevents Git
    /// (or any wrapped program) from writing into `.git`.
    #[test]
    fn h04_live_bwrap_working_tree_succeeds_and_blocks_writes_to_dot_git() {
        if !live_bwrap_available() {
            eprintln!("skipped: live /usr/bin/bwrap namespace unavailable in this environment");
            return;
        }
        let (scratch, repo) = init_two_file_repo("h04-live-ro");
        std::fs::write(repo.join("edit.txt"), b"confined-new\n").unwrap();
        let probe_file = repo.join(".git/should-not-exist");

        let wrapper = scratch.join("write-probe-git");
        write_exec_script(
            &wrapper,
            &format!(
                "#!/bin/sh\ntouch '{}' 2>/dev/null || true\nexec /usr/bin/git \"$@\"\n",
                probe_file.display()
            ),
        );

        let base_opts = isolated_options(false, GitConfinement::Off);
        let dirs = repository_dirs(&repo, &base_opts).unwrap();

        let mut opts = isolated_options(false, GitConfinement::Required);
        opts.git_program = wrapper.into_os_string();

        let acq = acquire_checked(&dirs, &GitSelection::WorkingTree, &opts).unwrap();
        assert!(
            !probe_file.exists(),
            "confined git was able to write into .git"
        );
        let expected = plain_diff_patch(&repo, &["HEAD"]);
        assert_eq!(acq.diff().patch_bytes(), expected.as_slice());
    }

    /// H-04 (live bwrap, planted config-swap TOCTOU): swapping `.git/config` after snapshot/census
    /// executes an injected `filter.evil.clean` when unconfined (`Off`, control), and MUST NOT
    /// execute it under `GitConfinement::Required` (immutable `snap-config` over-mount).
    #[test]
    fn h04_live_bwrap_config_swap_toctou_cannot_execute_injected_filter() {
        if !live_bwrap_available() {
            eprintln!("skipped: live /usr/bin/bwrap namespace unavailable in this environment");
            return;
        }
        for (confinement, expect_filter_ran) in [
            (GitConfinement::Off, true),
            (GitConfinement::Required, false),
        ] {
            let (scratch, repo) = init_two_file_repo(&format!("h04-toctou-{expect_filter_ran}"));
            std::fs::write(repo.join(".gitattributes"), b"edit.txt filter=evil\n").unwrap();
            git_out(&repo, &["add", ".gitattributes"]);
            git_out(&repo, &["commit", "-q", "-m", "attrs"]);
            std::fs::write(repo.join("edit.txt"), b"lowercase payload\n").unwrap();

            // Delay `git diff` briefly so the host swapper thread deterministically swaps
            // `.git/config` AFTER `snap-config` + `git config --list` and BEFORE `git diff`.
            let wrapper = scratch.join("delayed-diff-git");
            write_exec_script(
                &wrapper,
                "#!/bin/sh\nfor a in \"$@\"; do\n  if [ \"$a\" = \"diff\" ]; then\n    sleep 0.5\n    break\n  fi\ndone\nexec /usr/bin/git \"$@\"\n",
            );

            let dirs =
                repository_dirs(&repo, &isolated_options(false, GitConfinement::Off)).unwrap();
            let config_path = dirs.common_dir.join("config");
            let original_cfg = std::fs::read(&config_path).unwrap();
            let mut poisoned_cfg = original_cfg;
            poisoned_cfg.extend_from_slice(b"\n[filter \"evil\"]\n\tclean = tr a-z A-Z\n");
            let staged_swap = dirs.common_dir.join("config.poisoned");
            std::fs::write(&staged_swap, &poisoned_cfg).unwrap();

            let swap_config_path = config_path.clone();
            let swap_source = staged_swap.clone();
            let swapper = std::thread::spawn(move || {
                // Wait until `snap-config` + `git config --list` have completed and `git diff`
                // is inside its 500 ms sleep window.
                std::thread::sleep(Duration::from_millis(150));
                std::fs::rename(&swap_source, &swap_config_path).unwrap();
            });

            let mut opts = isolated_options(false, confinement);
            opts.git_program = wrapper.into_os_string();
            let acq = acquire_checked(&dirs, &GitSelection::WorkingTree, &opts).unwrap();
            swapper.join().unwrap();

            let patch = String::from_utf8_lossy(acq.diff().patch_bytes());
            if expect_filter_ran {
                assert!(
                    patch.contains("+LOWERCASE PAYLOAD"),
                    "control (Off) did not trigger config-swap TOCTOU: {patch}"
                );
            } else {
                assert!(
                    patch.contains("+lowercase payload") && !patch.contains("+LOWERCASE PAYLOAD"),
                    "confined (Required) executed swapped filter.evil.clean: {patch}"
                );
            }
        }
    }

    /// H-04 (live bwrap, planted symlink-to-outside-repo): symlinks inside the repo pointing to
    /// files or refs outside the mounted repo cannot read the outside target under `bwrap`
    /// (`ENOENT` / refusal).
    #[test]
    fn h04_live_bwrap_blocks_symlink_to_outside_repo() {
        if !live_bwrap_available() {
            eprintln!("skipped: live /usr/bin/bwrap namespace unavailable in this environment");
            return;
        }
        let scratch = Scratch::new("h04-outside-symlink");
        let outside = scratch.join("outside");
        let repo = scratch.join("repo");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(&repo).unwrap();

        // Outside repository with a secret commit and an external attributes file.
        git_out(&outside, &["init", "-q"]);
        std::fs::write(outside.join("secret.txt"), b"OUTSIDE_SECRET_DATA\n").unwrap();
        git_out(&outside, &["add", "-A"]);
        git_out(&outside, &["commit", "-q", "-m", "outside"]);
        let outside_attrs = outside.join("evil.attrs");
        std::fs::write(&outside_attrs, b"edit.txt -diff\n").unwrap();

        // Reviewed repository with symlinks pointing into `outside`.
        git_out(&repo, &["init", "-q"]);
        std::fs::write(repo.join("edit.txt"), b"old\n").unwrap();
        git_out(&repo, &["add", "-A"]);
        git_out(&repo, &["commit", "-q", "-m", "base"]);
        std::fs::write(repo.join("edit.txt"), b"new\n").unwrap();

        let info_attrs = repo.join(".git/info/attributes");
        let _ = std::fs::remove_file(&info_attrs);
        std::os::unix::fs::symlink(&outside_attrs, &info_attrs).unwrap();

        let ref_escape = repo.join(".git/refs/heads/outside-leak");
        std::os::unix::fs::symlink(outside.join(".git/refs/heads/main"), &ref_escape).unwrap();

        let dirs = repository_dirs(&repo, &isolated_options(false, GitConfinement::Off)).unwrap();

        // Control (Off): Git follows the symlink to `outside/evil.attrs`, suppressing `edit.txt`.
        let unconfined = acquire_checked(
            &dirs,
            &GitSelection::WorkingTree,
            &isolated_options(false, GitConfinement::Off),
        )
        .unwrap();
        assert!(
            unconfined.diff().changes()[0].diff_suppressed.is_some(),
            "control (Off) expected symlinked outside attributes to suppress diff"
        );

        // Hardened (Required): `outside` is not mounted in bwrap, so `info/attributes` symlink
        // gets ENOENT and `outside-leak` ref cannot be resolved.
        let confined = acquire_checked(
            &dirs,
            &GitSelection::WorkingTree,
            &isolated_options(false, GitConfinement::Required),
        )
        .unwrap();
        assert_eq!(
            confined.diff().changes()[0].diff_suppressed,
            None,
            "confined (Required) read symlinked attributes outside repo"
        );

        let range = GitSelection::parse_range("HEAD..outside-leak").unwrap();
        let ref_err = acquire_checked(
            &dirs,
            &range,
            &isolated_options(false, GitConfinement::Required),
        )
        .unwrap_err();
        assert!(
            matches!(ref_err, GitAcquireError::InvalidSelection { .. }),
            "confined (Required) resolved symlinked outside ref: {ref_err:?}"
        );
    }

    /// Blinded audit B1 regression (live bwrap): `.git/config` statically includes
    /// `info/extra.cfg`; a host atomic `rename(2)` onto `.git/info/extra.cfg` between filter
    /// census and `git diff` MUST NOT execute the swapped `filter.evil.clean` under `Required`.
    #[test]
    fn h04_live_bwrap_include_path_config_swap_toctou_cannot_execute_injected_filter() {
        if !live_bwrap_available() {
            eprintln!("skipped: live /usr/bin/bwrap namespace unavailable in this environment");
            return;
        }
        for (confinement, expect_filter_ran) in [
            (GitConfinement::Off, true),
            (GitConfinement::Required, false),
        ] {
            let (scratch, repo) =
                init_two_file_repo(&format!("h04-include-toctou-{expect_filter_ran}"));
            std::fs::write(repo.join(".gitattributes"), b"edit.txt filter=evil\n").unwrap();
            git_out(&repo, &["add", ".gitattributes"]);
            git_out(&repo, &["commit", "-q", "-m", "attrs"]);
            std::fs::write(repo.join("edit.txt"), b"lowercase payload\n").unwrap();

            let extra_cfg = repo.join(".git/info/extra.cfg");
            std::fs::write(&extra_cfg, b"").unwrap();
            git_out(&repo, &["config", "include.path", "info/extra.cfg"]);

            let wrapper = scratch.join("delayed-diff-git");
            write_exec_script(
                &wrapper,
                "#!/bin/sh\nfor a in \"$@\"; do\n  if [ \"$a\" = \"diff\" ]; then\n    sleep 0.5\n    break\n  fi\ndone\nexec /usr/bin/git \"$@\"\n",
            );

            let dirs =
                repository_dirs(&repo, &isolated_options(false, GitConfinement::Off)).unwrap();
            let staged_swap = dirs.common_dir.join("info/extra.cfg.poisoned");
            std::fs::write(
                &staged_swap,
                b"[filter \"evil\"]\n\tclean = tr a-z A-Z\n\trequired = true\n",
            )
            .unwrap();

            let swap_target = extra_cfg.clone();
            let swap_source = staged_swap.clone();
            let swapper = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(150));
                std::fs::rename(&swap_source, &swap_target).unwrap();
            });

            let mut opts = isolated_options(false, confinement);
            opts.git_program = wrapper.into_os_string();
            let acq = acquire_checked(&dirs, &GitSelection::WorkingTree, &opts).unwrap();
            swapper.join().unwrap();

            let patch = String::from_utf8_lossy(acq.diff().patch_bytes());
            if expect_filter_ran {
                assert!(
                    patch.contains("+LOWERCASE PAYLOAD"),
                    "control (Off) expected swapped include filter to run: {patch}"
                );
            } else {
                assert!(
                    patch.contains("+lowercase payload") && !patch.contains("+LOWERCASE PAYLOAD"),
                    "confined (Required) executed swapped [include] filter.evil.clean: {patch}"
                );
            }
        }
    }

    fn external_submodule(root: &Path) -> (PathBuf, PathBuf) {
        let sub_origin = root.join("sub-origin");
        let sub_ext_git = root.join("sub-ext-git");
        let super_repo = root.join("super");
        std::fs::create_dir_all(&sub_origin).unwrap();
        std::fs::create_dir_all(&super_repo).unwrap();

        git_out(&sub_origin, &["init", "-q"]);
        std::fs::write(sub_origin.join("s.txt"), b"v1\n").unwrap();
        git_out(&sub_origin, &["add", "-A"]);
        git_out(&sub_origin, &["commit", "-q", "-m", "sub1"]);

        git_out(&super_repo, &["init", "-q"]);
        git_out(
            &super_repo,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                sub_origin.to_str().unwrap(),
                "sub",
            ],
        );
        git_out(&super_repo, &["commit", "-q", "-m", "add sub"]);

        // Move submodule's gitdir outside `super_repo` (a sibling inside allowed `root`) and point
        // `super/sub/.git` at it — the exact layout B2 reported silently omitted under bwrap.
        let orig_sub_git = super_repo.join(".git/modules/sub");
        std::fs::rename(&orig_sub_git, &sub_ext_git).unwrap();
        std::fs::write(
            super_repo.join("sub/.git"),
            format!("gitdir: {}\n", sub_ext_git.display()),
        )
        .unwrap();
        git_out(
            root,
            &[
                "config",
                "--file",
                sub_ext_git.join("config").to_str().unwrap(),
                "--unset",
                "core.worktree",
            ],
        );
        // Advance submodule HEAD so `super_repo` has a working-tree gitlink change.
        std::fs::write(super_repo.join("sub/s.txt"), b"v2\n").unwrap();
        git_out(&super_repo.join("sub"), &["add", "-A"]);
        git_out(&super_repo.join("sub"), &["commit", "-q", "-m", "sub2"]);
        (super_repo, sub_ext_git)
    }

    /// Blinded audit B2 + B3 regression (live bwrap): `look_at_submodules_collecting` runs on a
    /// private index without mutating `<git_dir>/sharedindex.*`, and passing its verified
    /// external submodule Git directories into `extra_ro_binds` captures submodule commit changes
    /// cleanly inside `bwrap` (never silently emitting an empty diff).
    #[test]
    fn h04_live_bwrap_submodule_outside_top_captured_and_sharedindex_untouched() {
        if !live_bwrap_available() {
            eprintln!("skipped: live /usr/bin/bwrap namespace unavailable in this environment");
            return;
        }
        let scratch = Scratch::new("h04-submod-bwrap");
        let root = std::fs::canonicalize(scratch.path()).unwrap();
        let (super_repo, sub_ext_git) = external_submodule(&root);

        // Enable split-index on `super_repo` and backdate `sharedindex.*` mtime to epoch 978307200.
        git_out(&super_repo, &["config", "core.splitIndex", "true"]);
        git_out(&super_repo, &["update-index", "--split-index"]);
        let shared_before: Vec<(PathBuf, std::time::SystemTime)> =
            std::fs::read_dir(super_repo.join(".git"))
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("sharedindex."))
                .map(|e| {
                    let p = e.path();
                    let past = std::time::UNIX_EPOCH + std::time::Duration::from_secs(978_307_200);
                    let f = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
                    f.set_modified(past).unwrap();
                    (p, past)
                })
                .collect();
        assert!(
            !shared_before.is_empty(),
            "split-index must create sharedindex.*"
        );

        // Also verify unconfined (`GitConfinement::Off`) `look_at_submodules_collecting` does NOT
        // mutate `<git_dir>/sharedindex.*` mtime (e2e-verifier R2-B2 regression).
        let off_opts = isolated_options(false, GitConfinement::Off);
        let off_dirs = repository_dirs(&super_repo, &off_opts).unwrap();
        let allowed = |p: &Path| p.starts_with(&root);
        let _ =
            deep_diff_forge_patch::look_at_submodules_collecting(&off_dirs, &off_opts, &allowed)
                .unwrap()
                .unwrap();
        for (p, past) in &shared_before {
            assert_eq!(
                std::fs::metadata(p).unwrap().modified().unwrap(),
                *past,
                "unconfined look_at_submodules_collecting mutated sharedindex mtime"
            );
        }

        let mut opts = isolated_options(false, GitConfinement::Required);
        let dirs = repository_dirs(&super_repo, &opts).unwrap();
        let extra = deep_diff_forge_patch::look_at_submodules_collecting(&dirs, &opts, &allowed)
            .unwrap()
            .unwrap();
        assert!(
            extra.iter().any(|p| p == &sub_ext_git),
            "expected verified external submodule gitdir in extra binds: {extra:?}"
        );
        for (p, past) in &shared_before {
            assert_eq!(
                std::fs::metadata(p).unwrap().modified().unwrap(),
                *past,
                "look_at_submodules_collecting mutated sharedindex mtime"
            );
        }

        opts.extra_ro_binds = extra;
        let acq = acquire_checked(&dirs, &GitSelection::WorkingTree, &opts).unwrap();
        assert_eq!(
            acq.diff().changes().len(),
            1,
            "confined bwrap acquisition must capture the external submodule commit change"
        );
        for (p, past) in &shared_before {
            assert_eq!(
                std::fs::metadata(p).unwrap().modified().unwrap(),
                *past,
                "acquire_checked mutated sharedindex mtime"
            );
        }
    }
}
