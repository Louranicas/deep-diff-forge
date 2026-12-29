//! The starts of sessions that their project's ledger does not hold yet (package NOANS of 0.11.2,
//! registers KI-489, KI-499 and KI-500; Vesper's answers 30, 31, 33 and 34).
//!
//! A start whose base could not be read, or whose record could not be written, was "no start" to
//! every later session: one that went on with the conversation took the start before it, under an
//! older policy, and a project whose first start failed was recorded later, past what no stop had
//! judged. Here such a start leaves an entry, before Git is asked for its base, which goes away
//! only once the ledger is read back with the record.
//!
//! `STATE/pending/lock` is lock 3 of the hooks' order ([`Held`]); `STATE/pending/BUCKET/` has the
//! entries of one repository, `SESSION-TREE.json` each, with `SESSION-TREE.tips` beside one that
//! proposes the project's first baseline. BUCKET only finds the directory: every entry names its
//! repository whole.
//!
//! **Lock order** (every hook; each wait is bounded): 1 the session's lock, 2 the project lock, 3
//! this one, 4 a real write turn of the state directory ([`super::At::write_turn`]), 5 the ledger's.
//! A lock is waited for only by a hook that holds none after it. A holder of 4 may wait for 5; a holder
//! of 5 waits for none. Making `STATE/pending` and its lock file is done under 4, which is let go
//! before 3 is waited for.

use super::{At, Place, hook, is_digest, is_identity, is_instance, note_session, random_hex};
use crate::ledger::Extent;
use nix::errno::Errno;
use serde_json::{Value, json};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The directory of the entries in the hooks' state directory.
const DIRECTORY: &str = "pending";
/// The lock file in it, opened for writing (over NFS an exclusive lock needs that) and never removed.
const LOCK: &str = "lock";
/// The version of the entries this build writes and reads.
const VERSION: u64 = 1;
/// The most names of any kind in the directory of one repository: more, and it is not read whole.
const NAMES: usize = 256;
/// The most bytes of an entry.
const ENTRY_CAP: u64 = 64 * 1024;
/// The most commits of a proposed first baseline, and so of a tips file.
const TIPS: usize = 100_000;

/// What is known of a start whose record is not confirmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Kind {
    /// The working tree is known, and not what the session starts from: `head` is what the tree's
    /// `HEAD` held (`None`: that was not read), `id` the commit its name led to by the files alone,
    /// and `cause` why Git's answer is missing.
    Unresolved {
        head: Option<String>,
        id: Option<String>,
        cause: String,
    },
    /// The commit it starts from.
    Start { base: String },
    /// Git answered that there is no commit there: a session that goes on after it is not one of the
    /// start before it. `orphan`: the repository had commits elsewhere.
    Empty { orphan: bool },
}

/// The first baseline an entry proposes: its commits are in the entry's tips file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Proposal {
    pub(super) head: Option<String>,
    pub(super) count: usize,
    pub(super) sha256: String,
}

/// What the ledger was as the entry was published, in its actual bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Before {
    /// There was none.
    Absent,
    /// This much of it; damaged where the extent says so.
    Extent(Extent),
    /// It could not be read, or its directory could not.
    Unread,
}

/// A repository as an entry names it: the inode of its common directory, when that was made (`None`:
/// the file system does not say, which is a value of its own) and its path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Repository {
    inode: String,
    born: Option<String>,
    path: String,
}

impl Repository {
    /// The repository of `place`; `None` where its path is not text or it cannot be looked at.
    pub(super) fn of(place: &Place) -> Option<Self> {
        let born = std::fs::metadata(&place.common).ok()?.created().ok();
        let since = born.and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok());
        Some(Self {
            inode: place.id.clone(),
            born: since.map(|at| format!("{}.{:09}", at.as_secs(), at.subsec_nanos())),
            path: place.common.to_str()?.to_owned(),
        })
    }

    /// The name of its directory.
    fn bucket(&self) -> PathBuf {
        let words = format!("{}\n{}", self.inode, self.born.as_deref().unwrap_or("-"));
        let digest = deep_diff_forge_core::sha256_hex(words.as_bytes());
        PathBuf::from(hook::short_id(&digest, 16))
    }

    /// Whether `other` is this repository: with a birth time the inode and that time say so, also
    /// where it was moved; without one its path must be the same too.
    fn is(&self, other: &Self) -> bool {
        (&self.inode, &self.born) == (&other.inode, &other.born)
            && (self.born.is_some() || self.path == other.path)
    }
}

/// Which start an entry is of: the session, as its state file names it, and its working tree.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Who {
    session: String,
    pub(super) worktree: String,
}

impl Who {
    /// The start of the session of `state_file` in the tree `worktree`.
    pub(super) fn of(state_file: &Path, worktree: &str) -> Option<Self> {
        Some(Self {
            session: note_session(state_file)?.to_owned(),
            worktree: worktree.to_owned(),
        })
    }

    /// Its session as the ledger's records name it.
    pub(super) fn key(&self) -> &str {
        self.session.get(..16).unwrap_or(&self.session)
    }

    /// Whether it is a start of the session that a note names `session`.
    pub(super) fn is(&self, session: &str) -> bool {
        self.session == session
    }

    fn file(&self, extension: &str) -> PathBuf {
        PathBuf::from(format!("{}-{}.{extension}", self.session, self.worktree))
    }

