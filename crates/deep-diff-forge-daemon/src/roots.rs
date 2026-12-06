// Module index: docs/reference/mcp-sdk-daemon.md (No repository unless allowed)
//! The repository roots a server may read (`--allow-repo`), each held as the directory it named
//! when the server was started (register KI-027).
//!
//! Before 0.11.2 a root was a path compared at each call: a root removed and made again at the
//! same path was allowed again, and MCP resolved its roots again at every call, so a root replaced
//! by a symbolic link read the directory the link names, outside every root. A root is now its
//! canonical path and the identity (device and inode) of the directory that path named when it was
//! held; a request is served under a root only while the path still names that directory.

use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

/// The roots `review.change` (and MCP's `review_change`) may read. Empty: it reads none.
///
/// Each root is resolved to its canonical path when it is held, and the identity of the
/// directory there is kept; [`AllowedRoots::holding`] serves a path only under a root whose path
/// still names that directory. Holding is done once, when a server starts: a root removed,
/// renamed or replaced after that is refused until the server is started again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AllowedRoots {
    paths: Vec<PathBuf>,
    ids: Vec<(u64, u64)>,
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
    /// Hold `roots`: each resolved to its canonical path, with the identity of the directory
    /// there. A root that does not resolve is an error naming it, so a typo cannot silently allow
    /// nothing or something else.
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
            let id = identity(&canonical).map_err(|e| (root.clone(), e))?;
            self.paths.push(canonical);
            self.ids.push(id);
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

/// The device and inode of what `path` names (links followed: a held path is canonical and has
/// none; a link put in its place names another directory). A root that is not a directory is
/// held as before 0.11.2 accepted it; no repository is found under it.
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
    /// that directory's, so it is held (a canonical repository path under the link's name does
    /// not arise: canonicalising it leaves the root's path).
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
