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
//! # Configuration trust
//!
//! A content filter (`filter.<name>.clean`, `smudge`, `process`) defined in the
//! repository's own configuration (`local` or `worktree` scope, with their
//! includes) is turned off, byte for byte by name: the repository chooses which
//! files a filter gets, and must not also choose the program. A filter from a
//! protected scope (`global`, `system`, `command`: `-c` and the caller's
//! `GIT_CONFIG_COUNT`/`KEY`/`VALUE`, which DDF's own entries are numbered after),
//! such as Git LFS, is the user's own and runs, so the capture is what the
//! repository would store. No scope can turn on fsmonitor, hooks, an external
//! diff, textconv or a transport: those are overridden on the command line,
//! which takes precedence over every file.

use crate::git_raw::{
    GitAcquireError, GitChange, GitChangeKind, GitChangeOrigin, GitPath, StructuredDiff,
};
use deep_diff_forge_core::DiffSuppression;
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
/// [`GitAcquireOptions::env`], else the inherited one, else none. DDF's entries are numbered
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
        .or_else(|| std::env::var_os("GIT_CONFIG_COUNT"));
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
) -> Result<Vec<(OsString, OsString)>, GitAcquireError> {
    let first = caller_config_count(options)?;
    let listing = Runner {
        options,
        cwd: root.to_path_buf(),
        deadline,
        config_env: Vec::new(),
    }
    .run(
        "git config",
        &[
            OsStr::new("config"),
            OsStr::new("--list"),
            OsStr::new("--includes"),
            OsStr::new("--show-scope"),
            OsStr::new("--null"),
            OsStr::new("--name-only"),
        ],
        &[0],
        1024 * 1024,
    )?;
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

/// The acquisition's deadline: now plus its time limit.
#[expect(
    clippy::disallowed_methods,
    reason = "the git-acquisition clock door: one deadline bounds every Git call of an acquisition"
)]
pub(crate) fn deadline_after(limit: std::time::Duration) -> std::time::Instant {
    std::time::Instant::now() + limit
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
        self.output_reading(command, args, ok_codes, budget, Some(input))
            .map(|done| done.stdout)
    }

    fn output(
        &self,
        command: &'static str,
        args: &[&OsStr],
        ok_codes: &[i32],
        budget: usize,
    ) -> Result<GitOutput, GitAcquireError> {
        self.output_reading(command, args, ok_codes, budget, None)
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
    /// of [`deep_diff_forge_core::git::ARGS`] and [`GLOBAL_ARGS`], the redirecting variables
    /// removed, then the options' and the call's own environment. Its standard streams are the
    /// caller's to set.
    #[expect(
        clippy::disallowed_methods,
        reason = "the git-acquisition door: patch acquisition spawns git only here, hardened by core::git"
    )]
    fn command(&self, args: &[&OsStr]) -> Command {
        let mut cmd = Command::new(&self.options.git_program);
        cmd.current_dir(&self.cwd)
            .args(deep_diff_forge_core::git::ARGS)
            .args(GLOBAL_ARGS)
            .args(args);
        for name in deep_diff_forge_core::git::ENV_REMOVED {
            cmd.env_remove(name);
        }
        cmd.envs(deep_diff_forge_core::git::ENV_SET.iter().copied());
        cmd.envs(self.options.env.iter().map(|(k, v)| (k, v)));
        cmd.envs(self.config_env.iter().map(|(k, v)| (k, v)));
        cmd
    }

    /// [`Self::run`], keeping the exit code and the first [`STDERR_CAP`] bytes of stderr for a
    /// caller that must judge them too.
    #[expect(
        clippy::disallowed_methods,
        reason = "the git-acquisition door: patch acquisition spawns git only here, hardened by core::git"
    )]
    fn output_reading(
        &self,
        command: &'static str,
        args: &[&OsStr],
        ok_codes: &[i32],
        budget: usize,
        input: Option<&Path>,
    ) -> Result<GitOutput, GitAcquireError> {
        // Git's standard input: nothing, or a file the caller wrote (a list of revisions).
        let stdin = match input {
            Some(path) => {
                Stdio::from(
                    std::fs::File::open(path).map_err(|e| GitAcquireError::Spawn {
                        command,
                        detail: e.to_string(),
                    })?,
                )
            }
            None => Stdio::null(),
        };
        let mut cmd = self.command(args);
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
    /// more than [`NESTED_DIRS`], the time limit, an entry that could not be read, or a `git
    /// check-ignore` that failed ([`acquire_within`], KI-309).
    NestedUnlooked,
}

