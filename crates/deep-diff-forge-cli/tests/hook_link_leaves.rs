//! Lane C2.9 of 0.11.3 (register KI-033): `review.change` answers a repository whose Git or common
//! directory `D` holds a symbolic link at `D/hooks`, or directly inside a real `D/hooks`, as 0.11.1
//! answered it and 0.11.2 refused it. The link is accepted and not followed: nothing of its target
//! is looked at, and no hook runs (`core.hooksPath=/dev/null` on every Git call). Every other
//! link, FIFO or device under `D` still refuses. The conditions are Vesper's answers 0 and 1 (the
//! lane's review folder `c29-review/`), each member named after hers.
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives git, temp directories"
)]

use deep_diff_forge_daemon::{Engine, INVALID_PARAMS, dispatch, parse_request};
use deep_diff_forge_testkit::Scratch;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

struct Dir(
    PathBuf,
    #[expect(dead_code, reason = "held for its Drop, which removes the directory")] Scratch,
);

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "protocol.file.allow=always",
        ])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", dir)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

/// A repository with two commits (the second changes `src/lib.rs`), a working change in
/// `src/lib.rs` and a staged change in `sub/x.txt`.
fn two_commits(name: &str) -> Dir {
    let root = Scratch::new(&format!("c29-{name}"));
    let dir = Dir(std::fs::canonicalize(root.path()).unwrap(), root);
    std::fs::create_dir_all(dir.0.join("src")).unwrap();
    std::fs::create_dir_all(dir.0.join("sub")).unwrap();
    git(&dir.0, &["init", "-q"]);
    std::fs::write(dir.0.join("src/lib.rs"), "fn a() {}\n").unwrap();
    std::fs::write(dir.0.join("sub/x.txt"), "x\n").unwrap();
    git(&dir.0, &["add", "."]);
    git(&dir.0, &["commit", "-qm", "base"]);
    std::fs::write(dir.0.join("src/lib.rs"), "fn a() {}\nfn b() {}\n").unwrap();
    git(&dir.0, &["commit", "-qam", "second"]);
    std::fs::write(
        dir.0.join("src/lib.rs"),
        "fn a() {}\nfn b() {}\nfn c() {}\n",
    )
    .unwrap();
    std::fs::write(dir.0.join("sub/x.txt"), "x\ny\n").unwrap();
    git(&dir.0, &["add", "sub/x.txt"]);
    dir
}

/// A directory outside every root, canonical.
fn outside(name: &str) -> Dir {
    let root = Scratch::new(&format!("c29-out-{name}"));
    Dir(std::fs::canonicalize(root.path()).unwrap(), root)
}

fn call(engine: &Engine, params: &Value) -> Result<Value, deep_diff_forge_daemon::RpcError> {
    let line = json!({"method": "review.change", "params": params}).to_string();
    dispatch(&parse_request(&line)?, engine)
}

fn allowing(roots: &[&Path]) -> Engine {
    let roots: Vec<PathBuf> = roots.iter().map(|r| r.to_path_buf()).collect();
    Engine::new().allowing_repos(&roots).unwrap()
}

/// The three selections of `repo`, each asked of a server allowed `root`.
fn every_selection(
    root: &Path,
    repo: &Path,
) -> Vec<Result<Value, deep_diff_forge_daemon::RpcError>> {
    let engine = allowing(&[root]);
    [
        json!({"repo": repo, "selection": "range", "range": "HEAD~1..HEAD"}),
        json!({"repo": repo, "selection": "working_tree"}),
        json!({"repo": repo, "selection": "staged"}),
    ]
    .iter()
    .map(|params| call(&engine, params))
    .collect()
}

/// The three answers, each required to be an answer.
fn answers(root: &Path, repo: &Path, what: &str) -> Vec<Value> {
    every_selection(root, repo)
        .into_iter()
        .enumerate()
        .map(|(n, answer)| {
            answer.unwrap_or_else(|e| panic!("{what}: selection {n} was refused: {}", e.message))
        })
        .collect()
}

/// The three selections each refused with `sentence`.
fn refused_with(root: &Path, repo: &Path, what: &str, sentence: &str) {
    for (n, answer) in every_selection(root, repo).into_iter().enumerate() {
        let error = answer
            .err()
            .unwrap_or_else(|| panic!("{what}: selection {n} was answered"));
        assert_eq!(
            (error.code, error.message.as_str()),
            (INVALID_PARAMS, sentence),
            "{what}: selection {n}"
        );
    }
}

