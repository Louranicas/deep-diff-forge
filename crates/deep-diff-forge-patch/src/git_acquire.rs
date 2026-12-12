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
//! is set on every call, so the machine's system-wide attributes file cannot change a capture.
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

/// Kernel confinement policy for Git acquisition subprocesses (H-04).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitConfinement {
    /// Run Git directly without bubblewrap confinement.
    Off,
    /// Use bubblewrap confinement when `bwrap_program` is available and functional;
    /// otherwise fall back to direct Git with pinned repository environment and private index.
    BestEffort,
    /// Require bubblewrap confinement; fail closed with
    /// [`GitAcquireError::ConfinementUnavailable`] if `bwrap_program` is missing, invalid, or
    /// unavailable on this host.
    Required,
}

impl GitConfinement {
    /// Parse an explicit `DDF_CONFINED_GIT` environment value, failing closed on any unknown or
    /// malformed value (never silently degrading to `BestEffort`).
    ///
    /// # Errors
    /// Returns [`GitAcquireError::ConfinementUnavailable`] for any value other than `"1"`,
    /// `"required"`, `"true"`, `"0"`, `"off"`, `"false"`, `"best_effort"`, or `"best-effort"`.
    pub fn parse_env_value(value: &OsStr) -> Result<Self, GitAcquireError> {
        match value.to_str() {
            Some("1" | "required" | "true") => Ok(Self::Required),
            Some("0" | "off" | "false") => Ok(Self::Off),
            Some("best_effort" | "best-effort") => Ok(Self::BestEffort),
            _ => Err(GitAcquireError::ConfinementUnavailable {
                detail: "invalid DDF_CONFINED_GIT value; expected 1/required/true, 0/off/false, or best_effort".to_owned(),
            }),
        }
    }

    /// Read `DDF_CONFINED_GIT` from the process environment, defaulting to [`Self::BestEffort`]
    /// only when unset and failing closed on any invalid value.
    ///
    /// # Errors
    /// Returns [`GitAcquireError::ConfinementUnavailable`] if `DDF_CONFINED_GIT` is set to an
    /// unrecognized value.
    #[expect(
        clippy::disallowed_methods,
        reason = "the Git-confinement door: reads operator DDF_CONFINED_GIT policy with fail-closed parsing"
    )]
    pub fn from_env() -> Result<Self, GitAcquireError> {
        match std::env::var_os("DDF_CONFINED_GIT") {
            None => Ok(Self::BestEffort),
            Some(value) => Self::parse_env_value(&value),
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
    /// Kernel confinement mode for Git subprocesses (H-04).
    pub confinement: GitConfinement,
    /// Path to the `bwrap` (bubblewrap) executable used when confinement is active.
    pub bwrap_program: OsString,
    /// Additional verified canonical paths to bind read-only inside `bwrap` (e.g., approved
    /// submodule Git directories discovered by [`look_at_submodules_collecting`]).
    pub extra_ro_binds: Vec<PathBuf>,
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
            confinement: GitConfinement::BestEffort,
            bwrap_program: OsString::from("/usr/bin/bwrap"),
            extra_ro_binds: Vec::new(),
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

/// Upper bound on retained Git standard-error text.
const STDERR_CAP: u64 = 8 * 1024;

/// Upper bound on bytes copied into the ephemeral private index runtime (`index` + `sharedindex.*`).
const MAX_PRIVATE_INDEX_BYTES: usize = 128 * 1024 * 1024;

/// Upper bound on bytes copied into an immutable repository configuration snapshot (`snap-config`
/// and `snap-config.worktree`).
const MAX_CONFIG_SNAPSHOT_BYTES: usize = 4 * 1024 * 1024;

/// Upper bound on bytes copied from `<git_dir>/HEAD` into a split-index shadow directory.
const MAX_HEAD_SNAPSHOT_BYTES: usize = 64 * 1024;

#[cfg(all(
    target_os = "linux",
    any(
        target_arch = "aarch64",
        target_arch = "arm",
        target_arch = "powerpc",
        target_arch = "powerpc64"
    )
))]
// O_NOFOLLOW (0o100_000) | O_NONBLOCK (0o4000)
const O_NOFOLLOW_NONBLOCK: Option<i32> = Some(0o104_000);

#[cfg(all(
    target_os = "linux",
    any(
        target_arch = "x86_64",
        target_arch = "x86",
        target_arch = "riscv64",
        target_arch = "riscv32",
        target_arch = "s390x",
        target_arch = "loongarch64"
    )
))]
// O_NOFOLLOW (0o400_000) | O_NONBLOCK (0o4000)
const O_NOFOLLOW_NONBLOCK: Option<i32> = Some(0o404_000);

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
// O_NOFOLLOW (0x0100) | O_NONBLOCK (0x0004)
const O_NOFOLLOW_NONBLOCK: Option<i32> = Some(0x0104);

#[cfg(all(
    unix,
    not(any(
        all(
            target_os = "linux",
            any(
                target_arch = "aarch64",
                target_arch = "arm",
                target_arch = "powerpc",
                target_arch = "powerpc64",
                target_arch = "x86_64",
                target_arch = "x86",
                target_arch = "riscv64",
                target_arch = "riscv32",
                target_arch = "s390x",
                target_arch = "loongarch64"
            )
        ),
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))
))]
const O_NOFOLLOW_NONBLOCK: Option<i32> = None;

static PRIVATE_RUNTIME_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Owner-private (`0o700`) RAII temporary directory holding ephemeral private index copies and
/// immutable configuration snapshots for one Git acquisition (M-04, H-04).
struct PrivateGitRuntime {
    dir: PathBuf,
    index_file: PathBuf,
    source_index_mtime: Option<std::time::SystemTime>,
    has_split_index: bool,
    shadow_git_dir: Option<PathBuf>,
    snap_config: Option<PathBuf>,
    snap_worktree_config: Option<PathBuf>,
}

/// Maximum recursion depth when snapshotting `[include]` / `[includeIf]` chains inside a
/// repository's Git configuration (H-04).
const MAX_CONFIG_INCLUDE_DEPTH: usize = 8;

/// Maximum number of included repository config files snapshotted per acquisition (H-04).
const MAX_CONFIG_INCLUDE_FILES: usize = 64;

/// Lexically normalize `.` and `..` components without touching the filesystem.
fn normalize_lexical_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Whether `path` is a forbidden broad root or kernel pseudo-filesystem path that must never be
/// mounted as a `--ro-bind` in `bwrap` (`R2-B1`, `R3-2`). Normalizes lexical `..` first so paths
/// like `/usr/..` or `/usr/../proc` are rejected fail-closed.
fn is_forbidden_bwrap_ro_bind(path: &Path) -> bool {
    if !path.is_absolute() {
        return true;
    }
    let norm = normalize_lexical_path(path);
    norm == Path::new("/")
        || norm == Path::new("/proc")
        || norm.starts_with("/proc/")
        || norm == Path::new("/dev")
        || norm.starts_with("/dev/")
        || norm == Path::new("/sys")
        || norm.starts_with("/sys/")
        || norm == Path::new("/run")
        || norm.starts_with("/run/")
}

/// Fail closed if any discovered repository directory resolves to `/` or a kernel pseudo-fs
/// (`/proc`, `/dev`, `/sys`, `/run`) (`R3-2`).
fn validate_confinement_dirs(dirs: &RepositoryDirs) -> Result<(), GitAcquireError> {
    if is_forbidden_bwrap_ro_bind(&dirs.top)
        || is_forbidden_bwrap_ro_bind(&dirs.git_dir)
        || is_forbidden_bwrap_ro_bind(&dirs.common_dir)
    {
        return Err(GitAcquireError::FileRefused {
            side: "repository",
            detail: "repository directory resolves to a forbidden root or kernel pseudo-filesystem"
                .to_owned(),
        });
    }
    Ok(())
}

/// Walk upward from canonical `repo` to locate the nearest ancestor (including `repo` itself)
/// holding a `.git` entry (checked via `symlink_metadata`).
fn nearest_dotgit_ancestor(canon_repo: &Path) -> Option<PathBuf> {
    let mut cur = canon_repo;
    loop {
        if std::fs::symlink_metadata(cur.join(".git")).is_ok() {
            return Some(cur.to_path_buf());
        }
        match cur.parent() {
            Some(parent) if parent != cur => cur = parent,
            _ => return None,
        }
    }
}

/// Whether `options.env` explicitly overrides `GIT_DIR` or `GIT_WORK_TREE` for the child Git
/// process. Ambient process environment variables are intentionally ignored so a hook/rebase
/// caller's `GIT_DIR` cannot disable `core.worktree` hijack checks when Git itself does not
/// receive them.
fn has_explicit_git_dir_or_work_tree(options: &GitAcquireOptions) -> bool {
    options
        .env
        .iter()
        .any(|(k, _)| k == OsStr::new("GIT_DIR") || k == OsStr::new("GIT_WORK_TREE"))
}

/// Whether `target` (lexically or after canonicalizing its deepest existing ancestor) lies inside
/// the repository (`dirs.top`, `dirs.common_dir`, or `dirs.git_dir`).
fn path_is_inside_repo(target: &Path, dirs: &RepositoryDirs) -> bool {
    let norm = normalize_lexical_path(target);
    let inside = |p: &Path| {
        p.starts_with(&dirs.top) || p.starts_with(&dirs.common_dir) || p.starts_with(&dirs.git_dir)
    };
    if inside(&norm) {
        return true;
    }
    if let Ok(canon) = std::fs::canonicalize(&norm)
        && inside(&canon)
    {
        return true;
    }
    let mut cur = norm.as_path();
    while let Some(parent) = cur.parent() {
        if let Ok(canon) = std::fs::canonicalize(parent) {
            return inside(&canon);
        }
        if parent == cur {
            break;
        }
        cur = parent;
    }
    false
}

/// Classification of a repository config `[include]` / `[includeIf]` target relative to the
/// mounted repository roots (`dirs.top`, `dirs.common_dir`, `dirs.git_dir`) and any caller-approved
/// `extra_ro_binds` (`R2-B1`, `e2e-verifier B1`).
enum IncludeTargetKind {
    /// Target resolves cleanly inside an approved mount root with no symlink escaping outside.
    InsideMounts(PathBuf),
    /// Target is strictly outside all approved mount roots (never mounted under `bwrap`).
    OutsideMounts,
}

fn classify_include_target(
    target: &Path,
    dirs: &RepositoryDirs,
    extra_ro_binds: &[PathBuf],
) -> Result<IncludeTargetKind, GitAcquireError> {
    use std::path::Component;
    let inside_roots = |p: &Path| {
        p.starts_with(&dirs.top)
            || p.starts_with(&dirs.common_dir)
            || p.starts_with(&dirs.git_dir)
            || extra_ro_binds.iter().any(|b| p.starts_with(b))
    };

    // Walk uncollapsed path components one by one with `symlink_metadata` so neither a dangling
    // intermediate symlink (`../linkdir/secret.cfg`) nor a `..` collapse across a symlink
    // (`../sublink/../other.cfg`) can bypass symlink refusal (`R3-3`).
    let mut cur = PathBuf::new();
    let mut seen_missing = false;
    for comp in target.components() {
        match comp {
            Component::Prefix(p) => cur.push(p.as_os_str()),
            Component::RootDir => cur.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if seen_missing {
                    // Fail closed unconditionally whenever `..` follows a non-existent path
                    // component (defeating `/nonexistent/../<top>/linkdir/x` symlink-check bypass;
                    // POSIX `open(2)` returns `ENOENT` on such paths anyway).
                    return Err(GitAcquireError::FileRefused {
                        side: "repository",
                        detail: "Git config [include] traverses `..` across a non-existent path"
                            .to_owned(),
                    });
                }
                let _ = cur.pop();
            }
            Component::Normal(seg) => {
                cur.push(seg);
                if seen_missing {
                    continue;
                }
                match std::fs::symlink_metadata(&cur) {
                    Ok(meta) if meta.file_type().is_symlink() => {
                        if inside_roots(&cur) || cur.parent().is_some_and(inside_roots) {
                            return Err(GitAcquireError::FileRefused {
                                side: "repository",
                                detail: "Git config [include] traverses a symlink inside mounted repository roots"
                                    .to_owned(),
                            });
                        }
                        match std::fs::canonicalize(&cur) {
                            Ok(resolved) => cur = resolved,
                            Err(_) => seen_missing = true,
                        }
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        seen_missing = true;
                    }
                    Err(_) => {
                        if inside_roots(&cur) || cur.parent().is_some_and(inside_roots) {
                            return Err(GitAcquireError::FileRefused {
                                side: "repository",
                                detail: "Git config [include] component could not be verified inside mounted roots"
                                    .to_owned(),
                            });
                        }
                        seen_missing = true;
                    }
                }
            }
        }
    }

    if inside_roots(&cur) {
        if is_forbidden_bwrap_ro_bind(&cur) {
            return Err(GitAcquireError::FileRefused {
                side: "repository",
                detail:
                    "Git config [include] resolves to a forbidden root or kernel pseudo-filesystem"
                        .to_owned(),
            });
        }
        Ok(IncludeTargetKind::InsideMounts(cur))
    } else {
        let lex_norm = normalize_lexical_path(target);
        if inside_roots(&lex_norm) {
            return Err(GitAcquireError::FileRefused {
                side: "repository",
                detail: "Git config [include] traverses a symlink outside mounted repository roots"
                    .to_owned(),
            });
        }
        Ok(IncludeTargetKind::OutsideMounts)
    }
}

fn trim_git_ascii_ws_start(bytes: &[u8]) -> &[u8] {
    bytes
        .iter()
        .position(|b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c))
        .map_or(&bytes[0..0], |i| &bytes[i..])
}

fn trim_git_ascii_ws(bytes: &[u8]) -> &[u8] {
    let start = trim_git_ascii_ws_start(bytes);
    start
        .iter()
        .rposition(|b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c))
        .map_or(&start[0..0], |i| &start[..=i])
}

