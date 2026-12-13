//! Lane C2.9 of 0.11.3 (register KI-033): `review.change` answers a repository whose Git or common
//! directory `D` holds a symbolic link at `D/hooks`, or directly inside a real `D/hooks`, as 0.11.1
//! answered it and 0.11.2 refused it. The link is accepted and not followed: the server's
//! directory walk skips its target (Git can still read a file the configuration names through it,
//! `SECURITY.md` L2a). DDF sets `core.hooksPath=/dev/null` on its Git commands; the canaries here
//! are hook files in a hooks directory. Every other link, FIFO or device under `D` still refuses. The conditions are Vesper's answers 0 and 1 (the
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
    // (a real `hooks` whatever Git's templates hold)
    std::fs::create_dir_all(dir.0.join(".git/hooks")).unwrap();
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
/// of the answer. A hook file outside, in the directory a link at `hooks` leads to, does not run
/// while a stat-dirty working-tree read refreshes the index (a hook the configuration defines is
/// not what this member puts: register KI-429). Whether the target is touched at all is shown outside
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
#[expect(
    clippy::too_many_lines,
    reason = "the three layouts of Vesper's 8.3, each with its control"
)]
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
    .expect_err("a submodule Git directory under hooks with reftable/tables.list was answered");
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

/// Vesper's sentence (answer 1 §2) for a Git or common directory named through a link the look
/// tolerates only as a hook entry.
fn spelling_refusal(sent: &Path) -> String {
    format!(
        "repo {}: a Git or common directory is named through a symbolic link tolerated only as a hook entry, so this server refuses the repository.",
        sent.display()
    )
}

/// Move everything of the Git directory `git_dir` but `HEAD`, `index` and `hooks` into its
/// directory `c` (the layout of X1): `c` is then a common directory `commondir` can name.
fn common_in(git_dir: &Path, c: &str) -> PathBuf {
    let common = git_dir.join(c);
    std::fs::create_dir_all(&common).unwrap();
    for entry in std::fs::read_dir(git_dir).unwrap().filter_map(Result::ok) {
        let name = entry.file_name();
        if !["HEAD", "index", "hooks", c].contains(&name.to_str().unwrap()) {
            std::fs::rename(entry.path(), common.join(&name)).unwrap();
        }
    }
    common
}

/// Vesper's answers 0 item 3 and 8.1 (second half), 8.2, and 1 §2: the top level's `.git` file
/// and its Git directory's `commondir`, each spelled through a link the look tolerates (the Git
/// directory's `hooks` itself a link, or a link directly inside its real `hooks`; directly, and
/// with `..` after the link, whose final directory is the very one the plain spelling names),
/// refuse all three selections with her sentence. The controls, answered: the plain spellings,
/// and the same spellings through a real `hooks` directory (`hooks/..`, `hooks/sub/..`).
#[test]
fn a_top_level_spelling_through_a_tolerated_hook_link_is_refused() {
    // (the `.git` file)
    let gitfile = |name: &str, spelled: &str, layout: &dyn Fn(&Path)| -> Dir {
        let r = two_commits(name);
        std::fs::rename(r.0.join(".git"), r.0.join("real.git")).unwrap();
        layout(&r.0.join("real.git"));
        std::fs::write(r.0.join(".git"), format!("gitdir: {spelled}\n")).unwrap();
        r
    };
    let r = gitfile("s-plain", "real.git", &|_| {});
    answers(&r.0, &r.0, "(control) gitdir: real.git");
    let r = gitfile("s-real-hooks", "real.git/hooks/sub/../..", &|g| {
        std::fs::create_dir_all(g.join("hooks/sub")).unwrap();
    });
    answers(&r.0, &r.0, "(control) gitdir through a real hooks");
    let r = gitfile("s-at", "real.git/hooks", &|g| {
        std::fs::remove_dir_all(g.join("hooks")).unwrap();
        std::os::unix::fs::symlink(g, g.join("hooks")).unwrap();
    });
    refused_with(
        &r.0,
        &r.0,
        "gitdir: real.git/hooks, a link to it",
        &spelling_refusal(&r.0),
    );
    let r = gitfile("s-in", "real.git/hooks/x/..", &|g| {
        std::os::unix::fs::symlink(g.join("objects"), g.join("hooks/x")).unwrap();
    });
    refused_with(
        &r.0,
        &r.0,
        "gitdir: real.git/hooks/x/.., x a link",
        &spelling_refusal(&r.0),
    );
    // (`commondir`)
    let common = |name: &str, spelled: &str, layout: &dyn Fn(&Path, &Path)| -> Dir {
        let r = two_commits(name);
        let git_dir = r.0.join(".git");
        let c = common_in(&git_dir, "c");
        layout(&git_dir, &c);
        std::fs::write(git_dir.join("commondir"), format!("{spelled}\n")).unwrap();
        r
    };
    let r = common("s-c-plain", "c", &|_, _| {});
    answers(&r.0, &r.0, "(control) commondir c");
    let r = common("s-c-real", "hooks/../c", &|_, _| {});
    answers(&r.0, &r.0, "(control) commondir through a real hooks");
    let r = common("s-c-at", "hooks", &|g, c| {
        std::fs::remove_dir_all(g.join("hooks")).unwrap();
        std::os::unix::fs::symlink(c, g.join("hooks")).unwrap();
    });
    refused_with(
        &r.0,
        &r.0,
        "commondir hooks, a link to c",
        &spelling_refusal(&r.0),
    );
    let r = common("s-c-in", "hooks/x/..", &|g, c| {
        std::os::unix::fs::symlink(c.join("objects"), g.join("hooks/x")).unwrap();
    });
    refused_with(
        &r.0,
        &r.0,
        "commondir hooks/x/.., x a link",
        &spelling_refusal(&r.0),
    );
}

