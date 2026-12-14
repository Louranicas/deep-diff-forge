//! The descriptors above 2 a process holds open across `exec`, read completely, and a restart of a
//! program without them (lane GDOOR of 0.11.2, register KI-457; Vesper's answer 0, sections 1 and
//! 2, and her ruling on KI-460: "one parser, one error model and one set of bounds", shared by
//! every caller that starts a child).
//!
//! [`inheritable`] is one complete reading of the calling thread's descriptor table on Linux:
//! `/proc/thread-self/fd` read to its end through a held directory handle, then the `flags` field
//! of each listed descriptor above 2 in its `/proc/thread-self/fdinfo` record, opened relative to
//! a second held handle, never through a path resolved again for each entry. A descriptor is
//! inheritable when the typed `O_CLOEXEC` bit is clear in its unique, parsed record. Every entry,
//! name, open, read, parse or bound error is an [`Uncertain`], never absence, and no error is
//! retried: an error never shortens the list. Nothing of a descriptor but its number leaves this
//! module: no target, identity or kind. `/proc/thread-self` names the calling thread's own table
//! also after the thread-group leader has exited, when `/proc/self/fd` lists nothing (register
//! KI-462; Vesper's answer 2 on lane GDOOR, section 1). It is a Linux 3.17 or later procfs
//! interface: where it, its `fd` or its `fdinfo` is absent, hidden or unreadable the reading is
//! [`Uncertain::Directory`], with no other path tried. The held `/proc/thread-self` handle must be
//! of a procfs: `fstatfs` on it must report `PROC_SUPER_MAGIC` before anything below it is read;
//! another filesystem mounted at `/proc` is [`Uncertain::Directory`] too (Vesper's answer 3 on
//! lane PDOOR, section 4, N5).
//!
//! A completed listing must name each of the reading's own three held descriptors (the
//! `/proc/thread-self` handle and the `fd` and `fdinfo` handles below it), whatever their numbers,
//! 0 to 2 included; a listing that is empty, holds only `.` and `..`, or lacks any of the three is
//! [`Uncertain::Entry`], in both modes, and is not listed again. The three are close-on-exec and
//! are never returned.
//!
//! The one exception is the caller's to choose, by [`Mode`] (Vesper's answer 1 on lane PDOOR's
//! question, section 1): in [`Mode::ConcurrentSpawn`], the reading at a library boundary before a
//! child is started in a process that may have other threads, `ENOENT` when a listed number's
//! record is opened or while that open record is read means the number was closed during the
//! reading, and it is omitted; every other error still refuses, and nothing is read again or
//! listed a second time. [`Mode::EntryStrict`], the reading at a door where no other thread
//! exists, refuses on that `ENOENT` too. There is no default.
//!
//! At a direct library child boundary, DDF takes one bounded descriptor snapshot while an embedding
//! process may have other threads. A descriptor number listed by that snapshot and then lost with
//! `ENOENT` while its metadata is opened or read is treated as closed; every other incomplete or
//! malformed record refuses. Another thread can close, reuse or create a descriptor after it was
//! observed and before the program starts, so embedders that require an atomic boundary must
//! serialize descriptor mutation with child creation.
//!
//! [`restart`] starts a program through `posix_spawn` with a close action for each descriptor a
//! reading returned and waits for it. The close actions run in the child between fork and exec,
//! so they need no descriptor made from a number (`unsafe`, forbidden in this workspace). Which
//! marker names a restarted program, which words a refusal carries and how a restarted program
//! checks its own table are the caller's.
//!
//! A reading is a snapshot: another thread of the same process can create, close or clear
//! close-on-exec on a descriptor after it. A caller states what its own interval between the
//! reading and its child's start guarantees.
use nix::fcntl::OFlag;
use std::ffi::CString;
use std::fmt;
use std::os::fd::RawFd;
use std::path::Path;
use std::time::Duration;

