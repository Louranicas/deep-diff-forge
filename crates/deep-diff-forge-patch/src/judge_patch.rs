//! The patch a judge is given for a working tree.
//!
//! A judge that reads a patch needs the same bytes whoever makes it. A plain `git diff` is not
//! that: `diff.noprefix` drops the `a/` `b/` prefixes, `diff.relative` leaves out what lies
//! outside the current directory, an attribute can turn text into a binary patch, and rename
//! detection changes which files a change names. forge-warden's patch maker answers this for two
//! commits by diffing them in a new, empty repository that only borrows the object store, so no
//! configuration of the user, the system or the repository is read.
//!
//! [`judge_patch`] does the same for a working tree. It writes the tree of everything in the
//! working tree (`git add --all`), without touching the repository: the Git directory that is
//! used is a new, empty one in a scratch directory the caller owns, with the working tree as its
//! work tree, and the repository's own object store is only read. Then it diffs the base commit
//! against that tree the way the patch maker does. For a state that is committed with no
//! conversion, the bytes equal the patch maker's (a test holds this).
//!
//! What the tree holds is what `git add --all` holds: tracked changes, deletions and untracked
//! files, without ignored files (`.gitignore` files, the repository's `info/exclude`, which is
//! copied, and the user's ignore file), and then every file that the repository's own index
//! lists and the working tree has. A file under an ignore rule that was added with `git add -f`
//! is in the next commit; `git add --all` alone left it out of the patch (independent review of
//! the hooks, HR-M-2).
//!
//! **A nested repository is left out.** A directory in the working tree that is a Git
//! repository of its own and that the base and the index do not hold (a scratch `git init`, a
//! checkout made inside the project) is not part of what the project would commit as files.
//! `git add --all` records one that has a commit as a link to that commit and fails on one
//! that has none, which made every patch of such a tree fail (round 11 of the review of the
//! hooks). They are kept out of the staged tree and named in [`JudgePatch::nested`].
//!
//! **Staging reads no configuration.** The scratch Git directory has none, and the staging
//! commands run with the system's and the user's configuration off as well, with no attributes
//! file of the user or the system: a filter the user's configuration defines used to run on
//! every staged file and the judge was given its output (HR-L-5). One value is carried over by
//! hand: the user's `core.excludesFile`, so that what the user ignores everywhere stays out of
//! the patch.
//!
//! **Nothing under the repository's Git directory but its object store and `info/exclude`
//! shapes the bytes.** Staging in the repository's own Git directory read its
//! `info/attributes`, so a line there (`*.txt text eol=lf`) changed what the judge was given
//! although no file of the change said so (review V4, VD4-M-2). In the scratch Git directory
//! there is no such file and no configuration of the repository: no filter it defines exists,
//! so making the patch runs no program the repository chose. What does convert content is in
//! the change itself, where a judge can see it: a `.gitattributes` file in the working tree.
//! The cost is stated: where the repository's own configuration would make a commit differ
//! (`core.autocrlf`, `core.fileMode=false`, a filter), this tree is the working tree's bytes
//! and modes, not that commit's.

use crate::git_acquire::{
    AllowanceScope, INDEX_KEPT_MOST, INDEX_RECORD_MOST, KeepRaw, KeepRecords, ListingStop, Runner,
    deadline_after, index_record, neutral_filters, path_from_bytes, path_git_writes,
    repository_filters_off, unprotected_filter_names,
};
use crate::{GitAcquireError, GitAcquireOptions};
use std::ffi::{OsStr, OsString};
use std::io::{BufRead as _, Read as _, Seek as _, Write as _};
use std::path::Path;

/// A working tree as one patch against a base commit, in the form a judge reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JudgePatch {
    /// The patch: `git diff --binary --no-renames` with `a/` and `b/` prefixes, made with no
    /// configuration and no attributes. Empty when the tree equals the base.
    pub bytes: Vec<u8>,
    /// The base commit, resolved.
    pub base: String,
    /// The tree of the working state (it exists only in the scratch directory).
    pub tree: String,
    /// The nested repositories that were left out of the tree, as paths from the top level:
    /// the bytes Git names them by, which need not be UTF-8.
    pub nested: Vec<std::path::PathBuf>,
}

/// Why [`judge_patch`] made no patch. The three are kept apart because a caller answers each
/// differently: no base is nothing to judge, a working tree this cannot read truly is a change
/// that was not judged, and a failure is a failure. One error for all of them once made a
/// failure look like nothing to judge.
#[derive(Debug)]
pub enum JudgePatchError {
    /// `base` names no commit: a repository with no commit yet, or a name that is not one.
    NoBase,
    /// The index marks paths skip-worktree (a sparse checkout, or `git update-index
    /// --skip-worktree`). Their files are absent on purpose, and a tree staged from the working
    /// tree would show every one of them as deleted (review V4 round 2, VD4R2-M-1). Refused
    /// until the scratch index can carry those marks.
    SkipWorktree,
    /// The index has unmerged paths (a merge, a rebase or a cherry-pick stopped on a conflict):
    /// it has no tree, so there is nothing a commit could record. Git's own word for it,
    /// "error building trees", does not say what a person has to do (sixth independent
    /// review of the hooks, HR6-L-5).
    Unmerged,
    /// Git failed or ran out of time or budget, or a file this needs could not be prepared.
    Failed(GitAcquireError),
    /// Staging the working tree failed (`error`), and files it would stage cannot be opened by
    /// this account: `paths`, from the top level, as Git lists them (F12). Found only by
    /// [`judge_patch_probed`], only after the failure, among the paths the index and the
    /// untracked listing name that `symlink_metadata` says are regular files. `whole` is false
    /// when a bound of count or time cut the search: then not all names are known.
    Unreadable {
        paths: Vec<std::path::PathBuf>,
        whole: bool,
        error: GitAcquireError,
    },
}

impl std::fmt::Display for JudgePatchError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoBase => out.write_str("the base names no commit"),
            Self::SkipWorktree => out.write_str(
                "the index marks paths skip-worktree (a sparse checkout): the working tree is not the whole change, and no patch is made from it",
            ),
            Self::Unmerged => out.write_str(
                "the index has unmerged paths (a merge, a rebase or a cherry-pick stopped on a conflict), so it holds nothing a commit could record: resolve them and `git add` the files",
            ),
            Self::Failed(error) | Self::Unreadable { error, .. } => write!(out, "{error}"),
        }
    }
}

impl std::error::Error for JudgePatchError {}

impl From<GitAcquireError> for JudgePatchError {
    fn from(error: GitAcquireError) -> Self {
        Self::Failed(error)
    }
}

/// The most bytes of a Git listing that is read whole: `staged_patch`'s list of intent-to-add
/// paths, which is itself what is kept. The index listings were read whole under it too, and an
/// index over it made a stop UNJUDGED ("Git output exceeds the 67108864-byte budget", register
/// KI-344); since lane LIST of 0.11.3 they are read as streams ([`Runner::listing_within`]),
/// with a bound on what is kept of each.
const INDEX_LISTING_CAP: usize = 64 * 1024 * 1024;

/// The most bytes a hook writes of one listing into its scratch directory ([`Spill`]): 1 GiB.
/// A listing the hook passes on whole (the index's paths, the index's entries, the untracked
/// paths) is written there instead of held in memory (lane LIST, KI-344). 1 GiB is about fifteen
/// times the 65 MB listing of the 70,000-file repository of long paths measured for KI-344, a
/// million paths of a thousand bytes; it is what a stop may take of the disk of the user's state
/// directory for one listing, for as long as the stop runs ([`Spill`]: unlinked right after it
/// is made). Over it, the stop says that the repository is too large for the hooks' Git reading.
const SPILL_MOST: u64 = 1 << 30;

/// The words for the listing `listing` that stopped for `why`, as an error of the Git reading.
/// `kept` says what passed the bound a reader keeps ([`ListingStop::Kept`]).
fn listing_stopped(
    command: &'static str,
    listing: &str,
    why: ListingStop,
    kept: &str,
    options: &GitAcquireOptions,
) -> GitAcquireError {
    match why {
        // (the look at what Git listed did not finish in the time: said as Git's own timeout,
        // as before)
        ListingStop::Unfinished => GitAcquireError::TimedOut {
            command,
            limit_ms: options.time_limit.as_millis(),
        },
        ListingStop::Long => refused(format!(
            "{listing} listed a record longer than 64 MiB, more than a hook reads of one record"
        )),
        ListingStop::Kept => refused(format!(
            "the repository is too large for the hooks' Git reading: {kept}"
        )),
        ListingStop::Order => refused(format!(
            "{listing} listed its records out of the order Git writes them in"
        )),
        ListingStop::Spill => refused(format!(
            "what {listing} lists could not be written whole to, or read back from, the hooks' scratch directory"
        )),
        ListingStop::Form | ListingStop::Mode | ListingStop::Unlooked | ListingStop::TooLong => {
            refused(format!(
                "{listing} listed a record that is not in the form Git writes"
            ))
        }
    }
}

/// A file of the hook's scratch directory that holds what a listing passes on, one NUL-ended
/// record after another (lane LIST, KI-344): created exclusively with permissions no broader than
/// 0600, then unlinked immediately after open; normal exits and kills after that unlink free it
/// when the last descriptor closes. A kill before unlink can leave the owner-private name for
/// stale-scratch cleanup; a same-user process is outside this boundary. (`O_CREAT | O_EXCL`: a
/// link at its name is not followed and nothing there is reused.) What is written is read back
/// only through the descriptor it was written with. At most `most` bytes ([`SPILL_MOST`]); a record past them stops the listing
/// ([`ListingStop::Kept`]), and a write that fails or is short stops it too
/// ([`ListingStop::Spill`]): a listing is never passed on cut.
struct Spill {
    out: std::io::BufWriter<std::fs::File>,
    written: u64,
    most: u64,
}

impl Spill {
    /// A new spill named `name` in the directory `scratch`, at most [`SPILL_MOST`] bytes.
    fn new(scratch: &Path, name: &str) -> Result<Self, GitAcquireError> {
        Self::within(scratch, name, SPILL_MOST)
    }

    /// [`Self::new`] with the bound `most`.
    fn within(scratch: &Path, name: &str, most: u64) -> Result<Self, GitAcquireError> {
        use std::os::unix::fs::OpenOptionsExt as _;
        let at = scratch.join(name);
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&at)
            .map_err(|e| refused(format!("cannot prepare the scratch directory: {e}")))?;
        std::fs::remove_file(&at)
            .map_err(|e| refused(format!("cannot prepare the scratch directory: {e}")))?;
        Ok(Self::of(file, most))
    }

    /// A spill writing to `file` (a test gives one that cannot be written).
    fn of(file: std::fs::File, most: u64) -> Self {
        Self {
            out: std::io::BufWriter::with_capacity(64 * 1024, file),
            written: 0,
            most,
        }
    }

    /// One record, and its NUL.
    fn push(&mut self, record: &[u8]) -> Result<(), ListingStop> {
        let more = u64::try_from(record.len())
            .ok()
            .and_then(|len| len.checked_add(1))
            .ok_or(ListingStop::Kept)?;
        if self.written.saturating_add(more) > self.most {
            return Err(ListingStop::Kept);
        }
        self.out
            .write_all(record)
            .and_then(|()| self.out.write_all(&[0]))
            .map_err(|_| ListingStop::Spill)?;
        self.written += more;
        Ok(())
    }

    /// The spill written whole: every record is in the file, or this is
    /// [`ListingStop::Spill`].
    fn done(self) -> Result<Spilled, ListingStop> {
        let file = self.out.into_inner().map_err(|_| ListingStop::Spill)?;
        Ok(Spilled {
            file,
            written: self.written,
        })
    }
}

/// A [`Spill`] written whole, read back through the descriptor it was written with.
struct Spilled {
    file: std::fs::File,
    written: u64,
}

impl Spilled {
    /// Its records from the first, through a duplicate of the descriptor (one reader at a time:
    /// the duplicate shares the file's offset).
    fn records(&self) -> std::io::Result<SpillRecords> {
        let mut file = self.file.try_clone()?;
        file.rewind()?;
        Ok(SpillRecords {
            from: std::io::BufReader::with_capacity(64 * 1024, file),
            left: self.written,
            record: Vec::new(),
        })
    }

    /// The file, for Git to read as its standard input ([`Runner::run_from`] reads it from its
    /// start).
    fn file(&self) -> std::io::Result<std::fs::File> {
        self.file.try_clone()
    }
}

/// The records of a [`Spilled`], one at a time.
struct SpillRecords {
    from: std::io::BufReader<std::fs::File>,
    /// The bytes written and not yet read back: the read ends exactly there.
    left: u64,
    record: Vec<u8>,
}

impl SpillRecords {
    /// The next record without its NUL, or `None` at the end of what was written. A record cut
    /// short, or a file that ends before what was written, is an error.
    fn next_record(&mut self) -> std::io::Result<Option<&[u8]>> {
        if self.left == 0 {
            return Ok(None);
        }
        self.record.clear();
        let read = (&mut self.from)
            .take(self.left)
            .read_until(0, &mut self.record)?;
        if read == 0 || self.record.last() != Some(&0) {
            return Err(std::io::Error::other(
                "the scratch file ended inside a record",
            ));
        }
        self.left -= read as u64;
        self.record.pop();
        Ok(Some(&self.record))
    }
}

/// The records of spills, one after another, as owned paths, for [`unreadable_among`]; a spill
/// that cannot be read back ends them and is remembered (`failed`).
struct SpillPaths {
    spills: std::vec::IntoIter<SpillRecords>,
    now: Option<SpillRecords>,
    failed: bool,
}

impl Iterator for SpillPaths {
    type Item = Vec<u8>;

    fn next(&mut self) -> Option<Vec<u8>> {
        loop {
            if self.failed {
                return None;
            }
            if self.now.is_none() {
                self.now = Some(self.spills.next()?);
            }
            let now = self.now.as_mut()?;
            match now.next_record() {
                Ok(Some(record)) => return Some(record.to_vec()),
                Ok(None) => self.now = None,
                Err(_) => self.failed = true,
            }
        }
    }
}

/// The diff options of forge-warden's patch maker (`scripts/make_patch.sh` of forge-warden's
/// main at `fbd621e0`), in its order. The test `judge_patch` runs a recorded copy of that
/// script and holds the bytes equal; a hand copy of older options held them equal while the
/// index lines were short and a submodule could be left out (S3.17a.h).
const DIFF_ARGS: &[&str] = &[
    "diff",
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--no-relative",
    "--binary",
    "--no-renames",
    "--full-index",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--submodule=short",
    "--ignore-submodules=none",
];

/// The Git options the patch maker gives before `diff`: the commit-graph and multi-pack index
/// of the borrowed object store are not read (they can lie about a commit's tree and parents).
const NO_GRAPH: &[&str] = &[
    "-c",
    "core.commitGraph=false",
    "-c",
    "core.multiPackIndex=false",
];

/// The environment of what runs outside the reviewed repository (making the scratch repository,
/// the diff itself): no system or user configuration, no system attributes, and no
/// configuration passed down by a parent Git (`git -c …` and `GIT_CONFIG_COUNT`).
const ISOLATED: &[(&str, &str)] = &[
    ("GIT_CONFIG_NOSYSTEM", "1"),
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_ATTR_NOSYSTEM", "1"),
    ("GIT_CONFIG_COUNT", "0"),
    ("GIT_CONFIG_PARAMETERS", ""),
];

fn refused(detail: impl Into<String>) -> GitAcquireError {
    GitAcquireError::InvalidSelection {
        detail: detail.into(),
    }
}

/// Git's one-line answer as text, without its newline.
fn line(mut bytes: Vec<u8>) -> Result<String, GitAcquireError> {
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    String::from_utf8(bytes).map_err(|_| refused("Git's answer is not UTF-8"))
}

/// A path as one line of an `objects/info/alternates` file. The file is read line by line, a
/// line that starts with `#` is a comment and one that starts with `"` is quoted, so a path that
/// would be read as something else is refused instead of written.
fn alternate_line(path: &Path) -> Result<&str, GitAcquireError> {
    let text = path
        .to_str()
        .ok_or_else(|| refused("an object directory's path is not UTF-8"))?;
    if text.contains('\n') || text.starts_with('#') || text.starts_with('"') {
        return Err(refused(
            "an object directory's path cannot be written to an alternates file",
        ));
    }
    Ok(text)
}

fn pair(name: &str, value: impl Into<OsString>) -> (OsString, OsString) {
    (OsString::from(name), value.into())
}

/// What a scratch repository borrows from the reviewed one.
struct Store {
    /// The repository's object directory.
    objects: std::path::PathBuf,
    /// The repository's `info` directory, by name in its common directory.
    info: std::path::PathBuf,
    /// The repository's `info/exclude`: paths it ignores without a `.gitignore` saying so.
    exclude: std::path::PathBuf,
    /// `sha1` or `sha256`.
    object_format: String,
}

/// The [`Store`] of the repository `inside` runs in.
fn store(inside: &Runner) -> Result<Store, GitAcquireError> {
    // `info` by name in the common directory, and `exclude` in it by name: asked for either, Git
    // answers with the path a link there resolves to, and the read then followed it (lane C2.4 of
    // 0.11.2: a link at `info/exclude`, measured; ruling 1, the Claude reviewer's C-L2: a link at
    // `info`, measured); [`empty_repository`] refuses a link at either name.
    let common = path_answer(
        inside,
        "git rev-parse",
        &[
            OsStr::new("rev-parse"),
            OsStr::new("--path-format=absolute"),
            OsStr::new("--git-common-dir"),
        ],
        &[0],
    )?;
    let info = common.join("info");
    Ok(Store {
        objects: git_path(inside, "objects")?,
        exclude: info.join("exclude"),
        info,
        object_format: line(inside.run(
            "git rev-parse",
            &[OsStr::new("rev-parse"), OsStr::new("--show-object-format")],
            &[0],
            4096,
        )?)?,
    })
}

/// What is read from the repository before anything is made: where it is, how to read it
/// without running its filters, and what it is compared with.
struct Source {
    root: std::path::PathBuf,
    /// The base commit, resolved.
    base: String,
    store: Store,
    /// The paths the repository's own index lists, as Git wrote them, in its order, in a spill of
    /// the scratch directory ([`indexed_paths`]); `None` where only the skip-worktree marks were
    /// asked for (`staged_patch`).
    indexed: Option<Spilled>,
    /// The user's own ignore file (`core.excludesFile` in the user's configuration), when it is
    /// set to an absolute path.
    user_excludes: Option<std::path::PathBuf>,
    /// The filters the checked-out submodules' own configuration defines ([`submodule_filters`]).
    submodule_filters: Vec<Vec<u8>>,
}

/// Git's answer to `args`, a path on one line, without its newline.
fn path_answer(
    runner: &Runner,
    command: &'static str,
    args: &[&OsStr],
    ok_codes: &[i32],
) -> Result<std::path::PathBuf, GitAcquireError> {
    let mut bytes = runner.run(command, args, ok_codes, 64 * 1024)?;
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    Ok(path_from_bytes(bytes))
}

/// Where Git keeps `name` for the repository `inside` runs in, as an absolute path.
fn git_path(inside: &Runner, name: &str) -> Result<std::path::PathBuf, GitAcquireError> {
    path_answer(
        inside,
        "git rev-parse",
        &[
            OsStr::new("rev-parse"),
            OsStr::new("--path-format=absolute"),
            OsStr::new("--git-path"),
            OsStr::new(name),
        ],
        &[0],
    )
}