/// An embedded submodule `name` of `sup` (one commit), its Git directory moved to `sup/<gd>` and
/// its `.git` a file that names it with `spelled`.
fn moved_submodule(sup: &Path, name: &str, gd: &str, spelled: &str) -> PathBuf {
    let sub = sup.join(name);
    std::fs::create_dir(&sub).unwrap();
    git(&sub, &["init", "-q"]);
    std::fs::create_dir_all(sub.join(".git/hooks")).unwrap();
    std::fs::write(sub.join("f.txt"), "f\n").unwrap();
    git(&sub, &["add", "f.txt"]);
    git(&sub, &["commit", "-qm", name]);
    git(sup, &["-c", "advice.addEmbeddedRepo=false", "add", name]);
    git(sup, &["commit", "-qm", name]);
    std::fs::rename(sub.join(".git"), sup.join(gd)).unwrap();
    std::fs::write(sub.join(".git"), format!("gitdir: {spelled}\n")).unwrap();
    std::fs::write(sub.join("f.txt"), "g\n").unwrap();
    sup.join(gd)
}

/// The working-tree read of `sup`: answered, or refused with `sentence`.
fn working_tree(sup: &Path, what: &str, sentence: Option<&str>) {
    let answer = call(
        &allowing(&[sup]),
        &json!({"repo": sup, "selection": "working_tree"}),
    );
    match sentence {
        None => drop(answer.unwrap_or_else(|e| panic!("{what}: refused: {}", e.message))),
        Some(sentence) => assert_eq!(
            answer
                .err()
                .unwrap_or_else(|| panic!("{what}: answered"))
                .message,
            sentence,
            "{what}"
        ),
    }
}