/// The link sentence (lane T1.4 of 0.11.2).
fn link_refusal(sent: &Path) -> String {
    format!(
        "repo {}: the repository's Git directory holds a symbolic link (as `git-new-workdir` makes), a FIFO or a device, which this server does not read through",
        sent.display()
    )
}

/// The submodule sentence (lane C2.10b of 0.11.2).
fn submodule_refusal(sent: &Path) -> String {
    format!(
        "repo {}: This server could not establish that the working-tree paths Git may treat as repositories satisfy its allowed-root checks, so it refuses this working-tree review.",
        sent.display()
    )
}

/// `mkfifo path`.
fn mkfifo(path: &Path) {
    let made = Command::new("mkfifo").arg(path).status().unwrap();
    assert!(made.success());
}

/// An executable hook at `path` that appends `name` to `ran`.
fn canary(path: &Path, ran: &Path, name: &str) {
    std::fs::write(
        path,
        format!("#!/bin/sh\necho {name} >> {}\n", ran.display()),
    )
    .unwrap();
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

/// Make `src/lib.rs` stat-dirty (its content unchanged, its time moved), so that a working-tree
/// read refreshes the index, where Git would run `post-index-change` were hooks on.
fn stat_dirty(repo: &Path) {
    let file = std::fs::File::options()
        .write(true)
        .open(repo.join("sub/x.txt"))
        .unwrap();
    file.set_modified(
        std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000),
    )
    .unwrap();
}

/// Where a tolerated link is put: `D/hooks` itself, or directly inside a real `D/hooks`.
#[derive(Clone, Copy, Debug)]
enum Position {
    AtHooks,
    InHooks,
}

impl Position {
    /// Put a link with the text `to` at this position of `git_dir`; return the link's path.
    fn link(self, git_dir: &Path, to: &Path) -> PathBuf {
        let at = match self {
            Self::AtHooks => {
                let _ = std::fs::remove_dir_all(git_dir.join("hooks"));
                git_dir.join("hooks")
            }
            Self::InHooks => {
                std::fs::create_dir_all(git_dir.join("hooks")).unwrap();
                git_dir.join("hooks/pre-commit")
            }
        };
        std::os::unix::fs::symlink(to, &at).unwrap();
        at
    }
}

/// Vesper's answer 0, items 1, 2 and 8.1 (first half): at both positions, a link whose target is
/// missing, is the link itself, is a file, a directory or a FIFO outside the roots, or is a device
/// (`/dev/null`), is answered in all three selections, and the answers do not change when the
/// target is changed (made, rewritten, given an entry, replaced by a file): its target is not part
/// of the answer. A hook outside, where a link at `hooks` leads, never runs while a stat-dirty
/// working-tree read refreshes the index. Whether the target is touched at all is shown outside
/// the suite (the lane's trace probe, `probes/c29_trace.py`, and the unit member
/// `a_tolerated_links_target_is_not_opened`).
#[test]
fn a_tolerated_hook_link_is_answered_whatever_its_target() {
    for position in [Position::AtHooks, Position::InHooks] {
        for target in ["missing", "itself", "file", "directory", "fifo", "device"] {
            let what = format!("{position:?}, {target}");
            let r = two_commits(&format!("t-{position:?}-{target}"));
            let away = outside(&format!("t-{position:?}-{target}"));
            let ran = away.0.join("ran");
            let git_dir = r.0.join(".git");
            let to = match target {
                "missing" => away.0.join("none"),
                "itself" => PathBuf::from(match position {
                    Position::AtHooks => "hooks",
                    Position::InHooks => "pre-commit",
                }),
                "file" => {
                    std::fs::write(away.0.join("file"), "one\n").unwrap();
                    away.0.join("file")
                }
                "directory" => {
                    let hooks = away.0.join("dir");
                    std::fs::create_dir(&hooks).unwrap();
                    for hook in ["post-index-change", "pre-commit", "post-checkout"] {
                        canary(&hooks.join(hook), &ran, hook);
                    }
                    hooks
                }
                "fifo" => {
                    mkfifo(&away.0.join("fifo"));
                    away.0.join("fifo")
                }
                _ => PathBuf::from("/dev/null"),
            };
            position.link(&git_dir, &to);
            stat_dirty(&r.0);
            let before = answers(&r.0, &r.0, &what);
            match target {
                "missing" => std::fs::write(away.0.join("none"), "made\n").unwrap(),
                "file" => std::fs::write(away.0.join("file"), "two\n").unwrap(),
                "directory" => std::fs::write(away.0.join("dir/extra"), "x\n").unwrap(),
                "fifo" => {
                    std::fs::remove_file(away.0.join("fifo")).unwrap();
                    std::fs::write(away.0.join("fifo"), "a file now\n").unwrap();
                }
                _ => {}
            }
            stat_dirty(&r.0);
            let after = answers(&r.0, &r.0, &what);
            assert_eq!(
                before, after,
                "{what}: changing the target changed an answer"
            );
            assert!(!ran.exists(), "{what}: a hook ran");
        }
    }
}

