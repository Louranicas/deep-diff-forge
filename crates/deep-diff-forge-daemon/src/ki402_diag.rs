//! KI-402's diagnostic (lane TIDY; NOT a merge candidate, and not a test of anything): how the
//! worker of a connection whose client had gone ends, in three arms of [`ROUNDS`] rounds each.
//!
//! - `alone`: the sequence of `stated_limit_l8a_a_disconnect_does_not_cancel_work`, nothing else;
//! - `starter`: the same while another thread of this process starts programs;
//! - `clone`: the same with a `try_clone` of the client's end, made before the shutdown and held
//!   until the round's outcome is read.
//!
//! Before them, `control` ([`CONTROL`] rounds, not one of the three): the client closes only its
//! writing side and keeps its end until the worker ended, which then returns cleanly. It shows that
//! the instrument can tell a clean return from an error.
//!
//! The arms run one after the other in a process of their own (this test binary started again
//! with this member alone), so no other test of the crate shares their descriptor table; the
//! crate's other tests still run beside that process on the machine. Whatever a round ends in is
//! printed, never asserted: every round of every arm is reported. What a program started by the
//! `starter` thread inherited is NOT observed here: the arms are compared, nothing is attributed.
//!
//! Every line starts with `KI402-DIAG ` and is one write on standard error, past the harness's
//! capture, under 512 bytes. After `machine` lines, per arm (and for the control):
//! `begin arm=A planned=N`; `rounds arm=A from=I to=J gap_us=MIN..MAX WHAT` for each run of
//! consecutive rounds with the same WHAT (cut every [`FLUSH`] rounds; the gap is from the return
//! of the client's close to the release of the held request); `count arm=A n=N WHAT` for each
//! distinct WHAT; `close arm=A planned=N run=N stopped=no|time|unjoined starts=N failed_starts=N
//! ms=N | WORKER xN, …`. WHAT is `worker=W started=B client=C before=M after=M running=B
//! in_flight=N admitted=N answering=N read_held=N`; W is `Ok`, `Err(KIND/OS)`, `Panicked` or
//! `NotJoined`. At the end `done arms=3`, and from the outer process `child …`.

use crate::Engine;
use crate::metrics::now;
use crate::serve::{handle_connection, process_line, test_hooks};
use std::collections::{BTreeMap, VecDeque};
use std::io::Write as _;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

/// Rounds of each arm.
const ROUNDS: usize = 2000;
/// Rounds of the instrument's own control.
const CONTROL: usize = 20;
/// A run of equal rounds is printed at least this often, so a killed job keeps what it did.
const FLUSH: usize = 100;
/// How long a round waits for the worker to end (the member's own bound, `test_wait::BOUND`).
const JOIN: Duration = Duration::from_secs(10);
/// An arm ends early, and says so, once this many workers did not end: each leaves a thread, an
/// engine and a socket behind.
const UNJOINED: usize = 10;
/// An arm ends early, and says so, after this long.
const ARM: Duration = Duration::from_secs(300);
/// The outer process stops the arms' process after this long (three arms and room).
const ALL: Duration = Duration::from_secs(1000);
/// Set in the arms' own process.
const INSIDE: &str = "DDF_KI402_DIAG_INSIDE";
const MEMBER: &str = "ki402_diag::ki402_the_ends_of_a_worker_whose_client_had_gone";
const HOLD: &str = "test.hold_disconnect";

#[derive(Clone, Copy, PartialEq)]
enum Arm {
    Control,
    Alone,
    Starter,
    Clone,
}

impl Arm {
    fn name(self) -> &'static str {
        match self {
            Arm::Control => "control",
            Arm::Alone => "alone",
            Arm::Starter => "starter",
            Arm::Clone => "clone",
        }
    }

    fn rounds(self) -> usize {
        match self {
            Arm::Control => CONTROL,
            _ => ROUNDS,
        }
    }
}

fn say(line: &str) {
    let _ = std::io::stderr().write_all(format!("KI402-DIAG {line}\n").as_bytes());
}

fn error(e: &std::io::Error) -> String {
    let os = e
        .raw_os_error()
        .map_or_else(|| "none".to_owned(), |n| n.to_string());
    format!("{:?}/{os}", e.kind())
}