/// What [`indexed_paths`] keeps of `git ls-files -t -z --sparse`: whether a record is tagged
/// skip-worktree; whether a record is not in the listing's form (a tag `H`, `M` or `S`, a space,
/// a path Git writes: [`path_git_writes`]) or comes before the one ahead of it (the index's order,
/// byte by byte); and the paths, in a spill. The listing is read to its end: a skip-worktree
/// record anywhere answers before a record not in the listing's form, as when the listing was
/// read whole and such a record was refused afterwards by the gitlinks' listing (lane LIST).
struct Indexed {
    skip_worktree: bool,
    unformed: bool,
    unordered: bool,
    last: Vec<u8>,
    spill: Option<Spill>,
}

impl KeepRaw for Indexed {
    fn raw(&mut self, record: &[u8]) -> Result<(), ListingStop> {
        if self.skip_worktree {
            return Ok(());
        }
        let (tag, path) = record.split_at_checked(2).unwrap_or((record, &[]));
        if tag == b"S " {
            self.skip_worktree = true;
            return Ok(());
        }
        if !matches!(tag, b"H " | b"M ") || !path_git_writes(path) {
            self.unformed = true;
            return Ok(());
        }
        if path < self.last.as_slice() {
            self.unordered = true;
        }
        self.last.clear();
        self.last.extend_from_slice(path);
        match &mut self.spill {
            Some(spill) => spill.push(path),
            None => Ok(()),
        }
    }
}

/// Whether the index of the repository `inside` runs in marks any path skip-worktree
/// ([`JudgePatchError::SkipWorktree`]); and, given a spill, the paths it lists, as Git wrote
/// them, in its order, written to the spill (lane LIST of 0.11.3, KI-344: the listing was read
/// whole under 64 MiB, and an index over it left a stop UNJUDGED). What is held is one record and
/// the path before it; the spill is at most [`SPILL_MOST`].
fn indexed_paths(
    inside: &Runner,
    spill: Option<Spill>,
) -> Result<Option<Spilled>, JudgePatchError> {
    // `-t` tags each path; `S` is skip-worktree. `--sparse` keeps a sparse index as it is.
    let keep = Indexed {
        skip_worktree: false,
        unformed: false,
        unordered: false,
        last: Vec::new(),
        spill,
    };
    let stopped = |why| {
        listing_stopped(
            "git ls-files",
            "git ls-files",
            why,
            "`git ls-files -t` lists more than 1 GiB of paths, the most a hook writes of a listing",
            inside.options,
        )
    };
    let keep = inside
        .listing_within(
            "git ls-files",
            &[
                OsStr::new("ls-files"),
                OsStr::new("-t"),
                OsStr::new("-z"),
                OsStr::new("--sparse"),
            ],
            keep,
            INDEX_RECORD_MOST,
        )?
        .map_err(stopped)?;
    if keep.skip_worktree {
        return Err(JudgePatchError::SkipWorktree);
    }
    if keep.unformed {
        return Err(stopped(ListingStop::Form).into());
    }
    if keep.unordered {
        return Err(stopped(ListingStop::Order).into());
    }
    Ok(keep.spill.map(Spill::done).transpose().map_err(stopped)?)
}

fn source(
    repo: &Path,
    base: &str,
    options: &GitAcquireOptions,
    deadline: std::time::Instant,
    scope: &AllowanceScope,
    spill_in: Option<&Path>,
) -> Result<Source, JudgePatchError> {
    let probe = Runner {
        options,
        cwd: repo.to_path_buf(),
        deadline,
        config_env: Vec::new(),
        scope: scope.clone(),
    };
    let root = path_answer(
        &probe,
        "git rev-parse",
        &[OsStr::new("rev-parse"), OsStr::new("--show-toplevel")],
        &[0],
    )?;
    let filters = repository_filters_off(options, &root, deadline, scope)?;
    let inside = Runner {
        options,
        cwd: root.clone(),
        deadline,
        // The repository's own filters stay off for everything that is read from it.
        config_env: filters,
        scope: scope.clone(),
    };
    let base = match inside.commit_id(base) {
        Ok(Some(id)) => id,
        Ok(None) | Err(GitAcquireError::InvalidSelection { .. }) => {
            return Err(JudgePatchError::NoBase);
        }
        Err(other) => return Err(other.into()),
    };
    let spill = spill_in
        .map(|scratch| Spill::new(scratch, "indexed-listing"))
        .transpose()?;
    let indexed = indexed_paths(&inside, spill)?;
    // `--global` reads only the user's files; exit 1 says the key is not set.
    let user_excludes = match path_answer(
        &probe,
        "git config",
        &[
            OsStr::new("config"),
            OsStr::new("--global"),
            OsStr::new("--path"),
            OsStr::new("--get"),
            OsStr::new("core.excludesFile"),
        ],
        &[0, 1],
    ) {
        Ok(path) => Some(path).filter(|path| path.is_absolute()),
        // Git has no user configuration to ask (no home directory is set): nothing of the
        // user's is carried over, and that is no reason to make no patch.
        Err(GitAcquireError::CommandFailed { .. }) => None,
        Err(other) => return Err(other.into()),
    };
    Ok(Source {
        submodule_filters: submodule_filters(&root, options, deadline, scope)?,
        root,
        base,
        store: store(&inside)?,
        indexed,
        user_excludes,
    })
}

/// The most bytes of the repository's `info/exclude` that are copied.
const EXCLUDE_CAP: u64 = 1024 * 1024;

/// The environment of a command that runs outside the reviewed repository.
fn isolated() -> Vec<(OsString, OsString)> {
    ISOLATED.iter().map(|(k, v)| pair(k, *v)).collect()
}

/// A new, empty bare repository in `scratch` that borrows the reviewed repository's object
/// store and ignores what its `info/exclude` ignores. Everything this module writes goes into
/// it. It has no configuration but what `git init` writes, no attributes and no hooks.
fn empty_repository(
    from: &Store,
    scratch: &Path,
    options: &GitAcquireOptions,
    deadline: std::time::Instant,
    scope: &AllowanceScope,
) -> Result<std::path::PathBuf, GitAcquireError> {
    let repository = scratch.join("judge.git");
    let outside = Runner {
        options,
        cwd: scratch.to_path_buf(),
        deadline,
        config_env: isolated(),
        scope: scope.clone(),
    };
    let object_format = OsString::from(format!("--object-format={}", from.object_format));
    outside.run(
        "git init",
        &[
            OsStr::new("init"),
            OsStr::new("--quiet"),
            OsStr::new("--template="),
            object_format.as_os_str(),
            OsStr::new("--bare"),
            repository.as_os_str(),
        ],
        &[0],
        4096,
    )?;
    std::fs::write(
        repository.join("objects/info/alternates"),
        format!("{}\n", alternate_line(&from.objects)?),
    )
    .map_err(|e| refused(format!("cannot write the alternates file: {e}")))?;
    // What the repository ignores without a `.gitignore` saying so stays ignored. A missing
    // file is no rule; one that cannot be read, is not a regular file, or is over the cap, is
    // refused rather than dropped, since dropping it would put files in the patch that a commit
    // leaves out. It is read through the door the hooks' other reads use
    // (`deep_diff_forge_core::file::read_regular`: `lstat` first, no link followed at its name,
    // no wait on a FIFO, the file opened the one looked at, at most the cap): a FIFO here held a
    // stop past its time, since no deadline covers this read (lane C2.4 of 0.11.2; measured on
    // 0.11.1: until a writer came, 70 s in the probe), and a link here was followed.
    // A link at the `info` directory is refused as a link at `info/exclude` is: the hook does not
    // follow it (ruling 1 of lane C2.4: an `exclude` outside the repository was applied).
    if std::fs::symlink_metadata(&from.info).is_ok_and(|found| found.file_type().is_symlink()) {
        return Err(refused(
            "the repository's info directory is a symbolic link, which this hook does not follow",
        ));
    }
    let rules = match deep_diff_forge_core::file::read_regular(&from.exclude, EXCLUDE_CAP) {
        Ok(rules) => rules,
        Err(deep_diff_forge_core::file::NotRead::OverCap(_)) => {
            return Err(refused("the repository's info/exclude is over 1 MiB"));
        }
        Err(why) => return Err(refused(format!("the repository's info/exclude {why}"))),
    };
    if let Some(rules) = rules {
        std::fs::create_dir_all(repository.join("info"))
            .and_then(|()| std::fs::write(repository.join("info/exclude"), rules))
            .map_err(|e| refused(format!("cannot prepare the scratch directory: {e}")))?;
    }
    Ok(repository)
}

/// The environment of the commands that stage the working tree: the scratch repository as the
/// Git directory, the reviewed repository's top level as the work tree, and no configuration.
/// The system's and the user's files are off ([`ISOLATED`]), so no filter either defines
/// exists; the user's attributes file is off; the filters each checked-out submodule's own
/// configuration defines are off as well, for the `git status` Git runs inside a submodule
/// ([`submodule_filters`]); and the one value kept is the user's own ignore file, passed by hand.
fn staging_env(
    from: &Source,
    repository: &Path,
) -> Result<Vec<(OsString, OsString)>, GitAcquireError> {
    let mut config = vec![("core.attributesFile", OsString::from("/dev/null"))];
    if let Some(excludes) = &from.user_excludes {
        config.push(("core.excludesFile", excludes.clone().into_os_string()));
    }
    let mut env: Vec<(OsString, OsString)> = ISOLATED
        .iter()
        .filter(|(name, _)| *name != "GIT_CONFIG_COUNT")
        .map(|(k, v)| pair(k, *v))
        .collect();
    for (at, (key, value)) in config.iter().enumerate() {
        env.push(pair(&format!("GIT_CONFIG_KEY_{at}"), *key));
        env.push(pair(&format!("GIT_CONFIG_VALUE_{at}"), value.clone()));
    }
    // (numbered after them, with the `GIT_CONFIG_COUNT` of all)
    env.extend(neutral_filters(&from.submodule_filters, config.len())?);
    env.extend([
        pair("GIT_DIR", repository.to_path_buf()),
        pair("GIT_WORK_TREE", from.root.clone()),
    ]);
    Ok(env)
}

/// The filters the configuration of each checked-out submodule of the tree at `top`, at every
/// depth, defines in a scope that is not protected, by name (lane C2 of 0.11.2, C2.3d). `git add
/// --all` asks whether a submodule is dirty by running `git status` inside it under the
/// submodule's own configuration (no option of `git add` and no configuration turns that off:
/// it overrides `diff.ignoreSubmodules`), and that ran a submodule's clean filter (measured).
/// The child Git is given the parent's command-scope configuration, so these names switched off
/// in the staging's environment ([`staging_env`]) are off there too (measured: the canary ran
/// once without and never with them, the staged tree the same). Which submodules there are is
/// read from the index's gitlinks (mode 160000), never from `.gitmodules`, a file the
/// repository's author controls: a repository added with `git add` and no `.gitmodules` line
/// ran its filter here (review of C2 part one, C2-CL-H1, measured).
fn submodule_filters(
    top: &Path,
    options: &GitAcquireOptions,
    deadline: std::time::Instant,
    scope: &AllowanceScope,
) -> Result<Vec<Vec<u8>>, GitAcquireError> {
    let mut look = SubmoduleLook {
        options,
        deadline,
        left: SUBMODULES_CAP,
        scope: scope.clone(),
    };
    let mut names = Vec::new();
    look.filters(top, 1, &mut names)?;
    Ok(names)
}

/// The paths the repository's own index lists that the scratch index does not hold although the
/// working tree has a file there (what `git add --all` left out because an ignore rule names it;
/// a path the working tree does not have is not one of them), found by merging the two listings in the
/// index's order (lane LIST of 0.11.3, KI-344): the scratch index's `git ls-files -z` comes as a
/// stream, the repository's paths from the spill [`indexed_paths`] wrote; each indexed path below
/// the staged one in hand, or every one after the last, is left out when the working tree has
/// it, and one equal to it is staged. Both inputs are in Git's index order (measured with Git
/// 2.56.1: byte by byte, a shorter path before a longer one it begins); a staged record out of
/// that order stops the listing ([`ListingStop::Order`]), never a path dropped or guessed. What
/// is held is one record of each; the paths left out go to a spill.
struct LeftOut {
    root: std::path::PathBuf,
    indexed: SpillRecords,
    /// The indexed path not yet passed, or `None` at the end of the spill.
    next: Option<Vec<u8>>,
    last: Vec<u8>,
    out: Spill,
    found: usize,
}

impl LeftOut {
    fn new(
        root: std::path::PathBuf,
        indexed: &Spilled,
        out: Spill,
    ) -> Result<Self, GitAcquireError> {
        let spill_error =
            |e: std::io::Error| refused(format!("cannot read the scratch directory back: {e}"));
        let mut indexed = indexed.records().map_err(spill_error)?;
        let next = indexed
            .next_record()
            .map_err(spill_error)?
            .map(<[u8]>::to_vec);
        Ok(Self {
            root,
            indexed,
            next,
            last: Vec::new(),
            out,
            found: 0,
        })
    }

    /// Pass every indexed path below `staged` (all of them, for `None`): one the working tree has
    /// is left out; one equal to `staged` is staged.
    fn pass_below(&mut self, staged: Option<&[u8]>) -> Result<(), ListingStop> {
        while let Some(path) = self.next.take() {
            match staged {
                Some(staged) if path.as_slice() > staged => {
                    self.next = Some(path);
                    return Ok(());
                }
                Some(staged) if path.as_slice() == staged => {}
                _ => {
                    let full = self.root.join(path_from_bytes(path.clone()));
                    if std::fs::symlink_metadata(full).is_ok() {
                        self.out.push(&path)?;
                        self.found += 1;
                    }
                }
            }
            self.next = self
                .indexed
                .next_record()
                .map_err(|_| ListingStop::Spill)?
                .map(<[u8]>::to_vec);
        }
        Ok(())
    }
}

impl KeepRaw for LeftOut {
    fn raw(&mut self, record: &[u8]) -> Result<(), ListingStop> {
        if !path_git_writes(record) {
            return Err(ListingStop::Form);
        }
        if record < self.last.as_slice() {
            return Err(ListingStop::Order);
        }
        self.last.clear();
        self.last.extend_from_slice(record);
        self.pass_below(Some(record))
    }
}

/// The paths the repository's own index lists that the scratch index does not hold although the
/// working tree has a file there: what `git add --all` left out because an ignore rule names
/// it. A path the working tree does not have is not one of them: the judged state is the
/// working tree. Today's derivation from the two listings read whole, kept as the reference the
/// stream ([`LeftOut`]) is held equal to (lane LIST).
#[cfg(test)]
fn left_out_whole(root: &Path, indexed: &[Vec<u8>], staged: &[u8]) -> Vec<Vec<u8>> {
    let staged: std::collections::BTreeSet<&[u8]> = staged
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .collect();
    indexed
        .iter()
        .filter(|path| !staged.contains(path.as_slice()))
        .filter(|path| {
            std::fs::symlink_metadata(root.join(path_from_bytes((*path).clone()))).is_ok()
        })
        .cloned()
        .collect()
}