/// Vesper's answer 0, items 4 and 8.6 (and 8.5 for the names a test can make on every system): a
/// FIFO directly inside a real `hooks`, a link inside `hooks/pre-commit.d` (a real directory
/// there is entered: the control), a link at `refs/hooks/<ref>` and one inside a directory merely
/// named `hooks` elsewhere (`info/hooks/x`) refuse in all three selections with the link sentence.
/// (A device directly inside `hooks` takes the same branch as the FIFO, by reading `Look::dir`:
/// making one needs privileges a test does not have.)
#[test]
fn nothing_else_in_hooks_or_named_hooks_is_tolerated() {
    let refused = |what: &str, layout: &dyn Fn(&Path)| {
        let r = two_commits(&format!("n-{}", what.replace([' ', '/'], "-")));
        layout(&r.0.join(".git"));
        refused_with(&r.0, &r.0, what, &link_refusal(&r.0));
    };
    refused("a fifo in hooks", &|g| {
        std::fs::create_dir_all(g.join("hooks")).unwrap();
        let _ = std::fs::remove_file(g.join("hooks/pre-commit"));
        mkfifo(&g.join("hooks/pre-commit"));
    });
    let r = two_commits("n-pre-commit-d");
    std::fs::create_dir_all(r.0.join(".git/hooks/pre-commit.d")).unwrap();
    std::fs::write(r.0.join(".git/hooks/pre-commit.d/plain"), "#!/bin/sh\n").unwrap();
    answers(&r.0, &r.0, "(control) a real pre-commit.d");
    std::os::unix::fs::symlink("/", r.0.join(".git/hooks/pre-commit.d/member")).unwrap();
    refused_with(
        &r.0,
        &r.0,
        "a link in hooks/pre-commit.d",
        &link_refusal(&r.0),
    );
    refused("refs/hooks/a ref", &|g| {
        std::fs::create_dir_all(g.join("refs/hooks")).unwrap();
        std::os::unix::fs::symlink(g.join("refs/heads/main"), g.join("refs/hooks/main")).unwrap();
    });
    refused("info/hooks/x", &|g| {
        std::fs::create_dir_all(g.join("info/hooks")).unwrap();
        std::os::unix::fs::symlink("/", g.join("info/hooks/x")).unwrap();
    });
}