/// Why a reading did not complete. It carries no descriptor number, target, identity or kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Uncertain {
    /// `/proc/thread-self`, `/proc/thread-self/fd` or `/proc/thread-self/fdinfo` could not be
    /// opened.
    Directory,
    /// The directory listing returned an error for an entry, or the completed listing lacks one of
    /// the reading's own three held descriptors (an empty listing among them).
    Entry,
    /// An entry's name is not a decimal descriptor number, does not fit one, or is listed twice.
    Name,
    /// A listed descriptor's `fdinfo` record could not be opened or read (in
    /// [`Mode::ConcurrentSpawn`], for a reason other than `ENOENT`).
    Record,
    /// The record has no `flags:` field, more than one, or one that is not octal digits fitting
    /// the platform's flag type.
    Flags,
    /// More entries, more bytes or more time than [`BOUNDS`] allows.
    Bound,
}
impl fmt::Display for Uncertain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Directory => "the descriptor directories could not be opened",
            Self::Entry => "the descriptor listing returned an error",
            Self::Name => "the descriptor listing held a name that is not a descriptor number",
            Self::Record => "a descriptor's record could not be read",
            Self::Flags => "a descriptor's record has no single well-formed flags field",
            Self::Bound => "the descriptor reading exceeded its bounds",
        })
    }
}
impl std::error::Error for Uncertain {}

/// Which rule a reading applies to a listed descriptor whose record is lost with `ENOENT` (Vesper's
/// answer 1 on lane PDOOR's question, section 1). The caller names it at every reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The authoritative first door of a process, before any thread of its own exists: nothing
    /// should close a listed descriptor, so `ENOENT` at its record's open or read is
    /// [`Uncertain::Record`] and refuses.
    EntryStrict,
    /// A library or pre-spawn boundary in a process that may have other threads: `ENOENT` at a
    /// listed descriptor's record's open or read means another thread closed it during the
    /// reading, and the number is omitted; every other error is still [`Uncertain`].
    ConcurrentSpawn,
}

/// The bounds of one reading: exceeding one refuses; it never returns a partial list.
#[derive(Debug, Clone, Copy)]
pub struct Bounds {
    /// Directory entries, `.` and `..` included.
    pub entries: usize,
    /// Bytes of one `fdinfo` record.
    pub record_bytes: usize,
    /// Bytes of every record together.
    pub total_bytes: usize,
    /// Wall time from the first open to the last parse.
    pub time: Duration,
}

/// The procfs directory of the calling thread that every reading opens and holds (Linux 3.17 or
/// later); there is no other.
const PROCFS: &str = "/proc/thread-self";

/// The bounds of every reading.
pub const BOUNDS: Bounds = Bounds {
    entries: 16_384,
    record_bytes: 64 * 1024,
    total_bytes: 16 * 1024 * 1024,
    time: Duration::from_secs(5),
};

/// The inheritable descriptors above 2 from one complete reading of `names` (the directory's
/// entries, in its order, as read) and `record` (the `fdinfo` record of one listed descriptor,
/// at most the bytes it is given plus one), under `bounds`, with `elapsed` the time since the
/// reading began, by the rule of `mode`. Every listed name is read before any record; then every
/// number of `held` (the reading's own held descriptors) must have been listed, else
/// [`Uncertain::Entry`]. Pure: [`inheritable`] gives it the calling thread's own table and its
/// three held descriptors.
fn inheritable_from<N, R>(
    mode: Mode,
    held: &[RawFd],
    names: N,
    mut record: R,
    bounds: &Bounds,
    elapsed: &mut dyn FnMut() -> Duration,
) -> Result<Vec<RawFd>, Uncertain>
where
    N: IntoIterator<Item = std::io::Result<Vec<u8>>>,
    R: FnMut(RawFd, usize) -> std::io::Result<Vec<u8>>,
{
    let mut listed: Vec<RawFd> = Vec::new();
    let mut entries = 0usize;
    for name in names {
        entries = entries.checked_add(1).ok_or(Uncertain::Bound)?;
        if entries > bounds.entries || elapsed() > bounds.time {
            return Err(Uncertain::Bound);
        }
        let name = name.map_err(|_| Uncertain::Entry)?;
        if name == b"." || name == b".." {
            continue;
        }
        let number = descriptor_number(&name)?;
        if listed.contains(&number) {
            return Err(Uncertain::Name);
        }
        listed.push(number);
    }
    // The self-evidence check: a view of the calling thread's live table lists the reading's own
    // held descriptors; one that does not (an empty listing among them) is no view of it.
    if held.iter().any(|number| !listed.contains(number)) {
        return Err(Uncertain::Entry);
    }
    let mut total = 0usize;
    let mut found = Vec::new();
    for number in listed.into_iter().filter(|number| *number > 2) {
        let limit = bounds
            .record_bytes
            .min(bounds.total_bytes.saturating_sub(total));
        let bytes = match record(number, limit) {
            Ok(bytes) => bytes,
            Err(error)
                if mode == Mode::ConcurrentSpawn
                    && error.raw_os_error() == Some(nix::libc::ENOENT) =>
            {
                // Closed by another thread after the listing: omitted, not read again.
                #[cfg(test)]
                testing::omitted();
                if elapsed() > bounds.time {
                    return Err(Uncertain::Bound);
                }
                continue;
            }
            Err(_) => return Err(Uncertain::Record),
        };
        if bytes.len() > limit {
            return Err(Uncertain::Bound);
        }
        total = total.checked_add(bytes.len()).ok_or(Uncertain::Bound)?;
        if elapsed() > bounds.time {
            return Err(Uncertain::Bound);
        }
        if !flags(&bytes)?.contains(OFlag::O_CLOEXEC) {
            found.push(number);
        }
    }
    Ok(found)
}