/// The tree of the working state, written into `repository` (the scratch one), with the
/// reviewed repository's top level as its work tree: its index and the objects it writes are in
/// the scratch directory, and nothing of the reviewed repository's Git directory is read but
/// its object store. `scratch` takes the list of paths that are staged by name.
fn working_tree(
    from: &Source,
    scratch: &Path,
    repository: &Path,
    (options, opens): (&GitAcquireOptions, Option<Opens<'_>>),
    deadline: std::time::Instant,
    scope: &AllowanceScope,
) -> Result<(String, Vec<std::path::PathBuf>), JudgePatchError> {
    let staging = Runner {
        options,
        cwd: from.root.clone(),
        deadline,
        config_env: staging_env(from, repository)?,
        scope: scope.clone(),
    };
    staging.run(
        "git read-tree",
        &[OsStr::new("read-tree"), OsStr::new(&from.base)],
        &[0],
        4096,
    )?;
    let indexed = from
        .indexed
        .as_ref()
        .ok_or_else(|| refused("the index's paths were not kept for the working tree"))?;
    let nested = leave_nested_out(&staging, repository, indexed)?;
    let added = staging.run(
        "git add",
        &[
            OsStr::new("add"),
            OsStr::new("--all"),
            OsStr::new("--"),
            OsStr::new("."),
        ],
        &[0],
        64 * 1024,
    );
    if let Err(error) = added {
        // (a configuration hook or a refused Git is returned as it is, and no later Git command
        // runs: review of lane CFGHOOK, Vesper's answer 9, conditions 1 and 3)
        if error.refuses_the_read() {
            return Err(JudgePatchError::Failed(error));
        }
        let (paths, whole) = match opens {
            Some(opens) => unreadable_paths(from, scratch, &staging, opens, deadline)?,
            None => (Vec::new(), true),
        };
        return Err(if paths.is_empty() {
            JudgePatchError::Failed(error)
        } else {
            JudgePatchError::Unreadable {
                paths,
                whole,
                error,
            }
        });
    }
    // What the repository's index holds is in the next commit, whatever an ignore rule says:
    // the scratch index's listing merged with the repository's, as a stream (lane LIST, KI-344).
    let keep = LeftOut::new(
        from.root.clone(),
        indexed,
        Spill::new(scratch, "indexed-paths")?,
    )?;
    let stopped = |why| {
        listing_stopped(
            "git ls-files",
            "git ls-files",
            why,
            "the paths its index holds that `git add --all` left out pass 1 GiB, the most a hook writes of a listing",
            options,
        )
    };
    let mut keep = left_out_listing(&staging, keep)?.map_err(stopped)?;
    keep.pass_below(None).map_err(stopped)?;
    let found = keep.found;
    let forced = keep.out.done().map_err(stopped)?;
    if found > 0 {
        // (the list is given to Git on its standard input, by the descriptor it was written
        // with: before, it was a file of the scratch directory given by its name)
        staging.run_from(
            "git add",
            &[
                OsStr::new("--literal-pathspecs"),
                OsStr::new("add"),
                OsStr::new("--force"),
                OsStr::new("--pathspec-from-file=-"),
                OsStr::new("--pathspec-file-nul"),
            ],
            &[0],
            64 * 1024,
            forced
                .file()
                .map_err(|e| refused(format!("cannot read the scratch directory back: {e}")))?,
        )?;
    }
    let tree = line(staging.run("git write-tree", &[OsStr::new("write-tree")], &[0], 4096)?)?;
    Ok((tree, nested))
}

/// The scratch index's `git ls-files -z`, merged as it streams with what the repository's index
/// holds (`keep`): [`working_tree`]'s listing (lane LIST of 0.11.3), by itself, so that its own
/// call is the one its member starts (lane CARRY of 0.11.3, D1 member 5).
fn left_out_listing(
    staging: &Runner,
    keep: LeftOut,
) -> Result<Result<LeftOut, ListingStop>, GitAcquireError> {
    staging.listing_within(
        "git ls-files",
        &[OsStr::new("ls-files"), OsStr::new("-z")],
        keep,
        INDEX_RECORD_MOST,
    )
}

/// The most paths [`unreadable_paths`] looks at.
const UNREADABLE_LOOKED: usize = 1_000_000;

/// Whether the account can open the regular file at a path, as [`judge_patch_probed`]'s caller
/// asks it (without following a final link and without waiting).
pub type Opens<'a> = &'a dyn Fn(&std::path::Path) -> bool;

/// The untracked files `staging` lists (not the nested repositories, `/`), streamed to a spill of
/// `scratch`: [`unreadable_paths`]'s listing, by itself, so that its own call is the one its
/// member starts (lane CARRY of 0.11.3, D1 member 5). A listing Git fails, that stops, or whose
/// spill cannot be made or written whole is none (lane LIST, ruling 0 of the lane, row 5); a
/// refusing error ([`GitAcquireError::refuses_the_read`]) is returned (lane CARRY, Vesper's
/// answer 0, section 3: "No `.ok()` or `Option` conversion may erase `GitNotAdmitted`,
/// `ConfigurationHook`, `ConfigurationUnreadable` or `ConfigurationUnchecked`").
fn untracked_listing(staging: &Runner, scratch: &Path) -> Result<Option<Spilled>, GitAcquireError> {
    struct Untracked(Spill);
    impl KeepRaw for Untracked {
        fn raw(&mut self, record: &[u8]) -> Result<(), ListingStop> {
            if record.is_empty() || record.ends_with(b"/") {
                return Ok(());
            }
            self.0.push(record)
        }
    }
    let Ok(spill) = Spill::new(scratch, "untracked-listing") else {
        return Ok(None);
    };
    match staging.listing_within(
        "git ls-files",
        &[
            OsStr::new("ls-files"),
            OsStr::new("--others"),
            OsStr::new("--exclude-standard"),
            OsStr::new("-z"),
        ],
        Untracked(spill),
        INDEX_RECORD_MOST,
    ) {
        Err(error) if error.refuses_the_read() => Err(error),
        Err(_) | Ok(Err(_)) => Ok(None),
        Ok(Ok(Untracked(spill))) => Ok(spill.done().ok()),
    }
}

/// The files `git add --all` would stage that this account cannot open, and whether all were
/// looked at: of the paths the repository's index lists and the untracked ones `staging`
/// lists, each that is a regular file by `symlink_metadata` and that `opens` refuses.
fn unreadable_paths(
    from: &Source,
    scratch: &Path,
    staging: &Runner,
    opens: Opens<'_>,
    deadline: std::time::Instant,
) -> Result<(Vec<std::path::PathBuf>, bool), GitAcquireError> {
    // (lane LIST, KI-344: the untracked listing streamed to a spill, the untracked files and not
    // the nested repositories (`/`). A listing that Git fails, that stops, or whose spill cannot
    // be made or written whole, is read as none, as a listing Git failed or that was over its
    // 64 MiB budget was read before: kept as it is (ruling 0 of the lane, row 5). A spill that
    // cannot be read back makes the search not whole)
    //
    // (a refused Git, or a configuration listing that refuses, is the caller's refusal, never an
    // empty listing: lane CFGHOOK of 0.11.2, Vesper's answer 9, conditions 1 and 3; carried by
    // lane CARRY of 0.11.3 onto the streamed listing, Vesper's answer 0 of that lane, section 3)
    let untracked = untracked_listing(staging, scratch)?;
    let mut spills = Vec::new();
    for spilled in from.indexed.iter().chain(untracked.as_ref()) {
        match spilled.records() {
            Ok(records) => spills.push(records),
            Err(_) => return Ok((Vec::new(), false)),
        }
    }
    let mut paths = SpillPaths {
        spills: spills.into_iter(),
        now: None,
        failed: false,
    };
    let (found, all) = unreadable_among(
        &from.root,
        paths.by_ref(),
        opens,
        UNREADABLE_LOOKED,
        deadline,
    );
    Ok((found, all && !paths.failed))
}

/// Of `paths` under `root`, the regular files (by `symlink_metadata`: no link is followed, and
/// a FIFO, a socket or a device is never opened) that `opens` refuses, and whether every path
/// was looked at: at most `cap`, and none once `deadline` has passed (checked every 64).
/// Nothing is read from a file.
fn unreadable_among<P: AsRef<[u8]>>(
    root: &std::path::Path,
    paths: impl Iterator<Item = P>,
    opens: Opens<'_>,
    cap: usize,
    deadline: std::time::Instant,
) -> (Vec<std::path::PathBuf>, bool) {
    let mut found = Vec::new();
    for (at, path) in paths.enumerate() {
        if at >= cap || (at % 64 == 0 && deadline_after(std::time::Duration::ZERO) >= deadline) {
            return (found, false);
        }
        let path = path_from_bytes(path.as_ref().to_vec());
        let full = root.join(&path);
        let file = std::fs::symlink_metadata(&full).is_ok_and(|meta| meta.is_file());
        if file && !opens(&full) {
            found.push(path);
        }
    }
    (found, true)
}

/// A path as an ignore rule that names exactly it, as a directory, from the top level: the
/// characters a rule reads as a pattern are escaped. `None` for a path a rule cannot name (one
/// that holds a newline).
fn exact_rule(path: &[u8]) -> Option<Vec<u8>> {
    if path.contains(&b'\n') || path.is_empty() {
        return None;
    }
    let mut rule = vec![b'/'];
    for byte in path {
        if matches!(byte, b'\\' | b'*' | b'?' | b'[') {
            rule.push(b'\\');
        }
        rule.push(*byte);
    }
    // A space before the end of a rule is dropped unless it is escaped; the rule ends in `/`.
    rule.extend_from_slice(b"/\n");
    Some(rule)
}

/// Keep the nested repositories of the working tree out of what `staging` adds, and name
/// them. Git lists a directory that is a repository of its own, and that the index does not
/// hold, as one untracked entry ending in `/`; each gets a rule in the scratch repository's
/// `info/exclude`. One the base holds (a submodule) is not untracked and stays, and so does
/// one the repository's own index lists (`indexed`).
fn leave_nested_out(
    staging: &Runner,
    repository: &Path,
    indexed: &Spilled,
) -> Result<Vec<std::path::PathBuf>, GitAcquireError> {
    // (lane LIST, KI-344: the untracked listing as a stream, keeping only the entries that end in
    // `/`, at most 64 MiB of them: the whole listing was read under 64 MiB before)
    struct Nested {
        paths: Vec<Vec<u8>>,
        kept: usize,
    }
    impl KeepRaw for Nested {
        fn raw(&mut self, record: &[u8]) -> Result<(), ListingStop> {
            let Some(path) = record.strip_suffix(b"/") else {
                return Ok(());
            };
            self.kept = self
                .kept
                .saturating_add(path.len() + std::mem::size_of::<Vec<u8>>());
            if self.kept > INDEX_KEPT_MOST {
                return Err(ListingStop::Kept);
            }
            self.paths.push(path.to_vec());
            Ok(())
        }
    }
    let found = staging
        .listing_within(
            "git ls-files",
            &[
                OsStr::new("ls-files"),
                OsStr::new("--others"),
                OsStr::new("--exclude-standard"),
                OsStr::new("-z"),
            ],
            Nested {
                paths: Vec::new(),
                kept: 0,
            },
            INDEX_RECORD_MOST,
        )?
        .map_err(|why| {
            listing_stopped(
                "git ls-files",
                "git ls-files",
                why,
                "its nested repositories' paths pass 64 MiB, the most a hook keeps of them",
                staging.options,
            )
        })?
        .paths;
    // One the repository's own index holds is the project's: it is staged like any path (one
    // pass over the index's paths, only when there is a nested repository).
    let mut held = std::collections::HashSet::new();
    if !found.is_empty() {
        let wanted: std::collections::HashSet<&[u8]> = found.iter().map(Vec::as_slice).collect();
        let read_back =
            |e: std::io::Error| refused(format!("cannot read the scratch directory back: {e}"));
        let mut records = indexed.records().map_err(read_back)?;
        while let Some(path) = records.next_record().map_err(read_back)? {
            if let Some(&path) = wanted.get(path) {
                held.insert(path);
            }
        }
    }
    let nested: Vec<&[u8]> = found
        .iter()
        .map(Vec::as_slice)
        .filter(|path| !held.contains(path))
        .collect();
    if nested.is_empty() {
        return Ok(Vec::new());
    }
    let mut rules = Vec::new();
    for path in &nested {
        rules.extend(exact_rule(path).ok_or_else(|| {
            refused("a nested repository's path cannot be written as an ignore rule")
        })?);
    }
    std::fs::create_dir_all(repository.join("info"))
        .and_then(|()| {
            std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(repository.join("info/exclude"))
        })
        // a copied `info/exclude` may not end in a newline
        .and_then(|mut file| {
            file.write_all(b"\n")?;
            file.write_all(&rules)
        })
        .map_err(|e| refused(format!("cannot prepare the scratch directory: {e}")))?;
    Ok(nested
        .iter()
        .map(|path| {
            use std::os::unix::ffi::OsStrExt as _;
            std::path::PathBuf::from(OsStr::from_bytes(path))
        })
        .collect())
}

/// The diff of the base commit against `tree`, made in the scratch repository from outside any
/// work tree: no configuration of the user, the system or the reviewed repository is read for
/// it.
fn diff_outside(
    base: &str,
    tree: &str,
    scratch: &Path,
    repository: &Path,
    options: &GitAcquireOptions,
    deadline: std::time::Instant,
    scope: &AllowanceScope,
) -> Result<Vec<u8>, GitAcquireError> {
    let outside = Runner {
        options,
        cwd: scratch.to_path_buf(),
        deadline,
        config_env: isolated(),
        scope: scope.clone(),
    };
    let mut git_dir = OsString::from("--git-dir=");
    git_dir.push(repository.as_os_str());
    // Attributes come from the empty tree, not from any work tree: a `.gitattributes` saying
    // `-diff` or `binary` would otherwise turn added text into a binary patch a judge cannot read.
    let empty_tree = line(outside.run(
        "git hash-object",
        &[
            git_dir.as_os_str(),
            OsStr::new("hash-object"),
            OsStr::new("-t"),
            OsStr::new("tree"),
            OsStr::new("--stdin"),
        ],
        &[0],
        4096,
    )?)?;
    let attr_source = OsString::from(format!("--attr-source={empty_tree}"));
    let mut args: Vec<&OsStr> = vec![git_dir.as_os_str()];
    args.extend(NO_GRAPH.iter().map(OsStr::new));
    args.extend([
        attr_source.as_os_str(),
        OsStr::new("-c"),
        OsStr::new("core.attributesFile=/dev/null"),
        OsStr::new("-c"),
        OsStr::new("core.quotePath=true"),
    ]);
    args.extend(DIFF_ARGS.iter().map(OsStr::new));
    // The empty tree stands for "no commit to compare with".
    args.push(OsStr::new(if base.is_empty() {
        empty_tree.as_str()
    } else {
        base
    }));
    args.push(OsStr::new(tree));
    outside.run("git diff", &args, &[0], options.byte_budget)
}

/// The working tree of the repository containing `repo`, as one patch against `base`.
///
/// `scratch` is an existing, empty directory the caller owns and removes afterwards; the bare
/// repository this needs, with its index and the objects it writes, is made inside it. Nothing
/// in the reviewed repository is written: not its index, not its object store, not its
/// configuration.
///
/// # Errors
/// [`JudgePatchError`]: `base` names no commit, the index marks paths skip-worktree, or Git
/// failed, ran out of time or budget, or a path cannot be used. Nothing partial is returned.
pub fn judge_patch(
    repo: &Path,
    base: &str,
    scratch: &Path,
    options: &GitAcquireOptions,
) -> Result<JudgePatch, JudgePatchError> {
    made(repo, base, scratch, options, None)
}

/// [`judge_patch`], which, when staging the working tree fails, asks `opens` of each regular
/// file the index and the untracked listing name, and returns [`JudgePatchError::Unreadable`]
/// with those it refuses (F12). The patch it makes is [`judge_patch`]'s: `opens` is asked
/// nothing unless staging has failed.
///
/// # Errors
/// As [`judge_patch`], and [`JudgePatchError::Unreadable`].
pub fn judge_patch_probed(
    repo: &Path,
    base: &str,
    scratch: &Path,
    options: &GitAcquireOptions,
    opens: Opens<'_>,
) -> Result<JudgePatch, JudgePatchError> {
    made(repo, base, scratch, options, Some(opens))
}

fn made(
    repo: &Path,
    base: &str,
    scratch: &Path,
    options: &GitAcquireOptions,
    opens: Option<Opens<'_>>,
) -> Result<JudgePatch, JudgePatchError> {
    let deadline = deadline_after(options.time_limit);
    let scope = AllowanceScope::new();
    let from = source(repo, base, options, deadline, &scope, Some(scratch))?;
    let repository = empty_repository(&from.store, scratch, options, deadline, &scope)?;
    let (tree, nested) = working_tree(
        &from,
        scratch,
        &repository,
        (options, opens),
        deadline,
        &scope,
    )?;
    let bytes = diff_outside(
        &from.base,
        &tree,
        scratch,
        &repository,
        options,
        deadline,
        &scope,
    )?;
    Ok(JudgePatch {
        bytes,
        base: from.base,
        tree,
        nested,
    })
}

/// The entries of `entries` whose path is not in `intended` (the intent-to-add ones), in their
/// order, written to `into`.
fn without_intended(
    entries: &Spilled,
    intended: &std::collections::BTreeSet<&[u8]>,
    mut into: Spill,
) -> Result<Spilled, ListingStop> {
    let mut records = entries.records().map_err(|_| ListingStop::Spill)?;
    while let Some(entry) = records.next_record().map_err(|_| ListingStop::Spill)? {
        let path = entry
            .iter()
            .position(|byte| *byte == b'\t')
            .map_or(&entry[..0], |tab| &entry[tab + 1..]);
        if !intended.contains(path) {
            into.push(entry)?;
        }
    }
    into.done()
}

/// `staged_patch`'s reading of `git ls-files --stage -z` before lane LIST, kept as the reference
/// the stream ([`Entries`], [`without_intended`]) is held equal to: whether an entry is of a
/// stage other than 0, and the entries, NUL-ended, less those whose path is in `intended`.
#[cfg(test)]
fn staged_entries_whole(
    entries: &[u8],
    intended: &std::collections::BTreeSet<&[u8]>,
) -> (bool, Vec<u8>) {
    let unmerged = entries.split(|byte| *byte == 0).any(|entry| {
        entry
            .iter()
            .position(|byte| *byte == b'\t')
            .and_then(|tab| tab.checked_sub(1))
            .is_some_and(|stage| entry[stage] != b'0')
    });
    let kept = entries
        .split_inclusive(|byte| *byte == 0)
        .filter(|entry| {
            let path = entry
                .iter()
                .position(|byte| *byte == b'\t')
                .map_or(&entry[..0], |tab| &entry[tab + 1..entry.len() - 1]);
            !intended.contains(path)
        })
        .flatten()
        .copied()
        .collect();
    (unmerged, kept)
}

/// [`indexed_paths`] as it read the listing before lane LIST: whole, under 64 MiB. Kept as the
/// reference the stream is held equal to.
#[cfg(test)]
fn indexed_paths_whole(inside: &Runner) -> Result<Vec<Vec<u8>>, JudgePatchError> {
    let listing = inside.run(
        "git ls-files",
        &[
            OsStr::new("ls-files"),
            OsStr::new("-t"),
            OsStr::new("-z"),
            OsStr::new("--sparse"),
        ],
        &[0],
        INDEX_LISTING_CAP,
    )?;
    if listing
        .split(|byte| *byte == 0)
        .any(|entry| entry.starts_with(b"S "))
    {
        return Err(JudgePatchError::SkipWorktree);
    }
    Ok(listing
        .split(|byte| *byte == 0)
        .filter_map(|entry| entry.get(2..))
        .filter(|path| !path.is_empty())
        .map(<[u8]>::to_vec)
        .collect())
}

/// `leave_nested_out`'s choice before lane LIST: the untracked entries ending in `/` that the
/// index's paths do not hold. Kept as the reference.
#[cfg(test)]
fn nested_whole(others: &[u8], indexed: &[Vec<u8>]) -> Vec<Vec<u8>> {
    others
        .split(|byte| *byte == 0)
        .filter_map(|entry| entry.strip_suffix(b"/"))
        .filter(|path| !indexed.iter().any(|held| held == path))
        .map(<[u8]>::to_vec)
        .collect()
}

/// What `staged_patch` keeps of `git ls-files --stage -z` (lane LIST): each entry, as Git wrote
/// it, written to a spill; whether one is of a stage other than 0 (one side of a conflict:
/// `<mode> <id> <stage>\t<path>`); and whether one is not in the listing's form
/// ([`index_record`]), answered after the conflict, as when the listing was read whole.
struct Entries {
    spill: Spill,
    unmerged: bool,
    unformed: bool,
}

/// `git ls-files --stage -z` of the repository `inside` runs in, streamed to a spill of
/// `scratch`: [`staged_patch`]'s listing (lane LIST of 0.11.3), by itself, so that its own call is
/// the one its member starts (lane CARRY of 0.11.3, D1 member 5).
fn staged_entries(
    inside: &Runner,
    scratch: &Path,
) -> Result<Result<Entries, ListingStop>, JudgePatchError> {
    Ok(inside.listing_within(
        "git ls-files",
        &[
            OsStr::new("ls-files"),
            OsStr::new("--stage"),
            OsStr::new("-z"),
        ],
        Entries {
            spill: Spill::new(scratch, "index-listing")?,
            unmerged: false,
            unformed: false,
        },
        INDEX_RECORD_MOST,
    )?)
}

impl KeepRaw for Entries {
    fn raw(&mut self, record: &[u8]) -> Result<(), ListingStop> {
        if index_record(record).is_none() {
            self.unformed = true;
            return Ok(());
        }
        // (`index_record` read a tab with the stage's one digit before it)
        let stage = record
            .iter()
            .position(|byte| *byte == b'\t')
            .and_then(|tab| tab.checked_sub(1))
            .map(|stage| record[stage]);
        self.unmerged |= stage != Some(b'0');
        self.spill.push(record)
    }
}

/// The staged change of the working tree `repo` is in, as a patch against the commit `base`:
/// what the index holds, which is what a plain `git commit` would record, whatever the
/// working tree holds now. Empty when the index equals `base`'s tree.
///
/// The entries of the repository's index are read (`git ls-files --stage`) and written into
/// an index of the scratch repository, which borrows the object store; the tree is written
/// there and diffed like a commit's. Nothing in the reviewed repository is written by DDF; the
/// listing of intent-to-add entries (`git diff --name-only`, the index against the working tree)
/// can have Git refresh the timestamp cache of the repository's index, as a plain `git diff`
/// does ([`deep_diff_forge_core::git::ARGS`]).
///
/// A stop judged the working tree and the commits. What was staged and then taken out of the
/// working tree again without `git add` was in neither, and the next plain `git commit`
/// recorded it (fourth independent review of the hooks, HR4-H-1).
///
/// # Errors
/// As [`judge_patch`]; an index with unmerged paths has no tree, which is
/// [`JudgePatchError::Unmerged`].
pub fn staged_patch(
    repo: &Path,
    base: &str,
    scratch: &Path,
    options: &GitAcquireOptions,
) -> Result<Vec<u8>, JudgePatchError> {
    let deadline = deadline_after(options.time_limit);
    let scope = AllowanceScope::new();
    let from = source(repo, base, options, deadline, &scope, None)?;
    let repository = empty_repository(&from.store, scratch, options, deadline, &scope)?;
    // The repository's own filters stay off here too: the listing of intent-to-add entries
    // compares the index with the working tree, and Git ran the repository's clean filter on a
    // tracked file whose time had changed (measured on 0.11.1 and the base of lane C1, round 2).
    let inside = Runner {
        options,
        cwd: from.root.clone(),
        deadline,
        config_env: repository_filters_off(options, &from.root, deadline, &scope)?,
        scope: scope.clone(),
    };
    // (lane LIST of 0.11.3, KI-344: the listing as a stream, each entry written as it comes to a
    // spill, and whether one is of a stage other than 0; it was read whole under 64 MiB, and a
    // larger index left a stop UNJUDGED)
    let stopped = |why| {
        listing_stopped(
            "git ls-files",
            "git ls-files",
            why,
            "`git ls-files --stage` lists more than 1 GiB, the most a hook writes of a listing",
            options,
        )
    };
    let entries = staged_entries(&inside, scratch)?.map_err(stopped)?;
    if entries.unmerged {
        return Err(JudgePatchError::Unmerged);
    }
    if entries.unformed {
        return Err(stopped(ListingStop::Form).into());
    }
    let entries = entries.spill.done().map_err(stopped)?;
    // An entry made with `git add -N` says that a path will be added and holds no content:
    // a commit leaves it out, so it is no staged content. It was read as a staged empty
    // file (fifth independent review of the hooks, HR5-L-1). Git shows such a path, and
    // nothing else, as added when the index is compared with the working tree.
    // `--ignore-submodules=dirty`: to see whether a submodule is dirty Git runs `git status`
    // inside it, under the submodule's own configuration, and ran its clean filter (lane C2 of
    // 0.11.2, C2.3c, measured); a submodule is never an intent-to-add entry.
    let intended = inside.run(
        "git diff",
        &[
            OsStr::new("diff"),
            OsStr::new("--no-ext-diff"),
            OsStr::new("--no-textconv"),
            OsStr::new("--no-renames"),
            OsStr::new("--ignore-submodules=dirty"),
            OsStr::new("--name-only"),
            OsStr::new("--diff-filter=A"),
            OsStr::new("-z"),
        ],
        &[0],
        INDEX_LISTING_CAP,
    )?;
    let intended: std::collections::BTreeSet<&[u8]> = intended
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .collect();
    let read_back =
        |e: std::io::Error| refused(format!("cannot read the scratch directory back: {e}"));
    // The entries less the intent-to-add ones, into a second spill (only when there are any).
    let entries = if intended.is_empty() {
        entries
    } else {
        without_intended(&entries, &intended, Spill::new(scratch, "index-entries")?)
            .map_err(stopped)?
    };
    let staging = Runner {
        options,
        cwd: from.root.clone(),
        deadline,
        config_env: staging_env(&from, &repository)?,
        scope: scope.clone(),
    };
    // (the entries are given to Git on its standard input, by the descriptor they were written
    // with: before, a file of the scratch directory given by its name)
    staging.run_from(
        "git update-index",
        &[
            OsStr::new("update-index"),
            OsStr::new("-z"),
            OsStr::new("--index-info"),
        ],
        &[0],
        4096,
        entries.file().map_err(read_back)?,
    )?;
    let tree = line(staging.run("git write-tree", &[OsStr::new("write-tree")], &[0], 4096)?)?;
    Ok(diff_outside(
        &from.base,
        &tree,
        scratch,
        &repository,
        options,
        deadline,
        &scope,
    )?)
}

/// The patch from the commit `from` to the commit `to`, in the form and with the bytes
/// [`judge_patch`] gives for a working tree whose state is `to`'s tree: diffed in a new, empty
/// repository in `scratch` that only borrows the object store, with no configuration and no
/// attributes. `from` is `None` for a commit with nothing to compare with (no history in
/// common): the patch then adds everything `to` holds.
///
/// # Errors
/// [`JudgePatchError::NoBase`] when `from` or `to` names no commit; otherwise as
/// [`judge_patch`].
pub fn commit_patch(
    repo: &Path,
    from: Option<&str>,
    to: &str,
    scratch: &Path,
    options: &GitAcquireOptions,
) -> Result<Vec<u8>, JudgePatchError> {
    let deadline = deadline_after(options.time_limit);
    let scope = AllowanceScope::new();
    let inside = Runner {
        options,
        cwd: repo.to_path_buf(),
        deadline,
        config_env: Vec::new(),
        scope: scope.clone(),
    };
    let resolved = |rev: &str| match inside.commit_id(rev) {
        Ok(Some(id)) => Ok(id),
        Ok(None) | Err(GitAcquireError::InvalidSelection { .. }) => Err(JudgePatchError::NoBase),
        Err(other) => Err(other.into()),
    };
    let from = from.map(resolved).transpose()?.unwrap_or_default();
    let to = resolved(to)?;
    let repository = empty_repository(&store(&inside)?, scratch, options, deadline, &scope)?;
    Ok(diff_outside(
        &from,
        &to,
        scratch,
        &repository,
        options,
        deadline,
        &scope,
    )?)
}

/// The most bytes of a listing of refs that are read.
const REF_LISTING_CAP: usize = 4 * 1024 * 1024;

/// The refs of a repository that can name a session's commits, each with the commit it leads
/// to.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RefTips {
    /// `(name, commit)` in the order of the names. A tag is followed to the commit it tags; a
    /// ref that leads to no commit is left out.
    pub tips: Vec<(String, String)>,
    /// The repository has more refs than were asked for: `tips` is the first of them.
    pub partial: bool,
}

