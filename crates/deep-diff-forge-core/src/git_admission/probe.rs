//! Apple's capability probe in its scratch, and how each of its Git commands is started (lane
//! CFGHOOK of 0.11.2; lane CARRY of 0.11.3, Q-V2: Vesper's answers 2, 3 and 4 in
//! `carry-review/`, binding).
//!
//! The probe's own operations go through held directories ([`crate::scratch::HeldDir`]): it makes its scratch,
//! the two repositories' directories, the hook and the tracked file, looks for the canary's mark,
//! moves a file's time and removes the tree through them, never by a name. Every Git command runs
//! with `HOME` set to `/dev/null`. Its working directory is the held directory, reached by the
//! platform's start policy ([`crate::git_admission::probe::this_system`]), with the held directory's name compared to the held
//! directory's identity before the start and after it; a mismatch refuses.
//!
//! Public only so the workspace's members can drive it; unsupported for any other use. It is
//! compiled only with the feature `workspace-internal`.

use super::{
    CANARY_COMMAND, CANARY_MARK, COMMAND_TIME, NotAdmitted, bounded, launcher, process_path,
};
use crate::scratch::HeldDir;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// The most bytes the probe's scratch may hold when it is removed; more refuses.
const PROBE_SCRATCH_MOST: u64 = 1 << 20;

/// How the probe's Git is started on a system with no name for a held directory by its
/// descriptor: on macOS a child's working directory cannot be given as `/dev/fd/N` (measured in
/// the hosted run 49251582703: "Not a directory (os error 20)"), and no safe supported interface
/// starts Git from the held directory there (the lane's feasibility note; Vesper's answer 3,
/// section 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByNameStart {
    /// The strict policy, (ii) of Vesper's answer 3: no probe Git is started, the probe refuses
    /// ([`STRICT_REFUSAL`]), and with it the admission of an Apple-family Git.
    ///
    /// On macOS, when the selected Git is Apple-family Git, the strict policy refuses every DDF path that would start Git because the safe supported interfaces cannot run the general-admission capability probe from the held scratch-directory identity; Git-free commands remain available.
    Refused,
    /// The compatibility form, (i) of Vesper's answer 3, kept tested for an owner-directed source
    /// change only (a reviewed security-policy change, never a routine toggle): each Git is
    /// started by the scratch directory's name, the name compared to the held directory before
    /// and after. It is neither identity-bound nor race-free.
    Compatibility,
}

/// The policy of this build for a system with no descriptor name ([`ByNameStart`]): a constant of
/// the source, which no environment variable, repository, configuration file or request reads or
/// sets. The strict policy is the default until the owner's written acceptance of the
/// compatibility form (Vesper's answer 3, section 3).
const BY_NAME_START: ByNameStart = ByNameStart::Refused;

/// Reason reported when the strict policy prevents the capability probe from starting.
pub const STRICT_REFUSAL: &str = "this system cannot start Git from the held scratch directory under the strict policy, so DDF did not run the probe";

/// The words where the held directory's name did not name it before a start.
pub const MISMATCH_BEFORE: &str = "DDF could not confirm the scratch directory’s identity before the next probe command, so it did not start that command";

/// The words where it did not after one: Git's answer is not taken.
pub const MISMATCH_AFTER: &str = "DDF could not confirm the scratch directory’s identity after the probe command attempt, so it discarded the result";

/// How a probe Git is started ([`this_system`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartForm {
    /// From `/proc/self/fd/N` of the held directory ([`HeldDir::descriptor_path_for_exec`]).
    DescriptorPath,
    /// On a system with no such name, by the policy `BY_NAME_START`.
    ByName(ByNameStart),
}

/// This build's policy for a system with no descriptor name (`BY_NAME_START`).
#[must_use]
pub const fn by_name_start() -> ByNameStart {
    BY_NAME_START
}