/// Vesper's answers 0, 8.2, and 1 §2: a submodule's `gitdir:` and its `commondir`, each spelled
/// through a link the look tolerates (in the superproject's `hooks` for `gitdir:`, in the
/// submodule's own for `commondir`; directly, and with `..` after the link), refuse the
/// working-tree read with her sentence before the coverage decision; the staged read, which
/// reads none of it, is answered. The controls, answered: the plain spellings, and the spelling
/// through a real `hooks` directory.
#[test]
fn a_submodule_spelling_through_a_tolerated_hook_link_is_refused() {
    let case = |name: &str, spelled: &str, layout: &dyn Fn(&Path, &Path), refused: bool| {
        let sup = two_commits(name);
        let gd = moved_submodule(&sup.0, "m", "gd", spelled);
        layout(&sup.0, &gd);
        let sentence = spelling_refusal(&sup.0);
        working_tree(&sup.0, name, refused.then_some(sentence.as_str()));
        call(
            &allowing(&[&sup.0]),
            &json!({"repo": sup.0, "selection": "staged"}),
        )
        .unwrap_or_else(|e| panic!("{name}: staged refused: {}", e.message));
    };
    case("sm-plain", "../gd", &|_, _| {}, false);
    case("sm-real-hooks", "../.git/hooks/../../gd", &|_, _| {}, false);
    case(
        "sm-at",
        "../.git/hooks",
        &|sup, gd| {
            std::fs::remove_dir_all(sup.join(".git/hooks")).unwrap();
            std::os::unix::fs::symlink(gd, sup.join(".git/hooks")).unwrap();
        },
        true,
    );
    case(
        "sm-in",
        "../.git/hooks/x",
        &|sup, gd| std::os::unix::fs::symlink(gd, sup.join(".git/hooks/x")).unwrap(),
        true,
    );
    case(
        "sm-in-up",
        "../.git/hooks/x/..",
        &|sup, gd| {
            std::os::unix::fs::symlink(gd.join("objects"), sup.join(".git/hooks/x")).unwrap();
        },
        true,
    );
    // (its `commondir`)
    let with_common = |spelled: &'static str, link: Option<&'static str>| {
        move |_: &Path, gd: &Path| {
            let c = common_in(gd, "c");
            if let Some(at) = link {
                let to = if at == "hooks" {
                    c.clone()
                } else {
                    c.join("objects")
                };
                if at == "hooks" {
                    std::fs::remove_dir_all(gd.join("hooks")).unwrap();
                }
                std::os::unix::fs::symlink(to, gd.join(at)).unwrap();
            }
            std::fs::write(gd.join("commondir"), format!("{spelled}\n")).unwrap();
        }
    };
    case("smc-plain", "../gd", &with_common("c", None), false);
    case("smc-real", "../gd", &with_common("hooks/../c", None), false);
    case(
        "smc-at",
        "../gd",
        &with_common("hooks", Some("hooks")),
        true,
    );
    case(
        "smc-in-up",
        "../gd",
        &with_common("hooks/x/..", Some("hooks/x")),
        true,
    );
}

/// Vesper's answer 1 §6: a submodule's spelling that goes through a link tolerated in the
/// `hooks` of a home learned only from a later submodule (`a`'s `gitdir:` names `gdb/hooks/x/..`,
/// `x` a link into `a`'s own Git directory `gda`; `gdb` is `b`'s Git directory, named by `b`'s
/// `.git`, which the index lists after `a`) is refused by the second pass, before any walk.
#[test]
fn a_spelling_through_a_hook_link_of_a_later_submodule_is_refused_by_the_second_pass() {
    let sup = two_commits("two-pass");
    let gda = moved_submodule(&sup.0, "a", "gda", "../gdb/hooks/x/..");
    let gdb = moved_submodule(&sup.0, "b", "gdb", "../gdb");
    std::fs::create_dir_all(gdb.join("hooks")).unwrap();
    std::os::unix::fs::symlink(gda.join("objects"), gdb.join("hooks/x")).unwrap();
    working_tree(
        &sup.0,
        "a's gitdir: through b's hook link",
        Some(&spelling_refusal(&sup.0)),
    );
    // (the control: `a`'s plain spelling, the link still in `b`'s hooks)
    std::fs::write(sup.0.join("a/.git"), "gitdir: ../gda\n").unwrap();
    working_tree(&sup.0, "(control) a's plain gitdir:", None);
}

/// A nested repository's Git directory for the members below: `git init` at `at`, its `.git`
/// moved to `gd`, and the directory `at` removed.
fn nested_git_dir_at(at: &Path, gd: &Path) {
    std::fs::create_dir_all(at).unwrap();
    git(at, &["init", "-q"]);
    std::fs::rename(at.join(".git"), gd).unwrap();
    std::fs::remove_dir_all(at).unwrap();
}

