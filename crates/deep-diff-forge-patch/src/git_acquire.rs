// DDF integration: R02, R03, R07. Native structured Git acquisition: run Git with a fixed argv (no shell), bind the selection to resolved object IDs, capture untracked files without staging them, and keep the exact patch bytes authoritative.
// Design/status: docs/RECOMMENDATION_INTEGRATION.md#patch-truth
// Module index: docs/RECOMMENDATION_INTEGRATION.md#patch-truth
//! Structured Git acquisition port.
//!
//! Every Git invocation is a fixed argument vector (never a shell string) with
//! the hardening prefix
//! `git --no-optional-locks -c core.quotePath=false -c core.hooksPath=/dev/null
//! -c diff.external= -c core.fsmonitor=false`. The diff itself is
//! `diff --no-ext-diff --no-color --raw -z --patch --binary --full-index
//! --no-abbrev --no-textconv --src-prefix=a/ --dst-prefix=b/ --no-relative
//! --submodule=short --ignore-submodules=dirty <selection> --`; the extra flags
//! pin what user or repository configuration could otherwise change (abbreviated raw IDs, `diff.noprefix`,
//! `diff.mnemonicPrefix`, `diff.relative`, textconv output that would not apply,
//! `diff.submodule=log` blocks without a `diff --git` header). `--ignore-submodules=dirty`
//! compares only the commit each submodule records, whatever configuration says to ignore, and
//! never runs Git inside a submodule: that Git would read the submodule's own configuration and
//! attributes and run its filters. A submodule's uncommitted changes are therefore not captured
//! (the superproject never stores them).
//!
//! # Changes Git gives as binary
//!
//! The repository decides which files Git calls binary (`-diff` in any attributes file Git
//! reads, a driver with `binary = true`, or a NUL byte), so every change Git gives as binary is
//! read once more with `--text` and kept as text when it is the same change and DDF can read it
//! ([`read_binary_again`], S3.20). Attributes keep their other effects (line endings).
//!
//! # Untracked files
//!
//! With [`GitAcquireOptions::include_untracked`], untracked non-ignored files
//! are listed with `git ls-files --others --exclude-standard -z` and each is
//! diffed with `git diff --no-index … -- /dev/null <path>` (same flags). That
//! command reads the file directly and never writes the index or object
//! database (no `git add -N`). The `git diff` of the tracked working tree can: Git refreshes the
//! timestamp cache of the index when a tracked file's time changed and its content did not, as a
//! plain `git diff` does ([`deep_diff_forge_core::git::ARGS`] says why that is not turned off).
//! Untracked entries Git lists as directories (nested repositories, shown with
//! a trailing `/`) cannot be diffed as a file and are reported in
//! [`GitAcquisition::omitted_untracked`] instead of being silently dropped.
//!
//! # Direct file pairs
//!
//! [`diff_files`] compares two regular files with `git diff --no-index` and returns
//! Git's patch bytes unchanged. Git runs from `/` on the canonical paths, so no
//! repository around the files is discovered and none of its configuration or
//! attributes apply: a reviewed checkout's own clean filter used to run when Git was
//! started inside it. `core.attributesFile=/dev/null`, `GIT_ATTR_NOSYSTEM=1` and
//! `core.autocrlf=false` also turn off the user's and the system's attributes and
//! end-of-line conversion, so Git diffs the bytes on disk. Symbolic links,
//! directories and special files are refused before Git runs, and so are inputs
//! whose sizes together exceed the byte budget.
//!
//! # Environment
//!
//! Repository-redirecting variables (`GIT_DIR`, `GIT_WORK_TREE`,
//! `GIT_INDEX_FILE`, …) and diff-shaping ones (`GIT_EXTERNAL_DIFF`,
//! `GIT_DIFF_OPTS`) are removed so the named repository is the one read. `GIT_ATTR_NOSYSTEM=1`
//! is set on every call (`deep_diff_forge_core::git::ENV_SET`, since 0.11.2), so Git does not
//! read its implicit system attributes file; an inherited value of it is replaced (a caller's
//! own [`GitAcquireOptions::env`] is applied after it). An attributes file that configuration
//! names with `core.attributesFile` is still read (`SECURITY.md`: limit L2a states it for the
//! repository's configuration; the same holds for the user's and the system's).
//!
//! More generally, `GitAcquireOptions::env` is library-caller authority: it is applied after
//! the shared removal set and can restore any removed variable except `GIT_CONFIG_PARAMETERS`,
//! which the runner removes again last. DDF's product call sites use that authority only for
//! product-computed repository pins and fixed isolation; the product's environment-removal
//! claim does not constrain an arbitrary caller of the published patch library.
//!
//! # Configuration trust
//!
//! A content filter (`filter.<name>.clean`, `smudge`, `process`) defined in the
//! repository's own configuration (`local` or `worktree` scope, with their
//! includes) is turned off, byte for byte by name: the repository chooses which
//! files a filter gets, and must not also choose the program. A filter from a
//! protected scope (`global`, `system`, `command`: `-c` and the caller's
//! `GIT_CONFIG_COUNT`/`KEY`/`VALUE`, which DDF's own entries are numbered after),
//! such as Git LFS, is the user's own and runs, so the capture is what the
//! repository would store. Product call sites override fsmonitor, external diff,
//! textconv and transports. Static filesystem and configuration-hook definitions are
//! disabled or refused; `SECURITY.md` states the concurrent insert/remove race and
//! the unaudited-minor residual.

use crate::git_raw::{
    GitAcquireError, GitChange, GitChangeKind, GitChangeOrigin, GitPath, StructuredDiff,
};
use deep_diff_forge_core::DiffSuppression;
use deep_diff_forge_core::git::{
    HookScan, LISTING_CONFIG, LISTING_CONFIG_BUDGET, able_to_run_a_hook, hook_scan,
};
use deep_diff_forge_core::git_admission::Base;
use std::ffi::{OsStr, OsString};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// What to compare.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitSelection {
    /// Working tree (staged and unstaged changes) against `HEAD`; against the
    /// empty tree when `HEAD` is unborn.
    WorkingTree,
    /// Index (staged changes only) against `HEAD`.
    Staged,
    /// Commit `base` against commit `target` (`base..target`).
    Range {
        /// Revision on the old side.
        base: String,
        /// Revision on the new side.
        target: String,
    },
}

impl GitSelection {
    /// Parse a two-dot `A..B` range. Three-dot (merge-base) ranges, empty
    /// sides and option-like revisions are refused.
    ///
    /// # Errors
    /// [`GitAcquireError::InvalidSelection`].
    pub fn parse_range(spec: &str) -> Result<Self, GitAcquireError> {
        let invalid = |detail: &str| GitAcquireError::InvalidSelection {
            detail: detail.to_owned(),
        };
        if spec.contains("...") {
            return Err(invalid(
                "three-dot (merge-base) ranges are not supported; use A..B",
            ));
        }
        let (base, target) = spec
            .split_once("..")
            .ok_or_else(|| invalid("expected a two-dot range A..B"))?;
        if base.is_empty() || target.is_empty() {
            return Err(invalid("both sides of A..B must be named"));
        }
        if target.contains("..") {
            return Err(invalid("expected exactly one `..`"));
        }
        for side in [base, target] {
            if side.starts_with('-') || side.chars().any(char::is_control) {
                return Err(invalid(
                    "a revision may not start with `-` or contain control characters",
                ));
            }
        }
        Ok(Self::Range {
            base: base.to_owned(),
            target: target.to_owned(),
        })
    }

    /// Stable snake-case label.
    #[must_use]
    pub fn label(&self) -> &'static str {
        match self {
            Self::WorkingTree => "working_tree",
            Self::Staged => "staged",
            Self::Range { .. } => "range",
        }
    }
}

/// Acquisition options.
#[derive(Debug, Clone)]
pub struct GitAcquireOptions {
    /// Also capture untracked, non-ignored files as additions
    /// ([`GitSelection::WorkingTree`] only).
    pub include_untracked: bool,
    /// Maximum total patch/metadata bytes accepted from Git.
    pub byte_budget: usize,
    /// Git executable to run.
    pub git_program: OsString,
    /// Extra environment for every Git invocation (e.g. config isolation).
    pub env: Vec<(OsString, OsString)>,
    /// The most time the whole acquisition may take, every Git call included. A Git process
    /// still running at the deadline is killed and the acquisition fails with
    /// [`GitAcquireError::TimedOut`]: a stalled filesystem or a hung hook cannot hang the caller.
    pub time_limit: std::time::Duration,
    /// What of the caller's environment every Git call starts with (since lane HOOKS-ENV;
    /// [`GitEnvironment::Inherited`] by default, as before).
    pub environment: GitEnvironment,
    /// A test's seam (lane CFGHOOK of 0.11.2, Vesper's answer 2, item 1, member 6): called with the
    /// command's directory and arguments, for a Git command that can run a hook: before its
    /// admission and its listing ([`SeamAt::BeforeAdmission`]; ruling 6 of the lane, C1a: a
    /// definition present before the second reading, an unreadable listing before it and a refused
    /// Git at it), right after the configuration listing before it ([`SeamAt::BeforeCommand`]),
    /// and right after it, before the listing after it ([`SeamAt::AfterCommand`]). The product
    /// never sets it; only a caller in Rust can.
    #[doc(hidden)]
    pub seam: Option<fn(SeamAt, &Path, &[&OsStr])>,
}

/// What of the caller's environment a Git call starts with, before
/// [`deep_diff_forge_core::git::ENV_SET`], [`GitAcquireOptions::env`] and the call's own variables
/// are set on it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum GitEnvironment {
    /// The caller's environment less [`deep_diff_forge_core::git::ENV_REMOVED`] (`review_change`'s
    /// Git, the command line's, the daemon's).
    #[default]
    Inherited,
    /// A cleared environment with exactly these variables (the hooks' Git since lane HOOKS-ENV:
    /// [`deep_diff_forge_core::git::hooks_environment`]).
    Named(Vec<(OsString, OsString)>),
    /// No Git is started: every call fails with [`GitAcquireError::InvalidSelection`] and these
    /// words (the hooks, when the caller's `GIT_CONFIG_COUNT` set is not well formed).
    Refused(String),
}

/// Where [`GitAcquireOptions::seam`] is called.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeamAt {
    /// Before the admission and the listing of a Git command that can run a hook.
    BeforeAdmission,
    /// After the listing before a Git command that can run a hook, before that command starts.
    BeforeCommand,
    /// After that command ended, before the listing after it.
    AfterCommand,
}

/// The default [`GitAcquireOptions::time_limit`].
pub const DEFAULT_GIT_TIME_LIMIT: std::time::Duration = std::time::Duration::from_secs(120);

impl Default for GitAcquireOptions {
    fn default() -> Self {
        Self {
            include_untracked: false,
            byte_budget: crate::DEFAULT_BYTE_BUDGET,
            git_program: OsString::from("git"),
            env: Vec::new(),
            time_limit: DEFAULT_GIT_TIME_LIMIT,
            environment: GitEnvironment::Inherited,
            seam: None,
        }
    }
}

/// A structured acquisition: the authoritative patch, its paired records and
/// the resolved identity of what was compared.
#[derive(Debug, Clone)]
pub struct GitAcquisition {
    root: PathBuf,
    selection: GitSelection,
    base: String,
    target: Option<String>,
    diff: StructuredDiff,
    omitted_untracked: Vec<GitPath>,
}

impl GitAcquisition {
    /// Repository top-level directory Git reported.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }
    /// The selection that was acquired.
    #[must_use]
    pub fn selection(&self) -> &GitSelection {
        &self.selection
    }
    /// Resolved old-side object ID: a commit, or the empty tree for an unborn
    /// `HEAD`.
    #[must_use]
    pub fn base(&self) -> &str {
        &self.base
    }
    /// Resolved new-side commit for a range; `None` for the working tree/index.
    #[must_use]
    pub fn target(&self) -> Option<&str> {
        self.target.as_deref()
    }
    /// Paired records and authoritative patch bytes.
    #[must_use]
    pub fn diff(&self) -> &StructuredDiff {
        &self.diff
    }
    /// Untracked entries that could not be captured as a file (nested
    /// repositories); reported, never silently dropped.
    #[must_use]
    pub fn omitted_untracked(&self) -> &[GitPath] {
        &self.omitted_untracked
    }
}

/// Acquisition's own option on top of [`deep_diff_forge_core::git::ARGS`]: paths unquoted, so the
/// raw records keep their exact bytes.
const GLOBAL_ARGS: &[&str] = &["-c", "core.quotePath=false"];

const DIFF_ARGS: &[&str] = &[
    "diff",
    "--no-ext-diff",
    "--no-color",
    "--raw",
    "-z",
    "--patch",
    // Three lines of context whatever `diff.context` says: a hunk with none is placed by `git
    // apply` at the end of the file, and the parser refuses it (S3B-H-1).
    "-U3",
    "--binary",
    "--full-index",
    "--no-abbrev",
    "--no-textconv",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--no-relative",
    "--submodule=short",
    // diff.ignoreSubmodules or a .gitmodules `ignore = all` would drop a submodule's change from
    // the capture with exit 0, so a gate saw 0 files (bug hunt 2026-10-28, H1-02); the option
    // overrides both. `dirty`, not `none`: to find a dirty submodule Git runs `git status` inside
    // it, which reads the submodule's own configuration and attributes and runs its filters,
    // none of which the superproject's listing turns off (bug hunt 2026-11-01). The commit a
    // submodule records is still compared; its uncommitted content, which the superproject never
    // stores, is not.
    "--ignore-submodules=dirty",
];

/// The listing [`acquire_within`] takes before the diff (lane C2.10 of 0.11.2, KI-297): the
/// diff's own options with no patch and no rename or copy detection, whatever configuration
/// says (`--no-renames` turns off `diff.renames=copies` too; measured with Git 2.56.1). Measured
/// with Git 2.56.1, it opens no `.gitattributes` behind a link in any selection, while the diff
/// with its patch, and a raw listing that detects renames, do (rename similarity looks attributes
/// up). Every path the diff names is one of its paths: a rename or a copy pairs two paths it
/// lists as a deletion or a change and an addition.
const LISTING_ARGS: &[&str] = &[
    "diff",
    "--no-ext-diff",
    "--no-color",
    "--raw",
    "-z",
    "--no-renames",
    "--no-abbrev",
    "--no-textconv",
    "--no-relative",
    "--submodule=short",
    "--ignore-submodules=dirty",
];

/// Upper bound on retained Git standard-error text.
const STDERR_CAP: u64 = 8 * 1024;

pub(crate) struct Runner<'a> {
    pub(crate) options: &'a GitAcquireOptions,
    pub(crate) cwd: PathBuf,
    /// When the whole acquisition must be done (see [`GitAcquireOptions::time_limit`]).
    pub(crate) deadline: std::time::Instant,
    /// Configuration passed to every call through `GIT_CONFIG_COUNT`/`KEY`/`VALUE`, which Git
    /// reads at command-line precedence (see [`neutral_filters`]), or [`diff_files`]'s
    /// `GIT_ATTR_NOSYSTEM` (which every call has from `ENV_SET` too since 0.11.2).
    pub(crate) config_env: Vec<(OsString, OsString)>,
    /// The top-level look's one listing extension, shared by every runner the look makes
    /// (KI-468; Vesper's answer 7a, section 2).
    pub(crate) scope: AllowanceScope,
}

/// The configuration that turns off every content filter the repository's own configuration
/// defines (`filter.<name>.clean`, `smudge`, `process`), as `GIT_CONFIG_*` variables. A filter
/// is a program Git runs on file content: one set in `.git/config` and named in `.gitattributes`
/// ran during working-tree acquisition, so reviewing a repository someone handed you ran their
/// code (bug hunt 2026-10-28, H2-01). The entries are numbered from `first`, after the caller's
/// own (see [`caller_config_count`]), so they add to the caller's configuration, not replace it.
pub(crate) fn neutral_filters(
    names: &[Vec<u8>],
    first: usize,
) -> Result<Vec<(OsString, OsString)>, GitAcquireError> {
    let mut env = Vec::new();
    let mut count = first;
    for name in names {
        for (key, value) in [
            ("clean", ""),
            ("smudge", ""),
            ("process", ""),
            ("required", "false"),
        ] {
            env.push((
                OsString::from(format!("GIT_CONFIG_KEY_{count}")),
                filter_key(name, key)?,
            ));
            env.push((
                OsString::from(format!("GIT_CONFIG_VALUE_{count}")),
                OsString::from(value),
            ));
            count += 1;
        }
    }
    env.push((
        OsString::from("GIT_CONFIG_COUNT"),
        OsString::from(count.to_string()),
    ));
    Ok(env)
}

/// `filter.<name>.<key>` for a filter name that is UTF-8; any other name refuses the
/// acquisition. A subsection name is raw bytes matched exactly: a lossy decode turned `\xff` into
/// U+FFFD, so the override named another filter and the repository's own still ran (review of
/// 2026-10-31). Passing the exact bytes fixed that on Linux; on macOS the filter still ran (CI,
/// PR #76) because the listing never found it (see [`repository_filters_off`]). With the listing
/// fixed, a name that is not UTF-8 is still refused on every platform rather than trusted to be
/// matched byte for byte.
fn filter_key(name: &[u8], key: &str) -> Result<OsString, GitAcquireError> {
    let name = std::str::from_utf8(name).map_err(|_| GitAcquireError::InvalidSelection {
        detail: "a repository filter name is not UTF-8, so it cannot be switched off".to_owned(),
    })?;
    Ok(OsString::from(format!("filter.{name}.{key}")))
}

/// How many `GIT_CONFIG_KEY_<n>` entries the caller already passes: the `GIT_CONFIG_COUNT` in
/// [`GitAcquireOptions::env`], else the one its Git starts with (the inherited one, or the one of
/// a [`GitEnvironment::Named`] list), else none. DDF's entries are numbered
/// after them; before, they started at 0 and replaced the caller's. A count Git reads but this
/// does not (Git's `strtoul` takes leading white space) is refused rather than guessed.
#[expect(
    clippy::disallowed_methods,
    reason = "the git-config-count door: DDF's GIT_CONFIG_* entries follow the caller's own"
)]
fn caller_config_count(options: &GitAcquireOptions) -> Result<usize, GitAcquireError> {
    let count = options
        .env
        .iter()
        .rev()
        .find(|(name, _)| name == "GIT_CONFIG_COUNT")
        .map(|(_, value)| value.clone())
        .or_else(|| match &options.environment {
            GitEnvironment::Inherited => std::env::var_os("GIT_CONFIG_COUNT"),
            GitEnvironment::Named(kept) => kept
                .iter()
                .find(|(name, _)| name == "GIT_CONFIG_COUNT")
                .map(|(_, value)| value.clone()),
            GitEnvironment::Refused(_) => None,
        });
    match count.as_ref().map(|count| count.to_str()) {
        None | Some(Some("")) => Ok(0),
        Some(text) => text.and_then(|text| text.parse().ok()).ok_or_else(|| {
            GitAcquireError::InvalidSelection {
                detail: format!("GIT_CONFIG_COUNT is not a plain count: {count:?}"),
            }
        }),
    }
}

/// The scopes Git calls protected (git-config(1), "Protected configuration"): the user's global
/// file, the system file, and the command line or `GIT_CONFIG_*` environment (kept: see
/// [`caller_config_count`]). Whoever can write them can already run code as the user without
/// Git, so a filter they define is the user's own program, and its clean output (a Git LFS
/// pointer, say) is what the repository stores.
const PROTECTED_SCOPES: &[&[u8]] = &[b"system", b"global", b"command"];

/// [`neutral_filters`] for every filter defined in any scope that is not protected: the
/// repository's `local` configuration, its `worktree` configuration (`config.worktree`, read
/// once `extensions.worktreeConfig` is set), whatever either includes, and any scope a later Git
/// adds. Before, only `git config --local` was listed, which does not read `config.worktree`, so
/// a filter there still ran. Every key is listed and the `filter.` ones are picked here, not by
/// `--get-regexp ^filter\.`: on macOS that regex did not match a key that is not UTF-8, so a
/// `\xff` filter was never listed and ran (CI, PR #76).
pub(crate) fn repository_filters_off(
    options: &GitAcquireOptions,
    root: &Path,
    deadline: std::time::Instant,
    scope: &AllowanceScope,
) -> Result<Vec<(OsString, OsString)>, GitAcquireError> {
    let first = caller_config_count(options)?;
    let listing = Runner {
        options,
        cwd: root.to_path_buf(),
        deadline,
        config_env: Vec::new(),
        scope: scope.clone(),
    }
    .hook_free_listing()?;
    neutral_filters(&unprotected_filter_names(&listing), first)
}

/// The filter names, as raw bytes, in `git config --list --show-scope --null --name-only` output
/// (`<scope>\0<key>\0` pairs; filter keys are `filter.<name>.<key>`) that any unprotected scope
/// defines. Keys outside `filter.` are skipped.
pub(crate) fn unprotected_filter_names(listing: &[u8]) -> Vec<Vec<u8>> {
    let mut names: Vec<Vec<u8>> = Vec::new();
    let mut records = listing.split(|&b| b == 0);
    while let (Some(scope), Some(record)) = (records.next(), records.next()) {
        if PROTECTED_SCOPES.contains(&scope) {
            continue;
        }
        if let Some(rest) = record.strip_prefix(b"filter.")
            && let Some(dot) = rest.iter().rposition(|&b| b == b'.')
            && !names.iter().any(|name| name[..] == rest[..dot])
        {
            names.push(rest[..dot].to_vec());
        }
    }
    names
}

/// The next poll interval while waiting for Git: doubling from 1 ms, at most 20 ms, so a quick
/// command costs little latency and a slow one little CPU.
fn next_pause(pause: std::time::Duration) -> std::time::Duration {
    (pause * 2).min(std::time::Duration::from_millis(20))
}

/// The time the configuration listing after a Git command that can run a hook has when that
/// command was stopped at the read's deadline (lane CFGHOOK of 0.11.2, ruling 8: Vesper's
/// answer 16, form B, and answer 17): fixed and its own. The same fixed time is the listing's
/// when that command ended in time and less than it is left of the read (register KI-468; lane
/// CARRY of 0.11.3: Vesper's answers 6 and 7a). One listing per top-level acquisition look may
/// complete at or after the ordinary deadline (see `AllowanceScope`).
pub const POST_TIMEOUT_LISTING_ALLOWANCE: std::time::Duration = std::time::Duration::from_secs(1);

/// One top-level acquisition look's one-second listing extension (register KI-468; lane CARRY of
/// 0.11.3, CARRY 9: Vesper's answer 7a, sections 1 and 2): made once by the public function a
/// caller calls and carried into every [`Runner`] that call makes, its helper reads' runners
/// among them (`has_uncommitted_changes`' status and `dirty_submodules`' walk share one), never
/// by a deadline. It is consumed when a listing after a command that can run a hook completes,
/// clear, at or after its runner's ordinary deadline ([`Runner::listed_after`]); from then on no
/// command that can run a hook starts in the look ([`Runner::out_of_ordinary_time`]). A listing
/// that completes before that deadline consumes nothing. The state is one atomic flag: reading
/// or setting it cannot fail.
#[derive(Clone, Debug, Default)]
pub(crate) struct AllowanceScope(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl AllowanceScope {
    /// A new look's scope, its extension not consumed.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Whether a listing of the look completed at or after its ordinary deadline.
    pub(crate) fn consumed(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// A listing of the look completed at or after its ordinary deadline.
    fn consume(&self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// A listing after a command that can run a hook that did not complete: the refusal
/// [`GitAcquireError::ConfigurationUnchecked`], kept as [`MET`]'s (ruling 8 of lane CFGHOOK:
/// Vesper's answer 18: launch, time, output budget, read or wait). Its own refusals (a hook, a
/// listing not in Git's form) stay as they are.
fn unchecked(error: GitAcquireError) -> GitAcquireError {
    if error.refuses_the_read() {
        error
    } else {
        met(GitAcquireError::ConfigurationUnchecked)
    }
}

/// The acquisition's deadline: now plus its time limit.
#[expect(
    clippy::disallowed_methods,
    reason = "the git-acquisition clock door: one deadline bounds every Git call of an acquisition"
)]
pub(crate) fn deadline_after(limit: std::time::Duration) -> std::time::Instant {
    std::time::Instant::now() + limit
}

/// What Git reads on its standard input.
enum Input<'a> {
    /// Nothing.
    Null,
    /// The file at a path, opened for the call.
    Path(&'a Path),
    /// A file the caller holds open, from its start.
    File(std::fs::File),
}

impl Input<'_> {
    /// Git's standard input: nothing, or a file the caller wrote (a list of revisions), by its
    /// name or by the descriptor the caller holds (read from its start).
    fn stdio(self, command: &'static str) -> Result<Stdio, GitAcquireError> {
        let failed = |e: std::io::Error| GitAcquireError::Spawn {
            command,
            detail: e.to_string(),
        };
        Ok(match self {
            Self::Path(path) => Stdio::from(std::fs::File::open(path).map_err(failed)?),
            Self::File(mut file) => {
                use std::io::Seek as _;
                file.rewind().map_err(failed)?;
                Stdio::from(file)
            }
            Self::Null => Stdio::null(),
        })
    }
}

/// The time left before `deadline`, none past it.
#[expect(
    clippy::disallowed_methods,
    reason = "the git-acquisition clock door: the admission's `git version` is bounded by the time left"
)]
fn time_left(deadline: std::time::Instant) -> std::time::Duration {
    deadline.saturating_duration_since(std::time::Instant::now())
}

/// What an accepted Git run left behind.
struct GitOutput {
    code: i32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl Runner<'_> {
    /// Run Git; accept only the listed exit codes; never buffer past `budget`.
    pub(crate) fn run(
        &self,
        command: &'static str,
        args: &[&OsStr],
        ok_codes: &[i32],
        budget: usize,
    ) -> Result<Vec<u8>, GitAcquireError> {
        self.output(command, args, ok_codes, budget)
            .map(|done| done.stdout)
    }

    /// [`Self::run`] with the file at `input` as Git's standard input.
    pub(crate) fn run_reading(
        &self,
        command: &'static str,
        args: &[&OsStr],
        ok_codes: &[i32],
        budget: usize,
        input: &Path,
    ) -> Result<Vec<u8>, GitAcquireError> {
        self.output_reading(command, args, ok_codes, budget, Input::Path(input))
            .map(|done| done.stdout)
    }

    /// [`Self::run`] with the open file `input` as Git's standard input, read from its start: a
    /// file the caller wrote and holds, given to Git by its descriptor, never by a name resolved
    /// again (lane LIST, KI-344).
    pub(crate) fn run_from(
        &self,
        command: &'static str,
        args: &[&OsStr],
        ok_codes: &[i32],
        budget: usize,
        input: std::fs::File,
    ) -> Result<Vec<u8>, GitAcquireError> {
        self.output_reading(command, args, ok_codes, budget, Input::File(input))
            .map(|done| done.stdout)
    }

    fn output(
        &self,
        command: &'static str,
        args: &[&OsStr],
        ok_codes: &[i32],
        budget: usize,
    ) -> Result<GitOutput, GitAcquireError> {
        self.output_reading(command, args, ok_codes, budget, Input::Null)
    }

    /// Run Git for its exit code alone: one of `ok_codes`. Its output is not kept.
    pub(crate) fn output_code(
        &self,
        command: &'static str,
        args: &[&OsStr],
        ok_codes: &[i32],
    ) -> Result<i32, GitAcquireError> {
        self.output(command, args, ok_codes, 4096)
            .map(|done| done.code)
    }

    /// Git with `args`, as every call of an acquisition runs it: from `cwd`, the hardening prefix
    /// of [`deep_diff_forge_core::git::ARGS`] and [`GLOBAL_ARGS`], the environment
    /// [`GitAcquireOptions::environment`] names (the caller's less the redirecting variables, or a
    /// cleared one with a named list), then the options' and the call's own environment. Its
    /// standard streams are the caller's to set. A [`GitEnvironment::Refused`] starts nothing.
    #[expect(
        clippy::disallowed_methods,
        reason = "the git-acquisition door: patch acquisition spawns git only here, hardened by core::git"
    )]
    fn command(&self, args: &[&OsStr]) -> Result<Command, GitAcquireError> {
        let mut cmd = Command::new(&self.options.git_program);
        cmd.current_dir(&self.cwd)
            .args(deep_diff_forge_core::git::ARGS)
            .args(GLOBAL_ARGS)
            .args(args);
        match &self.options.environment {
            GitEnvironment::Inherited => {
                for name in deep_diff_forge_core::git::ENV_REMOVED {
                    cmd.env_remove(name);
                }
            }
            GitEnvironment::Named(kept) => {
                cmd.env_clear().envs(kept.iter().map(|(k, v)| (k, v)));
            }
            GitEnvironment::Refused(words) => {
                return Err(GitAcquireError::InvalidSelection {
                    detail: words.clone(),
                });
            }
        }
        cmd.envs(deep_diff_forge_core::git::ENV_SET.iter().copied());
        cmd.envs(self.options.env.iter().map(|(k, v)| (k, v)));
        cmd.envs(self.config_env.iter().map(|(k, v)| (k, v)));
        // Removed again, last (lane CFGHOOK of 0.11.2; Vesper's condition on the inherited source:
        // "If any command path constructs or mutates its child environment after the removal,
        // that path must remove the variable last or repeat the removal"): the two overlays above
        // are applied after the removal, so neither can put `GIT_CONFIG_PARAMETERS` back.
        cmd.env_remove("GIT_CONFIG_PARAMETERS");
        Ok(cmd)
    }

    /// [`Self::run`], keeping the exit code and the first [`STDERR_CAP`] bytes of stderr for a
    /// caller that must judge them too. A command that can run a hook ([`able_to_run_a_hook`]) has
    /// the configuration listing immediately before it and immediately after it, with the same Git,
    /// environment and directory, and with the ordinary deadline or the fixed post-command
    /// allowance described below (lane CFGHOOK of 0.11.2; Vesper's answer 2, item 1): a hook key
    /// before refuses it unstarted; a hook key after discards its answer, whatever it was, with
    /// words that say a hook may already have run. Neither listing can stop a writer that adds a
    /// hook after the first and removes it before the second (`SECURITY.md`, L3b).
    ///
    /// Every command of that kind gets its listing after it (ruling 8 of the lane: Vesper's answers
    /// 16 to 18, KI-451). A command stopped at the deadline (the Git process DDF started is killed
    /// and reaped; a process it started may survive, as `SECURITY.md` states) has its listing under
    /// [`POST_TIMEOUT_LISTING_ALLOWANCE`] of its own, with the same Git, environment, directory and
    /// output cap: clear, the command's own timeout is returned; a hook, or a listing not in Git's
    /// form, is that refusal; a listing that does not complete in the allowance is
    /// [`GitAcquireError::ConfigurationUnchecked`]. A listing after a command that ended in time
    /// follows the KI-468 deadline rule in the following paragraph. A listing before a command that
    /// never started keeps its own error. A clear listing after a timed-out command necessarily
    /// completes at or after that runner's ordinary deadline and consumes the top-level look's
    /// shared extension; after that, no later hook-capable command in the look starts. A
    /// pre-command listing whose spawn races the deadline can start and be killed at its first
    /// deadline poll; that listing is not event-capable and returns no answer.
    ///
    /// The listing after a command that ended in time has the read's deadline when at least
    /// [`POST_TIMEOUT_LISTING_ALLOWANCE`] of it is left; with less, that one listing has the
    /// allowance from its own start instead. A listing that completes before the read's deadline
    /// consumes nothing; one that completes at or after it consumes the look's one extension
    /// ([`AllowanceScope`]), and from then on no command of the look that can run a hook starts:
    /// it is the read's timeout ([`Self::out_of_ordinary_time`]). Before, the read's deadline
    /// could cut that listing, and a command that had ended in time gave
    /// [`GitAcquireError::ConfigurationUnchecked`] (register KI-468; lane CARRY of 0.11.3:
    /// Vesper's answers 6, section 2, and 7a).
    fn output_reading(
        &self,
        command: &'static str,
        args: &[&OsStr],
        ok_codes: &[i32],
        budget: usize,
        input: Input<'_>,
    ) -> Result<GitOutput, GitAcquireError> {
        let able = able_to_run_a_hook(args);
        if able && let Some(seam) = self.options.seam {
            seam(SeamAt::BeforeAdmission, &self.cwd, args);
        }
        // `git version` is the admission's own question; every other command waits for the
        // admission of this request (lane CFGHOOK of 0.11.2: `deep_diff_forge_core::git_admission`).
        // A refused environment is refused first, `git version` included (lane CARRY, D2).
        self.preflight(
            command,
            args.first().is_none_or(|first| *first != "version"),
        )?;
        if !able {
            return self.output_spawned(command, args, ok_codes, budget, input);
        }
        // (a listing that runs out of the time is the command's own time running out: it is named
        // as the command)
        let named = |error: GitAcquireError| match error {
            GitAcquireError::TimedOut { limit_ms, .. } => {
                GitAcquireError::TimedOut { command, limit_ms }
            }
            other => other,
        };
        self.out_of_ordinary_time(command)?;
        self.refuse_hooks(false).map_err(named)?;
        if let Some(seam) = self.options.seam {
            seam(SeamAt::BeforeCommand, &self.cwd, args);
        }
        // A hook-capable command is not started after this runner's ordinary deadline (it would be
        // killed at once with the same error). This also catches a pre-command listing that used
        // the remaining ordinary time. The top-level look's shared extension is governed separately
        // by `out_of_ordinary_time` and the post-command listing below; it is not counted per
        // helper read.
        if time_left(self.deadline).is_zero() {
            return Err(GitAcquireError::TimedOut {
                command,
                limit_ms: self.options.time_limit.as_millis(),
            });
        }
        let done = self.output_spawned(command, args, ok_codes, budget, input);
        if let Some(seam) = self.options.seam {
            seam(SeamAt::AfterCommand, &self.cwd, args);
        }
        self.listed_after(matches!(done, Err(GitAcquireError::TimedOut { .. })))?;
        done
    }

    /// The listing after an event-capable command that started, always (KI-451; lane CARRY of
    /// 0.11.3 for the streamed one): under [`POST_TIMEOUT_LISTING_ALLOWANCE`] from its own start
    /// after a command stopped at the deadline (`timed_out`), and after a command that ended in
    /// time when less than that allowance remains; otherwise under the read's deadline. A hook or a
    /// listing not in Git's form is that refusal; a listing that does not complete refuses the read
    /// as [`GitAcquireError::ConfigurationUnchecked`], whatever the command did.
    ///
    /// After a command that ended in time with less than [`POST_TIMEOUT_LISTING_ALLOWANCE`] of the
    /// read left, the listing has that allowance from its own start (KI-468; Vesper's answer 6,
    /// section 2, item 2): one listing, given the deadline chosen here, never a listing cut by
    /// the read's deadline and run again. Choosing that deadline consumes nothing: the look's
    /// extension ([`AllowanceScope`]) is consumed when the listing completes, clear, at or after
    /// the read's own deadline, as the clock reads right after it returns and before the
    /// command's result is returned (Vesper's answer 7a, section 1); after a command stopped at
    /// the deadline that is always so. A listing that refuses returns no answer and consumes
    /// nothing.
    fn listed_after(&self, timed_out: bool) -> Result<(), GitAcquireError> {
        let deadline = if timed_out || time_left(self.deadline) < POST_TIMEOUT_LISTING_ALLOWANCE {
            deadline_after(POST_TIMEOUT_LISTING_ALLOWANCE)
        } else {
            self.deadline
        };
        Runner {
            options: self.options,
            cwd: self.cwd.clone(),
            deadline,
            config_env: self.config_env.clone(),
            scope: self.scope.clone(),
        }
        .refuse_hooks(true)
        .map_err(unchecked)?;
        if time_left(self.deadline).is_zero() {
            self.scope.consume();
        }
        Ok(())
    }

    /// The read's timeout, with nothing started, for a command that can run a hook in a look
    /// whose extension is consumed (KI-468; Vesper's answer 6, section 2, item 3: "start no later
    /// event-capable Git command"; answer 7a, section 2: "no later hook-capable command from
    /// either helper read starts"), in [`Self::output_reading`] and [`Self::listing_within`]
    /// before the listing before it.
    fn out_of_ordinary_time(&self, command: &'static str) -> Result<(), GitAcquireError> {
        if self.scope.consumed() {
            return Err(GitAcquireError::TimedOut {
                command,
                limit_ms: self.options.time_limit.as_millis(),
            });
        }
        Ok(())
    }

    /// What every Git start of a runner does first, in [`Self::output_reading`],
    /// [`Self::listing_within`], [`Self::index_listing`] and `CheckIgnore::start` (lane CARRY of
    /// 0.11.3, D2; Vesper's answer 0, section 6): a [`GitEnvironment::Refused`] returns lane
    /// HOOKS-ENV's words "before `git version`, the Apple probe, command construction or any
    /// other Git start", "even when admission was cached by an earlier call"; then, where `admit`
    /// (every command but `git version` itself), the admission of this request's Git
    /// ([`Self::admitted`]).
    fn preflight(&self, command: &'static str, admit: bool) -> Result<(), GitAcquireError> {
        let base = match &self.options.environment {
            GitEnvironment::Refused(words) => {
                return Err(GitAcquireError::InvalidSelection {
                    detail: words.clone(),
                });
            }
            GitEnvironment::Inherited => Base::Inherited,
            GitEnvironment::Named(kept) => Base::Named(kept),
        };
        if admit {
            self.admitted(command, base)?;
        }
        Ok(())
    }

    /// The admission of this runner's Git for the current request
    /// ([`deep_diff_forge_core::git_admission::require_under`]), `git version` asked under the
    /// environment the command starts from (`base`) with the options' and the runner's overlays
    /// over it, in the order [`Self::command`] sets them: refused as
    /// [`GitAcquireError::GitNotAdmitted`]; `git version` that cannot be run or read is that
    /// command's failure, named as `command`, the command it was asked before.
    fn admitted(&self, command: &'static str, base: Base<'_>) -> Result<(), GitAcquireError> {
        use deep_diff_forge_core::git_admission::{NotAdmitted, require_under};
        let left = time_left(self.deadline);
        let overlays: Vec<(OsString, OsString)> = self
            .options
            .env
            .iter()
            .chain(&self.config_env)
            .cloned()
            .collect();
        match require_under(&self.options.git_program, base, &overlays, left) {
            Ok(_) => Ok(()),
            Err(NotAdmitted::Refused(refusal)) => {
                Err(met(GitAcquireError::GitNotAdmitted(refusal)))
            }
            Err(NotAdmitted::Launch {
                timed_out: true, ..
            }) => Err(GitAcquireError::TimedOut {
                command,
                limit_ms: self.options.time_limit.as_millis(),
            }),
            Err(NotAdmitted::Launch { detail, .. }) => {
                Err(GitAcquireError::Spawn { command, detail })
            }
        }
    }

    /// The configuration listing ([`LISTING_CONFIG`]) as this runner runs Git, refused where it
    /// defines a hook ([`GitAcquireError::ConfigurationHook`], `after` false) or is not in Git's
    /// form ([`GitAcquireError::ConfigurationUnreadable`]); its bytes otherwise. It can run no
    /// hook itself ([`able_to_run_a_hook`]). Like every other start, it has the preflight first:
    /// a refused environment, then this request's admission (lane CARRY of 0.11.3; Vesper's
    /// answer 0: "Every Git start owes admission").
    pub(crate) fn hook_free_listing(&self) -> Result<Vec<u8>, GitAcquireError> {
        self.preflight("git config", true)?;
        self.checked_listing(false)
    }

    /// [`Self::hook_free_listing`]'s refusal alone; `after`: the listing follows a command.
    fn refuse_hooks(&self, after: bool) -> Result<(), GitAcquireError> {
        self.checked_listing(after).map(drop)
    }

    fn checked_listing(&self, after: bool) -> Result<Vec<u8>, GitAcquireError> {
        let args: Vec<&OsStr> = LISTING_CONFIG.iter().map(OsStr::new).collect();
        let listing = self
            .output_spawned(
                "git config",
                &args,
                &[0],
                LISTING_CONFIG_BUDGET,
                Input::Null,
            )?
            .stdout;
        match hook_scan(&listing) {
            HookScan::Clear => Ok(listing),
            HookScan::Hook => Err(met(GitAcquireError::ConfigurationHook { after })),
            HookScan::Unreadable => Err(met(GitAcquireError::ConfigurationUnreadable)),
        }
    }

    /// [`Self::output_reading`] without the listings: Git started and waited for.
    #[expect(
        clippy::disallowed_methods,
        reason = "the git-acquisition door: patch acquisition spawns git only here, hardened by core::git"
    )]
    fn output_spawned(
        &self,
        command: &'static str,
        args: &[&OsStr],
        ok_codes: &[i32],
        budget: usize,
        input: Input<'_>,
    ) -> Result<GitOutput, GitAcquireError> {
        let stdin = input.stdio(command)?;
        let mut cmd = self.command(args)?;
        cmd.stdin(stdin)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let spawn_err = |e: std::io::Error| GitAcquireError::Spawn {
            command,
            detail: e.to_string(),
        };
        let mut child = cmd.spawn().map_err(spawn_err)?;
        let stderr = child.stderr.take();
        // Drain stderr concurrently so a chatty Git cannot deadlock on a full pipe.
        let stderr_reader = std::thread::spawn(move || {
            let mut kept = Vec::new();
            if let Some(mut pipe) = stderr {
                let _ = pipe.by_ref().take(STDERR_CAP).read_to_end(&mut kept);
                let _ = std::io::copy(&mut pipe, &mut std::io::sink());
            }
            kept
        });
        // Read stdout on its own thread, so this one can enforce the deadline: before, a stalled
        // Git (a hung filesystem or hook) blocked the caller forever on `child.wait()`.
        let over_budget = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stdout = child.stdout.take();
        let flag = std::sync::Arc::clone(&over_budget);
        let stdout_reader = std::thread::spawn(move || {
            let mut out = Vec::new();
            // `byte_budget` is a public field: at usize::MAX a plain `+ 1` wrapped to a zero-byte
            // read, so a change was captured as none (bug hunt 2026-10-28, H1-10).
            let limit = (budget as u64).saturating_add(1);
            let read = stdout.map(|pipe| pipe.take(limit).read_to_end(&mut out));
            if out.len() > budget {
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            (out, read)
        });
        let mut pause = std::time::Duration::from_millis(1);
        let stopped = |child: &mut std::process::Child| {
            let _ = child.kill();
            let _ = child.wait();
        };
        let status = loop {
            if over_budget.load(std::sync::atomic::Ordering::SeqCst) {
                stopped(&mut child);
                drop((stdout_reader, stderr_reader));
                return Err(GitAcquireError::BudgetExceeded {
                    limit_bytes: budget,
                });
            }
            // Git has exited, but a process it started can still hold its pipes open: the
            // readers are waited for against the same deadline (S3.17a.b).
            if let Some(status) = child.try_wait().map_err(spawn_err)?
                && stdout_reader.is_finished()
                && stderr_reader.is_finished()
            {
                break status;
            }
            if std::time::Instant::now() >= self.deadline {
                stopped(&mut child);
                // The readers are detached, not joined: a child Git started (a filter, say)
                // can outlive the kill and hold the pipes open, and joining waited for it, so
                // the deadline did not bound the caller (bug hunt 2026-10-28, H1-03).
                drop((stdout_reader, stderr_reader));
                return Err(GitAcquireError::TimedOut {
                    command,
                    limit_ms: self.options.time_limit.as_millis(),
                });
            }
            std::thread::sleep(pause);
            pause = next_pause(pause);
        };
        let (out, read) = stdout_reader.join().unwrap_or_default();
        let stderr = stderr_reader.join().unwrap_or_default();
        if out.len() > budget {
            return Err(GitAcquireError::BudgetExceeded {
                limit_bytes: budget,
            });
        }
        if let Some(Err(e)) = read {
            return Err(spawn_err(e));
        }
        match status.code() {
            Some(code) if ok_codes.contains(&code) => Ok(GitOutput {
                code,
                stdout: out,
                stderr,
            }),
            code => Err(GitAcquireError::CommandFailed {
                command,
                code,
                stderr: String::from_utf8_lossy(&stderr).trim().to_owned(),
            }),
        }
    }

    /// Resolve `rev` to a full commit ID.
    pub(crate) fn commit_id(&self, rev: &str) -> Result<Option<String>, GitAcquireError> {
        let spec = OsString::from(format!("{rev}^{{commit}}"));
        let out = self.run(
            "git rev-parse",
            &[
                OsStr::new("rev-parse"),
                OsStr::new("--verify"),
                OsStr::new("--quiet"),
                OsStr::new("--end-of-options"),
                &spec,
            ],
            &[0, 1],
            4096,
        )?;
        let id = String::from_utf8_lossy(&out).trim().to_owned();
        Ok((!id.is_empty()).then_some(id))
    }

    fn empty_tree(&self) -> Result<String, GitAcquireError> {
        let out = self.run(
            "git hash-object",
            &[
                OsStr::new("hash-object"),
                OsStr::new("-t"),
                OsStr::new("tree"),
                OsStr::new("--stdin"),
            ],
            &[0],
            4096,
        )?;
        Ok(String::from_utf8_lossy(&out).trim().to_owned())
    }

    /// `git ls-files --stage -z` read as a stream (lane STREAM of 0.11.2, KI-045): each record is
    /// checked against the form Git writes and given to `keep` while Git runs, so this process
    /// holds one record and what `keep` keeps, whatever the index's size (the whole listing was
    /// read into memory under a 64 MiB budget before, and a larger index was refused). Git runs as
    /// [`Self::run`] runs it; its standard error is kept to [`STDERR_CAP`] bytes; the deadline
    /// stops and reaps it, as [`Self::output_reading`] does. A record longer than
    /// [`INDEX_RECORD_MOST`], a record not in Git's form, or `keep` refusing a record stops and
    /// reaps Git at once, and is the inner [`ListingStop`]; a record cut short by the end of the
    /// output is one only when Git exited 0 (else Git's failure is answered, as before).
    ///
    /// # Errors
    /// The outer [`GitAcquireError`]: Git could not be started, timed out, failed, or its output
    /// could not be read.
    pub(crate) fn index_listing<K>(
        &self,
        keep: K,
    ) -> Result<Result<K, ListingStop>, GitAcquireError>
    where
        K: KeepRecords + Send + 'static,
    {
        // (the refused environment, then the admission of this request's Git, first, as every
        // command but `version` waits for them: lane CARRY, D2)
        self.preflight("git ls-files", true)?;
        self.index_listing_within(keep, INDEX_RECORD_MOST)
    }

    /// [`Self::index_listing`] with the record bound `record_most`.
    fn index_listing_within<K>(
        &self,
        keep: K,
        record_most: usize,
    ) -> Result<Result<K, ListingStop>, GitAcquireError>
    where
        K: KeepRecords + Send + 'static,
    {
        self.listing_within(
            "git ls-files",
            &[
                OsStr::new("ls-files"),
                OsStr::new("--stage"),
                OsStr::new("-z"),
            ],
            Staged(keep),
            record_most,
        )
        .map(|done| done.map(|Staged(keep)| keep))
    }

    /// Git with `args`, its output read as NUL-ended records while it runs, each given whole to
    /// `keep` ([`KeepRaw`]), as [`Self::index_listing`] reads `git ls-files --stage -z` (that is
    /// this with each record checked against the index listing's form, [`index_record`]); lane
    /// LIST of 0.11.3 (KI-344) reads the hooks' other listings this way. The bounds, the deadline,
    /// the halt flag, the kill and the answers are [`Self::index_listing`]'s; Git's exit code must
    /// be 0.
    ///
    /// A command that can run a hook ([`able_to_run_a_hook`]: the streamed `git status` of a
    /// submodule) is read in [`Self::output_reading`]'s order (lane CARRY of 0.11.3, D1; Vesper's
    /// answer 0, sections 1 and 2): "admission; pre-listing; deadline check; spawn/stream; reap;
    /// post-listing; only then an answer". The listing after it runs after every end of the
    /// started command, a stop of this reader's own among them (a record over its bound, `keep`
    /// refusing a record, a record not in the listing's form, the reader's failure): under the
    /// read's deadline, or under [`POST_TIMEOUT_LISTING_ALLOWANCE`] alone after the command ran
    /// out of time, or ended in time with less than that left; one such listing per look may
    /// complete at or after the read's deadline ([`Self::listed_after`]; KI-468); its refusal, or
    /// its failure as
    /// [`GitAcquireError::ConfigurationUnchecked`], takes the place of the command's own answer or
    /// stop, which is returned only after it passed.
    ///
    /// # Errors
    /// As [`Self::index_listing`]; and the listings' refusals.
    pub(crate) fn listing_within<K>(
        &self,
        command: &'static str,
        args: &[&OsStr],
        keep: K,
        record_most: usize,
    ) -> Result<Result<K, ListingStop>, GitAcquireError>
    where
        K: KeepRaw + Send + 'static,
    {
        let able = able_to_run_a_hook(args);
        if able && let Some(seam) = self.options.seam {
            seam(SeamAt::BeforeAdmission, &self.cwd, args);
        }
        // (the refused environment, then the admission, before any start: lane CARRY, D2)
        self.preflight(command, true)?;
        if !able {
            return self.listing_spawned(command, args, keep, record_most);
        }
        // (a listing that runs out of the time is the command's own time running out)
        let named = |error: GitAcquireError| match error {
            GitAcquireError::TimedOut { limit_ms, .. } => {
                GitAcquireError::TimedOut { command, limit_ms }
            }
            other => other,
        };
        self.out_of_ordinary_time(command)?;
        self.refuse_hooks(false).map_err(named)?;
        if let Some(seam) = self.options.seam {
            seam(SeamAt::BeforeCommand, &self.cwd, args);
        }
        if time_left(self.deadline).is_zero() {
            return Err(GitAcquireError::TimedOut {
                command,
                limit_ms: self.options.time_limit.as_millis(),
            });
        }
        let done = self.listing_spawned(command, args, keep, record_most);
        if let Some(seam) = self.options.seam {
            seam(SeamAt::AfterCommand, &self.cwd, args);
        }
        self.listed_after(matches!(done, Err(GitAcquireError::TimedOut { .. })))?;
        done
    }

    /// [`Self::listing_within`] without the preflight and the listings: Git started, its output
    /// read as records, and Git stopped and reaped before any return after its start.
    #[expect(
        clippy::disallowed_methods,
        reason = "the git-acquisition door: patch acquisition spawns git only here, hardened by core::git"
    )]
    #[expect(
        clippy::too_many_lines,
        reason = "one streamed read in order: the start, the two readers, the wait with its deadline and stops, the answer"
    )]
    fn listing_spawned<K>(
        &self,
        command: &'static str,
        args: &[&OsStr],
        keep: K,
        record_most: usize,
    ) -> Result<Result<K, ListingStop>, GitAcquireError>
    where
        K: KeepRaw + Send + 'static,
    {
        let mut cmd = self.command(args)?;
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let spawn_err = |e: std::io::Error| GitAcquireError::Spawn {
            command,
            detail: e.to_string(),
        };
        let mut child = cmd.spawn().map_err(spawn_err)?;
        let stderr = child.stderr.take();
        let stderr_reader = std::thread::spawn(move || {
            let mut kept = Vec::new();
            if let Some(mut pipe) = stderr {
                let _ = pipe.by_ref().take(STDERR_CAP).read_to_end(&mut kept);
                let _ = std::io::copy(&mut pipe, &mut std::io::sink());
            }
            kept
        });
        let stopped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        // (review of STREAM, C-M1 a: set when the read is given up; the reader checks it before
        // each record and the look within its per-record work, so it ends within one record's
        // work. Before, a reader left at the deadline went on for minutes at a full core)
        let halt = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut keep = keep;
        keep.halt_with(std::sync::Arc::clone(&halt));
        let stdout = child.stdout.take();
        let flag = std::sync::Arc::clone(&stopped);
        let halted = std::sync::Arc::clone(&halt);
        let stdout_reader = std::thread::spawn(move || {
            let mut keep = keep;
            let read = stdout.map_or(Ok(()), |pipe| {
                read_records(pipe, record_most, &mut keep, &halted)
            });
            if matches!(read, Err(Stopped::Early(_))) {
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            (keep, read)
        });
        let reaped = |child: &mut std::process::Child| {
            let _ = child.kill();
            let _ = child.wait();
        };
        let joined = |reader: std::thread::JoinHandle<(K, Result<(), Stopped>)>| {
            reader.join().map_err(|_| GitAcquireError::Spawn {
                command,
                detail: "the listing's reader stopped".to_owned(),
            })
        };
        let mut pause = std::time::Duration::from_millis(1);
        let status = loop {
            if stopped.load(std::sync::atomic::Ordering::SeqCst) {
                halt.store(true, std::sync::atomic::Ordering::SeqCst);
                reaped(&mut child);
                drop(stderr_reader);
                // (the reader set the flag as its last act: it is ending, not waiting on Git)
                return match joined(stdout_reader)?.1 {
                    Err(Stopped::Early(why)) => Ok(Err(why)),
                    _ => Ok(Err(ListingStop::Form)),
                };
            }
            // (a failed look at the child stops and reaps it before the error: the listing after a
            // started command follows only a reaped one, lane CARRY, D1)
            let waited = match child.try_wait() {
                Ok(waited) => waited,
                Err(e) => {
                    halt.store(true, std::sync::atomic::Ordering::SeqCst);
                    reaped(&mut child);
                    drop((stdout_reader, stderr_reader));
                    return Err(spawn_err(e));
                }
            };
            if let Some(status) = waited
                && stdout_reader.is_finished()
                && stderr_reader.is_finished()
            {
                break status;
            }
            if deadline_after(std::time::Duration::ZERO) >= self.deadline {
                halt.store(true, std::sync::atomic::Ordering::SeqCst);
                // Git finished, and the look at what it listed did not: the look is what did not
                // finish within the bounds (review of STREAM, C-M1 a: "`git ls-files` did not
                // finish" was said of a Git that had)
                let finished = matches!(child.try_wait(), Ok(Some(_)));
                reaped(&mut child);
                // (detached, not joined: a process Git started can hold the pipes open; the
                // reader ends within one record's work, by the flag)
                drop((stdout_reader, stderr_reader));
                if finished {
                    return Ok(Err(ListingStop::Unfinished));
                }
                return Err(GitAcquireError::TimedOut {
                    command,
                    limit_ms: self.options.time_limit.as_millis(),
                });
            }
            std::thread::sleep(pause);
            pause = next_pause(pause);
        };
        let (keep, read) = joined(stdout_reader)?;
        let stderr = stderr_reader.join().unwrap_or_default();
        let at_end = match read {
            Ok(()) => None,
            Err(Stopped::Early(why)) => return Ok(Err(why)),
            Err(Stopped::Halted) => return Ok(Err(ListingStop::Unfinished)),
            Err(Stopped::Io(e)) => return Err(spawn_err(e)),
            Err(Stopped::AtEnd(why)) => Some(why),
        };
        match status.code() {
            Some(0) => Ok(at_end.map_or(Ok(keep), Err)),
            code => Err(GitAcquireError::CommandFailed {
                command,
                code,
                stderr: String::from_utf8_lossy(&stderr).trim().to_owned(),
            }),
        }
    }
}

/// The most bytes one record of `git ls-files --stage -z` may hold before its NUL (the
/// streamed index listing of [`look_at_submodules`] and [`acquire_within`]): the whole listing's earlier budget, 64 MiB, so that no record the
/// earlier reader read is refused by it. (Git's index holds and lists paths longer than the
/// system's 4,096-byte path limit, measured with Git 2.56.1: 5,000 and 70,000 bytes; such a path
/// cannot be opened in the work tree, but it can be listed.)
pub const INDEX_RECORD_MOST: usize = 64 * 1024 * 1024;

/// The most bytes a look keeps of a streamed index listing ([`look_at_submodules`]'s gitlinks,
/// [`acquire_within`]'s tracked directories): 64 MiB, each counted as the structure holds it.
pub const INDEX_KEPT_MOST: usize = 64 * 1024 * 1024;

/// Why [`Runner::index_listing`] stopped before the listing's end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ListingStop {
    /// A record longer than [`INDEX_RECORD_MOST`].
    Long,
    /// A record that is not in the form `git ls-files --stage -z` writes (or, for a listing read
    /// by [`Runner::listing_within`], the form of that listing).
    Form,
    /// A record that comes before the one listed ahead of it, in a listing whose records Git
    /// writes in order (lane LIST: the index's paths, compared byte by byte).
    Order,
    /// What a listing passes on could not be written whole to the file that holds it (lane LIST).
    Spill,
    /// What the look keeps would pass its bound ([`INDEX_KEPT_MOST`]).
    Kept,
    /// A record whose mode's type bits are none Git reads in a work tree (a regular file, a
    /// symbolic link, a gitlink): Git 2.56.1 stops a working-tree read on such an entry
    /// (`read-cache.c`: "unsupported `ce_mode`"), and this server does not guess what it is.
    Mode,
    /// A tracked path's working-tree entry could not be looked at by `lstat` for a reason Git,
    /// looking at the same path by its relative name, need not meet.
    Unlooked,
    /// As [`Self::Unlooked`], the reason being that the entry's absolute name, or a directory's on
    /// the way to it, is too long for this system (`ENAMETOOLONG`) while Git's name relative to
    /// the top is not (lane C2.10b, KI-328: the refusal says so).
    TooLong,
    /// Git finished within the time limit and the look at what it listed did not.
    Unfinished,
}

/// How [`read_index_records`] ended short of the listing's end.
#[derive(Debug)]
enum Stopped {
    /// At a record: Git is stopped at once.
    Early(ListingStop),
    /// The output ended inside a record: a failure only if Git exited 0.
    AtEnd(ListingStop),
    /// The pipe could not be read.
    Io(std::io::Error),
    /// The read was given up ([`Runner::index_listing`]'s flag): the reader stopped before a record.
    Halted,
}

/// What a look keeps of each record of a streamed index listing ([`Runner::index_listing`]).
pub(crate) trait KeepRecords {
    /// One record: its mode, as the octal number Git printed, and its path. An error stops the
    /// listing: what is kept would pass its bound, or the record is not one the look understands.
    fn record(&mut self, mode: u32, path: &[u8]) -> Result<(), ListingStop>;

    /// The flag set when the read is given up, for a look whose per-record work can be long.
    fn halt_with(&mut self, _halt: std::sync::Arc<std::sync::atomic::AtomicBool>) {}
}

impl<K: KeepRecords + ?Sized> KeepRecords for &mut K {
    fn record(&mut self, mode: u32, path: &[u8]) -> Result<(), ListingStop> {
        (**self).record(mode, path)
    }

    fn halt_with(&mut self, halt: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        (**self).halt_with(halt);
    }
}

/// What a reader keeps of each record of a listing read by [`Runner::listing_within`]: the
/// record whole, without its NUL. An error stops the listing.
pub(crate) trait KeepRaw {
    /// One record, as Git wrote it, without its NUL.
    fn raw(&mut self, record: &[u8]) -> Result<(), ListingStop>;

    /// The flag set when the read is given up, for a reader whose per-record work can be long.
    fn halt_with(&mut self, _halt: std::sync::Arc<std::sync::atomic::AtomicBool>) {}
}

/// A [`KeepRecords`] over the records of `git ls-files --stage -z`: each checked against that
/// form ([`index_record`]); one that is not in it stops the listing ([`ListingStop::Form`]).
struct Staged<K>(K);

impl<K: KeepRecords> KeepRaw for Staged<K> {
    fn raw(&mut self, record: &[u8]) -> Result<(), ListingStop> {
        let Some((mode, path)) = index_record(record) else {
            return Err(ListingStop::Form);
        };
        self.0.record(mode, path)
    }

    fn halt_with(&mut self, halt: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        self.0.halt_with(halt);
    }
}

/// One record of `git ls-files --stage -z` without its NUL, read against the form Git 2.56.1
/// writes it in (`builtin/ls-files.c` `show_ce`: `"%06o %s %d\t"`, then the name): the mode, six
/// to eleven octal digits with no leading zero beyond six (a 32-bit value); one space; the object
/// id, 40 or 64 lowercase hexadecimal digits; one space; the stage, one digit `0` to `3`; one
/// tab; the path, not empty (a tab, a line feed or any other byte but NUL may be in it), not
/// beginning with `/` and holding no empty, `.` or `..` component ([`path_git_writes`]). The mode
/// and the path, or `None` for anything else. A linear reader, no grammar.
pub(crate) fn index_record(record: &[u8]) -> Option<(u32, &[u8])> {
    let tab = record.iter().position(|&byte| byte == b'\t')?;
    let (head, path) = (&record[..tab], &record[tab + 1..]);
    if !path_git_writes(path) {
        return None;
    }
    let mut fields = head.split(|&byte| byte == b' ');
    let (Some(mode), Some(id), Some(stage), None) =
        (fields.next(), fields.next(), fields.next(), fields.next())
    else {
        return None;
    };
    let octal = (6..=11).contains(&mode.len())
        && (mode.len() == 6 || mode[0] != b'0')
        && mode.iter().all(|byte| (b'0'..=b'7').contains(byte));
    let hex = (id.len() == 40 || id.len() == 64)
        && id
            .iter()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte));
    let staged = matches!(stage, [b'0'..=b'3']);
    if !(octal && hex && staged) {
        return None;
    }
    let value = mode.iter().try_fold(0_u32, |value, byte| {
        value.checked_mul(8)?.checked_add(u32::from(byte - b'0'))
    })?;
    Some((value, path))
}

/// Whether `path` is one Git itself writes into an index: not empty, not beginning with `/`, and no
/// component empty (`a//b`, a final `/`), `.` or `..`. Git 2.56.1's `verify_path` refuses every
/// other form (`read-cache.c` `verify_path_internal`, lines 1011 to 1076: from the path's start and
/// after each `/`, another `/` or a `.` or `..` component (`verify_dotfile`, lines 967 to 1005) is
/// `PATH_INVALID`, lines 1053 to 1056; a final `/` only for a sparse directory, which `ls-files`
/// without `--sparse` does not list). Such a path comes only from an index written by hand, and the
/// looks would join it to the top and leave it (review of STREAM round 2, R2-M1: `x/../../m` and an
/// absolute path had the look `lstat` and list a directory outside the roots), so it is refused
/// as not understood ([`ListingStop::Form`]) before any look makes a file-system call.
pub(crate) fn path_git_writes(path: &[u8]) -> bool {
    !path.is_empty()
        && path
            .split(|&byte| byte == b'/')
            .all(|part| !matches!(part, b"" | b"." | b".."))
}

/// Read NUL-ended records from `pipe` as they come, each at most `most` bytes, and give each to
/// `keep` ([`Runner::index_listing`]). One record is held at a time; a record is never skipped:
/// one that is too long, not in Git's form ([`index_record`]), or refused by `keep` ends the read.
#[cfg(test)]
fn read_index_records<R: std::io::Read, K: KeepRecords>(
    pipe: R,
    most: usize,
    keep: &mut K,
    halt: &std::sync::atomic::AtomicBool,
) -> Result<(), Stopped> {
    read_records(pipe, most, &mut Staged(keep), halt)
}

/// Read NUL-ended records from `pipe` as they come, each at most `most` bytes, and give each
/// whole to `keep` ([`Runner::listing_within`]). One record is held at a time; a record is never
/// skipped: one that is too long, or refused by `keep` (for the index listing: not in Git's form),
/// ends the read.
fn read_records<R: std::io::Read, K: KeepRaw>(
    pipe: R,
    most: usize,
    keep: &mut K,
    halt: &std::sync::atomic::AtomicBool,
) -> Result<(), Stopped> {
    use std::io::BufRead as _;
    let mut pipe = std::io::BufReader::with_capacity(64 * 1024, pipe);
    let mut record = Vec::new();
    loop {
        if halt.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Stopped::Halted);
        }
        record.clear();
        let read = (&mut pipe)
            .take(most as u64 + 1)
            .read_until(0, &mut record)
            .map_err(Stopped::Io)?;
        if read == 0 {
            return Ok(());
        }
        if record.last() != Some(&0) {
            // (no NUL within the bound, or the output ended inside a record)
            return Err(if record.len() > most {
                Stopped::Early(ListingStop::Long)
            } else {
                Stopped::AtEnd(ListingStop::Form)
            });
        }
        record.pop();
        keep.raw(&record).map_err(Stopped::Early)?;
    }
}

/// The mode Git gives a gitlink in its index, as [`look_at_nested`] tests it (the exact value: a
/// gitlink of another mode is entered by that walk and looked at, a superset of what Git's
/// untracked listing probes).
const GITLINK_MODE: u32 = 0o160_000;

/// `ENAMETOOLONG`: 36 on Linux, 63 on the BSDs and macOS. A look that meets it on a name refuses
/// with [`Indirection::NameTooLong`] (lane C2.10b, KI-328), the refusal it gave before under
/// another name: what is answered and what is refused do not change.
const NAME_TOO_LONG: i32 = if cfg!(target_os = "linux") { 36 } else { 63 };

/// The type bits of an index mode (`S_IFMT`).
const TYPE_BITS: u32 = 0o170_000;
/// The type bits of a regular file, a symbolic link and a gitlink in an index mode: the types Git
/// 2.56.1 reads in a work tree (`ce_mode` of another type stops it, "unsupported `ce_mode`").
const REGULAR_TYPE: u32 = 0o100_000;
/// See [`REGULAR_TYPE`].
const LINK_TYPE: u32 = 0o120_000;
/// See [`REGULAR_TYPE`].
const GITLINK_TYPE: u32 = 0o160_000;

/// Whether the working-tree entry of the tracked path `path` under `top` is a directory, by
/// `lstat` (its components resolved as Git's `lstat` of the relative name resolves them; the
/// entry itself never followed): Git 2.56.1 reads a directory standing where the index has a
/// regular file or a symbolic link as a submodule, and resolves its HEAD through `<path>/.git`
/// (`diff-lib.c` `check_removed`, `resolve_gitlink_ref`; measured: an outside HEAD's commit id
/// in a working-tree answer, lane STREAM finding 3). Nothing there (`NotFound`, not a
/// directory on the way, a loop of links) or no search permission on the way: not a directory
/// to Git either. A name too long for this process's absolute path is refused unless Git's
/// relative name is too long as well (4,096 bytes or more, or a component of more than 255);
/// any other error: refused as not looked at.
fn entry_is_a_directory(top: &Path, path: &[u8]) -> Result<bool, ListingStop> {
    /// `ELOOP` and `ENAMETOOLONG`: Linux's numbers, else the BSDs' and macOS's.
    const ELOOP: i32 = if cfg!(target_os = "linux") { 40 } else { 62 };
    const ENAMETOOLONG: i32 = if cfg!(target_os = "linux") { 36 } else { 63 };
    match std::fs::symlink_metadata(top.join(path_from_bytes(path.to_vec()))) {
        Ok(found) => Ok(found.is_dir()),
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound
                    | std::io::ErrorKind::NotADirectory
                    | std::io::ErrorKind::PermissionDenied
            ) || error.raw_os_error() == Some(ELOOP) =>
        {
            Ok(false)
        }
        Err(error)
            if error.raw_os_error() == Some(ENAMETOOLONG)
                && (path.len() >= 4096
                    || path
                        .split(|&byte| byte == b'/')
                        .any(|part| part.len() > 255)) =>
        {
            Ok(false)
        }
        Err(error) if error.raw_os_error() == Some(NAME_TOO_LONG) => Err(ListingStop::TooLong),
        Err(_) => Err(ListingStop::Unlooked),
    }
}

/// The type of each entry of one directory at a time, for [`Gitlinks`]: one `read_dir` of a
/// tracked path's parent (each entry's own type, the entry never followed: what `lstat` of that
/// path gives) in place of an `lstat` per tracked path, which tripled a working-tree read of
/// 100,000 files (lane STREAM, F1's cost). The read answers only for a name it listed byte for
/// byte; a name it did not list is looked at by [`entry_is_a_directory`] itself, since on a case-
/// or normalization-insensitive file system Git's `lstat` of `M` finds the directory `m` that the
/// read lists only as `m` (review of STREAM, C-H1: macOS's default; reproduced on a Linux
/// casefold directory, an outside HEAD's commit id in the answer). Where the listing cannot stand
/// for the `lstat` (the parent cannot be read, an entry's type cannot be read, its entries pass
/// [`INDEX_KEPT_MOST`] counted, a name `""`, `.` or `..`, or a parent listed before, which is not
/// listed again), the path is looked at by [`entry_is_a_directory`] too. A parent that does not
/// exist, is not a directory or is a loop of links has nothing beneath it, as `lstat` finds.
struct DirectoryTypes {
    /// The parent listed last, relative to the top, and each name it holds with whether that
    /// entry is a directory (`None`: not listed; each path under it is looked at by `lstat`).
    parent: Option<Vec<u8>>,
    entries: Option<std::collections::HashMap<Vec<u8>, bool>>,
    /// The parent confirmed last to be reached from the top through directories only, each
    /// component by `lstat` and none a symbolic link ([`DirectoryTypes::way`]); and the shortest
    /// prefix found last that ends the way (a link, a non-directory, nothing there).
    plain: Option<Vec<u8>>,
    ended: Option<Vec<u8>>,
    /// Set when the read is given up: a directory read stops (and stands for nothing).
    halt: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Hashes of the parents listed so far (a collision only sends a path to `lstat`), at most
    /// [`LISTED_MOST`].
    listed: std::collections::HashSet<u64>,
    hasher: std::collections::hash_map::RandomState,
}

/// The most parents [`DirectoryTypes`] remembers as listed; past it, a path under a parent not
/// listed last is looked at by `lstat`.
const LISTED_MOST: usize = 1 << 20;

impl DirectoryTypes {
    fn new() -> Self {
        Self {
            parent: None,
            entries: None,
            plain: None,
            ended: None,
            halt: None,
            listed: std::collections::HashSet::new(),
            hasher: std::collections::hash_map::RandomState::new(),
        }
    }

    /// Whether the working-tree entry of the tracked path `path` under `top` is a directory, as
    /// [`entry_is_a_directory`] answers it.
    fn is_directory(&mut self, top: &Path, path: &[u8]) -> Result<bool, ListingStop> {
        use std::hash::BuildHasher as _;
        let (parent, name) = match path.iter().rposition(|&byte| byte == b'/') {
            Some(at) => (&path[..at], &path[at + 1..]),
            None => (&b""[..], path),
        };
        // (review of STREAM, C-M1 b, C-M2, C-M3: nothing is read through a symbolic link on the
        // way. Git 2.56.1's `diff-lib.c` `check_removed` (lines 42 to 78) takes an entry with a
        // symbolic link in a leading component as removed (`has_symlink_leading_path`, line 56)
        // before it would resolve a repository at it (lines 58 to 75), and `read-cache.c`
        // `refresh_cache_ent` (line 1405) does the same before its `lstat`: such an entry is not a
        // directory to Git, and is neither listed nor `lstat`ed here. The round's first build
        // listed the directory a link led to, outside the roots too, and refused a repository the
        // base answered.)
        if !self.way(top, parent)? {
            return Ok(false);
        }
        if matches!(name, b"" | b"." | b"..") {
            return entry_is_a_directory(top, path);
        }
        if self.parent.as_deref() != Some(parent) {
            let key = self.hasher.hash_one(parent);
            if self.listed.contains(&key) || self.listed.len() >= LISTED_MOST {
                return entry_is_a_directory(top, path);
            }
            self.listed.insert(key);
            self.parent = Some(parent.to_vec());
            self.entries = entry_types(
                &top.join(path_from_bytes(parent.to_vec())),
                INDEX_KEPT_MOST,
                self.halt.as_deref(),
            );
        }
        // (only a name the read listed byte for byte is answered from it: review of STREAM, C-H1)
        match self.entries.as_ref().and_then(|entries| entries.get(name)) {
            Some(&is_dir) => Ok(is_dir),
            None => entry_is_a_directory(top, path),
        }
    }
}

impl DirectoryTypes {
    /// Whether every component of `parent` (relative to the top; empty: the top itself) is a
    /// directory by `lstat`, none a symbolic link: the way Git's `lstat` of a path under it takes
    /// with no link to follow. `false` where a component is a symbolic link (Git takes the entry
    /// as removed, `has_symlink_leading_path`), is not a directory, or is not there, or may not be
    /// searched (Git's own `lstat` of the entry fails there: nothing resolved); a name too long
    /// for this process's absolute path but not for Git's relative one, or any other error,
    /// refuses as not looked at. Components already confirmed for the parent before are not
    /// looked at again; a prefix found to end the way ends it for every path under it.
    fn way(&mut self, top: &Path, parent: &[u8]) -> Result<bool, ListingStop> {
        /// `ELOOP` and `ENAMETOOLONG`: Linux's numbers, else the BSDs' and macOS's.
        const ELOOP: i32 = if cfg!(target_os = "linux") { 40 } else { 62 };
        const ENAMETOOLONG: i32 = if cfg!(target_os = "linux") { 36 } else { 63 };
        // `path` lies strictly under `prefix`
        let under = |prefix: &[u8], path: &[u8]| {
            path.len() > prefix.len() && path.starts_with(prefix) && path[prefix.len()] == b'/'
        };
        if parent.is_empty() {
            return Ok(true);
        }
        if let Some(ended) = &self.ended
            && (ended == parent || under(ended, parent))
        {
            return Ok(false);
        }
        let mut start = 0;
        loop {
            let end = parent[start..]
                .iter()
                .position(|&byte| byte == b'/')
                .map_or(parent.len(), |at| start + at);
            let prefix = &parent[..end];
            // (a prefix of the parent confirmed last is confirmed)
            let known = self
                .plain
                .as_deref()
                .is_some_and(|plain| plain == prefix || under(prefix, plain));
            if !known {
                let ends =
                    match std::fs::symlink_metadata(top.join(path_from_bytes(prefix.to_vec()))) {
                        Ok(found) => !found.file_type().is_dir(),
                        Err(error)
                            if matches!(
                                error.kind(),
                                std::io::ErrorKind::NotFound
                                    | std::io::ErrorKind::NotADirectory
                                    | std::io::ErrorKind::PermissionDenied
                            ) || error.raw_os_error() == Some(ELOOP) =>
                        {
                            true
                        }
                        Err(error)
                            if error.raw_os_error() == Some(ENAMETOOLONG)
                                && (prefix.len() >= 4096
                                    || prefix
                                        .split(|&byte| byte == b'/')
                                        .any(|part| part.len() > 255)) =>
                        {
                            true
                        }
                        Err(error) if error.raw_os_error() == Some(NAME_TOO_LONG) => {
                            return Err(ListingStop::TooLong);
                        }
                        Err(_) => return Err(ListingStop::Unlooked),
                    };
                if ends {
                    self.ended = Some(prefix.to_vec());
                    return Ok(false);
                }
            }
            if end == parent.len() {
                self.plain = Some(parent.to_vec());
                return Ok(true);
            }
            start = end + 1;
        }
    }
}

/// The bytes [`entry_types`] counts for an entry beyond its name: about what the map holds for it
/// (the name's vector header, its allocation's least size, the table's slot; review of STREAM,
/// C-L2: the name bytes alone undercounted a directory of many short names about tenfold).
const ENTRY_COUNTED: usize = 64;

/// Each entry of `dir` by one `read_dir`, with whether it is a directory ([`DirectoryTypes`]):
/// empty where `dir` does not exist, is not a directory, or is a loop of links; `None` where it
/// cannot stand for an `lstat` of each path under it (its names and [`ENTRY_COUNTED`] bytes each
/// passing `most`, [`INDEX_KEPT_MOST`] for a read).
fn entry_types(
    dir: &Path,
    most: usize,
    halt: Option<&std::sync::atomic::AtomicBool>,
) -> Option<std::collections::HashMap<Vec<u8>, bool>> {
    /// `ELOOP`: Linux's number, else the BSDs' and macOS's.
    const ELOOP: i32 = if cfg!(target_os = "linux") { 40 } else { 62 };
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) || error.raw_os_error() == Some(ELOOP) =>
        {
            return Some(std::collections::HashMap::new());
        }
        Err(_) => return None,
    };
    let mut types = std::collections::HashMap::new();
    let mut bytes = 0_usize;
    for (at, entry) in entries.enumerate() {
        // (the flag is read every 1,024 entries: a read given up stops here, standing for nothing)
        if at % 1024 == 0 && halt.is_some_and(|halt| halt.load(std::sync::atomic::Ordering::SeqCst))
        {
            return None;
        }
        let entry = entry.ok()?;
        // (`DirEntry::file_type` is the entry's own type, never followed)
        let is_dir = entry.file_type().ok()?.is_dir();
        let name = entry.file_name().into_encoded_bytes();
        bytes += name.len() + ENTRY_COUNTED;
        if bytes > most {
            return None;
        }
        types.insert(name, is_dir);
    }
    Some(types)
}

/// The gitlinks of a streamed index listing, in the listing's order, for [`look_at_submodules`]:
/// each kept as the bytes of its path it does not share with the gitlink before it (a 4-byte
/// shared length, a 4-byte rest length, the rest). Each costs at most 8 bytes more than its path,
/// and its record cost at least 50 bytes more, so the gitlinks of a listing the earlier 64 MiB
/// budget held fit [`INDEX_KEPT_MOST`].
///
/// A gitlink is a record whose mode has a gitlink's type bits, whatever its other bits, as Git
/// tests it (`S_ISGITLINK`; register KI-339: a gitlink of mode `160755` was skipped, and Git read
/// its outside HEAD). With `top`, a record of a regular file or a symbolic link whose
/// working-tree entry is a directory is kept too, since Git reads that directory as a submodule
/// ([`entry_is_a_directory`]); a record of any other type stops the listing ([`ListingStop::Mode`]).
struct Gitlinks {
    coded: Vec<u8>,
    last: Vec<u8>,
    most: usize,
    top: Option<PathBuf>,
    types: DirectoryTypes,
}

impl Gitlinks {
    fn new(most: usize) -> Self {
        Self {
            coded: Vec::new(),
            last: Vec::new(),
            most,
            top: None,
            types: DirectoryTypes::new(),
        }
    }

    /// [`Self::new`], looking at each regular file's and symbolic link's working-tree entry
    /// under `top`.
    fn under(most: usize, top: &Path) -> Self {
        Self {
            top: Some(top.to_path_buf()),
            ..Self::new(most)
        }
    }

    /// The gitlinks' paths, in order.
    fn paths(&self) -> GitlinkPaths<'_> {
        GitlinkPaths {
            coded: &self.coded,
            path: Vec::new(),
        }
    }
}

impl KeepRecords for Gitlinks {
    fn halt_with(&mut self, halt: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        self.types.halt = Some(halt);
    }

    fn record(&mut self, mode: u32, path: &[u8]) -> Result<(), ListingStop> {
        match (mode & TYPE_BITS, &self.top) {
            (GITLINK_TYPE, _) => {}
            (REGULAR_TYPE | LINK_TYPE, Some(top)) => {
                if !self.types.is_directory(top, path)? {
                    return Ok(());
                }
            }
            (REGULAR_TYPE | LINK_TYPE, None) => return Ok(()),
            _ => return Err(ListingStop::Mode),
        }
        let shared = self
            .last
            .iter()
            .zip(path)
            .take_while(|(a, b)| a == b)
            .count();
        let rest = &path[shared..];
        let (Ok(shared_len), Ok(rest_len)) = (u32::try_from(shared), u32::try_from(rest.len()))
        else {
            return Err(ListingStop::Kept);
        };
        if self.coded.len() + 8 + rest.len() > self.most {
            return Err(ListingStop::Kept);
        }
        self.coded.extend_from_slice(&shared_len.to_le_bytes());
        self.coded.extend_from_slice(&rest_len.to_le_bytes());
        self.coded.extend_from_slice(rest);
        self.last.truncate(shared);
        self.last.extend_from_slice(rest);
        Ok(())
    }
}

/// [`Gitlinks::paths`].
struct GitlinkPaths<'a> {
    coded: &'a [u8],
    path: Vec<u8>,
}

impl Iterator for GitlinkPaths<'_> {
    type Item = Vec<u8>;

    fn next(&mut self) -> Option<Vec<u8>> {
        let word = |at: &[u8]| -> Option<usize> {
            Some(u32::from_le_bytes(at.get(..4)?.try_into().ok()?) as usize)
        };
        let shared = word(self.coded)?;
        let rest = word(self.coded.get(4..)?)?;
        let bytes = self.coded.get(8..8 + rest)?;
        self.path.truncate(shared);
        self.path.extend_from_slice(bytes);
        self.coded = &self.coded[8 + rest..];
        Some(self.path.clone())
    }
}

/// The directories of the tracked paths of a streamed index listing, and its gitlinks, for
/// [`look_at_nested`] (lane STREAM, KI-340): a tree of names, each name kept once under its parent
/// (C2.10 kept every directory prefix of every path as its own full path: a 1.2 MB listing of
/// 300 deep paths held 1.2 GB). A directory is the path before any `/` of a listed path (of every
/// record), a gitlink a listed path whose mode is [`GITLINK_MODE`]; `/` splits a path as the
/// earlier prefixes did, so the same paths are found. What it keeps is counted as it is held (the
/// names, [`TRACKED_NODE`] bytes a node, four bytes a slot of its table) and bounded by `most`.
struct Tracked {
    names: Vec<u8>,
    nodes: Vec<TreeNode>,
    /// Open addressing over `nodes` by parent and name; [`EMPTY`] is free; never more than half
    /// full.
    slots: Vec<u32>,
    hasher: std::collections::hash_map::RandomState,
    most: usize,
}

/// One name of [`Tracked`].
#[derive(Clone, Copy)]
struct TreeNode {
    parent: u32,
    start: u32,
    len: u32,
    flags: u8,
}

/// The bytes [`Tracked`] counts for one node.
const TRACKED_NODE: usize = std::mem::size_of::<TreeNode>();
/// A free slot of [`Tracked::slots`].
const EMPTY: u32 = u32::MAX;
/// [`TreeNode::flags`]: a directory of a tracked path.
const TRACKED_DIR: u8 = 1;
/// [`TreeNode::flags`]: a gitlink.
const TRACKED_GITLINK: u8 = 2;

impl Tracked {
    /// The tree's root, the work tree's top.
    const ROOT: u32 = 0;

    fn new(most: usize) -> Self {
        Self {
            names: Vec::new(),
            nodes: vec![TreeNode {
                parent: EMPTY,
                start: 0,
                len: 0,
                flags: 0,
            }],
            slots: vec![EMPTY; 1024],
            hasher: std::collections::hash_map::RandomState::new(),
            most,
        }
    }

    /// The bytes held: names, nodes and slots.
    fn kept(&self) -> usize {
        self.names.len() + self.nodes.len() * TRACKED_NODE + self.slots.len() * 4
    }

    fn slot(&self, parent: u32, name: &[u8]) -> usize {
        use std::hash::BuildHasher as _;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a hash: only its low bits pick a slot"
        )]
        let start = self.hasher.hash_one((parent, name)) as usize;
        start & (self.slots.len() - 1)
    }

    fn name(&self, node: TreeNode) -> &[u8] {
        &self.names[node.start as usize..(node.start + node.len) as usize]
    }

    /// The child `name` of `parent`, if listed.
    fn child(&self, parent: u32, name: &[u8]) -> Option<u32> {
        let mut at = self.slot(parent, name);
        loop {
            let id = self.slots[at];
            if id == EMPTY {
                return None;
            }
            let node = self.nodes[id as usize];
            if node.parent == parent && self.name(node) == name {
                return Some(id);
            }
            at = (at + 1) & (self.slots.len() - 1);
        }
    }

    /// The child `name` of `parent`, added if not listed; `None` past `most`.
    fn add(&mut self, parent: u32, name: &[u8]) -> Option<u32> {
        if let Some(id) = self.child(parent, name) {
            return Some(id);
        }
        let grow = self.nodes.len() * 2 > self.slots.len();
        let more = name.len() + TRACKED_NODE + if grow { self.slots.len() * 4 } else { 0 };
        if self.kept() + more > self.most {
            return None;
        }
        let id = u32::try_from(self.nodes.len()).ok()?;
        let start = u32::try_from(self.names.len()).ok()?;
        let len = u32::try_from(name.len()).ok()?;
        self.names.extend_from_slice(name);
        self.nodes.push(TreeNode {
            parent,
            start,
            len,
            flags: 0,
        });
        if grow {
            self.slots = vec![EMPTY; self.slots.len() * 2];
            for old in 1..=id {
                self.place(old);
            }
        } else {
            self.place(id);
        }
        Some(id)
    }

    fn place(&mut self, id: u32) {
        let node = self.nodes[id as usize];
        let mut at = self.slot(node.parent, self.name(node));
        while self.slots[at] != EMPTY {
            at = (at + 1) & (self.slots.len() - 1);
        }
        self.slots[at] = id;
    }

    fn flags(&self, id: u32) -> u8 {
        self.nodes[id as usize].flags
    }
}

impl KeepRecords for Tracked {
    fn record(&mut self, mode: u32, path: &[u8]) -> Result<(), ListingStop> {
        let gitlink = mode == GITLINK_MODE;
        let mut parts = path.split(|&byte| byte == b'/').peekable();
        let mut node = Self::ROOT;
        while let Some(part) = parts.next() {
            let last = parts.peek().is_none();
            if last && !gitlink {
                break;
            }
            let Some(id) = self.add(node, part) else {
                return Err(ListingStop::Kept);
            };
            self.nodes[id as usize].flags |= if last { TRACKED_GITLINK } else { TRACKED_DIR };
            node = id;
        }
        Ok(())
    }
}

fn os_arg(path: &GitPath) -> Result<OsString, GitAcquireError> {
    path.to_os_string()
        .ok_or_else(|| GitAcquireError::InvalidSelection {
            detail: "untracked path is not representable on this platform".to_owned(),
        })
}

#[cfg(unix)]
pub(crate) fn path_from_bytes(bytes: Vec<u8>) -> PathBuf {
    use std::os::unix::ffi::OsStringExt as _;
    PathBuf::from(OsString::from_vec(bytes))
}

#[cfg(not(unix))]
pub(crate) use utf8_path_from_bytes as path_from_bytes;

/// Off Unix a path is text: valid UTF-8 (the usual case) is reused without a copy, and anything
/// else is decoded lossily. Unix test builds compile it too, so its tests run on Unix CI.
#[cfg(any(not(unix), test))]
pub(crate) fn utf8_path_from_bytes(bytes: Vec<u8>) -> PathBuf {
    PathBuf::from(
        String::from_utf8(bytes)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
    )
}

/// Where a repository keeps its data: its top level, its Git directory and its common directory
/// (they differ for a linked worktree, or a `.git` file pointing elsewhere), and whether its object
/// store borrows from another (`objects/info/alternates`). A caller that may read only some
/// directories checks all three, not only the top level: a `.git` file inside an allowed root
/// can point at a repository outside it (bug hunt 2026-10-28, H2-02).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryDirs {
    /// The working tree's top level.
    pub top: PathBuf,
    /// The Git directory (`git rev-parse --absolute-git-dir`).
    pub git_dir: PathBuf,
    /// The common directory shared by linked worktrees (`git rev-parse --git-common-dir`).
    pub common_dir: PathBuf,
    /// The object store lists alternates.
    pub has_alternates: bool,
}

/// The version line Git reports (`git version 2.51.0`), run the way an acquisition runs Git: the
/// same program, environment and time limit, from `cwd` (no repository is needed). Health checks
/// use it to tell whether Git inputs can work at all.
///
/// # Errors
/// Any [`GitAcquireError`] from running Git: not found, timed out, or a failing exit.
pub fn git_version(cwd: &Path, options: &GitAcquireOptions) -> Result<String, GitAcquireError> {
    let runner = Runner {
        options,
        cwd: cwd.to_path_buf(),
        deadline: deadline_after(options.time_limit),
        config_env: Vec::new(),
        scope: AllowanceScope::new(),
    };
    let out = runner.run("git version", &[OsStr::new("version")], &[0], 4096)?;
    Ok(String::from_utf8_lossy(&out).trim().to_owned())
}

/// Resolve [`RepositoryDirs`] for the repository containing `repo`, every path canonical.
///
/// # Errors
/// Any [`GitAcquireError`] from running Git or resolving its answer.
pub fn repository_dirs(
    repo: &Path,
    options: &GitAcquireOptions,
) -> Result<RepositoryDirs, GitAcquireError> {
    let runner = Runner {
        options,
        cwd: repo.to_path_buf(),
        deadline: deadline_after(options.time_limit),
        config_env: Vec::new(),
        scope: AllowanceScope::new(),
    };
    let out = runner.run(
        "git rev-parse",
        &[
            OsStr::new("rev-parse"),
            OsStr::new("--show-toplevel"),
            OsStr::new("--absolute-git-dir"),
            OsStr::new("--git-common-dir"),
        ],
        &[0],
        64 * 1024,
    )?;
    dirs_named(repo, out)
}

/// The directories `git rev-parse --show-toplevel --absolute-git-dir --git-common-dir` named, run
/// from `repo`, read from its standard output `out`.
fn dirs_named(repo: &Path, out: Vec<u8>) -> Result<RepositoryDirs, GitAcquireError> {
    let text = String::from_utf8(out).map_err(|_| GitAcquireError::InvalidSelection {
        detail: "the repository's directories are not UTF-8".to_owned(),
    })?;
    let lines: Vec<&str> = text.lines().collect();
    let [top, git_dir, common] = lines[..] else {
        return Err(GitAcquireError::InvalidSelection {
            detail: "git rev-parse did not name the repository's directories".to_owned(),
        });
    };
    let canonical = |path: PathBuf| {
        std::fs::canonicalize(&path).map_err(|e| GitAcquireError::InvalidSelection {
            detail: format!("cannot resolve {}: {e}", path.display()),
        })
    };
    let top = canonical(PathBuf::from(top))?;
    // A relative common directory is relative to the directory Git ran in.
    let common_dir = canonical(repo.join(common))?;
    Ok(RepositoryDirs {
        has_alternates: common_dir.join("objects/info/alternates").exists(),
        top,
        git_dir: canonical(PathBuf::from(git_dir))?,
        common_dir,
    })
}

/// What a door's one bounded repository discovery found ([`repository_discovery`]; lane CFGHOOK
/// of 0.11.2, Vesper's answers 5 and 6). A refusal is the discovery's error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepositoryDiscovery {
    /// The identity for the door's configuration listing and the starting top-level path for later
    /// repository work there. Inside an answer-producing door, `judge_patch::source` can ask Git
    /// again for the top level from that starting path; that re-resolved identity is not bound to
    /// these directories. The separate one-shot acquisition path calls `git_acquire::acquire`,
    /// which can resolve the top level and common directory again, but it is not the door's
    /// re-resolution (stated limit L3b, register KI-438; Vesper's answer 7).
    Repository(RepositoryDirs),
    /// The admitted Git, with this exact discovery, accepted no repository: it exited 128, wrote
    /// nothing on its standard output and, under `LC_ALL=C`, exactly one complete no-repository
    /// message audited for its admitted row (`no_repository_message`). This does not say that
    /// no `.git` entry exists: an empty or damaged `.git` can give the same answer.
    NoRepositoryAccepted,
}

/// The arguments of the discovery: the working tree's top level, the Git directory and the
/// common directory.
const DISCOVERY_ARGS: [&str; 4] = [
    "rev-parse",
    "--show-toplevel",
    "--absolute-git-dir",
    "--git-common-dir",
];

/// The oldest Git whose two no-repository messages were read for this release: `setup.c` and
/// `usage.c` at the release tag of every minor from v2.26.0 to v2.56.0, and at v2.53.1, v2.54.1,
/// v2.55.1 and v2.56.1, of Git's public source carry the same two format strings and the same
/// report routine. An older Git's answer is not classified.
const NO_REPOSITORY_READ_FROM: (u32, u32) = (2, 26);

/// Git's whole answer, under `LC_ALL=C`, where its discovery stopped at its ceiling: `die()` of
/// `setup.c` with the `fatal: ` prefix and one newline (`usage.c`, `vfreportf`).
const NO_REPOSITORY_PLAIN: &[u8] =
    b"fatal: not a git repository (or any of the parent directories): .git\n";

/// Git's whole answer, under `LC_ALL=C`, where its discovery stopped at a file-system boundary:
/// these two fixed parts with the mount point between them.
const NO_REPOSITORY_AT_MOUNT: (&[u8], &[u8]) = (
    b"fatal: not a git repository (or any parent up to mount point ",
    b")\nStopping at filesystem boundary (GIT_DISCOVERY_ACROSS_FILESYSTEM not set).\n",
);

/// Whether `stderr` is byte for byte one of Git's two audited no-repository messages (Vesper's
/// answer 6, conditions 4 and 5): [`NO_REPOSITORY_PLAIN`], or [`NO_REPOSITORY_AT_MOUNT`] with
/// every fixed byte present and between them a nonempty absolute path of display-safe text with no
/// tab. The path is used only to recognize the message: it is never opened or trusted as identity.
fn no_repository_message(stderr: &[u8]) -> bool {
    if stderr == NO_REPOSITORY_PLAIN {
        return true;
    }
    let (before, after) = NO_REPOSITORY_AT_MOUNT;
    let Some(mount) = stderr
        .strip_prefix(before)
        .and_then(|rest| rest.strip_suffix(after))
    else {
        return false;
    };
    std::str::from_utf8(mount).is_ok_and(|mount| {
        mount.starts_with('/')
            && !mount.contains('\t')
            && matches!(
                deep_diff_forge_core::display_safe(mount),
                std::borrow::Cow::Borrowed(_)
            )
    })
}

/// Whether the Git `options` run was admitted by an audited row whose no-repository messages were
/// read ([`NO_REPOSITORY_READ_FROM`]): not a minor admitted only at start-up
/// (`--allow-unaudited-git-minor`). The admission of this request was decided before the
/// discovery ran: this reads that decision again and runs nothing.
fn messages_audited(options: &GitAcquireOptions) -> bool {
    use deep_diff_forge_core::git_admission::{How, require_under};
    let base = match &options.environment {
        GitEnvironment::Refused(_) => return false,
        GitEnvironment::Inherited => Base::Inherited,
        GitEnvironment::Named(kept) => Base::Named(kept),
    };
    require_under(
        &options.git_program,
        base,
        &options.env,
        std::time::Duration::ZERO,
    )
    .is_ok_and(|admitted| {
        admitted.how != How::Unaudited
            && (admitted.version.major, admitted.version.minor) >= NO_REPOSITORY_READ_FROM
    })
}

/// A door's one bounded repository discovery (lane CFGHOOK of 0.11.2, Vesper's answers 5 and
/// 6): `git rev-parse` as [`repository_dirs`] runs it, with `LC_ALL=C` set last, classified once.
/// Exit 0 with a directory response accepted by `dirs_named` yields `Repository`. Exit 128 with
/// nothing on the standard output and
/// exactly one audited no-repository message (`no_repository_message`) from an audited row
/// (`messages_audited`) is [`RepositoryDiscovery::NoRepositoryAccepted`]; everything else is
/// refused: another status, a signal, a byte on the standard output, any other or changed
/// message, output over its budget, the time limit.
///
/// # Errors
/// The refusal: the run's own error, or [`GitAcquireError::CommandFailed`] with Git's words.
pub fn repository_discovery(
    repo: &Path,
    options: &GitAcquireOptions,
) -> Result<RepositoryDiscovery, GitAcquireError> {
    let runner = Runner {
        options,
        cwd: repo.to_path_buf(),
        deadline: deadline_after(options.time_limit),
        // the messages are read in the `C` locale: set after the options' own environment
        config_env: vec![(OsString::from("LC_ALL"), OsString::from("C"))],
        scope: AllowanceScope::new(),
    };
    let args = DISCOVERY_ARGS.map(OsStr::new);
    let done = runner.output("git rev-parse", &args, &[0, 128], 64 * 1024)?;
    if done.code == 0 {
        return dirs_named(repo, done.stdout).map(RepositoryDiscovery::Repository);
    }
    if done.stdout.is_empty() && no_repository_message(&done.stderr) && messages_audited(options) {
        return Ok(RepositoryDiscovery::NoRepositoryAccepted);
    }
    Err(GitAcquireError::CommandFailed {
        command: "git rev-parse",
        code: Some(done.code),
        stderr: String::from_utf8_lossy(&done.stderr).trim().to_owned(),
    })
}

/// Why [`look_inside`] refuses a repository (lane C2 of 0.11.2, C2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Indirection {
    /// The working tree's `.git`, or an entry under the Git directory or the common directory,
    /// is a symbolic link, a FIFO or a device: the layout `git-new-workdir`
    /// makes, and one that sends Git to another repository's objects, refs or index.
    Link,
    /// The Git directory contains a `reftable/tables.list` entry (what Git's reftable backend
    /// writes; an ordinary file there too), which the look does not inspect.
    RefStorage,
    /// The directories hold more entries than [`LOOK_ENTRIES`] or are deeper than
    /// [`LOOK_DEPTH`], an entry could not be read, or the time limit ran out.
    Unlooked,
    /// A checked-out submodule's own Git directory, which a working-tree read reads its `HEAD`
    /// through, lies outside what the caller allows, holds a symbolic link, a FIFO or a device,
    /// keeps its refs in a reftable, or could not be looked through within the bounds
    /// ([`look_at_submodules`], lane C2 of 0.11.2, C2.8).
    Submodule,
    /// A directory on the way from the working tree's top to a path the read compares is a
    /// symbolic link that resolves outside what the caller allows, or does not resolve: Git opens
    /// `<directory>/.gitattributes` through it, in every selection ([`acquire_within`], lane C2.10
    /// of 0.11.2, KI-297).
    LinkOnTheWay,
    /// The directories on the way to the paths the read compares could not be looked at: an
    /// `lstat` failed other than with "no such entry" or "not a directory", a listed path was not
    /// one Git writes, or the time limit ran out ([`acquire_within`], KI-297).
    WayUnlooked,
    /// With untracked files, a listed untracked entry is a symbolic link that resolves to a FIFO,
    /// or was found to be a FIFO when its type was looked at: `git diff --no-index` reads it as a
    /// pipe instead of reviewing the link as a link ([`acquire_within`], lane C2.10 of 0.11.2,
    /// KI-308). (A FIFO already present is not listed by Git: absent from the answer, not opened.)
    UntrackedPipe,
    /// A path in the working tree, or a directory on the way to one, could not be looked at
    /// because its absolute name is too long for this system (`ENAMETOOLONG`: 4,096 bytes or more
    /// on Linux, 1,024 on macOS), in the submodule look, the look on the way or the nested look
    /// (lane C2.10b, KI-328; before, the same refusal as [`Self::Submodule`],
    /// [`Self::WayUnlooked`] or [`Self::NestedUnlooked`]). An untracked entry's own name keeps
    /// [`Self::UntrackedUnlooked`], whose words name that cause.
    NameTooLong,
    /// With untracked files, a listed untracked entry could not be looked at: its `lstat`, or a
    /// link's `stat`, failed otherwise than by finding nothing there (a name of 4,096 bytes or
    /// more by its absolute path among them), so it is not given to Git ([`acquire_within`],
    /// review of C2.10, F1).
    UntrackedUnlooked,
    /// With untracked files, an untracked directory Git's listing looks into holds a `.git` that
    /// leads outside what the caller allows or does not resolve ([`acquire_within`], lane C2.10 of
    /// 0.11.2, KI-309).
    Nested,
    /// With untracked files, a nested repository's Git directory holds a `HEAD` Git would open
    /// that is neither a regular file nor a symbolic link, or a `commondir` that is not a regular
    /// file (a symbolic link among them), which this server does not read through
    /// ([`acquire_within`], review of C2.10, Astra M1).
    NestedEntry,
    /// With untracked files, the directories Git's listing looks into could not be looked at:
    /// more than [`NESTED_DIRS`], the time limit, an entry that could not be read, the index's
    /// listing past this server's bounds ([`INDEX_RECORD_MOST`], [`INDEX_KEPT_MOST`]), or a `git
    /// check-ignore` that failed ([`acquire_within`], KI-309).
    NestedUnlooked,
}

/// The most entries [`look_inside`] looks at; a repository with more is refused. 1,000,000 since
/// lane STREAM of 0.11.2 (register KI-035; 250,000 before, about 187,900 Git LFS objects in a
/// packed repository): measured on a real Git LFS store of 935,000 objects pinned at the bound, a
/// staged read answered at 1,000,000 entries in 0.88 to 0.91 s and refused at 1,000,001 in 0.67 to
/// 0.73 s, the server holding 7 MB at most (one exclusive turn, warm cache). Every entry is still
/// looked at: nothing under the Git directory is passed by name (ruling R2-1: an ordinary LFS
/// user's own filter reads and writes `.git/lfs` during working-tree reads).
pub const LOOK_ENTRIES: usize = 1_000_000;
/// The deepest directory under a Git directory that [`look_inside`] goes into; a deeper one
/// refuses the repository.
pub const LOOK_DEPTH: usize = 24;

/// Look, by `lstat` and never through a link, at what Git reads of a repository before it reads
/// content: the working tree's `.git` (a directory or a file, never a link), and every entry
/// under the Git directory and the common directory, each a directory, a regular file or a
/// socket (no symbolic link, FIFO or device; nothing is passed by name). A `reftable` directory with Git's
/// `tables.list` refuses the repository: its storage is not looked into. Within
/// [`LOOK_ENTRIES`], [`LOOK_DEPTH`] and the options' time limit, the deadline checked on entry,
/// every 1,024 entries and before the answer (one file-system call can outlast it); past one of
/// them the repository is refused, never passed (lane C2 of 0.11.2, C2.1:
/// `objects` and `refs` linked to a repository outside the allowed roots put its history in a
/// `review.change` answer).
///
/// What this closes is the enumerated static layouts. It is a look followed by a use: an entry
/// replaced after it is read by Git; a hard link is a regular file of the directory; and Git
/// reads files the repository's configuration names elsewhere (`include.path`,
/// `core.attributesFile`, `core.excludesFile`, `diff.orderFile`). A checked-out submodule's
/// own Git directory is looked at by [`look_at_submodules`], before a working-tree read. `SECURITY.md`'s threat table states them (L2a, L2b, L2c,
/// L3b).
///
/// It keeps what a later read must be bound to ([`Looked`], lane PIDX, C1): the worktree's Git
/// directory held open, and the identity of its `index` and of each `sharedindex.*` entry as the
/// walk found them.
///
/// # Errors
/// [`Indirection`], why the repository is refused.
pub fn look_inside(
    dirs: &RepositoryDirs,
    options: &GitAcquireOptions,
) -> Result<Looked, Indirection> {
    look_within(
        dirs,
        deadline_after(options.time_limit),
        LOOK_ENTRIES,
        LOOK_DEPTH,
    )
}

/// [`look_inside`] with its bounds given.
fn look_within(
    dirs: &RepositoryDirs,
    deadline: std::time::Instant,
    entries: usize,
    depth: usize,
) -> Result<Looked, Indirection> {
    // (the deadline is checked here, every 1,024 entries and before the answer: a look refuses
    // at a checkpoint past its deadline; one file-system call can itself outlast it. Review of
    // C2 part one, Astra M3)
    let passed = || deadline_after(std::time::Duration::ZERO) >= deadline;
    if passed() {
        return Err(Indirection::Unlooked);
    }
    match std::fs::symlink_metadata(dirs.top.join(".git")) {
        Ok(found) if found.is_dir() || found.is_file() => {}
        Ok(_) => return Err(Indirection::Link),
        // (a work tree another Git directory names through `core.worktree` has no `.git`)
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(Indirection::Unlooked),
    }
    let looked: Vec<&Path> = if dirs.git_dir.starts_with(&dirs.common_dir) {
        vec![&dirs.common_dir]
    } else if dirs.common_dir.starts_with(&dirs.git_dir) {
        vec![&dirs.git_dir]
    } else {
        vec![&dirs.git_dir, &dirs.common_dir]
    };
    // Git's reftable backend keeps its tables in a directory `reftable` with a `tables.list`;
    // a regular file or an empty directory of that name is an entry like any other (review of
    // C2 part one, Astra M1: a regular file named `reftable` refused a files-backend repository)
    for dir in &looked {
        if std::fs::symlink_metadata(dir.join("reftable/tables.list")).is_ok() {
            return Err(Indirection::RefStorage);
        }
    }
    // Lane PIDX, C1 (ruling 3 on row 1; Vesper's answers 1 and 2): the worktree's Git directory
    // is opened here, as a directory and without following its final component, and held; the
    // walk must walk that very directory (its identity by name before and after the walk is the
    // handle's), and it records the identity of `index` and of each `sharedindex.*` there.
    let (held, git_dir_id) = held_directory(&dirs.git_dir).ok_or(Indirection::Unlooked)?;
    let named = || {
        std::fs::symlink_metadata(&dirs.git_dir)
            .ok()
            .map(|found| identity(&found))
    };
    if named() != Some(git_dir_id) {
        return Err(Indirection::Unlooked);
    }
    let mut look = Look {
        left: entries,
        deepest: depth,
        deadline,
        record: Some(Record {
            git_dir: dirs.git_dir.clone(),
            seen: false,
            index: None,
            shared: Vec::new(),
        }),
    };
    for dir in looked {
        look.dir(dir, 0)?;
    }
    if passed() || named() != Some(git_dir_id) {
        return Err(Indirection::Unlooked);
    }
    let record = look
        .record
        .filter(|record| record.seen)
        .ok_or(Indirection::Unlooked)?;
    Ok(Looked {
        git_dir: held,
        git_dir_id,
        index: record.index,
        shared: record.shared,
    })
}

/// The device, inode and type of a file, as `lstat` or `fstat` gave them (lane PIDX, C1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileIdentity {
    /// `st_dev`.
    pub dev: u64,
    /// `st_ino`.
    pub ino: u64,
    /// The file's type.
    pub kind: std::fs::FileType,
}

/// The identity of what `found` describes.
fn identity(found: &std::fs::Metadata) -> FileIdentity {
    use std::os::unix::fs::MetadataExt as _;
    FileIdentity {
        dev: found.dev(),
        ino: found.ino(),
        kind: found.file_type(),
    }
}

/// The directory `dir`, opened read-only as a directory without following its final component,
/// and its identity by `fstat`; `None` where it cannot be opened so.
fn held_directory(dir: &Path) -> Option<(rustix::fd::OwnedFd, FileIdentity)> {
    use rustix::fs::OFlags;
    let held = rustix::fs::open(
        dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .ok()?;
    let file = std::fs::File::from(held);
    let id = identity(&file.metadata().ok()?);
    Some((rustix::fd::OwnedFd::from(file), id))
}

/// What [`look_inside`] keeps of the repository it looked at (lane PIDX, C1; ruling 3 on row 1,
/// Vesper's answers 1 and 2): the worktree's Git directory, held open as the walk found it, and
/// the identity the walk found for its `index` ("absent" where there is none) and for each
/// `sharedindex.*` entry there. A later read binds the index it uses to these, and opens it
/// through the held directory, never by a name resolved again.
#[derive(Debug)]
pub struct Looked {
    git_dir: rustix::fd::OwnedFd,
    git_dir_id: FileIdentity,
    index: Option<FileIdentity>,
    shared: Vec<(OsString, FileIdentity)>,
}

impl Looked {
    /// The worktree's Git directory, held open.
    #[must_use]
    pub fn git_dir(&self) -> rustix::fd::BorrowedFd<'_> {
        use rustix::fd::AsFd as _;
        self.git_dir.as_fd()
    }

    /// The held Git directory's identity, by `fstat` when it was opened.
    #[must_use]
    pub fn git_dir_identity(&self) -> FileIdentity {
        self.git_dir_id
    }

    /// The identity the walk found for the Git directory's `index`, or `None`: there was none.
    #[must_use]
    pub fn index(&self) -> Option<FileIdentity> {
        self.index
    }

    /// Each `sharedindex.*` entry of the Git directory the walk found, by name and identity.
    #[must_use]
    pub fn shared_indexes(&self) -> &[(OsString, FileIdentity)] {
        &self.shared
    }
}

/// What [`Look::dir`] records of the worktree's Git directory, the one named `git_dir`.
struct Record {
    git_dir: PathBuf,
    /// The walk went through `git_dir`.
    seen: bool,
    index: Option<FileIdentity>,
    shared: Vec<(OsString, FileIdentity)>,
}

/// What is left of [`look_within`]'s bounds, and what it records of the worktree's Git directory
/// (`None` for a submodule's: [`look_at_submodules`]).
struct Look {
    left: usize,
    deepest: usize,
    deadline: std::time::Instant,
    record: Option<Record>,
}

impl Look {
    fn dir(&mut self, dir: &Path, depth: usize) -> Result<(), Indirection> {
        if depth > self.deepest {
            return Err(Indirection::Unlooked);
        }
        let recording = self
            .record
            .as_ref()
            .is_some_and(|record| record.git_dir == dir);
        if let (true, Some(record)) = (recording, self.record.as_mut()) {
            record.seen = true;
        }
        for entry in std::fs::read_dir(dir).map_err(|_| Indirection::Unlooked)? {
            let entry = entry.map_err(|_| Indirection::Unlooked)?;
            if let (true, Some(record)) = (recording, self.record.as_mut()) {
                let name = entry.file_name();
                let shared = name.as_encoded_bytes().starts_with(b"sharedindex.");
                if name == "index" || shared {
                    // (`DirEntry::metadata` is an `lstat`: it does not follow a link)
                    let found = identity(&entry.metadata().map_err(|_| Indirection::Unlooked)?);
                    if shared {
                        record.shared.push((name, found));
                    } else {
                        record.index = Some(found);
                    }
                }
            }
            // (nothing is passed by name: round 2 passed `hooks` at the top, and a common
            // directory set under `hooks` by `commondir` was skipped whole, its links to another
            // repository followed; review of C2 round 2, C2-CL-R2-H1, closing ruling row 1)
            self.left = self.left.checked_sub(1).ok_or(Indirection::Unlooked)?;
            // (the clock is read once every 1,024 entries; `deadline_after` is its one door)
            if self.left.is_multiple_of(1024)
                && deadline_after(std::time::Duration::ZERO) >= self.deadline
            {
                return Err(Indirection::Unlooked);
            }
            // `DirEntry::file_type` does not follow a link
            let kind = entry.file_type().map_err(|_| Indirection::Unlooked)?;
            if kind.is_dir() {
                self.dir(&entry.path(), depth + 1)?;
            } else if !kind.is_file() && !is_socket(kind) {
                return Err(Indirection::Link);
            }
        }
        Ok(())
    }
}

/// Look at the Git directory of each submodule of the working tree `dirs` names, as
/// [`look_inside`] looks at the repository's own, before a working-tree read (lane C2 of 0.11.2,
/// C2.8; review of C2 part one, C2-CL-H2). Measured on 0.11.1 (`probes/c28_probe.py`): a
/// working-tree answer can carry the changed submodule's `HEAD`, read through that submodule's
/// own Git directory, also where that lies outside the allowed roots; only a working-tree read
/// reads a submodule's `HEAD` or content.
///
/// Which submodules: the index's gitlinks (a mode with a gitlink's type bits, at any stage: Git
/// tests `S_ISGITLINK`, and a gitlink of mode `160755` was skipped here while Git read its HEAD,
/// register KI-339), and every regular file or symbolic link of the index whose working-tree
/// entry is a directory, which Git reads as a submodule (lane STREAM, finding 3; an index entry
/// of any other type refuses), listed by one `git ls-files --stage` of the whole index, run with the checked `GIT_DIR` and `GIT_WORK_TREE`,
/// read as a stream that keeps the gitlinks only (lane STREAM of 0.11.2, KI-045; before, the
/// whole listing was read under a 64 MiB budget and a larger index refused): a record longer than
/// [`INDEX_RECORD_MOST`] or not in the form Git writes, or gitlinks that take more than
/// [`INDEX_KEPT_MOST`] to keep, refuse (no repository whose listing fit the earlier
/// budget). A gitlink whose working-tree entry is a regular file or a
/// symbolic link, or lies under a regular file, is passed: Git reads it as a type change or a
/// deletion, can open a regular file at the entry for its contents, does not descend into it as a
/// submodule, and reads nothing through a link at the entry (C2.8b; measured with Git 2.56.1); a
/// symbolic link in a component above the entry refuses. For each with a `<path>/.git` entry: that entry is a
/// directory, a link (followed), or a regular file whose prefix and final line ends `exact_name`
/// reads as Git does, keeping the name's bytes; the directory is then resolved by this server's own
/// rules; the Git directory it names must satisfy `allowed` before anything in it is opened; its
/// `commondir`,
/// where there is one, must be a regular file `exact_name` reads and name a directory that
/// satisfies `allowed`; each is then walked as [`look_inside`] walks (no symbolic link, FIFO or
/// device; nothing passed by name; no `reftable/tables.list`), unless it lies at or under a
/// directory already walked. Anything else refuses. The entry and depth bounds hold per walked
/// directory; one deadline, from the options' time limit, for the whole look, checked before
/// each gitlink and after each walk: a superproject with very many submodules is refused by the
/// time limit, not by a count.
/// A look followed by a use, as [`look_inside`] (`SECURITY.md`, L3b).
///
/// # Errors
/// The outer [`GitAcquireError`]: `git ls-files` failed. The inner [`Indirection::Submodule`]:
/// why the repository is refused.
pub fn look_at_submodules(
    dirs: &RepositoryDirs,
    options: &GitAcquireOptions,
    allowed: &dyn Fn(&Path) -> bool,
) -> Result<Result<(), Indirection>, GitAcquireError> {
    let deadline = deadline_after(options.time_limit);
    let mut pinned = options.clone();
    pinned.env.extend([
        (
            OsString::from("GIT_DIR"),
            dirs.git_dir.clone().into_os_string(),
        ),
        (
            OsString::from("GIT_WORK_TREE"),
            dirs.top.clone().into_os_string(),
        ),
    ]);
    // (lane STREAM, KI-045: read as a stream, keeping the gitlinks only; the whole listing was
    // read under a 64 MiB budget before, and a larger index was refused)
    let gitlinks = match (Runner {
        options: &pinned,
        cwd: dirs.top.clone(),
        deadline,
        config_env: Vec::new(),
        scope: AllowanceScope::new(),
    })
    .index_listing(Gitlinks::under(INDEX_KEPT_MOST, &dirs.top))?
    {
        Ok(gitlinks) => gitlinks,
        // (lane C2.10b, KI-328: a tracked path too long to look at by its absolute name was
        // refused with the submodule sentence, also where no submodule is there)
        Err(ListingStop::TooLong) => return Ok(Err(Indirection::NameTooLong)),
        Err(_) => return Ok(Err(Indirection::Submodule)),
    };
    let mut looked = vec![dirs.git_dir.clone(), dirs.common_dir.clone()];
    let passed = || deadline_after(std::time::Duration::ZERO) >= deadline;
    // (any stage, as package C2b has it: each matching index record is resolved; the stages of
    // an unmerged gitlink name one `<path>/.git`, and a directory already walked is not walked
    // again)
    for path in gitlinks.paths() {
        // In this order, per gitlink (review of part two, Astra A3-M6 and C2P2-CL-M1, ruling 3
        // row 3): the deadline; `lstat` of `<path>/.git`; the Git directory it names; that
        // directory under a root before anything in it is opened; its `commondir`; that one
        // under a root; the walks. The only reads are the two of `exact_name`, each of a regular
        // file by `lstat` and at most `NAME_FILE_MOST` bytes (a FIFO at `commondir` held a read
        // with no end).
        if passed() {
            return Ok(Err(Indirection::Submodule));
        }
        let relative = path_from_bytes(path);
        // (C2.8c: the way from the top to the gitlink's entry holds no symbolic link, the entry
        // itself included, looked at by `lstat` per component and never followed: a link there
        // had `<path>/.git` looked at and read where it led, outside the roots too, before any
        // roots check. Review of part two round 2, C2P2-CL-R2-M1; ruling 4 row 2. An entry
        // that does not exist is not checked out; Git reads a link there as a type change)
        match no_link_on_the_way(&dirs.top, &relative) {
            Way::Plain => {}
            // (C2.8b, KI-041: an entry that is a regular file, or lies under one, is read by Git
            // as a type change or a deletion: `ce_match_stat_basic` resolves a gitlink's HEAD
            // only for a directory, and `lstat` under a file fails with ENOTDIR; measured with
            // Git 2.56.1, Git opens a regular file at the entry for its contents and nothing
            // under it; above the entry, a read with untracked files reads it as untracked.
            // KI-042: an entry that is itself a symbolic link is a type change too, and Git
            // only `lstat`s it and reads the link's text; a link in a component above the entry
            // is refused, since Git opens `<component>/.gitattributes` through it, measured)
            Way::Absent | Way::File | Way::Link => continue,
            Way::Refused => return Ok(Err(Indirection::Submodule)),
            Way::TooLong => return Ok(Err(Indirection::NameTooLong)),
        }
        let at = dirs.top.join(&relative);
        let dotgit = at.join(".git");
        let kind = match std::fs::symlink_metadata(&dotgit) {
            Ok(found) => found.file_type(),
            // (not checked out: Git reads nothing of it)
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) if error.raw_os_error() == Some(NAME_TOO_LONG) => {
                return Ok(Err(Indirection::NameTooLong));
            }
            Err(_) => return Ok(Err(Indirection::Submodule)),
        };
        let Some(git_dir) = submodule_git_dir(&at, &dotgit, kind) else {
            return Ok(Err(Indirection::Submodule));
        };
        if !allowed(&git_dir) {
            return Ok(Err(Indirection::Submodule));
        }
        let named = git_dir.join("commondir");
        let common = match std::fs::symlink_metadata(&named) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => git_dir.clone(),
            Ok(found) if found.file_type().is_file() => {
                let Some(common) = named_dir(&git_dir, &named, b"") else {
                    return Ok(Err(Indirection::Submodule));
                };
                common
            }
            _ => return Ok(Err(Indirection::Submodule)),
        };
        if !allowed(&common) {
            return Ok(Err(Indirection::Submodule));
        }
        for dir in [git_dir, common] {
            // (a directory at or under one already walked is covered: every walk goes through
            // its whole tree and passes nothing by name. This stops being true the day a walk
            // omits any subtree: then such a directory must be walked by itself. Review of C2
            // part two, Vesper H1: with round 2's passed `hooks`, a submodule's Git directory
            // under it was taken as covered and its links outside were followed.)
            if looked.iter().any(|done| dir.starts_with(done)) {
                continue;
            }
            if std::fs::symlink_metadata(dir.join("reftable/tables.list")).is_ok() {
                return Ok(Err(Indirection::Submodule));
            }
            let mut look = Look {
                left: LOOK_ENTRIES,
                deepest: LOOK_DEPTH,
                deadline,
                record: None,
            };
            if look.dir(&dir, 0).is_err() || passed() {
                return Ok(Err(Indirection::Submodule));
            }
            looked.push(dir);
        }
    }
    if passed() {
        return Ok(Err(Indirection::Submodule));
    }
    Ok(Ok(()))
}

/// What [`no_link_on_the_way`] found on the way to a gitlink's entry.
enum Way {
    /// Every component a directory, none a link.
    Plain,
    /// A component does not exist: the gitlink is not checked out.
    Absent,
    /// The entry, or a component above it, is a regular file (by `lstat`): Git reads the gitlink
    /// as a type change or a deletion; it can open a regular file at the entry for its contents,
    /// and does not descend into it as a submodule (C2.8b).
    File,
    /// The entry itself is a symbolic link (by `lstat`; no component above it is one): Git reads
    /// the gitlink as a type change, `lstat`s the entry and reads the link's text, and opens
    /// nothing through it (C2.8b).
    Link,
    /// A component is a symbolic link, is not a directory where one goes on beneath it, or could
    /// not be looked at.
    Refused,
    /// A component could not be looked at because its absolute name is too long for this system
    /// (lane C2.10b, KI-328).
    TooLong,
}

/// Look at each component from `top` to `top`/`relative` by `lstat`, never following one.
fn no_link_on_the_way(top: &Path, relative: &Path) -> Way {
    let mut at = top.to_path_buf();
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        let std::path::Component::Normal(name) = part else {
            return Way::Refused;
        };
        at.push(name);
        match std::fs::symlink_metadata(&at) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Way::Absent,
            Err(error) if error.raw_os_error() == Some(NAME_TOO_LONG) => return Way::TooLong,
            Err(_) => return Way::Refused,
            Ok(found) if found.file_type().is_symlink() && parts.peek().is_none() => {
                return Way::Link;
            }
            Ok(found) if found.file_type().is_symlink() => return Way::Refused,
            Ok(found) if found.file_type().is_file() => return Way::File,
            Ok(found) if !found.is_dir() && parts.peek().is_some() => return Way::Refused,
            Ok(_) => {}
        }
    }
    Way::Plain
}

/// The Git directory a submodule's `<at>/.git` of `kind` names, canonical and a directory: the
/// directory itself; a link, followed; a regular file [`exact_name`] reads, `gitdir: PATH`
/// (relative to `at`, the directory of the `.git` file, as Git joins it; unless [`base_reads`]
/// accepts the file with the same name, the joined path shorter than [`JOINED_MOST`]). `None` for
/// anything else, a link to a `.git` file among them (Git 2.56.1
/// reads two directories through one: HEAD relative to the link's directory, the configuration
/// and the object store relative to the file's; measured, lane C2.8b).
fn submodule_git_dir(at: &Path, dotgit: &Path, kind: std::fs::FileType) -> Option<PathBuf> {
    if kind.is_file() {
        named_dir(at, dotgit, b"gitdir: ")
    } else if kind.is_dir() || kind.is_symlink() {
        canonical_dir(dotgit)
    } else {
        None
    }
}

/// The directory the `.git` file or `commondir` `file` names ([`exact_name`] with `prefix`),
/// joined to `base` as Git joins it (a name that starts with `/` stands alone), resolved by
/// [`canonical_dir`]; unless the earlier reader ([`base_reads`]) accepts the file's bytes with the
/// same name, the joined path shorter than [`JOINED_MOST`].
fn named_dir(base: &Path, file: &Path, prefix: &[u8]) -> Option<PathBuf> {
    let (name, as_before) = exact_name(file, prefix)?;
    let joined = base.join(name);
    if !as_before && joined.as_os_str().len() >= JOINED_MOST {
        return None;
    }
    canonical_dir(&joined)
}

/// `path` resolved to a directory where two readings name the same place, or `None`: the system's
/// (`std::fs::canonicalize`, which is `realpath(3)`) and this server's own walk,
/// [`resolved_as_git_reads`]. Lane C2.8m of 0.11.2 (KI-323): Linux's `realpath(3)` refuses a `..`
/// after a component that is not a directory, macOS's takes `<file>/..` by its text, so the same
/// `commondir` was refused on one and answered on the other; the walk refuses it on both, and where
/// the walk resolves, an answer no longer rests on how a system's `realpath(3)` treats `..` after
/// a link: the two must agree.
fn canonical_dir(path: &Path) -> Option<PathBuf> {
    agreed_dir(path, system_reading)
}

/// The system's reading of `path` that [`canonical_dir`] takes: `std::fs::canonicalize`. In this
/// module's unit tests a reading they give stands in for it, so that a Linux test can show that
/// `canonical_dir` itself goes through the agreement (the closing of C2.8m, row 4: a
/// `canonical_dir` that called `canonicalize` past [`agreed_dir`] passed every Linux test).
fn system_reading(path: &Path) -> std::io::Result<PathBuf> {
    #[cfg(all(test, unix))]
    if let Some(given) = runner_tests::GIVEN_READING.with(|given| given.borrow().clone()) {
        return Ok(given);
    }
    // (lane MAC2: a reading given for one path only, so that a test can give one look a
    // disagreeing reading while the other looks of the same walk read the system's)
    #[cfg(all(test, unix))]
    if let Some(given) = runner_tests::GIVEN_FOR.with(|given| {
        given
            .borrow()
            .iter()
            .find(|(at, _)| at == path)
            .map(|(_, reading)| reading.clone())
    }) {
        return Ok(given);
    }
    std::fs::canonicalize(path)
}

/// `path` resolved where the system's reading ([`system_reading`]) and this server's walk
/// ([`resolved_as_git_reads`]) name the same place, whatever that place is (a directory, a
/// `.git` file, a file); `None` otherwise. Lane MAC2 of 0.11.2 (KI-343, found by reading before
/// any release): lane C2.10's looks at a nested `.git` and at a link on the way resolved by the
/// system's reading alone, and macOS's `realpath(3)` takes `<file>/..` inside a link's text by
/// its text where the kernel, through which Git opens the same entry, refuses it (ENOTDIR): a
/// nested `.git` link `f/..` named its own directory, which the walk took for a repository Git
/// reads and did not enter, while Git, finding no repository there, entered it and read a `.git`
/// below it that led outside. On Linux the two readings never differ where the system's
/// succeeds (lane C2.8m), so nothing answered there before is refused.
fn agreed_path(path: &Path) -> Option<PathBuf> {
    let real = system_reading(path).ok()?;
    (resolved_as_git_reads(path).as_deref() == Some(real.as_path())).then_some(real)
}

/// [`canonical_dir`] with the system's reading `system` given: the unit tests give one that
/// disagrees with the walk, which no Linux file system makes `realpath(3)` do (lane C2.8m: the
/// agreement rule had no Linux test that could fail).
fn agreed_dir(path: &Path, system: impl Fn(&Path) -> std::io::Result<PathBuf>) -> Option<PathBuf> {
    let real = system(path).ok().filter(|dir| dir.is_dir())?;
    (resolved_as_git_reads(path).as_deref() == Some(real.as_path())).then_some(real)
}

/// The most symbolic links [`resolved_as_git_reads`] follows for one path: glibc's `realpath(3)`
/// bound (40 followed, a 41st refused; measured with glibc 2.44, lane C2.8m), so that the walk
/// refuses no chain Linux resolved before. Git 2.56.1 follows at most 33 (`MAXSYMLINKS` 32,
/// `abspath.c`): for a chain of 34 to 40 links the walk and the system agree and Git refuses
/// ("More than 32 nested symlinks"), so the read ends in Git's error and nothing is answered
/// (measured by the review of C2.8m: code 3, no result).
const LINKS_MOST: usize = 40;

/// `path` (absolute) resolved by this server's own walk, in the order Git 2.56.1 resolves a Git
/// directory's and a `commondir`'s name (`strbuf_realpath_1`, `abspath.c`): one component at a
/// time; `.` and empty components skipped; `..` takes the last component off what is resolved so
/// far; any other component is appended and looked at by `lstat`; a symbolic link is replaced by
/// its text (from the root when the text is absolute, else from the link's directory), which is
/// resolved before the rest. `None`, unlike Git and as Linux's `realpath(3)` does: where a `..`
/// or a name follows a component that is not a directory (Git and macOS's `realpath(3)` take
/// `<file>/..` by its text; the kernel refuses it), where a component does not exist or cannot be
/// looked at (the last one too), for a link whose text is empty, past [`LINKS_MOST`] links, and
/// for a relative `path`. Lane C2.8m of 0.11.2 (KI-323).
fn resolved_as_git_reads(path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    /// A component still to resolve.
    enum Part {
        Up,
        Name(OsString),
    }
    /// The components of `text` onto `left`, last first, so that `pop` gives them in order (the
    /// root is the caller's; `.` is skipped).
    fn push_parts(text: &Path, left: &mut Vec<Part>) {
        for part in text.components().rev() {
            match part {
                Component::ParentDir => left.push(Part::Up),
                Component::Normal(name) => left.push(Part::Name(name.to_owned())),
                Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
            }
        }
    }
    if !path.has_root() {
        return None;
    }
    let mut resolved = PathBuf::from(std::path::MAIN_SEPARATOR_STR);
    let mut left = Vec::new();
    push_parts(path, &mut left);
    let mut links = 0_usize;
    // (whether what is resolved so far is a directory: the root is, and so is the directory a
    // link or a `..` leaves)
    let mut directory = true;
    while let Some(part) = left.pop() {
        if !directory {
            return None;
        }
        match part {
            // (at the root `pop` leaves the root, as Git's `strip_last_component` does)
            Part::Up => {
                resolved.pop();
            }
            Part::Name(name) => {
                resolved.push(&name);
                let found = std::fs::symlink_metadata(&resolved).ok()?;
                if found.file_type().is_symlink() {
                    links += 1;
                    if links > LINKS_MOST {
                        return None;
                    }
                    let text = std::fs::read_link(&resolved).ok()?;
                    if text.as_os_str().is_empty() {
                        return None;
                    }
                    if text.has_root() {
                        resolved = PathBuf::from(std::path::MAIN_SEPARATOR_STR);
                    } else {
                        resolved.pop();
                    }
                    push_parts(&text, &mut left);
                } else {
                    directory = found.is_dir();
                }
            }
        }
    }
    Some(resolved)
}

/// The most bytes of a `.git` file or a `commondir` file [`exact_name`] reads: Git's own bound for
/// a `.git` file (`read_gitfile_raw`, 1 MiB; a larger one names no directory to Git). Git reads a
/// `commondir` of any length; a longer one is refused here.
const NAME_FILE_MOST: u64 = 1 << 20;

/// The largest `.git` file or `commondir` file the earlier reader ([`base_reads`], C2.8) read.
const BASE_FILE_MOST: u64 = 4096;

/// This server's own bound, for every `.git` file or `commondir` the earlier reader
/// ([`base_reads`]) does not accept with the same name (read only since C2.8b): a name joined to
/// the directory it is read against into a path of this many bytes or more is refused. It is not
/// Git's: Git can resolve such a `commondir`. An unchanged regular file whose whole read has the
/// length `lstat` gave, and which the earlier reader's parser accepts, is resolved as then, with no bound on the joined path: the base's answers are kept, and nothing else is
/// exempt (review of C2.8b, ruling 1 row 1 and the closing ruling row 1: a 4,096-byte `commondir`
/// the base answered was refused by a bound on every file; then a short file in a form only
/// C2.8b reads, two final line feeds, was exempt by its size alone).
const JOINED_MOST: usize = 4096;

/// Whether `bytes`, read whole from a file, have the length `looked` that `lstat` gave it just
/// before: a file whose length changes between the look and the read is refused, shorter or
/// longer (the earlier reader parsed a shorter read; review of C2.8b, Vesper's re-read of the
/// closing row 1).
fn read_as_looked(looked: u64, bytes: &[u8]) -> bool {
    bytes.len() as u64 == looked
}

/// The earlier reader's parser, verbatim from `1327e556` (C2.8's `exact_name`) as a function of
/// the file's original bytes, for an unchanged regular file whose whole read has the length
/// `lstat` gave ([`read_as_looked`]; the earlier reader also parsed a shorter read, which is
/// refused here): at most [`BASE_FILE_MOST`] bytes, valid UTF-8, `prefix`, then the name and
/// nothing or one `\n`; the name not empty, holding no `char::is_control` character and not ending
/// in a `char::is_whitespace` character. It decides one thing only: whether [`named_dir`] may
/// skip [`JOINED_MOST`] (the closing ruling of C2.8b, row 1).
fn base_reads(bytes: &[u8], prefix: &str) -> Option<String> {
    if bytes.len() as u64 > BASE_FILE_MOST {
        return None;
    }
    let text = String::from_utf8(bytes.to_vec()).ok()?;
    let rest = text.strip_prefix(prefix)?;
    let name = rest.strip_suffix('\n').unwrap_or(rest);
    let plain = !name.is_empty()
        && !name.chars().any(char::is_control)
        && !name.ends_with(char::is_whitespace);
    plain.then(|| name.to_owned())
}

/// The path a `.git` file (`prefix` `gitdir: `) or a `commondir` file (`prefix` empty) names,
/// its prefix and final line ends read as Git 2.56.1 reads them and its name's bytes unchanged
/// (the directory is then resolved by this server's rules, which refuse some names Git
/// resolves), or not at all (review of part two, C2P2-CL-H2;
/// ruling 3 row 2; lane C2.8b, KI-044): a regular file by `lstat` (never a link, FIFO or device),
/// at most [`NAME_FILE_MOST`] bytes, read whole and refused when what was read is not exactly the
/// size `lstat` gave (never a prefix); it starts with `prefix`; every final `\n` and `\r` is
/// dropped, as Git drops them (`read_gitfile_raw`, `get_common_dir_noenv`), and nothing else: a
/// final space or tab, a control byte, a byte that is not UTF-8 are part of the name, as they are
/// to Git (`gitdir: ../clean \n` names `clean `; a trimmed read named `clean`, a link outside,
/// in C2P2-CL-H2). Refused: an empty name, and a name holding a NUL (Git's path ends there, where
/// this name would not; a second guard: the system's path conversion refuses it too). The name is the bytes themselves, never a lossy text (off Unix, where a
/// path is text, a name that is not UTF-8 is refused). (A file replaced between the `lstat` and the
/// open is read as it is then: `SECURITY.md`, L3b.)
/// A file whose length changes between the look and the read is refused (the earlier reader
/// parsed a shorter read): see [`read_as_looked`].
/// Returns the name, and whether [`base_reads`] accepts the same bytes with the same name.
fn exact_name(file: &Path, prefix: &[u8]) -> Option<(OsString, bool)> {
    use std::io::Read as _;
    let looked = std::fs::symlink_metadata(file).ok()?;
    if !looked.file_type().is_file() || looked.len() > NAME_FILE_MOST {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(file)
        .ok()?
        .take(NAME_FILE_MOST + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if !read_as_looked(looked.len(), &bytes) {
        return None;
    }
    // (decided on the original bytes, before any line end is dropped: after it, one final `\n`
    // and two look alike)
    let earlier = std::str::from_utf8(prefix)
        .ok()
        .and_then(|text| base_reads(&bytes, text));
    let rest = bytes.strip_prefix(prefix)?;
    let end = rest
        .iter()
        .rposition(|byte| !matches!(byte, b'\n' | b'\r'))
        .map_or(0, |last| last + 1);
    let name = &rest[..end];
    if name.is_empty() || name.contains(&0) {
        return None;
    }
    // (on Unix the bytes themselves; off Unix a path is text, and a name that is not UTF-8 is
    // refused, never decoded lossily)
    #[cfg(unix)]
    let name = {
        use std::os::unix::ffi::OsStringExt as _;
        OsString::from_vec(name.to_vec())
    };
    #[cfg(not(unix))]
    let name = OsString::from(String::from_utf8(name.to_vec()).ok()?);
    let as_before = earlier.is_some_and(|earlier| OsStr::new(&earlier) == name.as_os_str());
    Some((name, as_before))
}

/// A socket cannot be opened as a file, so Git reads nothing through one (fsmonitor's, where a
/// daemon runs; `core.fsmonitor` is off for every DDF Git call).
#[cfg(unix)]
fn is_socket(kind: std::fs::FileType) -> bool {
    use std::os::unix::fs::FileTypeExt as _;
    kind.is_socket()
}

#[cfg(not(unix))]
fn is_socket(_: std::fs::FileType) -> bool {
    false
}

/// A FIFO, which a reader that opens it waits on for a writer.
#[cfg(unix)]
fn is_fifo(kind: std::fs::FileType) -> bool {
    use std::os::unix::fs::FileTypeExt as _;
    kind.is_fifo()
}

#[cfg(not(unix))]
fn is_fifo(_: std::fs::FileType) -> bool {
    false
}

/// The most directories the look of [`acquire_within`] at untracked nested Git directories
/// visits: a working tree whose non-ignored directories are more is refused as not looked at
/// (C2.10 row 3).
pub const NESTED_DIRS: usize = 250_000;

/// What [`nested_git_dir`] found at a directory's `.git`.
enum Nested {
    /// Nothing that leads outside the roots; Git may descend into the directory.
    Plain,
    /// A Git directory Git reads as one (a valid `HEAD`, `objects` and `refs`): Git lists the
    /// directory as a nested repository and does not descend into it.
    Repository,
    /// A directory this process may not search ([`git_cannot_search`]): Git, as the same user,
    /// cannot look at its `.git` or open anything under it either (by the shim and the inotify
    /// watch of lane C2.10b; KI-327). Not entered.
    Unsearchable,
}

/// The look of [`acquire_within`] at the untracked directories Git's untracked listing probes
/// (lane C2.10 of 0.11.2, KI-309), before that listing. Measured with Git 2.56.1: `git ls-files
/// --others` looks, in every untracked directory it does not ignore, at `<dir>/.git` as a nested
/// repository (`dir.c` `treat_directory`, `setup.c` `is_nonbare_repository_dir`: it reads a `.git`
/// file and the Git directory it names, that directory's `HEAD` (a link only by `readlink`),
/// `commondir`, `objects` and `refs`), through links too, and no option of the listing turns that
/// off: a `.git` that named an outside directory had Git read the outside `HEAD`, the answer told
/// whether that directory was a repository, and a FIFO there held the read.
///
/// The walk visits the directories that listing visits, never through a link and never into a
/// `.git`: from the top, breadth first, a directory the index tracks (a directory of a tracked
/// path) is descended into without a look, a gitlink is not entered, and any other directory is
/// asked of one `git check-ignore --no-index --stdin -z -v --non-matching` (each path written as
/// `./<path>`, so a name beginning with `:` is not read as pathspec magic; the answer is read
/// before the next path is written): an ignored one is neither looked at nor entered, as Git's
/// listing neither probes nor enters it; any other is looked at ([`nested_git_dir`]) and entered,
/// unless its `.git` names a repository Git reads as one. Measured on Git 2.56.1: the directories
/// whose `.git` this looks at are those Git's listing probed (a gitfile marker in every directory,
/// a kernel watch; with a 300,000-file ignored tree, which costs one question). A tracked
/// directory that is ignored is entered here and not by Git (a superset).
/// Within `most` directories ([`NESTED_DIRS`] for a read) and the read's deadline; past either, or when
/// `check-ignore` fails, the read is refused as not looked at. The index is read as a stream into
/// [`Tracked`] (lane STREAM, KI-340), at most [`INDEX_KEPT_MOST`] bytes held: past it, or a record
/// past [`INDEX_RECORD_MOST`] or not in Git's form, the read is refused as not looked at too.
fn look_at_nested(
    runner: &Runner<'_>,
    top: &Path,
    git_dir: &Path,
    allowed: &dyn Fn(&Path) -> bool,
    most: usize,
) -> Result<Result<(), Indirection>, GitAcquireError> {
    // (lane STREAM, KI-045 and KI-340: read as a stream into a tree of names, each kept once)
    let Ok(tracked) = runner.index_listing(Tracked::new(INDEX_KEPT_MOST))? else {
        return Ok(Err(Indirection::NestedUnlooked));
    };
    let mut ignore = match CheckIgnore::start(runner) {
        Ok(ignore) => ignore,
        // (a refused Git is the caller's refusal, not a directory not looked at)
        Err(refused) if refused.refuses_the_read() => return Err(refused),
        Err(_) => return Ok(Err(Indirection::NestedUnlooked)),
    };
    // each directory with its node in `tracked`, if it is a directory of a tracked path
    let mut queue = std::collections::VecDeque::from([(Vec::new(), Some(Tracked::ROOT))]);
    let mut visited = 0_usize;
    while let Some((dir, node)) = queue.pop_front() {
        visited += 1;
        if visited > most || deadline_after(std::time::Duration::ZERO) >= runner.deadline {
            return Ok(Err(Indirection::NestedUnlooked));
        }
        let at = top.join(path_from_bytes(dir.clone()));
        // Only a result Git, opening the same directory by its relative name as the same user,
        // must also get passes (review of C2.10, F2: a `read_dir` error passed the directory, and
        // a tracked directory past the system's bound by its absolute name, which Git opens by its
        // shorter relative name, hid a nested `.git` leading outside): the directory gone
        // (NotFound), or its own permission denies the reading (PermissionDenied: Git's `opendir`
        // of it fails as well, and its listing looks at nothing under it). Any other error: not
        // looked at.
        let entries = match std::fs::read_dir(&at) {
            Ok(entries) => entries,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
                ) =>
            {
                continue;
            }
            Err(error) if error.raw_os_error() == Some(NAME_TOO_LONG) => {
                return Ok(Err(Indirection::NameTooLong));
            }
            Err(_) => return Ok(Err(Indirection::NestedUnlooked)),
        };
        let mut children = Vec::new();
        for entry in entries {
            let Ok(entry) = entry else {
                return Ok(Err(Indirection::NestedUnlooked));
            };
            let name = entry.file_name();
            // (an entry whose type cannot be read is not looked at: round 1 skipped it)
            let Ok(kind) = entry.file_type() else {
                return Ok(Err(Indirection::NestedUnlooked));
            };
            if name == ".git" || !kind.is_dir() {
                continue;
            }
            let mut child = dir.clone();
            if !child.is_empty() {
                child.push(b'/');
            }
            child.extend_from_slice(name.as_encoded_bytes());
            children.push((child, name));
        }
        children.sort();
        for (child, name) in children {
            // (a directory under one that is not tracked is neither tracked nor a gitlink: both
            // are kept with every directory above them)
            let found = node.and_then(|node| tracked.child(node, name.as_encoded_bytes()));
            if let Some(id) = found {
                if tracked.flags(id) & TRACKED_GITLINK != 0 {
                    continue;
                }
                if tracked.flags(id) & TRACKED_DIR != 0 {
                    queue.push_back((child, Some(id)));
                    continue;
                }
            }
            match ignore.ignored(&child, runner.deadline) {
                Ok(true) => continue,
                Ok(false) => {}
                Err(why) => return Ok(Err(why)),
            }
            match nested_git_dir(&top.join(path_from_bytes(child.clone())), git_dir, allowed) {
                Ok(Nested::Plain) => queue.push_back((child, None)),
                Ok(Nested::Repository | Nested::Unsearchable) => {}
                Err(why) => return Ok(Err(why)),
            }
        }
    }
    Ok(Ok(()))
}

/// One `git check-ignore --no-index --stdin -z -v --non-matching` for the whole walk of
/// [`look_at_nested`]: a path written, its answer read before the next (Git flushes each answer:
/// `GIT_FLUSH=1`). Killed and reaped when dropped.
struct CheckIgnore {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    fields: std::sync::mpsc::Receiver<Vec<u8>>,
}

/// The walk's `check-ignore`: a command that cannot run a hook ([`able_to_run_a_hook`]; pinned by
/// `git_start_inventory`), so it starts with the preflight alone and no configuration listing.
const CHECK_IGNORE_ARGS: [&str; 6] = [
    "check-ignore",
    "--no-index",
    "--stdin",
    "-z",
    "-v",
    "--non-matching",
];

/// The most bytes of one field of a `check-ignore` answer (an ignore file's source, line number,
/// pattern, or the path asked): more refuses as not looked at.
const IGNORE_FIELD_MOST: usize = 64 * 1024;

impl CheckIgnore {
    #[expect(
        clippy::disallowed_methods,
        reason = "the git-acquisition door: the walk's one check-ignore, hardened by core::git, is reaped when it cannot be used"
    )]
    fn start(runner: &Runner<'_>) -> Result<Self, GitAcquireError> {
        runner.preflight("git check-ignore", true)?;
        let args: Vec<&OsStr> = CHECK_IGNORE_ARGS.iter().map(OsStr::new).collect();
        let mut child = runner
            .command(&args)?
            .env("GIT_FLUSH", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| GitAcquireError::Spawn {
                command: "git check-ignore",
                detail: e.to_string(),
            })?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(GitAcquireError::Spawn {
                command: "git check-ignore",
                detail: "no pipes".to_owned(),
            });
        };
        let (send, fields) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut stdout = std::io::BufReader::new(stdout);
            loop {
                let mut field = Vec::new();
                match std::io::BufRead::read_until(
                    &mut (&mut stdout).take(IGNORE_FIELD_MOST as u64 + 1),
                    0,
                    &mut field,
                ) {
                    Ok(0) | Err(_) => return,
                    Ok(_) if field.last() != Some(&0) => return,
                    Ok(_) => {
                        field.pop();
                        if send.send(field).is_err() {
                            return;
                        }
                    }
                }
            }
        });
        Ok(Self {
            child,
            stdin,
            fields,
        })
    }

    /// Whether Git's ignore rules ignore the directory `path` (relative to the top): a pattern
    /// matched that is not a negation. Any failure, a wrong echo or the deadline: not looked at.
    fn ignored(&mut self, path: &[u8], deadline: std::time::Instant) -> Result<bool, Indirection> {
        use std::io::Write as _;
        let mut asked = b"./".to_vec();
        asked.extend_from_slice(path);
        asked.push(0);
        self.stdin
            .write_all(&asked)
            .and_then(|()| self.stdin.flush())
            .map_err(|_| Indirection::NestedUnlooked)?;
        asked.pop();
        let mut answer = Vec::with_capacity(4);
        while answer.len() < 4 {
            let left =
                deadline.saturating_duration_since(deadline_after(std::time::Duration::ZERO));
            answer.push(
                self.fields
                    .recv_timeout(left)
                    .map_err(|_| Indirection::NestedUnlooked)?,
            );
        }
        if answer[3] != asked {
            return Err(Indirection::NestedUnlooked);
        }
        Ok(!answer[2].is_empty() && !answer[2].starts_with(b"!"))
    }
}

impl Drop for CheckIgnore {
    #[expect(
        clippy::disallowed_methods,
        reason = "the git-acquisition door: a check-ignore this walk started is killed, then reaped"
    )]
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Look at `<dir>/.git` as Git's untracked listing reads it ([`look_at_nested`]), never through a
/// link before the roots are checked: refused ([`Indirection::Nested`]) where it, the Git
/// directory it names (a `.git` file read by [`named_dir`] as Git reads it, joined to `dir`), that
/// directory's `commondir` (read by [`named_dir`]), or the `objects` and `refs` of the common
/// directory lead outside `allowed` or do not resolve, or where Git would open a `HEAD` that is
/// not a regular file or a link (a FIFO held the read). A `HEAD` Git does not take for one ends
/// the look: Git reads nothing further. [`Nested::Repository`] where Git reads it as a nested
/// repository (its `HEAD` a link into `refs/`, or a file holding `ref: refs/` or a full object id;
/// `objects` and `refs` directories this process may search, [`searchable`]; not the top's own Git
/// directory `git_dir`).
///
/// The rule of doubt (review of C2.10, F3): whenever this cannot establish that Git takes the
/// directory for a repository, the answer is [`Nested::Plain`] and the walk enters it. Entering is
/// the safe direction: a directory entered is looked at (its own nested `.git` entries too), while
/// a directory skipped is trusted to be skipped by Git as well; round 1 skipped a directory whose
/// `HEAD` it read otherwise than Git, and missed a `.git` leading outside below it.
fn nested_git_dir(
    dir: &Path,
    git_dir: &Path,
    allowed: &dyn Fn(&Path) -> bool,
) -> Result<Nested, Indirection> {
    let dotgit = dir.join(".git");
    match std::fs::symlink_metadata(&dotgit) {
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(Nested::Plain);
        }
        // (lane C2.10b, KI-327: a directory this process may not search, which Git may not search
        // either; 0.11.1 answered, 0.11.2 refused)
        Err(error) if git_cannot_search(dir, &error) => return Ok(Nested::Unsearchable),
        Err(error) if error.raw_os_error() == Some(NAME_TOO_LONG) => {
            return Err(Indirection::NameTooLong);
        }
        Err(_) => return Err(Indirection::NestedUnlooked),
        Ok(_) => {}
    }
    // (lane MAC2, KI-343: only where the system's reading and the walk agree)
    let resolved = agreed_path(&dotgit).ok_or(Indirection::Nested)?;
    if !allowed(&resolved) {
        return Err(Indirection::Nested);
    }
    let kind = std::fs::symlink_metadata(&resolved)
        .map_err(|_| Indirection::NestedUnlooked)?
        .file_type();
    let named = if kind.is_dir() {
        resolved.clone()
    } else if kind.is_file() {
        let named = named_dir(dir, &resolved, b"gitdir: ").ok_or(Indirection::Nested)?;
        if !allowed(&named) {
            return Err(Indirection::Nested);
        }
        named
    } else {
        // (Git's `stat` finds no regular file and opens nothing; under it, nothing is a directory)
        return Ok(Nested::Plain);
    };
    // `validate_headref`: a link is read by `readlink` only; anything else is opened
    let head = named.join("HEAD");
    let head_is_a_ref = match std::fs::symlink_metadata(&head) {
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            false
        }
        Err(_) => return Err(Indirection::NestedUnlooked),
        Ok(found) if found.file_type().is_symlink() => std::fs::read_link(&head)
            .is_ok_and(|to| to.as_os_str().as_encoded_bytes().starts_with(b"refs/")),
        Ok(found) if found.file_type().is_file() => head_names_a_ref(&head),
        Ok(_) => return Err(Indirection::NestedEntry),
    };
    if !head_is_a_ref {
        return Ok(Nested::Plain);
    }
    let named_common = named.join("commondir");
    let common = match std::fs::symlink_metadata(&named_common) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => named.clone(),
        // (`named` is a directory: its `HEAD` was found by `lstat`; any other error is not looked
        // at, not a `commondir` of another kind)
        Err(_) => return Err(Indirection::NestedUnlooked),
        Ok(found) if found.file_type().is_file() => {
            let common = named_dir(&named, &named_common, b"").ok_or(Indirection::Nested)?;
            if !allowed(&common) {
                return Err(Indirection::Nested);
            }
            common
        }
        // (a `commondir` that is a link, a FIFO or another non-file: Git would read through it;
        // this server does not, and says so: review of C2.10, Astra M1)
        _ => return Err(Indirection::NestedEntry),
    };
    let mut entered = 0;
    for part in ["objects", "refs"] {
        let at = common.join(part);
        let found = match std::fs::symlink_metadata(&at) {
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                return Ok(Nested::Plain);
            }
            Err(_) => return Err(Indirection::NestedUnlooked),
            Ok(found) if found.file_type().is_symlink() => {
                // (the system's reading alone: where it takes `<file>/..` by its text and the
                // kernel refuses, `searchable` below asks the kernel, which refuses too, and the
                // directory is entered; pinned by
                // `a_link_the_kernel_cannot_follow_leaves_the_directory_entered`)
                let to = system_reading(&at).map_err(|_| Indirection::Nested)?;
                if !allowed(&to) {
                    return Err(Indirection::Nested);
                }
                std::fs::metadata(&to).map_err(|_| Indirection::NestedUnlooked)?
            }
            Ok(found) => found,
        };
        if found.is_dir() && searchable(&common.join(part)) {
            entered += 1;
        }
    }
    Ok(if entered == 2 && resolved != git_dir {
        Nested::Repository
    } else {
        Nested::Plain
    })
}

/// Whether a regular file `HEAD` holds what Git 2.56.1's `validate_headref` (`setup.c` 350) takes
/// for a ref, read line by line against it (review of C2.10, F3): Git reads at most 255 bytes
/// into a C string, so a NUL ends what it compares (a NUL among the bytes compared here fails
/// both); `ref:`, then any run of Git's white space (space, tab, LF, CR: `sane_ctype`; round 1
/// also took `\v` and `\f`), then `refs/`; or `get_oid_hex_any`: the first 64, else 40, bytes
/// hex digits of either case, whatever follows (40 hex digits begin both forms). A `ref:` with no
/// white space counts; trailing bytes count; a file of more than 255 bytes is read as its first
/// 255. A read that fails is "not a ref", so the walk enters the directory (the rule of doubt);
/// Git's `open` of the same file fails or not as this one does. (`HEAD` as a link is read by
/// `readlink` by both, and a `HEAD` that is neither a file nor a link is refused before this:
/// [`nested_git_dir`].)
fn head_names_a_ref(head: &Path) -> bool {
    let mut bytes = Vec::new();
    let read = std::fs::File::open(head).and_then(|file| file.take(255).read_to_end(&mut bytes));
    if read.is_err() {
        return false;
    }
    if let Some(rest) = bytes.strip_prefix(b"ref:") {
        // (Git's `isspace` is its own `sane_ctype` table: space, tab, line feed and carriage
        // return only; round 1 also took `\v` and `\f`, judged such a directory a repository
        // that Git enters, and missed a nested `.git` below it: review of C2.10, F3)
        let at = rest
            .iter()
            .position(|byte| !matches!(byte, b' ' | b'\t' | b'\n' | b'\r'))
            .unwrap_or(rest.len());
        return rest[at..].starts_with(b"refs/");
    }
    bytes.len() >= 40 && bytes[..40].iter().all(u8::is_ascii_hexdigit)
}

/// `EACCES`: 13 on Linux, the BSDs and macOS.
const EACCES: i32 = 13;

/// Whether the untracked directory `dir`, whose `.git` this process's `lstat` could not look at
/// (`dotgit`, that error), is one this process may not search, so that Git, run by this process
/// as the same user, cannot look at `dir/.git` or open anything under `dir` either (lane C2.10b,
/// KI-327; measured with Git 2.56.1 by the shim and the inotify watch of the lane's plan (no
/// `strace` on the measuring machine): for a directory of mode 000 its `git ls-files --others` got
/// EACCES on `stat dir/.git`, `lstat dir/.git/HEAD` and `opendir dir/`; for mode 0400 `opendir`
/// succeeded and every name under it gave EACCES; the watch on the outside tree was silent).
/// [`search_refused`] decides on the three results; this makes the two calls it needs.
///
/// This assumes that the Git this server starts runs with this process's credentials and in its
/// security context (`SECURITY.md`, L2f); a change of the directory between this look and Git's
/// listing is the stated limit L3b.
fn git_cannot_search(dir: &Path, dotgit: &std::io::Error) -> bool {
    let kind = std::fs::symlink_metadata(dir).map(|found| found.file_type().is_dir());
    search_refused(&kind, &search_of(dir), dotgit)
}

/// The decision of [`git_cannot_search`] on its three results, each on the raw errno (`EACCES`
/// exactly: never `EPERM`, which Rust's `PermissionDenied` also covers, `ELOOP`, `ENOTDIR`, an
/// error with no errno, or any other), as Vesper's answer to the design question and ruling 1
/// of lane C2.10b set them:
/// 1. `kind`: `lstat(dir)` succeeded and found a directory (the way to it may be searched);
/// 2. `search`: the kernel refused this process, by its effective credentials, a search of `dir`
///    itself ([`search_of`]). An ACL that denies reading `.git`'s attributes but allows the
///    search (possible on macOS) does not meet this, and Git could then still read through
///    `.git`: refused, as before. (Round 1 asked it by an `lstat` of a fixed name in `dir`, which
///    an entry of that name, with the same ACL, answered with EACCES in a directory that may be
///    searched: the three readers of round 1.)
/// 3. `dotgit`: `lstat(dir/.git)` failed with `EACCES`.
fn search_refused(
    kind: &std::io::Result<bool>,
    search: &std::io::Result<()>,
    dotgit: &std::io::Error,
) -> bool {
    let denied = |error: &std::io::Error| error.raw_os_error() == Some(EACCES);
    matches!(kind, Ok(true)) && search.as_ref().is_err_and(denied) && denied(dotgit)
}

/// The kernel's answer, by this process's effective credentials, to whether it may search the
/// directory `dir`: `faccessat(<dir's parent>, <dir's name>, X_OK, AT_EACCESS |
/// AT_SYMLINK_NOFOLLOW)` through `rustix` (by reading `rustix` 1.1.6: on Linux its raw backend
/// makes the `faccessat2` system call, and where the kernel lacks it (ENOSYS) answers ENOSYS:
/// its `faccessat` fallback takes `AT_EACCESS` alone. On macOS it calls the C library's
/// `faccessat` where it exists, else answers ENOSYS; by reading XNU's `faccessat`, both flags
/// are accepted there. No path reads mode bits in place of the kernel). A
/// parent that cannot be opened is an error with no errno: no search refusal is established.
///
/// Lane PIDX, row 0 (KI-403; the fix of the Claude reviewer of lane C2.10b, L2, as he wrote it):
/// the parent is opened `O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC`, as a directory and
/// without following its final component if that component is a link (an earlier component
/// replaced concurrently is the stated limit L3b), so a FIFO, a link or anything but a directory
/// put in the parent's place after the walk fails the open at once (ENOTDIR on Linux 7.3 for a
/// FIFO, a link to a directory and a regular file, measured) and never blocks it (a plain
/// read-only open of a FIFO with no writer waits for one); and `dir` is asked about with
/// `AT_EACCESS | AT_SYMLINK_NOFOLLOW`, so a link put in `dir`'s place after its `lstat` is asked
/// about itself and not through. Ruling 1 on row 0 (Vesper's M1): an EACCES counts only when
/// the object that answered it is a directory, asked after the access result through the same
/// parent descriptor. With `AT_SYMLINK_NOFOLLOW` rustix's Linux raw backend makes no `faccessat`
/// fallback where the kernel lacks `faccessat2` (Linux before 5.8): ENOSYS there, and the
/// directory stays refused.
fn search_of(dir: &Path) -> std::io::Result<()> {
    search_through(dir, real_access, || {})
}

/// [`search_of`]'s access call: `faccessat(parent, name, X_OK, flags)`, the flags as
/// [`search_through`] gives them (register KI-408, the Claude reviewer of lane PIDX's row 0: a
/// named function, so that a member can hold that both flags reach the kernel).
fn real_access(
    parent: &rustix::fd::OwnedFd,
    name: &std::ffi::OsStr,
    flags: rustix::fs::AtFlags,
) -> rustix::io::Result<()> {
    rustix::fs::accessat(parent, name, rustix::fs::Access::EXEC_OK, flags)
}

/// [`search_of`]'s steps, with its two seams passed in (ruling 2 on row 0 of lane PIDX, Vesper's
/// M1 and L1: a deterministic seam around the two operations): `access` makes the access call
/// (given the held parent descriptor, `dir`'s name and the flags), and `after_denial` runs after
/// it has answered EACCES and before the type check. [`search_of`], the only caller outside the
/// tests, passes the real `accessat` and a hook that does nothing, so nothing a release binary
/// reads (no environment variable, file or global) changes what the search check does; the tests
/// pass an `access` that records its flags and a hook that replaces `dir`.
fn search_through(
    dir: &Path,
    mut access: impl FnMut(
        &rustix::fd::OwnedFd,
        &std::ffi::OsStr,
        rustix::fs::AtFlags,
    ) -> rustix::io::Result<()>,
    mut after_denial: impl FnMut(),
) -> std::io::Result<()> {
    use rustix::fs::{AtFlags, OFlags};
    let (Some(parent), Some(name)) = (dir.parent(), dir.file_name()) else {
        return Err(std::io::Error::other("no parent to ask from"));
    };
    let parent = rustix::fs::open(
        parent,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .map_err(|_| std::io::Error::other("the parent could not be opened"))?;
    match access(&parent, name, AtFlags::EACCESS | AtFlags::SYMLINK_NOFOLLOW) {
        // Lane PIDX, ruling 1 on row 0 (Vesper's M1, her fix as she wrote it): the object that
        // answered EACCES is asked its type through the same parent descriptor, without following
        // it, after the access result; anything but a directory is an error with no errno (a
        // mode-000 regular file or FIFO put in `dir`'s place after its `lstat` answers EACCES
        // too: measured on Linux 7.3; so can a link whose own mode denies the search, where a
        // link's own mode is honoured). A directory replaced after this look is L3b.
        Err(rustix::io::Errno::ACCESS) => {
            after_denial();
            let still_a_directory = rustix::fs::statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW)
                .is_ok_and(|found| rustix::fs::FileType::from_raw_mode(found.st_mode).is_dir());
            if still_a_directory {
                Err(std::io::Error::from(rustix::io::Errno::ACCESS))
            } else {
                Err(std::io::Error::other(
                    "the object that refused the search is not a directory",
                ))
            }
        }
        searched => searched.map_err(std::io::Error::from),
    }
}

/// Whether this process may search the directory `dir`, as Git's `access(dir, X_OK)` asks of the
/// same user: the kernel is asked (`faccessat(AT_FDCWD, dir, X_OK, 0)`, Git's own call; lane
/// C2.10b replaced an `lstat` of a fixed name in `dir`, which an entry of that name could answer),
/// whatever grants the search (mode bits, an ACL, the owner). Granted: searchable; anything else:
/// not known, so "no", and the walk enters the directory (review of C2.10, R2 and ruling row 11:
/// round 1 read the mode's `0o111` bits, which an ACL can contradict).
fn searchable(dir: &Path) -> bool {
    rustix::fs::accessat(
        rustix::fs::CWD,
        dir,
        rustix::fs::Access::EXEC_OK,
        rustix::fs::AtFlags::empty(),
    )
    .is_ok()
}

/// Acquire `selection` from the repository containing `repo`.
///
/// DDF writes nothing: no `git add -N`, no hooks, no external diff drivers. Git itself, for a
/// working-tree selection, can refresh the timestamp cache of the repository's index when a
/// tracked file's time changed and its content did not, as a plain `git diff` does (no content,
/// nothing staged, no ref; it takes `index.lock` for that moment). `--no-optional-locks` does
/// not stop it, and the setting that does is not used ([`deep_diff_forge_core::git::ARGS`]).
/// With a split index, staged reads and untracked listings can also update the shared index
/// file's modification time, and a refresh then also writes `sharedindex.*` files.
///
/// # Errors
/// Any [`GitAcquireError`]; nothing partial is returned.
pub fn acquire(
    repo: &Path,
    selection: &GitSelection,
    options: &GitAcquireOptions,
) -> Result<GitAcquisition, GitAcquireError> {
    untracked_only_with_the_working_tree(selection, options)?;
    let deadline = deadline_after(options.time_limit);
    let scope = AllowanceScope::new();
    let probe = Runner {
        options,
        cwd: repo.to_path_buf(),
        deadline,
        config_env: Vec::new(),
        scope: scope.clone(),
    };
    let mut top = probe.run(
        "git rev-parse",
        &[OsStr::new("rev-parse"), OsStr::new("--show-toplevel")],
        &[0],
        64 * 1024,
    )?;
    if top.last() == Some(&b'\n') {
        top.pop();
    }
    acquire_at(
        path_from_bytes(top),
        selection,
        options,
        deadline,
        &scope,
        None,
        None,
    )?
    .map_err(unlooked)
}

/// What [`acquire`] and [`acquire_checked`] return for an [`Indirection`]: only
/// [`acquire_within`] looks, so this is never reached; it is an error all the same, never an
/// answer.
fn unlooked(why: Indirection) -> GitAcquireError {
    GitAcquireError::InvalidSelection {
        detail: format!("the acquisition was refused ({why:?})"),
    }
}

/// [`acquire`] for a repository whose directories a caller has found and checked
/// ([`repository_dirs`], [`look_inside`]): every Git command of the acquisition runs from
/// `dirs.top` with `GIT_DIR` set to `dirs.git_dir`, the working tree's own Git directory (for a
/// linked tree its directory under the common one, which keeps its `HEAD` and index), and
/// `GIT_WORK_TREE` to `dirs.top`, so none of them finds the repository again from a path the
/// client named (lane C2 of 0.11.2, C2.2). They are paths all the same: what stands at them when
/// Git opens them is what is read, so a path replaced after the check is read (stated).
///
/// # Errors
/// Any [`GitAcquireError`]; nothing partial is returned.
pub fn acquire_checked(
    dirs: &RepositoryDirs,
    selection: &GitSelection,
    options: &GitAcquireOptions,
) -> Result<GitAcquisition, GitAcquireError> {
    checked_at(dirs, selection, options, None, None)?.map_err(unlooked)
}

/// [`acquire_checked`] with a look at the working tree first (lane C2.10 of 0.11.2, KI-297): what
/// a server that may read only the directories `allowed` accepts calls. Before any Git command
/// that compares content, one listing of the selection without a patch and without rename or copy
/// detection (the diff's own options, under the same deadline) names every path the read will compare,
/// both sides of each record; every proper directory prefix of each, from the working tree's top
/// and in order, is looked at by `lstat` (the kernel resolves the components before it). A
/// prefix that is a symbolic link is resolved: one that resolves outside `allowed`, or does not
/// resolve, refuses the read ([`Indirection::LinkOnTheWay`]). A prefix that does not exist, is
/// not a directory, or lies under one that is not, ends that path's look: Git's open of
/// `<prefix>/.gitattributes` finds nothing there. Any other `lstat` failure, a listing that is not
/// what Git writes, or the deadline refuses the read as not looked at
/// ([`Indirection::WayUnlooked`]); a Git failure of the listing is a Git failure. Measured with Git
/// 2.56.1: Git opens `<directory>/.gitattributes` through a symbolic link in any directory
/// component of a path it compares, in every selection, also where the link is the working
/// tree's and the path is history's; a file there changed the answer and a FIFO held the read
/// for the Git time limit.
///
/// With untracked files, each listed path's prefixes are looked at the same way before Git reads
/// it (`git ls-files --others` does not descend a link, so this finds one only if the tree
/// changed in between).
///
/// What this closes is the static layout: a prefix replaced, or a link retargeted, between the
/// look and Git's open is read as it is then (`SECURITY.md`, L3b).
///
/// # Errors
/// The outer [`GitAcquireError`] as [`acquire_checked`]; the inner [`Indirection`]: why the read
/// is refused.
pub fn acquire_within(
    dirs: &RepositoryDirs,
    selection: &GitSelection,
    options: &GitAcquireOptions,
    allowed: &dyn Fn(&Path) -> bool,
) -> Result<Result<GitAcquisition, Indirection>, GitAcquireError> {
    checked_at(dirs, selection, options, Some(allowed), None)
}

/// The first refusal of this process that says a hook may run or the Git is not admitted
/// ([`GitAcquireError::ConfigurationHook`], [`GitAcquireError::ConfigurationUnreadable`],
/// [`GitAcquireError::ConfigurationUnchecked`], [`GitAcquireError::GitNotAdmitted`]), wherever a launcher of this crate met it (lane CFGHOOK of
/// 0.11.2): the hooks read it after an event, so a refusal that a caller turned into other words
/// still holds the stop.
static MET: std::sync::Mutex<Option<GitAcquireError>> = std::sync::Mutex::new(None);

/// Keep `error` as [`MET`]'s, when none is kept yet; `error` as it was.
fn met(error: GitAcquireError) -> GitAcquireError {
    let mut kept = MET
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if kept.is_none() {
        *kept = Some(error.clone());
    }
    error
}

/// The first refusal of this process that says a hook may run or the Git is not admitted, if one
/// was met (kept in `MET`).
#[must_use]
pub fn configuration_refusal_met() -> Option<GitAcquireError> {
    MET.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Forget the refusal kept by [`configuration_refusal_met`] (lane CFGHOOK of 0.11.2; Vesper's
/// answer 10, point 1): `agent doctor --gate` calls it once at its request's entry, before any
/// check that may start Git, so what its guard reads after the gate was met by this request.
pub fn clear_configuration_refusal_met() {
    *MET.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

/// The configuration of a checked repository ([`repository_dirs`], [`look_inside`]), listed once
/// with `GIT_DIR` and `GIT_WORK_TREE` pinned as [`acquire_checked`] pins them (lane CFGHOOK of
/// 0.11.2, ruling 0, row 4): what [`configuration_listed`] read, for [`acquire_within_listed`].
#[derive(Debug, Clone)]
pub struct ConfigurationListed {
    filters_off: Vec<(OsString, OsString)>,
}

/// List the configuration of a checked repository before any Git command of its read but its
/// discovery (lane CFGHOOK of 0.11.2, register KI-429; Vesper's answer 0, item 2.1): a hook
/// defined in any scope refuses the read here, before a server looks at its submodules or reads
/// its `HEAD`; the filters its own configuration defines are taken from the same listing, which
/// [`acquire_within_listed`] then uses instead of listing again.
///
/// # Errors
/// [`GitAcquireError::ConfigurationHook`], [`GitAcquireError::ConfigurationUnreadable`], or any
/// error of running Git.
pub fn configuration_listed(
    dirs: &RepositoryDirs,
    options: &GitAcquireOptions,
) -> Result<ConfigurationListed, GitAcquireError> {
    let pinned = pinned_to(dirs, options);
    Ok(ConfigurationListed {
        filters_off: repository_filters_off(
            &pinned,
            &dirs.top,
            deadline_after(options.time_limit),
            &AllowanceScope::new(),
        )?,
    })
}

/// [`acquire_within`] with the configuration [`configuration_listed`] read for `dirs`.
///
/// # Errors
/// As [`acquire_within`].
pub fn acquire_within_listed(
    dirs: &RepositoryDirs,
    selection: &GitSelection,
    options: &GitAcquireOptions,
    allowed: &dyn Fn(&Path) -> bool,
    listed: ConfigurationListed,
) -> Result<Result<GitAcquisition, Indirection>, GitAcquireError> {
    checked_at(dirs, selection, options, Some(allowed), Some(listed))
}

/// `options` with `GIT_DIR` and `GIT_WORK_TREE` pinned to `dirs`.
fn pinned_to(dirs: &RepositoryDirs, options: &GitAcquireOptions) -> GitAcquireOptions {
    let mut pinned = options.clone();
    pinned.env.extend([
        (
            OsString::from("GIT_DIR"),
            dirs.git_dir.clone().into_os_string(),
        ),
        (
            OsString::from("GIT_WORK_TREE"),
            dirs.top.clone().into_os_string(),
        ),
    ]);
    pinned
}

/// [`acquire_checked`] and [`acquire_within`]: `GIT_DIR` and `GIT_WORK_TREE` pinned.
fn checked_at(
    dirs: &RepositoryDirs,
    selection: &GitSelection,
    options: &GitAcquireOptions,
    allowed: Option<&dyn Fn(&Path) -> bool>,
    listed: Option<ConfigurationListed>,
) -> Result<Result<GitAcquisition, Indirection>, GitAcquireError> {
    untracked_only_with_the_working_tree(selection, options)?;
    acquire_at(
        dirs.top.clone(),
        selection,
        &pinned_to(dirs, options),
        deadline_after(options.time_limit),
        &AllowanceScope::new(),
        allowed.map(|allowed| (allowed, dirs.git_dir.as_path())),
        listed.map(|listed| listed.filters_off),
    )
}

/// Untracked files are captured only with the working tree.
fn untracked_only_with_the_working_tree(
    selection: &GitSelection,
    options: &GitAcquireOptions,
) -> Result<(), GitAcquireError> {
    if options.include_untracked && *selection != GitSelection::WorkingTree {
        return Err(GitAcquireError::InvalidSelection {
            detail: "untracked files can only be included in a working-tree selection".to_owned(),
        });
    }
    Ok(())
}

/// What a server may read ([`acquire_within`]): the test of a resolved path against its roots, and
/// the repository's own Git directory (an untracked `.git` that is it is not a nested repository
/// to Git).
type Within<'a> = (&'a dyn Fn(&Path) -> bool, &'a Path);

/// [`acquire`] from the top level `root`, by `deadline`; with `allowed`, the look of
/// [`acquire_within`] first; with `filters_off`, the configuration [`configuration_listed`] read,
/// else it is listed here first.
fn acquire_at(
    root: PathBuf,
    selection: &GitSelection,
    options: &GitAcquireOptions,
    deadline: std::time::Instant,
    scope: &AllowanceScope,
    allowed: Option<Within<'_>>,
    filters_off: Option<Vec<(OsString, OsString)>>,
) -> Result<Result<GitAcquisition, Indirection>, GitAcquireError> {
    let config_env = match filters_off {
        Some(listed) => listed,
        None => repository_filters_off(options, &root, deadline, scope)?,
    };
    let runner = Runner {
        options,
        cwd: root.clone(),
        deadline,
        config_env,
        scope: scope.clone(),
    };
    let head = || -> Result<String, GitAcquireError> {
        match runner.commit_id("HEAD")? {
            Some(id) => Ok(id),
            None => runner.empty_tree(),
        }
    };
    let resolve = |rev: &str| -> Result<String, GitAcquireError> {
        runner
            .commit_id(rev)?
            .ok_or_else(|| GitAcquireError::InvalidSelection {
                detail: format!("`{rev}` does not name a commit"),
            })
    };
    let (base, target, mut selection_args): (String, Option<String>, Vec<OsString>) =
        match selection {
            GitSelection::WorkingTree => {
                let base = head()?;
                (base.clone(), None, vec![OsString::from(base)])
            }
            GitSelection::Staged => {
                let base = head()?;
                (
                    base.clone(),
                    None,
                    vec![OsString::from("--cached"), OsString::from(base)],
                )
            }
            GitSelection::Range { base, target } => {
                let (base, target) = (resolve(base)?, resolve(target)?);
                (
                    base.clone(),
                    Some(target.clone()),
                    vec![OsString::from(base), OsString::from(target)],
                )
            }
        };
    selection_args.push(OsString::from("--"));
    let mut way = allowed.map(|(allowed, _)| OnTheWay::new(&root, allowed, deadline));
    if let Some(way) = way.as_mut() {
        let mut args: Vec<&OsStr> = LISTING_ARGS.iter().map(OsStr::new).collect();
        args.extend(selection_args.iter().map(OsString::as_os_str));
        // (named as the diff is: a failure of it is answered as the diff's was)
        let listing = runner.run("git diff", &args, &[0], options.byte_budget)?;
        if let Err(why) = way.listing(&listing) {
            return Ok(Err(why));
        }
    }
    // (KI-309: before `git ls-files --others` probes the untracked directories for nested
    // repositories)
    if let Some((allowed, git_dir)) = allowed
        && options.include_untracked
        && let Err(why) = look_at_nested(&runner, &root, git_dir, allowed, NESTED_DIRS)?
    {
        return Ok(Err(why));
    }
    let mut args: Vec<&OsStr> = DIFF_ARGS.iter().map(OsStr::new).collect();
    args.extend(selection_args.iter().map(OsString::as_os_str));
    let tracked = runner.run("git diff", &args, &[0], options.byte_budget)?;
    let mut diff = StructuredDiff::parse(&tracked)?;
    let omitted_untracked = if options.include_untracked {
        match capture_untracked(&runner, &mut diff, way.as_mut())? {
            Ok(omitted) => omitted,
            Err(why) => return Ok(Err(why)),
        }
    } else {
        Vec::new()
    };
    let diff = read_binary_again(&runner, &diff, &selection_args)?;
    Ok(Ok(GitAcquisition {
        root,
        selection: selection.clone(),
        base,
        target,
        diff,
        omitted_untracked,
    }))
}

/// The look of [`acquire_within`] at the directories on the way to the paths a read compares.
struct OnTheWay<'a> {
    top: &'a Path,
    allowed: &'a dyn Fn(&Path) -> bool,
    deadline: std::time::Instant,
    /// Each prefix looked at: `true` where the look goes on beneath it (a directory, or a link
    /// that resolves under `allowed`), `false` where a path's look ends at it.
    seen: std::collections::HashMap<Vec<u8>, bool>,
    looked: usize,
}

impl<'a> OnTheWay<'a> {
    fn new(
        top: &'a Path,
        allowed: &'a dyn Fn(&Path) -> bool,
        deadline: std::time::Instant,
    ) -> Self {
        Self {
            top,
            allowed,
            deadline,
            seen: std::collections::HashMap::new(),
            looked: 0,
        }
    }

    /// Every path of a `--raw -z` listing ([`LISTING_ARGS`]), both of a record that has two.
    fn listing(&mut self, listing: &[u8]) -> Result<(), Indirection> {
        if deadline_after(std::time::Duration::ZERO) >= self.deadline {
            return Err(Indirection::WayUnlooked);
        }
        let mut fields: Vec<&[u8]> = listing.split(|&byte| byte == 0).collect();
        // (Git ends the last field with a NUL; an empty listing is one empty field)
        if fields.last().is_some_and(|last| last.is_empty()) {
            fields.pop();
        }
        let mut fields = fields.into_iter();
        while let Some(header) = fields.next() {
            // `:MODE MODE ID ID STATUS`; a rename or a copy names two paths
            let status = header
                .strip_prefix(b":")
                .and_then(|rest| rest.rsplit(|&byte| byte == b' ').next())
                .and_then(|status| status.first())
                .ok_or(Indirection::WayUnlooked)?;
            let paths = if matches!(status, b'R' | b'C') { 2 } else { 1 };
            for _ in 0..paths {
                let path = fields
                    .next()
                    .filter(|path| !path.is_empty())
                    .ok_or(Indirection::WayUnlooked)?;
                self.path(path)?;
            }
        }
        if deadline_after(std::time::Duration::ZERO) >= self.deadline {
            return Err(Indirection::WayUnlooked);
        }
        Ok(())
    }

    /// Every proper directory prefix of `path` (a path relative to the top, as Git names it),
    /// shortest first, until one ends the look.
    fn path(&mut self, path: &[u8]) -> Result<(), Indirection> {
        for (end, _) in path.iter().enumerate().filter(|(_, byte)| **byte == b'/') {
            let prefix = &path[..end];
            let goes_on = if let Some(&goes_on) = self.seen.get(prefix) {
                goes_on
            } else {
                let goes_on = self.prefix(prefix)?;
                self.seen.insert(prefix.to_vec(), goes_on);
                goes_on
            };
            if !goes_on {
                break;
            }
        }
        Ok(())
    }

    /// Look at one prefix by `lstat`: whether the look goes on beneath it.
    fn prefix(&mut self, prefix: &[u8]) -> Result<bool, Indirection> {
        self.looked += 1;
        // (the clock is read once every 1,024 looks; `deadline_after` is its one door)
        if self.looked.is_multiple_of(1024)
            && deadline_after(std::time::Duration::ZERO) >= self.deadline
        {
            return Err(Indirection::WayUnlooked);
        }
        // (Git names no empty, `.` or `..` component; one such is not looked through)
        let last = prefix.rsplit(|&byte| byte == b'/').next().unwrap_or(prefix);
        if matches!(last, b"" | b"." | b"..") {
            return Err(Indirection::WayUnlooked);
        }
        let at = self.top.join(path_from_bytes(prefix.to_vec()));
        match std::fs::symlink_metadata(&at) {
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                Ok(false)
            }
            Err(error) if error.raw_os_error() == Some(NAME_TOO_LONG) => {
                Err(Indirection::NameTooLong)
            }
            Err(_) => Err(Indirection::WayUnlooked),
            // (lane MAC2, KI-343: only where the system's reading and the walk agree)
            Ok(found) if found.file_type().is_symlink() => match agreed_path(&at) {
                Some(resolved) if (self.allowed)(&resolved) => Ok(true),
                _ => Err(Indirection::LinkOnTheWay),
            },
            Ok(found) => Ok(found.is_dir()),
        }
    }
}

/// The second reading (S3.20): every change Git gave as binary is asked for once more with
/// `--text`, the same selection and flags, limited to its own path(s). When that answer is the
/// same change (same status, paths, modes and object IDs), as text, valid UTF-8 (NUL bytes
/// included: one NUL byte is all Git's content check needs), within what is left of the byte
/// budget, and DDF's parser takes it, it replaces the binary block, marked with why Git called
/// the file binary. Otherwise, and whenever Git fails, the binary block stands. No attribute is
/// trusted to clear a file: an attributes file in the tree, the index, `info/attributes`,
/// `core.attributesFile`, a driver with `binary = true`, or the content alone all end here. A
/// text block and a binary block of one change are two spellings of one result, so the patch
/// still applies to the same bytes.
///
/// The label does not wait for the text reading (S3.27.a, N55): when `git check-attr` says the
/// path's `diff` is unset or names a driver, the change carries `diff_suppressed` (cause
/// attribute) where its binary block stands too: a byte that is not UTF-8, a reading over the
/// budget, a refusal. The text reading only adds evidence.
///
/// A second reading or a `git check-attr` cut off by the byte budget or the time limit is no
/// answer and fails nothing (S3.27.g): the change keeps its binary block and is labelled, by its
/// attribute when check-attr answered, else `unread`. Paths are read again in Git's order, each
/// within the budget less every other section as it stands; one that does not fit is `unread`
/// and the next is tried. Once the limit has run out, every binary change left is `unread`.
///
/// Labels are monotonic across every fallback (A0100-M1, N1): a binary section leaves here
/// unlabelled only when no attribute covers it, Git's second reading succeeded, and the reading
/// is not valid UTF-8 and shows no wide encoding. Most often a real binary, and no proof of one:
/// a byte that is not UTF-8 anywhere in the reading does it (a stated limit, DDF-2026-006). Any
/// other outcome with no used text section keeps the known cause or is `unread`: a reading Git
/// failed or cut, and a valid UTF-8 reading not used for any reason (the parser refused it alone,
/// it is not one change, it still says binary, or the whole patch with the readings did not parse).
///
/// # Errors
///
/// A refusal that says a hook may run or that the Git is not admitted, met by `git check-attr`
/// or by the second reading and its configuration listings
/// ([`GitAcquireError::refuses_the_read`]): the read gives no answer (review of lane CFGHOOK,
/// the Claude reviewer's M1: such a refusal marked the file and the answer was returned).
fn read_binary_again(
    runner: &Runner<'_>,
    first: &StructuredDiff,
    selection: &[OsString],
) -> Result<StructuredDiff, GitAcquireError> {
    let mut read = first.clone();
    let mut labelled = first.clone();
    let (mut replaced, mut out_of_time) = (false, false);
    for at in 0..first.changes().len() {
        let change = read.changes()[at].clone();
        if !change.binary {
            continue;
        }
        let unread = (DiffSuppression::Unread, None);
        let asked = (!out_of_time).then(|| suppression(runner, &change));
        if let Some(Err(refused)) = asked
            .as_ref()
            .filter(|asked| asked.as_ref().is_err_and(GitAcquireError::refuses_the_read))
        {
            return Err(refused.clone());
        }
        let (cause, out) = if let Some(Ok(cause)) = asked {
            match second_reading(runner, &read, &change, selection) {
                Ok(Some(out)) => (cause, Some(out)),
                Err(refused) if refused.refuses_the_read() => return Err(refused),
                no => {
                    out_of_time = matches!(no, Err(GitAcquireError::TimedOut { .. }));
                    match cause {
                        DiffSuppression::Content => unread,
                        told => (told, None),
                    }
                }
            }
        } else {
            out_of_time = true;
            unread
        };
        let utf8 = matches!(&out, Some(out) if std::str::from_utf8(out).is_ok());
        let again = out.and_then(|out| {
            let mut again = StructuredDiff::default();
            again.append_stream(&out, change.origin).ok()?;
            Some(again)
        });
        // A UTF-16 or UTF-32 file is binary to Git for the NULs of its encoding (S3.27.c): its
        // new side reads so, or its old side does and the change cannot be read as text.
        let text = again.as_ref().and_then(|again| text_of(&change, again));
        let cause = match again
            .as_ref()
            .map(|again| wide_encoding(again.patch_bytes()))
        {
            Some([old, new])
                if cause == DiffSuppression::Content && (new || (old && text.is_none())) =>
            {
                DiffSuppression::Encoding
            }
            _ => cause,
        };
        let told = cause != DiffSuppression::Content;
        let fallback = if told { cause } else { DiffSuppression::Unread };
        if told || text.is_some() || utf8 {
            mark(&mut labelled, at, fallback);
        }
        // S3.27.h: no attribute, Git's NUL check, a reading that is not UTF-8 and not wide: text
        // with a few stray bytes is read lossily for evidence, beside the binary block
        if !told && !utf8 && text.is_none() {
            let stray = again.as_ref().and_then(|again| stray_text(&change, again));
            if let Some(hunks) = stray {
                for diff in [&mut read, &mut labelled] {
                    let mut change = diff.changes()[at].clone();
                    change.stray_text = Some(hunks.clone());
                    let bytes = diff.change_patch(&change).to_vec();
                    diff.replace_section(at, change, &bytes);
                }
            }
        }
        match text {
            Some((text, bytes)) => {
                let text = GitChange {
                    diff_suppressed: Some(cause),
                    ..text
                };
                read.replace_section(at, text, &bytes);
                replaced = true;
            }
            None if told || utf8 => mark(&mut read, at, fallback),
            None => {}
        }
    }
    // Patch truth first: the whole patch must still parse to one file per block.
    if replaced && read.capture().is_ok() {
        Ok(read)
    } else {
        Ok(labelled)
    }
}

/// Change `at` of `diff`, its block unchanged, marked `diff_suppressed` with `cause`.
fn mark(diff: &mut StructuredDiff, at: usize, cause: DiffSuppression) {
    let change = GitChange {
        diff_suppressed: Some(cause),
        ..diff.changes()[at].clone()
    };
    let bytes = diff.change_patch(&change).to_vec();
    diff.replace_section(at, change, &bytes);
}

/// Git's output for `change` (binary in `diff`) read again with `--text`; `None` when Git
/// cannot be asked or fails. A reading cut off by the time limit or the budget is an error
/// (S3.27.d): the caller must not take it for an answer.
fn second_reading(
    runner: &Runner<'_>,
    diff: &StructuredDiff,
    change: &GitChange,
    selection: &[OsString],
) -> Result<Option<Vec<u8>>, GitAcquireError> {
    let others = diff.patch_bytes().len() - change.patch_range.len();
    let budget = runner.options.byte_budget.saturating_sub(others);
    let mut paths = Vec::new();
    let old = change
        .old_path
        .as_ref()
        .filter(|old| Some(*old) != change.new_path.as_ref());
    for path in change.review_path().into_iter().chain(old) {
        let Ok(path) = os_arg(path) else {
            return Ok(None);
        };
        paths.push(path);
    }
    if paths.is_empty() {
        return Ok(None);
    }
    let mut args: Vec<&OsStr> = Vec::new();
    let out = if change.origin == GitChangeOrigin::Untracked {
        args.extend(DIFF_ARGS.iter().map(OsStr::new));
        args.extend(["--text", "--no-index", "--", "/dev/null"].map(OsStr::new));
        args.push(&paths[0]);
        runner.run("git diff --no-index --text", &args, &[0, 1], budget)
    } else {
        // Paths, not patterns: `--literal-pathspecs` is a global option, ahead of `diff`.
        args.push(OsStr::new("--literal-pathspecs"));
        args.extend(DIFF_ARGS.iter().map(OsStr::new));
        args.push(OsStr::new("--text"));
        args.extend(selection.iter().map(OsString::as_os_str));
        args.extend(paths.iter().map(OsString::as_os_str));
        runner.run("git diff --text", &args, &[0], budget)
    };
    match out {
        Ok(out) => Ok(Some(out)),
        Err(cut @ (GitAcquireError::TimedOut { .. } | GitAcquireError::BudgetExceeded { .. })) => {
            Err(cut)
        }
        // (a configuration hook or a refused Git: the caller's, never no reading)
        Err(refused) if refused.refuses_the_read() => Err(refused),
        Err(_) => Ok(None),
    }
}

/// The text block in `again`, the second reading of `change`, when it is the same change as
/// text DDF can read; see [`read_binary_again`].
fn text_of(change: &GitChange, again: &StructuredDiff) -> Option<(GitChange, Vec<u8>)> {
    let [text] = again.changes() else {
        return None;
    };
    let same = GitChange {
        binary: true,
        patch_range: change.patch_range.clone(),
        ..text.clone()
    } == *change;
    let readable = std::str::from_utf8(again.patch_bytes()).is_ok() && again.capture().is_ok();
    (same && !text.binary && readable).then(|| (text.clone(), again.patch_bytes().to_vec()))
}

/// The most odd bytes, per KiB of the new side's lines that a second reading shows, for that
/// reading to be text with a few stray bytes rather than bytes (S3.27.h): an odd byte is one
/// that lossy UTF-8 decoding replaces, or a C0 control other than tab, carriage return and form
/// feed. Measured on 2026-11-24 (lane w11G2, `precision/s327h-measure.md`): real binaries (PNG,
/// JPEG, GIF, PDF, zip, gzip, an ELF object, a shared library, SQLite, wasm, fonts, a Git pack,
/// gettext, random bytes of 1 KiB to 20 MiB) have 329 to 902; source files with up to 128 stray
/// bytes 1.7 to 54. One odd byte in eight.
const STRAY_PER_KIB: usize = 128;

/// For `again`, the second reading of `change` that is not valid UTF-8: `None` when it is another
/// change or still says binary; no hunks when Git gives it as two changes (a copy and its source,
/// under `diff.renames=copies`: marked, so a source path is labelled, and not read); else its
/// hunks decoded lossily when it is text with a few stray bytes ([`STRAY_PER_KIB`]),
/// and none when it is not or does not parse. Nothing of it enters the patch: only the evidence
/// readers read it, and the graph labels a source file by its path from the mark alone.
fn stray_text(
    change: &GitChange,
    again: &StructuredDiff,
) -> Option<Vec<deep_diff_forge_core::PatchHunk>> {
    // a copy Git answers as two changes (the copy and its source): marked, not read
    let [text] = again.changes() else {
        return Some(Vec::new());
    };
    let same = GitChange {
        binary: true,
        patch_range: change.patch_range.clone(),
        ..text.clone()
    } == *change;
    if !same || text.binary {
        return None;
    }
    let (mut odd, mut shown) = (0usize, 0usize);
    let mut in_hunk = false;
    for line in again.patch_bytes().split(|&byte| byte == b'\n') {
        if line.starts_with(b"@@ ") {
            in_hunk = true;
            continue;
        }
        let Some((&kind, body)) = line.split_first().filter(|_| in_hunk) else {
            continue;
        };
        if !matches!(kind, b' ' | b'+') {
            continue;
        }
        shown += body.len() + 1;
        odd += body
            .iter()
            .filter(|&&byte| byte < 0x20 && !matches!(byte, b'\t' | b'\r' | 0x0c))
            .count();
        if std::str::from_utf8(body).is_err() {
            odd += String::from_utf8_lossy(body).matches('\u{fffd}').count();
        }
    }
    if shown == 0 || odd * 1024 > STRAY_PER_KIB * shown {
        return Some(Vec::new());
    }
    let captured = crate::CapturedPatch::capture_bytes(again.patch_bytes().to_vec()).ok();
    Some(match captured.as_ref().map(crate::CapturedPatch::files) {
        Some([file]) => file.patch_twin.hunks.clone(),
        _ => Vec::new(),
    })
}

/// Whether the old and the new side of `patch`, a second reading as text, read as UTF-16 or
/// UTF-32 (S3.27.c): the side's line 1 opens with a byte order mark, or at least as many of its
/// lines of four bytes or more as not have one byte that is not NUL in every 2 (or every 4) and
/// NULs between. One pass over the lines; it can only add a label, never take evidence away.
/// Decoding for the token readers is parked.
fn wide_encoding(patch: &[u8]) -> [bool; 2] {
    const MARKS: [&[u8]; 3] = [b"\xff\xfe", b"\xfe\xff", b"\0\0\xfe\xff"];
    let alternate = |body: &[u8], period: usize| {
        (0..period).any(|phase| {
            (body.iter().enumerate()).all(|(at, &byte)| (byte != 0) == (at % period == phase))
        })
    };
    // Per side, old then new: the next line is line 1, a mark opened line 1, wide and other lines.
    let (mut first_line, mut marked, mut in_hunk) = ([false; 2], [false; 2], false);
    let (mut wide, mut narrow) = ([0_usize; 2], [0_usize; 2]);
    for line in patch.split(|&byte| byte == b'\n') {
        if let Some(old) = line.strip_prefix(b"@@ -") {
            in_hunk = true;
            let new = old.split(|&byte| byte == b'+').nth(1).unwrap_or_default();
            first_line = [old, new].map(|at| at.starts_with(b"1,") || at.starts_with(b"1 "));
            continue;
        }
        if line.starts_with(b"diff --git ") {
            in_hunk = false;
            continue;
        }
        let Some((&kind @ (b' ' | b'+' | b'-'), body)) = line.split_first().filter(|_| in_hunk)
        else {
            continue;
        };
        for side in [0, 1]
            .into_iter()
            .filter(|&side| kind == b' ' || kind == b"-+"[side])
        {
            let opens = MARKS.iter().any(|mark| body.starts_with(mark));
            marked[side] |= std::mem::take(&mut first_line[side]) && opens;
            if body.len() >= 4 {
                if alternate(body, 2) || alternate(body, 4) {
                    wide[side] += 1;
                } else {
                    narrow[side] += 1;
                }
            }
        }
    }
    let [old, new] =
        [0, 1].map(|side| marked[side] || (wide[side] > 0 && wide[side] >= narrow[side]));
    // A new side with no line to judge (a deletion) reads as the old side does.
    [old, new || (old && wide[1] + narrow[1] == 0)]
}

/// Why Git called `change`'s file binary: [`DiffSuppression::Content`] when `git check-attr`
/// says the path's `diff` attribute is unspecified (or set), else
/// [`DiffSuppression::Attribute`], also when the path cannot be passed as an argument or
/// `git check-attr` fails in any way but by the time limit (its 64 KiB output cap included) or by
/// a refusal that says a hook may run or that the Git is not admitted
/// ([`GitAcquireError::refuses_the_read`], returned as it is).
/// Attribute raises the label whatever the text reading gives;
/// content raises it only beside a text reading. A question cut off by the time limit is an
/// error, not an answer (S3.27.d).
fn suppression(
    runner: &Runner<'_>,
    change: &GitChange,
) -> Result<DiffSuppression, GitAcquireError> {
    let Some(path) = change.review_path().and_then(|path| os_arg(path).ok()) else {
        return Ok(DiffSuppression::Attribute);
    };
    let args = ["check-attr", "-z", "diff", "--"].map(OsStr::new);
    let mut args = args.to_vec();
    args.push(&path);
    // `-z` output: `<path> NUL diff NUL <value> NUL`.
    match runner.run("git check-attr", &args, &[0], 64 * 1024) {
        Ok(out) if matches!(out.split(|&b| b == 0).nth(2), Some(b"unspecified" | b"set")) => {
            Ok(DiffSuppression::Content)
        }
        Err(cut @ GitAcquireError::TimedOut { .. }) => Err(cut),
        Err(refused) if refused.refuses_the_read() => Err(refused),
        _ => Ok(DiffSuppression::Attribute),
    }
}

/// Global options for [`diff_files`], ahead of the subcommand: no attributes file, so no filter,
/// end-of-line conversion or diff driver applies, and no CRLF conversion.
const FILE_PAIR_GLOBAL_ARGS: &[&str] = &[
    "-c",
    "core.attributesFile=/dev/null",
    "-c",
    "core.autocrlf=false",
];

/// The `git diff --no-index` options for [`diff_files`]: [`DIFF_ARGS`] without the raw records,
/// which name only the old path when the two names differ and so cannot be paired with the block.
const FILE_PAIR_DIFF_ARGS: &[&str] = &[
    "diff",
    "--no-index",
    "--no-ext-diff",
    "--no-color",
    "--patch",
    "-U3",
    "--binary",
    "--full-index",
    "--no-textconv",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--",
];

/// `path`'s canonical form and size, or why it may not be compared: it must exist, and both it
/// and its canonical form must be a regular file, not a symbolic link, directory or special file.
/// Only the last component is refused as a link: a linked parent directory resolves, and Git's
/// headers then name the resolved path.
fn regular_file(side: &'static str, path: &Path) -> Result<(PathBuf, u64), GitAcquireError> {
    let unreadable = |e: std::io::Error| GitAcquireError::FileUnreadable {
        side,
        detail: format!("{}: {e}", path.display()),
    };
    let refuse_kind = |meta: &std::fs::Metadata| {
        let kind = meta.file_type();
        let what = if kind.is_symlink() {
            "a symbolic link"
        } else if kind.is_dir() {
            "a directory"
        } else if kind.is_file() {
            return Ok(());
        } else {
            "a special file (FIFO, socket or device)"
        };
        Err(GitAcquireError::FileRefused {
            side,
            detail: format!("{} is {what}, not a regular file", path.display()),
        })
    };
    refuse_kind(&std::fs::symlink_metadata(path).map_err(unreadable)?)?;
    let canonical = std::fs::canonicalize(path).map_err(unreadable)?;
    // Checked again on the resolved path, which is what Git reads. Only a swap between the two
    // looks can make this differ from the first check, so no test reaches it; it narrows the
    // window and does not close it (see `diff_files`).
    let meta = std::fs::symlink_metadata(&canonical).map_err(unreadable)?;
    refuse_kind(&meta)?;
    Ok((canonical, meta.len()))
}

/// Compare two regular files with `git diff --no-index`: the exact patch bytes Git emits, empty
/// when the files are identical. Headers name the canonical paths without their leading `/`
/// (`a/home/me/old.rs`), because Git runs from `/` (see the module's "Direct file pairs").
///
/// The files are checked, then read by Git: a concurrent writer can change them in between, so
/// this is not a sandbox against one. A side Git cannot open by then is an error, never an
/// empty patch. [`GitAcquireOptions::byte_budget`] bounds the two sizes together and Git's
/// output, and [`GitAcquireOptions::time_limit`] bounds the run.
///
/// # Errors
/// [`GitAcquireError::FileUnreadable`] for a side that cannot be inspected,
/// [`GitAcquireError::FileRefused`] for one that is not a regular file or for sizes over the
/// budget, [`GitAcquireError::InvalidSelection`] when untracked files are requested, and any
/// error from running Git.
pub fn diff_files(
    old: &Path,
    new: &Path,
    options: &GitAcquireOptions,
) -> Result<Vec<u8>, GitAcquireError> {
    if options.include_untracked {
        return Err(GitAcquireError::InvalidSelection {
            detail: "untracked files can only be included in a working-tree selection".to_owned(),
        });
    }
    let (old, old_len) = regular_file("old", old)?;
    let (new, new_len) = regular_file("new", new)?;
    let budget = options.byte_budget;
    if old_len.saturating_add(new_len) > budget as u64 {
        return Err(GitAcquireError::FileRefused {
            side: "old and new",
            detail: format!("{old_len} + {new_len} bytes exceed the {budget}-byte input budget"),
        });
    }
    let runner = Runner {
        options,
        cwd: PathBuf::from("/"),
        deadline: deadline_after(options.time_limit),
        config_env: vec![(OsString::from("GIT_ATTR_NOSYSTEM"), OsString::from("1"))],
        scope: AllowanceScope::new(),
    };
    let from_root = |path: &Path| {
        path.strip_prefix("/")
            .unwrap_or(path)
            .as_os_str()
            .to_owned()
    };
    let (old, new) = (from_root(&old), from_root(&new));
    let mut args: Vec<&OsStr> = FILE_PAIR_GLOBAL_ARGS.iter().map(OsStr::new).collect();
    args.extend(FILE_PAIR_DIFF_ARGS.iter().map(OsStr::new));
    args.extend([old.as_os_str(), new.as_os_str()]);
    // `--no-index` exits 0, silently, for identical files and 1, with a patch, when they differ.
    // It also exits 1, with nothing on stdout, for a path it cannot open ("Could not access"):
    // one removed after the checks above. Anything but those two shapes is a failure, so a
    // vanished file is never reviewed as unchanged.
    let command = "git diff --no-index";
    let done = runner.output(command, &args, &[0, 1], budget)?;
    if !done.stderr.is_empty() || (done.code == 1) == done.stdout.is_empty() {
        return Err(GitAcquireError::CommandFailed {
            command,
            code: Some(done.code),
            stderr: String::from_utf8_lossy(&done.stderr).trim().to_owned(),
        });
    }
    Ok(done.stdout)
}

/// What an untracked entry the look could not look at gives (review of C2.10, F1): with
/// [`acquire_within`]'s look ([`Indirection::UntrackedUnlooked`]), else the command line's words,
/// naming the entry in the quoted form of [`deep_diff_forge_core::shown_name`]. Both are fixed
/// text but for that name: nothing of the target or of the system's error. The causes are given
/// as examples, not as the whole list (closing rulings of the review of C2.10: besides a name too
/// long by its full path and a target under a directory this process may not search, a target
/// holding a name longer than the system allows, or one the system denies reading, as
/// `/proc/1/cwd`, end here), and shortening is said to help only when length is the cause.
fn untracked_unlooked(
    looked: bool,
    path: &GitPath,
) -> Result<Result<Vec<GitPath>, Indirection>, GitAcquireError> {
    if looked {
        return Ok(Err(Indirection::UntrackedUnlooked));
    }
    Err(GitAcquireError::FileRefused {
        side: "untracked",
        detail: format!(
            "{} or its target could not be inspected (for example, its full path may be too long for this system, or access to its target may be denied), so it is not given to Git: ignore the entry, remove it, or review without untracked files; shortening the path helps only when length is the cause",
            deep_diff_forge_core::shown_name(&path.display_lossy()),
        ),
    })
}

/// Whether the `stat` of a symbolic link failed because nothing stands where it leads: no
/// entry, a component of its target that is not a directory, or a loop of links (`ELOOP`).
fn link_to_nothing(error: &std::io::Error) -> bool {
    /// `ELOOP`: 40 on Linux, 62 on the BSDs and macOS.
    const ELOOP: i32 = if cfg!(target_os = "linux") { 40 } else { 62 };
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    ) || error.raw_os_error() == Some(ELOOP)
}

/// An untracked path as an error's words show it (register KI-305): in lane ESC's quoted form,
/// [`deep_diff_forge_core::shown_name`] (quoted, every control, bidirectional and invisible
/// character escaped, `\` and `"` escaped so no name closes its own quotes, cut in its middle past
/// 120 characters): the name is the repository's, and these words reach the command line's
/// terminal and, as a Git failure's message, a `review_change` answer. (Round 1 put the name
/// between backticks, rendered by `display_safe_bounded`: a name holding a backtick closed them;
/// review of C2.10, ruling row 8.)
fn shown(path: &GitPath) -> String {
    deep_diff_forge_core::shown_name(&path.display_lossy())
}

/// Append each untracked, non-ignored file as an addition produced by
/// `git diff --no-index -- /dev/null <path>`; return the entries that are
/// directories (nested repositories) and could not be captured.
///
/// A listed untracked symbolic link that resolves to a FIFO is refused before `git diff
/// --no-index` is run on it, and so is a listed path that is found to be a FIFO when its type is
/// looked at (lane C2.10 of 0.11.2, KI-308; with `way`, as [`Indirection::UntrackedPipe`]). A
/// FIFO already present in the work tree is not listed by Git and is absent from the answer; it
/// is not opened (review of C2.10, Vesper L1). A listed entry whose type cannot be read (its
/// `lstat`, or a link's `stat`, fails otherwise than by finding nothing there) is refused as not
/// looked at (review of C2.10, F1; with `way`, as [`Indirection::UntrackedUnlooked`]). An untracked symbolic link to a directory is refused before
/// `git diff --no-index` is run on it, with words that say
/// what to do: `--no-index` follows it and compares `/dev/null` with the file `null` in the
/// directory it points at, so the link was never reviewed as a link (MCP security assessment of
/// 2026-12-01, F4; the acquisition failed after Git had read that file). Listing it as omitted
/// passed a change whose link `git add -A` would commit unreviewed (review of C1, Claude L3).
/// What an entry is, is looked at once (its target's type is queried); one that becomes such a
/// link after the look gives Git's addition of a path in the directory, which is not a single
/// addition of the entry, and the acquisition fails as before.
///
/// With `way` ([`acquire_within`]), each listed path's directory prefixes are looked at before
/// Git reads it, and a refusal is the inner [`Indirection`].
fn capture_untracked(
    runner: &Runner<'_>,
    diff: &mut StructuredDiff,
    mut way: Option<&mut OnTheWay<'_>>,
) -> Result<Result<Vec<GitPath>, Indirection>, GitAcquireError> {
    let mut omitted_untracked = Vec::new();
    let listing = runner.run(
        "git ls-files",
        &[
            OsStr::new("ls-files"),
            OsStr::new("--others"),
            OsStr::new("--exclude-standard"),
            OsStr::new("-z"),
        ],
        &[0],
        runner.options.byte_budget,
    )?;
    for raw in listing.split(|&b| b == 0).filter(|p| !p.is_empty()) {
        let path = GitPath::from_bytes(raw.to_vec());
        if raw.ends_with(b"/") {
            omitted_untracked.push(path);
            continue;
        }
        if let Some(way) = way.as_deref_mut()
            && let Err(why) = way.path(raw)
        {
            return Ok(Err(why));
        }
        let file = os_arg(&path)?;
        let entry = runner.cwd.join(&file);
        // What the entry is, looked at once: its own type by `lstat` and, for a link, its target's
        // by `stat`, which opens nothing. Only a result the look understood, and that Git reading
        // the same entry by its own (relative) name must also get, passes (review of C2.10, F1:
        // an `lstat` that failed for a name of 4,096 bytes or more by its absolute path passed
        // the entry to `--no-index`, which read an outside FIFO through it by its shorter
        // relative name). The entry gone (NotFound): it went after the listing, Git's `lstat` of
        // the same name finds nothing either, and its `--no-index` failure fails the acquisition
        // as before. Any other error: not looked at, refused.
        let own = match std::fs::symlink_metadata(&entry) {
            Ok(found) => Some(found.file_type()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return untracked_unlooked(way.is_some(), &path),
        };
        let target = match own.filter(std::fs::FileType::is_symlink) {
            None => None,
            Some(_) => match std::fs::metadata(&entry) {
                Ok(found) => Some(found.file_type()),
                // a link to nothing: nothing there (NotFound), a component of its target that is
                // not a directory (ENOTDIR), or a loop; Git's `stat` of the same link resolves the
                // same text from the same directory, gets the same error, sees no FIFO, and reads
                // the link's text
                Err(error) if link_to_nothing(&error) => None,
                Err(_) => return untracked_unlooked(way.is_some(), &path),
            },
        };
        if target.is_some_and(|kind| kind.is_dir()) {
            return Err(GitAcquireError::FileRefused {
                side: "untracked",
                detail: format!(
                    "{} is a symbolic link to a directory, which is not reviewed as a link while it is untracked: ignore it, remove it, or stage it (a staged link is reviewed as a link)",
                    shown(&path)
                ),
            });
        }
        // (lane C2.10 of 0.11.2, KI-308) `git diff --no-index` reads a path it is given that is a
        // FIFO, or a link that resolves to one, as a pipe (Git 2.56.1, `diff-no-index.c`
        // `get_mode`): what a writer sent into a FIFO outside the roots was the added file's
        // content, and with no writer the read was held for the Git time limit. A link to
        // anything else is read by `readlink` and shown as a link. Such an entry is refused before
        // Git is given it. (`git ls-files --others` lists no FIFO; one found here was put there
        // after the listing.)
        if own.is_some_and(is_fifo) || target.is_some_and(is_fifo) {
            if way.is_some() {
                return Ok(Err(Indirection::UntrackedPipe));
            }
            return Err(GitAcquireError::FileRefused {
                side: "untracked",
                detail: format!(
                    "{} is a FIFO or a symbolic link to one, which `git diff --no-index` would read instead of reviewing it as a link while it is untracked: ignore it, remove it, or stage it (a staged link is reviewed as a link)",
                    shown(&path)
                ),
            });
        }
        let remaining = runner
            .options
            .byte_budget
            .saturating_sub(diff.patch_bytes().len());
        let mut args: Vec<&OsStr> = DIFF_ARGS.iter().map(OsStr::new).collect();
        args.extend([
            OsStr::new("--no-index"),
            OsStr::new("--"),
            OsStr::new("/dev/null"),
            &file,
        ]);
        // `--no-index` exits 1 when the inputs differ, which they always do here.
        let out = runner.run("git diff --no-index", &args, &[0, 1], remaining)?;
        let added = diff.append_stream(&out, GitChangeOrigin::Untracked)?;
        let ok = matches!(added, [change]
            if change.kind == GitChangeKind::Added && change.new_path.as_ref() == Some(&path));
        if !ok {
            return Err(GitAcquireError::IdentityMismatch {
                record: diff.changes().len().saturating_sub(1),
                detail: format!(
                    "`--no-index` output for untracked {} is not a single addition of that path",
                    shown(&path)
                ),
            });
        }
    }
    Ok(Ok(omitted_untracked))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_filters_from_unprotected_scopes_are_turned_off() {
        let listing = b"system\0filter.sys.clean\0global\0filter.lfs.process\0\
            command\0filter.cmd.smudge\0local\0filter.a.b.clean\0worktree\0filter.wt.smudge\0\
            local\0filter.a.b.process\0future\0filter.new.clean\0global\0filter.wt.clean\0\
            worktree\0filter.\xff.clean\0local\0core.bare\0";
        assert_eq!(
            unprotected_filter_names(listing),
            [&b"a.b"[..], b"wt", b"new", b"\xff"]
        );
        assert_eq!(unprotected_filter_names(b""), Vec::<Vec<u8>>::new());
    }

    #[test]
    fn a_utf8_filter_name_is_named_and_any_other_refuses() {
        let env = neutral_filters(&[b"lfs".to_vec()], 2).unwrap();
        assert_eq!(env.len(), 9);
        assert_eq!(
            env[0],
            ("GIT_CONFIG_KEY_2".into(), "filter.lfs.clean".into())
        );
        assert_eq!(env[7], ("GIT_CONFIG_VALUE_5".into(), "false".into()));
        assert_eq!(env[8], ("GIT_CONFIG_COUNT".into(), "6".into()));
        assert!(matches!(
            neutral_filters(&[b"lfs".to_vec(), b"\xff".to_vec()], 0),
            Err(GitAcquireError::InvalidSelection { .. })
        ));
    }

    #[test]
    fn off_unix_paths_keep_utf8_and_decode_other_bytes_lossily() {
        assert_eq!(
            utf8_path_from_bytes(b"src/caf\xc3\xa9.rs".to_vec()),
            PathBuf::from("src/caf\u{e9}.rs")
        );
        assert_eq!(
            utf8_path_from_bytes(b"src/a\xffb.rs".to_vec()),
            PathBuf::from("src/a\u{fffd}b.rs")
        );
    }

    #[test]
    fn selections_have_stable_labels() {
        assert_eq!(GitSelection::WorkingTree.label(), "working_tree");
        assert_eq!(GitSelection::Staged.label(), "staged");
        let range = GitSelection::parse_range("main..HEAD").unwrap();
        assert_eq!(range.label(), "range");
    }
}

#[cfg(test)]
#[cfg(unix)]
mod runner_tests {
    use super::*;
    use deep_diff_forge_testkit::Scratch;
    use std::os::unix::fs::PermissionsExt as _;

    /// A stand-in Git for the discovery: `git version` answers `version`; every other call writes
    /// `stdout` and `stderr` exactly and exits `status` (a number, or `kill` for a signal, or
    /// `sleep` to outlast a one-second limit). The discovery is run from its scratch directory.
    #[expect(
        clippy::disallowed_methods,
        reason = "test: writes a stand-in Git through a child process"
    )]
    fn discovery_stub(
        version: &str,
        stdout: &[u8],
        stderr: &[u8],
        status: &str,
    ) -> (Scratch, GitAcquireOptions) {
        static CASE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = CASE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = Scratch::new(&format!("discovery-{n}"));
        std::fs::write(dir.join("out"), stdout).unwrap();
        std::fs::write(dir.join("err"), stderr).unwrap();
        let end = match status {
            "kill" => "kill -9 $$".to_owned(),
            "sleep" => "exec sleep 5".to_owned(),
            code => format!("exit {code}"),
        };
        let stub = dir.join("git");
        // (a child writes the stand-in and sets its mode, so this process never holds the
        // executable open for writing: KI-443, lane TESTS-3)
        let body = format!(
            "for a in \"$@\"; do case $a in version) echo '{version}'; exit 0;; esac; done\ncat '{out}'; cat '{err}' >&2; {end}\n",
            out = dir.join("out").display(),
            err = dir.join("err").display(),
        );
        let made = std::process::Command::new("sh")
            .args([
                "-c",
                "printf '#!/bin/sh\\n%s' \"$1\" > \"$2\" && chmod 755 \"$2\"",
                "sh",
                &body,
            ])
            .arg(&stub)
            .status()
            .unwrap();
        assert!(
            made.success(),
            "child failed to write or chmod the stand-in Git"
        );
        let options = GitAcquireOptions {
            git_program: stub.into_os_string(),
            time_limit: std::time::Duration::from_secs(if status == "sleep" { 1 } else { 30 }),
            ..GitAcquireOptions::default()
        };
        (dir, options)
    }

    /// [`repository_discovery`] with [`discovery_stub`]'s stand-in.
    fn discovery(
        version: &str,
        stdout: &[u8],
        stderr: &[u8],
        status: &str,
    ) -> Result<RepositoryDiscovery, GitAcquireError> {
        let (dir, options) = discovery_stub(version, stdout, stderr, status);
        repository_discovery(dir.path(), &options)
    }

    /// Lane CFGHOOK of 0.11.2, Vesper's answer 6, section 2: `NoRepositoryAccepted` is exit 128,
    /// nothing on the standard output and byte for byte one of Git's two audited messages, from an
    /// audited row; the boundary form's path only completes the message. Every prefix, suffix or
    /// extra byte, an unsafe or relative boundary path, another fatal (dubious ownership, a
    /// garbage gitfile, an arbitrary one), another status, a signal, a byte on the standard
    /// output, the time limit and a Git older than the messages read are refused.
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one table of the accepted and the refused answers, read together"
    )]
    fn only_an_audited_whole_no_repository_message_is_no_repository_accepted() {
        const AUDITED: &str = "git version 2.56.1";
        let plain: &[u8] =
            b"fatal: not a git repository (or any of the parent directories): .git\n";
        let mount = |path: &[u8]| {
            let mut text =
                b"fatal: not a git repository (or any parent up to mount point ".to_vec();
            text.extend_from_slice(path);
            text.extend_from_slice(
                b")\nStopping at filesystem boundary (GIT_DISCOVERY_ACROSS_FILESYSTEM not set).\n",
            );
            text
        };
        let with = |text: &[u8], more: &[u8]| [text, more].concat();
        // accepted: the plain form, and the boundary form with a path that is never opened
        for (case, stderr) in [
            ("the plain message", plain.to_vec()),
            ("the boundary message", mount(b"/var/mnt")),
            (
                "the boundary message naming a path that does not exist",
                mount(b"/ddf-never-opened/\xc3\xa9 x"),
            ),
        ] {
            let found = discovery(AUDITED, b"", &stderr, "128");
            assert!(
                matches!(found, Ok(RepositoryDiscovery::NoRepositoryAccepted)),
                "(control) {case} was not NoRepositoryAccepted: {found:?}"
            );
        }
        // refused: every changed message
        let refused_messages: [(&str, Vec<u8>); 17] = [
            ("a prefix byte", with(b"x", plain)),
            ("a suffix byte", with(plain, b"x")),
            ("an extra line", with(plain, b"fatal: more\n")),
            ("no final newline", plain[..plain.len() - 1].to_vec()),
            (
                "an extra byte inside",
                b"fatal: not a git repository (or any of the parent directories): .gitx\n".to_vec(),
            ),
            (
                "the older capitalised form",
                b"fatal: Not a git repository (or any of the parent directories): .git\n".to_vec(),
            ),
            ("a relative boundary path", mount(b"var/mnt")),
            ("an empty boundary path", mount(b"")),
            ("a boundary path with CR", mount(b"/var/m\rnt")),
            ("a boundary path with LF", mount(b"/var/m\nnt")),
            ("a boundary path with NUL", mount(b"/var/m\0nt")),
            ("a boundary path with ESC", mount(b"/var/m\x1b[2Jnt")),
            ("a boundary path with a tab", mount(b"/var/m\tnt")),
            ("a boundary path not UTF-8", mount(b"/var/m\xffnt")),
            (
                "dubious ownership",
                b"fatal: detected dubious ownership in repository at '/r'\nTo add an exception for this directory, call:\n\n\tgit config --global --add safe.directory /r\n".to_vec(),
            ),
            (
                "a garbage gitfile",
                b"fatal: invalid gitfile format: /r/.git\n".to_vec(),
            ),
            ("an arbitrary fatal", b"fatal: boom\n".to_vec()),
        ];
        for (case, stderr) in refused_messages {
            let found = discovery(AUDITED, b"", &stderr, "128");
            assert!(
                matches!(
                    found,
                    Err(GitAcquireError::CommandFailed {
                        code: Some(128),
                        ..
                    })
                ),
                "{case}: an exit-128 message that is not an audited whole message was accepted: {found:?}"
            );
        }
        // refused: the whole message with another status, a signal or a byte on the standard output
        for (case, stdout, status) in [
            ("exit 1", &b""[..], "1"),
            ("exit 129", &b""[..], "129"),
            ("a signal", &b""[..], "kill"),
            ("a byte on the standard output", &b"/r\n"[..], "128"),
        ] {
            let found = discovery(AUDITED, stdout, plain, status);
            assert!(
                matches!(found, Err(GitAcquireError::CommandFailed { .. })),
                "{case}: the whole message with {case} was accepted: {found:?}"
            );
        }
        // refused: the time limit, and a Git older than the messages read
        let found = discovery(AUDITED, b"", plain, "sleep");
        assert!(
            matches!(found, Err(GitAcquireError::TimedOut { .. })),
            "a discovery past its time limit was accepted: {found:?}"
        );
        let found = discovery("git version 2.25.0", b"", plain, "128");
        assert!(
            matches!(
                found,
                Err(GitAcquireError::CommandFailed {
                    code: Some(128),
                    ..
                })
            ),
            "a Git older than the messages read was classified: {found:?}"
        );
        assert!(
            matches!(
                discovery("git version 2.26.0", b"", plain, "128"),
                Ok(RepositoryDiscovery::NoRepositoryAccepted)
            ),
            "(control) the oldest Git read was not classified"
        );
    }

    /// Lane CFGHOOK of 0.11.2, Vesper's condition on the inherited `GIT_CONFIG_PARAMETERS`: an
    /// environment overlay applied after the removal (the caller's options, the runner's
    /// configuration environment) does not put the variable back into the child's environment.
    #[test]
    fn no_overlay_puts_git_config_parameters_back() {
        let parameters = (
            OsString::from("GIT_CONFIG_PARAMETERS"),
            OsString::from("'hook.p.command'='true' 'hook.p.event'='post-index-change'"),
        );
        let options = GitAcquireOptions {
            env: vec![parameters.clone()],
            ..GitAcquireOptions::default()
        };
        let runner = Runner {
            options: &options,
            cwd: PathBuf::from("/"),
            deadline: deadline_after(std::time::Duration::from_secs(60)),
            config_env: vec![parameters],
            scope: AllowanceScope::new(),
        };
        let command = runner.command(&[OsStr::new("status")]).unwrap();
        let last = command
            .get_envs()
            .filter(|(name, _)| *name == "GIT_CONFIG_PARAMETERS")
            .last()
            .map(|(_, value)| value);
        assert_eq!(
            last,
            Some(None),
            "an environment overlay put GIT_CONFIG_PARAMETERS back into Git's environment"
        );
        // (lane CARRY of 0.11.3: the same under the hooks' named environment of lane HOOKS-ENV,
        // whose cleared environment is set before the overlays)
        let named = GitAcquireOptions {
            env: options.env.clone(),
            environment: GitEnvironment::Named(vec![(
                OsString::from("PATH"),
                OsString::from("/usr/bin:/bin"),
            )]),
            ..GitAcquireOptions::default()
        };
        let under_named = Runner {
            options: &named,
            cwd: PathBuf::from("/"),
            deadline: runner.deadline,
            config_env: runner.config_env.clone(),
            scope: AllowanceScope::new(),
        }
        .command(&[OsStr::new("status")])
        .unwrap()
        .get_envs()
        .filter(|(name, _)| *name == "GIT_CONFIG_PARAMETERS")
        .last()
        .map(|(_, value)| value.map(OsStr::to_os_string));
        // (a cleared command's removal drops the name from its list: absent, or removed, is right)
        assert!(
            !matches!(under_named, Some(Some(_))),
            "an overlay put GIT_CONFIG_PARAMETERS back into the named environment: {under_named:?}"
        );
        // (control) another overlaid name reaches the child
        let options = GitAcquireOptions {
            env: vec![(OsString::from("DDF_PROBE"), OsString::from("1"))],
            ..GitAcquireOptions::default()
        };
        let runner = Runner {
            options: &options,
            ..runner
        };
        assert!(
            runner
                .command(&[])
                .unwrap()
                .get_envs()
                .any(|(name, value)| name == "DDF_PROBE" && value == Some(OsStr::new("1"))),
            "(control) an overlaid name did not reach the child"
        );
    }

    /// A stand-in Git that ignores its arguments and prints exactly `bytes` bytes.
    fn printing(name: &str, bytes: usize) -> (Scratch, GitAcquireOptions) {
        stub(name, &format!("head -c {bytes} /dev/zero | tr '\\0' x\n"))
    }

    /// A stand-in Git's answers, before its own script, to `git version` (an admitted line) and to
    /// the configuration listing (one key, of the command scope, no hook): lane CFGHOOK of 0.11.2, every command but
    /// `version` waits for the admission, and one that can run a hook is listed around.
    pub(super) const ADMITTED_VERSION: &str = "for a in \"$@\"; do case $a in version) echo 'git version 2.56.1'; exit 0;; config) printf 'command\\0core.hookspath\\0'; exit 0;; esac; done\n";

    /// A stand-in Git that answers `git version` with an admitted line, otherwise runs the shell
    /// `script` and ignores its arguments.
    ///
    /// Have a child write a stand-in Git that runs the supplied shell script. This keeps the executable's writable descriptor out of the test process (KI-443).
    #[expect(
        clippy::disallowed_methods,
        reason = "test: writes a stand-in Git through a child process"
    )]
    fn stub(name: &str, script: &str) -> (Scratch, GitAcquireOptions) {
        let dir = Scratch::new(&format!("runner-{name}"));
        let stub = dir.join("git");
        let made = std::process::Command::new("sh")
            .args([
                "-c",
                "printf '#!/bin/sh\\n%s' \"$1\" > \"$2\" && chmod 755 \"$2\"",
                "sh",
                &format!("{ADMITTED_VERSION}{script}"),
            ])
            .arg(&stub)
            .status()
            .unwrap();
        assert!(
            made.success(),
            "child failed to write or chmod the stand-in Git"
        );
        let options = GitAcquireOptions {
            git_program: stub.into_os_string(),
            time_limit: std::time::Duration::from_secs(30),
            ..GitAcquireOptions::default()
        };
        (dir, options)
    }

    /// Review of C2.8b, Vesper's re-read of the closing row 1: a read whose length is not the
    /// length looked at is refused, shorter or longer; the equal length is read.
    #[test]
    fn a_read_of_another_length_than_was_looked_at_is_refused() {
        assert!(
            !read_as_looked(4096, &[b'g'; 13]),
            "a shorter read than was looked at was accepted"
        );
        assert!(
            !read_as_looked(13, &[b'g'; 4096]),
            "a longer read than was looked at was accepted"
        );
        assert!(
            read_as_looked(13, &[b'g'; 13]),
            "(control) a read of the length looked at was refused"
        );
    }

    /// Review of C2.8b, ruling 1 row 8: a name holding a NUL is refused by `exact_name` itself
    /// (the system's path conversion refuses it too: this is held here, not only there); the
    /// same name without the NUL is read, and its final line ends dropped.
    #[test]
    fn a_name_holding_a_nul_is_refused_by_the_reader() {
        let dir = Scratch::new("exact-name-nul");
        let file = dir.join("gitfile");
        std::fs::write(&file, b"gitdir: ../gd\0/../o\n").unwrap();
        assert_eq!(
            exact_name(&file, b"gitdir: "),
            None,
            "a name holding a NUL was read"
        );
        std::fs::write(&file, b"gitdir: ../gd/../o\r\n").unwrap();
        assert_eq!(
            exact_name(&file, b"gitdir: ").map(|(name, _)| name),
            Some(OsString::from("../gd/../o")),
            "(control) the same name without the NUL"
        );
    }

    /// Lane C2.8m of 0.11.2 (KI-323): this server's walk refuses a `..` after a component that is
    /// not a directory, on every system, also where it comes from a link's text, and resolves a
    /// link before a `..` that follows it (the target's parent, as Git 2.56.1 and the kernel do);
    /// a directory is named only where the system's `realpath(3)` agrees. The system's own reading
    /// of each form is asserted per system, so that a run shows it: Linux's `realpath(3)` refuses
    /// `<file>/..`; macOS's takes it by its text (seen on the CI's macOS job, run 46953212791,
    /// where the server answered such a `commondir`).
    #[test]
    fn a_dotdot_after_a_non_directory_is_refused_and_one_after_a_link_is_the_targets_parent() {
        let dir = Scratch::new("walk-dotdot");
        let d = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(d.join("in/cd/sub")).unwrap();
        std::fs::create_dir_all(d.join("t/x")).unwrap();
        std::fs::create_dir_all(d.join("t/cd")).unwrap();
        std::fs::write(d.join("in/cd/ordinary"), "x\n").unwrap();
        std::os::unix::fs::symlink(d.join("t/x"), d.join("in/lnk")).unwrap();
        std::os::unix::fs::symlink("../t/x", d.join("in/rel")).unwrap();
        std::os::unix::fs::symlink("cd/ordinary/..", d.join("in/through")).unwrap();
        // (form, what the walk names, what `realpath(3)` names on Linux, on macOS)
        let macos = cfg!(target_os = "macos");
        for (form, walked, system) in [
            ("in/cd/ordinary/..", None, macos.then_some("in/cd")),
            ("in/cd/ordinary/../..", None, macos.then_some("in")),
            ("in/cd/sub/../ordinary/..", None, macos.then_some("in/cd")),
            ("in/cd/ordinary/./..", None, macos.then_some("in/cd")),
            ("in/cd/missing/..", None, None),
            ("in/through/sub", None, macos.then_some("in/cd/sub")),
            ("in/lnk/..", Some("t"), Some("t")),
            ("in/lnk/../cd", Some("t/cd"), Some("t/cd")),
            ("in/rel/../cd", Some("t/cd"), Some("t/cd")),
            ("in/cd/sub/..", Some("in/cd"), Some("in/cd")),
            ("in/./cd//sub/.", Some("in/cd/sub"), Some("in/cd/sub")),
        ] {
            let path = d.join(form);
            assert_eq!(
                resolved_as_git_reads(&path),
                walked.map(|to| d.join(to)),
                "{form}: the walk"
            );
            assert_eq!(
                std::fs::canonicalize(&path).ok(),
                system.map(|to| d.join(to)),
                "{form}: this system's realpath(3) (macOS: {macos})"
            );
            assert_eq!(
                canonical_dir(&path),
                walked.map(|to| d.join(to)),
                "{form}: the directory named"
            );
        }
        assert_eq!(
            resolved_as_git_reads(&d.join("in/../..")),
            d.parent().map(Path::to_path_buf),
            "(control) `..` after a directory"
        );
        assert_eq!(
            resolved_as_git_reads(Path::new("/..")),
            Some(PathBuf::from("/")),
            "the root's `..` is the root"
        );
        assert_eq!(
            resolved_as_git_reads(Path::new("in/cd")),
            None,
            "a relative path"
        );
    }

    thread_local! {
        /// The reading [`system_reading`] gives in this thread instead of the system's, when set.
        pub(super) static GIVEN_READING: std::cell::RefCell<Option<PathBuf>> =
            const { std::cell::RefCell::new(None) };
        /// Readings [`system_reading`] gives in this thread for these paths only (lane MAC2).
        pub(super) static GIVEN_FOR: std::cell::RefCell<Vec<(PathBuf, PathBuf)>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }

    /// Run `look` with `reading` given as the system's reading of `at` alone (lane MAC2).
    fn with_reading_for<T>(at: &Path, reading: &Path, look: impl FnOnce() -> T) -> T {
        GIVEN_FOR.with(|given| {
            given
                .borrow_mut()
                .push((at.to_path_buf(), reading.to_path_buf()));
        });
        let out = look();
        GIVEN_FOR.with(|given| given.borrow_mut().clear());
        out
    }

    /// A Git directory's shape at `git`: `HEAD` naming a ref, `objects` and `refs` directories.
    fn git_dir_shape(git: &Path) {
        std::fs::create_dir_all(git.join("objects")).unwrap();
        std::fs::create_dir_all(git.join("refs")).unwrap();
        std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    }

    /// Lane MAC2 of 0.11.2 (KI-343, site B): a nested `.git` that is a link whose text holds
    /// `<file>/..` (`D/.git -> f/..`, beside `D/HEAD`, `D/objects`, `D/refs`). macOS's
    /// `realpath(3)` names `D` by the text; the kernel, through which Git opens `D/.git`, refuses
    /// it, so Git takes `D` for no repository and enters it. Given macOS's reading, the look
    /// refuses (`Nested`): it does not take `D` for a repository the walk may skip. The system's
    /// own reading here (Linux: ENOTDIR) refuses too; the agreeing control, a `.git` link to a
    /// Git directory, is a repository; its sibling `D/.git -> f/../gitfile` is refused the same way.
    #[test]
    fn a_nested_git_link_is_taken_only_where_the_systems_reading_agrees_with_the_walk() {
        let dir = Scratch::new("mac2-nested-link");
        let top = std::fs::canonicalize(dir.path()).unwrap();
        let git_dir = top.join(".git");
        std::fs::create_dir_all(&git_dir).unwrap();
        let allowed = |path: &Path| path.starts_with(&top);
        let d = top.join("D");
        git_dir_shape(&d);
        std::fs::write(d.join("f"), "x\n").unwrap();
        std::os::unix::fs::symlink("f/..", d.join(".git")).unwrap();
        let given = with_reading_for(&d.join(".git"), &d, || {
            nested_git_dir(&d, &git_dir, &allowed)
        });
        assert!(
            matches!(given, Err(Indirection::Nested)),
            "a reading of D/.git -> f/.. by its text was taken by the nested look"
        );
        assert!(
            matches!(
                nested_git_dir(&d, &git_dir, &allowed),
                Err(Indirection::Nested)
            ),
            "(control) the system's own reading, nothing given"
        );
        // the sibling: `f/../gitfile`, the file naming a Git directory inside the roots
        let s = top.join("S");
        git_dir_shape(&s.join("G"));
        std::fs::write(s.join("f"), "x\n").unwrap();
        std::fs::write(s.join("gitfile"), "gitdir: G\n").unwrap();
        std::os::unix::fs::symlink("f/../gitfile", s.join(".git")).unwrap();
        let given = with_reading_for(&s.join(".git"), &s.join("gitfile"), || {
            nested_git_dir(&s, &git_dir, &allowed)
        });
        assert!(
            matches!(given, Err(Indirection::Nested)),
            "a reading of S/.git -> f/../gitfile by its text was taken by the nested look"
        );
        // the control: a link the two readings agree on, to a Git directory
        let c = top.join("C");
        git_dir_shape(&top.join("CG"));
        std::fs::create_dir_all(&c).unwrap();
        std::os::unix::fs::symlink("../CG", c.join(".git")).unwrap();
        assert!(
            matches!(
                nested_git_dir(&c, &git_dir, &allowed),
                Ok(Nested::Repository)
            ),
            "(control) an agreeing link to a Git directory"
        );
    }

    /// Lane MAC2 of 0.11.2 (KI-343, site D): a link on the way to a compared path whose text
    /// holds `<file>/..` (`p -> f/..`): macOS's `realpath(3)` names the top by the text, and the
    /// kernel refuses it. Given that reading, the look refuses (`LinkOnTheWay`) rather than going
    /// on beneath; the system's own reading here refuses too; the control, a link to a directory
    /// inside, goes on.
    #[test]
    fn a_link_on_the_way_is_followed_only_where_the_systems_reading_agrees_with_the_walk() {
        let dir = Scratch::new("mac2-way-link");
        let top = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(top.join("f"), "x\n").unwrap();
        std::fs::create_dir_all(top.join("sub")).unwrap();
        std::os::unix::fs::symlink("f/..", top.join("p")).unwrap();
        std::os::unix::fs::symlink("sub", top.join("q")).unwrap();
        let allowed = |path: &Path| path.starts_with(&top);
        let look = |prefix: &[u8]| {
            let deadline = deadline_after(std::time::Duration::from_secs(30));
            OnTheWay::new(&top, &allowed, deadline).prefix(prefix)
        };
        assert_eq!(
            with_reading_for(&top.join("p"), &top, || look(b"p")),
            Err(Indirection::LinkOnTheWay),
            "a reading of p -> f/.. by its text was followed"
        );
        assert_eq!(
            look(b"p"),
            Err(Indirection::LinkOnTheWay),
            "(control) the system's own reading, nothing given"
        );
        assert_eq!(look(b"q"), Ok(true), "(control) an agreeing link inside");
    }

    /// Lane MAC2 of 0.11.2 (KI-343, site C, no change): a nested Git directory whose `objects` is
    /// a link with `<file>/..` in its text. Given macOS's reading of it (the directory holding
    /// `f`, inside the roots), the look still leaves the directory `Plain`, so the walk enters it,
    /// as Git does: whether `objects` may be searched is asked of the kernel (`searchable`),
    /// which refuses `f/..` as Git's `access` does.
    #[test]
    fn a_link_the_kernel_cannot_follow_leaves_the_directory_entered() {
        let dir = Scratch::new("mac2-objects-link");
        let top = std::fs::canonicalize(dir.path()).unwrap();
        let git_dir = top.join(".git");
        std::fs::create_dir_all(&git_dir).unwrap();
        let allowed = |path: &Path| path.starts_with(&top);
        let d = top.join("D");
        let git = d.join(".git");
        std::fs::create_dir_all(git.join("refs")).unwrap();
        std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(git.join("f"), "x\n").unwrap();
        std::os::unix::fs::symlink("f/..", git.join("objects")).unwrap();
        let given = with_reading_for(&git.join("objects"), &git, || {
            nested_git_dir(&d, &git_dir, &allowed)
        });
        assert!(
            matches!(given, Ok(Nested::Plain)),
            "a reading of objects -> f/.. by its text made D a repository the walk skips"
        );
    }

    /// The closing of lane C2.8m, row 4: [`canonical_dir`] itself goes through the agreement.
    /// Given a system reading that takes `lnk/..` by its text, it names no directory; given the
    /// reading the walk gives, it names that one. (The same on every system: the reading is
    /// given, not the system's.)
    #[test]
    fn canonical_dir_names_a_directory_only_through_the_agreement() {
        let dir = Scratch::new("walk-through");
        let d = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(d.join("in")).unwrap();
        std::fs::create_dir_all(d.join("t/x")).unwrap();
        std::os::unix::fs::symlink(d.join("t/x"), d.join("in/lnk")).unwrap();
        let path = d.join("in/lnk/..");
        let given = |reading: &Path| {
            GIVEN_READING.with(|given| *given.borrow_mut() = Some(reading.to_path_buf()));
            let named = canonical_dir(&path);
            GIVEN_READING.with(|given| *given.borrow_mut() = None);
            named
        };
        assert_eq!(
            given(&d.join("in")),
            None,
            "a reading of in/lnk/.. by its text was taken by canonical_dir"
        );
        assert_eq!(
            given(&d.join("t")),
            Some(d.join("t")),
            "(control) the agreeing reading"
        );
        assert_eq!(
            canonical_dir(&path),
            Some(d.join("t")),
            "(control) the system's own reading, nothing given"
        );
    }

    /// Lane C2.8m of 0.11.2: a directory is named only where the system's reading agrees with the
    /// walk. Linux's `realpath(3)` never disagrees with it, so a reading that does is given here:
    /// one that takes `lnk/..` by its text (the reading that would have read outside), one that
    /// takes `<file>/..` by its text (macOS's, measured on the CI's macOS job, run 46972541262),
    /// and one that names another existing directory; each is refused, and the system's own
    /// reading of the same paths is answered or refused as the walk is.
    #[test]
    fn a_directory_is_named_only_where_the_systems_reading_agrees_with_the_walk() {
        let dir = Scratch::new("walk-agree");
        let d = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(d.join("in/cd")).unwrap();
        std::fs::create_dir_all(d.join("t/x")).unwrap();
        std::fs::write(d.join("in/cd/ordinary"), "x\n").unwrap();
        std::os::unix::fs::symlink(d.join("t/x"), d.join("in/lnk")).unwrap();
        for (form, given) in [
            ("in/lnk/..", "in"),
            ("in/cd/ordinary/..", "in/cd"),
            ("in/cd", "t/x"),
        ] {
            let path = d.join(form);
            assert_eq!(
                agreed_dir(&path, |_| Ok(d.join(given))),
                None,
                "{form}: a reading of {given}, which the walk does not give, was taken"
            );
        }
        assert_eq!(
            canonical_dir(&d.join("in/lnk/..")),
            Some(d.join("t")),
            "(control) the system's reading of a link and `..`"
        );
        assert_eq!(
            canonical_dir(&d.join("in/cd")),
            Some(d.join("in/cd")),
            "(control) the system's reading of a directory"
        );
        assert_eq!(
            agreed_dir(&d.join("in/cd"), |_| Ok(d.join("in/cd"))),
            Some(d.join("in/cd")),
            "(control) an agreeing reading"
        );
    }

    /// Lane C2.8m of 0.11.2: the walk's two other refusals, each by its own member: a name after
    /// a regular file, and a component it cannot look at (under a directory it may not search);
    /// [`canonical_dir`] names no directory for either. (An empty link text, its last refusal,
    /// cannot be made on Linux, whose `symlink(2)` refuses one.)
    #[test]
    fn the_walk_refuses_a_name_after_a_file_and_a_component_it_cannot_look_at() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = Scratch::new("walk-exits");
        let d = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(d.join("cd")).unwrap();
        std::fs::create_dir_all(d.join("locked/in")).unwrap();
        std::fs::write(d.join("cd/ordinary"), "x\n").unwrap();
        let after_a_file = d.join("cd/ordinary/x");
        assert_eq!(
            resolved_as_git_reads(&after_a_file),
            None,
            "a name after a file"
        );
        assert_eq!(canonical_dir(&after_a_file), None, "a name after a file");
        let locked = d.join("locked/in");
        assert_eq!(
            resolved_as_git_reads(&locked),
            Some(locked.clone()),
            "(control) before the lock"
        );
        std::fs::set_permissions(d.join("locked"), std::fs::Permissions::from_mode(0o000)).unwrap();
        let (walked, named) = (resolved_as_git_reads(&locked), canonical_dir(&locked));
        std::fs::set_permissions(d.join("locked"), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            walked, None,
            "a component under a directory it may not search"
        );
        assert_eq!(
            named, None,
            "a component under a directory it may not search"
        );
    }

    /// Lane C2.8m of 0.11.2: the walk follows [`LINKS_MOST`] links (glibc's bound, measured: 40
    /// followed, a 41st refused) and refuses one more, so that it refuses no chain Linux resolved.
    #[test]
    fn the_walk_follows_forty_links_and_refuses_a_forty_first() {
        let dir = Scratch::new("walk-links");
        let d = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir(d.join("end")).unwrap();
        let mut previous = "end".to_owned();
        for n in 1..=LINKS_MOST + 1 {
            let name = format!("l{n}");
            std::os::unix::fs::symlink(&previous, d.join(&name)).unwrap();
            previous = name;
        }
        assert_eq!(
            resolved_as_git_reads(&d.join(format!("l{LINKS_MOST}"))),
            Some(d.join("end")),
            "{LINKS_MOST} links"
        );
        assert_eq!(
            resolved_as_git_reads(&d.join(format!("l{}", LINKS_MOST + 1))),
            None,
            "one link more"
        );
    }

    /// Directories laid out as a Git directory for [`look_within`]: `.git` under a top level,
    /// with `objects/ab` and `refs/heads/main`.
    fn layout(name: &str) -> (Scratch, RepositoryDirs) {
        let dir = Scratch::new(&format!("look-{name}"));
        let top = dir.path().to_path_buf();
        let git = top.join(".git");
        std::fs::create_dir_all(git.join("objects/ab")).unwrap();
        std::fs::create_dir_all(git.join("refs/heads")).unwrap();
        std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(git.join("refs/heads/main"), "0".repeat(40)).unwrap();
        let dirs = RepositoryDirs {
            top,
            git_dir: git.clone(),
            common_dir: git,
            has_alternates: false,
        };
        (dir, dirs)
    }

    fn ample() -> std::time::Instant {
        deadline_after(std::time::Duration::from_secs(60))
    }

    /// [`look_within`]'s refusal or its passing, without what it keeps.
    fn look_ok(
        dirs: &RepositoryDirs,
        deadline: std::time::Instant,
        entries: usize,
        depth: usize,
    ) -> Result<(), Indirection> {
        look_within(dirs, deadline, entries, depth).map(drop)
    }

    /// One case of [`the_search_decision_takes_eacces_only_from_each_of_the_three_results`]: its
    /// name, the three results, whether the directory is passed.
    type Case = (
        &'static str,
        std::io::Result<bool>,
        std::io::Result<()>,
        std::io::Error,
        bool,
    );

    /// Lane C2.10b, ruling 1 row 3 (the Claude reviewer's finding 2): the decision on the three
    /// results, each on the raw errno, with every result injected: passed only for a directory,
    /// a search refused with EACCES and a `.git` look refused with EACCES. The search result
    /// EPERM, ELOOP, ENOTDIR, ENOSYS, an error with no errno (a `PermissionDenied` made by
    /// kind), or success: not passed (plant: the search result accepted by its `ErrorKind`).
    #[test]
    fn the_search_decision_takes_eacces_only_from_each_of_the_three_results() {
        let errno = std::io::Error::from_raw_os_error;
        let (eperm, enotdir, eio) = (1, 20, 5);
        let (eloop, enosys) = if cfg!(target_os = "linux") {
            (40, 38)
        } else {
            (62, 78)
        };
        let dir = || -> std::io::Result<bool> { Ok(true) };
        let no_errno =
            || std::io::Error::new(std::io::ErrorKind::PermissionDenied, "made by its kind");
        let mut got = Vec::new();
        let cases: Vec<Case> = vec![
            ("all three", dir(), Err(errno(EACCES)), errno(EACCES), true),
            ("search granted", dir(), Ok(()), errno(EACCES), false),
            (
                "search EPERM",
                dir(),
                Err(errno(eperm)),
                errno(EACCES),
                false,
            ),
            (
                "search ELOOP",
                dir(),
                Err(errno(eloop)),
                errno(EACCES),
                false,
            ),
            (
                "search ENOTDIR",
                dir(),
                Err(errno(enotdir)),
                errno(EACCES),
                false,
            ),
            (
                "search ENOSYS",
                dir(),
                Err(errno(enosys)),
                errno(EACCES),
                false,
            ),
            (
                "search, no errno",
                dir(),
                Err(no_errno()),
                errno(EACCES),
                false,
            ),
            (
                "not a directory",
                Ok(false),
                Err(errno(EACCES)),
                errno(EACCES),
                false,
            ),
            (
                "lstat of dir EACCES",
                Err(errno(EACCES)),
                Err(errno(EACCES)),
                errno(EACCES),
                false,
            ),
            (".git EPERM", dir(), Err(errno(EACCES)), errno(eperm), false),
            (".git EIO", dir(), Err(errno(EACCES)), errno(eio), false),
            (
                ".git, no errno",
                dir(),
                Err(errno(EACCES)),
                no_errno(),
                false,
            ),
        ];
        for (member, kind, search, dotgit, passed) in cases {
            if search_refused(&kind, &search, &dotgit) != passed {
                got.push(format!("{member}: expected passed={passed}"));
            }
        }
        assert!(got.is_empty(), "{}", got.join("\n"));
    }

    /// Lane C2.10b (KI-327; Vesper's answer to the design question): a directory is passed as one
    /// Git cannot search only when all three hold, each on the raw errno: `lstat(dir)` a directory;
    /// the kernel refuses a search of `dir` itself (`faccessat(…, X_OK, AT_EACCESS)` fails with
    /// EACCES); the `.git` look failed with `EACCES`. Members: mode 000 and 0400 with `EACCES`: passed; `EPERM`, `ELOOP`,
    /// `ENOTDIR`, `ENAMETOOLONG` and `EIO` at the `.git` look of the same directory: not passed;
    /// `EACCES` at the `.git` look of a directory the kernel lets this process search (what an ACL
    /// that denies reading `.git`'s attributes and allows the search gives on macOS): not passed
    /// (plant: condition 2 removed or replaced by success turns this red); `EACCES` where `dir`
    /// is not there or is a regular file: not passed (plant: condition 1 removed).
    #[test]
    fn a_directory_is_passed_as_unsearchable_only_on_eacces_and_a_search_the_kernel_refuses() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = Scratch::new("c210b-unsearchable");
        let top = std::fs::canonicalize(dir.path()).unwrap();
        let errno = std::io::Error::from_raw_os_error;
        let shut = top.join("shut");
        let readonly = top.join("readonly");
        let open = top.join("open");
        for d in [&shut, &readonly, &open] {
            std::fs::create_dir(d).unwrap();
            std::fs::write(d.join(".git"), "gitdir: /nonexistent-c210b\n").unwrap();
        }
        std::fs::write(top.join("file"), "f\n").unwrap();
        let mode = |at: &Path, m: u32| {
            std::fs::set_permissions(at, std::fs::Permissions::from_mode(m)).unwrap();
        };
        mode(&shut, 0o000);
        mode(&readonly, 0o400);
        let (eperm, eloop, enametoolong) = if cfg!(target_os = "linux") {
            (1, 40, 36)
        } else {
            (1, 62, 63)
        };
        let enotdir = 20;
        let eio = 5;
        let mut got = Vec::new();
        // (the kernel's own answer for the `.git` look of each directory, beside the injected ones)
        let looked = |d: &Path| std::fs::symlink_metadata(d.join(".git")).err();
        for (member, d, error, passed) in [
            ("000, the kernel's EACCES", &shut, looked(&shut), true),
            (
                "0400, the kernel's EACCES",
                &readonly,
                looked(&readonly),
                true,
            ),
            ("000, EACCES", &shut, Some(errno(EACCES)), true),
            ("000, EPERM", &shut, Some(errno(eperm)), false),
            ("000, ELOOP", &shut, Some(errno(eloop)), false),
            ("000, ENOTDIR", &shut, Some(errno(enotdir)), false),
            ("000, ENAMETOOLONG", &shut, Some(errno(enametoolong)), false),
            ("000, EIO", &shut, Some(errno(eio)), false),
            ("searchable, EACCES", &open, Some(errno(EACCES)), false),
            (
                "not there, EACCES",
                &top.join("absent"),
                Some(errno(EACCES)),
                false,
            ),
            (
                "a regular file, EACCES",
                &top.join("file"),
                Some(errno(EACCES)),
                false,
            ),
        ] {
            let Some(error) = error else {
                got.push(format!("{member}: the .git look succeeded (no fixture)"));
                continue;
            };
            if git_cannot_search(d, &error) != passed {
                got.push(format!(
                    "{member}: expected passed={passed}, error {error:?}"
                ));
            }
        }
        mode(&shut, 0o755);
        mode(&readonly, 0o755);
        assert!(got.is_empty(), "{}", got.join("\n"));
    }

    /// Lane PIDX, row 0 (KI-403; the Claude reviewer of lane C2.10b, L2): the search check asks
    /// about the directory itself, never through a link put in its place after its `lstat`. Each
    /// case is decided as [`git_cannot_search`] would decide it had `lstat` found a directory
    /// before the swap and the `.git` look failed with EACCES. A directory of mode 000 or 0400:
    /// passed (the kernel's EACCES); 0100 and 0755: not passed (searchable); a link to a directory
    /// of mode 000 or 0400, to one of 0755, and a dangling link: not passed (plant: the check's
    /// `AT_SYMLINK_NOFOLLOW` removed: a link to a 000 directory is passed).
    #[test]
    fn the_search_check_asks_about_the_directory_itself_and_never_through_a_link() {
        let dir = Scratch::new("pidx-search-nofollow");
        let top = std::fs::canonicalize(dir.path()).unwrap();
        let errno = std::io::Error::from_raw_os_error;
        let mode = |at: &Path, m: u32| {
            std::fs::set_permissions(at, std::fs::Permissions::from_mode(m)).unwrap();
        };
        let modes = [0o000, 0o400, 0o100, 0o755];
        for m in modes {
            std::fs::create_dir(top.join(format!("d{m:04o}"))).unwrap();
        }
        for (link, to) in [
            ("link-to-0000", top.join("d0000")),
            ("link-to-0400", top.join("d0400")),
            ("link-to-0755", top.join("d0755")),
            ("link-dangling", top.join("absent")),
        ] {
            std::os::unix::fs::symlink(to, top.join(link)).unwrap();
        }
        for m in modes {
            mode(&top.join(format!("d{m:04o}")), m);
        }
        let mut got = Vec::new();
        for (member, name, passed) in [
            ("000", "d0000", true),
            ("0400", "d0400", true),
            ("0100", "d0100", false),
            ("0755", "d0755", false),
            ("a link to a 000 directory", "link-to-0000", false),
            ("a link to a 0400 directory", "link-to-0400", false),
            ("a link to a 0755 directory", "link-to-0755", false),
            ("a dangling link", "link-dangling", false),
        ] {
            let search = search_of(&top.join(name));
            if search_refused(&Ok(true), &search, &errno(EACCES)) != passed {
                got.push(format!(
                    "{member}: expected passed={passed}, the search check gave {search:?}"
                ));
            }
        }
        for m in modes {
            mode(&top.join(format!("d{m:04o}")), 0o755);
        }
        assert!(got.is_empty(), "{}", got.join("\n"));
    }

    /// Lane PIDX, row 0 (KI-403; the Claude reviewer of lane C2.10b, L2): a FIFO put in the
    /// parent's place does not hold the search check, and a link in the parent's place is not
    /// opened through. The parent of a directory `D` of mode 000 is, in turn: (control) that
    /// directory itself: passed, the kernel's EACCES; a link to it: not passed; a FIFO with no
    /// writer: not passed, and answered within the member's bound of five seconds (plant: the
    /// parent opened with `std::fs::File::open` again: the link is passed and the FIFO holds the
    /// check). A held check is freed by the member's own writer (a non-blocking open of the FIFO
    /// for writing), and the FIFO is removed at the end.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: `mkfifo` makes the FIFO put in the parent's place"
    )]
    fn a_fifo_or_a_link_in_the_parent_s_place_neither_holds_nor_passes_the_search_check() {
        use rustix::fs::{Mode, OFlags};
        let dir = Scratch::new("pidx-parent-fifo");
        let top = std::fs::canonicalize(dir.path()).unwrap();
        let errno = std::io::Error::from_raw_os_error;
        let real = top.join("real");
        std::fs::create_dir_all(real.join("D")).unwrap();
        std::os::unix::fs::symlink(&real, top.join("link")).unwrap();
        let fifo = top.join("fifo");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .is_ok_and(|done| done.success()),
            "mkfifo"
        );
        std::fs::set_permissions(real.join("D"), std::fs::Permissions::from_mode(0o000)).unwrap();
        let bound = std::time::Duration::from_secs(5);
        let mut got = Vec::new();
        for (member, parent, passed) in [
            ("(control) a directory", real.clone(), true),
            ("a link to that directory", top.join("link"), false),
            ("a FIFO with no writer", fifo.clone(), false),
        ] {
            let (sent, answer) = std::sync::mpsc::channel();
            let asking = std::thread::spawn(move || {
                let _ = sent.send(search_of(&parent.join("D")));
            });
            let search = if let Ok(search) = answer.recv_timeout(bound) {
                search
            } else {
                got.push(format!(
                    "{member}: the search check was held past {bound:?}"
                ));
                // the member's own writer: it ends a read-only open waiting on the FIFO
                drop(rustix::fs::open(
                    &fifo,
                    OFlags::WRONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
                    Mode::empty(),
                ));
                let Ok(search) = answer.recv_timeout(bound) else {
                    got.push(format!("{member}: still held after the member's writer"));
                    continue;
                };
                search
            };
            asking.join().unwrap();
            if search_refused(&Ok(true), &search, &errno(EACCES)) != passed {
                got.push(format!(
                    "{member}: expected passed={passed}, the search check gave {search:?}"
                ));
            }
        }
        std::fs::remove_file(&fifo).unwrap();
        std::fs::set_permissions(real.join("D"), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(got.is_empty(), "{}", got.join("\n"));
    }

    /// Lane PIDX, ruling 1 on row 0 (Vesper's M1): an EACCES counts only when the object that
    /// answered it is a directory. A mode-000 regular file and a mode-000 FIFO at `D` (what a
    /// replacement after `D`'s `lstat` leaves there) are decided with `kind` a directory (the
    /// stale type) and the real search of the object: not passed; (control) a mode-000
    /// directory: passed. Each case first asks the kernel itself and requires EACCES there, so the
    /// member cannot pass without the case it names (plant: the `statat` after the access result
    /// removed: the file and the FIFO are passed). Nothing here opens the FIFO (`accessat` and
    /// `statat` do not); each search still runs under a bound of five seconds with the member's
    /// own non-blocking writer, and the FIFO is removed at the end.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: `mkfifo` makes the FIFO put in the directory's place"
    )]
    fn an_eacces_from_an_object_that_is_not_a_directory_is_not_passed() {
        use rustix::fs::{Access, AtFlags, Mode, OFlags};
        let dir = Scratch::new("pidx-eacces-not-a-directory");
        let top = std::fs::canonicalize(dir.path()).unwrap();
        let errno = std::io::Error::from_raw_os_error;
        std::fs::create_dir(top.join("dir000")).unwrap();
        std::fs::write(top.join("file000"), "f\n").unwrap();
        assert!(
            std::process::Command::new("mkfifo")
                .arg(top.join("fifo000"))
                .status()
                .is_ok_and(|done| done.success()),
            "mkfifo"
        );
        let mode = |name: &str, m: u32| {
            std::fs::set_permissions(top.join(name), std::fs::Permissions::from_mode(m)).unwrap();
        };
        for name in ["dir000", "file000", "fifo000"] {
            mode(name, 0o000);
        }
        let bound = std::time::Duration::from_secs(5);
        let mut got = Vec::new();
        for (member, name, passed) in [
            ("(control) a mode-000 directory", "dir000", true),
            ("a mode-000 regular file", "file000", false),
            ("a mode-000 FIFO", "fifo000", false),
        ] {
            let kernel = rustix::fs::accessat(
                rustix::fs::CWD,
                top.join(name),
                Access::EXEC_OK,
                AtFlags::EACCESS | AtFlags::SYMLINK_NOFOLLOW,
            );
            if kernel != Err(rustix::io::Errno::ACCESS) {
                got.push(format!(
                    "{member}: NOT RUN: the kernel's own answer was {kernel:?}, not EACCES"
                ));
                continue;
            }
            let (sent, answer) = std::sync::mpsc::channel();
            let at = top.join(name);
            let asking = std::thread::spawn(move || {
                let _ = sent.send(search_of(&at));
            });
            let search = if let Ok(search) = answer.recv_timeout(bound) {
                search
            } else {
                got.push(format!(
                    "{member}: the search check was held past {bound:?}"
                ));
                drop(rustix::fs::open(
                    top.join(name),
                    OFlags::WRONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
                    Mode::empty(),
                ));
                let Ok(search) = answer.recv_timeout(bound) else {
                    got.push(format!("{member}: still held after the member's writer"));
                    continue;
                };
                search
            };
            asking.join().unwrap();
            if search_refused(&Ok(true), &search, &errno(EACCES)) != passed {
                got.push(format!(
                    "{member}: expected passed={passed}, the search check gave {search:?}"
                ));
            }
        }
        for name in ["dir000", "file000", "fifo000"] {
            mode(name, 0o755);
        }
        std::fs::remove_file(top.join("fifo000")).unwrap();
        assert!(got.is_empty(), "{}", got.join("\n"));
    }

    /// One case of [`the_type_check_follows_the_access_denial_and_sees_a_replacement`]: `dir` (a
    /// mode-000 directory) searched through [`search_through`] with the real `accessat`; the hook
    /// after the denial replaces `dir` by `replacement` ("file", "fifo", "link" to `shut`, or
    /// nothing). Returns the search's result and whether the hook ran.
    #[expect(
        clippy::disallowed_methods,
        reason = "test: `mkfifo` makes the FIFO that replaces the directory"
    )]
    fn replaced_after_denial(
        dir: &Path,
        replacement: Option<&str>,
        shut: &Path,
    ) -> (std::io::Result<()>, bool) {
        let mut ran = false;
        let search = search_through(
            dir,
            |parent, name, flags| {
                rustix::fs::accessat(parent, name, rustix::fs::Access::EXEC_OK, flags)
            },
            || {
                ran = true;
                let Some(kind) = replacement else { return };
                std::fs::remove_dir(dir).unwrap();
                match kind {
                    "file" => std::fs::write(dir, "f\n").unwrap(),
                    "fifo" => assert!(
                        std::process::Command::new("mkfifo")
                            .arg(dir)
                            .status()
                            .is_ok_and(|done| done.success()),
                        "mkfifo"
                    ),
                    _ => std::os::unix::fs::symlink(shut, dir).unwrap(),
                }
                if kind != "link" {
                    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o000)).unwrap();
                }
            },
        );
        (search, ran)
    }

    /// Lane PIDX, ruling 2 on row 0 (Vesper's M1 of her confirming read, her falsifier): the type
    /// check follows the access denial. Through the seam of [`search_through`], after the real
    /// access call has answered EACCES for a mode-000 directory `D`, the hook replaces `D` by a
    /// mode-000 regular file, a mode-000 FIFO or a link to a mode-000 directory; the real no-follow
    /// `statat` through the held parent descriptor then runs. Named assertion: the replacement
    /// gives no raw EACCES and is not passed (plant: the type check moved before the access call:
    /// the replacement is passed with EACCES). The control, no replacement: passed. Each case runs
    /// on its own thread under a bound of five seconds with the member's own non-blocking writer
    /// (nothing here opens the FIFO: `statat` does not), and every fixture is removed at the end.
    #[test]
    fn the_type_check_follows_the_access_denial_and_sees_a_replacement() {
        use rustix::fs::{Mode, OFlags};
        let dir = Scratch::new("pidx-seam-order");
        let top = std::fs::canonicalize(dir.path()).unwrap();
        let errno = std::io::Error::from_raw_os_error;
        let shut = top.join("shut000");
        std::fs::create_dir(&shut).unwrap();
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o000)).unwrap();
        let bound = std::time::Duration::from_secs(5);
        let mut got = Vec::new();
        for (n, (member, replacement)) in [
            ("(control) no replacement", None),
            ("a mode-000 regular file", Some("file")),
            ("a mode-000 FIFO", Some("fifo")),
            ("a link to a mode-000 directory", Some("link")),
        ]
        .into_iter()
        .enumerate()
        {
            let d = top.join(format!("D{n}"));
            std::fs::create_dir(&d).unwrap();
            std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o000)).unwrap();
            let (sent, answer) = std::sync::mpsc::channel();
            let (at, to) = (d.clone(), shut.clone());
            let asking = std::thread::spawn(move || {
                let _ = sent.send(replaced_after_denial(&at, replacement, &to));
            });
            let (search, ran) = if let Ok(done) = answer.recv_timeout(bound) {
                done
            } else {
                got.push(format!(
                    "{member}: the search check was held past {bound:?}"
                ));
                drop(rustix::fs::open(
                    &d,
                    OFlags::WRONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
                    Mode::empty(),
                ));
                let Ok(done) = answer.recv_timeout(bound) else {
                    got.push(format!("{member}: still held after the member's writer"));
                    continue;
                };
                done
            };
            asking.join().unwrap();
            let passed = search_refused(&Ok(true), &search, &errno(EACCES));
            if !ran {
                got.push(format!(
                    "{member}: NOT RUN: the access call did not answer EACCES ({search:?})"
                ));
            } else if replacement.is_none() {
                if !passed {
                    got.push(format!("{member}: expected passed=true, got {search:?}"));
                }
            } else if search.as_ref().err().and_then(std::io::Error::raw_os_error) == Some(EACCES)
                || passed
            {
                got.push(format!(
                    "{member}, put in D after the access denial: the type check did not see it \
                     (a raw EACCES or passed: {search:?})"
                ));
            }
            if replacement != Some("link") {
                std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            if replacement == Some("fifo") {
                std::fs::remove_file(&d).unwrap();
            }
        }
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(got.is_empty(), "{}", got.join("\n"));
    }

    /// Lane PIDX, ruling 2 on row 0 (Vesper's L1 of her confirming read): the access call asks
    /// about `D` itself: through the seam of [`search_through`] its flags are recorded, and they
    /// carry `AT_SYMLINK_NOFOLLOW` and `AT_EACCESS` (plant: `AT_SYMLINK_NOFOLLOW` removed from the
    /// call: red by this assertion's words); a mode-000 directory is still passed.
    #[test]
    fn the_access_call_asks_about_the_directory_itself_with_the_effective_credentials() {
        use rustix::fs::AtFlags;
        let dir = Scratch::new("pidx-seam-flags");
        let top = std::fs::canonicalize(dir.path()).unwrap();
        let d = top.join("D");
        std::fs::create_dir(&d).unwrap();
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o000)).unwrap();
        let mut asked = Vec::new();
        let search = search_through(
            &d,
            |parent, name, flags| {
                asked.push(flags);
                rustix::fs::accessat(parent, name, rustix::fs::Access::EXEC_OK, flags)
            },
            || {},
        );
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            asked.len() == 1 && asked[0].contains(AtFlags::SYMLINK_NOFOLLOW),
            "the access call's flags {asked:?} lack AT_SYMLINK_NOFOLLOW"
        );
        assert!(
            asked[0].contains(AtFlags::EACCESS),
            "the access call's flags {asked:?} lack AT_EACCESS"
        );
        let errno = std::io::Error::from_raw_os_error;
        assert!(
            search_refused(&Ok(true), &search, &errno(EACCES)),
            "a mode-000 directory was not passed: {search:?}"
        );
    }

    /// Lane PIDX, C1 (ruling 3 on row 1; Vesper's answers 1 and 2): the look keeps the worktree's
    /// Git directory open, the one it walked, and the identity it found for its `index` and for
    /// each `sharedindex.*`: absent, present, and in a linked worktree's own Git directory rather
    /// than the common one's (plant: nothing recorded: the index reads as absent).
    #[test]
    fn the_look_keeps_the_git_directory_handle_and_the_index_identity() {
        use std::os::unix::fs::MetadataExt as _;
        let (_dir, dirs) = layout("keeps");
        let at = |path: &Path| identity(&std::fs::symlink_metadata(path).unwrap());
        let mut got = Vec::new();
        let looked = look_within(&dirs, ample(), LOOK_ENTRIES, LOOK_DEPTH).unwrap();
        if looked.index().is_some() {
            got.push(format!("no index: one was recorded ({:?})", looked.index()));
        }
        std::fs::write(dirs.git_dir.join("index"), "DIRC").unwrap();
        let shared = format!("sharedindex.{}", "a".repeat(40));
        std::fs::write(dirs.git_dir.join(&shared), "x").unwrap();
        let looked = look_within(&dirs, ample(), LOOK_ENTRIES, LOOK_DEPTH).unwrap();
        if looked.git_dir_identity() != at(&dirs.git_dir) {
            got.push("the held Git directory is not the one at its name".to_owned());
        }
        let held = std::fs::File::from(looked.git_dir().try_clone_to_owned().unwrap())
            .metadata()
            .unwrap();
        if (held.dev(), held.ino()) != (at(&dirs.git_dir).dev, at(&dirs.git_dir).ino) {
            got.push("the handle kept is not the Git directory".to_owned());
        }
        if looked.index() != Some(at(&dirs.git_dir.join("index"))) {
            got.push(format!(
                "an index: the identity recorded is {:?}",
                looked.index()
            ));
        }
        let expected = vec![(OsString::from(&shared), at(&dirs.git_dir.join(&shared)))];
        if looked.shared_indexes().to_vec() != expected {
            got.push(format!(
                "a shared index: recorded {:?}",
                looked.shared_indexes()
            ));
        }
        let own = dirs.common_dir.join("worktrees/w");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(own.join("index"), "DIRC-w").unwrap();
        let linked = RepositoryDirs {
            top: dirs.top.clone(),
            git_dir: own.clone(),
            common_dir: dirs.common_dir.clone(),
            has_alternates: false,
        };
        let looked = look_within(&linked, ample(), LOOK_ENTRIES, LOOK_DEPTH).unwrap();
        if looked.git_dir_identity() != at(&own) || looked.index() != Some(at(&own.join("index"))) {
            got.push(format!(
                "a linked worktree: recorded {:?} and {:?}, not its own Git directory's",
                looked.git_dir_identity(),
                looked.index()
            ));
        }
        if !looked.shared_indexes().is_empty() {
            got.push(
                "a linked worktree: the common directory's shared index was recorded".to_owned(),
            );
        }
        assert!(got.is_empty(), "{}", got.join("\n"));
    }

    /// Register KI-408 (the Claude reviewer of lane PIDX's row 0): [`search_of`]'s access call,
    /// [`real_access`], gives the kernel both flags it is given: a link to a mode-000 directory is
    /// granted through it with `AT_EACCESS | AT_SYMLINK_NOFOLLOW` (the link's own search), and
    /// refused with `AT_EACCESS` alone (the control: the directory's search). Plant: `real_access`
    /// passing `AT_EACCESS` alone: red.
    #[test]
    fn the_real_access_call_forwards_both_flags() {
        use rustix::fs::{AtFlags, Mode, OFlags};
        let dir = Scratch::new("pidx-real-access");
        let top = std::fs::canonicalize(dir.path()).unwrap();
        let shut = top.join("shut000");
        std::fs::create_dir(&shut).unwrap();
        std::os::unix::fs::symlink(&shut, top.join("link")).unwrap();
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o000)).unwrap();
        let parent = rustix::fs::open(
            &top,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap();
        let link = OsStr::new("link");
        let both = real_access(&parent, link, AtFlags::EACCESS | AtFlags::SYMLINK_NOFOLLOW);
        let alone = real_access(&parent, link, AtFlags::EACCESS);
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            alone,
            Err(rustix::io::Errno::ACCESS),
            "(control) through the link, the mode-000 directory's search"
        );
        assert_eq!(
            both,
            Ok(()),
            "the link's own search with both flags was not granted"
        );
    }

    /// Lane PIDX, ruling 1 on row 0 (Vesper's M1), macOS only, where a link's own mode is
    /// honoured: a link at `D` whose own mode is made 000 (`fchmodat` with `AT_SYMLINK_NOFOLLOW`,
    /// the call behind `lchmod`), decided with `kind` a directory (the stale type): not passed.
    /// It cannot pass without having run: the link's own mode must read back as 000 and the
    /// kernel's own no-follow search of it must answer EACCES, else it fails with "NOT RUN" and
    /// what it got (plant: the `statat` after the access result removed: the link is passed).
    #[cfg(target_os = "macos")]
    #[test]
    fn a_link_whose_own_mode_denies_the_search_is_not_passed_on_macos() {
        use rustix::fs::{Access, AtFlags, Mode};
        let dir = Scratch::new("pidx-link-own-mode");
        let top = std::fs::canonicalize(dir.path()).unwrap();
        let errno = std::io::Error::from_raw_os_error;
        std::fs::create_dir(top.join("target")).unwrap();
        std::os::unix::fs::symlink(top.join("target"), top.join("link")).unwrap();
        let set = rustix::fs::chmodat(
            rustix::fs::CWD,
            top.join("link"),
            Mode::empty(),
            AtFlags::SYMLINK_NOFOLLOW,
        );
        let own =
            std::fs::symlink_metadata(top.join("link")).map(|found| found.permissions().mode());
        let kernel = rustix::fs::accessat(
            rustix::fs::CWD,
            top.join("link"),
            Access::EXEC_OK,
            AtFlags::EACCESS | AtFlags::SYMLINK_NOFOLLOW,
        );
        let search = search_of(&top.join("link"));
        let passed = search_refused(&Ok(true), &search, &errno(EACCES));
        let seen = format!(
            "lchmod {set:?}; the link's own mode {own:?}; the kernel's no-follow search {kernel:?}; \
             search_of {search:?}"
        );
        assert!(
            set.is_ok() && own.as_ref().is_ok_and(|m| m & 0o777 == 0),
            "NOT RUN: the link's own mode could not be made 000: {seen}"
        );
        assert!(
            kernel == Err(rustix::io::Errno::ACCESS),
            "NOT RUN: the link's own mode is not honoured by the search: {seen}"
        );
        assert!(
            !passed,
            "a link whose own mode denies the search was passed: {seen}"
        );
    }

    /// Lane STREAM, row 2 (KI-035, ruling R2-3): the walk's bound is 1,000,000 entries, and the
    /// look refuses at the entry after its bound, never before: pinned at the unit the constant
    /// feeds (`look_inside` passes `LOOK_ENTRIES` to `look_within`; the real store at 1,000,000
    /// and 1,000,001 entries is in the lane's measurement, `logs/meas1m-excl.log`).
    #[test]
    fn the_walk_refuses_at_the_entry_after_its_bound() {
        assert_eq!(LOOK_ENTRIES, 1_000_000, "the walk's bound");
        let (_dir, dirs) = layout("edge");
        // HEAD, objects, objects/ab, refs, refs/heads, refs/heads/main
        assert_eq!(
            look_ok(&dirs, ample(), 6, LOOK_DEPTH),
            Ok(()),
            "at the bound"
        );
        assert_eq!(
            look_ok(&dirs, ample(), 5, LOOK_DEPTH),
            Err(Indirection::Unlooked),
            "past the bound"
        );
    }

    /// Lane C2.10 (KI-297): the look on the way refuses as not looked at past its deadline, and
    /// for a listing that is not what Git writes: a record without its path, a field that is no
    /// record, an empty, `.` or `..` component; both names of a record that has two are looked at.
    #[test]
    fn the_look_on_the_way_refuses_past_its_deadline_and_a_listing_git_does_not_write() {
        let dir = Scratch::new("way-bounds");
        let top = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(top.join("a")).unwrap();
        std::os::unix::fs::symlink("/", top.join("out")).unwrap();
        let all = |_: &Path| true;
        let none = |_: &Path| false;
        let past = deadline_after(std::time::Duration::ZERO);
        let mut way = OnTheWay::new(&top, &all, past);
        assert_eq!(
            way.listing(b""),
            Err(Indirection::WayUnlooked),
            "past the deadline"
        );
        let mut way = OnTheWay::new(&top, &none, ample());
        assert_eq!(way.listing(b""), Ok(()), "(control) an empty listing");
        for listing in [
            &b":100644 100644 x y M\0"[..],
            b"p\0q\0",
            b":100644 100644 x y M\0a//b\0",
            b":100644 100644 x y M\0a/./b\0",
            b":100644 100644 x y M\0../b\0",
        ] {
            let mut way = OnTheWay::new(&top, &none, ample());
            assert_eq!(
                way.listing(listing),
                Err(Indirection::WayUnlooked),
                "{}",
                String::from_utf8_lossy(listing)
            );
        }
        let mut way = OnTheWay::new(&top, &none, ample());
        assert_eq!(
            way.listing(b":100644 100644 x y R100\0a/x\0out/y\0"),
            Err(Indirection::LinkOnTheWay),
            "the second name of a rename was not looked at"
        );
    }

    /// Lane C2.10 (KI-309): the look at untracked nested Git directories refuses as not looked at
    /// past its count of directories; at the count it passes (the control).
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: `git init` makes the repository the look walks"
    )]
    fn the_nested_look_refuses_past_its_count_of_directories() {
        let dir = Scratch::new("nested-bound");
        let top = std::fs::canonicalize(dir.path()).unwrap();
        let made = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&top)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
            .wait()
            .unwrap();
        assert!(made.success());
        for sub in ["u/v", "w"] {
            std::fs::create_dir_all(top.join(sub)).unwrap();
            std::fs::write(top.join(sub).join("f"), "f\n").unwrap();
        }
        let options = GitAcquireOptions {
            env: vec![
                (
                    OsString::from("GIT_CONFIG_GLOBAL"),
                    OsString::from("/dev/null"),
                ),
                (OsString::from("GIT_CONFIG_NOSYSTEM"), OsString::from("1")),
            ],
            ..GitAcquireOptions::default()
        };
        let runner = Runner {
            options: &options,
            cwd: top.clone(),
            deadline: ample(),
            config_env: Vec::new(),
            scope: AllowanceScope::new(),
        };
        let all = |_: &Path| true;
        let git_dir = top.join(".git");
        // the top, `u`, `u/v` and `w`: four directories
        assert_eq!(
            look_at_nested(&runner, &top, &git_dir, &all, 4).unwrap(),
            Ok(()),
            "(control) at the count"
        );
        assert_eq!(
            look_at_nested(&runner, &top, &git_dir, &all, 3).unwrap(),
            Err(Indirection::NestedUnlooked),
            "past the count"
        );
    }

    /// Lane C2 of 0.11.2, C2.1: the look is bounded by entries, depth and time, and a Git
    /// directory past a bound is refused, never passed; a socket is passed (Git cannot read
    /// through one), a FIFO and a link are refused wherever they stand, and a `reftable`
    /// directory is refused by its own cause.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: `mkfifo` makes the FIFO the look must refuse"
    )]
    fn the_look_is_bounded_and_refuses_what_it_does_not_look_through() {
        let (_dir, dirs) = layout("bounds");
        // the layout has 7 entries (HEAD, objects, objects/ab, refs, refs/heads, …/main, and the
        // socket below)
        let socket =
            std::os::unix::net::UnixListener::bind(dirs.git_dir.join("fsmonitor.ipc")).unwrap();
        assert_eq!(look_ok(&dirs, ample(), 7, 4), Ok(()), "(control)");
        assert_eq!(
            look_ok(&dirs, ample(), 5, 4),
            Err(Indirection::Unlooked),
            "more entries than the look takes were passed"
        );
        assert_eq!(
            look_ok(&dirs, ample(), 7, 1),
            Err(Indirection::Unlooked),
            "a directory deeper than the look goes was passed"
        );
        let spent = deadline_after(std::time::Duration::ZERO);
        let many = dirs.git_dir.join("objects/ab");
        for n in 0..2048 {
            std::fs::write(many.join(format!("{n:038x}")), "").unwrap();
        }
        assert_eq!(
            look_ok(&dirs, spent, LOOK_ENTRIES, 4),
            Err(Indirection::Unlooked),
            "a look past its time was passed"
        );
        assert_eq!(look_ok(&dirs, ample(), LOOK_ENTRIES, 4), Ok(()));
        drop(socket);
        let fifo = many.join("fifo");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .is_ok_and(|done| done.success())
        );
        assert_eq!(
            look_ok(&dirs, ample(), LOOK_ENTRIES, 4),
            Err(Indirection::Link),
            "a FIFO deep in the objects was passed"
        );
        std::fs::remove_file(&fifo).unwrap();
        std::os::unix::fs::symlink("/", many.join("deep-link")).unwrap();
        assert_eq!(
            look_ok(&dirs, ample(), LOOK_ENTRIES, 4),
            Err(Indirection::Link),
            "a link deep in the objects was passed"
        );
        std::fs::remove_file(many.join("deep-link")).unwrap();
        std::fs::create_dir(dirs.git_dir.join("reftable")).unwrap();
        assert_eq!(
            look_ok(&dirs, ample(), LOOK_ENTRIES, 4),
            Ok(()),
            "an empty directory named reftable was taken for the ref storage"
        );
        std::fs::write(dirs.git_dir.join("reftable/tables.list"), "").unwrap();
        assert_eq!(
            look_ok(&dirs, ample(), LOOK_ENTRIES, 4),
            Err(Indirection::RefStorage),
            "a reftable repository was passed"
        );
    }

    /// Review of C2 part one, Astra M3 (ruling 1 row 9): a look past its deadline refuses
    /// whatever the number of entries; it was read only every 1,024 entries, and a small Git
    /// directory with an expired deadline was passed. A link at `hooks` is refused as any other
    /// (closing ruling row 1; rule 4: this test was
    /// `a_look_past_its_deadline_refuses_however_small_and_hooks_are_passed`, which held round 2's
    /// exemption: a link at `hooks` passed).
    #[test]
    fn a_look_past_its_deadline_refuses_however_small_and_a_link_at_hooks_is_refused() {
        let (_dir, dirs) = layout("deadline");
        let spent = deadline_after(std::time::Duration::ZERO);
        assert_eq!(
            look_ok(&dirs, ample(), LOOK_ENTRIES, 4),
            Ok(()),
            "(control)"
        );
        assert_eq!(
            look_ok(&dirs, spent, LOOK_ENTRIES, 4),
            Err(Indirection::Unlooked),
            "a small look past its deadline was passed"
        );
        std::os::unix::fs::symlink("/", dirs.git_dir.join("hooks")).unwrap();
        assert_eq!(
            look_ok(&dirs, ample(), LOOK_ENTRIES, 4),
            Err(Indirection::Link),
            "a link at hooks was passed"
        );
    }

    /// Output of exactly the budget is accepted; one byte more is refused.
    #[test]
    fn output_at_the_budget_is_kept_and_one_byte_over_is_refused() {
        let (dir, options) = printing("budget", 100);
        let runner = Runner {
            options: &options,
            cwd: dir.path().to_path_buf(),
            deadline: deadline_after(options.time_limit),
            config_env: Vec::new(),
            scope: AllowanceScope::new(),
        };
        let kept = runner.run("stub", &[], &[0], 100);
        assert_eq!(kept.unwrap().len(), 100);
        assert_eq!(
            runner.run("stub", &[], &[0], usize::MAX).unwrap().len(),
            100,
            "the largest budget reads everything"
        );
        assert!(matches!(
            runner.run("stub", &[], &[0], 99),
            Err(GitAcquireError::BudgetExceeded { limit_bytes: 99 })
        ));
    }

    /// A failing Git's standard error reaches the caller, cut at `STDERR_CAP` bytes so a chatty
    /// Git cannot grow the error without bound.
    #[test]
    fn a_failing_git_reports_its_stderr_up_to_the_cap() {
        let (dir, options) = stub(
            "stderr",
            "printf 'fatal: boom' >&2\nhead -c 20000 /dev/zero | tr '\\0' x >&2\nexit 128\n",
        );
        let runner = Runner {
            options: &options,
            cwd: dir.path().to_path_buf(),
            deadline: deadline_after(options.time_limit),
            config_env: Vec::new(),
            scope: AllowanceScope::new(),
        };
        let failed = runner.run("stub", &[], &[0], 100);
        let Err(GitAcquireError::CommandFailed {
            command: "stub",
            code: Some(128),
            stderr,
        }) = failed
        else {
            panic!("{failed:?}");
        };
        assert!(stderr.starts_with("fatal: boom"), "{stderr:.40}");
        assert_eq!(stderr.len(), 8 * 1024);
    }

    /// Every Git call of the acquisition door runs with the system attributes file off
    /// (`GIT_ATTR_NOSYSTEM=1`), with and without the repository's filters switched off through
    /// `config_env`: a stub Git prints what it was given (KI-322; the idea and this test from
    /// `2b94af5c` of pull request 137).
    #[test]
    fn every_git_call_runs_with_the_system_attributes_file_off() {
        let (dir, options) = stub(
            "attrnosystem",
            "printf '%s' \"${GIT_ATTR_NOSYSTEM-unset}\"\n",
        );
        for config_env in [Vec::new(), neutral_filters(&[b"lfs".to_vec()], 0).unwrap()] {
            let runner = Runner {
                options: &options,
                cwd: dir.path().to_path_buf(),
                deadline: deadline_after(options.time_limit),
                config_env,
                scope: AllowanceScope::new(),
            };
            let seen = runner.run("stub", &[], &[0], 100);
            assert_eq!(
                String::from_utf8_lossy(&seen.unwrap()),
                "1",
                "a Git call read the system attributes file"
            );
        }
    }

    #[test]
    fn polling_backs_off_from_one_millisecond_to_twenty() {
        let ms = std::time::Duration::from_millis;
        assert_eq!(next_pause(ms(1)), ms(2));
        assert_eq!(next_pause(ms(8)), ms(16));
        assert_eq!(next_pause(ms(16)), ms(20));
        assert_eq!(next_pause(ms(20)), ms(20));
    }
}

/// Lane STREAM of 0.11.2 (KI-045, KI-340): the index listing read as a stream.
#[cfg(test)]
#[cfg(unix)]
mod index_listing_tests {
    use super::*;
    use deep_diff_forge_testkit::Scratch;
    use std::collections::HashSet;
    use std::os::unix::fs::PermissionsExt as _;

    const ID: &str = "0123456789abcdef0123456789abcdef01234567";

    /// `read_index_records` with a flag that is never set.
    fn read_now<R: std::io::Read, K: KeepRecords>(
        pipe: R,
        most: usize,
        keep: &mut K,
    ) -> Result<(), Stopped> {
        read_index_records(pipe, most, keep, &std::sync::atomic::AtomicBool::new(false))
    }

    /// The earlier reader of `look_at_submodules`, as it stood at `b2f5f051`: the whole listing,
    /// each NUL-ended entry split at its first tab, a gitlink where the entry starts `160000 `.
    fn whole_gitlinks(listing: &[u8]) -> Vec<Vec<u8>> {
        let mut found = Vec::new();
        for entry in listing.split(|byte| *byte == 0) {
            let Some(tab) = entry.iter().position(|byte| *byte == b'\t') else {
                continue;
            };
            if entry[..tab].starts_with(b"160000 ") {
                found.push(entry[tab + 1..].to_vec());
            }
        }
        found
    }

    /// The earlier sets of `look_at_nested` at `b2f5f051`: the gitlinks' paths and every
    /// directory prefix of every listed path.
    fn whole_sets(listing: &[u8]) -> (HashSet<Vec<u8>>, HashSet<Vec<u8>>) {
        let mut gitlinks = HashSet::new();
        let mut tracked = HashSet::new();
        for entry in listing.split(|&byte| byte == 0) {
            let Some(tab) = entry.iter().position(|&byte| byte == b'\t') else {
                continue;
            };
            let path = &entry[tab + 1..];
            if entry.starts_with(b"160000 ") {
                gitlinks.insert(path.to_vec());
            }
            for (end, _) in path.iter().enumerate().filter(|(_, byte)| **byte == b'/') {
                tracked.insert(path[..end].to_vec());
            }
        }
        (gitlinks, tracked)
    }

    /// What `tracked` says of the path `path`, looked up name by name from the root as the walk
    /// looks it up: its flags, or `None` where a name on the way is not kept.
    fn flags_of(tracked: &Tracked, path: &[u8]) -> Option<u8> {
        let mut node = Tracked::ROOT;
        for name in path.split(|&byte| byte == b'/') {
            node = tracked.child(node, name)?;
        }
        Some(tracked.flags(node))
    }

    fn record(mode: &str, stage: u8, path: &[u8]) -> Vec<u8> {
        let mut out = format!("{mode} {ID} {stage}\t").into_bytes();
        out.extend_from_slice(path);
        out.push(0);
        out
    }

    /// A listing in Git's form: files, links and gitlinks on paths with a tab, a line feed, a
    /// quote, a byte that is not UTF-8, deep and shallow ones, an unmerged gitlink (three
    /// stages), gitlinks sharing long prefixes and none, from a fixed seed.
    fn corpus() -> Vec<u8> {
        let mut seed: u64 = 0x5eed_1234_abcd_0042;
        let mut next = |n: u64| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % n
        };
        let names: [&[u8]; 8] = [
            b"src",
            b"a\tb",
            b"new\nline",
            b"q\"uote",
            b"\xff\xfe",
            b"d",
            b"sub mod",
            b"x",
        ];
        let modes = ["100644", "100755", "120000", "160000"];
        let mut out = Vec::new();
        for n in 0..300 {
            let depth = 1 + next(6);
            let mut path = Vec::new();
            for level in 0..depth {
                if level > 0 {
                    path.push(b'/');
                }
                path.extend_from_slice(names[usize::try_from(next(8)).unwrap()]);
            }
            path.extend_from_slice(format!("/f{n}").as_bytes());
            let mode = modes[usize::try_from(next(4)).unwrap()];
            out.extend(record(mode, 0, &path));
        }
        for stage in 1..=3 {
            out.extend(record("160000", stage, b"conflict/sub"));
        }
        out.extend(record("160000", 0, b"top"));
        out.extend(record("100644", 0, b"top-file"));
        out
    }

    /// Reads at most `step` bytes at a time.
    struct Chunked<'a> {
        data: &'a [u8],
        step: usize,
    }

    impl std::io::Read for Chunked<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.step.min(buf.len()).min(self.data.len());
            buf[..n].copy_from_slice(&self.data[..n]);
            self.data = &self.data[n..];
            Ok(n)
        }
    }

    /// Every gitlink the whole-output reader found, the stream finds, in the same order, whatever
    /// the pipe's reads cut (every chunk size from 1 to 64 bytes, so a record is split at every
    /// offset); and the tree of names answers every lookup as the earlier sets did.
    #[test]
    fn a_record_split_at_any_offset_gives_what_the_whole_reader_gave() {
        let listing = corpus();
        let whole = whole_gitlinks(&listing);
        let (gitlinks, tracked) = whole_sets(&listing);
        assert!(whole.len() > 50, "(control) the corpus holds gitlinks");
        for step in 1..=64 {
            let mut kept = Gitlinks::new(INDEX_KEPT_MOST);
            let read = read_now(
                Chunked {
                    data: &listing,
                    step,
                },
                INDEX_RECORD_MOST,
                &mut kept,
            );
            assert!(read.is_ok(), "chunks of {step}: {read:?}");
            assert_eq!(
                kept.paths().collect::<Vec<_>>(),
                whole,
                "chunks of {step}: the gitlinks differ"
            );
            let mut tree = Tracked::new(INDEX_KEPT_MOST);
            let read = read_now(
                Chunked {
                    data: &listing,
                    step,
                },
                INDEX_RECORD_MOST,
                &mut tree,
            );
            assert!(read.is_ok(), "chunks of {step}: {read:?}");
            for path in &tracked {
                assert!(
                    flags_of(&tree, path).is_some_and(|flags| flags & TRACKED_DIR != 0),
                    "chunks of {step}: a tracked directory is not kept: {path:?}"
                );
            }
            for path in &gitlinks {
                assert!(
                    flags_of(&tree, path).is_some_and(|flags| flags & TRACKED_GITLINK != 0),
                    "chunks of {step}: a gitlink is not kept: {path:?}"
                );
            }
            for path in [&b"src/zz"[..], b"top-file", b"nothing", b"conflict"] {
                let flags = flags_of(&tree, path).unwrap_or(0);
                assert_eq!(flags & TRACKED_DIR != 0, tracked.contains(path), "{path:?}");
                assert_eq!(
                    flags & TRACKED_GITLINK != 0,
                    gitlinks.contains(path),
                    "{path:?}"
                );
            }
        }
    }

    /// Only the form `git ls-files --stage -z` writes is read; anything else is no record (and
    /// stops the listing: a record skipped would be a gitlink not looked at).
    #[test]
    fn a_record_is_read_only_in_the_form_git_writes() {
        let ok = |text: &[u8]| index_record(text).map(|(mode, path)| (mode, path.to_vec()));
        let line = |mode: &str, id: &str, stage: &str, path: &[u8]| {
            let mut out = format!("{mode} {id} {stage}\t").into_bytes();
            out.extend_from_slice(path);
            out
        };
        assert_eq!(
            ok(&line("160000", ID, "0", b"a\tb\nc\"\xff")),
            Some((0o160_000, b"a\tb\nc\"\xff".to_vec()))
        );
        assert_eq!(
            ok(&line("100644", &"ab".repeat(32), "3", b"x")),
            Some((0o100_644, b"x".to_vec()))
        );
        assert_eq!(
            ok(&line("040000", ID, "0", b"d")),
            Some((0o40_000, b"d".to_vec()))
        );
        assert_eq!(
            ok(&line("37777777777", ID, "0", b"x")),
            Some((u32::MAX, b"x".to_vec()))
        );
        for bad in [
            line("16000", ID, "0", b"x"),
            line("0160000", ID, "0", b"x"),
            line("160080", ID, "0", b"x"),
            line("40000000000", ID, "0", b"x"),
            line("160000", &ID.to_uppercase(), "0", b"x"),
            line("160000", &ID[1..], "0", b"x"),
            line("160000", ID, "4", b"x"),
            line("160000", ID, "00", b"x"),
            line("160000", ID, "0", b""),
            format!("160000  {ID} 0\tx").into_bytes(),
            format!("160000 {ID} 0 \tx").into_bytes(),
            format!("160000 {ID} 0x").into_bytes(),
            b"garbage".to_vec(),
            Vec::new(),
        ] {
            assert_eq!(ok(&bad), None, "{:?}", String::from_utf8_lossy(&bad));
        }
    }

    /// Review of STREAM round 2, R2-M1: a path Git's `verify_path` never writes (absolute, or holding
    /// an empty, `.` or `..` component, at its start, in its middle or at its end) is no record;
    /// its neighbours that Git does write are read.
    #[test]
    fn a_path_git_never_writes_is_no_record() {
        let ok = |path: &[u8]| {
            let mut out = format!("100644 {ID} 0\t").into_bytes();
            out.extend_from_slice(path);
            index_record(&out).map(|(_, path)| path.to_vec())
        };
        for bad in [
            &b"/a"[..],
            b"/",
            b"/a/b",
            b"a//b",
            b"a/",
            b"//a",
            b"./a",
            b"a/./b",
            b"a/.",
            b".",
            b"../a",
            b"a/../b",
            b"a/..",
            b"..",
            b"x/../../../outside/m",
        ] {
            assert_eq!(ok(bad), None, "{}", String::from_utf8_lossy(bad));
        }
        for good in [
            &b"a..b"[..],
            b"...",
            b".a",
            b"a.",
            b"a\\b",
            b"a/...b/c",
            b"..a/b",
            b"a/b..",
            b"a\\..\\b",
        ] {
            assert_eq!(
                ok(good),
                Some(good.to_vec()),
                "{}",
                String::from_utf8_lossy(good)
            );
        }
    }

    /// Each way the reader ends short of the listing's end, at its exact bound.
    #[test]
    fn the_reader_stops_at_each_bound_and_never_skips() {
        let gitlink = record("160000", 0, b"m");
        let read = |data: &[u8], most: usize, keep: &mut Gitlinks| {
            read_now(Chunked { data, step: 7 }, most, keep)
        };
        // a record of exactly `most` bytes is read; one more byte is too long
        let most = gitlink.len() - 1;
        assert!(read(&gitlink, most, &mut Gitlinks::new(1024)).is_ok());
        assert!(matches!(
            read(&gitlink, most - 1, &mut Gitlinks::new(1024)),
            Err(Stopped::Early(ListingStop::Long))
        ));
        // the output ends inside a record
        assert!(matches!(
            read(
                &gitlink[..gitlink.len() - 1],
                1024,
                &mut Gitlinks::new(1024)
            ),
            Err(Stopped::AtEnd(ListingStop::Form))
        ));
        // a record not in Git's form, then a gitlink: stopped at the first, never past it
        let mut bad = b"160000 nothex 0\tm\0".to_vec();
        bad.extend(&gitlink);
        let mut kept = Gitlinks::new(1024);
        assert!(matches!(
            read(&bad, 1024, &mut kept),
            Err(Stopped::Early(ListingStop::Form))
        ));
        assert_eq!(kept.paths().count(), 0);
        // the gitlinks kept: 8 bytes and the path's unshared rest each, at most `most`
        let two = [record("160000", 0, b"ab"), record("160000", 0, b"ac")].concat();
        assert!(read(&two, 1024, &mut Gitlinks::new(8 + 2 + 8 + 1)).is_ok());
        assert!(matches!(
            read(&two, 1024, &mut Gitlinks::new(8 + 2 + 8)),
            Err(Stopped::Early(ListingStop::Kept))
        ));
        // the tree's bound: what it holds, never past it
        let deep = record("100644", 0, b"a/b/c/f");
        let mut tree = Tracked::new(usize::MAX);
        assert!(read_now(&deep[..], 1024, &mut tree).is_ok());
        let held = tree.kept();
        let mut tree = Tracked::new(held);
        assert!(read_now(&deep[..], 1024, &mut tree).is_ok());
        let mut tree = Tracked::new(held - 1);
        assert!(matches!(
            read_now(&deep[..], 1024, &mut tree),
            Err(Stopped::Early(ListingStop::Kept))
        ));
        assert!(tree.kept() < held, "the tree passed its bound");
    }

    /// KI-340: the tree keeps each name once. A listing of deep paths (the shape that made C2.10's
    /// sets hold 1.2 GB for 1.2 MB) is held in a few times its own size, where every prefix as
    /// its own path is hundreds of times it.
    #[test]
    fn deep_tracked_paths_are_held_in_a_few_times_the_listing() {
        let mut listing = Vec::new();
        for n in 0..40 {
            let path = format!("d{n:02}/{}f", "dir/".repeat(500));
            listing.extend(record("100644", 0, path.as_bytes()));
        }
        let (_, prefixes) = whole_sets(&listing);
        let every_prefix: usize = prefixes.iter().map(Vec::len).sum();
        let mut tree = Tracked::new(INDEX_KEPT_MOST);
        assert!(read_now(&listing[..], INDEX_RECORD_MOST, &mut tree).is_ok());
        assert!(
            every_prefix > 100 * listing.len(),
            "(control) every prefix as its own path: {every_prefix} bytes for a listing of {}",
            listing.len()
        );
        assert!(
            tree.kept() <= 8 * listing.len() + 4096,
            "the tree holds {} bytes for a listing of {} bytes",
            tree.kept(),
            listing.len()
        );
    }

    /// Lane STREAM, F1: the directory read of `DirectoryTypes` answers each tracked path as an
    /// `lstat` of it does (`entry_is_a_directory`): a directory, a file, a link to a directory, a
    /// path under a file, under a missing directory, under a link to a directory, under a
    /// directory that may be searched and not read (the read cannot stand for the `lstat`: each
    /// path is looked at by itself), `.` and `..` and an empty name; a parent met again after
    /// another (looked at by `lstat`, not listed again).
    #[test]
    fn a_directory_read_answers_as_an_lstat_of_each_path() {
        let dir = Scratch::new("listing-directory-types");
        let top = dir.path().to_path_buf();
        for d in ["a/d", "a/e", "s/d", "w/d"] {
            std::fs::create_dir_all(top.join(d)).unwrap();
        }
        std::fs::write(top.join("a/f"), "f").unwrap();
        std::fs::write(top.join("s/f"), "f").unwrap();
        std::os::unix::fs::symlink("d", top.join("a/l")).unwrap();
        std::os::unix::fs::symlink("a", top.join("la")).unwrap();
        std::fs::set_permissions(top.join("s"), std::fs::Permissions::from_mode(0o311)).unwrap();
        let paths: [&[u8]; 15] = [
            b"a/d",
            b"a/f",
            b"a/l",
            b"a/e",
            b"a/f/x",
            b"a/missing",
            b"missing/x",
            b"s/d",
            b"s/f",
            b"a/.",
            b"a/..",
            b"a/",
            b"w/d",
            b"a/d",
            b"la",
        ];
        let mut types = DirectoryTypes::new();
        for path in paths {
            assert_eq!(
                types.is_directory(&top, path),
                entry_is_a_directory(&top, path),
                "{:?}",
                String::from_utf8_lossy(path)
            );
        }
        // (below the link `la` nothing is listed or `lstat`ed: not a directory, as Git's
        // `check_removed` reads it, where an `lstat` through the link finds one: round 2, row 3)
        assert_eq!(entry_is_a_directory(&top, b"la/d"), Ok(true), "(control)");
        assert_eq!(types.is_directory(&top, b"la/d"), Ok(false), "below a link");
        assert_eq!(types.is_directory(&top, b"la/f"), Ok(false), "below a link");
        // (the read of `s` was refused, so each path under it was looked at by itself, and both
        // agree that `s/d` is a directory)
        assert_eq!(types.is_directory(&top, b"s/d"), Ok(true), "(control)");
        std::fs::set_permissions(top.join("s"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Review of STREAM, C-H1: the directory read answers only for a name it listed byte for
    /// byte; a name it did not list is looked at by `lstat`. On a case- or normalization-
    /// insensitive file system Git's `lstat` of the index's `M` finds the directory `m`, which the
    /// read lists only as `m`: here a read that lacks the name stands in for that listing, and the
    /// entry is still found to be a directory (before: "not a directory", and an outside HEAD's
    /// commit id reached the answer on a casefold directory, measured by the reviewer).
    #[test]
    fn a_name_the_directory_read_did_not_list_is_looked_at_by_lstat() {
        use std::hash::BuildHasher as _;
        let dir = Scratch::new("listing-unlisted-name");
        let top = dir.path().to_path_buf();
        std::fs::create_dir(top.join("m")).unwrap();
        let mut types = DirectoryTypes::new();
        // (the top listed already, and `m` not among its names)
        let key = types.hasher.hash_one(&b""[..]);
        types.listed.insert(key);
        types.parent = Some(Vec::new());
        types.entries = Some(std::collections::HashMap::from([(
            b"other".to_vec(),
            false,
        )]));
        assert_eq!(
            types.is_directory(&top, b"m"),
            Ok(true),
            "a name the read did not list was answered from the read"
        );
        // (control) a name the read listed is answered from it
        types.entries = Some(std::collections::HashMap::from([(b"m".to_vec(), false)]));
        assert_eq!(types.is_directory(&top, b"m"), Ok(false), "(control)");
    }

    /// Review of STREAM, C-L3, pinned and not changed: a directory that may be read and not
    /// searched (mode 0644) lists a child directory, whose own `lstat` (and Git's) fails: the read
    /// takes it for a directory, and the look made then refuses. Stricter than Git, never looser
    /// (on a file system that gives no entry types the read falls back to the `lstat`).
    #[test]
    fn a_directory_that_may_be_read_and_not_searched_is_read_strictly() {
        let dir = Scratch::new("listing-read-not-search");
        let top = dir.path().to_path_buf();
        std::fs::create_dir_all(top.join("r/d")).unwrap();
        std::fs::set_permissions(top.join("r"), std::fs::Permissions::from_mode(0o644)).unwrap();
        let mut types = DirectoryTypes::new();
        let answer = types.is_directory(&top, b"r/d");
        let lstat = entry_is_a_directory(&top, b"r/d");
        let read_stands = entry_types(&top.join("r"), INDEX_KEPT_MOST, None).is_some();
        std::fs::set_permissions(top.join("r"), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(lstat, Ok(false), "(control) the lstat is refused");
        assert_eq!(
            answer,
            Ok(read_stands),
            "the read stands for the lstat where it gives types"
        );
    }

    /// Review of STREAM, round 2 row 3 (C-M1 b, C-M2, C-M3): below a symbolic link nothing is
    /// listed or `lstat`ed, and the entry is not a directory, as Git's `check_removed` reads it.
    /// The way is looked at component by component, never through a link; a component that
    /// ends it (a link, a file, nothing there) ends it for the paths after it under that prefix.
    #[test]
    fn the_way_to_a_tracked_path_is_looked_at_without_following_a_link() {
        let dir = Scratch::new("listing-way");
        let top = dir.path().to_path_buf();
        let outside = Scratch::new("listing-way-outside");
        std::fs::create_dir_all(outside.join("t/d")).unwrap();
        std::fs::create_dir_all(top.join("p/q/d")).unwrap();
        std::fs::create_dir_all(top.join("t/d")).unwrap();
        std::os::unix::fs::symlink("t", top.join("la")).unwrap();
        std::os::unix::fs::symlink(outside.join("t"), top.join("lo")).unwrap();
        std::os::unix::fs::symlink("../t", top.join("p/lq")).unwrap();
        std::fs::write(top.join("f"), "f").unwrap();
        let mut types = DirectoryTypes::new();
        for (path, expected) in [
            (&b"p/q/d"[..], true),
            (b"la/d", false),
            (b"la/d/x", false),
            (b"lo/d", false),
            (b"p/lq/d", false),
            (b"p/q/d", true),
            (b"f/d", false),
            (b"t/d", true),
            (b"gone/d", false),
        ] {
            assert_eq!(
                types.is_directory(&top, path),
                Ok(expected),
                "{}",
                String::from_utf8_lossy(path)
            );
        }
    }

    /// Review of STREAM, C-M1 a: once the read is given up (the flag set), the reader stops before
    /// the next record, and a directory read in progress stops too and stands for nothing.
    #[test]
    fn the_reader_stops_within_one_record_once_the_read_is_given_up() {
        struct Halting {
            seen: usize,
            halt: std::sync::Arc<std::sync::atomic::AtomicBool>,
        }
        impl KeepRecords for Halting {
            fn record(&mut self, _mode: u32, _path: &[u8]) -> Result<(), ListingStop> {
                self.seen += 1;
                self.halt.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            }
        }
        let listing: Vec<u8> = (0..5).flat_map(|_| record("100644", 0, b"f")).collect();
        let halt = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut keep = Halting {
            seen: 0,
            halt: std::sync::Arc::clone(&halt),
        };
        let read = read_index_records(&listing[..], 1024, &mut keep, &halt);
        assert!(matches!(read, Err(Stopped::Halted)), "{read:?}");
        assert_eq!(keep.seen, 1, "records read after the flag");
        let dir = Scratch::new("listing-halted-read");
        std::fs::create_dir(dir.join("d")).unwrap();
        assert!(
            entry_types(dir.path(), INDEX_KEPT_MOST, None).is_some(),
            "(control)"
        );
        assert_eq!(
            entry_types(dir.path(), INDEX_KEPT_MOST, Some(&halt)),
            None,
            "a directory read went on after the flag"
        );
    }

    /// Review of STREAM, C-L2: the directory read counts each entry's name and 64 bytes beside
    /// it, and stops standing for the `lstat`s past its bound, at the exact edge.
    #[test]
    fn the_directory_read_counts_each_entry_at_its_edge() {
        let dir = Scratch::new("listing-entry-count");
        let top = dir.path().to_path_buf();
        std::fs::create_dir(top.join("a")).unwrap();
        std::fs::write(top.join("bb"), "b").unwrap();
        std::fs::write(top.join("ccc"), "c").unwrap();
        let counted = 1 + 2 + 3 + 3 * ENTRY_COUNTED;
        let read = entry_types(&top, counted, None).expect("at the bound");
        assert_eq!(read.get(&b"a"[..]), Some(&true));
        assert_eq!(read.get(&b"bb"[..]), Some(&false));
        assert_eq!(entry_types(&top, counted - 1, None), None, "past the bound");
    }

    /// Have a child write a stand-in Git that runs the supplied shell script. This keeps the executable's writable descriptor out of the test process (KI-443).
    #[expect(
        clippy::disallowed_methods,
        reason = "test: writes a stand-in Git through a child process"
    )]
    fn stub(name: &str, script: &str) -> (Scratch, GitAcquireOptions) {
        let dir = Scratch::new(&format!("listing-{name}"));
        let stub = dir.join("git");
        let made = std::process::Command::new("sh")
            .args([
                "-c",
                "printf '#!/bin/sh\\n%s' \"$1\" > \"$2\" && chmod 755 \"$2\"",
                "sh",
                &format!("{}{script}", super::runner_tests::ADMITTED_VERSION),
            ])
            .arg(&stub)
            .status()
            .unwrap();
        assert!(
            made.success(),
            "child failed to write or chmod the stand-in Git"
        );
        let options = GitAcquireOptions {
            git_program: stub.into_os_string(),
            time_limit: std::time::Duration::from_secs(30),
            ..GitAcquireOptions::default()
        };
        (dir, options)
    }

    /// What [`listing`] read: the gitlinks, or why it stopped.
    type Listed = Result<Result<Vec<Vec<u8>>, ListingStop>, GitAcquireError>;

    #[expect(
        clippy::disallowed_methods,
        reason = "test: the stopped listings are timed against the deadline they must not wait for"
    )]
    fn listing(
        options: &GitAcquireOptions,
        dir: &Path,
        record_most: usize,
        kept_most: usize,
    ) -> (Listed, std::time::Duration) {
        let runner = Runner {
            options,
            cwd: dir.to_path_buf(),
            deadline: deadline_after(options.time_limit),
            config_env: Vec::new(),
            scope: AllowanceScope::new(),
        };
        let started = std::time::Instant::now();
        let done = runner.index_listing_within(Gitlinks::new(kept_most), record_most);
        (
            done.map(|inner| inner.map(|kept| kept.paths().collect())),
            started.elapsed(),
        )
    }

    const GL: &str = "printf '160000 0123456789abcdef0123456789abcdef01234567 0\\tm\\0'";

    /// What a slow look keeps: each record counted, then a pause of 100 ms.
    struct Slow(std::sync::Arc<std::sync::atomic::AtomicUsize>);

    impl KeepRecords for Slow {
        #[expect(
            clippy::disallowed_methods,
            reason = "test: a look slower than the read's time limit"
        )]
        fn record(&mut self, _mode: u32, _path: &[u8]) -> Result<(), ListingStop> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(100));
            Ok(())
        }
    }

    /// Review of STREAM, C-M1 a: Git lists 50 records and exits at once; the look at them is
    /// slower than the time limit. The read is refused as a look that did not finish (not as a
    /// Git that did not: the first build said "`git ls-files` did not finish"), and the reader,
    /// given up, stops within one record: the count stays where it was.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: waits to see that the reader does not go on"
    )]
    fn a_look_slower_than_the_time_limit_stops_and_says_so() {
        let one = "printf '100644 0123456789abcdef0123456789abcdef01234567 0\\tf\\0'";
        let (dir, mut options) = stub(
            "slow-look",
            &format!("i=0; while [ $i -lt 50 ]; do {one}; i=$((i+1)); done\n"),
        );
        options.time_limit = std::time::Duration::from_millis(400);
        let seen = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let runner = Runner {
            options: &options,
            cwd: dir.path().to_path_buf(),
            deadline: deadline_after(options.time_limit),
            config_env: Vec::new(),
            scope: AllowanceScope::new(),
        };
        let done = runner.index_listing(Slow(std::sync::Arc::clone(&seen)));
        assert!(
            matches!(done, Ok(Err(ListingStop::Unfinished))),
            "{:?}",
            done.map(|inner| inner.map(|_| ()))
        );
        let at_answer = seen.load(std::sync::atomic::Ordering::SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(600));
        let later = seen.load(std::sync::atomic::Ordering::SeqCst);
        assert!(
            later <= at_answer + 1,
            "the reader went on: {at_answer} then {later}"
        );
        assert!(
            later < 50,
            "(control) the look was slower than the limit: {later}"
        );
    }

    /// One probe per way out of the streamed listing (the exit list of lane STREAM's row 1): the
    /// deadline; Git failing; Git killed by a signal inside a record; a record cut by the end
    /// with exit 0; a record not in Git's form; a record over its bound; the gitlinks over theirs;
    /// and, for the last three, Git still writing or holding its pipe after the bound: stopped
    /// at once, not at the deadline. Control: a listing read whole.
    #[test]
    fn each_way_out_of_the_streamed_listing() {
        let (dir, options) = stub("ok", &format!("{GL}; {GL}\n"));
        let (done, _) = listing(&options, dir.path(), 1024, 1024);
        assert_eq!(
            done.unwrap(),
            Ok(vec![b"m".to_vec(), b"m".to_vec()]),
            "(control)"
        );

        let (dir, mut options) = stub("deadline", "exec sleep 30\n");
        options.time_limit = std::time::Duration::from_millis(300);
        let (done, took) = listing(&options, dir.path(), 1024, 1024);
        assert!(
            matches!(
                done,
                Err(GitAcquireError::TimedOut {
                    command: "git ls-files",
                    ..
                })
            ),
            "{done:?}"
        );
        assert!(took < std::time::Duration::from_secs(5), "{took:?}");

        let (dir, options) = stub("fails", "echo 'fatal: index file corrupt' >&2; exit 128\n");
        let (done, _) = listing(&options, dir.path(), 1024, 1024);
        assert!(
            matches!(&done, Err(GitAcquireError::CommandFailed { code: Some(128), stderr, .. }) if stderr.contains("corrupt")),
            "{done:?}"
        );

        let (dir, options) = stub("signal", &format!("{GL}; printf '160000 01'; kill -9 $$\n"));
        let (done, _) = listing(&options, dir.path(), 1024, 1024);
        assert!(
            matches!(done, Err(GitAcquireError::CommandFailed { code: None, .. })),
            "{done:?}"
        );

        let (dir, options) = stub("cut", &format!("{GL}; printf '160000 01'\n"));
        let (done, _) = listing(&options, dir.path(), 1024, 1024);
        assert_eq!(done.unwrap(), Err(ListingStop::Form));

        let wait = std::time::Duration::from_secs(5);
        for (name, script, record_most, kept_most, why) in [
            (
                "form",
                format!("{GL}; printf 'garbage\\0'; {GL}; exec sleep 30\n"),
                1024,
                1024,
                ListingStop::Form,
            ),
            (
                "long",
                format!("{GL}; printf '160000 0123456789'; exec sleep 30\n"),
                16,
                1024,
                ListingStop::Long,
            ),
            (
                "kept",
                format!("{GL}; {GL}; {GL}; exec sleep 30\n"),
                1024,
                2 * 9,
                ListingStop::Kept,
            ),
            (
                "writing",
                format!(
                    "{GL}; {GL}; {GL}; i=0; while [ $i -lt 3000 ]; do {GL}; i=$((i+1)); sleep 0.01; done\n"
                ),
                1024,
                2 * 9,
                ListingStop::Kept,
            ),
        ] {
            let (dir, options) = stub(name, &script);
            let (done, took) = listing(&options, dir.path(), record_most, kept_most);
            assert_eq!(done.unwrap(), Err(why), "{name}");
            assert!(took < wait, "{name}: not stopped at once: {took:?}");
        }
    }
}

/// Lane CARRY of 0.11.3, D2 (Vesper's answer 0, section 6): the one preflight of the four start
/// paths ([`Runner::output_reading`], [`Runner::listing_within`], [`Runner::index_listing`],
/// `CheckIgnore::start`) refuses a [`GitEnvironment::Refused`] with its own words before any Git
/// starts, `git version` and Apple's probe among them, also when the admission was decided by an
/// earlier call; and the admission's `git version` runs under the named environment the command
/// starts from. Each member's stand-in Git records every start.
#[cfg(test)]
mod preflight_tests {
    use super::*;
    use deep_diff_forge_testkit::Scratch;

    /// The refused environment's words in these members.
    const WORDS: &str = "a refused environment (lane CARRY's member)";

    /// The four start paths, by name, in the order [`start`] takes them.
    const PATHS: [&str; 4] = [
        "output_reading",
        "listing_within",
        "index_listing",
        "CheckIgnore::start",
    ];

    /// What a listing of these members keeps: nothing.
    struct Nothing;

    impl KeepRaw for Nothing {
        fn raw(&mut self, _record: &[u8]) -> Result<(), ListingStop> {
            Ok(())
        }
    }

    impl KeepRecords for Nothing {
        fn record(&mut self, _mode: u32, _path: &[u8]) -> Result<(), ListingStop> {
            Ok(())
        }
    }

    /// A stand-in Git in a new directory (written by a child process: KI-443), which records
    /// every start in `log` (its arguments, then `CARRY_NAMED` and whether `HOME` is set, from
    /// its environment), answers `git version` with `line` and a configuration listing with one
    /// key and no hook, and ends any other call with nothing. It uses shell built-ins only: a
    /// named environment may hold no `PATH` but its own directory.
    #[expect(
        clippy::disallowed_methods,
        reason = "test: writes a stand-in Git through a child process"
    )]
    fn logging_git(name: &str, line: &str) -> (Scratch, PathBuf) {
        let dir = Scratch::new(&format!("carry-preflight-{name}"));
        let program = dir.join("git");
        let body = format!(
            r#"here='{here}'
printf '%s named=%s home=%s\n' "$*" "${{CARRY_NAMED-}}" "${{HOME+set}}" >> "$here/log"
for a in "$@"; do case $a in version) echo '{line}'; exit 0;; config) printf 'command\0core.hookspath\0'; exit 0;; esac; done
exit 0
"#,
            here = dir.path().display()
        );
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
        (dir, program)
    }

    /// The stand-in's recorded starts, one a line.
    fn log(dir: &Path) -> String {
        std::fs::read_to_string(dir.join("log")).unwrap_or_default()
    }

    fn runner<'a>(options: &'a GitAcquireOptions, cwd: &Path) -> Runner<'a> {
        Runner {
            options,
            cwd: cwd.to_path_buf(),
            deadline: deadline_after(options.time_limit),
            config_env: Vec::new(),
            scope: AllowanceScope::new(),
        }
    }

    /// Start path `path` of [`PATHS`] once with `runner`.
    fn start(path: usize, runner: &Runner<'_>) -> Result<(), GitAcquireError> {
        let ls_files = [OsStr::new("ls-files"), OsStr::new("-z")];
        match path {
            0 => runner.run("git ls-files", &ls_files, &[0], 4096).map(drop),
            1 => runner
                .listing_within("git ls-files", &ls_files, Nothing, INDEX_RECORD_MOST)
                .map(drop),
            2 => runner.index_listing(Nothing).map(drop),
            _ => CheckIgnore::start(runner).map(drop),
        }
    }

    fn refused_with_its_words(answer: &Result<(), GitAcquireError>) -> bool {
        matches!(answer, Err(GitAcquireError::InvalidSelection { detail }) if detail == WORDS)
    }

    /// Vesper's answer 0, section 6: "Members must prove malformed configuration starts neither
    /// one" (`git version`, Apple's probe): at each start path a refused environment returns its
    /// words and the stand-in, which says Apple's line, records no start. `git version` asked by
    /// itself is refused the same way. The control: the same path under the inherited
    /// environment starts the stand-in.
    #[test]
    fn a_refused_environment_starts_no_git_at_any_start_path() {
        for (n, name) in PATHS.iter().enumerate() {
            let (dir, program) =
                logging_git(&format!("cold-{n}"), "git version 2.39.5 (Apple Git-154)");
            let options = GitAcquireOptions {
                git_program: program.into_os_string(),
                environment: GitEnvironment::Refused(WORDS.to_owned()),
                ..GitAcquireOptions::default()
            };
            let answer = start(n, &runner(&options, dir.path()));
            assert!(refused_with_its_words(&answer), "{name}: {answer:?}");
            assert_eq!(
                log(dir.path()),
                "",
                "{name}: a Git was started on a refused environment"
            );
        }
        let (dir, program) = logging_git("cold-version", "git version 2.56.1");
        let options = GitAcquireOptions {
            git_program: program.into_os_string(),
            environment: GitEnvironment::Refused(WORDS.to_owned()),
            ..GitAcquireOptions::default()
        };
        let answer = runner(&options, dir.path())
            .run("git version", &[OsStr::new("version")], &[0], 4096)
            .map(drop);
        assert!(refused_with_its_words(&answer), "git version: {answer:?}");
        assert_eq!(
            log(dir.path()),
            "",
            "git version: started on a refused environment"
        );
        for (n, name) in PATHS.iter().enumerate() {
            let (dir, program) = logging_git(&format!("control-{n}"), "git version 2.56.1");
            let options = GitAcquireOptions {
                git_program: program.into_os_string(),
                ..GitAcquireOptions::default()
            };
            let answer = start(n, &runner(&options, dir.path()));
            assert!(answer.is_ok(), "{name} (control): {answer:?}");
            assert!(
                log(dir.path())
                    .lines()
                    .any(|line| line.contains(" version ")),
                "{name} (control): the stand-in was not asked its version: {}",
                log(dir.path())
            );
        }
    }

    /// Vesper's answer 0, section 6: the refusal comes first "even when admission was cached by
    /// an earlier call". At each start path an earlier call under the inherited environment has
    /// the stand-in's version refused (the decision kept for the request); the same program under
    /// a refused environment then returns the environment's words, not the kept decision, and no
    /// second start is recorded.
    #[test]
    fn a_refused_environment_is_refused_first_when_admission_was_cached() {
        for (n, name) in PATHS.iter().enumerate() {
            let (dir, program) = logging_git(&format!("warm-{n}"), "git version 2.54.1");
            let inherited = GitAcquireOptions {
                git_program: program.into_os_string(),
                ..GitAcquireOptions::default()
            };
            let first = start(n, &runner(&inherited, dir.path()));
            assert!(
                matches!(first, Err(GitAcquireError::GitNotAdmitted(_))),
                "{name} (control): the version was not refused: {first:?}"
            );
            assert_eq!(
                log(dir.path()).lines().count(),
                1,
                "{name} (control): the version was not asked once: {}",
                log(dir.path())
            );
            let refused = GitAcquireOptions {
                environment: GitEnvironment::Refused(WORDS.to_owned()),
                ..inherited.clone()
            };
            let answer = start(n, &runner(&refused, dir.path()));
            assert!(
                refused_with_its_words(&answer),
                "{name}: the kept admission answered before the refused environment: {answer:?}"
            );
            assert_eq!(
                log(dir.path()).lines().count(),
                1,
                "{name}: a Git was started on a refused environment: {}",
                log(dir.path())
            );
        }
    }

    /// Vesper's answer 0, section 6: "the admission's `git version` must run under the same named
    /// environment and overlays that select the eventual Git executable". A named environment whose
    /// `PATH` is the stand-in's directory alone (not on this process's `PATH`) and which holds
    /// `CARRY_NAMED` and no `HOME`: the version is asked of the stand-in, with `CARRY_NAMED` and no
    /// `HOME`, before the command, which has the same (the control).
    #[test]
    fn the_admission_asks_git_version_under_the_named_environment() {
        let (dir, _program) = logging_git("named", "git version 2.56.1");
        let options = GitAcquireOptions {
            git_program: OsString::from("git"),
            environment: GitEnvironment::Named(vec![
                (OsString::from("PATH"), dir.path().as_os_str().to_owned()),
                (OsString::from("CARRY_NAMED"), OsString::from("yes")),
            ]),
            ..GitAcquireOptions::default()
        };
        runner(&options, dir.path())
            .run("git ls-files", &[OsStr::new("ls-files")], &[0], 4096)
            .unwrap();
        let log = log(dir.path());
        let lines: Vec<&str> = log.lines().collect();
        assert!(
            lines
                .first()
                .is_some_and(|line| line.ends_with(" version named=yes home=")),
            "the version was not asked of the named environment's Git under that environment: {log}"
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains(" ls-files ") && line.ends_with(" named=yes home=")),
            "(control) the command did not start under the named environment: {log}"
        );
    }

    /// The merge's composition in the admission's `bounded` (the Claude reviewer's L2 on
    /// `b4d3abf7`): a `git version` that answers and exits, and leaves a process of its own
    /// holding its output open past the read's time, is the admission's timeout: the read's
    /// `TimedOut`, named as the command asked for, and that command does not start. Before lane
    /// DRAIN's `Stopped::PostExitDrainTimedOut` was read as a timeout here, it was a launch
    /// failure. The control: the same stand-in without the held output admits the command. The
    /// holder leaves the stand-in's process group by `setsid` (a process of the group is killed
    /// when the group's leader exits, so it holds nothing), and the stand-in exits only once the
    /// holder has said it is out (as `deep_diff_forge_core::process`'s own member does it): Linux
    /// only, where `setsid` is a program.
    #[cfg(target_os = "linux")]
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: writes a stand-in Git through a child process and finds `sleep`"
    )]
    fn a_git_version_that_leaves_its_output_open_is_the_admissions_timeout() {
        let sleep = std::process::Command::new("sh")
            .args(["-c", "command -v sleep"])
            .output()
            .unwrap();
        let sleep = String::from_utf8(sleep.stdout).unwrap().trim().to_owned();
        let setsid = std::process::Command::new("sh")
            .args(["-c", "command -v setsid"])
            .output()
            .unwrap();
        let setsid = String::from_utf8(setsid.stdout).unwrap().trim().to_owned();
        assert!(setsid.starts_with('/'), "(control) no setsid: {setsid:?}");
        for held in [false, true] {
            let dir = Scratch::new(&format!("carry-preflight-drain-{held}"));
            let program = dir.join("git");
            let body = format!(
                r#"here='{here}'
printf '%s\n' "$*" >> "$here/log"
for a in "$@"; do case $a in version)
  echo 'git version 2.56.1'
  if [ -f "$here/held" ]; then
    L=$$; trap 'exit 0' USR1
    '{setsid}' sh -c "kill -USR1 $L; exec '{sleep}' 3" &
    while :; do '{sleep}' 0.01; done
  fi
  exit 0;; esac; done
exit 0
"#,
                here = dir.path().display()
            );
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
            if held {
                std::fs::write(dir.join("held"), "").unwrap();
            }
            let options = GitAcquireOptions {
                git_program: program.into_os_string(),
                time_limit: std::time::Duration::from_millis(1500),
                ..GitAcquireOptions::default()
            };
            let answer = runner(&options, dir.path())
                .run("git ls-files", &[OsStr::new("ls-files")], &[0], 4096)
                .map(drop);
            let log = log(dir.path());
            if held {
                assert_eq!(
                    answer,
                    Err(GitAcquireError::TimedOut {
                        command: "git ls-files",
                        limit_ms: 1500
                    }),
                    "a git version that held its output open: {log}"
                );
                assert!(
                    !log.contains("ls-files"),
                    "the command started after the admission timed out: {log}"
                );
            } else {
                assert_eq!(answer, Ok(()), "(control) {log}");
            }
        }
    }
}

/// Lane CARRY of 0.11.3, D1 (Vesper's answer 0, sections 1, 2 and 4, members 3 and 4): the
/// streamed `git status` of a submodule ([`Runner::listing_within`] with the arguments of
/// `judge_patch`'s submodule look) has the configuration listing after it after every end of the
/// started command, and the listing's refusal or failure takes the place of the command's own
/// answer. A scripted stand-in Git (no real Git) records every call; its `git status` acts by the
/// file `mode` and arms, by a file `arm-<flag>`, what the listings after it answer.
#[cfg(test)]
mod streamed_listing_tests {
    use super::*;
    use deep_diff_forge_testkit::Scratch;

    /// The arguments of the submodule look's streamed `git status` (`judge_patch`).
    const STATUS: [&str; 6] = [
        "--no-optional-locks",
        "status",
        "--porcelain=v2",
        "-z",
        "--ignore-submodules=dirty",
        "--untracked-files=normal",
    ];

    /// Keeps whether anything was listed.
    struct Any(bool);

    impl KeepRaw for Any {
        fn raw(&mut self, _record: &[u8]) -> Result<(), ListingStop> {
            self.0 = true;
            Ok(())
        }
    }

    /// Refuses the first record.
    struct Refuses;

    impl KeepRaw for Refuses {
        fn raw(&mut self, _record: &[u8]) -> Result<(), ListingStop> {
            Err(ListingStop::Kept)
        }
    }

    /// The stand-in: `version` admitted; a configuration listing that hangs (`list-hang`), writes
    /// two million bytes (`list-big`), is killed (`killed`), sleeps the seconds the file
    /// `list-sleep` holds first (`list-sleep`), is not in Git's form (`garbage`), fails (`fail`),
    /// defines a hook (`hook`), else one key and no hook; `status` first turns each `arm-<flag>` into `<flag>`, then by `mode`: one record
    /// longer than four bytes (`long`), a record with no NUL (`form`), no end (`hang`), else one
    /// record.
    #[expect(
        clippy::disallowed_methods,
        reason = "test: writes a stand-in Git through a child process"
    )]
    fn scripted(name: &str) -> (Scratch, GitAcquireOptions) {
        let dir = Scratch::new(&format!("carry-streamed-{name}"));
        let sleep = std::process::Command::new("sh")
            .args(["-c", "command -v sleep"])
            .output()
            .unwrap();
        let sleep = String::from_utf8(sleep.stdout).unwrap();
        let head = std::process::Command::new("sh")
            .args(["-c", "command -v head"])
            .output()
            .unwrap();
        let head = String::from_utf8(head.stdout).unwrap();
        let body = format!(
            r#"o='{o}'
printf '%s\n' "$*" >> "$o/calls"
for a in "$@"; do case $a in
  version) echo 'git version 2.56.1'; exit 0;;
  config)
    if [ -f "$o/list-hang" ]; then exec '{sleep}' 600; fi
    if [ -f "$o/list-big" ]; then exec '{head}' -c 2000000 /dev/zero; fi
    if [ -f "$o/killed" ]; then kill -KILL $$; fi
    if [ -f "$o/list-sleep" ]; then '{sleep}' "$(cat "$o/list-sleep")"; fi
    if [ -f "$o/garbage" ]; then printf 'local'; printf '\0'; printf 'core.bare'; exit 0; fi
    if [ -f "$o/fail" ]; then exit 1; fi
    if [ -f "$o/hook" ]; then printf 'local\0hook.evil.command\0local\0hook.evil.event\0'; exit 0; fi
    printf 'command\0core.hookspath\0'; exit 0;;
  status)
    for f in hook list-hang garbage fail; do if [ -f "$o/arm-$f" ]; then : > "$o/$f"; fi; done
    m=$(cat "$o/mode" 2>/dev/null)
    case $m in
      long) printf 'xxxxxxxxxxxxxxxx\0'; exit 0;;
      form) printf 'x'; exit 0;;
      hang) exec '{sleep}' 600;;
      *) printf 'x\0'; exit 0;;
    esac;;
esac; done
exit 0
"#,
            o = dir.path().display(),
            sleep = sleep.trim(),
            head = head.trim()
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
            time_limit: std::time::Duration::from_secs(2),
            ..GitAcquireOptions::default()
        };
        (dir, options)
    }

    /// Set the stand-in's flag files: each `(name, contents)`.
    fn flags(dir: &Path, set: &[(&str, &str)]) {
        for (name, contents) in set {
            std::fs::write(dir.join(name), contents).unwrap();
        }
    }

    /// The stand-in's recorded calls: `(status calls, configuration listings after the first
    /// status call)`.
    fn calls(dir: &Path) -> (usize, usize) {
        let text = std::fs::read_to_string(dir.join("calls")).unwrap_or_default();
        let mut status = 0;
        let mut after = 0;
        for line in text.lines() {
            let words: Vec<&str> = line.split(' ').collect();
            if words.contains(&"status") {
                status += 1;
            } else if status > 0 && words.contains(&"config") {
                after += 1;
            }
        }
        (status, after)
    }

    /// One streamed status with `keep` and `record_most`, timed.
    #[expect(
        clippy::disallowed_methods,
        reason = "test: the listing after a timed-out status is timed against its allowance"
    )]
    fn status<K: KeepRaw + Send + 'static>(
        options: &GitAcquireOptions,
        dir: &Path,
        keep: K,
        record_most: usize,
    ) -> (
        Result<Result<K, ListingStop>, GitAcquireError>,
        std::time::Duration,
    ) {
        let runner = Runner {
            options,
            cwd: dir.to_path_buf(),
            deadline: deadline_after(options.time_limit),
            config_env: Vec::new(),
            scope: AllowanceScope::new(),
        };
        let args: Vec<&OsStr> = STATUS.iter().map(OsStr::new).collect();
        let started = std::time::Instant::now();
        let done = runner.listing_within("git status", &args, keep, record_most);
        (done, started.elapsed())
    }

    /// End `n` of [`ENDS`] of a started status, with the keeper and the record bound it needs.
    fn ends(
        options: &GitAcquireOptions,
        dir: &Path,
        n: usize,
    ) -> Result<Result<(), ListingStop>, GitAcquireError> {
        match n {
            1 => status(options, dir, Any(false), 4)
                .0
                .map(|done| done.map(drop)),
            2 => status(options, dir, Refuses, INDEX_RECORD_MOST)
                .0
                .map(|done| done.map(drop)),
            _ => status(options, dir, Any(false), INDEX_RECORD_MOST)
                .0
                .map(|done| done.map(drop)),
        }
    }

    /// `(end, the stand-in's mode)`.
    const ENDS: [(&str, &str); 5] = [
        ("the stream ends normally", "normal"),
        ("DDF stops it for a record over its bound", "long"),
        ("the keeper refuses a record", "normal"),
        ("the output ends inside a record", "form"),
        ("the command runs out of its time", "hang"),
    ];

    /// Member 3: a hook inserted by the status itself (after the listing before it) is found by
    /// the listing after it at each end of the started command, and that refusal is the answer;
    /// with no hook (the controls), the listing after it runs too and the command's own answer or
    /// stop is returned.
    #[test]
    fn the_listing_after_the_streamed_status_runs_after_every_end_of_it() {
        for (n, &(end, mode)) in ENDS.iter().enumerate() {
            let (dir, options) = scripted(&format!("ends-{n}"));
            flags(dir.path(), &[("mode", mode), ("arm-hook", "")]);
            let answer = ends(&options, dir.path(), n);
            assert_eq!(
                answer,
                Err(GitAcquireError::ConfigurationHook { after: true }),
                "{end}: the hook the status inserted was not the answer"
            );
            assert_eq!(
                calls(dir.path()),
                (1, 1),
                "{end}: the status ran once and was not followed by one listing"
            );
            let (dir, options) = scripted(&format!("ends-control-{n}"));
            flags(dir.path(), &[("mode", mode)]);
            let answer = ends(&options, dir.path(), n);
            let expected = match mode {
                "long" => Ok(Err(ListingStop::Long)),
                "form" => Ok(Err(ListingStop::Form)),
                "hang" => Err(GitAcquireError::TimedOut {
                    command: "git status",
                    limit_ms: 2000,
                }),
                _ if end.contains("keeper") => Ok(Err(ListingStop::Kept)),
                _ => Ok(Ok(())),
            };
            assert_eq!(
                answer, expected,
                "{end} (control): the command's own answer"
            );
            assert_eq!(
                calls(dir.path()),
                (1, 1),
                "{end} (control): the listing after the status did not run"
            );
        }
    }

    /// Member 3, the time limit: the listing after a status that ran out of its time has
    /// [`POST_TIMEOUT_LISTING_ALLOWANCE`] and no more. A listing that does not end is
    /// [`GitAcquireError::ConfigurationUnchecked`], answered after the time limit and the
    /// allowance and not long after (the stand-in's listing would run ten minutes); the hook case
    /// of the member above is the listing completing within the allowance after the read's own
    /// deadline had passed.
    #[test]
    fn the_listing_after_a_timed_out_status_has_the_allowance_alone() {
        let (dir, options) = scripted("allowance");
        flags(dir.path(), &[("mode", "hang"), ("arm-list-hang", "")]);
        let (answer, took) = status(&options, dir.path(), Any(false), INDEX_RECORD_MOST);
        assert_eq!(
            answer.map(|done| done.map(drop)),
            Err(GitAcquireError::ConfigurationUnchecked)
        );
        let least = options.time_limit + POST_TIMEOUT_LISTING_ALLOWANCE;
        assert!(
            took >= least.saturating_sub(std::time::Duration::from_millis(100)),
            "answered before the allowance ran out: {took:?}"
        );
        assert!(
            took < least + std::time::Duration::from_secs(5),
            "the listing after the time limit was not bounded by the allowance: {took:?}"
        );
        assert_eq!(calls(dir.path()), (1, 1));
    }

    /// Member 4: a listing after a status that ended normally and that does not end within the
    /// read's time, or fails, is [`GitAcquireError::ConfigurationUnchecked`]; one not in Git's form
    /// is [`GitAcquireError::ConfigurationUnreadable`], as [`Runner::output_reading`] answers it
    /// (lane CFGHOOK of 0.11.2, ruling 8). No answer in each.
    #[test]
    fn a_listing_after_the_streamed_status_that_cannot_complete_refuses_with_no_answer() {
        for (flag, expected) in [
            ("list-hang", GitAcquireError::ConfigurationUnchecked),
            ("fail", GitAcquireError::ConfigurationUnchecked),
            ("garbage", GitAcquireError::ConfigurationUnreadable),
        ] {
            let (dir, options) = scripted(&format!("cannot-{flag}"));
            let arm = format!("arm-{flag}");
            flags(dir.path(), &[("mode", "normal"), (arm.as_str(), "")]);
            let (answer, _) = status(&options, dir.path(), Any(false), INDEX_RECORD_MOST);
            assert_eq!(
                answer.map(|done| done.map(|Any(any)| any)),
                Err(expected),
                "{flag}"
            );
            assert_eq!(calls(dir.path()), (1, 1), "{flag}");
        }
    }

    // ---- KI-468 (lane CARRY of 0.11.3, CARRY 8; Vesper's answer 6, sections 2 and 3): the
    // listing after a command that ended in time with less than a second of the read left ----

    /// What [`after_command`] does on this thread: wait until the instant, then write each
    /// `(file, contents)` into the stand-in's directory (`unrun`: make the stand-in unrunnable
    /// instead).
    type AfterCommand = Option<(std::time::Instant, Vec<(&'static str, &'static str)>)>;

    thread_local! {
        /// [`AfterCommand`] of this thread.
        static AFTER: std::cell::RefCell<AfterCommand> = const { std::cell::RefCell::new(None) };
    }

    /// The members' seam: after the command, before the listing after it, it waits until the
    /// instant the member set (so the time left of the read when the listing begins is the
    /// member's, whatever the machine's load before it) and arms the listing.
    #[expect(
        clippy::disallowed_methods,
        reason = "test: the seam waits until the instant a member sets, on the clock the read uses"
    )]
    fn after_command(at: SeamAt, cwd: &Path, _args: &[&OsStr]) {
        if at != SeamAt::AfterCommand {
            return;
        }
        AFTER.with(|after| {
            if let Some((until, files)) = after.borrow().as_ref() {
                std::thread::sleep(until.saturating_duration_since(std::time::Instant::now()));
                for (file, contents) in files {
                    if *file == "unrun" {
                        std::fs::set_permissions(
                            cwd.join("git"),
                            std::os::unix::fs::PermissionsExt::from_mode(0o000),
                        )
                        .unwrap();
                    } else {
                        std::fs::write(cwd.join(file), contents).unwrap();
                    }
                }
            }
        });
    }

    /// The read's time in these members.
    const LIMIT: std::time::Duration = std::time::Duration::from_secs(3);

    /// One read of these members: one deadline, [`LIMIT`] from its making, and one look's
    /// [`AllowanceScope`], given to every runner of it, as a read's runners are given theirs.
    struct Read {
        options: GitAcquireOptions,
        dir: Scratch,
        deadline: std::time::Instant,
        scope: AllowanceScope,
    }

    impl Read {
        /// A fresh stand-in and read; the seam waits until `left` before the read's deadline
        /// (`None`: past it by 50 ms) and then writes `files`.
        fn new(
            name: &str,
            left: Option<std::time::Duration>,
            files: Vec<(&'static str, &'static str)>,
        ) -> Self {
            let (dir, options) = scripted(&format!("ki468-{name}"));
            let options = GitAcquireOptions {
                time_limit: LIMIT,
                seam: Some(after_command),
                ..options
            };
            let deadline = deadline_after(LIMIT);
            let until = left.map_or(deadline + std::time::Duration::from_millis(50), |left| {
                deadline.checked_sub(left).unwrap()
            });
            AFTER.with(|after| *after.borrow_mut() = Some((until, files)));
            Self {
                options,
                dir,
                deadline,
                scope: AllowanceScope::new(),
            }
        }

        /// A runner of the same look with its own `deadline`: a helper read of the look, as
        /// `dirty_submodules`' walk is of `has_uncommitted_changes`' (Vesper's answer 7a,
        /// section 2).
        fn runner_until(&self, deadline: std::time::Instant) -> Runner<'_> {
            Runner {
                options: &self.options,
                cwd: self.dir.path().to_path_buf(),
                deadline,
                config_env: Vec::new(),
                scope: self.scope.clone(),
            }
        }

        /// The submodule look's `git status`, streamed ([`Runner::listing_within`]) or whole
        /// ([`Runner::output_reading`]): `Ok` is the command's own answer (the stand-in's one
        /// record), timed.
        fn status(&self, streamed: bool) -> (Result<(), GitAcquireError>, std::time::Duration) {
            self.status_until(streamed, self.deadline)
        }

        /// [`Self::status`] by a runner of the same look until `deadline`
        /// ([`Self::runner_until`]).
        fn status_until(
            &self,
            streamed: bool,
            deadline: std::time::Instant,
        ) -> (Result<(), GitAcquireError>, std::time::Duration) {
            let args: Vec<&OsStr> = STATUS.iter().map(OsStr::new).collect();
            let started = deadline_after(std::time::Duration::ZERO);
            let done = if streamed {
                match self.runner_until(deadline).listing_within(
                    "git status",
                    &args,
                    Any(false),
                    INDEX_RECORD_MOST,
                ) {
                    Ok(Ok(Any(listed))) => {
                        assert!(listed, "(control) the stand-in's record was not read");
                        Ok(())
                    }
                    Ok(Err(stop)) => panic!("the status's listing stopped: {stop:?}"),
                    Err(error) => Err(error),
                }
            } else {
                self.runner_until(deadline)
                    .run("git status", &args, &[0], 4096)
                    .map(|out| assert_eq!(out, b"x\0", "(control) the stand-in's answer"))
            };
            let took = deadline_after(std::time::Duration::ZERO).saturating_duration_since(started);
            (done, took)
        }

        fn calls(&self) -> (usize, usize) {
            calls(self.dir.path())
        }
    }

    /// The way a member reads, by [`Read::status`]'s flag.
    const WAYS: [(bool, &str); 2] = [(true, "streamed"), (false, "whole")];

    /// The read's timeout as [`Runner::out_of_ordinary_time`] and the deadline check give it.
    const TIMED_OUT: GitAcquireError = GitAcquireError::TimedOut {
        command: "git status",
        limit_ms: 3000,
    };

    /// Member 1: a status that ended in time with 0.3 s of the read left; its clear listing takes
    /// 0.6 s, longer than what is left and less than a second. It runs once and completes past
    /// the read's deadline, the command's answer stands (no `ConfigurationUnchecked`), and the
    /// read's next status (the walk going on) is the read's ordinary timeout, with nothing
    /// started. Plant 1 (the read's deadline for that listing) falls on the no-refusal assertion.
    #[test]
    fn an_in_time_listing_cut_by_the_reads_deadline_has_the_allowance_once() {
        for (streamed, way) in WAYS {
            let read = Read::new(
                &format!("m1-{way}"),
                Some(std::time::Duration::from_millis(300)),
                vec![("list-sleep", "0.6")],
            );
            let (answer, took) = read.status(streamed);
            assert_eq!(
                answer,
                Ok(()),
                "KI468 M1 {way}: the clear listing after an in-time status did not keep its answer"
            );
            assert_eq!(
                read.calls(),
                (1, 1),
                "KI468 M1 {way}: not one listing after it"
            );
            assert!(
                took > LIMIT && took < LIMIT + POST_TIMEOUT_LISTING_ALLOWANCE,
                "KI468 M1 {way}: the listing did not complete past the read's deadline within the allowance: {took:?}"
            );
            let (next, _) = read.status(streamed);
            assert_eq!(
                next,
                Err(TIMED_OUT),
                "KI468 M1 {way}: the walk's next status"
            );
            assert_eq!(read.calls(), (1, 1), "KI468 M1 {way}: a later Git started");
        }
    }

    /// Member 2: a persistent definition there when the listing after an in-time status begins,
    /// with 0.3 s of the read left and with the read's deadline passed: the exact
    /// `ConfigurationHook { after: true }`, no answer, one listing. Plant 2 (no listing once the
    /// read's time is gone) and plant 6a (`ConfigurationHook` out of the mandatory refusals) fall
    /// on the exact-refusal assertion.
    #[test]
    fn a_definition_at_the_allowance_listing_is_the_answer() {
        for (streamed, way) in WAYS {
            for (left, when) in [
                (Some(std::time::Duration::from_millis(300)), "0.3 s left"),
                (None, "the deadline passed"),
            ] {
                let read = Read::new(&format!("m2-{way}"), left, vec![("hook", "")]);
                let (answer, _) = read.status(streamed);
                assert_eq!(
                    answer,
                    Err(GitAcquireError::ConfigurationHook { after: true }),
                    "KI468 M2 {way}, {when}: not the definition's refusal"
                );
                assert_eq!(read.calls(), (1, 1), "KI468 M2 {way}, {when}");
            }
        }
    }

    /// Member 3: the allowance listing cannot be started, does not end, writes more than its
    /// 1 MiB, fails or is killed: each is the exact `ConfigurationUnchecked`, no answer; the one
    /// that does not end is answered after the allowance from the listing's start and not long
    /// after. Plant 3 (the allowance's timeout as the read's timeout) falls on the exact-refusal
    /// assertion of the time row; plant 1 on its timing.
    #[test]
    fn an_allowance_listing_that_does_not_complete_refuses_with_no_answer() {
        for (streamed, way) in WAYS {
            for (row, file) in [
                ("launch", "unrun"),
                ("time", "list-hang"),
                ("budget", "list-big"),
                ("wait", "fail"),
                ("read", "killed"),
            ] {
                let read = Read::new(
                    &format!("m3-{way}-{row}"),
                    Some(std::time::Duration::from_millis(300)),
                    vec![(file, "")],
                );
                let (answer, took) = read.status(streamed);
                assert_eq!(
                    answer,
                    Err(GitAcquireError::ConfigurationUnchecked),
                    "KI468 M3 {way}, {row}"
                );
                if row == "time" {
                    let least = LIMIT.saturating_sub(std::time::Duration::from_millis(300))
                        + POST_TIMEOUT_LISTING_ALLOWANCE;
                    assert!(
                        took + std::time::Duration::from_millis(100) >= least
                            && took < least + std::time::Duration::from_secs(5),
                        "KI468 M3 {way}, time: not the allowance from the listing's start: {took:?}"
                    );
                }
            }
        }
    }

    /// Member 4: a completed allowance listing not in Git's form is the exact
    /// `ConfigurationUnreadable`, no answer.
    #[test]
    fn an_allowance_listing_not_in_gits_form_is_unreadable() {
        for (streamed, way) in WAYS {
            let read = Read::new(
                &format!("m4-{way}"),
                Some(std::time::Duration::from_millis(300)),
                vec![("garbage", "")],
            );
            assert_eq!(
                read.status(streamed).0,
                Err(GitAcquireError::ConfigurationUnreadable),
                "KI468 M4 {way}"
            );
            assert_eq!(read.calls(), (1, 1), "KI468 M4 {way}");
        }
    }

    /// Member 5: a status that ended with more than a second of the read left takes no
    /// allowance: its listing has the read's deadline, the read stays in ordinary time and its
    /// next status starts and answers. (The timed-out command's allowance and the commands that
    /// cannot run a hook are held unchanged by the members above this section and by
    /// [`out_of_ordinary_time_leaves_commands_that_cannot_run_a_hook`].)
    #[test]
    fn a_status_with_more_than_a_second_left_takes_no_allowance() {
        for (streamed, way) in WAYS {
            let read = Read::new(
                &format!("m5-{way}"),
                Some(std::time::Duration::from_millis(2500)),
                vec![("list-sleep", "0.05")],
            );
            assert_eq!(read.status(streamed).0, Ok(()), "KI468 M5 {way}");
            assert!(
                !read.scope.consumed(),
                "KI468 M5 {way}: the extension was consumed with more than a second left"
            );
            AFTER.with(|after| *after.borrow_mut() = None);
            assert_eq!(
                read.status(streamed).0,
                Ok(()),
                "KI468 M5 {way}: the next status"
            );
            assert_eq!(
                read.calls().0,
                2,
                "KI468 M5 {way}: the next status did not start"
            );
        }
    }

    /// Member 6, case 1 (Vesper's answer 7a, section 1: "Member 6 must become two cases"): 0.9 s
    /// of the read left, a clear listing of 0.05 s. The listing has the one-second deadline and
    /// completes before the read's: it consumes no extension, and the read's next status starts
    /// and answers. Her plant "marks the scope at grant rather than use" falls here.
    #[test]
    fn a_listing_that_completes_before_the_deadline_consumes_no_extension() {
        for (streamed, way) in WAYS {
            let read = Read::new(
                &format!("m6a-{way}"),
                Some(std::time::Duration::from_millis(900)),
                vec![("list-sleep", "0.05")],
            );
            assert_eq!(
                read.status(streamed).0,
                Ok(()),
                "KI468 M6 case 1 {way}: the first status"
            );
            assert!(
                !read.scope.consumed(),
                "KI468 M6 case 1 {way}: a listing that completed before the read's deadline consumed the extension"
            );
            AFTER.with(|after| *after.borrow_mut() = None);
            assert_eq!(
                read.status(streamed).0,
                Ok(()),
                "KI468 M6 case 1 {way}: the next status"
            );
            assert_eq!(
                read.calls(),
                (2, 3),
                "KI468 M6 case 1 {way}: the next status and its two listings did not start"
            );
        }
    }

    /// Member 6, case 2: 0.3 s of the read left, a clear listing of 0.6 s that completes after
    /// the read's deadline: it consumes the look's extension. The read's next status is the
    /// look's timeout and starts nothing, nor does a status of a helper read of the same look
    /// with its own time left; the read ends within its time and the one allowance. Her plant
    /// "fails to mark after an at-or-past completion" falls here.
    #[test]
    fn a_listing_that_completes_past_the_deadline_consumes_the_extension() {
        for (streamed, way) in WAYS {
            let read = Read::new(
                &format!("m6b-{way}"),
                Some(std::time::Duration::from_millis(300)),
                vec![("list-sleep", "0.6")],
            );
            let (answer, first) = read.status(streamed);
            assert_eq!(answer, Ok(()), "KI468 M6 case 2 {way}: the first status");
            assert!(
                read.scope.consumed(),
                "KI468 M6 case 2 {way}: the listing completed past the read's deadline and consumed nothing"
            );
            let (next, second) = read.status(streamed);
            assert_eq!(
                next,
                Err(TIMED_OUT),
                "KI468 M6 case 2 {way}: the next status"
            );
            let (helper, _) = read.status_until(streamed, deadline_after(LIMIT));
            assert_eq!(
                helper,
                Err(TIMED_OUT),
                "KI468 M6 case 2 {way}: the status of a helper read of the look"
            );
            assert_eq!(
                read.calls(),
                (1, 1),
                "KI468 M6 case 2 {way}: a later command that can run a hook, or its listing, started after the extension was consumed"
            );
            assert!(
                first + second < LIMIT + POST_TIMEOUT_LISTING_ALLOWANCE,
                "KI468 M6 case 2 {way}: the read ran past its time and the one allowance: {first:?} + {second:?}"
            );
        }
    }

    /// The shared scope (Vesper's answer 7a, section 2), by runners: the first keyed read of a
    /// look consumes the extension; the second keyed read of the same look, with all of its own
    /// time left, attempts a command that can run a hook and starts zero commands. Unrelated
    /// looks have distinct scopes: a read of another look with the same stand-in starts and
    /// answers. (Through `has_uncommitted_changes` and `dirty_submodules` with Git:
    /// `judge_patch`'s member
    /// `one_look_s_status_and_submodule_walk_share_one_extension`.)
    #[test]
    fn the_second_keyed_read_of_a_look_whose_extension_is_consumed_starts_nothing() {
        for (streamed, way) in WAYS {
            let read = Read::new(
                &format!("m6s-{way}"),
                Some(std::time::Duration::from_millis(300)),
                vec![("list-sleep", "0.6")],
            );
            assert_eq!(
                read.status(streamed).0,
                Ok(()),
                "(control) the first keyed read"
            );
            assert!(
                read.scope.consumed(),
                "(control) the extension was not consumed"
            );
            AFTER.with(|after| *after.borrow_mut() = None);
            let before = read.calls();
            let second = read.status_until(streamed, deadline_after(LIMIT)).0;
            assert_eq!(
                second,
                Err(TIMED_OUT),
                "KI468 shared scope {way}: the second keyed read's status"
            );
            assert_eq!(
                read.calls(),
                before,
                "KI468 shared scope {way}: the second keyed read started a command"
            );
            let unrelated = Runner {
                options: &read.options,
                cwd: read.dir.path().to_path_buf(),
                deadline: deadline_after(LIMIT),
                config_env: Vec::new(),
                scope: AllowanceScope::new(),
            };
            let args: Vec<&OsStr> = STATUS.iter().map(OsStr::new).collect();
            assert_eq!(
                unrelated.run("git status", &args, &[0], 4096),
                Ok(b"x\0".to_vec()),
                "KI468 shared scope {way}: a read of another look"
            );
        }
    }

    /// The shared scope after a timeout (Vesper's answer 7a, section 2: "A timed-out command's
    /// successful post-timeout listing consumes that same scope. Once consumed, no later
    /// hook-capable command from either helper read starts."): the look's first status is
    /// stopped at the read's deadline and the listing after it is clear, so the status is the
    /// read's timeout and the look's extension is consumed; a status of a helper read of the same
    /// look, with all of its own time left and a stand-in that would answer, is the look's
    /// timeout and starts nothing. (Proposed by the Claude reviewer, report 2 on `90000945`; its
    /// plant "the listing after a command stopped at the deadline does not consume" falls here.)
    #[test]
    fn a_timed_out_command_s_clear_listing_consumes_the_look_s_extension() {
        for (streamed, way) in WAYS {
            let read = Read::new(&format!("m6t-{way}"), None, Vec::new());
            AFTER.with(|after| *after.borrow_mut() = None);
            flags(read.dir.path(), &[("mode", "hang")]);
            assert_eq!(
                read.status(streamed).0,
                Err(TIMED_OUT),
                "KI468 timed out {way}: the status stopped at the read's deadline"
            );
            assert_eq!(
                read.calls(),
                (1, 1),
                "(control) {way}: the listing after the timed-out status did not run once"
            );
            assert!(
                read.scope.consumed(),
                "KI468 timed out {way}: the clear listing after a command stopped at the deadline consumed nothing"
            );
            flags(read.dir.path(), &[("mode", "normal")]);
            let helper = read.status_until(streamed, deadline_after(LIMIT)).0;
            assert_eq!(
                helper,
                Err(TIMED_OUT),
                "KI468 timed out {way}: the status of a helper read of the look"
            );
            assert_eq!(
                read.calls(),
                (1, 1),
                "KI468 timed out {way}: a helper read started a command after the extension was consumed"
            );
        }
    }

    /// The control of member 6 (Vesper's answer 6, section 3, member 5: "non-event-capable
    /// controls unchanged"): in a look whose extension is consumed, a command that cannot run a
    /// hook (`git ls-files`) of a helper read with its own time left starts and answers.
    #[test]
    fn out_of_ordinary_time_leaves_commands_that_cannot_run_a_hook() {
        let read = Read::new(
            "m6-control",
            Some(std::time::Duration::from_millis(300)),
            vec![("list-sleep", "0.6")],
        );
        assert_eq!(read.status(true).0, Ok(()), "(control) the first status");
        assert!(
            read.scope.consumed(),
            "(control) the extension was not consumed"
        );
        let listed = read.runner_until(deadline_after(LIMIT)).run(
            "git ls-files",
            &[OsStr::new("ls-files")],
            &[0],
            4096,
        );
        assert_eq!(listed, Ok(Vec::new()), "KI468 M6 control: git ls-files");
        let text = std::fs::read_to_string(read.dir.path().join("calls")).unwrap();
        assert!(
            text.lines().any(|line| line.contains("ls-files")),
            "KI468 M6 control: git ls-files did not start: {text}"
        );
    }
}

/// Lane CARRY of 0.11.3, Vesper's answer 0, section 5 ("Standing coverage for future Git
/// starts") and section 8 (the limited-Git role): the inventory of every place in the patch
/// crate's product code (`src/`, test-only items left out) that constructs or starts a process,
/// names the Git program or asks the admission, by the function it is in, pinned row by row. A
/// new start anywhere (a seventh raw Git start, a raw helper called from a new place) changes a
/// row or adds one, and the member fails and prints the whole inventory. It is the drift alarm
/// beside the behavioural members ("a source grep alone is not evidence that the behavioral
/// controls work"): the start functions are held by `preflight_tests`,
/// `streamed_listing_tests`, `judge_patch::listing_admission_tests` and lane CFGHOOK's members.
#[cfg(test)]
mod git_start_inventory {
    use super::*;
    use std::collections::BTreeMap;

    /// What is looked for: her list ("every remaining `Command::new`, `spawn`, `exec`,
    /// `run_bounded`, `output_spawned` and direct Git program construction"), with the streamed
    /// raw helper, the runner's private builder and the admission's two entries; and the two
    /// listing helpers that start `git config` with no preflight of their own, so that a new
    /// caller of either changes a row (the Claude reviewer's L1 on `b4d3abf7`).
    const PATTERNS: [&str; 12] = [
        "Command::new",
        ".spawn(",
        "exec(",
        "run_bounded",
        "output_spawned",
        "listing_spawned",
        ".command(",
        "git_program",
        "require_under",
        "require_within",
        "checked_listing(",
        "refuse_hooks(",
    ];

    /// `(file under src/, function (or "(item)"), pattern, count, what the row is)`. The start
    /// API is [`Runner::output_reading`] (every `run`/`output` of a runner) and
    /// [`Runner::listing_within`] (the streamed reads, [`Runner::index_listing`] among them):
    /// each has the preflight and, for an event-capable command, the listings before and after.
    /// The raw helpers are private to this module: [`Runner::command`] (the one construction),
    /// [`Runner::output_spawned`] and [`Runner::listing_spawned`] (the two spawns).
    const ROWS: &[(&str, &str, &str, usize, &str)] = &[
        (
            "git_acquire.rs",
            "(item)",
            "git_program",
            1,
            "the option: the Git the caller names",
        ),
        (
            "git_acquire.rs",
            "default",
            "git_program",
            1,
            "the default program name",
        ),
        (
            "git_acquire.rs",
            "command",
            "Command::new",
            1,
            "raw builder (private): its callers are the three spawns",
        ),
        (
            "git_acquire.rs",
            "command",
            "git_program",
            1,
            "raw builder (private)",
        ),
        (
            "git_acquire.rs",
            "output_reading",
            "output_spawned",
            2,
            "start API: preflight; listings around an event-capable command",
        ),
        (
            "git_acquire.rs",
            "admitted",
            "require_under",
            2,
            "the admission",
        ),
        (
            "git_acquire.rs",
            "admitted",
            "git_program",
            1,
            "the admission",
        ),
        (
            "git_acquire.rs",
            "checked_listing",
            "output_spawned",
            1,
            "`git config --list`: not event-capable (pinned below); after the preflight of `hook_free_listing` or inside the start API",
        ),
        (
            "git_acquire.rs",
            "output_spawned",
            "output_spawned",
            1,
            "raw spawn (private): its definition",
        ),
        (
            "git_acquire.rs",
            "output_spawned",
            ".command(",
            1,
            "raw spawn (private)",
        ),
        (
            "git_acquire.rs",
            "output_spawned",
            ".spawn(",
            1,
            "raw spawn (private)",
        ),
        (
            "git_acquire.rs",
            "listing_within",
            "listing_spawned",
            2,
            "start API: preflight; listings around an event-capable command",
        ),
        (
            "git_acquire.rs",
            "listing_spawned",
            "listing_spawned",
            1,
            "raw streamed spawn (private): its definition",
        ),
        (
            "git_acquire.rs",
            "listing_spawned",
            ".command(",
            1,
            "raw streamed spawn (private)",
        ),
        (
            "git_acquire.rs",
            "listing_spawned",
            ".spawn(",
            1,
            "raw streamed spawn (private)",
        ),
        (
            "git_acquire.rs",
            "messages_audited",
            "require_under",
            2,
            "the admission (the audited-messages question)",
        ),
        (
            "git_acquire.rs",
            "messages_audited",
            "git_program",
            1,
            "the admission (the audited-messages question)",
        ),
        (
            "git_acquire.rs",
            "start",
            ".command(",
            1,
            "`check-ignore`: not event-capable (pinned below); preflight first",
        ),
        (
            "git_acquire.rs",
            "start",
            ".spawn(",
            1,
            "`check-ignore`: not event-capable (pinned below); preflight first",
        ),
        (
            "git_acquire.rs",
            "output_reading",
            "refuse_hooks(",
            1,
            "the listing before an event-capable command, after the preflight",
        ),
        (
            "git_acquire.rs",
            "listing_within",
            "refuse_hooks(",
            1,
            "the listing before an event-capable command, after the preflight",
        ),
        (
            "git_acquire.rs",
            "listed_after",
            "refuse_hooks(",
            1,
            "the listing after an event-capable command of the start API",
        ),
        (
            "git_acquire.rs",
            "refuse_hooks",
            "refuse_hooks(",
            1,
            "listing helper (private), no preflight of its own: its definition",
        ),
        (
            "git_acquire.rs",
            "refuse_hooks",
            "checked_listing(",
            1,
            "listing helper (private): the listing it refuses on",
        ),
        (
            "git_acquire.rs",
            "hook_free_listing",
            "checked_listing(",
            1,
            "`git config --list` after its own preflight",
        ),
        (
            "git_acquire.rs",
            "checked_listing",
            "checked_listing(",
            1,
            "listing helper (private), no preflight of its own: its definition",
        ),
    ];

    /// The end of the first `needle` in `src` at or after `from`.
    fn find(src: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
        src.get(from..)?
            .windows(needle.len())
            .position(|window| window == needle)
            .map(|at| from + at)
    }

    fn is_ident(byte: u8) -> bool {
        byte.is_ascii_alphanumeric() || byte == b'_'
    }

    /// `source` with every comment and every item or statement under `#[cfg(test)]` or
    /// `#[cfg(all(test, …))]` blanked (line breaks kept); the contents of string and character
    /// literals blanked too unless `strings`.
    #[expect(
        clippy::too_many_lines,
        reason = "one reader in one pass: comments, the literal forms, the test-only items, the brackets"
    )]
    fn product(source: &str, strings: bool) -> String {
        let src = source.as_bytes();
        let n = src.len();
        let mut out = src.to_vec();
        let blank = |out: &mut Vec<u8>, from: usize, to: usize| {
            for byte in &mut out[from..to.min(n)] {
                if *byte != b'\n' {
                    *byte = b' ';
                }
            }
        };
        let mut i = 0;
        let mut depth = 0usize;
        // (where the test-only item began, the depth it is at, whether its body opened)
        let mut skip: Option<(usize, usize, bool)> = None;
        while i < n {
            let rest = &src[i..];
            let after_ident = i > 0 && is_ident(src[i - 1]);
            if rest.starts_with(b"//") {
                let end = find(src, i, b"\n").unwrap_or(n);
                blank(&mut out, i, end);
                i = end;
                continue;
            }
            if rest.starts_with(b"/*") {
                let end = find(src, i + 2, b"*/").map_or(n, |at| at + 2);
                blank(&mut out, i, end);
                i = end;
                continue;
            }
            if !after_ident
                && (rest.starts_with(b"r\"") || rest.starts_with(b"r#") || rest.starts_with(b"br"))
            {
                let mut k = i + if src[i] == b'b' { 2 } else { 1 };
                let hashes = k;
                while k < n && src[k] == b'#' {
                    k += 1;
                }
                if k < n && src[k] == b'"' && (src[i] == b'r' || src[i + 1] == b'r') {
                    let mut close = vec![b'"'];
                    close.extend(std::iter::repeat_n(b'#', k - hashes));
                    let end = find(src, k + 1, &close).unwrap_or(n);
                    if !strings {
                        blank(&mut out, k + 1, end);
                    }
                    i = end + close.len();
                    continue;
                }
            }
            if src[i] == b'"' {
                let mut j = i + 1;
                while j < n && src[j] != b'"' {
                    j += if src[j] == b'\\' { 2 } else { 1 };
                }
                if !strings {
                    blank(&mut out, i + 1, j);
                }
                i = j + 1;
                continue;
            }
            if src[i] == b'\'' && i + 2 < n {
                let end = if src[i + 1] == b'\\' {
                    find(src, i + 3, b"'")
                } else {
                    let width = source[i + 1..].chars().next().map_or(1, char::len_utf8);
                    (src.get(i + 1 + width) == Some(&b'\'')).then_some(i + 1 + width)
                };
                if let Some(end) = end {
                    if !strings {
                        blank(&mut out, i + 1, end);
                    }
                    i = end + 1;
                    continue;
                }
            }
            if skip.is_none()
                && (rest.starts_with(b"#[cfg(test)]") || rest.starts_with(b"#[cfg(all(test"))
            {
                skip = Some((i, depth, false));
            }
            match src[i] {
                b'{' | b'(' | b'[' => {
                    depth += 1;
                    if let Some((from, at, false)) = skip
                        && src[i] == b'{'
                        && depth == at + 1
                    {
                        skip = Some((from, at, true));
                    }
                }
                b'}' | b')' | b']' => {
                    depth = depth.saturating_sub(1);
                    if let Some((from, at, true)) = skip
                        && src[i] == b'}'
                        && depth == at
                    {
                        blank(&mut out, from, i + 1);
                        skip = None;
                    }
                }
                b';' => {
                    if let Some((from, at, false)) = skip
                        && depth == at
                    {
                        blank(&mut out, from, i + 1);
                        skip = None;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        String::from_utf8(out).expect("only whole characters are blanked")
    }

    /// Each pattern's occurrences in `text` (a [`product`] text, literals blanked), by the
    /// function it is in: the innermost function whose body holds it, or the function whose
    /// signature it is in, or `(item)`.
    fn inventory(text: &str, file: &str, found: &mut BTreeMap<(String, String, String), usize>) {
        let src = text.as_bytes();
        let mut depth = 0usize;
        let mut stack: Vec<(String, usize)> = Vec::new();
        let mut pending: Option<String> = None;
        for i in 0..src.len() {
            let rest = &src[i..];
            if rest.starts_with(b"fn ") && (i == 0 || !is_ident(src[i - 1])) {
                let name: String = text[i + 3..]
                    .trim_start()
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                pending = Some(name);
            }
            for pattern in PATTERNS {
                if rest.starts_with(pattern.as_bytes()) {
                    let owner = pending
                        .clone()
                        .or_else(|| stack.last().map(|(name, _)| name.clone()))
                        .unwrap_or_else(|| "(item)".to_owned());
                    *found
                        .entry((file.to_owned(), owner, pattern.to_owned()))
                        .or_default() += 1;
                }
            }
            match src[i] {
                b'{' | b'(' | b'[' => {
                    depth += 1;
                    if src[i] == b'{'
                        && let Some(name) = pending.take()
                    {
                        stack.push((name, depth));
                    }
                }
                b'}' | b')' | b']' => {
                    depth = depth.saturating_sub(1);
                    while stack.last().is_some_and(|(_, at)| depth < *at) {
                        stack.pop();
                    }
                }
                b';' => pending = None,
                _ => {}
            }
        }
    }

    /// Every `.rs` file under `dir`, by its path relative to `root`.
    fn sources(root: &Path, dir: &Path, all: &mut Vec<(String, String)>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                sources(root, &path, all);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let name = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                all.push((name, std::fs::read_to_string(&path).unwrap()));
            }
        }
    }

    /// The patch crate's product inventory.
    fn found() -> BTreeMap<(String, String, String), usize> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut all = Vec::new();
        sources(&root, &root, &mut all);
        let mut found = BTreeMap::new();
        for (name, source) in &all {
            inventory(&product(source, false), name, &mut found);
        }
        found
    }

    /// The member: the inventory is the table, row by row.
    #[test]
    fn every_git_start_of_the_patch_crate_is_in_the_table() {
        let found = found();
        let expected: BTreeMap<(String, String, String), usize> = ROWS
            .iter()
            .map(|(file, owner, pattern, count, _)| {
                (
                    (
                        (*file).to_owned(),
                        (*owner).to_owned(),
                        (*pattern).to_owned(),
                    ),
                    *count,
                )
            })
            .collect();
        let shown: Vec<String> = found
            .iter()
            .map(|((file, owner, pattern), count)| format!("{file}\t{owner}\t{pattern}\t{count}"))
            .collect();
        assert!(
            found == expected,
            "a Git start, a raw helper's caller or a Git program name of the patch crate is not \
             in the table (or a row is gone); the inventory found:\n{}",
            shown.join("\n")
        );
    }

    /// The table's two starts outside the start API cannot run a hook, by the rule the listings
    /// use ([`able_to_run_a_hook`]); a change of either command (or of the rule) that made it
    /// event-capable fails here.
    #[test]
    fn the_starts_outside_the_listing_wrapper_cannot_run_a_hook() {
        assert!(!able_to_run_a_hook(&CHECK_IGNORE_ARGS), "check-ignore");
        assert!(
            !able_to_run_a_hook(&LISTING_CONFIG),
            "the configuration listing"
        );
    }

    /// The reader's own control: a planted start in a function of a scratch text is found under
    /// that function, one in a comment, a string or a test-only module is not.
    #[test]
    fn the_inventory_reads_starts_and_skips_comments_strings_and_tests() {
        let text = "fn planted(o: &O) {\n    let _ = std::process::Command::new(&o.git_program).spawn();\n}\n\
                    // Command::new in a comment\n\
                    fn quoted() { let _ = \"Command::new\"; let _ = r#\"x.spawn()\"#; let _ = '{'; }\n\
                    #[cfg(test)]\nmod tests {\n    fn t() { Command::new(\"git\").spawn(); }\n}\n\
                    #[cfg(all(test, unix))]\nfn u() { Command::new(\"git\"); }\n";
        let mut found = BTreeMap::new();
        inventory(&product(text, false), "plant.rs", &mut found);
        let shown: Vec<_> = found
            .iter()
            .map(|((_, owner, pattern), count)| format!("{owner} {pattern} {count}"))
            .collect();
        assert_eq!(
            shown,
            [
                "planted .spawn( 1",
                "planted Command::new 1",
                "planted git_program 1"
            ]
        );
    }

    /// Section 8: "no product path invokes `LIMITED_GIT_ROLE` yet". In the product code of every
    /// crate of the workspace (test-only items and comments left out), the role's name is used
    /// only where it is defined (`deep-diff-forge-core`'s `git.rs`) and where the role is served
    /// (`deep-diff-forge-cli`'s `limiter.rs`), and its spelling `__ddf-limited-git` is written
    /// only in its definition: no Runner starts DDF in that role. When lane PIDX's C3 adds the
    /// caller, Vesper's section 8 names the behavioural members that replace this pin; it is
    /// not to be deleted silently.
    #[test]
    fn no_product_path_starts_the_limited_git_role_yet() {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut uses = BTreeMap::new();
        let mut spelled = Vec::new();
        let mut names: Vec<_> = std::fs::read_dir(&crates)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        names.sort();
        for dir in names {
            let src = dir.join("src");
            if !src.is_dir() {
                continue;
            }
            let mut all = Vec::new();
            sources(&crates, &src, &mut all);
            for (name, source) in &all {
                let count = product(source, false).matches("LIMITED_GIT_ROLE").count();
                if count > 0 {
                    uses.insert(name.clone(), count);
                }
                if product(source, true).contains("__ddf-limited-git") {
                    spelled.push(name.clone());
                }
            }
        }
        let uses: Vec<String> = uses
            .iter()
            .map(|(name, count)| format!("{name} {count}"))
            .collect();
        assert_eq!(
            uses,
            [
                "deep-diff-forge-cli/src/limiter.rs 3",
                "deep-diff-forge-core/src/git.rs 1"
            ],
            "the limited-Git role's name in product code"
        );
        assert_eq!(
            spelled,
            ["deep-diff-forge-core/src/git.rs"],
            "the limited-Git role's spelling in product code"
        );
    }
}