    /// The start whose entry or tips file is called `name`.
    fn from_name(name: &str) -> Option<Self> {
        let (session, worktree) = name.split_once('-')?;
        let hex = |text: &str| text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        (session.len() == 32 && hex(session) && is_tree(worktree)).then(|| Self {
            session: session.to_owned(),
            worktree: worktree.to_owned(),
        })
    }
}

/// Whether `text` names a working tree as [`super::tree_instance`] does.
fn is_tree(text: &str) -> bool {
    text == super::MAIN_TREE || is_instance(text) || is_instance(&text.replacen('x', "0", 1))
}

/// One start that is not confirmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Entry {
    /// Its place in the order of publication, given under lock 3.
    pub(super) seq: u64,
    pub(super) repository: Repository,
    pub(super) who: Who,
    pub(super) kind: Kind,
    pub(super) proposal: Option<Proposal>,
    /// Whether it may be recorded where the project has no first record and it proposes none
    /// ([`crate::ledger::Begin::alone`]).
    pub(super) alone: bool,
    pub(super) before: Before,
    /// The starts that were open as it was published: a record of one of them after `before` is
    /// explained by that.
    pub(super) earlier: Vec<Who>,
    /// The sessions with a resumption pending in this working tree as it was published, by the notes that
    /// stood then: none of them goes on with this start. `None`: they could not all be read.
    pub(super) pending: Option<Vec<String>>,
}

impl Entry {
    /// The entry as its file holds it: one line of JSON.
    fn text(&self) -> String {
        let who = |who: &Who| json!([who.session, who.worktree]);
        let kind = match &self.kind {
            Kind::Unresolved { head, id, cause } => {
                json!({"is": "unresolved", "head": head, "id": id, "cause": cause})
            }
            Kind::Start { base } => json!({"is": "start", "base": base}),
            Kind::Empty { orphan } => json!({"is": "empty", "orphan": orphan}),
        };
        let before = match &self.before {
            Before::Absent => json!({"is": "absent"}),
            Before::Unread => json!({"is": "unread"}),
            Before::Extent(extent) => json!({
                "is": "extent", "bytes": extent.bytes, "sha256": extent.sha256,
                "sound_bytes": extent.sound_bytes, "sound_sha256": extent.sound_sha256,
            }),
        };
        let proposal = (self.proposal.as_ref())
            .map(|p| json!({"head": p.head, "tips_count": p.count, "tips_sha256": p.sha256}));
        let repository = json!({
            "inode": self.repository.inode, "born": self.repository.born,
            "path": self.repository.path,
        });
        let earlier: Vec<Value> = self.earlier.iter().map(who).collect();
        let entry = json!({
            "v": VERSION, "seq": self.seq, "repository": repository, "start": who(&self.who),
            "kind": kind, "baseline": proposal, "alone": self.alone, "ledger": before,
            "earlier": earlier, "pending": self.pending,
        });
        format!("{entry}\n")
    }

    /// The entry `text`; `None` for anything [`Entry::text`] does not write.
    fn from_text(text: &str) -> Option<Self> {
        let line = text.strip_suffix('\n')?;
        if hook::has_duplicate_key(line) {
            return None;
        }
        let entry: Value = serde_json::from_str(line).ok()?;
        let text_of = |value: &Value| value.as_str().map(str::to_owned);
        // (a member that may be null is null or text, and no third thing)
        let text_or_null = |value: &Value| match value {
            Value::Null => Some(None),
            Value::String(text) => Some(Some(text.clone())),
            _ => None,
        };
        let commit = |id: &String| super::is_commit_id(id);
        let who = |value: &Value| {
            let name = format!("{}-{}", value[0].as_str()?, value[1].as_str()?);
            Who::from_name(&name)
        };
        let digest = |value: &Value| text_of(value).filter(|text| is_digest(text));
        let kind = &entry["kind"];
        let kind = match kind["is"].as_str()? {
            "unresolved" => Kind::Unresolved {
                head: text_or_null(&kind["head"])?,
                id: match text_or_null(&kind["id"])? {
                    Some(id) if !commit(&id) => return None,
                    id => id,
                },
                cause: text_of(&kind["cause"])?,
            },
            "start" => Kind::Start {
                base: text_of(&kind["base"]).filter(commit)?,
            },
            "empty" => Kind::Empty {
                orphan: kind["orphan"].as_bool()?,
            },
            _ => return None,
        };
        let before = &entry["ledger"];
        let before = match before["is"].as_str()? {
            "absent" => Before::Absent,
            "unread" => Before::Unread,
            "extent" => Before::Extent(
                Some(Extent {
                    bytes: before["bytes"].as_u64()?,
                    sha256: digest(&before["sha256"])?,
                    sound_bytes: before["sound_bytes"].as_u64()?,
                    sound_sha256: digest(&before["sound_sha256"])?,
                })
                .filter(|extent| extent.sound_bytes <= extent.bytes)?,
            ),
            _ => return None,
        };
        let proposal = match &entry["baseline"] {
            Value::Null => None,
            baseline => Some(Proposal {
                head: text_or_null(&baseline["head"])?,
                count: usize::try_from(baseline["tips_count"].as_u64()?)
                    .ok()
                    .filter(|count| *count <= TIPS)?,
                sha256: digest(&baseline["tips_sha256"])?,
            }),
        };
        let read = Self {
            seq: entry["seq"].as_u64()?,
            repository: Repository {
                inode: text_of(&entry["repository"]["inode"]).filter(|id| is_identity(id))?,
                born: text_or_null(&entry["repository"]["born"])?,
                path: text_of(&entry["repository"]["path"])?,
            },
            who: who(&entry["start"])?,
            kind,
            proposal,
            alone: entry["alone"].as_bool()?,
            before,
            earlier: (entry["earlier"].as_array()?.iter())
                .map(who)
                .collect::<Option<_>>()?,
            pending: match &entry["pending"] {
                Value::Null => None,
                pending => Some(
                    (pending.as_array()?.iter())
                        .map(text_of)
                        .collect::<Option<_>>()?,
                ),
            },
        };
        // (nothing beside what is written, and nothing in another form)
        (read.text() == text).then_some(read)
    }
}

