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
    AllowanceScope, Runner, deadline_after, index_record, neutral_filters, path_from_bytes,
    repository_filters_off, too_large, unprotected_filter_names,
};
use crate::places::registered_trees;
use crate::ref_store::{Unseen, logs_seen, refs_seen};
use crate::{GitAcquireError, GitAcquireOptions};
use std::ffi::{OsStr, OsString};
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

/// The most bytes of `git ls-files -t` that are read to look for skip-worktree marks.
const INDEX_LISTING_CAP: usize = 64 * 1024 * 1024;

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

/// The readings of this module: each is of something a patch or a judgement needs, and an answer over
/// its limit is that reading's ([`GitAcquireError::ResponseTooLarge`]), never the patch's.
impl Runner<'_> {
    /// [`Runner::run_reading`] so named.
    fn read_from(
        &self,
        command: &'static str,
        args: &[&OsStr],
        ok_codes: &[i32],
        budget: usize,
        input: &Path,
    ) -> Result<Vec<u8>, GitAcquireError> {
        self.run_reading(command, args, ok_codes, budget, input)
            .map_err(|error| too_large(command, error))
    }

    /// [`Runner::commit_id`] so named.
    fn commit(&self, rev: &str) -> Result<Option<String>, GitAcquireError> {
        self.commit_id(rev)
            .map_err(|error| too_large("git rev-parse", error))
    }

    /// [`Runner::output_code`] so named.
    fn code(
        &self,
        command: &'static str,
        args: &[&OsStr],
        ok_codes: &[i32],
    ) -> Result<i32, GitAcquireError> {
        self.output_code(command, args, ok_codes)
            .map_err(|error| too_large(command, error))
    }
}

