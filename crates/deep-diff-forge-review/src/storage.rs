// Review council: Bounded private context capture, canonical candidate snapshot verification, source identity and immutable qualified artifacts.
// Design/status: docs/REVIEW_COUNCIL.md#capture-and-storage
// Module index: docs/REVIEW_COUNCIL.md#cratesdeep-diff-forge-reviewsrcstoragers
//! Private, append-only run artifacts. Hashes establish local consistency, not signer authentication.
use crate::model::Qualification;
use crate::{
    Artifact, Execution, Manifest, Outcome, Profile, Report, Request, Result, ReviewFailure, Round,
    report_schema, require, validate_report, validate_request,
};
use deep_diff_forge_core::sha256_hex;
use nix::{sys::signal::kill, unistd::Pid};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
    process::Command,
};
pub(crate) const REPORT_CAP: u64 = 128 * 1024;
const CONTEXT_CAP: usize = 512 * 1024;
const POLICY: &[(&str, &str)] = &[
    (
        "policy:pstack-rubric",
        include_str!("../policy/pstack/review-rubric.md"),
    ),
    (
        "policy:pstack-structure",
        include_str!("../policy/pstack/encode-lessons.md"),
    ),
    (
        "policy:pstack-verification",
        include_str!("../policy/pstack/prove-it-works.md"),
    ),
    (
        "policy:antipattern-index",
        include_str!("../policy/antipatterns.json"),
    ),
];