/// Scan all `[section]` / `[section "subsection"]` headers on a raw Git config line byte slice
/// (matching Git's byte-by-byte `config.c` scanner before UTF-8 validation so non-UTF-8 comments
/// or subsections on an `[include]` / `[includeIf]` header can never bypass snapshotting; `R3-1`),
/// returning `(header_count, any_include, final_is_include, remainder_after_last_header)`.
fn scan_config_section_headers(line: &[u8]) -> Result<(usize, bool, bool, &[u8]), GitAcquireError> {
    let mut rest = trim_git_ascii_ws_start(line);
    let mut count = 0usize;
    let mut any_include = false;
    let mut last_include = false;
    while rest.starts_with(b"[") {
        let after_open = &rest[1..];
        let mut in_quotes = false;
        let mut escaped = false;
        let mut close_idx = None;
        for (idx, &b) in after_open.iter().enumerate() {
            if escaped {
                escaped = false;
                continue;
            }
            if b == b'\\' && in_quotes {
                escaped = true;
                continue;
            }
            if b == b'"' {
                in_quotes = !in_quotes;
                continue;
            }
            if b == b']' && !in_quotes {
                close_idx = Some(idx);
                break;
            }
        }
        let Some(close) = close_idx else {
            return Err(GitAcquireError::FileRefused {
                side: "repository",
                detail: "unterminated section header in Git config".to_owned(),
            });
        };
        let header = trim_git_ascii_ws(&after_open[..close]);
        let section_name = header
            .split(|&b| matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c | b'"' | b'.'))
            .next()
            .unwrap_or(&[]);
        let is_inc = section_name.eq_ignore_ascii_case(b"include")
            || section_name.eq_ignore_ascii_case(b"includeif");
        count += 1;
        any_include |= is_inc;
        last_include = is_inc;
        rest = trim_git_ascii_ws_start(&after_open[close + 1..]);
    }
    Ok((count, any_include, last_include, rest))
}

/// Parse a Git config key/value assignment inside an `[include]` / `[includeIf]` section.
/// Rejects line continuations, embedded `[section]` headers, multiple `=` assignments, or
/// unparseable escape/quote syntax so an attacker cannot smuggle an unrewritten `[include] path`
/// past the snapshotter (`R2-B2`).
fn parse_include_path_assignment(line: &str) -> Result<Option<String>, GitAcquireError> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
        return Ok(None);
    }
    if trimmed.ends_with('\\') {
        return Err(GitAcquireError::FileRefused {
            side: "repository",
            detail: "unsupported multiline continuation inside Git [include] section".to_owned(),
        });
    }
    let Some((raw_key, raw_val)) = trimmed.split_once('=') else {
        return Err(GitAcquireError::FileRefused {
            side: "repository",
            detail: "unsupported bare directive inside Git [include] section".to_owned(),
        });
    };
    if !raw_key.trim().eq_ignore_ascii_case("path") {
        return Err(GitAcquireError::FileRefused {
            side: "repository",
            detail: "unsupported key inside Git [include] section".to_owned(),
        });
    }
    let mut out = String::new();
    let mut in_quotes = false;
    let mut escaped = false;
    let mut trailing_ws = 0usize;
    for ch in raw_val.trim_start().chars() {
        if escaped {
            match ch {
                '\\' | '"' => out.push(ch),
                'n' => out.push('\n'),
                't' => out.push('\t'),
                _ => {
                    return Err(GitAcquireError::FileRefused {
                        side: "repository",
                        detail: "unsupported escape sequence in Git [include] path".to_owned(),
                    });
                }
            }
            escaped = false;
            trailing_ws = 0;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
            trailing_ws = 0;
            continue;
        }
        if !in_quotes && (ch == '#' || ch == ';') {
            break;
        }
        if !in_quotes && (ch == '[' || ch == '=') {
            return Err(GitAcquireError::FileRefused {
                side: "repository",
                detail: "unexpected syntax inside Git [include] path line".to_owned(),
            });
        }
        if !in_quotes && ch.is_ascii_whitespace() {
            out.push(ch);
            trailing_ws += ch.len_utf8();
        } else {
            out.push(ch);
            trailing_ws = 0;
        }
    }
    if in_quotes || escaped {
        return Err(GitAcquireError::FileRefused {
            side: "repository",
            detail: "unterminated quote or escape in Git [include] path".to_owned(),
        });
    }
    if trailing_ws > 0 {
        out.truncate(out.len().saturating_sub(trailing_ws));
    }
    Ok(Some(out))
}

#[expect(
    clippy::disallowed_methods,
    reason = "the home-expansion door: resolves `~/` in repo-local [include] paths against HOME so repo-scoped HOME cannot bypass snapshotting"
)]
fn resolve_include_home(options: &GitAcquireOptions) -> Option<PathBuf> {
    options
        .env
        .iter()
        .rev()
        .find(|(k, _)| k == OsStr::new("HOME"))
        .map(|(_, v)| v.clone())
        .or_else(|| std::env::var_os("HOME"))
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Format an absolute private snapshot path safely as a Git config double-quoted string.
fn quote_git_config_path(path: &Path) -> Result<String, GitAcquireError> {
    let text = path.to_str().ok_or_else(|| GitAcquireError::FileRefused {
        side: "private runtime",
        detail: "non-UTF-8 private config snapshot path".to_owned(),
    })?;
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    for ch in text.chars() {
        match ch {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '\n' | '\r' | '\0' => {
                return Err(GitAcquireError::FileRefused {
                    side: "private runtime",
                    detail: "control character in private config snapshot path".to_owned(),
                });
            }
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    Ok(quoted)
}

fn resolve_include_path(
    raw: &str,
    source_dir: &Path,
    options: &GitAcquireOptions,
) -> Result<PathBuf, GitAcquireError> {
    if let Some(relative) = raw.strip_prefix("~/") {
        let home = resolve_include_home(options).ok_or_else(|| GitAcquireError::FileRefused {
            side: "repository",
            detail: "cannot resolve `~/` in Git [include] path without HOME".to_owned(),
        })?;
        return Ok(home.join(relative));
    }
    // Path::join replaces the base when the supplied path is absolute.
    Ok(source_dir.join(raw))
}

/// Recursively snapshot a repository Git config file into `out_path` and rewrite every `[include]`
/// / `[includeIf]` `path = ...` entry to point at an immutable snapshot inside `private_dir`
/// (defeating host `rename(2)` config-swap TOCTOU on included files, UTF-8 BOM smuggling,
/// multi-header smuggling, repo-scoped `~/`, and working-tree symlink escapes; H-04, R2-B1, R2-B2).
fn snapshot_and_rewrite_config(
    source: &Path,
    dirs: &RepositoryDirs,
    options: &GitAcquireOptions,
    private_dir: &Path,
    counter: &mut usize,
    depth: usize,
    out_path: &Path,
) -> Result<bool, GitAcquireError> {
    if depth > MAX_CONFIG_INCLUDE_DEPTH {
        return Err(GitAcquireError::FileRefused {
            side: "repository",
            detail: "Git config [include] nesting depth exceeds limit".to_owned(),
        });
    }
    let Some(raw_bytes) = read_regular_nofollow_bounded(source, MAX_CONFIG_SNAPSHOT_BYTES)? else {
        return Ok(false);
    };
    // Strip leading UTF-8 BOM (`\xef\xbb\xbf`) just as Git's `config.c` does (`R2-B2`).
    let bytes = raw_bytes
        .strip_prefix(&[0xEF, 0xBB, 0xBF])
        .unwrap_or(&raw_bytes);
    let source_dir = source.parent().unwrap_or(&dirs.common_dir);
    let mut rewritten = Vec::with_capacity(bytes.len());
    let mut in_include = false;

    for raw_line in bytes.split_inclusive(|&b| b == b'\n') {
        let stripped = raw_line
            .strip_suffix(b"\n")
            .unwrap_or(raw_line)
            .strip_suffix(b"\r")
            .unwrap_or_else(|| raw_line.strip_suffix(b"\n").unwrap_or(raw_line));
        // Scan section headers at the byte level BEFORE UTF-8 decoding so non-UTF-8 bytes in
        // `[include] # <0xff>`, `[core][include] # <0xff>`, or `[includeIf "gitdir:<0xff>"]`
        // cannot bypass snapshotting or multi-header refusal while still allowing `[filter "<0xff>"]`
        // to reach filter-census UTF-8 refusal (`R3-1`).
        let trimmed_bytes = trim_git_ascii_ws_start(stripped);
        let (header_prefix_bytes, body_bytes) = if trimmed_bytes.starts_with(b"[") {
            let (hdr_count, any_inc, last_inc, rest_bytes) =
                scan_config_section_headers(trimmed_bytes)?;
            if hdr_count > 1 && any_inc {
                return Err(GitAcquireError::FileRefused {
                    side: "repository",
                    detail: "multiple section headers with [include] on one line are refused"
                        .to_owned(),
                });
            }
            in_include = last_inc;
            if any_inc && std::str::from_utf8(stripped).is_err() {
                return Err(GitAcquireError::FileRefused {
                    side: "repository",
                    detail: "non-UTF-8 byte on Git [include] section header line".to_owned(),
                });
            }
            let prefix_len = stripped.len().saturating_sub(rest_bytes.len());
            (&stripped[..prefix_len], rest_bytes)
        } else {
            (&stripped[..0], stripped)
        };

        if !in_include {
            rewritten.extend_from_slice(raw_line);
            continue;
        }
        let Ok(body) = std::str::from_utf8(body_bytes) else {
            return Err(GitAcquireError::FileRefused {
                side: "repository",
                detail: "non-UTF-8 line inside Git [include] section".to_owned(),
            });
        };
        if let Some(inc_raw) = parse_include_path_assignment(body)?
            && !inc_raw.is_empty()
        {
            let resolved = resolve_include_path(&inc_raw, source_dir, options)?;
            if *counter >= MAX_CONFIG_INCLUDE_FILES {
                return Err(GitAcquireError::FileRefused {
                    side: "repository",
                    detail: "Git config [include] file count exceeds limit".to_owned(),
                });
            }
            let inc_dest = private_dir.join(format!("snap-inc-{}", *counter));
            *counter += 1;
            match classify_include_target(&resolved, dirs, &options.extra_ro_binds)? {
                IncludeTargetKind::InsideMounts(clean_target) => {
                    let existed = snapshot_and_rewrite_config(
                        &clean_target,
                        dirs,
                        options,
                        private_dir,
                        counter,
                        depth + 1,
                        &inc_dest,
                    )?;
                    if !existed {
                        write_private_file(&inc_dest, b"")?;
                    }
                }
                IncludeTargetKind::OutsideMounts => {
                    // Outside mounted roots: rewrite to an empty immutable file so no outside path
                    // can ever be materialized or raced inside `bwrap`.
                    write_private_file(&inc_dest, b"")?;
                }
            }
            if !header_prefix_bytes.is_empty() {
                rewritten.extend_from_slice(header_prefix_bytes);
                rewritten.push(b'\n');
            }
            let quoted = quote_git_config_path(&inc_dest)?;
            rewritten.extend_from_slice(format!("\tpath = {quoted}\n").as_bytes());
            continue;
        }
        rewritten.extend_from_slice(raw_line);
    }

    write_private_file(out_path, &rewritten)?;
    Ok(true)
}

impl PrivateGitRuntime {
    /// Create a fresh owner-private (`0o700` on Unix) temporary directory outside `dirs` (so
    /// `TMPDIR` pointing inside a working tree can never pollute `capture_untracked`), removed
    /// automatically on drop.
    #[expect(
        clippy::disallowed_methods,
        reason = "the private-git-runtime door: RAII owner-private 0700 directory for ephemeral index and config snapshots"
    )]
    fn create_outside(dirs: Option<&RepositoryDirs>) -> Result<Self, GitAcquireError> {
        let fallback = PathBuf::from("/tmp");
        let base = std::env::var_os("TMPDIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .filter(|candidate| match dirs {
                Some(d) => !path_is_inside_repo(candidate, d),
                None => true,
            })
            .unwrap_or(fallback);
        let pid = std::process::id();
        for _ in 0..64 {
            let seq = PRIVATE_RUNTIME_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let candidate = base.join(format!("ddf-git-priv-{pid}-{seq}"));
            let created = create_private_dir(&candidate);
            match created {
                Ok(()) => {
                    let dir = std::fs::canonicalize(&candidate).unwrap_or(candidate);
                    let index_file = dir.join("index");
                    return Ok(Self {
                        dir,
                        index_file,
                        source_index_mtime: None,
                        has_split_index: false,
                        shadow_git_dir: None,
                        snap_config: None,
                        snap_worktree_config: None,
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => {
                    return Err(GitAcquireError::FileUnreadable {
                        side: "private runtime",
                        detail: format!("cannot create {}: {e}", candidate.display()),
                    });
                }
            }
        }
        Err(GitAcquireError::FileUnreadable {
            side: "private runtime",
            detail: "exhausted unique private runtime directory names".to_owned(),
        })
    }

    #[cfg(test)]
    fn create() -> Result<Self, GitAcquireError> {
        Self::create_outside(None)
    }

    /// Snapshot `<common_dir>/config`, `<git_dir>/config.worktree`, and any `[include]` /
    /// `[includeIf]` targets via `O_NOFOLLOW` bounded reads so filter census and subsequent Git
    /// commands see one immutable snapshot tree (H-04).
    fn snapshot_configs(
        &mut self,
        dirs: &RepositoryDirs,
        options: &GitAcquireOptions,
    ) -> Result<(), GitAcquireError> {
        let mut inc_counter = 0usize;
        let common_cfg = dirs.common_dir.join("config");
        let dest = self.dir.join("snap-config");
        if snapshot_and_rewrite_config(
            &common_cfg,
            dirs,
            options,
            &self.dir,
            &mut inc_counter,
            0,
            &dest,
        )? {
            self.snap_config = Some(dest);
        }
        let worktree_cfg = dirs.git_dir.join("config.worktree");
        let wt_dest = self.dir.join("snap-config.worktree");
        if snapshot_and_rewrite_config(
            &worktree_cfg,
            dirs,
            options,
            &self.dir,
            &mut inc_counter,
            0,
            &wt_dest,
        )? {
            self.snap_worktree_config = Some(wt_dest);
        }
        Ok(())
    }

    /// Copy `<git_dir>/index` (and any `sharedindex.<40-or-64-hex>` base files for split-index
    /// repositories) into the private directory via `O_NOFOLLOW` bounded reads, failing closed if
    /// any `sharedindex.*` entry is a symlink, FIFO, or non-regular file.
    fn prepare_private_index(&mut self, dirs: &RepositoryDirs) -> Result<(), GitAcquireError> {
        let mut remaining = MAX_PRIVATE_INDEX_BYTES;
        let source_index = dirs.git_dir.join("index");
        let Some(index_snap) = read_regular_nofollow_bounded_with_mtime(&source_index, remaining)?
        else {
            return Ok(());
        };
        remaining = remaining.saturating_sub(index_snap.bytes.len());
        write_private_file_with_mtime(&self.index_file, &index_snap.bytes, index_snap.mtime)?;
        self.source_index_mtime = index_snap.mtime;

        let entries =
            std::fs::read_dir(&dirs.git_dir).map_err(|e| GitAcquireError::FileUnreadable {
                side: "repository",
                detail: format!("{}: {e}", dirs.git_dir.display()),
            })?;
        for entry in entries {
            let entry = entry.map_err(|e| GitAcquireError::FileUnreadable {
                side: "repository",
                detail: format!("{}: {e}", dirs.git_dir.display()),
            })?;
            let file_name = entry.file_name();
            if !is_shared_index_name(&file_name) {
                continue;
            }
            let kind = entry
                .file_type()
                .map_err(|e| GitAcquireError::FileUnreadable {
                    side: "repository",
                    detail: format!("{}: {e}", entry.path().display()),
                })?;
            if !kind.is_file() {
                return Err(GitAcquireError::FileRefused {
                    side: "repository",
                    detail: format!("{} is not a regular file", entry.path().display()),
                });
            }
            if let Some(shared_bytes) = read_regular_nofollow_bounded(&entry.path(), remaining)? {
                remaining = remaining.saturating_sub(shared_bytes.len());
                write_private_file(&self.dir.join(&file_name), &shared_bytes)?;
                let shadow_dir = if let Some(existing) = self.shadow_git_dir.as_ref() {
                    existing.clone()
                } else {
                    let created = self.dir.join("shadow-gitdir");
                    create_private_dir(&created).map_err(|e| GitAcquireError::FileUnreadable {
                        side: "private runtime",
                        detail: format!("cannot create {}: {e}", created.display()),
                    })?;
                    self.shadow_git_dir = Some(created.clone());
                    created
                };
                write_private_file(&shadow_dir.join(&file_name), &shared_bytes)?;
                self.has_split_index = true;
            }
        }
        if let Some(shadow_dir) = &self.shadow_git_dir {
            let head_bytes =
                read_regular_nofollow_bounded(&dirs.git_dir.join("HEAD"), MAX_HEAD_SNAPSHOT_BYTES)?
                    .unwrap_or_else(|| b"ref: refs/heads/main\n".to_vec());
            write_private_file(&shadow_dir.join("HEAD"), &head_bytes)?;
            let mut commondir_bytes = path_to_bytes(&dirs.common_dir);
            commondir_bytes.push(b'\n');
            write_private_file(&shadow_dir.join("commondir"), &commondir_bytes)?;
        }
        Ok(())
    }
}

impl Drop for PrivateGitRuntime {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn create_private_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
        std::fs::DirBuilder::new().mode(0o700).create(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir(path)
    }
}

#[cfg(unix)]
fn path_to_bytes(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt as _;
    path.as_os_str().as_bytes().to_vec()
}

#[cfg(not(unix))]
fn path_to_bytes(path: &Path) -> Vec<u8> {
    path.to_string_lossy().into_owned().into_bytes()
}

/// Whether `name` is a Git split-index base filename (`sharedindex.<40-or-64-lowercase-hex>`).
fn is_shared_index_name(name: &OsStr) -> bool {
    let Some(text) = name.to_str() else {
        return false;
    };
    let Some(hex) = text.strip_prefix("sharedindex.") else {
        return false;
    };
    matches!(hex.len(), 40 | 64)
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

struct FileSnapshot {
    bytes: Vec<u8>,
    mtime: Option<std::time::SystemTime>,
}

/// Read a regular, non-symlink file via `O_NOFOLLOW` (on Unix) up to `max_bytes`.
/// Returns `Ok(None)` when the path does not exist.
fn read_regular_nofollow_bounded(
    path: &Path,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, GitAcquireError> {
    Ok(read_regular_nofollow_bounded_with_mtime(path, max_bytes)?.map(|snap| snap.bytes))
}

/// Read a regular non-symlink `.git` pointer file (`gitdir: <target>`) using `O_NOFOLLOW |
/// O_NONBLOCK` and a 4 KiB cap so a swapped FIFO or symlink can never block or escape (N4).
#[must_use]
pub fn read_gitdir_pointer(dotgit: &Path) -> Option<String> {
    let bytes = read_regular_nofollow_bounded(dotgit, 4096).ok()??;
    let text = std::str::from_utf8(&bytes).ok()?;
    let raw = text.strip_prefix("gitdir: ")?;
    let trimmed = raw.trim_end();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Like [`read_regular_nofollow_bounded`], also returning the opened file descriptor's modification
/// timestamp so private index copies preserve Git's racy-git `index.mtime` semantics.
fn read_regular_nofollow_bounded_with_mtime(
    path: &Path,
    max_bytes: usize,
) -> Result<Option<FileSnapshot>, GitAcquireError> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(GitAcquireError::FileUnreadable {
                side: "repository",
                detail: format!("{}: {e}", path.display()),
            });
        }
    };
    if !meta.file_type().is_file() {
        return Err(GitAcquireError::FileRefused {
            side: "repository",
            detail: format!("{} is not a regular file", path.display()),
        });
    }
    if meta.len() > max_bytes as u64 {
        return Err(GitAcquireError::BudgetExceeded {
            limit_bytes: max_bytes,
        });
    }
    let mut open = std::fs::OpenOptions::new();
    open.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        let Some(flags) = O_NOFOLLOW_NONBLOCK else {
            return Err(GitAcquireError::FileRefused {
                side: "repository",
                detail: "O_NOFOLLOW|O_NONBLOCK flags are unsupported on this platform".to_owned(),
            });
        };
        open.custom_flags(flags);
    }
    let file = match open.open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(GitAcquireError::FileRefused {
                side: "repository",
                detail: format!(
                    "cannot open {} without following symlinks: {e}",
                    path.display()
                ),
            });
        }
    };
    let fd_meta = file
        .metadata()
        .map_err(|e| GitAcquireError::FileUnreadable {
            side: "repository",
            detail: format!("{}: {e}", path.display()),
        })?;
    if !fd_meta.is_file() {
        return Err(GitAcquireError::FileRefused {
            side: "repository",
            detail: format!("{} is not a regular file", path.display()),
        });
    }
    let mtime = fd_meta.modified().ok();
    let mut bytes = Vec::new();
    let limit = (max_bytes as u64).saturating_add(1);
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(|e| GitAcquireError::FileUnreadable {
            side: "repository",
            detail: format!("{}: {e}", path.display()),
        })?;
    if bytes.len() > max_bytes {
        return Err(GitAcquireError::BudgetExceeded {
            limit_bytes: max_bytes,
        });
    }
    Ok(Some(FileSnapshot { bytes, mtime }))
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), GitAcquireError> {
    write_private_file_with_mtime(path, bytes, None)
}