/// The metrics' count of finished requests of the held method.
fn finished(e: &Engine) -> String {
    let said = process_line(r#"{"id":2,"method":"daemon.metrics"}"#, e);
    serde_json::from_str::<serde_json::Value>(&said).map_or_else(
        |_| "unreadable".to_owned(),
        |v| v["result"]["methods"]["(unknown)"]["errors"]["method_not_found"].to_string(),
    )
}

/// What one round came to: its worker's end, the whole WHAT, the gap in microseconds.
struct Round {
    worker: String,
    what: String,
    gap: u128,
}

/// The member's sequence (`stated_limit_l8a_…`, up to its half-close), with each step's failure
/// kept instead of unwrapped.
fn round(arm: Arm) -> Round {
    test_hooks::rearm(HOLD);
    let e = Arc::new(Engine::new());
    let (client, server_end) = match UnixStream::pair() {
        Ok(pair) => pair,
        Err(e) => {
            let worker = format!("NoPair({})", error(&e));
            return Round {
                what: format!("worker={worker}"),
                worker,
                gap: 0,
            };
        }
    };
    let connection = {
        let e = Arc::clone(&e);
        thread::spawn(move || handle_connection(server_end, &e))
    };
    let mut steps = Vec::new();
    if let Err(e) = (&client).write_all(b"{\"id\":1,\"method\":\"test.hold_disconnect\"}\n") {
        steps.push(format!("write:{}", error(&e)));
    }
    let mut started = false;
    for _ in 0..1000 {
        started = e.admission().running() == 1;
        if started {
            break;
        }
        thread::park_timeout(Duration::from_millis(10));
    }
    let kept = (arm == Arm::Clone).then(|| client.try_clone());
    if let Some(Err(e)) = &kept {
        steps.push(format!("clone:{}", error(e)));
    }
    let how = match arm {
        Arm::Control => std::net::Shutdown::Write,
        _ => std::net::Shutdown::Both,
    };
    if let Err(e) = client.shutdown(how) {
        steps.push(format!("shutdown:{}", error(&e)));
    }
    let open = (arm == Arm::Control).then_some(client);
    let closed = now();
    let before = finished(&e);
    let gap = now().duration_since(closed).as_micros();
    test_hooks::release(HOLD);
    for _ in 0..1000 {
        if connection.is_finished() {
            break;
        }
        thread::park_timeout(JOIN / 1000);
    }
    let worker = if connection.is_finished() {
        match connection.join() {
            Ok(Ok(())) => "Ok".to_owned(),
            Ok(Err(e)) => format!("Err({})", error(&e)),
            Err(_) => "Panicked".to_owned(),
        }
    } else {
        "NotJoined".to_owned()
    };
    let what = format!(
        "worker={worker} started={started} client={} before={before} after={} running={} \
         in_flight={} admitted={} answering={} read_held={}",
        if steps.is_empty() {
            "ok".to_owned()
        } else {
            steps.join("+")
        },
        finished(&e),
        e.is_running(),
        e.admission().in_flight(),
        e.admission().running(),
        e.answering().count(),
        e.read_budget().held(),
    );
    drop((kept, open));
    Round { worker, what, gap }
}

/// Start programs that live 20 ms, one after the other as fast as they start and at most 16 at a
/// time, until `stop`; then wait for them. Counts the starts and the failed starts.
#[expect(
    clippy::disallowed_methods,
    reason = "test: the programs the diagnostic's second arm starts, each ends by itself"
)]
fn start_programs(stop: &AtomicBool, starts: &AtomicUsize, failed: &AtomicUsize) {
    let mut alive: VecDeque<Child> = VecDeque::new();
    loop {
        let stopping = stop.load(Ordering::Relaxed);
        alive.retain_mut(|child| matches!(child.try_wait(), Ok(None)));
        if stopping && alive.is_empty() {
            return;
        }
        if stopping || alive.len() >= 16 {
            thread::park_timeout(Duration::from_millis(1));
            continue;
        }
        let mut sleep = Command::new("/bin/sleep");
        sleep
            .arg("0.02")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Ok(child) = sleep.spawn() {
            alive.push_back(child);
            starts.fetch_add(1, Ordering::Relaxed);
        } else {
            failed.fetch_add(1, Ordering::Relaxed);
            thread::park_timeout(Duration::from_millis(1));
        }
    }
}

