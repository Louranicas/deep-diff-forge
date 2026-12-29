// Module index: docs/ARCHITECTURE.md#crates-as-built-030
//! The product's one inherited-descriptor door (lane PDOOR of 0.11.2, register KI-460; Vesper's
//! answer 0 on the lane's plan, sections 1 to 4, 7 and 8, and her answer 1, section 4).
//!
//! On Linux, every command that may start a program (Git, a judge, a helper, the council's
//! programs) passes [`pass`] at the start of `main`, after the argument checks that start nothing
//! and before the command runs: the process is still single-threaded and command input has not been consumed. A
//! command proved to start no program ([`policy`]: a closed list; a new command is doored) does
//! not pass it, so the door asks no `/proc` of it. The command itself may: `agent setup --json`
//! prints its own path, reads it from `/proc` and exits 3 where that is hidden.
//!
//! The door reads this process's descriptor table completely (the shared reading,
//! `deep_diff_forge_core::descriptors`). With no inheritable descriptor above 2 the command goes
//! on, unchanged. With one, this controller restarts the same program once through `posix_spawn`
//! with a close action for each, marked by [`RESTARTED_BY`] (the decimal process id of the
//! controller that waits), waits for it and ends as it ended: its exit code, or its signal raised
//! again here (Vesper's answer 0, section 3, option (ii)). The restarted controller arms
//! `pdeathsig` (it gets SIGTERM if the waiting controller ends), accepts the marker only when it
//! names its live parent exactly, reads its own table again and refuses unless that reading is
//! complete and finds none.
//! It never restarts. An uncertain descriptor reading prevents command dispatch.
//! A failed wait is reported on the command's own surface ([`Surface`]) even if the
//! replacement has already run the command or written output.
//!
//! Off Linux there is no door (Vesper's answer 0, section 7: macOS is unverified); the council
//! keeps its own refusal there. `main` builds this module only on Linux and in tests, so the
//! product built for another system holds none of it (no module-level lint waiver: the gate's
//! antipattern policy admits none).
use crate::emit;
use crate::hook::{self, Event};
use deep_diff_forge_core::exit;

/// The name of the restart marker: the shared crate's, removed from every program the product
/// starts.
pub(crate) use deep_diff_forge_core::descriptors::RESTARTED_BY;

/// Line C1 (Vesper's answer 4 on lane PDOOR's three readers, section 1, verbatim; C1 to C3, H1 and
/// H3 are hers there, C4, H2 and H4 her answer 1, section 4): the restarted controller's reading
/// still found an inheritable descriptor.
pub(crate) const SURVIVOR: &str = "deep-diff-forge: the restarted process found an inheritable descriptor outside standard input, output and error and refused the command";
/// Line C2: a reading did not complete.
pub(crate) const UNCHECKED: &str = "deep-diff-forge: inherited descriptors could not be checked completely; command dispatch refused";
/// Line C3: the restart could not be made (its executable could not be bound to the running DDF
/// image, a spawn or a wait failed) or the restarted controller could not arm its parent-death
/// signal.
pub(crate) const RESTART_FAILED: &str =
    "deep-diff-forge: the command could not complete restart or supervision";
/// Line C4: a marker that does not name this process's waiting controller.
pub(crate) const MARKER: &str = "deep-diff-forge: DDF_RESTARTED_BY does not name this process's waiting controller; unset it; no program was started";

/// Her hook reasons H1 to H4, verbatim (H1 and H3 her answer 4, section 1), for the hook's existing
/// did-not-run or UNJUDGED document.
pub(crate) const HOOK_SURVIVOR: &str =
    "the restarted hook found an inheritable descriptor outside standard input, output and error";
/// H2.
pub(crate) const HOOK_UNCHECKED: &str = "inherited descriptors could not be checked completely";
/// H3.
pub(crate) const HOOK_RESTART_FAILED: &str = "the hook could not complete restart or supervision";
/// H4.
pub(crate) const HOOK_MARKER: &str =
    "DDF_RESTARTED_BY does not name this hook's waiting controller; unset it";

