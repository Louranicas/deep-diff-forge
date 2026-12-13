//! A child that exited while its caller could not run is collected (register KI-424). The stop
//! hook's judge wrote a FAIL and exited while the hook was stopped by a signal past the judge's
//! time; the hook then compared the collection of that output with the judge's expired deadline
//! and reported the judge as stopped by time, with no block. `run_bounded` now collects an exited
//! child's output within a bound of its own that starts when the caller observes the exit.
//!
//! Each member here stops this test process by SIGSTOP from the child it runs, and continues it
//! from a helper out of the child's group, so the whole caller (its waiting thread and its
//! readers) cannot run while the child exits. That is why they are a test binary of their own,
//! one at a time: a stopped process stops every test in it. The order of events is by process
//! state (the child waits until this process is stopped before it writes), never by a race; the
//! one fixed sleep is the stall, a lower bound. Bounds after the resume are measured from the
//! moment the helper sent SIGCONT (`/proc/uptime`, read by the helper just before), so a slow
//! `sleep` on a loaded machine does not count against them.
#![cfg(target_os = "linux")]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives real processes, signals and wall-clock time"
)]

use deep_diff_forge_core::process::{Limits, Stopped, run_bounded};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

/// One member at a time: each stops this whole process.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// The child's own time: short, so the stall passes it.
const CHILD_TIME: Duration = Duration::from_millis(300);
/// How long this process stays stopped: past [`CHILD_TIME`] whatever the scheduler does
/// (`sleep` never ends early).
const STALL: &str = "1";
/// The collection bound of these members: larger than the product's 250 ms, for a loaded
/// machine (Vesper, answer 1, Q9); every bound below is relative to it. The product's value is
/// pinned by the core crate's unit `the_product_post_exit_drain_is_250_ms_and_within_keeps_the_outer_bound`,
/// and the hook's integration member runs with it.
const GRACE: Duration = Duration::from_secs(2);
/// What a bound may add for the scheduler: the call returns within about one poll of its bound.
const MARGIN: Duration = Duration::from_secs(2);

fn limits(stdout_bytes: u64) -> Limits {
    Limits {
        time: CHILD_TIME,
        post_exit_drain: GRACE,
        stdout_bytes,
        stderr_bytes: 1 << 16,
    }
}

/// A directory of this member's own (removed at the end), for the helper's mark.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        // (Cargo's directory for an integration test's files, under the target directory)
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("post-exit-drain-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Seconds since boot, as `/proc/uptime` says them (the clock the helper reads).
fn uptime() -> f64 {
    let text = std::fs::read_to_string("/proc/uptime").unwrap();
    text.split_whitespace().next().unwrap().parse().unwrap()
}

/// Shell words that stop this process (the child's parent) by SIGSTOP, have a helper out of the
/// child's group continue it after [`STALL`] (writing `/proc/uptime` to `cont` just before), and
/// wait until this process is stopped: what follows them runs while the caller cannot.
fn stop_the_caller(cont: &Path) -> String {
    let me = std::process::id();
    format!(
        "setsid sh -c 'sleep {STALL}; cut -d\" \" -f1 /proc/uptime > {cont}; kill -CONT {me}' \
         </dev/null >/dev/null 2>&1 & \
         kill -STOP {me}; \
         until [ \"$(sed 's/^.*) //' /proc/{me}/stat | cut -c1)\" = T ]; do sleep 0.01; done; ",
        cont = cont.display()
    )
}

/// When the helper continued this process, on [`uptime`]'s clock.
fn continued_at(cont: &Path) -> f64 {
    std::fs::read_to_string(cont)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

fn sh(script: &str) -> Command {
    let mut command = Command::new("sh");
    command.args(["-c", script]);
    command
}

/// A `sleep` argument no other process has: `whole` seconds, this process's id and `n`.
fn mark(whole: u32, n: u32) -> String {
    format!("{whole}.{:07}{n}", std::process::id())
}

/// The running processes (zombies are not) whose command line is `sleep <mark>`.
fn sleepers(mark: &str) -> Vec<String> {
    let want = format!("sleep\0{mark}\0").into_bytes();
    let running = |pid: &String| {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        let state = stat.rsplit(')').next().unwrap_or_default().trim_start();
        !state.is_empty() && !state.starts_with('Z')
    };
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|pid| pid.bytes().all(|b| b.is_ascii_digit()))
        .filter(|pid| std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|c| c == want))
        .filter(running)
        .collect()
}

