//! A test's clean re-run (lane PDOOR of 0.11.2, register KI-460; Vesper's answer 0 on the lane's
//! plan, section 6, and her GDOOR answer 0, D8): a test that must run in a process that holds no
//! inheritable descriptor above 2, and that no other test of its binary shares, runs its body in
//! a re-run of itself, alone.
//!
//! [`clean_rerun!`](crate::clean_rerun) at the start of a test: in the outer run it starts this
//! test binary again through `posix_spawn`, with the exact filter of that one test
//! (`--exact`, one thread, `--nocapture`), a close action for every descriptor above 2 this process lists
//! (whatever its flags: a superset of the inheritable ones), standard input from `/dev/null`,
//! standard output and error into files, and [`MARKER`] naming the test; it panics unless the
//! re-run passed that one test, so cargo's exit status is the re-run's; and the outer test
//! returns. In the re-run the body runs. The marker is loop-proof: a re-run runs only the test it
//! names and never starts another.
//!
//! Off Linux there is no `/proc/self/fd` to make the close plan from: the body runs in place, in
//! the outer run, as the council's own helper does there (lane GDOOR, `54454033`); every member
//! that needs a clean table is compiled on Linux only.
//!
//! It is the one re-run helper of the workspace (ruling 5 on lane PDOOR, A3.1): the review
//! crate's council members, which need stand-ins first on `PATH` and an environment of their own,
//! re-run through [`rerun_with`] with the same marker.
//!
//! It is a test helper only: this crate is never a normal dependency of a product crate.
use std::ffi::{CString, OsString};
use std::os::fd::RawFd;
use std::os::unix::ffi::OsStringExt as _;
use std::path::Path;

/// The variable that marks a test's clean re-run: its value is the test's name.
pub const MARKER: &str = "DDF_TEST_CLEAN_RERUN";

/// How long a re-run may take.
const DEADLINE: std::time::Duration = std::time::Duration::from_secs(120);

/// The test's name as the harness lists it: `path` (`module_path!()::name`) without its first
/// segment, the crate's name.
#[must_use]
pub fn test_name(path: &str) -> &str {
    path.split_once("::").map_or(path, |(_, name)| name)
}

/// `true` in the clean re-run of the test `path` (`module_path!()::name`), where its body runs;
/// otherwise re-run it (see the module), panic unless it passed, and `false`: the caller returns.
/// Use [`clean_rerun!`](crate::clean_rerun).
///
/// # Panics
/// In a re-run of another test (a malformed marker); when the close plan cannot be made; when the
/// re-run fails, does not run the test, or passes its deadline.
#[must_use]
#[expect(clippy::disallowed_methods, reason = "test: reads the re-run's marker")]
pub fn clean_here(path: &str) -> bool {
    if !cfg!(target_os = "linux") {
        return true;
    }
    let name = test_name(path);
    if let Some(running) = std::env::var_os(MARKER) {
        assert!(
            running == name,
            "a clean re-run of {} reached the test {name}: refused",
            running.to_string_lossy()
        );
        return true;
    }
    record(&format!("PDOOR-RECORD clean-rerun test={name}"));
    let (code, stdout, stderr) = rerun(name, &close_plan());
    assert!(
        code == Some(0) && stdout.contains("test result: ok. 1 passed;"),
        "the clean re-run of {name} failed or did not run ({code:?}):\n{stdout}\n{stderr}"
    );
    forward_records(&stdout, &stderr);
    false
}

/// The prefixes of the lines a re-run's member writes for the record (lane PDOOR: the hosted
/// run's record and the stop members' observations), which the outer run passes on to its own
/// standard error: past the harness's capture, so they reach a CI job's log.
pub const RECORD_PREFIXES: [&str; 2] = ["PDOOR-RECORD ", "PDOOR-OBSERVED "];

/// Write `line` on this process's standard error directly (not through the harness's capture).
pub fn record(line: &str) {
    use std::io::Write as _;
    let _ = writeln!(std::io::stderr(), "{line}");
}

/// Pass on the re-run's record lines.
fn forward_records(stdout: &str, stderr: &str) {
    for line in stdout.lines().chain(stderr.lines()) {
        if RECORD_PREFIXES
            .iter()
            .any(|prefix| line.starts_with(prefix))
        {
            record(line);
        }
    }
}

/// Every descriptor above 2 this process lists, whatever its flags.
///
/// # Panics
/// Where `/proc/self/fd` cannot be read or holds a name that is not a descriptor number: the plan
/// is refused, never made smaller.
#[must_use]
pub fn close_plan() -> Vec<RawFd> {
    std::fs::read_dir("/proc/self/fd")
        .expect("the clean re-run's close plan: /proc/self/fd")
        .map(|entry| {
            let name = entry.expect("the close plan: an entry").file_name();
            let text = name.to_str().expect("the close plan: a name");
            assert!(
                !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()),
                "the close plan: {text:?} is not a descriptor number"
            );
            text.parse::<RawFd>()
                .expect("the close plan: a descriptor number")
        })
        .filter(|descriptor| *descriptor > 2)
        .collect()
}

/// Run the test `name` of this binary again, alone, with a close action for each of `close`; its
/// exit code (`None` for a signal or the deadline) and what it printed.
///
/// # Panics
/// Where the re-run cannot be planned, started or waited for, or in a re-run.
#[must_use]
pub fn rerun(name: &str, close: &[RawFd]) -> (Option<i32>, String, String) {
    rerun_with(name, close, &[])
}

