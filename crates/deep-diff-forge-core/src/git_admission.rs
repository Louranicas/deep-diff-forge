//! Which Git the product starts repository commands under (lane CFGHOOK of 0.11.2, register
//! KI-429; Vesper's answers 0 to 3 in `cfghook-review/`, binding).
//!
//! The controls of [`crate::git::ARGS`] and the configuration listing hold for the Git whose
//! hook semantics this release audited: an event-wide switch per event of [`crate::git::HOOK_EVENTS`]
//! and the two key forms the listing refuses. Before the first repository-dependent Git command of
//! a request, the product runs `git version` from `/` (bounded, no repository, the launcher's
//! environment) and admits the line by [`TABLE`]:
//!
//! - an exact stable upstream release below 2.54: Git has no configuration hooks there (by Git's
//!   history: `hook.<name>.command` first appears in v2.54.0, `94f057755b79`);
//! - 2.54.x: refused, with no override: it runs configuration hooks and has no event-wide switch
//!   (`hook.<event>.enabled` first appears in v2.55.0, `e9019fcafe00`);
//! - 2.55.x and 2.56.x: admitted, the audited table (28 events, `hook.c` one blob
//!   `d10eef4763c6` from v2.55.0 to v2.56.1);
//! - a newer minor: refused unless the process was started with `--allow-unaudited-git-minor`
//!   naming exactly that minor (admitted but unaudited; [`admit_unaudited_minor`]);
//! - Apple's build (`git version X.Y.Z (Apple Git-N)`) with an upstream base below 2.54: admitted
//!   after a capability probe, once per process for the absolute executable and the exact line
//!   ([`apple_probe`]); every other vendor suffix refuses;
//! - a pre-release, development, malformed, overflowed or control-bearing line: refused.
//!
//! The selected executable and its truthful version are operator-trusted: the table protects
//! against unsupported semantics, not against a replacement `git` that lies.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// A Git version: three decimal fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version {
    fn minor_pair(self) -> (u32, u32) {
        (self.major, self.minor)
    }
}

/// The vendor families a row of [`TABLE`] can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Family {
    /// Upstream Git: the line is `git version X.Y.Z` and nothing else.
    Upstream,
    /// Apple's build: `git version X.Y.Z (Apple Git-N)`, admitted by its own evidence
    /// ([`apple_probe`]), never by its number alone.
    Apple,
}

/// What a row of [`TABLE`] does with a version in its range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admit {
    /// No configuration hooks in this range: admitted.
    Legacy,
    /// Configuration hooks with the audited event table and switches: admitted.
    Audited,
    /// Configuration hooks without an event-wide switch this release admits: refused, with no
    /// override.
    Never,
    /// Admitted only after the family's own evidence function passes, once per process.
    Evidence,
}

/// One row of the admission table: versions `from <= MAJOR.MINOR < below` of `family`.
#[derive(Debug, Clone, Copy)]
pub struct Row {
    pub family: Family,
    pub from: (u32, u32),
    pub below: (u32, u32),
    pub admit: Admit,
}

/// The admission table of this release. A version no row holds is newer than the audited
/// table (refused unless [`admit_unaudited_minor`] names its minor) or of a family no row names
/// (refused).
pub const TABLE: &[Row] = &[
    Row {
        family: Family::Upstream,
        from: (0, 0),
        below: (2, 54),
        admit: Admit::Legacy,
    },
    Row {
        family: Family::Upstream,
        from: (2, 54),
        below: (2, 55),
        admit: Admit::Never,
    },
    Row {
        family: Family::Upstream,
        from: (2, 55),
        below: (2, 57),
        admit: Admit::Audited,
    },
    Row {
        family: Family::Apple,
        from: (0, 0),
        below: (2, 54),
        admit: Admit::Evidence,
    },
];

/// The newest minor [`TABLE`] audits; [`admit_unaudited_minor`] takes only a newer one.
pub const NEWEST_AUDITED: (u32, u32) = (2, 56);

/// The most digits a version field may have; more is refused as overflowed.
const FIELD_DIGITS: usize = 5;
/// The most digits of Apple's build number.
const BUILD_DIGITS: usize = 6;
/// The most bytes of a version line read; a longer line is refused.
const LINE_MOST: usize = 128;
/// The most bytes of a version shown in words.
const SHOWN_MOST: usize = 64;

/// A version line, read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// `git version X.Y.Z`.
    Upstream(Version),
    /// `git version X.Y.Z (Apple Git-N)`.
    Apple { base: Version, build: u32 },
    /// Three version fields and a vendor suffix no row names (` (...)`, `.windows.N`).
    OtherVendor,
    /// Anything else: pre-release, development, malformed, overflowed, control-bearing.
    Unparseable,
}

/// A decimal field of at most `digits` ASCII digits, by checked conversion.
fn field(text: &str, digits: usize) -> Option<u32> {
    if text.is_empty() || text.len() > digits || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Read the output of `git version`: one line, its final newline the only one.
#[must_use]
pub fn parse(output: &[u8]) -> Line {
    let Some(line) = output.strip_suffix(b"\n") else {
        return Line::Unparseable;
    };
    if line.len() > LINE_MOST || !line.iter().all(|b| (0x20..0x7f).contains(b)) {
        return Line::Unparseable;
    }
    let Ok(line) = std::str::from_utf8(line) else {
        return Line::Unparseable;
    };
    let Some(rest) = line.strip_prefix("git version ") else {
        return Line::Unparseable;
    };
    let (number, suffix) = match rest.find([' ', '-']) {
        Some(at) => rest.split_at(at),
        None => (rest, ""),
    };
    let fields: Vec<&str> = number.split('.').collect();
    let three = |fields: &[&str]| -> Option<Version> {
        Some(Version {
            major: field(fields.first()?, FIELD_DIGITS)?,
            minor: field(fields.get(1)?, FIELD_DIGITS)?,
            patch: field(fields.get(2)?, FIELD_DIGITS)?,
        })
    };
    let Some(version) = three(&fields) else {
        return Line::Unparseable;
    };
    if fields.len() > 3 {
        // `2.56.1.windows.1` is Git for Windows; `2.56.1.123.gabcdef` a development build.
        return if fields.get(3) == Some(&"windows") {
            Line::OtherVendor
        } else {
            Line::Unparseable
        };
    }
    if suffix.is_empty() {
        return Line::Upstream(version);
    }
    let Some(vendor) = suffix.strip_prefix(" (") else {
        return Line::Unparseable;
    };
    match vendor
        .strip_prefix("Apple Git-")
        .and_then(|build| build.strip_suffix(')'))
        .and_then(|build| field(build, BUILD_DIGITS))
    {
        Some(build) => Line::Apple {
            base: version,
            build,
        },
        None => Line::OtherVendor,
    }
}

/// How an admitted Git was admitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    /// Below 2.54: no configuration hooks.
    Legacy,
    /// An audited minor.
    Audited,
    /// A newer minor the operator admitted at start-up: admitted but unaudited.
    Unaudited,
    /// Apple's build, behaviorally checked by [`apple_probe`].
    AppleChecked,
}

