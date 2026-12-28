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
//! Between the listing and the spawn, a sibling test of the same binary that makes an inheritable
//! descriptor would hand it to the re-run (lane RERUN, KI-472: measured). One guard of this
//! process stands between them: [`rerun_with`] holds it from before its listing until
//! `posix_spawn` returns, and a test that holds an inheritable descriptor in the outer run makes
//! it through [`hold`], which keeps the guard until the descriptor is closed. A re-run reads its
//! own table before its body ([`started_clean`]) and refuses to run beside an inheritable one.
//!
//! It is a test helper only: this crate is never a normal dependency of a product crate.
use std::ffi::{CString, OsString};
use std::os::fd::RawFd;
use std::os::unix::ffi::OsStringExt as _;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError, TryLockError};

/// The variable that marks a test's clean re-run: its value is the test's name.
pub const MARKER: &str = "DDF_TEST_CLEAN_RERUN";

/// How long a re-run may take.
const DEADLINE: std::time::Duration = std::time::Duration::from_secs(120);

/// What a re-run prints once it has read its own table and found it clean ([`started_clean`]).
const CLEAN_TABLE: &str = "DDF-CLEAN-RERUN-TABLE";

/// Lane RERUN (Vesper's answer 12, section 5, and answer 15): held by a launcher from before its
/// close plan until its spawn returned, and by a holder of an inheritable descriptor from before
/// it is made until it is closed. A re-run never takes it: it is alone in its process.
static INHERITABLE: Mutex<()> = Mutex::new(());