/// End every sleeper of `mark` (this member's own processes, by their pids).
fn end(mark: &str) {
    for pid in sleepers(mark) {
        let _ = Command::new("kill").args(["-KILL", &pid]).status();
    }
}

/// Vesper's member (answer 0): the child writes its exact output and exits 3 while this
/// process is stopped past the child's deadline; a process of the child's group holds both
/// pipes, so no reader can finish before the group is killed after the reap. After the resume
/// the output is collected within the fresh bound and comes back whole with its status.
#[test]
fn an_exited_childs_complete_output_is_returned_after_the_original_deadline() {
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = Dir::new("complete");
    let cont = dir.0.join("cont");
    let holder = mark(41, 0);
    let script = format!(
        "sleep {holder} & {}printf 'exact stdout'; printf 'exact stderr' >&2; exit 3",
        stop_the_caller(&cont)
    );
    let started = uptime();
    let done = run_bounded(&mut sh(&script), &[], limits(1 << 20));
    let returned = uptime();
    end(&holder);
    let resumed = continued_at(&cont);
    // the case is the one under test: the caller could not run until after the child's deadline
    assert!(
        resumed - started > CHILD_TIME.as_secs_f64(),
        "the stall did not pass the child's deadline: started {started}, continued {resumed}"
    );
    let done = done.expect("an exited child's complete output is returned");
    assert_eq!(done.status.code(), Some(3));
    assert_eq!(done.stdout, b"exact stdout");
    assert_eq!(done.stderr, b"exact stderr");
    assert!(
        returned - resumed < (GRACE + MARGIN).as_secs_f64(),
        "returned {:.2} s after the resume",
        returned - resumed
    );
}

/// Vesper's member (answer 0, Q2): the child exits while this process is stopped and a process
/// out of its group (`setsid`) holds its standard output. After the resume the call ends at the
/// collection bound, measured from the resume, with the distinct cause and the child's status;
/// the holder is still there when it returns, so the bound, not the holder, ended the call.
#[test]
fn an_escaped_pipe_holder_cannot_outlive_the_post_exit_grace() {
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = Dir::new("escaped");
    let cont = dir.0.join("cont");
    let holder = mark(42, 0);
    let script = format!(
        "{}setsid sh -c 'exec sleep {holder}' 2>/dev/null & {}printf 'partial'; exit 3",
        stop_the_caller(&cont),
        own_session("$!")
    );
    let got = run_bounded(&mut sh(&script), &[], limits(1 << 20));
    let returned = uptime();
    let still_held = sleepers(&holder);
    end(&holder);
    let after_resume = returned - continued_at(&cont);
    match &got {
        Err(Stopped::PostExitDrainTimedOut { grace, status }) => {
            assert_eq!(*grace, GRACE);
            assert_eq!(status.code(), Some(3));
        }
        other => panic!("not the post-exit collection's own cause: {other:?}"),
    }
    assert!(
        after_resume < (GRACE + MARGIN).as_secs_f64(),
        "an escaped pipe holder held the caller {after_resume:.2} s after the resume"
    );
    // (`/proc/uptime` has hundredths of a second)
    assert!(
        after_resume + 0.02 >= GRACE.as_secs_f64(),
        "the call ended {after_resume:.2} s after the resume, before its collection bound"
    );
    assert_eq!(
        still_held.len(),
        1,
        "the escaped process did not hold the pipe past the bound"
    );
}

