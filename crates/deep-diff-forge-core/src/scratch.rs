//! Directories held open, for the hooks and the servers of the Deep-Diff-Forge workspace: what is
//! made, moved, linked, listed and removed through a [`HeldDir`] is made, moved, linked, listed
//! and removed in the directory that was opened and identified, whatever its name names by then
//! (release 0.11.1, review of P5c, V1; lane HOOKS-ENV, register KI-366). The hooks' scratch
//! directories ([`MadeDir`]) are made, locked and removed through one. Lane PIDX (C2) moved this
//! code here from the command-line crate's hooks, so that the daemon's reads use the same
//! implementation and not a copy of it.
//!
//! This opt-in module is public only because Rust crates in the Deep-Diff-Forge workspace cannot
//! share `pub(crate)` items. It is unsupported for downstream use and conveys no authority merely
//! because a caller can invoke it. Its types bind later operations to an opened directory; opening
//! the initial pathname remains subject to the documented path and same-UID races. Changes to this
//! surface require the workspace's security/contract review even though it is hidden from
//! ordinary generated documentation.
//!
//! It is compiled only with the feature `workspace-internal`. It is not in the core crate's
//! default feature set. The command-line, patch and daemon crates enable it explicitly; Cargo
//! feature unification can therefore compile and expose it to a downstream that also depends
//! directly on core. It remains unsupported workspace plumbing. Only the CLI uses the module in
//! this change. Before a filesystem operation relative to a held directory, each caller-supplied
//! child name must be one component. An empty name, a single or double dot, a slash or a NUL byte
//! prevents the operation. Rename and link check both names. (An absolute path has a slash: it
//! would otherwise reach outside the held directory, since an `*at` call does not use the
//! directory's descriptor for one.)

use nix::errno::Errno;
use nix::fcntl::{AtFlags, Flock, FlockArg, OFlag};
use nix::sys::stat::Mode;
use std::ffi::OsString;
use std::fs::File;
use std::io::Read as _;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

/// The most entries of a directory that are looked at for scratch directories of processes that
/// are gone ([`clear_stale_at`]).
const STALE_LOOKED_AT: usize = 4096;

/// The name of a scratch directory this build makes: `tmp-r` and 16 hex digits drawn at random
/// ([`random_hex`]). A process id named it before 0.11.0, and a process id says nothing across
/// PID namespaces (F3.a).
const SCRATCH_PREFIX: &str = "tmp-r";

/// How many names [`MadeDir::make_in`] draws before it gives up.
const NAMES_DRAWN: usize = 8;

/// How a file is made new: write only, refused where any name stands, mode 0600.
const NEW: (OFlag, Mode) = (
    OFlag::O_WRONLY.union(OFlag::O_CREAT).union(OFlag::O_EXCL),
    Mode::S_IRUSR.union(Mode::S_IWUSR),
);

/// How a file is read: without waiting on a FIFO.
const READ: (OFlag, Mode) = (OFlag::O_RDONLY.union(OFlag::O_NONBLOCK), Mode::empty());

/// How a lock file is opened: write only, made where it is not there (never refused because it
/// is, never emptied), without waiting on a FIFO, mode 0600 where it is made.
const LOCK_FILE: (OFlag, Mode) = (
    OFlag::O_WRONLY
        .union(OFlag::O_CREAT)
        .union(OFlag::O_NONBLOCK),
    Mode::S_IRUSR.union(Mode::S_IWUSR),
);

/// `name` where it is exactly one name in a directory; `Err` (`InvalidInput`), before any system
/// call, where it is empty, `.`, `..`, or holds a `/` (an absolute path, or several names) or a
/// NUL byte.
fn one_name(name: &Path) -> std::io::Result<&Path> {
    let bytes = name.as_os_str().as_bytes();
    if bytes.is_empty()
        || bytes == b"."
        || bytes == b".."
        || bytes.contains(&b'/')
        || bytes.contains(&0)
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not exactly one name in the held directory (an empty name, `.`, `..`, a `/` or a NUL byte)",
        ));
    }
    Ok(name)
}

/// [`one_name`] for the operations that answer with an [`Errno`].
fn one_name_errno(name: &Path) -> Result<&Path, Errno> {
    one_name(name).map_err(|_| Errno::EINVAL)
}

/// Whether `flock` answered `errno` because the file system has no locks (P5e, L1): NFS
/// without a lock manager (ENOLCK), a file system that does not support them (EOPNOTSUPP; on
/// macOS also ENOTSUP, another number there), a FUSE file system (the document portal answers
/// ENOSYS, measured). Any other answer is a refusal, not a file system without locks.
#[must_use]
pub fn no_locks_here(errno: Errno) -> bool {
    // (on Linux ENOTSUP is EOPNOTSUPP)
    #[cfg(target_vendor = "apple")]
    if errno == Errno::ENOTSUP {
        return true;
    }
    matches!(errno, Errno::ENOLCK | Errno::EOPNOTSUPP | Errno::ENOSYS)
}