/// A directory entry's name as a descriptor number: ASCII decimal digits only, no sign, fitting
/// [`RawFd`].
fn descriptor_number(name: &[u8]) -> Result<RawFd, Uncertain> {
    if name.is_empty() || !name.iter().all(u8::is_ascii_digit) {
        return Err(Uncertain::Name);
    }
    name.iter().try_fold(0 as RawFd, |number, digit| {
        number
            .checked_mul(10)
            .and_then(|number| number.checked_add(RawFd::from(digit - b'0')))
            .ok_or(Uncertain::Name)
    })
}

/// The open flags of one `fdinfo` record: exactly one line `flags:` followed by blanks and octal
/// digits only, the value fitting the platform's flag type.
fn flags(record: &[u8]) -> Result<OFlag, Uncertain> {
    let text = std::str::from_utf8(record).map_err(|_| Uncertain::Flags)?;
    let mut fields = text.lines().filter_map(|line| line.strip_prefix("flags:"));
    let (Some(field), None) = (fields.next(), fields.next()) else {
        return Err(Uncertain::Flags);
    };
    let digits = field.trim_start_matches([' ', '\t']);
    if digits.is_empty() || !digits.bytes().all(|digit| matches!(digit, b'0'..=b'7')) {
        return Err(Uncertain::Flags);
    }
    let value = digits.bytes().try_fold(0u32, |value, digit| {
        value
            .checked_mul(8)
            .and_then(|value| value.checked_add(u32::from(digit - b'0')))
            .ok_or(Uncertain::Flags)
    })?;
    let bits = nix::libc::c_int::try_from(value).map_err(|_| Uncertain::Flags)?;
    Ok(OFlag::from_bits_retain(bits))
}

/// `held`, an open `/proc/thread-self` handle, is of a procfs: `fstatfs` on it reports
/// `PROC_SUPER_MAGIC` (in a test, the type its seam gives); anything else, its error included, is
/// [`Uncertain::Directory`].
fn procfs(held: &impl std::os::fd::AsFd) -> Result<(), Uncertain> {
    let kind = nix::sys::statfs::fstatfs(held)
        .map_err(|_| Uncertain::Directory)?
        .filesystem_type();
    #[cfg(test)]
    let kind = testing::filesystem_type().unwrap_or(kind);
    if kind == nix::sys::statfs::PROC_SUPER_MAGIC {
        Ok(())
    } else {
        Err(Uncertain::Directory)
    }
}

/// The bounds of one reading: [`BOUNDS`], or a test's (its `Bound` fault allows no entry; its
/// bounds seam gives its own).
fn reading_bounds(fault: Option<Uncertain>) -> Bounds {
    let bounds = if fault == Some(Uncertain::Bound) {
        Bounds {
            entries: 0,
            ..BOUNDS
        }
    } else {
        BOUNDS
    };
    #[cfg(test)]
    let bounds = testing::bounds().unwrap_or(bounds);
    bounds
}