/// Why the entries cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Unusable {
    /// The file system answers that it has no locks: no order of the starts can be had there.
    NoLocks(Errno),
    /// Another hook held lock 3, or the write turn, for longer than this one waits.
    Busy,
    /// The directory or its lock file is not there and cannot be made, for this cause. That there is
    /// no entry is known only as long as the write turn is held.
    Absent(String),
    /// Anything else: what is there is not known.
    Unknown(String),
}

/// Lock 3, held: the hook alone lists, numbers, writes and removes entries.
pub(super) struct Held {
    /// `STATE/pending`.
    root: At,
    _lock: nix::fcntl::Flock<std::fs::File>,
}

/// The entries of one repository as they were listed whole under [`Held`].
#[derive(Debug, Default)]
pub(super) struct Listed {
    /// In the order of [`Entry::seq`].
    pub(super) entries: Vec<Entry>,
}

impl Listed {
    /// The entry of the start `who`.
    pub(super) fn of(&self, who: &Who) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.who == *who)
    }
}

/// Lock 3 in the state directory at `state`, waited for at most `wait`; it is the open directory `bound`,
/// where the hook has one. With `make`, `STATE/pending` and its lock file are made first where they are
/// missing, under the write turn, which is let go before the lock is waited for. They are found by name:
/// a state directory that cannot be listed says nothing of what is in it.
pub(super) fn hold(
    state: &Path,
    bound: Option<&At>,
    make: bool,
    wait: Duration,
) -> Result<Held, Unusable> {
    let until = super::Deadline::after(wait);
    let root = match directory(state, bound) {
        Ok(Some(root)) => root,
        Ok(None) if make => made(state, bound, super::ADVICE_LOCK_WAIT.min(until.left()))?,
        Ok(None) => return Err(Unusable::Absent("there is none".to_owned())),
        Err(error) => return Err(Unusable::Unknown(error.to_string())),
    };
    let file = match lock_file(&root, false) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let root = made(state, bound, super::ADVICE_LOCK_WAIT.min(until.left()))?;
            lock_file(&root, false)
        }
        opened => opened,
    };
    let file = file.map_err(|error| Unusable::Unknown(error.to_string()))?;
    let lock = locked(file, until)?;
    // (a state directory that was moved is gone on with where it is open: what is in it has other names)
    let named = bound.is_some_and(|bound| !bound.still_named()) || root.still_named();
    if !named || !same_file(&root, &lock) {
        return Err(Unusable::Unknown(
            "the directory of the pending starts was moved, or its lock file replaced".to_owned(),
        ));
    }
    Ok(Held { root, _lock: lock })
}

/// `STATE/pending` of the state directory at `state`, open; `None` where nothing stands at its name. Where
/// the hook has that directory open (`bound`) it is looked for in it, whatever its name names by then.
pub(super) fn directory(state: &Path, bound: Option<&At>) -> std::io::Result<Option<At>> {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    if let Some(bound) = bound {
        return match bound.child(Path::new(DIRECTORY)) {
            Ok(root) => Ok(Some(root)),
            Err(error) if error.kind() == NotFound => Ok(None),
            Err(error) => Err(error),
        };
    }
    let name = state.join(DIRECTORY);
    match At::open(&name, false) {
        Ok(root) => Ok(Some(root)),
        Err(error) if matches!(error.kind(), NotFound | NotADirectory) => {
            match std::fs::symlink_metadata(&name) {
                Err(none) if matches!(none.kind(), NotFound | NotADirectory) => Ok(None),
                Ok(_) | Err(_) => Err(error),
            }
        }
        Err(error) => Err(error),
    }
}

/// Make `STATE/pending` and its lock file, whichever is missing, in the write turn.
///
/// Where another hook has that turn for longer than `wait` nothing is made, and there is none: a commit
/// then takes the turn itself, in which that stays so, or is not made ([`super::Session::commits`]). The
/// directory keeps itself out of every working tree.
fn made(state: &Path, bound: Option<&At>, wait: Duration) -> Result<At, Unusable> {
    let absent = |error: std::io::Error| Unusable::Absent(error.to_string());
    let opened;
    let at = if let Some(bound) = bound {
        bound
    } else {
        opened = At::open(state, false).map_err(absent)?;
        &opened
    };
    let turn = match at.write_turn(wait) {
        Ok(Some(turn)) => turn,
        Ok(None) => return Err(Unusable::NoLocks(Errno::ENOLCK)),
        Err(why) => return Err(Unusable::Absent(why)),
    };
    match at.make_directory(Path::new(DIRECTORY)) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(absent(error)),
    }
    let root = directory(state, bound).map_err(|error| Unusable::Unknown(error.to_string()))?;
    let root = root.ok_or_else(|| Unusable::Unknown("it went away".to_owned()))?;
    super::ignore_everything_at(&root);
    lock_file(&root, true).map_err(absent)?;
    drop(turn);
    Ok(root)
}