/// A directory held open. Its fields are its own: the open directory is never handed out.
pub struct HeldDir {
    dir: File,
    /// The name it was opened by: for what is said, and for [`HeldDir::still_named`].
    name: PathBuf,
    /// Whether a symbolic link at that name was followed.
    follow: bool,
    /// Its device and inode.
    id: (u64, u64),
}

impl std::fmt::Debug for HeldDir {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.debug_struct("HeldDir")
            .field("name", &self.name)
            .field("follow", &self.follow)
            .finish_non_exhaustive()
    }
}

impl HeldDir {
    /// Open the directory `name`; a symbolic link at its last name is followed only with
    /// `follow`.
    fn open(name: &Path, follow: bool) -> std::io::Result<Self> {
        let mut flags = OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC;
        if !follow {
            flags |= OFlag::O_NOFOLLOW;
        }
        let dir = File::from(nix::fcntl::open(name, flags, Mode::empty())?);
        let found = dir.metadata()?;
        Ok(Self {
            dir,
            name: name.to_owned(),
            follow,
            id: (found.dev(), found.ino()),
        })
    }

    /// Open the directory `name`, refusing a symbolic link at its last name. The names before the
    /// last are resolved as the system resolves them, links included: this does not prove them
    /// free of links. What this guarantees begins once the directory is open and identified.
    ///
    /// # Errors
    /// What opening it answered (`ELOOP` for a link at its last name, `ENOTDIR` for what is not
    /// a directory).
    pub fn open_refusing_final_link(name: &Path) -> std::io::Result<Self> {
        Self::open(name, false)
    }

    /// Open the directory `name`, following a symbolic link at its last name (where a hook's
    /// policy takes a directory reached through a link, as 0.11.0 did). Like
    /// [`HeldDir::open_refusing_final_link`], it does not prove the names before the last free of
    /// links; [`HeldDir::followed_final_link`] says it was opened this way.
    ///
    /// # Errors
    /// What opening it answered.
    pub fn open_following_final_link(name: &Path) -> std::io::Result<Self> {
        Self::open(name, true)
    }

    /// Open the directory `name` in it, never through a link at `name`.
    ///
    /// # Errors
    /// `InvalidInput` where `name` is not exactly one name; else what opening it answered.
    pub fn open_child_dir(&self, name: &Path) -> std::io::Result<Self> {
        let name = one_name(name)?;
        let dir = File::from(nix::fcntl::openat(
            &self.dir,
            name,
            OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
            Mode::empty(),
        )?);
        let found = dir.metadata()?;
        Ok(Self {
            dir,
            name: self.name.join(name),
            follow: false,
            id: (found.dev(), found.ino()),
        })
    }

    /// Make the directory `name` in it, mode 0700; refused where any name stands (a link
    /// included: it is not followed).
    ///
    /// # Errors
    /// `InvalidInput` where `name` is not exactly one name; `AlreadyExists` where a name stands;
    /// else what making it answered.
    pub fn make_private_dir(&self, name: &Path) -> std::io::Result<()> {
        let name = one_name(name)?;
        Ok(nix::sys::stat::mkdirat(&self.dir, name, Mode::S_IRWXU)?)
    }

    /// Take the lock of the directory `name` in it without waiting, no link followed.
    fn lock_dir(&self, name: &Path) -> Result<Flock<File>, Errno> {
        let name = one_name_errno(name)?;
        let file = File::from(nix::fcntl::openat(
            &self.dir,
            name,
            OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
            Mode::empty(),
        )?);
        Flock::lock(file, FlockArg::LockExclusiveNonblock).map_err(|(_, errno)| errno)
    }

    /// Its entries (at most `most`), each with whether it is a directory (a link is not), listed
    /// through it; an entry that cannot be read ends the listing with its error.
    fn names(&self, most: usize) -> std::io::Result<Vec<(OsString, bool)>> {
        let mut dir = nix::dir::Dir::openat(
            &self.dir,
            ".",
            OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC,
            Mode::empty(),
        )?;
        let mut names = Vec::new();
        for entry in dir.iter().take(most.saturating_add(2)) {
            let entry = entry?;
            let name = entry.file_name().to_bytes();
            if name == b"." || name == b".." {
                continue;
            }
            let name = std::ffi::OsStr::from_bytes(name).to_os_string();
            let is_dir = match entry.file_type() {
                Some(kind) => kind == nix::dir::Type::Directory,
                None => self.is_dir(Path::new(&name)),
            };
            names.push((name, is_dir));
            if names.len() == most {
                break;
            }
        }
        Ok(names)
    }