/// [`rerun`] with `env` set in the re-run's environment over this process's own (a later pair
/// replaces an earlier one of the same name); [`MARKER`] is always the re-run's own.
///
/// # Panics
/// Where the re-run cannot be planned, started or waited for, or in a re-run.
#[must_use]
#[expect(
    clippy::disallowed_methods,
    reason = "test: the re-run's environment, its deadline and its wait"
)]
pub fn rerun_with(
    name: &str,
    close: &[RawFd],
    env: &[(OsString, OsString)],
) -> (Option<i32>, String, String) {
    use nix::spawn::{PosixSpawnAttr, PosixSpawnFileActions, posix_spawn};
    use nix::sys::signal::{Signal, kill};
    use nix::sys::wait::{WaitPidFlag, WaitStatus, waitpid};
    use std::os::fd::AsRawFd as _;
    assert!(
        std::env::var_os(MARKER).is_none(),
        "a test's clean re-run started another re-run"
    );
    let scratch = crate::Scratch::new("clean-rerun");
    let stdout = scratch.path().join("stdout");
    let stderr = scratch.path().join("stderr");
    let mut actions = PosixSpawnFileActions::init().expect("the re-run's actions");
    // Opened here close-on-exec (the standard library's way) and put on 0, 1 and 2 in the child.
    let null = std::fs::File::open("/dev/null").expect("/dev/null");
    let out = std::fs::File::create(&stdout).expect("the re-run's stdout");
    let err = std::fs::File::create(&stderr).expect("the re-run's stderr");
    for (file, target) in [(&null, 0), (&out, 1), (&err, 2)] {
        actions
            .add_dup2(file.as_raw_fd(), target)
            .expect("the re-run's standard streams");
    }
    for descriptor in close {
        actions
            .add_close(*descriptor)
            .expect("the re-run's close plan: a close action");
    }
    let program = std::env::current_exe().expect("this test binary");
    let c_string = |bytes: Vec<u8>| CString::new(bytes).expect("no NUL byte");
    let args: Vec<CString> = [
        program.clone().into_os_string(),
        name.into(),
        "--exact".into(),
        "--nocapture".into(),
        "--test-threads=1".into(),
    ]
    .into_iter()
    .map(|arg| c_string(arg.into_vec()))
    .collect();
    let mut vars: Vec<(OsString, OsString)> = std::env::vars_os()
        .filter(|(key, _)| key != MARKER)
        .collect();
    for (key, value) in env
        .iter()
        .cloned()
        .chain([(OsString::from(MARKER), OsString::from(name))])
    {
        vars.retain(|(have, _)| *have != key);
        vars.push((key, value));
    }
    let environment: Vec<CString> = vars
        .into_iter()
        .map(|(key, value)| {
            let mut pair = key.into_vec();
            pair.push(b'=');
            pair.extend(value.into_vec());
            c_string(pair)
        })
        .collect();
    let child = posix_spawn(
        program.as_path(),
        &actions,
        &PosixSpawnAttr::init().expect("the re-run's attributes"),
        &args,
        &environment,
    )
    .expect("the re-run starts");
    let start = std::time::Instant::now();
    let code = loop {
        match waitpid(child, Some(WaitPidFlag::WNOHANG)) {
            Ok(WaitStatus::Exited(_, code)) => break Some(code),
            Ok(WaitStatus::Signaled(..)) => break None,
            Ok(_) | Err(nix::errno::Errno::EINTR) => {}
            Err(error) => panic!("the re-run of {name} could not be waited for: {error}"),
        }
        if start.elapsed() > DEADLINE {
            let _ = kill(child, Signal::SIGKILL);
            let _ = waitpid(child, None);
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    drop((null, out, err));
    let read = |path: &Path| String::from_utf8_lossy(&std::fs::read(path).unwrap()).into_owned();
    (code, read(&stdout), read(&stderr))
}

/// The start of a test whose body must run in its own clean re-run ([`rerun::clean_here`]):
/// `clean_rerun!(the_test_s_name);` as the test's first line.
///
/// [`rerun::clean_here`]: crate::rerun::clean_here
#[macro_export]
macro_rules! clean_rerun {
    ($test:ident) => {
        if !$crate::rerun::clean_here(concat!(module_path!(), "::", stringify!($test))) {
            return;
        }
    };
}

/// The helper's own members (Vesper's answer 0 on lane PDOOR's plan, section 6): loop-proof, its
/// own malformed marker refused. They re-run, so they run on Linux only.
#[cfg(all(test, target_os = "linux"))]
mod tests {
    /// Started only by [`a_rerun_of_another_test_is_refused`], with the marker naming another
    /// test; run plainly, it re-runs itself and passes.
    #[test]
    fn refusal_probe() {
        crate::clean_rerun!(refusal_probe);
    }

    /// A marker that names another test is refused: the probe, run with it, panics and its
    /// harness fails.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: runs this test binary once, with a wrong marker, and waits for it"
    )]
    fn a_rerun_of_another_test_is_refused() {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["rerun::tests::refusal_probe", "--exact", "--test-threads=1"])
            .env(super::MARKER, "rerun::tests::some_other_test")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned()
            + &String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.code() == Some(101) && text.contains("reached the test"),
            "a re-run of another test was not refused ({:?}):\n{text}",
            out.status.code()
        );
    }

    #[test]
    fn a_test_s_name_drops_only_the_crate() {
        assert_eq!(
            super::test_name("deep_diff_forge::door::tests::x"),
            "door::tests::x"
        );
        assert_eq!(super::test_name("x"), "x");
    }
}