/// Vesper's member (answer 0; answer 1, Q7): one byte over the cap, written by a child that has
/// exited by the time the caller looks, is `OutputLimit`: the exited child is reaped first and the
/// cap is checked when its output is collected. And where the byte over the cap was seen but a
/// process out of the group holds standard error past the collection bound, the cap's answer
/// keeps its priority.
#[test]
fn an_output_over_the_cap_is_refused_even_when_the_leader_exited() {
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = Dir::new("over");
    let cont = dir.0.join("cont");
    let script = format!("{}printf 123456; exit 0", stop_the_caller(&cont));
    let over = run_bounded(&mut sh(&script), &[], limits(5));
    assert!(
        matches!(over, Err(Stopped::OutputLimit { limit_bytes: 5 })),
        "one byte over the cap after the leader exited: {over:?}"
    );
    // the control: exactly the cap is kept
    let cont = dir.0.join("cont-control");
    let script = format!("{}printf 12345; exit 0", stop_the_caller(&cont));
    let kept = run_bounded(&mut sh(&script), &[], limits(5)).expect("the cap itself is kept");
    assert_eq!(kept.stdout, b"12345");
    // over the cap, with standard error held past the bound by a process out of the group
    let holder = mark(43, 0);
    let script = format!(
        "setsid sh -c 'exec sleep {holder}' >/dev/null & {}printf 123456; exit 0",
        own_session("$!")
    );
    let held = run_bounded(&mut sh(&script), &[], limits(5));
    end(&holder);
    assert!(
        matches!(held, Err(Stopped::OutputLimit { limit_bytes: 5 })),
        "a byte over the cap, standard error held: {held:?}"
    );
}

/// How long this process stays stopped when the stop begins after the reap: longer than
/// [`GRACE`], so a collection clock that ran while the caller was stopped would be used up.
const STALL_AFTER_REAP: &str = "3";

/// Shell words that start a helper out of the child's group (waited for until its session is its
/// own, so the group kill after the reap does not end it) which waits until this process has
/// reaped the child (the child's `/proc` entry is gone), then stops this process for
/// [`STALL_AFTER_REAP`] seconds, writing `/proc/uptime` to `stopped` just after the stop and to
/// `cont` just before the resume (the shape of the Claude reviewer's probe, report 1, M1).
fn stop_the_caller_after_the_reap(stopped: &Path, cont: &Path) -> String {
    let me = std::process::id();
    format!(
        "L=$$; setsid sh -c \"while [ -e /proc/$L ]; do :; done; kill -STOP {me}; \
         cut -d' ' -f1 /proc/uptime > {stopped}; sleep {STALL_AFTER_REAP}; \
         cut -d' ' -f1 /proc/uptime > {cont}; kill -CONT {me}\" </dev/null >/dev/null 2>&1 & \
         {}",
        own_session("$!"),
        stopped = stopped.display(),
        cont = cont.display()
    )
}

/// Shell words that wait until the process `pid` (a shell word) leads a session of its own.
fn own_session(pid: &str) -> String {
    format!(
        "H={pid}; i=0; until [ \"$(cut -d' ' -f6 /proc/$H/stat)\" = \"$H\" ]; \
         do i=$((i + 1)); [ $i -gt 500 ] && break; sleep 0.01; done; "
    )
}

/// Shell words that start a process out of the child's group holding the child's standard
/// error (and nothing else), which lets go of it `after` seconds after the file `at` is written.
fn hold_stderr_until(at: &Path, after: &str) -> String {
    format!(
        "setsid sh -c 'until [ -s {at} ]; do sleep 0.01; done; sleep {after}' </dev/null >/dev/null & {}",
        own_session("$!"),
        at = at.display()
    )
}

/// When the helper stopped or continued this process, on [`uptime`]'s clock.
fn uptime_in(file: &Path) -> f64 {
    continued_at(file)
}

/// Vesper's member (answer 4, item 1): this process is stopped just after it reaped the child
/// and killed its group (whose holder of standard output is then gone), while a process out of
/// the group still holds standard error, so no reader can have finished before the stop; that
/// process lets go 0.3 s after the resume. The stop is longer than the collection's allowance:
/// only the caller's own progress is charged, so the output comes back whole with its status.
#[test]
fn an_exited_childs_output_is_collected_after_a_stop_that_begins_after_the_reap() {
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = Dir::new("after-reap");
    let (stopped, cont) = (dir.0.join("stopped"), dir.0.join("cont"));
    let held = mark(44, 0);
    let script = format!(
        "sleep {held} & {}{}printf 'exact stdout'; printf 'exact stderr' >&2; exit 3",
        hold_stderr_until(&cont, "0.3"),
        stop_the_caller_after_the_reap(&stopped, &cont)
    );
    let done = run_bounded(&mut sh(&script), &[], limits(1 << 20));
    let returned = uptime();
    let in_group_left = sleepers(&held);
    end(&held);
    // the case is the one under test: the stop began after the reap and outlasted the allowance
    let (stop, resume) = (uptime_in(&stopped), uptime_in(&cont));
    assert!(
        resume - stop >= GRACE.as_secs_f64(),
        "the stop after the reap did not outlast the allowance: stopped {stop}, continued {resume}"
    );
    let done = done.unwrap_or_else(|e| {
        panic!("an exited child's output was lost to a stop that began after the reap: {e:?}")
    });
    assert_eq!(done.status.code(), Some(3));
    assert_eq!(done.stdout, b"exact stdout");
    assert_eq!(done.stderr, b"exact stderr");
    assert!(
        returned - resume < (GRACE + MARGIN).as_secs_f64(),
        "returned {:.2} s after the resume",
        returned - resume
    );
    assert_eq!(
        in_group_left,
        Vec::<String>::new(),
        "the in-group holder outlived the group kill"
    );
}