fn rounds_of(arm: Arm) {
    let (name, planned) = (arm.name(), arm.rounds());
    say(&format!("begin arm={name} planned={planned}"));
    let begun = now();
    let (stop, starts, failed) = (
        AtomicBool::new(false),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
    );
    let mut whats: BTreeMap<String, usize> = BTreeMap::new();
    let mut workers: BTreeMap<String, usize> = BTreeMap::new();
    let (mut run, mut unjoined, mut stopped) = (0, 0, "no");
    thread::scope(|scope| {
        if arm == Arm::Starter {
            scope.spawn(|| start_programs(&stop, &starts, &failed));
            // The rounds begin with programs already being started.
            thread::park_timeout(Duration::from_millis(200));
        }
        // The current run of equal rounds: its first round, what they were, the gaps' bounds.
        let mut same: Option<(usize, String, u128, u128)> = None;
        let print = |same: &Option<(usize, String, u128, u128)>, to: usize| {
            if let Some((from, what, least, most)) = same {
                say(&format!(
                    "rounds arm={name} from={from} to={to} gap_us={least}..{most} {what}"
                ));
            }
        };
        while run < planned {
            if begun.elapsed() > ARM {
                stopped = "time";
                break;
            }
            if unjoined >= UNJOINED {
                stopped = "unjoined";
                break;
            }
            let Round { worker, what, gap } = round(arm);
            run += 1;
            unjoined += usize::from(worker == "NotJoined");
            *workers.entry(worker).or_insert(0) += 1;
            *whats.entry(what.clone()).or_insert(0) += 1;
            same = match same {
                Some((from, was, least, most)) if was == what => {
                    Some((from, was, least.min(gap), most.max(gap)))
                }
                other => {
                    print(&other, run - 1);
                    Some((run, what, gap, gap))
                }
            };
            if run % FLUSH == 0 {
                print(&same, run);
                same = None;
            }
        }
        print(&same, run);
        stop.store(true, Ordering::Relaxed);
    });
    for (what, n) in &whats {
        say(&format!("count arm={name} n={n} {what}"));
    }
    let workers: Vec<String> = workers.iter().map(|(w, n)| format!("{w} x{n}")).collect();
    say(&format!(
        "close arm={name} planned={planned} run={run} stopped={stopped} starts={} failed_starts={} ms={} | {}",
        starts.load(Ordering::Relaxed),
        failed.load(Ordering::Relaxed),
        begun.elapsed().as_millis(),
        workers.join(", ")
    ));
}

/// Which machine this is: what the program knows, and `uname -a`.
#[expect(
    clippy::disallowed_methods,
    reason = "test: the runner's identity for the diagnostic's record"
)]
fn machine() {
    say(&format!(
        "machine os={} arch={} parallelism={} rounds={ROUNDS} join_s={} arm_s={}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        thread::available_parallelism().map_or(0, std::num::NonZero::get),
        JOIN.as_secs(),
        ARM.as_secs()
    ));
    for key in [
        "GITHUB_SHA",
        "GITHUB_RUN_ID",
        "GITHUB_JOB",
        "RUNNER_NAME",
        "ImageOS",
        "ImageVersion",
    ] {
        if let Ok(value) = std::env::var(key) {
            say(&format!("machine {key}={value}"));
        }
    }
    if let Ok(uname) = Command::new("uname").arg("-a").output() {
        let said = String::from_utf8_lossy(&uname.stdout).trim().to_owned();
        say(&format!("machine uname={said:.300}"));
    }
}

/// The diagnostic's one member: in the outer process it starts the arms' process and waits for it
/// under a bound; it fails only when that process did not come to its end, never on an outcome.
#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "test: starts this test binary again for the arms, under a bound"
)]
fn ki402_the_ends_of_a_worker_whose_client_had_gone() {
    if std::env::var_os(INSIDE).is_some() {
        machine();
        for arm in [Arm::Control, Arm::Alone, Arm::Starter, Arm::Clone] {
            rounds_of(arm);
        }
        say("done arms=3");
        return;
    }
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([MEMBER, "--exact", "--nocapture", "--test-threads=1"])
        .env(INSIDE, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let begun = now();
    let ended = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if begun.elapsed() > ALL {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        thread::park_timeout(Duration::from_millis(50));
    };
    say(&format!(
        "child ended={} ms={}",
        ended.map_or_else(|| "stopped at the time bound".to_owned(), |s| s.to_string()),
        begun.elapsed().as_millis()
    ));
    assert!(
        ended.is_some_and(|status| status.success()),
        "the diagnostic's own process did not come to its end: {ended:?}"
    );
}
