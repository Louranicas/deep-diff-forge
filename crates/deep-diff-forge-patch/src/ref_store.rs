//! Whether Git could see everything its refs and reflogs name (package NOANS of 0.11.2, register
//! KI-489).
//!
//! `git for-each-ref` ends with 0 and says nothing when a directory under `refs`, or a table of a
//! reftable store, cannot be read: the refs in it are missing from the listing (measured, Git
//! 2.56.1). `git rev-list --walk-reflogs` does the same for a reflog. So the listing alone does not
//! show that it is whole, and what it could not have seen is looked for here, by opening it. No
//! file's content is read.
//!
//! What this does not see: a change made between this look and Git's; an entry of a reflog that is
//! damaged, or whose commit Git cannot find (Git passes over it without a word); and the file of a
//! single ref that cannot be read, of which Git warns where its listing covers that ref.

use crate::git_acquire::time_left;
use std::io::ErrorKind;
use std::path::Path;
use std::time::Instant;

/// The most entries of the refs' directories that are looked at.
const ENTRIES: usize = 1_000_000;

/// Why a store was not seen whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unseen {
    /// A part of it could not be opened or listed.
    Unreadable,
    /// It has more entries than are looked at.
    Bound,
    /// The time ran out.
    Time,
}

/// Look at every directory under `common/refs`, or at every table of `common/reftable` where there
/// is one, until `deadline`. A name that is gone when it is opened was removed or packed since its
/// directory was listed, before Git's own listing, which comes after this look.
pub(crate) fn refs_seen(common: &Path, deadline: Instant) -> Result<(), Unseen> {
    let mut left = ENTRIES;
    tables_seen(&common.join("reftable"))?;
    let mut waiting = vec![common.join("refs")];
    while let Some(dir) = waiting.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(_) => return Err(Unseen::Unreadable),
        };
        for entry in entries {
            left = left.checked_sub(1).ok_or(Unseen::Bound)?;
            if left.is_multiple_of(1024) && time_left(deadline).is_zero() {
                return Err(Unseen::Time);
            }
            let entry = entry.map_err(|_| Unseen::Unreadable)?;
            // (Git passes over a name that begins with a dot)
            if entry.file_name().as_encoded_bytes().starts_with(b".") {
                continue;
            }
            if is_directory(&entry)? {
                waiting.push(entry.path());
            }
        }
    }
    Ok(())
}

/// Whether Git goes into `entry` as a directory: a link is followed, as Git follows it.
fn is_directory(entry: &std::fs::DirEntry) -> Result<bool, Unseen> {
    let kind = match entry.file_type() {
        Ok(kind) if !kind.is_symlink() => return Ok(kind.is_dir()),
        Ok(_) => std::fs::metadata(entry.path()).map(|found| found.is_dir()),
        Err(error) => Err(error),
    };
    match kind {
        Ok(is_dir) => Ok(is_dir),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err(Unseen::Unreadable),
    }
}

/// Every file of the reftable directory `dir` can be opened; there may be no such directory.
fn tables_seen(dir: &Path) -> Result<(), Unseen> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(Unseen::Unreadable),
    };
    for entry in entries {
        opened(&entry.map_err(|_| Unseen::Unreadable)?.path())?;
    }
    Ok(())
}

/// The file at `path` can be opened, or there is none.
fn opened(path: &Path) -> Result<(), Unseen> {
    match std::fs::metadata(path) {
        // (only a regular file is opened: a FIFO would hold the caller)
        Ok(found) if found.is_file() => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        _ => return Err(Unseen::Unreadable),
    }
    match std::fs::File::open(path) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(_) => Err(Unseen::Unreadable),
    }
}