    /// The names of its entries, `.` and `..` left out, listed from the open directory (never by
    /// its name): at most `most` read without error. An entry that cannot be read is passed over
    /// and the listing goes on; a listing that keeps failing ends after `most` failures, with
    /// what it read by then.
    ///
    /// # Errors
    /// Where the listing cannot be begun.
    pub fn list_names(&self, most: usize) -> std::io::Result<Vec<OsString>> {
        let mut dir = nix::dir::Dir::openat(
            &self.dir,
            ".",
            OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC,
            Mode::empty(),
        )?;
        Ok(names_read(
            dir.iter()
                .map(|entry| entry.map(|entry| entry.file_name().to_bytes().to_vec())),
            most,
        ))
    }

    /// Whether `name` in it is a directory (a link is not).
    fn is_dir(&self, name: &Path) -> bool {
        one_name(name).is_ok()
            && nix::sys::stat::fstatat(&self.dir, name, AtFlags::AT_SYMLINK_NOFOLLOW).is_ok_and(
                |found| {
                    nix::sys::stat::SFlag::from_bits_truncate(found.st_mode)
                        .contains(nix::sys::stat::SFlag::S_IFDIR)
                },
            )
    }

    /// Remove the directory `name` in it with all it holds, through it and the directories
    /// opened under it (no link followed; [`remove_tree_at`]).
    fn remove_tree(&self, name: &Path) -> std::io::Result<()> {
        remove_tree_at(&self.dir, one_name(name)?)
    }

    /// Whether its name still names it (as it was opened: a link at its last name followed only
    /// where it was opened following one). A look by name: it says what the name named at the
    /// look.
    #[must_use]
    pub fn still_named(&self) -> bool {
        let there = if self.follow {
            std::fs::metadata(&self.name)
        } else {
            std::fs::symlink_metadata(&self.name)
        };
        there.is_ok_and(|there| (there.dev(), there.ino()) == self.id)
    }

    /// Open `file` in it with `how`, following no link at its name and closed at an exec.
    fn file(&self, file: &Path, (flags, mode): (OFlag, Mode)) -> std::io::Result<File> {
        let file = one_name(file)?;
        Ok(nix::fcntl::openat(
            &self.dir,
            file,
            flags | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
            mode,
        )?
        .into())
    }

    /// Make the file `file` in it and open it for writing: mode 0600, refused where any name
    /// stands (a link included: it is not followed), closed at an exec.
    ///
    /// # Errors
    /// `InvalidInput` where `file` is not exactly one name; `AlreadyExists` where a name stands;
    /// else what making it answered.
    pub fn create_new_private_file(&self, file: &Path) -> std::io::Result<File> {
        self.file(file, NEW)
    }

    /// Opens one child name without following its final component and without waiting on a
    /// FIFO. The opened descriptor is classified with `fstat`. A non-regular object yields a
    /// typed non-regular outcome and no read capability. A regular object yields an opaque reader
    /// whose methods require an exact-length or maximum-length bound and never expose the
    /// underlying file; callers retain the product-specific refusal wording for each typed
    /// outcome.
    ///
    /// # Errors
    /// `InvalidInput` where `file` is not exactly one name; else what opening it answered
    /// (`NotFound` where nothing is there, `ELOOP` for a link). An `fstat` that fails is
    /// [`ChildRead::Unclassified`].
    pub fn open_child_for_reading(&self, file: &Path) -> std::io::Result<ChildRead> {
        self.file(file, READ).map(classify_for_reading)
    }

    /// Open the lock file `file` in it for writing, making it (mode 0600) where nothing is there
    /// and opening what is there as it is (never emptied, never refused because it is there), never
    /// through a link at its name, without waiting on a FIFO, closed at an exec: `O_WRONLY |
    /// O_CREAT | O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC`, and nothing else.
    ///
    /// # Errors
    /// `InvalidInput` where `file` is not exactly one name; else what opening it answered.
    pub fn open_or_create_lock_file(&self, file: &Path) -> std::io::Result<File> {
        self.file(file, LOCK_FILE)
    }

    /// Move `from` to `to`, both in it; what stands at `to` is replaced.
    ///
    /// # Errors
    /// `InvalidInput` where either is not exactly one name; else what moving it answered.
    pub fn rename_within(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        let (from, to) = (one_name(from)?, one_name(to)?);
        Ok(nix::fcntl::renameat(&self.dir, from, &self.dir, to)?)
    }

