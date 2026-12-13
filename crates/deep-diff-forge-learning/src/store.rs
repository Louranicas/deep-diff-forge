// DDF review route: DDF-R38. Status and remaining work are recorded in the linked ledger; this comment does not claim delivery.
// Design/status: docs/RECOMMENDATION_INTEGRATION.md#remaining-module-routes
// Module index: docs/RECOMMENDATION_INTEGRATION.md#remaining-module-routes
//! Local-only learning store.
//!
//! All learning data lives under `$XDG_STATE_HOME/deep-diff-forge/learning/`
//! (falling back to `$HOME/.local/state/...`). Receipts are appended as JSONL —
//! one self-describing record per line, append-only, human-inspectable, and
//! trivially recoverable. Nothing is ever uploaded; the store is the whole
//! footprint of the learning loop on a machine.
//!
//! Every function takes an explicit base directory so the store is testable
//! without touching the real state directory; [`learning_dir`] resolves the
//! production location and the `*_default` wrappers use it.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek as _, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::error::LearningError;
use crate::receipt::StrategyReceipt;

/// Subdirectory under the resolved state dir.
const LEARNING_SUBDIR: &str = "deep-diff-forge/learning";
/// Receipts file name, relative to the learning dir.
const RECEIPTS_FILE: &str = "receipts/strategy.jsonl";
/// Maximum on-disk receipt store size accepted or produced by this process.
const MAX_RECEIPTS_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum size of one JSONL record, including its newline.
const MAX_RECEIPT_LINE_BYTES: usize = 1024 * 1024;
/// The record budget: the most records [`load_receipts`] and [`count_receipts`] read, and the
/// most [`append_receipt`] lets the store hold (a store over it cannot be read: [`StoreRefusal`]).
pub const MAX_RECEIPTS: usize = 100_000;
/// How long [`append_receipt`] waits for another writer's lock on the store before it refuses.
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// Why the store refused a call, in a form a caller can word (register KI-279; review 1 of lane
/// LEARN, rows 1 to 3). Carried as the inner error of an [`std::io::ErrorKind::InvalidData`] I/O
/// error; [`store_refusal`] finds it. Its `Debug` holds its words, as the `&str` it replaced did.
/// Where a store crosses two budgets, the readers and the writer meet them in one order (size on
/// open; then, line by line, the per-record budget, the size, UTF-8 and the record count), so they
/// name the same first cause.
#[derive(Clone, PartialEq, Eq)]
pub enum StoreRefusal {
    /// The store holds [`MAX_RECEIPTS`] records: one more would make it unreadable, so
    /// [`append_receipt`] wrote nothing.
    RecordsFull,
    /// The store holds more than [`MAX_RECEIPTS`] records and cannot be read (0.11.1 and earlier
    /// could write past the budget). Nothing removes records from it but its user.
    RecordsOver,
    /// The store is readable, but the receipt (with the newline it may need before it) takes
    /// `needed` bytes and only `free` are left of the 64 MiB size budget; nothing was written.
    NoRoom {
        /// Bytes left of the size budget.
        free: u64,
        /// Bytes this append needs.
        needed: u64,
    },
    /// The store is larger than the 64 MiB size budget and cannot be read (two writers of 0.11.1
    /// or earlier at once could write past it).
    BytesOver,
    /// The store's last line has no final newline and is at the 1 MiB per-record budget: the
    /// newline the writer would put after it would take it over; nothing was written.
    LastLineFull,
    /// The store holds a line longer than the 1 MiB per-record budget (its newline included) and
    /// cannot be read (review 2 of lane LEARN, row 2). Not [`StoreRefusal::LastLineFull`], which a
    /// readable store gets on a write.
    LineOver,
    /// The store's path named another file (or none) once the writer had the lock: the store was
    /// replaced or moved while it waited; nothing was written.
    Replaced,
    /// The system refused the append part-way (a full disk, or a file-size limit when the
    /// process ignores SIGXFSZ; by default that signal ends the process): `write` is its error.
    /// `restore` is `None` when that worked (nothing was recorded), else its error: the store's
    /// last line may then be incomplete (review 2 of lane LEARN, row 1).
    WriteFailed {
        /// The system's error for the write.
        write: String,
        /// The system's error for setting the length back, if it failed.
        restore: Option<String>,
    },
}

impl std::fmt::Display for StoreRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RecordsFull => {
                f.write_str("receipt store holds its record-count budget; nothing was appended")
            }
            Self::RecordsOver => f.write_str("receipt store exceeds the record-count budget"),
            Self::NoRoom { free, needed } => write!(
                f,
                "receipt store has {free} bytes left of its on-disk size budget and the receipt needs {needed}; nothing was appended"
            ),
            Self::BytesOver => f.write_str("receipt store exceeds the on-disk size budget"),
            Self::LastLineFull => f.write_str(
                "receipt store's last line has no final newline and is at the per-record budget: the newline before this receipt would pass it; nothing was appended",
            ),
            Self::LineOver => f.write_str("receipt record exceeds the per-record budget"),
            Self::Replaced => f.write_str(
                "receipt store was replaced or moved while this write waited; nothing was appended",
            ),
            Self::WriteFailed {
                write,
                restore: None,
            } => write!(
                f,
                "receipt store write failed ({write}) and the store was set back to its length before it; nothing was appended"
            ),
            Self::WriteFailed {
                write,
                restore: Some(restore),
            } => write!(
                f,
                "receipt store write failed ({write}) and setting the store back to its length failed ({restore}): its last line may be incomplete"
            ),
        }
    }
}

impl std::fmt::Debug for StoreRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("StoreRefusal")
            .field(&self.to_string())
            .finish()
    }
}

impl std::error::Error for StoreRefusal {}

/// What a store that cannot be read says after its file's name: the cause and what its user can
/// do (nothing trims the store but its user; KI-279), for the three refusals a reader meets
/// ([`StoreRefusal::RecordsOver`], [`StoreRefusal::BytesOver`], [`StoreRefusal::LineOver`]);
/// `None` for the others. `nothing` is "; nothing was recorded" when the call was a write, else
/// empty. The one text the CLI's `learn` commands and the cockpit's learning panel print (lane
/// TUI-W row 7, KI-332: the panel advised "feed it with `learn record`" for a store that refuses
/// every record).
#[must_use]
pub fn read_refusal_words(why: &StoreRefusal, nothing: &str) -> Option<String> {
    let to_read = format!(
        "Deep-Diff-Forge never trims it: remove complete receipts until the store is within its \
         budgets ({MAX_RECEIPTS} receipts, 64 MiB), or move the file aside to start an empty store."
    );
    match why {
        StoreRefusal::RecordsOver => Some(format!(
            "holds more than {MAX_RECEIPTS} receipts, its record budget, and cannot be read \
             (0.11.1 and earlier could write past the budget){nothing}. {to_read}"
        )),
        StoreRefusal::BytesOver => Some(format!(
            "is larger than its 64 MiB size budget and cannot be read (two writers of 0.11.1 or \
             earlier at once could write past it){nothing}. Deep-Diff-Forge never trims it: \
             remove lines from it (complete receipts, or blank lines) until it is within 64 MiB, \
             or move the file aside to start an empty store."
        )),
        StoreRefusal::LineOver => Some(format!(
            "holds a line longer than the 1 MiB per-record budget and cannot be read{nothing}. \
             Deep-Diff-Forge never trims it: remove that line yourself, or move the file aside to \
             start an empty store."
        )),
        _ => None,
    }
}

/// The refusal behind `error`, when the store's budgets or its replacement refused the call.
#[must_use]
pub fn store_refusal(error: &LearningError) -> Option<StoreRefusal> {
    match error {
        LearningError::Io(io) => io
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<StoreRefusal>())
            .cloned(),
        _ => None,
    }
}

fn refused(why: StoreRefusal) -> LearningError {
    std::io::Error::new(std::io::ErrorKind::InvalidData, why).into()
}

/// Pure resolver for the learning directory, given the two relevant env values.
///
/// Order: `$XDG_STATE_HOME/deep-diff-forge/learning`, else
/// `$HOME/.local/state/deep-diff-forge/learning`. Empty and relative values are
/// ignored: the XDG Base Directory spec makes a relative path invalid, and one
/// would put the store under the working directory, often the repository under
/// review.
/// Factored out so it is testable without mutating process-global environment
/// (which is `unsafe` under edition 2024 and would couple parallel tests).
///
/// # Errors
/// Returns [`LearningError::NoStateDir`] if neither value is usable.
pub fn resolve_learning_dir(
    xdg_state_home: Option<OsString>,
    home: Option<OsString>,
) -> Result<PathBuf, LearningError> {
    // An empty path is not absolute, so one check refuses both.
    if let Some(base) = xdg_state_home
        && Path::new(&base).is_absolute()
    {
        return Ok(PathBuf::from(base).join(LEARNING_SUBDIR));
    }
    if let Some(home) = home
        && Path::new(&home).is_absolute()
    {
        return Ok(PathBuf::from(home)
            .join(".local/state")
            .join(LEARNING_SUBDIR));
    }
    Err(LearningError::NoStateDir)
}

/// Resolve the production learning directory from the live environment.
///
/// # Errors
/// Returns [`LearningError::NoStateDir`] if neither `$XDG_STATE_HOME` nor
/// `$HOME` is set to an absolute path.
#[expect(
    clippy::disallowed_methods,
    reason = "the learning-store door: XDG_STATE_HOME and HOME locate the store"
)]
pub fn learning_dir() -> Result<PathBuf, LearningError> {
    resolve_learning_dir(std::env::var_os("XDG_STATE_HOME"), std::env::var_os("HOME"))
}

/// Path to the receipts JSONL file under `dir`.
#[must_use]
pub fn receipts_path(dir: &Path) -> PathBuf {
    dir.join(RECEIPTS_FILE)
}