/// Vesper's answer 0, 8.3: the one-root choice is unchanged. A linked working tree (its Git
/// directory under the common directory: one walk), a common directory under the Git directory
/// (`commondir` naming `c`: one walk), and a Git directory and a common directory apart (two
/// walks): a link at each directory's `hooks` is answered; a link at its `objects` still refuses
/// (each read with the working tree and the index).
#[test]
fn the_one_root_choice_holds_with_hook_links() {
    // (a) the Git directory under the common directory
    let main = two_commits("r-main");
    let tree = main.0.join("sub/wt");
    git(
        &main.0,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "side",
            tree.to_str().unwrap(),
        ],
    );
    std::fs::write(tree.join("src/lib.rs"), "fn linked() {}\n").unwrap();
    let admin = main.0.join(".git/worktrees/wt");
    let asked = |root: &Path, repo: &Path, what: &str| -> Vec<Result<Value, String>> {
        let engine = allowing(&[root]);
        ["working_tree", "staged"]
            .iter()
            .map(|selection| {
                call(&engine, &json!({"repo": repo, "selection": selection}))
                    .map_err(|e| format!("{what}: {}", e.message))
            })
            .collect()
    };
    for d in [&admin, &main.0.join(".git")] {
        Position::AtHooks.link(d, Path::new("/"));
    }
    for answer in asked(&main.0, &tree, "linked tree, links at both hooks") {
        answer.unwrap();
    }
    std::os::unix::fs::symlink("/", admin.join("objects")).unwrap();
    for answer in asked(&main.0, &tree, "linked tree, a link at its objects") {
        assert_eq!(
            answer.unwrap_err(),
            format!(
                "linked tree, a link at its objects: {}",
                link_refusal(&tree)
            )
        );
    }
    // (b) the common directory under the Git directory: `commondir` names `c`
    let r = two_commits("r-under");
    let git_dir = r.0.join(".git");
    let common = git_dir.join("c");
    std::fs::create_dir(&common).unwrap();
    for entry in std::fs::read_dir(&git_dir).unwrap().filter_map(Result::ok) {
        let name = entry.file_name();
        if !["HEAD", "index", "c"].contains(&name.to_str().unwrap()) {
            std::fs::rename(entry.path(), common.join(&name)).unwrap();
        }
    }
    std::fs::write(git_dir.join("commondir"), "c\n").unwrap();
    answers(&r.0, &r.0, "(control) commondir c");
    Position::AtHooks.link(&git_dir, Path::new("/"));
    Position::InHooks.link(&common, Path::new("/"));
    answers(&r.0, &r.0, "commondir c, links at both hooks");
    std::os::unix::fs::symlink("/", git_dir.join("objects")).unwrap();
    refused_with(
        &r.0,
        &r.0,
        "commondir c, a link at objects",
        &link_refusal(&r.0),
    );
    // (c) apart: the Git directory beside the common directory, each walked
    let r = two_commits("r-apart");
    let tree = r.0.join("sub/wt");
    git(
        &r.0,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "side",
            tree.to_str().unwrap(),
        ],
    );
    let apart = r.0.join("gd-apart");
    std::fs::rename(r.0.join(".git/worktrees/wt"), &apart).unwrap();
    std::fs::write(tree.join(".git"), format!("gitdir: {}\n", apart.display())).unwrap();
    std::fs::write(
        apart.join("commondir"),
        format!("{}\n", r.0.join(".git").display()),
    )
    .unwrap();
    for answer in asked(&r.0, &tree, "(control) apart") {
        answer.unwrap();
    }
    Position::InHooks.link(&apart, Path::new("/"));
    Position::AtHooks.link(&r.0.join(".git"), Path::new("/"));
    for answer in asked(&r.0, &tree, "apart, links at both hooks") {
        answer.unwrap();
    }
    std::os::unix::fs::symlink("/", apart.join("x-link")).unwrap();
    for answer in asked(&r.0, &tree, "apart, a link in its Git directory") {
        assert_eq!(
            answer.unwrap_err(),
            format!(
                "apart, a link in its Git directory: {}",
                link_refusal(&tree)
            )
        );
    }
}

/// A superproject `sup` with a submodule `m` (one commit), embedded or absorbed.
fn with_submodule(name: &str, absorbed: bool) -> (Dir, PathBuf) {
    let sup = two_commits(name);
    let sub = sup.0.join("m");
    std::fs::create_dir(&sub).unwrap();
    git(&sub, &["init", "-q"]);
    std::fs::write(sub.join("f.txt"), "f\n").unwrap();
    git(&sub, &["add", "f.txt"]);
    git(&sub, &["commit", "-qm", "m"]);
    git(&sup.0, &["-c", "advice.addEmbeddedRepo=false", "add", "m"]);
    git(&sup.0, &["commit", "-qm", "m"]);
    let sub_git = if absorbed {
        std::fs::create_dir_all(sup.0.join(".git/modules")).unwrap();
        std::fs::rename(sub.join(".git"), sup.0.join(".git/modules/m")).unwrap();
        std::fs::write(sub.join(".git"), "gitdir: ../.git/modules/m\n").unwrap();
        sup.0.join(".git/modules/m")
    } else {
        sub.join(".git")
    };
    (sup, sub_git)
}