/// Even where the Apple-Git capability probe starts Git from a held directory identity, Git can derive and later reopen an absolute work-tree path while invoking the probe hook. DDF cannot bind that Git-internal pathname use; a concurrent rename after Git derives the path can make the probe refuse or can direct that hook lookup through the replacement name.
///
/// The platform's start policy: on Linux each probe Git starts from `/proc/self/fd/N` of the held
/// directory (the descriptor closed at the exec; a name that cannot be resolved refuses the
/// probe); on every other system by `BY_NAME_START`.
#[must_use]
pub const fn this_system() -> StartForm {
    if cfg!(target_os = "linux") {
        StartForm::DescriptorPath
    } else {
        StartForm::ByName(BY_NAME_START)
    }
}

/// Run `command` (by `run`) with the held directory `dir` as its working directory, reached by
/// `form`: the strict policy refuses before anything is started; otherwise `dir`'s name must
/// name `dir` before the start, and (with its descriptor's name, for
/// [`StartForm::DescriptorPath`]) after it, else the start, or the answer, is refused.
///
/// # Errors
/// [`STRICT_REFUSAL`], [`MISMATCH_BEFORE`], [`MISMATCH_AFTER`], a descriptor name that cannot be
/// resolved, or what `run` answered.
pub fn start_in<T>(
    dir: &HeldDir,
    form: StartForm,
    command: &mut Command,
    run: impl FnOnce(&mut Command) -> Result<T, String>,
) -> Result<T, String> {
    let by_descriptor = match form {
        StartForm::ByName(ByNameStart::Refused) => return Err(STRICT_REFUSAL.to_owned()),
        StartForm::DescriptorPath => true,
        StartForm::ByName(ByNameStart::Compatibility) => false,
    };
    if !dir.still_named() {
        return Err(MISMATCH_BEFORE.to_owned());
    }
    if by_descriptor {
        let at = dir.descriptor_path_for_exec().map_err(|e| {
            format!("its scratch directory could not be named by its descriptor: {e}")
        })?;
        command.current_dir(at);
    } else {
        command.current_dir(dir.path_for_exec());
    }
    let answer = run(command);
    let held = !by_descriptor || dir.descriptor_path_for_exec().is_ok();
    if !held || !dir.still_named() {
        return Err(MISMATCH_AFTER.to_owned());
    }
    answer
}

/// The probe for `exe` in a new directory made in `parent`, each Git started by `form`
/// ([`super::apple_probe`] with [`this_system`]). The strict policy refuses before the scratch is
/// made.
///
/// # Errors
/// Why the probe refused.
pub fn run(exe: &Path, parent: &Path, form: StartForm) -> Result<(), String> {
    if form == StartForm::ByName(ByNameStart::Refused) {
        return Err(STRICT_REFUSAL.to_owned());
    }
    let parent = HeldDir::open_refusing_final_link(parent)
        .map_err(|e| format!("its scratch place could not be opened: {e}"))?;
    let name = new_scratch(&parent)?;
    let answer = parent
        .open_child_dir(&name)
        .map_err(|e| format!("its scratch directory could not be opened: {e}"))
        .and_then(|scratch| probe_in(exe, &scratch, form));
    let size = parent.child_tree_bytes(&name).unwrap_or(u64::MAX);
    parent
        .remove_child_tree(&name)
        .map_err(|e| format!("its scratch directory could not be removed: {e}"))?;
    answer?;
    if size > PROBE_SCRATCH_MOST {
        return Err("its scratch directory grew past its bound".to_owned());
    }
    Ok(())
}

/// A new directory of mode 0700 in `parent`, by a name no other call of this process uses.
fn new_scratch(parent: &HeldDir) -> Result<PathBuf, String> {
    static MADE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let made = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = PathBuf::from(format!("git-probe-{}-{made}", std::process::id()));
    parent
        .make_private_dir(&name)
        .map_err(|e| format!("its scratch directory could not be made: {e}"))?;
    Ok(name)
}