/// An admitted Git.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Admitted {
    pub version: Version,
    pub how: How,
}

/// Why a Git was not admitted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The line is not one this release reads (pre-release, development, malformed).
    Unparseable { shown: String },
    /// 2.54.x.
    Gap { shown: String },
    /// A minor newer than the audited table, not admitted at start-up.
    Newer {
        shown: String,
        major: u32,
        minor: u32,
    },
    /// A vendor build no row admits, or Apple's whose evidence failed (`why`).
    Vendor { shown: String, why: Option<String> },
}

/// The fixed words of a refused version (Vesper's answer 0, section 2.3).
pub const VERSION_NOT_ADMITTED: &str = "this Git version is not admitted for hook-free repository reads; use a Git version whose configuration-hook events DDF supports";

/// The fixed words of a refused vendor build (Vesper's answer 3, section 1).
pub const VENDOR_NOT_ADMITTED: &str = "this vendor Git build could not be admitted for hook-free repository reads; install an audited upstream Git and put it first on PATH for deep-diff-forge";

impl Refusal {
    /// The version as shown: sanitized and bounded.
    #[must_use]
    pub fn shown(&self) -> &str {
        match self {
            Self::Unparseable { shown }
            | Self::Gap { shown }
            | Self::Newer { shown, .. }
            | Self::Vendor { shown, .. } => shown,
        }
    }
}

impl std::fmt::Display for Refusal {
    /// The words at a server or command-line door (the lane's words around Vesper's fixed
    /// sentences, for a reader's wording).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unparseable { shown } => {
                write!(f, "{VERSION_NOT_ADMITTED} (`git version` said: {shown})")
            }
            Self::Gap { shown } => write!(
                f,
                "{VERSION_NOT_ADMITTED} (Git {shown} implements configuration hooks without an event-wide disable mechanism this release admits)"
            ),
            Self::Newer {
                shown,
                major,
                minor,
            } => write!(
                f,
                "{VERSION_NOT_ADMITTED} (Git {shown} is newer than the versions this release audited for configuration hooks; an operator who accepts the stated residual may start deep-diff-forge with --allow-unaudited-git-minor {major}.{minor}: admitted but unaudited)"
            ),
            Self::Vendor { shown, why: None } => {
                write!(f, "{VENDOR_NOT_ADMITTED} (`git version` said: {shown})")
            }
            Self::Vendor {
                shown,
                why: Some(why),
            } => write!(
                f,
                "{VENDOR_NOT_ADMITTED} (`git version` said: {shown}; its capability probe: {why})"
            ),
        }
    }
}

/// The version line as shown in words: sanitized and bounded.
fn shown(output: &[u8]) -> String {
    let text = String::from_utf8_lossy(output.strip_suffix(b"\n").unwrap_or(output));
    let text = text.strip_prefix("git version ").unwrap_or(&text);
    crate::display_safe_bounded(text, SHOWN_MOST)
}

/// The minor the process admits as unaudited, set once at start-up.
static UNAUDITED_MINOR: OnceLock<(u32, u32)> = OnceLock::new();

/// Read `MAJOR.MINOR` as `--allow-unaudited-git-minor` takes it: two decimal fields, a minor
/// newer than [`NEWEST_AUDITED`].
///
/// # Errors
/// Words for the usage error.
pub fn parse_unaudited_minor(text: &str) -> Result<(u32, u32), String> {
    let shown = crate::display_safe_bounded(text, SHOWN_MOST);
    let mut parts = text.split('.');
    let (Some(major), Some(minor), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(format!(
            "--allow-unaudited-git-minor takes one exact MAJOR.MINOR (such as 2.57), not {shown}"
        ));
    };
    let (Some(major), Some(minor)) = (field(major, FIELD_DIGITS), field(minor, FIELD_DIGITS))
    else {
        return Err(format!(
            "--allow-unaudited-git-minor takes one exact MAJOR.MINOR (such as 2.57), not {shown}"
        ));
    };
    if (major, minor) <= NEWEST_AUDITED {
        return Err(format!(
            "--allow-unaudited-git-minor admits only a minor newer than the audited Git {}.{}, not {shown}",
            NEWEST_AUDITED.0, NEWEST_AUDITED.1
        ));
    }
    Ok((major, minor))
}

/// Admit exactly the minor `text` names for the rest of this process, as unaudited (the
/// start-up option `--allow-unaudited-git-minor` of a one-shot command or a server; the hooks
/// have no such option). Set once: a second call is refused.
///
/// # Errors
/// Words for the usage error.
pub fn admit_unaudited_minor(text: &str) -> Result<(), String> {
    let minor = parse_unaudited_minor(text)?;
    UNAUDITED_MINOR
        .set(minor)
        .map_err(|_| "--allow-unaudited-git-minor is given once".to_owned())
}

/// The minor this process admits as unaudited, if any.
#[must_use]
pub fn unaudited_minor() -> Option<(u32, u32)> {
    UNAUDITED_MINOR.get().copied()
}