/// Vesper's answer 0, item 7 and 8.7: an absorbed submodule's `hooks` (`.git/modules/m/hooks`) is
/// inside the superproject's Git directory, not its `hooks`: a link there, or directly inside a
/// real one, still refuses the superproject in all three selections. A read of the submodule
/// itself, whose own Git directory that is, answers. A submodule whose Git directory is walked by
/// itself (embedded, `m/.git`, looked at by a working-tree read only) gets its own exception:
/// answered in all three selections.
#[test]
fn an_absorbed_submodules_hook_link_stays_refused_and_a_walked_one_has_its_own() {
    for position in [Position::AtHooks, Position::InHooks] {
        let (sup, sub_git) = with_submodule(&format!("a-abs-{position:?}"), true);
        position.link(&sub_git, Path::new("/"));
        refused_with(
            &sup.0,
            &sup.0,
            &format!("absorbed, {position:?}"),
            &link_refusal(&sup.0),
        );
        // (the submodule has one commit: its working tree and its index)
        for selection in ["working_tree", "staged"] {
            call(
                &allowing(&[&sup.0]),
                &json!({"repo": sup.0.join("m"), "selection": selection}),
            )
            .unwrap_or_else(|e| {
                panic!(
                    "the absorbed submodule itself, {position:?}, {selection}: {}",
                    e.message
                )
            });
        }
        let (sup, sub_git) = with_submodule(&format!("a-emb-{position:?}"), false);
        position.link(&sub_git, Path::new("/"));
        std::fs::write(sup.0.join("m/f.txt"), "g\n").unwrap();
        answers(&sup.0, &sup.0, &format!("embedded, {position:?}"));
        std::os::unix::fs::symlink("/", sub_git.join("objects/info/x")).unwrap();
        let refused = call(
            &allowing(&[&sup.0]),
            &json!({"repo": sup.0, "selection": "working_tree"}),
        )
        .unwrap_err();
        assert_eq!(
            refused.message,
            submodule_refusal(&sup.0),
            "embedded, {position:?}, a link in its objects"
        );
    }
}

/// Vesper's answer 0, 8.4 (with her H1 form and the reviewer's form 2 kept in
/// `review_change.rs`, `a_submodule_git_directory_under_hooks_is_walked`, and X1 in
/// `links_inside_the_git_directory_to_another_repository_are_refused`): a submodule's Git
/// directory under the superproject's real `hooks` is walked by itself although the
/// superproject's walk covers its path (`starts_with`): one at `.git/hooks/sub-git` holding a
/// `reftable/tables.list` refuses the working-tree read (the superproject's own reads answer);
/// one that IS `.git/hooks`, whose links directly inside (its `objects`, `refs`) the
/// superproject's walk tolerated as hook entries, refuses the working-tree read with its
/// `objects` a link (the canonical equality guard; with real directories, the control, it is
/// answered).
#[test]
fn a_submodule_git_directory_at_or_under_hooks_is_walked_by_itself() {
    let away = two_commits("u-away");
    // (the reftable member)
    let (sup, sub_git) = with_submodule("u-table", false);
    let moved = sup.0.join(".git/hooks/sub-git");
    std::fs::create_dir_all(sup.0.join(".git/hooks")).unwrap();
    std::fs::rename(&sub_git, &moved).unwrap();
    std::fs::write(sup.0.join("m/.git"), "gitdir: ../.git/hooks/sub-git\n").unwrap();
    std::fs::write(sup.0.join("m/f.txt"), "g\n").unwrap();
    answers(
        &sup.0,
        &sup.0,
        "(control) a submodule Git directory at hooks/sub-git",
    );
    std::fs::create_dir_all(moved.join("reftable")).unwrap();
    std::fs::write(moved.join("reftable/tables.list"), "").unwrap();
    let engine = allowing(&[&sup.0]);
    let refused = call(
        &engine,
        &json!({"repo": sup.0, "selection": "working_tree"}),
    )
    .unwrap_err();
    assert_eq!(
        refused.message,
        submodule_refusal(&sup.0),
        "reftable under hooks"
    );
    call(&engine, &json!({"repo": sup.0, "selection": "staged"}))
        .unwrap_or_else(|e| panic!("reftable under hooks, staged: {}", e.message));
    // (the submodule's Git directory is the superproject's `hooks`)
    for link in [false, true] {
        let (sup, sub_git) = with_submodule(&format!("u-is-{link}"), false);
        let hooks = sup.0.join(".git/hooks");
        let _ = std::fs::remove_dir_all(&hooks);
        std::fs::rename(&sub_git, &hooks).unwrap();
        std::fs::write(sup.0.join("m/.git"), "gitdir: ../.git/hooks\n").unwrap();
        std::fs::write(sup.0.join("m/f.txt"), "g\n").unwrap();
        if link {
            std::fs::remove_dir_all(hooks.join("objects")).unwrap();
            std::os::unix::fs::symlink(away.0.join(".git/objects"), hooks.join("objects")).unwrap();
        }
        let engine = allowing(&[&sup.0]);
        let answer = call(
            &engine,
            &json!({"repo": sup.0, "selection": "working_tree"}),
        );
        if link {
            assert_eq!(
                answer.unwrap_err().message,
                submodule_refusal(&sup.0),
                "a submodule Git directory that is hooks, its objects a link"
            );
        } else {
            answer.unwrap_or_else(|e| {
                panic!(
                    "(control) a submodule Git directory that is hooks: {}",
                    e.message
                )
            });
        }
    }
}