/// Vesper's member (answer 4, item 1): a process out of the child's group holds standard error
/// and lets go while this process is stopped after the reap; after the resume the output is
/// collected whole.
#[test]
fn an_escaped_holder_that_lets_go_while_the_caller_is_stopped_is_collected_after_the_resume() {
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = Dir::new("lets-go");
    let (stopped, cont) = (dir.0.join("stopped"), dir.0.join("cont"));
    let script = format!(
        "{}{}printf 'exact stdout'; printf 'exact stderr' >&2; exit 5",
        hold_stderr_until(&stopped, "1"),
        stop_the_caller_after_the_reap(&stopped, &cont)
    );
    let done = run_bounded(&mut sh(&script), &[], limits(1 << 20));
    let (stop, resume) = (uptime_in(&stopped), uptime_in(&cont));
    assert!(
        resume - stop >= GRACE.as_secs_f64(),
        "the stop after the reap did not outlast the allowance: stopped {stop}, continued {resume}"
    );
    let done = done.unwrap_or_else(|e| {
        panic!("output whose holder let go while the caller was stopped was not collected: {e:?}")
    });
    assert_eq!(done.status.code(), Some(5));
    assert_eq!(done.stdout, b"exact stdout");
    assert_eq!(done.stderr, b"exact stderr");
}

/// Vesper's member (answer 4, item 1): a process out of the child's group holds standard error
/// and does not let go. This process is stopped after the reap for longer than the allowance;
/// after the resume the call ends with the collection's own cause and the child's status, within
/// the allowance and a margin, and not at once (the stop did not use it up).
#[test]
fn an_escaped_holder_that_stays_uses_up_only_the_callers_own_progress() {
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = Dir::new("stays");
    let (stopped, cont) = (dir.0.join("stopped"), dir.0.join("cont"));
    let holder = mark(45, 0);
    let script = format!(
        "setsid sh -c 'exec sleep {holder}' </dev/null >/dev/null & {}{}printf 'partial'; exit 3",
        own_session("$!"),
        stop_the_caller_after_the_reap(&stopped, &cont)
    );
    let got = run_bounded(&mut sh(&script), &[], limits(1 << 20));
    let returned = uptime();
    let still_held = sleepers(&holder);
    end(&holder);
    let (stop, resume) = (uptime_in(&stopped), uptime_in(&cont));
    assert!(
        resume - stop >= GRACE.as_secs_f64(),
        "the stop after the reap did not outlast the allowance: stopped {stop}, continued {resume}"
    );
    match &got {
        Err(Stopped::PostExitDrainTimedOut { grace, status }) => {
            assert_eq!(*grace, GRACE);
            assert_eq!(status.code(), Some(3));
        }
        other => panic!("not the post-exit collection's own cause: {other:?}"),
    }
    let after_resume = returned - resume;
    assert!(
        after_resume < (GRACE + MARGIN).as_secs_f64(),
        "an escaped pipe holder held the caller {after_resume:.2} s after the resume"
    );
    // (what the caller used before the stop, and the stop's one charge, are a few polls)
    assert!(
        after_resume + 0.5 >= GRACE.as_secs_f64(),
        "the call ended {after_resume:.2} s after the resume: the stop used up the allowance"
    );
    assert_eq!(
        still_held.len(),
        1,
        "the escaped process did not hold the pipe past the allowance"
    );
}