/// Vesper's answer 1 §4: an untracked directory `u` whose `.git` file names a nested repository's
/// Git directory through a link tolerated in the superproject's `hooks` (directly inside a real
/// `hooks`; with `..` after it; `hooks` itself a link) refuses the working-tree read with
/// untracked files with her sentence, before the nested directory's `HEAD`, `objects` or `refs`
/// are looked at; without untracked files it is answered. The control: the nested Git directory
/// inside a real `hooks` (`.git/hooks/ngd`), named through it, is answered with untracked files.
#[test]
fn a_nested_spelling_through_a_tolerated_hook_link_is_refused() {
    let ask = |r: &Path, untracked: bool| {
        call(
            &allowing(&[r]),
            &json!({"repo": r, "selection": "working_tree", "include_untracked": untracked}),
        )
    };
    let case = |name: &str, spelled: &str, layout: &dyn Fn(&Path), refused: bool| {
        let r = two_commits(name);
        layout(&r.0);
        std::fs::create_dir(r.0.join("u")).unwrap();
        std::fs::write(r.0.join("u/.git"), format!("gitdir: {spelled}\n")).unwrap();
        ask(&r.0, false).unwrap_or_else(|e| panic!("{name}: without untracked: {}", e.message));
        let answer = ask(&r.0, true);
        if refused {
            assert_eq!(
                answer
                    .err()
                    .unwrap_or_else(|| panic!("{name}: answered"))
                    .message,
                spelling_refusal(&r.0),
                "{name}"
            );
        } else {
            answer.unwrap_or_else(|e| panic!("{name}: refused: {}", e.message));
        }
    };
    case(
        "n-real",
        "../.git/hooks/ngd",
        &|r| nested_git_dir_at(&r.join("made"), &r.join(".git/hooks/ngd")),
        false,
    );
    case(
        "n-in",
        "../.git/hooks/x",
        &|r| {
            nested_git_dir_at(&r.join("made"), &r.join("ngd"));
            std::os::unix::fs::symlink(r.join("ngd"), r.join(".git/hooks/x")).unwrap();
        },
        true,
    );
    case(
        "n-in-up",
        "../.git/hooks/x/..",
        &|r| {
            nested_git_dir_at(&r.join("made"), &r.join("ngd"));
            std::os::unix::fs::symlink(r.join("ngd/objects"), r.join(".git/hooks/x")).unwrap();
        },
        true,
    );
    case(
        "n-at",
        "../.git/hooks/ngd",
        &|r| {
            std::fs::create_dir(r.join("holder")).unwrap();
            nested_git_dir_at(&r.join("made"), &r.join("holder/ngd"));
            std::fs::remove_dir_all(r.join(".git/hooks")).unwrap();
            std::os::unix::fs::symlink(r.join("holder"), r.join(".git/hooks")).unwrap();
        },
        true,
    );
}

/// Vesper's answer 0, item 6 (L2a restated): a repository's configuration can name a file through
/// a tolerated hook link (`core.attributesFile` at `.git/hooks/x`, `x` a link to a FIFO outside
/// the roots with no writer); Git follows it, and the read is held until the Git time limit and
/// ends in its fixed words. The tolerance is not an attestation of the target: the target is read
/// by Git as L2a states.
#[test]
fn a_file_the_configuration_names_through_a_tolerated_link_is_read_by_git_as_l2a_states() {
    let r = two_commits("l2a-fifo");
    let away = outside("l2a-fifo");
    mkfifo(&away.0.join("fifo"));
    let link = Position::InHooks.link(&r.0.join(".git"), &away.0.join("fifo"));
    git(
        &r.0,
        &["config", "core.attributesFile", link.to_str().unwrap()],
    );
    let repo = r.0.clone();
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(call(
            &allowing(&[&repo]),
            &json!({"repo": repo, "selection": "staged"}),
        ));
    });
    let answer = receive
        .recv_timeout(std::time::Duration::from_secs(120))
        .expect("no answer within 120 s");
    let error = answer.expect_err("a read through a FIFO the configuration names was answered");
    assert!(
        error
            .message
            .contains("did not finish within the 30000 ms Git time limit"),
        "{}",
        error.message
    );
}