fn write_private_file_with_mtime(
    path: &Path,
    bytes: &[u8],
    mtime: Option<std::time::SystemTime>,
) -> Result<(), GitAcquireError> {
    use std::io::Write as _;
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        open.mode(0o600);
    }
    let mut file = open
        .open(path)
        .map_err(|e| GitAcquireError::FileUnreadable {
            side: "private runtime",
            detail: format!("cannot create {}: {e}", path.display()),
        })?;
    file.write_all(bytes)
        .map_err(|e| GitAcquireError::FileUnreadable {
            side: "private runtime",
            detail: format!("cannot write {}: {e}", path.display()),
        })?;
    if let Some(t) = mtime {
        let _ = file.set_modified(t);
    }
    Ok(())
}

/// Read-only repository mounts, immutable tmpfs-backed config snapshots, and writable private
/// runtime directory for Linux bubblewrap (`bwrap`) confinement (H-04).
#[cfg(target_os = "linux")]
#[derive(Debug, Clone)]
pub(crate) struct ConfinementMounts {
    pub(crate) top: PathBuf,
    pub(crate) git_dir: PathBuf,
    pub(crate) common_dir: PathBuf,
    pub(crate) common_dir_entries: Vec<OsString>,
    pub(crate) git_dir_entries: Vec<OsString>,
    pub(crate) private_dir: PathBuf,
    pub(crate) snap_config: Option<PathBuf>,
    pub(crate) snap_worktree_config: Option<PathBuf>,
    pub(crate) extra_ro_binds: Vec<PathBuf>,
}

/// Enumerate deterministic non-symlink top-level entries of a Git directory for read-only binding
/// inside a kernel-private `--tmpfs` mount (excluding `config`, `config.worktree`, and
/// `index.lock`, so host `rename(2)` onto `.git/config` cannot invalidate the immutable snapshot).
#[cfg(target_os = "linux")]
fn collect_git_dir_bind_entries(dir: &Path) -> Vec<OsString> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names = std::collections::BTreeSet::new();
    for entry in read.flatten() {
        let name = entry.file_name();
        if name == OsStr::new("config")
            || name == OsStr::new("config.worktree")
            || name == OsStr::new("index.lock")
        {
            continue;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_file() || kind.is_dir() {
            names.insert(name);
        }
    }
    names.into_iter().collect()
}

/// Bubblewrap confinement mode for one Git command execution (H-04).
#[cfg(target_os = "linux")]
#[derive(Debug, Clone)]
enum BwrapExecMode {
    /// Full acquisition confinement with tmpfs-backed config snapshots and a single writable
    /// private runtime directory.
    Full(ConfinementMounts),
    /// Strictly read-only discovery confinement (e.g., `git rev-parse`) with zero writable mounts.
    ReadOnlyDiscovery(Vec<PathBuf>),
}

/// Execution context for one acquisition's Git commands (private index + optional confinement).
struct AcquireExecContext {
    private_index: Option<PathBuf>,
    disable_split_index: bool,
    #[cfg(target_os = "linux")]
    bwrap: Option<BwrapExecMode>,
}

/// Collect existing regular protected Git configuration files (system/global) so protected user
/// filters (e.g. Git LFS) and global `core.excludesFile` remain visible read-only inside `bwrap`
/// without exposing `$HOME` or `/etc` broadly (B2).
#[cfg(target_os = "linux")]
#[expect(
    clippy::disallowed_methods,
    reason = "the protected-git-config door: discovers user/system Git config files to bind read-only in bwrap"
)]
fn collect_protected_git_config_ro_binds(options: &GitAcquireOptions) -> Vec<PathBuf> {
    let env_val = |key: &str| -> Option<OsString> {
        options
            .env
            .iter()
            .rev()
            .find(|(k, _)| k == OsStr::new(key))
            .map(|(_, v)| v.clone())
            .or_else(|| std::env::var_os(key))
    };
    let mut candidates = Vec::new();
    let nosystem = env_val("GIT_CONFIG_NOSYSTEM")
        .as_deref()
        .is_some_and(|v| v == OsStr::new("1") || v == OsStr::new("true"));
    if !nosystem {
        if let Some(sys) = env_val("GIT_CONFIG_SYSTEM") {
            if !sys.is_empty() && sys != OsStr::new("/dev/null") {
                candidates.push(PathBuf::from(sys));
            }
        } else {
            candidates.push(PathBuf::from("/etc/gitconfig"));
        }
    }
    if let Some(global) = env_val("GIT_CONFIG_GLOBAL") {
        if !global.is_empty() && global != OsStr::new("/dev/null") {
            candidates.push(PathBuf::from(global));
        }
    } else {
        if let Some(xdg) = env_val("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            candidates.push(PathBuf::from(xdg).join("git/config"));
        } else if let Some(home) = env_val("HOME").filter(|v| !v.is_empty()) {
            candidates.push(PathBuf::from(home).join(".config/git/config"));
        }
        if let Some(home) = env_val("HOME").filter(|v| !v.is_empty()) {
            candidates.push(PathBuf::from(home).join(".gitconfig"));
        }
    }
    let mut out = Vec::new();
    for path in candidates {
        if path.is_absolute() && std::fs::metadata(&path).is_ok_and(|meta| meta.is_file()) {
            out.push(path);
        }
    }
    out
}

/// Collect minimal read-only mounts for confined `git rev-parse` discovery (B3): locates the
/// nearest ancestor holding `.git` without crossing `GIT_CEILING_DIRECTORIES`, plus any gitdir /
/// commondir targets referenced by a regular `.git` file, and protected global/system configs.
#[cfg(target_os = "linux")]
#[expect(
    clippy::disallowed_methods,
    reason = "the discovery-ceiling door: respects GIT_CEILING_DIRECTORIES when locating read-only binds for rev-parse"
)]
fn collect_discovery_ro_binds(repo: &Path, options: &GitAcquireOptions) -> (PathBuf, Vec<PathBuf>) {
    let canonical_repo = std::fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf());
    let ceiling_raw = options
        .env
        .iter()
        .rev()
        .find(|(k, _)| k == OsStr::new("GIT_CEILING_DIRECTORIES"))
        .map(|(_, v)| v.clone())
        .or_else(|| std::env::var_os("GIT_CEILING_DIRECTORIES"));
    let ceilings: Vec<PathBuf> = ceiling_raw
        .map(|raw| {
            std::env::split_paths(&raw)
                .filter(|p| !p.as_os_str().is_empty())
                .map(|p| std::fs::canonicalize(&p).unwrap_or(p))
                .collect()
        })
        .unwrap_or_default();

    let mut binds = Vec::new();
    let mut cur = canonical_repo.as_path();
    let mut found_root = false;
    loop {
        let dotgit = cur.join(".git");
        if let Ok(meta) = std::fs::symlink_metadata(&dotgit) {
            binds.push(cur.to_path_buf());
            if meta.file_type().is_file()
                && let Some(target) = exact_name(&dotgit, "gitdir: ")
                && let Ok(git_dir) = std::fs::canonicalize(cur.join(target))
                && !is_forbidden_bwrap_ro_bind(&git_dir)
            {
                binds.push(git_dir.clone());
                let commondir_file = git_dir.join("commondir");
                if std::fs::symlink_metadata(&commondir_file).is_ok_and(|m| m.file_type().is_file())
                    && let Some(common_rel) = exact_name(&commondir_file, "")
                    && let Ok(common_dir) = std::fs::canonicalize(git_dir.join(common_rel))
                    && !is_forbidden_bwrap_ro_bind(&common_dir)
                {
                    binds.push(common_dir);
                }
            }
            found_root = true;
            break;
        }
        let Some(parent) = cur.parent() else {
            break;
        };
        // Git examines its starting directory but stops before entering a ceiling.
        // A ceiling written through another path may disappear inside the mount namespace.
        if parent == cur || ceilings.iter().any(|c| c == parent) {
            break;
        }
        cur = parent;
    }
    if !found_root && canonical_repo.exists() {
        binds.push(canonical_repo.clone());
    }
    binds.extend(collect_protected_git_config_ro_binds(options));
    (canonical_repo, binds)
}