thread_local! {
    /// Whether this thread holds the guard: a thread that waits for its own waits for ever.
    static MINE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The guard of `INHERITABLE`. A test that failed with it leaves it poisoned: it is recovered,
/// so that failure is no other test's.
#[derive(Debug)]
pub struct Guard {
    _lock: MutexGuard<'static, ()>,
}

impl Guard {
    /// # Panics
    /// Where this thread holds the guard already, instead of waiting for itself without a word.
    fn take() -> Self {
        assert!(
            !MINE.get(),
            "this thread holds the guard already: a holder's own re-run is started beside it, `clean_rerun!(the_test, beside held)`"
        );
        Self::held(INHERITABLE.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn held(lock: MutexGuard<'static, ()>) -> Self {
        MINE.set(true);
        Self { _lock: lock }
    }

    /// The guard, unless it is held now.
    fn try_take() -> Option<Self> {
        match INHERITABLE.try_lock() {
            Ok(lock) => Some(Self::held(lock)),
            Err(TryLockError::Poisoned(poisoned)) => Some(Self::held(poisoned.into_inner())),
            Err(TryLockError::WouldBlock) => None,
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        MINE.set(false);
    }
}

/// What a test holds open across `exec` in the outer run, with the guard. The fields drop in
/// this order: the descriptors close, then the guard goes.
#[derive(Debug)]
pub struct Held<T> {
    made: T,
    guard: Guard,
}

impl<T> Held<T> {
    /// The guard, for the holder's own re-run ([`clean_here_beside`]).
    #[must_use]
    pub fn guard(&self) -> &Guard {
        &self.guard
    }
}

/// Take the guard, then `make` what is open across `exec`: every test that holds such a
/// descriptor in the outer run makes it here. `None` in a re-run, before any lock.
#[must_use]
#[expect(clippy::disallowed_methods, reason = "test: reads the re-run's marker")]
pub fn hold<T>(make: impl FnOnce() -> T) -> Option<Held<T>> {
    if std::env::var_os(MARKER).is_some() {
        return None;
    }
    let guard = Guard::take();
    Some(Held {
        made: make(),
        guard,
    })
}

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
pub fn clean_here(path: &str) -> bool {
    clean_here_beside(path, None)
}

/// [`clean_here`] in a test that holds an inheritable descriptor ([`hold`]): its re-run is
/// started under the holder's own guard, `beside`, which stays the holder's.
///
/// # Panics
/// As [`clean_here`].
#[must_use]
#[expect(clippy::disallowed_methods, reason = "test: reads the re-run's marker")]
pub fn clean_here_beside(path: &str, beside: Option<&Guard>) -> bool {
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
        started_clean();
        return true;
    }
    record(&format!("PDOOR-RECORD clean-rerun test={name}"));
    let (code, stdout, stderr) = rerun_with(name, &[], beside);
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

/// The most bytes one record takes with its frame. On Linux a pipe takes that much in one write
/// whole (`PIPE_BUF`), so no other writer's text gets into it; elsewhere that bound can be smaller
/// (macOS's is 512 bytes) and a longer record can be cut into there.
const RECORD_BYTES: usize = 4096;

/// Write the record `line` on this process's standard error directly (not through the harness's
/// capture), in one write: a line feed, the record, a line feed. So it stands on a line of its own
/// whatever was written before it, and what is written after it begins on a line of its own: a
/// result line of the harness that it falls into is `test NAME ... `, the record's line, `ok`,
/// which `scripts/hook_attempts.py` puts together again.
///
/// # Panics
/// Where `line` is no one line, or is too long (4096 bytes with its frame), or was not written whole: a
/// record that is cut or lost fails its test.
pub fn record(line: &str) {
    if let Err(why) = framed(&mut std::io::stderr().lock(), line) {
        panic!("{why}: {line}");
    }
}

/// [`record`] to `to`, or why it is not a whole record there.
fn framed(to: &mut impl std::io::Write, line: &str) -> Result<(), String> {
    if line.is_empty() || line.contains(['\n', '\r']) {
        return Err("a record that is not one line".to_owned());
    }
    let text = format!("\n{line}\n");
    let bytes = text.len();
    if bytes > RECORD_BYTES {
        return Err(format!("a record of {bytes} bytes"));
    }
    loop {
        match to.write(text.as_bytes()) {
            Ok(written) if written == bytes => return Ok(()),
            Ok(written) => return Err(format!("{written} of a record's {bytes} bytes written")),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(format!("a record was not written ({error})")),
        }
    }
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

/// Every descriptor above 2 this process lists, whatever its flags. Read only under the guard,
/// or in a re-run, which is alone in its process. Off Linux (no `/proc` to list) none.
///
/// # Panics
/// Where `/proc/self/fd` cannot be read or holds a name that is not a descriptor number: the plan
/// is refused, never made smaller.
fn close_plan() -> Vec<RawFd> {
    if !cfg!(target_os = "linux") {
        return Vec::new();
    }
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

/// This process's descriptors above 2 that are open across `exec`, each `NUMBER -> TARGET`.
///
/// # Panics
/// Where the table or a record cannot be read, but for a descriptor closed since the listing (the
/// listing's own).
fn inheritable_here() -> Vec<String> {
    let mut found = Vec::new();
    for number in close_plan() {
        let record = match std::fs::read_to_string(format!("/proc/self/fdinfo/{number}")) {
            Ok(record) => record,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => panic!("the re-run's table: descriptor {number}: {error}"),
        };
        let flags = record
            .lines()
            .find_map(|line| line.strip_prefix("flags:"))
            .and_then(|flags| i32::from_str_radix(flags.trim(), 8).ok())
            .unwrap_or_else(|| panic!("the re-run's table: descriptor {number}: {record:?}"));
        if flags & nix::libc::O_CLOEXEC == 0 {
            let target = std::fs::read_link(format!("/proc/self/fd/{number}"));
            found.push(format!("{number} -> {target:?}"));
        }
    }
    found
}

/// In a re-run, before the test's body: read this process's own table, once, and say that it is
/// clean, which [`rerun_with`] requires of a re-run that passed. A test that reads the marker
/// itself calls this first.
///
/// # Panics
/// Where the re-run holds an inheritable descriptor above 2, whatever its body would have said.
pub fn started_clean() {
    static READ: std::sync::Once = std::sync::Once::new();
    READ.call_once(|| {
        let found = inheritable_here();
        assert!(
            found.is_empty(),
            "the clean re-run started with an inheritable descriptor: {found:?}"
        );
        println!("{CLEAN_TABLE}");
    });
}

/// Run the test `name` of this binary again, alone, with a close action for every descriptor
/// above 2 this process lists and with `env` set in its environment over this process's own (a
/// later pair replaces an earlier one of the same name; [`MARKER`] is always the re-run's own);
/// its exit code (`None` for a signal or the deadline) and what it printed.
///
/// The guard is held from before the listing until the spawn returned: a descriptor made after
/// that cannot enter the started child. With `beside`, the guard of the holder that calls this,
/// it is neither taken nor released here.
///
/// # Panics
/// Where the re-run cannot be planned, started or waited for, or in a re-run; where it passed
/// without having read its table ([`started_clean`]).
#[must_use]
#[expect(
    clippy::disallowed_methods,
    reason = "test: the re-run's environment, its deadline and its wait"
)]
pub fn rerun_with(
    name: &str,
    env: &[(OsString, OsString)],
    beside: Option<&Guard>,
) -> (Option<i32>, String, String) {
    use nix::spawn::{PosixSpawnAttr, PosixSpawnFileActions, posix_spawn};
    use nix::sys::signal::{Signal, kill};
    use nix::sys::wait::{WaitPidFlag, WaitStatus, waitpid};
    use std::os::fd::AsRawFd as _;
    assert!(
        std::env::var_os(MARKER).is_none(),
        "a test's clean re-run started another re-run"
    );
    let own = beside.is_none().then(Guard::take);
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
    handshake::step(handshake::At::Listing);
    for descriptor in close_plan() {
        actions
            .add_close(descriptor)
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
    handshake::step(handshake::At::Planned);
    let child = posix_spawn(
        program.as_path(),
        &actions,
        &PosixSpawnAttr::init().expect("the re-run's attributes"),
        &args,
        &environment,
    )
    .expect("the re-run starts");
    drop(own);
    handshake::step(handshake::At::Spawned);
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
    let (stdout, stderr) = (read(&stdout), read(&stderr));
    assert!(
        !cfg!(target_os = "linux") || code != Some(0) || stdout.contains(CLEAN_TABLE),
        "the re-run of {name} ended well without reading its own table:\n{stdout}\n{stderr}"
    );
    (code, stdout, stderr)
}

/// A holder and a launcher brought to the race by hand (Vesper's answer 10, section 3, and answer
/// 12, section 5): on the launcher's own thread, before its listing, between its close plan and
/// its spawn, and again when the spawn returned.
pub mod handshake {
    use super::{Guard, Held};
    use std::cell::{Cell, RefCell};
    use std::os::fd::{AsRawFd as _, OwnedFd};
    use std::rc::Rc;

    /// Where a launch is.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum At {
        /// The table is about to be listed for the close plan.
        Listing,
        /// The close plan is made, nothing is spawned.
        Planned,
        /// The spawn returned and the launcher's own guard is gone; the child is not waited for.
        Spawned,
    }
    type Step = Box<dyn FnMut(At)>;
    thread_local! {
        static STEP: RefCell<Option<Step>> = const { RefCell::new(None) };
    }

    /// The launch of this thread is at `at`.
    pub(super) fn step(at: At) {
        // Taken while it runs: a step launches nothing.
        let taken = STEP.take();
        if let Some(mut run) = taken {
            run(at);
            STEP.set(Some(run));
        }
    }

    type Pipe = (OwnedFd, OwnedFd);
    /// An inheritable pipe made as [`super::hold`] makes one, but without waiting for the guard.
    fn try_hold() -> Option<Held<Pipe>> {
        let guard = Guard::try_take()?;
        let made = nix::unistd::pipe().expect("an inheritable pipe");
        Some(Held { made, guard })
    }

    /// `launch` starts one re-run. Between its close plan and its spawn a holder asks for the
    /// guard, and gets it, with an inheritable pipe, only when the spawn returned, before the
    /// child is waited for.
    ///
    /// # Panics
    /// Where the holder made its pipe before the spawn (the words name the pipe, and what the
    /// launch said then), where the launcher listed without the guard or kept it past the spawn,
    /// or as `launch` does.
    pub fn a_holder_waits_for_the_spawn(launch: impl FnOnce()) {
        /// How long the holder asks after the spawn: siblings may hold the guard in turn.
        const ASKED: u32 = 12_000;
        let early: Rc<RefCell<Option<Held<Pipe>>>> = Rc::default();
        // Did the launch reach its spawn; was the guard free at its listing, and after the spawn.
        let planned = Rc::new(Cell::new(false));
        let (listed, after) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(false)));
        let (at_plan, asked) = (Rc::clone(&early), Rc::clone(&planned));
        let (free, got) = (Rc::clone(&listed), Rc::clone(&after));
        STEP.set(Some(Box::new(move |at| match at {
            At::Listing => free.set(Guard::try_take().is_some()),
            At::Planned => {
                *at_plan.borrow_mut() = try_hold();
                asked.set(true);
            }
            At::Spawned => {
                for _ in 0..ASKED {
                    if at_plan.borrow().is_some() {
                        break;
                    }
                    if try_hold().is_some() {
                        got.set(true);
                        break;
                    }
                    std::thread::park_timeout(std::time::Duration::from_millis(5));
                }
            }
        })));
        let launched = std::panic::catch_unwind(std::panic::AssertUnwindSafe(launch));
        STEP.set(None);
        if let Some(held) = early.take() {
            let (read, write) = &held.made;
            let pipe = std::fs::read_link(format!("/proc/self/fd/{}", read.as_raw_fd()));
            let said = launched.err().map(|panic| {
                panic
                    .downcast_ref::<String>()
                    .cloned()
                    .unwrap_or_else(|| "a panic without words".to_owned())
            });
            panic!(
                "a holder made {pipe:?}, descriptors {} and {}, between a launcher's listing and its spawn; the launch said: {}",
                read.as_raw_fd(),
                write.as_raw_fd(),
                said.as_deref().unwrap_or("nothing, it passed")
            );
        }
        if let Err(panic) = launched {
            std::panic::resume_unwind(panic);
        }
        assert!(planned.get(), "nothing was launched");
        assert!(
            !listed.get(),
            "the launcher listed its descriptors without its guard"
        );
        assert!(
            after.get(),
            "the launcher kept its guard after its spawn returned"
        );
    }
}

/// The start of a test whose body must run in its own clean re-run ([`rerun::clean_here`]):
/// `clean_rerun!(the_test_s_name);` as the test's first line.
///
/// A test that holds an inheritable descriptor in the outer run made it with [`rerun::hold`]:
/// `clean_rerun!(the_test_s_name, beside held);`.
///
/// [`rerun::clean_here`]: crate::rerun::clean_here
/// [`rerun::hold`]: crate::rerun::hold
#[macro_export]
macro_rules! clean_rerun {
    ($test:ident, beside $held:expr) => {
        if !$crate::rerun::clean_here_beside(
            concat!(module_path!(), "::", stringify!($test)),
            $held.as_ref().map($crate::rerun::Held::guard),
        ) {
            return;
        }
    };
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

    #[cfg(target_os = "linux")]
    const PROBE: &str = concat!(module_path!(), "::refusal_probe");

    /// A holder that asks for the guard between a launcher's close plan and its spawn waits, and
    /// has it before the launcher waits for its child: both ways a re-run is started.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_holder_waits_until_a_sibling_s_rerun_has_started() {
        super::handshake::a_holder_waits_for_the_spawn(|| {
            assert!(!super::clean_here(PROBE), "the outer run");
        });
        super::handshake::a_holder_waits_for_the_spawn(|| {
            let (code, stdout, stderr) = super::rerun_with(super::test_name(PROBE), &[], None);
            assert_eq!(code, Some(0), "{stdout}\n{stderr}");
        });
    }

    /// The holder's own re-run is started under the holder's guard, neither taken again nor
    /// released there, and is clean; the guard goes when the descriptors are closed.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_holder_s_own_rerun_borrows_its_guard() {
        let held = super::hold(|| nix::unistd::pipe().unwrap());
        let path = concat!(module_path!(), "::a_holder_s_own_rerun_borrows_its_guard");
        if super::clean_here_beside(path, held.as_ref().map(super::Held::guard)) {
            assert!(held.is_none(), "a re-run holds nothing and takes no guard");
            return;
        }
        assert!(held.is_some(), "the outer run holds its pipe");
        assert!(
            super::Guard::try_take().is_none(),
            "the holder's guard was released by its own re-run"
        );
        drop(held);
        drop(super::hold(|| ()).expect("the outer run"));
    }

    /// The holder's half of the guard (Vesper's answer 15): [`super::hold`] takes it before it
    /// makes the descriptor and lets it go only after the descriptor closed. Each side looks many
    /// times: a sibling that holds the guard at one moment would hide a broken order from one look.
    #[test]
    fn a_holder_s_descriptor_lives_inside_its_guard() {
        /// The guard is held all through 100 looks, 1 ms apart.
        fn guarded(broken: &str) {
            for _ in 0..100 {
                assert!(super::Guard::try_take().is_none(), "{broken}");
                std::thread::park_timeout(std::time::Duration::from_millis(1));
            }
        }
        struct Made;
        impl Drop for Made {
            fn drop(&mut self) {
                guarded("closed after its guard went");
            }
        }
        let held = super::hold(|| {
            guarded("made before its guard");
            Made
        });
        drop(held.expect("the outer run"));
    }

    /// A holder that starts its own re-run without its guard is told so at once; before, it waited
    /// for itself for ever. The guard it holds stays good, and so does the next.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_holder_that_reruns_without_its_guard_is_told_so() {
        let held = super::hold(|| ()).expect("the outer run");
        let failed = std::panic::catch_unwind(|| super::clean_here(PROBE)).unwrap_err();
        let said = failed.downcast_ref::<&str>().copied().unwrap_or_default();
        assert!(
            said.contains("this thread holds the guard already"),
            "{said}"
        );
        assert!(!super::clean_here_beside(PROBE, Some(held.guard())));
        drop(held);
        assert!(!super::clean_here(PROBE), "the outer run");
    }

    /// A re-run whose table holds an inheritable descriptor fails before its body, in words: here
    /// it makes one itself before it reads its table, as a leaked one would stand there.
    #[test]
    #[cfg(target_os = "linux")]
    #[expect(clippy::disallowed_methods, reason = "test: reads the re-run's marker")]
    fn a_dirty_rerun_is_refused_before_its_body() {
        if std::env::var_os(super::MARKER).is_some() {
            let _pipe = nix::unistd::pipe().unwrap();
            super::started_clean();
            println!("THE BODY RAN");
            return;
        }
        let path = concat!(module_path!(), "::a_dirty_rerun_is_refused_before_its_body");
        let (code, stdout, stderr) = super::rerun_with(super::test_name(path), &[], None);
        let said = stdout + &stderr;
        assert!(
            code == Some(101)
                && said.contains("the clean re-run started with an inheritable descriptor")
                && !said.contains("THE BODY RAN"),
            "a dirty re-run was not refused ({code:?}):\n{said}"
        );
    }

    /// A failure with the guard held, in a holder or in a launcher before its spawn, leaves it to
    /// the next.
    #[test]
    fn a_failed_holder_or_launcher_leaves_the_guard() {
        let failed = std::panic::catch_unwind(|| {
            let _held = super::hold(|| ());
            panic!("a holder fails");
        });
        assert!(failed.is_err());
        drop(super::hold(|| ()).expect("the outer run"));
        // A name with a NUL byte cannot be an argument: the launch fails after its close plan.
        let failed = std::panic::catch_unwind(|| super::rerun_with("a\0b", &[], None));
        assert!(failed.is_err());
        drop(super::hold(|| ()).expect("the outer run"));
    }

    /// The table a re-run reads: an inheritable descriptor is named, a close-on-exec one is not.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_rerun_s_reading_names_an_inheritable_descriptor() {
        use std::os::fd::AsRawFd as _;
        crate::clean_rerun!(a_rerun_s_reading_names_an_inheritable_descriptor);
        let _closed_at_exec = std::io::pipe().unwrap();
        assert_eq!(super::inheritable_here(), Vec::<String>::new());
        let (read, write) = nix::unistd::pipe().unwrap();
        let mut numbers: Vec<String> = [&read, &write]
            .map(|end| format!("{} -> Ok(\"pipe:[", end.as_raw_fd()))
            .into();
        numbers.sort();
        let mut found = super::inheritable_here();
        found.sort();
        assert_eq!(found.len(), 2, "{found:?}");
        for (found, number) in found.iter().zip(&numbers) {
            assert!(found.starts_with(number), "{found} {number}");
        }
    }

    /// A record is one write of the line between two line feeds; one that is not taken whole, is
    /// too long or is no one line is no record (Vesper's answer 58, section 1).
    #[test]
    fn a_record_is_one_framed_write_or_none() {
        use std::io::{Error, ErrorKind, Write};
        /// Takes at most `most` bytes of a write, and fails its first with `fails`.
        struct Pipe {
            writes: Vec<Vec<u8>>,
            most: usize,
            fails: Option<ErrorKind>,
        }
        impl Write for Pipe {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if let Some(kind) = self.fails.take() {
                    return Err(Error::from(kind));
                }
                let taken = &bytes[..bytes.len().min(self.most)];
                self.writes.push(taken.to_vec());
                Ok(taken.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let put = |line: &str, most: usize, fails: Option<ErrorKind>| {
            let mut pipe = Pipe {
                writes: Vec::new(),
                most,
                fails,
            };
            (super::framed(&mut pipe, line), pipe.writes)
        };
        let longest = "r".repeat(super::RECORD_BYTES - 2);
        for (line, fails) in [
            ("PDOOR-RECORD x", None),
            (&longest, None),
            ("PDOOR-RECORD x", Some(ErrorKind::Interrupted)),
        ] {
            let whole = vec![format!("\n{line}\n").into_bytes()];
            assert_eq!(put(line, usize::MAX, fails), (Ok(()), whole));
        }
        for (line, most, fails, words) in [
            ("PDOOR-RECORD x", 5, None, "5 of a record's 16 bytes"),
            ("x", 9, Some(ErrorKind::PermissionDenied), "was not written"),
            (&format!("{longest}r"), 9999, None, "a record of 4097 bytes"),
            ("one\ntwo", 9999, None, "not one line"),
            ("", 9999, None, "not one line"),
        ] {
            let (said, writes) = put(line, most, fails);
            let said = said.expect_err("A RECORD that is not whole");
            assert!(said.contains(words), "{said}, not: {words}");
            assert!(writes.len() <= 1, "THE REST was written apart");
        }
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