/// Vesper's answer 0, item 3 (the canonical equality guard: "`<D>/hooks` may not itself be any Git
/// or common directory used by the read"): a Git directory whose `commondir` names its own `hooks`
/// gets no exception there. The common directory's `objects` moved outside the roots and named by
/// a link directly inside that `hooks` refuses with the link sentence in all three selections (Git
/// would read the objects through it); the control, the same layout with a real `objects`, is
/// answered.
#[test]
fn a_hooks_entry_that_is_the_common_directory_has_no_exception() {
    let r = two_commits("w-common-hooks");
    let git_dir = r.0.join(".git");
    let common = git_dir.join("hooks");
    std::fs::create_dir_all(&common).unwrap();
    for entry in std::fs::read_dir(&git_dir).unwrap().filter_map(Result::ok) {
        let name = entry.file_name();
        if !["HEAD", "index", "hooks"].contains(&name.to_str().unwrap()) {
            std::fs::rename(entry.path(), common.join(&name)).unwrap();
        }
    }
    std::fs::write(git_dir.join("commondir"), "hooks\n").unwrap();
    answers(&r.0, &r.0, "(control) commondir hooks");
    let away = outside("w-common-hooks");
    std::fs::rename(common.join("objects"), away.0.join("objects")).unwrap();
    std::os::unix::fs::symlink(away.0.join("objects"), common.join("objects")).unwrap();
    refused_with(
        &r.0,
        &r.0,
        "commondir hooks, its objects a link directly inside that hooks",
        &link_refusal(&r.0),
    );
}

/// Vesper's answer 0, item 3 ("refuse whenever the kernel/system reading and Git's reading cannot
/// be shown to agree"): the top level's `.git` file and `commondir` are now read back by this
/// server before the walk, as a submodule's have been since C2.8. A `commondir` that Git reads and
/// the system cannot (`c/config/..`: Git strips `config/..` by its text; the kernel refuses a
/// file's `..`), or a `commondir` or `.git` file this server does not read whole (a NUL byte: Git
/// reads the name before it), refuses all three selections with the look's sentence. The lane's
/// base answered all three (`probes/top_unagreed.py`, `logs/top-unagreed-base.log` in the lane's
/// directory). The controls, `c` and `gitdir: real.git`, are answered.
#[test]
fn a_top_level_spelling_the_system_does_not_read_as_git_does_is_refused() {
    let case = |name: &str, spelled: &[u8]| -> Dir {
        let r = two_commits(name);
        let git_dir = r.0.join(".git");
        common_in(&git_dir, "c");
        let mut text = spelled.to_vec();
        text.push(b'\n');
        std::fs::write(git_dir.join("commondir"), text).unwrap();
        r
    };
    let r = case("u-plain", b"c");
    answers(&r.0, &r.0, "(control) commondir c");
    let unlooked = |sent: &Path| {
        format!(
            "repo {}: the repository's Git directory could not be looked through within this server's bounds (its entries, their depth, the time limit, or an entry that cannot be read)",
            sent.display()
        )
    };
    for (name, spelled) in [
        ("u-file-up", &b"c/config/.."[..]),
        ("u-nul", &b"c\0junk"[..]),
    ] {
        let r = case(name, spelled);
        // (the refusal is asserted here, in the member's body: ruling 3 of lane C2.9, Vesper's row 1)
        for (n, answer) in every_selection(&r.0, &r.0).into_iter().enumerate() {
            assert!(answer.is_err(), "{name}: selection {n} was answered");
            let error = answer.unwrap_err();
            assert_eq!(
                (error.code, error.message.as_str()),
                (INVALID_PARAMS, unlooked(&r.0).as_str()),
                "{name}: selection {n}"
            );
        }
    }
    let gitfile = |name: &str, spelled: &[u8]| -> Dir {
        let r = two_commits(name);
        std::fs::rename(r.0.join(".git"), r.0.join("real.git")).unwrap();
        let mut text = b"gitdir: ".to_vec();
        text.extend_from_slice(spelled);
        text.push(b'\n');
        std::fs::write(r.0.join(".git"), text).unwrap();
        r
    };
    let r = gitfile("u-g-plain", b"real.git");
    answers(&r.0, &r.0, "(control) gitdir: real.git");
    let r = gitfile("u-g-nul", b"real.git\0junk");
    refused_with(&r.0, &r.0, "u-g-nul", &unlooked(&r.0));
}