/// Read a controller artifact. `O_NOFOLLOW` refuses a symlink leaf and `O_NONBLOCK` keeps a FIFO from
/// blocking the open; `fstat` then refuses anything that is not a regular file before a byte is read.
pub(crate) fn read_bytes(path: &Path, cap: u64) -> Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
        .map_err(|error| match error.raw_os_error() {
            Some(nix::libc::ELOOP) => ReviewFailure("symlink artifact rejected".into()),
            _ => error.into(),
        })?;
    require(file.metadata()?.is_file(), "non-regular artifact rejected")?;
    let mut data = Vec::new();
    file.take(cap + 1).read_to_end(&mut data)?;
    require(
        data.len() as u64 <= cap,
        "artifact exceeds acquisition budget",
    )?;
    Ok(data)
}
/// Metadata of `root/relative` without following a symlink in any component below the trusted
/// `root`; `None` if a component is absent. Every intermediate component must be a real directory.
pub(crate) fn untrusted_metadata(root: &Path, relative: &Path) -> Result<Option<fs::Metadata>> {
    let components = relative.components().collect::<Vec<_>>();
    require(
        !components.is_empty()
            && components
                .iter()
                .all(|c| matches!(c, std::path::Component::Normal(_))),
        "unsafe relative artifact path",
    )?;
    let mut path = root.to_path_buf();
    for (i, component) in components.iter().enumerate() {
        path.push(component);
        let meta = match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            other => other?,
        };
        if i + 1 == components.len() {
            return Ok(Some(meta));
        }
        require(
            meta.is_dir(),
            "symlink or non-directory component in an artifact path",
        )?;
    }
    Ok(None)
}
/// Read a regular file a sandboxed job could have written, under a trusted `root`, refusing a symlink
/// in any component and any FIFO, socket or device. Callers read only after the container is gone.
pub(crate) fn read_untrusted(root: &Path, relative: &Path, cap: u64) -> Result<Vec<u8>> {
    let meta = untrusted_metadata(root, relative)?
        .ok_or_else(|| ReviewFailure("sandbox artifact missing".into()))?;
    require(meta.is_file(), "sandbox artifact is not a regular file")?;
    read_bytes(&root.join(relative), cap)
}
pub(crate) fn read_json<T: serde::de::DeserializeOwned>(path: &Path, cap: u64) -> Result<T> {
    Ok(serde_json::from_slice(&read_bytes(path, cap)?)?)
}
/// Names of [`Staged`] files begin with this. A reader that lists a directory skips them: a
/// process killed between writing one and putting it in place leaves it behind.
pub(crate) const TEMPORARY_PREFIX: &str = ".ddf-tmp.";
pub(crate) fn is_temporary(name: &str) -> bool {
    name.starts_with(TEMPORARY_PREFIX)
}
/// The [`Staged`] temporaries in `dir` (none when it is not a directory), each with whether its
/// writer has ended: the number before the last `-` of the name is the writer's process id, and
/// no process has it now. A file with a running process's number (a write in progress, or a
/// process that took the number since) is not one a reader may remove.
pub(crate) fn temporaries(dir: &Path) -> Result<Vec<(PathBuf, bool)>> {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    let entries = match fs::read_dir(dir) {
        Err(e) if matches!(e.kind(), NotFound | NotADirectory) => return Ok(Vec::new()),
        entries => entries.map_err(named(dir))?,
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry.map_err(named(dir))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_temporary(&name) {
            let ended = (name.rsplit_once('.'))
                .and_then(|(_, tail)| tail.split_once('-'))
                .and_then(|(pid, _)| pid.parse::<i32>().ok())
                .is_some_and(|pid| {
                    pid > 0 && kill(Pid::from_raw(pid), None) == Err(nix::errno::Errno::ESRCH)
                });
            found.push((entry.path(), ended));
        }
    }
    Ok(found)
}
/// Remove the [`temporaries`] in `dir` whose writer has ended.
pub(crate) fn remove_left_temporaries(dir: &Path) -> Result<()> {
    for (path, ended) in temporaries(dir)? {
        if ended {
            fs::remove_file(&path).map_err(named(&path))?;
        }
    }
    Ok(())
}
// Unit tests make the named step fail with an I/O error; elsewhere this does nothing.
#[cfg(test)]
thread_local! {
    pub(crate) static FAIL_AT: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
}
#[cfg_attr(
    not(test),
    expect(
        clippy::unnecessary_wraps,
        reason = "the seam fails only in unit tests"
    )
)]
pub(crate) fn fault(step: &'static str) -> std::io::Result<()> {
    #[cfg(test)]
    if FAIL_AT.with(|at| at.get() == Some(step)) {
        return Err(std::io::Error::from_raw_os_error(nix::libc::EIO));
    }
    let _ = step;
    Ok(())
}
/// An I/O error that names the file it happened on.
pub(crate) fn named(path: &Path) -> impl Fn(std::io::Error) -> ReviewFailure + '_ {
    move |e| ReviewFailure(format!("{}: {e}", path.display()))
}
/// A file written and synced under a temporary name beside `path`, not yet visible at `path`.
/// Dropped without [`Staged::commit`], it removes the temporary file.
pub(crate) struct Staged {
    temporary: PathBuf,
    path: PathBuf,
}
impl Staged {
    pub(crate) fn new(path: &Path, bytes: &[u8]) -> Result<Self> {
        static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let exists = |p: &Path| fs::symlink_metadata(p).is_ok();
        if exists(path) {
            return Err(named(path)(std::io::ErrorKind::AlreadyExists.into()));
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let temporary = path.with_file_name(format!(
            "{TEMPORARY_PREFIX}{name}.{}-{n}",
            std::process::id()
        ));
        // Only a dead process can have left a file under this process's id.
        if exists(&temporary) {
            fs::remove_file(&temporary).map_err(named(&temporary))?;
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(nix::libc::O_NOFOLLOW)
            .open(&temporary)
            .map_err(named(path))?;
        let staged = Self {
            temporary,
            path: path.to_owned(),
        };
        fault("stage-write")
            .and_then(|()| file.write_all(bytes))
            .and_then(|()| fault("stage-sync"))
            .and_then(|()| file.sync_all())
            .map_err(named(path))?;
        Ok(staged)
    }
    /// Put the file at its name, failing if the name exists, and sync the directory. On failure
    /// the name is left as it was: when the directory cannot be synced after the link, the name
    /// is removed again (decided, S3.17a.d), so every caller can write it again; the content was
    /// synced before the link, so a name a crash brings back holds all of it.
    pub(crate) fn commit(self) -> Result<()> {
        let path = self.path.clone();
        self.commit_io().map_err(named(&path))
    }
    /// [`Staged::commit`], with the I/O error as it came.
    pub(crate) fn commit_io(self) -> std::io::Result<()> {
        fault("link").and_then(|()| fs::hard_link(&self.temporary, &self.path))?;
        let _ = fs::remove_file(&self.temporary);
        let synced = fault("dir-sync")
            .and_then(|()| File::open(directory_of(&self.path)))
            .and_then(|d| d.sync_all());
        if synced.is_err() {
            let _ = fs::remove_file(&self.path);
        }
        synced
    }
}
/// The directory `path` is in: the current one for a bare name, whose parent is the empty path.
fn directory_of(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}
impl Drop for Staged {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.temporary);
    }
}
/// Create `path` with `bytes`, all or nothing: either the whole content is at `path`, or `path`
/// is as it was. An existing `path` is refused.
pub(crate) fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    Staged::new(path, bytes)?.commit()
}
pub(crate) fn write_json<T: serde::Serialize>(path: &Path, value: &T) -> Result<()> {
    write_new(path, &serde_json::to_vec_pretty(value)?)
}
pub(crate) fn make_dir(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .mode(0o700)
        .create(path)
        .map_err(named(path))
}
fn capture(id: String, path: &Path, remaining: &mut usize) -> Result<Artifact> {
    let data = read_bytes(path, *remaining as u64)?;
    *remaining -= data.len();
    let text =
        String::from_utf8(data).map_err(|_| ReviewFailure("context must be UTF-8".into()))?;
    Ok(Artifact {
        id,
        label: path.display().to_string(),
        sha256: sha256_hex(text.as_bytes()),
        text,
    })
}
/// Run Git with repository-local behaviour that could change what it reports, or run code, turned
/// off: replacement refs and grafts (which can substitute a base blob), lazy fetches from promisor
/// remotes and every transport (which can run helpers on the host), hooks and fsmonitor, and any
/// inherited variable that would point it at another repository (`deep_diff_forge_core::git`).
pub(crate) fn git_bytes(repository: &Path, args: &[&str], cap: u64) -> Result<Vec<u8>> {
    git_input(repository, args, &[], cap)
}
/// The hardened Git command for `repository` (anchor A-02): the shared set from
/// `deep_diff_forge_core::git`, applied identically by Git acquisition. Off Linux refused, so no
/// caller receives a Git command there (KI-454, lane MACX); every council Git child, the
/// admission's `git version` and the configuration listings included, is made after this.
#[expect(
    clippy::disallowed_methods,
    reason = "the council-storage git door, hardened by core::git"
)]
fn git_command(repository: &Path) -> Result<Command> {
    crate::child_programs_admitted()?;
    let mut command = Command::new("git");
    command
        .env_remove(deep_diff_forge_core::descriptors::RESTARTED_BY)
        .args(deep_diff_forge_core::git::ARGS)
        .envs(deep_diff_forge_core::git::ENV_SET.iter().copied())
        .current_dir(repository);
    for name in deep_diff_forge_core::git::ENV_REMOVED {
        command.env_remove(name);
    }
    Ok(command)
}
/// How long one council Git command may run: Git acquisition's limit
/// (`deep_diff_forge_patch::GitAcquireOptions`). Before, `council status`, `prepare` and `import`
/// waited without one (production readiness 2026-11-04).
const GIT_TIME_LIMIT: std::time::Duration = std::time::Duration::from_secs(120);
/// [`git_bytes`] with `input` on Git's standard input, under [`GIT_TIME_LIMIT`] and with at most
/// `cap` bytes of output.
///
/// Every council Git command has the configuration listing before it, and a command that can run
/// a hook has it after it too (lane CFGHOOK of 0.11.2, register KI-429): a hook the
/// configuration defines in any scope refuses the command unstarted, or discards its answer with
/// words that say a hook may already have run (`deep_diff_forge_core::git::hook_scan`).
pub(crate) fn git_input(
    repository: &Path,
    args: &[&str],
    input: &[u8],
    cap: u64,
) -> Result<Vec<u8>> {
    git_input_or_hold(repository, args, input, cap)?
}
/// [`git_bytes`] with a hold apart from the command's own failure: the outer error is the hold
/// (the Git is not admitted, or a configuration listing defines a hook, cannot be read or does not
/// run), the inner one the command's own failure. A caller may read the inner error as "no bytes";
/// it never reads the outer one so (ruling 6 of lane CFGHOOK of 0.11.2, row C1: the Claude
/// reviewer's M1; Vesper's answer 9, section 1: a mandatory refusal is never degraded).
pub(crate) fn git_bytes_or_hold(
    repository: &Path,
    args: &[&str],
    cap: u64,
) -> Result<Result<Vec<u8>>> {
    git_input_or_hold(repository, args, &[], cap)
}
/// [`git_input`] with the hold apart, as [`git_bytes_or_hold`] says.
fn git_input_or_hold(
    repository: &Path,
    args: &[&str],
    input: &[u8],
    cap: u64,
) -> Result<Result<Vec<u8>>> {
    refuse_configuration_hooks(repository, false)?;
    let done = git_input_unlisted(repository, args, input, cap);
    if deep_diff_forge_core::git::able_to_run_a_hook(args) {
        refuse_configuration_hooks(repository, true)?;
    }
    Ok(done)
}
/// The admission of the Git [`git_command`] runs, for this process's request (lane CFGHOOK of
/// 0.11.2: `deep_diff_forge_core::git_admission`): a council command is one request.
fn admitted() -> Result<()> {
    use deep_diff_forge_core::git_admission::{NotAdmitted, require};
    match require(std::ffi::OsStr::new("git"), &[]) {
        Ok(_) => Ok(()),
        Err(NotAdmitted::Refused(refusal)) => Err(ReviewFailure(refusal.to_string())),
        Err(NotAdmitted::Launch { detail, .. }) => Err(ReviewFailure(format!(
            "Git acquisition command failed: {detail}"
        ))),
    }
}
/// The configuration listing for `repository`, run as [`git_input`] runs Git, refused where it
/// defines a hook or is not in Git's form (`after`: it follows a command that can run one). A
/// listing after such a command that does not complete (it cannot be started, runs out of its
/// time, goes over its budget or fails) is refused with the words of the patch crate's
/// `ConfigurationUnchecked` (ruling 8 of lane CFGHOOK of 0.11.2: Vesper's answer 18); one before
/// a command keeps its own failure.
fn refuse_configuration_hooks(repository: &Path, after: bool) -> Result<()> {
    use deep_diff_forge_core::git::{
        CONFIGURATION_HOOK_AFTER, CONFIGURATION_HOOK_BEFORE, CONFIGURATION_UNCHECKED,
        CONFIGURATION_UNREADABLE, HookScan, LISTING_CONFIG, LISTING_CONFIG_BUDGET, hook_scan,
    };
    let listing = git_input_unlisted(
        repository,
        &LISTING_CONFIG,
        &[],
        LISTING_CONFIG_BUDGET as u64,
    )
    .map_err(|failed| {
        if after {
            ReviewFailure(CONFIGURATION_UNCHECKED.into())
        } else {
            failed
        }
    })?;
    match hook_scan(&listing) {
        HookScan::Clear => Ok(()),
        HookScan::Hook if after => Err(ReviewFailure(CONFIGURATION_HOOK_AFTER.into())),
        HookScan::Hook => Err(ReviewFailure(CONFIGURATION_HOOK_BEFORE.into())),
        HookScan::Unreadable => Err(ReviewFailure(CONFIGURATION_UNREADABLE.into())),
    }
}
/// [`git_input`] without the configuration listings.
pub(crate) fn git_input_unlisted(
    repository: &Path,
    args: &[&str],
    input: &[u8],
    cap: u64,
) -> Result<Vec<u8>> {
    use deep_diff_forge_core::process::{Limits, Stopped, run_bounded};
    let limits = Limits {
        time: GIT_TIME_LIMIT,
        stdout_bytes: cap,
        stderr_bytes: 0,
    };
    // Lane GDOOR (KI-457): no Git, the admission's `git version` included, starts while this
    // process holds a descriptor above 2 that is open across `exec`, or while the reading of its
    // descriptors is uncertain (`descriptors`). Off Linux the platform check refuses first.
    crate::child_programs_admitted()?;
    crate::descriptors::refuse_inheritable()?;
    let mut command = git_command(repository)?;
    // The admission of the Git this command runs (lane CFGHOOK), after the door's own check and
    // before the first council Git child, the configuration listing.
    admitted()?;
    let done = run_bounded(command.args(args), input, limits).map_err(|stop| match stop {
        Stopped::OutputLimit { .. } => {
            ReviewFailure("Git output acquisition budget exceeded".into())
        }
        Stopped::Spawn(e) | Stopped::Io(e) => ReviewFailure::from(e),
        timed_out @ Stopped::TimedOut { .. } => {
            ReviewFailure(format!("Git acquisition command stopped: {timed_out}"))
        }
    })?;
    require(done.status.success(), "Git acquisition command failed")?;
    Ok(done.stdout)
}
/// The fingerprinted source file set: Git HEAD plus tracked and non-ignored untracked paths.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Inventory {
    head: String,
    paths: std::collections::BTreeSet<String>,
}
impl Inventory {
    pub(crate) fn contains(&self, path: &str) -> bool {
        self.paths.contains(path)
    }
    pub(crate) fn paths(&self) -> impl Iterator<Item = &str> {
        self.paths.iter().map(String::as_str)
    }
}
pub(crate) const SNAPSHOT_DIR: &str = "source";
/// The candidate's changes since `mutation_base`, sealed at prepare for the diff-scoped mutation gate.
pub(crate) const MUTATION_DIFF: &str = "mutation.diff";
pub(crate) const INVENTORY_FILE: &str = "source-inventory.json";
/// Largest sealed inventory a gate reads back. Written as a shift, so the only arithmetic mutant
/// (a zero cap) refuses every gate.
pub(crate) const INVENTORY_CAP: u64 = 4 << 20;
/// Relative to a mutation gate's job directory; written inside the sandbox, read after it exits.
pub(crate) const MUTATION_WITNESS: &str = "work/mutation-results/mutants.out/outcomes.json";

