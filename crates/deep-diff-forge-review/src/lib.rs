// Review council: Public API boundary; separate typed review claims from controller-owned execution and human authority.
// Design/status: docs/REVIEW_COUNCIL.md#council-boundary
// Module index: docs/REVIEW_COUNCIL.md#cratesdeep-diff-forge-reviewsrclibrs
//! Review roster and adversarial council, with controller-owned verification.
//! Design: `docs/REVIEW_COUNCIL.md`.
//!
//! # Inherited descriptors
//!
//! Direct review-library calls check descriptors before each child-program operation. Another
//! thread can change the descriptor table between the check and the launch, so a multithreaded
//! embedder must serialize descriptor changes with child creation or invoke the council CLI, which
//! checks before dispatch and checks again if it restarts.
pub mod cli;
mod descriptors;
mod execution;
mod journal;
mod model;
mod mutation_scope;
mod policy;
mod sandbox;
mod storage;
mod tuicr;
pub use execution::{run_gate, run_reviewer};
pub use journal::{
    Actor, ActorBasis, Anchor, DecisionEvent, EventKind, ImportOptions, JOURNAL_FILE, Lifecycle,
    Link, LinkBasis, SessionRevision, TuicrImport, TuicrImportError, import_tuicr,
};
pub use model::*;
pub use policy::{assess, report_schema, validate_report, validate_request};
use std::{error::Error, fmt};
pub use storage::{SealedManifest, load_manifest, prepare, source_fingerprint};
pub use tuicr::{
    ExportOptions, NoteStatus, PlannedNote, SESSION_VERSION, SkippedReport, Target, TuicrExport,
    TuicrExportError, export_tuicr,
};
#[derive(Debug)]
pub struct ReviewFailure(pub String);
impl fmt::Display for ReviewFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl Error for ReviewFailure {}
impl From<std::io::Error> for ReviewFailure {
    fn from(e: std::io::Error) -> Self {
        Self(e.to_string())
    }
}
impl From<serde_json::Error> for ReviewFailure {
    fn from(e: serde_json::Error) -> Self {
        Self(e.to_string())
    }
}
pub(crate) type Result<T> = std::result::Result<T, ReviewFailure>;
/// The one refusal of a council operation that may start a program, on a system other than Linux
/// (KI-454, lane MACX: Vesper's answer 0, Q2): the CLI prints it after `error: ` and exits 4.
pub(crate) const CHILD_PROGRAMS_REFUSAL: &str = "council: this operation requires Linux because the council cannot ensure inherited descriptors are closed on this system; no program was started";
/// Admit a council operation that may start a program only where `os`, a value of
/// [`std::env::consts::OS`], is `linux`: every other system refuses, an unmeasured one included
/// (lane MACX: "not Linux", not "macOS"). Pure; the caller passes the system.
pub(crate) fn admit_child_programs(os: &str) -> Result<()> {
    require(os == "linux", CHILD_PROGRAMS_REFUSAL)
}
/// [`admit_child_programs`] for the system this controller runs on: the guard of the council's
/// dispatch, of its published entry points that read a run directory, and of each of its five
/// program doors (the provider's or gate's job command, the provider's `--version` run, the
/// container runtime, tuicr and Git).
pub(crate) fn child_programs_admitted() -> Result<()> {
    admit_child_programs(host_os())
}
/// The system this controller runs on. A test of this crate may name another for its own thread
/// ([`as_if_on`]); a build that is not a test has no such seam.
fn host_os() -> &'static str {
    #[cfg(test)]
    if let Some(os) = TEST_OS.get() {
        return os;
    }
    std::env::consts::OS
}
#[cfg(test)]
thread_local! {
    static TEST_OS: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
}
/// Run `f` on this thread as if the controller ran on `os` (tests only).
#[cfg(test)]
pub(crate) fn as_if_on<T>(os: &'static str, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<&'static str>);
    impl Drop for Restore {
        fn drop(&mut self) {
            TEST_OS.set(self.0);
        }
    }
    let _restore = Restore(TEST_OS.replace(Some(os)));
    f()
}
pub(crate) fn require(ok: bool, message: impl Into<String>) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(ReviewFailure(message.into()))
    }
}
/// `value` as one path segment, refused unless it is an [`identifier`]. Every id joined into a
/// run-directory path goes through this, so the join itself cannot name a parent, a root or a
/// separator, whatever validated the id earlier (anchor C-09).
pub(crate) fn segment(value: &str) -> Result<&str> {
    require(identifier(value), "id is not a safe path segment")?;
    Ok(value)
}
/// The program the council starts for `name` (`podman`, `codex`, `claude`, or the operator's
/// `DDF_COUNCIL_PODMAN`): a name holding `/` must be an absolute path to an executable regular
/// file; a bare name is looked up only in the absolute entries of `PATH`, so an empty or relative
/// entry (`.`, `bin`), which would name a directory below whatever the working directory is, is
/// never searched (KI-023). `None` when there is no such program.
#[expect(
    clippy::disallowed_methods,
    reason = "the council's program door: reads PATH"
)]
pub(crate) fn program(name: &str) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt as _;
    let runnable = |path: &std::path::Path| {
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if name.is_empty() {
        return None;
    }
    if name.contains('/') {
        let path = std::path::Path::new(name);
        return (path.is_absolute() && runnable(path)).then(|| path.to_owned());
    }
    let search = std::env::var_os("PATH")?;
    std::env::split_paths(&search)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|candidate| runnable(candidate))
}
pub(crate) fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 80
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// What the tests of the platform check share (KI-454, lane MACX): stand-in programs that log
/// each call, and a test run again alone in a child process.
#[cfg(test)]
#[expect(
    clippy::disallowed_methods,
    reason = "test: makes stand-in programs, reads PATH and re-runs one test of this binary"
)]
pub(crate) mod child_programs_testing {
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    /// The five program families a council door starts.
    pub(crate) const STAND_INS: [&str; 5] = ["git", "codex", "podman", "tuicr", "claude"];
    /// The variable that marks a test's re-run in a child process: its value is the test's name.
    const RERUN: &str = "DDF_MACX_RERUN";
    /// Run `f` as off Linux: on Linux through the test seam (as if on macOS), elsewhere as it is.
    pub(crate) fn off_linux<T>(f: impl FnOnce() -> T) -> T {
        if deep_diff_forge_testkit::COUNCIL_STARTS_PROGRAMS {
            crate::as_if_on("macos", f)
        } else {
            f()
        }
    }
    /// The test-side `git`, outside `dir`, that a `git` stand-in hands each call on to.
    fn real_git() -> PathBuf {
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join("git"))
            .find(|path| path.is_file())
            .expect("a git on PATH")
    }
    /// Make in `dir` one stand-in per family of [`STAND_INS`]; each appends its arguments to
    /// `<dir>/<name>.log` on every call, and `git` then runs the real Git. Written by a child
    /// process, so this process never holds a stand-in open for writing (no ETXTBSY).
    pub(crate) fn make_stand_ins(dir: &Path) {
        let quoted = |path: &Path| {
            let text = path.to_str().unwrap();
            assert!(!text.contains('\''), "{text}");
            format!("'{text}'")
        };
        for name in STAND_INS {
            let then = if name == "git" {
                format!("exec {} \"$@\"", quoted(&real_git()))
            } else {
                "exit 0".to_owned()
            };
            let script = format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> {}\n{then}\n",
                quoted(&dir.join(format!("{name}.log")))
            );
            let made = Command::new("/bin/sh")
                .args([
                    "-c",
                    "printf '%s' \"$2\" > \"$1\" && chmod 700 \"$1\"",
                    "sh",
                ])
                .arg(dir.join(name))
                .arg(script)
                .status()
                .unwrap();
            assert!(made.success(), "{name}");
        }
    }
    /// The calls the stand-in `name` in `dir` logged; none when it was never called.
    pub(crate) fn calls(dir: &Path, name: &str) -> Vec<String> {
        match std::fs::read_to_string(dir.join(format!("{name}.log"))) {
            Ok(log) => log.lines().map(str::to_owned).collect(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => panic!("{name}.log: {error}"),
        }
    }
    /// Whether this process is the re-run of the test `name` ([`rerun_alone`]).
    pub(crate) fn is_rerun_of(name: &str) -> bool {
        std::env::var_os(RERUN).is_some_and(|value| value == name)
    }
    /// Whether this process is a test's re-run, alone, with no inheritable descriptor of the
    /// process that started it.
    pub(crate) fn in_rerun() -> bool {
        std::env::var_os(RERUN).is_some()
    }
    /// The start of a test that reaches a child-program door (lane GDOOR; Vesper's answer 0, D8):
    /// `true` in the test's own clean re-run, where its body runs; otherwise run the test `path`
    /// (`module_path!()::name`) again, alone, with no inheritable descriptor of this process
    /// ([`rerun_alone`]), panic unless it passed, and `false`: the caller returns. Use
    /// [`crate::clean_rerun!`].
    pub(crate) fn clean_here(path: &str) -> bool {
        // Off Linux no door is reached (the council refuses first, KI-454) and there is no `/proc`
        // to list: the body runs in place, as before lane GDOOR.
        if !cfg!(target_os = "linux") {
            return true;
        }
        let name = path
            .strip_prefix(concat!(env!("CARGO_CRATE_NAME"), "::"))
            .unwrap_or(path);
        if let Some(running) = std::env::var_os(RERUN) {
            // The loop-proof marker: a re-run runs only the test it names and never re-runs.
            assert_eq!(running, name, "the re-run of another test reached this one");
            return true;
        }
        let (status, stdout, stderr) = rerun_in(name, None, &[]);
        assert!(
            status == Some(0) && stdout.contains("test result: ok. 1 passed;"),
            "the clean re-run of {name} failed or did not run ({status:?}):\n{stdout}\n{stderr}"
        );
        false
    }
    /// Every descriptor above 2 this process lists, whatever its flags. Off Linux (no `/proc`)
    /// none: no door reads descriptors there (the council refuses first, KI-454), and a re-run is
    /// started as before lane GDOOR, closing nothing more.
    fn listed_above_two() -> Vec<std::os::fd::RawFd> {
        if !cfg!(target_os = "linux") {
            return Vec::new();
        }
        std::fs::read_dir("/proc/self/fd")
            .unwrap()
            .map(|entry| {
                let name = entry.unwrap().file_name();
                name.to_str().unwrap().parse().unwrap()
            })
            .filter(|descriptor| *descriptor > 2)
            .collect()
    }
    /// Run the test `name` (its full path in this binary) again, alone and on one thread, in a
    /// child process with `stand_ins` first on PATH and as `DDF_COUNCIL_PODMAN`, and with `env`;
    /// panic unless it passed and printed `MACX-RERUN-DONE` (at the end of a line: the harness
    /// prints the test's name before it). One thread, so the child holds no
    /// descriptor another test opened.
    pub(crate) fn rerun_alone(name: &str, stand_ins: &Path, env: &[(&str, OsString)]) {
        let (done, words) = rerun_outcome(name, stand_ins, env);
        assert!(done, "{words}");
    }
    /// [`rerun_alone`]'s run, returned: whether it ran to its end, and what it printed, for a
    /// member that asserts on its stand-ins' logs first.
    pub(crate) fn rerun_outcome(
        name: &str,
        stand_ins: &Path,
        env: &[(&str, OsString)],
    ) -> (bool, String) {
        let (status, stdout, stderr) = rerun_in(name, Some(stand_ins), env);
        (
            status == Some(0) && stdout.lines().any(|line| line.ends_with("MACX-RERUN-DONE")),
            format!("the re-run of {name} failed or did not run: {status:?}\n{stdout}\n{stderr}"),
        )
    }
    /// The re-run itself (lane GDOOR; Vesper's answer 0, D8): this test binary, started through
    /// `posix_spawn` with a close action for each descriptor above 2 it lists, standard input from
    /// `/dev/null`, standard output and error into files, the marker [`RERUN`] naming the one test
    /// it runs, under a deadline of 120 s. Returns its
    /// exit code (`None` when a signal ended it or the deadline passed) and what it printed. A
    /// re-run never starts another (the marker is loop-proof).
    fn rerun_in(
        name: &str,
        stand_ins: Option<&Path>,
        env: &[(&str, OsString)],
    ) -> (Option<i32>, String, String) {
        use nix::spawn::{PosixSpawnAttr, PosixSpawnFileActions, posix_spawn};
        use nix::sys::signal::{Signal, kill};
        use nix::sys::wait::{WaitPidFlag, WaitStatus, waitpid};
        use std::ffi::CString;
        use std::os::fd::AsRawFd as _;
        use std::os::unix::ffi::OsStringExt as _;
        assert!(!in_rerun(), "a test's re-run started another re-run");
        let scratch = deep_diff_forge_testkit::Scratch::new("gdoor-rerun");
        let stdout = scratch.path().join("stdout");
        let stderr = scratch.path().join("stderr");
        let mut actions = PosixSpawnFileActions::init().unwrap();
        // Opened here, close-on-exec (the standard library's way), and put on 0, 1 and 2 in the
        // child, where a duplicate is open across `exec` and the original is not.
        let null = std::fs::File::open("/dev/null").unwrap();
        let out = std::fs::File::create(&stdout).unwrap();
        let err = std::fs::File::create(&stderr).unwrap();
        for (file, target) in [(&null, 0), (&out, 1), (&err, 2)] {
            actions.add_dup2(file.as_raw_fd(), target).unwrap();
        }
        // Then a close action for every descriptor above 2 this process lists, whatever its
        // flags: a superset of the inheritable ones. Another test's thread may close one of them
        // before the spawn (a close action on a closed number is no error) or open one after the
        // listing (close-on-exec: the standard library's way); the re-run's own readings then
        // decide, as the product's do.
        for descriptor in listed_above_two() {
            actions.add_close(descriptor).unwrap();
        }
        let program = std::env::current_exe().unwrap();
        let c_string = |bytes: Vec<u8>| CString::new(bytes).unwrap();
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
            .filter(|(key, _)| key != RERUN)
            .collect();
        let mut set = |key: &str, value: OsString| {
            vars.retain(|(name, _)| name != key);
            vars.push((key.into(), value));
        };
        if let Some(stand_ins) = stand_ins {
            let mut path = OsString::from(stand_ins);
            path.push(":");
            path.push(std::env::var_os("PATH").unwrap_or_default());
            set("PATH", path);
            set("DDF_COUNCIL_PODMAN", stand_ins.join("podman").into());
        }
        for (key, value) in env {
            set(key, value.clone());
        }
        set(RERUN, name.into());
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
            &PosixSpawnAttr::init().unwrap(),
            &args,
            &environment,
        )
        .unwrap();
        let start = std::time::Instant::now();
        let code = loop {
            match waitpid(child, Some(WaitPidFlag::WNOHANG)) {
                Ok(WaitStatus::Exited(_, code)) => break Some(code),
                Ok(WaitStatus::Signaled(..)) => break None,
                Ok(_) | Err(nix::errno::Errno::EINTR) => {}
                Err(error) => panic!("the re-run of {name} could not be waited for: {error}"),
            }
            if start.elapsed() > std::time::Duration::from_secs(120) {
                let _ = kill(child, Signal::SIGKILL);
                let _ = waitpid(child, None);
                break None;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        drop((null, out, err));
        let read =
            |path: &Path| String::from_utf8_lossy(&std::fs::read(path).unwrap()).into_owned();
        (code, read(&stdout), read(&stderr))
    }
}

/// The start of a test that reaches a child-program door (lane GDOOR; Vesper's answer 0, D8): the
/// test's body runs only in its own clean re-run ([`child_programs_testing::clean_here`]).
#[cfg(test)]
macro_rules! clean_rerun {
    ($test:ident) => {
        if !$crate::child_programs_testing::clean_here(concat!(
            module_path!(),
            "::",
            stringify!($test)
        )) {
            return;
        }
    };
}
#[cfg(test)]
pub(crate) use clean_rerun;

/// Lane MACX (KI-454; Vesper's answer 0, member 1): the platform check, pure, with the system
/// passed in.
#[cfg(test)]
mod child_programs_tests {
    use super::*;
    /// Linux admits; every other value refuses with the one exact line, an unmeasured Unix and a
    /// near spelling of `linux` included; the CLI exits 4 on it (the CLI members in
    /// `crates/deep-diff-forge-cli/tests/council.rs`). The test seam takes the system's place.
    #[test]
    fn only_linux_is_admitted_and_every_other_system_gets_the_one_line() {
        assert_eq!(
            CHILD_PROGRAMS_REFUSAL,
            "council: this operation requires Linux because the council cannot ensure inherited descriptors are closed on this system; no program was started"
        );
        // The CLI prints it after `error: ` (exit 4): the line the tests of the command line expect.
        assert_eq!(
            format!("error: {CHILD_PROGRAMS_REFUSAL}"),
            deep_diff_forge_testkit::COUNCIL_OFF_LINUX_LINE
        );
        assert!(admit_child_programs("linux").is_ok(), "Linux was refused");
        for other in [
            "macos",
            "ios",
            "freebsd",
            "openbsd",
            "netbsd",
            "dragonfly",
            "illumos",
            "solaris",
            "android",
            "windows",
            "",
            "Linux",
            "linux ",
        ] {
            match admit_child_programs(other) {
                Ok(()) => panic!("{other:?} was admitted"),
                Err(ReviewFailure(words)) => {
                    assert_eq!(words, CHILD_PROGRAMS_REFUSAL, "{other:?}");
                }
            }
        }
        assert!(as_if_on("freebsd", child_programs_admitted).is_err());
        assert!(as_if_on("linux", child_programs_admitted).is_ok());
        assert_eq!(
            child_programs_admitted().is_ok(),
            deep_diff_forge_testkit::COUNCIL_STARTS_PROGRAMS,
            "this system's answer"
        );
    }

    /// The published entry points of member 5, and the Linux control.
    const ENTRIES: [&str; 6] = [
        "run_reviewer",
        "run_gate",
        "export_tuicr",
        "import_tuicr",
        "prepare",
        "source_fingerprint",
    ];
    const ENTRY_MEMBER: &str = "child_programs_tests::every_published_entry_point_refuses_off_linux_before_a_program_starts";

    /// Lane MACX (KI-454; Vesper's answer 0, member 5): called directly, each published entry
    /// point (`run_reviewer`, `run_gate`, `export_tuicr`, `import_tuicr`, `prepare`,
    /// `source_fingerprint`) refuses off Linux with the one exact line, and none of the five
    /// stand-ins (Git, the two providers, Podman, tuicr: first on PATH and as
    /// `DDF_COUNCIL_PODMAN`) logs a call; each entry point runs in a child process of its own,
    /// with stand-ins of its own. On Linux it runs through the test seam, as if on macOS; on
    /// macOS as it is. Control, on Linux: `source_fingerprint` and `prepare` without the seam
    /// start the stand-in Git, whose log then holds the calls.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: reads the re-run's variables and makes a scratch repository with the real Git"
    )]
    fn every_published_entry_point_refuses_off_linux_before_a_program_starts() {
        use child_programs_testing::{STAND_INS, calls, is_rerun_of, make_stand_ins};
        if is_rerun_of(ENTRY_MEMBER) {
            let entry = std::env::var("DDF_MACX_ENTRY").unwrap();
            let dir = std::path::PathBuf::from(std::env::var_os("DDF_MACX_DIR").unwrap());
            entry_point_call(&entry, &dir);
            println!("MACX-RERUN-DONE");
            return;
        }
        let mut entries: Vec<&str> = ENTRIES.to_vec();
        if deep_diff_forge_testkit::COUNCIL_STARTS_PROGRAMS {
            entries.push("control");
        }
        for entry in entries {
            let scratch = deep_diff_forge_testkit::Scratch::new("macx-entry");
            let bin = scratch.path().join("bin");
            std::fs::create_dir(&bin).unwrap();
            make_stand_ins(&bin);
            let repository = scratch.path().join("repo");
            std::fs::create_dir(&repository).unwrap();
            std::fs::write(repository.join("x.rs"), "fn b() {}\n").unwrap();
            for args in [
                &["init", "-q"][..],
                &["add", "x.rs"],
                &[
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "commit",
                    "-qm",
                    "fixture",
                ],
            ] {
                // The real Git: the stand-ins' directory is not on this process's PATH.
                let made = std::process::Command::new("git")
                    .args(args)
                    .current_dir(&repository)
                    .status()
                    .unwrap();
                assert!(made.success(), "{args:?}");
            }
            let rerun = child_programs_testing::rerun_outcome(
                ENTRY_MEMBER,
                &bin,
                &[
                    ("DDF_MACX_ENTRY", entry.into()),
                    ("DDF_MACX_DIR", scratch.path().into()),
                ],
            );
            if entry == "control" {
                assert!(rerun.0, "{}", rerun.1);
                assert!(
                    !calls(&bin, "git").is_empty(),
                    "control: the stand-in Git logged no call"
                );
                continue;
            }
            for name in STAND_INS {
                assert_eq!(
                    calls(&bin, name),
                    Vec::<String>::new(),
                    "{entry}: the stand-in {name} was called"
                );
            }
            assert!(rerun.0, "{}", rerun.1);
            assert!(
                !scratch.path().join("run").exists(),
                "{entry}: a run was made"
            );
        }
    }

    /// In the re-run: call `entry` with the scratch `dir` (its `repo`, and a `run` that does not
    /// exist) and require the one exact line; `control` calls without the seam and requires an
    /// answer.
    fn entry_point_call(entry: &str, dir: &std::path::Path) {
        use child_programs_testing::off_linux;
        let repository = dir.join("repo");
        let run = dir.join("run");
        let session = dir.join("session.json");
        let request = || {
            let analysis = dir.join("analysis.json");
            std::fs::write(
                &analysis,
                include_str!("../../../fixtures/council/analysis.json"),
            )
            .unwrap();
            let decision = dir.join("decision.md");
            std::fs::write(&decision, "Assess the captured API boundary.\n").unwrap();
            let mut request = cli::example();
            request.profile = Profile::Roster;
            request.reviewers.truncate(2);
            request.repository = repository.display().to_string();
            request.analysis_file = analysis.display().to_string();
            request.decision_file = decision.display().to_string();
            request
        };
        let refused = |words: &str| {
            assert_eq!(words, CHILD_PROGRAMS_REFUSAL, "{entry}");
        };
        match entry {
            "run_reviewer" => {
                match off_linux(|| run_reviewer(&run, "correctness-codex", Round::Independent)) {
                    Err(ReviewFailure(words)) => refused(&words),
                    Ok(done) => panic!("{entry} answered: {done:?}"),
                }
            }
            "run_gate" => match off_linux(|| run_gate(&run, Gate::Tests)) {
                Err(ReviewFailure(words)) => refused(&words),
                Ok(done) => panic!("{entry} answered: {done:?}"),
            },
            "export_tuicr" => {
                match off_linux(|| export_tuicr(&run, &session, ExportOptions::default())) {
                    Err(TuicrExportError::Run(ReviewFailure(words))) => refused(&words),
                    other => panic!("{entry}: {other:?}"),
                }
            }
            "import_tuicr" => {
                match off_linux(|| import_tuicr(&run, &session, ImportOptions { execute: true })) {
                    Err(TuicrImportError::Session(TuicrExportError::Run(ReviewFailure(words)))) => {
                        refused(&words);
                    }
                    other => panic!("{entry}: {other:?}"),
                }
            }
            "prepare" => {
                let request = request();
                match off_linux(|| prepare(request, &run)) {
                    Err(ReviewFailure(words)) => refused(&words),
                    Ok(done) => panic!("{entry} answered: {done:?}"),
                }
            }
            "source_fingerprint" => match off_linux(|| source_fingerprint(&repository)) {
                Err(ReviewFailure(words)) => refused(&words),
                Ok(done) => panic!("{entry} answered: {done}"),
            },
            "control" => {
                source_fingerprint(&repository).unwrap();
                prepare(request(), &run).unwrap();
            }
            other => panic!("no entry point {other}"),
        }
    }

    const GDOOR_MEMBER: &str =
        "child_programs_tests::every_published_entry_point_refuses_an_inherited_descriptor";
    /// Each entry point's first child family: the stand-in whose log shows the clean control
    /// reached it.
    const GDOOR_FIRST: [(&str, &str); 6] = [
        ("run_reviewer", "git"),
        ("run_gate", "podman"),
        ("export_tuicr", "tuicr"),
        ("import_tuicr", "git"),
        ("prepare", "git"),
        ("source_fingerprint", "git"),
    ];

    /// Lane GDOOR (KI-457; Vesper's answer 0, section 4, items 4 and 5, and D5): on Linux, called
    /// directly on a prepared run, each published entry point (`run_reviewer`, `run_gate`,
    /// `export_tuicr`, `import_tuicr`, `prepare`, `source_fingerprint`) refuses beside an
    /// inheritable pipe with the one found line and on each fault of the reading with the one
    /// uncertainty line, before any program: none of the five stand-ins logs a call and the
    /// scratch directory (the run, the session, the repository) is unchanged. Beside a
    /// close-on-exec pipe only, each reaches its first child (the clean control). Each entry point
    /// runs in a clean re-run of its own, with stand-ins of its own first on PATH.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: reads the re-run's variables and makes a scratch repository with the real Git"
    )]
    fn every_published_entry_point_refuses_an_inherited_descriptor() {
        use child_programs_testing::{is_rerun_of, make_stand_ins, rerun_alone};
        if !deep_diff_forge_testkit::COUNCIL_STARTS_PROGRAMS {
            return;
        }
        if is_rerun_of(GDOOR_MEMBER) {
            let entry = std::env::var("DDF_GDOOR_ENTRY").unwrap();
            let dir = std::path::PathBuf::from(std::env::var_os("DDF_MACX_DIR").unwrap());
            gdoor_entry_point(&entry, &dir);
            println!("MACX-RERUN-DONE");
            return;
        }
        for (entry, _) in GDOOR_FIRST {
            let scratch = deep_diff_forge_testkit::Scratch::new("gdoor-entry");
            let bin = scratch.path().join("bin");
            std::fs::create_dir(&bin).unwrap();
            make_stand_ins(&bin);
            let repository = scratch.path().join("repo");
            std::fs::create_dir(&repository).unwrap();
            std::fs::write(repository.join("x.rs"), "fn b() {}\n").unwrap();
            for args in [
                &["init", "-q"][..],
                &["add", "x.rs"],
                &[
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                    "commit",
                    "-qm",
                    "fixture",
                ],
            ] {
                // The real Git: the stand-ins' directory is not on this process's PATH.
                let made = std::process::Command::new("git")
                    .args(args)
                    .current_dir(&repository)
                    .status()
                    .unwrap();
                assert!(made.success(), "{args:?}");
            }
            rerun_alone(
                GDOOR_MEMBER,
                &bin,
                &[
                    ("DDF_GDOOR_ENTRY", entry.into()),
                    ("DDF_MACX_DIR", scratch.path().into()),
                    ("DDF_COUNCIL_GATE_IMAGE", "fake-gate".into()),
                ],
            );
        }
    }

    /// Lane GDOOR ruling 1, L1 (the reviewer's low; Vesper's answer 2, section 2, item 1): the
    /// first council Git operation of a process, a clean re-run with a cold admission cache, made
    /// beside an inheritable pipe (bound by its identity: the reading finds exactly its two
    /// numbers, each naming the pipe's inode), refuses with the exact found line, and the Git
    /// stand-in first on PATH logs no call at all, the admission's `version` included.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: reads the re-run's variables and makes a scratch repository with the real Git"
    )]
    fn the_first_council_git_beside_an_inheritable_pipe_starts_no_git_not_even_version() {
        use child_programs_testing::{calls, is_rerun_of, make_stand_ins, rerun_alone};
        use std::os::fd::AsRawFd as _;
        const NAME: &str = "child_programs_tests::the_first_council_git_beside_an_inheritable_pipe_starts_no_git_not_even_version";
        if !deep_diff_forge_testkit::COUNCIL_STARTS_PROGRAMS {
            return;
        }
        if is_rerun_of(NAME) {
            let dir = std::path::PathBuf::from(std::env::var_os("DDF_MACX_DIR").unwrap());
            let bin = dir.join("bin");
            let (read, write) = nix::unistd::pipe().unwrap();
            let inode = nix::sys::stat::fstat(&read).unwrap().st_ino;
            let mut pipe = vec![read.as_raw_fd(), write.as_raw_fd()];
            pipe.sort_unstable();
            let mut found = deep_diff_forge_core::descriptors::inheritable(
                deep_diff_forge_core::descriptors::Mode::ConcurrentSpawn,
            )
            .unwrap();
            found.sort_unstable();
            assert_eq!(
                found, pipe,
                "the reading before the call finds exactly the pipe"
            );
            for number in &found {
                assert_eq!(
                    std::fs::read_link(format!("/proc/thread-self/fd/{number}"))
                        .unwrap()
                        .to_str(),
                    Some(format!("pipe:[{inode}]").as_str()),
                    "descriptor {number} is the pipe"
                );
            }
            let answer = storage::git_bytes(&dir.join("repo"), &["rev-parse", "HEAD"], 1024)
                .map(drop)
                .map_err(|failure| failure.0);
            assert_eq!(
                calls(&bin, "git"),
                Vec::<String>::new(),
                "the first council Git beside an inheritable pipe: the Git stand-in logged a call"
            );
            assert_eq!(
                answer,
                Err(crate::descriptors::FOUND.to_owned()),
                "the first council Git beside an inheritable pipe"
            );
            drop((read, write));
            println!("MACX-RERUN-DONE");
            return;
        }
        let scratch = deep_diff_forge_testkit::Scratch::new("gdoor-first-git");
        let bin = scratch.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        make_stand_ins(&bin);
        let repository = scratch.path().join("repo");
        std::fs::create_dir(&repository).unwrap();
        std::fs::write(repository.join("x.rs"), "fn b() {}\n").unwrap();
        for args in [
            &["init", "-q"][..],
            &["add", "x.rs"],
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "fixture",
            ],
        ] {
            // The real Git: the stand-ins' directory is not on this process's PATH.
            let made = std::process::Command::new("git")
                .args(args)
                .current_dir(&repository)
                .status()
                .unwrap();
            assert!(made.success(), "{args:?}");
        }
        rerun_alone(NAME, &bin, &[("DDF_MACX_DIR", scratch.path().into())]);
    }

    /// Every file under `dir` but its stand-ins' directory `bin`, with its length.
    fn files_under(dir: &std::path::Path) -> Vec<(std::path::PathBuf, u64)> {
        let mut files = Vec::new();
        let mut todo = vec![dir.to_path_buf()];
        while let Some(next) = todo.pop() {
            for entry in std::fs::read_dir(&next).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                let kind = entry.file_type().unwrap();
                if path == dir.join("bin") {
                    continue;
                }
                if kind.is_dir() {
                    todo.push(path.clone());
                }
                files.push((path, entry.metadata().unwrap().len()));
            }
        }
        files.sort();
        files
    }

    /// In the re-run: prepare a run of `dir`'s repository and write a staged tuicr session with
    /// one review-level comment, then hold `entry` to [`crate::descriptors::testing::door_member`].
    fn gdoor_entry_point(entry: &str, dir: &std::path::Path) {
        use child_programs_testing::calls;
        let bin = dir.join("bin");
        let repository = dir.join("repo");
        let run = dir.join("run");
        let session = dir.join("session.json");
        let request = |dir: &std::path::Path| {
            let analysis = dir.join("analysis.json");
            std::fs::write(
                &analysis,
                include_str!("../../../fixtures/council/analysis.json"),
            )
            .unwrap();
            let decision = dir.join("decision.md");
            std::fs::write(&decision, "Assess the captured API boundary.\n").unwrap();
            let mut request = cli::example();
            request.profile = Profile::Roster;
            request.reviewers.truncate(2);
            request.repository = repository.display().to_string();
            request.analysis_file = analysis.display().to_string();
            request.decision_file = decision.display().to_string();
            request
        };
        let manifest = prepare(request(dir), &run).unwrap();
        let head = storage::git_bytes(&repository, &["rev-parse", "HEAD"], 1024).unwrap();
        let tuicr_session = serde_json::json!({
            "id": "00000000-0000-4000-8000-000000000001", "version": "1.3",
            "repo_path": repository, "branch_name": null,
            "base_commit": String::from_utf8(head).unwrap().trim(),
            "diff_source": "staged", "commit_range": null, "pr_session_key": null,
            "created_at": "2026-10-25T00:00:00Z", "updated_at": "2026-10-25T00:00:00Z",
            "review_comments": [{"id": "c-1", "content": "decision c-1", "author": "Luke"}],
            "files": {"x.rs": {"path": "x.rs", "reviewed": false, "status": "modified",
                "file_comments": [], "line_comments": {}, "reviewed_hunks": [], "content_hash": 0}},
            "session_notes": null
        });
        std::fs::write(&session, serde_json::to_vec(&tuicr_session).unwrap()).unwrap();
        let reviewer = manifest.request.reviewers[0].id.clone();
        for name in child_programs_testing::STAND_INS {
            let _ = std::fs::remove_file(bin.join(format!("{name}.log")));
        }
        let before = files_under(dir);
        let first = GDOOR_FIRST
            .iter()
            .find(|(name, _)| *name == entry)
            .map(|(_, first)| *first)
            .unwrap();
        let reached = || !calls(&bin, first).is_empty();
        let others_quiet = || {
            for name in child_programs_testing::STAND_INS {
                assert_eq!(
                    calls(&bin, name),
                    Vec::<String>::new(),
                    "{entry}: the stand-in {name} was called"
                );
            }
            assert_eq!(
                files_under(dir),
                before,
                "{entry}: the scratch directory changed"
            );
        };
        let words = |failure: ReviewFailure| failure.0;
        let mut fresh = 0;
        let call = || -> std::result::Result<(), String> {
            match entry {
                "run_reviewer" => run_reviewer(&run, &reviewer, Round::Independent)
                    .map(drop)
                    .map_err(words),
                "run_gate" => run_gate(&run, Gate::Tests).map(drop).map_err(words),
                "export_tuicr" => {
                    let options = ExportOptions {
                        execute: true,
                        allow_review_level: false,
                    };
                    match export_tuicr(&run, &session, options) {
                        Ok(_) => Ok(()),
                        Err(TuicrExportError::Run(ReviewFailure(words))) => Err(words),
                        Err(other) => Err(format!("{other:?}")),
                    }
                }
                "import_tuicr" => {
                    match import_tuicr(&run, &session, ImportOptions { execute: false }) {
                        Ok(_) => Ok(()),
                        Err(TuicrImportError::Session(TuicrExportError::Run(ReviewFailure(
                            words,
                        )))) => Err(words),
                        Err(other) => Err(format!("{other:?}")),
                    }
                }
                "prepare" => {
                    fresh += 1;
                    prepare(request(dir), &dir.join(format!("run-{fresh}")))
                        .map(drop)
                        .map_err(words)
                }
                "source_fingerprint" => source_fingerprint(&repository).map(drop).map_err(words),
                other => panic!("no entry point {other}"),
            }
        };
        crate::descriptors::testing::door_member(entry, call, reached, others_quiet);
    }

    /// Lane GDOOR (Vesper's answer 0, D8): a clean re-run closes the descriptors this process
    /// holds when it starts it: beside an inheritable pipe held across the re-run's start, the
    /// re-run's own complete reading finds none.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_clean_rerun_holds_no_inheritable_descriptor() {
        let held = (!child_programs_testing::in_rerun()).then(|| nix::unistd::pipe().unwrap());
        crate::clean_rerun!(a_clean_rerun_holds_no_inheritable_descriptor);
        assert_eq!(
            deep_diff_forge_core::descriptors::inheritable(
                deep_diff_forge_core::descriptors::Mode::EntryStrict
            ),
            Ok(vec![]),
            "the re-run holds an inheritable descriptor"
        );
        drop(held);
    }
}

#[cfg(test)]
mod segment_tests {
    use super::segment;
    use std::path::Path;

    /// Anchor C-09: an id becomes a path segment only through `segment`, which refuses anything
    /// that could leave the run directory, whether or not the id was validated where it was parsed.
    #[test]
    fn only_identifiers_become_path_segments() {
        for bad in [
            "",
            "..",
            ".",
            "../escape",
            "a/b",
            "/abs",
            "a\\b",
            "x\0y",
            "é",
            &"a".repeat(81),
        ] {
            assert!(segment(bad).is_err(), "{bad:?}");
        }
        for good in [
            "review-security-claude-independent",
            "council_report",
            "a",
            &"a".repeat(80),
        ] {
            assert_eq!(segment(good).unwrap(), good);
        }
        let run = Path::new("/run");
        assert!(crate::storage::job_dir(run, "../reports").is_err());
        // Before, report_path joined any id: "../../x" named a file outside the run directory.
        assert!(crate::storage::report_path(run, "../../x", crate::Round::Independent).is_err());
        assert_eq!(
            crate::storage::job_dir(run, "gate-tests").unwrap(),
            Path::new("/run/jobs/gate-tests")
        );
    }
}