/// Why the door refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// The restarted controller's reading found an inheritable descriptor above 2.
    Survivor,
    /// A reading did not complete.
    Unchecked,
    /// The restart could not be made; the error is kept for the council's words alone.
    RestartFailed(String),
    /// The marker does not name this process's waiting controller.
    Marker,
}

impl Refusal {
    /// The engine's one line on standard error.
    pub(crate) fn line(&self) -> &'static str {
        match self {
            Self::Survivor => SURVIVOR,
            Self::Unchecked => UNCHECKED,
            Self::RestartFailed(_) => RESTART_FAILED,
            Self::Marker => MARKER,
        }
    }
    /// The hook's reason in its did-not-run or UNJUDGED document.
    pub(crate) fn hook_reason(&self) -> &'static str {
        match self {
            Self::Survivor => HOOK_SURVIVOR,
            Self::Unchecked => HOOK_UNCHECKED,
            Self::RestartFailed(_) => HOOK_RESTART_FAILED,
            Self::Marker => HOOK_MARKER,
        }
    }
    /// The council's own words (its reviewed refusal, lane GDOOR).
    fn council(&self) -> String {
        use deep_diff_forge_review::cli::{DoorRefusal, door_refusal_words};
        door_refusal_words(&match self {
            Self::Survivor => DoorRefusal::Survivor,
            Self::Unchecked => DoorRefusal::Unchecked,
            Self::RestartFailed(error) => DoorRefusal::RestartFailed(error.clone()),
            Self::Marker => DoorRefusal::Marker,
        })
    }
}

/// How a doored command refuses (Vesper's answer 0, section 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Surface {
    /// Engine commands, `rpc`, `mcp` and `daemon start` report a refusal on standard error
    /// and exit 3 (`check_environment`). A startup refusal leaves standard output empty.
    /// If the wait fails, the replacement may already have written output.
    Engine,
    /// A hook: its event's did-not-run or UNJUDGED document on standard output, exit 0.
    Hook(Option<Event>),
    /// The council: its own words and exit code.
    Council,
}

/// Whether a command passes the door.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Policy {
    /// Proved to start no program in this form.
    ChildFree,
    /// Passes the door, and refuses on this surface.
    Doored(Surface),
}

/// The commands that start no program in any form (proved by a call graph over every start site
/// and read: lane PDOOR's plan, section 2). Every other command passes the door, a new one too.
pub(crate) const CHILD_FREE: &[&str] = &[
    "--help",
    "-h",
    "help",
    "--version",
    "-V",
    "version",
    "--self-test",
    "self-test",
    "findings",
    "eval",
    "analyze",
    "semantic",
    "highlight",
    "structural",
    "review",
    "learn",
    "--stdin-patch",
    "schema",
    "explain",
    "claude-code-contract",
    "chain-contract",
    "cluster-contract",
    "loom-contract",
];

/// The `daemon` subcommands that start no program: they read a path or ask a running daemon.
pub(crate) const DAEMON_CHILD_FREE: &[&str] = &["path", "health", "status", "metrics", "stop"];
/// The `deploy` subcommands that start no program.
pub(crate) const DEPLOY_CHILD_FREE: &[&str] = &["status", "release"];

/// Whether the command line `args` (the command word first, after the start-up option
/// `--allow-unaudited-git-minor` was taken out) passes the door, and on which surface. Each
/// child-free form is decided by the same reading of the arguments as its command's own.
pub(crate) fn policy(args: &[String]) -> Policy {
    let rest = args.get(1..).unwrap_or_default();
    let first = |spec: &crate::args::Spec| {
        crate::args::admit(rest, spec)
            .ok()
            .and_then(|words| words.first().map(|word| (*word).to_owned()))
    };
    match args.first().map(String::as_str) {
        None => Policy::ChildFree,
        Some(word) if CHILD_FREE.contains(&word) => Policy::ChildFree,
        Some(word)
            if crate::WITHDRAWN
                .iter()
                .any(|(withdrawn, _)| *withdrawn == word) =>
        {
            Policy::ChildFree
        }
        Some("council") => {
            if deep_diff_forge_review::cli::may_start_programs(rest) {
                Policy::Doored(Surface::Council)
            } else {
                Policy::ChildFree
            }
        }
        Some("daemon") => match first(&crate::DAEMON_SPEC) {
            Some(sub) if DAEMON_CHILD_FREE.contains(&sub.as_str()) => Policy::ChildFree,
            _ => Policy::Doored(Surface::Engine),
        },
        Some("deploy") => match first(&crate::DEPLOY_SPEC) {
            Some(sub) if DEPLOY_CHILD_FREE.contains(&sub.as_str()) => Policy::ChildFree,
            _ => Policy::Doored(Surface::Engine),
        },
        Some("agent") => agent_policy(rest),
        Some(_) => Policy::Doored(Surface::Engine),
    }
}