    /// Link `from` as `to`, both in it, following no link; refused where `to` stands.
    ///
    /// # Errors
    /// `InvalidInput` where either is not exactly one name; `AlreadyExists` where `to` stands;
    /// else what linking answered.
    pub fn link_within(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        let (from, to) = (one_name(from)?, one_name(to)?);
        Ok(nix::unistd::linkat(
            &self.dir,
            from,
            &self.dir,
            to,
            AtFlags::empty(),
        )?)
    }

    /// Remove the file `file` from it (a link is removed as a file; a directory is not removed).
    ///
    /// # Errors
    /// `InvalidInput` where `file` is not exactly one name; else what removing it answered.
    pub fn remove_file(&self, file: &Path) -> std::io::Result<()> {
        let file = one_name(file)?;
        Ok(nix::unistd::unlinkat(
            &self.dir,
            file,
            nix::unistd::UnlinkatFlags::NoRemoveDir,
        )?)
    }

    /// For the directory's own lock ([`SelfLock`]): a duplicate of the held descriptor (the same
    /// open file description, so it shares one lock with this [`HeldDir`]), held by the
    /// [`SelfLock`] and never handed out.
    ///
    /// # Errors
    /// Where the directory's descriptor cannot be duplicated.
    pub fn self_lock(&self) -> std::io::Result<SelfLock> {
        self.dir.try_clone().map(SelfLock)
    }

    /// Whether it was opened through a symbolic link at its name.
    #[must_use]
    pub fn followed_final_link(&self) -> bool {
        self.follow
    }

    /// The device and inode of what stands at `file` in it, a link not followed (as
    /// `symlink_metadata` gives them, whatever its mode lets this user do with it).
    ///
    /// # Errors
    /// `InvalidInput` where `file` is not exactly one name; else what looking at it answered.
    pub fn child_identity(&self, file: &Path) -> std::io::Result<(i128, i128)> {
        let file = one_name(file)?;
        let found = nix::sys::stat::fstatat(&self.dir, file, AtFlags::AT_SYMLINK_NOFOLLOW)?;
        Ok((i128::from(found.st_dev), i128::from(found.st_ino)))
    }

    /// Whether anything stands at `file` in it (a name that cannot be looked at counts as
    /// standing, and so does one that is not exactly one name).
    #[must_use]
    pub fn has_child(&self, file: &Path) -> bool {
        one_name(file).is_err()
            || !matches!(
                nix::sys::stat::fstatat(&self.dir, file, AtFlags::AT_SYMLINK_NOFOLLOW),
                Err(Errno::ENOENT)
            )
    }

    /// Its owner and mode bits, from the open directory.
    ///
    /// # Errors
    /// What `fstat` answered.
    pub fn owner_and_mode(&self) -> std::io::Result<(u32, u32)> {
        let found = self.dir.metadata()?;
        Ok((found.uid(), found.mode()))
    }

    /// The name it was opened by, for messages only: **not safe for file system authority** (the
    /// name may name another directory by now).
    #[must_use]
    pub fn name_for_messages_only(&self) -> &Path {
        &self.name
    }

    /// The name of `file` in it as it was opened, for messages only: **not safe for file system
    /// authority**.
    #[must_use]
    pub fn child_name_for_messages_only(&self, file: &Path) -> PathBuf {
        self.name.join(file)
    }

    /// The name it was opened by, for a program to be started in it by name. It does not prove
    /// that the name still denotes this held directory: a caller compares
    /// [`HeldDir::still_named`] immediately before the start and after it, and a same-account
    /// process that can rename in a directory above it can still swap the name between those
    /// looks (lane CARRY of 0.11.3, Q-V2).
    #[must_use]
    pub fn path_for_exec(&self) -> &Path {
        &self.name
    }

    /// `/proc/self/fd/N` for its own descriptor `N`, checked at this look to lead to this
    /// directory (the device and inode it was opened with): a program started with it as its
    /// working directory enters the held directory whatever its name names by then. The
    /// descriptor stays closed at an exec: the child changes into it after the fork, before the
    /// exec (lane CARRY of 0.11.3, Q-V2; Vesper's answer 2, section 2). Linux names a
    /// descriptor's directory there; on a system without it the look fails.
    ///
    /// # Errors
    /// What looking at that name answered, or `Other` where it leads to another directory.
    pub fn descriptor_path_for_exec(&self) -> std::io::Result<PathBuf> {
        use std::os::fd::AsRawFd as _;
        let at = PathBuf::from(format!("/proc/self/fd/{}", self.dir.as_raw_fd()));
        let there = std::fs::metadata(&at)?;
        if (there.dev(), there.ino()) == self.id {
            Ok(at)
        } else {
            Err(std::io::Error::other(
                "the held descriptor's name leads to another directory",
            ))
        }
    }