fn lock_file(root: &At, create: bool) -> std::io::Result<std::fs::File> {
    use nix::fcntl::OFlag;
    let mut flags = OFlag::O_RDWR | OFlag::O_NONBLOCK;
    if create {
        flags |= OFlag::O_CREAT;
    }
    let file = root.file(Path::new(LOCK), (flags, At::NEW.1))?;
    if file.metadata()?.is_file() {
        Ok(file)
    } else {
        Err(std::io::Error::other("its lock is not a regular file"))
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "the pending starts' door: a hook waits a bounded time, in short sleeps, for another hook's"
)]
fn locked(
    mut file: std::fs::File,
    until: super::Deadline,
) -> Result<nix::fcntl::Flock<std::fs::File>, Unusable> {
    use nix::fcntl::{Flock, FlockArg};
    loop {
        match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
            Ok(lock) => return Ok(lock),
            Err((back, Errno::EWOULDBLOCK | Errno::EINTR)) if !until.left().is_zero() => {
                file = back;
                std::thread::sleep(Duration::from_millis(2));
            }
            Err((_, Errno::EWOULDBLOCK | Errno::EINTR)) => return Err(Unusable::Busy),
            Err((_, errno)) if super::no_locks_here(errno) || errno == Errno::EBADF => {
                return Err(Unusable::NoLocks(errno));
            }
            Err((_, errno)) => return Err(Unusable::Unknown(errno.to_string())),
        }
    }
}

/// Whether the lock file at its name is the one that is locked.
fn same_file(root: &At, lock: &std::fs::File) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    let named = root.identity_of(Path::new(LOCK));
    let held = lock.metadata();
    matches!((named, held), (Ok(named), Ok(held))
        if named == (i128::from(held.dev()), i128::from(held.ino())))
}

/// Put `text` at the name `file` in `at`, whole or not at all; the text is given to the disk, and the name
/// by the caller, with the directory.
fn write(at: &At, file: &Path, text: &str) -> std::io::Result<()> {
    let partial = file.with_extension(format!("{}.partial", random_hex()));
    at.file(&partial, At::NEW)
        .and_then(|mut made| {
            made.write_all(text.as_bytes())?;
            made.sync_all()
        })
        .and_then(|()| at.rename(&partial, file))
        .inspect_err(|_| {
            let _ = at.remove(&partial);
        })
}

/// A regular file of this user with one name, at `file` in `at`.
fn own_file(at: &At, file: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::MetadataExt as _;
    let opened = at.file(file, At::READ)?;
    let found = opened.metadata()?;
    if found.is_file() && found.nlink() == 1 && found.uid() == nix::unistd::geteuid().as_raw() {
        Ok(opened)
    } else {
        Err(std::io::Error::other("it is not a file of this user's own"))
    }
}

/// What a name in the directory of a repository is.
enum Named {
    Entry(Who),
    Tips(Who),
    /// A file that a writer of this protocol had not moved into place.
    Partial,
}

fn named(name: &str) -> Option<Named> {
    let (stem, extension) = name.split_once('.')?;
    let who = Who::from_name(stem)?;
    match extension {
        "json" => Some(Named::Entry(who)),
        "tips" => Some(Named::Tips(who)),
        _ => (extension.strip_suffix(".partial"))
            .filter(|hex| is_instance(hex))
            .map(|_| Named::Partial),
    }
}