/// The directory `name` in `dir`, made (mode 0700) where nothing stands there.
fn child_dir(dir: &HeldDir, name: &str) -> Result<HeldDir, String> {
    let name = Path::new(name);
    let shown = || dir.child_name_for_messages_only(name).display().to_string();
    match dir.open_child_dir(name) {
        Ok(child) => Ok(child),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            dir.make_private_dir(name)
                .map_err(|e| format!("could not make {}: {e}", shown()))?;
            dir.open_child_dir(name)
                .map_err(|e| format!("could not open {}: {e}", shown()))
        }
        Err(e) => Err(format!("could not open {}: {e}", shown())),
    }
}

/// Make the file `name` in `dir` with `text`, mode 0600, or 0700 with `executable`.
fn write_new(dir: &HeldDir, name: &str, text: &str, executable: bool) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;
    let name = Path::new(name);
    let shown = || dir.child_name_for_messages_only(name).display().to_string();
    let mut file = dir
        .create_new_private_file(name)
        .map_err(|e| format!("could not write {}: {e}", shown()))?;
    file.write_all(text.as_bytes())
        .map_err(|e| format!("could not write {}: {e}", shown()))?;
    if executable {
        file.set_permissions(std::fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("could not make the hook executable: {e}"))?;
    }
    Ok(())
}

/// The two parts of the probe in the held directory `scratch`.
fn probe_in(exe: &Path, scratch: &HeldDir, form: StartForm) -> Result<(), String> {
    let filesystem = child_dir(scratch, "a")?;
    let configuration = child_dir(scratch, "b")?;
    let git = |dir: &HeldDir, args: &[&str]| -> Result<(), String> {
        let mut command = launcher(exe);
        command.env_clear();
        if let Some(path) = process_path() {
            command.env("PATH", path);
        }
        command
            .env("HOME", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("LC_ALL", "C")
            .envs(crate::git::ENV_SET.iter().copied())
            .args([
                "-c",
                "core.fsmonitor=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args);
        let what = format!("git {}", args.join(" "));
        start_in(dir, form, &mut command, |command| {
            bounded(command, &what, COMMAND_TIME)
                .map(drop)
                .map_err(|e| match e {
                    NotAdmitted::Launch { detail, .. } => detail,
                    NotAdmitted::Refused(refusal) => refusal.to_string(),
                })
        })
    };
    // 1. The positive control: a filesystem hook runs.
    git(&filesystem, &["init", "-q", "."])?;
    let hooks = child_dir(&child_dir(&filesystem, ".git")?, "hooks")?;
    write_new(
        &hooks,
        "post-index-change",
        &format!("#!/bin/sh\n{CANARY_COMMAND}\n"),
        true,
    )?;
    write_new(&filesystem, "f", "f\n", false)?;
    git(&filesystem, &["add", "f"])?;
    if filesystem.child_identity(Path::new(CANARY_MARK)).is_err() {
        return Err(
            "its filesystem post-index-change hook did not run, so it cannot see a hook run"
                .to_owned(),
        );
    }
    // 2. A configuration hook for the same event does not run.
    git(&configuration, &["init", "-q", "."])?;
    git(
        &configuration,
        &["config", "hook.ddfprobe.command", CANARY_COMMAND],
    )?;
    git(
        &configuration,
        &["config", "hook.ddfprobe.event", "post-index-change"],
    )?;
    write_new(&configuration, "f", "f\n", false)?;
    git(&configuration, &["add", "f"])?;
    configuration
        .move_child_modified_forward(Path::new("f"), Duration::from_secs(7))
        .map_err(|e| format!("could not change a file's time: {e}"))?;
    git(&configuration, &["diff", "--quiet"])?;
    if configuration.has_child(Path::new(CANARY_MARK)) {
        return Err("a configuration hook for post-index-change ran".to_owned());
    }
    Ok(())
}