/// [`policy`] for `agent`: `setup --json` starts no program, nor does the stop hook's own helper
/// (child-free is no promise of an answer without `/proc`: see the module);
/// every hook event passes the door on the hook surface; every other form passes it on the engine
/// surface. `doctor` with or without `--gate` and the text form of `setup` ask `git version` since
/// row D62-DIAG of 0.11.2 (KI-516; Vesper's answer 62, section 2), so they are doored: before it
/// they started nothing without `--gate` (her answer 0, section 2).
fn agent_policy(args: &[String]) -> Policy {
    let rest = args.get(1..).unwrap_or_default();
    match args.first().map(String::as_str) {
        Some("setup") if crate::agent::setup_json(rest) => Policy::ChildFree,
        Some("hook") => {
            if crate::hook_run::is_seal_helper(rest) {
                Policy::ChildFree
            } else {
                Policy::Doored(Surface::Hook(crate::hook_run::named_event(rest)))
            }
        }
        _ => Policy::Doored(Surface::Engine),
    }
}

/// The door (see the module): nothing for a child-free command or off Linux; on Linux, go on,
/// end as the restarted controller ended, or refuse on the command's surface. Called once, by
/// `main`, after the initial argument checks and before command dispatch.
pub(crate) fn pass(args: &[String]) {
    let Policy::Doored(surface) = policy(args) else {
        return;
    };
    #[cfg(target_os = "linux")]
    match decide() {
        Ok(None) => {}
        Ok(Some(ended)) => deep_diff_forge_core::descriptors::end_as(ended),
        Err(refusal) => refuse(surface, &refusal),
    }
    #[cfg(not(target_os = "linux"))]
    let _ = surface;
}

/// Refuse on `surface` and end this process.
fn refuse(surface: Surface, refusal: &Refusal) -> ! {
    match surface {
        Surface::Engine => {
            eprintln!("{}", refusal.line());
            std::process::exit(exit::IO);
        }
        Surface::Hook(event) => {
            emitln!("{}", hook::did_not_run_output(event, refusal.hook_reason()));
            std::process::exit(exit::SUCCESS);
        }
        Surface::Council => {
            eprintln!(
                "error: {}",
                deep_diff_forge_core::display_safe_bounded_ends(&refusal.council(), 200)
            );
            std::process::exit(exit::COUNCIL_REFUSED);
        }
    }
}

/// The door's decision: `None` to go on in this process, the restarted controller's end, or a
/// refusal. Only the main thread is running at this check. Any reading error refuses dispatch.
#[cfg(target_os = "linux")]
#[expect(
    clippy::disallowed_methods,
    reason = "the descriptor door: reads the restart marker"
)]
fn decide() -> Result<Option<deep_diff_forge_core::descriptors::Ended>, Refusal> {
    if let Some(starter) = std::env::var_os(RESTARTED_BY) {
        restarted(&starter)?;
        return Ok(None);
    }
    let inherited = reading()?;
    if inherited.is_empty() {
        return Ok(None);
    }
    restart_without(&inherited).map(Some)
}

/// One complete reading of this process's table: the inheritable descriptors above 2, or
/// [`Refusal::Unchecked`]. Strict ([`Mode::EntryStrict`]): no other thread of this process
/// exists at the door, so a listed descriptor whose record is lost refuses too (Vesper's answer 1
/// on lane PDOOR's question, section 1).
///
/// [`Mode::EntryStrict`]: deep_diff_forge_core::descriptors::Mode::EntryStrict
#[cfg(target_os = "linux")]
fn reading() -> Result<Vec<std::os::fd::RawFd>, Refusal> {
    let mode = deep_diff_forge_core::descriptors::Mode::EntryStrict;
    #[cfg(test)]
    {
        testing::read_in(mode);
        if let Some(fault) = testing::fault() {
            return Err(fault);
        }
    }
    deep_diff_forge_core::descriptors::inheritable(mode).map_err(|_| Refusal::Unchecked)
}