/// Decide a version line by [`TABLE`]; `evidence` is asked for a row whose admission is
/// [`Admit::Evidence`] (an `Err` carries why it failed).
///
/// # Errors
/// The [`Refusal`].
pub fn decide(
    output: &[u8],
    unaudited: Option<(u32, u32)>,
    evidence: impl FnOnce(Family) -> Result<(), String>,
) -> Result<Admitted, Refusal> {
    let shown = shown(output);
    let (family, version) = match parse(output) {
        Line::Upstream(version) => (Family::Upstream, version),
        Line::Apple { base, .. } => (Family::Apple, base),
        Line::OtherVendor => return Err(Refusal::Vendor { shown, why: None }),
        Line::Unparseable => return Err(Refusal::Unparseable { shown }),
    };
    let pair = version.minor_pair();
    let row = TABLE
        .iter()
        .find(|row| row.family == family && row.from <= pair && pair < row.below);
    match row.map(|row| row.admit) {
        Some(Admit::Legacy) => Ok(Admitted {
            version,
            how: How::Legacy,
        }),
        Some(Admit::Audited) => Ok(Admitted {
            version,
            how: How::Audited,
        }),
        Some(Admit::Never) => Err(Refusal::Gap { shown }),
        Some(Admit::Evidence) => match evidence(family) {
            Ok(()) => Ok(Admitted {
                version,
                how: How::AppleChecked,
            }),
            Err(why) => Err(Refusal::Vendor {
                shown,
                why: Some(why),
            }),
        },
        None if family == Family::Upstream && pair > NEWEST_AUDITED => {
            if unaudited == Some(pair) {
                Ok(Admitted {
                    version,
                    how: How::Unaudited,
                })
            } else {
                Err(Refusal::Newer {
                    shown,
                    major: version.major,
                    minor: version.minor,
                })
            }
        }
        None => Err(Refusal::Vendor { shown, why: None }),
    }
}

/// Why no decision could be made: `git version` could not be run, or did not end well.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotAdmitted {
    Refused(Refusal),
    /// The launch's own failure, in the launcher's words (`what` failed: `detail`).
    Launch {
        timed_out: bool,
        /// Whether a process was started; `false`: none was.
        started: bool,
        detail: String,
    },
}

/// Decisions of the current request: one per Git program and search path. A server clears it at
/// the start of every request ([`begin_request`]); a one-shot process never does, so its one
/// request is the process.
static REQUEST: Mutex<Vec<Decided>> = Mutex::new(Vec::new());

/// One decision of [`REQUEST`]: the Git program, the search path, the decision.
type Decided = (OsString, Option<OsString>, Result<Admitted, Refusal>);

/// Apple executables and lines that passed [`apple_probe`] in this process.
static APPLE_CHECKED: Mutex<Vec<(PathBuf, Vec<u8>)>> = Mutex::new(Vec::new());

/// Begin a request: the next Git command of this process asks `git version` again (Vesper's
/// answer 1: admission per request at a long-running server).
pub fn begin_request() {
    REQUEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
}

/// The `PATH` a command with the extra environment `env` would search.
fn search_path(env: &[(OsString, OsString)]) -> Option<OsString> {
    env.iter()
        .rev()
        .find(|(name, _)| name == "PATH")
        .map(|(_, value)| value.clone())
        .or_else(process_path)
}

/// This process's `PATH`: the environment read through this one door.
#[expect(
    clippy::disallowed_methods,
    reason = "the admission's search path is the one a Git command of this process would search"
)]
fn process_path() -> Option<OsString> {
    std::env::var_os("PATH")
}

/// The absolute executable `program` names on `path`, as `execvp` would find it: a name with a
/// `/` as it is, else the first regular file that is executable in a directory of `path`.
fn executable(program: &OsStr, path: Option<&OsStr>) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt as _;
    let named = Path::new(program);
    if program.as_encoded_bytes().contains(&b'/') {
        return std::fs::canonicalize(named).ok();
    }
    std::env::split_paths(path?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(named))
        .find(|candidate| {
            std::fs::metadata(candidate)
                .is_ok_and(|found| found.is_file() && found.permissions().mode() & 0o111 != 0)
        })
        .and_then(|found| std::fs::canonicalize(found).ok())
}

/// The output of `git version` from `/` under the launcher's hardening and `env`, within `time`.
fn version_output(
    program: &OsStr,
    env: &[(OsString, OsString)],
    time: Duration,
) -> Result<Vec<u8>, NotAdmitted> {
    let mut command = launcher(program);
    command
        .current_dir("/")
        .envs(env.iter().map(|(k, v)| (k, v)));
    for name in crate::git::ENV_REMOVED {
        command.env_remove(name);
    }
    // A re-started caller's marker is not Git's (lane GDOOR, KI-457).
    for name in crate::descriptors::reserved() {
        command.env_remove(name);
    }
    command.envs(crate::git::ENV_SET.iter().copied());
    command.args(crate::git::ARGS).arg("version");
    bounded(&mut command, "git version", time)
}

/// A command for `program`: the one door this module starts a process by.
#[expect(
    clippy::disallowed_methods,
    reason = "the admission's Git door: `git version` and the capability probe, both bounded"
)]
fn launcher(program: impl AsRef<OsStr>) -> std::process::Command {
    std::process::Command::new(program)
}

/// The admission's descriptor refusal when a reading finds a descriptor above 2 that is open across
/// `exec` (lane PDOOR, KI-460; Vesper's answer 4 on the lane's three readers, section 2, line W5,
/// verbatim).
pub const DESCRIPTOR_FOUND: &str = "git admission: this process holds an inheritable descriptor outside standard input, output and error; the requested Git process was not started";
/// The admission's refusal when that reading does not complete (her line W6 there, verbatim).
pub const DESCRIPTORS_UNCHECKED: &str = "git admission: inherited descriptors could not be checked completely; the requested Git process was not started";

/// The admission's descriptor reading (lane PDOOR, KI-460; Vesper's answer 0 on its plan,
/// section 9), at every [`require`] and [`require_within`] call and again in [`bounded`],
/// immediately before `git version` or a probe command starts: one
/// [`Mode::ConcurrentSpawn`](crate::descriptors::Mode::ConcurrentSpawn) reading; a found
/// descriptor or an incomplete reading is a launch failure with fixed words and no number. Off
/// Linux it reads nothing.
fn descriptors_checked() -> Result<(), NotAdmitted> {
    let refused = |detail: &str| NotAdmitted::Launch {
        timed_out: false,
        started: false,
        detail: detail.to_owned(),
    };
    #[cfg(test)]
    match descriptor_testing::reached() {
        descriptor_testing::Answer::Clean => return Ok(()),
        descriptor_testing::Answer::Refuse(words) => return Err(refused(words)),
        descriptor_testing::Answer::Real => {}
    }
    #[cfg(target_os = "linux")]
    match crate::descriptors::inheritable(crate::descriptors::Mode::ConcurrentSpawn) {
        Ok(found) if found.is_empty() => {}
        Ok(_) => return Err(refused(DESCRIPTOR_FOUND)),
        Err(_) => return Err(refused(DESCRIPTORS_UNCHECKED)),
    }
    #[cfg(not(target_os = "linux"))]
    let _ = refused;
    Ok(())
}