/// The branches, remote-tracking refs, tags and the stash of the repository containing `repo`
/// (`refs/heads`, `refs/remotes`, `refs/tags`, `refs/stash`), at most `limit` of them.
///
/// # Errors
/// Any [`GitAcquireError`] from running Git, or a listing that cannot be read.
pub fn ref_tips(
    repo: &Path,
    limit: usize,
    options: &GitAcquireOptions,
) -> Result<RefTips, GitAcquireError> {
    let runner = Runner {
        options,
        cwd: repo.to_path_buf(),
        deadline: deadline_after(options.time_limit),
        config_env: Vec::new(),
        scope: AllowanceScope::new(),
    };
    let count = OsString::from(format!("--count={}", limit.saturating_add(1)));
    let listing = runner.run(
        "git for-each-ref",
        &[
            OsStr::new("for-each-ref"),
            count.as_os_str(),
            OsStr::new(
                "--format=%(refname)%00%(objecttype)%00%(objectname)%00%(*objecttype)%00%(*objectname)",
            ),
            OsStr::new("refs/heads"),
            OsStr::new("refs/remotes"),
            OsStr::new("refs/tags"),
            OsStr::new("refs/stash"),
        ],
        &[0],
        REF_LISTING_CAP,
    )?;
    let text = String::from_utf8(listing).map_err(|_| refused("a ref's name is not UTF-8"))?;
    let mut tips = Vec::new();
    let mut seen = 0usize;
    for record in text.lines() {
        let fields: Vec<&str> = record.split('\0').collect();
        let [name, kind, id, tagged_kind, tagged] = fields[..] else {
            return Err(refused("git for-each-ref wrote a line that cannot be read"));
        };
        seen += 1;
        if seen > limit {
            break;
        }
        match (kind, tagged_kind) {
            ("commit", _) => tips.push((name.to_owned(), id.to_owned())),
            (_, "commit") => tips.push((name.to_owned(), tagged.to_owned())),
            _ => {}
        }
    }
    Ok(RefTips {
        tips,
        partial: seen > limit,
    })
}

/// Whether `tip` leads to a commit that none of the commits `known` leads to. A commit in
/// `known` that the repository no longer has is passed over.
///
/// # Errors
/// Any [`GitAcquireError`] from running Git; `tip` not naming a commit that can be read.
pub fn has_commits_beyond(
    repo: &Path,
    tip: &str,
    known: &[String],
    options: &GitAcquireOptions,
) -> Result<bool, GitAcquireError> {
    let runner = Runner {
        options,
        cwd: repo.to_path_buf(),
        deadline: deadline_after(options.time_limit),
        config_env: Vec::new(),
        scope: AllowanceScope::new(),
    };
    let tip = runner
        .commit_id(tip)?
        .ok_or_else(|| refused(format!("`{tip}` does not name a commit")))?;
    let mut args: Vec<&OsStr> = vec![
        OsStr::new("rev-list"),
        OsStr::new("--max-count=1"),
        OsStr::new("--ignore-missing"),
        OsStr::new(&tip),
        OsStr::new("--not"),
    ];
    // Only full commit ids are passed on: nothing here can be read as an option.
    args.extend(
        known
            .iter()
            .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(OsStr::new),
    );
    Ok(!runner.run("git rev-list", &args, &[0], 4096)?.is_empty())
}

/// One working tree of a repository, as `git worktree list` gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    /// Its top level (for a bare repository's own entry, the repository).
    pub path: std::path::PathBuf,
    /// The commit its `HEAD` names, when it names one.
    pub head: Option<String>,
    /// Git can be asked there: the directory exists and is still a working tree (it holds a
    /// `.git`), or is the bare repository itself. Not so for a working tree that was removed
    /// by hand, with or without another directory put at its path, until
    /// `git worktree prune` forgets it.
    pub usable: bool,
    /// The entry of a bare repository itself: it has refs and reflogs and no working tree.
    pub bare: bool,
    /// Why it is not [`Worktree::usable`], when looking at its directory or at its `.git`
    /// failed: "not there" (absence), or any other error with the system's words (lane HOOKS-2,
    /// place 10). `None` for a usable tree, and for a path that is there and is no directory.
    pub unseen: Option<String>,
}

/// Look at `path` as [`std::fs::metadata`] does (following links, as Git does): whether it is a
/// directory.
fn look_at(path: &Path) -> std::io::Result<bool> {
    std::fs::metadata(path).map(|found| found.is_dir())
}

/// Whether the working tree at `path` can be asked about, looked at with `look`: its directory
/// and its `.git` are there ([`Worktree::usable`]); and, when not, why ([`Worktree::unseen`]).
/// Only "not there" is absence; any other failure of a look is a cause of its own, kept in the
/// system's words. Before lane HOOKS-2 every failure counted as "not there" (`exists()`), and a
/// session's own tree whose `.git` could not be looked at lost its reflog with no word.
fn looked_at(path: &Path, look: &dyn Fn(&Path) -> std::io::Result<bool>) -> (bool, Option<String>) {
    let failed = |what: &str, error: &std::io::Error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            format!("{what} is not there")
        } else {
            format!("{what} could not be looked at: {error}")
        }
    };
    match look(path) {
        Ok(true) => match look(&path.join(".git")) {
            Ok(_) => (true, None),
            Err(error) => (false, Some(failed("its `.git`", &error))),
        },
        Ok(false) => (false, None),
        Err(error) => (false, Some(failed("its directory", &error))),
    }
}

/// The working trees of the repository containing `repo`, the main one first.
///
/// # Errors
/// Any [`GitAcquireError`] from running Git.
pub fn worktrees(
    repo: &Path,
    options: &GitAcquireOptions,
) -> Result<Vec<Worktree>, GitAcquireError> {
    worktrees_looked(repo, options, &look_at, &AllowanceScope::new())
}

/// [`worktrees`], each tree looked at with `look` ([`looked_at`]).
fn worktrees_looked(
    repo: &Path,
    options: &GitAcquireOptions,
    look: &dyn Fn(&Path) -> std::io::Result<bool>,
    scope: &AllowanceScope,
) -> Result<Vec<Worktree>, GitAcquireError> {
    use std::os::unix::ffi::OsStrExt as _;
    let runner = Runner {
        options,
        cwd: repo.to_path_buf(),
        deadline: deadline_after(options.time_limit),
        config_env: Vec::new(),
        scope: scope.clone(),
    };
    let listing = runner.run(
        "git worktree list",
        &[
            OsStr::new("worktree"),
            OsStr::new("list"),
            OsStr::new("--porcelain"),
            OsStr::new("-z"),
        ],
        &[0],
        NAMED_LISTING_CAP,
    )?;
    let mut found: Vec<Worktree> = Vec::new();
    for record in listing.split(|byte| *byte == 0) {
        if let Some(path) = record.strip_prefix(b"worktree ") {
            let path = std::path::PathBuf::from(OsStr::from_bytes(path));
            let (usable, unseen) = looked_at(&path, look);
            found.push(Worktree {
                path,
                head: None,
                usable,
                bare: false,
                unseen,
            });
        } else if let Some(last) = found.last_mut() {
            if record == b"bare" {
                last.bare = true;
                last.usable = matches!(look(&last.path), Ok(true));
                if last.usable {
                    last.unseen = None;
                }
            } else if let Some(id) = record.strip_prefix(b"HEAD ")
                && let Ok(id) = std::str::from_utf8(id)
                && is_object_id(id)
                && id.bytes().any(|b| b != b'0')
            {
                last.head = Some(id.to_owned());
            }
        }
    }
    Ok(found)
}

/// Whether the working tree at `tree` (a top level) has changes that are not committed: staged,
/// unstaged or untracked, or in a submodule. Asked with `git status` with optional locks
/// disabled, and with every filter the repository's own configuration defines switched off
/// (`repository_filters_off`): `git status` gives a tracked file whose time changed to the
/// clean filter, and a stop ran a repository's program through it from a linked tree, for a
/// repository with no commit and for another tree (lane C2 of 0.11.2, C2.3a; measured on 0.11.1
/// and the lane's base). `--ignore-submodules=dirty`: to see whether a submodule is dirty Git
/// ran `git status` inside it under the submodule's own configuration, which ran its filter
/// (C2.3c, measured); its submodules are asked by
/// [`dirty_submodules`] instead (by the index's gitlinks, whether or not `.gitmodules` names
/// them), each with its own filters off. The user's own filters (global,
/// system, command) run, unless the repository's configuration carries any key of the same
/// driver name: then that driver is switched off whole (review of C2 part one, Astra M6). With a split index, Git can still update the shared index file's
/// modification time.
///
/// # Errors
/// Any [`GitAcquireError`] from running Git; a status over a mebibyte is one (and is a tree
/// with changes); a repository filter whose name is not UTF-8; [`dirty_submodules`]' bounds.
pub fn has_uncommitted_changes(
    tree: &Path,
    options: &GitAcquireOptions,
) -> Result<bool, GitAcquireError> {
    let deadline = deadline_after(options.time_limit);
    let scope = AllowanceScope::new();
    let runner = Runner {
        options,
        cwd: tree.to_path_buf(),
        deadline,
        config_env: repository_filters_off(options, tree, deadline, &scope)?,
        scope: scope.clone(),
    };
    let status = runner.run(
        "git status",
        &[
            OsStr::new("--no-optional-locks"),
            OsStr::new("status"),
            OsStr::new("--porcelain=v1"),
            OsStr::new("-z"),
            OsStr::new("--ignore-submodules=dirty"),
            OsStr::new("--untracked-files=normal"),
        ],
        &[0],
        1024 * 1024,
    )?;
    if !status.is_empty() {
        return Ok(true);
    }
    // (the index's gitlinks say which submodules there are, `.gitmodules` or not: C2-CL-H1)
    Ok(!dirty_submodules_in(tree, options, &scope)?.is_empty())
}

/// Which refs [`named_commits`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Named {
    /// Every ref of the repository, the remote-tracking ones included: what is known when a
    /// session begins.
    Everything,
    /// The refs a session's own work is under: `refs/heads`, `refs/tags` and `refs/stash`. A
    /// commit that only a remote-tracking ref names was fetched, not made here.
    Own,
}

/// The most bytes of a listing of refs or of a reflog that are read: room for a million ids.
const NAMED_LISTING_CAP: usize = 192 * 1024 * 1024;
/// The most working trees of one repository whose reflogs [`named_commits`] reads; a
/// repository with more is refused.
const WORKTREES_CAP: usize = 256;
/// The most commit ids [`named_commits`] gives; a repository with more is refused.
pub const NAMED_COMMITS_CAP: usize = 1_000_000;

/// A full object id as Git writes one in hex.
fn is_object_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The id of every commit that something in the repository containing `repo` names: its refs
/// (all of them, or the session's own kinds: [`Named`]), a tag being followed to the commit
/// it tags; the `HEAD` of every working tree (`git worktree list`); and every entry of the
/// reflog of each working tree's `HEAD` and of the reflog of `refs/stash`. Ids only, each
/// once, sorted.
///
/// No name of a ref is read, so a name that is not UTF-8 cannot matter, and nothing is cut
/// off after some number of refs: a list of the first 4,096 refs by name left out the stash
/// and the tags of a repository with many branches (third independent review of the hooks,
/// HR3-H-2 and HR3-L-4). The reflogs name what no ref names any more: a commit made on a
/// detached `HEAD`, and the older entries of the stash.
///
/// # Errors
/// Any [`GitAcquireError`] from running Git; a listing that cannot be read; more than
/// [`NAMED_COMMITS_CAP`] commits.
pub fn named_commits(
    repo: &Path,
    which: Named,
    options: &GitAcquireOptions,
) -> Result<Vec<String>, GitAcquireError> {
    named_commits_seen(repo, which, options).map(|(ids, _)| ids)
}

/// [`named_commits`], and why the `HEAD` reflog of the working tree at `repo` itself (the
/// session's own tree) was not read, when it was not: Git lists that tree and it could not be
/// looked at, or was not there, when looked at ([`Worktree::unseen`]). The ids found from every
/// other source are given all the same. Lane HOOKS-2 (place 10): a stop said nothing of a
/// commit only that reflog names when its `.git` could not be looked at.
///
/// # Errors
/// As [`named_commits`].
pub fn named_commits_seen(
    repo: &Path,
    which: Named,
    options: &GitAcquireOptions,
) -> Result<(Vec<String>, Option<String>), GitAcquireError> {
    named_commits_looked(repo, which, options, &look_at)
}

/// Whether the working tree Git lists at `listed` is the one at `repo`: the same path, or the
/// same directory when both can be followed to one.
fn same_tree(listed: &Path, repo: &Path) -> bool {
    listed == repo
        || matches!(
            (std::fs::canonicalize(listed), std::fs::canonicalize(repo)),
            (Ok(a), Ok(b)) if a == b
        )
}