/// Fingerprint tracked and non-ignored untracked workspace files, including mode and HEAD.
/// Scope excludes ignored build output and external dependencies; it is not a hermetic build identity.
/// # Errors
/// Rejects non-Git workspaces, symlinks, non-UTF-8 names and sources above 64 MiB; off Linux,
/// every call, at its first Git (KI-454).
/// # Security
/// On Linux it makes the fail-closed descriptor reading before each child program it starts and
/// is subject to the crate-level multithreaded-embedder limit ([Inherited
/// descriptors](crate#inherited-descriptors)).
pub fn source_fingerprint(repository: &Path) -> Result<String> {
    fingerprint_tree(repository, &inventory(repository)?)
}
pub(crate) fn inventory(repository: &Path) -> Result<Inventory> {
    let head = String::from_utf8(git_bytes(repository, &["rev-parse", "HEAD"], 1024)?)
        .map_err(|_| ReviewFailure("non-UTF-8 Git HEAD".into()))?;
    let top = String::from_utf8(git_bytes(
        repository,
        &["rev-parse", "--show-toplevel"],
        8192,
    )?)
    .map_err(|_| ReviewFailure("non-UTF-8 repository root".into()))?;
    require(
        fs::canonicalize(top.trim_end())? == fs::canonicalize(repository)?,
        "repository must be the Git top-level, not a subtree",
    )?;
    let text = String::from_utf8(git_bytes(
        repository,
        &[
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ],
        4 * 1024 * 1024,
    )?)
    .map_err(|_| ReviewFailure("non-UTF-8 source path unsupported".into()))?;
    let paths: std::collections::BTreeSet<_> = text
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect();
    require(
        !paths.is_empty() && paths.len() <= 20_000,
        "empty or oversized source inventory",
    )?;
    Ok(Inventory { head, paths })
}
/// Fingerprint `root` over a fixed inventory, so a live checkout and a snapshot copy compare exactly.
pub(crate) fn fingerprint_tree(root: &Path, inventory: &Inventory) -> Result<String> {
    let mut remaining = 64 * 1024 * 1024;
    let mut framed = inventory.head.as_bytes().to_vec();
    for relative in &inventory.paths {
        match untrusted_metadata(root, Path::new(relative))? {
            None => framed.extend_from_slice(b"deleted\0"),
            Some(meta) => {
                require(
                    meta.is_file(),
                    "source inventory contains symlink or non-file",
                )?;
                let bytes = read_bytes(&root.join(relative), remaining)?;
                remaining -= bytes.len() as u64;
                framed.extend_from_slice(&meta.permissions().mode().to_be_bytes());
                framed.extend_from_slice(sha256_hex(&bytes).as_bytes());
            }
        }
        framed.extend_from_slice(&(relative.len() as u64).to_be_bytes());
        framed.extend_from_slice(relative.as_bytes());
    }
    Ok(sha256_hex(&framed))
}
/// Copy exactly the inventoried files from `from` into a new private tree, preserving mode bits.
/// Inventoried-but-deleted paths stay absent, matching the fingerprint's `deleted` framing.
pub(crate) fn copy_tree(from: &Path, to: &Path, inventory: &Inventory) -> Result<()> {
    make_dir(to)?;
    for relative in &inventory.paths {
        let Some(meta) = untrusted_metadata(from, Path::new(relative))? else {
            continue;
        };
        require(
            meta.is_file(),
            "source inventory contains symlink or non-file",
        )?;
        let target = to.join(relative);
        if let Some(parent) = target.parent() {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)?;
        }
        write_new(
            &target,
            &read_bytes(&from.join(relative), 64 * 1024 * 1024)?,
        )?;
        fs::set_permissions(
            &target,
            fs::Permissions::from_mode(meta.permissions().mode()),
        )?;
    }
    Ok(())
}
/// Identity of a directory tree that a sandboxed job produced and the controller sealed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TreeSeal {
    pub(crate) sha256: String,
    pub(crate) files: u64,
    pub(crate) bytes: u64,
}
/// Budget for a sealed tree; the measured DDF vendor tree is 9,008 files and 204 MB. Directories
/// count against the entry budget too, so an output of empty directories is bounded.
const SEAL_ENTRIES: u64 = 100_000;
const SEAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Walk `root` in sorted order, accepting only real directories and regular files within the budget,
/// and digest names, kinds, executable bits and contents. With `copy`, also recreate the tree there
/// as a new controller-owned directory with read-only files. The walk never follows a symlink.
fn walk_tree(root: &Path, copy: Option<&Path>) -> Result<TreeSeal> {
    require(
        fs::symlink_metadata(root)?.is_dir(),
        "sandbox output root is not a real directory",
    )?;
    if let Some(to) = copy {
        make_dir(to)?;
    }
    let mut seal = TreeSeal {
        sha256: String::new(),
        files: 0,
        bytes: 0,
    };
    let mut framed = Vec::new();
    let mut entries = 0_u64;
    let mut pending = vec![PathBuf::new()];
    while let Some(directory) = pending.pop() {
        // Listed lazily up to the remaining budget, so a huge directory is refused, not collected.
        let remaining = usize::try_from(SEAL_ENTRIES.saturating_sub(entries)).unwrap_or(usize::MAX);
        let mut names = fs::read_dir(root.join(&directory))?
            .take(remaining.saturating_add(1))
            .map(|entry| entry.map(|e| e.file_name()))
            .collect::<std::io::Result<Vec<_>>>()?;
        entries += names.len() as u64;
        require(
            entries <= SEAL_ENTRIES,
            "sandbox output exceeds entry budget",
        )?;
        names.sort_unstable();
        let mut subdirectories = Vec::new();
        for name in names {
            let relative = directory.join(name);
            let path = root.join(&relative);
            let meta = fs::symlink_metadata(&path)?;
            let encoded = relative.as_os_str().as_encoded_bytes();
            if meta.is_dir() {
                framed.push(b'd');
                if let Some(to) = copy {
                    make_dir(&to.join(&relative))?;
                }
                subdirectories.push(relative.clone());
            } else if meta.is_file() {
                seal.files += 1;
                let bytes = read_bytes(&path, SEAL_BYTES.saturating_sub(seal.bytes))?;
                seal.bytes += bytes.len() as u64;
                let executable = meta.permissions().mode() & 0o111 != 0;
                framed.push(if executable { b'x' } else { b'f' });
                framed.extend_from_slice(sha256_hex(&bytes).as_bytes());
                if let Some(to) = copy {
                    // Not synced per file: the seal digest is re-verified before every use instead.
                    OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(if executable { 0o500 } else { 0o400 })
                        .open(to.join(&relative))?
                        .write_all(&bytes)?;
                }
            } else {
                return Err(ReviewFailure(format!(
                    "sandbox output contains a symlink or special file: {}",
                    relative.display()
                )));
            }
            framed.extend_from_slice(&(encoded.len() as u64).to_be_bytes());
            framed.extend_from_slice(encoded);
        }
        // Reversed onto the stack, so subdirectories are also visited in sorted order.
        pending.extend(subdirectories.into_iter().rev());
    }
    seal.sha256 = sha256_hex(&framed);
    Ok(seal)
}
/// Copy a tree a sandboxed job wrote into a new controller-owned directory, refusing symlinks,
/// special files and oversized output; returns the seal that later mounts are verified against.
pub(crate) fn seal_tree(from: &Path, to: &Path) -> Result<TreeSeal> {
    // Validate before creating anything, so a refused output leaves no partial copy behind.
    let seal = walk_tree(from, None)?;
    require(
        walk_tree(from, Some(to))? == seal && walk_tree(to, None)? == seal,
        "sealed copy does not match the sandbox output",
    )?;
    Ok(seal)
}
/// Re-measure a sealed tree.
pub(crate) fn tree_seal(root: &Path) -> Result<TreeSeal> {
    walk_tree(root, None)
}
fn verify_candidate(
    analysis: &serde_json::Value,
    repository: &Path,
    inventory: &Inventory,
    artifacts: &mut Vec<Artifact>,
    remaining: &mut usize,
) -> Result<()> {
    let files = analysis["review"]["files"]
        .as_array()
        .ok_or_else(|| ReviewFailure("missing candidate files".into()))?;
    let mut files = files.iter().collect::<Vec<_>>();
    files.sort_by_key(|f| f["path"].as_str());
    let mut captured = Vec::new();
    for file in files {
        let path = file["path"]
            .as_str()
            .ok_or_else(|| ReviewFailure("invalid file path".into()))?;
        require(
            !path.is_empty()
                && Path::new(path)
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_))),
            "unsafe candidate path",
        )?;
        require(
            matches!(
                file["status"].as_str(),
                Some("added" | "deleted" | "modified")
            ),
            "candidate adapter requires added/deleted/modified source files",
        )?;

        if file["status"] == "deleted" {
            require(
                !repository.join(path).exists(),
                "deleted candidate path still exists",
            )?;
            captured.push((path, None));
        } else {
            // An ignored file outside the fingerprint could change without staling the run.
            require(
                inventory.contains(path),
                "candidate file is outside the fingerprinted source inventory",
            )?;
            let absolute = fs::canonicalize(repository.join(path))?;
            require(
                absolute.starts_with(repository),
                "candidate escaped repository",
            )?;
            let artifact = capture(format!("candidate:{path}"), &absolute, remaining)?;
            captured.push((path, Some(artifacts.len())));
            artifacts.push(artifact);
        }
    }
    require(
        analysis["candidate_snapshot"].as_str()
            == Some(
                deep_diff_forge_core::changed_source_snapshot_id(
                    captured
                        .iter()
                        .map(|(path, index)| (*path, index.map(|i| artifacts[i].text.as_bytes()))),
                )
                .as_str(),
            ),
        "analysis candidate does not match the current workspace source bytes",
    )
}