/// Build strictly read-only `bwrap` arguments (zero writable mounts) for discovery commands like
/// `git rev-parse` (B3).
#[cfg(target_os = "linux")]
fn build_bwrap_ro_discovery_args(
    ro_binds: &[PathBuf],
    cwd: &Path,
    git_program: &OsStr,
    git_args: &[&OsStr],
) -> Vec<OsString> {
    let mut argv: Vec<OsString> = Vec::with_capacity(48 + git_args.len());
    argv.extend([
        OsString::from("--unshare-net"),
        OsString::from("--unshare-pid"),
        OsString::from("--unshare-ipc"),
        OsString::from("--unshare-uts"),
        OsString::from("--cap-drop"),
        OsString::from("ALL"),
        OsString::from("--die-with-parent"),
        OsString::from("--new-session"),
        OsString::from("--proc"),
        OsString::from("/proc"),
        OsString::from("--dev"),
        OsString::from("/dev"),
    ]);
    append_system_runtime_mounts(&mut argv);
    let push_ro = |argv: &mut Vec<OsString>, path: &Path| {
        argv.push(OsString::from("--ro-bind"));
        argv.push(path.as_os_str().to_os_string());
        argv.push(path.as_os_str().to_os_string());
    };
    let git_path = Path::new(git_program);
    if git_path.is_absolute()
        && !git_path.starts_with("/usr")
        && !git_path.starts_with("/bin")
        && let Some(parent) = git_path.parent()
        && parent != Path::new("/")
    {
        let mount_path = if parent == Path::new("/tmp") || parent == Path::new("/var/tmp") {
            git_path
        } else {
            parent
        };
        push_ro(&mut argv, mount_path);
    }
    let mut seen = std::collections::BTreeSet::new();
    for path in ro_binds {
        if !is_forbidden_bwrap_ro_bind(path) && path.exists() && seen.insert(path.clone()) {
            push_ro(&mut argv, path);
        }
    }
    argv.push(OsString::from("--chdir"));
    argv.push(cwd.as_os_str().to_os_string());
    argv.push(OsString::from("--"));
    argv.push(git_program.to_os_string());
    argv.extend(git_args.iter().copied().map(OsStr::to_os_string));
    argv
}

/// A [`Runner`] bound to an acquisition's [`AcquireExecContext`].
struct ConfinedRunner<'a> {
    runner: Runner<'a>,
    ctx: &'a AcquireExecContext,
}

impl ConfinedRunner<'_> {
    fn options(&self) -> &GitAcquireOptions {
        self.runner.options
    }

    fn cwd(&self) -> &Path {
        &self.runner.cwd
    }

    fn run(
        &self,
        command: &'static str,
        args: &[&OsStr],
        ok_codes: &[i32],
        budget: usize,
    ) -> Result<Vec<u8>, GitAcquireError> {
        self.runner
            .output_reading_confined(command, args, ok_codes, budget, None, Some(self.ctx))
            .map(|done| done.stdout)
    }

    fn commit_id(&self, rev: &str) -> Result<Option<String>, GitAcquireError> {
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

#[cfg(target_os = "linux")]
static DEFAULT_BWRAP_PROBE: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();

#[cfg(target_os = "linux")]
fn validate_bwrap_program(program: &OsStr) -> Result<PathBuf, GitAcquireError> {
    use std::os::unix::fs::PermissionsExt as _;
    let path = PathBuf::from(program);
    if !path.is_absolute() {
        return Err(GitAcquireError::ConfinementUnavailable {
            detail: format!(
                "`bwrap_program` must be an absolute path: {}",
                path.display()
            ),
        });
    }
    let meta = std::fs::metadata(&path).map_err(|e| GitAcquireError::ConfinementUnavailable {
        detail: format!("cannot inspect `bwrap_program` {}: {e}", path.display()),
    })?;
    if !meta.is_file() {
        return Err(GitAcquireError::ConfinementUnavailable {
            detail: format!("`bwrap_program` {} is not a regular file", path.display()),
        });
    }
    if meta.permissions().mode() & 0o111 == 0 {
        return Err(GitAcquireError::ConfinementUnavailable {
            detail: format!("`bwrap_program` {} is not executable", path.display()),
        });
    }
    Ok(path)
}

#[cfg(target_os = "linux")]
fn is_usr_symlink_target(target: &Path) -> bool {
    target
        .strip_prefix("/")
        .unwrap_or(target)
        .starts_with("usr")
}

#[cfg(target_os = "linux")]
fn append_system_runtime_mounts(argv: &mut Vec<OsString>) {
    argv.extend([
        OsString::from("--ro-bind"),
        OsString::from("/usr"),
        OsString::from("/usr"),
    ]);
    for sys_path in [
        "/bin",
        "/lib",
        "/lib64",
        "/etc/alternatives",
        "/etc/ld.so.cache",
    ] {
        let Ok(meta) = std::fs::symlink_metadata(sys_path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            if let Ok(target) = std::fs::read_link(sys_path) {
                if is_usr_symlink_target(&target) {
                    argv.push(OsString::from("--symlink"));
                    argv.push(target.into_os_string());
                    argv.push(OsString::from(sys_path));
                } else {
                    argv.push(OsString::from("--ro-bind"));
                    argv.push(OsString::from(sys_path));
                    argv.push(OsString::from(sys_path));
                }
            }
        } else {
            argv.push(OsString::from("--ro-bind"));
            argv.push(OsString::from(sys_path));
            argv.push(OsString::from(sys_path));
        }
    }
}

#[cfg(target_os = "linux")]
#[expect(
    clippy::disallowed_methods,
    reason = "the bwrap-probe door: verifies bubblewrap namespace creation under the acquisition deadline"
)]
fn run_bwrap_probe(bwrap_path: &Path, deadline: std::time::Instant) -> Result<(), String> {
    let mut argv = vec![
        OsString::from("--unshare-net"),
        OsString::from("--unshare-pid"),
        OsString::from("--unshare-ipc"),
        OsString::from("--unshare-uts"),
        OsString::from("--cap-drop"),
        OsString::from("ALL"),
        OsString::from("--die-with-parent"),
        OsString::from("--new-session"),
        OsString::from("--proc"),
        OsString::from("/proc"),
        OsString::from("--dev"),
        OsString::from("/dev"),
    ];
    append_system_runtime_mounts(&mut argv);
    let probe_bin = if Path::new("/usr/bin/true").is_file() {
        "/usr/bin/true"
    } else if Path::new("/bin/true").is_file() {
        "/bin/true"
    } else {
        "true"
    };
    argv.push(OsString::from("--"));
    argv.push(OsString::from(probe_bin));

    let mut child = Command::new(bwrap_path)
        .args(argv)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn {}: {e}", bwrap_path.display()))?;
    let stderr = child.stderr.take();
    let stderr_reader = std::thread::spawn(move || {
        let mut kept = Vec::new();
        if let Some(mut pipe) = stderr {
            let _ = pipe.by_ref().take(4096).read_to_end(&mut kept);
            let _ = std::io::copy(&mut pipe, &mut std::io::sink());
        }
        kept
    });
    let mut pause = std::time::Duration::from_millis(1);
    let status = loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|e| format!("failed to wait on bwrap probe: {e}"))?
            && stderr_reader.is_finished()
        {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            drop(stderr_reader);
            return Err("bwrap probe timed out".to_owned());
        }
        std::thread::sleep(pause);
        pause = next_pause(pause);
    };
    let err_bytes = stderr_reader.join().unwrap_or_default();
    if status.success() {
        Ok(())
    } else {
        let msg = String::from_utf8_lossy(&err_bytes).trim().to_owned();
        if msg.is_empty() {
            Err(format!("bwrap probe exited with {status}"))
        } else {
            Err(format!("bwrap probe failed: {msg}"))
        }
    }
}

#[cfg(target_os = "linux")]
fn probe_bwrap(bwrap_path: &Path, deadline: std::time::Instant) -> Result<(), String> {
    if bwrap_path == Path::new("/usr/bin/bwrap")
        && let Some(cached) = DEFAULT_BWRAP_PROBE.get()
    {
        return cached.clone();
    }
    let outcome = run_bwrap_probe(bwrap_path, deadline);
    if bwrap_path == Path::new("/usr/bin/bwrap")
        && !outcome.as_ref().is_err_and(|msg| msg.contains("timed out"))
    {
        let _ = DEFAULT_BWRAP_PROBE.set(outcome.clone());
    }
    outcome
}

#[cfg(target_os = "linux")]
fn resolve_confinement(
    options: &GitAcquireOptions,
    deadline: std::time::Instant,
) -> Result<bool, GitAcquireError> {
    match options.confinement {
        GitConfinement::Off => Ok(false),
        GitConfinement::Required => {
            let bwrap_path = validate_bwrap_program(&options.bwrap_program)?;
            probe_bwrap(&bwrap_path, deadline)
                .map_err(|detail| GitAcquireError::ConfinementUnavailable { detail })?;
            Ok(true)
        }
        GitConfinement::BestEffort => {
            if deadline_after(std::time::Duration::ZERO) >= deadline {
                return Ok(false);
            }
            let Ok(bwrap_path) = validate_bwrap_program(&options.bwrap_program) else {
                return Ok(false);
            };
            Ok(probe_bwrap(&bwrap_path, deadline).is_ok())
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn resolve_confinement(
    options: &GitAcquireOptions,
    _deadline: std::time::Instant,
) -> Result<bool, GitAcquireError> {
    if options.confinement == GitConfinement::Required {
        return Err(GitAcquireError::ConfinementUnavailable {
            detail: "bubblewrap confinement is only supported on Linux".to_owned(),
        });
    }
    Ok(false)
}

#[cfg(target_os = "linux")]
fn push_read_only(argv: &mut Vec<OsString>, path: &Path) {
    argv.push(OsString::from("--ro-bind"));
    argv.push(path.as_os_str().to_os_string());
    argv.push(path.as_os_str().to_os_string());
}

#[cfg(target_os = "linux")]
fn mount_git_tmpfs(
    argv: &mut Vec<OsString>,
    dir: &Path,
    entries: &[OsString],
    skip_entry: Option<&OsStr>,
    snap_cfg: Option<&Path>,
    snap_wt: Option<&Path>,
) {
    argv.push(OsString::from("--tmpfs"));
    argv.push(dir.as_os_str().to_os_string());
    for entry in entries {
        if skip_entry == Some(entry.as_os_str()) {
            continue;
        }
        let path = dir.join(entry);
        push_read_only(argv, &path);
    }
    if let Some(snap) = snap_cfg {
        argv.push(OsString::from("--ro-bind"));
        argv.push(snap.as_os_str().to_os_string());
        argv.push(dir.join("config").into_os_string());
    }
    if let Some(snap_wt) = snap_wt {
        argv.push(OsString::from("--ro-bind"));
        argv.push(snap_wt.as_os_str().to_os_string());
        argv.push(dir.join("config.worktree").into_os_string());
    }
}

#[cfg(target_os = "linux")]
fn append_git_mounts(argv: &mut Vec<OsString>, mounts: &ConfinementMounts) {
    // Mount `common_dir` and `git_dir` as kernel-private tmpfs directories populated with
    // read-only binds of their verified non-config entries plus our immutable config snapshots,
    // then `--remount-ro`. Order parent before child whenever one is nested inside the other
    // (`common_dir.starts_with(&git_dir)` or `git_dir.starts_with(&common_dir)`) so the parent's
    // `--tmpfs` never shadows the child's `snap-config` mount (H-04).
    let remount_ro = |argv: &mut Vec<OsString>, dir: &Path| {
        argv.push(OsString::from("--remount-ro"));
        argv.push(dir.as_os_str().to_os_string());
    };

    if mounts.git_dir == mounts.common_dir {
        mount_git_tmpfs(
            argv,
            &mounts.common_dir,
            &mounts.common_dir_entries,
            None,
            mounts.snap_config.as_deref(),
            mounts.snap_worktree_config.as_deref(),
        );
        remount_ro(argv, &mounts.common_dir);
    } else if mounts.common_dir.starts_with(&mounts.git_dir) {
        let child_head = mounts
            .common_dir
            .strip_prefix(&mounts.git_dir)
            .ok()
            .and_then(|rel| rel.components().next())
            .map(std::path::Component::as_os_str);
        mount_git_tmpfs(
            argv,
            &mounts.git_dir,
            &mounts.git_dir_entries,
            child_head,
            None,
            mounts.snap_worktree_config.as_deref(),
        );
        mount_git_tmpfs(
            argv,
            &mounts.common_dir,
            &mounts.common_dir_entries,
            None,
            mounts.snap_config.as_deref(),
            None,
        );
        remount_ro(argv, &mounts.common_dir);
        remount_ro(argv, &mounts.git_dir);
    } else if mounts.git_dir.starts_with(&mounts.common_dir) {
        mount_git_tmpfs(
            argv,
            &mounts.common_dir,
            &mounts.common_dir_entries,
            None,
            mounts.snap_config.as_deref(),
            None,
        );
        mount_git_tmpfs(
            argv,
            &mounts.git_dir,
            &mounts.git_dir_entries,
            None,
            None,
            mounts.snap_worktree_config.as_deref(),
        );
        remount_ro(argv, &mounts.git_dir);
        remount_ro(argv, &mounts.common_dir);
    } else {
        mount_git_tmpfs(
            argv,
            &mounts.common_dir,
            &mounts.common_dir_entries,
            None,
            mounts.snap_config.as_deref(),
            None,
        );
        remount_ro(argv, &mounts.common_dir);
        mount_git_tmpfs(
            argv,
            &mounts.git_dir,
            &mounts.git_dir_entries,
            None,
            None,
            mounts.snap_worktree_config.as_deref(),
        );
        remount_ro(argv, &mounts.git_dir);
    }
}

/// Build the exact `bwrap` argument vector confining Git to read-only repository mounts, immutable
/// configuration snapshot over-mounts, and the single writable private runtime directory (H-04).
#[cfg(target_os = "linux")]
pub(crate) fn build_bwrap_args(
    mounts: &ConfinementMounts,
    cwd: &Path,
    git_program: &OsStr,
    git_args: &[&OsStr],
) -> Result<Vec<OsString>, GitAcquireError> {
    if is_forbidden_bwrap_ro_bind(&mounts.top)
        || is_forbidden_bwrap_ro_bind(&mounts.git_dir)
        || is_forbidden_bwrap_ro_bind(&mounts.common_dir)
    {
        return Err(GitAcquireError::FileRefused {
            side: "repository",
            detail: "repository directory resolves to a forbidden root or kernel pseudo-filesystem"
                .to_owned(),
        });
    }
    let mut argv: Vec<OsString> = Vec::with_capacity(64 + git_args.len());
    argv.extend([
        OsString::from("--unshare-net"),
        OsString::from("--unshare-pid"),
        OsString::from("--unshare-ipc"),
        OsString::from("--unshare-uts"),
        OsString::from("--cap-drop"),
        OsString::from("ALL"),
        OsString::from("--die-with-parent"),
        OsString::from("--new-session"),
        OsString::from("--proc"),
        OsString::from("/proc"),
        OsString::from("--dev"),
        OsString::from("/dev"),
    ]);
    append_system_runtime_mounts(&mut argv);

    // If git_program is an absolute path outside /usr and /bin, expose its parent read-only
    // (or the executable itself when placed directly in /tmp or /var/tmp).
    let git_path = Path::new(git_program);
    if git_path.is_absolute()
        && !git_path.starts_with("/usr")
        && !git_path.starts_with("/bin")
        && let Some(parent) = git_path.parent()
        && parent != Path::new("/")
        && !parent.starts_with(&mounts.private_dir)
    {
        let mount_path = if parent == Path::new("/tmp") || parent == Path::new("/var/tmp") {
            git_path
        } else {
            parent
        };
        push_read_only(&mut argv, mount_path);
    }

    // Repository working-tree read-only mount + deduplicated verified extra read-only binds
    // (approved submodule Git directories and protected global/system Git configuration files).
    push_read_only(&mut argv, &mounts.top);
    let mut extra_set = std::collections::BTreeSet::new();
    for extra in &mounts.extra_ro_binds {
        if !is_forbidden_bwrap_ro_bind(extra)
            && !extra.starts_with(&mounts.private_dir)
            && !extra.starts_with(&mounts.top)
            && !extra.starts_with(&mounts.common_dir)
            && !extra.starts_with(&mounts.git_dir)
            && extra_set.insert(extra.clone())
        {
            push_read_only(&mut argv, extra);
        }
    }

    append_git_mounts(&mut argv, mounts);

    // Writable private directory ONLY (placed AFTER all --ro-bind mounts).
    argv.push(OsString::from("--bind"));
    argv.push(mounts.private_dir.as_os_str().to_os_string());
    argv.push(mounts.private_dir.as_os_str().to_os_string());

    argv.push(OsString::from("--chdir"));
    argv.push(cwd.as_os_str().to_os_string());
    argv.push(OsString::from("--"));
    argv.push(git_program.to_os_string());
    argv.extend(git_args.iter().copied().map(OsStr::to_os_string));
    Ok(argv)
}

#[cfg(target_os = "linux")]
#[expect(
    clippy::disallowed_methods,
    reason = "the git-acquisition door: spawns bubblewrap to confine git"
)]
fn build_bwrap_command(
    bwrap_program: &OsStr,
    mounts: &ConfinementMounts,
    cwd: &Path,
    git_program: &OsStr,
    git_args: &[&OsStr],
) -> Result<Command, GitAcquireError> {
    let mut cmd = Command::new(bwrap_program);
    cmd.args(build_bwrap_args(mounts, cwd, git_program, git_args)?);
    Ok(cmd)
}

pub(crate) struct Runner<'a> {
    pub(crate) options: &'a GitAcquireOptions,
    pub(crate) cwd: PathBuf,
    /// When the whole acquisition must be done (see [`GitAcquireOptions::time_limit`]).
    pub(crate) deadline: std::time::Instant,
    /// Configuration passed to every call through `GIT_CONFIG_COUNT`/`KEY`/`VALUE`, which Git
    /// reads at command-line precedence (see [`neutral_filters`]), or [`diff_files`]'s
    /// `GIT_ATTR_NOSYSTEM`.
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

const FILTER_CENSUS_ARGS: &[&str] = &[
    "config",
    "--list",
    "--includes",
    "--show-scope",
    "--null",
    "--name-only",
];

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
    let args: Vec<&OsStr> = FILTER_CENSUS_ARGS.iter().map(OsStr::new).collect();
    let listing = Runner {
        options,
        cwd: root.to_path_buf(),
        deadline,
        config_env: Vec::new(),
    }
    .run("git config", &args, &[0], 1024 * 1024)?;
    neutral_filters(&unprotected_filter_names(&listing), first)
}

