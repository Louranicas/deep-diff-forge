//! The descriptors above 2 a process holds open across `exec`, read completely, and a restart of a
//! program without them (lane GDOOR of 0.11.2, register KI-457; Vesper's answer 0, sections 1 and
//! 2, and her ruling on KI-460: "one parser, one error model and one set of bounds", shared by
//! every caller that starts a child).
//!
//! [`inheritable`] is one complete reading of this process's table on Linux: `/proc/self/fd` read
//! to its end through a held directory handle, then the `flags` field of each listed descriptor
//! above 2 in its `/proc/self/fdinfo` record, opened relative to a second held handle, never
//! through a path resolved again for each entry. A descriptor is inheritable when the typed
//! `O_CLOEXEC` bit is clear in its unique, parsed record. Every entry, name, open, read, parse or
//! bound error is an [`Uncertain`], never absence, and no error is retried: an error never
//! shortens the list. Nothing of a descriptor but its number leaves this module: no target,
//! identity or kind. A system without a readable `/proc` gets [`Uncertain::Directory`].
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
    /// `/proc/self`, `/proc/self/fd` or `/proc/self/fdinfo` could not be opened.
    Directory,
    /// The directory listing returned an error for an entry.
    Entry,
    /// An entry's name is not a decimal descriptor number, does not fit one, or is listed twice.
    Name,
    /// A listed descriptor's `fdinfo` record could not be opened or read.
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
/// reading began. Every listed name is read before any record. Pure: [`inheritable`] gives it
/// the process's own table.
fn inheritable_from<N, R>(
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
    let mut total = 0usize;
    let mut found = Vec::new();
    for number in listed.into_iter().filter(|number| *number > 2) {
        let limit = bounds
            .record_bytes
            .min(bounds.total_bytes.saturating_sub(total));
        let bytes = record(number, limit).map_err(|_| Uncertain::Record)?;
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

/// The inheritable descriptors above 2 this process holds now, from one complete reading of its
/// own table under [`BOUNDS`] (see the module).
///
/// # Errors
/// [`Uncertain`] for every error of the reading; it is never retried.
#[expect(
    clippy::disallowed_methods,
    reason = "the descriptor reading's door: times the reading against its bound"
)]
pub fn inheritable() -> Result<Vec<RawFd>, Uncertain> {
    use nix::fcntl::{open, openat};
    use nix::sys::stat::Mode;
    use std::io::Read as _;
    #[cfg(test)]
    let fault = testing::fault();
    #[cfg(not(test))]
    let fault: Option<Uncertain> = None;
    let start = std::time::Instant::now();
    let directory = OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC;
    let proc_self =
        open("/proc/self", directory, Mode::empty()).map_err(|_| Uncertain::Directory)?;
    let fd = if fault == Some(Uncertain::Directory) {
        "fd-injected-missing"
    } else {
        "fd"
    };
    let listing = openat(&proc_self, fd, directory | OFlag::O_NOFOLLOW, Mode::empty())
        .map_err(|_| Uncertain::Directory)?;
    let records = openat(
        &proc_self,
        "fdinfo",
        directory | OFlag::O_NOFOLLOW,
        Mode::empty(),
    )
    .map_err(|_| Uncertain::Directory)?;
    let mut listing = nix::dir::Dir::from_fd(listing).map_err(|_| Uncertain::Directory)?;
    // Every name is read to the end first, while the listing is held: the records opened later are
    // not in it, and every listed descriptor is still open while its record is read.
    let mut names: Vec<std::io::Result<Vec<u8>>> = listing
        .iter()
        .take(BOUNDS.entries.saturating_add(1))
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
    let record = |number: RawFd, limit: usize| -> std::io::Result<Vec<u8>> {
        let number = if fault == Some(Uncertain::Record) {
            RawFd::MAX
        } else {
            number
        };
        let file = openat(
            &records,
            number.to_string().as_str(),
            OFlag::O_RDONLY | OFlag::O_CLOEXEC | OFlag::O_NOFOLLOW,
            Mode::empty(),
        )?;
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
    let bounds = if fault == Some(Uncertain::Bound) {
        Bounds {
            entries: 0,
            ..BOUNDS
        }
    } else {
        BOUNDS
    };
    let found = inheritable_from(names, record, &bounds, &mut || start.elapsed());
    drop(listing);
    found
}

/// The variable by which the product's one descriptor door (lane PDOOR of 0.11.2, register
/// KI-460; Vesper's answer 0 on its plan, section 1) tells the controller it restarted that it was
/// restarted: the decimal process id of the controller that waits for it. It is private to that
/// door: every program the product starts is started without it, and a controller accepts it only
/// when it names its own waiting parent.
pub const RESTARTED_BY: &str = "DDF_RESTARTED_BY";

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

/// How a program [`restart_ended`] started ended: its exit code, or the signal that ended it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// It exited with this code.
    Exited(i32),
    /// This signal ended it.
    Signaled(nix::sys::signal::Signal),
}