/// A test's view of [`descriptors_checked`]: how many readings this thread made, and a refusal
/// the next one answers with.
#[cfg(test)]
pub(crate) mod descriptor_testing {
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    thread_local! {
        static READINGS: Cell<usize> = const { Cell::new(0) };
        static ANSWERS: RefCell<VecDeque<Option<&'static str>>> =
            const { RefCell::new(VecDeque::new()) };
    }
    /// What a reading answers in a test.
    pub(super) enum Answer {
        /// A clean table, without the real reading.
        Clean,
        /// This refusal.
        Refuse(&'static str),
        /// Nothing queued: the real reading.
        Real,
    }
    /// Count a reading; the answer queued for it, taken.
    pub(super) fn reached() -> Answer {
        READINGS.set(READINGS.get() + 1);
        match ANSWERS.with_borrow_mut(VecDeque::pop_front) {
            Some(None) => Answer::Clean,
            Some(Some(words)) => Answer::Refuse(words),
            None => Answer::Real,
        }
    }
    /// The readings this thread made since the last call, taken.
    pub(crate) fn readings() -> usize {
        READINGS.take()
    }
    /// This thread's next readings answer `answers` in order (`None`: a clean table); after
    /// them, the real reading.
    pub(crate) fn answer(answers: &[Option<&'static str>]) {
        ANSWERS.set(answers.iter().copied().collect());
    }
}

/// The most time one command of the admission takes: `git version` and each of the probe's.
const COMMAND_TIME: Duration = Duration::from_secs(10);

/// Run `command` bounded (`time`, 4 KiB of output), its status 0.
fn bounded(
    command: &mut std::process::Command,
    what: &str,
    time: Duration,
) -> Result<Vec<u8>, NotAdmitted> {
    use crate::process::{Limits, run_bounded};
    let limits = Limits {
        time,
        stdout_bytes: 4096,
        stderr_bytes: 0,
    };
    // The door's restart marker is no program's (lane PDOOR, KI-460): removed last, after every
    // overlay and the fixed Git environment, immediately before the start (Vesper's answer 3 on
    // lane PDOOR, reviewer N1).
    command.env_remove(crate::descriptors::RESTARTED_BY);
    // The launcher's start: the last reading immediately before `git version` or the probe.
    descriptors_checked()?;
    match run_bounded(command, &[], limits) {
        Ok(done) if done.status.success() => Ok(done.stdout),
        Ok(done) => Err(NotAdmitted::Launch {
            timed_out: false,
            started: true,
            detail: format!("`{what}` ended with {}", done.status),
        }),
        Err(stopped) => Err(launch_failed(what, &stopped)),
    }
}

/// The failure of a launch of `what` that gave no status. Only one that was not started is said to
/// be one that could not be run (lane SPAWNF of 0.11.2; Vesper's answer 17, C).
fn launch_failed(what: &str, stopped: &crate::process::Stopped) -> NotAdmitted {
    use crate::process::Stopped;
    let (timed_out, started, detail) = match stopped {
        Stopped::Spawn(e) => (false, false, format!("could not run `{what}`: {e}")),
        Stopped::TimedOut { .. } => (true, true, format!("`{what}` ran past its time limit")),
        Stopped::OutputLimit { .. } => (
            false,
            true,
            format!("`{what}` wrote more than its output limit"),
        ),
        Stopped::Io(e) => (
            false,
            true,
            format!("`{what}` was started, but its result could not be read: {e}"),
        ),
    };
    NotAdmitted::Launch {
        timed_out,
        started,
        detail,
    }
}

#[cfg(test)]
mod launch_failure_tests {
    use super::{NotAdmitted, launch_failed};
    use crate::process::Stopped;