/// Append one receipt as a JSONL line under `dir`, creating directories as
/// needed. Append-only: existing receipts are never rewritten. A store whose
/// last byte is not a newline (a torn write, or a hand edit that dropped the
/// final newline) gets one first, so the new receipt is its own line and is
/// never glued onto the last one.
///
/// Budget refusals leave the file unchanged (register KI-279): under an exclusive `flock` of
/// the store, taken before the store is read and held until the write, it reads the store's
/// lines as [`load_receipts`] does (one function, `scan_lines`) and appends only when the store
/// then holds at most [`MAX_RECEIPTS`] records and 64 MiB. Two writers at once are counted one
/// after the other. After a write
/// error the writer tries to restore the original length while holding the lock. If restoration
/// succeeds, nothing was recorded. If it fails, the CLI reports both errors and part of the
/// append may remain. A writer killed during the write (a signal, including the SIGXFSZ that a
/// file-size limit sends by default, a crash, power) cannot take it back. If a writer stops
/// before it restores the file, check the store before retrying. A partial JSON receipt can make
/// it unreadable. A complete receipt missing only its newline already counts, and retrying can
/// duplicate it. (Before 0.11.2 the record count was not checked, the size was checked without
/// a lock, and a cut write stayed.)
///
/// # Errors
/// Returns an error if the directory cannot be created, the receipt cannot be
/// serialized, the write fails, another writer holds the store's lock for longer than
/// 10 s, or the lock cannot be taken (a filesystem that refuses file locks); as a
/// [`StoreRefusal`]: the store cannot be read for a budget ([`StoreRefusal::RecordsOver`],
/// [`StoreRefusal::BytesOver`]), a budget would be passed ([`StoreRefusal::RecordsFull`],
/// [`StoreRefusal::NoRoom`], [`StoreRefusal::LastLineFull`]), or the store was replaced while
/// this writer waited ([`StoreRefusal::Replaced`]); an error of [`load_receipts`]'s line reading
/// (the per-record budget, UTF-8) for a store its readers refuse for that.
pub fn append_receipt(dir: &Path, receipt: &StrategyReceipt) -> Result<(), LearningError> {
    validate_receipt_for_storage(receipt)?;
    let path = receipts_path(dir);
    if let Some(parent) = path.parent() {
        // The privacy contract ("local-only … prefer hashes, counts, timings")
        // is load-bearing: enforce owner-private (0o700) directories rather than
        // inheriting the process umask. Failing to secure them is an error, not
        // silently accepted — the store must not exist world-readable.
        ensure_secure_dir(dir)?;
        ensure_secure_dir(parent)?;
    }
    let mut line = receipt.to_json()?;
    line.push('\n');
    if line.len() > MAX_RECEIPT_LINE_BYTES {
        return Err(invalid_data(
            "serialized receipt exceeds the per-record budget",
        ));
    }
    let mut file = open_receipts_for_append(&path)?;
    lock_exclusive(&file)?;
    // Everything below is under the lock, and read through the handle that writes. The lock is
    // on the file that was opened: one renamed over the store while this writer waited (an
    // editor's save) is not it, and a record appended here would be in no store.
    still_the_store(&path, &file)?;
    let current_len = file.metadata()?.len();
    // First the store as its readers read it (the same refusals in the same order), then the room
    // this receipt needs: a store that is unreadable is named so on a write too.
    file.seek(SeekFrom::Start(0))?;
    let scan = scan_lines(&mut BufReader::new(&file), |_, _| Ok(()))?;
    if scan.records >= MAX_RECEIPTS {
        return Err(refused(StoreRefusal::RecordsFull));
    }
    if scan.open_tail > 0 {
        // The newline put after an unterminated final line belongs to that line when it is read:
        // a line at the per-record budget would pass it (a blank one too: the length is checked
        // before blanks are skipped).
        if scan.open_tail >= MAX_RECEIPT_LINE_BYTES {
            return Err(refused(StoreRefusal::LastLineFull));
        }
        line.insert(0, '\n');
    }
    let needed = line.len() as u64;
    if current_len.saturating_add(needed) > MAX_RECEIPTS_BYTES {
        return Err(refused(StoreRefusal::NoRoom {
            free: MAX_RECEIPTS_BYTES.saturating_sub(current_len),
            needed,
        }));
    }
    write_or_restore(&file, current_len, line.as_bytes(), |mut file, bytes| {
        file.write_all(bytes)
    })
}

/// Append `bytes` to the locked store `file` of `length` bytes through `write`; when the write
/// fails (the system refused it part-way: a full disk, or a file-size limit when the process
/// ignores SIGXFSZ), set the file back to `length` on the same descriptor, still under the lock,
/// so that, when that succeeds, no part of the record stays in the store
/// ([`StoreRefusal::WriteFailed`]; review 2 of lane LEARN, row 1). A writer killed during the
/// write (a signal, including the default SIGXFSZ of a file-size limit, a crash, power) cannot do
/// this. If a writer stops before it restores the file, check the store before retrying. A
/// partial JSON receipt can make it unreadable. A complete receipt missing only its newline
/// already counts, and retrying can duplicate it.
fn write_or_restore(
    file: &File,
    length: u64,
    bytes: &[u8],
    write: impl FnOnce(&File, &[u8]) -> std::io::Result<()>,
) -> Result<(), LearningError> {
    let Err(error) = write(file, bytes) else {
        return Ok(());
    };
    let restore = file.set_len(length).err().map(|error| error.to_string());
    Err(refused(StoreRefusal::WriteFailed {
        write: error.to_string(),
        restore,
    }))
}

/// The store's path still names `file`, a regular file that is not a link (review 1 of lane
/// LEARN, row 2). Checked after the lock is taken; a replacement after this check and before the
/// append is the advisory lock's limit (a program that does not take the lock is not held by it).
#[cfg(unix)]
fn still_the_store(path: &Path, file: &File) -> Result<(), LearningError> {
    use std::os::unix::fs::MetadataExt as _;
    let opened = file.metadata()?;
    let replaced = || refused(StoreRefusal::Replaced);
    match fs::symlink_metadata(path) {
        Ok(named)
            if named.file_type().is_file()
                && (named.dev(), named.ino()) == (opened.dev(), opened.ino()) =>
        {
            Ok(())
        }
        Ok(_) => Err(replaced()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Err(replaced()),
        Err(err) => Err(err.into()),
    }
}

/// Outside Unix there is no lock to wait for (the supported platforms are Linux and macOS).
#[cfg(not(unix))]
fn still_the_store(_path: &Path, _file: &File) -> Result<(), LearningError> {
    Ok(())
}

/// Take an exclusive `flock` of the store, waiting at most [`LOCK_WAIT`] for another writer.
/// It is released when `file` is closed.
#[cfg(unix)]
#[expect(
    clippy::disallowed_methods,
    reason = "the store's lock door: a writer waits a bounded time, in short sleeps, for another writer of the store"
)]
fn lock_exclusive(file: &File) -> Result<(), LearningError> {
    use rustix::fs::{FlockOperation, flock};
    let start = std::time::Instant::now();
    loop {
        match flock(file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Ok(()),
            Err(rustix::io::Errno::WOULDBLOCK | rustix::io::Errno::INTR)
                if start.elapsed() < LOCK_WAIT =>
            {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(rustix::io::Errno::WOULDBLOCK) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "another writer held the receipt store's lock; nothing was appended",
                )
                .into());
            }
            Err(errno) => {
                let error = std::io::Error::from(errno);
                return Err(std::io::Error::new(
                    error.kind(),
                    format!(
                        "the receipt store's lock (flock) could not be taken: {error}; nothing was appended"
                    ),
                )
                .into());
            }
        }
    }
}

/// Outside Unix the store is not locked (the supported platforms are Linux and macOS).
#[cfg(not(unix))]
fn lock_exclusive(_file: &File) -> Result<(), LearningError> {
    Ok(())
}

/// Create `dir` if absent, reject symlinks/non-directories, and tighten the
/// actual directory to owner-only (`0o700`) on Unix.
///
/// # Errors
/// Returns an I/O error if the permissions cannot be set.
fn ensure_secure_dir(dir: &Path) -> Result<(), LearningError> {
    match fs::symlink_metadata(dir) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(invalid_data("learning directory must not be a symlink"));
        }
        Ok(metadata) if !metadata.is_dir() => {
            return Err(invalid_data("learning path is not a directory"));
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => fs::create_dir_all(dir)?,
        Err(err) => return Err(err.into()),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let path_metadata = fs::symlink_metadata(dir)?;
        if path_metadata.uid() != rustix::process::geteuid().as_raw() {
            return Err(invalid_data(
                "learning directory is not owned by the effective user",
            ));
        }
        let directory = File::open(dir)?;
        let opened_metadata = directory.metadata()?;
        if (path_metadata.dev(), path_metadata.ino())
            != (opened_metadata.dev(), opened_metadata.ino())
        {
            return Err(invalid_data(
                "learning directory changed while it was being secured",
            ));
        }
        directory.set_permissions(fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    {
        let _ = dir; // perms model differs; rely on the user profile directory.
    }
    Ok(())
}

fn invalid_data(message: &'static str) -> LearningError {
    std::io::Error::new(std::io::ErrorKind::InvalidData, message).into()
}

fn validate_receipt_for_storage(receipt: &StrategyReceipt) -> Result<(), LearningError> {
    let token_valid = |value: &str, maximum: usize| {
        !value.is_empty()
            && value.len() <= maximum
            && value.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'+' | b'@')
            })
    };
    if !token_valid(&receipt.language, 64) {
        return Err(LearningError::InvalidReceipt(
            "language must be a bounded identifier token",
        ));
    }
    if !token_valid(&receipt.parser_version, 128) {
        return Err(LearningError::InvalidReceipt(
            "parser_version must be a bounded identifier token",
        ));
    }
    // Anchor C-11: a receipt whose outcome is "revisited" but whose revisit flag says it was not
    // contradicts itself; scoring would count the revisit in one rate and not the other.
    if receipt.outcome == crate::ReviewOutcome::Revisited && !receipt.revisited {
        return Err(LearningError::InvalidReceipt(
            "outcome revisited contradicts revisited = false",
        ));
    }
    Ok(())
}