/// [`named_commits_seen`], each working tree looked at with `look` (as `looked_at` says): the tests
/// of this crate and of its callers give a look that fails (lane HOOKS-2, ruling 1, row 7). A
/// caller's release build gives the system's look; nothing it reads chooses another.
///
/// # Errors
/// As [`named_commits`].
#[doc(hidden)]
pub fn named_commits_looked(
    repo: &Path,
    which: Named,
    options: &GitAcquireOptions,
    look: &dyn Fn(&Path) -> std::io::Result<bool>,
) -> Result<(Vec<String>, Option<String>), GitAcquireError> {
    let scope = AllowanceScope::new();
    let runner = Runner {
        options,
        cwd: repo.to_path_buf(),
        deadline: deadline_after(options.time_limit),
        config_env: Vec::new(),
        scope: scope.clone(),
    };
    let mut found = std::collections::BTreeSet::new();
    let mut refs: Vec<&OsStr> = vec![
        OsStr::new("for-each-ref"),
        OsStr::new("--format=%(objecttype) %(objectname) %(*objecttype) %(*objectname)"),
    ];
    if which == Named::Own {
        refs.extend([
            OsStr::new("refs/heads"),
            OsStr::new("refs/tags"),
            OsStr::new("refs/stash"),
        ]);
    }
    let listing = runner.run("git for-each-ref", &refs, &[0], NAMED_LISTING_CAP)?;
    for record in String::from_utf8_lossy(&listing).lines() {
        // `commit ID`, or for a tag `tag ID commit ID` with the commit it leads to.
        let fields: Vec<&str> = record.split(' ').collect();
        let (["commit", commit, ..] | [_, _, "commit", commit]) = fields[..] else {
            continue;
        };
        if !is_object_id(commit) {
            return Err(refused("git for-each-ref wrote a line that cannot be read"));
        }
        found.insert(commit.to_owned());
    }
    // Every working tree of the repository: its `HEAD`, and what the reflog of that `HEAD`
    // names. Each working tree has a `HEAD` and a reflog of its own, so each is asked where it
    // stands. One whose directory is gone, or is no working tree any more, is passed over:
    // [`worktrees`] says which, for the caller to name.
    let places = worktrees_looked(repo, options, look, &scope)?;
    if places.len() > WORKTREES_CAP {
        return Err(refused(
            "the repository has more working trees than a hook reads the history of (256 at most; `git worktree prune` forgets the entries of trees that are gone)",
        ));
    }
    // The reflog is read with `rev-list`, which prints ids and nothing else: `git log` adds
    // what the user's configuration asks for (`log.showSignature`), and a line that was no id
    // made every session of such a user one that could not be recorded (fourth independent
    // review of the hooks, HR4-L-1).
    let reflog = |from: &Runner<'_>, walked: &str| -> Result<Vec<String>, GitAcquireError> {
        // Nothing to walk from where the name leads to no commit.
        if from.commit_id(walked)?.is_none() {
            return Ok(Vec::new());
        }
        let entries = from.run(
            "git rev-list",
            &[
                OsStr::new("rev-list"),
                OsStr::new("--walk-reflogs"),
                OsStr::new("--end-of-options"),
                OsStr::new(walked),
            ],
            &[0],
            NAMED_LISTING_CAP,
        )?;
        let text = String::from_utf8_lossy(&entries);
        if !text.lines().all(is_object_id) {
            return Err(refused("git rev-list wrote a line that cannot be read"));
        }
        Ok(text.lines().map(str::to_owned).collect())
    };
    found.extend(reflog(&runner, "refs/stash")?);
    let mut unseen = None;
    for place in places {
        found.extend(place.head);
        if !place.usable {
            // (the session's own tree is never absent while it is being judged: whatever kept
            // it from being looked at is said by the caller)
            if !place.bare && unseen.is_none() && same_tree(&place.path, repo) {
                unseen = Some(
                    place
                        .unseen
                        .unwrap_or_else(|| "it is not a directory".to_owned()),
                );
            }
            continue;
        }
        let there = Runner {
            options,
            cwd: place.path,
            deadline: runner.deadline,
            config_env: Vec::new(),
            scope: runner.scope.clone(),
        };
        found.extend(reflog(&there, "HEAD")?);
    }
    if found.len() > NAMED_COMMITS_CAP {
        return Err(refused(
            "the repository names more than 1,000,000 commits by its refs and reflogs",
        ));
    }
    Ok((found.into_iter().collect(), unseen))
}

/// The most refs a session's start snapshot records ([`ref_snapshot`]); a repository with more
/// is refused, and the session records why instead (lane HOOKS-2, register KI-401). With a line
/// of at most 130 bytes a ref, a snapshot is at most about 13 MB.
pub const SNAPSHOT_REFS_CAP: usize = 100_000;

/// The refs a snapshot reads, the same at a session's start and at its stops ([`ref_snapshot`],
/// [`refs_containing`]): the local branches and the remote-tracking refs, and nothing else
/// (Vesper's M1 in lane HOOKS-2's review: tags, the stash, notes, `replace`, `bisect` and any
/// other ref under `refs/` spoke before, while the ruling and the reference said local and
/// remote-tracking).
pub const SNAPSHOT_DOMAIN: [&str; 2] = ["refs/heads", "refs/remotes"];

/// The tag of the digest of a ref's name in a snapshot ([`ref_snapshot`]).
const REF_NAME_TAG: &[u8] = b"deep-diff-forge.ref-name.v1\0";

/// The digest a snapshot gives the ref named `name` (its whole name, as Git writes it): the
/// SHA-256 of `deep-diff-forge.ref-name.v1`, a zero byte and the name. No name is kept as text.
#[must_use]
pub fn ref_name_digest(name: &[u8]) -> String {
    let mut bytes = REF_NAME_TAG.to_vec();
    bytes.extend_from_slice(name);
    deep_diff_forge_core::sha256_hex(&bytes)
}

/// What every local branch and remote-tracking ref of the repository containing `repo` leads to
/// now ([`SNAPSHOT_DOMAIN`]; lane HOOKS-2, register KI-401): for each that leads to a commit, the
/// digest of its name ([`ref_name_digest`]) and the commit's id; sorted by the digest, each name
/// once. At most [`SNAPSHOT_REFS_CAP`] refs, counted by Git (`--count`) before anything is read
/// whole.
///
/// # Errors
/// Any [`GitAcquireError`] from running Git; a listing that cannot be read; a name given twice;
/// more than [`SNAPSHOT_REFS_CAP`] refs (each a refusal, [`GitAcquireError::InvalidSelection`]).
/// A session's start records each as why, and nothing else of the start changes.
pub fn ref_snapshot(
    repo: &Path,
    options: &GitAcquireOptions,
) -> Result<Vec<(String, String)>, GitAcquireError> {
    listed_refs(repo, options, &[])
}

/// The refs of the repository containing `repo` whose commit `commit` leads to now, as
/// [`ref_snapshot`] lists them (`git for-each-ref --contains`): what a stop compares with the
/// refs there were when its session began, for one commit with a recorded verdict (lane HOOKS-2,
/// ruling 1, row 2: a test per commit with a verdict, never a walk of every moved ref's history).
///
/// # Errors
/// As [`ref_snapshot`]; `commit` not a full commit id is refused.
pub fn refs_containing(
    repo: &Path,
    commit: &str,
    options: &GitAcquireOptions,
) -> Result<Vec<(String, String)>, GitAcquireError> {
    if !is_object_id(commit) {
        return Err(refused("a commit id in the list is not one"));
    }
    let contains = format!("--contains={commit}");
    listed_refs(repo, options, &[OsStr::new(&contains)])
}

/// The arguments of [`listed_refs`]'s `git for-each-ref`: `--count` one more than the bound,
/// so that a repository past it is known without its whole listing (a listing of every name was
/// past its budget before it was counted: lane HOOKS-2, ruling 1, row 1), the format, `extra`,
/// then [`SNAPSHOT_DOMAIN`].
fn listed_refs_args(extra: &[&OsStr]) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![
        "for-each-ref".into(),
        format!("--count={}", SNAPSHOT_REFS_CAP + 1).into(),
        "--format=%(objecttype) %(objectname) %(*objecttype) %(*objectname) %(refname)%00".into(),
    ];
    args.extend(extra.iter().map(|arg| (*arg).to_owned()));
    args.extend(SNAPSHOT_DOMAIN.iter().map(OsString::from));
    args
}

/// Lane HOOKS-2, ruling 2, row 7 (the Claude reviewer's N2): the listing of a session's refs is
/// counted by Git before it is read whole, at the start and at a stop, whatever the machine's
/// load; the end-to-end member takes either cause a loaded machine can give.
#[cfg(test)]
mod listing_args_tests {
    use super::listed_refs_args;
    use std::ffi::OsStr;

    #[test]
    fn the_ref_listing_is_counted_by_git_before_it_is_read() {
        let format =
            "--format=%(objecttype) %(objectname) %(*objecttype) %(*objectname) %(refname)%00";
        assert_eq!(
            listed_refs_args(&[]),
            [
                "for-each-ref",
                "--count=100001",
                format,
                "refs/heads",
                "refs/remotes"
            ]
        );
        let contains = OsStr::new("--contains=0123456789012345678901234567890123456789");
        assert_eq!(
            listed_refs_args(&[contains]),
            [
                OsStr::new("for-each-ref"),
                OsStr::new("--count=100001"),
                OsStr::new(format),
                contains,
                OsStr::new("refs/heads"),
                OsStr::new("refs/remotes"),
            ]
        );
    }
}

/// [`ref_snapshot`] with `extra` options of `git for-each-ref` before its patterns.
fn listed_refs(
    repo: &Path,
    options: &GitAcquireOptions,
    extra: &[&OsStr],
) -> Result<Vec<(String, String)>, GitAcquireError> {
    let runner = Runner {
        options,
        cwd: repo.to_path_buf(),
        deadline: deadline_after(options.time_limit),
        config_env: Vec::new(),
        scope: AllowanceScope::new(),
    };
    let args = listed_refs_args(extra);
    let args: Vec<&OsStr> = args.iter().map(OsString::as_os_str).collect();
    let listing = runner.run("git for-each-ref", &args, &[0], NAMED_LISTING_CAP)?;
    let unreadable = || refused("git for-each-ref wrote a line that cannot be read");
    let mut found = Vec::new();
    let mut listed = 0_usize;
    // each record is the format, a zero byte, and the newline Git ends a line with
    let mut rest = listing.as_slice();
    while !rest.is_empty() {
        listed += 1;
        if listed > SNAPSHOT_REFS_CAP {
            return Err(refused(format!(
                "the repository has more refs than a session's start records ({SNAPSHOT_REFS_CAP} at most)"
            )));
        }
        let end = rest
            .windows(2)
            .position(|pair| pair == b"\0\n")
            .ok_or_else(unreadable)?;
        let record = &rest[..end];
        rest = &rest[end + 2..];
        let mut fields = record.splitn(5, |byte| *byte == b' ');
        let mut field = || fields.next().ok_or_else(unreadable);
        let (kind, id, peeled_kind, peeled, name) =
            (field()?, field()?, field()?, field()?, field()?);
        let commit = match (kind, peeled_kind) {
            (b"commit", _) => id,
            (b"tag", b"commit") => peeled,
            _ => continue,
        };
        let commit = std::str::from_utf8(commit)
            .ok()
            .filter(|id| is_object_id(id))
            .ok_or_else(unreadable)?;
        if name.is_empty() {
            return Err(unreadable());
        }
        found.push((ref_name_digest(name), commit.to_owned()));
    }
    found.sort_unstable();
    if found.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return Err(refused("git for-each-ref named a ref twice"));
    }
    Ok(found)
}

/// One commit with its first parent (`None` for a commit that has no parent).
pub type CommitAndParent = (String, Option<String>);

/// The commits that `sources` lead to and none of `known` leads to, parents before children
/// (the oldest first), each with its first parent. `list` is a file this writes and Git reads
/// (in a scratch directory the caller owns): a list of ids is not put on a command line. An
/// id in `known` that the repository no longer has is passed over.
///
/// # Errors
/// Any [`GitAcquireError`] from running Git; an id that is not one; a list that cannot be
/// written.
pub fn commits_beyond(
    repo: &Path,
    sources: &[String],
    known: &[String],
    list: &Path,
    options: &GitAcquireOptions,
) -> Result<Vec<CommitAndParent>, GitAcquireError> {
    if sources.is_empty() {
        return Ok(Vec::new());
    }
    if !sources.iter().chain(known).all(|id| is_object_id(id)) {
        return Err(refused("a commit id in the list is not one"));
    }
    let mut text = String::with_capacity((sources.len() + known.len()) * 66);
    for id in known {
        text.push('^');
        text.push_str(id);
        text.push('\n');
    }
    for id in sources {
        text.push_str(id);
        text.push('\n');
    }
    std::fs::write(list, text)
        .map_err(|e| refused(format!("cannot prepare the scratch directory: {e}")))?;
    let runner = Runner {
        options,
        cwd: repo.to_path_buf(),
        deadline: deadline_after(options.time_limit),
        config_env: Vec::new(),
        scope: AllowanceScope::new(),
    };
    let listing = runner.run_reading(
        "git rev-list",
        &[
            OsStr::new("rev-list"),
            OsStr::new("--topo-order"),
            OsStr::new("--reverse"),
            OsStr::new("--parents"),
            OsStr::new("--ignore-missing"),
            OsStr::new("--stdin"),
        ],
        &[0],
        NAMED_LISTING_CAP,
        list,
    )?;
    let mut commits = Vec::new();
    for record in String::from_utf8_lossy(&listing).lines() {
        let mut ids = record.split(' ');
        let (Some(commit), parent) = (ids.next(), ids.next()) else {
            continue;
        };
        if !is_object_id(commit) || parent.is_some_and(|id| !is_object_id(id)) {
            return Err(refused("git rev-list wrote a line that cannot be read"));
        }
        commits.push((commit.to_owned(), parent.map(str::to_owned)));
    }
    Ok(commits)
}

/// The best common ancestor of the commits `one` and `other`, or `None` when they share no
/// history.
///
/// # Errors
/// Any [`GitAcquireError`] from running Git; either not naming a commit that can be read.
pub fn merge_base(
    repo: &Path,
    one: &str,
    other: &str,
    options: &GitAcquireOptions,
) -> Result<Option<String>, GitAcquireError> {
    let runner = Runner {
        options,
        cwd: repo.to_path_buf(),
        deadline: deadline_after(options.time_limit),
        config_env: Vec::new(),
        scope: AllowanceScope::new(),
    };
    let named = |rev: &str| {
        runner
            .commit_id(rev)?
            .ok_or_else(|| refused(format!("`{rev}` does not name a commit")))
    };
    let (one, other) = (named(one)?, named(other)?);
    let found = line(runner.run(
        "git merge-base",
        &[
            OsStr::new("merge-base"),
            OsStr::new(&one),
            OsStr::new(&other),
        ],
        &[0, 1],
        4096,
    )?)?;
    Ok(Some(found).filter(|id| !id.is_empty()))
}

/// The submodules of the working tree whose top level is `top` whose own working tree has
/// changes that are not committed there (modified, staged or untracked files, or a submodule of
/// theirs that has such changes or is at another commit), as paths from the top level. The patch
/// of the outer repository shows a submodule only as the commit it is at.
///
/// Each submodule is asked by itself, under its own configuration's filters switched off
/// (`repository_filters_off` of that submodule), with `--ignore-submodules=dirty`, and a
/// submodule of a submodule is asked the same way in turn. Before, one `git status
/// --ignore-submodules=none` of the outer repository had Git run a status inside each
/// submodule under that submodule's own configuration, which no listing taken in the outer
/// repository names: a stop ran a clean filter a submodule's configuration defines (lane C2 of
/// 0.11.2, C2.3b; measured on 0.11.1 and the lane's base, nested submodules too). A protected
/// filter can run unless the submodule's unprotected configuration names the same driver. A
/// submodule that is not checked out (no `.git` in its directory) has nothing
/// that is not committed.
///
/// # Errors
/// Any [`GitAcquireError`] from running Git; more than 256 submodules, or
/// submodules nested deeper than 8 levels; a submodule filter whose name is not UTF-8.
pub fn dirty_submodules(
    top: &Path,
    options: &GitAcquireOptions,
) -> Result<Vec<String>, GitAcquireError> {
    dirty_submodules_in(top, options, &AllowanceScope::new())
}

/// [`dirty_submodules`] as a helper read of a look whose listing extension is `scope`
/// ([`has_uncommitted_changes`]: its status and this walk share one; KI-468, Vesper's answer 7a,
/// section 2).
fn dirty_submodules_in(
    top: &Path,
    options: &GitAcquireOptions,
    scope: &AllowanceScope,
) -> Result<Vec<String>, GitAcquireError> {
    let mut look = SubmoduleLook {
        options,
        deadline: deadline_after(options.time_limit),
        scope: scope.clone(),
        left: SUBMODULES_CAP,
    };
    let mut dirty = Vec::new();
    for path in look.gitlinks(top)? {
        let Ok(name) = String::from_utf8(path.clone()) else {
            continue;
        };
        if look.changed(&top.join(path_from_bytes(path)), 1)? {
            dirty.push(name);
        }
    }
    Ok(dirty)
}

/// Whether the index of the working tree at `top` records any submodule (a gitlink: a mode with
/// a gitlink's type bits, at any stage): what the hooks ask before they set time aside for the submodules, in place
/// of the existence of `.gitmodules`, a file the repository's author controls (review of C2 part
/// one, C2-CL-H1). `git ls-files` reads no working-tree content and runs no filter.
///
/// # Errors
/// Any [`GitAcquireError`] from running Git.
pub fn has_gitlinks(top: &Path, options: &GitAcquireOptions) -> Result<bool, GitAcquireError> {
    let look = SubmoduleLook {
        options,
        deadline: deadline_after(options.time_limit),
        scope: AllowanceScope::new(),
        left: SUBMODULES_CAP,
    };
    Ok(!look.gitlinks(top)?.is_empty())
}

/// The most submodules, at every depth together, that [`dirty_submodules`] asks about.
pub const SUBMODULES_CAP: usize = 256;
/// The deepest submodule of a submodule that [`dirty_submodules`] asks about.
pub const SUBMODULE_DEPTH: usize = 8;

/// What [`SubmoduleLook::gitlinks`] keeps of `git ls-files --stage -z`: the paths of the records
/// whose mode has a gitlink's type bits, a path once where its stages follow one another (as Git
/// lists them), counted as held (the path's bytes and its vector) and at most
/// [`INDEX_KEPT_MOST`] ([`ListingStop::Kept`]). Any other record is passed over.
#[derive(Default)]
struct GitlinkPaths {
    paths: Vec<Vec<u8>>,
    kept: usize,
}

impl KeepRecords for GitlinkPaths {
    fn record(&mut self, mode: u32, path: &[u8]) -> Result<(), ListingStop> {
        if mode & 0o170_000 != 0o160_000 || self.paths.last().is_some_and(|last| last == path) {
            return Ok(());
        }
        self.kept = self
            .kept
            .saturating_add(path.len() + std::mem::size_of::<Vec<u8>>());
        if self.kept > INDEX_KEPT_MOST {
            return Err(ListingStop::Kept);
        }
        self.paths.push(path.to_vec());
        Ok(())
    }
}

/// The gitlinks of the index at `top` as [`SubmoduleLook::gitlinks`] read them before lane LIST:
/// the whole listing under 64 MiB, then split. Kept as the reference the stream is held equal to.
#[cfg(test)]
fn gitlinks_whole(
    options: &GitAcquireOptions,
    top: &Path,
    deadline: std::time::Instant,
) -> Result<Vec<Vec<u8>>, GitAcquireError> {
    let listing = Runner {
        options,
        cwd: top.to_path_buf(),
        deadline,
        config_env: Vec::new(),
        scope: AllowanceScope::new(),
    }
    .run(
        "git ls-files",
        &[
            OsStr::new("ls-files"),
            OsStr::new("--stage"),
            OsStr::new("-z"),
        ],
        &[0],
        INDEX_LISTING_CAP,
    )?;
    // each entry is `MODE ID STAGE\tPATH` and ends in a NUL; the stages of one path are
    // listed together
    let mut paths: Vec<Vec<u8>> = Vec::new();
    let records = listing.strip_suffix(&[0]).unwrap_or(&listing);
    for entry in records
        .split(|byte| *byte == 0)
        .filter(|_| !listing.is_empty())
    {
        let Some((mode, path)) = index_record(entry) else {
            return Err(GitAcquireError::InvalidSelection {
                detail: "git ls-files listed a record that is not in the form Git writes"
                    .to_owned(),
            });
        };
        if mode & 0o170_000 == 0o160_000 && paths.last().is_none_or(|last| last != path) {
            paths.push(path.to_vec());
        }
    }
    Ok(paths)
}