impl Held {
    /// The directory of the entries of `repository`; `None` where there is none.
    fn bucket(&self, repository: &Repository) -> std::io::Result<Option<At>> {
        match self.root.child(&repository.bucket()) {
            Ok(at) => Ok(Some(at)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Every entry of `repository`. `Err` where they are not all known: the listing did not end by
    /// itself within [`NAMES`], or a name in it is not one this protocol gives, or an entry is not one
    /// this build writes for its name and this repository, or two have one place in the order. What a
    /// writer that is gone had not finished is taken away, and only that: every writer holds this lock.
    pub(super) fn list(&self, repository: &Repository) -> Result<Listed, Unusable> {
        use std::os::unix::ffi::OsStrExt as _;
        let unknown = |error: std::io::Error| Unusable::Unknown(error.to_string());
        let Some(at) = self.bucket(repository).map_err(unknown)? else {
            return Ok(Listed::default());
        };
        let listed = at.file(Path::new("."), At::DIRECTORY).map_err(unknown)?;
        let mut listed = nix::dir::Dir::from_fd(listed.into()).map_err(|e| unknown(e.into()))?;
        let (mut entries, mut tips, mut partial) = (Vec::new(), Vec::new(), Vec::new());
        let mut count = 0;
        for name in listed.iter() {
            let name = name.map_err(|e| unknown(e.into()))?;
            let name = std::ffi::OsStr::from_bytes(name.file_name().to_bytes()).to_owned();
            if name == "." || name == ".." {
                continue;
            }
            count += 1;
            if count > NAMES {
                return Err(Unusable::Unknown(format!("there are more than {NAMES}")));
            }
            let what = |why: &str| {
                Unusable::Unknown(format!(
                    "{} {why}",
                    super::shown(&at.path(Path::new(&name)))
                ))
            };
            match name.to_str().and_then(named) {
                Some(Named::Entry(who)) => entries.push(
                    read_entry(&at, Path::new(&name))
                        .filter(|entry| entry.who == who && entry.repository.is(repository))
                        .ok_or_else(|| what("is not an entry this build can use"))?,
                ),
                Some(Named::Tips(who)) => tips.push(who),
                Some(Named::Partial) => partial.push(PathBuf::from(&name)),
                None => return Err(what("is no name of this build's")),
            }
        }
        entries.sort_by_key(|entry| entry.seq);
        if entries.windows(2).any(|two| two[0].seq == two[1].seq) {
            return Err(Unusable::Unknown(
                "two have one place in their order".to_owned(),
            ));
        }
        for who in tips {
            if !entries.iter().any(|entry| entry.who == who) {
                partial.push(who.file("tips"));
            }
        }
        for file in partial {
            if own_file(&at, &file).is_ok() {
                let _ = at.remove(&file);
            }
        }
        Ok(Listed { entries })
    }

    /// Write `entry`, with the commits of the baseline it proposes first. Its place in the order is the
    /// one it has where it stands in `listed`, else the next after that list: one that another hook
    /// recorded and took away meanwhile has none any more, and its old one can be another start's by now.
    pub(super) fn publish(
        &self,
        entry: &mut Entry,
        listed: &Listed,
        tips: Option<&[String]>,
    ) -> std::io::Result<()> {
        let bucket = entry.repository.bucket();
        let at = match self.root.make_directory(&bucket) {
            Ok(()) => super::sync_directory(&self.root.dir),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(error),
        }
        .and_then(|()| self.root.child(&bucket))?;
        if listed.of(&entry.who).is_none() {
            let last = listed.entries.last().map_or(0, |last| last.seq);
            entry.seq = (last.checked_add(1)).ok_or_else(|| std::io::Error::other("no number"))?;
            for open in &listed.entries {
                if !entry.earlier.contains(&open.who) {
                    entry.earlier.push(open.who.clone());
                }
            }
        }
        let text = entry.text();
        if text.len() as u64 > ENTRY_CAP {
            return Err(std::io::Error::other(
                "the entry is larger than one is read",
            ));
        }
        if let Some(tips) = tips.filter(|_| entry.proposal.is_some()) {
            write(&at, &entry.who.file("tips"), &super::tips_text(tips).0)?;
        }
        write(&at, &entry.who.file("json"), &text)?;
        // (once for both names: an entry whose commits are not there is not read as one that has none)
        super::sync_directory(&at.dir)
    }

    /// The commits of the baseline that `entry` proposes. `Err`: they are not those it names.
    pub(super) fn tips(&self, entry: &Entry) -> Result<Option<Vec<String>>, String> {
        let Some(proposal) = &entry.proposal else {
            return Ok(None);
        };
        let file = entry.who.file("tips");
        let read = || {
            let at = self.bucket(&entry.repository)?;
            let at = at.ok_or_else(|| std::io::Error::other("it went away"))?;
            let mut text = String::new();
            let most = (TIPS as u64).saturating_mul(65);
            own_file(&at, &file)?
                .take(most + 1)
                .read_to_string(&mut text)?;
            Ok::<_, std::io::Error>(text)
        };
        let text = read().map_err(|e| format!("its commits could not be read: {e}"))?;
        let tips: Vec<String> = text.lines().map(str::to_owned).collect();
        let whole = tips.len() == proposal.count
            && super::tips_text(&tips) == (text, proposal.sha256.clone())
            && tips.iter().all(|tip| super::is_commit_id(tip));
        whole
            .then_some(Some(tips))
            .ok_or_else(|| "its commits are not those it names".to_owned())
    }

    /// Take the entry of the start `who` away, then its commits, and the repository's directory with the
    /// last of them: every writer in it holds this lock, and makes it again where it is missing.
    pub(super) fn remove(&self, repository: &Repository, who: &Who) -> std::io::Result<()> {
        let Some(at) = self.bucket(repository)? else {
            return Ok(());
        };
        for file in [who.file("json"), who.file("tips")] {
            match at.remove(&file) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
                Ok(()) | Err(_) => {}
            }
        }
        let _ = self.root.remove_directory(&repository.bucket());
        // (not given to the disk: one that comes back after a power cut is found recorded, and goes)
        Ok(())
    }

    /// The path of the entry of `who`, for a person who gives that start up.
    pub(super) fn path(&self, repository: &Repository, who: &Who) -> PathBuf {
        self.root.path(&repository.bucket()).join(who.file("json"))
    }
}

/// The entry in the file `file`; `None` where that is not one this build reads.
fn read_entry(at: &At, file: &Path) -> Option<Entry> {
    let mut text = String::new();
    own_file(at, file)
        .ok()?
        .take(ENTRY_CAP + 1)
        .read_to_string(&mut text)
        .ok()?;
    Entry::from_text(&text)
}

/// Whether an entry of the start `who` stands, looked at without lock 3: the session's every hook asks.
/// `Err`: that could not be looked at.
pub(super) fn stands(state: &Path, repository: &Repository, who: &Who) -> std::io::Result<bool> {
    let file = Path::new(DIRECTORY)
        .join(repository.bucket())
        .join(who.file("json"));
    match std::fs::symlink_metadata(state.join(&file)) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// The file of a start of the session of `state_file` that is retained in the state directory `dir`, in any
/// repository, but for one that had no commit: for `agent check`, which writes nothing and takes no lock.
/// `Err`: that could not be looked at.
pub(super) fn open_start(dir: &Path, state_file: &Path) -> std::io::Result<Option<PathBuf>> {
    let Some(root) = directory(dir, None)? else {
        return Ok(None);
    };
    let session = note_session(state_file).unwrap_or_default();
    for bucket in root.names(super::STALE_LOOKED_AT)? {
        let Ok(at) = root.child(Path::new(&bucket)) else {
            continue;
        };
        for name in at.names(NAMES)? {
            let own = name.to_str().and_then(named);
            if !matches!(own, Some(Named::Entry(who)) if who.is(session)) {
                continue;
            }
            let file = Path::new(&name);
            if !matches!(read_entry(&at, file), Some(entry) if matches!(entry.kind, Kind::Empty { .. }))
            {
                return Ok(Some(at.path(file)));
            }
        }
    }
    Ok(None)
}

/// What the working tree's `HEAD` holds, and the commit that leads to by the files alone: evidence of
/// what a start began from where Git's answer is missing, to be asked of Git later and used only when
/// it names that very commit.
pub(super) fn head_by_files(place: &Place) -> (Option<String>, Option<String>) {
    let read = |path: &Path| {
        let mut text = String::new();
        let file = super::read_unfollowed(path).ok()?;
        let regular = file.metadata().is_ok_and(|found| found.is_file());
        regular.then_some(())?;
        file.take(ENTRY_CAP / 2).read_to_string(&mut text).ok()?;
        Some(text.trim_end().to_owned())
    };
    let commit = |id: String| super::is_commit_id(&id).then_some(id);
    let Some(head) = read(&place.git_dir.join("HEAD")).filter(|head| !head.is_empty()) else {
        return (None, None);
    };
    let id = match head.strip_prefix("ref: ") {
        None => commit(head.clone()),
        // (a name that goes out of the directory is not followed)
        Some(name) if name.starts_with("refs/") && !name.split('/').any(|part| part == "..") => {
            let loose = place.common.join(name);
            match std::fs::symlink_metadata(&loose) {
                Ok(_) => read(&loose).and_then(commit),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => packed(place, name),
                Err(_) => None,
            }
        }
        Some(_) => None,
    };
    (Some(head), id)
}

/// The commit that the file of packed names gives `name`, of its first 64 MiB.
fn packed(place: &Place, name: &str) -> Option<String> {
    use std::io::BufRead as _;
    let file = super::read_unfollowed(&place.common.join("packed-refs")).ok()?;
    let regular = file.metadata().is_ok_and(|found| found.is_file());
    regular.then_some(())?;
    for line in std::io::BufReader::new(file.take(64 << 20)).lines() {
        let line = line.ok()?;
        if let Some((id, named)) = line.split_once(' ')
            && named == name
        {
            return super::is_commit_id(id).then(|| id.to_owned());
        }
    }
    None
}

/// What the ledger in `own` is now, for an entry that is published.
pub(super) fn before(own: &Path) -> Before {
    match crate::ledger::bytes_now(own) {
        Ok(None) => Before::Absent,
        Ok(Some(extent)) => Before::Extent(extent),
        Err(_) => Before::Unread,
    }
}

/// The sessions with a resumption pending in the state directory `state` that fixed the ledger of
/// `repository` for the working tree `worktree`, each with how many bytes of it. `None`: the notes there
/// cannot all be read.
pub(super) fn resumptions(
    state: &At,
    repository: &Repository,
    worktree: &str,
) -> Option<Vec<(String, u64)>> {
    use std::os::unix::ffi::OsStrExt as _;
    let listed = state.file(Path::new("."), At::DIRECTORY).ok()?;
    let mut listed = nix::dir::Dir::from_fd(listed.into()).ok()?;
    let mut out = Vec::new();
    for name in listed.iter() {
        let name = name.ok()?;
        let name = Path::new(std::ffi::OsStr::from_bytes(name.file_name().to_bytes())).to_owned();
        if name
            .extension()
            .is_none_or(|extension| extension != "resuming")
        {
            continue;
        }
        let state_file = name.with_extension("json");
        let Some(note) = super::resuming_in(state, &state_file).ok()? else {
            continue;
        };
        // (one that fixed nothing is settled by no entry)
        if let (Some(session), Ok(target)) = (note_session(&state_file), note.target)
            && target.repository == repository.inode
            && target.worktree == worktree
        {
            out.push((session.to_owned(), target.ledger.bytes));
        }
    }
    Some(out)
}

impl Entry {
    /// Its file, where the state directory is `state`.
    pub(super) fn file_in(&self, state: &Path) -> PathBuf {
        let bucket = state.join(DIRECTORY).join(self.repository.bucket());
        bucket.join(self.who.file("json"))
    }

    /// Whether this one, which stands, says all that `now` does: the same, or the same commit found by the
    /// files alone, which Git is asked for again before it is used.
    pub(super) fn says(&self, now: &Self) -> bool {
        let named = match (&self.kind, &now.kind) {
            (Kind::Unresolved { id: Some(id), .. }, Kind::Start { base }) => id == base,
            _ => false,
        };
        let same = Self {
            kind: self.kind.clone(),
            ..now.clone()
        };
        self == now || (named && *self == same)
    }

    /// How far the ledger went as it was published; `None` where that is not known.
    pub(super) fn from(&self) -> Option<u64> {
        match &self.before {
            Before::Absent => Some(0),
            Before::Extent(extent) => Some(extent.bytes),
            Before::Unread => None,
        }
    }

    /// Whether a resumption that is pending in `state` needs it, also where the ledger holds its start
    /// now: one of the same working tree that fixed the ledger where it did not hold it yet, and began
    /// after it. Looked at in the write turn.
    pub(super) fn needed(&self, state: &At) -> bool {
        let Some(from) = self.from() else {
            return true;
        };
        let Some(resumptions) = resumptions(state, &self.repository, &self.who.worktree) else {
            return true;
        };
        resumptions.iter().any(|(session, bytes)| {
            *bytes >= from
                && *session != self.who.session
                && !(self.pending.as_ref()).is_some_and(|before| before.contains(session))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn repository() -> Repository {
        Repository {
            inode: "7".to_owned(),
            born: Some("1.000000002".to_owned()),
            path: "/p/.git".to_owned(),
        }
    }

    fn entry(session: char, kind: Kind) -> Entry {
        Entry {
            seq: 0,
            repository: repository(),
            who: Who {
                session: String::from(session).repeat(32),
                worktree: super::super::MAIN_TREE.to_owned(),
            },
            kind,
            proposal: None,
            alone: false,
            before: Before::Absent,
            earlier: Vec::new(),
            pending: Some(Vec::new()),
        }
    }

    fn start() -> Kind {
        Kind::Start {
            base: ID.to_owned(),
        }
    }

    /// The state directory of a test, open, and lock 3 in it.
    fn state(scratch: &deep_diff_forge_testkit::Scratch, name: &str) -> (At, Held) {
        let dir = scratch.join(name);
        std::fs::create_dir(&dir).unwrap();
        let at = At::open(&dir, false).unwrap();
        let held = hold(&at.name, Some(&at), true, Duration::from_secs(5)).unwrap();
        (at, held)
    }

    /// An entry is read as it was written, whichever start it is, and only so: with a member more, with one
    /// less or of another kind, in another form, of a later version or cut short it is none.
    #[test]
    fn an_entry_is_read_as_it_was_written_or_not_at_all() {
        let extent = Extent::empty();
        let kinds = [
            start(),
            Kind::Empty { orphan: true },
            Kind::Empty { orphan: false },
            Kind::Unresolved {
                head: Some("ref: refs/heads/main".to_owned()),
                id: Some(ID.to_owned()),
                cause: "c".to_owned(),
            },
            Kind::Unresolved {
                head: None,
                id: None,
                cause: String::new(),
            },
        ];
        for kind in kinds {
            for before in [
                Before::Absent,
                Before::Unread,
                Before::Extent(extent.clone()),
            ] {
                for pending in [None, Some(vec!["b".repeat(32)])] {
                    let written = Entry {
                        seq: 3,
                        before: before.clone(),
                        pending,
                        proposal: Some(Proposal {
                            head: None,
                            count: 1,
                            sha256: deep_diff_forge_core::sha256_hex(b"x"),
                        }),
                        earlier: vec![entry('c', start()).who],
                        ..entry('a', kind.clone())
                    };
                    let text = written.text();
                    assert_eq!(Entry::from_text(&text).as_ref(), Some(&written), "{text}");
                    for other in [
                        text.replacen("\"v\":1", "\"v\":2", 1),
                        text.replacen("\"v\":1", "\"v\":1,\"w\":1", 1),
                        text.replacen("\"alone\":false,", "", 1),
                        text.replacen("\"alone\":false", "\"alone\":null", 1),
                        text.replacen(':', ": ", 1),
                        text.trim_end().to_owned(),
                        text[..text.len() / 2].to_owned(),
                        text.clone() + "\n",
                    ] {
                        assert_ne!(other, text, "(control) nothing was changed");
                        assert_eq!(Entry::from_text(&other), None, "{other}");
                    }
                }
            }
        }
    }

    /// The entries of a repository are listed whole, in the order they were published in, or they are not
    /// known: a name that is no entry's, an entry under another start's name, one of another repository, a
    /// link, two of one place and more than are looked at each make them so. What a writer that is gone left
    /// half done, and commits with no entry, are taken away.
    #[test]
    fn entries_that_are_not_all_known_are_not_a_list() {
        let scratch = deep_diff_forge_testkit::Scratch::new("pending-list");
        let (_at, held) = state(&scratch, "s");
        let repository = repository();
        assert_eq!(held.list(&repository).unwrap().entries, [], "(control)");
        let (mut first, mut second) = (entry('b', start()), entry('a', start()));
        for one in [&mut first, &mut second] {
            let listed = held.list(&repository).unwrap();
            held.publish(one, &listed, None).unwrap();
        }
        assert_eq!((first.seq, second.seq), (1, 2));
        assert_eq!(second.earlier, [first.who.clone()]);
        let both = || held.list(&repository).map(|listed| listed.entries);
        assert_eq!(both().unwrap(), [first.clone(), second.clone()]);

        let bucket = held.root.path(&repository.bucket());
        let third = entry('c', start());
        let put = |name: &Path, text: &str| std::fs::write(bucket.join(name), text).unwrap();
        let (json, tips) = (third.who.file("json"), third.who.file("tips"));
        let at_two = Entry {
            seq: 2,
            ..third.clone()
        }
        .text();
        let elsewhere = Repository {
            inode: "8".to_owned(),
            ..repository.clone()
        };
        let of_another = Entry {
            seq: 3,
            repository: elsewhere.clone(),
            ..third.clone()
        }
        .text();
        for (what, name, text) in [
            ("a foreign name", Path::new("notes.txt"), ""),
            ("another start's name", &json, first.text().as_str()),
            ("another repository", &json, of_another.as_str()),
            ("two of one place", &json, at_two.as_str()),
            ("no entry", &json, "{}\n"),
        ] {
            put(name, text);
            assert!(
                matches!(both(), Err(Unusable::Unknown(_))),
                "{what}: {:?}",
                both()
            );
            std::fs::remove_file(bucket.join(name)).unwrap();
        }
        std::os::unix::fs::symlink(bucket.join(first.who.file("json")), bucket.join(&json))
            .unwrap();
        assert!(
            matches!(both(), Err(Unusable::Unknown(_))),
            "a link: {:?}",
            both()
        );
        std::fs::remove_file(bucket.join(&json)).unwrap();

        let partial = json.with_extension(format!("{}.partial", random_hex()));
        for left in [&partial, &tips] {
            put(left, "x");
        }
        assert_eq!(both().unwrap().len(), 2);
        assert!(!bucket.join(&partial).exists() && !bucket.join(&tips).exists());
        assert_eq!(
            held.list(&elsewhere).unwrap().entries,
            [],
            "another repository"
        );

        held.remove(&repository, &first.who).unwrap();
        assert_eq!(both().unwrap(), [second.clone()]);
        held.remove(&repository, &second.who).unwrap();
        assert_eq!(both().unwrap(), []);
        assert!(!bucket.exists(), "a repository with no open start has none");
        let mut again = entry('a', start());
        held.publish(&mut again, &Listed::default(), None).unwrap();
        assert_eq!(both().unwrap(), [again], "(control) it is made again");
        for number in 0..NAMES {
            put(Path::new(&format!("{number:032x}-m.tips")), "");
        }
        assert!(
            matches!(both(), Err(Unusable::Unknown(_))),
            "more than are looked at"
        );
    }

    /// A start whose entry another hook took away, having recorded it, and that its own hook writes once
    /// more, has a place of its own again: the places begin anew where no entry was left, and two starts
    /// with one place would make the list unusable for every later one.
    #[test]
    fn an_entry_that_was_taken_away_does_not_come_back_to_its_old_place() {
        let scratch = deep_diff_forge_testkit::Scratch::new("pending-again");
        let (_at, held) = state(&scratch, "s");
        let repository = repository();
        let publish = |one: &mut Entry| {
            let listed = held.list(&repository).unwrap();
            held.publish(one, &listed, None).unwrap();
        };
        let (mut a, mut b) = (entry('a', start()), entry('b', start()));
        publish(&mut a);
        publish(&mut b);
        assert_eq!((a.seq, b.seq), (1, 2));
        for gone in [&a, &b] {
            held.remove(&repository, &gone.who).unwrap();
        }
        let (mut c, mut d) = (entry('c', start()), entry('d', start()));
        publish(&mut c);
        publish(&mut d);
        assert_eq!((c.seq, d.seq), (1, 2), "(control) the places begin anew");
        publish(&mut b);
        let listed = held.list(&repository).map(|listed| listed.entries);
        assert_eq!(listed, Ok(vec![c.clone(), d.clone(), b.clone()]));
        assert_eq!(b.earlier, [a.who, c.who, d.who.clone()]);
        publish(&mut d);
        assert_eq!(d.seq, 2, "(control) one that stands keeps its place");
    }

    /// The commits of a first record that is proposed are those the entry names, or none can be used.
    #[test]
    fn the_commits_of_a_proposed_first_record_are_those_it_names() {
        let scratch = deep_diff_forge_testkit::Scratch::new("pending-tips");
        let (_at, held) = state(&scratch, "s");
        let tips = vec![ID.to_owned(), "b".repeat(40)];
        let mut one = Entry {
            proposal: Some(Proposal {
                head: Some(ID.to_owned()),
                count: 2,
                sha256: super::super::tips_text(&tips).1,
            }),
            ..entry('a', start())
        };
        assert_eq!(
            held.tips(&entry('a', start())),
            Ok(None),
            "it proposes none"
        );
        assert!(held.tips(&one).is_err(), "there are none");
        held.publish(&mut one, &Listed::default(), Some(&tips))
            .unwrap();
        assert_eq!(held.tips(&one), Ok(Some(tips.clone())), "(control)");
        let file = held
            .root
            .path(&one.repository.bucket())
            .join(one.who.file("tips"));
        let whole = std::fs::read_to_string(&file).unwrap();
        for other in [
            &whole[..41],
            &whole.replace('b', "c"),
            &format!("{whole}\n"),
            "",
        ] {
            std::fs::write(&file, other).unwrap();
            assert!(held.tips(&one).is_err(), "{other:?}");
        }
    }

    /// Lock 3 is one hook's at a time: another waits as long as it was told to and is told that it is busy.
    /// It is had again once it is let go, and with no directory for it that can be made it is said that
    /// there is none.
    #[test]
    fn the_lock_of_the_starts_is_one_hooks_at_a_time() {
        let scratch = deep_diff_forge_testkit::Scratch::new("pending-lock");
        let (at, held) = state(&scratch, "s");
        let busy = hold(&at.name, Some(&at), true, Duration::from_millis(20)).map(drop);
        assert_eq!(busy, Err(Unusable::Busy));
        drop(held);
        assert_eq!(
            hold(&at.name, Some(&at), true, Duration::from_secs(5)).map(drop),
            Ok(())
        );
        let dir = scratch.join("shut");
        std::fs::create_dir(&dir).unwrap();
        let at = At::open(&dir, false).unwrap();
        let mode = |mode| {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        mode(0o500);
        let absent = hold(&at.name, Some(&at), true, Duration::from_secs(5)).map(drop);
        mode(0o700);
        assert!(matches!(absent, Err(Unusable::Absent(_))), "{absent:?}");
    }
}