/// Validate that a path and opened handle identify the same owner-private
/// regular file. The identity check closes the lstat/open swap window.
fn validate_receipts_file(path_metadata: &fs::Metadata, file: &File) -> Result<(), LearningError> {
    if path_metadata.file_type().is_symlink() || !path_metadata.is_file() {
        return Err(invalid_data(
            "receipt store must be a regular non-symlink file",
        ));
    }
    let file_metadata = file.metadata()?;
    if !file_metadata.is_file() {
        return Err(invalid_data("opened receipt store is not a regular file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        if path_metadata.dev() != file_metadata.dev() || path_metadata.ino() != file_metadata.ino()
        {
            return Err(invalid_data(
                "receipt store changed while it was being opened",
            ));
        }
        if file_metadata.permissions().mode() & 0o077 != 0 {
            return Err(invalid_data(
                "receipt store is accessible by group or others",
            ));
        }
        if file_metadata.uid() != rustix::process::geteuid().as_raw() {
            return Err(invalid_data(
                "receipt store is not owned by the effective user",
            ));
        }
    }
    if file_metadata.len() > MAX_RECEIPTS_BYTES {
        return Err(refused(StoreRefusal::BytesOver));
    }
    Ok(())
}

fn existing_receipts_file(path: &Path) -> Result<Option<(fs::Metadata, File)>, LearningError> {
    let path_metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    if path_metadata.file_type().is_symlink() || !path_metadata.is_file() {
        return Err(invalid_data(
            "receipt store must be a regular non-symlink file",
        ));
    }
    let file = OpenOptions::new().read(true).open(path)?;
    validate_receipts_file(&path_metadata, &file)?;
    Ok(Some((path_metadata, file)))
}

fn open_receipts_for_append(path: &Path) -> Result<File, LearningError> {
    if let Some((path_metadata, _)) = existing_receipts_file(path)? {
        let file = OpenOptions::new().read(true).append(true).open(path)?;
        validate_receipts_file(&path_metadata, &file)?;
        return Ok(file);
    }

    let mut options = OpenOptions::new();
    options.create_new(true).read(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    let path_metadata = fs::symlink_metadata(path)?;
    validate_receipts_file(&path_metadata, &file)?;
    Ok(file)
}

fn open_receipts_for_read(path: &Path) -> Result<Option<File>, LearningError> {
    existing_receipts_file(path).map(|entry| entry.map(|(_, file)| file))
}

fn read_capped_line(reader: &mut impl BufRead, line: &mut Vec<u8>) -> Result<usize, LearningError> {
    let read = reader
        .take(MAX_RECEIPT_LINE_BYTES as u64 + 1)
        .read_until(b'\n', line)?;
    if line.len() > MAX_RECEIPT_LINE_BYTES {
        return Err(refused(StoreRefusal::LineOver));
    }
    Ok(read)
}

/// Read the store's lines as every reader and the writer read them: each line within the
/// per-record budget, the whole within the size budget, valid UTF-8, a blank line no record,
/// and at most [`MAX_RECEIPTS`] records ([`StoreRefusal::RecordsOver`] for one more). `record` gets
/// each record's line number and trimmed text. Returns the number of records and the length of
/// an unterminated final line. One function, so the count [`append_receipt`] checks is the count
/// [`load_receipts`] refuses on (KI-279). It checks the physical budgets and UTF-8 only: what a
/// record holds is `record`'s to check (only [`load_receipts`] parses it).
fn scan_lines(
    reader: &mut impl BufRead,
    mut record: impl FnMut(usize, &str) -> Result<(), LearningError>,
) -> Result<Scan, LearningError> {
    let mut line = Vec::new();
    let mut total_read = 0_u64;
    let mut number = 0_usize;
    let mut records = 0_usize;
    let mut open_tail = 0_usize;
    loop {
        line.clear();
        let read = read_capped_line(reader, &mut line)?;
        if read == 0 {
            break;
        }
        // A line without its newline can only be the last one.
        open_tail = if line.ends_with(b"\n") { 0 } else { line.len() };
        number += 1;
        total_read = total_read.saturating_add(read as u64);
        if total_read > MAX_RECEIPTS_BYTES {
            return Err(refused(StoreRefusal::BytesOver));
        }
        let line = std::str::from_utf8(&line)
            .map_err(|_| invalid_data("receipt store contains invalid UTF-8"))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if records >= MAX_RECEIPTS {
            return Err(refused(StoreRefusal::RecordsOver));
        }
        record(number, trimmed)?;
        records += 1;
    }
    Ok(Scan { records, open_tail })
}

/// What [`scan_lines`] found.
struct Scan {
    /// The records (non-blank lines).
    records: usize,
    /// The length of the final line when it has no newline (a torn write or a hand edit), else 0.
    /// The writer puts a newline after it, which makes it one byte longer (KI-279, review 1).
    open_tail: usize,
}

/// Load all receipts under `dir`.
///
/// A missing store is not an error — it yields an empty vector (the loop is
/// fail-soft: "no data yet" is a normal state). Blank lines are skipped. A
/// single corrupt line aborts with [`LearningError::Deserialize`] rather than
/// silently dropping data, so corruption is visible rather than masked. Every
/// record must also pass the privacy checks [`append_receipt`] applies and hold
/// only receipt fields, so a hand-edited line holding a path, in a field or in
/// an extra key, is refused, naming its line (anchor A-05).
///
/// # Errors
/// Returns an error if the file exists but cannot be read, or if a non-blank
/// line fails to parse; [`StoreRefusal::RecordsOver`] for a store of more than
/// [`MAX_RECEIPTS`] records.
pub fn load_receipts(dir: &Path) -> Result<Vec<StrategyReceipt>, LearningError> {
    let path = receipts_path(dir);
    let Some(file) = open_receipts_for_read(&path)? else {
        return Ok(Vec::new());
    };
    let mut receipts = Vec::new();
    scan_lines(&mut BufReader::new(file), |number, trimmed| {
        let receipt = StrategyReceipt::from_stored_json(trimmed)
            .and_then(|receipt| validate_receipt_for_storage(&receipt).map(|()| receipt))
            .map_err(|error| {
                LearningError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("receipt store line {number}: {error}"),
                ))
            })?;
        receipts.push(receipt);
        Ok(())
    })?;
    Ok(receipts)
}

/// Count receipts under `dir` without fully materializing them.
///
/// # Errors
/// Returns an error if the file exists but cannot be read; [`StoreRefusal::RecordsOver`] for a store
/// of more than [`MAX_RECEIPTS`] records.
pub fn count_receipts(dir: &Path) -> Result<usize, LearningError> {
    let path = receipts_path(dir);
    let Some(file) = open_receipts_for_read(&path)? else {
        return Ok(0);
    };
    scan_lines(&mut BufReader::new(file), |_, _| Ok(())).map(|scan| scan.records)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::receipt::{CacheState, ReviewOutcome, Strategy};
    use deep_diff_forge_testkit::Scratch;

    fn receipt(s: Strategy, outcome: ReviewOutcome) -> StrategyReceipt {
        StrategyReceipt::new(crate::redacted_id("x"), "rust", "v", s)
            .with_cache(CacheState::Hit)
            .with_outcome(outcome, false)
    }

    fn write_private(path: &Path, body: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut options = OpenOptions::new();
        options.create(true).truncate(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        options.open(path).unwrap().write_all(body).unwrap();
    }

    #[test]
    fn receipts_path_joins_subdir() {
        let p = receipts_path(Path::new("/base"));
        assert!(p.ends_with("receipts/strategy.jsonl"));
    }

    #[test]
    fn load_missing_store_is_empty_not_error() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        assert_eq!(load_receipts(&dir).expect("load"), Vec::new());
    }

    #[test]
    fn count_missing_store_is_zero() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        assert_eq!(count_receipts(&dir).expect("count"), 0);
    }

    #[test]
    fn append_then_load_round_trips() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        let r = receipt(Strategy::Syntax, ReviewOutcome::Accepted);
        append_receipt(&dir, &r).expect("append");
        let loaded = load_receipts(&dir).expect("load");
        assert_eq!(loaded, vec![r]);
    }

    /// `SECURITY.md` ("Local learning store"): the store's directories are `0700` and its file
    /// `0600`. Both for a store made by the append and for one whose directories were made `0755`
    /// before it (so a directory left as it was is seen whatever the umask). The file's mode is
    /// the one it is created with: made with the usual umask (`022`) and without `0600`, it is
    /// `0644` and the store's own check refuses it, which the first assertion names.
    #[cfg(unix)]
    #[test]
    fn store_is_owner_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let scratch = Scratch::new("learn-store");
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        for (name, made_open) in [("fresh", false), ("made-0755", true)] {
            let dir = scratch.join(name);
            let receipts_dir = receipts_path(&dir).parent().unwrap().to_path_buf();
            if made_open {
                fs::create_dir_all(&receipts_dir).unwrap();
                for made in [&dir, &receipts_dir] {
                    fs::set_permissions(made, fs::Permissions::from_mode(0o755)).unwrap();
                }
            }
            let appended = append_receipt(&dir, &receipt(Strategy::Patch, ReviewOutcome::Accepted));
            assert!(
                appended.is_ok(),
                "{name}: the first append must make an owner-private store: {appended:?}"
            );
            assert_eq!(
                mode(&receipts_path(&dir)),
                0o600,
                "{name}: JSONL must be owner read/write only"
            );
            assert_eq!(mode(&dir), 0o700, "{name}: learning dir must be 0700");
            assert_eq!(
                mode(&receipts_dir),
                0o700,
                "{name}: receipts dir must be 0700"
            );
        }
    }

    /// `SECURITY.md`: store directories must be owned by the effective user. A directory of
    /// another user (`/`, root's) is refused by its owner, before anything is opened or changed in
    /// it. Skipped where `/` is the effective user's (as root, or in a sandbox that owns it): there
    /// the check passes and the store would set the directory's mode.
    #[cfg(unix)]
    #[test]
    fn a_store_directory_of_another_user_is_refused() {
        use std::os::unix::fs::MetadataExt as _;
        let root = Path::new("/");
        let euid = rustix::process::geteuid();
        if euid.is_root() || fs::metadata(root).unwrap().uid() == euid.as_raw() {
            eprintln!("skipped: `/` is the effective user's here");
            return;
        }
        let refused = ensure_secure_dir(root).map_err(|error| error.to_string());
        assert!(
            matches!(&refused, Err(error) if error.contains("not owned by the effective user")),
            "a directory of another user was not refused by its owner: {refused:?}"
        );
    }

    /// `SECURITY.md`: store files must be owned by the effective user. A regular file of another
    /// user that is owner-private (so the mode check lets it through) is refused by its owner at
    /// [`validate_receipts_file`], the one check every store door makes. Such a file cannot be
    /// opened for reading, so it is opened with `O_PATH` (Linux only), which is enough for its
    /// metadata: `/proc/1/environ`, root's and `0400`. Skipped where it is not such a file.
    #[cfg(all(
        target_os = "linux",
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "riscv64"
        )
    ))]
    #[test]
    fn a_store_file_of_another_user_is_refused() {
        use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
        /// `O_PATH` on these architectures (`asm-generic/fcntl.h`).
        const O_PATH: i32 = 0o10_000_000;
        let path = Path::new("/proc/1/environ");
        let Ok(file) = OpenOptions::new()
            .read(true)
            .custom_flags(O_PATH)
            .open(path)
        else {
            eprintln!("skipped: {} cannot be reached", path.display());
            return;
        };
        // Taken after the open, which holds the file, so both name one inode.
        let path_metadata = fs::symlink_metadata(path).unwrap();
        let foreign = path_metadata.uid() != rustix::process::geteuid().as_raw();
        let shared = path_metadata.mode() & 0o077 != 0;
        if !path_metadata.is_file() || shared || !foreign {
            eprintln!(
                "skipped: {} is no owner-private file of another user",
                path.display()
            );
            return;
        }
        let refused = validate_receipts_file(&path_metadata, &file).map_err(|e| e.to_string());
        assert!(
            matches!(&refused, Err(error) if error.contains("not owned by the effective user")),
            "a file of another user was not refused by its owner: {refused:?}"
        );
    }

    #[test]
    fn append_is_additive() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        append_receipt(&dir, &receipt(Strategy::Patch, ReviewOutcome::Accepted)).expect("a");
        append_receipt(&dir, &receipt(Strategy::Syntax, ReviewOutcome::Rejected)).expect("b");
        append_receipt(&dir, &receipt(Strategy::Hybrid, ReviewOutcome::Skipped)).expect("c");
        assert_eq!(load_receipts(&dir).expect("load").len(), 3);
        assert_eq!(count_receipts(&dir).expect("count"), 3);
    }

    #[test]
    fn append_creates_nested_dirs() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        assert!(!receipts_path(&dir).exists());
        append_receipt(&dir, &receipt(Strategy::Patch, ReviewOutcome::Accepted)).expect("append");
        assert!(receipts_path(&dir).exists());
    }

    #[test]
    fn load_skips_blank_lines() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        let path = receipts_path(&dir);
        let r = receipt(Strategy::Patch, ReviewOutcome::Accepted);
        let body = format!("\n{}\n\n", r.to_json().unwrap());
        write_private(&path, body.as_bytes());
        assert_eq!(load_receipts(&dir).expect("load"), vec![r]);
    }

    #[test]
    fn load_surfaces_corruption_rather_than_dropping() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        let path = receipts_path(&dir);
        write_private(&path, b"this is not json\n");
        assert!(load_receipts(&dir).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn append_rejects_symlink_directory_without_chmodding_target() {
        use std::os::unix::fs::PermissionsExt as _;
        let scratch = Scratch::new("learn-store");
        let target = scratch.join("target");
        let link = scratch.join("link");
        fs::create_dir_all(&target).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let result = append_receipt(&link, &receipt(Strategy::Patch, ReviewOutcome::Accepted))
            .map_err(|error| error.to_string());
        // Refused as a link, by its own check (the checks after it would refuse it too).
        assert!(
            matches!(&result, Err(error) if error.contains("must not be a symlink")),
            "a linked store directory was not refused as a link: {result:?}"
        );
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }

    #[cfg(unix)]
    #[test]
    fn read_and_append_reject_receipt_file_symlink() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        let path = receipts_path(&dir);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let victim = dir.join("victim.jsonl");
        write_private(&victim, b"do not touch\n");
        std::os::unix::fs::symlink(&victim, &path).unwrap();

        assert!(load_receipts(&dir).is_err());
        assert!(append_receipt(&dir, &receipt(Strategy::Patch, ReviewOutcome::Accepted)).is_err());
        assert_eq!(fs::read(&victim).unwrap(), b"do not touch\n");
    }

    #[cfg(unix)]
    #[test]
    fn read_rejects_world_readable_receipt_store() {
        use std::os::unix::fs::PermissionsExt as _;
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        let path = receipts_path(&dir);
        write_private(&path, b"\n");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        // Every door refuses it by its mode, and none tightens it or reads it.
        for (door, result) in [
            ("load", load_receipts(&dir).map(|_| ())),
            ("count", count_receipts(&dir).map(|_| ())),
            (
                "append",
                append_receipt(&dir, &receipt(Strategy::Patch, ReviewOutcome::Accepted)),
            ),
        ] {
            let result = result.map_err(|error| error.to_string());
            assert!(
                matches!(&result, Err(error) if error.contains("accessible by group or others")),
                "{door}: a store readable by others was not refused by its mode: {result:?}"
            );
        }
        let after = fs::metadata(&path).unwrap();
        assert_eq!(
            after.permissions().mode() & 0o777,
            0o644,
            "the store was tightened"
        );
        assert_eq!(after.len(), 1, "the store was written");
    }

    #[test]
    fn read_rejects_oversized_sparse_store() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        let path = receipts_path(&dir);
        write_private(&path, b"");
        OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(MAX_RECEIPTS_BYTES + 1)
            .unwrap();
        assert!(count_receipts(&dir).is_err());
    }

    /// The budgets are part of the store's contract: 1 MiB per record, 64 MiB on disk and
    /// 100,000 records.
    #[test]
    fn the_store_budgets_are_the_documented_ones() {
        assert_eq!(
            (MAX_RECEIPT_LINE_BYTES, MAX_RECEIPTS_BYTES, MAX_RECEIPTS),
            (1_048_576, 67_108_864, 100_000)
        );
    }

    /// The per-record budget is inclusive: a line of exactly `MAX_RECEIPT_LINE_BYTES` (newline
    /// included) is read, one byte more is refused by name, on both read paths.
    #[test]
    fn the_per_record_budget_is_inclusive_on_read() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        let path = receipts_path(&dir);
        let mut line = vec![b'x'; MAX_RECEIPT_LINE_BYTES - 1];
        line.push(b'\n');
        write_private(&path, &line);
        assert_eq!(count_receipts(&dir).unwrap(), 1);
        line.insert(0, b'x');
        write_private(&path, &line);
        // The results as text either way, so a line that is let through fails the assertion.
        for error in [
            format!("{:?}", count_receipts(&dir)),
            format!("{:?}", load_receipts(&dir).map(|loaded| loaded.len())),
        ] {
            assert!(error.contains("per-record budget"), "{error}");
        }
    }

    /// The record-count budget is inclusive: `MAX_RECEIPTS` records load and count, one more is
    /// refused by name. Blank lines are not records.
    #[test]
    fn the_record_count_budget_is_inclusive() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        let path = receipts_path(&dir);
        let mut one = receipt(Strategy::Patch, ReviewOutcome::Accepted)
            .to_json()
            .unwrap();
        one.push('\n');
        let mut body = one.repeat(MAX_RECEIPTS);
        body.push_str("\n\n");
        write_private(&path, body.as_bytes());
        assert_eq!(count_receipts(&dir).unwrap(), MAX_RECEIPTS);
        assert_eq!(load_receipts(&dir).unwrap().len(), MAX_RECEIPTS);
        body.push_str(&one);
        write_private(&path, body.as_bytes());
        for error in [
            format!("{:?}", count_receipts(&dir)),
            format!("{:?}", load_receipts(&dir).map(|loaded| loaded.len())),
        ] {
            assert!(error.contains("record-count budget"), "{error}");
        }
    }

    /// A store of `n` copies of one receipt's line, written as a hand edit would (0600).
    fn store_of(dir: &Path, n: usize) -> Vec<u8> {
        let mut one = receipt(Strategy::Patch, ReviewOutcome::Accepted)
            .to_json()
            .unwrap();
        one.push('\n');
        let body = one.repeat(n).into_bytes();
        write_private(&receipts_path(dir), &body);
        body
    }

    /// Register KI-279. A store one
    /// record under the budget takes one more and is still read whole; a store at the budget
    /// refuses the next by [`StoreRefusal::RecordsFull`] and is left byte for byte as it was, and still
    /// read. (0.11.1 appended record 100,001, said "recorded", and from then on every read
    /// failed.)
    #[test]
    fn an_append_at_the_record_budget_is_refused_and_writes_nothing() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        store_of(&dir, MAX_RECEIPTS - 1);
        append_receipt(&dir, &receipt(Strategy::Syntax, ReviewOutcome::Accepted)).unwrap();
        assert_eq!(load_receipts(&dir).unwrap().len(), MAX_RECEIPTS);
        let before = fs::read(receipts_path(&dir)).unwrap();
        let refused = append_receipt(&dir, &receipt(Strategy::Syntax, ReviewOutcome::Accepted))
            .expect_err("an append past the record budget was written");
        assert_eq!(
            store_refusal(&refused),
            Some(StoreRefusal::RecordsFull),
            "{refused}"
        );
        assert!(
            refused.to_string().contains("record-count budget"),
            "{refused}"
        );
        assert_eq!(
            fs::read(receipts_path(&dir)).unwrap(),
            before,
            "the store changed"
        );
        assert_eq!(count_receipts(&dir).unwrap(), MAX_RECEIPTS);
        assert_eq!(load_receipts(&dir).unwrap().len(), MAX_RECEIPTS);
    }

    /// Review 1 of lane LEARN (both readers, F1 / LEARN-A-M1): the newline the writer puts after
    /// an unterminated final line makes that line one byte longer when it is read. A final line
    /// at the per-record budget, a receipt padded with spaces or a line of white space only, is
    /// readable; the append that would take it over is refused and writes nothing, and the store
    /// stays readable. One byte below, the append is kept and the store is read whole.
    #[test]
    fn an_unterminated_last_line_at_the_per_record_budget_takes_no_append() {
        let mut padded = receipt(Strategy::Patch, ReviewOutcome::Accepted)
            .to_json()
            .unwrap()
            .into_bytes();
        let blank = vec![b' '; MAX_RECEIPT_LINE_BYTES];
        padded.resize(MAX_RECEIPT_LINE_BYTES, b' ');
        for (last, records) in [(padded, 1), (blank, 0)] {
            let scratch = Scratch::new("learn-store");
            let dir = scratch.join("store");
            let path = receipts_path(&dir);
            write_private(&path, &last);
            assert_eq!(load_receipts(&dir).unwrap().len(), records);
            let refused = append_receipt(&dir, &receipt(Strategy::Syntax, ReviewOutcome::Accepted))
                .expect_err("an append took the last line past the per-record budget");
            assert!(
                refused.to_string().contains("per-record budget"),
                "{refused}"
            );
            assert!(
                refused.to_string().contains("nothing was appended"),
                "{refused}"
            );
            assert_eq!(fs::read(&path).unwrap(), last, "the store changed");
            assert_eq!(load_receipts(&dir).unwrap().len(), records);

            write_private(&path, &last[..MAX_RECEIPT_LINE_BYTES - 1]);
            append_receipt(&dir, &receipt(Strategy::Syntax, ReviewOutcome::Accepted)).unwrap();
            assert_eq!(load_receipts(&dir).unwrap().len(), records + 1);
        }
    }

    /// A store already over the budget (0.11.1 could write one) is refused by
    /// [`StoreRefusal::RecordsOver`] by both readers and by the writer, which appends nothing to it: the
    /// store is its user's data and is never trimmed.
    #[test]
    fn a_store_over_the_record_budget_is_refused_by_name_and_left_as_it_is() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        let before = store_of(&dir, MAX_RECEIPTS + 1);
        let refusals = [
            count_receipts(&dir).map(drop),
            load_receipts(&dir).map(drop),
            append_receipt(&dir, &receipt(Strategy::Patch, ReviewOutcome::Accepted)),
        ];
        for refused in refusals {
            let refused = refused.expect_err("a store over the record budget was accepted");
            assert_eq!(
                store_refusal(&refused),
                Some(StoreRefusal::RecordsOver),
                "{refused}"
            );
            assert_eq!(
                refused.to_string(),
                "io error: receipt store exceeds the record-count budget"
            );
        }
        assert_eq!(
            fs::read(receipts_path(&dir)).unwrap(),
            before,
            "the store changed"
        );
    }

    /// Writers that start together while another holds the store's lock: in the order they get
    /// it, each counts the store as the one before it left it, so of eight writers at one record
    /// under the budget exactly one appends. The lock is held long enough for every writer to
    /// have opened the store (and, were the count taken before the lock, counted it).
    #[cfg(unix)]
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "the test holds the lock for a measured time"
    )]
    fn writers_at_once_at_the_record_budget_never_pass_it() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        store_of(&dir, MAX_RECEIPTS - 1);
        let holder = File::open(receipts_path(&dir)).unwrap();
        rustix::fs::flock(&holder, rustix::fs::FlockOperation::LockExclusive).unwrap();
        let results: Vec<_> = std::thread::scope(|scope| {
            let writers: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        append_receipt(&dir, &receipt(Strategy::Hybrid, ReviewOutcome::Accepted))
                    })
                })
                .collect();
            std::thread::sleep(std::time::Duration::from_secs(3));
            drop(holder);
            writers.into_iter().map(|w| w.join().unwrap()).collect()
        });
        let appended = results.iter().filter(|r| r.is_ok()).count();
        assert_eq!(appended, 1, "{results:?}");
        for refused in results.iter().filter_map(|r| r.as_ref().err()) {
            assert_eq!(
                store_refusal(refused),
                Some(StoreRefusal::RecordsFull),
                "{refused}"
            );
        }
        assert_eq!(load_receipts(&dir).unwrap().len(), MAX_RECEIPTS);
    }

    /// The size budget under the same lock: eight writers at once, 300 bytes under the budget,
    /// where one receipt fits and two do not. (0.11.1 checked the size without a lock: two of
    /// eight appended and the store passed its budget, measured.)
    #[cfg(unix)]
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "the test holds the lock for a measured time"
    )]
    fn writers_at_once_near_the_size_budget_never_pass_it() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        let path = receipts_path(&dir);
        let size = usize::try_from(MAX_RECEIPTS_BYTES).unwrap();
        write_private(&path, &blank_padding(size - 300));
        let holder = File::open(&path).unwrap();
        rustix::fs::flock(&holder, rustix::fs::FlockOperation::LockExclusive).unwrap();
        let results: Vec<_> = std::thread::scope(|scope| {
            let writers: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        append_receipt(&dir, &receipt(Strategy::Patch, ReviewOutcome::Rejected))
                    })
                })
                .collect();
            std::thread::sleep(std::time::Duration::from_secs(3));
            drop(holder);
            writers.into_iter().map(|w| w.join().unwrap()).collect()
        });
        assert_eq!(
            results.iter().filter(|r| r.is_ok()).count(),
            1,
            "{results:?}"
        );
        assert!(fs::metadata(&path).unwrap().len() <= MAX_RECEIPTS_BYTES);
        assert_eq!(load_receipts(&dir).unwrap().len(), 1);
    }

    /// Review 1 of lane LEARN, row 2 (the Claude reviewer's R2, measured): a store replaced by a
    /// rename while a writer waits for the lock (an editor's save) is not the file the writer
    /// locked. The writer refuses and writes to neither file; before, it appended to the unlinked
    /// file and said "recorded" for a record that was in no store.
    #[cfg(unix)]
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "the test holds the lock for a measured time"
    )]
    fn a_store_replaced_while_a_writer_waits_takes_no_append() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        append_receipt(&dir, &receipt(Strategy::Patch, ReviewOutcome::Accepted)).unwrap();
        let path = receipts_path(&dir);
        let original = fs::read(&path).unwrap();
        let holder = File::open(&path).unwrap();
        rustix::fs::flock(&holder, rustix::fs::FlockOperation::LockExclusive).unwrap();
        let copy = dir.join("receipts/strategy.jsonl.saved");
        write_private(&copy, &original);
        let mut replaced = File::open(&path).unwrap();
        let result = std::thread::scope(|scope| {
            let writer = scope.spawn(|| {
                append_receipt(&dir, &receipt(Strategy::Hybrid, ReviewOutcome::Accepted))
            });
            std::thread::sleep(std::time::Duration::from_secs(1));
            fs::rename(&copy, &path).unwrap();
            drop(holder);
            writer.join().unwrap()
        });
        let refused = result.expect_err("a record was appended to a replaced store");
        assert!(
            refused
                .to_string()
                .contains("replaced or moved while this write waited"),
            "{refused}"
        );
        assert_eq!(
            fs::read(&path).unwrap(),
            original,
            "the store that replaced it changed"
        );
        let mut old = Vec::new();
        replaced.read_to_end(&mut old).unwrap();
        assert_eq!(
            old, original,
            "a record went into the replaced (unlinked) file"
        );
        assert_eq!(load_receipts(&dir).unwrap().len(), 1);
    }

    /// Review 2 of lane LEARN, row 1 (both readers, measured): a write the system cuts short left
    /// part of a record in the store (20 of 200 bytes: the store unreadable; 199: the record whole
    /// but for its newline, and a retry duplicated it). The writer sets the file back to its length
    /// before the append and says so; when that fails too it says the last line may be incomplete.
    /// (The whole path through the CLI under a file-size limit: the cli test
    /// `a_write_cut_short_leaves_the_store_as_it_was`.)
    #[test]
    fn a_write_cut_short_is_taken_back() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        append_receipt(&dir, &receipt(Strategy::Patch, ReviewOutcome::Accepted)).unwrap();
        let path = receipts_path(&dir);
        let before = fs::read(&path).unwrap();
        let mut line = receipt(Strategy::Hybrid, ReviewOutcome::Accepted)
            .to_json()
            .unwrap();
        line.push('\n');
        for admitted in [0, 20, line.len() - 1] {
            let file = OpenOptions::new()
                .read(true)
                .append(true)
                .open(&path)
                .unwrap();
            let refused = write_or_restore(
                &file,
                before.len() as u64,
                line.as_bytes(),
                |mut file, bytes| {
                    file.write_all(&bytes[..admitted])?;
                    Err(std::io::Error::other("File too large"))
                },
            )
            .expect_err("a cut write was reported written");
            assert_eq!(
                store_refusal(&refused),
                Some(StoreRefusal::WriteFailed {
                    write: "File too large".to_owned(),
                    restore: None
                }),
                "{refused}"
            );
            assert_eq!(
                fs::read(&path).unwrap(),
                before,
                "{admitted} bytes stayed in the store"
            );
            assert_eq!(load_receipts(&dir).unwrap().len(), 1);
        }
        // the restore fails too (a descriptor that cannot set the length): said, not hidden
        let read_only = File::open(&path).unwrap();
        let refused = write_or_restore(&read_only, 0, line.as_bytes(), |_, _| {
            Err(std::io::Error::other("File too large"))
        })
        .expect_err("a cut write was reported written");
        assert!(
            matches!(
                store_refusal(&refused),
                Some(StoreRefusal::WriteFailed {
                    restore: Some(_),
                    ..
                })
            ),
            "{refused}"
        );
        assert!(
            refused
                .to_string()
                .contains("its last line may be incomplete"),
            "{refused}"
        );
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    /// A writer that cannot get the lock within [`LOCK_WAIT`] refuses by name and appends
    /// nothing; the lock is released with the holder's handle.
    #[cfg(unix)]
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "the test holds the lock for a measured time"
    )]
    fn a_writer_refuses_when_another_holds_the_lock_past_the_wait() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        append_receipt(&dir, &receipt(Strategy::Patch, ReviewOutcome::Accepted)).unwrap();
        let holder = File::open(receipts_path(&dir)).unwrap();
        rustix::fs::flock(&holder, rustix::fs::FlockOperation::LockExclusive).unwrap();
        let started = std::time::Instant::now();
        let refused = append_receipt(&dir, &receipt(Strategy::Patch, ReviewOutcome::Accepted))
            .expect_err("an append went past a held lock");
        assert!(started.elapsed() >= LOCK_WAIT, "{:?}", started.elapsed());
        assert!(
            refused
                .to_string()
                .contains("held the receipt store's lock"),
            "{refused}"
        );
        assert_eq!(count_receipts(&dir).unwrap(), 1);
        drop(holder);
        append_receipt(&dir, &receipt(Strategy::Patch, ReviewOutcome::Accepted)).unwrap();
        assert_eq!(count_receipts(&dir).unwrap(), 2);
    }

    /// An append that would take a readable store past its on-disk budget is refused by
    /// [`StoreRefusal::NoRoom`], with the bytes left and the bytes it needs, and the store is left
    /// as it was. (Its fixture was a sparse file of zero bytes up to the budget until review 1 of
    /// lane LEARN: a store its readers refuse for the per-record budget; the writer now names the
    /// readers' first cause for such a store, `an_unreadable_store_is_named_by_its_first_cause`.)
    #[test]
    fn append_refuses_to_grow_the_store_past_its_budget() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        let path = receipts_path(&dir);
        let size = usize::try_from(MAX_RECEIPTS_BYTES).unwrap();
        write_private(&path, &blank_padding(size - 10));
        let refused = append_receipt(&dir, &receipt(Strategy::Patch, ReviewOutcome::Accepted))
            .expect_err("an append past the size budget was written");
        let needed = receipt(Strategy::Patch, ReviewOutcome::Accepted)
            .to_json()
            .unwrap()
            .len() as u64
            + 1;
        assert_eq!(
            store_refusal(&refused),
            Some(StoreRefusal::NoRoom { free: 10, needed }),
            "{refused}"
        );
        assert!(
            refused.to_string().contains("on-disk size budget"),
            "{refused}"
        );
        assert_eq!(fs::metadata(&path).unwrap().len(), MAX_RECEIPTS_BYTES - 10);
        assert_eq!(load_receipts(&dir).unwrap().len(), 0);
    }

    /// Review 1 of lane LEARN, row 3 (Astra's fixtures): where a store crosses two budgets, the
    /// readers and the writer name one first cause, typed. Over the size budget by a byte:
    /// [`StoreRefusal::BytesOver`] on both read paths and on a write. Exactly at the size budget
    /// with 100,001 records: [`StoreRefusal::RecordsOver`] on both (the writer said the size
    /// before). Exactly at the size budget with 100,000 records: readable, and a write is refused by
    /// the record budget. A sparse store of zero bytes, and a line of 1,048,576 spaces with its
    /// newline: [`StoreRefusal::LineOver`], everywhere (review 2 of lane LEARN, row 2). No refusal
    /// changes the store.
    #[test]
    fn an_unreadable_store_is_named_by_its_first_cause() {
        let size = usize::try_from(MAX_RECEIPTS_BYTES).unwrap();
        let mut one = receipt(Strategy::Patch, ReviewOutcome::Accepted)
            .to_json()
            .unwrap()
            .into_bytes();
        one.push(b'\n');
        let at_size = |records: usize| {
            let mut body = one.repeat(records);
            body.extend(blank_padding(size - body.len()));
            body
        };
        let cases: [(Vec<u8>, Option<StoreRefusal>, Option<StoreRefusal>); 5] = [
            (
                blank_padding(size + 1),
                Some(StoreRefusal::BytesOver),
                Some(StoreRefusal::BytesOver),
            ),
            (
                at_size(MAX_RECEIPTS + 1),
                Some(StoreRefusal::RecordsOver),
                Some(StoreRefusal::RecordsOver),
            ),
            (at_size(MAX_RECEIPTS), None, Some(StoreRefusal::RecordsFull)),
            (
                vec![0; size],
                Some(StoreRefusal::LineOver),
                Some(StoreRefusal::LineOver),
            ),
            (
                [&vec![b' '; MAX_RECEIPT_LINE_BYTES][..], b"\n"].concat(),
                Some(StoreRefusal::LineOver),
                Some(StoreRefusal::LineOver),
            ),
        ];
        for (body, read, write) in cases {
            let scratch = Scratch::new("learn-store");
            let dir = scratch.join("store");
            let path = receipts_path(&dir);
            write_private(&path, &body);
            let refusals = [
                count_receipts(&dir).map(drop),
                load_receipts(&dir).map(drop),
                append_receipt(&dir, &receipt(Strategy::Patch, ReviewOutcome::Accepted)),
            ];
            let [count, load, append] =
                refusals.map(|r| r.map_err(|e| (store_refusal(&e), e.to_string())));
            if read == Some(StoreRefusal::LineOver) {
                for refusal in [&count, &load, &append] {
                    let (_, words) = refusal
                        .as_ref()
                        .expect_err("a line over the budget was read");
                    assert!(words.contains("per-record budget"), "{words}");
                }
            }
            {
                assert_eq!(
                    count.as_ref().err().and_then(|e| e.0.clone()),
                    read,
                    "{count:?}"
                );
                assert_eq!(
                    load.as_ref().err().and_then(|e| e.0.clone()),
                    read,
                    "{load:?}"
                );
                assert_eq!(
                    append.as_ref().err().and_then(|e| e.0.clone()),
                    write,
                    "{append:?}"
                );
            }
            assert!(fs::read(&path).unwrap() == body, "the store changed");
        }
    }

    /// One byte over the on-disk budget, in lines each within the per-record budget, is refused
    /// on both read paths by the size budget. (The sparse store of
    /// `read_rejects_oversized_sparse_store` is refused by the per-record budget too, so it does
    /// not show the size budget alone.)
    #[test]
    fn a_store_one_byte_over_the_size_budget_is_refused_on_read() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        let path = receipts_path(&dir);
        let size = usize::try_from(MAX_RECEIPTS_BYTES).unwrap() + 1;
        write_private(&path, &blank_padding(size));
        for error in [
            format!("{:?}", count_receipts(&dir)),
            format!("{:?}", load_receipts(&dir).map(|loaded| loaded.len())),
        ] {
            assert!(error.contains("on-disk size budget"), "{error}");
        }
    }

    /// Blank padding: `bytes` bytes of whitespace lines, each within the per-record budget.
    fn blank_padding(bytes: usize) -> Vec<u8> {
        // A budget mutated to a few bytes would make this loop run 64M times; refuse to build.
        const { assert!(MAX_RECEIPT_LINE_BYTES >= 1024) };
        let mut body = Vec::with_capacity(bytes);
        while body.len() < bytes {
            let line = (bytes - body.len()).min(MAX_RECEIPT_LINE_BYTES);
            body.extend(std::iter::repeat_n(b' ', line - 1));
            body.push(b'\n');
        }
        body
    }

    /// The on-disk budget is inclusive on read: a store of exactly `MAX_RECEIPTS_BYTES` is read
    /// whole by both read paths.
    #[test]
    fn a_store_exactly_at_the_size_budget_is_readable() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        let path = receipts_path(&dir);
        let size = usize::try_from(MAX_RECEIPTS_BYTES).unwrap();
        write_private(&path, &blank_padding(size));
        assert_eq!(fs::metadata(&path).unwrap().len(), MAX_RECEIPTS_BYTES);
        assert_eq!(count_receipts(&dir).unwrap(), 0);
        assert_eq!(load_receipts(&dir).unwrap().len(), 0);
    }

    /// The on-disk budget is inclusive on append: an append that lands exactly on it succeeds.
    #[test]
    fn an_append_that_reaches_the_size_budget_exactly_is_kept() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        let path = receipts_path(&dir);
        let new = receipt(Strategy::Patch, ReviewOutcome::Accepted);
        let line = new.to_json().unwrap().len() + 1;
        let size = usize::try_from(MAX_RECEIPTS_BYTES).unwrap();
        write_private(&path, &blank_padding(size - line));
        append_receipt(&dir, &new).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().len(), MAX_RECEIPTS_BYTES);
        assert_eq!(load_receipts(&dir).unwrap(), vec![new]);
    }

    /// Anchor C-07: an unredacted identity cannot be built at all; the JSON form of one is refused
    /// when it is read, by name. Before, only the store checked, after construction.
    #[test]
    fn an_unredacted_file_identity_cannot_be_read() {
        let good = StrategyReceipt::new(crate::redacted_id("x"), "rust", "v1", Strategy::Patch)
            .to_json()
            .unwrap();
        for bad in [
            "secret/source/path.rs",
            "0123456789ABCDEF",
            "0123456789abcde",
            "",
        ] {
            let json = good.replace(&crate::redacted_id("x").to_string(), bad);
            let error = StrategyReceipt::from_json(&json).unwrap_err().to_string();
            assert!(error.contains("redacted id"), "{bad}: {error}");
        }
        assert!(StrategyReceipt::from_json(&good).is_ok());
    }

    /// Anchor A-05: a hand-edited store cannot smuggle a path past the privacy contract; before,
    /// only `append_receipt` checked it and `load_receipts` accepted any parseable line.
    #[test]
    fn load_refuses_records_that_append_would_refuse() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        append_receipt(&dir, &receipt(Strategy::Patch, ReviewOutcome::Accepted)).unwrap();
        assert_eq!(load_receipts(&dir).unwrap().len(), 1);
        let good = fs::read(receipts_path(&dir)).unwrap();
        let unredacted =
            StrategyReceipt::new(crate::redacted_id("x"), "rust", "v1", Strategy::Patch)
                .to_json()
                .unwrap()
                .replace(&crate::redacted_id("x").to_string(), "/home/x/secret.rs");
        let path_language = StrategyReceipt::new(
            crate::redacted_id("x"),
            "../../secret",
            "v1",
            Strategy::Patch,
        )
        .to_json()
        .unwrap();
        let extra_key =
            StrategyReceipt::new(crate::redacted_id("x"), "rust", "v1", Strategy::Patch)
                .to_json()
                .unwrap()
                .replacen(
                    '{',
                    r#"{"path":"secret/src/payments.rs","source":"fn f() {}","#,
                    1,
                );
        for bad in [unredacted, path_language, extra_key] {
            let mut store = good.clone();
            store.extend_from_slice(bad.as_bytes());
            store.push(b'\n');
            write_private(&receipts_path(&dir), &store);
            let error = load_receipts(&dir).unwrap_err().to_string();
            assert!(error.contains("receipt store line 2: "), "{error}");
        }
    }

    /// Anchor C-11: a self-contradicting receipt is refused on append and on load.
    #[test]
    fn a_revisited_outcome_without_the_revisit_flag_is_refused() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        let contradictory =
            StrategyReceipt::new(crate::redacted_id("x"), "rust", "v1", Strategy::Patch)
                .with_outcome(ReviewOutcome::Revisited, false);
        let error = append_receipt(&dir, &contradictory)
            .unwrap_err()
            .to_string();
        assert!(error.contains("contradicts"), "{error}");
        let consistent = contradictory
            .clone()
            .with_outcome(ReviewOutcome::Revisited, true);
        append_receipt(&dir, &consistent).unwrap();
        let mut store = fs::read(receipts_path(&dir)).unwrap();
        store.extend_from_slice(contradictory.to_json().unwrap().as_bytes());
        store.push(b'\n');
        write_private(&receipts_path(&dir), &store);
        let error = load_receipts(&dir).unwrap_err().to_string();
        assert!(
            error.contains("receipt store line 2: ") && error.contains("contradicts"),
            "{error}"
        );
    }

    /// A store whose last record lost its newline (a torn write, a hand edit) is readable; an
    /// append gives the new receipt its own line rather than gluing it onto the last one, which
    /// made the whole store unreadable while `learn record` reported success.
    #[test]
    fn append_after_a_missing_final_newline_keeps_every_receipt() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        let first = receipt(Strategy::Patch, ReviewOutcome::Accepted);
        let second = receipt(Strategy::Syntax, ReviewOutcome::Rejected);
        append_receipt(&dir, &first).unwrap();
        let path = receipts_path(&dir);
        let mut store = fs::read(&path).unwrap();
        assert_eq!(store.pop(), Some(b'\n'));
        write_private(&path, &store);
        assert_eq!(load_receipts(&dir).unwrap(), vec![first.clone()]);
        append_receipt(&dir, &second).unwrap();
        assert_eq!(load_receipts(&dir).unwrap(), vec![first, second.clone()]);
        assert_eq!(count_receipts(&dir).unwrap(), 2);
        // A torn tail stays its own (corrupt, visible) line; the receipt after it is whole.
        let torn = fs::read(&path).unwrap().len() - 20;
        OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(torn as u64)
            .unwrap();
        append_receipt(&dir, &second).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{text}");
        assert_eq!(lines[2], second.to_json().unwrap());
        let error = load_receipts(&dir).unwrap_err().to_string();
        assert!(error.contains("receipt store line 2: "), "{error}");
        // A store that already ends in a newline gets no blank line.
        assert!(text.ends_with('\n') && !text.contains("\n\n"));
    }

    #[test]
    fn append_rejects_path_like_metadata_tokens() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        let receipt = StrategyReceipt::new(
            crate::redacted_id("x"),
            "../../secret",
            "v1",
            Strategy::Patch,
        );
        assert!(append_receipt(&dir, &receipt).is_err());
    }

    #[test]
    fn order_is_preserved() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        append_receipt(&dir, &receipt(Strategy::Patch, ReviewOutcome::Accepted)).unwrap();
        append_receipt(&dir, &receipt(Strategy::Syntax, ReviewOutcome::Accepted)).unwrap();
        let loaded = load_receipts(&dir).expect("load");
        assert_eq!(loaded[0].strategy, Strategy::Patch);
        assert_eq!(loaded[1].strategy, Strategy::Syntax);
    }

    #[test]
    fn resolver_prefers_xdg_state_home() {
        let dir = resolve_learning_dir(
            Some(OsString::from("/tmp/xdg-state-probe")),
            Some(OsString::from("/home/someone")),
        )
        .expect("dir");
        assert!(dir.starts_with("/tmp/xdg-state-probe"));
        assert!(dir.ends_with("deep-diff-forge/learning"));
    }

    #[test]
    fn resolver_falls_back_to_home_local_state() {
        let dir = resolve_learning_dir(None, Some(OsString::from("/home/someone"))).expect("dir");
        assert_eq!(
            dir,
            PathBuf::from("/home/someone/.local/state/deep-diff-forge/learning")
        );
    }

    #[test]
    fn resolver_ignores_empty_xdg() {
        let dir =
            resolve_learning_dir(Some(OsString::new()), Some(OsString::from("/home/someone")))
                .expect("dir");
        assert!(dir.starts_with("/home/someone/.local/state"));
    }

    /// A relative value is invalid (XDG Base Directory spec): it would put the store under the
    /// working directory, often the repository under review.
    #[test]
    fn resolver_ignores_relative_values() {
        let dir = resolve_learning_dir(
            Some(OsString::from("relstate")),
            Some(OsString::from("/home/someone")),
        )
        .expect("dir");
        assert_eq!(
            dir,
            PathBuf::from("/home/someone/.local/state/deep-diff-forge/learning")
        );
        assert!(matches!(
            resolve_learning_dir(
                Some(OsString::from("./state")),
                Some(OsString::from("home"))
            ),
            Err(LearningError::NoStateDir)
        ));
    }

    #[test]
    fn resolver_errors_when_nothing_set() {
        assert!(matches!(
            resolve_learning_dir(None, None),
            Err(LearningError::NoStateDir)
        ));
        assert!(matches!(
            resolve_learning_dir(Some(OsString::new()), Some(OsString::new())),
            Err(LearningError::NoStateDir)
        ));
    }

    /// SECURITY.md (learning store): "Directory/file symlinks and inode replacement are
    /// rejected." The file half, deterministically: the store's own steps (the path's metadata
    /// first, the file opened after it) with the file replaced by another inode between them, as a
    /// rename over the path does. `validate_receipts_file` is where every door compares the two
    /// (read, append to an existing store, create), so the comparison is reached here directly
    /// rather than through a race; the other checks it makes (regular file, owner-private, owned
    /// by the user, size) all pass for the replacement, so only the identity check can refuse it.
    #[cfg(unix)]
    #[test]
    fn a_receipt_store_replaced_between_its_check_and_its_open_is_refused() {
        let scratch = Scratch::new("learn-store");
        let path = receipts_path(&scratch.join("store"));
        write_private(&path, b"\n");
        let checked = fs::symlink_metadata(&path).unwrap();
        // The control: the same steps with nothing replaced pass.
        validate_receipts_file(&checked, &File::open(&path).unwrap()).unwrap();
        let replacement = path.with_extension("replacement");
        write_private(&replacement, b"\n");
        fs::rename(&replacement, &path).unwrap();
        let opened = File::open(&path).unwrap();
        let refused = validate_receipts_file(&checked, &opened)
            .map_or_else(|error| error.to_string(), |()| "accepted".to_owned());
        assert!(
            refused.contains("receipt store changed while it was being opened"),
            "a store whose inode was replaced after its check: {refused}"
        );
    }

    /// Flip the symbolic link `link` between `to_a` and `to_b` until `stop` is set: each flip is
    /// one `rename` of a fresh link over `link`, so every path through `link` names an entry under
    /// `to_a` or one under `to_b`, never nothing. Returns the number of flips.
    #[cfg(unix)]
    fn flip_until(
        link: &Path,
        to_a: &Path,
        to_b: &Path,
        stop: &std::sync::atomic::AtomicBool,
    ) -> u64 {
        let fresh = link.with_extension("fresh");
        let mut flips = 0_u64;
        while !stop.load(std::sync::atomic::Ordering::Relaxed) {
            for target in [to_a, to_b] {
                let _ = fs::remove_file(&fresh);
                if std::os::unix::fs::symlink(target, &fresh).is_ok()
                    && fs::rename(&fresh, link).is_ok()
                {
                    flips += 1;
                }
            }
        }
        flips
    }

    /// How many times a race test calls the store's step against the flipping link.
    #[cfg(unix)]
    const RACE_ROUNDS: usize = 20_000;

    /// SECURITY.md (learning store): "Directory/file symlinks and inode replacement are
    /// rejected." The directory half, through a real race (the comparison of the directory's
    /// metadata with the opened directory is inside `ensure_secure_dir`, which has no seam). The
    /// store directory is reached through a link that a second thread flips between `real/`,
    /// where `store` is a directory, and `trap/`, where `store` is a link to `victim`. A check
    /// through `real/` followed by an open through `trap/` opens `victim`; only the identity check
    /// keeps `victim` from being made `0700`. `victim` itself is reachable only through the link
    /// `trap/store`, which the store refuses by its own metadata, so on correct code its mode
    /// never changes, however the race falls: green does not depend on the timing. Red does: it
    /// needs at least one open to land in the window, which is measured in the plant run of
    /// 0.11.1 (lane T2), not promised. The rounds are counted, not timed.
    #[cfg(unix)]
    #[test]
    fn a_directory_replaced_between_its_check_and_its_open_is_not_secured() {
        use std::os::unix::fs::PermissionsExt as _;
        use std::sync::atomic::{AtomicBool, Ordering};
        let scratch = Scratch::new("learn-store");
        let (real, trap, victim) = (
            scratch.join("real"),
            scratch.join("trap"),
            scratch.join("victim"),
        );
        fs::create_dir_all(real.join("store")).unwrap();
        fs::create_dir_all(&trap).unwrap();
        fs::create_dir_all(&victim).unwrap();
        fs::set_permissions(&victim, fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink(&victim, trap.join("store")).unwrap();
        let via = scratch.join("via");
        std::os::unix::fs::symlink(&real, &via).unwrap();
        let dir = via.join("store");
        let stop = AtomicBool::new(false);
        let (refused, flips) = std::thread::scope(|scope| {
            let flipper = scope.spawn(|| flip_until(&via, &real, &trap, &stop));
            let mut refused = 0_usize;
            for _ in 0..RACE_ROUNDS {
                if ensure_secure_dir(&dir).is_err_and(|error| {
                    error
                        .to_string()
                        .contains("learning directory changed while it was being secured")
                }) {
                    refused += 1;
                }
                if fs::metadata(&victim).unwrap().permissions().mode() & 0o777 != 0o755 {
                    break;
                }
            }
            stop.store(true, Ordering::Relaxed);
            (refused, flipper.join().unwrap())
        });
        eprintln!(
            "{RACE_ROUNDS} rounds, {flips} flips, {refused} replacements refused by identity"
        );
        assert_eq!(
            fs::metadata(&victim).unwrap().permissions().mode() & 0o777,
            0o755,
            "a directory reached by replacing the store directory after its check was secured \
             ({refused} replacements were refused by identity first)"
        );
    }

    /// SECURITY.md (learning store): "New receipt files use exclusive creation." A store that is
    /// absent when it is checked is created with `create_new`: if anything appears at the path
    /// before the creation (here a link to a file that does not exist), the creation fails rather
    /// than opening or creating what the link names. Through a real race, as above: the path is
    /// reached through a link flipped between `empty/`, where there is no store, and `trap/`,
    /// where the store is a dangling link to `elsewhere`. On correct code `elsewhere` is never
    /// created, however the race falls; with a plain `create` the creation follows the link and
    /// makes it. The rounds are counted, not timed; red needs one creation in the window
    /// (measured in lane T2's plant run, not promised).
    #[cfg(unix)]
    #[test]
    fn a_link_that_appears_at_the_creation_door_is_never_followed() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let scratch = Scratch::new("learn-store");
        let (empty, trap, elsewhere) = (
            scratch.join("empty"),
            scratch.join("trap"),
            scratch.join("elsewhere.jsonl"),
        );
        fs::create_dir_all(&empty).unwrap();
        fs::create_dir_all(&trap).unwrap();
        std::os::unix::fs::symlink(&elsewhere, trap.join("strategy.jsonl")).unwrap();
        let via = scratch.join("via");
        std::os::unix::fs::symlink(&empty, &via).unwrap();
        let path = via.join("strategy.jsonl");
        let stop = AtomicBool::new(false);
        let (exclusive, created, flips) = std::thread::scope(|scope| {
            let flipper = scope.spawn(|| flip_until(&via, &empty, &trap, &stop));
            let (mut exclusive, mut created) = (0_usize, 0_usize);
            for _ in 0..RACE_ROUNDS {
                match open_receipts_for_append(&path) {
                    Ok(_) => created += 1,
                    Err(LearningError::Io(error))
                        if error.kind() == std::io::ErrorKind::AlreadyExists =>
                    {
                        exclusive += 1;
                    }
                    Err(_) => {}
                }
                // A store created in `empty/` is removed, so the next round meets no store there.
                let _ = fs::remove_file(empty.join("strategy.jsonl"));
                if fs::symlink_metadata(&elsewhere).is_ok() {
                    break;
                }
            }
            stop.store(true, Ordering::Relaxed);
            (exclusive, created, flipper.join().unwrap())
        });
        eprintln!(
            "{RACE_ROUNDS} rounds, {flips} flips, {created} stores created, {exclusive} creations refused as existing"
        );
        assert!(
            fs::symlink_metadata(&elsewhere).is_err(),
            "the store's creation followed a link that appeared at its path and created {}",
            elsewhere.display()
        );
    }

    /// SECURITY.md (learning store): "language and parser-version fields accept bounded token
    /// characters rather than paths." The parser version and both bounds, on append and on load:
    /// a path-like parser version is refused by name; a value at its bound (64 bytes for the
    /// language, 128 for the parser version) is kept and one byte more is refused. Before 0.11.1
    /// the parser-version check could be removed with the crate green, and no bound was tested
    /// (U1 audit, 2026-11-26).
    #[test]
    fn the_parser_version_and_both_bounds_hold_on_append_and_on_load() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        let with = |language: &str, version: &str| {
            StrategyReceipt::new(crate::redacted_id("x"), language, version, Strategy::Patch)
        };
        let refusal = |receipt: &StrategyReceipt| {
            append_receipt(&dir, receipt)
                .map_or_else(|error| error.to_string(), |()| "accepted".to_owned())
        };
        let version = "parser_version must be a bounded identifier token";
        let language = "language must be a bounded identifier token";
        for path in [
            "../../secret",
            "/etc/passwd",
            "src/secret.rs",
            "C:\\secret",
            "two words",
            "",
        ] {
            let error = refusal(&with("rust", path));
            assert!(error.contains(version), "parser version {path:?}: {error}");
        }
        let kept = [
            with("rust", &"v".repeat(128)),
            with(&"r".repeat(64), "v1"),
            with("rust", "tree-sitter-rust_0.24.1+git@abc"),
        ];
        for receipt in &kept {
            assert_eq!(refusal(receipt), "accepted", "{receipt:?}");
        }
        let error = refusal(&with("rust", &"v".repeat(129)));
        assert!(
            error.contains(version),
            "a parser version of 129 bytes: {error}"
        );
        let error = refusal(&with(&"r".repeat(65), "v1"));
        assert!(error.contains(language), "a language of 65 bytes: {error}");
        assert_eq!(load_receipts(&dir).unwrap(), kept.to_vec());
        // The read door applies the same checks to a hand-edited store.
        let good = fs::read(receipts_path(&dir)).unwrap();
        for (bad, why) in [
            (with("rust", "/etc/passwd"), version),
            (with("rust", &"v".repeat(129)), version),
            (with(&"r".repeat(65), "v1"), language),
        ] {
            let mut store = good.clone();
            store.extend_from_slice(bad.to_json().unwrap().as_bytes());
            store.push(b'\n');
            write_private(&receipts_path(&dir), &store);
            let error = load_receipts(&dir).map_or_else(
                |error| error.to_string(),
                |loaded| format!("loaded {} receipts", loaded.len()),
            );
            assert!(
                error.contains("receipt store line 4: ") && error.contains(why),
                "{bad:?}: {error}"
            );
        }
    }

    /// SECURITY.md (scope): "learning metadata supplied at the receipt boundary" is
    /// attacker-controlled. The boundary as `learn record --stdin` crosses it
    /// (`StrategyReceipt::from_json`, then `append_receipt`) and as a hand-edited store does
    /// (`load_receipts`): each hostile receipt is refused with its reason and the store's bytes are
    /// unchanged; an extra key is dropped at the record door and refused at the read door, and in
    /// neither case is its value stored. Before 0.11.1 the only falsifier cited for this sentence
    /// was a fuzz target that asserts no panic and a round trip (U1 audit, 2026-11-26).
    #[test]
    fn hostile_metadata_at_the_receipt_boundary_never_reaches_the_store() {
        let scratch = Scratch::new("learn-store");
        let dir = scratch.join("store");
        let good = r#"{"file_hash":"0123456789abcdef","language":"rust","parser_version":"v1","strategy":"syntax","fallback":null,"elapsed_ms":3,"bytes":10,"nodes":2,"cache":"cold","outcome":"accepted","revisited":false}"#;
        let record = |line: &str| {
            StrategyReceipt::from_json(line)
                .and_then(|receipt| append_receipt(&dir, &receipt))
                .map_or_else(|error| error.to_string(), |()| "recorded".to_owned())
        };
        assert_eq!(record(good), "recorded");
        let stored = fs::read(receipts_path(&dir)).unwrap();
        let hostile = [
            (
                good.replace("0123456789abcdef", "/home/x/secret.rs"),
                "redacted id",
            ),
            (
                good.replace("0123456789abcdef", "0123456789ABCDEF"),
                "redacted id",
            ),
            (
                good.replace(r#""language":"rust""#, r#""language":"../../secret""#),
                "language must be",
            ),
            (
                good.replace(
                    r#""parser_version":"v1""#,
                    r#""parser_version":"/etc/passwd""#,
                ),
                "parser_version must be",
            ),
            (
                good.replace(r#""outcome":"accepted""#, r#""outcome":"revisited""#),
                "contradicts",
            ),
            (
                good.replace(r#""strategy":"syntax""#, r#""strategy":"telepathy""#),
                "deserialize error",
            ),
        ];
        for (line, why) in &hostile {
            let error = record(line);
            assert!(error.contains(why), "recorded {line}: {error}");
            assert_eq!(
                fs::read(receipts_path(&dir)).unwrap(),
                stored,
                "the store changed after refusing {line}"
            );
        }
        let extra = good.replacen('{', r#"{"source":"fn secret() {}","#, 1);
        assert_eq!(record(&extra), "recorded");
        let text = fs::read_to_string(receipts_path(&dir)).unwrap();
        assert!(!text.contains("secret"), "an extra key was stored: {text}");
        // The read door: each hostile line, written into the store by hand, is refused by line.
        let stored = fs::read(receipts_path(&dir)).unwrap();
        for (line, why) in hostile
            .iter()
            .map(|(line, why)| (line.as_str(), *why))
            .chain([(extra.as_str(), "not a receipt field")])
        {
            let mut store = stored.clone();
            store.extend_from_slice(line.as_bytes());
            store.push(b'\n');
            write_private(&receipts_path(&dir), &store);
            let error = load_receipts(&dir).map_or_else(
                |error| error.to_string(),
                |loaded| format!("loaded {} receipts", loaded.len()),
            );
            assert!(
                error.contains("receipt store line 3: ") && error.contains(why),
                "loaded {line}: {error}"
            );
        }
    }
}