/// Whether a listing lists anything ([`SubmoduleLook::changed`]): nothing of it is kept.
struct ListsAnything(bool);

impl KeepRaw for ListsAnything {
    fn raw(&mut self, _record: &[u8]) -> Result<(), ListingStop> {
        self.0 = true;
        Ok(())
    }
}

/// What is left of [`dirty_submodules`]'s bounds.
struct SubmoduleLook<'a> {
    options: &'a GitAcquireOptions,
    deadline: std::time::Instant,
    /// The top-level look's listing extension (KI-468; Vesper's answer 7a, section 2).
    scope: AllowanceScope,
    left: usize,
}

impl SubmoduleLook<'_> {
    /// The paths the index of the working tree at `top` records as submodules (a mode with a
    /// gitlink's type bits, `160000` and any other permission bits, as Git tests it with
    /// `S_ISGITLINK`; at any stage, each path once), from `top`, as Git wrote them. An unmerged
    /// gitlink (stages 1 to 3) is a checked-out submodule all the same, and `git add --all` had
    /// Git run a status in it under its own configuration: its filter ran (review of C2 round 2,
    /// C2-CL-R2-H2, package C2b; 0.11.1 too). A gitlink of mode `160755` was not listed, and a
    /// stop ran that submodule's own filter (lane STREAM, KI-339, measured). A record not in the
    /// form Git writes is an error, never skipped.
    ///
    /// Read as a stream (lane LIST of 0.11.3, KI-344: the listing was read whole under 64 MiB,
    /// and on a 70,000-file repository of long paths it was over it, so every stop was
    /// UNJUDGED): only the gitlinks' paths are kept ([`GitlinkPaths`]), at most
    /// [`INDEX_KEPT_MOST`] of them. Every gitlink is kept, checked out or not: the 256 of
    /// [`SUBMODULES_CAP`] counts the checked-out ones as they are looked into, as before
    /// (measured on the release candidate of 0.11.2: 300 gitlinks not checked out judged, 300
    /// checked out UNJUDGED by that count).
    fn gitlinks(&self, top: &Path) -> Result<Vec<Vec<u8>>, GitAcquireError> {
        let done = Runner {
            options: self.options,
            cwd: top.to_path_buf(),
            deadline: self.deadline,
            config_env: Vec::new(),
            scope: self.scope.clone(),
        }
        .index_listing(GitlinkPaths::default())?;
        done.map(|kept| kept.paths).map_err(|why| {
            listing_stopped(
                "git ls-files",
                "git ls-files",
                why,
                "its gitlinks' (submodules') paths pass 64 MiB, the most a hook keeps of them",
                self.options,
            )
        })
    }

    /// The filter names of the submodules checked out under `top` (and of theirs), each defined
    /// in a scope of the submodule's configuration that is not protected, added to `names`.
    fn filters(
        &mut self,
        top: &Path,
        depth: usize,
        names: &mut Vec<Vec<u8>>,
    ) -> Result<(), GitAcquireError> {
        for path in self.gitlinks(top)? {
            let dir = top.join(path_from_bytes(path));
            if std::fs::symlink_metadata(dir.join(".git")).is_err() {
                continue;
            }
            self.counted(depth)?;
            // (a hook the submodule's configuration defines refuses, as the repository's does:
            // lane CFGHOOK of 0.11.2)
            let listing = Runner {
                options: self.options,
                cwd: dir.clone(),
                deadline: self.deadline,
                config_env: Vec::new(),
                scope: self.scope.clone(),
            }
            .hook_free_listing()?;
            for name in unprotected_filter_names(&listing) {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
            self.filters(&dir, depth + 1, names)?;
        }
        Ok(())
    }

    /// One more submodule at `depth`, within [`SUBMODULES_CAP`] and [`SUBMODULE_DEPTH`].
    fn counted(&mut self, depth: usize) -> Result<(), GitAcquireError> {
        self.left = self.left.checked_sub(1).ok_or_else(|| {
            refused("the project has more submodules than a hook looks into (256 at most)")
        })?;
        if depth > SUBMODULE_DEPTH {
            return Err(refused(
                "the project's submodules are nested deeper than a hook looks into (8 at most)",
            ));
        }
        Ok(())
    }

    /// Whether the submodule checked out at `dir` has changes that are not committed in it, or a
    /// submodule of its own that has.
    fn changed(&mut self, dir: &Path, depth: usize) -> Result<bool, GitAcquireError> {
        if std::fs::symlink_metadata(dir.join(".git")).is_err() {
            return Ok(false);
        }
        self.counted(depth)?;
        // (lane LIST of 0.11.3, KI-344: whether Git lists anything is all that is asked, so
        // nothing of the listing is kept: it was read whole under 64 MiB, and a submodule with a
        // larger status was not found out)
        let ListsAnything(listed) = Runner {
            options: self.options,
            cwd: dir.to_path_buf(),
            deadline: self.deadline,
            config_env: repository_filters_off(self.options, dir, self.deadline, &self.scope)?,
            scope: self.scope.clone(),
        }
        .listing_within(
            "git status",
            &[
                OsStr::new("--no-optional-locks"),
                OsStr::new("status"),
                OsStr::new("--porcelain=v2"),
                OsStr::new("-z"),
                OsStr::new("--ignore-submodules=dirty"),
                OsStr::new("--untracked-files=normal"),
            ],
            ListsAnything(false),
            INDEX_RECORD_MOST,
        )?
        .map_err(|why| listing_stopped("git status", "git status", why, "", self.options))?;
        if listed {
            return Ok(true);
        }
        for path in self.gitlinks(dir)? {
            if self.changed(&dir.join(path_from_bytes(path)), depth + 1)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// What `HEAD` names in a repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeadState {
    /// A commit, by its full id.
    Commit(String),
    /// No commit: the branch `HEAD` points at does not exist yet.
    Unborn {
        /// Some other branch or tag of the repository has a commit (an orphan branch), as
        /// opposed to a repository with no commit at all.
        repository_has_commits: bool,
    },
}

/// What `HEAD` names in the repository containing `repo`.
///
/// # Errors
/// Any [`GitAcquireError`] from running Git.
pub fn head_state(repo: &Path, options: &GitAcquireOptions) -> Result<HeadState, GitAcquireError> {
    let runner = Runner {
        options,
        cwd: repo.to_path_buf(),
        deadline: deadline_after(options.time_limit),
        config_env: Vec::new(),
        scope: AllowanceScope::new(),
    };
    if let Some(id) = runner.commit_id("HEAD")? {
        return Ok(HeadState::Commit(id));
    }
    let any = runner.run(
        "git rev-list",
        &[
            OsStr::new("rev-list"),
            OsStr::new("--max-count=1"),
            OsStr::new("--all"),
        ],
        &[0],
        4096,
    )?;
    Ok(HeadState::Unborn {
        repository_has_commits: !any.is_empty(),
    })
}

/// Whether the history of `HEAD` contains `commit` (or is it). `false` when `HEAD` names no
/// commit.
///
/// # Errors
/// Any [`GitAcquireError`] from running Git, or `commit` not naming a commit that can be read.
pub fn head_contains(
    repo: &Path,
    commit: &str,
    options: &GitAcquireOptions,
) -> Result<bool, GitAcquireError> {
    let runner = Runner {
        options,
        cwd: repo.to_path_buf(),
        deadline: deadline_after(options.time_limit),
        config_env: Vec::new(),
        scope: AllowanceScope::new(),
    };
    let commit = runner
        .commit_id(commit)?
        .ok_or_else(|| refused(format!("`{commit}` does not name a commit")))?;
    let Some(head) = runner.commit_id("HEAD")? else {
        return Ok(false);
    };
    match runner.output_code(
        "git merge-base",
        &[
            OsStr::new("merge-base"),
            OsStr::new("--is-ancestor"),
            OsStr::new(&commit),
            OsStr::new(&head),
        ],
        &[0, 1],
    )? {
        0 => Ok(true),
        _ => Ok(false),
    }
}

/// The bytes of the file at `path` in `commit`, or `None` when that commit has no such file.
///
/// A judge's policy is read this way: from the base commit, never from the working tree, so a
/// change cannot loosen the policy it is judged by. `path` is relative to the repository's top
/// level. A tree, a link or a submodule at that path is `None`: only a regular file is a policy.
///
/// # Errors
/// Any [`GitAcquireError`] from running Git, or `commit` not naming a commit.
pub fn file_at_commit(
    repo: &Path,
    commit: &str,
    path: &str,
    options: &GitAcquireOptions,
) -> Result<Option<Vec<u8>>, GitAcquireError> {
    let deadline = deadline_after(options.time_limit);
    let runner = Runner {
        options,
        cwd: repo.to_path_buf(),
        deadline,
        config_env: Vec::new(),
        scope: AllowanceScope::new(),
    };
    let commit = runner
        .commit_id(commit)?
        .ok_or_else(|| refused(format!("`{commit}` does not name a commit")))?;
    if path.is_empty() {
        return Ok(None);
    }
    // `ls-tree -z` names the entry's mode, type and object without reading attributes or
    // running a filter. `:(literal)` keeps a path with `*` or `[` from being read as a pattern.
    let pathspec = OsString::from(format!(":(literal,top){path}"));
    let listing = runner.run(
        "git ls-tree",
        &[
            OsStr::new("ls-tree"),
            OsStr::new("-z"),
            OsStr::new("--full-tree"),
            OsStr::new(&commit),
            OsStr::new("--"),
            pathspec.as_os_str(),
        ],
        &[0],
        64 * 1024,
    )?;
    // Each entry is `<mode> SP <type> SP <object> TAB <path>`. Only the entry whose path is
    // exactly the one asked for counts: an empty path or a directory lists other entries.
    let mut wanted = None;
    for entry in listing.split(|&b| b == 0).filter(|e| !e.is_empty()) {
        let Some(tab) = entry.iter().position(|&b| b == b'\t') else {
            return Err(refused("git ls-tree wrote an entry that cannot be read"));
        };
        if &entry[tab + 1..] == path.as_bytes() {
            wanted = Some(&entry[..tab]);
        }
    }
    let Some(head) = wanted else {
        return Ok(None);
    };
    let fields: Vec<&[u8]> = head.split(|&b| b == b' ').collect();
    let [mode, kind, object] = fields[..] else {
        return Err(refused("git ls-tree wrote an entry that cannot be read"));
    };
    if kind != b"blob" || !(mode == b"100644" || mode == b"100755") {
        return Ok(None);
    }
    let object = String::from_utf8_lossy(object).into_owned();
    let bytes = runner.run(
        "git cat-file",
        &[
            OsStr::new("cat-file"),
            OsStr::new("blob"),
            OsStr::new(&object),
        ],
        &[0],
        options.byte_budget,
    )?;
    Ok(Some(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_alternates_line_is_a_plain_utf8_path() {
        assert_eq!(
            alternate_line(Path::new("/r/.git/objects")).unwrap(),
            "/r/.git/objects"
        );
        for bad in ["/a\nb", "#objects", "\"quoted\""] {
            assert!(alternate_line(Path::new(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_one_line_answer_loses_only_its_newline() {
        assert_eq!(line(b"abc\n".to_vec()).unwrap(), "abc");
        assert_eq!(line(b"abc".to_vec()).unwrap(), "abc");
        assert_eq!(line(b"a\nb\n".to_vec()).unwrap(), "a\nb");
        assert!(line(vec![0xff, b'\n']).is_err());
    }

    /// F12, the coordinator's conditions 2 and 3: the search for files that cannot be opened
    /// asks only of regular files (a directory, a missing path are never asked), and a bound of
    /// count or of time says that not all names are known.
    #[test]
    fn the_search_for_unreadable_files_asks_only_of_regular_files_and_says_when_it_was_cut() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let paths: [&[u8]; 4] = [b"Cargo.toml", b"src", b"no such file", b"src/lib.rs"];
        let asked = std::cell::RefCell::new(Vec::new());
        let refuses = |path: &Path| {
            asked.borrow_mut().push(path.to_path_buf());
            false
        };
        let later = deadline_after(std::time::Duration::from_secs(60));
        let (found, whole) = unreadable_among(root, paths.into_iter(), &refuses, 10, later);
        assert_eq!(found, [Path::new("Cargo.toml"), Path::new("src/lib.rs")]);
        assert!(whole);
        assert_eq!(
            *asked.borrow(),
            [root.join("Cargo.toml"), root.join("src/lib.rs")]
        );
        // a lowered count bound cuts the search: what was found is kept, and it is not whole
        let (found, whole) = unreadable_among(root, paths.into_iter(), &refuses, 1, later);
        assert_eq!(found, [Path::new("Cargo.toml")]);
        assert!(!whole, "a search cut by its count bound said it was whole");
        // a deadline that has passed cuts it before the first path
        let now = deadline_after(std::time::Duration::ZERO);
        let (found, whole) = unreadable_among(root, paths.into_iter(), &refuses, 10, now);
        assert!(found.is_empty() && !whole, "{found:?} {whole}");
        // a file the account opens is not named
        let (found, whole) = unreadable_among(root, paths.into_iter(), &|_| true, 10, later);
        assert!(found.is_empty() && whole, "{found:?}");
    }
}

/// Lane STREAM (KI-339): the hooks' list of submodules tests a gitlink as Git does.
#[cfg(test)]
#[cfg(unix)]
mod gitlink_mode_tests {
    use super::*;
    use deep_diff_forge_testkit::Scratch;

    #[expect(
        clippy::disallowed_methods,
        reason = "test: builds a real repository with Git"
    )]
    fn git(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t.invalid"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "advice.addEmbeddedRepo=false",
            ])
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    /// Set the mode of the index entry `name` to `mode` in a version-2 index file, and its
    /// trailing checksum to zeros (which Git takes as "not written"): what a writer under the
    /// root can do to `.git/index`.
    fn set_index_mode(index: &Path, name: &[u8], mode: u32) {
        let mut bytes = std::fs::read(index).unwrap();
        assert_eq!(&bytes[..8], b"DIRC\0\0\0\x02", "a version-2 index");
        let count = u32::from_be_bytes(bytes[8..12].try_into().unwrap());
        let mut at = 12;
        let mut hit = 0;
        for _ in 0..count {
            let flags = u16::from_be_bytes(bytes[at + 60..at + 62].try_into().unwrap());
            let len = usize::from(flags & 0xfff);
            if &bytes[at + 62..at + 62 + len] == name {
                bytes[at + 24..at + 28].copy_from_slice(&mode.to_be_bytes());
                hit += 1;
            }
            at += (62 + len + 8) / 8 * 8;
        }
        assert_eq!(hit, 1, "{name:?}");
        let end = bytes.len();
        bytes[end - 20..].fill(0);
        std::fs::write(index, bytes).unwrap();
    }

    /// A gitlink whose index mode is `160755` (a gitlink's type bits, other permission bits) is
    /// listed as a submodule, so its own filters are switched off at a stop (before: not listed,
    /// and a stop ran the submodule's own filter, measured); `160000` is listed as before; a
    /// regular file of mode `100755` is not.
    #[test]
    fn a_gitlink_is_listed_by_its_type_bits() {
        let dir = Scratch::new("judge-gitlink-mode");
        let top = dir.path().to_path_buf();
        git(&top, &["init", "-q"]);
        std::fs::write(top.join("a"), "a\n").unwrap();
        let m = top.join("m");
        std::fs::create_dir(&m).unwrap();
        git(&m, &["init", "-q"]);
        std::fs::write(m.join("s"), "s\n").unwrap();
        git(&m, &["add", "s"]);
        git(&m, &["commit", "-qm", "s"]);
        git(&top, &["add", "a", "m"]);
        git(&top, &["commit", "-qm", "one"]);
        let options = GitAcquireOptions {
            env: vec![
                ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
                ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
            ],
            ..GitAcquireOptions::default()
        };
        let look = SubmoduleLook {
            options: &options,
            deadline: deadline_after(std::time::Duration::from_secs(30)),
            left: SUBMODULES_CAP,
            scope: AllowanceScope::new(),
        };
        assert_eq!(
            look.gitlinks(&top).unwrap(),
            [b"m".to_vec()],
            "(control) 160000"
        );
        set_index_mode(&top.join(".git/index"), b"m", 0o160_755);
        assert_eq!(
            look.gitlinks(&top).unwrap(),
            [b"m".to_vec()],
            "a gitlink of mode 160755 is not listed"
        );
        set_index_mode(&top.join(".git/index"), b"a", 0o100_755);
        assert_eq!(
            look.gitlinks(&top).unwrap(),
            [b"m".to_vec()],
            "a file is listed"
        );
    }
}

/// Lane LIST of 0.11.3 (KI-344): the hooks' index listings read as streams give the facts the
/// whole reads gave (the references kept under `cfg(test)`), on generated repositories; and the
/// bounds, the order checks and the spills each answer as stated.
#[cfg(test)]
#[cfg(unix)]
mod listing_stream_tests {
    use super::*;
    use deep_diff_forge_testkit::Scratch;
    use std::collections::BTreeSet;

    const ISOLATE: [(&str, &str); 2] = [
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ];

    fn options() -> GitAcquireOptions {
        GitAcquireOptions {
            env: ISOLATE
                .iter()
                .map(|(k, v)| (OsString::from(k), OsString::from(v)))
                .collect(),
            ..GitAcquireOptions::default()
        }
    }

    /// Git for the test's own steps, with `input` on its standard input.
    #[expect(
        clippy::disallowed_methods,
        reason = "test: builds a real repository with Git"
    )]
    fn git(dir: &Path, args: &[&OsStr], input: &[u8]) -> Vec<u8> {
        use std::io::Write as _;
        let mut child = std::process::Command::new("git")
            .current_dir(dir)
            .envs(ISOLATE)
            .args(["-c", "user.name=t", "-c", "user.email=t@t.invalid"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
                "-c",
                "maintenance.auto=false",
            ])
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input).unwrap();
        drop(stdin);
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    }

    fn os(text: &str) -> &OsStr {
        OsStr::new(text)
    }

    /// A small, seeded generator (xorshift): the cases are the same on every run.
    struct Seeded(u64);

    impl Seeded {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn below(&mut self, n: usize) -> usize {
            usize::try_from(self.next() % (n as u64)).unwrap()
        }

        fn one_in(&mut self, n: usize) -> bool {
            self.below(n) == 0
        }
    }

    /// File names of the generated paths: names that begin one another, bytes on both sides of
    /// `/` (`-`, `.`), a space, a tab, a line feed, 0x7f, bytes above 0x7f (UTF-8 and not), and
    /// names the cases' ignore rule (`*.log`) names. Leaves begin with `f` or `g` and directories
    /// with `d`, so no path is both a file and a directory.
    const LEAVES: [&[u8]; 16] = [
        b"f",
        b"f-a",
        b"f.a",
        b"fa",
        b"f a",
        b"f\ta",
        b"f\na",
        b"f\x7f",
        b"f\x80",
        b"f\xc3\xa9",
        b"f\xff",
        b"f\xfe\xff",
        b"f\xc3\xa9.log",
        b"f.log",
        b"g",
        b"g.log",
    ];
    const DIRS: [&[u8]; 6] = [b"d", b"d-", b"d.x", b"d\x80", b"d\xc3\xa9", b"dd"];

    /// Whether a file named `path` can be made on this system (macOS refuses names that are not
    /// UTF-8).
    fn makeable(path: &[u8]) -> bool {
        cfg!(not(target_os = "macos")) || std::str::from_utf8(path).is_ok()
    }

    /// How many generated cases had each kind of entry.
    #[derive(Default)]
    struct Kinds {
        skip_worktree: usize,
        unmerged: usize,
        odd_mode: usize,
        nested: usize,
        left_nested: usize,
        left_out: usize,
    }

    /// One generated index entry.
    struct Entry {
        path: Vec<u8>,
        mode: &'static str,
        stages: Vec<u8>,
    }

    /// The index of the repository at `top`, version 2, with the entry `name`'s mode set to
    /// `mode` and the checksum zeroed (as lane STREAM's `set_index_mode`).
    fn set_index_mode(index: &Path, name: &[u8], mode: u32) {
        let mut bytes = std::fs::read(index).unwrap();
        assert_eq!(&bytes[..8], b"DIRC\0\0\0\x02", "a version-2 index");
        let count = u32::from_be_bytes(bytes[8..12].try_into().unwrap());
        let mut at = 12;
        for _ in 0..count {
            let flags = u16::from_be_bytes(bytes[at + 60..at + 62].try_into().unwrap());
            let len = usize::from(flags & 0xfff);
            if &bytes[at + 62..at + 62 + len] == name {
                bytes[at + 24..at + 28].copy_from_slice(&mode.to_be_bytes());
            }
            at += (62 + len + 8) / 8 * 8;
        }
        let end = bytes.len();
        bytes[end - 20..].fill(0);
        std::fs::write(index, bytes).unwrap();
    }

    /// A repository at `top` with one commit (`warden.toml`) and an index of generated entries
    /// (`update-index -z --index-info`): regular files, executables, links, gitlinks (one of mode
    /// 160755 in some cases), unmerged entries of stages 1 to 3, files present in the working
    /// tree or not, an ignore rule some present files fall under, in some cases a skip-worktree
    /// mark, and in some cases a nested repository (in the index or not).
    #[expect(
        clippy::too_many_lines,
        reason = "one generator: each kind of entry made in its own step, in order"
    )]
    fn generated(top: &Path, seed: u64, kinds: &mut Kinds) -> Vec<Entry> {
        let mut rng = Seeded(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        std::fs::create_dir_all(top).unwrap();
        git(top, &[os("init"), os("-q")], b"");
        std::fs::write(top.join("warden.toml"), "# policy\n").unwrap();
        git(top, &[os("add"), os("warden.toml")], b"");
        git(top, &[os("commit"), os("-qm"), os("base")], b"");
        let head = String::from_utf8(git(top, &[os("rev-parse"), os("HEAD")], b"")).unwrap();
        let blob = String::from_utf8(git(
            top,
            &[os("hash-object"), os("-w"), os("--stdin")],
            b"x\n",
        ))
        .unwrap();
        let mut paths = BTreeSet::new();
        for _ in 0..8 + rng.below(40) {
            let mut path = Vec::new();
            for _ in 0..rng.below(3) {
                path.extend_from_slice(DIRS[rng.below(DIRS.len())]);
                path.push(b'/');
            }
            path.extend_from_slice(LEAVES[rng.below(LEAVES.len())]);
            paths.insert(path);
        }
        let mut entries = Vec::new();
        let mut info = Vec::new();
        for path in paths {
            let mode = ["100644", "100644", "100755", "120000", "160000"][rng.below(5)];
            let stages = if mode != "160000" && rng.one_in(6) {
                let mut stages: Vec<u8> = (1..=3).filter(|_| rng.one_in(2)).collect();
                if stages.is_empty() {
                    stages.push(2);
                }
                stages
            } else {
                vec![0]
            };
            let id = if mode == "160000" {
                head.trim()
            } else {
                blob.trim()
            };
            for stage in &stages {
                info.extend_from_slice(format!("{mode} {id} {stage}\t").as_bytes());
                info.extend_from_slice(&path);
                info.push(0);
            }
            let present = mode != "160000" && makeable(&path) && !rng.one_in(4);
            if present {
                let full = top.join(path_from_bytes(path.clone()));
                std::fs::create_dir_all(full.parent().unwrap()).unwrap();
                std::fs::write(&full, "x\n").unwrap();
            }
            entries.push(Entry { path, mode, stages });
        }
        if rng.one_in(2) {
            std::fs::write(top.join(".gitignore"), "*.log\n").unwrap();
        }
        // untracked files whose names sort between the entries' (after `d/` files, between `f.log`
        // and `fa`, between `g` and `g.log`): new staged paths among the left-out indexed ones
        // (the Claude reviewer's finding 4 of lane LIST)
        for name in ["d/e.rs", "f0", "g-new"] {
            let full = top.join(name);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(&full, "u\n").unwrap();
        }
        git(
            top,
            &[os("update-index"), os("-z"), os("--index-info")],
            &info,
        );
        // a nested repository: untracked, or held by the index as a path
        if rng.one_in(3) {
            let nested = top.join("nest");
            std::fs::create_dir_all(&nested).unwrap();
            git(&nested, &[os("init"), os("-q")], b"");
            std::fs::write(nested.join("n"), "n\n").unwrap();
            git(&nested, &[os("add"), os("n")], b"");
            git(&nested, &[os("commit"), os("-qm"), os("n")], b"");
            if rng.one_in(2) {
                kinds.nested += 1;
                let mut line = format!("160000 {} 0\tnest", head.trim()).into_bytes();
                line.push(0);
                git(
                    top,
                    &[os("update-index"), os("-z"), os("--index-info")],
                    &line,
                );
            }
        }
        let plain: Vec<&Entry> = entries
            .iter()
            .filter(|entry| entry.stages == [0] && entry.mode != "160000")
            .collect();
        if rng.one_in(4) && !plain.is_empty() {
            let marked = &plain[rng.below(plain.len())].path;
            let mut list = marked.clone();
            list.push(0);
            git(
                top,
                &[
                    os("update-index"),
                    os("--skip-worktree"),
                    os("-z"),
                    os("--stdin"),
                ],
                &list,
            );
        } else if rng.one_in(3)
            && let Some(gitlink) = entries.iter().find(|entry| entry.mode == "160000")
        {
            set_index_mode(&top.join(".git/index"), &gitlink.path, 0o160_755);
        }
        entries
    }

    /// The records of a spill.
    fn records_of(spilled: &Spilled) -> Vec<Vec<u8>> {
        let mut records = spilled.records().unwrap();
        let mut all = Vec::new();
        while let Some(record) = records.next_record().unwrap() {
            all.push(record.to_vec());
        }
        all
    }

    /// The facts the stream readers give for the generated repository of `seed`, beside those
    /// of the whole reads, and the number of index entries; panics naming the seed and the fact
    /// that differs.
    #[expect(
        clippy::too_many_lines,
        reason = "one case: each fact read by the stream and by the reference, and compared, in order"
    )]
    fn same_facts(dir: &Scratch, seed: u64, kinds: &mut Kinds) -> usize {
        let top = dir.join(format!("case-{seed}"));
        let entries = generated(&top, seed, kinds);
        let options = options();
        let deadline = deadline_after(std::time::Duration::from_secs(60));
        let inside = Runner {
            options: &options,
            cwd: top.clone(),
            deadline,
            config_env: Vec::new(),
            scope: AllowanceScope::new(),
        };
        // the gitlinks
        let look = SubmoduleLook {
            options: &options,
            deadline,
            left: SUBMODULES_CAP,
            scope: AllowanceScope::new(),
        };
        let stream = look.gitlinks(&top);
        let whole = gitlinks_whole(&options, &top, deadline);
        assert_eq!(
            stream,
            whole,
            "seed {seed}: the gitlinks differ ({} entries)",
            entries.len()
        );
        // the index's paths and the skip-worktree mark
        let spills = dir.join(format!("spill-{seed}"));
        std::fs::create_dir(&spills).unwrap();
        let whole = indexed_paths_whole(&inside);
        let stream = indexed_paths(&inside, Some(Spill::new(&spills, "indexed").unwrap()));
        let indexed = match (&stream, &whole) {
            (Err(JudgePatchError::SkipWorktree), Err(JudgePatchError::SkipWorktree)) => {
                // (counted from the pair of answers compared, not from the mark asked for:
                // Astra's L2 of lane LIST)
                kinds.skip_worktree += 1;
                None
            }
            (Ok(Some(spilled)), Ok(paths)) => {
                assert!(
                    records_of(spilled) == *paths,
                    "seed {seed}: the index's paths differ ({} paths whole)",
                    paths.len()
                );
                Some(paths.clone())
            }
            (stream, whole) => panic!(
                "seed {seed}: the skip-worktree answers differ: {} beside {}",
                stream.is_ok(),
                whole.is_ok()
            ),
        };
        // the staged entries, and the intent-to-add filter on every other path
        let listing = inside
            .run(
                "git ls-files",
                &[os("ls-files"), os("--stage"), os("-z")],
                &[0],
                INDEX_LISTING_CAP,
            )
            .unwrap();
        // (a gitlink of mode 160755 counted from the listing the readers compared)
        kinds.odd_mode += usize::from(
            listing
                .split(|byte| *byte == 0)
                .any(|record| record.starts_with(b"160755 ")),
        );
        let intended: BTreeSet<&[u8]> = entries
            .iter()
            .step_by(2)
            .map(|entry| entry.path.as_slice())
            .collect();
        let (unmerged, kept) = staged_entries_whole(&listing, &intended);
        kinds.unmerged += usize::from(unmerged);
        let stream = inside
            .listing_within(
                "git ls-files",
                &[os("ls-files"), os("--stage"), os("-z")],
                Entries {
                    spill: Spill::new(&spills, "entries").unwrap(),
                    unmerged: false,
                    unformed: false,
                },
                INDEX_RECORD_MOST,
            )
            .unwrap();
        // (a gitlink of mode 160755 is in Git's form: `index_record` reads any mode)
        let stream = stream.unwrap();
        assert!(!stream.unformed, "seed {seed}: an entry read as unformed");
        assert_eq!(
            stream.unmerged,
            unmerged,
            "seed {seed}: the unmerged answers differ ({} entries)",
            entries.len()
        );
        let all = stream.spill.done().unwrap();
        let filtered =
            without_intended(&all, &intended, Spill::new(&spills, "filtered").unwrap()).unwrap();
        let mut bytes = Vec::new();
        filtered.file().unwrap().rewind().unwrap();
        filtered.file().unwrap().read_to_end(&mut bytes).unwrap();
        assert!(
            bytes == kept,
            "seed {seed}: the staged entries differ ({} bytes whole, {} streamed)",
            kept.len(),
            bytes.len()
        );
        let Some(indexed) = indexed else {
            return entries.len();
        };
        // the nested repositories and the paths `git add --all` leaves out, after the hooks' own
        // staging in a scratch repository
        let from = source(
            &top,
            "HEAD",
            &options,
            deadline,
            &AllowanceScope::new(),
            Some(&spills),
        )
        .unwrap();
        let work = dir.join(format!("work-{seed}"));
        std::fs::create_dir(&work).unwrap();
        let repository = empty_repository(
            &from.store,
            &work,
            &options,
            deadline,
            &AllowanceScope::new(),
        )
        .unwrap();
        let staging = Runner {
            options: &options,
            cwd: from.root.clone(),
            deadline,
            config_env: staging_env(&from, &repository).unwrap(),
            scope: AllowanceScope::new(),
        };
        staging
            .run(
                "git read-tree",
                &[os("read-tree"), OsStr::new(&from.base)],
                &[0],
                4096,
            )
            .unwrap();
        let others = staging
            .run(
                "git ls-files",
                &[
                    os("ls-files"),
                    os("--others"),
                    os("--exclude-standard"),
                    os("-z"),
                ],
                &[0],
                INDEX_LISTING_CAP,
            )
            .unwrap();
        let nested = leave_nested_out(&staging, &repository, from.indexed.as_ref().unwrap())
            .unwrap()
            .into_iter()
            .map(|path| {
                use std::os::unix::ffi::OsStrExt as _;
                path.as_os_str().as_bytes().to_vec()
            })
            .collect::<Vec<_>>();
        kinds.left_nested += usize::from(!nested.is_empty());
        assert!(
            nested == nested_whole(&others, &indexed),
            "seed {seed}: the nested repositories differ ({} found)",
            nested.len()
        );
        staging
            .run(
                "git add",
                &[os("add"), os("--all"), os("--"), os(".")],
                &[0],
                64 * 1024,
            )
            .unwrap();
        let staged = staging
            .run(
                "git ls-files",
                &[os("ls-files"), os("-z")],
                &[0],
                INDEX_LISTING_CAP,
            )
            .unwrap();
        let keep = LeftOut::new(
            from.root.clone(),
            from.indexed.as_ref().unwrap(),
            Spill::new(&spills, "left-out").unwrap(),
        )
        .unwrap();
        let mut keep = staging
            .listing_within(
                "git ls-files",
                &[os("ls-files"), os("-z")],
                keep,
                INDEX_RECORD_MOST,
            )
            .unwrap()
            .unwrap();
        keep.pass_below(None).unwrap();
        let found = keep.found;
        let streamed = records_of(&keep.out.done().unwrap());
        let whole = left_out_whole(&from.root, &indexed, &staged);
        kinds.left_out += usize::from(!whole.is_empty());
        assert!(
            streamed == whole && found == whole.len(),
            "seed {seed}: the paths left out differ ({} whole, {} streamed)",
            whole.len(),
            streamed.len()
        );
        entries.len()
    }

    /// Property 3 of the lane: on 48 generated repositories the stream readers give the facts
    /// the whole reads gave (the gitlinks, the skip-worktree mark, the index's paths, the staged
    /// entries and the unmerged mark, the intent-to-add filter, the nested repositories, the
    /// paths `git add --all` leaves out).
    #[test]
    fn the_streamed_listings_give_the_facts_the_whole_reads_gave() {
        let dir = Scratch::new("list-differential");
        let mut entries = 0;
        let mut kinds = Kinds::default();
        for seed in 1..=48 {
            entries += same_facts(&dir, seed, &mut kinds);
        }
        // (the cases are not empty, and each kind is among them: a generator that made nothing
        // of a kind would hold nothing of it)
        assert!(entries > 48 * 8, "{entries} entries in all");
        let Kinds {
            skip_worktree,
            unmerged,
            odd_mode,
            nested,
            left_nested,
            left_out,
        } = kinds;
        assert!(
            [
                skip_worktree,
                unmerged,
                odd_mode,
                nested,
                left_nested,
                left_out
            ]
            .iter()
            .all(|count| *count > 0),
            "kinds: skip-worktree {skip_worktree}, unmerged {unmerged}, 160755 {odd_mode}, nested in the index {nested}, nested left out {left_nested}, paths left out {left_out}"
        );
    }

    /// The merge leaves nothing out on input it cannot trust: a staged record before the one
    /// ahead of it, and an index listing out of order, are errors that name the order.
    #[test]
    fn a_listing_out_of_order_is_an_error_never_a_dropped_path() {
        let dir = Scratch::new("list-order");
        let mut indexed = Spill::new(dir.path(), "indexed").unwrap();
        for path in [b"a".as_slice(), b"b", b"c"] {
            indexed.push(path).unwrap();
        }
        let indexed = indexed.done().unwrap();
        // (control: in order, `b` is staged, `a` and `c` are left out where they exist)
        std::fs::write(dir.join("a"), "").unwrap();
        std::fs::write(dir.join("c"), "").unwrap();
        let mut keep = LeftOut::new(
            dir.path().to_path_buf(),
            &indexed,
            Spill::new(dir.path(), "out").unwrap(),
        )
        .unwrap();
        keep.raw(b"b").unwrap();
        keep.pass_below(None).unwrap();
        assert_eq!(
            records_of(&keep.out.done().unwrap()),
            [b"a".to_vec(), b"c".to_vec()],
            "(control)"
        );
        let mut keep = LeftOut::new(
            dir.path().to_path_buf(),
            &indexed,
            Spill::new(dir.path(), "out-2").unwrap(),
        )
        .unwrap();
        keep.raw(b"c").unwrap();
        assert_eq!(
            keep.raw(b"b"),
            Err(ListingStop::Order),
            "a staged record out of order was taken"
        );
        let mut keep = Indexed {
            skip_worktree: false,
            unformed: false,
            unordered: false,
            last: Vec::new(),
            spill: None,
        };
        keep.raw(b"H b").unwrap();
        keep.raw(b"H a").unwrap();
        assert!(keep.unordered, "an index listing out of order was taken");
        let words = listing_stopped(
            "git ls-files",
            "git ls-files",
            ListingStop::Order,
            "",
            &options(),
        )
        .to_string();
        assert!(
            words.contains("out of the order Git writes them in"),
            "{words}"
        );
    }

    /// The `-t` listing: a skip-worktree record answers before a record not in the listing's
    /// form, wherever each stands, and such a record alone is an error in the gitlinks'
    /// listing's words.
    #[test]
    fn a_skip_worktree_mark_answers_before_a_record_not_in_the_listings_form() {
        for records in [
            [b"S a".as_slice(), b"H x//y"],
            [b"H x//y", b"S a"],
            [b"H x/../y", b"S a"],
            [b"Q a", b"S b"],
        ] {
            let mut keep = Indexed {
                skip_worktree: false,
                unformed: false,
                unordered: false,
                last: Vec::new(),
                spill: None,
            };
            for record in records {
                keep.raw(record).unwrap();
            }
            assert!(
                keep.skip_worktree && keep.unformed == (records[0] != b"S a"),
                "a skip-worktree mark did not answer first ({} records)",
                records.len()
            );
        }
        let mut keep = Indexed {
            skip_worktree: false,
            unformed: false,
            unordered: false,
            last: Vec::new(),
            spill: None,
        };
        keep.raw(b"H x//y").unwrap();
        assert!(keep.unformed && !keep.skip_worktree);
        let words = listing_stopped(
            "git ls-files",
            "git ls-files",
            ListingStop::Form,
            "",
            &options(),
        )
        .to_string();
        assert!(
            words.ends_with("git ls-files listed a record that is not in the form Git writes"),
            "{words}"
        );
    }

    /// A spill: made exclusively (a link at its name is not followed and is left as it is),
    /// mode 0600, its name gone at once; past its bound it stops the listing, and a write that
    /// fails stops it too, never a cut listing passed on.
    #[test]
    fn a_spill_has_no_name_is_the_users_alone_and_is_never_passed_on_cut() {
        use std::os::unix::fs::{MetadataExt as _, symlink};
        let dir = Scratch::new("list-spill");
        let mut spill = Spill::new(dir.path(), "s").unwrap();
        assert!(
            std::fs::read_dir(dir.path()).unwrap().next().is_none(),
            "a spill kept its name"
        );
        assert_eq!(
            spill.out.get_ref().metadata().unwrap().mode() & 0o777,
            0o600
        );
        spill.push(b"one").unwrap();
        spill.push(b"two").unwrap();
        assert_eq!(
            records_of(&spill.done().unwrap()),
            [b"one".to_vec(), b"two".to_vec()]
        );
        // a link at the name: refused, and what it leads to is not made or written
        symlink(dir.join("target"), dir.join("l")).unwrap();
        assert!(Spill::new(dir.path(), "l").is_err(), "a link was followed");
        assert!(!dir.join("target").exists(), "a link's target was made");
        // the bound: a record past it stops the listing in the bound's words
        let mut small = Spill::within(dir.path(), "small", 8).unwrap();
        small.push(b"1234").unwrap();
        assert_eq!(
            small.push(b"1234"),
            Err(ListingStop::Kept),
            "a record past the spill's bound was taken"
        );
        let words = listing_stopped(
            "git ls-files",
            "git ls-files",
            ListingStop::Kept,
            "`git ls-files -t` lists more than 1 GiB of paths, the most a hook writes of a listing",
            &options(),
        )
        .to_string();
        assert!(
            words.contains("the repository is too large for the hooks' Git reading"),
            "{words}"
        );
        // a write that fails (a file opened for reading only): at the write or when it is
        // flushed, never a spill taken as whole
        std::fs::write(dir.join("ro"), "").unwrap();
        let mut failing = Spill::of(std::fs::File::open(dir.join("ro")).unwrap(), SPILL_MOST);
        let pushed = failing.push(b"short");
        assert!(
            pushed == Err(ListingStop::Spill) || failing.done().is_err(),
            "a write that failed was taken"
        );
        let mut failing = Spill::of(std::fs::File::open(dir.join("ro")).unwrap(), SPILL_MOST);
        assert_eq!(
            failing.push(&vec![b'x'; 128 * 1024]),
            Err(ListingStop::Spill),
            "a long write that failed was taken"
        );
    }

    /// The gitlinks' listing keeps every gitlink, checked out or not (the 256 counts the
    /// checked-out ones as they are looked into), each path once; and a listing cut by the
    /// deadline is Git's timeout, as before.
    #[test]
    fn every_gitlink_is_kept_once_and_a_listing_cut_by_the_deadline_is_a_timeout() {
        let dir = Scratch::new("list-gitlinks");
        let top = dir.join("r");
        std::fs::create_dir(&top).unwrap();
        git(&top, &[os("init"), os("-q")], b"");
        std::fs::write(top.join("a"), "a\n").unwrap();
        git(&top, &[os("add"), os("a")], b"");
        git(&top, &[os("commit"), os("-qm"), os("a")], b"");
        let head = String::from_utf8(git(&top, &[os("rev-parse"), os("HEAD")], b"")).unwrap();
        let mut info = Vec::new();
        for n in 0..300 {
            info.extend_from_slice(format!("160000 {} 0\tsub{n:04}\0", head.trim()).as_bytes());
        }
        // an unmerged gitlink: its stages once
        for stage in 1..=3 {
            info.extend_from_slice(format!("160000 {} {stage}\tzz\0", head.trim()).as_bytes());
        }
        git(
            &top,
            &[os("update-index"), os("-z"), os("--index-info")],
            &info,
        );
        let options = options();
        let look = SubmoduleLook {
            options: &options,
            deadline: deadline_after(std::time::Duration::from_secs(60)),
            left: SUBMODULES_CAP,
            scope: AllowanceScope::new(),
        };
        let found = look
            .gitlinks(&top)
            .expect("300 gitlinks not checked out were refused");
        assert_eq!(found.len(), 301, "{} gitlinks kept", found.len());
        assert_eq!(found.last().map(Vec::as_slice), Some(b"zz".as_slice()));
        assert_eq!(
            dirty_submodules(&top, &options).unwrap(),
            Vec::<String>::new(),
            "300 gitlinks not checked out were refused or found dirty"
        );
        assert!(has_gitlinks(&top, &options).unwrap());
        // the cut made certain: a Git that sleeps before it runs, so it cannot have listed
        // everything when the deadline is first looked at (the Claude reviewer's finding 1)
        let sleeping = OsString::from(dir.join("sleeping-git"));
        made_program(
            Path::new(&sleeping),
            "#!/bin/sh\nsleep 2\nexec git \"$@\"\n",
        );
        let slow = GitAcquireOptions {
            git_program: sleeping,
            ..options.clone()
        };
        let control = SubmoduleLook {
            options: &slow,
            deadline: deadline_after(std::time::Duration::from_secs(60)),
            left: SUBMODULES_CAP,
            scope: AllowanceScope::new(),
        };
        assert_eq!(
            control.gitlinks(&top).map(|found| found.len()),
            Ok(301),
            "(control) the sleeping Git did not list the gitlinks"
        );
        let cut = SubmoduleLook {
            options: &slow,
            deadline: deadline_after(std::time::Duration::from_millis(200)),
            left: SUBMODULES_CAP,
            scope: AllowanceScope::new(),
        };
        assert!(
            matches!(cut.gitlinks(&top), Err(GitAcquireError::TimedOut { .. })),
            "a listing cut by the deadline was not a timeout"
        );
    }

    /// A program at `path` with the text `body`, written by a child process: a file this process
    /// had open for writing can still be busy when another test thread forks (ETXTBSY).
    #[expect(
        clippy::disallowed_methods,
        reason = "test: writes a stand-in program through a child process"
    )]
    fn made_program(path: &Path, body: &str) {
        let status = std::process::Command::new("sh")
            .args([
                "-c",
                "printf '%s' \"$1\" > \"$2\" && chmod 755 \"$2\"",
                "sh",
                body,
            ])
            .arg(path)
            .status()
            .unwrap();
        assert!(status.success(), "the program was not made");
    }
}