    /// Remove the directory `name` in it with all it holds, through it and the directories opened
    /// under it, no link followed ([`remove_tree_at`]).
    ///
    /// # Errors
    /// `InvalidInput` where `name` is not exactly one name; else what removing answered.
    pub fn remove_child_tree(&self, name: &Path) -> std::io::Result<()> {
        self.remove_tree(name)
    }

    /// The bytes of what the directory `name` in it holds: the size of every entry that is not a
    /// directory (a link's own), walked through it and the directories opened under it, no link
    /// followed.
    ///
    /// # Errors
    /// `InvalidInput` where `name` is not exactly one name; else what a look answered.
    pub fn child_tree_bytes(&self, name: &Path) -> std::io::Result<u64> {
        tree_bytes_at(&self.dir, one_name(name)?)
    }

    /// Move the modification time of the file `file` in it forward by `by`, its access time
    /// kept, no link followed: through it, never by its name.
    ///
    /// # Errors
    /// `InvalidInput` where `file` is not exactly one name; else what looking at it or setting
    /// its times answered.
    pub fn move_child_modified_forward(
        &self,
        file: &Path,
        by: std::time::Duration,
    ) -> std::io::Result<()> {
        use nix::sys::time::TimeSpec;
        let file = one_name(file)?;
        let found = nix::sys::stat::fstatat(&self.dir, file, AtFlags::AT_SYMLINK_NOFOLLOW)?;
        let seconds = nix::libc::time_t::try_from(by.as_secs())
            .ok()
            .and_then(|by| found.st_mtime.checked_add(by))
            .ok_or_else(|| std::io::Error::other("the time would overflow"))?;
        let accessed = TimeSpec::new(found.st_atime, found.st_atime_nsec);
        let modified = TimeSpec::new(seconds, found.st_mtime_nsec);
        Ok(nix::sys::stat::utimensat(
            &self.dir,
            file,
            &accessed,
            &modified,
            nix::sys::stat::UtimensatFlags::NoFollowSymlink,
        )?)
    }
}

/// The bytes under the directory `name` in the open directory `parent` ([`HeldDir::child_tree_bytes`]).
fn tree_bytes_at(parent: &File, name: &Path) -> std::io::Result<u64> {
    let mut levels = vec![level_at(parent, name.as_os_str())?];
    let mut total = 0_u64;
    while let Some(top) = levels.last_mut() {
        match top.left.pop() {
            Some((entry, true)) => {
                let below = level_at(&top.dir, &entry)?;
                levels.push(below);
            }
            Some((entry, false)) => {
                let found = nix::sys::stat::fstatat(
                    &top.dir,
                    Path::new(&entry),
                    AtFlags::AT_SYMLINK_NOFOLLOW,
                )?;
                total = total.saturating_add(u64::try_from(found.st_size).unwrap_or(u64::MAX));
            }
            None => {
                levels.pop();
            }
        }
    }
    Ok(total)
}

/// The names read by a listing, `.` and `..` left out: at most `most` read without error; an
/// entry that cannot be read is passed over, and after `most` failures the listing ends.
fn names_read(entries: impl Iterator<Item = Result<Vec<u8>, Errno>>, most: usize) -> Vec<OsString> {
    let mut names = Vec::new();
    let mut failed = 0_usize;
    for entry in entries {
        if names.len() >= most {
            break;
        }
        match entry {
            Ok(name) if name == b"." || name == b".." => {}
            Ok(name) => names.push(std::ffi::OsStr::from_bytes(&name).to_os_string()),
            Err(_) => {
                failed += 1;
                if failed >= most {
                    break;
                }
            }
        }
    }
    names
}

/// The directory's own lock: an exclusive `flock` on a duplicate of the held descriptor (the same
/// open file description), tried without waiting ([`SelfLock::try_lock_self_nonblocking`]).
pub struct SelfLock(File);

impl SelfLock {
    /// Try the directory's exclusive lock once, without waiting.
    ///
    /// # Errors
    /// The answer of `flock` (`EWOULDBLOCK` where another holds it; see [`no_locks_here`]), with
    /// the [`SelfLock`] back for another try.
    pub fn try_lock_self_nonblocking(self) -> Result<DirTurn, (Self, Errno)> {
        Flock::lock(self.0, FlockArg::LockExclusiveNonblock)
            .map(DirTurn)
            .map_err(|(back, errno)| (Self(back), errno))
    }
}