impl Ended {
    /// The status a shell reports for it: the exit code, or 128 plus the signal's number.
    #[must_use]
    pub fn code(self) -> i32 {
        match self {
            Self::Exited(code) => code,
            Self::Signaled(signal) => 128_i32.saturating_add(signal as i32),
        }
    }
}

/// End this process as the program it restarted ended (lane PDOOR of 0.11.2, register KI-460;
/// Vesper's answer 0 on its plan, section 3, option (ii)): exit with its code; or, where a signal
/// ended it, unblock that signal and raise it here, so the caller that waits for this process
/// sees the same signal. Where the raised signal does not end this process (its disposition here
/// ignores it), exit with [`Ended::code`]. Call it only where this process has no other thread
/// whose state matters: nothing is flushed or dropped.
pub fn end_as(ended: Ended) -> ! {
    if let Ended::Signaled(signal) = ended {
        let mut set = nix::sys::signal::SigSet::empty();
        set.add(signal);
        let _ = set.thread_unblock();
        let _ = nix::sys::signal::raise(signal);
    }
    std::process::exit(ended.code())
}

/// Start `program` with `args` and `env` through `posix_spawn`, with a close action for each of
/// `inherited` (a reading's list: [`inheritable`]), wait for it and return its exit status (128
/// plus the number of the signal that ended it): [`restart_ended`]'s [`Ended::code`].
///
/// # Errors
/// As [`restart_ended`].
pub fn restart(
    inherited: &[RawFd],
    program: &Path,
    args: &[CString],
    env: &[CString],
) -> std::io::Result<i32> {
    restart_ended(inherited, program, args, env).map(Ended::code)
}

/// Start `program` with `args` and `env` through `posix_spawn`, with a close action for each of
/// `inherited` (a reading's list: [`inheritable`]), wait for it and return how it ended. The
/// caller decides what the started program is told and how it checks its own table; between the
/// reading and this call the caller creates and closes no descriptor that is open across `exec`.
///
/// # Errors
/// A close action that cannot be added (a number out of range), a spawn that fails (the program
/// cannot be executed among them) or a wait that fails.
pub fn restart_ended(
    inherited: &[RawFd],
    program: &Path,
    args: &[CString],
    env: &[CString],
) -> std::io::Result<Ended> {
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
            Ok(WaitStatus::Exited(_, code)) => return Ok(Ended::Exited(code)),
            Ok(WaitStatus::Signaled(_, signal, _)) => return Ok(Ended::Signaled(signal)),
            Ok(_) | Err(nix::errno::Errno::EINTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

/// The seams of this module's own tests: a fault the next reading on this thread is given, and a
/// step run between [`restart`]'s plan and its spawn (Vesper's answer 0, section 4, item 6).
#[cfg(test)]
mod testing {
    use super::Uncertain;
    use std::cell::{Cell, RefCell};
    thread_local! {
        static FAULT: Cell<Option<Uncertain>> = const { Cell::new(None) };
        static BETWEEN: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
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
#[cfg(test)]
const EVERY: [Uncertain; 6] = [
    Uncertain::Directory,
    Uncertain::Entry,
    Uncertain::Name,
    Uncertain::Record,
    Uncertain::Flags,
    Uncertain::Bound,
];

/// Lane GDOOR (KI-457; Vesper's answer 0, section 4, items 1 and 6, and section 2, D4 and D5):
/// the reading's rules on given tables (pure), and on this process's own in a clean re-run.
#[cfg(test)]
mod tests;