#[cfg(test)]
#[cfg(unix)]
mod own_tree_look_tests {
    //! Lane HOOKS-2, place 10 (register KI-401's investigation): the session's own working tree
    //! whose `.git` cannot be looked at. Before, `exists()` made every failure "not there" and the
    //! tree's `HEAD` reflog was passed over with no word. These run the real Git on a real
    //! repository; only the look at each tree's directory and `.git` is given each failure (no
    //! real file system condition makes that look fail while Git itself still works: the lane's
    //! measurement A to E).
    use super::*;
    use deep_diff_forge_testkit::Scratch;
    use std::path::PathBuf;

    /// EACCES, ENOTDIR, EIO, ELOOP, ENAMETOOLONG: each with the number this system gives it.
    #[cfg(target_os = "linux")]
    const ERRNOS: [(&str, i32); 5] = [
        ("EACCES", 13),
        ("ENOTDIR", 20),
        ("EIO", 5),
        ("ELOOP", 40),
        ("ENAMETOOLONG", 36),
    ];
    #[cfg(not(target_os = "linux"))]
    const ERRNOS: [(&str, i32); 5] = [
        ("EACCES", 13),
        ("ENOTDIR", 20),
        ("EIO", 5),
        ("ELOOP", 62),
        ("ENAMETOOLONG", 63),
    ];