/// The directory's lock while it is held; let go when this is dropped.
pub struct DirTurn(#[expect(dead_code, reason = "held for its lock")] Flock<File>);

/// What [`HeldDir::open_child_for_reading`] opened.
#[derive(Debug)]
pub enum ChildRead {
    /// A regular file, to be read within a bound.
    Regular(RegularRead),
    /// Not a regular file (a directory, a FIFO, a device, a socket): nothing to read it with.
    NotRegular(std::fs::FileType),
    /// Opened, but `fstat` of it failed.
    Unclassified(std::io::Error),
}

/// [`ChildRead`] of a file the caller opened itself, without following its last name and without
/// waiting on a FIFO (as [`HeldDir::open_child_for_reading`] opens one): classified with `fstat`.
#[must_use]
pub fn classify_for_reading(file: File) -> ChildRead {
    match file.metadata() {
        Err(error) => ChildRead::Unclassified(error),
        Ok(found) if !found.is_file() => ChildRead::NotRegular(found.file_type()),
        Ok(found) => ChildRead::Regular(RegularRead {
            file,
            length: found.len(),
        }),
    }
}

/// A regular file opened for reading and its length when it was classified. It is read only
/// within a bound, and only what was there when it was classified is taken.
#[derive(Debug)]
pub struct RegularRead {
    file: File,
    length: u64,
}

/// Why a [`RegularRead`] gave nothing.
#[derive(Debug)]
pub enum ReadFailure {
    /// It was longer than the bound when it was classified.
    TooLarge {
        /// Its length then.
        length: u64,
    },
    /// It was not of the length asked for when it was classified.
    WrongLength {
        /// Its length then.
        length: u64,
    },
    /// It grew between its classification and the end of the read: what came after the length
    /// it had then is not taken.
    ChangedOrLonger,
    /// The read failed.
    Io(std::io::Error),
}

impl std::fmt::Display for ReadFailure {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge { length } | Self::WrongLength { length } => {
                write!(out, "it was {length} bytes long")
            }
            Self::ChangedOrLonger => write!(out, "it grew while it was read"),
            Self::Io(error) => write!(out, "{error}"),
        }
    }
}

impl RegularRead {
    /// Its length when it was classified.
    #[must_use]
    pub fn length(&self) -> u64 {
        self.length
    }

    /// Its bytes, where it was exactly `want` bytes long when it was classified and is still.
    ///
    /// # Errors
    /// [`ReadFailure::WrongLength`] before anything is read; [`ReadFailure::Io`] where the read
    /// fails (a file that became shorter: `UnexpectedEof`); [`ReadFailure::ChangedOrLonger`]
    /// where there is more after `want` bytes.
    pub fn read_exact_length(mut self, want: usize) -> Result<Vec<u8>, ReadFailure> {
        if u64::try_from(want).ok() != Some(self.length) {
            return Err(ReadFailure::WrongLength {
                length: self.length,
            });
        }
        let mut bytes = vec![0_u8; want];
        self.file.read_exact(&mut bytes).map_err(ReadFailure::Io)?;
        if more_there(&mut self.file).map_err(ReadFailure::Io)? {
            return Err(ReadFailure::ChangedOrLonger);
        }
        Ok(bytes)
    }

    /// Its text, where it was at most `most` bytes long when it was classified: what is there up
    /// to the length it had then (less where it became shorter).
    ///
    /// # Errors
    /// [`ReadFailure::TooLarge`] before anything is read; [`ReadFailure::Io`] where the read
    /// fails or the text is not UTF-8 (as [`std::io::Read::read_to_string`] says it);
    /// [`ReadFailure::ChangedOrLonger`] where there is more after that length.
    pub fn read_text_at_most(mut self, most: u64) -> Result<String, ReadFailure> {
        if self.length > most {
            return Err(ReadFailure::TooLarge {
                length: self.length,
            });
        }
        let mut text = String::new();
        (&mut self.file)
            .take(self.length)
            .read_to_string(&mut text)
            .map_err(ReadFailure::Io)?;
        if more_there(&mut self.file).map_err(ReadFailure::Io)? {
            return Err(ReadFailure::ChangedOrLonger);
        }
        Ok(text)
    }
}