/// [`repository_filters_off`] executed through `runner` so the filter census reads the exact same
/// confined immutable configuration snapshot (`snap-config` / `snap-config.worktree`) as the
/// acquisition's subsequent Git commands (H-04).
fn repository_filters_off_confined(
    runner: &ConfinedRunner<'_>,
) -> Result<Vec<(OsString, OsString)>, GitAcquireError> {
    let first = caller_config_count(runner.options())?;
    let args: Vec<&OsStr> = FILTER_CENSUS_ARGS.iter().map(OsStr::new).collect();
    let listing = runner.run("git config", &args, &[0], 1024 * 1024)?;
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

    /// [`Self::run`], keeping the exit code and the first [`STDERR_CAP`] bytes of stderr for a
    /// caller that must judge them too.
    fn output_reading(
        &self,
        command: &'static str,
        args: &[&OsStr],
        ok_codes: &[i32],
        budget: usize,
        input: Option<&Path>,
    ) -> Result<GitOutput, GitAcquireError> {
        self.output_reading_confined(command, args, ok_codes, budget, input, None)
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "the git-acquisition door: patch acquisition spawns git only here, hardened by core::git"
    )]
    #[expect(
        clippy::too_many_lines,
        reason = "one poll loop bounds the child, its byte budget and its readers by one deadline"
    )]
    fn output_reading_confined(
        &self,
        command: &'static str,
        args: &[&OsStr],
        ok_codes: &[i32],
        budget: usize,
        input: Option<&Path>,
        ctx: Option<&AcquireExecContext>,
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
        let mut full_git_args: Vec<&OsStr> = Vec::with_capacity(
            deep_diff_forge_core::git::ARGS.len() + GLOBAL_ARGS.len() + args.len() + 2,
        );
        full_git_args.extend(deep_diff_forge_core::git::ARGS.iter().map(OsStr::new));
        full_git_args.extend(GLOBAL_ARGS.iter().map(OsStr::new));
        if ctx.is_some_and(|c| c.disable_split_index) {
            full_git_args.push(OsStr::new("-c"));
            full_git_args.push(OsStr::new("core.splitIndex=false"));
        }
        full_git_args.extend(args.iter().copied());

        #[cfg(target_os = "linux")]
        let mut cmd = match ctx.and_then(|c| c.bwrap.as_ref()) {
            Some(BwrapExecMode::Full(mounts)) => build_bwrap_command(
                &self.options.bwrap_program,
                mounts,
                &self.cwd,
                &self.options.git_program,
                &full_git_args,
            )?,
            Some(BwrapExecMode::ReadOnlyDiscovery(ro_binds)) => {
                let mut bwrap = Command::new(&self.options.bwrap_program);
                bwrap.args(build_bwrap_ro_discovery_args(
                    ro_binds,
                    &self.cwd,
                    &self.options.git_program,
                    &full_git_args,
                ));
                bwrap
            }
            None => {
                let mut direct = Command::new(&self.options.git_program);
                direct.args(full_git_args);
                direct
            }
        };

        #[cfg(not(target_os = "linux"))]
        let mut cmd = {
            let mut direct = Command::new(&self.options.git_program);
            direct.args(full_git_args);
            direct
        };

        cmd.current_dir(&self.cwd)
            .stdin(stdin)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for name in deep_diff_forge_core::git::ENV_REMOVED {
            cmd.env_remove(name);
        }
        cmd.envs(deep_diff_forge_core::git::ENV_SET.iter().copied());
        cmd.envs(self.options.env.iter().map(|(k, v)| (k, v)));
        cmd.envs(self.config_env.iter().map(|(k, v)| (k, v)));
        if let Some(index_file) = ctx.and_then(|c| c.private_index.as_deref()) {
            cmd.env("GIT_INDEX_FILE", index_file);
        }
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

/// Run `git rev-parse --show-toplevel --absolute-git-dir --git-common-dir`, confined inside a
/// strictly read-only `bwrap` mount namespace whenever `use_bwrap` is active (B3).
fn run_rev_parse_dirs(
    repo: &Path,
    options: &GitAcquireOptions,
    deadline: std::time::Instant,
    use_bwrap: bool,
) -> Result<Vec<u8>, GitAcquireError> {
    #[cfg(target_os = "linux")]
    let (cwd, ctx) = if use_bwrap {
        let (canon_repo, ro_binds) = collect_discovery_ro_binds(repo, options);
        (
            canon_repo,
            Some(AcquireExecContext {
                private_index: None,
                disable_split_index: false,
                bwrap: Some(BwrapExecMode::ReadOnlyDiscovery(ro_binds)),
            }),
        )
    } else {
        (repo.to_path_buf(), None)
    };
    #[cfg(not(target_os = "linux"))]
    let (cwd, ctx) = {
        let _ = use_bwrap;
        (repo.to_path_buf(), None::<AcquireExecContext>)
    };

    let runner = Runner {
        options,
        cwd,
        deadline,
        config_env: Vec::new(),
    };
    runner
        .output_reading_confined(
            "git rev-parse",
            &[
                OsStr::new("rev-parse"),
                OsStr::new("--show-toplevel"),
                OsStr::new("--absolute-git-dir"),
                OsStr::new("--git-common-dir"),
            ],
            &[0],
            64 * 1024,
            None,
            ctx.as_ref(),
        )
        .map(|done| done.stdout)
}

/// Resolve [`RepositoryDirs`] for the repository containing `repo`, every path canonical.
///
/// # Errors
/// Any [`GitAcquireError`] from running Git or resolving its answer.
pub fn repository_dirs(
    repo: &Path,
    options: &GitAcquireOptions,
) -> Result<RepositoryDirs, GitAcquireError> {
    let deadline = deadline_after(options.time_limit);
    let use_bwrap = resolve_confinement(options, deadline)?;
    let out = run_rev_parse_dirs(repo, options, deadline, use_bwrap)?;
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

/// Like [`look_at_submodules`], additionally returning the verified canonical submodule Git
/// directories (`git_dir` / `common_dir`) that passed `allowed` and the bounded tree walk so
/// callers can mount them read-only inside `bwrap` (`GitAcquireOptions::extra_ro_binds`, B2).
/// Runs `git ls-files --stage -z` using an ephemeral private index (M-04) and `bwrap` confinement
/// when active (H-04, B3) so neither `<git_dir>/index` nor `sharedindex.*` is mutated.
///
/// # Errors
/// The outer [`GitAcquireError`]: confinement or `git ls-files` failed. The inner
/// [`Indirection::Submodule`]: why the repository is refused.
pub fn look_at_submodules_collecting(
    dirs: &RepositoryDirs,
    options: &GitAcquireOptions,
    allowed: &dyn Fn(&Path) -> bool,
) -> Result<Result<Vec<PathBuf>, Indirection>, GitAcquireError> {
    let deadline = deadline_after(options.time_limit);
    let use_bwrap = resolve_confinement(options, deadline)?;
    let pinned = with_pinned_dirs(options, dirs);
    let mut runtime = PrivateGitRuntime::create_outside(Some(dirs))?;
    if use_bwrap {
        runtime.snapshot_configs(dirs, &pinned)?;
    }
    runtime.prepare_private_index(dirs)?;
    let ctx = build_exec_context(dirs, &runtime, &pinned, use_bwrap);
    if runtime.has_split_index
        && let Some(shadow_dir) = &runtime.shadow_git_dir
    {
        flatten_private_split_index(&pinned, dirs, deadline, &[], &ctx, shadow_dir)?;
    }
    let runner = ConfinedRunner {
        runner: Runner {
            options: &pinned,
            cwd: dirs.top.clone(),
            deadline,
            config_env: Vec::new(),
        },
        ctx: &ctx,
    };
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
    Ok(inspect_submodule_listing(&listing, dirs, allowed, deadline))
}

fn inspect_submodule_listing(
    listing: &[u8],
    dirs: &RepositoryDirs,
    allowed: &dyn Fn(&Path) -> bool,
    deadline: std::time::Instant,
) -> Result<Vec<PathBuf>, Indirection> {
    let mut looked = vec![dirs.git_dir.clone(), dirs.common_dir.clone()];
    let mut extra_binds = Vec::new();
    let passed = || deadline_after(std::time::Duration::ZERO) >= deadline;
    // each entry is `MODE ID STAGE\tPATH`
    for entry in listing.split(|byte| *byte == 0) {
        let Some(tab) = entry.iter().position(|byte| *byte == b'\t') else {
            continue;
        };
        let (head, path) = (&entry[..tab], &entry[tab + 1..]);
        if !head.starts_with(b"160000 ") {
            continue;
        }
        if passed() {
            return Err(Indirection::Submodule);
        }
        let relative = path_from_bytes(path.to_vec());
        match no_link_on_the_way(&dirs.top, &relative) {
            Way::Plain => {}
            Way::Absent => continue,
            Way::Refused => return Err(Indirection::Submodule),
        }
        let at = dirs.top.join(&relative);
        let dotgit = at.join(".git");
        let kind = match std::fs::symlink_metadata(&dotgit) {
            Ok(found) => found.file_type(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err(Indirection::Submodule),
        };
        let Some(git_dir) = submodule_git_dir(&at, &dotgit, kind) else {
            return Err(Indirection::Submodule);
        };
        if !allowed(&git_dir) {
            return Err(Indirection::Submodule);
        }
        let named = git_dir.join("commondir");
        let common = match std::fs::symlink_metadata(&named) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => git_dir.clone(),
            Ok(found) if found.file_type().is_file() => {
                let Some(common) = exact_name(&named, "")
                    .and_then(|name| std::fs::canonicalize(git_dir.join(name)).ok())
                    .filter(|dir| dir.is_dir())
                else {
                    return Err(Indirection::Submodule);
                };
                common
            }
            _ => return Err(Indirection::Submodule),
        };
        if !allowed(&common) {
            return Err(Indirection::Submodule);
        }
        for dir in [git_dir, common] {
            if looked.iter().any(|done| dir.starts_with(done)) {
                continue;
            }
            if std::fs::symlink_metadata(dir.join("reftable/tables.list")).is_ok() {
                return Err(Indirection::Submodule);
            }
            let mut look = Look {
                left: LOOK_ENTRIES,
                deepest: LOOK_DEPTH,
                deadline,
            };
            if look.dir(&dir, 0).is_err() || passed() {
                return Err(Indirection::Submodule);
            }
            if !dir.starts_with(&dirs.top)
                && !dir.starts_with(&dirs.common_dir)
                && !dir.starts_with(&dirs.git_dir)
            {
                extra_binds.push(dir.clone());
            }
            looked.push(dir);
        }
    }
    if passed() {
        return Err(Indirection::Submodule);
    }
    Ok(extra_binds)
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
/// (a listing over 64 MiB is refused). For each with a `<path>/.git` entry: that entry is a
/// directory, a link (followed), or a regular file in the one form `exact_name` reads; the Git
/// directory it names must satisfy `allowed` before anything in it is opened; its `commondir`,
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
    Ok(look_at_submodules_collecting(dirs, options, allowed)?.map(|_| ()))
}

/// What [`no_link_on_the_way`] found on the way to a gitlink's entry.
enum Way {
    /// Every component a directory, none a link.
    Plain,
    /// A component does not exist: the gitlink is not checked out.
    Absent,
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
            Ok(found) if found.file_type().is_symlink() => return Way::Refused,
            Ok(found) if !found.is_dir() && parts.peek().is_some() => return Way::Refused,
            Ok(_) => {}
        }
    }
    Way::Plain
}

