//! What stands at the places a repository names, asked of the file system with "not there" told
//! from "could not be looked at" (package NOANS of 0.11.2, register KI-489).
//!
//! `Path::is_dir` and `Path::exists` answer `false` for both, and `git worktree list` leaves out a
//! working tree whose entry under `<common>/worktrees` it cannot read, and succeeds. Nothing here
//! starts a program, writes, or removes an entry.

use crate::GitAcquireError;
use std::ffi::OsString;
use std::io::{ErrorKind, Read as _};
use std::path::{Path, PathBuf};

/// The most entries of `<common>/worktrees` that are read.
const TREES: usize = 1024;

/// The most bytes of an entry's `gitdir` file that are read: one path.
const GITDIR: u64 = 16 * 1024;

/// What a look at a path found.
#[derive(Debug)]
pub enum Presence {
    /// It is there.
    There,
    /// The file system says that it is not: no entry of that name, or something else in its place.
    NotFound,
    /// The look failed otherwise: this says neither.
    Unavailable(std::io::Error),
}

impl Presence {
    fn of(looked: std::io::Result<bool>) -> Self {
        match looked {
            Ok(true) => Self::There,
            Ok(false) => Self::NotFound,
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
            {
                Self::NotFound
            }
            Err(error) => Self::Unavailable(error),
        }
    }
}

/// Whether a directory is at `path` (a symbolic link is followed).
#[must_use]
pub fn directory_at(path: &Path) -> Presence {
    Presence::of(std::fs::metadata(path).map(|found| found.is_dir()))
}

/// Whether the working tree registered at `tree` is there: a directory that holds a `.git`.
fn tree_at(tree: &Path) -> Presence {
    match directory_at(tree) {
        Presence::There => Presence::of(std::fs::symlink_metadata(tree.join(".git")).map(|_| true)),
        other => other,
    }
}

/// One linked working tree as the repository registers it.
#[derive(Debug)]
pub struct RegisteredTree {
    /// Its entry, `<common>/worktrees/<id>`.
    pub admin: PathBuf,
    /// Its registered path.
    pub path: PathBuf,
    /// What is there.
    pub place: Presence,
}

/// The linked working trees a repository registers, from its own files.
#[derive(Debug, Default)]
pub struct TreeInventory {
    /// The entries whose registration was read.
    pub trees: Vec<RegisteredTree>,
    /// The names of the entries whose registration could not be read, or is empty or damaged.
    pub unresolved: Vec<OsString>,
}

impl TreeInventory {
    /// Whether every entry was read and Git lists as many linked working trees as there are
    /// entries (`listed`, without the main one). A tree added or removed between the two readings
    /// gives `false` too.
    #[must_use]
    pub fn agrees_with(&self, listed: usize) -> bool {
        self.unresolved.is_empty() && self.trees.len() == listed
    }

    /// Whether every registered working tree was found at its place.
    #[must_use]
    pub fn all_there(&self) -> bool {
        self.unresolved.is_empty()
            && self
                .trees
                .iter()
                .all(|tree| matches!(tree.place, Presence::There))
    }
}

/// Read what the repository with the common directory `common` registers under `worktrees`. No
/// such directory is no linked working tree. Something there that is not a directory is no entry,
/// as Git makes none; a link that leads nowhere is one that cannot be read.
///
/// # Errors
/// [`GitAcquireError::NoAnswer`] where the directory cannot be listed or has more than 1,024
/// entries.
pub fn registered_trees(common: &Path) -> Result<TreeInventory, GitAcquireError> {
    let no_answer = |detail: &'static str| GitAcquireError::NoAnswer {
        command: "git worktree list",
        detail,
    };
    let unlisted = "the registrations of the linked working trees could not be listed";
    let entries = match std::fs::read_dir(common.join("worktrees")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(TreeInventory::default()),
        Err(_) => return Err(no_answer(unlisted)),
    };
    let mut found = TreeInventory::default();
    for (at, entry) in entries.enumerate() {
        if at >= TREES {
            return Err(no_answer(
                "more linked working trees are registered than DDF reads",
            ));
        }
        let entry = entry.map_err(|_| no_answer(unlisted))?;
        let admin = entry.path();
        // (Git passes over a name that begins with a dot)
        if entry.file_name().as_encoded_bytes().starts_with(b".")
            || std::fs::metadata(&admin).is_ok_and(|entry| !entry.is_dir())
        {
            continue;
        }
        match registered_path(&admin) {
            Some(path) => found.trees.push(RegisteredTree {
                place: tree_at(&path),
                admin,
                path,
            }),
            None => found.unresolved.push(entry.file_name()),
        }
    }
    Ok(found)
}