/// The sealed council manifest's schema: written at prepare, required at load (anchor D-04).
const MANIFEST_SCHEMA: &str = "deep-diff-forge.council.v1";

fn manifest_digest(manifest: &Manifest) -> Result<String> {
    let mut unsealed = manifest.clone();
    unsealed.run_id.clear();
    Ok(sha256_hex(&serde_json::to_vec(&unsealed)?))
}
fn verify_analysis(analysis: &serde_json::Value, request: &Request) -> Result<String> {
    let review_id = analysis["review_id"]
        .as_str()
        .ok_or_else(|| ReviewFailure("missing review_id".into()))?
        .to_owned();
    require(
        review_id.len() == 64 && review_id.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid review_id",
    )?;
    let coverage = analysis["coverage"]
        .as_array()
        .ok_or_else(|| ReviewFailure("missing analysis coverage".into()))?;
    let files = analysis["review"]["files"]
        .as_array()
        .ok_or_else(|| ReviewFailure("missing changed files".into()))?;
    require(
        !files.is_empty() && coverage.len() == files.len(),
        "empty or mismatched analysis coverage",
    )?;
    let paths: std::collections::BTreeSet<_> =
        files.iter().filter_map(|f| f["path"].as_str()).collect();
    let covered: std::collections::BTreeSet<_> =
        coverage.iter().filter_map(|f| f["path"].as_str()).collect();
    require(
        paths == covered && paths.len() == files.len(),
        "coverage paths do not uniquely match files",
    )?;
    require(
        request.profile != Profile::ImportantDecision
            || coverage.iter().all(|f| f["coverage"] == "analyzed"),
        "important decision has missing/partial/unavailable source analysis",
    )?;
    Ok(review_id)
}
/// Every gate mounts paths under the run directory, and Podman's `--volume` splits its value at
/// `:` and its options at `,`: such a run would pass every review round and then have each gate
/// refused after the vendoring slot is spent (KI-087). `prepare` refuses it before anything exists.
fn mountable_run_path(directory: &Path) -> Result<()> {
    require(
        directory.to_str().is_some_and(|p| !p.contains([':', ','])),
        "run directory path is not UTF-8 or holds ':' or ','; council gates mount paths under it and Podman's --volume splits at ':' and ','; choose another run directory",
    )
}
/// Capture a validated analysis, decision and caller-selected context into a new private run.
/// # Errors
/// Refuses pre-existing output, incomplete analysis, invalid roster or oversized/changed inputs;
/// off Linux, every call with a usable request, at its first Git (KI-454).
/// # Security
/// On Linux it makes the fail-closed descriptor reading before each child program it starts and
/// is subject to the crate-level multithreaded-embedder limit ([Inherited
/// descriptors](crate#inherited-descriptors)).
pub fn prepare(mut request: Request, directory: &Path) -> Result<Manifest> {
    validate_request(&request)?;
    crate::execution::operator_names()?; // the operator's names (KI-022), before any run
    let repository = fs::canonicalize(&request.repository)?;
    require(repository.is_dir(), "repository must be a directory")?;
    request.repository = repository.display().to_string();
    // `Path::parent` returns the empty path for a bare relative name; canonicalize that name's
    // actual parent (`.`), rather than turning a valid documented invocation into ENOENT.
    let parent = fs::canonicalize(
        directory
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new(".")),
    )?;
    require(
        !parent.starts_with(&repository),
        "run artifacts must be outside the reviewed repository",
    )?;
    require(
        !directory.exists(),
        "run directory already exists; never overwrite a review",
    )?;
    // Name the run absolutely from here on. Git runs inside the reviewed repository, so a relative
    // snapshot path handed to it (the mutation scope's `hash-object --stdin-paths`) would name
    // `<repository>/<run>/source`, which the candidate can plant, instead of the sealed copy.
    let directory = &parent.join(
        directory
            .file_name()
            .ok_or_else(|| ReviewFailure("run directory must end in a new name".into()))?,
    );
    mountable_run_path(directory)?;
    let inventory = inventory(&repository)?;
    let tree_before = fingerprint_tree(&repository, &inventory)?;
    let policy_bytes = POLICY.iter().map(|(_, text)| text.len()).sum::<usize>();
    require(
        policy_bytes < CONTEXT_CAP,
        "built-in policy exceeds context budget",
    )?;
    let mut remaining = CONTEXT_CAP - policy_bytes;
    let mut artifacts = vec![
        capture(
            "analysis".into(),
            Path::new(&request.analysis_file),
            &mut remaining,
        )?,
        capture(
            "decision".into(),
            Path::new(&request.decision_file),
            &mut remaining,
        )?,
    ];
    let analysis: serde_json::Value = serde_json::from_str(&artifacts[0].text)?;
    require(
        analysis["schema"] == "deep-diff-forge.analysis.v1",
        "expected shared-service analysis.v1",
    )?;
    let review_id = verify_analysis(&analysis, &request)?;
    require(
        !artifacts[1].text.trim().is_empty(),
        "decision/intent must be explicit",
    )?;
    for (i, path) in request.context_files.iter().enumerate() {
        artifacts.push(capture(
            format!("context-{i}"),
            Path::new(path),
            &mut remaining,
        )?);
    }
    verify_candidate(
        &analysis,
        &repository,
        &inventory,
        &mut artifacts,
        &mut remaining,
    )?;
    for (id, text) in POLICY {
        artifacts.push(Artifact {
            id: (*id).into(),
            label: "DDF pinned pstack / advisory antipattern policy".into(),
            sha256: sha256_hex(text.as_bytes()),
            text: (*text).into(),
        });
    }
    let tree_after = source_fingerprint(&repository)?;
    require(
        tree_before == tree_after,
        "workspace changed during capture",
    )?;
    if let Some(base) = request.mutation_base.as_deref() {
        crate::mutation_scope::require_base(&repository, base)?;
    }
    make_dir(directory)?;
    // A refusal from here on removes the run directory this call created, so no partial run is
    // left to load or to block a retry.
    seal_run(
        directory,
        &repository,
        &inventory,
        tree_before,
        review_id,
        request,
        artifacts,
    )
    .inspect_err(|_| {
        let _ = fs::remove_dir_all(directory);
    })
}
/// Write a prepared run into the new, empty `directory`: the verified snapshot, the mutation scope
/// read from it, then the manifest that seals them.
fn seal_run(
    directory: &Path,
    repository: &Path,
    inventory: &Inventory,
    source_tree: String,
    review_id: String,
    request: Request,
    artifacts: Vec<Artifact>,
) -> Result<Manifest> {
    // Gates run on copies of this sealed snapshot, never on the mutable checkout. The mutation
    // scope is read from the same copy once it is verified, so it describes the sealed bytes.
    let snapshot = directory.join(SNAPSHOT_DIR);
    copy_tree(repository, &snapshot, inventory)?;
    require(
        fingerprint_tree(&snapshot, inventory)? == source_tree,
        "workspace changed during snapshot export",
    )?;
    let mutation_diff = crate::mutation_scope::capture(
        repository,
        &snapshot,
        inventory,
        request.mutation_base.as_deref(),
    )?;
    let mut manifest = Manifest {
        schema: MANIFEST_SCHEMA.into(),
        run_id: String::new(),
        review_id,
        source_tree,
        request,
        artifacts,
        mutation_diff_sha256: mutation_diff.as_deref().map(sha256_hex),
    };
    manifest.run_id = manifest_digest(&manifest)?;
    make_dir(&directory.join("jobs"))?;
    make_dir(&directory.join("reports"))?;
    make_dir(&directory.join("workspace"))?;
    write_json(&directory.join("manifest.json"), &manifest)?;
    write_json(&directory.join("report.schema.json"), &report_schema())?;
    if let Some(diff) = &mutation_diff {
        write_new(&directory.join(MUTATION_DIFF), diff)?;
    }
    write_json(&directory.join(INVENTORY_FILE), inventory)?;
    Ok(manifest)
}
/// A manifest whose seal, request and embedded artifact digests [`load_manifest`] verified. Only
/// loading makes one, so [`assess`](crate::assess) cannot grade a manifest nobody checked
/// (anchor C-01); it reads as the [`Manifest`] it wraps.
///
/// ```compile_fail
/// fn forge(m: deep_diff_forge_review::Manifest) -> deep_diff_forge_review::SealedManifest {
///     deep_diff_forge_review::SealedManifest(m)
/// }
/// ```
#[derive(Debug, Clone)]
pub struct SealedManifest(Manifest);