/// The Git directory a submodule's `<at>/.git` of `kind` names, canonical and a directory: the
/// directory itself; a link, followed; a regular file in the one form [`exact_name`] reads,
/// `gitdir: PATH` (relative to `at`). `None` for anything else.
fn submodule_git_dir(at: &Path, dotgit: &Path, kind: std::fs::FileType) -> Option<PathBuf> {
    let named = if kind.is_file() {
        at.join(exact_name(dotgit, "gitdir: ")?)
    } else if kind.is_dir() || kind.is_symlink() {
        dotgit.to_path_buf()
    } else {
        return None;
    };
    std::fs::canonicalize(named).ok().filter(|dir| dir.is_dir())
}

/// The most bytes of a `.git` file or a `commondir` file [`exact_name`] reads.
const NAME_FILE_MOST: u64 = 4096;

/// The path a `.git` file (`prefix` `gitdir: `) or a `commondir` file (`prefix` empty) names,
/// read exactly or not at all (review of part two, C2P2-CL-H2; ruling 3 row 2): a regular file
/// by `lstat`, read whole and refused when longer than [`NAME_FILE_MOST`] bytes (never a
/// prefix of it), valid UTF-8, exactly `prefix` + PATH + one optional final `\n`; PATH not empty,
/// holding no control character and not ending in white space. Git strips only final `\n` and
/// `\r`, and keeps a final space as part of the path: `gitdir: ../clean \n` named `clean `, a
/// link outside, where a trimmed read named `clean`. A form this server and Git could read
/// differently is refused, never interpreted; nothing is trimmed. (A file replaced between the
/// `lstat` and the open is read as it is then: `SECURITY.md`, L3b.)
fn exact_name(file: &Path, prefix: &str) -> Option<String> {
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
    if bytes.len() as u64 > NAME_FILE_MOST {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    let rest = text.strip_prefix(prefix)?;
    let name = rest.strip_suffix('\n').unwrap_or(rest);
    let plain = !name.is_empty()
        && !name.chars().any(char::is_control)
        && !name.ends_with(char::is_whitespace);
    plain.then(|| name.to_owned())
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

/// Acquire `selection` from the repository containing `repo`.
///
/// DDF writes nothing to the repository: working-tree and staged reads copy `<git_dir>/index` (and
/// any split-index base) into an owner-private (`0o700`) ephemeral directory (`GIT_INDEX_FILE`,
/// M-04) so neither `.git/index`, `index.lock`, nor `sharedindex.*` is ever created or mutated.
/// On Linux, when bubblewrap confinement is active (`GitConfinement::BestEffort` or `Required`,
/// H-04), Git runs inside a network-isolated mount namespace with the repository read-only, an
/// immutable configuration snapshot over-mounted at `<common_dir>/config` (and
/// `<git_dir>/config.worktree` when present), and only the ephemeral private directory writable.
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
    let use_bwrap = resolve_confinement(options, deadline)?;
    let out = run_rev_parse_dirs(repo, options, deadline, use_bwrap)?;
    let (reported_root, dirs) = parse_discovered_dirs(repo, &out, options, use_bwrap)?;
    let pinned = with_pinned_dirs(options, &dirs);
    acquire_at(
        reported_root,
        &dirs,
        selection,
        &pinned,
        deadline,
        use_bwrap,
    )
}

fn parse_discovered_dirs(
    repo: &Path,
    out: &[u8],
    options: &GitAcquireOptions,
    use_bwrap: bool,
) -> Result<(PathBuf, RepositoryDirs), GitAcquireError> {
    let trimmed = out.strip_suffix(b"\n").unwrap_or(out);
    let mut lines = trimmed
        .split(|&b| b == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line));
    let (Some(top_bytes), Some(git_dir_bytes), Some(common_bytes), None) =
        (lines.next(), lines.next(), lines.next(), lines.next())
    else {
        return Err(GitAcquireError::InvalidSelection {
            detail: "git rev-parse did not name the repository's directories".to_owned(),
        });
    };
    let reported_root = path_from_bytes(top_bytes.to_vec());
    let raw_git_dir = path_from_bytes(git_dir_bytes.to_vec());
    let raw_common = repo.join(path_from_bytes(common_bytes.to_vec()));
    let top = std::fs::canonicalize(&reported_root).unwrap_or_else(|_| reported_root.clone());
    let git_dir = std::fs::canonicalize(&raw_git_dir).unwrap_or(raw_git_dir);
    let common_dir = std::fs::canonicalize(&raw_common).unwrap_or(raw_common);
    let dirs = RepositoryDirs {
        has_alternates: common_dir.join("objects/info/alternates").exists(),
        top,
        git_dir,
        common_dir,
    };
    if use_bwrap {
        validate_confinement_dirs(&dirs)?;
    }
    if !has_explicit_git_dir_or_work_tree(options) {
        let canon_repo =
            std::fs::canonicalize(repo).map_err(|e| GitAcquireError::InvalidSelection {
                detail: format!("cannot resolve {}: {e}", repo.display()),
            })?;
        let nearest = nearest_dotgit_ancestor(&canon_repo);
        if !canon_repo.starts_with(&dirs.top) || nearest.as_deref() != Some(dirs.top.as_path()) {
            return Err(GitAcquireError::FileRefused {
                side: "repository",
                detail: "repository core.worktree redirects outside the discovered repository root"
                    .to_owned(),
            });
        }
    }
    Ok((reported_root, dirs))
}