/// The working tree that the entry `admin` registers: its `gitdir` file names the tree's `.git`,
/// by an absolute path or by one from the entry.
fn registered_path(admin: &Path) -> Option<PathBuf> {
    let named = admin.join("gitdir");
    // (only a regular file is opened: a FIFO would hold the caller)
    if !std::fs::metadata(&named).ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    let mut file = std::fs::File::open(&named).ok()?.take(GITDIR + 1);
    file.read_to_end(&mut bytes).ok()?;
    while bytes.last().is_some_and(u8::is_ascii_whitespace) {
        bytes.pop();
    }
    if bytes.is_empty() || bytes.len() as u64 > GITDIR || bytes.contains(&0) {
        return None;
    }
    let git = admin.join(crate::git_acquire::path_from_bytes(bytes));
    if git.file_name()? != ".git" {
        return None;
    }
    git.parent().map(Path::to_path_buf)
}

/// A `.git` that Git passed over on its way up to the repository it found, or to none.
#[derive(Debug)]
pub enum PassedOver {
    /// An empty directory, not a link: a sandbox puts one there for a moment, and it names no
    /// repository. Whether a repository stood there before is for the caller to know.
    Placeholder(PathBuf),
    /// Something is there that Git did not take for a repository.
    Damaged(PathBuf),
    /// Whether something is there could not be looked at.
    Unavailable(PathBuf, std::io::Error),
}

/// Each `.git` in `from` and the directories above it that Git looked at before it settled on the
/// top level `top`, or found no repository (`None`), the nearest first. Git gives the same answer
/// for a directory with a damaged `.git` as for one with none, and goes on to the repository around
/// it.
///
/// The look ends where Git's does: at `top`, before a directory in `ceilings`
/// (`GIT_CEILING_DIRECTORIES`; `from` itself is always looked at), and at the boundary of a file
/// system unless `across` (`GIT_DISCOVERY_ACROSS_FILESYSTEM`). A repository above such an end is not
/// one that was passed over.
///
/// # Errors
/// `from`, or a directory above it, cannot be looked at.
pub fn passed_over(
    from: &Path,
    top: Option<&Path>,
    ceilings: &[PathBuf],
    across: bool,
) -> std::io::Result<Vec<PassedOver>> {
    use std::os::unix::fs::MetadataExt as _;
    // (Git goes up from the directory it is in, which has no link in its name)
    let from = std::fs::canonicalize(from)?;
    let top = top.map(std::fs::canonicalize).transpose()?;
    let device = std::fs::metadata(&from)?.dev();
    let mut found = Vec::new();
    for dir in from.ancestors() {
        if top.as_deref() == Some(dir) {
            break;
        }
        if dir != from
            && (ceilings.iter().any(|ceiling| ceiling == dir)
                || (!across && std::fs::metadata(dir)?.dev() != device))
        {
            break;
        }
        let git = dir.join(".git");
        match std::fs::symlink_metadata(&git) {
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => found.push(PassedOver::Unavailable(git, error)),
            Ok(entry) if entry.is_dir() => found.push(match is_empty(&git) {
                Ok(true) => PassedOver::Placeholder(git),
                Ok(false) => PassedOver::Damaged(git),
                Err(error) => PassedOver::Unavailable(git, error),
            }),
            Ok(_) => found.push(PassedOver::Damaged(git)),
        }
    }
    Ok(found)
}