impl std::ops::Deref for SealedManifest {
    type Target = Manifest;

    fn deref(&self) -> &Manifest {
        &self.0
    }
}

/// Load a sealed local manifest and verify every embedded artifact digest.
/// # Errors
/// Refuses modified manifests, invalid requests and changed embedded context.
pub fn load_manifest(directory: &Path) -> Result<SealedManifest> {
    let manifest: Manifest = read_json(&directory.join("manifest.json"), 2 * 1024 * 1024)?;
    validate_request(&manifest.request)?;
    require(
        manifest.schema == MANIFEST_SCHEMA && manifest_digest(&manifest)? == manifest.run_id,
        "manifest seal mismatch",
    )?;
    require(
        manifest.request.mutation_base.is_some() == manifest.mutation_diff_sha256.is_some(),
        "mutation base and sealed mutation diff must appear together",
    )?;
    for artifact in &manifest.artifacts {
        require(
            sha256_hex(artifact.text.as_bytes()) == artifact.sha256,
            "captured artifact digest mismatch",
        )?;
    }
    Ok(SealedManifest(manifest))
}
/// A job's directory under the run directory; the job name must be one safe path segment (C-09).
pub(crate) fn job_dir(directory: &Path, job: &str) -> Result<PathBuf> {
    Ok(directory.join("jobs").join(crate::segment(job)?))
}
pub(crate) fn report_path(directory: &Path, id: &str, round: Round) -> Result<PathBuf> {
    Ok(directory
        .join("reports")
        .join(format!("{}-{}.json", crate::segment(id)?, round.label())))
}
pub(crate) fn reports(directory: &Path, manifest: &Manifest) -> Result<Vec<Report>> {
    remove_left_temporaries(&directory.join("reports"))?;
    let mut result = Vec::new();
    for reviewer in &manifest.request.reviewers {
        for round in [Round::Independent, Round::Challenge] {
            let path = report_path(directory, &reviewer.id, round)?;
            if path.exists() {
                let report = read_json(&path, REPORT_CAP)?;
                validate_report(manifest, &report)?;
                let qpath = job_dir(
                    directory,
                    &format!("review-{}-{}", report.reviewer_id, report.round.label()),
                )?
                .join("qualification.json");
                if qpath.exists() {
                    let q: Qualification = read_json(&qpath, REPORT_CAP)?;
                    require(
                        q.report_sha256.as_deref()
                            == Some(sha256_hex(&read_bytes(&path, REPORT_CAP)?).as_str()),
                        "accepted report changed after qualification",
                    )?;
                }
                result.push(report);
            }
        }
    }
    Ok(result)
}
pub(crate) fn executions(directory: &Path, manifest: &Manifest) -> Result<Vec<Execution>> {
    let mut result = Vec::new();
    for entry in fs::read_dir(directory.join("jobs"))? {
        let jobdir = entry?.path();
        remove_left_temporaries(&jobdir)?;
        let path = jobdir.join("execution.json");
        if path.exists() {
            let mut receipt: Execution = read_json(&path, REPORT_CAP)?;
            if receipt
                .argv
                .first()
                .is_some_and(|a| a == "controller:all-required-targets")
            {
                let children: Vec<Execution> =
                    read_json(&jobdir.join("children.json"), REPORT_CAP)?;
                require(
                    !children.is_empty() && children.iter().all(|c| c.run_id == receipt.run_id),
                    "invalid aggregate receipt",
                )?;
                if !children.iter().all(|c| c.outcome == Outcome::Passed) {
                    receipt.outcome = Outcome::Failed;
                }
            } else {
                require(
                    sha256_hex(&read_bytes(&jobdir.join("stdout.log"), 16 * 1024 * 1024)?)
                        == receipt.stdout_sha256,
                    "stdout artifact changed",
                )?;
                require(
                    sha256_hex(&read_bytes(&jobdir.join("stderr.log"), 16 * 1024 * 1024)?)
                        == receipt.stderr_sha256,
                    "stderr artifact changed",
                )?;
            }
            // Refusal markers are written create-new by the controller; a qualification may lower
            // an outcome but must never restore Passed over one.
            let refusal = if jobdir.join("protocol-error.txt").exists() {
                Some(Outcome::Failed)
            } else if jobdir.join("qualification-error.txt").exists() {
                Some(Outcome::Inconclusive)
            } else {
                None
            };
            let qualification_path = jobdir.join("qualification.json");
            if qualification_path.exists() {
                let q: Qualification = read_json(&qualification_path, REPORT_CAP)?;
                if let Some(expected) = q.witness_sha256 {
                    let witness =
                        read_untrusted(&jobdir, Path::new(MUTATION_WITNESS), 16 * 1024 * 1024)?;
                    require(sha256_hex(&witness) == expected, "mutation witness changed")?;
                }
                receipt.outcome = q.outcome;
            } else if receipt.outcome == Outcome::Passed
                && receipt
                    .argv
                    .first()
                    .is_none_or(|a| a != "controller:all-required-targets")
            {
                receipt.outcome = Outcome::Inconclusive;
            }
            if let Some(refused) = refusal
                && receipt.outcome == Outcome::Passed
            {
                receipt.outcome = refused;
            }
            result.push(receipt);
        }
    }
    if let Some(index) = result.iter().position(|r| {
        r.job == "gate-fuzz"
            && r.argv
                .first()
                .is_some_and(|a| a == "controller:all-required-targets")
    }) {
        let passed = (0..manifest.request.fuzz_targets.len()).all(|i| {
            result
                .iter()
                .any(|r| r.job == format!("gate-fuzz-{i}") && r.outcome == Outcome::Passed)
        });
        result[index].outcome = if passed {
            Outcome::Passed
        } else {
            Outcome::Inconclusive
        };
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use deep_diff_forge_testkit::Scratch;

    /// G-S313-1a: the directory synced after a link is the one the name is in; for a bare name,
    /// whose parent is the empty path (which opens nothing), the current one.
    #[test]
    fn a_bare_name_is_synced_in_its_own_directory() {
        assert_eq!(directory_of(Path::new("a.json")), Path::new("."));
        assert_eq!(directory_of(Path::new("run/a.json")), Path::new("run"));
        assert_eq!(directory_of(Path::new("/run/a.json")), Path::new("/run"));
    }

    /// Anchor C-03: the run id is an unkeyed digest of the manifest, so a manifest edited and
    /// resealed passes the seal. A mutation base without its sealed diff (or the reverse) must
    /// still be refused at load, by name, rather than silently mutating the whole package.
    /// The manifest schema is a wire value: renaming the constant must not change it.
    #[test]
    fn the_manifest_schema_is_pinned() {
        assert_eq!(MANIFEST_SCHEMA, "deep-diff-forge.council.v1");
    }

    /// The seal needs both the schema and the digest: a resealed manifest with another schema, and
    /// a correct schema over a tampered body, are each refused by name.
    #[test]
    fn the_seal_needs_the_schema_and_the_digest() {
        let scratch = Scratch::new("seal");
        let directory = scratch.join("run");
        let mut request = crate::cli::example();
        request.profile = crate::model::Profile::Roster;
        request.reviewers.truncate(2);
        let build = |schema: &str| {
            let mut manifest = Manifest {
                schema: schema.into(),
                run_id: String::new(),
                review_id: "c".repeat(64),
                source_tree: "d".repeat(64),
                request: request.clone(),
                artifacts: Vec::new(),
                mutation_diff_sha256: None,
            };
            manifest.run_id = manifest_digest(&manifest).unwrap();
            manifest
        };
        let mut tampered = build(MANIFEST_SCHEMA);
        tampered.source_tree = "e".repeat(64);
        for (manifest, sealed) in [
            (build(MANIFEST_SCHEMA), true),
            (build("deep-diff-forge.council.v0"), false),
            (tampered, false),
        ] {
            let _ = fs::remove_dir_all(&directory);
            fs::create_dir_all(&directory).unwrap();
            write_json(&directory.join("manifest.json"), &manifest).unwrap();
            match load_manifest(&directory) {
                Ok(_) => assert!(sealed, "{}", manifest.schema),
                Err(error) => {
                    assert!(!sealed, "{error}");
                    assert!(
                        error.to_string().contains("manifest seal mismatch"),
                        "{error}"
                    );
                }
            }
        }
    }

    /// Ruling 6 of lane CFGHOOK, row C1 (the council's site in the audit): a hook the
    /// configuration defines is a hold, the outer error, which the council's import never reads
    /// as a file the session lacks (`tuicr::Binding::session_bytes`, `journal::check_file`); a
    /// blob that is not there is the inner error, as before. Plant C1-CN (the hold folded into the
    /// inner error) turns the first assertion red.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: makes a scratch repository with the real Git"
    )]
    fn a_configuration_hook_is_a_hold_and_a_missing_blob_is_not() {
        crate::clean_rerun!(a_configuration_hook_is_a_hold_and_a_missing_blob_is_not);
        let scratch = Scratch::new("c1-hold");
        let repository = scratch.join("repo");
        fs::create_dir_all(&repository).unwrap();
        let git = |args: &[&str]| {
            let done = std::process::Command::new("git")
                .current_dir(&repository)
                .args(["-c", "core.hooksPath=/dev/null"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "{args:?}: {done:?}");
        };
        git(&["init", "-q"]);
        fs::write(repository.join("a.txt"), "a\n").unwrap();
        git(&["add", "a.txt"]);
        let blob = |path: &str| git_bytes_or_hold(&repository, &["cat-file", "blob", path], 1024);
        if !deep_diff_forge_testkit::COUNCIL_STARTS_PROGRAMS {
            // Off Linux the council's Git door refuses before a program starts (KI-454, lane MACX).
            let refused = blob(":a.txt");
            assert!(
                matches!(&refused, Err(ReviewFailure(words)) if words == crate::CHILD_PROGRAMS_REFUSAL),
                "a council Git read off Linux: {refused:?}"
            );
            return;
        }
        // (controls) the blob is read; a blob that is not there is the inner error
        assert_eq!(blob(":a.txt").unwrap().unwrap(), b"a\n");
        assert!(
            blob(":missing.txt").unwrap().is_err(),
            "(control) a missing blob"
        );
        git(&["config", "hook.c1probe.command", "true"]);
        let held = blob(":a.txt");
        assert!(
            matches!(&held, Err(ReviewFailure(words)) if words == deep_diff_forge_core::git::CONFIGURATION_HOOK_BEFORE),
            "C1 COUNCIL: a configuration hook was not the outer error (a hold): {held:?}"
        );
    }

    #[test]
    fn a_resealed_manifest_with_half_a_mutation_scope_is_refused() {
        let scratch = Scratch::new("c03");
        let directory = scratch.join("run");
        let mut request = crate::cli::example();
        request.profile = crate::model::Profile::Roster;
        request.reviewers.truncate(2);
        let base = Some("a".repeat(40));
        for (mutation_base, digest, refused) in [
            (base.clone(), None, true),
            (None, Some("b".repeat(64)), true),
            (base.clone(), Some("b".repeat(64)), false),
            (None, None, false),
        ] {
            fs::create_dir_all(&directory).unwrap();
            let mut manifest = Manifest {
                schema: "deep-diff-forge.council.v1".into(),
                run_id: String::new(),
                review_id: "c".repeat(64),
                source_tree: "d".repeat(64),
                request: Request {
                    mutation_base: mutation_base.clone(),
                    ..request.clone()
                },
                artifacts: Vec::new(),
                mutation_diff_sha256: digest.clone(),
            };
            manifest.run_id = manifest_digest(&manifest).unwrap();
            write_json(&directory.join("manifest.json"), &manifest).unwrap();
            let loaded = load_manifest(&directory);
            let together = loaded
                .as_ref()
                .err()
                .is_some_and(|e| e.to_string().contains("must appear together"));
            assert_eq!(
                together, refused,
                "{mutation_base:?} {digest:?}: {loaded:?}"
            );
            fs::remove_dir_all(&directory).unwrap();
        }
    }

    /// Lane MACX (KI-454; Vesper's answer 0, Q1 and Q4, door 5): off Linux no caller receives a
    /// council Git command, and a council Git read is refused with the one exact line before any
    /// Git starts (the admission's `git version` and the configuration listing included): run
    /// alone with a recording stand-in Git first on PATH, whose log stays empty. On Linux, without
    /// the test seam, the same read starts the stand-in (the control).
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: reads the re-run's variables"
    )]
    fn the_git_door_refuses_off_linux() {
        use crate::child_programs_testing::{
            calls, is_rerun_of, make_stand_ins, off_linux, rerun_alone,
        };
        const MEMBER: &str = "storage::tests::the_git_door_refuses_off_linux";
        if is_rerun_of(MEMBER) {
            let repository = PathBuf::from(std::env::var_os("DDF_MACX_DIR").unwrap());
            if std::env::var_os("DDF_MACX_CONTROL").is_some() {
                // (the control: Git starts; its answer outside a repository does not matter)
                let _ = git_bytes(&repository, &["rev-parse", "HEAD"], 1024);
            } else {
                match off_linux(|| git_bytes(&repository, &["rev-parse", "HEAD"], 1024)) {
                    Err(ReviewFailure(words)) => {
                        assert_eq!(words, crate::CHILD_PROGRAMS_REFUSAL, "a Git read");
                    }
                    Ok(bytes) => panic!("Git answered off Linux: {bytes:?}"),
                }
                match off_linux(|| git_command(&repository)) {
                    Err(ReviewFailure(words)) => {
                        assert_eq!(words, crate::CHILD_PROGRAMS_REFUSAL, "the Git command");
                    }
                    Ok(made) => panic!("a Git command was made off Linux: {made:?}"),
                }
            }
            println!("MACX-RERUN-DONE");
            return;
        }
        let scratch = Scratch::new("macx-git-door");
        let bin = scratch.join("bin");
        fs::create_dir(&bin).unwrap();
        make_stand_ins(&bin);
        let repository = scratch.join("repo");
        fs::create_dir(&repository).unwrap();
        let dir = ("DDF_MACX_DIR", repository.clone().into_os_string());
        let rerun =
            crate::child_programs_testing::rerun_outcome(MEMBER, &bin, std::slice::from_ref(&dir));
        assert_eq!(
            calls(&bin, "git"),
            Vec::<String>::new(),
            "the stand-in Git was started off Linux"
        );
        assert!(rerun.0, "{}", rerun.1);
        if deep_diff_forge_testkit::COUNCIL_STARTS_PROGRAMS {
            assert!(
                git_command(&repository).is_ok(),
                "(control) the Git command"
            );
            rerun_alone(MEMBER, &bin, &[dir, ("DDF_MACX_CONTROL", "1".into())]);
            assert!(
                !calls(&bin, "git").is_empty(),
                "(control) the stand-in Git logged no call"
            );
        }
    }

    /// Anchor A-02: council storage strips every inherited variable that would point Git at
    /// another repository. Before, an inherited `GIT_DIR` made `rev-parse HEAD` name another
    /// repository while `--show-toplevel` still passed the top-level check.
    #[test]
    fn git_runs_with_the_shared_hardening_and_no_inherited_locations() {
        // The command as built on Linux; off Linux the door refuses (KI-454, `child_programs`).
        let command = crate::as_if_on("linux", || git_command(Path::new("/"))).unwrap();
        let removed: Vec<_> = command
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .map(|(name, _)| name.to_owned())
            .collect();
        for name in deep_diff_forge_core::git::ENV_REMOVED {
            assert!(removed.iter().any(|r| r == *name), "{name} is not removed");
        }
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args, deep_diff_forge_core::git::ARGS);
        assert!(
            command
                .get_envs()
                .any(|(name, value)| name == "GIT_NO_LAZY_FETCH" && value == Some("1".as_ref()))
        );
        // KI-322: the system attributes file is not read, and the value is set on the command,
        // so an inherited `GIT_ATTR_NOSYSTEM=0` is replaced.
        assert!(
            command
                .get_envs()
                .any(|(name, value)| name == "GIT_ATTR_NOSYSTEM" && value == Some("1".as_ref())),
            "council storage's Git reads the system attributes file"
        );
    }
}
