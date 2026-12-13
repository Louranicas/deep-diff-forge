//! The internal limited-Git role (lane PIDX, L1; Vesper's answer 3, "a trusted re-exec limiter"):
//! the product's own executable, started with argument 1 exactly
//! [`deep_diff_forge_core::git::LIMITED_GIT_ROLE`], sets its own `RLIMIT_FSIZE`, soft and hard, to
//! [`deep_diff_forge_core::git::PRIVATE_FILE_MOST`] (never above the hard limit it was started
//! with) and executes the Git program named by argument 2 with the rest of its arguments. Its
//! environment and standard streams are the ones it was started with. Its signal dispositions are
//! not all kept: SIGPIPE is reset to its default, as `std::process::Command` does for every child
//! (by reading: the Rust runtime ignores SIGPIPE when a program starts, and `Command`'s `do_exec`
//! in `library/std/src/sys/process/unix/unix.rs` sets it back to `SIG_DFL` before the exec);
//! other ignored signals stay ignored, SIGXFSZ included (measured: under a starter that ignores
//! SIGPIPE and SIGXFSZ, the program it executes has SIGPIPE at its default and SIGXFSZ ignored).
//! It reads nothing but those two arguments and its own current limit, and it never enters
//! review, daemon or hook logic. Anything else refuses with [`LIMITED_GIT_FAILED`] and one fixed
//! line.
//!
//! The limit is the operating system's, per regular file: a write that would cross it is cut
//! short, and one at or past it ends the process with `SIGXFSZ` where that signal's disposition is
//! the default; where the starter ignores SIGXFSZ, that write fails with `EFBIG` instead and the
//! limit still holds (by reading: `setrlimit(2)`, `RLIMIT_FSIZE`). A pipe is not a regular file and is not limited.

use deep_diff_forge_core::git::{
    LIMITED_GIT_FAILED, LIMITED_GIT_FAILED_WORDS, LIMITED_GIT_ROLE, PRIVATE_FILE_MOST,
};
use std::ffi::OsString;
use std::path::Path;

/// Whether this process was started in the role: argument 1 is exactly
/// [`LIMITED_GIT_ROLE`] (an argument that only resembles it is an ordinary first argument).
pub(crate) fn requested(args: &[OsString]) -> bool {
    args.get(1)
        .is_some_and(|first| first.as_os_str() == LIMITED_GIT_ROLE)
}

/// The Git program and its arguments, when the role's own arguments are what the product gives
/// it: argument 2 present, absolute, and not the role's name again; `None` otherwise (malformed,
/// repeated or out of range).
pub(crate) fn given(args: &[OsString]) -> Option<(&Path, &[OsString])> {
    if !requested(args) {
        return None;
    }
    let git = args.get(2)?;
    if git.as_os_str() == LIMITED_GIT_ROLE {
        return None;
    }
    let git = Path::new(git);
    git.is_absolute().then(|| (git, &args[3..]))
}

/// The limit set on the role, soft and hard: [`PRIVATE_FILE_MOST`], or the hard limit the
/// process was started with where that is lower (an unprivileged process cannot raise it).
fn limit(hard_now: u64) -> u64 {
    PRIVATE_FILE_MOST.min(hard_now)
}

/// Run the role with the process's arguments `args`: never returns.
#[expect(
    clippy::disallowed_methods,
    reason = "the limited-Git door: the internal role executes the Git program the product named, under its write limit"
)]
pub(crate) fn run(args: &[OsString]) -> ! {
    use nix::sys::resource::{Resource, getrlimit, setrlimit};
    use std::os::unix::process::CommandExt as _;
    let Some((git, rest)) = given(args) else {
        fail()
    };
    let Ok((_, hard_now)) = getrlimit(Resource::RLIMIT_FSIZE) else {
        fail()
    };
    let most = limit(hard_now);
    if setrlimit(Resource::RLIMIT_FSIZE, most, most).is_err() {
        fail()
    }
    // `exec` returns only when Git could not be executed
    let _ = std::process::Command::new(git).args(rest).exec();
    fail()
}

/// The role's one failure: its fixed line and its exit status.
fn fail() -> ! {
    eprintln!("{LIMITED_GIT_FAILED_WORDS}");
    std::process::exit(LIMITED_GIT_FAILED)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    /// Lane PIDX, L1: the role is taken only for argument 1 exactly its name, and its own
    /// arguments are refused when malformed, repeated or out of range.
    #[test]
    fn the_role_takes_exactly_its_name_and_refuses_what_it_was_not_given() {
        let mut got = Vec::new();
        for (case, list, role, accepted) in [
            (
                "the role with Git",
                vec!["ddf", LIMITED_GIT_ROLE, "/usr/bin/git", "diff"],
                true,
                true,
            ),
            (
                "the role, Git with no arguments",
                vec!["ddf", LIMITED_GIT_ROLE, "/usr/bin/git"],
                true,
                true,
            ),
            ("no Git path", vec!["ddf", LIMITED_GIT_ROLE], true, false),
            (
                "a relative Git path",
                vec!["ddf", LIMITED_GIT_ROLE, "git", "diff"],
                true,
                false,
            ),
            (
                "an empty Git path",
                vec!["ddf", LIMITED_GIT_ROLE, ""],
                true,
                false,
            ),
            (
                "the role repeated",
                vec!["ddf", LIMITED_GIT_ROLE, LIMITED_GIT_ROLE, "/usr/bin/git"],
                true,
                false,
            ),
            (
                "a name that only resembles it",
                vec!["ddf", "__ddf-limited-gitx", "/usr/bin/git"],
                false,
                false,
            ),
            (
                "the name as a later argument",
                vec!["ddf", "review", LIMITED_GIT_ROLE, "/usr/bin/git"],
                false,
                false,
            ),
            (
                "the name with a prefix",
                vec!["ddf", "--__ddf-limited-git", "/usr/bin/git"],
                false,
                false,
            ),
            ("nothing", vec!["ddf"], false, false),
        ] {
            let list = args(&list);
            if requested(&list) != role || given(&list).is_some() != accepted {
                got.push(format!(
                    "{case}: requested {} given {}",
                    requested(&list),
                    given(&list).is_some()
                ));
            }
        }
        assert!(got.is_empty(), "{}", got.join("\n"));
        let list = args(&["ddf", LIMITED_GIT_ROLE, "/usr/bin/git", "diff", "--raw"]);
        let (git, rest) = given(&list).unwrap();
        assert_eq!(git, Path::new("/usr/bin/git"));
        assert_eq!(rest, &args(&["diff", "--raw"])[..]);
    }

    /// Lane PIDX, L1: the limit is the compiled constant, never above the hard limit the process
    /// was started with.
    #[test]
    fn the_limit_is_the_constant_or_a_lower_hard_limit() {
        assert_eq!(PRIVATE_FILE_MOST, 1 << 30);
        assert_eq!(limit(u64::MAX), PRIVATE_FILE_MOST);
        assert_eq!(limit(4096), 4096);
    }
}