fn is_empty(dir: &Path) -> std::io::Result<bool> {
    std::fs::read_dir(dir)?
        .next()
        .transpose()
        .map(|entry| entry.is_none())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use deep_diff_forge_testkit::Scratch;
    use std::os::unix::fs::PermissionsExt as _;

    /// `probe` while `path` has no permission bit.
    fn shut<T>(path: &Path, probe: impl FnOnce() -> T) -> T {
        let before = std::fs::metadata(path).unwrap().permissions();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let found = probe();
        std::fs::set_permissions(path, before).unwrap();
        found
    }

    #[test]
    fn a_directory_that_cannot_be_looked_at_is_not_one_that_is_not_there() {
        let scratch = Scratch::new("places-directory");
        let dir = scratch.join("outer/inner");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(scratch.join("file"), "x").unwrap();
        assert!(matches!(directory_at(&dir), Presence::There));
        for none in ["outer/none", "file", "file/below"] {
            let found = directory_at(&scratch.join(none));
            assert!(matches!(found, Presence::NotFound), "{none}: {found:?}");
        }
        let found = shut(&scratch.join("outer"), || directory_at(&dir));
        assert!(matches!(found, Presence::Unavailable(_)), "{found:?}");
    }

    /// `<common>/worktrees` with the entry `one`, whose tree is there.
    fn registered(name: &str) -> (Scratch, PathBuf, PathBuf) {
        let scratch = Scratch::new(name);
        let (common, tree) = (scratch.join("common"), scratch.join("trees/one"));
        std::fs::create_dir_all(common.join("worktrees/one")).unwrap();
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::write(tree.join(".git"), "gitdir: x\n").unwrap();
        let line = format!("{}\n", tree.join(".git").display());
        std::fs::write(common.join("worktrees/one/gitdir"), line).unwrap();
        (scratch, common, tree)
    }

    #[test]
    fn a_registration_that_cannot_be_read_is_named_and_not_left_out() {
        let (scratch, common, tree) = registered("places-registered");
        let seen = || registered_trees(&common).unwrap();
        let entry = common.join("worktrees/one");
        assert!(seen().agrees_with(1) && seen().all_there());
        assert_eq!(
            (&seen().trees[0].path, &seen().trees[0].admin),
            (&tree, &entry)
        );
        assert!(!seen().agrees_with(0) && !seen().agrees_with(2));
        // what is no entry of Git's
        std::fs::write(common.join("worktrees/stray"), "x").unwrap();
        std::fs::create_dir(common.join("worktrees/.hidden")).unwrap();
        assert!(seen().agrees_with(1));

        let unresolved = |what: &str, found: &TreeInventory| {
            assert_eq!(found.unresolved, ["one"], "{what}: {found:?}");
            assert!(!found.agrees_with(0) && !found.agrees_with(1) && !found.all_there());
        };
        let gitdir = entry.join("gitdir");
        unresolved("the entry", &shut(&entry, seen));
        unresolved("its file", &shut(&gitdir, seen));
        let line = std::fs::read(&gitdir).unwrap();
        for damaged in ["", "\n", "/no/such/place\n", "/a\0/.git\n"] {
            std::fs::write(&gitdir, damaged).unwrap();
            unresolved(damaged, &seen());
        }
        // (cut at the bound it would name another tree: `/aa…/.git`)
        let long = format!("/{}/.git/more/.git\n", "a".repeat(16 * 1024 - 5));
        std::fs::write(&gitdir, long).unwrap();
        unresolved("a path past the bound", &seen());
        std::fs::remove_file(&gitdir).unwrap();
        unresolved("no file", &seen());
        // a path from the entry, as `worktree.useRelativePaths` writes it
        std::fs::write(&gitdir, "../../../trees/one/.git\n").unwrap();
        assert!(seen().agrees_with(1) && seen().all_there());
        std::fs::write(&gitdir, line).unwrap();

        // the list itself
        assert!(shut(&common.join("worktrees"), || registered_trees(&common)).is_err());
        let broken = common.join("worktrees/link");
        std::os::unix::fs::symlink(scratch.join("none"), &broken).unwrap();
        assert_eq!(seen().unresolved, ["link"]);
        std::fs::remove_file(&broken).unwrap();
        assert!(
            registered_trees(&scratch.join("none"))
                .unwrap()
                .agrees_with(0)
        );
    }

    #[test]
    fn a_tree_that_cannot_be_looked_at_is_not_a_removed_one() {
        let (scratch, common, tree) = registered("places-tree");
        let place = || registered_trees(&common).unwrap().trees.remove(0).place;
        for hidden in [scratch.join("trees"), tree.clone()] {
            let found = shut(&hidden, place);
            assert!(matches!(found, Presence::Unavailable(_)), "{found:?}");
        }
        // another directory at its path, and then nothing
        std::fs::remove_file(tree.join(".git")).unwrap();
        assert!(matches!(place(), Presence::NotFound));
        std::fs::remove_dir(&tree).unwrap();
        assert!(matches!(place(), Presence::NotFound));
        let gone = registered_trees(&common).unwrap();
        assert!(gone.agrees_with(1) && !gone.all_there());
    }

    #[test]
    fn more_registrations_than_are_read_are_no_answer() {
        let scratch = Scratch::new("places-many");
        let trees = scratch.join("worktrees");
        for at in 0..TREES {
            std::fs::create_dir_all(trees.join(at.to_string())).unwrap();
        }
        let found = registered_trees(scratch.path()).unwrap();
        assert_eq!(found.unresolved.len(), TREES);
        std::fs::create_dir(trees.join("one-more")).unwrap();
        assert!(registered_trees(scratch.path()).is_err());
    }

    /// A file system of its own is not made here: that the look ends at its boundary is held by
    /// the member `a_nested_tree_whose_record_cannot_be_read_is_not_silent_at_a_mount_point` once
    /// the hook calls this.
    #[test]
    fn what_git_passed_over_is_told_apart() {
        let scratch = Scratch::new("places-passed");
        let outer = std::fs::canonicalize(scratch.path()).unwrap().join("outer");
        let inner = outer.join("inner");
        let from = inner.join("sub");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(outer.join(".git/objects")).unwrap();
        let seen = || passed_over(&from, Some(&outer), &[], false).unwrap();
        assert!(seen().is_empty(), "the top's own .git was not passed over");
        let git = inner.join(".git");
        std::fs::create_dir(&git).unwrap();
        assert!(matches!(&seen()[..], [PassedOver::Placeholder(at)] if *at == git));
        let found = shut(&git, seen);
        assert!(matches!(&found[..], [PassedOver::Unavailable(at, _)] if *at == git));
        std::fs::write(git.join("HEAD"), "x").unwrap();
        assert!(matches!(&seen()[..], [PassedOver::Damaged(at)] if *at == git));
        std::fs::remove_dir_all(&git).unwrap();
        // a file, a link to an empty directory, a link that leads nowhere: no placeholder
        std::fs::write(&git, "").unwrap();
        assert!(matches!(&seen()[..], [PassedOver::Damaged(_)]));
        for to in [&from, &scratch.join("none")] {
            std::fs::remove_file(&git).unwrap();
            std::os::unix::fs::symlink(to, &git).unwrap();
            assert!(matches!(&seen()[..], [PassedOver::Damaged(_)]));
        }

        // no repository found: the one around it counts, up to a ceiling, the nearest first
        let ceiling = [outer.clone()];
        let below = passed_over(&from, None, &ceiling, false).unwrap();
        assert!(matches!(&below[..], [PassedOver::Damaged(at)] if *at == git));
        let above = [
            scratch.path().to_path_buf(),
            outer.parent().unwrap().to_path_buf(),
        ];
        let both = passed_over(&from, None, &above, false).unwrap();
        assert!(
            matches!(&both[..], [PassedOver::Damaged(near), PassedOver::Damaged(far)]
                if *near == git && *far == outer.join(".git")),
            "{both:?}"
        );
        // the directory itself is looked at although it is a ceiling
        let own = passed_over(&inner, None, &[inner.clone(), outer.clone()], false).unwrap();
        assert!(matches!(&own[..], [PassedOver::Damaged(_)]));
        assert!(passed_over(&inner.join("none"), None, &above, false).is_err());
    }
}