/// Whether one more byte can be read from `file` (it is read and dropped).
fn more_there(file: &mut File) -> std::io::Result<bool> {
    let mut one = [0_u8; 1];
    loop {
        match file.read(&mut one) {
            Ok(read) => return Ok(read > 0),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// One directory of a tree being removed by [`remove_tree_at`]: its handle, its name in the one
/// above it, and the entries of it not yet removed.
struct Level {
    dir: File,
    name: OsString,
    left: Vec<(OsString, bool)>,
}

/// Open the directory `name` in `parent` (no link followed) and list its entries, each with
/// whether it is a directory (a link is not).
fn level_at(parent: &impl std::os::fd::AsFd, name: &std::ffi::OsStr) -> std::io::Result<Level> {
    let dir = File::from(nix::fcntl::openat(
        parent,
        Path::new(name),
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    )?);
    let mut listing = nix::dir::Dir::openat(
        &dir,
        ".",
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC,
        Mode::empty(),
    )?;
    let mut left = Vec::new();
    for entry in listing.iter() {
        let entry = entry?;
        let bytes = entry.file_name().to_bytes();
        if bytes == b"." || bytes == b".." {
            continue;
        }
        let entry_name = std::ffi::OsStr::from_bytes(bytes).to_os_string();
        let is_dir = match entry.file_type() {
            Some(kind) => kind == nix::dir::Type::Directory,
            None => {
                nix::sys::stat::fstatat(&dir, Path::new(&entry_name), AtFlags::AT_SYMLINK_NOFOLLOW)
                    .is_ok_and(|found| {
                        nix::sys::stat::SFlag::from_bits_truncate(found.st_mode)
                            .contains(nix::sys::stat::SFlag::S_IFDIR)
                    })
            }
        };
        left.push((entry_name, is_dir));
    }
    Ok(Level {
        dir,
        name: name.to_os_string(),
        left,
    })
}

/// Remove the directory `name` in the open directory `parent`, with all it holds: each entry
/// through the directory opened above it, no link followed (a link is removed as a file), with no
/// bound on the depth (ruling 1 of lane HOOKS-ENV, the Claude reviewer's finding 7: a bound of 64
/// left a deeper stale entry for good). It walks down holding one handle per level it is in,
/// iteratively, and removes each directory once it is empty.
fn remove_tree_at(parent: &File, name: &Path) -> std::io::Result<()> {
    use nix::unistd::UnlinkatFlags;
    let mut levels = vec![level_at(parent, name.as_os_str())?];
    while let Some(top) = levels.last_mut() {
        match top.left.pop() {
            Some((entry, true)) => {
                let below = level_at(&top.dir, &entry)?;
                levels.push(below);
            }
            Some((entry, false)) => {
                nix::unistd::unlinkat(&top.dir, Path::new(&entry), UnlinkatFlags::NoRemoveDir)?;
            }
            None => {
                let done = levels.pop().expect("a level is there");
                let above: &File = levels.last().map_or(parent, |level| &level.dir);
                nix::unistd::unlinkat(above, Path::new(&done.name), UnlinkatFlags::RemoveDir)?;
            }
        }
    }
    Ok(())
}

/// Remove the scratch directories that processes which were killed left behind, directly in the
/// open directory `at`: its entries are listed, locked and removed through it, never by its name,
/// so what is cleared is cleared in the directory that was checked, whatever its name names by
/// then (lane HOOKS-ENV, register KI-366). One this build makes is locked by its process for as
/// long as it is used ([`MadeDir::make_in`]): a lock that can be taken means its owner is gone,
/// and only then is it removed, under that lock. A directory named `tmp-<pid>` is a build's before
/// 0.11.0, which locks nothing: it is removed when `/proc` says that process is gone (independent
/// review of the hooks, HR-L-1). Only a directory is removed, never what a link of that name
/// points at.
fn clear_stale_at(at: &HeldDir) {
    let Ok(names) = at.names(STALE_LOOKED_AT) else {
        return;
    };
    let proc = Path::new("/proc/self").exists();
    for (name, is_dir) in names {
        let Some(rest) = name.to_str().and_then(|name| name.strip_prefix("tmp-")) else {
            continue;
        };
        if !is_dir {
            continue;
        }
        let ours = rest.strip_prefix('r').is_some_and(|hex| {
            hex.len() == 16 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        });
        let name = Path::new(&name);
        if ours {
            if let Ok(lock) = at.lock_dir(name) {
                let _ = at.remove_tree(name);
                drop(lock);
            }
        } else if proc
            && !rest.is_empty()
            && rest.bytes().all(|b| b.is_ascii_digit())
            && !Path::new("/proc").join(rest).exists()
        {
            let _ = at.remove_tree(name);
        }
    }
}

/// 16 hex digits no other process can foresee: the keys of the standard library's hasher are
/// drawn from the system's randomness.
fn random_hex() -> String {
    use std::hash::{BuildHasher as _, Hasher as _};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u32(std::process::id());
    format!("{:016x}", hasher.finish())
}

/// Why [`MadeDir::make_in`] made nothing. Its words are those of what failed.
#[derive(Debug)]
pub enum MadeDirError {
    /// Making the directory failed.
    Io(std::io::Error),
    /// Locking the directory failed.
    Lock(Errno),
    /// Every name drawn was taken.
    EveryNameTaken,
}

impl std::fmt::Display for MadeDirError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(out, "{error}"),
            Self::Lock(errno) => write!(out, "{errno}"),
            Self::EveryNameTaken => write!(out, "every name drawn was taken"),
        }
    }
}