    #[expect(
        clippy::disallowed_methods,
        reason = "test: builds a real repository with Git"
    )]
    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t.invalid"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn options() -> GitAcquireOptions {
        GitAcquireOptions {
            env: vec![
                ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
                ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
            ],
            ..GitAcquireOptions::default()
        }
    }

    /// A commit in `tree` that only its `HEAD` reflog names: committed, then the branch put back.
    fn only_in_reflog(tree: &Path, name: &str) -> String {
        std::fs::write(tree.join(name), name).unwrap();
        git(tree, &["add", name]);
        git(tree, &["commit", "-qm", name]);
        let id = git(tree, &["rev-parse", "HEAD"]);
        git(tree, &["reset", "-q", "--hard", "HEAD~1"]);
        id
    }

    /// The main tree with a reflog-only commit `mine`; a linked tree `other` with a reflog-only
    /// commit of its own; a tag on a third commit. Returns the main tree, the other tree and the
    /// three ids.
    fn project(dir: &Scratch) -> (PathBuf, PathBuf, [String; 3]) {
        let top = dir.path().join("repo");
        std::fs::create_dir(&top).unwrap();
        git(&top, &["init", "-q"]);
        std::fs::write(top.join("a"), "a").unwrap();
        git(&top, &["add", "a"]);
        git(&top, &["commit", "-qm", "base"]);
        git(&top, &["commit", "-q", "--allow-empty", "-m", "tagged"]);
        let tagged = git(&top, &["rev-parse", "HEAD"]);
        git(&top, &["tag", "t"]);
        git(&top, &["reset", "-q", "--hard", "HEAD~1"]);
        let other = dir.path().join("other");
        git(
            &top,
            &["worktree", "add", "-q", "--detach", other.to_str().unwrap()],
        );
        let theirs = only_in_reflog(&other, "o");
        let mine = only_in_reflog(&top, "m");
        let top = std::fs::canonicalize(top).unwrap();
        let other = std::fs::canonicalize(other).unwrap();
        (top, other, [mine, theirs, tagged])
    }

    /// The real look, except that `failing` fails with `error()`.
    fn failing_at(
        failing: PathBuf,
        error: impl Fn() -> std::io::Error,
    ) -> impl Fn(&Path) -> std::io::Result<bool> {
        move |path: &Path| {
            if path == failing {
                Err(error())
            } else {
                look_at(path)
            }
        }
    }

    /// The control: with the real look every source is read, the session's own reflog included,
    /// and nothing is said.
    #[test]
    fn with_the_real_look_every_reflog_is_read() {
        let dir = Scratch::new("own-tree-look-control");
        let (top, _, [mine, theirs, tagged]) = project(&dir);
        let (ids, unseen) = named_commits_looked(&top, Named::Own, &options(), &look_at).unwrap();
        for id in [&mine, &theirs, &tagged] {
            assert!(ids.contains(id), "{id} not found: {ids:?}");
        }
        assert_eq!(unseen, None);
    }

    /// Each failure of the look at the session's own `.git` (five system errors, one with no
    /// number, and "not there"): the cause is given, in the system's words and bounded; the
    /// commit only the own reflog names is not among the ids; every other source still is (the
    /// other tree's reflog, the tag). The same failure at the own tree's directory: the same.
    #[test]
    fn a_look_at_the_own_tree_that_fails_is_given_as_a_cause_and_nothing_else_is_lost() {
        let dir = Scratch::new("own-tree-look-fails");
        let (top, _, [mine, theirs, tagged]) = project(&dir);
        let mut errors: Vec<(String, Box<dyn Fn() -> std::io::Error>)> = ERRNOS
            .iter()
            .map(|(name, code)| {
                let code = *code;
                (
                    (*name).to_owned(),
                    Box::new(move || std::io::Error::from_raw_os_error(code))
                        as Box<dyn Fn() -> std::io::Error>,
                )
            })
            .collect();
        errors.push((
            "no errno".to_owned(),
            Box::new(|| std::io::Error::other("a failure with no number")),
        ));
        errors.push((
            "not there".to_owned(),
            Box::new(|| std::io::Error::from(std::io::ErrorKind::NotFound)),
        ));
        for (name, error) in &errors {
            for at in [top.join(".git"), top.clone()] {
                let look = failing_at(at.clone(), error);
                let (ids, unseen) =
                    named_commits_looked(&top, Named::Own, &options(), &look).unwrap();
                let cause = unseen.unwrap_or_else(|| panic!("{name} at {at:?}: no cause given"));
                assert!(
                    cause.len() < 300 && !cause.contains('\n'),
                    "{name}: the cause is not bounded: {cause:?}"
                );
                let what = if at == top {
                    "its directory"
                } else {
                    "its `.git`"
                };
                assert!(cause.starts_with(what), "{name}: {cause:?}");
                if name == "not there" {
                    assert!(cause.ends_with("is not there"), "{name}: {cause:?}");
                } else {
                    assert!(cause.contains(&error().to_string()), "{name}: {cause:?}");
                }
                assert!(!ids.contains(&mine), "{name}: the unseen reflog was read");
                for id in [&theirs, &tagged] {
                    assert!(ids.contains(id), "{name}: {id} of another source lost");
                }
            }
        }
    }

    /// Another tree that is not there keeps its treatment ("gone": not usable, its reflog not
    /// read) and is no cause of the session's own tree; one whose look fails for another cause
    /// is not usable either, its cause kept with it.
    #[test]
    fn another_tree_not_there_is_gone_as_before_and_no_cause_of_the_own_tree() {
        let dir = Scratch::new("own-tree-look-other");
        let (top, other, [mine, theirs, tagged]) = project(&dir);
        let gone = failing_at(other.join(".git"), || {
            std::io::Error::from(std::io::ErrorKind::NotFound)
        });
        let (ids, unseen) = named_commits_looked(&top, Named::Own, &options(), &gone).unwrap();
        assert_eq!(unseen, None);
        assert!(ids.contains(&mine) && ids.contains(&tagged) && !ids.contains(&theirs));
        let trees = worktrees_looked(&top, &options(), &gone, &AllowanceScope::new()).unwrap();
        let listed = trees.iter().find(|tree| tree.path == other).unwrap();
        assert!(!listed.usable);
        assert_eq!(listed.unseen.as_deref(), Some("its `.git` is not there"));
        let denied = failing_at(other.join(".git"), || std::io::Error::from_raw_os_error(13));
        let trees = worktrees_looked(&top, &options(), &denied, &AllowanceScope::new()).unwrap();
        let listed = trees.iter().find(|tree| tree.path == other).unwrap();
        assert!(!listed.usable);
        assert!(
            listed
                .unseen
                .as_deref()
                .is_some_and(|cause| cause.starts_with("its `.git` could not be looked at: ")),
            "{listed:?}"
        );
    }
}

/// Lane CARRY of 0.11.3, D1 members 5 and 6 (Vesper's answer 0, section 4): each of the five
/// streamed `git ls-files` callers, started by itself under a Git whose version is not admitted
/// and that no earlier command of the request asked ("do not let one shared earlier admission make
/// the five tests vacuous"), falls on [`GitAcquireError::GitNotAdmitted`] by its own call: each
/// caller is a function whose first Git start is its listing ([`indexed_paths`],
/// [`leave_nested_out`], [`untracked_listing`], [`left_out_listing`], [`staged_entries`]), each
/// stand-in is a new program (no decision kept for it), and each stand-in records that it was
/// asked its version and nothing else. The controls: the same five callers answer from a real
/// repository with the real Git. LIST's members in `listing_stream_tests` hold the streams'
/// bounds and their agreement with the whole reads.
#[cfg(test)]
#[cfg(unix)]
mod listing_admission_tests {
    use super::*;
    use deep_diff_forge_testkit::Scratch;
    use std::path::PathBuf;

    const ISOLATE: [(&str, &str); 2] = [
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ];

    /// The five callers, by name, in the order [`caller`] takes them.
    const FIVE: [&str; 5] = [
        "indexed_paths",
        "leave_nested_out",
        "untracked_listing (unreadable_paths)",
        "left_out_listing (working_tree)",
        "staged_entries (staged_patch)",
    ];

    /// A stand-in Git, a new program, that records each call's arguments in `calls`, says Git
    /// 2.54.1 (not admitted) to `git version` and nothing to any other call.
    #[expect(
        clippy::disallowed_methods,
        reason = "test: writes a stand-in Git through a child process"
    )]
    fn unadmitted(name: &str) -> (Scratch, GitAcquireOptions) {
        let dir = Scratch::new(&format!("carry-unadmitted-{name}"));
        let body = format!(
            "o='{}'\nprintf '%s\\n' \"$*\" >> \"$o/calls\"\nfor a in \"$@\"; do case $a in version) echo 'git version 2.54.1'; exit 0;; esac; done\nexit 0\n",
            dir.path().display()
        );
        let program = dir.join("git");
        let made = std::process::Command::new("sh")
            .args([
                "-c",
                "printf '#!/bin/sh\\n%s' \"$1\" > \"$2\" && chmod 755 \"$2\"",
                "sh",
                &body,
            ])
            .arg(&program)
            .status()
            .unwrap();
        assert!(made.success(), "the stand-in Git was not written");
        let options = GitAcquireOptions {
            git_program: program.into_os_string(),
            ..GitAcquireOptions::default()
        };
        (dir, options)
    }

    /// A repository with a commit, a tracked change and an untracked file, made with the real Git.
    #[expect(
        clippy::disallowed_methods,
        reason = "test: builds a real repository with Git"
    )]
    fn repository(dir: &Path) -> PathBuf {
        let top = dir.join("repo");
        std::fs::create_dir(&top).unwrap();
        std::fs::write(top.join("a.rs"), "fn a() {}\n").unwrap();
        for args in [
            &["init", "-q"][..],
            &["add", "a.rs"],
            &["commit", "-q", "-m", "first"],
        ] {
            let out = std::process::Command::new("git")
                .current_dir(&top)
                .envs(ISOLATE)
                .args([
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t.invalid",
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "init.defaultBranch=main",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}");
        }
        std::fs::write(top.join("a.rs"), "fn a() {}\nfn b() {}\n").unwrap();
        std::fs::write(top.join("u.rs"), "fn u() {}\n").unwrap();
        top
    }

    /// Caller `n` of [`FIVE`] in `top`, its spills in `scratch`: `Ok` where it answered.
    #[expect(
        clippy::panic_in_result_fn,
        clippy::unwrap_in_result,
        reason = "a test helper: a failure that is not Git's, or a spill that cannot be made, fails the member"
    )]
    fn caller(
        n: usize,
        options: &GitAcquireOptions,
        top: &Path,
        scratch: &Path,
    ) -> Result<(), GitAcquireError> {
        let runner = Runner {
            options,
            cwd: top.to_path_buf(),
            deadline: deadline_after(options.time_limit),
            config_env: Vec::new(),
            scope: AllowanceScope::new(),
        };
        let failed = |error: JudgePatchError| match error {
            JudgePatchError::Failed(error) => error,
            other => panic!("{}: not a Git failure: {other:?}", FIVE[n]),
        };
        let indexed = || {
            Spill::new(scratch, &format!("indexed-{n}"))
                .unwrap()
                .done()
                .unwrap()
        };
        match n {
            0 => indexed_paths(&runner, None).map(drop).map_err(failed),
            1 => leave_nested_out(&runner, &scratch.join("unused"), &indexed()).map(drop),
            2 => untracked_listing(&runner, scratch).map(drop),
            3 => {
                let keep = LeftOut::new(
                    top.to_path_buf(),
                    &indexed(),
                    Spill::new(scratch, "left-out").unwrap(),
                )
                .unwrap();
                left_out_listing(&runner, keep).map(drop)
            }
            _ => staged_entries(&runner, scratch).map(drop).map_err(failed),
        }
    }

    /// Member 5.
    #[test]
    fn each_streamed_ls_files_caller_falls_on_an_unadmitted_git_by_its_own_call() {
        for (n, name) in FIVE.iter().enumerate() {
            let (dir, options) = unadmitted(&format!("own-{n}"));
            let top = repository(dir.path());
            let answer = caller(n, &options, &top, dir.path());
            assert!(
                matches!(answer, Err(GitAcquireError::GitNotAdmitted(_))),
                "{name}: {answer:?}"
            );
            let calls = std::fs::read_to_string(dir.join("calls")).unwrap_or_default();
            assert_eq!(
                calls.lines().count(),
                1,
                "{name}: the stand-in was not asked its version alone: {calls}"
            );
            assert!(
                calls.contains(" version") && !calls.contains("ls-files"),
                "{name}: {calls}"
            );
        }
    }

    /// Member 6, the green controls: each caller answers under the real (admitted) Git.
    #[test]
    fn each_streamed_ls_files_caller_answers_under_an_admitted_git() {
        let dir = Scratch::new("carry-admitted-five");
        let top = repository(dir.path());
        let options = GitAcquireOptions {
            env: ISOLATE
                .iter()
                .map(|(k, v)| (OsString::from(k), OsString::from(v)))
                .collect(),
            ..GitAcquireOptions::default()
        };
        for (n, name) in FIVE.iter().enumerate() {
            let spills = dir.join(format!("spills-{n}"));
            std::fs::create_dir(&spills).unwrap();
            let answer = caller(n, &options, &top, &spills);
            assert!(answer.is_ok(), "{name}: {answer:?}");
        }
    }
}