/// The most entries [`look_inside`] looks at; a repository with more is refused.
pub const LOOK_ENTRIES: usize = 250_000;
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
/// # Errors
/// [`Indirection`], why the repository is refused.
pub fn look_inside(dirs: &RepositoryDirs, options: &GitAcquireOptions) -> Result<(), Indirection> {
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
) -> Result<(), Indirection> {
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
    let mut look = Look {
        left: entries,
        deepest: depth,
        deadline,
    };
    for dir in looked {
        look.dir(dir, 0)?;
    }
    if passed() {
        return Err(Indirection::Unlooked);
    }
    Ok(())
}

/// What is left of [`look_within`]'s bounds.
struct Look {
    left: usize,
    deepest: usize,
    deadline: std::time::Instant,
}

impl Look {
    fn dir(&mut self, dir: &Path, depth: usize) -> Result<(), Indirection> {
        if depth > self.deepest {
            return Err(Indirection::Unlooked);
        }
        for entry in std::fs::read_dir(dir).map_err(|_| Indirection::Unlooked)? {
            let entry = entry.map_err(|_| Indirection::Unlooked)?;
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
/// Which submodules: the index's gitlinks (mode 160000, at any stage), listed by one `git
/// ls-files --stage` of the whole index, run with the checked `GIT_DIR` and `GIT_WORK_TREE`
/// (a listing over 64 MiB is refused). A gitlink whose working-tree entry is a regular file or a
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
    let listing = Runner {
        options: &pinned,
        cwd: dirs.top.clone(),
        deadline,
        config_env: Vec::new(),
    }
    .run(
        "git ls-files",
        &[
            OsStr::new("ls-files"),
            OsStr::new("--stage"),
            OsStr::new("-z"),
        ],
        &[0],
        64 * 1024 * 1024,
    )?;
    let mut looked = vec![dirs.git_dir.clone(), dirs.common_dir.clone()];
    let passed = || deadline_after(std::time::Duration::ZERO) >= deadline;
    // each entry is `MODE ID STAGE\tPATH`
    for entry in listing.split(|byte| *byte == 0) {
        let Some(tab) = entry.iter().position(|byte| *byte == b'\t') else {
            continue;
        };
        let (head, path) = (&entry[..tab], &entry[tab + 1..]);
        // (any stage, as package C2b has it: each matching index record is resolved; the stages
        // of an unmerged gitlink name one `<path>/.git`, and a directory already walked is not
        // walked again)
        if !head.starts_with(b"160000 ") {
            continue;
        }
        // In this order, per gitlink (review of part two, Astra A3-M6 and C2P2-CL-M1, ruling 3
        // row 3): the deadline; `lstat` of `<path>/.git`; the Git directory it names; that
        // directory under a root before anything in it is opened; its `commondir`; that one
        // under a root; the walks. The only reads are the two of `exact_name`, each of a regular
        // file by `lstat` and at most `NAME_FILE_MOST` bytes (a FIFO at `commondir` held a read
        // with no end).
        if passed() {
            return Ok(Err(Indirection::Submodule));
        }
        let relative = path_from_bytes(path.to_vec());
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
        }
        let at = dirs.top.join(&relative);
        let dotgit = at.join(".git");
        let kind = match std::fs::symlink_metadata(&dotgit) {
            Ok(found) => found.file_type(),
            // (not checked out: Git reads nothing of it)
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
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
/// `check-ignore` fails, the read is refused as not looked at.
fn look_at_nested(
    runner: &Runner<'_>,
    top: &Path,
    git_dir: &Path,
    allowed: &dyn Fn(&Path) -> bool,
    most: usize,
) -> Result<Result<(), Indirection>, GitAcquireError> {
    let listing = runner.run(
        "git ls-files",
        &[
            OsStr::new("ls-files"),
            OsStr::new("--stage"),
            OsStr::new("-z"),
        ],
        &[0],
        64 * 1024 * 1024,
    )?;
    let mut gitlinks = std::collections::HashSet::new();
    let mut tracked = std::collections::HashSet::new();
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
    let Ok(mut ignore) = CheckIgnore::start(runner) else {
        return Ok(Err(Indirection::NestedUnlooked));
    };
    let mut queue = std::collections::VecDeque::from([Vec::new()]);
    let mut visited = 0_usize;
    while let Some(dir) = queue.pop_front() {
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
            children.push(child);
        }
        children.sort();
        for child in children {
            if gitlinks.contains(&child) {
                continue;
            }
            if tracked.contains(&child) {
                queue.push_back(child);
                continue;
            }
            match ignore.ignored(&child, runner.deadline) {
                Ok(true) => continue,
                Ok(false) => {}
                Err(why) => return Ok(Err(why)),
            }
            match nested_git_dir(&top.join(path_from_bytes(child.clone())), git_dir, allowed) {
                Ok(Nested::Plain) => queue.push_back(child),
                Ok(Nested::Repository) => {}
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

/// The most bytes of one field of a `check-ignore` answer (an ignore file's source, line number,
/// pattern, or the path asked): more refuses as not looked at.
const IGNORE_FIELD_MOST: usize = 64 * 1024;

impl CheckIgnore {
    #[expect(
        clippy::disallowed_methods,
        reason = "the git-acquisition door: the walk's one check-ignore, hardened by core::git, is reaped when it cannot be used"
    )]
    fn start(runner: &Runner<'_>) -> Result<Self, GitAcquireError> {
        let mut child = runner
            .command(&[
                OsStr::new("check-ignore"),
                OsStr::new("--no-index"),
                OsStr::new("--stdin"),
                OsStr::new("-z"),
                OsStr::new("-v"),
                OsStr::new("--non-matching"),
            ])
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

/// Whether this process may search the directory `dir`, as Git's `access(dir, X_OK)` asks of the
/// same user: the kernel is asked by an `lstat` of a name in it, which a missing search
/// permission refuses (EACCES) whatever grants it (mode bits, an ACL, the owner). Found or not
/// found: searchable; anything else: not known, so "no", and the walk enters the directory
/// (review of C2.10, R2 and ruling row 11: round 1 read the mode's `0o111` bits, which an ACL can
/// contradict).
fn searchable(dir: &Path) -> bool {
    match std::fs::symlink_metadata(dir.join(".ddf-search-probe")) {
        Ok(_) => true,
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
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
    let probe = Runner {
        options,
        cwd: repo.to_path_buf(),
        deadline,
        config_env: Vec::new(),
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
    acquire_at(path_from_bytes(top), selection, options, deadline, None)?.map_err(unlooked)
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
    checked_at(dirs, selection, options, None)?.map_err(unlooked)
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
    checked_at(dirs, selection, options, Some(allowed))
}

/// [`acquire_checked`] and [`acquire_within`]: `GIT_DIR` and `GIT_WORK_TREE` pinned.
fn checked_at(
    dirs: &RepositoryDirs,
    selection: &GitSelection,
    options: &GitAcquireOptions,
    allowed: Option<&dyn Fn(&Path) -> bool>,
) -> Result<Result<GitAcquisition, Indirection>, GitAcquireError> {
    untracked_only_with_the_working_tree(selection, options)?;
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
    acquire_at(
        dirs.top.clone(),
        selection,
        &pinned,
        deadline_after(options.time_limit),
        allowed.map(|allowed| (allowed, dirs.git_dir.as_path())),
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
/// [`acquire_within`] first.
fn acquire_at(
    root: PathBuf,
    selection: &GitSelection,
    options: &GitAcquireOptions,
    deadline: std::time::Instant,
    allowed: Option<Within<'_>>,
) -> Result<Result<GitAcquisition, Indirection>, GitAcquireError> {
    let runner = Runner {
        options,
        cwd: root.clone(),
        deadline,
        config_env: repository_filters_off(options, &root, deadline)?,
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
    let diff = read_binary_again(&runner, &diff, &selection_args);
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
fn read_binary_again(
    runner: &Runner<'_>,
    first: &StructuredDiff,
    selection: &[OsString],
) -> StructuredDiff {
    let mut read = first.clone();
    let mut labelled = first.clone();
    let (mut replaced, mut out_of_time) = (false, false);
    for at in 0..first.changes().len() {
        let change = read.changes()[at].clone();
        if !change.binary {
            continue;
        }
        let unread = (DiffSuppression::Unread, None);
        let (cause, out) =
            if let Some(Ok(cause)) = (!out_of_time).then(|| suppression(runner, &change)) {
                match second_reading(runner, &read, &change, selection) {
                    Ok(Some(out)) => (cause, Some(out)),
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
        read
    } else {
        labelled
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
/// `git check-attr` fails in any way but by the time limit (its 64 KiB output cap included).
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

    #[expect(
        clippy::disallowed_methods,
        reason = "door: a stub Git that hit ETXTBSY is retried after a short pause"
    )]
    fn pause_for_busy_stub() {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    /// A stand-in Git that ignores its arguments and prints exactly `bytes` bytes.
    fn printing(name: &str, bytes: usize) -> (Scratch, GitAcquireOptions) {
        stub(name, &format!("head -c {bytes} /dev/zero | tr '\\0' x\n"))
    }

    /// A stand-in Git that runs the shell `script` and ignores its arguments.
    fn stub(name: &str, script: &str) -> (Scratch, GitAcquireOptions) {
        let dir = Scratch::new(&format!("runner-{name}"));
        let stub = dir.join("git");
        std::fs::write(&stub, format!("#!/bin/sh\n{script}")).unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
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
        assert_eq!(look_within(&dirs, ample(), 7, 4), Ok(()), "(control)");
        assert_eq!(
            look_within(&dirs, ample(), 5, 4),
            Err(Indirection::Unlooked),
            "more entries than the look takes were passed"
        );
        assert_eq!(
            look_within(&dirs, ample(), 7, 1),
            Err(Indirection::Unlooked),
            "a directory deeper than the look goes was passed"
        );
        let spent = deadline_after(std::time::Duration::ZERO);
        let many = dirs.git_dir.join("objects/ab");
        for n in 0..2048 {
            std::fs::write(many.join(format!("{n:038x}")), "").unwrap();
        }
        assert_eq!(
            look_within(&dirs, spent, LOOK_ENTRIES, 4),
            Err(Indirection::Unlooked),
            "a look past its time was passed"
        );
        assert_eq!(look_within(&dirs, ample(), LOOK_ENTRIES, 4), Ok(()));
        drop(socket);
        let fifo = many.join("fifo");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .is_ok_and(|done| done.success())
        );
        assert_eq!(
            look_within(&dirs, ample(), LOOK_ENTRIES, 4),
            Err(Indirection::Link),
            "a FIFO deep in the objects was passed"
        );
        std::fs::remove_file(&fifo).unwrap();
        std::os::unix::fs::symlink("/", many.join("deep-link")).unwrap();
        assert_eq!(
            look_within(&dirs, ample(), LOOK_ENTRIES, 4),
            Err(Indirection::Link),
            "a link deep in the objects was passed"
        );
        std::fs::remove_file(many.join("deep-link")).unwrap();
        std::fs::create_dir(dirs.git_dir.join("reftable")).unwrap();
        assert_eq!(
            look_within(&dirs, ample(), LOOK_ENTRIES, 4),
            Ok(()),
            "an empty directory named reftable was taken for the ref storage"
        );
        std::fs::write(dirs.git_dir.join("reftable/tables.list"), "").unwrap();
        assert_eq!(
            look_within(&dirs, ample(), LOOK_ENTRIES, 4),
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
            look_within(&dirs, ample(), LOOK_ENTRIES, 4),
            Ok(()),
            "(control)"
        );
        assert_eq!(
            look_within(&dirs, spent, LOOK_ENTRIES, 4),
            Err(Indirection::Unlooked),
            "a small look past its deadline was passed"
        );
        std::os::unix::fs::symlink("/", dirs.git_dir.join("hooks")).unwrap();
        assert_eq!(
            look_within(&dirs, ample(), LOOK_ENTRIES, 4),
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
        };
        // A sibling test that forks while the stub is still open for writing can make the
        // first exec fail with ETXTBSY; retry that harness race (see tests/git_acquire.rs).
        let mut kept = runner.run("stub", &[], &[0], 100);
        for _ in 0..100 {
            match &kept {
                Err(GitAcquireError::Spawn { detail, .. }) if detail.contains("os error 26") => {
                    pause_for_busy_stub();
                    kept = runner.run("stub", &[], &[0], 100);
                }
                _ => break,
            }
        }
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
        };
        let mut failed = runner.run("stub", &[], &[0], 100);
        for _ in 0..100 {
            match &failed {
                Err(GitAcquireError::Spawn { detail, .. }) if detail.contains("os error 26") => {
                    pause_for_busy_stub();
                    failed = runner.run("stub", &[], &[0], 100);
                }
                _ => break,
            }
        }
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
            };
            let mut seen = runner.run("stub", &[], &[0], 100);
            for _ in 0..100 {
                match &seen {
                    Err(GitAcquireError::Spawn { detail, .. })
                        if detail.contains("os error 26") =>
                    {
                        pause_for_busy_stub();
                        seen = runner.run("stub", &[], &[0], 100);
                    }
                    _ => break,
                }
            }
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