/// The inheritable descriptors above 2 the calling thread's descriptor table holds now, from one
/// complete reading of `/proc/thread-self` under [`BOUNDS`], by the rule of `mode` (see the
/// module).
///
/// # Errors
/// [`Uncertain`] for every error of the reading but the one `mode` names; it is never retried.
#[expect(
    clippy::disallowed_methods,
    reason = "the descriptor reading's door: times the reading against its bound"
)]
pub fn inheritable(mode: Mode) -> Result<Vec<RawFd>, Uncertain> {
    use nix::fcntl::{open, openat};
    use nix::sys::stat::Mode as Permissions;
    use std::io::Read as _;
    #[cfg(test)]
    let fault = testing::fault();
    #[cfg(not(test))]
    let fault: Option<Uncertain> = None;
    let start = std::time::Instant::now();
    let bounds = reading_bounds(fault);
    let directory = OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC;
    #[cfg(test)]
    testing::opened(PROCFS);
    let proc_self =
        open(PROCFS, directory, Permissions::empty()).map_err(|_| Uncertain::Directory)?;
    procfs(&proc_self)?;
    let fd = if fault == Some(Uncertain::Directory) {
        "fd-injected-missing"
    } else {
        "fd"
    };
    let listing = openat(
        &proc_self,
        fd,
        directory | OFlag::O_NOFOLLOW,
        Permissions::empty(),
    )
    .map_err(|_| Uncertain::Directory)?;
    let records = openat(
        &proc_self,
        "fdinfo",
        directory | OFlag::O_NOFOLLOW,
        Permissions::empty(),
    )
    .map_err(|_| Uncertain::Directory)?;
    let held = [
        std::os::fd::AsRawFd::as_raw_fd(&proc_self),
        std::os::fd::AsRawFd::as_raw_fd(&listing),
        std::os::fd::AsRawFd::as_raw_fd(&records),
    ];
    let mut listing = nix::dir::Dir::from_fd(listing).map_err(|_| Uncertain::Directory)?;
    // Every name is read to the end first, while the listing is held: the records opened later are
    // not in it, and every listed descriptor is still open while its record is read.
    let mut names: Vec<std::io::Result<Vec<u8>>> = listing
        .iter()
        .take(bounds.entries.saturating_add(1))
        .map(|entry| {
            entry
                .map(|entry| entry.file_name().to_bytes().to_vec())
                .map_err(std::io::Error::from)
        })
        .collect();
    match fault {
        Some(Uncertain::Entry) => names.push(Err(std::io::Error::other("an injected entry error"))),
        Some(Uncertain::Name) => names.push(Ok(b"3x".to_vec())),
        _ => {}
    }
    #[cfg(test)]
    testing::listing(&mut names, held);
    #[cfg(test)]
    testing::after_listing();
    #[cfg(test)]
    let other = testing::other_error();
    let record = |number: RawFd, limit: usize| -> std::io::Result<Vec<u8>> {
        let number = if fault == Some(Uncertain::Record) {
            RawFd::MAX
        } else {
            number
        };
        #[cfg_attr(not(test), expect(unused_mut, reason = "a test's seam changes them"))]
        let (mut name, mut open_flags) = (
            number.to_string(),
            OFlag::O_RDONLY | OFlag::O_CLOEXEC | OFlag::O_NOFOLLOW,
        );
        #[cfg(test)]
        match other {
            Some(testing::Point::Open) => open_flags |= OFlag::O_DIRECTORY,
            Some(testing::Point::Read) => name = ".".into(),
            None => {}
        }
        let file = openat(&records, name.as_str(), open_flags, Permissions::empty())?;
        #[cfg(test)]
        testing::after_open(number);
        let mut bytes = Vec::new();
        std::fs::File::from(file)
            .take(u64::try_from(limit).unwrap_or(u64::MAX).saturating_add(1))
            .read_to_end(&mut bytes)?;
        if fault == Some(Uncertain::Flags) {
            bytes.clear();
            bytes.extend_from_slice(b"pos:\t0\n");
        }
        Ok(bytes)
    };
    let found = inheritable_from(mode, &held, names, record, &bounds, &mut || start.elapsed());
    #[cfg(test)]
    testing::end_step();
    drop(listing);
    found
}

/// The variables a caller of [`restart`] reserves as its marker (the name is the caller's): no
/// program a launcher of this crate starts is given one ([`reserved`]).
static RESERVED: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());

