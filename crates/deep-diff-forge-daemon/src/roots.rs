// Module index: docs/reference/mcp-sdk-daemon.md (No repository unless allowed)
//! The repository roots a server may read (`--allow-repo`), each held as the directory it named
//! when the server was started (register KI-027).
//!
//! Before 0.11.2 a root was a path compared at each call: a root removed and made again at the
//! same path was allowed again, and MCP resolved its roots again at every call, so a root replaced
//! by a symbolic link read the directory the link names, outside every root. A root is now its
//! canonical path and the identity (device and inode) of the directory that path named when it was
//! held; a request is served under a root only while the path still names that directory.
//!
//! Each root directory is held open for the server's life, and its identity is taken from that
//! handle: while the handle is open the directory's inode cannot be freed, so a root deleted and
//! made again cannot be given the same inode number (round 1 of review, F1: ext4 reused it, and
//! a root removed and made again was served). Each request checks current identity. An absent
//! path can fail resolution; the original directory is accepted if restored. Restart to authorize
//! a different directory at that path.

use rustix::fs::{Mode, OFlags};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The roots `review.change` (and MCP's `review_change`) may read. Empty: it reads none.
///
/// Each root is resolved to its canonical path when it is held, the directory there is opened
/// and kept open, and its identity is taken from that handle; [`AllowedRoots::holding`] and
/// [`AllowedRoots::live`] serve a path only under a root whose path still names that directory.
/// Holding is done once, when a server starts. Each request checks current identity. An absent
/// path can fail resolution; the original directory is accepted if restored. Restart to
/// authorize a different directory at that path. The same directory named by two spellings
/// grants the same authority; each spelling currently holds its own handle and incurs its own
/// identity check. While the server runs, a deleted held root's directory stays allocated until
/// the last handle closes, and an ordinary unmount of its file system can be refused as busy;
/// lazy or forced unmounts were not measured.
#[derive(Debug, Clone, Default)]
pub struct AllowedRoots {
    paths: Vec<PathBuf>,
    ids: Vec<(u64, u64)>,
    /// The open root directories: held for the server's life, so that no inode in `ids` is
    /// freed and given to another directory while it runs.
    handles: Vec<Arc<std::fs::File>>,
}

/// Why a path under the roots is not served ([`AllowedRoots::holding`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotHeld {
    /// No root's path is a prefix of the path.
    Outside,
    /// A root's path is a prefix, but no such root's path names the directory it named when it
    /// was held (removed, renamed or replaced since).
    Replaced,
}

impl AllowedRoots {
    /// Hold `roots`: each resolved to its canonical path, the directory there opened (as a
    /// directory, following no link at the last component) and kept open, and its identity taken
    /// from that handle. A root that does not resolve or is not a directory is an error naming
    /// it, so a typo cannot silently allow nothing or something else.
    ///
    /// # Errors
    /// The root as given and the I/O error.
    pub fn hold(roots: &[PathBuf]) -> Result<Self, (PathBuf, std::io::Error)> {
        let mut held = Self::default();
        held.extend(roots)?;
        Ok(held)
    }

    /// Hold `roots` beside the ones already held ([`Self::hold`]).
    ///
    /// # Errors
    /// As [`Self::hold`].
    pub fn extend(&mut self, roots: &[PathBuf]) -> Result<(), (PathBuf, std::io::Error)> {
        for root in roots {
            let canonical = std::fs::canonicalize(root).map_err(|e| (root.clone(), e))?;
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let handle = rustix::fs::open(&canonical, flags, Mode::empty())
                .map(std::fs::File::from)
                .map_err(|e| (root.clone(), std::io::Error::from(e)))?;
            let meta = handle.metadata().map_err(|e| (root.clone(), e))?;
            self.paths.push(canonical);
            self.ids.push((meta.dev(), meta.ino()));
            self.handles.push(Arc::new(handle));
        }
        Ok(())
    }

    /// The roots' canonical paths, as they were held.
    #[must_use]
    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }

    /// No root is held: nothing may be read.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    /// The roots whose path still names the directory held there, now: one `stat` per root. A
    /// request takes this list once and uses it for every directory it checks under the roots
    /// (round 1 of review, F2: the Git directory under a second root that was replaced was
    /// checked by path).
    #[must_use]
    pub fn live(&self) -> Vec<PathBuf> {
        self.paths
            .iter()
            .zip(&self.ids)
            .filter(|(path, id)| identity(path).is_ok_and(|now| now == **id))
            .map(|(path, _)| path.clone())
            .collect()
    }

    /// Whether `canonical` (a canonical path) may be read now: some root's path is a prefix of it
    /// and still names the directory it named when held. One `stat` per root whose path is a
    /// prefix. What a process changes between this look and Git's reads is not seen (the
    /// reference states it).
    ///
    /// # Errors
    /// [`NotHeld::Outside`] when no root's path is a prefix; [`NotHeld::Replaced`] when every
    /// such root's path now names another directory, or nothing.
    pub fn holding(&self, canonical: &Path) -> Result<(), NotHeld> {
        let mut under = false;
        for (path, id) in self.paths.iter().zip(&self.ids) {
            if canonical.starts_with(path) {
                under = true;
                if identity(path).is_ok_and(|now| now == *id) {
                    return Ok(());
                }
            }
        }
        Err(if under {
            NotHeld::Replaced
        } else {
            NotHeld::Outside
        })
    }
}