    /// Lane SPAWNF: a `git version` that was started is never said not to have run, and only one
    /// that was not is `started: false`; the one that ran out of its time is told apart.
    #[test]
    fn only_a_launch_that_was_not_started_is_said_not_to_have_run() {
        let io = || std::io::Error::other("x");
        for (stopped, timed_out, started, detail) in [
            (
                Stopped::Spawn(io()),
                false,
                false,
                "could not run `git version`: x",
            ),
            (
                Stopped::Io(io()),
                false,
                true,
                "`git version` was started, but its result could not be read: x",
            ),
            (
                Stopped::OutputLimit { limit_bytes: 1 },
                false,
                true,
                "`git version` wrote more than its output limit",
            ),
            (
                Stopped::TimedOut {
                    limit: std::time::Duration::ZERO,
                },
                true,
                true,
                "`git version` ran past its time limit",
            ),
        ] {
            let expected = NotAdmitted::Launch {
                timed_out,
                started,
                detail: detail.to_owned(),
            };
            assert_eq!(launch_failed("git version", &stopped), expected);
        }
    }
}

/// Admission for a Git command the launcher is about to start: `program` with the extra
/// environment `env`, decided once per request ([`begin_request`]).
///
/// See `SECURITY.md`, “Patch and agent child descriptors,” for the multithreaded descriptor-snapshot limit on direct library child starts.
///
/// # Errors
/// [`NotAdmitted`]: the refusal, or why `git version` could not be read.
pub fn require(program: &OsStr, env: &[(OsString, OsString)]) -> Result<Admitted, NotAdmitted> {
    require_within(program, env, COMMAND_TIME)
}

/// [`require`] for a caller with `time` left: `git version` is stopped at the shorter of `time`
/// and its own bound (the capability probe keeps its own bound per command).
///
/// See `SECURITY.md`, “Patch and agent child descriptors,” for the multithreaded descriptor-snapshot limit on direct library child starts.
///
/// # Errors
/// [`NotAdmitted`]: the refusal, or why `git version` could not be read.
pub fn require_within(
    program: &OsStr,
    env: &[(OsString, OsString)],
    time: Duration,
) -> Result<Admitted, NotAdmitted> {
    descriptors_checked()?;
    let path = search_path(env);
    {
        let decided = REQUEST
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((.., decision)) = decided
            .iter()
            .find(|(named, searched, _)| named == program && *searched == path)
        {
            return decision.clone().map_err(NotAdmitted::Refused);
        }
    }
    let output = version_output(program, env, time.min(COMMAND_TIME))?;
    let decision = decide(&output, unaudited_minor(), |family| match family {
        Family::Apple => apple_checked(program, path.as_deref(), env, &output),
        Family::Upstream => Err("no evidence function for upstream Git".to_owned()),
    });
    REQUEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push((program.to_owned(), path, decision.clone()));
    decision.map_err(NotAdmitted::Refused)
}

/// Where the capability probe makes its scratch repositories: set once by the program (the
/// hooks' scratch directory in the user's state directory, outside every root it serves).
static PROBE_SCRATCH: OnceLock<fn() -> Result<PathBuf, String>> = OnceLock::new();

/// Set where [`apple_probe`] makes its scratch repositories. Set once; a second call is ignored.
pub fn set_probe_scratch(place: fn() -> Result<PathBuf, String>) {
    let _ = PROBE_SCRATCH.set(place);
}

/// The roots a server of this process may read; the probe's scratch lies outside each.
static ROOTS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Note the roots a server of this process may read (`--allow-repo`).
pub fn note_roots(roots: &[PathBuf]) {
    ROOTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .extend(
            roots
                .iter()
                .filter_map(|root| std::fs::canonicalize(root).ok()),
        );
}

/// The probe's scratch place, refused where it lies inside a noted root or the current directory.
fn probe_place() -> Result<PathBuf, String> {
    let place = PROBE_SCRATCH
        .get()
        .ok_or_else(|| "this program has no scratch place for it".to_owned())?()?;
    let resolved = std::fs::canonicalize(&place)
        .map_err(|e| format!("its scratch place could not be resolved: {e}"))?;
    let roots = ROOTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let here = std::env::current_dir()
        .and_then(std::fs::canonicalize)
        .map_err(|e| format!("the current directory could not be resolved: {e}"))?;
    if roots
        .iter()
        .chain(std::iter::once(&here))
        .any(|root| resolved.starts_with(root))
    {
        return Err(
            "its scratch place lies inside an allowed root or the current directory".to_owned(),
        );
    }
    Ok(resolved)
}

/// Apple's evidence, once per process for the absolute executable and the exact line: the probe,
/// then the line read again from that executable must be the same.
fn apple_checked(
    program: &OsStr,
    path: Option<&OsStr>,
    env: &[(OsString, OsString)],
    line: &[u8],
) -> Result<(), String> {
    let exe = executable(program, path)
        .ok_or_else(|| "its executable could not be found on the search path".to_owned())?;
    {
        let checked = APPLE_CHECKED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if checked
            .iter()
            .any(|(done, said)| *done == exe && said == line)
        {
            return Ok(());
        }
    }
    apple_probe(&exe, &probe_place()?)?;
    let again = version_output(exe.as_os_str(), env, COMMAND_TIME).map_err(|e| match e {
        NotAdmitted::Launch { detail, .. } => detail,
        NotAdmitted::Refused(refusal) => refusal.to_string(),
    })?;
    if again != line {
        return Err(
            "the executable's version line changed between the probe and its admission".to_owned(),
        );
    }
    APPLE_CHECKED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push((exe, line.to_vec()));
    Ok(())
}

/// The canary the probe's hooks run: fixed bytes of this program, with no variable, path or
/// argument in them. It makes an empty file named [`CANARY_MARK`] in the hook's working
/// directory, which is the probe's own scratch repository (Git runs a hook at the top of the
/// working tree: `Documentation/githooks.adoc`, "Hooks run in the root of the working tree").
pub const CANARY_COMMAND: &str = ": >ddf-probe-ran";
/// The file [`CANARY_COMMAND`] makes.
pub const CANARY_MARK: &str = "ddf-probe-ran";
/// The most bytes the probe's scratch may hold when it is removed; more refuses.
const PROBE_SCRATCH_MOST: u64 = 1 << 20;

/// Apple's capability probe (Vesper's answer 3, section 1), for the absolute executable `exe`, in
/// a new directory made in `parent`:
///
/// 1. in a new repository, a filesystem `post-index-change` hook running [`CANARY_COMMAND`] runs
///    on `git add` (the positive control: the probe can see a hook run);
/// 2. in a second new repository, [`CANARY_COMMAND`] defined as a configuration hook for
///    `post-index-change` does NOT run on `git add`, nor on the refresh of `git diff` after a
///    tracked file's time changed (the measured path of KI-429).
///
/// Every Git runs bounded ([`crate::process::run_bounded`]: time, output, its own process group)
/// with a cleared environment (`PATH` alone kept, a private `HOME` in the scratch, system and
/// global configuration off), fixed arguments, from the probe's own repositories. The scratch is
/// removed before the answer; a failure to remove it refuses.
///
/// # Errors
/// Why the probe refused.
pub fn apple_probe(exe: &Path, parent: &Path) -> Result<(), String> {
    let scratch = new_scratch(parent)?;
    let answer = probe_in(exe, &scratch);
    let size = tree_size(&scratch);
    std::fs::remove_dir_all(&scratch)
        .map_err(|e| format!("its scratch directory could not be removed: {e}"))?;
    answer?;
    if size > PROBE_SCRATCH_MOST {
        return Err("its scratch directory grew past its bound".to_owned());
    }
    Ok(())
}

/// A new directory of mode 0700 in `parent`, by a name no other call of this process uses.
fn new_scratch(parent: &Path) -> Result<PathBuf, String> {
    use std::os::unix::fs::DirBuilderExt as _;
    static MADE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let made = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let at = parent.join(format!("git-probe-{}-{made}", std::process::id()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&at)
        .map_err(|e| format!("its scratch directory could not be made: {e}"))?;
    Ok(at)
}

/// The bytes of the regular files under `dir` (links not followed); `u64::MAX` where it cannot
/// be read.
fn tree_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return u64::MAX;
    };
    let mut total = 0u64;
    for entry in entries {
        let Ok(entry) = entry else { return u64::MAX };
        let Ok(found) = entry.metadata() else {
            return u64::MAX;
        };
        let size = if found.is_dir() {
            tree_size(&entry.path())
        } else {
            found.len()
        };
        total = total.saturating_add(size);
    }
    total
}

/// The two parts of [`apple_probe`] in `scratch`.
fn probe_in(exe: &Path, scratch: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;
    let home = scratch.join("home");
    let (filesystem, configuration) = (scratch.join("a"), scratch.join("b"));
    for dir in [&home, &filesystem, &configuration] {
        std::fs::create_dir(dir).map_err(|e| format!("could not make {}: {e}", dir.display()))?;
    }
    let git = |cwd: &Path, args: &[&str]| -> Result<(), String> {
        let mut command = launcher(exe);
        command.env_clear().current_dir(cwd);
        if let Some(path) = process_path() {
            command.env("PATH", path);
        }
        command
            .env("HOME", &home)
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
        bounded(
            &mut command,
            &format!("git {}", args.join(" ")),
            COMMAND_TIME,
        )
        .map_err(|e| match e {
            NotAdmitted::Launch { detail, .. } => detail,
            NotAdmitted::Refused(refusal) => refusal.to_string(),
        })?;
        Ok(())
    };
    let write = |at: PathBuf, text: &str| {
        std::fs::write(&at, text).map_err(|e| format!("could not write {}: {e}", at.display()))
    };
    // 1. The positive control: a filesystem hook runs.
    git(&filesystem, &["init", "-q", "."])?;
    let hook = filesystem.join(".git/hooks/post-index-change");
    write(hook.clone(), &format!("#!/bin/sh\n{CANARY_COMMAND}\n"))?;
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("could not make the hook executable: {e}"))?;
    write(filesystem.join("f"), "f\n")?;
    git(&filesystem, &["add", "f"])?;
    if !filesystem.join(CANARY_MARK).exists() {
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
    let tracked = configuration.join("f");
    write(tracked.clone(), "f\n")?;
    git(&configuration, &["add", "f"])?;
    let file = std::fs::File::options()
        .write(true)
        .open(&tracked)
        .map_err(|e| format!("could not open {}: {e}", tracked.display()))?;
    let then = file
        .metadata()
        .and_then(|found| found.modified())
        .map_err(|e| format!("could not read a file's time: {e}"))?;
    file.set_modified(then + Duration::from_secs(7))
        .map_err(|e| format!("could not change a file's time: {e}"))?;
    drop(file);
    git(&configuration, &["diff", "--quiet"])?;
    if configuration.join(CANARY_MARK).exists() {
        return Err("a configuration hook for post-index-change ran".to_owned());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upstream(major: u32, minor: u32, patch: u32) -> Line {
        Line::Upstream(Version {
            major,
            minor,
            patch,
        })
    }

    /// Vesper's answer 2, section 5, and answer 3, section 1: the lines read.
    #[test]
    fn version_lines_are_read_exactly() {
        for (line, read) in [
            (&b"git version 2.56.1\n"[..], upstream(2, 56, 1)),
            (b"git version 2.53.0\n", upstream(2, 53, 0)),
            (b"git version 1.8.3\n", upstream(1, 8, 3)),
            (b"git version 2.57.0\n", upstream(2, 57, 0)),
            (
                b"git version 2.39.5 (Apple Git-154)\n",
                Line::Apple {
                    base: Version {
                        major: 2,
                        minor: 39,
                        patch: 5,
                    },
                    build: 154,
                },
            ),
            (b"git version 2.56.1.windows.1\n", Line::OtherVendor),
            (b"git version 2.56.1 (Vendor Git-1)\n", Line::OtherVendor),
            (b"git version 2.39.5 (Apple Git-154) \n", Line::OtherVendor),
            (b"git version 2.39.5 (Apple Git-154)x\n", Line::OtherVendor),
            (
                b"git version 2.39.5 (Apple Git-1234567)\n",
                Line::OtherVendor,
            ),
            (b"git version 2.39.5 (Apple Git-)\n", Line::OtherVendor),
            (b"git version 2.57.0-rc0\n", Line::Unparseable),
            (b"git version 2.57.0.rc0\n", Line::Unparseable),
            (b"git version 2.56.1.123.gabcdef\n", Line::Unparseable),
            (b"git version 2.56\n", Line::Unparseable),
            (b"git version 2.56.1", Line::Unparseable),
            (b"git version 2.56.1\n\n", Line::Unparseable),
            (b"git version 2.56.1\r\n", Line::Unparseable),
            (b"git version 2.56.1\x1b[0m\n", Line::Unparseable),
            (b"git version 99999999999.1.1\n", Line::Unparseable),
            (b"git version 4294967296.1.1\n", Line::Unparseable),
            (b"git version +2.56.1\n", Line::Unparseable),
            (b"git version 2..1\n", Line::Unparseable),
            (b"Git version 2.56.1\n", Line::Unparseable),
            (b"git  version 2.56.1\n", Line::Unparseable),
            (b"", Line::Unparseable),
            (b"git version \xff.56.1\n", Line::Unparseable),
        ] {
            assert_eq!(parse(line), read, "{}", String::from_utf8_lossy(line));
        }
        let long = format!("git version 2.56.1 ({})\n", "x".repeat(200));
        assert_eq!(parse(long.as_bytes()), Line::Unparseable);
    }

    /// The admission table, row by row, and the exact-minor option.
    #[test]
    fn the_table_admits_by_row_and_the_option_by_exact_minor() {
        let no_evidence = |_: Family| -> Result<(), String> { panic!("evidence asked") };
        let how = |line: &[u8], unaudited| decide(line, unaudited, no_evidence).map(|a| a.how);
        assert_eq!(how(b"git version 2.53.9\n", None), Ok(How::Legacy));
        assert_eq!(how(b"git version 1.0.0\n", None), Ok(How::Legacy));
        assert_eq!(how(b"git version 2.55.0\n", None), Ok(How::Audited));
        assert_eq!(how(b"git version 2.56.1\n", None), Ok(How::Audited));
        assert!(matches!(
            how(b"git version 2.54.0\n", None),
            Err(Refusal::Gap { .. })
        ));
        assert!(matches!(
            how(b"git version 2.54.3\n", Some((2, 54))),
            Err(Refusal::Gap { .. })
        ));
        assert!(matches!(
            how(b"git version 2.57.0\n", None),
            Err(Refusal::Newer {
                major: 2,
                minor: 57,
                ..
            })
        ));
        assert_eq!(
            how(b"git version 2.57.3\n", Some((2, 57))),
            Ok(How::Unaudited)
        );
        assert!(how(b"git version 2.58.0\n", Some((2, 57))).is_err());
        assert!(how(b"git version 3.0.0\n", Some((2, 57))).is_err());
        assert_eq!(
            how(b"git version 3.0.1\n", Some((3, 0))),
            Ok(How::Unaudited)
        );
        assert!(matches!(
            how(b"git version 2.57.0-rc0\n", Some((2, 57))),
            Err(Refusal::Unparseable { .. })
        ));
        assert!(matches!(
            how(b"git version 2.56.1.windows.1\n", None),
            Err(Refusal::Vendor { why: None, .. })
        ));
        // Apple's above its row: no evidence asked, refused.
        assert!(matches!(
            how(b"git version 2.54.0 (Apple Git-1)\n", None),
            Err(Refusal::Vendor { why: None, .. })
        ));
        // Apple's in its row: admitted only by its evidence.
        let apple = b"git version 2.39.5 (Apple Git-154)\n";
        assert_eq!(
            decide(apple, None, |family| {
                assert_eq!(family, Family::Apple);
                Ok(())
            })
            .map(|a| a.how),
            Ok(How::AppleChecked)
        );
        assert_eq!(
            decide(apple, None, |_| Err("no".to_owned())),
            Err(Refusal::Vendor {
                shown: "2.39.5 (Apple Git-154)".to_owned(),
                why: Some("no".to_owned())
            })
        );
    }

    #[test]
    fn the_option_takes_one_exact_newer_minor() {
        assert_eq!(parse_unaudited_minor("2.57"), Ok((2, 57)));
        assert_eq!(parse_unaudited_minor("3.0"), Ok((3, 0)));
        for refused in [
            "2.56",
            "2.54",
            "2.55",
            "1.9",
            "2.57.0",
            "2",
            "2.",
            ".57",
            "2.x",
            "*",
            "2.57+",
            "latest",
            ">=2.57",
            "2.57-2.58",
            " 2.57",
            "2.57 ",
            "",
            "02.057x",
            "999999.1",
        ] {
            assert!(parse_unaudited_minor(refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn a_shown_version_is_sanitized_and_bounded() {
        let refused = decide(
            format!("git version 2.56.1\x1b]0;{}\n", "y".repeat(300)).as_bytes(),
            None,
            |_| Ok(()),
        )
        .unwrap_err();
        assert!(!refused.shown().contains('\x1b'), "{}", refused.shown());
        assert!(
            refused.shown().len() <= SHOWN_MOST + 32,
            "{}",
            refused.shown()
        );
    }
}

/// Lane PDOOR (KI-460; Vesper's answer 0 on its plan, section 9, and section 10, note 2): the
/// admission reads this process's descriptors at every `require`/`require_within` call and again
/// in its one start, immediately before `git version`; each reading has its own member; a refused
/// reading starts no program.
#[cfg(test)]
#[cfg(target_os = "linux")]
mod descriptor_boundary_tests {
    use super::{
        DESCRIPTOR_FOUND, DESCRIPTORS_UNCHECKED, NotAdmitted, descriptor_testing, require,
        require_within,
    };
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    /// Vesper's two lines (her answer 2 on lane PDOOR's door, section 1 (b)), verbatim.
    #[test]
    fn the_admission_lines_are_hers() {
        assert_eq!(
            DESCRIPTOR_FOUND,
            "git admission: this process holds an inheritable descriptor outside standard input, output and error; the requested Git process was not started"
        );
        assert_eq!(
            DESCRIPTORS_UNCHECKED,
            "git admission: inherited descriptors could not be checked completely; the requested Git process was not started"
        );
    }

    /// A stand-in Git in a fresh directory (a fresh program: no decision of this request is kept
    /// for it) that answers `git version` as an admitted upstream Git and notes each call.
    #[expect(
        clippy::disallowed_methods,
        reason = "test: writes the stand-in Git from a child (no ETXTBSY) and waits for it"
    )]
    fn stand_in(dir: &Path) -> (OsString, PathBuf) {
        let stub = dir.join("git");
        let called = dir.join("called");
        let made = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                "printf '%s' \"$2\" > \"$1\" && chmod 700 \"$1\"",
                "sh",
            ])
            .arg(&stub)
            .arg(format!(
                "#!/bin/sh\necho \"$*\" >> '{}'\necho 'git version 2.50.1'\n",
                called.display()
            ))
            .stdin(std::process::Stdio::null())
            .spawn()
            .and_then(|mut child| child.wait());
        assert!(made.is_ok_and(|status| status.success()));
        (stub.into_os_string(), called)
    }

    fn refused_with(answer: Result<super::Admitted, NotAdmitted>, words: &str, place: &str) {
        match answer {
            Err(NotAdmitted::Launch {
                timed_out: false,
                started: false,
                detail,
            }) => assert_eq!(detail, words, "{place}"),
            other => panic!("{place}: {other:?}"),
        }
    }

    #[test]
    fn every_admission_call_reads_first() {
        for words in [DESCRIPTOR_FOUND, DESCRIPTORS_UNCHECKED] {
            let dir = scratch("call");
            let (stub, called) = stand_in(&dir);
            descriptor_testing::readings();
            descriptor_testing::answer(&[Some(words)]);
            refused_with(require(&stub, &[]), words, "require");
            assert_eq!(descriptor_testing::readings(), 1, "require: one reading");
            descriptor_testing::answer(&[Some(words)]);
            refused_with(
                require_within(&stub, &[], Duration::from_secs(5)),
                words,
                "require_within",
            );
            assert_eq!(
                descriptor_testing::readings(),
                1,
                "require_within: one reading"
            );
            assert!(!called.exists(), "a Git started after the refusal");
            assert!(!words.bytes().any(|b| b.is_ascii_digit()), "{words}");
        }
    }

    /// A call that finds this request's decision kept (no `git version` starts) reads too: the
    /// call's own reading is the only one there, and it refuses (her answer 0, section 9: "on
    /// every `require`/`require_within` call").
    #[test]
    fn a_kept_decision_s_call_reads_first() {
        // A fresh program per case: the path of a stand-in names its kept decision.
        for (case, words) in [
            ("kept-found", DESCRIPTOR_FOUND),
            ("kept-unchecked", DESCRIPTORS_UNCHECKED),
        ] {
            let dir = scratch(case);
            let (stub, called) = stand_in(&dir);
            descriptor_testing::readings();
            descriptor_testing::answer(&[None, None]);
            assert!(require(&stub, &[]).is_ok(), "(control) the first call");
            assert_eq!(
                descriptor_testing::readings(),
                2,
                "the first call's and its start's"
            );
            let versions = std::fs::read_to_string(&called).unwrap();
            descriptor_testing::answer(&[Some(words)]);
            refused_with(
                require_within(&stub, &[], Duration::from_secs(5)),
                words,
                "the kept decision's call",
            );
            assert_eq!(
                descriptor_testing::readings(),
                1,
                "the kept call's one reading"
            );
            assert_eq!(
                std::fs::read_to_string(&called).unwrap(),
                versions,
                "`git version` started again"
            );
        }
    }

    #[test]
    fn the_start_of_git_version_reads_again() {
        let dir = scratch("start");
        let (stub, called) = stand_in(&dir);
        descriptor_testing::readings();
        descriptor_testing::answer(&[None, Some(DESCRIPTOR_FOUND)]);
        refused_with(
            require(&stub, &[]),
            DESCRIPTOR_FOUND,
            "the launcher's start",
        );
        assert_eq!(
            descriptor_testing::readings(),
            2,
            "the call's and the start's"
        );
        assert!(!called.exists(), "`git version` started after the refusal");
        // The control: both readings clean, `git version` runs once.
        let dir = scratch("clean");
        let (stub, called) = stand_in(&dir);
        descriptor_testing::answer(&[None, None]);
        assert!(require(&stub, &[]).is_ok());
        assert_eq!(descriptor_testing::readings(), 2);
        assert_eq!(std::fs::read_to_string(called).unwrap().lines().count(), 1);
    }

    /// The real reading, not the seam: with an inheritable pipe held the admission refuses
    /// before `git version`. (Its clean control is the patch crate's members, in a clean re-run;
    /// this test process may hold its runner's descriptors.)
    #[test]
    fn a_real_inheritable_pipe_refuses_the_admission() {
        let _held = crate::descriptors::tests::inheritable_held();
        let dir = scratch("real");
        let (stub, called) = stand_in(&dir);
        let (read, write) = nix::unistd::pipe().unwrap();
        refused_with(require(&stub, &[]), DESCRIPTOR_FOUND, "a real pipe");
        assert!(!called.exists());
        drop((read, write));
    }

    /// The variable that tells [`the_marker_half`] where its recorder is.
    const MARKER_HALF_DIR: &str = "DDF_PDOOR_N1_DIR";

    /// The half of [`no_admission_git_gets_the_restart_marker`]: run with [`MARKER_HALF_DIR`] set
    /// (and the marker in its own environment), it asks the admission for the recorder with the
    /// marker in the caller's overlay, then runs Apple's capability probe with it; run by the
    /// harness alone it does nothing. Its descriptor readings answer clean through the seam: the
    /// member is about the environment.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: reads where its recorder is"
    )]
    fn the_marker_half() {
        let Some(dir) = std::env::var_os(MARKER_HALF_DIR) else {
            return;
        };
        let dir = PathBuf::from(dir);
        let stub = dir.join("git");
        descriptor_testing::answer(&[None; 64]);
        let overlay = [(
            OsString::from(crate::descriptors::RESTARTED_BY),
            OsString::from("1"),
        )];
        let _ = require(stub.as_os_str(), &overlay);
        let probe = dir.join("probe");
        std::fs::create_dir(&probe).unwrap();
        let _ = super::apple_probe(&stub, &probe);
    }