/// Reserve `name`, the variable by which a caller of [`restart`] tells the started program that
/// it was re-started: from now on this crate's launchers (the Git admission's `git version`)
/// remove it from every program they start, as the caller's own launchers must.
pub fn reserve(name: &'static str) {
    let mut reserved = RESERVED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !reserved.contains(&name) {
        reserved.push(name);
    }
}

/// The variables reserved by [`reserve`]: a launcher removes each from the program it starts.
#[must_use]
pub fn reserved() -> Vec<&'static str> {
    RESERVED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Start `program` with `args` and `env` through `posix_spawn`, with a close action for each of
/// `inherited` (a reading's list: [`inheritable`]), wait for it and return its exit status (128
/// plus the number of the signal that ended it). The caller decides what the started program is
/// told and how it checks its own table; between the reading and this call the caller creates and
/// closes no descriptor that is open across `exec`.
///
/// # Errors
/// A close action that cannot be added (a number out of range), a spawn that fails (the program
/// cannot be executed among them) or a wait that fails.
pub fn restart(
    inherited: &[RawFd],
    program: &Path,
    args: &[CString],
    env: &[CString],
) -> std::io::Result<i32> {
    use nix::spawn::{PosixSpawnAttr, PosixSpawnFileActions, posix_spawn};
    use nix::sys::wait::{WaitStatus, waitpid};
    let mut actions = PosixSpawnFileActions::init()?;
    for descriptor in inherited {
        actions.add_close(*descriptor)?;
    }
    let attributes = PosixSpawnAttr::init()?;
    #[cfg(test)]
    testing::between_plan_and_spawn();
    let child = posix_spawn(program, &actions, &attributes, args, env)?;
    loop {
        match waitpid(child, None) {
            Ok(WaitStatus::Exited(_, code)) => return Ok(code),
            Ok(WaitStatus::Signaled(_, signal, _)) => {
                return Ok(128_i32.saturating_add(signal as i32));
            }
            Ok(_) | Err(nix::errno::Errno::EINTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

/// The seams of this module's own tests: a fault the next reading on this thread is given, and a
/// step run between [`restart`]'s plan and its spawn (Vesper's answer 0, section 4, item 6).
#[cfg(test)]
#[cfg_attr(
    not(target_os = "linux"),
    expect(
        dead_code,
        reason = "off Linux only the reading's own seams are used: its members read /proc"
    )
)]
mod testing {
    use super::Uncertain;
    use std::cell::{Cell, RefCell};
    /// Where a reading's record of the first descriptor above 2 gets a real error that is not
    /// `ENOENT`: its open (`ENOTDIR`) or its read (`EISDIR`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum Point {
        Open,
        Read,
    }
    type Step = Box<dyn FnMut(Option<super::RawFd>)>;
    /// A change a test makes to a reading's completed listing, given the reading's three held
    /// descriptors.
    type Listing = Box<dyn FnOnce(&mut Vec<std::io::Result<Vec<u8>>>, [super::RawFd; 3])>;
    thread_local! {
        static LISTING: RefCell<Option<Listing>> = const { RefCell::new(None) };
        static BOUNDS: Cell<Option<super::Bounds>> = const { Cell::new(None) };
        static OPENED: Cell<Option<&'static str>> = const { Cell::new(None) };
        static FAULT: Cell<Option<Uncertain>> = const { Cell::new(None) };
        static BETWEEN: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
        static OTHER: Cell<Option<Point>> = const { Cell::new(None) };
        static STEP: RefCell<Option<Step>> = const { RefCell::new(None) };
        static OMITTED: Cell<usize> = const { Cell::new(0) };
        static KIND: Cell<Option<nix::sys::statfs::FsType>> = const { Cell::new(None) };
    }
    /// Give this thread's next reading `kind` as the filesystem type of its held procfs handle.
    pub(super) fn give_filesystem_type(kind: nix::sys::statfs::FsType) {
        KIND.set(Some(kind));
    }
    /// The type a test gave (taken), else `None`.
    pub(super) fn filesystem_type() -> Option<nix::sys::statfs::FsType> {
        KIND.take()
    }
    /// Give this thread's next reading `change`, made to its completed listing (with its three
    /// held descriptors) before the listing is judged.
    pub(super) fn give_listing(
        change: impl FnOnce(&mut Vec<std::io::Result<Vec<u8>>>, [super::RawFd; 3]) + 'static,
    ) {
        LISTING.set(Some(Box::new(change)));
    }
    /// The reading's listing is complete: the change a test gave, taken and made.
    pub(super) fn listing(names: &mut Vec<std::io::Result<Vec<u8>>>, held: [super::RawFd; 3]) {
        if let Some(change) = LISTING.with_borrow_mut(Option::take) {
            change(names, held);
        }
    }
    /// Give this thread's next reading `bounds` in place of [`super::BOUNDS`], its listing's
    /// entry sentinel included.
    pub(super) fn give_bounds(bounds: super::Bounds) {
        BOUNDS.set(Some(bounds));
    }
    /// The bounds a test gave this thread's next reading, taken.
    pub(super) fn bounds() -> Option<super::Bounds> {
        BOUNDS.take()
    }
    /// The reading opens `path` as its procfs directory.
    pub(super) fn opened(path: &'static str) {
        OPENED.set(Some(path));
    }
    /// The procfs directory this thread's last reading opened, taken.
    pub(super) fn take_opened() -> Option<&'static str> {
        OPENED.take()
    }
    /// The real error this thread's next reading gives its first record, taken.
    pub(super) fn other_error() -> Option<Point> {
        OTHER.take()
    }
    /// Give this thread's next reading a real error other than `ENOENT` at `point` of its first
    /// record.
    pub(super) fn give_other_error(point: Point) {
        OTHER.set(Some(point));
    }
    /// Give this thread's next reading `step`, run once after its listing (with `None`) and once
    /// after each record's open, before its read (with the record's number); taken by the
    /// reading's end.
    pub(super) fn give_step(step: impl FnMut(Option<super::RawFd>) + 'static) {
        STEP.set(Some(Box::new(step)));
    }
    /// The reading's listing is complete.
    pub(super) fn after_listing() {
        STEP.with_borrow_mut(|step| {
            if let Some(step) = step {
                step(None);
            }
        });
    }
    /// The record of `number` is open and not yet read.
    pub(super) fn after_open(number: super::RawFd) {
        STEP.with_borrow_mut(|step| {
            if let Some(step) = step {
                step(Some(number));
            }
        });
    }
    /// Take this thread's step (the reading's end).
    pub(super) fn end_step() {
        STEP.set(None);
    }
    /// A listed number lost with `ENOENT` was omitted (a concurrent reading).
    pub(super) fn omitted() {
        OMITTED.set(OMITTED.get() + 1);
    }
    /// The numbers this thread's readings have omitted, taken.
    pub(super) fn take_omitted() -> usize {
        OMITTED.take()
    }
    /// The fault this thread's next reading is given, taken: one reading only, so a reading made
    /// again after an error would not fail again.
    pub(super) fn fault() -> Option<Uncertain> {
        FAULT.take()
    }
    /// Give the next reading on this thread `fault` at the place it names: the listing's open
    /// (`Directory`), an entry error or a name that is not a number appended to the listing
    /// (`Entry`, `Name`), each record opened under a number no descriptor has (`Record`), each
    /// record without its `flags:` field (`Flags`), no entry allowed (`Bound`).
    pub(super) fn give_fault(fault: Uncertain) {
        FAULT.set(Some(fault));
    }
    /// Run the step a test gave, once.
    pub(super) fn between_plan_and_spawn() {
        if let Some(step) = BETWEEN.with_borrow_mut(Option::take) {
            step();
        }
    }
    /// Give this thread's next [`super::restart`] `step`, run between its plan and its spawn.
    pub(super) fn give_between(step: impl FnOnce() + 'static) {
        BETWEEN.set(Some(Box::new(step)));
    }
}

/// Every kind of [`Uncertain`].
#[cfg(all(test, target_os = "linux"))]
const EVERY: [Uncertain; 6] = [
    Uncertain::Directory,
    Uncertain::Entry,
    Uncertain::Name,
    Uncertain::Record,
    Uncertain::Flags,
    Uncertain::Bound,
];

/// Lane GDOOR (KI-457; Vesper's answer 0, section 4, items 1 and 6, and section 2, D4 and D5):
/// the reading's rules on given tables (pure), and on this process's own in a clean re-run. Linux
/// only: the reading is of Linux's `/proc` (off Linux it is refused, as `Directory`).
#[cfg(all(test, target_os = "linux"))]
mod tests;