/// The device and inode of what `path` names now (links followed: a held path is canonical and
/// has none; a link put in its place names another directory).
fn identity(path: &Path) -> std::io::Result<(u64, u64)> {
    let meta = std::fs::metadata(path)?;
    Ok((meta.dev(), meta.ino()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_root(name: &str) -> (deep_diff_forge_testkit::Scratch, PathBuf) {
        let scratch = deep_diff_forge_testkit::Scratch::new(name);
        let root = std::fs::canonicalize(scratch.path()).unwrap().join("root");
        std::fs::create_dir_all(root.join("repo")).unwrap();
        (scratch, root)
    }

    #[test]
    fn a_root_is_held_by_its_canonical_path_and_must_exist() {
        let (_scratch, root) = scratch_root("roots-hold");
        let held = AllowedRoots::hold(&[root.join("repo").join("..")]).unwrap();
        assert_eq!(held.paths(), std::slice::from_ref(&root));
        let missing = root.join("missing");
        let (named, _) = AllowedRoots::hold(std::slice::from_ref(&missing)).unwrap_err();
        assert_eq!(named, missing);
        // A root is opened as a directory: a file is refused at start (0.11.1 accepted it and
        // could find no repository under it).
        let file = root.join("file");
        std::fs::write(&file, "x").unwrap();
        let (named, _) = AllowedRoots::hold(std::slice::from_ref(&file)).unwrap_err();
        assert_eq!(named, file);
    }

    /// Round 1 of review, F1: a root deleted and made again at its path. Without a held handle
    /// ext4 gave the new directory the freed inode number, and it was served; held open, the old
    /// inode is not freed, so the new directory has another and is refused.
    #[test]
    fn a_root_deleted_and_made_again_is_not_the_root_that_was_held() {
        let (_scratch, root) = scratch_root("roots-deleted");
        let held = AllowedRoots::hold(std::slice::from_ref(&root)).unwrap();
        assert_eq!(held.holding(&root.join("repo")), Ok(()));
        for _ in 0..3 {
            std::fs::remove_dir_all(&root).unwrap();
            std::fs::create_dir_all(root.join("repo")).unwrap();
            assert_eq!(held.holding(&root.join("repo")), Err(NotHeld::Replaced));
            assert_eq!(held.live().len(), 0);
        }
    }

    /// The held handle keeps the deleted root's inode allocated (its path names nothing, and its
    /// identity is the one recorded), so no directory made later can be given that inode number.
    /// The member above cannot force ext4 to reuse a number; this one holds the property itself.
    /// The link count of a deleted directory still held open is the platform's: on Linux 0; on
    /// macOS (APFS) the handle reports 2 (measured in CI run 47658141318), so there the root's
    /// absence is shown by its path, which every platform asserts.
    #[test]
    fn a_held_root_keeps_its_inode_after_it_is_deleted() {
        let (_scratch, root) = scratch_root("roots-kept");
        let held = AllowedRoots::hold(std::slice::from_ref(&root)).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        let handle = held.handles.first().expect("the root is held open");
        let meta = handle.metadata().unwrap();
        assert_eq!((meta.dev(), meta.ino()), held.ids[0]);
        assert_eq!(
            std::fs::symlink_metadata(&root).map_err(|e| e.kind()).err(),
            Some(std::io::ErrorKind::NotFound),
            "the deleted root's path names nothing"
        );
        if cfg!(target_os = "linux") {
            assert_eq!(meta.nlink(), 0, "the deleted root has no name left");
        }
    }

    /// The original directory moved away and back is the root again: the handle names it.
    #[test]
    fn the_original_directory_restored_is_the_root_again() {
        let (_scratch, root) = scratch_root("roots-restored");
        let held = AllowedRoots::hold(std::slice::from_ref(&root)).unwrap();
        let away = root.with_file_name("root.away");
        std::fs::rename(&root, &away).unwrap();
        assert_eq!(held.holding(&root.join("repo")), Err(NotHeld::Replaced));
        std::fs::rename(&away, &root).unwrap();
        assert_eq!(held.holding(&root.join("repo")), Ok(()));
        assert_eq!(held.live(), std::slice::from_ref(&root));
    }

    /// KI-027: the root renamed away and made again at its path is no longer the root; the
    /// directory under it is refused as replaced, and a path outside every root as outside.
    #[test]
    fn a_root_made_again_at_its_path_is_not_the_root_that_was_held() {
        let (_scratch, root) = scratch_root("roots-again");
        let held = AllowedRoots::hold(std::slice::from_ref(&root)).unwrap();
        assert_eq!(held.holding(&root.join("repo")), Ok(()));
        assert_eq!(held.holding(&root), Ok(()));
        assert_eq!(
            held.holding(&root.with_file_name("elsewhere")),
            Err(NotHeld::Outside)
        );
        std::fs::rename(&root, root.with_file_name("root.away")).unwrap();
        std::fs::create_dir_all(root.join("repo")).unwrap();
        assert_eq!(held.holding(&root.join("repo")), Err(NotHeld::Replaced));
    }

    /// The root's path replaced by a link to the very directory that was held: the identity is
    /// that directory's, so it is held. No product caller reaches the second half: every
    /// surface canonicalises the path asked for first, so a path through the link resolves to
    /// the moved directory and is refused as outside the roots ("does not resolve"); this pins
    /// only what `holding` itself does with such a path.
    #[test]
    fn a_root_replaced_by_a_link_names_the_directory_the_link_names() {
        let (_scratch, root) = scratch_root("roots-link");
        let held = AllowedRoots::hold(std::slice::from_ref(&root)).unwrap();
        let away = root.with_file_name("root.away");
        std::fs::rename(&root, &away).unwrap();
        let other = root.with_file_name("other");
        std::fs::create_dir_all(other.join("repo")).unwrap();
        std::os::unix::fs::symlink(&other, &root).unwrap();
        assert_eq!(held.holding(&root.join("repo")), Err(NotHeld::Replaced));
        std::fs::remove_file(&root).unwrap();
        std::os::unix::fs::symlink(&away, &root).unwrap();
        assert_eq!(held.holding(&root.join("repo")), Ok(()));
    }

    /// A root given as a symbolic link is held as the directory the link named at start: its
    /// canonical path and that directory's identity. The link pointed elsewhere later is no way
    /// in (the path asked for resolves outside); the directory itself stays the root.
    #[test]
    fn a_root_given_as_a_link_holds_the_directory_it_named() {
        let (_scratch, root) = scratch_root("roots-given-link");
        let link = root.with_file_name("link");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        let held = AllowedRoots::hold(std::slice::from_ref(&link)).unwrap();
        assert_eq!(held.paths(), std::slice::from_ref(&root));
        let through = std::fs::canonicalize(link.join("repo")).unwrap();
        assert_eq!(held.holding(&through), Ok(()));
        let other = root.with_file_name("other");
        std::fs::create_dir_all(other.join("repo")).unwrap();
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&other, &link).unwrap();
        let through = std::fs::canonicalize(link.join("repo")).unwrap();
        assert_eq!(held.holding(&through), Err(NotHeld::Outside));
        assert_eq!(held.holding(&root.join("repo")), Ok(()));
    }

    /// One root named by two spellings is one directory, held twice: it is served while it is
    /// that directory, and refused under both spellings once it is made again.
    #[test]
    fn one_root_by_two_spellings_is_one_directory() {
        let (_scratch, root) = scratch_root("roots-two-spellings");
        let spelled = root.join("repo").join("..").join(".");
        let held = AllowedRoots::hold(&[root.clone(), spelled]).unwrap();
        assert_eq!(held.paths(), [root.clone(), root.clone()]);
        assert_eq!(held.holding(&root.join("repo")), Ok(()));
        std::fs::rename(&root, root.with_file_name("root.away")).unwrap();
        std::fs::create_dir_all(root.join("repo")).unwrap();
        assert_eq!(held.holding(&root.join("repo")), Err(NotHeld::Replaced));
    }

    /// Two roots, one inside the other: the inner one replaced, the outer one still holds it.
    #[test]
    fn a_path_is_served_while_any_root_over_it_still_holds() {
        let (_scratch, root) = scratch_root("roots-nested");
        let inner = root.join("repo");
        let held = AllowedRoots::hold(&[inner.clone(), root.clone()]).unwrap();
        std::fs::rename(&inner, root.join("repo.away")).unwrap();
        std::fs::create_dir_all(&inner).unwrap();
        assert_eq!(held.holding(&inner), Ok(()));
        let only_inner = AllowedRoots::hold(std::slice::from_ref(&root.join("repo.away"))).unwrap();
        std::fs::rename(root.join("repo.away"), root.join("repo.gone")).unwrap();
        std::fs::create_dir_all(root.join("repo.away")).unwrap();
        assert_eq!(
            only_inner.holding(&root.join("repo.away")),
            Err(NotHeld::Replaced)
        );
    }
}