    /// Reviewer N1 (Vesper's answer 3 on lane PDOOR, section 4): the restart marker reaches no
    /// Git the admission starts, whether the caller's overlay names it or this process inherited
    /// it: a recorder that answers as Apple's Git records `${DDF_RESTARTED_BY-unset}` for its
    /// `git version` and for each command of the capability probe.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: runs this test binary's half once with the marker inherited"
    )]
    fn no_admission_git_gets_the_restart_marker() {
        let dir = scratch("marker");
        let log = dir.join("calls");
        let real = std::process::Command::new("/bin/sh")
            .args(["-c", "command -v git"])
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let real = String::from_utf8(real.stdout).unwrap();
        let script = format!(
            "#!/bin/sh\nprintf '%s\\t%s\\n' \"${{{marker}-unset}}\" \"$*\" >> '{log}'\ncase \" $* \" in *' version '*) echo 'git version 2.39.5 (Apple Git-154)'; exit 0;; esac\nexec '{real}' \"$@\"\n",
            marker = crate::descriptors::RESTARTED_BY,
            log = log.display(),
            real = real.trim()
        );
        let made = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                "printf '%s' \"$2\" > \"$1\" && chmod 700 \"$1\"",
                "sh",
            ])
            .arg(dir.join("git"))
            .arg(script)
            .stdin(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(made.success());
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "git_admission::descriptor_boundary_tests::the_marker_half",
                "--exact",
                "--test-threads=1",
            ])
            .env(MARKER_HALF_DIR, &*dir)
            .env(crate::descriptors::RESTARTED_BY, "inherited")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
            "the half: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let calls = std::fs::read_to_string(&log).unwrap();
        let lines: Vec<(&str, &str)> = calls
            .lines()
            .map(|line| line.split_once('\t').unwrap())
            .collect();
        assert!(
            lines.iter().any(|(_, args)| args.ends_with(" version")),
            "(control) `git version` ran: {calls}"
        );
        assert!(
            lines.iter().any(|(_, args)| args.contains("init")),
            "(control) the probe ran: {calls}"
        );
        for (marker, args) in &lines {
            assert_eq!(*marker, "unset", "the marker reached `git {args}`");
        }
    }

    /// A fresh directory beside this test binary (core has no dependency on the testkit),
    /// removed when it drops.
    struct Dir(PathBuf);
    impl std::ops::Deref for Dir {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn scratch(name: &str) -> Dir {
        let dir = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .join(format!("pdoor-admission-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }
}