/// The reflogs of the stash and of every working tree's `HEAD` in the common directory `common` can
/// be opened, or are not there.
pub(crate) fn logs_seen(common: &Path) -> Result<(), Unseen> {
    opened(&common.join("logs/HEAD"))?;
    opened(&common.join("logs/refs/stash"))?;
    let trees = match std::fs::read_dir(common.join("worktrees")) {
        Ok(trees) => trees,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(Unseen::Unreadable),
    };
    for tree in trees {
        let tree = tree.map_err(|_| Unseen::Unreadable)?;
        if is_directory(&tree)? {
            opened(&tree.path().join("logs/HEAD"))?;
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use deep_diff_forge_testkit::Scratch;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::PathBuf;

    fn mode(path: &Path, bits: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(bits)).unwrap();
    }

    fn later() -> Instant {
        crate::git_acquire::deadline_after(std::time::Duration::from_secs(60))
    }

    /// A store of files as Git makes it, with a branch in a directory of its own.
    fn store(name: &str) -> (Scratch, PathBuf) {
        let scratch = Scratch::new(name);
        let common = scratch.join("common");
        std::fs::create_dir_all(common.join("refs/heads/feature")).unwrap();
        std::fs::create_dir_all(common.join("logs/refs")).unwrap();
        for file in ["refs/heads/main", "refs/heads/feature/a", "logs/HEAD"] {
            std::fs::write(common.join(file), "x\n").unwrap();
        }
        (scratch, common)
    }

    #[test]
    fn a_directory_of_refs_that_cannot_be_read_is_not_an_empty_one() {
        let (_scratch, common) = store("ref-store-dirs");
        assert_eq!(refs_seen(&common, later()), Ok(()));
        for dir in ["refs/heads/feature", "refs/heads", "refs"] {
            for bits in [0o000, 0o300] {
                mode(&common.join(dir), bits);
                let seen = refs_seen(&common, later());
                mode(&common.join(dir), 0o755);
                assert_eq!(seen, Err(Unseen::Unreadable), "{dir} {bits:o}");
            }
        }
        // a link to a directory is gone into, as Git does; one that leads nowhere names nothing
        let beside = common.join("beside");
        std::fs::create_dir(&beside).unwrap();
        std::os::unix::fs::symlink(&beside, common.join("refs/linked")).unwrap();
        std::os::unix::fs::symlink(common.join("none"), common.join("refs/none")).unwrap();
        assert_eq!(refs_seen(&common, later()), Ok(()));
        mode(&beside, 0o000);
        let seen = refs_seen(&common, later());
        mode(&beside, 0o755);
        assert_eq!(seen, Err(Unseen::Unreadable));
        // what Git passes over does not matter
        std::fs::create_dir(common.join("refs/.hidden")).unwrap();
        mode(&common.join("refs/.hidden"), 0o000);
        let seen = refs_seen(&common, later());
        mode(&common.join("refs/.hidden"), 0o755);
        assert_eq!(seen, Ok(()));
    }

    #[test]
    fn a_table_or_a_reflog_that_cannot_be_read_is_not_one_that_is_not_there() {
        let (_scratch, common) = store("ref-store-files");
        assert_eq!(logs_seen(&common), Ok(()), "no reflog of a stash");
        std::fs::write(common.join("logs/refs/stash"), "x\n").unwrap();
        std::fs::create_dir_all(common.join("worktrees/one/logs")).unwrap();
        std::fs::create_dir(common.join("worktrees/two")).unwrap();
        std::fs::write(common.join("worktrees/stray"), "x\n").unwrap();
        assert_eq!(logs_seen(&common), Ok(()), "no reflog of the linked trees");
        std::fs::write(common.join("worktrees/one/logs/HEAD"), "x\n").unwrap();
        for log in [
            "logs/HEAD",
            "logs/refs/stash",
            "logs/refs",
            "logs",
            "worktrees/one/logs/HEAD",
            "worktrees/one",
            "worktrees",
        ] {
            let path = common.join(log);
            let bits = path.metadata().unwrap().permissions().mode() & 0o777;
            mode(&path, 0o000);
            let seen = logs_seen(&common);
            mode(&path, bits);
            assert_eq!(seen, Err(Unseen::Unreadable), "{log}");
        }
        assert_eq!(logs_seen(&common), Ok(()));
        std::fs::remove_file(common.join("logs/HEAD")).unwrap();
        std::fs::create_dir(common.join("logs/HEAD")).unwrap();
        assert_eq!(logs_seen(&common), Err(Unseen::Unreadable), "a directory");

        let tables = common.join("reftable");
        std::fs::create_dir(&tables).unwrap();
        let table = tables.join("0x1-0x2-a.ref");
        std::fs::write(&table, "x").unwrap();
        assert_eq!(refs_seen(&common, later()), Ok(()));
        for path in [&table, &tables] {
            mode(path, 0o000);
            let seen = refs_seen(&common, later());
            mode(path, 0o755);
            assert_eq!(seen, Err(Unseen::Unreadable), "{}", path.display());
        }
    }
}