/// A directory of this process, of mode 0700, made in a held directory, locked while it is used
/// (where the file system has locks), and removed through the held directory when this is
/// dropped, whatever the held directory's name names by then. A process that was killed leaves
/// its directory behind, unlocked; the next [`MadeDir::make_in`] in the same directory removes it.
pub struct MadeDir {
    /// The directory it was made in.
    parent: HeldDir,
    /// Its name there.
    name: PathBuf,
    /// The parent's name joined with its name ([`MadeDir::path_for_exec`]).
    path: PathBuf,
    /// Its device and inode where they were read when it was made.
    id: Option<(i128, i128)>,
    #[expect(dead_code, reason = "held for its lock")]
    lock: Option<Flock<File>>,
}

impl std::fmt::Debug for MadeDir {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.debug_struct("MadeDir")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl MadeDir {
    /// A directory of this process in the held directory `parent`: the stale entries of killed
    /// processes cleared ([`clear_stale_at`]) and the new directory made (mode 0700, a name taken
    /// never used again, a link there never followed), locked and checked, all through `parent`.
    ///
    /// `parent` must be a directory of the product's own: stale entries of the two scratch forms
    /// in it are removed.
    ///
    /// # Errors
    /// What making or locking it answered, or [`MadeDirError::EveryNameTaken`].
    pub fn make_in(parent: HeldDir) -> Result<Self, MadeDirError> {
        clear_stale_at(&parent);
        for _ in 0..NAMES_DRAWN {
            let name = PathBuf::from(format!("{SCRATCH_PREFIX}{}", random_hex()));
            match parent.make_private_dir(&name) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(MadeDirError::Io(e)),
            }
            let path = parent.child_name_for_messages_only(&name);
            match parent.lock_dir(&name) {
                // The directory locked must be the one at the name: a process clearing what was
                // left may have taken the lock between the making and here, and removed it.
                Ok(lock) => {
                    let there = parent.child_identity(&name);
                    let held = lock
                        .metadata()
                        .map(|held| (i128::from(held.dev()), i128::from(held.ino())));
                    if let (Ok(there), Ok(held)) = (there, held)
                        && there == held
                    {
                        return Ok(Self {
                            parent,
                            name,
                            path,
                            id: Some(held),
                            lock: Some(lock),
                        });
                    }
                }
                Err(Errno::EWOULDBLOCK | Errno::ENOENT) => {}
                // a file system with no locks: as before 0.11.0, with no owner to tell
                Err(errno) if no_locks_here(errno) => {
                    let id = parent.child_identity(&name).ok();
                    return Ok(Self {
                        parent,
                        name,
                        path,
                        id,
                        lock: None,
                    });
                }
                Err(errno) => return Err(MadeDirError::Lock(errno)),
            }
        }
        Err(MadeDirError::EveryNameTaken)
    }

    /// `path_for_exec` returns the name an external program can be given; it does not prove that
    /// the name still denotes this held directory. The server integration is planned for C3. It
    /// must check `still_named` immediately before each spawn that uses `path_for_exec`. C2's
    /// hooks continue to pass paths to Git and the judge without that pre-spawn check. Existing
    /// hook callers do not yet make that check and remain subject to the documented same-account
    /// pathname-replacement limit.
    #[must_use]
    pub fn path_for_exec(&self) -> &Path {
        &self.path
    }

    /// Whether [`MadeDir::path_for_exec`] names this directory at the look: the device and inode
    /// at that name, a link not followed, equal to those read when it was made (`false` where
    /// they could not be read then, on a file system with no locks).
    #[must_use]
    pub fn still_named(&self) -> bool {
        self.id.is_some_and(|id| {
            std::fs::symlink_metadata(&self.path)
                .is_ok_and(|there| (i128::from(there.dev()), i128::from(there.ino())) == id)
        })
    }

    /// Whether the name of the directory it was made in still names that directory
    /// ([`HeldDir::still_named`]).
    #[must_use]
    pub fn parent_still_named(&self) -> bool {
        self.parent.still_named()
    }

    /// The name of the directory it was made in, for messages only: **not safe for file system
    /// authority**.
    #[must_use]
    pub fn parent_name_for_messages_only(&self) -> &Path {
        self.parent.name_for_messages_only()
    }
}

impl Drop for MadeDir {
    fn drop(&mut self) {
        let _ = self.parent.remove_tree(&self.name);
    }
}

#[cfg(test)]
mod tests;