fn with_pinned_dirs(options: &GitAcquireOptions, dirs: &RepositoryDirs) -> GitAcquireOptions {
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

/// [`acquire`] for a repository whose directories a caller has found and checked
/// ([`repository_dirs`], [`look_inside`]): every Git command of the acquisition runs from
/// `dirs.top` with `GIT_DIR` set to `dirs.git_dir`, the working tree's own Git directory (for a
/// linked tree its directory under the common one, which keeps its `HEAD` and index),
/// `GIT_WORK_TREE` set to `dirs.top`, an ephemeral private `GIT_INDEX_FILE` (M-04), and Linux
/// bubblewrap confinement with immutable configuration snapshots when active (H-04).
///
/// # Errors
/// Any [`GitAcquireError`]; nothing partial is returned.
pub fn acquire_checked(
    dirs: &RepositoryDirs,
    selection: &GitSelection,
    options: &GitAcquireOptions,
) -> Result<GitAcquisition, GitAcquireError> {
    untracked_only_with_the_working_tree(selection, options)?;
    let deadline = deadline_after(options.time_limit);
    let use_bwrap = resolve_confinement(options, deadline)?;
    let pinned = with_pinned_dirs(options, dirs);
    acquire_at(
        dirs.top.clone(),
        dirs,
        selection,
        &pinned,
        deadline,
        use_bwrap,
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

/// Materialize a split-index copy into a standalone flat private index using the private shadow
/// `GIT_DIR`, so Git never freshens or writes `<git_dir>/sharedindex.*` during acquisition (M-04).
fn flatten_private_split_index(
    options: &GitAcquireOptions,
    dirs: &RepositoryDirs,
    deadline: std::time::Instant,
    config_env: &[(OsString, OsString)],
    ctx: &AcquireExecContext,
    shadow_dir: &Path,
) -> Result<(), GitAcquireError> {
    let mut flatten_env = config_env.to_vec();
    flatten_env.push((
        OsString::from("GIT_DIR"),
        shadow_dir.as_os_str().to_os_string(),
    ));
    let flatten_runner = ConfinedRunner {
        runner: Runner {
            options,
            cwd: dirs.top.clone(),
            deadline,
            config_env: flatten_env,
        },
        ctx,
    };
    let _ = flatten_runner.run(
        "git update-index",
        &[OsStr::new("update-index"), OsStr::new("--no-split-index")],
        &[0],
        64 * 1024,
    )?;
    Ok(())
}

fn build_exec_context(
    dirs: &RepositoryDirs,
    runtime: &PrivateGitRuntime,
    options: &GitAcquireOptions,
    use_bwrap: bool,
) -> AcquireExecContext {
    #[cfg(not(target_os = "linux"))]
    let _ = (dirs, options, use_bwrap);
    AcquireExecContext {
        private_index: Some(runtime.index_file.clone()),
        disable_split_index: true,
        #[cfg(target_os = "linux")]
        bwrap: use_bwrap.then(|| {
            let mut extra_ro_binds = collect_protected_git_config_ro_binds(options);
            extra_ro_binds.extend(options.extra_ro_binds.iter().cloned());
            BwrapExecMode::Full(ConfinementMounts {
                top: dirs.top.clone(),
                git_dir: dirs.git_dir.clone(),
                common_dir: dirs.common_dir.clone(),
                common_dir_entries: collect_git_dir_bind_entries(&dirs.common_dir),
                git_dir_entries: if dirs.git_dir == dirs.common_dir {
                    Vec::new()
                } else {
                    collect_git_dir_bind_entries(&dirs.git_dir)
                },
                private_dir: runtime.dir.clone(),
                snap_config: runtime.snap_config.clone(),
                snap_worktree_config: runtime.snap_worktree_config.clone(),
                extra_ro_binds,
            })
        }),
    }
}

/// [`acquire`] from the resolved repository directories `dirs`, by `deadline`.
fn acquire_at(
    reported_root: PathBuf,
    dirs: &RepositoryDirs,
    selection: &GitSelection,
    options: &GitAcquireOptions,
    deadline: std::time::Instant,
    use_bwrap: bool,
) -> Result<GitAcquisition, GitAcquireError> {
    if use_bwrap {
        validate_confinement_dirs(dirs)?;
    }
    let mut runtime = PrivateGitRuntime::create_outside(Some(dirs))?;
    if use_bwrap {
        runtime.snapshot_configs(dirs, options)?;
    }
    if matches!(selection, GitSelection::WorkingTree | GitSelection::Staged) {
        runtime.prepare_private_index(dirs)?;
    }
    let ctx = build_exec_context(dirs, &runtime, options, use_bwrap);
    let census_runner = ConfinedRunner {
        runner: Runner {
            options,
            cwd: dirs.top.clone(),
            deadline,
            config_env: Vec::new(),
        },
        ctx: &ctx,
    };
    let config_env = repository_filters_off_confined(&census_runner)?;
    if runtime.has_split_index
        && let Some(shadow_dir) = &runtime.shadow_git_dir
    {
        flatten_private_split_index(options, dirs, deadline, &config_env, &ctx, shadow_dir)?;
        if let Some(mtime) = runtime.source_index_mtime
            && let Ok(file) = std::fs::OpenOptions::new()
                .write(true)
                .open(&runtime.index_file)
        {
            let _ = file.set_modified(mtime);
        }
    }
    let runner = ConfinedRunner {
        runner: Runner {
            options,
            cwd: dirs.top.clone(),
            deadline,
            config_env,
        },
        ctx: &ctx,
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
    let mut args: Vec<&OsStr> = DIFF_ARGS.iter().map(OsStr::new).collect();
    args.extend(selection_args.iter().map(OsString::as_os_str));
    let tracked = runner.run("git diff", &args, &[0], options.byte_budget)?;
    let mut diff = StructuredDiff::parse(&tracked)?;
    let omitted_untracked = if options.include_untracked {
        capture_untracked(&runner, &mut diff)?
    } else {
        Vec::new()
    };
    let diff = read_binary_again(&runner, &diff, &selection_args);
    Ok(GitAcquisition {
        root: reported_root,
        selection: selection.clone(),
        base,
        target,
        diff,
        omitted_untracked,
    })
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
    runner: &ConfinedRunner<'_>,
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
    runner: &ConfinedRunner<'_>,
    diff: &StructuredDiff,
    change: &GitChange,
    selection: &[OsString],
) -> Result<Option<Vec<u8>>, GitAcquireError> {
    let others = diff.patch_bytes().len() - change.patch_range.len();
    let budget = runner.options().byte_budget.saturating_sub(others);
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
    runner: &ConfinedRunner<'_>,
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

/// Append each untracked, non-ignored file as an addition produced by
/// `git diff --no-index -- /dev/null <path>`; return the entries that are
/// directories (nested repositories) and could not be captured.
///
/// An untracked symbolic link to a directory is refused before `git diff --no-index` is run on
/// it, with words that say
/// what to do: `--no-index` follows it and compares `/dev/null` with the file `null` in the
/// directory it points at, so the link was never reviewed as a link (MCP security assessment of
/// 2026-12-01, F4; the acquisition failed after Git had read that file). Listing it as omitted
/// passed a change whose link `git add -A` would commit unreviewed (review of C1, Claude L3).
/// What an entry is, is looked at once (its target's type is queried); one that becomes such a
/// link after the look gives Git's addition of a path in the directory, which is not a single
/// addition of the entry, and the acquisition fails as before.
fn capture_untracked(
    runner: &ConfinedRunner<'_>,
    diff: &mut StructuredDiff,
) -> Result<Vec<GitPath>, GitAcquireError> {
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
        runner.options().byte_budget,
    )?;
    for raw in listing.split(|&b| b == 0).filter(|p| !p.is_empty()) {
        let path = GitPath::from_bytes(raw.to_vec());
        if raw.ends_with(b"/") {
            omitted_untracked.push(path);
            continue;
        }
        let file = os_arg(&path)?;
        let entry = runner.cwd().join(&file);
        if std::fs::symlink_metadata(&entry).is_ok_and(|found| found.file_type().is_symlink())
            && std::fs::metadata(&entry).is_ok_and(|target| target.is_dir())
        {
            return Err(GitAcquireError::FileRefused {
                side: "untracked",
                detail: format!(
                    "`{}` is a symbolic link to a directory, which is not reviewed as a link while it is untracked: ignore it, remove it, or stage it (a staged link is reviewed as a link)",
                    path.display_lossy()
                ),
            });
        }
        let remaining = runner
            .options()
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
                    "`--no-index` output for untracked `{}` is not a single addition of that path",
                    path.display_lossy()
                ),
            });
        }
    }
    Ok(omitted_untracked)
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

    #[test]
    fn default_options_use_best_effort_confinement() {
        let opts = GitAcquireOptions::default();
        assert_eq!(opts.confinement, GitConfinement::BestEffort);
        assert_eq!(opts.bwrap_program, OsStr::new("/usr/bin/bwrap"));
    }

    #[test]
    fn shared_index_name_accepts_only_sha1_and_sha256_lowercase_hex() {
        let sha1 = format!("sharedindex.{}", "a".repeat(40));
        let sha256 = format!("sharedindex.{}", "0123456789abcdef".repeat(4));
        assert!(is_shared_index_name(OsStr::new(&sha1)));
        assert!(is_shared_index_name(OsStr::new(&sha256)));
        assert!(!is_shared_index_name(OsStr::new("sharedindex.")));
        assert!(!is_shared_index_name(OsStr::new(&format!(
            "sharedindex.{}",
            "A".repeat(40)
        ))));
        assert!(!is_shared_index_name(OsStr::new(&format!(
            "sharedindex.{}",
            "a".repeat(39)
        ))));
        assert!(!is_shared_index_name(OsStr::new("index")));
    }

    #[test]
    fn private_git_runtime_creates_owner_private_dir_and_drops_it() {
        let rt = PrivateGitRuntime::create().unwrap();
        let path = rt.dir.clone();
        assert!(path.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::symlink_metadata(&path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o700, "private runtime dir must be 0700");
        }
        drop(rt);
        assert!(
            !path.exists(),
            "private runtime dir must be removed on drop"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn build_bwrap_args_emits_isolation_snapshot_overmounts_and_single_rw_private_dir() {
        let mounts = ConfinementMounts {
            top: PathBuf::from("/workspace/repo"),
            common_dir: PathBuf::from("/workspace/common.git"),
            git_dir: PathBuf::from("/workspace/wt.git"),
            common_dir_entries: vec![OsString::from("HEAD"), OsString::from("objects")],
            git_dir_entries: vec![OsString::from("HEAD"), OsString::from("commondir")],
            private_dir: PathBuf::from("/tmp/ddf-git-priv-1-0"),
            snap_config: Some(PathBuf::from("/tmp/ddf-git-priv-1-0/snap-config")),
            snap_worktree_config: Some(PathBuf::from("/tmp/ddf-git-priv-1-0/snap-config.worktree")),
            extra_ro_binds: vec![PathBuf::from("/workspace/submod.git")],
        };
        let args = build_bwrap_args(
            &mounts,
            &mounts.top,
            OsStr::new("/opt/custom/bin/git"),
            &[OsStr::new("diff"), OsStr::new("HEAD")],
        )
        .unwrap();
        let as_str: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();

        let has_flag = |flag: &str| as_str.iter().any(|s| s == flag);
        let pair_pos = |a: &str, b: &str| as_str.windows(2).position(|w| w[0] == a && w[1] == b);
        let triple_pos = |a: &str, b: &str, c: &str| {
            as_str
                .windows(3)
                .position(|w| w[0] == a && w[1] == b && w[2] == c)
        };
        assert!(
            has_flag("--unshare-net")
                && has_flag("--unshare-pid")
                && has_flag("--unshare-ipc")
                && has_flag("--unshare-uts")
                && pair_pos("--cap-drop", "ALL").is_some()
                && has_flag("--die-with-parent")
        );
        assert!(has_flag("--new-session"));
        assert!(pair_pos("--proc", "/proc").is_some());
        assert!(pair_pos("--dev", "/dev").is_some());
        assert!(triple_pos("--ro-bind", "/usr", "/usr").is_some());
        assert!(triple_pos("--ro-bind", "/opt/custom/bin", "/opt/custom/bin").is_some());

        let top_pos = triple_pos("--ro-bind", "/workspace/repo", "/workspace/repo").unwrap();
        let extra_pos = triple_pos(
            "--ro-bind",
            "/workspace/submod.git",
            "/workspace/submod.git",
        )
        .unwrap();
        let common_tmpfs = pair_pos("--tmpfs", "/workspace/common.git").unwrap();
        let common_obj = triple_pos(
            "--ro-bind",
            "/workspace/common.git/objects",
            "/workspace/common.git/objects",
        )
        .unwrap();
        let snap_cfg_pos = triple_pos(
            "--ro-bind",
            "/tmp/ddf-git-priv-1-0/snap-config",
            "/workspace/common.git/config",
        )
        .unwrap();
        let common_ro = pair_pos("--remount-ro", "/workspace/common.git").unwrap();
        let git_tmpfs = pair_pos("--tmpfs", "/workspace/wt.git").unwrap();
        let snap_wt_pos = triple_pos(
            "--ro-bind",
            "/tmp/ddf-git-priv-1-0/snap-config.worktree",
            "/workspace/wt.git/config.worktree",
        )
        .unwrap();
        let git_ro = pair_pos("--remount-ro", "/workspace/wt.git").unwrap();
        assert!(top_pos < extra_pos && extra_pos < common_tmpfs);
        assert!(common_tmpfs < common_obj && common_obj < snap_cfg_pos && snap_cfg_pos < common_ro);
        assert!(common_ro < git_tmpfs && git_tmpfs < snap_wt_pos && snap_wt_pos < git_ro);

        let bind_positions: Vec<usize> = as_str
            .iter()
            .enumerate()
            .filter_map(|(i, s)| (s == "--bind").then_some(i))
            .collect();
        assert_eq!(bind_positions.len(), 1, "only private_dir may be writable");
        let priv_pos = bind_positions[0];
        assert_eq!(as_str[priv_pos + 1], "/tmp/ddf-git-priv-1-0");
        assert_eq!(as_str[priv_pos + 2], "/tmp/ddf-git-priv-1-0");
        assert!(priv_pos > snap_cfg_pos && priv_pos > snap_wt_pos);
        assert_eq!(
            &as_str[as_str.len() - 6..],
            [
                "--chdir",
                "/workspace/repo",
                "--",
                "/opt/custom/bin/git",
                "diff",
                "HEAD"
            ]
        );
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

    /// Every Git call runs with the system attributes file off (`GIT_ATTR_NOSYSTEM=1`): a stub
    /// Git prints what it was given.
    #[test]
    fn every_git_call_runs_with_the_system_attributes_file_off() {
        let (dir, options) = stub("attrnosystem", "printf '%s' \"$GIT_ATTR_NOSYSTEM\"\n");
        let runner = Runner {
            options: &options,
            cwd: dir.path().to_path_buf(),
            deadline: deadline_after(options.time_limit),
            config_env: Vec::new(),
        };
        let mut seen = runner.run("stub", &[], &[0], 100);
        for _ in 0..100 {
            match &seen {
                Err(GitAcquireError::Spawn { detail, .. }) if detail.contains("os error 26") => {
                    pause_for_busy_stub();
                    seen = runner.run("stub", &[], &[0], 100);
                }
                _ => break,
            }
        }
        assert_eq!(seen, Ok(b"1".to_vec()));
    }

    #[test]
    fn polling_backs_off_from_one_millisecond_to_twenty() {
        let ms = std::time::Duration::from_millis;
        assert_eq!(next_pause(ms(1)), ms(2));
        assert_eq!(next_pause(ms(8)), ms(16));
        assert_eq!(next_pause(ms(16)), ms(20));
        assert_eq!(next_pause(ms(20)), ms(20));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn discovery_stops_before_a_ceiling_but_checks_its_starting_directory() {
        let dir = Scratch::new("discovery-ceiling");
        let root = dir.join("hidden");
        let child = root.join("notes");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir(&child).unwrap();
        std::fs::create_dir(dir.join("other")).unwrap();
        let options = GitAcquireOptions {
            env: vec![(
                OsString::from("GIT_CEILING_DIRECTORIES"),
                dir.join("other/../hidden").into_os_string(),
            )],
            ..GitAcquireOptions::default()
        };
        let root = std::fs::canonicalize(root).unwrap();
        let (cwd, binds) = collect_discovery_ro_binds(&child, &options);
        assert!(binds.contains(&cwd));
        assert!(!binds.contains(&root));
        let (_, binds) = collect_discovery_ro_binds(&root, &options);
        assert!(binds.contains(&root));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn confinement_helpers_enforce_bind_filter_program_validation_and_arg_bounds() {
        let dir = Scratch::new("confinement-helpers");
        let git_dir = dir.path().join("dot-git");
        std::fs::create_dir(&git_dir).unwrap();
        std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::create_dir(git_dir.join("objects")).unwrap();
        std::fs::write(git_dir.join("config"), "[core]\n").unwrap();
        std::fs::write(git_dir.join("config.worktree"), "[core]\n").unwrap();
        std::fs::write(git_dir.join("index.lock"), "").unwrap();
        std::os::unix::fs::symlink(git_dir.join("HEAD"), git_dir.join("evil_link")).unwrap();

        let entries = collect_git_dir_bind_entries(&git_dir);
        assert_eq!(
            entries,
            vec![OsString::from("HEAD"), OsString::from("objects")]
        );

        assert!(matches!(
            validate_bwrap_program(OsStr::new("")),
            Err(GitAcquireError::ConfinementUnavailable { .. })
        ));
        assert!(matches!(
            validate_bwrap_program(OsStr::new("bwrap")),
            Err(GitAcquireError::ConfinementUnavailable { .. })
        ));
        assert!(matches!(
            validate_bwrap_program(dir.path().as_os_str()),
            Err(GitAcquireError::ConfinementUnavailable { .. })
        ));
        let non_exec = dir.path().join("non-exec-bwrap");
        std::fs::write(&non_exec, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&non_exec, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(
            validate_bwrap_program(non_exec.as_os_str()),
            Err(GitAcquireError::ConfinementUnavailable { .. })
        ));

        let fake_bwrap = dir.path().join("fake-bwrap");
        std::fs::write(&fake_bwrap, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&fake_bwrap, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            validate_bwrap_program(fake_bwrap.as_os_str()).unwrap(),
            fake_bwrap
        );

        let opts = GitAcquireOptions {
            confinement: GitConfinement::BestEffort,
            bwrap_program: fake_bwrap.into_os_string(),
            ..GitAcquireOptions::default()
        };
        let future = deadline_after(std::time::Duration::from_secs(5));
        assert!(resolve_confinement(&opts, future).unwrap());
        let expired = deadline_after(std::time::Duration::ZERO);
        assert!(!resolve_confinement(&opts, expired).unwrap());

        check_bounded_reads(&dir, future);
        let same_dirs = RepositoryDirs {
            top: dir.path().to_path_buf(),
            git_dir: git_dir.clone(),
            common_dir: git_dir,
            has_alternates: false,
        };
        check_config_mounts(&dir, &same_dirs);
        let outside = Scratch::new("r2-escape-outside");
        check_config_includes(&dir, &same_dirs, &outside);
        check_nested_mounts(&dir, &same_dirs);
        check_include_paths(&dir, &same_dirs, &outside);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn read_only_mounts_do_not_duplicate_existing_binds() {
        // Same-dir worktree config + /tmp git binary + extra_ro_binds deduplication.
        let same_mounts = ConfinementMounts {
            private_dir: PathBuf::from("/tmp/priv"),
            top: PathBuf::from("/repo"),
            common_dir: PathBuf::from("/repo/.git"),
            git_dir: PathBuf::from("/repo/.git"),
            common_dir_entries: vec![OsString::from("HEAD")],
            git_dir_entries: Vec::new(),
            snap_config: Some(PathBuf::from("/tmp/priv/snap-config")),
            snap_worktree_config: Some(PathBuf::from("/tmp/priv/snap-config.worktree")),
            extra_ro_binds: vec![
                PathBuf::from("/tmp/priv/sub"),
                PathBuf::from("/repo/sub"),
                PathBuf::from("/repo/.git/objects"),
                PathBuf::from("/opt/shared-objects"),
            ],
        };
        let argv = build_bwrap_args(
            &same_mounts,
            Path::new("/repo"),
            OsStr::new("/tmp/my-git-stub"),
            &[OsStr::new("status")],
        )
        .unwrap();
        let has_ro_pair = |src: &str, dst: &str| {
            argv.windows(3).any(|w| {
                w[0] == OsStr::new("--ro-bind")
                    && w[1] == OsStr::new(src)
                    && w[2] == OsStr::new(dst)
            })
        };
        assert!(has_ro_pair("/tmp/my-git-stub", "/tmp/my-git-stub"));
        assert!(!has_ro_pair("/tmp", "/tmp"));
        assert!(has_ro_pair(
            "/tmp/priv/snap-config.worktree",
            "/repo/.git/config.worktree"
        ));
        assert!(has_ro_pair("/opt/shared-objects", "/opt/shared-objects"));
        assert!(!has_ro_pair("/tmp/priv/sub", "/tmp/priv/sub"));
        assert!(!has_ro_pair("/repo/sub", "/repo/sub"));
        assert!(!has_ro_pair("/repo/.git/objects", "/repo/.git/objects"));

        // Linked worktree distinct git_dir deduplication in extra_ro_binds.
        let linked_mounts = ConfinementMounts {
            private_dir: PathBuf::from("/tmp/priv"),
            top: PathBuf::from("/wt"),
            common_dir: PathBuf::from("/main/.git"),
            git_dir: PathBuf::from("/main/.git/worktrees/wt"),
            common_dir_entries: vec![OsString::from("HEAD")],
            git_dir_entries: vec![OsString::from("HEAD")],
            snap_config: None,
            snap_worktree_config: None,
            extra_ro_binds: vec![
                PathBuf::from("/main/.git/worktrees/wt/logs"),
                PathBuf::from("/opt/alt-objects"),
            ],
        };
        let linked_argv = build_bwrap_args(
            &linked_mounts,
            Path::new("/wt"),
            OsStr::new("/usr/bin/git"),
            &[OsStr::new("status")],
        )
        .unwrap();
        let has_linked_ro = |src: &str| {
            linked_argv
                .windows(3)
                .any(|w| w[0] == OsStr::new("--ro-bind") && w[1] == OsStr::new(src))
        };
        assert!(has_linked_ro("/opt/alt-objects"));
        assert!(!has_linked_ro("/main/.git/worktrees/wt/logs"));
    }

    #[cfg(target_os = "linux")]
    fn check_bounded_reads(dir: &Scratch, future: std::time::Instant) {
        // Constants, symlink target classification, bounded reads, snapshot_configs,
        // failing bwrap probe, and build_exec_context linked vs non-linked entry lists.
        assert_eq!(MAX_PRIVATE_INDEX_BYTES, 134_217_728);
        assert_eq!(MAX_CONFIG_SNAPSHOT_BYTES, 4_194_304);
        assert_eq!(MAX_HEAD_SNAPSHOT_BYTES, 65_536);

        assert!(is_usr_symlink_target(Path::new("usr")));
        assert!(is_usr_symlink_target(Path::new("usr/bin")));
        assert!(is_usr_symlink_target(Path::new("/usr")));
        assert!(is_usr_symlink_target(Path::new("/usr/lib64")));
        assert!(!is_usr_symlink_target(Path::new("usr2/bin")));
        assert!(!is_usr_symlink_target(Path::new("/etc/alternatives")));

        let bounded_file = dir.path().join("exact-four.bin");
        std::fs::write(&bounded_file, b"abcd").unwrap();
        assert_eq!(
            read_regular_nofollow_bounded_with_mtime(&bounded_file, 4)
                .unwrap()
                .unwrap()
                .bytes,
            b"abcd"
        );
        assert!(matches!(
            read_regular_nofollow_bounded_with_mtime(&bounded_file, 3),
            Err(GitAcquireError::BudgetExceeded { limit_bytes: 3 })
        ));
        assert!(
            read_regular_nofollow_bounded_with_mtime(&dir.path().join("missing-file"), 16)
                .unwrap()
                .is_none()
        );
        // Traversing through a regular file triggers ENOTDIR (not NotFound) -> FileUnreadable.
        assert!(matches!(
            read_regular_nofollow_bounded_with_mtime(&bounded_file.join("child"), 16),
            Err(GitAcquireError::FileUnreadable { .. })
        ));

        let failing_bwrap = dir.path().join("fail-bwrap");
        std::fs::write(&failing_bwrap, "#!/bin/sh\necho denied >&2\nexit 1\n").unwrap();
        std::fs::set_permissions(&failing_bwrap, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(run_bwrap_probe(&failing_bwrap, future).is_err());
        assert!(probe_bwrap(&failing_bwrap, future).is_err());
    }

    #[cfg(target_os = "linux")]
    fn check_config_mounts(dir: &Scratch, same_dirs: &RepositoryDirs) {
        let mut rt = PrivateGitRuntime::create().unwrap();
        let default_opts = GitAcquireOptions::default();
        rt.snapshot_configs(same_dirs, &default_opts).unwrap();
        assert_eq!(
            std::fs::read(rt.snap_config.as_ref().unwrap()).unwrap(),
            b"[core]\n"
        );
        assert_eq!(
            std::fs::read(rt.snap_worktree_config.as_ref().unwrap()).unwrap(),
            b"[core]\n"
        );

        let same_ctx = build_exec_context(same_dirs, &rt, &default_opts, true);
        let Some(BwrapExecMode::Full(same_bwrap)) = same_ctx.bwrap.as_ref() else {
            panic!("expected Full bwrap mounts");
        };
        assert_eq!(same_bwrap.git_dir_entries, Vec::<OsString>::new());

        let wt_git_dir = dir.path().join("wt-git");
        std::fs::create_dir(&wt_git_dir).unwrap();
        std::fs::write(wt_git_dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let linked_dirs = RepositoryDirs {
            top: dir.path().to_path_buf(),
            git_dir: wt_git_dir,
            common_dir: same_dirs.common_dir.clone(),
            has_alternates: false,
        };
        let linked_ctx = build_exec_context(&linked_dirs, &rt, &default_opts, true);
        let Some(BwrapExecMode::Full(linked_bwrap)) = linked_ctx.bwrap.as_ref() else {
            panic!("expected Full bwrap mounts");
        };
        assert_eq!(linked_bwrap.git_dir_entries, vec![OsString::from("HEAD")]);
    }

    #[cfg(target_os = "linux")]
    fn check_config_includes(dir: &Scratch, same_dirs: &RepositoryDirs, outside_dir: &Scratch) {
        let git_dir = &same_dirs.git_dir;
        let default_opts = GitAcquireOptions::default();
        // R2-B1 & R2-B2 regressions:
        // (1) Forbidden broad/pseudo-fs extra_ro_binds (`/`, `/proc`, `/dev`, `/sys`, `/run`) are dropped.
        assert!(is_forbidden_bwrap_ro_bind(Path::new("/")));
        assert!(is_forbidden_bwrap_ro_bind(Path::new("/proc")));
        assert!(is_forbidden_bwrap_ro_bind(Path::new("/dev")));
        assert!(is_forbidden_bwrap_ro_bind(Path::new("/sys")));
        assert!(is_forbidden_bwrap_ro_bind(Path::new("/run")));
        assert!(!is_forbidden_bwrap_ro_bind(Path::new("/opt/sub-git")));

        // (2) UTF-8 BOM + `[include]` and legacy dotted `[includeIf.gitdir:/x/]` ARE rewritten.
        std::fs::write(
            git_dir.join("config"),
            b"\xef\xbb\xbf[include]\n\tpath = extra.cfg\n[includeIf.gitdir:/x/]\n\tpath = dotted.cfg\n",
        )
        .unwrap();
        let mut rt_bom = PrivateGitRuntime::create().unwrap();
        rt_bom.snapshot_configs(same_dirs, &default_opts).unwrap();
        let snap_bom = std::fs::read_to_string(rt_bom.snap_config.as_ref().unwrap()).unwrap();
        assert!(
            snap_bom.contains("snap-inc-0") && snap_bom.contains("snap-inc-1"),
            "BOM + dotted includeIf must be rewritten: {snap_bom}"
        );

        // (3) Multi-header `[core][include]` on one line is refused fail-closed.
        std::fs::write(
            git_dir.join("config"),
            b"[core][include]\n\tpath = extra.cfg\n",
        )
        .unwrap();
        let mut rt_multi = PrivateGitRuntime::create().unwrap();
        assert!(matches!(
            rt_multi.snapshot_configs(same_dirs, &default_opts),
            Err(GitAcquireError::FileRefused { .. })
        ));

        // (4) Intermediate working-tree symlink escaping outside repo is refused fail-closed.
        std::fs::write(outside_dir.path().join("secret.cfg"), b"[core]\n").unwrap();
        let linkdir = dir.path().join("linkdir");
        std::os::unix::fs::symlink(outside_dir.path(), &linkdir).unwrap();
        std::fs::write(
            git_dir.join("config"),
            b"[include]\n\tpath = ../linkdir/secret.cfg\n",
        )
        .unwrap();
        let mut rt_esc = PrivateGitRuntime::create().unwrap();
        assert!(matches!(
            rt_esc.snapshot_configs(same_dirs, &default_opts),
            Err(GitAcquireError::FileRefused { .. })
        ));
        std::fs::write(git_dir.join("config"), b"[core]\n").unwrap();
    }

    #[cfg(target_os = "linux")]
    fn check_nested_mounts(dir: &Scratch, same_dirs: &RepositoryDirs) {
        let git_dir = &same_dirs.git_dir;
        let default_opts = GitAcquireOptions::default();
        // B1 Path 2 regression: nested `common_dir.starts_with(&git_dir)` must mount parent
        // `git_dir` BEFORE child `common_dir` and skip host `common` entry so `snap-config` is
        // never shadowed.
        let nested_mounts = ConfinementMounts {
            private_dir: PathBuf::from("/tmp/priv"),
            top: PathBuf::from("/repo"),
            git_dir: PathBuf::from("/repo/.git"),
            common_dir: PathBuf::from("/repo/.git/common"),
            git_dir_entries: vec![OsString::from("HEAD"), OsString::from("common")],
            common_dir_entries: vec![OsString::from("objects")],
            snap_config: Some(PathBuf::from("/tmp/priv/snap-config")),
            snap_worktree_config: Some(PathBuf::from("/tmp/priv/snap-config.worktree")),
            extra_ro_binds: Vec::new(),
        };
        let nested_argv = build_bwrap_args(
            &nested_mounts,
            Path::new("/repo"),
            OsStr::new("/usr/bin/git"),
            &[OsStr::new("diff")],
        )
        .unwrap();
        let pos = |flag: &str, val: &str| {
            nested_argv
                .windows(2)
                .position(|w| w[0] == OsStr::new(flag) && w[1] == OsStr::new(val))
        };
        let git_tmpfs = pos("--tmpfs", "/repo/.git").expect("git_dir tmpfs");
        let common_tmpfs = pos("--tmpfs", "/repo/.git/common").expect("common_dir tmpfs");
        let snap_cfg = nested_argv
            .windows(3)
            .position(|w| {
                w[0] == OsStr::new("--ro-bind")
                    && w[1] == OsStr::new("/tmp/priv/snap-config")
                    && w[2] == OsStr::new("/repo/.git/common/config")
            })
            .expect("snap-config over-mount");
        assert!(git_tmpfs < common_tmpfs && common_tmpfs < snap_cfg);
        assert!(
            !nested_argv
                .windows(3)
                .any(|w| w[0] == OsStr::new("--ro-bind") && w[1] == OsStr::new("/repo/.git/common")),
            "host common_dir must never be bind-mounted directly over child tmpfs"
        );
        // R3-2: `is_forbidden_bwrap_ro_bind` normalizes `..` first, `build_bwrap_args` refuses
        // forbidden `mounts.top`, and `parse_discovered_dirs` refuses forged `core.worktree = /`.
        assert!(is_forbidden_bwrap_ro_bind(Path::new("/usr/..")));
        assert!(is_forbidden_bwrap_ro_bind(Path::new("/usr/../proc")));
        assert!(is_forbidden_bwrap_ro_bind(Path::new("/opt/../dev/null")));
        let mut bad_mounts = nested_mounts.clone();
        bad_mounts.top = PathBuf::from("/");
        assert!(matches!(
            build_bwrap_args(
                &bad_mounts,
                Path::new("/"),
                OsStr::new("/usr/bin/git"),
                &[OsStr::new("diff")],
            ),
            Err(GitAcquireError::FileRefused { .. })
        ));
        let forged_out = format!("/\n{}\n{}\n", git_dir.display(), git_dir.display());
        assert!(matches!(
            parse_discovered_dirs(dir.path(), forged_out.as_bytes(), &default_opts, true),
            Err(GitAcquireError::FileRefused { .. })
        ));
        assert!(matches!(
            parse_discovered_dirs(dir.path(), forged_out.as_bytes(), &default_opts, false),
            Err(GitAcquireError::FileRefused { .. })
        ));
    }

    #[cfg(target_os = "linux")]
    fn check_include_paths(dir: &Scratch, same_dirs: &RepositoryDirs, outside_dir: &Scratch) {
        let git_dir = &same_dirs.git_dir;
        let default_opts = GitAcquireOptions::default();
        // R3-1, R3-2, R3-3 regressions:
        // R3-1: Non-UTF-8 bytes on `[include]` / `[core][include]` / `[includeIf]` header lines
        // fail closed while non-UTF-8 `[filter "\xff"]` headers still pass through for filter
        // census UTF-8 refusal.
        for payload in [
            b"[include] # \xff\n\tpath = extra.cfg\n".as_slice(),
            b"[core][include] # \xff\n\tpath = extra.cfg\n".as_slice(),
            b"[includeIf \"gitdir:\xff/..\"]\n\tpath = extra.cfg\n".as_slice(),
        ] {
            std::fs::write(git_dir.join("config"), payload).unwrap();
            let mut rt_nonutf = PrivateGitRuntime::create().unwrap();
            assert!(matches!(
                rt_nonutf.snapshot_configs(same_dirs, &default_opts),
                Err(GitAcquireError::FileRefused { .. })
            ));
        }
        std::fs::write(
            git_dir.join("config"),
            b"[filter \"\xff\"]\n\tclean = cat\n",
        )
        .unwrap();
        let mut rt_nonutf_filter = PrivateGitRuntime::create().unwrap();
        rt_nonutf_filter
            .snapshot_configs(same_dirs, &default_opts)
            .unwrap();
        std::fs::write(git_dir.join("config"), b"[core]\n").unwrap();

        // R3-3 + Claude Sonnet closure finding #1: Dangling intermediate symlink, `sublink/..`
        // lexical collapse, AND `/nonexistent/../<top>/linkdir/secret.cfg` re-entry bypass are all
        // refused fail-closed.
        let dangling_link = dir.path().join("dangling_link");
        std::os::unix::fs::symlink(
            outside_dir.path().join("does-not-exist-yet"),
            &dangling_link,
        )
        .unwrap();
        let reenter_escape = format!(
            "[include]\n\tpath = /nonexistent-ddf-probe/..{}/linkdir/secret.cfg\n",
            dir.path().display()
        );
        for cfg in [
            b"[include]\n\tpath = ../dangling_link/secret.cfg\n".as_slice(),
            b"[include]\n\tpath = ../linkdir/../extra.cfg\n".as_slice(),
            reenter_escape.as_bytes(),
        ] {
            std::fs::write(git_dir.join("config"), cfg).unwrap();
            let mut rt_sym = PrivateGitRuntime::create().unwrap();
            assert!(matches!(
                rt_sym.snapshot_configs(same_dirs, &default_opts),
                Err(GitAcquireError::FileRefused { .. })
            ));
        }
        std::fs::write(git_dir.join("config"), b"[core]\n").unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn confinement_environment_values_are_exact() {
        // B3 Path 2 regression: strict fail-closed `DDF_CONFINED_GIT` parser.
        assert_eq!(
            GitConfinement::parse_env_value(OsStr::new("1")).unwrap(),
            GitConfinement::Required
        );
        assert_eq!(
            GitConfinement::parse_env_value(OsStr::new("required")).unwrap(),
            GitConfinement::Required
        );
        assert_eq!(
            GitConfinement::parse_env_value(OsStr::new("true")).unwrap(),
            GitConfinement::Required
        );
        assert_eq!(
            GitConfinement::parse_env_value(OsStr::new("0")).unwrap(),
            GitConfinement::Off
        );
        assert_eq!(
            GitConfinement::parse_env_value(OsStr::new("off")).unwrap(),
            GitConfinement::Off
        );
        assert_eq!(
            GitConfinement::parse_env_value(OsStr::new("false")).unwrap(),
            GitConfinement::Off
        );
        assert_eq!(
            GitConfinement::parse_env_value(OsStr::new("best_effort")).unwrap(),
            GitConfinement::BestEffort
        );
        for invalid in ["", "1\n", "yes", "REQUIRED", "2"] {
            assert!(matches!(
                GitConfinement::parse_env_value(OsStr::new(invalid)),
                Err(GitAcquireError::ConfinementUnavailable { .. })
            ));
        }
    }
}