/// Git's answer to `command` has a part that is not in the form Git writes (package NOANS of
/// 0.11.2, register KI-489): no answer, and not a repository with more than a hook reads, which
/// was kept for the whole session.
fn malformed(command: &'static str) -> GitAcquireError {
    GitAcquireError::NoAnswer {
        command,
        detail: "a part of it is not in the form Git writes",
    }
}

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
        object_format: line(inside.read(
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
    /// The paths the repository's own index lists, as Git wrote them.
    indexed: Vec<Vec<u8>>,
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
    let mut bytes = runner.read(command, args, ok_codes, 64 * 1024)?;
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

/// The paths the index of the repository `inside` runs in lists, or
/// [`JudgePatchError::SkipWorktree`] when it marks any of them skip-worktree.
fn indexed_paths(inside: &Runner) -> Result<Vec<Vec<u8>>, JudgePatchError> {
    // `-t` tags each path; `S` is skip-worktree. `--sparse` keeps a sparse index as it is.
    let listing = inside.read(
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
    // Each entry is a tag, a space and the path.
    Ok(listing
        .split(|byte| *byte == 0)
        .filter_map(|entry| entry.get(2..))
        .filter(|path| !path.is_empty())
        .map(<[u8]>::to_vec)
        .collect())
}

fn source(
    repo: &Path,
    base: &str,
    options: &GitAcquireOptions,
    deadline: std::time::Instant,
    scope: &AllowanceScope,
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
    let base = match inside.commit(base) {
        Ok(Some(id)) => id,
        Ok(None) | Err(GitAcquireError::InvalidSelection { .. }) => {
            return Err(JudgePatchError::NoBase);
        }
        Err(other) => return Err(other.into()),
    };
    let indexed = indexed_paths(&inside)?;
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
    outside.read(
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
/// working tree has a file there: what `git add --all` left out because an ignore rule names
/// it. A path the working tree does not have is not one of them: the judged state is the
/// working tree.
fn left_out(from: &Source, staged: &[u8]) -> Vec<Vec<u8>> {
    let staged: std::collections::BTreeSet<&[u8]> = staged
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .collect();
    from.indexed
        .iter()
        .filter(|path| !staged.contains(path.as_slice()))
        .filter(|path| {
            std::fs::symlink_metadata(from.root.join(path_from_bytes((*path).clone()))).is_ok()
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
    staging.read(
        "git read-tree",
        &[OsStr::new("read-tree"), OsStr::new(&from.base)],
        &[0],
        4096,
    )?;
    let nested = leave_nested_out(&staging, repository, &from.indexed)?;
    let added = staging.read(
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
        // (a configuration hook, a refused Git or a start the descriptor reading refused is
        // returned as it is, and no later Git command
        // runs: review of lane CFGHOOK, Vesper's answer 9, conditions 1 and 3)
        if error.refuses_the_read() {
            return Err(JudgePatchError::Failed(error));
        }
        let (paths, whole) = match opens {
            Some(opens) => unreadable_paths(from, &staging, opens, deadline)?,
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
    // What the repository's index holds is in the next commit, whatever an ignore rule says.
    let staged = staging.read(
        "git ls-files",
        &[OsStr::new("ls-files"), OsStr::new("-z")],
        &[0],
        INDEX_LISTING_CAP,
    )?;
    let forced = left_out(from, &staged);
    if !forced.is_empty() {
        let list = scratch.join("indexed-paths");
        let mut bytes = Vec::new();
        for path in &forced {
            bytes.extend_from_slice(path);
            bytes.push(0);
        }
        std::fs::write(&list, bytes)
            .map_err(|e| refused(format!("cannot prepare the scratch directory: {e}")))?;
        let mut from_file = OsString::from("--pathspec-from-file=");
        from_file.push(list.as_os_str());
        staging.read(
            "git add",
            &[
                OsStr::new("--literal-pathspecs"),
                OsStr::new("add"),
                OsStr::new("--force"),
                from_file.as_os_str(),
                OsStr::new("--pathspec-file-nul"),
            ],
            &[0],
            64 * 1024,
        )?;
    }
    let tree = line(staging.read("git write-tree", &[OsStr::new("write-tree")], &[0], 4096)?)?;
    Ok((tree, nested))
}

/// The most paths [`unreadable_paths`] looks at.
const UNREADABLE_LOOKED: usize = 1_000_000;

/// Whether the account can open the regular file at a path, as [`judge_patch_probed`]'s caller
/// asks it (without following a final link and without waiting).
pub type Opens<'a> = &'a dyn Fn(&std::path::Path) -> bool;

/// The files `git add --all` would stage that this account cannot open, and whether all were
/// looked at: of the paths the repository's index lists and the untracked ones `staging`
/// lists, each that is a regular file by `symlink_metadata` and that `opens` refuses.
fn unreadable_paths(
    from: &Source,
    staging: &Runner,
    opens: Opens<'_>,
    deadline: std::time::Instant,
) -> Result<(Vec<std::path::PathBuf>, bool), GitAcquireError> {
    let others = staging
        .read(
            "git ls-files",
            &[
                OsStr::new("ls-files"),
                OsStr::new("--others"),
                OsStr::new("--exclude-standard"),
                OsStr::new("-z"),
            ],
            &[0],
            INDEX_LISTING_CAP,
        )
        .or_else(|error| {
            // (a refused Git, a start the descriptor reading refused, or a reading with no answer
            // is the caller's refusal, never an empty listing)
            if error.refuses_the_read() || error.has_no_answer() {
                Err(error)
            } else {
                Ok(Vec::new())
            }
        })?;
    let untracked = others
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty() && !path.ends_with(b"/"));
    let paths = from.indexed.iter().map(Vec::as_slice).chain(untracked);
    Ok(unreadable_among(
        &from.root,
        paths,
        opens,
        UNREADABLE_LOOKED,
        deadline,
    ))
}

/// Of `paths` under `root`, the regular files (by `symlink_metadata`: no link is followed, and
/// a FIFO, a socket or a device is never opened) that `opens` refuses, and whether every path
/// was looked at: at most `cap`, and none once `deadline` has passed (checked every 64).
/// Nothing is read from a file.
fn unreadable_among<'a>(
    root: &std::path::Path,
    paths: impl Iterator<Item = &'a [u8]>,
    opens: Opens<'_>,
    cap: usize,
    deadline: std::time::Instant,
) -> (Vec<std::path::PathBuf>, bool) {
    let mut found = Vec::new();
    for (at, path) in paths.enumerate() {
        if at >= cap || (at % 64 == 0 && deadline_after(std::time::Duration::ZERO) >= deadline) {
            return (found, false);
        }
        let path = path_from_bytes(path.to_vec());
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
    indexed: &[Vec<u8>],
) -> Result<Vec<std::path::PathBuf>, GitAcquireError> {
    use std::io::Write as _;
    let others = staging.read(
        "git ls-files",
        &[
            OsStr::new("ls-files"),
            OsStr::new("--others"),
            OsStr::new("--exclude-standard"),
            OsStr::new("-z"),
        ],
        &[0],
        INDEX_LISTING_CAP,
    )?;
    let nested: Vec<&[u8]> = others
        .split(|byte| *byte == 0)
        .filter_map(|entry| entry.strip_suffix(b"/"))
        // One the repository's own index holds is the project's: it is staged like any path.
        .filter(|path| !indexed.iter().any(|held| held == path))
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
    let empty_tree = line(outside.read(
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
    // (the one reading whose size is the size of the patch)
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
    let from = source(repo, base, options, deadline, &scope)?;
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
    let from = source(repo, base, options, deadline, &scope)?;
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
    let entries = inside.read(
        "git ls-files",
        &[
            OsStr::new("ls-files"),
            OsStr::new("--stage"),
            OsStr::new("-z"),
        ],
        &[0],
        INDEX_LISTING_CAP,
    )?;
    // An entry of a stage other than 0 is one side of a conflict: `<mode> <id> <stage>\t<path>`.
    let unmerged = entries.split(|byte| *byte == 0).any(|entry| {
        entry
            .iter()
            .position(|byte| *byte == b'\t')
            .and_then(|tab| tab.checked_sub(1))
            .is_some_and(|stage| entry[stage] != b'0')
    });
    if unmerged {
        return Err(JudgePatchError::Unmerged);
    }
    // An entry made with `git add -N` says that a path will be added and holds no content:
    // a commit leaves it out, so it is no staged content. It was read as a staged empty
    // file (fifth independent review of the hooks, HR5-L-1). Git shows such a path, and
    // nothing else, as added when the index is compared with the working tree.
    // `--ignore-submodules=dirty`: to see whether a submodule is dirty Git runs `git status`
    // inside it, under the submodule's own configuration, and ran its clean filter (lane C2 of
    // 0.11.2, C2.3c, measured); a submodule is never an intent-to-add entry.
    let intended = inside.read(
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
    let entries: Vec<u8> = entries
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
    let list = scratch.join("index-entries");
    std::fs::write(&list, entries)
        .map_err(|e| refused(format!("cannot prepare the scratch directory: {e}")))?;
    let staging = Runner {
        options,
        cwd: from.root.clone(),
        deadline,
        config_env: staging_env(&from, &repository)?,
        scope: scope.clone(),
    };
    staging.read_from(
        "git update-index",
        &[
            OsStr::new("update-index"),
            OsStr::new("-z"),
            OsStr::new("--index-info"),
        ],
        &[0],
        4096,
        &list,
    )?;
    let tree = line(staging.read("git write-tree", &[OsStr::new("write-tree")], &[0], 4096)?)?;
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
    let resolved = |rev: &str| match inside.commit(rev) {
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
    let listing = runner.read(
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
            return Err(malformed("git for-each-ref"));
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
        .commit(tip)?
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
    Ok(!runner.read("git rev-list", &args, &[0], 4096)?.is_empty())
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
}

/// The working trees of the repository containing `repo`, the main one first.
///
/// # Errors
/// Any [`GitAcquireError`] from running Git.
pub fn worktrees(
    repo: &Path,
    options: &GitAcquireOptions,
) -> Result<Vec<Worktree>, GitAcquireError> {
    let listed = listed_trees(repo, options)?;
    Ok(listed.into_iter().map(|(tree, _)| tree).collect())
}

/// [`worktrees`], each with whether Git says that its `HEAD` is on a branch.
fn listed_trees(
    repo: &Path,
    options: &GitAcquireOptions,
) -> Result<Vec<(Worktree, bool)>, GitAcquireError> {
    use std::os::unix::ffi::OsStrExt as _;
    let runner = Runner {
        options,
        cwd: repo.to_path_buf(),
        deadline: deadline_after(options.time_limit),
        config_env: Vec::new(),
        scope: AllowanceScope::new(),
    };
    let listing = runner.read(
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
    let mut found: Vec<(Worktree, bool)> = Vec::new();
    for record in listing.split(|byte| *byte == 0) {
        if let Some(path) = record.strip_prefix(b"worktree ") {
            let path = std::path::PathBuf::from(OsStr::from_bytes(path));
            let usable = path.is_dir() && path.join(".git").exists();
            let tree = Worktree {
                path,
                head: None,
                usable,
                bare: false,
            };
            found.push((tree, false));
        } else if let Some((last, on_branch)) = found.last_mut() {
            *on_branch |= record.starts_with(b"branch ");
            if record == b"bare" {
                last.bare = true;
                last.usable = last.path.is_dir();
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
    let status = runner.read(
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
/// [`Named::Everything`], which a project's first record is made of, is listed as
/// [`named_commits_whole`] lists it. [`Named::Own`] is not yet: some of its callers read an error as
/// a list with nothing in it (package NOANS of 0.11.2, register KI-489).
///
/// # Errors
/// Any [`GitAcquireError`] from running Git; a listing that cannot be read; more than
/// [`NAMED_COMMITS_CAP`] commits; for [`Named::Everything`] as [`named_commits_whole`].
pub fn named_commits(
    repo: &Path,
    which: Named,
    options: &GitAcquireOptions,
) -> Result<Vec<String>, GitAcquireError> {
    names(repo, which, which == Named::Everything, options)
}

/// [`named_commits`], or [`GitAcquireError::NoAnswer`] where a part of the refs, the working trees or
/// the reflogs could not be read (package NOANS of 0.11.2, register KI-489): Git leaves such a part
/// out and succeeds, with a warning or with none (`ref_store.rs`).
///
/// The list of the working trees has to agree with what the repository registers
/// ([`registered_trees`]): Git leaves out one whose registration it cannot read, and succeeds.
/// A working tree whose place is gone or cannot be looked at ([`Worktree::usable`]) is passed over
/// as before, for the caller to name.
///
/// # Errors
/// As [`named_commits`], and [`GitAcquireError::NoAnswer`].
pub fn named_commits_whole(
    repo: &Path,
    which: Named,
    options: &GitAcquireOptions,
) -> Result<Vec<String>, GitAcquireError> {
    names(repo, which, true, options)
}

/// The repository's common directory, as an absolute path.
fn common_directory(runner: &Runner<'_>) -> Result<std::path::PathBuf, GitAcquireError> {
    path_answer(
        runner,
        "git rev-parse",
        &[
            OsStr::new("rev-parse"),
            OsStr::new("--path-format=absolute"),
            OsStr::new("--git-common-dir"),
        ],
        &[0],
    )
}

/// The refs and the reflogs under `common` can be read ([`refs_seen`], [`logs_seen`]).
fn stores_seen(runner: &Runner<'_>, common: &Path) -> Result<(), GitAcquireError> {
    let unseen = |command: &'static str, detail: &'static str| {
        move |why: Unseen| match why {
            Unseen::Time => GitAcquireError::TimedOut {
                command,
                limit_ms: runner.options.time_limit.as_millis(),
            },
            Unseen::Unreadable => GitAcquireError::NoAnswer { command, detail },
            Unseen::Bound => GitAcquireError::NoAnswer {
                command,
                detail: "the repository has more refs than DDF looks at",
            },
        }
    };
    refs_seen(common, runner.deadline).map_err(unseen(
        "git for-each-ref",
        "a part of the repository's refs cannot be read",
    ))?;
    logs_seen(common).map_err(unseen("git rev-list", "a reflog cannot be read"))
}

/// Whether `fields` are a line of the listing [`names`] asks for: an object's type and id, and for a
/// tag those of what it leads to.
fn is_ref_line(fields: &[&str]) -> bool {
    let object = |kind: &str, id: &str| {
        matches!(kind, "commit" | "tag" | "tree" | "blob") && is_object_id(id)
    };
    matches!(fields, [kind, id, led_kind, led]
        if object(kind, id) && (led_kind.is_empty() && led.is_empty() || object(led_kind, led)))
}

/// Add to `found` the commits that the refs of `which` name; the whole of them, or an error, where the
/// common directory is given.
fn named_by_refs(
    runner: &Runner<'_>,
    which: Named,
    common: Option<&Path>,
    found: &mut std::collections::BTreeSet<String>,
) -> Result<(), GitAcquireError> {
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
    let listing = if let Some(common) = common {
        stores_seen(runner, common)?;
        runner.run_whole("git for-each-ref", &refs, NAMED_LISTING_CAP)?
    } else {
        runner.read("git for-each-ref", &refs, &[0], NAMED_LISTING_CAP)?
    };
    for record in String::from_utf8_lossy(&listing).lines() {
        // `commit ID`, or for a tag `tag ID commit ID` with the commit it leads to.
        let fields: Vec<&str> = record.split(' ').collect();
        if common.is_some() && !is_ref_line(&fields) {
            return Err(malformed("git for-each-ref"));
        }
        let (["commit", commit, ..] | [_, _, "commit", commit]) = fields[..] else {
            continue;
        };
        if !is_object_id(commit) {
            return Err(malformed("git for-each-ref"));
        }
        found.insert(commit.to_owned());
    }
    Ok(())
}

fn names(
    repo: &Path,
    which: Named,
    whole: bool,
    options: &GitAcquireOptions,
) -> Result<Vec<String>, GitAcquireError> {
    let runner = Runner {
        options,
        cwd: repo.to_path_buf(),
        deadline: deadline_after(options.time_limit),
        config_env: Vec::new(),
        scope: AllowanceScope::new(),
    };
    let mut found = std::collections::BTreeSet::new();
    let common = whole.then(|| common_directory(&runner)).transpose()?;
    named_by_refs(&runner, which, common.as_deref(), &mut found)?;
    // Every working tree of the repository: its `HEAD`, and what the reflog of that `HEAD`
    // names. Each working tree has a `HEAD` and a reflog of its own, so each is asked where it
    // stands. One whose directory is gone, or is no working tree any more, is passed over:
    // [`worktrees`] says which, for the caller to name.
    let places = listed_trees(repo, options)?;
    if places.len() > WORKTREES_CAP {
        return Err(refused(
            "the repository has more working trees than a hook reads the history of (256 at most; `git worktree prune` forgets the entries of trees that are gone)",
        ));
    }
    // (the main working tree, or the bare repository, is always the first of the list)
    if let Some(common) = &common
        && !registered_trees(common)?.agrees_with(places.len().saturating_sub(1))
    {
        return Err(GitAcquireError::NoAnswer {
            command: "git worktree list",
            detail: "its list and the working trees the repository registers do not agree",
        });
    }
    // The reflog is read with `rev-list`, which prints ids and nothing else: `git log` adds
    // what the user's configuration asks for (`log.showSignature`), and a line that was no id
    // made every session of such a user one that could not be recorded (fourth independent
    // review of the hooks, HR4-L-1).
    let reflog = |from: &Runner<'_>,
                  walked: &str,
                  unresolved: &dyn Fn() -> Result<(), GitAcquireError>|
     -> Result<Vec<String>, GitAcquireError> {
        // Nothing to walk from where the name leads to no commit, once `unresolved` has said that
        // this is so and not that the commit could not be read.
        if from.commit(walked)?.is_none() {
            return unresolved().map(|()| Vec::new());
        }
        let entries = from.read(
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
            return Err(malformed("git rev-list"));
        }
        Ok(text.lines().map(str::to_owned).collect())
    };
    // (a whole listing names a stash that is there, or fails where its commit cannot be read)
    found.extend(reflog(&runner, "refs/stash", &|| Ok(()))?);
    for (place, on_branch) in places {
        let named = place.head.is_some();
        found.extend(place.head);
        if !place.usable {
            continue;
        }
        let there = Runner {
            options,
            cwd: place.path,
            deadline: runner.deadline,
            config_env: Vec::new(),
            scope: runner.scope.clone(),
        };
        let unresolved = || {
            if !whole || (on_branch && !named) {
                // (a branch that a whole listing of the refs would have named if it were there)
                Ok(())
            } else if named {
                Err(GitAcquireError::NoAnswer {
                    command: "git rev-parse",
                    detail: "the commit a working tree's HEAD names could not be read",
                })
            } else {
                unborn(&there)
            }
        };
        found.extend(reflog(&there, "HEAD", &unresolved)?);
    }
    if found.len() > NAMED_COMMITS_CAP {
        return Err(refused(
            "the repository names more than 1,000,000 commits by its refs and reflogs",
        ));
    }
    Ok(found.into_iter().collect())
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
    let listing = runner.read_from(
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
            return Err(malformed("git rev-list"));
        }
        commits.push((commit.to_owned(), parent.map(str::to_owned)));
    }
    Ok(commits)
}

/// [`commits_beyond`], or [`GitAcquireError::NoAnswer`] where Git cannot read a commit of `sources`
/// (package NOANS of 0.11.2, register KI-489). Git passes over an id it does not find and says
/// nothing (`--ignore-missing`, which `known` needs), so each source that is neither known nor in
/// the listing is asked for by itself.
///
/// # Errors
/// As [`commits_beyond`], and [`GitAcquireError::NoAnswer`].
pub fn commits_beyond_whole(
    repo: &Path,
    sources: &[String],
    known: &[String],
    list: &Path,
    options: &GitAcquireOptions,
) -> Result<Vec<CommitAndParent>, GitAcquireError> {
    use std::collections::BTreeSet;
    let deadline = deadline_after(options.time_limit);
    let commits = commits_beyond(repo, sources, known, list, options)?;
    let seen: BTreeSet<&str> = commits
        .iter()
        .map(|(id, _)| id.as_str())
        .chain(known.iter().map(String::as_str))
        .collect();
    let unseen: Vec<&str> = sources
        .iter()
        .map(String::as_str)
        .filter(|id| !seen.contains(id))
        .collect();
    if unseen.is_empty() {
        return Ok(commits);
    }
    std::fs::write(list, unseen.join("\n") + "\n")
        .map_err(|e| refused(format!("cannot prepare the scratch directory: {e}")))?;
    let runner = Runner {
        options,
        cwd: repo.to_path_buf(),
        deadline,
        config_env: Vec::new(),
        scope: AllowanceScope::new(),
    };
    let answers = runner.read_from(
        "git cat-file",
        &[
            OsStr::new("cat-file"),
            OsStr::new("--batch-check=%(objectname) %(objecttype)"),
        ],
        &[0],
        NAMED_LISTING_CAP,
        list,
    )?;
    let answers = String::from_utf8_lossy(&answers);
    let read = |(line, id): (&str, &&str)| line.strip_prefix(*id) == Some(" commit");
    if answers.lines().count() == unseen.len() && answers.lines().zip(&unseen).all(read) {
        Ok(commits)
    } else {
        Err(GitAcquireError::NoAnswer {
            command: "git cat-file",
            detail: "a commit that a ref or a reflog names could not be read",
        })
    }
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
            .commit(rev)?
            .ok_or_else(|| refused(format!("`{rev}` does not name a commit")))
    };
    let (one, other) = (named(one)?, named(other)?);
    let found = line(runner.read(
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
        left: SUBMODULES_CAP,
        scope: scope.clone(),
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
        left: SUBMODULES_CAP,
        scope: AllowanceScope::new(),
    };
    Ok(!look.gitlinks(top)?.is_empty())
}

/// The most submodules, at every depth together, that [`dirty_submodules`] asks about.
pub const SUBMODULES_CAP: usize = 256;
/// The deepest submodule of a submodule that [`dirty_submodules`] asks about.
pub const SUBMODULE_DEPTH: usize = 8;

/// What is left of [`dirty_submodules`]'s bounds.
struct SubmoduleLook<'a> {
    options: &'a GitAcquireOptions,
    deadline: std::time::Instant,
    left: usize,
    /// The look's one listing extension (KI-468; Vesper's answer 7a, section 2).
    scope: AllowanceScope,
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
    fn gitlinks(&self, top: &Path) -> Result<Vec<Vec<u8>>, GitAcquireError> {
        let listing = Runner {
            options: self.options,
            cwd: top.to_path_buf(),
            deadline: self.deadline,
            config_env: Vec::new(),
            scope: self.scope.clone(),
        }
        .read(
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
        let status = Runner {
            options: self.options,
            cwd: dir.to_path_buf(),
            deadline: self.deadline,
            config_env: repository_filters_off(self.options, dir, self.deadline, &self.scope)?,
            scope: self.scope.clone(),
        }
        .read(
            "git status",
            &[
                OsStr::new("--no-optional-locks"),
                OsStr::new("status"),
                OsStr::new("--porcelain=v2"),
                OsStr::new("-z"),
                OsStr::new("--ignore-submodules=dirty"),
                OsStr::new("--untracked-files=normal"),
            ],
            &[0],
            INDEX_LISTING_CAP,
        )?;
        if !status.is_empty() {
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

/// `Ok` when `HEAD`, which `runner` could not resolve to a commit, is on a branch that Git says
/// does not exist (package NOANS of 0.11.2, register KI-489). Until then every `HEAD` that did not
/// resolve was such a branch, one in a directory that cannot be read among them, and the project was
/// recorded as one that had no commit.
///
/// Only the answer Git documents for a reference that is not there (`git show-ref --exists`, exit
/// 2) is that proof. Exit 1 (the look-up failed) is not, nor is a Git that does not know the
/// option (exit 129), a detached `HEAD`, or a branch that is there.
fn unborn(runner: &Runner<'_>) -> Result<(), GitAcquireError> {
    let mut name = runner.read(
        "git symbolic-ref",
        &[
            OsStr::new("symbolic-ref"),
            OsStr::new("-q"),
            OsStr::new("HEAD"),
        ],
        &[0, 1],
        4096,
    )?;
    if name.last() == Some(&b'\n') {
        name.pop();
    }
    let unresolved = GitAcquireError::NoAnswer {
        command: "git rev-parse",
        detail: "HEAD did not resolve to a commit, and its branch is not known to be missing",
    };
    // (nothing, and exit 1, for a detached `HEAD`; a name that is not a full reference could be an
    // option)
    if !name.starts_with(b"refs/") {
        return Err(unresolved);
    }
    let name = path_from_bytes(name);
    match runner.code(
        "git show-ref",
        &[
            OsStr::new("show-ref"),
            OsStr::new("--exists"),
            name.as_os_str(),
        ],
        &[0, 2],
    )? {
        2 => Ok(()),
        _ => Err(unresolved),
    }
}

/// What `HEAD` names in the repository containing `repo`.
///
/// # Errors
/// Any [`GitAcquireError`] from running Git; [`GitAcquireError::NoAnswer`] where `HEAD` does not
/// resolve to a commit and is not on a branch that is verified not to exist.
pub fn head_state(repo: &Path, options: &GitAcquireOptions) -> Result<HeadState, GitAcquireError> {
    let runner = Runner {
        options,
        cwd: repo.to_path_buf(),
        deadline: deadline_after(options.time_limit),
        config_env: Vec::new(),
        scope: AllowanceScope::new(),
    };
    if let Some(id) = runner.commit("HEAD")? {
        return Ok(HeadState::Commit(id));
    }
    unborn(&runner)?;
    stores_seen(&runner, &common_directory(&runner)?)?;
    let any = runner.run_whole(
        "git rev-list",
        &[
            OsStr::new("rev-list"),
            OsStr::new("--max-count=1"),
            OsStr::new("--all"),
        ],
        4096,
    )?;
    Ok(HeadState::Unborn {
        repository_has_commits: !any.is_empty(),
    })
}

/// Whether the history of `HEAD` contains `commit` (or is it). `false` when `HEAD` is on a branch
/// that is verified not to exist.
///
/// # Errors
/// Any [`GitAcquireError`] from running Git; `commit` not naming a commit that can be read;
/// [`GitAcquireError::NoAnswer`] for a `HEAD` as in [`head_state`].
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
        .commit(commit)?
        .ok_or_else(|| refused(format!("`{commit}` does not name a commit")))?;
    let Some(head) = runner.commit("HEAD")? else {
        return unborn(&runner).map(|()| false);
    };
    match runner.code(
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
        .commit(commit)?
        .ok_or_else(|| refused(format!("`{commit}` does not name a commit")))?;
    if path.is_empty() {
        return Ok(None);
    }
    // `ls-tree -z` names the entry's mode, type and object without reading attributes or
    // running a filter. `:(literal)` keeps a path with `*` or `[` from being read as a pattern.
    let pathspec = OsString::from(format!(":(literal,top){path}"));
    let listing = runner.read(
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
            return Err(malformed("git ls-tree"));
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
        return Err(malformed("git ls-tree"));
    };
    if kind != b"blob" || !(mode == b"100644" || mode == b"100755") {
        return Ok(None);
    }
    let object = String::from_utf8_lossy(object).into_owned();
    let bytes = runner.read(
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