/// Restart this program, the same arguments and environment with [`RESTARTED_BY`] naming this
/// process, closing `inherited` in the child, and wait for it.
#[cfg(target_os = "linux")]
fn restart_without(
    inherited: &[std::os::fd::RawFd],
) -> Result<deep_diff_forge_core::descriptors::Ended, Refusal> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStringExt as _;
    let failed = |error: &dyn std::fmt::Display| Refusal::RestartFailed(error.to_string());
    let c_string = |bytes: Vec<u8>| CString::new(bytes).map_err(|error| failed(&error));
    let args = std::env::args_os()
        .map(|arg| c_string(arg.into_vec()))
        .collect::<Result<Vec<_>, _>>()?;
    let mut env = std::env::vars_os()
        .filter(|(key, _)| key != RESTARTED_BY)
        .map(|(key, value)| {
            let mut pair = key.into_vec();
            pair.push(b'=');
            pair.extend(value.into_vec());
            c_string(pair)
        })
        .collect::<Result<Vec<_>, _>>()?;
    env.push(c_string(
        format!("{RESTARTED_BY}={}", std::process::id()).into_bytes(),
    )?);
    // The file that backs this controller's live code, bound and started through its held
    // descriptor; where it cannot be bound nothing is started (lane GDOOR ruling 1, Part L, and
    // Vesper's answers 3, 3a and 3b on lane PDOOR): the shared crate's one restart.
    deep_diff_forge_core::descriptors::restart_ended(inherited, &args, &env)
        .map_err(|error| failed(&error))
}

/// The restarted controller's check: arm `pdeathsig`; then `starter`, the marker's value, must be
/// the decimal process id of the live parent exactly; then its own complete reading must find no
/// inheritable descriptor above 2. It never restarts.
#[cfg(target_os = "linux")]
fn restarted(starter: &std::ffi::OsStr) -> Result<(), Refusal> {
    nix::sys::prctl::set_pdeathsig(nix::sys::signal::Signal::SIGTERM)
        .map_err(|error| Refusal::RestartFailed(error.to_string()))?;
    if starter.to_str() != Some(std::os::unix::process::parent_id().to_string().as_str()) {
        return Err(Refusal::Marker);
    }
    if reading()?.is_empty() {
        Ok(())
    } else {
        Err(Refusal::Survivor)
    }
}

/// The door's test seam: a refusal the next reading on this thread answers with.
#[cfg(test)]
pub(crate) mod testing {
    use super::Refusal;
    use deep_diff_forge_core::descriptors::Mode;
    use std::cell::RefCell;
    thread_local! {
        static FAULT: RefCell<Option<Refusal>> = const { RefCell::new(None) };
        static MODES: RefCell<Vec<Mode>> = const { RefCell::new(Vec::new()) };
    }
    /// A reading on this thread is made in `mode`.
    #[cfg(target_os = "linux")]
    pub(super) fn read_in(mode: Mode) {
        MODES.with_borrow_mut(|modes| modes.push(mode));
    }
    /// The modes of this thread's readings since the last call, in order, taken.
    pub(crate) fn modes() -> Vec<Mode> {
        MODES.take()
    }
    /// The fault this thread's next reading answers with, taken: one reading only.
    pub(super) fn fault() -> Option<Refusal> {
        FAULT.take()
    }
    /// Run `f` with the next reading on this thread answering `fault`.
    pub(crate) fn with_fault<T>(fault: Refusal, f: impl FnOnce() -> T) -> T {
        FAULT.set(Some(fault));
        let result = f();
        FAULT.set(None);
        result
    }
}

/// Lane PDOOR (KI-460): the command-policy table, the door's decision and the restarted check,
/// each member that reads this process's table in its own clean re-run.
#[cfg(test)]
mod tests;
