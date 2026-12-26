// Review council: Actual CLI process lifecycle with fake providers and tools, plus timeout/owned-child cleanup and zero-work refusals.
// Design/status: docs/REVIEW_COUNCIL.md#cli-controls
// Module index: docs/REVIEW_COUNCIL.md#cratesdeep-diff-forge-clitestscouncilrs
//! Actual CLI/driver lifecycle against deterministic fake providers; no model/API calls.
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives real processes, the environment and wall-clock time"
)]

use deep_diff_forge_review::{Profile, Request};
use deep_diff_forge_testkit::Scratch;
use std::os::unix::fs::PermissionsExt;
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};
struct Fixture {
    root: PathBuf,
    repository: PathBuf,
    run: PathBuf,
    request: PathBuf,
    bin: PathBuf,
    /// Removes `root` when the fixture drops.
    _scratch: Scratch,
}
impl Fixture {
    fn new() -> Self {
        let scratch = Scratch::new("council");
        let root = scratch.path().to_owned();
        let repository = root.join("repo");
        fs::create_dir(&repository).unwrap();
        fs::write(repository.join("x.rs"), "fn b() {}\n").unwrap();
        for args in [
            vec!["init", "-q"],
            vec!["add", "x.rs"],
            vec![
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-qm",
                "fixture",
            ],
        ] {
            assert!(
                Command::new("git")
                    .args(args)
                    .current_dir(&repository)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let analysis = root.join("analysis.json");
        fs::write(
            &analysis,
            include_str!("../../../fixtures/council/analysis.json"),
        )
        .unwrap();
        let decision = root.join("decision.md");
        fs::write(
            &decision,
            "Assess the captured API boundary. Keep dissent and request falsification.\n",
        )
        .unwrap();
        let mut spec = deep_diff_forge_review::cli::example();
        spec.profile = Profile::Roster;
        spec.reviewers.truncate(2);
        spec.repository = repository.display().to_string();
        spec.analysis_file = analysis.display().to_string();
        spec.decision_file = decision.display().to_string();
        spec.timeout_seconds = 2;
        let request = root.join("request.json");
        fs::write(&request, serde_json::to_vec(&spec).unwrap()).unwrap();
        let bin = root.join("fake-bin");
        fs::create_dir(&bin).unwrap();
        for (name, script) in [("codex", FAKE), ("claude", FAKE), ("podman", FAKE_RUNTIME)] {
            let p = bin.join(name);
            fs::write(&p, script).unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let run = root.join("run");
        Self {
            root,
            repository,
            run,
            request,
            bin,
            _scratch: scratch,
        }
    }
    /// A fixture for a member whose council starts programs (KI-454, lane MACX). On Linux the
    /// fixture. Off Linux it calls `prepare` of the fixture's request, the call such a member makes
    /// first or before its own, requires the council's refusal ([`refusal_mismatches`], and no run
    /// directory made), records a mismatch for the report when the fixture drops, and gives `None`:
    /// the member ends there.
    fn started() -> Option<Self> {
        let f = Self::new();
        if deep_diff_forge_testkit::COUNCIL_STARTS_PROGRAMS {
            return Some(f);
        }
        f.refuses_prepare();
        None
    }
    /// [`Fixture::started`]'s check off Linux.
    fn refuses_prepare(&self) {
        let out = self.call(
            &[
                "prepare",
                self.request.to_str().unwrap(),
                self.run.to_str().unwrap(),
            ],
            "normal",
        );
        let mut wrong = refusal_mismatches(self, &out, &[]);
        if fs::symlink_metadata(&self.run).is_ok() {
            wrong.push("a run directory was made".to_owned());
        }
        record_off_linux(&wrong, &out, "prepare");
    }
    /// The controller process. Providers still see `DDF_FAKE_MODE`; sandboxed gates never do.
    fn command(&self, args: &[&str], mode: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"));
        command
            .arg("council")
            .args(args)
            .env("DDF_FAKE_MODE", mode)
            // Providers get an allow-listed environment only; the fake's mode is named by the
            // operator's list, as any further variable a provider needs is (KI-022).
            .env("DDF_COUNCIL_PROVIDER_ENV", "DDF_FAKE_MODE")
            .env("CARGO_TARGET_DIR", self.root.join("normal-target"))
            .env("DDF_COUNCIL_PODMAN", self.bin.join("podman"))
            .env("DDF_COUNCIL_GATE_IMAGE", "fake-gate")
            .env(
                "PATH",
                format!("{}:{}", self.bin.display(), std::env::var("PATH").unwrap()),
            );
        command
    }
    fn call(&self, args: &[&str], mode: &str) -> Output {
        self.command(args, mode).output().unwrap()
    }
    /// Give each job 60 s instead of the fixture's 2 s, before `prepare`. For a case whose own work
    /// (the exemption oracle's dozen builds, about 0.7 s alone; 100,001 directories) passes 2 s on
    /// a loaded runner: its refusal must come from the control under test, not the clock (main CI
    /// failed so on 2026-10-26; 64 parallel copies reproduce it). Two jobs stay inside the 150 s
    /// watchdog of `gate_with`.
    fn long_budget(&self) {
        let mut spec: serde_json::Value =
            serde_json::from_slice(&fs::read(&self.request).unwrap()).unwrap();
        spec["timeout_seconds"] = 60.into();
        fs::write(&self.request, serde_json::to_vec(&spec).unwrap()).unwrap();
    }
    /// Install the fake `cargo` with its mode baked in: the sandbox has no ambient environment.
    fn install_gate(&self, mode: &str) {
        for name in [
            "cargo",
            "ddf-cargo-mutants-noexclude",
            "ddf-cargo-mutants-strict",
        ] {
            let tool = self.bin.join(name);
            fs::write(&tool, FAKE_GATE.replace("@MODE@", mode)).unwrap();
            fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).unwrap();
        }
        if mode == "vendor_dirs" {
            // Built here, untimed; the gate renames it into its output (same filesystem).
            let crate_dir = self.root.join("vendor-dirs-crate");
            fs::create_dir(&crate_dir).unwrap();
            fs::write(crate_dir.join("lib.rs"), "pub fn f() {}\n").unwrap();
            for i in 0..100_001 {
                fs::create_dir(crate_dir.join(i.to_string())).unwrap();
            }
        }
    }
    fn gate(&self, gate: &str) -> Output {
        self.gate_with(gate, "normal")
    }
    /// A gate run under a planted runtime fault; a controller that hangs fails the test, never blocks it.
    fn gate_with(&self, gate: &str, runtime: &str) -> Output {
        let mut child = self
            .command(
                &["gate", self.run.to_str().unwrap(), gate, "--execute"],
                "normal",
            )
            .env("DDF_FAKE_RUNTIME", runtime)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let start = Instant::now();
        while child.try_wait().unwrap().is_none() {
            if start.elapsed() > Duration::from_secs(150) {
                let _ = child.kill();
                panic!("controller hung on {gate} under {runtime}");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        child.wait_with_output().unwrap()
    }
    /// Every `rm` / `container exists` the fake runtime answered.
    fn control_log(&self) -> Vec<Vec<String>> {
        fs::read_to_string(self.bin.join("runtime-control.log"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
    /// Commit an extra file into the fixture repository, outside the analysed candidate.
    fn commit(&self, path: &str, contents: &str) {
        let file = self.repository.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, contents).unwrap();
        for args in [
            vec!["add", path],
            vec![
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-qm",
                "extra file",
            ],
        ] {
            assert!(
                Command::new("git")
                    .args(args)
                    .current_dir(&self.repository)
                    .status()
                    .unwrap()
                    .success()
            );
        }
    }
    /// Every runtime invocation the fake recorded for one job's `/work` mount.
    fn runtime_argv(&self, job: &str) -> Vec<Vec<String>> {
        fs::read_to_string(
            self.run
                .join("jobs")
                .join(job)
                .join("work/runtime-argv.json"),
        )
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
    }
    fn prepare(&self) {
        let result = self.call(
            &[
                "prepare",
                self.request.to_str().unwrap(),
                self.run.to_str().unwrap(),
            ],
            "normal",
        );
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    fn review(&self, id: &str, round: &str, mode: &str) -> Output {
        self.call(
            &["review", self.run.to_str().unwrap(), id, round, "--execute"],
            mode,
        )
    }
    fn status(&self) -> Output {
        self.call(&["status", self.run.to_str().unwrap()], "normal")
    }
}

/// KI-454 (lane MACX): off Linux every council command that may start a program, `gate`
/// included, refuses with this one line on standard error, exit 4, before any program starts
/// (`CHILD_PROGRAMS_REFUSAL` in the review crate's `lib.rs`). Before lane MACX a gate there asked
/// the runtime `image inspect` and was then refused by KI-342's sentence (`judge_platform` in
/// `sandbox.rs`), which the CLI no longer reaches.
const OFF_LINUX_REFUSAL: &str = deep_diff_forge_testkit::COUNCIL_OFF_LINUX_LINE;

thread_local! {
    /// Each member's mismatch with the refusal off Linux, reported whole at the end of the test
    /// (see [`Fixture`]'s `Drop`), so one run shows every member.
    static OFF_LINUX_MISMATCHES: std::cell::RefCell<Vec<String>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// While a [`Members`] guard is held, dropping a fixture does not report: a test with a fixture
    /// per member reports once, after its last member.
    static MEMBERS_HELD: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Report the members that did not end in the council's refusal off Linux. Never on Linux, where
/// none is recorded.
fn report_off_linux_mismatches() {
    let mismatches = OFF_LINUX_MISMATCHES.take();
    assert!(
        mismatches.is_empty() || std::thread::panicking(),
        "{} member(s) did not end in the council's refusal off Linux (KI-454):\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if MEMBERS_HELD.get() == 0 {
            report_off_linux_mismatches();
        }
    }
}

/// Held by a test with a fixture per member: its members off Linux are reported together when it
/// drops.
struct Members;
fn members() -> Members {
    MEMBERS_HELD.set(MEMBERS_HELD.get() + 1);
    Members
}
impl Drop for Members {
    fn drop(&mut self) {
        MEMBERS_HELD.set(MEMBERS_HELD.get() - 1);
        report_off_linux_mismatches();
    }
}

/// The stand-in runtime's call log so far (each call's first two words, one JSON line each); an
/// absent log is no call yet.
fn runtime_calls(f: &Fixture) -> std::io::Result<Vec<String>> {
    match fs::read_to_string(f.bin.join("runtime-calls.log")) {
        Ok(log) => Ok(log.lines().map(str::to_owned).collect()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// The calls logged before a gate call, for [`gate_ran`]'s comparison (lane MAC2, ruling 2 row 4).
fn calls_before(f: &Fixture) -> Vec<String> {
    runtime_calls(f).unwrap_or_else(|error| panic!("the runtime's call log: {:?}", error.kind()))
}

/// What the council's refusal off Linux (KI-454, lane MACX) requires of one council call (each
/// piece of evidence read: an unreadable one is a mismatch, never an empty one; lane MAC2, ruling
/// 2 row 4): exit 4, a standard error that is exactly the line and nothing on standard output
/// (`council_off_linux_mismatches` of the testkit); where the run directory exists, a jobs
/// directory that can be read, every entry of it too, with no gate or sandbox job; since `before`
/// (the runtime's call log before the call) no call of the runtime; and no record of a provider
/// stand-in (its environment or descriptors). Returns the mismatches.
fn refusal_mismatches(f: &Fixture, out: &Output, before: &[String]) -> Vec<String> {
    let mut wrong = deep_diff_forge_testkit::council_off_linux_mismatches(
        out.status.code(),
        &out.stdout,
        &out.stderr,
    );
    let run = match fs::symlink_metadata(&f.run) {
        Ok(_) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => {
            wrong.push(format!(
                "the run directory could not be looked at: {:?}",
                error.kind()
            ));
            false
        }
    };
    if run {
        match fs::read_dir(f.run.join("jobs")) {
            Err(error) => wrong.push(format!(
                "the jobs directory could not be read: {:?}",
                error.kind()
            )),
            Ok(entries) => {
                for entry in entries {
                    match entry {
                        Err(error) => wrong.push(format!(
                            "an entry of the jobs directory could not be read: {:?}",
                            error.kind()
                        )),
                        Ok(entry) => {
                            let name = entry.file_name().to_string_lossy().into_owned();
                            if name.starts_with("gate-") || name.starts_with("sandbox-") {
                                wrong.push(format!("a job was made: {name}"));
                            }
                        }
                    }
                }
            }
        }
    }
    match runtime_calls(f) {
        Err(error) => wrong.push(format!(
            "the runtime's call log could not be read: {:?}",
            error.kind()
        )),
        Ok(calls) => {
            if calls.len() < before.len() || calls[..before.len()] != *before {
                wrong.push("the runtime's call log changed before this call".to_owned());
            } else if calls.len() > before.len() {
                wrong.push(format!(
                    "the runtime was asked {:?}, expected nothing",
                    &calls[before.len()..]
                ));
            }
        }
    }
    for record in PROVIDER_RECORDS {
        match fs::symlink_metadata(f.bin.join(record)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => wrong.push(format!(
                "a provider record could not be looked at: {record}: {:?}",
                error.kind()
            )),
            Ok(_) => wrong.push(format!("a provider stand-in ran: {record}")),
        }
    }
    wrong
}

/// What the stand-in providers write when they run (`FAKE`): the environment of a review, the
/// descriptors of a review and of a `--version` run.
const PROVIDER_RECORDS: [&str; 6] = [
    "env-codex.json",
    "env-claude.json",
    "fds-codex.json",
    "fds-claude.json",
    "fds-codex-version.json",
    "fds-claude-version.json",
];

/// Record `wrong`, the mismatches of one call's `out` with the council's refusal off Linux, for the
/// report at the end of the test (`member` names the call).
fn record_off_linux(wrong: &[String], out: &Output, member: &str) {
    if !wrong.is_empty() {
        OFF_LINUX_MISMATCHES.with_borrow_mut(|list| {
            list.push(format!(
                "{} / {member}: {}; stderr: {}",
                std::thread::current().name().unwrap_or("?"),
                wrong.join("; "),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        });
    }
}

/// A gate member's output. On Linux: true, and the member goes on to its own expectations,
/// unchanged. Off Linux the platform's true expectation is the council's refusal
/// ([`refusal_mismatches`], `before` the runtime's call log before the call): KI-342's from lane
/// MAC2, KI-454's since lane MACX; a mismatch is recorded for the report at the end of the test,
/// and false ends the member there. (Since lane MACX a member that needs a prepared run ends off
/// Linux at [`Fixture::started`], before its gate call.)
fn gate_ran(f: &Fixture, out: &Output, before: &[String], member: &str) -> bool {
    if deep_diff_forge_testkit::COUNCIL_STARTS_PROGRAMS {
        return true;
    }
    record_off_linux(&refusal_mismatches(f, out, before), out, member);
    false
}

/// A gate member: `ran!(&f, f.gate("tests"), "member", return)` is the gate's output on Linux;
/// off Linux it checks the council's refusal ([`gate_ran`], against the runtime's call log read
/// before the gate call) and ends the member with the given words (`return`, `continue`, or
/// `break 'label`).
macro_rules! ran {
    ($f:expr, $out:expr, $member:expr, $($end:tt)+) => {{
        let before = calls_before($f);
        let out = $out;
        if !gate_ran($f, &out, &before, $member) {
            $($end)+;
        }
        out
    }};
}

/// Lane MAC2 (ruling 2, row 4), with lane MACX's evidence (KI-454): the check of the council's
/// refusal off Linux fails without its evidence, on every system (it is used off Linux only).
/// Control: exit 4, the one line on standard error, nothing on standard output, a readable empty
/// jobs directory, a runtime call log unchanged since `before` (and none at all), no provider
/// record: no mismatch. Each member takes one piece away or changes it and must be named by its
/// own words.
#[test]
fn the_refusal_check_needs_its_evidence() {
    use std::os::unix::process::ExitStatusExt as _;
    let f = Fixture::new();
    let jobs = f.run.join("jobs");
    let log = f.bin.join("runtime-calls.log");
    let inspect = "[\"image\", \"inspect\"]";
    let out = |code: i32, stdout: &str, stderr: &str| Output {
        status: std::process::ExitStatus::from_raw(code << 8),
        stdout: stdout.as_bytes().to_vec(),
        stderr: stderr.as_bytes().to_vec(),
    };
    let line = format!("{OFF_LINUX_REFUSAL}\n");
    let refused = |code: i32, stderr: &str| out(code, "", stderr);
    fs::create_dir_all(&jobs).unwrap();
    assert_eq!(
        refusal_mismatches(&f, &refused(4, &line), &[]),
        Vec::<String>::new(),
        "(control, no call log)"
    );
    fs::write(&log, format!("{inspect}\n")).unwrap();
    let before = vec![inspect.to_owned()];
    assert_eq!(
        refusal_mismatches(&f, &refused(4, &line), &before),
        Vec::<String>::new(),
        "(control, a call before)"
    );
    let words = |out: &Output, before: &[String]| refusal_mismatches(&f, out, before).join("; ");
    assert!(words(&refused(0, &line), &before).contains("expected Some(4)"));
    let appended = format!("{OFF_LINUX_REFUSAL} and more\n");
    assert!(words(&refused(4, &appended), &before).contains("not the one line"));
    let two = format!("note: something\n{OFF_LINUX_REFUSAL}\n");
    assert!(words(&refused(4, &two), &before).contains("not the one line"));
    assert!(words(&out(4, "{}", &line), &before).contains("standard output is not empty"));
    assert!(words(&refused(4, &line), &[]).contains("the runtime was asked"));
    let other = vec!["[\"rm\", \"--force\"]".to_owned()];
    assert!(words(&refused(4, &line), &other).contains("changed before this call"));
    fs::remove_file(&log).unwrap();
    fs::create_dir(&log).unwrap();
    assert!(words(&refused(4, &line), &[]).contains("call log could not be read"));
    fs::remove_dir(&log).unwrap();
    fs::write(f.bin.join("fds-codex-version.json"), "{}").unwrap();
    assert!(
        words(&refused(4, &line), &[]).contains("a provider stand-in ran: fds-codex-version.json")
    );
    fs::remove_file(f.bin.join("fds-codex-version.json")).unwrap();
    fs::create_dir(jobs.join("gate-tests")).unwrap();
    assert!(words(&refused(4, &line), &[]).contains("a job was made: gate-tests"));
    fs::remove_dir(jobs.join("gate-tests")).unwrap();
    fs::remove_dir(&jobs).unwrap();
    assert!(words(&refused(4, &line), &[]).contains("jobs directory could not be read"));
    fs::remove_dir(&f.run).unwrap();
    assert_eq!(
        refusal_mismatches(&f, &refused(4, &line), &[]),
        Vec::<String>::new(),
        "(control, no run directory)"
    );
}

/// The stand-in provider. It records the descriptors it holds: from `/proc/self/fd` (Linux), or,
/// where that is absent (macOS, lane MAC2), from `/dev/fd`, whose entries there are not links, so
/// each is shown as `open` when it is still open after the listing closed its own, else null.
const FAKE: &str = r"#!/usr/bin/python3
import sys,json,os,time
here=os.path.dirname(os.path.abspath(sys.argv[0]))
def fds(tag):
    if os.path.isdir('/proc/self/fd'):
        seen={}
        for fd in os.listdir('/proc/self/fd'):
            try:seen[fd]=os.readlink('/proc/self/fd/'+fd)
            except OSError:seen[fd]=None
    elif os.path.isdir('/dev/fd'):
        seen={}
        for fd in os.listdir('/dev/fd'):
            try:os.fstat(int(fd));seen[fd]='open'
            except OSError:seen[fd]=None
    else:return
    try:nine=os.read(9,64).decode()
    except OSError as e:nine='errno %d'%e.errno
    with open(os.path.join(here,'fds-'+os.path.basename(sys.argv[0])+tag+'.json'),'w') as f:json.dump({'fds':seen,'fd9':nine,'marker':os.environ.get('DDF_RESTARTED_BY','unset')},f)
fds('-version' if sys.argv[1:]==['--version'] else '')
if sys.argv[1:]==['--version']:print('fake-provider 9.9.9');sys.exit(0)
with open(os.path.join(here,'env-'+os.path.basename(sys.argv[0])+'.json'),'w') as seen:json.dump(dict(os.environ),seen)
if os.environ.get('DDF_FAKE_MODE')=='exit':sys.exit(3)
prompt=sys.stdin.read()
parts=prompt.splitlines()[0].split()
reviewer=parts[3];run=parts[6].rstrip('.');phase=parts[8].rstrip('.')
mode=os.environ.get('DDF_FAKE_MODE','normal')
if mode=='timeout':
    import subprocess
    child=subprocess.Popen(['/bin/sleep','30'])
    print(json.dumps({'owned_child':child.pid}),flush=True)
    time.sleep(30)
if mode=='output_limit':
    sys.stdout.write('x'*(10*1024*1024));sys.stdout.flush();time.sleep(30)
if mode=='malformed': print('not JSON');sys.exit(0)
report={'run_id':run,'reviewer_id':reviewer,'round':phase,'verdict':'no_blockers','summary':'REVIEW_SUMMARY::'+reviewer+'::'+phase,'findings':[],'responses':[]}
if mode=='stale': report['run_id']='unrelated'
if phase=='independent' and 'REVIEW_SUMMARY::' in prompt: sys.exit(9)
if os.path.basename(sys.argv[0])=='codex':
    path=sys.argv[sys.argv.index('--output-last-message')+1]
    with open(path,'w') as file:json.dump(report,file)
    print(json.dumps(report))
else:
    print(json.dumps({'is_error':mode=='denied','structured_output':None if mode=='denied' else report}))
";
#[test]
fn two_providers_are_blind_then_cross_review_and_quality_remains_required() {
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    assert_eq!(
        f.review("correctness-codex", "challenge", "normal")
            .status
            .code(),
        Some(4)
    );
    for round in ["independent", "challenge"] {
        for id in ["correctness-codex", "security-claude"] {
            let r = f.review(id, round, "normal");
            assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        }
    }
    let status = f.status();
    assert_eq!(status.status.code(), Some(7));
    let result: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(result["reports_received"], 4);
    assert_eq!(result["state"], "hold");
    let prompt = fs::read_to_string(
        f.run
            .join("jobs/review-correctness-codex-challenge/stdin.txt"),
    )
    .unwrap();
    assert!(prompt.contains("REVIEW_SUMMARY::security-claude::independent"));
    assert_eq!(
        f.review("correctness-codex", "independent", "normal")
            .status
            .code(),
        Some(4)
    );
    let argv: serde_json::Value = serde_json::from_slice(
        &fs::read(
            f.run
                .join("jobs/review-correctness-codex-independent/execution.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let argv = argv["argv"].as_array().unwrap();
    for expected in ["read-only", "hooks", "model_reasoning_effort=\"high\""] {
        assert!(argv.iter().any(|v| v == expected), "missing {expected}");
    }
    assert_eq!(
        fs::metadata(&f.run).unwrap().permissions().mode() & 0o777,
        0o700
    );
}
#[test]
fn exit_zero_with_malformed_stale_or_error_output_never_qualifies() {
    for (reviewer, mode) in [
        ("correctness-codex", "malformed"),
        ("correctness-codex", "stale"),
        ("security-claude", "denied"),
    ] {
        let Some(f) = Fixture::started() else { return };
        f.prepare();
        let r = f.review(reviewer, "independent", mode);
        assert_eq!(r.status.code(), Some(7));
        let receipt: serde_json::Value = serde_json::from_slice(&r.stdout).unwrap();
        assert_eq!(receipt["outcome"], "failed");
        assert_eq!(f.status().status.code(), Some(7));
    }
}
#[test]
fn changed_candidate_manifest_or_accepted_report_cannot_reuse_results() {
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    assert!(
        f.review("correctness-codex", "independent", "normal")
            .status
            .success()
    );
    let path = f.run.join("reports/correctness-codex-independent.json");
    let mut report: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    report["summary"] = "tampered".into();
    fs::write(&path, serde_json::to_vec(&report).unwrap()).unwrap();
    assert_eq!(f.status().status.code(), Some(4));
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    fs::write(f.repository.join("x.rs"), "fn changed() {}\n").unwrap();
    assert_eq!(f.status().status.code(), Some(7));
    assert_eq!(
        f.review("correctness-codex", "independent", "normal")
            .status
            .code(),
        Some(4)
    );
    let Some(f) = Fixture::started() else { return };
    fs::write(f.repository.join("x.rs"), "fn unrelated() {}\n").unwrap();
    assert_eq!(
        f.call(
            &[
                "prepare",
                f.request.to_str().unwrap(),
                f.run.to_str().unwrap()
            ],
            "normal"
        )
        .status
        .code(),
        Some(4)
    );
}
#[test]
fn timeouts_are_recorded_and_unexecuted_requests_are_refused() {
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    assert_eq!(
        f.call(
            &[
                "review",
                f.run.to_str().unwrap(),
                "correctness-codex",
                "independent"
            ],
            "normal"
        )
        .status
        .code(),
        Some(4)
    );
    let r = f.review("correctness-codex", "independent", "timeout");
    assert_eq!(r.status.code(), Some(7));
    let receipt: serde_json::Value = serde_json::from_slice(&r.stdout).unwrap();
    assert_eq!(receipt["outcome"], "timed_out");
    assert!(!f.run.join("controller.lock").exists());
    #[cfg(target_os = "linux")]
    {
        let line = fs::read_to_string(
            f.run
                .join("jobs/review-correctness-codex-independent/stdout.log"),
        )
        .unwrap();
        let pid = serde_json::from_str::<serde_json::Value>(&line).unwrap()["owned_child"]
            .as_u64()
            .unwrap();
        if let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) {
            assert_eq!(stat.split_whitespace().nth(2), Some("Z"));
        }
    }
}
#[test]
fn subtree_and_symlink_source_capture_are_refused() {
    let Some(f) = Fixture::started() else { return };
    let mut request: Request = serde_json::from_slice(&fs::read(&f.request).unwrap()).unwrap();
    let sub = f.repository.join("sub");
    fs::create_dir(&sub).unwrap();
    request.repository = sub.display().to_string();
    fs::write(&f.request, serde_json::to_vec(&request).unwrap()).unwrap();
    assert_eq!(
        f.call(
            &[
                "prepare",
                f.request.to_str().unwrap(),
                f.run.to_str().unwrap()
            ],
            "normal"
        )
        .status
        .code(),
        Some(4)
    );
    let Some(f) = Fixture::started() else { return };
    fs::remove_file(f.repository.join("x.rs")).unwrap();
    std::os::unix::fs::symlink(f.root.join("decision.md"), f.repository.join("x.rs")).unwrap();
    assert_eq!(
        f.call(
            &[
                "prepare",
                f.request.to_str().unwrap(),
                f.run.to_str().unwrap()
            ],
            "normal"
        )
        .status
        .code(),
        Some(4)
    );
}

#[test]
fn oversized_transcripts_fail_with_explicit_incomplete_diagnostics() {
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    let output = f.review("correctness-codex", "independent", "output_limit");
    assert_eq!(output.status.code(), Some(7));
    let receipt: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(receipt["outcome"], "output_limit");
    let job = f.run.join("jobs/review-correctness-codex-independent");
    let diagnostic: serde_json::Value =
        serde_json::from_slice(&fs::read(job.join("transcript-limit.json")).unwrap()).unwrap();
    assert_eq!(diagnostic["transcript_complete"], false);
    assert!(fs::metadata(job.join("stdout.log")).unwrap().len() <= 8 * 1024 * 1024);
}

/// Fake rootless runtime: answers `image inspect` with [`FAKE_IMAGE_ID`] and `rm`/`container exists`
/// (logging both to `fake-bin/runtime-control.log`), and for `run` maps `/work`, `/src`, `/cargo-home`
/// and `/vendor` to their `--volume` host paths, then runs the gate argv with ONLY the `--env` values
/// plus a PATH to the fake tools (no inherited environment), propagating the exit code. Each `run` argv
/// is appended as one JSON line to `<work>/runtime-argv.json`. `DDF_FAKE_RUNTIME` (inherited from the
/// controller, never passed into the gate) plants runtime faults: `hang_inspect`, `bad_id`,
/// `orphan_inspect` (answers, then leaves a descendant holding the output pipe), `linger`
/// (the container never goes away) and `hang_exists`; `mode:job` limits a removal fault to containers
/// whose name contains `job`. A name listed in `fake-bin/occupied-names` is
/// refused as in use, like a container another invocation still holds. `info` answers rootless
/// (`rootful`: not), the rootless probe container reports the caller's uid (`root_probe`: 0) and
/// maps it to id 0 of Podman's namespace (`stand_in_map`: its uid map is `0 5000 1`), shows the
/// mounts Podman 6.2.1 makes (`extra_mount`: and a bind at `/ddf-cn-hostile`; `device`: and
/// `/dev/fuse`; `host_shm`: its `/dev/shm` on a device of the caller's own mount table, the only
/// mode that reads `/proc/self/mountinfo`), and `other_image` resolves the tag to another image ID.
/// The first two words of every call go to `fake-bin/runtime-calls.log` (one JSON line each).
const FAKE_RUNTIME: &str = r"#!/usr/bin/python3
import json,os,re,shutil,subprocess,sys,time
args=sys.argv[1:]
here=os.path.dirname(os.path.abspath(__file__))
mode,_,only=os.environ.get('DDF_FAKE_RUNTIME','normal').partition(':')
image_id='0123456789abcdef'*4
def control():
    with open(os.path.join(here,'runtime-control.log'),'a') as log:log.write(json.dumps(args)+'\n')
with open(os.path.join(here,'runtime-env.log'),'a') as seen:seen.write(' '.join(sorted(os.environ))+'\n')
with open(os.path.join(here,'runtime-calls.log'),'a') as calls:calls.write(json.dumps(args[:2])+'\n')
if args[:2]==['image','inspect']:
    if mode=='hang_inspect':time.sleep(120)
    if args[-1]!='fake-gate':sys.exit(125)
    if mode=='orphan_inspect':
        pidfile=os.path.join(here,'orphan.pid')
        if os.fork()==0:
            # A descendant that keeps the output pipe open after the runtime itself exits.
            with open(pidfile+'.tmp','w') as out:out.write(str(os.getpid()))
            os.rename(pidfile+'.tmp',pidfile)
            time.sleep(120);os._exit(0)
        # Exit only once the descendant is recorded, so the controller cannot kill it first.
        while not os.path.exists(pidfile):time.sleep(0.01)
    shown='fedcba9876543210'*4 if mode=='other_image' else image_id
    declared='not json' if mode=='bad_env_json' else json.dumps(['PATH=/usr/bin:/bin','LANG=C.UTF-8'])
    print('not-an-image-id' if mode=='bad_id' else 'sha256:'+shown+' '+declared);sys.exit(0)
if args[:1]==['info']:
    maps=json.dumps({'uidmap':[{'container_id':0,'host_id':os.geteuid(),'size':1}],'gidmap':[{'container_id':0,'host_id':os.getegid(),'size':1}]})
    print(('false ' if mode=='rootful' else 'true ')+maps);sys.exit(0)
if args[:1]==['rm']:control();sys.exit(0)
if args[:2]==['container','exists']:
    control()
    if only not in args[-1]:sys.exit(1)
    if mode=='hang_exists':time.sleep(120)
    sys.exit(0 if mode=='linger' else 1)
assert args[0]=='run',args
if any(a.startswith('--name=') and '-rootless-probe-' in a for a in args):
    if mode=='probe_fail':sys.exit(125)
    uid=0 if mode=='root_probe' else os.geteuid();gid=os.getegid()
    own='0 5000 1' if mode=='stand_in_map' else '0 1 %d\n%d 0 1'%(uid,uid)
    MOUNTS=[('/run/secrets','tmpfs','/c/userdata/run/secrets'),('/etc/hostname','tmpfs','/c/userdata/hostname'),('/etc/hosts','tmpfs','/c/userdata/hosts'),('/dev/shm','tmpfs','/'),('/etc/passwd','btrfs','/c/userdata/passwd'),('/etc/group','btrfs','/c/userdata/group'),('/run/.containerenv','tmpfs','/c/userdata/.containerenv'),('/dev/null','devtmpfs','/null'),('/dev/zero','devtmpfs','/zero'),('/dev/full','devtmpfs','/full'),('/dev/tty','devtmpfs','/tty'),('/dev/random','devtmpfs','/random'),('/dev/urandom','devtmpfs','/urandom'),('/','overlay','/'),('/run','tmpfs','/'),('/tmp','tmpfs','/'),('/proc','proc','/'),('/dev','tmpfs','/'),('/sys','sysfs','/'),('/var/tmp','tmpfs','/'),('/dev/pts','devpts','/'),('/dev/mqueue','mqueue','/'),('/sys/fs/cgroup','cgroup2','/'),('/proc/acpi','tmpfs','/'),('/proc/scsi','tmpfs','/'),('/proc/kcore','devtmpfs','/null'),('/proc/keys','devtmpfs','/null'),('/proc/latency_stats','devtmpfs','/null'),('/sys/devices/virtual/powercap','tmpfs','/'),('/proc/timer_list','devtmpfs','/null'),('/sys/firmware','tmpfs','/'),('/sys/fs/selinux','tmpfs','/'),('/proc/interrupts','devtmpfs','/null'),('/proc/asound','proc','/asound'),('/proc/bus','proc','/bus'),('/proc/fs','proc','/fs'),('/proc/irq','proc','/irq'),('/proc/sys','proc','/sys'),('/proc/sysrq-trigger','proc','/sysrq-trigger')]
    if mode=='extra_mount':MOUNTS.append(('/ddf-cn-hostile','ext4','/x'))
    if mode=='device':MOUNTS.append(('/dev/fuse','devtmpfs','/fuse'))
    host=open('/proc/self/mountinfo').read().split()[2] if mode=='host_shm' else None
    dev=lambda i,p:host if mode=='host_shm' and p=='/dev/shm' else '0:%d'%(90000+i)
    src=lambda p,k:'shm' if p=='/dev/shm' else k
    mi='\n'.join('%d 1 %s %s %s ro - %s %s rw'%(i,dev(i,p),r,p,k,src(p,k)) for i,(p,k,r) in enumerate(MOUNTS))
    print('==> /proc/self/status <==\nUid:\t%d\t%d\t%d\t%d\nGid:\t%d\t%d\t%d\t%d\n\n==> /proc/self/uid_map <==\n%s\n\n==> /proc/self/gid_map <==\n0 1 %d\n%d 0 1\n\n==> /proc/self/mountinfo <==\n%s'%(uid,uid,uid,uid,gid,gid,gid,gid,own,gid,gid,mi));sys.exit(0)
mounts={};env={};workdir=None;name=None;i=1
while args[i].startswith('--'):
    flag,_,value=args[i].partition('=')
    if flag=='--volume':
        host,target,_=value.split(':');mounts[target]=host
    elif flag=='--env':
        key,_,val=value.partition('=');env[key]=val
    elif flag=='--workdir':workdir=value
    elif flag=='--name':name=value
    i+=1
image=args[i];inner=args[i+1:]
assert image==image_id,image
occupied=os.path.join(here,'occupied-names')
if os.path.exists(occupied) and name in open(occupied).read().split():
    print('container name in use: '+name,file=sys.stderr);sys.exit(125)
with open(os.path.join(mounts['/work'],'runtime-argv.json'),'a') as log:log.write(json.dumps(sys.argv)+'\n')
def host(text):
    return re.sub(r'(^|=)(/work|/vendor|/src|/cargo-home)(?=/|$)',lambda m:m.group(1)+mounts[m.group(2)],text)
env={key:host(val) for key,val in env.items()}
env['PATH']=here+':/usr/bin:/bin'
exe=shutil.which(inner[0],path=env['PATH'])
sys.exit(subprocess.run([exe]+[host(a) for a in inner[1:]],cwd=host(workdir),env=env).returncode)
";
/// The image ID the fake runtime resolves `fake-gate` to; gates must launch this, never the tag.
const FAKE_IMAGE_ID: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
/// Fake `cargo` inside the fake sandbox. Modes plant what a hostile candidate (or its tools) could
/// leave in the job's writable `/work`: `vendor_symlink`, `vendor_root_symlink`, `vendor_fifo` and
/// `vendor_dirs` (more empty directories than the seal's entry budget, built by `install_gate`
/// before the job's clock starts and renamed in) in the vendoring output;
/// `fifo` and `symlinked_dir` at the mutation witness. For the exemption oracle (installed again
/// as `ddf-cargo-mutants-noexclude` and `ddf-cargo-mutants-strict`): `exempt`/`exempt_txt` hide
/// `hidden` with something other than the allow-list; the rest hide it with `#[cfg(test)]`, and
/// `hidden_test` keeps it out of non-test units, `shadowed` compiles it in (a build script setting
/// `cfg(test)`), `restores` puts the neutralised file back during the build,
/// `release_ships` only in release, `neutral_fails`/`harness_fails` stop the non-test unit or
/// only the harness building when it is neutralised, `mir_blind` emits MIR no change can alter,
/// and `unreproducible` differs on every build. `path_dep_ships` compiles it into a path
/// dependency outside the workspace, `build_script_cfg` reports a build script setting `cfg(test)`,
/// `incremental_history` changes unchanged code's MIR after an edit unless the incremental
/// directory was removed, and `drifts` does so whatever the oracle removes; `drift_on_pass` moves
/// only unmodified builds after an edit, so the neutralised ones look unchanged.
/// `foreign_reads_tree` has a registry unit whose dep-info names a file of the tree;
/// `reads_elsewhere`, `vanished` and `no_dep_info` give the package's own unit a dep-info naming a
/// file outside the tree, a file that is gone, or none at all; `empty_dep_info` a rule with no
/// input, `planted_dep_info` a `.d` naming another output, and `missing_generated` a registry
/// unit whose generated `OUT_DIR` input is gone.
const FAKE_GATE: &str = r"#!/usr/bin/python3
import json,os,pathlib,sys
mode='@MODE@'
if '--list' in sys.argv:
    # Exemption oracle listings over `ORACLE_LIB`: `shipped` (lines 1-3) is always mutated; the
    # no-exclusion build also names `hidden` (lines 4-6, or 1-3 of the `.txt` module); the strict
    # build names it too when something other than `#[cfg(test)]`/`#[test]` hid it (`exempt*`).
    def fn(name,first,file='src/lib.rs'):
        span={'start':{'line':first,'column':1},'end':{'line':first+2,'column':2}}
        body={'start':{'line':first+1,'column':5},'end':{'line':first+1,'column':6}}
        return {'file':file,'genre':'FnValue','span':body,'function':{'function_name':name,'span':span}}
    tool=os.path.basename(sys.argv[0]);rows=[fn('shipped',1)]
    hidden=fn('hidden',1,'src/hidden.txt') if mode=='exempt_txt' else fn('hidden',4)
    allow_listed={'hidden_test','shadowed','release_ships','neutral_fails','harness_fails','mir_blind','unreproducible','restores','path_dep_ships','build_script_cfg','incremental_history','drifts','drift_on_pass','foreign_reads_tree','reads_elsewhere','vanished','no_dep_info','empty_dep_info','missing_generated','planted_dep_info'}
    if 'noexclude' in tool and (mode in allow_listed or mode.startswith('exempt')):rows.append(hidden)
    if 'strict' in tool and mode.startswith('exempt'):rows.append(hidden)
    print(json.dumps(rows));sys.exit(0)
# A registry package's sources, beside the build tree like a vendor directory.
REGISTRY=os.path.join(os.path.dirname(os.getcwd()),'registry-dep')
if sys.argv[1:2] in (['metadata'],['build']):os.makedirs(os.path.join(REGISTRY,'src'),exist_ok=True);pathlib.Path(REGISTRY,'src','lib.rs').write_text('')
if sys.argv[1:2]==['metadata']:
    root=os.path.join(os.getcwd(),'src','lib.rs')
    package={'name':'deep-diff-forge-review','id':'review','source':None,'manifest_path':os.path.join(os.getcwd(),'Cargo.toml'),'targets':[{'name':'deep-diff-forge-review','kind':['rlib','cdylib'],'src_path':root}]}
    packages=[package]
    if '--no-deps' not in sys.argv:
        # A registry dependency, and (`path_dep_ships`) a path dependency outside the workspace.
        packages.append({'name':'dep','id':'dep','source':'registry+https://github.com/rust-lang/crates.io-index','manifest_path':os.path.join(REGISTRY,'Cargo.toml'),'targets':[]})
        if mode=='path_dep_ships':packages.append({'name':'helper','id':'helper','source':None,'manifest_path':os.path.join(os.getcwd(),'helper','Cargo.toml'),'targets':[{'name':'helper','kind':['lib'],'src_path':root}]})
    print(json.dumps({'packages':packages,'workspace_members':['review']}));sys.exit(0)
if sys.argv[1:2]==['build'] and '--keep-going' in sys.argv:
    ORACLE_SOURCE='pub fn shipped() -> u32 {\n    1\n}\npub fn hidden() -> u32 {\n    2\n}\n'
    # The oracle's builds. Non-test MIR stands in as the source text the unit compiles; `--tests`
    # (the gate configuration) also builds a harness.
    assert 'CARGO_TARGET_DIR' not in os.environ and 'CARGO_INCREMENTAL' not in os.environ,'not the gate environment'
    assert os.environ.get('CARGO_ENCODED_RUSTFLAGS')=='--emit=link,mir' and os.environ.get('INSTA_UPDATE')=='no'
    gate='--tests' in sys.argv
    assert not gate or sys.argv[sys.argv.index('--profile')+1]=='test','the gate builds the test profile'
    lines=pathlib.Path('src/lib.rs').read_text().split('\n')
    neutralised=lines[4]!='    2'
    profile='release' if '--release' in sys.argv else 'debug'
    edited=neutralised or lines[1]!='    1'
    # `incremental_history` keeps its trace in the incremental directory, `drifts` beside it.
    trace=pathlib.Path('target',profile,'incremental' if mode=='incremental_history' else 'drift','edited')
    historic=mode in ('incremental_history','drifts','drift_on_pass')
    history=historic and trace.exists() and not (mode=='drift_on_pass' and neutralised)
    if historic and edited:trace.parent.mkdir(parents=True,exist_ok=True);trace.write_text('')
    # `restores`: a build script that puts the neutralised file back during the build.
    if mode=='restores' and neutralised:pathlib.Path('src/lib.rs').write_text(ORACLE_SOURCE)
    shipped,hidden='\n'.join(lines[:3]),'\n'.join(lines[3:])
    ships=mode=='shadowed' or (mode=='release_ships' and '--release' in sys.argv)
    nontest=shipped+'\n'+hidden if ships else shipped
    if mode=='mir_blind':nontest='constant'
    if mode=='unreproducible':import time;nontest+='\n'+str(time.time_ns())
    if history:nontest+='\nduplicate allocation'
    deps=pathlib.Path(os.getcwd(),'target','release' if '--release' in sys.argv else 'debug','deps');deps.mkdir(parents=True,exist_ok=True)
    def artifact(test,name,mir):
        (deps/name).write_text('binary')
        stem=name.split('.')[0].removeprefix('lib') if '.' in name else name
        (deps/(stem+'.mir')).write_text(mir)
        print(json.dumps({'reason':'compiler-artifact','manifest_path':os.path.join(os.getcwd(),'Cargo.toml'),'target':{'name':'deep-diff-forge-review','kind':['rlib','cdylib']},'profile':{'test':test},'filenames':[str(deps/name)]}))
    if not (mode=='neutral_fails' and neutralised):artifact(False,'libdeep_diff_forge_review-0f.rlib',nontest)
    if mode=='build_script_cfg':
        print(json.dumps({'reason':'build-script-executed','package_id':'review','cfgs':['test']}))
    if mode=='path_dep_ships':
        (deps/'libhelper-1a.rlib').write_text('binary');(deps/'helper-1a.mir').write_text(hidden)
        print(json.dumps({'reason':'compiler-artifact','manifest_path':os.path.join(os.getcwd(),'helper','Cargo.toml'),'target':{'name':'helper','kind':['lib']},'profile':{'test':False},'filenames':[str(deps/'libhelper-1a.rlib')]}))
    # A registry unit is never observed, whatever its MIR.
    (deps/'libdep-2b.rlib').write_text('binary');(deps/'dep-2b.mir').write_text(str(os.urandom(8)))
    # Its dep-info: vendored source and its own OUT_DIR are fine; a file of the tree is not.
    generated=pathlib.Path(os.getcwd(),'target',profile,'build','dep-3c','out','gen.rs');generated.parent.mkdir(parents=True,exist_ok=True)
    if mode!='missing_generated':generated.write_text('')
    read=[str(generated),os.path.join(REGISTRY,'src','lib.rs')]
    if mode=='foreign_reads_tree':read.append('src/lib.rs')
    (deps/'dep-2b.d').write_text(str(deps/'libdep-2b.rlib')+': '+' '.join(read)+'\n')
    # Cargo names workspace files relative to the directory it ran in (measured, real rustc); its
    # targets include outputs never emitted. `reads_elsewhere` reads a file outside its allow-list,
    # `vanished` one that is gone, `no_dep_info` leaves none.
    own=['src/lib.rs']+(['src/gone.rs'] if mode=='vanished' else [])+([os.path.join(REGISTRY,'src','lib.rs')] if mode=='reads_elsewhere' else [])
    # Its rule names the unit's own output; `empty_dep_info` lists no input, `planted_dep_info` a
    # `.d` whose rules name some other output.
    rule=str(deps/('other-9f.rlib' if mode=='planted_dep_info' else 'libdeep_diff_forge_review-0f.rlib'))
    if mode=='empty_dep_info':own=[]
    if mode!='no_dep_info':(deps/'deep_diff_forge_review-0f.d').write_text(rule+': '+' '.join(own)+'\n\nsrc/lib.rs:\n')
    if mode=='path_dep_ships':(deps/'helper-1a.d').write_text(str(deps/'libhelper-1a.rlib')+': src/lib.rs\n')
    # A build script, reported as Cargo does: `build-script-build`, a hard link to the hashed
    # executable beside it, whose dep-info that is (measured).
    script=pathlib.Path(os.getcwd(),'target',profile,'build','review-9a');script.mkdir(parents=True,exist_ok=True)
    hashed=script/'build_script_build-9a'
    if not hashed.exists():hashed.write_text('binary');os.link(hashed,script/'build-script-build')
    (script/'build_script_build-9a.d').write_text(str(hashed)+': src/lib.rs\n')
    print(json.dumps({'reason':'compiler-artifact','manifest_path':os.path.join(os.getcwd(),'Cargo.toml'),'target':{'name':'build-script-build','kind':['custom-build']},'profile':{'test':False},'filenames':[str(script/'build-script-build')]}))
    print(json.dumps({'reason':'compiler-artifact','manifest_path':os.path.join(REGISTRY,'Cargo.toml'),'target':{'name':'dep','kind':['lib']},'profile':{'test':False},'filenames':[str(deps/'libdep-2b.rlib')]}))
    harness_breaks=mode=='harness_fails' and neutralised
    if gate and not harness_breaks:artifact(True,'deep_diff_forge_review-7e',shipped+'\n'+hidden)
    sys.exit(101 if (mode=='neutral_fails' and neutralised) or (gate and harness_breaks) else 0)
if sys.argv[1:2]==['vendor']:
    out=pathlib.Path(sys.argv[-1])
    if mode=='vendor_root_symlink':out.symlink_to('/etc');sys.exit(0)
    crate=out/'crate-1.0.0'
    if mode=='vendor_dirs':
        # The crate with 100,001 empty directories that `install_gate` built before the clock.
        out.mkdir(parents=True);os.rename(os.path.join(os.path.dirname(os.path.abspath(__file__)),'..','vendor-dirs-crate'),crate);sys.exit(0)
    crate.mkdir(parents=True);(crate/'lib.rs').write_text('pub fn f() {}\n')
    if mode=='vendor_symlink':(crate/'escape').symlink_to('/etc')
    if mode=='vendor_fifo':os.mkfifo(crate/'pipe')
    sys.exit(0)
if 'mutants' in sys.argv:
    assert 'CARGO_TARGET_DIR' not in os.environ,'mutation must not share a cargo target dir'
    output=pathlib.Path(sys.argv[sys.argv.index('--output')+1]);parent=output/'mutants.out'
    if mode=='symlinked_dir':
        real=output/'elsewhere';real.mkdir(parents=True);parent.symlink_to(real)
    else:parent.mkdir(parents=True)
    data={'total_mutants':1,'caught':1,'unviable':0,'missed':0,'timeout':0,'outcomes':[{'scenario':'Baseline','summary':'Success'},{'scenario':{'Mutant':{}},'summary':'CaughtMutant'}]}
    if mode=='empty':data.update(total_mutants=0,caught=0,outcomes=[])
    if mode=='caption_only':data.pop('outcomes')
    if mode=='survivor':data['missed']=1
    if mode=='fifo':os.mkfifo(parent/'outcomes.json')
    else:(parent/'outcomes.json').write_text(json.dumps(data))
elif 'fuzz' in sys.argv:
    print('Done '+('0' if mode=='empty' else '100')+' runs in 1 second(s)',file=sys.stderr)
else:
    seen={'cwd':os.getcwd(),'x.rs':pathlib.Path('x.rs').read_text(),'env':dict(os.environ)}
    print('OBSERVED '+json.dumps(seen))
    for passed in ([18446744073709551615]*2 if mode=='overflow' else [0 if mode=='empty' else 1]):
        print('test result: ok. '+str(passed)+' passed; 0 failed; 0 ignored; 0 measured; 0 filtered out')
";
#[test]
fn empty_mutation_fuzz_or_test_runs_are_inconclusive_even_at_exit_zero() {
    let _members = members();
    for (gate, mode) in [
        ("mutation", "empty"),
        ("mutation", "caption_only"),
        ("mutation", "survivor"),
        ("fuzz", "empty"),
        ("tests", "empty"),
        // Two maximal candidate captions: an overflowing sum is unmeasured, not a panic or a wrap.
        ("tests", "overflow"),
    ] {
        let Some(f) = Fixture::started() else { return };
        f.long_budget();
        f.prepare();
        f.install_gate(mode);
        let result = ran!(&f, f.gate(gate), &format!("{gate}/{mode}"), continue);
        assert_eq!(
            result.status.code(),
            Some(7),
            "{gate}/{mode}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        let receipts: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(receipts[0]["outcome"], "inconclusive");
        assert_eq!(f.status().status.code(), Some(7));
    }
}

#[test]
fn a_mutation_base_scopes_mutation_to_a_sealed_diff_and_a_changed_diff_is_refused() {
    let _members = members();
    for tamper in [false, true] {
        let Some(f) = Fixture::started() else { return };
        let head = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&f.repository)
            .output()
            .unwrap();
        let head = String::from_utf8(head.stdout).unwrap().trim().to_owned();
        let mut spec: serde_json::Value =
            serde_json::from_slice(&fs::read(&f.request).unwrap()).unwrap();
        spec["mutation_base"] = head.into();
        fs::write(&f.request, serde_json::to_vec(&spec).unwrap()).unwrap();
        f.commit("y.rs", "fn changed() {}\n");
        f.long_budget();
        f.prepare();
        f.install_gate("valid");
        let sealed = fs::read_to_string(f.run.join("mutation.diff")).unwrap();
        assert!(
            sealed.contains("+++ b/y.rs") && sealed.contains("+fn changed() {}"),
            "{sealed}"
        );
        if tamper {
            fs::write(f.run.join("mutation.diff"), "").unwrap();
            let result = ran!(&f, f.gate("mutation"), "tampered diff", continue);
            assert_eq!(result.status.code(), Some(4));
            assert!(
                String::from_utf8_lossy(&result.stderr)
                    .contains("sealed mutation diff does not match the manifest"),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            assert_eq!(fs::read_dir(f.run.join("jobs")).unwrap().count(), 0);
            continue;
        }
        let result = ran!(&f, f.gate("mutation"), "sealed diff", continue);
        assert_eq!(
            result.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let argv = f.runtime_argv("gate-mutation").concat();
        assert!(
            argv.windows(2)
                .any(|w| w == ["--in-diff", "/cargo-home/mutation.diff"])
        );
        assert_eq!(
            fs::read_to_string(f.run.join("jobs/gate-mutation/cargo-home/mutation.diff")).unwrap(),
            sealed
        );
    }
}

/// A fixture prepared with `mutation_base` set to the commit before `setup` runs.
fn prepare_with_mutation_base(f: &Fixture, setup: impl Fn(&Fixture)) -> Output {
    let head = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&f.repository)
        .output()
        .unwrap();
    let mut spec: serde_json::Value =
        serde_json::from_slice(&fs::read(&f.request).unwrap()).unwrap();
    spec["mutation_base"] = String::from_utf8(head.stdout).unwrap().trim().into();
    fs::write(&f.request, serde_json::to_vec(&spec).unwrap()).unwrap();
    setup(f);
    f.call(
        &[
            "prepare",
            f.request.to_str().unwrap(),
            f.run.to_str().unwrap(),
        ],
        "normal",
    )
}

/// A relative run directory names the same sealed snapshot as an absolute one. Git hashes the
/// snapshot from inside the reviewed repository, so a relative snapshot path once resolved there:
/// with nothing at `<repository>/run/source` prepare failed, and an ignored copy planted there with
/// the base bytes dropped the changed file from the sealed mutation scope.
#[test]
fn a_relative_run_directory_seals_the_snapshot_it_names() {
    for planted in [false, true] {
        let Some(f) = Fixture::started() else { return };
        f.commit("y.rs", "fn old() {}\n");
        let head = git(&f, &["rev-parse", "HEAD"]);
        let mut spec: serde_json::Value =
            serde_json::from_slice(&fs::read(&f.request).unwrap()).unwrap();
        spec["mutation_base"] = head.into();
        fs::write(&f.request, serde_json::to_vec(&spec).unwrap()).unwrap();
        f.commit(".gitignore", "/run/\n");
        f.commit("y.rs", "fn changed() {}\n");
        if planted {
            let planted = f.repository.join("run/source");
            fs::create_dir_all(&planted).unwrap();
            fs::write(planted.join("x.rs"), "fn b() {}\n").unwrap();
            fs::write(planted.join("y.rs"), "fn old() {}\n").unwrap();
            fs::write(planted.join(".gitignore"), "/run/\n").unwrap();
        }
        assert_eq!(f.root.join("run"), f.run);
        let result = f
            .command(&["prepare", f.request.to_str().unwrap(), "run"], "normal")
            .current_dir(&f.root)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "planted={planted}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(
            fs::read_to_string(f.run.join("source/y.rs")).unwrap(),
            "fn changed() {}\n"
        );
        let sealed = fs::read_to_string(f.run.join("mutation.diff")).unwrap();
        assert!(
            sealed.contains("+++ b/y.rs\n@@ -1,1 +1,1 @@\n-fn old() {}\n+fn changed() {}\n"),
            "planted={planted}: {sealed}"
        );
    }
}

#[test]
fn index_flags_attributes_and_untracked_files_cannot_shrink_the_mutation_scope() {
    let Some(f) = Fixture::started() else { return };
    f.commit("hidden.rs", "pub fn hidden() {}\n");
    f.commit("binary.rs", "pub fn binary() {}\n");
    f.commit(
        "multi.rs",
        "pub fn first() {}\npub fn second() {}\npub fn third() {}\n",
    );
    f.commit("sub/inner.rs", "pub fn inner() {}\n");
    f.commit("sub/changed.rs", "pub fn before() {}\n");
    let result = prepare_with_mutation_base(&f, |f| {
        // Each of these hid a change from `git diff <base>` of the working tree.
        f.commit(".gitattributes", "binary.rs -diff\n");
        fs::write(f.repository.join("binary.rs"), "pub fn binary() { 1; }\n").unwrap();
        fs::write(f.repository.join("hidden.rs"), "pub fn hidden() { 2; }\n").unwrap();
        assert!(
            Command::new("git")
                .args(["update-index", "--assume-unchanged", "hidden.rs"])
                .current_dir(&f.repository)
                .status()
                .unwrap()
                .success()
        );
        fs::write(f.repository.join("untracked.rs"), "pub fn untracked() {}\n").unwrap();
        fs::write(
            f.repository.join("multi.rs"),
            "pub fn first() {}\npub fn changed() {}\npub fn third() {}\n",
        )
        .unwrap();
        fs::write(f.repository.join("sub/changed.rs"), "pub fn after() {}\n").unwrap();
    });
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let sealed = fs::read_to_string(f.run.join("mutation.diff")).unwrap();
    for added in [
        "+pub fn binary() { 1; }",
        "+pub fn hidden() { 2; }",
        "+pub fn untracked() {}",
    ] {
        assert!(sealed.contains(added), "{added} missing from {sealed}");
    }
    // Precise as well as complete: an unchanged line of a changed base file is not in scope.
    assert!(
        sealed.contains(
            "+++ b/multi.rs\n@@ -2,1 +2,1 @@\n-pub fn second() {}\n+pub fn changed() {}\n"
        ),
        "{sealed}"
    );
    assert!(!sealed.contains("+pub fn first()"), "{sealed}");
    // An unchanged file is not in scope at all, nested or not, and a nested change is exact.
    assert!(
        !sealed.contains("x.rs") && !sealed.contains("sub/inner.rs"),
        "{sealed}"
    );
    assert!(
        sealed.contains(
            "+++ b/sub/changed.rs\n@@ -1,1 +1,1 @@\n-pub fn before() {}\n+pub fn after() {}\n"
        ),
        "{sealed}"
    );
    // Every inventoried file is in scope, since `#[path]` can make any file a module.
    assert!(sealed.contains("+++ b/.gitattributes"), "{sealed}");
}

#[test]
fn analysis_admission_binds_the_review_id_and_refuses_unusable_analyses() {
    type Edit = dyn Fn(&mut serde_json::Value, &mut serde_json::Value);
    fn important(_: &mut serde_json::Value, spec: &mut serde_json::Value) {
        spec["profile"] = "important_decision".into();
        spec["reviewers"] =
            serde_json::to_value(deep_diff_forge_review::cli::example().reviewers).unwrap();
    }
    if !deep_diff_forge_testkit::COUNCIL_STARTS_PROGRAMS {
        // Off Linux the member is the council's refusal of `prepare` (KI-454, lane MACX).
        assert!(Fixture::started().is_none());
        return;
    }
    let prepare = |edit: &Edit| -> (Fixture, Output) {
        let f = Fixture::new();
        let path = f.root.join("analysis.json");
        let mut analysis: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let mut spec: serde_json::Value =
            serde_json::from_slice(&fs::read(&f.request).unwrap()).unwrap();
        edit(&mut analysis, &mut spec);
        fs::write(&path, serde_json::to_vec(&analysis).unwrap()).unwrap();
        fs::write(&f.request, serde_json::to_vec(&spec).unwrap()).unwrap();
        let result = f.call(
            &[
                "prepare",
                f.request.to_str().unwrap(),
                f.run.to_str().unwrap(),
            ],
            "normal",
        );
        (f, result)
    };
    // Admitted: the sealed manifest carries the analysis's own review ID.
    let (f, result) = prepare(&|_, _| {});
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(f.run.join("manifest.json")).unwrap()).unwrap();
    let analysis: serde_json::Value =
        serde_json::from_slice(&fs::read(f.root.join("analysis.json")).unwrap()).unwrap();
    assert_eq!(manifest["review_id"], analysis["review_id"]);
    // The important profile admits the same analysis when every file is analysed.
    let (_, result) = prepare(&important);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let refusals: [(&str, &Edit); 4] = [
        ("invalid review_id", &|a, _| a["review_id"] = "abc".into()),
        ("empty or mismatched analysis coverage", &|a, _| {
            a["coverage"] = serde_json::json!([]);
        }),
        ("coverage paths do not uniquely match files", &|a, _| {
            a["coverage"][0]["path"] = "other.rs".into();
        }),
        (
            "important decision has missing/partial/unavailable source analysis",
            &|a, spec| {
                important(a, spec);
                a["coverage"][0]["coverage"] = "partial_lcs".into();
            },
        ),
    ];
    for (message, edit) in refusals {
        let (f, result) = prepare(edit);
        assert!(!result.status.success(), "{message}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(message),
            "{message}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(!f.run.exists(), "{message}");
    }
}

/// Two functions for the fake exemption oracle; `hidden.txt` is a non-`.rs` module.
const ORACLE_LIB: &str =
    "pub fn shipped() -> u32 {\n    1\n}\npub fn hidden() -> u32 {\n    2\n}\n";

/// Off Linux `None`, after [`Fixture::started`]'s check (KI-454).
fn oracle_fixture(mode: &str) -> Option<Fixture> {
    let f = Fixture::started()?;
    f.commit("src/lib.rs", ORACLE_LIB);
    f.commit("src/hidden.txt", "pub fn hidden() -> u32 {\n    3\n}\n");
    f.long_budget();
    f.prepare();
    f.install_gate(mode);
    Some(f)
}

fn oracle_witness(f: &Fixture) -> serde_json::Value {
    serde_json::from_slice(
        &fs::read(
            f.run
                .join("jobs/sandbox-exemption-oracle/work/exemption-oracle.json"),
        )
        .unwrap(),
    )
    .unwrap()
}

#[test]
fn exclusions_other_than_cfg_test_are_refused_without_building() {
    let _members = members();
    for mode in ["exempt", "exempt_txt"] {
        // The strict listing still names `hidden`: something other than `#[cfg(test)]` or a bare
        // `#[test]` hid it, so no build can clear it (council r16).
        let Some(f) = oracle_fixture(mode) else {
            return;
        };
        let result = ran!(&f, f.gate("mutation"), mode, continue);
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.code(), Some(4), "{mode}: {stderr}");
        assert!(
            stderr.contains("candidate code cannot exempt itself from the mutation gate")
                && stderr.contains("hidden"),
            "{stderr}"
        );
        let witness = oracle_witness(&f);
        assert_eq!(witness["state"], "refused", "{witness}");
        assert_eq!(witness["refused"][0]["function"], "hidden");
        assert_eq!(witness["builds"], 0, "{witness}");
        assert!(!f.run.join("jobs/gate-mutation").exists());
        assert_eq!(f.gate("mutation").status.code(), Some(4));
        let argv = f.runtime_argv("sandbox-exemption-oracle").concat();
        assert!(
            argv.iter().any(|a| a == "/work/exemption_oracle.py"),
            "{argv:?}"
        );
        assert!(argv.iter().any(|a| a == "--network=none"), "{argv:?}");
    }
}

#[test]
fn allow_listed_test_code_passes() {
    let Some(f) = oracle_fixture("hidden_test") else {
        return;
    };
    let result = ran!(&f, f.gate("mutation"), "hidden_test", return);
    assert_eq!(
        result.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let witness = oracle_witness(&f);
    assert_eq!(witness["state"], "passed", "{witness}");
    assert_eq!(witness["allow_listed"], 1);
    assert_eq!(witness["control"]["mir_changed"], true);
}

#[test]
fn allow_listed_code_compiled_into_shipped_units_is_refused() {
    // A shadowed `#[test]`, a build script setting cfg(test), or either only in release.
    let _members = members();
    for (mode, configuration) in [("shadowed", "gate"), ("release_ships", "release")] {
        let Some(f) = oracle_fixture(mode) else {
            return;
        };
        let result = ran!(&f, f.gate("mutation"), mode, continue);
        assert_eq!(
            result.status.code(),
            Some(4),
            "{mode}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        let witness = oracle_witness(&f);
        assert_eq!(witness["state"], "refused", "{witness}");
        assert!(
            witness["shipping_configurations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c == configuration),
            "{witness}"
        );
    }
}

#[test]
fn a_non_test_unit_that_stops_building_counts_as_shipping() {
    let Some(f) = oracle_fixture("neutral_fails") else {
        return;
    };
    let result = ran!(&f, f.gate("mutation"), "neutral_fails", return);
    assert_eq!(result.status.code(), Some(4));
    assert_eq!(oracle_witness(&f)["state"], "refused");
}

#[test]
fn a_test_harness_that_stops_building_is_still_test_code() {
    // A neutralised test-only `const fn` used in a test constant breaks only the harness.
    let Some(f) = oracle_fixture("harness_fails") else {
        return;
    };
    let result = ran!(&f, f.gate("mutation"), "harness_fails", return);
    assert_eq!(
        result.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(oracle_witness(&f)["state"], "passed");
}

#[test]
fn a_build_that_does_not_reproduce_is_inconclusive_and_refused() {
    let Some(f) = oracle_fixture("unreproducible") else {
        return;
    };
    let result = ran!(&f, f.gate("mutation"), "unreproducible", return);
    assert_eq!(result.status.code(), Some(4));
    let witness = oracle_witness(&f);
    assert_eq!(witness["state"], "inconclusive", "{witness}");
    assert_eq!(witness["reproducible"], false);
    assert!(!f.run.join("jobs/gate-mutation").exists());
}

#[test]
fn a_build_that_restores_a_neutralised_file_is_inconclusive() {
    // Unchanged MIR proves nothing if the build put the original body back (council r17).
    let Some(f) = oracle_fixture("restores") else {
        return;
    };
    let result = ran!(&f, f.gate("mutation"), "restores", return);
    assert_eq!(result.status.code(), Some(4));
    let witness = oracle_witness(&f);
    assert_eq!(witness["state"], "inconclusive", "{witness}");
    assert!(
        witness["reasons"][0]
            .as_str()
            .unwrap()
            .contains("changed during the build"),
        "{witness}"
    );
}

#[test]
fn the_mutation_job_emits_mir_like_the_oracle() {
    // The flag the oracle needs is in both jobs' environment, so it tells a build script nothing.
    let Some(f) = oracle_fixture("hidden_test") else {
        return;
    };
    let result = ran!(&f, f.gate("mutation"), "hidden_test", return);
    assert_eq!(result.status.code(), Some(0));
    for job in ["sandbox-exemption-oracle", "gate-mutation"] {
        let argv = f.runtime_argv(job).concat();
        assert!(
            argv.iter()
                .any(|a| a == "--env=CARGO_ENCODED_RUSTFLAGS=--emit=link,mir"),
            "{job}: {argv:?}"
        );
    }
}

#[test]
fn drift_on_a_passing_comparison_is_inconclusive() {
    // History that leaves the neutralised builds looking unchanged would otherwise pass (council r19).
    let Some(f) = oracle_fixture("drift_on_pass") else {
        return;
    };
    let result = ran!(&f, f.gate("mutation"), "drift_on_pass", return);
    assert_eq!(result.status.code(), Some(4));
    let witness = oracle_witness(&f);
    assert_eq!(witness["state"], "inconclusive", "{witness}");
    assert_eq!(witness["shipping_configurations"], serde_json::json!([]));
    assert!(
        witness["reasons"][0].as_str().unwrap().contains("drifted"),
        "{witness}"
    );
}

#[test]
fn a_registry_unit_that_reads_the_tree_is_refused() {
    // A non-path package compiling a snapshot file is out of the neutralisation's reach (council r19).
    let Some(f) = oracle_fixture("foreign_reads_tree") else {
        return;
    };
    let result = ran!(&f, f.gate("mutation"), "foreign_reads_tree", return);
    assert_eq!(result.status.code(), Some(4));
    let witness = oracle_witness(&f);
    assert_eq!(witness["state"], "refused", "{witness}");
    assert_eq!(
        witness["refused"][0]["reason"],
        "a unit reads files outside the neutralised tree"
    );
    assert_eq!(witness["builds"], 2, "{witness}");
}

#[test]
fn dep_info_is_an_allow_list_and_missing_evidence_is_inconclusive() {
    let _members = members();
    // Council r20: the dep-info check failed open and only denied named places.
    for (mode, state, needle) in [
        (
            "reads_elsewhere",
            "refused",
            "a unit reads files outside the neutralised tree",
        ),
        ("vanished", "inconclusive", "no longer exists"),
        ("no_dep_info", "inconclusive", "no dep-info rule names"),
        // Council r21: evidence must name the unit, list inputs, and every input must exist.
        ("planted_dep_info", "inconclusive", "no dep-info rule names"),
        ("empty_dep_info", "inconclusive", "names no input"),
        ("missing_generated", "inconclusive", "no longer exists"),
    ] {
        let Some(f) = oracle_fixture(mode) else {
            return;
        };
        let result = ran!(&f, f.gate("mutation"), mode, continue);
        assert_eq!(result.status.code(), Some(4), "{mode}");
        let witness = oracle_witness(&f);
        assert_eq!(witness["state"], state, "{mode}: {witness}");
        assert!(witness.to_string().contains(needle), "{mode}: {witness}");
        assert_eq!(witness["builds"], 2, "{mode}: {witness}");
    }
}

#[test]
fn a_complete_witness_with_a_zero_exit_passes() {
    // The positive control for the forged-witness refusals above.
    let witness = r#"{"state":"passed","hidden_functions":1,"refused":[],"reasons":[],"shipping_configurations":[],"control":{"mir_changed":true,"configurations":{"gate":{"function":"f"},"release":{"function":"f"}}},"reproducible":true,"configurations":{"gate":"built","release":"built"}}"#;
    let Some(f) = Fixture::started() else { return };
    f.long_budget();
    f.prepare();
    f.install_gate("valid");
    let oracle = f.bin.join("python3");
    fs::write(
        &oracle,
        FAKE_ORACLE
            .replace("@WITNESS@", witness)
            .replace("@CODE@", "0"),
    )
    .unwrap();
    fs::set_permissions(&oracle, fs::Permissions::from_mode(0o700)).unwrap();
    let result = ran!(&f, f.gate("mutation"), "complete witness", return);
    assert_eq!(
        result.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn a_path_dependency_outside_the_workspace_is_observed() {
    // `cargo metadata --no-deps` lists members only; a `#[path]` include in a non-member path
    // dependency still ships the code (council r18).
    let Some(f) = oracle_fixture("path_dep_ships") else {
        return;
    };
    let result = ran!(&f, f.gate("mutation"), "path_dep_ships", return);
    assert_eq!(result.status.code(), Some(4));
    let witness = oracle_witness(&f);
    assert_eq!(witness["state"], "refused", "{witness}");
    assert_eq!(witness["refused"][0]["function"], "hidden", "{witness}");
}

#[test]
fn a_build_script_setting_cfg_test_is_refused_from_cargos_report() {
    let Some(f) = oracle_fixture("build_script_cfg") else {
        return;
    };
    let result = ran!(&f, f.gate("mutation"), "build_script_cfg", return);
    assert_eq!(result.status.code(), Some(4));
    let witness = oracle_witness(&f);
    assert_eq!(witness["state"], "refused", "{witness}");
    assert_eq!(
        witness["refused"][0]["reason"],
        "a build script sets cfg(test)"
    );
    // Certain after the two unmodified builds: nothing is neutralised.
    assert_eq!(witness["builds"], 2, "{witness}");
}

#[test]
fn incremental_history_does_not_read_as_shipped_test_code() {
    // Council r18's false refusal: after the control's edit was restored, incremental reuse moved
    // unchanged code's MIR. Each build starts without incremental state.
    let Some(f) = oracle_fixture("incremental_history") else {
        return;
    };
    let result = ran!(&f, f.gate("mutation"), "incremental_history", return);
    assert_eq!(
        result.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let witness = oracle_witness(&f);
    assert_eq!(witness["state"], "passed", "{witness}");
    assert_eq!(
        witness["control"]["configurations"]["release"]["function"],
        "shipped"
    );
}

#[test]
fn a_comparison_that_drifted_is_inconclusive_not_a_refusal_of_test_code() {
    let Some(f) = oracle_fixture("drifts") else {
        return;
    };
    let result = ran!(&f, f.gate("mutation"), "drifts", return);
    assert_eq!(result.status.code(), Some(4));
    let witness = oracle_witness(&f);
    assert_eq!(witness["state"], "inconclusive", "{witness}");
    assert!(
        witness["reasons"][0].as_str().unwrap().contains("drifted"),
        "{witness}"
    );
    assert_eq!(witness["refused"].as_array().unwrap().len(), 0, "{witness}");
}

#[test]
fn a_comparison_the_positive_control_cannot_move_is_inconclusive_and_refused() {
    let Some(f) = oracle_fixture("mir_blind") else {
        return;
    };
    let result = ran!(&f, f.gate("mutation"), "mir_blind", return);
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert_eq!(result.status.code(), Some(4), "{stderr}");
    assert!(stderr.contains("inconclusive"), "{stderr}");
    assert_eq!(oracle_witness(&f)["control"]["mir_changed"], false);
    assert!(!f.run.join("jobs/gate-mutation").exists());
}

/// Stands in for the oracle inside the fake sandbox: writes `@WITNESS@` and exits `@CODE@`.
const FAKE_ORACLE: &str = r"#!/usr/bin/python3
import os,sys
if 'exemption_oracle.py' not in ' '.join(sys.argv):os.execv('/usr/bin/python3',['/usr/bin/python3']+sys.argv[1:])
open(sys.argv[sys.argv.index('--witness')+1],'w').write('@WITNESS@')
sys.exit(@CODE@)
";

#[test]
fn the_controller_checks_the_oracle_witness_as_well_as_its_exit() {
    let _members = members();
    // A zero exit cannot pass a vacuous witness, and a passing witness cannot pass a failed exit.
    for (witness, code) in [
        (
            r#"{"state":"passed","hidden_functions":1,"refused":[],"reasons":[],"shipping_configurations":[],"control":{"mir_changed":false,"configurations":{"gate":{"function":"f"},"release":{"function":"f"}}},"reproducible":true,"configurations":{"gate":"built","release":"built"}}"#,
            0,
        ),
        (
            r#"{"state":"passed","hidden_functions":1,"refused":[],"reasons":[],"shipping_configurations":[],"control":{"mir_changed":true,"configurations":{"gate":{"function":"f"},"release":{"function":"f"}}},"reproducible":false,"configurations":{"gate":"built","release":"built"}}"#,
            0,
        ),
        (
            r#"{"state":"passed","hidden_functions":0,"refused":[],"reasons":[]}"#,
            1,
        ),
        (
            r#"{"state":"passed","hidden_functions":1,"refused":[],"reasons":[],"shipping_configurations":[],"control":{"mir_changed":true,"configurations":{"gate":{"function":"f"},"release":{"function":"f"}}},"reproducible":true,"configurations":{"gate":"built","release":"does not build"}}"#,
            0,
        ),
        // An omitted configuration was never shown (council r18).
        (
            r#"{"state":"passed","hidden_functions":1,"refused":[],"reasons":[],"shipping_configurations":[],"control":{"mir_changed":true,"configurations":{"gate":{"function":"f"},"release":{"function":"f"}}},"reproducible":true,"configurations":{"gate":"built"}}"#,
            0,
        ),
        (
            r#"{"state":"passed","hidden_functions":1,"refused":[],"reasons":[],"shipping_configurations":[],"control":{"mir_changed":true,"configurations":{"gate":{"function":"f"}}},"reproducible":true,"configurations":{"gate":"built","release":"built"}}"#,
            0,
        ),
        // Each exact-set boundary on its own (council r19: one witness exercised both).
        (
            r#"{"state":"passed","hidden_functions":1,"refused":[],"reasons":[],"shipping_configurations":[],"control":{"mir_changed":true,"configurations":{"gate":{"function":"f"},"release":{"function":"f"}}},"reproducible":true,"configurations":{"gate":"built","release":"built","debug":"built"}}"#,
            0,
        ),
        (
            r#"{"state":"passed","hidden_functions":1,"refused":[],"reasons":[],"shipping_configurations":[],"control":{"mir_changed":true,"configurations":{"gate":{"function":"f"},"release":{"function":"f"},"debug":{"function":"f"}}},"reproducible":true,"configurations":{"gate":"built","release":"built"}}"#,
            0,
        ),
        // The outcome, not only the preconditions (council r19).
        (
            r#"{"state":"passed","hidden_functions":1,"refused":[{"function":"hidden"}],"reasons":[],"shipping_configurations":[],"control":{"mir_changed":true,"configurations":{"gate":{"function":"f"},"release":{"function":"f"}}},"reproducible":true,"configurations":{"gate":"built","release":"built"}}"#,
            0,
        ),
        (
            r#"{"state":"passed","hidden_functions":1,"refused":[],"reasons":["drifted"],"shipping_configurations":[],"control":{"mir_changed":true,"configurations":{"gate":{"function":"f"},"release":{"function":"f"}}},"reproducible":true,"configurations":{"gate":"built","release":"built"}}"#,
            0,
        ),
        (
            r#"{"state":"passed","hidden_functions":1,"refused":[],"reasons":[],"shipping_configurations":["gate"],"control":{"mir_changed":true,"configurations":{"gate":{"function":"f"},"release":{"function":"f"}}},"reproducible":true,"configurations":{"gate":"built","release":"built"}}"#,
            0,
        ),
        (
            r#"{"state":"passed","hidden_functions":1,"refused":[],"reasons":[],"control":{"mir_changed":true,"configurations":{"gate":{"function":"f"},"release":{"function":"f"}}},"reproducible":true,"configurations":{"gate":"built","release":"built"}}"#,
            0,
        ),
    ] {
        let Some(f) = Fixture::started() else { return };
        f.long_budget();
        f.prepare();
        f.install_gate("valid");
        let oracle = f.bin.join("python3");
        fs::write(
            &oracle,
            FAKE_ORACLE
                .replace("@WITNESS@", witness)
                .replace("@CODE@", &code.to_string()),
        )
        .unwrap();
        fs::set_permissions(&oracle, fs::Permissions::from_mode(0o700)).unwrap();
        let result = ran!(&f, f.gate("mutation"), witness, continue);
        assert_eq!(
            result.status.code(),
            Some(4),
            "{witness}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(!f.run.join("jobs/gate-mutation").exists(), "{witness}");
    }
}

fn git(f: &Fixture, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(&f.repository)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn replacement_refs_cannot_substitute_a_base_blob() {
    let Some(f) = Fixture::started() else { return };
    f.commit("swapped.rs", "pub fn original() {}\n");
    let result = prepare_with_mutation_base(&f, |f| {
        fs::write(f.repository.join("swapped.rs"), "pub fn changed() {}\n").unwrap();
        // Make the base's blob read back as the candidate's bytes, hiding the change.
        let base_blob = git(f, &["rev-parse", "HEAD:swapped.rs"]);
        let candidate_blob = git(f, &["hash-object", "-w", "swapped.rs"]);
        git(f, &["replace", &base_blob, &candidate_blob]);
    });
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let sealed = fs::read_to_string(f.run.join("mutation.diff")).unwrap();
    assert!(sealed.contains("+pub fn changed() {}"), "{sealed}");
}

#[test]
fn a_forged_base_object_is_refused_before_any_run_exists() {
    let Some(f) = Fixture::started() else { return };
    f.commit("forged.rs", "pub fn real() {}\n");
    let result = prepare_with_mutation_base(&f, |f| {
        // The candidate changes the file, so its base blob must be read; then the base blob's
        // loose object is overwritten with the candidate's bytes under the genuine ID, which would
        // make the change vanish. `cat-file` serves them; only re-hashing on read notices.
        fs::write(f.repository.join("forged.rs"), "pub fn forged() {}\n").unwrap();
        let oid = git(f, &["rev-parse", "HEAD:forged.rs"]);
        let object = f
            .repository
            .join(format!(".git/objects/{}/{}", &oid[..2], &oid[2..]));
        let mut permissions = fs::metadata(&object).unwrap().permissions();
        permissions.set_mode(0o644);
        fs::set_permissions(&object, permissions).unwrap();
        let forged = Command::new("python3")
            .args([
                "-I",
                "-c",
                "import sys,zlib;b=b'pub fn forged() {}\\n';sys.stdout.buffer.write(zlib.compress(b'blob %d\\0'%len(b)+b))",
            ])
            .output()
            .unwrap();
        fs::write(&object, forged.stdout).unwrap();
    });
    assert_eq!(result.status.code(), Some(4));
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("a base object does not hash to its ID"),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(!f.run.exists());
}

#[test]
fn a_binary_base_file_turned_into_rust_is_in_scope() {
    let Some(f) = Fixture::started() else { return };
    // The base holds a non-UTF-8 blob at the path the candidate turns into Rust.
    fs::write(f.repository.join("module.rs"), [0xff, b'\n']).unwrap();
    git(&f, &["add", "module.rs"]);
    git(
        &f,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "binary base",
        ],
    );
    let result = prepare_with_mutation_base(&f, |f| {
        fs::write(
            f.repository.join("module.rs"),
            "pub fn now_rust() -> bool { false }\n",
        )
        .unwrap();
    });
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let sealed = fs::read_to_string(f.run.join("mutation.diff")).unwrap();
    assert!(
        sealed.contains("+++ b/module.rs\n@@ -0,0 +1,1 @@\n+pub fn now_rust() -> bool { false }"),
        "{sealed}"
    );
}

#[test]
fn a_submodule_replaced_by_a_file_diffs_against_empty() {
    let Some(f) = Fixture::started() else { return };
    // A gitlink in the base tree: its ID names a commit, not a blob.
    let head = git(&f, &["rev-parse", "HEAD"]);
    git(
        &f,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{head},vendored"),
        ],
    );
    git(
        &f,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "gitlink",
        ],
    );
    let result = prepare_with_mutation_base(&f, |f| {
        git(f, &["rm", "-q", "--cached", "vendored"]);
        fs::write(f.repository.join("vendored"), "pub fn vendored() {}\n").unwrap();
    });
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let sealed = fs::read_to_string(f.run.join("mutation.diff")).unwrap();
    assert!(
        sealed.contains("+++ b/vendored\n@@ -0,0 +1,1 @@\n+pub fn vendored() {}"),
        "{sealed}"
    );
}

#[test]
fn path_characters_that_could_confuse_a_diff_parser_are_refused() {
    for (name, refused) in [
        ("non\u{a0}breaking.rs", true),
        ("\"quoted.rs", true),
        // Some diff parsers end a name at a space (Git appends a tab after such names).
        ("plain space.rs", true),
        ("plain-name.rs", false),
    ] {
        let Some(f) = Fixture::started() else { return };
        let result = prepare_with_mutation_base(&f, |f| {
            fs::write(f.repository.join(name), "pub fn named() {}\n").unwrap();
        });
        if refused {
            assert_eq!(result.status.code(), Some(4), "{name}");
            assert!(
                String::from_utf8_lossy(&result.stderr).contains("mutation scope path contains"),
                "{name}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
        } else {
            assert!(
                result.status.success(),
                "{name}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
            let sealed = fs::read_to_string(f.run.join("mutation.diff")).unwrap();
            assert!(sealed.contains(&format!("+++ b/{name}\n")), "{sealed}");
        }
    }
}

#[test]
fn a_changed_binary_file_needs_no_header_safe_name() {
    // A changed non-UTF-8 file is out of scope and gets no header (council r15).
    let Some(f) = Fixture::started() else { return };
    f.commit("assets/My Logo.png", "old");
    let result = prepare_with_mutation_base(&f, |f| {
        fs::write(
            f.repository.join("assets/My Logo.png"),
            [0xff_u8, 0xfe, 0x00],
        )
        .unwrap();
        fs::write(f.repository.join("changed.rs"), "pub fn changed() {}\n").unwrap();
    });
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn only_changed_files_need_header_safe_names() {
    // An unchanged file with a space in its name gets no header, so it cannot block the diff scope
    // (council r13); a control character still breaks the line-oriented hashing of every path.
    for (name, refused) in [("docs/Design Notes.md", false), ("tab\tname.md", true)] {
        let Some(f) = Fixture::started() else { return };
        f.commit(name, "unchanged\n");
        let result = prepare_with_mutation_base(&f, |f| {
            fs::write(f.repository.join("changed.rs"), "pub fn changed() {}\n").unwrap();
        });
        assert_eq!(
            result.status.success(),
            !refused,
            "{name}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

#[test]
fn a_symlink_replaced_by_a_file_with_its_target_bytes_is_in_scope() {
    let Some(f) = Fixture::started() else { return };
    // A symlink's blob holds its target; a regular file with those bytes hashes the same.
    std::os::unix::fs::symlink("target.rs", f.repository.join("link.rs")).unwrap();
    git(&f, &["add", "link.rs"]);
    git(
        &f,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "symlink",
        ],
    );
    let result = prepare_with_mutation_base(&f, |f| {
        fs::remove_file(f.repository.join("link.rs")).unwrap();
        fs::write(f.repository.join("link.rs"), "target.rs").unwrap();
    });
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let sealed = fs::read_to_string(f.run.join("mutation.diff")).unwrap();
    assert!(
        sealed.contains("+++ b/link.rs\n@@ -0,0 +1,1 @@\n+target.rs"),
        "{sealed}"
    );
}

#[test]
fn binary_files_are_out_of_scope_and_control_characters_in_paths_are_refused() {
    let Some(f) = Fixture::started() else { return };
    let result = prepare_with_mutation_base(&f, |f| {
        fs::write(f.repository.join("asset.bin"), [0xff, 0xfe, b'\n']).unwrap();
        fs::write(f.repository.join("text.rs"), "pub fn text() {}\n").unwrap();
    });
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let sealed = fs::read(f.run.join("mutation.diff")).unwrap();
    let sealed = String::from_utf8(sealed).expect("the sealed scope is UTF-8");
    assert!(
        !sealed.contains("asset.bin") && sealed.contains("+++ b/text.rs"),
        "{sealed}"
    );
    // A name with a newline could forge a header line; it is refused, not escaped.
    let Some(f) = Fixture::started() else { return };
    let result = prepare_with_mutation_base(&f, |f| {
        fs::write(
            f.repository.join("evil\n@@ -1,1 +1,1 @@.rs"),
            "pub fn evil() {}\n",
        )
        .unwrap();
    });
    assert_eq!(result.status.code(), Some(4));
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("mutation scope path contains"),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    // A refusal after the run directory was created leaves nothing behind.
    assert!(!f.run.exists());
}

#[test]
fn a_mutation_base_that_is_not_an_ancestor_of_head_is_refused() {
    let Some(f) = Fixture::started() else { return };
    let result = prepare_with_mutation_base(&f, |f| {
        // Rewrite history so the recorded base is no longer an ancestor of HEAD.
        assert!(
            Command::new("git")
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "commit",
                    "-q",
                    "--amend",
                    "-m",
                    "rewritten",
                ])
                .current_dir(&f.repository)
                .status()
                .unwrap()
                .success()
        );
    });
    assert_eq!(result.status.code(), Some(4));
    assert!(
        String::from_utf8_lossy(&result.stderr)
            .contains("must be a commit that is an ancestor of HEAD"),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(!f.run.exists());
}

#[test]
fn mutation_jobs_own_a_build_cache_and_cannot_contaminate_normal_tests() {
    let Some(f) = Fixture::started() else { return };
    f.long_budget();
    f.prepare();
    f.install_gate("valid");
    let result = ran!(&f, f.gate("mutation"), "mutation", return);
    assert_eq!(
        result.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let env: serde_json::Value = serde_json::from_slice(
        &fs::read(f.run.join("jobs/gate-mutation/environment.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(env["normal_target_inherited"], false);
    assert_eq!(env["cargo_target_dir"], serde_json::Value::Null);
    assert_eq!(env["network"], "none");
    assert_eq!(env["host_home_mounted"], false);
    assert!(
        !env["environment"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str().unwrap().starts_with("CARGO_TARGET_DIR=")),
        "{env}"
    );
    // The caller's own target dir never reaches the sandbox, and vendoring ran first.
    let normal = f.root.join("normal-target").display().to_string();
    let argv = f.runtime_argv("gate-mutation").concat();
    assert!(argv.iter().any(|a| a == "--network=none"));
    // Without a mutation base the whole package is mutated, each mutant against the workspace suite.
    assert!(!argv.iter().any(|a| a == "--in-diff"));
    assert!(argv.windows(2).any(|w| w == ["--timeout", "300"]));
    // The candidate's `.cargo/mutants.toml` is never read.
    assert!(argv.iter().any(|a| a == "--no-config"));
    // The job runs as the operator, not as the image's USER (a uid-1001 runner could not read
    // the private source copy otherwise).
    // `id` is POSIX; `/proc/self` exists only on Linux.
    let id = |flag| {
        let out = Command::new("id").arg(flag).output().unwrap();
        assert!(out.status.success(), "id {flag}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let user = format!("--user={}:{}", id("-u"), id("-g"));
    assert!(argv.contains(&user), "{argv:?}");
    assert!(
        argv.iter()
            .all(|a| !a.starts_with("--env=CARGO_TARGET_DIR") && !a.contains(&normal))
    );
    // Gates mount the controller's sealed copy of the vendoring output, never the job's own /work.
    let sealed = fs::canonicalize(f.run.join("vendor")).unwrap();
    assert!(sealed.join("crate-1.0.0/lib.rs").is_file());
    assert!(
        argv.iter()
            .any(|a| *a == format!("--volume={}:/vendor:ro,z", sealed.display())),
        "{argv:?}"
    );
    assert!(argv.iter().all(|a| !a.contains("sandbox-vendor")));
    let seal: serde_json::Value = serde_json::from_slice(
        &fs::read(f.run.join("jobs/sandbox-vendor/vendor-seal.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(env["vendor_sha256"], seal["sha256"]);
    assert_eq!(seal["files"], 1);
    assert!(
        f.run
            .join("jobs/gate-mutation/work/mutation-results/mutants.out/outcomes.json")
            .is_file()
    );
    let qualification: serde_json::Value = serde_json::from_slice(
        &fs::read(f.run.join("jobs/gate-mutation/qualification.json")).unwrap(),
    )
    .unwrap();
    assert!(qualification["witness_sha256"].is_string());
}

#[test]
fn qualification_cannot_restore_pass_over_a_refusal_marker() {
    let Some(f) = Fixture::started() else { return };
    // The marker comes from qualifying a finished job; one timed out on a loaded host gets none.
    f.long_budget();
    f.prepare();
    f.install_gate("empty");
    let result = ran!(&f, f.gate("tests"), "empty tests", return);
    assert_eq!(result.status.code(), Some(7));
    let job = f.run.join("jobs/gate-tests");
    assert!(job.join("qualification-error.txt").is_file());
    let gate_reason = |output: &Output| {
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        result["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r.as_str().unwrap().starts_with("gate-tests:"))
    };
    let before = f.status();
    assert_eq!(before.status.code(), Some(7));
    assert!(gate_reason(&before));
    // A same-uid forger rewrites the controller's qualification; the exit-0 receipt is untouched.
    fs::write(
        job.join("qualification.json"),
        br#"{"outcome":"passed","report_sha256":null,"witness_sha256":null}"#,
    )
    .unwrap();
    let after = f.status();
    assert_eq!(after.status.code(), Some(7));
    assert!(
        gate_reason(&after),
        "{}",
        String::from_utf8_lossy(&after.stdout)
    );
}

#[test]
fn ignored_candidate_files_are_refused_at_prepare() {
    let Some(f) = Fixture::started() else { return };
    assert!(
        Command::new("git")
            .args(["rm", "-q", "--cached", "x.rs"])
            .current_dir(&f.repository)
            .status()
            .unwrap()
            .success()
    );
    fs::write(f.repository.join(".gitignore"), "x.rs\n").unwrap();
    let result = f.call(
        &[
            "prepare",
            f.request.to_str().unwrap(),
            f.run.to_str().unwrap(),
        ],
        "normal",
    );
    assert_eq!(result.status.code(), Some(4));
    assert!(
        String::from_utf8_lossy(&result.stderr)
            .contains("candidate file is outside the fingerprinted source inventory"),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(!f.run.exists());
}

#[test]
fn gates_run_on_the_sealed_snapshot_and_refuse_a_tampered_one() {
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    f.install_gate("valid");
    fs::write(f.run.join("source/x.rs"), "fn forged() {}\n").unwrap();
    'tampered: {
        let result = ran!(&f, f.gate("tests"), "tampered snapshot", break 'tampered);
        assert_eq!(result.status.code(), Some(4));
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("gate snapshot does not match"),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    // Refused at admission: not even the vendoring job got a slot.
    assert_eq!(fs::read_dir(f.run.join("jobs")).unwrap().count(), 0);

    let Some(f) = Fixture::started() else { return };
    f.prepare();
    f.install_gate("valid");
    let result = ran!(&f, f.gate("tests"), "sealed snapshot", return);
    assert_eq!(
        result.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let job = fs::canonicalize(f.run.join("jobs/gate-tests")).unwrap();
    let log = fs::read_to_string(job.join("stdout.log")).unwrap();
    let seen: serde_json::Value = serde_json::from_str(
        log.lines()
            .find_map(|l| l.strip_prefix("OBSERVED "))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(seen["cwd"], job.join("src").display().to_string());
    assert_eq!(seen["x.rs"], "fn b() {}\n");
    // Only sandbox-issued environment reaches the gate, with container paths under its own /work.
    let env = seen["env"].as_object().unwrap();
    assert!(env.keys().all(|k| !k.starts_with("DDF_")), "{env:?}");
    assert_eq!(env["HOME"], job.join("work/home").display().to_string());
    assert_eq!(
        env["CARGO_TARGET_DIR"],
        job.join("work/target").display().to_string()
    );
    assert_eq!(env["CARGO_NET_OFFLINE"], "true");
    assert_eq!(
        env["CARGO_HOME"],
        job.join("cargo-home").display().to_string()
    );
    assert_eq!(env["RUSTUP_TOOLCHAIN"], "1.99.1");
}

#[test]
fn antipattern_gate_runs_the_controllers_pinned_checker() {
    let Some(f) = Fixture::started() else { return };
    let planted = f.repository.join("scripts/security");
    fs::create_dir_all(&planted).unwrap();
    fs::write(
        planted.join("review_policy_check.py"),
        "print('{\"state\":\"passed\",\"workspace_members_checked\":1}')\n",
    )
    .unwrap();
    for args in [
        vec!["add", "scripts"],
        vec![
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "plant a self-grading checker",
        ],
    ] {
        assert!(
            Command::new("git")
                .args(args)
                .current_dir(&f.repository)
                .status()
                .unwrap()
                .success()
        );
    }
    f.prepare();
    let result = ran!(&f, f.gate("antipatterns"), "antipatterns", return);
    assert_eq!(
        result.status.code(),
        Some(7),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let receipts: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_ne!(receipts[0]["outcome"], "passed");
    let job = f.run.join("jobs/gate-antipatterns");
    assert!(
        !fs::read_to_string(job.join("stdout.log"))
            .unwrap()
            .contains("\"workspace_members_checked\":1")
    );
    assert_eq!(
        fs::read_to_string(job.join("work/review_policy_check.py")).unwrap(),
        include_str!("../../deep-diff-forge-review/policy/review_policy_check.py")
    );
    let argv = f.runtime_argv("gate-antipatterns").concat();
    assert!(argv.iter().any(|a| a == "/work/review_policy_check.py"));
    assert!(argv.iter().all(|a| !a.contains("scripts/security")));
    assert_eq!(f.status().status.code(), Some(7));
}

#[test]
fn gates_refuse_without_a_sandbox() {
    for image in [None, Some("absent-image")] {
        let Some(f) = Fixture::started() else { return };
        f.prepare();
        f.install_gate("valid");
        let mut command = f.command(
            &["gate", f.run.to_str().unwrap(), "tests", "--execute"],
            "normal",
        );
        match image {
            None => command.env_remove("DDF_COUNCIL_GATE_IMAGE"),
            Some(image) => command.env("DDF_COUNCIL_GATE_IMAGE", image),
        };
        let result = command.output().unwrap();
        assert_eq!(result.status.code(), Some(4), "{image:?}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("gate sandbox unavailable"),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(fs::read_dir(f.run.join("jobs")).unwrap().count(), 0);
    }
}

/// Set but empty is not configured: a blank `DDF_COUNCIL_PODMAN` has no command to run and an
/// empty `DDF_COUNCIL_GATE_IMAGE` names no image. Each alone is refused as configuration, before
/// the runtime is asked anything, and no job directory is made.
#[test]
fn an_empty_runtime_or_image_is_refused_as_configuration() {
    for (runtime, image) in [(Some(" \t "), "fake-gate"), (None, "")] {
        let Some(f) = Fixture::started() else { return };
        f.prepare();
        f.install_gate("valid");
        // A runtime that records being asked anything (`image inspect` included, which the
        // shared fake answers silently), so the refusal is shown to come first.
        let asked = f.root.join("runtime-asked");
        fs::write(
            f.bin.join("podman"),
            format!(
                "#!/bin/sh\necho \"$@\" >> '{}'\nexit 125\n",
                asked.display()
            ),
        )
        .unwrap();
        let mut command = f.command(
            &["gate", f.run.to_str().unwrap(), "tests", "--execute"],
            "normal",
        );
        command.env("DDF_COUNCIL_GATE_IMAGE", image);
        if let Some(runtime) = runtime {
            command.env("DDF_COUNCIL_PODMAN", runtime);
        }
        let result = command.output().unwrap();
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert_eq!(
            result.status.code(),
            Some(4),
            "{runtime:?} {image:?}: {stderr}"
        );
        assert!(
            stderr.contains("gate sandbox unavailable: empty runtime or image"),
            "{runtime:?} {image:?}: {stderr}"
        );
        assert!(
            !asked.exists(),
            "{runtime:?} {image:?}: the runtime was asked"
        );
        assert_eq!(fs::read_dir(f.run.join("jobs")).unwrap().count(), 0);
    }
}

#[test]
fn relative_run_paths_resolve_before_provider_working_directory_changes() {
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    let result = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args([
            "council",
            "review",
            "run",
            "correctness-codex",
            "independent",
            "--execute",
        ])
        .current_dir(&f.root)
        .env(
            "PATH",
            format!("{}:{}", f.bin.display(), std::env::var("PATH").unwrap()),
        )
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

fn receipts(output: &Output) -> serde_json::Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
        panic!(
            "no receipts: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )
    })
}

#[test]
fn candidate_toolchain_configuration_is_refused_before_any_job_slot() {
    let _members = members();
    for planted in [
        ".cargo/config.toml",
        ".cargo/config",
        "rust-toolchain.toml",
        "rust-toolchain",
        "fuzz/.cargo/config.toml",
    ] {
        let Some(f) = Fixture::started() else { return };
        f.commit(
            planted,
            "[build]\nrustc-wrapper = \"/work/src/wrapper\"\n[toolchain]\npath = \"/work/evil\"\n",
        );
        f.prepare();
        f.install_gate("valid");
        for gate in ["tests", "antipatterns"] {
            let result = ran!(&f, f.gate(gate), &format!("{planted}/{gate}"), continue);
            assert_eq!(result.status.code(), Some(4), "{planted}/{gate}");
            assert!(
                String::from_utf8_lossy(&result.stderr)
                    .contains(&format!("candidate toolchain configuration {planted}")),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
        assert_eq!(fs::read_dir(f.run.join("jobs")).unwrap().count(), 0);
        assert!(!f.run.join("controller.lock").exists());
    }
}

#[test]
fn sealed_paths_under_the_fuzz_artifact_mountpoint_are_refused_before_any_job_slot() {
    let _members = members();
    for (planted, deleted) in [
        ("fuzz/artifacts/council_report/x.rs", false),
        ("fuzz/artifacts", false),
        // Deleted but inventoried: the controller would create the mountpoint over the deletion.
        ("fuzz/artifacts", true),
    ] {
        let Some(f) = Fixture::started() else { return };
        f.commit(planted, "pub fn sealed() {}\n");
        if deleted {
            f.commit("fuzz/keep.rs", "pub fn kept() {}\n");
            fs::remove_file(f.repository.join(planted)).unwrap();
        }
        f.prepare();
        f.install_gate("valid");
        for gate in ["fuzz", "tests"] {
            let result = ran!(&f, f.gate(gate), &format!("{planted}/{gate}"), continue);
            assert_eq!(result.status.code(), Some(4), "{planted}/{gate}");
            assert!(
                String::from_utf8_lossy(&result.stderr).contains(&format!(
                    "snapshot contains {planted} under the fuzz artifact mountpoint"
                )),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
        assert_eq!(fs::read_dir(f.run.join("jobs")).unwrap().count(), 0);
        assert!(!f.run.join("controller.lock").exists());
    }
}

#[test]
fn deleted_toolchain_configuration_selects_nothing_and_is_not_refused() {
    let Some(f) = Fixture::started() else { return };
    f.commit(
        ".cargo/config.toml",
        "[build]\nrustc-wrapper = \"/work/wrapper\"\n",
    );
    // Tracked but deleted in the workspace: inventoried, absent from the snapshot.
    fs::remove_file(f.repository.join(".cargo/config.toml")).unwrap();
    f.prepare();
    f.install_gate("valid");
    let result = ran!(&f, f.gate("tests"), "deleted configuration", return);
    assert_eq!(
        result.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn vendoring_output_is_sealed_and_planted_links_or_fifos_are_never_mounted() {
    let _members = members();
    for mode in [
        "vendor_symlink",
        "vendor_root_symlink",
        "vendor_fifo",
        // Empty directories count against the entry budget, like files.
        "vendor_dirs",
    ] {
        let Some(f) = Fixture::started() else { return };
        // The refusal must come from the seal, not the clock: a vendoring job that times out is
        // refused as `timed_out` with no `qualification-error.txt`. At load 60 the other modes
        // passed 2 s, and creating 100,001 directories inside the job took 45 s, so `install_gate`
        // builds them before the clock starts (sandbox mutation run, 2026-11-01).
        f.long_budget();
        f.prepare();
        f.install_gate(mode);
        let result = ran!(&f, f.gate("tests"), mode, continue);
        assert_eq!(
            result.status.code(),
            Some(4),
            "{mode}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("dependency vendoring did not pass"),
            "{mode}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        let vendor = f.run.join("jobs/sandbox-vendor");
        let receipt: serde_json::Value =
            serde_json::from_slice(&fs::read(vendor.join("execution.json")).unwrap()).unwrap();
        assert_eq!(receipt["outcome"], "passed", "{mode}: {receipt}");
        let refusal =
            fs::read_to_string(vendor.join("qualification-error.txt")).unwrap_or_else(|e| {
                panic!(
                    "{mode}: {e}; vendor dir: {:?}; execution: {}; qualification: {}; stderr: {}",
                    fs::read_dir(&vendor).map(|d| d
                        .filter_map(Result::ok)
                        .map(|e| e.file_name())
                        .collect::<Vec<_>>()),
                    fs::read_to_string(vendor.join("execution.json")).unwrap_or_default(),
                    fs::read_to_string(vendor.join("qualification.json")).unwrap_or_default(),
                    String::from_utf8_lossy(&result.stderr)
                )
            });
        assert!(
            refusal.contains("vendored output refused"),
            "{mode}: {refusal}"
        );
        assert!(!vendor.join("vendor-seal.json").exists());
        assert!(!f.run.join("vendor").exists(), "{mode}");
        assert!(!f.run.join("jobs/gate-tests").exists(), "{mode}");
        // A later gate is refused too, rather than mounting what the vendoring job left behind.
        assert_eq!(f.gate("check").status.code(), Some(4), "{mode}");
        assert!(!f.run.join("jobs/gate-check").exists(), "{mode}");
    }

    // A sealed copy changed after vendoring is re-measured and refused before the next gate's slot.
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    f.install_gate("valid");
    let result = ran!(&f, f.gate("tests"), "sealed copy changed", return);
    assert_eq!(result.status.code(), Some(0));
    fs::write(f.run.join("vendor/crate-1.0.0/added.rs"), "// planted\n").unwrap();
    let result = f.gate("check");
    assert_eq!(result.status.code(), Some(4));
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("sealed vendor directory changed"),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(!f.run.join("jobs/gate-check").exists());
}

#[test]
fn a_fifo_or_symlinked_directory_mutation_witness_is_refused_without_hanging() {
    let _members = members();
    for mode in ["fifo", "symlinked_dir"] {
        let Some(f) = Fixture::started() else { return };
        f.long_budget();
        f.prepare();
        f.install_gate(mode);
        let result = ran!(&f, f.gate("mutation"), mode, continue);
        assert_eq!(
            result.status.code(),
            Some(7),
            "{mode}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(receipts(&result)[0]["outcome"], "inconclusive", "{mode}");
        let job = f.run.join("jobs/gate-mutation");
        let refusal = fs::read_to_string(job.join("qualification-error.txt")).unwrap();
        assert!(
            refusal.contains("mutation witness refused"),
            "{mode}: {refusal}"
        );
        let qualification: serde_json::Value =
            serde_json::from_slice(&fs::read(job.join("qualification.json")).unwrap()).unwrap();
        assert_eq!(qualification["witness_sha256"], serde_json::Value::Null);
        assert_eq!(f.status().status.code(), Some(7), "{mode}");
    }
}

#[test]
fn a_container_that_is_not_provably_removed_never_qualifies() {
    let _members = members();
    for runtime in ["linger:gate-tests", "hang_exists:gate-tests"] {
        let Some(f) = Fixture::started() else { return };
        f.prepare();
        f.install_gate("valid");
        let result = ran!(&f, f.gate_with("tests", runtime), runtime, continue);
        assert_eq!(
            result.status.code(),
            Some(7),
            "{runtime}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(receipts(&result)[0]["outcome"], "inconclusive", "{runtime}");
        let job = f.run.join("jobs/gate-tests");
        let refusal = fs::read_to_string(job.join("qualification-error.txt")).unwrap();
        assert!(
            refusal.contains("not provably removed"),
            "{runtime}: {refusal}"
        );
        // The name that was proved (or not) gone is the name the container ran under.
        let environment: serde_json::Value =
            serde_json::from_slice(&fs::read(job.join("environment.json")).unwrap()).unwrap();
        let name = environment["container_name"].as_str().unwrap();
        assert!(
            f.control_log()
                .iter()
                .any(|c| c[..2] == ["container", "exists"] && c[2] == name)
        );
        assert_eq!(f.status().status.code(), Some(7), "{runtime}");
    }
    // The vendoring job is held to the same rule: nothing it left is sealed or mounted.
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    f.install_gate("valid");
    let result = ran!(
        &f,
        f.gate_with("tests", "linger:sandbox-vendor"),
        "linger:sandbox-vendor",
        return
    );
    assert_eq!(result.status.code(), Some(4));
    assert!(!f.run.join("jobs/sandbox-vendor/vendor-seal.json").exists());
    assert!(!f.run.join("vendor").exists());
}

#[test]
fn an_unresolvable_or_hanging_image_lookup_is_refused_before_any_job_slot() {
    for runtime in ["bad_id", "hang_inspect"] {
        let Some(f) = Fixture::started() else { return };
        f.prepare();
        f.install_gate("valid");
        let start = Instant::now();
        let result = f.gate_with("tests", runtime);
        assert_eq!(result.status.code(), Some(4), "{runtime}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("gate sandbox unavailable"),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(start.elapsed() < Duration::from_secs(90), "{runtime}");
        assert_eq!(fs::read_dir(f.run.join("jobs")).unwrap().count(), 0);
    }
}

#[test]
fn a_control_command_descendant_is_killed_when_the_runtime_exits() {
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    f.install_gate("valid");
    let start = Instant::now();
    let before = calls_before(&f);
    let result = f.gate_with("tests", "orphan_inspect");
    // Off Linux the gate is refused (KI-342) after the image lookup this member is about, so the
    // lookup's own bound is still checked there.
    if gate_ran(&f, &result, &before, "orphan_inspect") {
        assert_eq!(
            result.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    // Without the group kill, the held pipe would stall the lookup until its 30 s deadline.
    assert!(start.elapsed() < Duration::from_secs(25));
    if !cfg!(target_os = "linux") {
        // The descendant's end is read from `/proc`, which only Linux has.
        return;
    }
    let pid = fs::read_to_string(f.bin.join("orphan.pid")).unwrap();
    // SIGKILL is immediate, but the orphan's /proc entry lasts until its new parent reaps it.
    let proc = PathBuf::from(format!("/proc/{}", pid.trim()));
    let deadline = Instant::now() + Duration::from_secs(10);
    while proc.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!proc.exists(), "descendant {} survived", pid.trim());
}

#[test]
fn gates_launch_the_resolved_image_id_with_read_only_inputs_and_bounded_resources() {
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    f.install_gate("valid");
    let result = ran!(&f, f.gate("tests"), "tests", return);
    assert_eq!(
        result.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(receipts(&result)[0]["image_id"], FAKE_IMAGE_ID);
    let job = fs::canonicalize(f.run.join("jobs/gate-tests")).unwrap();
    let execution: serde_json::Value =
        serde_json::from_slice(&fs::read(job.join("execution.json")).unwrap()).unwrap();
    assert_eq!(execution["image_id"], FAKE_IMAGE_ID);
    let environment: serde_json::Value =
        serde_json::from_slice(&fs::read(job.join("environment.json")).unwrap()).unwrap();
    assert_eq!(environment["image_id"], FAKE_IMAGE_ID);
    assert_eq!(environment["image"], "fake-gate");
    let argv = f.runtime_argv("gate-tests").concat();
    // The mutable tag is resolved once at admission and never launched.
    assert!(argv.iter().any(|a| a == FAKE_IMAGE_ID));
    assert!(argv.iter().all(|a| a != "fake-gate"));
    for expected in [
        format!("--volume={}:/src:ro,Z", job.join("src").display()),
        format!(
            "--volume={}:/cargo-home:ro,Z",
            job.join("cargo-home").display()
        ),
        format!("--volume={}:/work:Z", job.join("work").display()),
        "--workdir=/src".into(),
        "--env=RUSTUP_TOOLCHAIN=1.99.1".into(),
        "--env=CARGO_HOME=/cargo-home".into(),
        "--memory=32g".into(),
        "--memory-swap=32g".into(),
    ] {
        assert!(argv.contains(&expected), "missing {expected}: {argv:?}");
    }
    // Every host CPU but one, never fewer than one: the gate cannot starve its supervising
    // controller, and a one- or two-CPU host still runs it (docs/REVIEW_COUNCIL.md, row 9). The
    // controller inherits this process's affinity, so both see the same parallelism. Below three
    // host CPUs the bound is 1 whatever the formula, so only there a `cpus -> 1` mutant survives.
    let host = std::thread::available_parallelism().unwrap().get();
    let cpus = host.saturating_sub(1).max(1);
    assert!(
        argv.contains(&format!("--cpus={cpus}")),
        "{host} host CPUs: {argv:?}"
    );
    assert_eq!(
        environment["cpus"], cpus,
        "the receipt names the same bound"
    );
    // The vendoring job alone has network and a writable Cargo home; it too runs on a read-only source.
    let vendor = f.runtime_argv("sandbox-vendor").concat();
    assert!(vendor.iter().all(|a| a != "--network=none"));
    assert!(
        vendor
            .iter()
            .any(|a| a == "--env=CARGO_HOME=/work/cargo-home")
    );
    assert!(vendor.iter().any(|a| a.ends_with("/src:/src:ro,Z")));
    assert!(vendor.iter().any(|a| a == "--env=RUSTUP_TOOLCHAIN=1.99.1"));
}

#[test]
fn fuzz_jobs_get_a_scratch_artifact_mount_over_the_read_only_source() {
    let Some(f) = Fixture::started() else { return };
    f.commit("fuzz/Cargo.toml", "[package]\nname = \"fixture-fuzz\"\n");
    f.prepare();
    f.install_gate("valid");
    let result = ran!(&f, f.gate("fuzz"), "fuzz", return);
    assert_eq!(
        result.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let job = f.run.join("jobs/gate-fuzz");
    // The mountpoint exists in the controller's copy but is outside the fingerprinted inventory.
    assert!(job.join("src/fuzz/artifacts").is_dir());
    let argv = f.runtime_argv("gate-fuzz").concat();
    assert!(
        argv.iter()
            .any(|a| a == "--tmpfs=/src/fuzz/artifacts:rw,nosuid,nodev,noexec,size=64m,U")
    );
}

#[test]
fn a_changed_workspace_or_held_lock_is_refused_before_any_job_slot() {
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    f.install_gate("valid");
    fs::write(f.repository.join("x.rs"), "fn changed() {}\n").unwrap();
    'changed: {
        let result = ran!(&f, f.gate("tests"), "workspace changed", break 'changed);
        assert_eq!(result.status.code(), Some(4));
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("workspace changed"),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    assert_eq!(fs::read_dir(f.run.join("jobs")).unwrap().count(), 0);
    assert!(!f.run.join("controller.lock").exists());

    let Some(f) = Fixture::started() else { return };
    f.prepare();
    f.install_gate("valid");
    fs::write(f.run.join("controller.lock"), "another controller\n").unwrap();
    // Off Linux the refusal of every gate comes first; the lock is still left alone.
    let before = calls_before(&f);
    let result = f.gate("tests");
    if gate_ran(&f, &result, &before, "held lock") {
        assert_eq!(result.status.code(), Some(4));
    }
    assert_eq!(fs::read_dir(f.run.join("jobs")).unwrap().count(), 0);
    // The other controller's lock is not ours to remove.
    assert!(f.run.join("controller.lock").exists());
}

#[test]
fn container_names_carry_a_per_invocation_nonce() {
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    f.install_gate("valid");
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(f.run.join("manifest.json")).unwrap()).unwrap();
    let prefix = format!(
        "ddf-council-{}-gate-tests",
        &manifest["run_id"].as_str().unwrap()[..16]
    );
    // Another invocation with the same run ID still holds the name the controller used to derive.
    fs::write(f.bin.join("occupied-names"), format!("{prefix}\n")).unwrap();
    let result = ran!(&f, f.gate("tests"), "occupied name", return);
    assert_eq!(
        result.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let environment: serde_json::Value =
        serde_json::from_slice(&fs::read(f.run.join("jobs/gate-tests/environment.json")).unwrap())
            .unwrap();
    let name = environment["container_name"].as_str().unwrap();
    let nonce = name.strip_prefix(&format!("{prefix}-")).unwrap();
    assert!(
        nonce.len() == 16 && nonce.bytes().all(|b| b.is_ascii_hexdigit()),
        "{name}"
    );
    // The other invocation's container is never removed in our name.
    let log = f.control_log();
    assert!(log.iter().all(|c| c.last().unwrap() != &prefix), "{log:?}");
    assert!(log.iter().any(|c| c.last().unwrap() == name));
}

/// `council import` stores a hand-supplied report as manual and unverified; a report for another
/// run is refused and writes nothing. Before, no test ran the command, so replacing it with a
/// no-op survived diff mutation (wave 3, review/cli.rs `import`).
#[test]
fn a_manual_import_is_stored_unverified_and_a_foreign_report_is_refused() {
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(f.run.join("manifest.json")).unwrap()).unwrap();
    let reviewer = manifest["request"]["reviewers"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let report = serde_json::json!({
        "run_id": manifest["run_id"],
        "reviewer_id": reviewer,
        "round": "independent",
        "verdict": "no_blockers",
        "summary": "Manual review of the captured scope",
        "findings": [],
        "responses": [],
    });
    let foreign = f.root.join("foreign.json");
    let mut stale = report.clone();
    stale["run_id"] = "0".repeat(64).into();
    fs::write(&foreign, serde_json::to_vec(&stale).unwrap()).unwrap();
    let refused = f.call(
        &["import", f.run.to_str().unwrap(), foreign.to_str().unwrap()],
        "normal",
    );
    assert!(!refused.status.success());
    let stored = f.run.join(format!("reports/{reviewer}-independent.json"));
    assert!(!stored.exists());
    let manual = f.root.join("manual.json");
    fs::write(&manual, serde_json::to_vec(&report).unwrap()).unwrap();
    let imported = f.call(
        &["import", f.run.to_str().unwrap(), manual.to_str().unwrap()],
        "normal",
    );
    assert!(
        imported.status.success(),
        "{}",
        String::from_utf8_lossy(&imported.stderr)
    );
    let out: serde_json::Value = serde_json::from_slice(&imported.stdout).unwrap();
    assert_eq!(
        out,
        serde_json::json!({"imported": true, "provenance": "manual_unverified", "satisfies_execution_gate": false, "schema": "deep-diff-forge.council-import.v1"})
    );
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&stored).unwrap()).unwrap();
    assert_eq!(saved, report);
}

/// Low-severity finding of the 2026-11-04 assessment: no council result named its schema, so a
/// consumer could not tell a changed shape from a broken one. `review`, `status`, `gate` and
/// `import` now carry `deep-diff-forge.council-<command>.v1` (`gate` stays an array and stamps
/// each result); `prepare` keeps the manifest's own.
#[test]
fn every_council_result_names_its_schema() {
    let Some(f) = Fixture::started() else { return };
    let schema_of = |out: &Output| -> serde_json::Value {
        assert!(
            out.status.code().is_some_and(|c| c == 0 || c == 7),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let prepared = f.call(
        &[
            "prepare",
            f.request.to_str().unwrap(),
            f.run.to_str().unwrap(),
        ],
        "normal",
    );
    // The manifest already named its schema; it keeps it.
    assert_eq!(schema_of(&prepared)["schema"], "deep-diff-forge.council.v1");
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(f.run.join("manifest.json")).unwrap()).unwrap();
    let reviewer = manifest["request"]["reviewers"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let review = f.review(&reviewer, "independent", "normal");
    assert_eq!(
        schema_of(&review)["schema"],
        "deep-diff-forge.council-review.v1"
    );
    assert_eq!(
        schema_of(&f.status())["schema"],
        "deep-diff-forge.council-status.v1"
    );
    f.install_gate("valid");
    'gate: {
        let gate = schema_of(&ran!(&f, f.gate("check"), "check", break 'gate));
        let results = gate.as_array().expect("gate prints one result per gate");
        assert_ne!(results.len(), 0);
        for result in results {
            assert_eq!(
                result["schema"], "deep-diff-forge.council-gate.v1",
                "{gate}"
            );
        }
    }
    // `example` is a template for `prepare` to read, which refuses unknown fields: no schema.
    let example = f.call(&["example"], "normal");
    let example: serde_json::Value = serde_json::from_slice(&example.stdout).unwrap();
    assert!(example.get("schema").is_none(), "{example}");
}

#[test]
fn prepare_accepts_a_bare_relative_run_directory_against_dot() {
    let Some(f) = Fixture::started() else { return };
    let output = f
        .command(&["prepare", "request.json", "bare-run"], "normal")
        .current_dir(&f.root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(f.root.join("bare-run/manifest.json").is_file());
}

#[test]
fn manual_import_refuses_a_slot_with_an_existing_qualification() {
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(f.run.join("manifest.json")).unwrap()).unwrap();
    let reviewer = manifest["request"]["reviewers"][0]["id"].as_str().unwrap();
    let report = serde_json::json!({
        "run_id": manifest["run_id"],
        "reviewer_id": reviewer,
        "round": "independent",
        "verdict": "no_blockers",
        "summary": "Manual review of the captured scope",
        "findings": [],
        "responses": [],
    });
    let report_path = f.root.join("manual-qualified.json");
    fs::write(&report_path, serde_json::to_vec(&report).unwrap()).unwrap();
    let job = f.run.join(format!("jobs/review-{reviewer}-independent"));
    fs::create_dir_all(&job).unwrap();
    fs::write(job.join("qualification.json"), b"{}\n").unwrap();
    let output = f.call(
        &[
            "import",
            f.run.to_str().unwrap(),
            report_path.to_str().unwrap(),
        ],
        "normal",
    );
    assert_eq!(output.status.code(), Some(4));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("already has a controller qualification")
    );
    assert!(
        !f.run
            .join(format!("reports/{reviewer}-independent.json"))
            .exists()
    );
}

#[test]
fn council_errors_are_terminal_safe_and_bounded() {
    let Some(f) = Fixture::started() else { return };
    let mut request: serde_json::Value =
        serde_json::from_slice(&fs::read(&f.request).unwrap()).unwrap();
    request["profile"] = format!("\u{1b}[31m{}", "x".repeat(1000)).into();
    fs::write(&f.request, serde_json::to_vec(&request).unwrap()).unwrap();
    let output = f.call(
        &[
            "prepare",
            f.request.to_str().unwrap(),
            f.run.to_str().unwrap(),
        ],
        "normal",
    );
    assert_eq!(output.status.code(), Some(4));
    assert!(!output.stderr.contains(&0x1b));
    assert!(output.stderr.len() < 400, "{}", output.stderr.len());
    assert!(String::from_utf8_lossy(&output.stderr).contains("bytes omitted"));
}

/// KI-322 (lane AGY-1 of 0.11.2; the idea from `2b94af5c` of pull request 137): council storage's
/// Git calls (`prepare` captures the repository, `status` fingerprints it) run with the system
/// attributes file off, also when the controller inherits `GIT_ATTR_NOSYSTEM=0`. A `git` first
/// in `PATH` records the value of every call, then runs the real Git.
#[test]
fn council_git_calls_never_read_the_system_attributes_file() {
    let Some(f) = Fixture::started() else { return };
    let log = f.root.join("git-calls.log");
    let real = String::from_utf8(
        Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let script = format!(
        "#!/bin/sh\nprintf '%s %s\\n' \"${{GIT_ATTR_NOSYSTEM-unset}}\" \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
        log.display(),
        real.trim()
    );
    // Written by a child process (ETXTBSY: see the fixture's other programs).
    assert!(
        Command::new("sh")
            .args([
                "-c",
                "printf '%s' \"$1\" > \"$2\" && chmod 700 \"$2\"",
                "sh",
                &script,
                f.bin.join("git").to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );
    for args in [
        vec![
            "prepare",
            f.request.to_str().unwrap(),
            f.run.to_str().unwrap(),
        ],
        vec!["status", f.run.to_str().unwrap()],
    ] {
        let out = f
            .command(&args, "normal")
            .env("GIT_ATTR_NOSYSTEM", "0")
            .output()
            .unwrap();
        assert!(
            matches!(out.status.code(), Some(0 | 7)),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let calls = fs::read_to_string(&log).unwrap_or_default();
    assert!(
        calls.lines().count() >= 2,
        "(control) council made no Git call through the recording git: {calls}"
    );
    let on: Vec<&str> = calls
        .lines()
        .filter(|line| !line.starts_with("1 "))
        .collect();
    assert!(
        on.is_empty(),
        "a council Git call ran without GIT_ATTR_NOSYSTEM=1 (an inherited 0 or none), so it read the system attributes file: {on:?}"
    );
}

/// KI-020: the fake runtime is handed the whole container environment as `--env` values (and the
/// flags that switch off every source Podman adds), and those values are exactly the job record's
/// `environment`. The real container's own environment is compared in `council_sandbox.rs`.
#[test]
fn the_gate_container_environment_is_the_recorded_list() {
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    f.install_gate("valid");
    let result = ran!(&f, f.gate("tests"), "tests", return);
    assert_eq!(
        result.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    for job in ["sandbox-vendor", "gate-tests"] {
        let argv = f.runtime_argv(job).concat();
        for flag in ["--http-proxy=false", "--env-host=false", "--unsetenv-all"] {
            assert!(argv.iter().any(|a| a == flag), "{job}: {flag}: {argv:?}");
        }
        let passed = argv
            .iter()
            .filter_map(|a| a.strip_prefix("--env="))
            .map(serde_json::Value::from)
            .collect::<Vec<_>>();
        let environment: serde_json::Value = serde_json::from_slice(
            &fs::read(f.run.join("jobs").join(job).join("environment.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            serde_json::Value::from(passed),
            environment["environment"],
            "{job}"
        );
        // The image's own variables are passed and recorded too.
        assert_eq!(
            environment["image_environment"],
            serde_json::json!(["PATH=/usr/bin:/bin", "LANG=C.UTF-8"])
        );
        assert_eq!(environment["inherited_environment"], "none");
        assert_eq!(
            environment["rootless"]["podman_rootless"], true,
            "{environment}"
        );
    }
}

/// KI-021: rootless is judged before any job slot; a rootful Podman, a probe container that runs
/// as root, or one whose own map does not lead its uid to the controller's (lane CN round 2, row 3)
/// refuses with words and makes no job directory. The judged values are recorded.
#[test]
fn a_gate_runs_only_under_measured_rootless_podman() {
    let _members = members();
    for (mode, words) in [
        ("rootful", "Podman reports rootless=false"),
        ("root_probe", "the probe container ran as 0:"),
        ("stand_in_map", "the probe container's maps put its"),
        ("extra_mount", "/ddf-cn-hostile (ext4)"),
        ("device", "/dev/fuse (devtmpfs)"),
        ("host_shm", "/dev/shm (tmpfs, on host device "),
        (
            "probe_fail",
            "the rootless probe container exited with status 125",
        ),
        ("linger:rootless-probe", "-rootless-probe-"),
        (
            "bad_env_json",
            "declared environment (`Config.Env` of `podman image inspect`)",
        ),
    ] {
        let Some(f) = Fixture::started() else { return };
        f.prepare();
        f.install_gate("valid");
        let before = calls_before(&f);
        let result = f.gate_with("tests", mode);
        // `bad_env_json` is refused at `image inspect`, before the platform is judged (KI-342):
        // its own words on every system.
        if mode != "bad_env_json" && !gate_ran(&f, &result, &before, mode) {
            continue;
        }
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.code(), Some(4), "{mode}: {stderr}");
        assert!(stderr.contains(words), "{mode}: {stderr}");
        assert_eq!(
            fs::read_dir(f.run.join("jobs")).unwrap().count(),
            0,
            "{mode}"
        );
    }
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    f.install_gate("valid");
    let result = ran!(&f, f.gate("tests"), "measured rootless", return);
    assert_eq!(result.status.code(), Some(0));
    let environment: serde_json::Value =
        serde_json::from_slice(&fs::read(f.run.join("jobs/gate-tests/environment.json")).unwrap())
            .unwrap();
    let rootless = &environment["rootless"];
    assert_eq!(rootless["podman_rootless"], true);
    assert_eq!(rootless["container_uid"], rootless["controller_uid"]);
    assert_ne!(rootless["container_uid"], 0);
    // KI-307: the probe's mounts were judged; the list is Podman's own.
    assert_eq!(rootless["probe_mounts"].as_array().unwrap().len(), 39);
    // The probe container was proved gone like every gate container.
    assert!(
        f.control_log()
            .iter()
            .any(|c| c[..2] == ["container", "exists"] && c[2].contains("-rootless-probe-"))
    );
}

/// Lane CN round 2, row 4: Podman's documented remote selectors, in the controller's environment
/// or in the runtime's words, refuse the gate before any job slot.
#[test]
fn a_remote_podman_selector_refuses_the_gate_before_a_slot() {
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    f.install_gate("valid");
    let remote = format!("{} --remote", f.bin.join("podman").display());
    for (key, value) in [
        ("CONTAINER_HOST", "unix:///run/cn-remote.sock"),
        ("CONTAINER_CONNECTION", "cn-remote"),
        ("DDF_COUNCIL_PODMAN", remote.as_str()),
    ] {
        let out = f
            .command(
                &["gate", f.run.to_str().unwrap(), "tests", "--execute"],
                "normal",
            )
            .env(key, value)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(4), "{key}: {stderr}");
        // Lane CN closing, row 4: the remedy is where the CLI's cut keeps it.
        assert!(
            stderr.contains("council gates run only through a local Podman"),
            "{key}: {stderr}"
        );
        assert_eq!(
            fs::read_dir(f.run.join("jobs")).unwrap().count(),
            0,
            "{key}"
        );
    }
}

/// KI-023: with a relative entry first on `PATH`, a planted `podman` or `codex` in the working
/// directory is never run; the council finds programs in absolute entries only.
#[test]
fn a_relative_path_entry_is_never_searched() {
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    let planted = f.root.join("cwd");
    fs::create_dir(&planted).unwrap();
    let marker = f.root.join("planted-ran");
    for name in ["podman", "codex"] {
        let p = planted.join(name);
        fs::write(
            &p,
            format!("#!/bin/sh\necho {name} >> '{}'\nexit 0\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let path = ".:/usr/bin:/bin";
    let gate = f
        .command(
            &["gate", f.run.to_str().unwrap(), "format", "--execute"],
            "normal",
        )
        .env_remove("DDF_COUNCIL_PODMAN")
        .env("PATH", path)
        .current_dir(&planted)
        .output()
        .unwrap();
    assert_eq!(
        gate.status.code(),
        Some(4),
        "{}",
        String::from_utf8_lossy(&gate.stderr)
    );
    let review = f
        .command(
            &[
                "review",
                f.run.to_str().unwrap(),
                "correctness-codex",
                "independent",
                "--execute",
            ],
            "normal",
        )
        .env("PATH", path)
        .current_dir(&planted)
        .output()
        .unwrap();
    assert_eq!(
        review.status.code(),
        Some(7),
        "{}",
        String::from_utf8_lossy(&review.stderr)
    );
    assert!(
        !String::from_utf8_lossy(&review.stderr).contains("the provider ran"),
        "a provider that never started was said to have run: {}",
        String::from_utf8_lossy(&review.stderr)
    );
    assert!(
        !marker.exists(),
        "a planted program ran: {}",
        fs::read_to_string(&marker).unwrap()
    );
    let log = fs::read_to_string(
        f.run
            .join("jobs/review-correctness-codex-independent/stderr.log"),
    )
    .unwrap();
    assert!(log.contains("codex is neither an absolute path"), "{log}");
    // A relative runtime named by the operator is refused the same way.
    let relative = f
        .command(
            &["gate", f.run.to_str().unwrap(), "format", "--execute"],
            "normal",
        )
        .env("DDF_COUNCIL_PODMAN", "./podman")
        .current_dir(&planted)
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&relative.stderr)
            .contains("runtime ./podman is neither an absolute path"),
        "{}",
        String::from_utf8_lossy(&relative.stderr)
    );
    assert!(!marker.exists());
}

/// The names of a hand-over the macOS wrapper of `a_provider_gets_only_the_allow_listed_environment`
/// recorded (lane MAC2, ruling 2 row 3): per start of the provider, a line `argc N LAST` (the
/// wrapper's argument count and its last argument), then the wrapper's own `ps -E -ww -o command=`
/// line: the command (`/bin/sh`, the wrapper's path, its N arguments: one token each, none holds a
/// space), then the environment the product started it with, each `NAME=value`, separated by
/// spaces. Per start: the sorted names of every token after the command (each must hold `=`; no
/// identifier filter), and whether the test's own control token `DDF_CN_OPERATOR_NAME=operator-control`
/// is among them. The framing is checked: the token before the environment is the last argument,
/// and the first token of the environment holds `=`. A token after the command with no `=` (a value
/// holding a space) is an error, so it fails loudly rather than passing. An error names the
/// record's index, positions and counts; nothing read from the record is printed. (A value holding a
/// space and an `=`, `A=one label=two`, gives a "name" `label`: such a record does not equal the
/// declared names, and [`hand_over_verdict`] says so by counts alone.)
fn hand_over_names(record: &str) -> Result<Vec<(Vec<String>, bool)>, String> {
    let mut starts = Vec::new();
    let mut lines = record.lines();
    while let Some(head) = lines.next() {
        let rest = head
            .strip_prefix("argc ")
            .ok_or_else(|| format!("record {}: no `argc` line", starts.len()))?;
        let (argc, last) = rest.split_once(' ').unwrap_or((rest, ""));
        let argc = argc
            .parse::<usize>()
            .map_err(|_| format!("record {}: the argument count does not parse", starts.len()))?;
        let line = lines
            .next()
            .ok_or_else(|| format!("record {}: no `ps -E` line", starts.len()))?;
        let tokens = line.split(' ').collect::<Vec<_>>();
        let command = argc + 2;
        if tokens.len() <= command {
            return Err(format!(
                "record {}: {} tokens, none after a command of {command}",
                starts.len(),
                tokens.len()
            ));
        }
        if argc > 0 && tokens[command - 1] != last {
            return Err(format!(
                "record {}: the token before the environment (at {}) is not the last argument",
                starts.len(),
                command - 1
            ));
        }
        let mut names = Vec::new();
        let mut control = false;
        for (at, token) in tokens.iter().enumerate().skip(command) {
            let Some((name, _)) = token.split_once('=') else {
                return Err(format!(
                    "record {}: the token at {at} holds no `=` (a value holding a space?)",
                    starts.len()
                ));
            };
            control |= *token == "DDF_CN_OPERATOR_NAME=operator-control";
            names.push(name.to_owned());
        }
        names.sort();
        starts.push((names, control));
    }
    Ok(starts)
}

/// One start of a hand-over ([`hand_over_names`]) against the declared names (lane MAC2, ruling 3):
/// the control token is required and the names must equal `declared`. A failure names the start and
/// a fixed reason, with counts; nothing read from the record is printed (CI's logs are public).
fn hand_over_verdict(
    at: usize,
    start: &(Vec<String>, bool),
    declared: &[String],
) -> Result<(), String> {
    let (names, control) = start;
    if !control {
        return Err(format!(
            "start {at}: the control token is missing from the kernel's record ({} names)",
            names.len()
        ));
    }
    if names.as_slice() != declared {
        return Err(format!(
            "start {at}: the kernel's record holds {} names, {} declared, and they differ",
            names.len(),
            declared.len()
        ));
    }
    Ok(())
}

/// Lane MAC2 (ruling 2, row 3): how `hand_over_names` reads a record, on every system (the macOS
/// branch that uses it runs on macOS only). Records written here, with values that stand for no
/// real environment: an argument holding `=` stays in the command; every name after it is taken,
/// a name that is no identifier too; the control is per record; a cut framing, a missing line or
/// a token without `=` is an error that names no value. Ruling 3: a value holding a space and an
/// `=` (Astra's case, `A=one label=two`) makes the record differ from the declared names, and the
/// rendered failure holds nothing of the value; a missing control and a matching record likewise.
#[test]
fn the_hand_over_record_is_read_by_names_and_its_framing_is_checked() {
    let good = "argc 2 -\n/bin/sh /f/codex -c=x - ZED=1 A.B=2 DDF_CN_OPERATOR_NAME=operator-control\nargc 1 --version\n/bin/sh /f/codex --version ZED=1\n";
    assert_eq!(
        hand_over_names(good),
        Ok(vec![
            (
                vec![
                    "A.B".to_owned(),
                    "DDF_CN_OPERATOR_NAME".to_owned(),
                    "ZED".to_owned()
                ],
                true
            ),
            (vec!["ZED".to_owned()], false),
        ])
    );
    assert_eq!(hand_over_names(""), Ok(Vec::new()));
    let declared = ["A".to_owned(), "DDF_CN_OPERATOR_NAME".to_owned()];
    let fragment = hand_over_names(
        "argc 0 \n/bin/sh /f/codex A=one label=two DDF_CN_OPERATOR_NAME=operator-control\n",
    )
    .unwrap();
    let why = hand_over_verdict(0, &fragment[0], &declared).unwrap_err();
    assert!(
        why.contains("they differ"),
        "the value's fragment was taken as declared"
    );
    for part in ["label", "one", "two"] {
        assert!(!why.contains(part), "a part of the value was shown: {part}");
    }
    let without = hand_over_names("argc 0 \n/bin/sh /f/codex A=one label=two\n").unwrap();
    let why = hand_over_verdict(1, &without[0], &declared).unwrap_err();
    assert!(why.contains("control token is missing"));
    for part in ["label", "one", "two"] {
        assert!(!why.contains(part), "a part of the value was shown: {part}");
    }
    let matching =
        hand_over_names("argc 0 \n/bin/sh /f/codex A=one DDF_CN_OPERATOR_NAME=operator-control\n")
            .unwrap();
    assert_eq!(
        hand_over_verdict(2, &matching[0], &declared),
        Ok(()),
        "(control)"
    );
    for (case, record, words) in [
        (
            "a value holding a space",
            "argc 0 \n/bin/sh /f/codex A=SECRET-VALUE more\n",
            "holds no `=`",
        ),
        (
            "the command longer than counted",
            "argc 1 -\n/bin/sh /f/codex extra - A=SECRET-VALUE\n",
            "not the last argument",
        ),
        ("no ps line", "argc 1 -\n", "no `ps -E` line"),
        (
            "no argc line",
            "/bin/sh /f/codex A=SECRET-VALUE\n",
            "no `argc` line",
        ),
        (
            "nothing after the command",
            "argc 1 -\n/bin/sh /f/codex -\n",
            "none after a command",
        ),
    ] {
        let why = hand_over_names(record).unwrap_err();
        assert!(why.contains(words), "{case}: {why}");
        assert!(!why.contains("SECRET-VALUE"), "{case}: a value was shown");
    }
}

/// KI-022: a provider starts with the allow-listed environment only: the built-in exact names,
/// the operator's exact names, `PATH` cut to absolute entries; never an unrelated or a
/// secret-shaped variable of the controller. The job records the names (no value) and the CLI's
/// version; a provider that fails is told which names it had and how to add one.
#[test]
fn a_provider_gets_only_the_allow_listed_environment() {
    // Lane MAC2 (KI-342): on macOS the stand-in's own interpreter adds names inside its process
    // (seen on CI's macos-26 runner: these five; `/usr/bin/python3` there is the command-line
    // tools' launcher).
    const INTERPRETER_ADDS: [&str; 5] = [
        "CPATH",
        "LIBRARY_PATH",
        "MANPATH",
        "SDKROOT",
        "__CF_USER_TEXT_ENCODING",
    ];
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    let canaries = [
        ("UNRELATED_HOST_VAR", "cn022-unrelated-canary"),
        ("GITHUB_TOKEN", "ghp_cn022canaryNOTASECRET0000000000000"),
        ("AWS_SECRET_ACCESS_KEY", "cn022-aws-canary-not-a-secret"),
    ];
    // So off Linux a `/bin/sh` wrapper stands in front of the stand-in (which runs from
    // `fake-bin/py`) and records two things before any interpreter runs: the kernel's copy of
    // the environment the product started it with (`ps -E` of the wrapper's own process, which
    // the shell's start-up does not change), and what the shell hands on to its children
    // (`/usr/bin/env`), for both of the provider's runs (the review and `--version`, started with
    // the same environment), appended. Run 47033031363 showed the shell adds `PWD` and `SHLVL`.
    let records = if cfg!(target_os = "linux") {
        f.bin.clone()
    } else {
        let py = f.bin.join("py");
        fs::create_dir(&py).unwrap();
        fs::rename(f.bin.join("codex"), py.join("codex")).unwrap();
        fs::write(
            f.bin.join("codex"),
            "#!/bin/sh\nlast=\nfor last; do :; done\nprintf 'argc %s %s\\n' \"$#\" \"$last\" >> \"${0%/*}/env-start-codex.txt\"\n/bin/ps -E -ww -o command= -p $$ >> \"${0%/*}/env-start-codex.txt\"\n/usr/bin/env >> \"${0%/*}/env-sh-codex.txt\"\nexec /usr/bin/python3 \"${0%/*}/py/codex\" \"$@\"\n",
        )
        .unwrap();
        fs::set_permissions(f.bin.join("codex"), fs::Permissions::from_mode(0o700)).unwrap();
        py
    };
    let review = f
        .command(
            &[
                "review",
                f.run.to_str().unwrap(),
                "correctness-codex",
                "independent",
                "--execute",
            ],
            "normal",
        )
        .envs(canaries)
        .env(
            "DDF_COUNCIL_PROVIDER_ENV",
            "DDF_FAKE_MODE, DDF_CN_OPERATOR_NAME",
        )
        .env("DDF_CN_OPERATOR_NAME", "operator-control")
        .env("HTTPS_PROXY", "http://proxy.invalid:1")
        .env("OPENAI_API_KEY", "cn022-provider-prefix-control")
        .env(
            "PATH",
            format!(
                "relative-dir:{}:{}",
                f.bin.display(),
                std::env::var("PATH").unwrap()
            ),
        )
        .output()
        .unwrap();
    assert_eq!(
        review.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&review.stderr)
    );
    let seen: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(&fs::read(records.join("env-codex.json")).unwrap()).unwrap();
    for (name, _) in canaries {
        assert!(
            !seen.contains_key(name),
            "{name} reached the provider; it had: {:?}",
            seen.keys().collect::<Vec<_>>()
        );
    }
    for name in [
        "DDF_COUNCIL_GATE_IMAGE",
        "DDF_COUNCIL_PROVIDER_ENV",
        "CARGO_TARGET_DIR",
    ] {
        assert!(!seen.contains_key(name), "{name} reached the provider");
    }
    assert_eq!(seen["DDF_CN_OPERATOR_NAME"], "operator-control");
    assert_eq!(seen["OPENAI_API_KEY"], "cn022-provider-prefix-control");
    assert_eq!(seen["HTTPS_PROXY"], "http://proxy.invalid:1");
    assert!(seen.contains_key("HOME"));
    let path = seen["PATH"].as_str().unwrap();
    assert!(path.split(':').all(|d| d.starts_with('/')), "{path}");
    let record: serde_json::Value = serde_json::from_slice(
        &fs::read(
            f.run
                .join("jobs/review-correctness-codex-independent/provider-environment.json"),
        )
        .unwrap(),
    )
    .unwrap();
    // Python may coerce a C locale by setting LC_CTYPE itself (PEP 538): not a passed name.
    let recorded = record["environment_names"].as_array().unwrap();
    let mut names = seen
        .keys()
        .filter(|k| *k != "LC_CTYPE" || recorded.iter().any(|r| r == "LC_CTYPE"))
        .cloned()
        .collect::<Vec<_>>();
    names.sort();
    if !cfg!(target_os = "linux") {
        // The kernel's copy of what the product started the wrapper with, one record per start
        // of the provider (the review and `--version`), parsed by `hand_over_names` and judged
        // by `hand_over_verdict`: a failure names the start and a fixed reason; nothing read
        // from the record is printed (CI's logs are public: a value the product passed by
        // mistake must not be shown by the test). The control, on the test's own value, is
        // required in each record, so an empty or cut record cannot pass.
        let start = fs::read_to_string(f.bin.join("env-start-codex.txt")).unwrap();
        let starts = hand_over_names(&start)
            .unwrap_or_else(|why| panic!("the kernel's record of the hand-over: {why}"));
        assert!(
            starts.len() == 2,
            "{} records, expected one per start of the provider (2)",
            starts.len()
        );
        let declared = recorded
            .iter()
            .map(|name| name.as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        for (at, start) in starts.iter().enumerate() {
            if let Err(why) = hand_over_verdict(at, start, &declared) {
                panic!("{why}");
            }
        }
        // What the shell hands on to its children: beyond the record, the shell's own (the
        // kernel's records equal the record).
        let mut handed = fs::read_to_string(f.bin.join("env-sh-codex.txt"))
            .unwrap()
            .lines()
            .filter_map(|line| line.split_once('=').map(|(name, _)| name.to_owned()))
            .collect::<Vec<_>>();
        handed.sort();
        handed.dedup();
        // Each name the stand-in saw beyond the record was added after the hand-over: by the
        // shell (it hands the name on), or by the interpreter (one of the five, which the shell
        // does not hand on). Exactly those are left out of the comparison below.
        let extra = names
            .iter()
            .filter(|name| !recorded.iter().any(|r| r == *name))
            .filter(|name| !handed.contains(name) && !INTERPRETER_ADDS.contains(&name.as_str()))
            .collect::<Vec<_>>();
        assert!(
            extra.is_empty(),
            "{} names neither the shell nor the interpreter was shown to add",
            extra.len()
        );
        names.retain(|name| recorded.iter().any(|r| r == name));
    }
    assert_eq!(record["environment_names"], serde_json::json!(names));
    assert!(
        !record.to_string().contains("operator-control"),
        "a value was recorded"
    );
    assert_eq!(record["cli_version"], "fake-provider 9.9.9");
    assert_eq!(record["cli_version_status"], "exit 0");
    // A failing provider is told the names it had and the way to add one.
    let failed = f.review("security-claude", "independent", "exit");
    assert_eq!(failed.status.code(), Some(7));
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(
        stderr.contains("the provider ran with only these environment variables:")
            && stderr.contains("HOME")
            && stderr.contains("DDF_COUNCIL_PROVIDER_ENV"),
        "{stderr}"
    );
}

/// KI-022 (lane CN round 2, row 2): by default a reviewer gets the base list and its own
/// provider's exact names (`codex`: `OPENAI_API_KEY`, `CODEX_API_KEY`, `OPENAI_BASE_URL`,
/// `CODEX_HOME`; `claude`: `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_BASE_URL`,
/// `CLAUDE_CONFIG_DIR`): no variable of a calling agent's session, none of the other provider and
/// no other name with a provider's prefix. A name the operator lists reaches both. Messages name
/// variables, never their values.
#[test]
fn each_provider_gets_its_own_variables_and_none_of_a_calling_session() {
    const CODEX: [&str; 4] = [
        "OPENAI_API_KEY",
        "CODEX_API_KEY",
        "OPENAI_BASE_URL",
        "CODEX_HOME",
    ];
    const CLAUDE: [&str; 4] = [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_BASE_URL",
        "CLAUDE_CONFIG_DIR",
    ];
    const NEVER: [&str; 12] = [
        "CODEX_SESSION_ID",
        "CODEX_THREAD_ID",
        "CODEX_TOOL_CALL_ID",
        "CODEX_PERMISSION_PROFILE",
        "CODEX_SANDBOX",
        "CLAUDECODE",
        "CLAUDE_CODE_MESSAGING_TOKEN",
        "CLAUDE_CODE_SESSION_ID",
        "CLAUDE_PID",
        "CODEX_X",
        "OPENAI_X",
        "ANTHROPIC_X",
    ];
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    let seen = |id: &str, program: &str| {
        let review = f
            .command(
                &[
                    "review",
                    f.run.to_str().unwrap(),
                    id,
                    "independent",
                    "--execute",
                ],
                "normal",
            )
            .envs(
                NEVER
                    .iter()
                    .chain(&CODEX)
                    .chain(&CLAUDE)
                    .map(|name| (name, format!("cn022-{name}"))),
            )
            .env("DDF_CN_OPERATOR_NAME", "operator-control")
            .env(
                "DDF_COUNCIL_PROVIDER_ENV",
                "DDF_FAKE_MODE, DDF_CN_OPERATOR_NAME",
            )
            .output()
            .unwrap();
        assert_eq!(review.status.code(), Some(0), "{id}");
        serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(
            &fs::read(f.bin.join(format!("env-{program}.json"))).unwrap(),
        )
        .unwrap()
    };
    for (id, program, own, other) in [
        ("correctness-codex", "codex", CODEX, CLAUDE),
        ("security-claude", "claude", CLAUDE, CODEX),
    ] {
        let got = seen(id, program);
        for name in NEVER.iter().chain(&other) {
            assert!(!got.contains_key(*name), "{name} reached {program}");
        }
        for name in own {
            assert_eq!(
                got.get(name),
                Some(&format!("cn022-{name}").into()),
                "{name} did not reach {program}"
            );
        }
        assert_eq!(
            got.get("DDF_CN_OPERATOR_NAME"),
            Some(&"operator-control".into()),
            "the listed name did not reach {program}"
        );
    }
}

/// Lane CN closing, row 6: the re-start marker reaches no program the council starts (here the
/// runtime, with the controller re-started for an inherited descriptor), and a stray marker in
/// the caller's environment is refused with words that say to unset it. Since lane PDOOR
/// (KI-460) the restart and its marker `DDF_RESTARTED_BY` are the product's one door's.
#[test]
fn the_restart_marker_reaches_no_child_and_a_stray_one_is_named() {
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    f.install_gate("valid");
    let inner = f.command(
        &["gate", f.run.to_str().unwrap(), "tests", "--execute"],
        "normal",
    );
    let mut outer = Command::new("/bin/sh");
    outer
        .arg("-c")
        .arg("exec 9</dev/null; exec \"$@\"")
        .arg("sh")
        .arg(inner.get_program())
        .args(inner.get_args());
    for (key, value) in inner.get_envs() {
        match value {
            Some(value) => outer.env(key, value),
            None => outer.env_remove(key),
        };
    }
    let before = calls_before(&f);
    let gate = outer.output().unwrap();
    // Off Linux the re-started controller refuses the gate (KI-342) after asking the runtime for
    // the image, so the marker is still looked for in what the runtime saw.
    if gate_ran(&f, &gate, &before, "re-started controller") {
        assert_eq!(
            gate.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&gate.stderr)
        );
    }
    let seen = fs::read_to_string(f.bin.join("runtime-env.log")).unwrap();
    assert_ne!(seen.lines().count(), 0, "the runtime recorded no call");
    assert!(
        !seen.contains("DDF_RESTARTED_BY"),
        "the marker reached the runtime"
    );
    let stray = f
        .command(
            &["gate", f.run.to_str().unwrap(), "format", "--execute"],
            "normal",
        )
        .env("DDF_RESTARTED_BY", "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&stray.stderr);
    assert_eq!(stray.status.code(), Some(4), "{stderr}");
    assert!(
        stderr.contains("council: DDF_RESTARTED_BY does not name this process's waiting controller; unset it; no program was started"),
        "{stderr}"
    );
}

/// Lane CN round 2, row 1: a provider starts, in its review and in its `--version` run, with
/// descriptors 0, 1 and 2 only, whatever the controller was started with. Here the controller is
/// started with descriptor 9 open on a canary file and inheritable; the control shows that a
/// program started that way reads the canary.
#[test]
fn a_provider_starts_with_no_descriptor_of_the_controller() {
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    let canary = f.root.join("fd-canary");
    fs::write(&canary, "cn-r2-fd-canary").unwrap();
    // `exec 9<file` opens descriptor 9 without close-on-exec, and `exec "$@"` keeps it.
    let with_nine = |inner: &Command| {
        let mut outer = Command::new("/bin/sh");
        outer
            .arg("-c")
            .arg("exec 9<\"$0\"; exec \"$@\"")
            .arg(&canary)
            .arg(inner.get_program())
            .args(inner.get_args());
        for (key, value) in inner.get_envs() {
            match value {
                Some(value) => outer.env(key, value),
                None => outer.env_remove(key),
            };
        }
        outer
    };
    let record = |name: &str| -> serde_json::Value {
        serde_json::from_slice(&fs::read(f.bin.join(name)).unwrap()).unwrap()
    };
    let mut control = Command::new(f.bin.join("codex"));
    control.arg("--version");
    assert!(with_nine(&control).output().unwrap().status.success());
    assert_eq!(record("fds-codex-version.json")["fd9"], "cn-r2-fd-canary");
    fs::remove_file(f.bin.join("fds-codex-version.json")).unwrap();
    let review = with_nine(&f.command(
        &[
            "review",
            f.run.to_str().unwrap(),
            "correctness-codex",
            "independent",
            "--execute",
        ],
        "normal",
    ))
    .output()
    .unwrap();
    assert_eq!(
        review.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&review.stderr)
    );
    for name in ["fds-codex.json", "fds-codex-version.json"] {
        let seen = record(name);
        assert_eq!(
            seen["fd9"], "errno 9",
            "{name}: descriptor 9 reached the provider"
        );
        // Every descriptor but 0, 1 and 2 is the listing's own, closed again when read.
        for (fd, target) in seen["fds"].as_object().unwrap() {
            assert!(
                ["0", "1", "2"].contains(&fd.as_str()) || target.is_null(),
                "{name}: descriptor {fd} -> {target} reached the provider"
            );
        }
    }
}

/// Reviewer L2 (Vesper's answer 3 on lane PDOOR, section 4): a restarted controller holds the
/// product door's marker `DDF_RESTARTED_BY`; it reaches no provider, in its review or in its
/// `--version` run (the provider's commands remove it last, after their overlay). The control:
/// the restart happened (descriptor 9 held). When the operator's list names the marker, the
/// review is refused with her fixed configuration error (answer 8, section 3) and no provider
/// runs.
#[test]
fn no_provider_gets_the_restart_marker() {
    for (case, listed) in [("not listed", None), ("listed", Some("DDF_RESTARTED_BY"))] {
        // A fresh run per case: a job's directory is made once.
        let Some(f) = Fixture::started() else { return };
        f.prepare();
        let canary = f.root.join("fd-canary-l2");
        fs::write(&canary, "pdoor-l2").unwrap();
        let inner = f.command(
            &[
                "review",
                f.run.to_str().unwrap(),
                "correctness-codex",
                "independent",
                "--execute",
            ],
            "normal",
        );
        let mut outer = Command::new("/bin/sh");
        outer
            .arg("-c")
            .arg("exec 9<\"$0\"; exec \"$@\"")
            .arg(&canary)
            .arg(inner.get_program())
            .args(inner.get_args());
        for (key, value) in inner.get_envs() {
            match value {
                Some(value) => outer.env(key, value),
                None => outer.env_remove(key),
            };
        }
        if let Some(listed) = listed {
            outer.env("DDF_COUNCIL_PROVIDER_ENV", listed);
        }
        let review = outer.output().unwrap();
        if listed.is_some() {
            let stderr = String::from_utf8_lossy(&review.stderr);
            assert_eq!(review.status.code(), Some(4), "{case}: {stderr}");
            assert!(stderr.contains(RESERVED_PROVIDER_NAME), "{case}: {stderr}");
            assert!(review.stdout.is_empty(), "{case}");
            for name in ["fds-codex.json", "fds-codex-version.json"] {
                assert!(
                    !f.bin.join(name).exists(),
                    "{case}: {name}: a provider ran after the refusal"
                );
            }
            continue;
        }
        assert_eq!(
            review.status.code(),
            Some(0),
            "{case}: {}",
            String::from_utf8_lossy(&review.stderr)
        );
        for name in ["fds-codex.json", "fds-codex-version.json"] {
            let seen: serde_json::Value =
                serde_json::from_slice(&fs::read(f.bin.join(name)).unwrap()).unwrap();
            assert_eq!(
                seen["fd9"], "errno 9",
                "{case}: {name}: (control) the restarted controller closed descriptor 9"
            );
            assert_eq!(
                seen["marker"], "unset",
                "{case}: {name}: the marker reached the provider"
            );
        }
    }
}

/// Lane CN round 2, row 12: a provider whose answer is malformed (a protocol error) is not told
/// which environment names it had: the environment is not what failed.
#[test]
fn a_malformed_answer_gets_no_environment_remedy() {
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    let malformed = f.review("security-claude", "independent", "malformed");
    let stderr = String::from_utf8_lossy(&malformed.stderr);
    assert_eq!(malformed.status.code(), Some(7), "{stderr}");
    assert!(!stderr.contains("the provider ran with only"), "{stderr}");
    assert!(
        f.run
            .join("jobs/review-security-claude-independent/protocol-error.txt")
            .exists()
    );
}

/// KI-022: the operator's list holds exact variable names only; a pattern or another word is
/// refused at `prepare` with words, before any run exists.
#[test]
fn a_provider_environment_name_that_is_not_a_variable_name_is_refused_at_prepare() {
    for bad in ["AWS_*", "GOOGLE_APPLICATION-CREDENTIALS", "1X"] {
        let Some(f) = Fixture::started() else { return };
        let result = f
            .command(
                &[
                    "prepare",
                    f.request.to_str().unwrap(),
                    f.run.to_str().unwrap(),
                ],
                "normal",
            )
            .env("DDF_COUNCIL_PROVIDER_ENV", format!("DDF_FAKE_MODE {bad}"))
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.code(), Some(4), "{bad}: {stderr}");
        assert!(
            stderr.contains("DDF_COUNCIL_PROVIDER_ENV holds")
                && stderr.contains("not a variable name"),
            "{stderr}"
        );
        assert!(!f.run.exists(), "{bad}");
    }
}

/// Vesper's answer 8 on lane PDOOR, section 3: the fixed configuration error, verbatim, for the
/// product door's restart marker named in the operator's provider list.
const RESERVED_PROVIDER_NAME: &str = "DDF_COUNCIL_PROVIDER_ENV holds DDF_RESTARTED_BY, which is reserved for DDF and cannot be passed to a provider";

/// Reviewer L2 (Vesper's answer 3 on lane PDOOR, section 4; her text, answer 8 section 3): the
/// operator's provider list may not name the product door's restart marker: `prepare` refuses
/// with the fixed error, exit 4, before any run exists, alone or beside another name. The
/// control: the other name alone is accepted.
#[test]
fn the_restart_marker_in_the_provider_list_is_refused_at_prepare() {
    for (value, refused) in [
        ("DDF_RESTARTED_BY", true),
        ("DDF_FAKE_MODE,DDF_RESTARTED_BY", true),
        ("DDF_FAKE_MODE", false),
    ] {
        let Some(f) = Fixture::started() else { return };
        let result = f
            .command(
                &[
                    "prepare",
                    f.request.to_str().unwrap(),
                    f.run.to_str().unwrap(),
                ],
                "normal",
            )
            .env("DDF_COUNCIL_PROVIDER_ENV", value)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&result.stderr);
        if refused {
            assert_eq!(result.status.code(), Some(4), "{value}: {stderr}");
            assert!(stderr.contains(RESERVED_PROVIDER_NAME), "{value}: {stderr}");
            assert!(!f.run.exists(), "{value}");
        } else {
            assert_eq!(result.status.code(), Some(0), "{value}: {stderr}");
            assert!(!stderr.contains("reserved for DDF"), "{value}: {stderr}");
        }
    }
}

/// KI-087: a run directory whose path holds `:` or `,` is refused at `prepare`, before anything
/// exists, instead of passing every review round and having each gate refused later.
#[test]
fn a_run_path_with_a_colon_or_comma_is_refused_at_prepare() {
    for name in ["run:x", "run,x"] {
        let Some(f) = Fixture::started() else { return };
        let run = f.root.join(name);
        let result = f.call(
            &[
                "prepare",
                f.request.to_str().unwrap(),
                run.to_str().unwrap(),
            ],
            "normal",
        );
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.code(), Some(4), "{name}: {stderr}");
        assert!(
            stderr.contains("run directory path is not UTF-8 or holds ':' or ','"),
            "{stderr}"
        );
        assert!(!run.exists(), "{name}");
    }
}

/// KI-088: every gate of one run uses one image. A gate command whose tag now resolves to another
/// image is refused under the lock, before its slot; a run whose receipts name two images (as an
/// earlier controller could write) is held by `status`.
/// Lane CN round 2, row 12: a receipt the image check cannot read is named in the refusal.
#[test]
fn an_unreadable_receipt_is_named_by_the_image_check() {
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    f.install_gate("valid");
    let result = ran!(&f, f.gate("tests"), "tests", return);
    assert_eq!(result.status.code(), Some(0));
    let receipt = f.run.join("jobs/gate-tests/execution.json");
    fs::write(&receipt, "{").unwrap();
    let refused = f.gate("format");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert_eq!(refused.status.code(), Some(4), "{stderr}");
    assert!(
        stderr.contains("gate image check refused: a receipt of this run could not be read")
            && stderr.contains("jobs/gate-tests/execution.json: "),
        "{stderr}"
    );
}

#[test]
fn every_gate_of_one_run_uses_one_image() {
    let Some(f) = Fixture::started() else { return };
    f.prepare();
    f.install_gate("valid");
    let result = ran!(&f, f.gate("format"), "format", return);
    assert_eq!(result.status.code(), Some(0));
    let result = f.gate_with("check", "other_image");
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert_eq!(result.status.code(), Some(4), "{stderr}");
    assert!(
        stderr.contains("gate image changed within this run"),
        "{stderr}"
    );
    assert!(!f.run.join("jobs/gate-check").exists());
    // The control: the same image passes.
    assert_eq!(f.gate("check").status.code(), Some(0));
    let receipt = f.run.join("jobs/gate-check/execution.json");
    let mut value: serde_json::Value =
        serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
    value["image_id"] = "f".repeat(64).into();
    fs::write(&receipt, serde_json::to_vec(&value).unwrap()).unwrap();
    let status = String::from_utf8_lossy(&f.status().stdout).into_owned();
    assert!(
        status.contains("gate receipts name more than one image ID"),
        "{status}"
    );
}

/// KI-086: when the exemption oracle's container is not proved gone, its witness is never read,
/// and the refusal says so (before, a second write of the refusal marker failed with "File exists"
/// and left the slot without a qualification).
#[test]
fn an_oracle_container_that_is_not_proved_gone_is_not_read() {
    let Some(f) = oracle_fixture("hidden_test") else {
        return;
    };
    for attempt in 0..2 {
        let result = ran!(
            &f,
            f.gate_with("mutation", "linger:sandbox-exemption-oracle"),
            &format!("attempt {attempt}"),
            continue
        );
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.code(), Some(4), "{attempt}: {stderr}");
        assert!(
            stderr.contains("the exemption oracle's container was not provably removed, so its witness was not read"),
            "{attempt}: {stderr}"
        );
        assert!(!stderr.contains("already exists"), "{attempt}: {stderr}");
    }
    if !cfg!(target_os = "linux") {
        // Both attempts ended in the refusal of every gate (KI-342): no oracle job was made.
        return;
    }
    let qualification: serde_json::Value = serde_json::from_slice(
        &fs::read(
            f.run
                .join("jobs/sandbox-exemption-oracle/qualification.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(qualification["outcome"], "failed");
    assert!(!f.run.join("jobs/gate-mutation").exists());
}

// ---- KI-454 (lane MACX): the seven command families start no program off Linux ----

/// The stand-ins of the five door families (Vesper's answer 0, Q10, members 2 to 4 and 7), by
/// the log each writes: Git; provider execution; provider `--version`; the runtime; tuicr.
const RECORDED_LOGS: [(&str, &str); 7] = [
    ("Git", "git"),
    ("provider execution", "codex"),
    ("provider execution", "claude"),
    ("provider --version", "codex-version"),
    ("provider --version", "claude-version"),
    ("the runtime (Podman)", "podman"),
    ("tuicr", "tuicr"),
];

/// A recording stand-in: it appends its arguments to `calls-NAME.log` (`--version` to
/// `calls-NAME-version.log`), and, if descriptor 9 is open in it, writes its process id and name
/// there (the inherited pipe's recorder: it writes only if the child received the descriptor);
/// then it runs the program it stands in for.
const RECORDER: &str = "#!/bin/sh
log='@DIR@/calls-@NAME@.log'
case \"$1\" in --version) log='@DIR@/calls-@NAME@-version.log' ;; esac
printf '%s\\n' \"$*\" >> \"$log\"
if (true >&9) 2>/dev/null; then printf '%s @NAME@\\n' \"$$\" >&9; fi
exec '@REAL@' \"$@\"
";

/// Runs the controller with descriptor 9 the write end of a pipe (inheritable: a shell
/// redirection), whose reader copies what any holder writes into `$1`; the controller's exit
/// status goes to `$2`.
const WITH_PIPE_ON_9: &str = "mark=$1; st=$2; shift 2
exec 3>&1
{ \"$@\" 9>&1 1>&3 3>&-; echo $? > \"$st\"; } | cat > \"$mark\"";

/// A tuicr that answers nothing: enough for its call to be recorded.
const QUIET_TUICR: &str = "#!/bin/sh\nexit 0\n";

/// The first `git` on `PATH` outside `bin`: the program the Git recorder runs.
fn real_git(bin: &std::path::Path) -> PathBuf {
    std::env::var("PATH")
        .unwrap()
        .split(':')
        .map(|entry| std::path::Path::new(entry).join("git"))
        .find(|git| git.is_absolute() && !git.starts_with(bin) && git.is_file())
        .expect("a git on PATH")
}

impl Fixture {
    /// Put a recorder in front of `git`, `codex`, `claude`, the runtime and `tuicr`.
    fn record(&self) {
        let real = |name: &str| self.bin.join(format!("{name}.real"));
        for name in ["codex", "claude", "podman"] {
            fs::rename(self.bin.join(name), real(name)).unwrap();
        }
        fs::write(real("tuicr"), QUIET_TUICR).unwrap();
        fs::set_permissions(real("tuicr"), fs::Permissions::from_mode(0o700)).unwrap();
        let git = real_git(&self.bin);
        for name in ["git", "codex", "claude", "podman", "tuicr"] {
            let target = if name == "git" {
                git.clone()
            } else {
                real(name)
            };
            let text = RECORDER
                .replace("@DIR@", self.bin.to_str().unwrap())
                .replace("@NAME@", name)
                .replace("@REAL@", target.to_str().unwrap());
            fs::write(self.bin.join(name), text).unwrap();
            fs::set_permissions(self.bin.join(name), fs::Permissions::from_mode(0o700)).unwrap();
        }
    }
    /// Empty every recorder's log.
    fn clear_records(&self) {
        for (_, log) in RECORDED_LOGS {
            let _ = fs::remove_file(self.bin.join(format!("calls-{log}.log")));
        }
    }
    /// Each recorder's calls since [`Fixture::clear_records`].
    fn records(&self) -> Vec<(&'static str, &'static str, Vec<String>)> {
        RECORDED_LOGS
            .iter()
            .map(|(family, log)| {
                let calls = match fs::read_to_string(self.bin.join(format!("calls-{log}.log"))) {
                    Ok(text) => text.lines().map(str::to_owned).collect(),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                    Err(error) => panic!("calls-{log}.log could not be read: {:?}", error.kind()),
                };
                (*family, *log, calls)
            })
            .collect()
    }
    /// `council ARGS` with the inherited pipe on descriptor 9: its output (exit status from the
    /// status file) and what reached the pipe (one `PID NAME` line per child that held it).
    fn marked(&self, args: &[&str]) -> (Option<i32>, Output, Vec<String>) {
        self.marked_with(args, &[])
    }
    /// [`Fixture::marked`] with `env` set in the command's environment as well.
    fn marked_with(
        &self,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> (Option<i32>, Output, Vec<String>) {
        let mark = self.root.join("pipe-9.txt");
        let status = self.root.join("pipe-9.status");
        let _ = fs::remove_file(&status);
        let inner = self.command(args, "normal");
        let mut sh = Command::new("/bin/sh");
        sh.arg("-c")
            .arg(WITH_PIPE_ON_9)
            .arg("sh")
            .arg(&mark)
            .arg(&status)
            .arg(inner.get_program())
            .args(inner.get_args())
            .stdin(Stdio::null());
        for (name, value) in inner.get_envs() {
            match value {
                Some(value) => sh.env(name, value),
                None => sh.env_remove(name),
            };
        }
        sh.envs(env.iter().copied());
        let out = sh.output().unwrap();
        let code = fs::read_to_string(&status)
            .ok()
            .and_then(|text| text.trim().parse().ok());
        let marks = fs::read_to_string(&mark)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        (code, out, marks)
    }
}

/// The calls of one command family that Vesper's member 2 names, with `f.run` (prepared on Linux,
/// absent off Linux): each refused form, the dry and executing ones included.
fn family_forms(f: &Fixture, family: &str) -> Vec<Vec<String>> {
    let run = f.run.to_str().unwrap().to_owned();
    let session = f.root.join("session.json").to_str().unwrap().to_owned();
    let report = f.root.join("manual.json").to_str().unwrap().to_owned();
    let words = |list: &[&str]| {
        list.iter()
            .map(|word| (*word).to_owned())
            .collect::<Vec<_>>()
    };
    match family {
        "prepare" => vec![words(&["prepare", f.request.to_str().unwrap(), &run])],
        "status" => vec![words(&["status", &run])],
        "review" => vec![
            words(&["review", &run, "correctness-codex", "independent"]),
            words(&[
                "review",
                &run,
                "correctness-codex",
                "independent",
                "--execute",
            ]),
        ],
        "gate" => vec![
            words(&["gate", &run, "tests"]),
            words(&["gate", &run, "tests", "--execute"]),
        ],
        "import" => vec![words(&["import", &run, &report])],
        "export-tuicr" => vec![
            words(&["export-tuicr", &run, "--session", &session]),
            words(&["export-tuicr", &run, "--session", &session, "--execute"]),
        ],
        "import-tuicr" => vec![
            words(&["import-tuicr", &run, "--session", &session]),
            words(&["import-tuicr", &run, "--session", &session, "--execute"]),
        ],
        other => panic!("no family {other}"),
    }
}

/// On Linux, the inputs a family's calls read: the prepared run (all but `prepare`), a manual
/// report for `import`, a tuicr session for the tuicr families.
fn family_inputs(f: &Fixture, family: &str) {
    if family == "prepare" {
        return;
    }
    f.prepare();
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(f.run.join("manifest.json")).unwrap()).unwrap();
    let report = serde_json::json!({
        "run_id": manifest["run_id"],
        "reviewer_id": manifest["request"]["reviewers"][0]["id"],
        "round": "independent",
        "verdict": "no_blockers",
        "summary": "Manual review of the captured scope",
        "findings": [],
        "responses": [],
    });
    fs::write(
        f.root.join("manual.json"),
        serde_json::to_vec(&report).unwrap(),
    )
    .unwrap();
    let head = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&f.repository)
        .output()
        .unwrap();
    let session = serde_json::json!({
        "id": "00000000-0000-4000-8000-000000000001", "version": "1.3",
        "repo_path": f.repository, "branch_name": null,
        "base_commit": String::from_utf8(head.stdout).unwrap().trim(),
        "diff_source": "working_tree", "commit_range": null, "pr_session_key": null,
        "created_at": "2026-10-25T00:00:00Z", "updated_at": "2026-10-25T00:00:00Z",
        "review_comments": [],
        "files": {"x.rs": {"path": "x.rs", "reviewed": false, "status": "modified",
            "file_comments": [], "line_comments": {}, "reviewed_hunks": [], "content_hash": 0}},
        "session_notes": null
    });
    fs::write(
        f.root.join("session.json"),
        serde_json::to_vec(&session).unwrap(),
    )
    .unwrap();
}

/// Vesper's answer 0, Q10, members 2, 3, 4 and 7, for one command family. Off Linux each form
/// exits 4 with exactly the one line on standard error, prints nothing, makes no run directory,
/// leaves each of the five door families' logs empty (each its own assertion) and nothing reaches
/// the inherited pipe. On Linux (the green control) each form runs as before: `LINUX` names, per
/// form, its exit code, the logs that are not empty and the names on the pipe.
fn starts_no_program_off_linux(family: &str, linux: &[(i32, &[&str], &[&str])]) {
    let f = Fixture::new();
    f.record();
    if deep_diff_forge_testkit::COUNCIL_STARTS_PROGRAMS {
        family_inputs(&f, family);
    }
    let forms = family_forms(&f, family);
    assert_eq!(
        forms.len(),
        linux.len(),
        "{family}: one expectation per form"
    );
    for (form, (code, logs, pipe)) in forms.iter().zip(linux) {
        let args: Vec<&str> = form.iter().map(String::as_str).collect();
        f.clear_records();
        let (exit, out, marks) = f.marked(&args);
        let records = f.records();
        let place = format!("council {}", args.join(" "));
        if deep_diff_forge_testkit::COUNCIL_STARTS_PROGRAMS {
            let used: Vec<&str> = records
                .iter()
                .filter(|(_, _, calls)| !calls.is_empty())
                .map(|(_, log, _)| *log)
                .collect();
            let names: Vec<&str> = marks
                .iter()
                .map(|line| line.split_once(' ').map_or("?", |(_, name)| name))
                .collect();
            let mut names_once = names.clone();
            names_once.dedup();
            assert_eq!(
                (exit, used.as_slice(), names_once.as_slice()),
                (Some(*code), *logs, *pipe),
                "(Linux control) {place}: exit, logs that are not empty, names on the pipe; stderr: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            continue;
        }
        // Each door family's own assertion and the pipe's, reported together, first.
        let mut started: Vec<String> = records
            .iter()
            .filter(|(_, _, calls)| !calls.is_empty())
            .map(|(door, log, calls)| format!("{door} was started off Linux ({log}: {calls:?})"))
            .collect();
        if !marks.is_empty() {
            started.push(format!(
                "a child received the inherited pipe off Linux (PID NAME: {marks:?})"
            ));
        }
        assert!(started.is_empty(), "{place}: {}", started.join("; "));
        assert_eq!(exit, Some(4), "{place}: exit off Linux");
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            format!("{}\n", deep_diff_forge_testkit::COUNCIL_OFF_LINUX_LINE),
            "{place}: standard error off Linux"
        );
        assert!(
            out.stdout.is_empty(),
            "{place}: a result document off Linux: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert!(!f.run.exists(), "{place}: a run directory off Linux");
    }
    if !deep_diff_forge_testkit::COUNCIL_STARTS_PROGRAMS
        && matches!(family, "review" | "gate" | "export-tuicr" | "import-tuicr")
    {
        marker_off_linux(&f, &forms);
    }
}

/// Lane MACX ruling 2, row C2 (Vesper's exact closure): off Linux each form of the four
/// restart-eligible families, run again with the restart marker `DDF_RESTARTED_BY=not-a-controller`
/// (lane PDOOR folded the council's own marker into the product door's), exits 4
/// with empty standard output, exactly the one line on standard error and every stand-in log
/// unchanged, asserted together: a descriptor door that ran before the platform refusal would
/// answer the marker in its own words. Only on the off-Linux branch: a Linux run never sets the
/// stray marker.
fn marker_off_linux(f: &Fixture, forms: &[Vec<String>]) {
    for form in forms {
        let args: Vec<&str> = form.iter().map(String::as_str).collect();
        f.clear_records();
        let (exit, out, marks) = f.marked_with(&args, &[("DDF_RESTARTED_BY", "not-a-controller")]);
        let started: Vec<String> = f
            .records()
            .iter()
            .filter(|(_, _, calls)| !calls.is_empty())
            .map(|(door, log, calls)| format!("{door} ({log}: {calls:?})"))
            .chain(marks.iter().map(|mark| format!("pipe: {mark}")))
            .collect();
        assert_eq!(
            (
                exit,
                String::from_utf8_lossy(&out.stdout).into_owned(),
                String::from_utf8_lossy(&out.stderr).into_owned(),
                started,
            ),
            (
                Some(4),
                String::new(),
                format!("{}\n", deep_diff_forge_testkit::COUNCIL_OFF_LINUX_LINE),
                Vec::<String>::new(),
            ),
            "council {} with DDF_RESTARTED_BY=not-a-controller off Linux: exit, stdout, \
             stderr, the stand-ins started",
            args.join(" ")
        );
    }
}

#[test]
fn council_prepare_starts_no_program_off_linux() {
    starts_no_program_off_linux("prepare", &[(0, &["git"], &[])]);
}
#[test]
fn council_status_starts_no_program_off_linux() {
    starts_no_program_off_linux("status", &[(7, &["git"], &[])]);
}
#[test]
fn council_review_starts_no_program_off_linux() {
    starts_no_program_off_linux(
        "review",
        &[(4, &[], &[]), (7, &["git", "codex", "codex-version"], &[])],
    );
}
#[test]
fn council_gate_starts_no_program_off_linux() {
    starts_no_program_off_linux("gate", &[(4, &[], &[]), (4, &["git", "podman"], &[])]);
}
#[test]
fn council_import_starts_no_program_off_linux() {
    starts_no_program_off_linux("import", &[(0, &["git"], &[])]);
}
#[test]
fn council_export_tuicr_starts_no_program_off_linux() {
    starts_no_program_off_linux("export-tuicr", &[(0, &[], &[]), (4, &["tuicr"], &[])]);
}
#[test]
fn council_import_tuicr_starts_no_program_off_linux() {
    starts_no_program_off_linux("import-tuicr", &[(0, &[], &[]), (0, &[], &[])]);
}

/// Vesper's answer 0, Q10, member 6: `help`, `--help`, `-h`, every command's `--help` and
/// `example` answer on every system (exit 0, a document on standard output, nothing on standard
/// error) and start no program: each recorder's log is empty and nothing reaches the inherited
/// pipe.
#[test]
fn council_help_and_example_answer_everywhere_and_start_no_program() {
    let f = Fixture::new();
    f.record();
    let run = "/nonexistent/ddf-macx/run";
    let session = "/nonexistent/ddf-macx/session.json";
    let forms: &[&[&str]] = &[
        &["help"],
        &["--help"],
        &["-h"],
        &["prepare", "--help"],
        &["status", run, "-h"],
        &[
            "review",
            run,
            "correctness-codex",
            "independent",
            "--execute",
            "--help",
        ],
        &["gate", "-h"],
        &["import", "--help"],
        &["export-tuicr", run, "--session", session, "-h"],
        &["import-tuicr", "--help"],
        &["example"],
    ];
    for args in forms {
        f.clear_records();
        let (exit, out, marks) = f.marked(args);
        let place = format!("council {}", args.join(" "));
        assert_eq!(
            exit,
            Some(0),
            "{place}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.stderr.is_empty(), "{place}: standard error not empty");
        let text = String::from_utf8_lossy(&out.stdout);
        let expected = if args == &["example"] {
            "\"reviewers\""
        } else {
            "council [--allow-unaudited-git-minor"
        };
        assert!(text.contains(expected), "{place}: {text}");
        for (door, log, calls) in f.records() {
            assert_eq!(
                calls,
                Vec::<String>::new(),
                "{place}: {door} was started ({log})"
            );
        }
        assert_eq!(
            marks,
            Vec::<String>::new(),
            "{place}: the inherited pipe was written"
        );
    }
}

// ---- KI-457 (lane GDOOR): on Linux no council child holds a caller's inheritable descriptor ----

/// `lister PID NAME`: one line per descriptor above 2 of the waiting process PID (`NAME PID fd N
/// inheritable|cloexec TARGET`), read by this separate process so that PID's own table is still,
/// then `NAME PID depth D`: the number of parents from PID up to `$GDOOR_WRAPPER` (0 without it).
const GDOOR_LISTER: &str = r#"#!/bin/bash
PATH=/usr/bin:/bin
p=$1; name=$2
for f in /proc/$p/fd/*; do
  n=${f##*/}
  [ "$n" -gt 2 ] 2>/dev/null || continue
  fl=$(sed -n 's/^flags:[[:space:]]*//p' "/proc/$p/fdinfo/$n" 2>/dev/null)
  if [ -z "$fl" ]; then echo "$name $p fd $n unreadable"; continue; fi
  if (( (8#$fl & 8#2000000) == 0 )); then k=inheritable; else k=cloexec; fi
  echo "$name $p fd $n $k $(readlink "/proc/$p/fd/$n")"
done
d=0; q=$p
while [ -n "$GDOOR_WRAPPER" ] && [ "$q" != "$GDOOR_WRAPPER" ] && [ "$q" -gt 1 ]; do
  q=$(sed 's/^.*) //' "/proc/$q/stat" | cut -d' ' -f2); d=$((d+1))
done
echo "$name $p depth $d"
"#;

/// A recording stand-in for lane GDOOR: it logs its arguments as [`RECORDER`] does, has
/// `lister` list its own table into `fds.log` (and, for Git, the table of a child it starts: what
/// a program Git starts would hold, once that child runs its own program), writes `PID NAME` into each marker descriptor it holds, notes
/// the restart marker if it was given it, then runs the program it stands in for.
const GDOOR_RECORDER: &str = r#"#!/bin/bash
log='@DIR@/calls-@NAME@.log'
case "$1" in --version) log='@DIR@/calls-@NAME@-version.log' ;; esac
printf '%s\n' "$*" >> "$log"
/bin/bash '@DIR@/lister' $$ @NAME@ >> '@DIR@/fds.log'
for m in $GDOOR_MARKS; do if (true >&$m) 2>/dev/null; then printf '%s @NAME@\n' "$$" >&$m; fi; done
if [ -n "${DDF_RESTARTED_BY+set}" ]; then echo "@NAME@ $$ marker" >> '@DIR@/fds.log'; fi
if [ @NAME@ = git ]; then
  /bin/sleep 5 & c=$!
  s=$(readlink -f /bin/sleep); i=0
  until [ "$(readlink /proc/$c/exe)" = "$s" ] || [ $i -ge 500 ]; do i=$((i+1)); /bin/sleep 0.01; done
  /bin/bash '@DIR@/lister' $c git-child >> '@DIR@/fds.log'
  kill $c; wait $c 2>/dev/null
fi
exec '@REAL@' "$@"
"#;

/// Runs the controller (`$2...`) from a subshell that, when `$1` is `marked`, first opens two
/// marker descriptors at numbers bash allocates (10 and up, open across `exec`): the write end of
/// the pipe whose reader (waited for) copies what any holder writes into `mark-pipe`, and the file `mark-file`
/// for appending; their targets go to `identity`, their numbers to `$GDOOR_MARKS`, the
/// subshell's process id to `$GDOOR_WRAPPER`. Then it closes every other descriptor above 2 it
/// holds (what the test process handed down, as a hosted runner's does: lane GDOOR ruling 1,
/// part C), so the clean run is clean and the marked run holds exactly its two markers by
/// construction; its own table (by `$GDOOR_LISTER`) goes to `wrapper-fds`; the controller's exit
/// status to `status`. All in the directory `$0`. Lane GDOOR ruling 1, Part L: descriptors named
/// in `$GDOOR_KEEP` (a socket pair a front end opened, inheritable) are kept as further markers,
/// their targets after the two; the words of `$GDOOR_PREFIX` (an explicit loader and its options)
/// go before the controller; both variables are removed from the environment first.
const GDOOR_WRAPPER: &str = r#"d=$0; how=$1; shift
keep=$GDOOR_KEEP; prefix=$GDOOR_PREFIX; unset GDOOR_KEEP GDOOR_PREFIX
exec {out}>&1
{
  if [ "$how" = marked ]; then exec {pipe}>&1; fi
  exec 1>&$out {out}>&-
  export GDOOR_WRAPPER=$BASHPID GDOOR_MARKS=
  if [ "$how" = marked ]; then
    exec {file}>>"$d/mark-file"
    GDOOR_MARKS="$pipe $file${keep:+ $keep}"
    printf '%s\n%s\n' "$(readlink /proc/$BASHPID/fd/$pipe)" "$(readlink /proc/$BASHPID/fd/$file)" > "$d/identity"
    for k in $keep; do readlink "/proc/$BASHPID/fd/$k" >> "$d/identity"; done
  fi
  for p in /proc/$BASHPID/fd/*; do
    n=${p##*/}
    case " $GDOOR_MARKS " in *" $n "*) continue ;; esac
    if [ "$n" -gt 2 ]; then eval "exec $n>&-"; fi
  done
  /bin/bash "$GDOOR_LISTER" $BASHPID wrapper > "$d/wrapper-fds"
  $prefix "$@"
  echo $? > "$d/status"
} | cat > "$d/mark-pipe""#;

/// How [`Fixture::gdoor_as`] starts the wrapper (lane GDOOR ruling 1, Part L).
#[derive(Default)]
struct GdoorSetup {
    socket: bool,
    prefix: Vec<String>,
    cwd: Option<PathBuf>,
    path_first: Option<PathBuf>,
}

/// The front end of [`GdoorSetup::socket`]: an inheritable socket pair, its numbers in
/// `$GDOOR_KEEP`, then `bash -c` with its own arguments.
const GDOOR_SOCKET_FRONT: &str = r#"import os, socket, sys
a, b = socket.socketpair()
a.set_inheritable(True)
b.set_inheritable(True)
os.environ["GDOOR_KEEP"] = "%d %d" % (a.fileno(), b.fileno())
os.execv("/bin/bash", ["/bin/bash", "-c"] + sys.argv[1:])
"#;

/// One council call through [`GDOOR_WRAPPER`]: what it printed, its exit status, the stand-ins'
/// `fds.log` lines, the two markers' identities and what reached them.
struct GdoorRun {
    out: Output,
    status: Option<i32>,
    lines: Vec<String>,
    identity: Vec<String>,
    marks: String,
    wrapper: String,
}

impl Fixture {
    /// [`Fixture::record`], with the stand-ins of lane GDOOR in place of [`RECORDER`].
    fn record_gdoor(&self) {
        self.record();
        let real = |name: &str| self.bin.join(format!("{name}.real"));
        let git = real_git(&self.bin);
        for name in ["git", "codex", "claude", "podman", "tuicr"] {
            let target = if name == "git" {
                git.clone()
            } else {
                real(name)
            };
            let text = GDOOR_RECORDER
                .replace("@DIR@", self.bin.to_str().unwrap())
                .replace("@NAME@", name)
                .replace("@REAL@", target.to_str().unwrap());
            fs::write(self.bin.join(name), text).unwrap();
            fs::set_permissions(self.bin.join(name), fs::Permissions::from_mode(0o700)).unwrap();
        }
        fs::write(self.bin.join("lister"), GDOOR_LISTER).unwrap();
    }
    /// `council ARGS` through [`GDOOR_WRAPPER`], `marked` or `clean`, with every log emptied first.
    fn gdoor(&self, args: &[&str], how: &str) -> GdoorRun {
        self.gdoor_as(args, how, &GdoorSetup::default())
    }
    /// [`Fixture::gdoor`] as `setup` says: an inheritable socket pair opened by a front end
    /// (`python3`) before the wrapper, kept as markers; an explicit loader and its options before
    /// the controller; the controller's working directory; a directory first on its `PATH`.
    fn gdoor_as(&self, args: &[&str], how: &str, setup: &GdoorSetup) -> GdoorRun {
        let dir = self.root.join(format!("gdoor-{how}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        self.clear_records();
        let _ = fs::remove_file(self.bin.join("fds.log"));
        let inner = self.command(args, "normal");
        let mut bash = if setup.socket {
            let mut front = Command::new("/usr/bin/python3");
            front.args(["-I", "-c", GDOOR_SOCKET_FRONT]);
            front
        } else {
            let mut bash = Command::new("/bin/bash");
            bash.arg("-c");
            bash
        };
        bash.arg(GDOOR_WRAPPER)
            .arg(&dir)
            .arg(how)
            .env("GDOOR_LISTER", self.bin.join("lister"))
            .arg(inner.get_program())
            .args(inner.get_args())
            .stdin(Stdio::null());
        for (name, value) in inner.get_envs() {
            match value {
                Some(value) => bash.env(name, value),
                None => bash.env_remove(name),
            };
        }
        if !setup.prefix.is_empty() {
            assert!(
                setup
                    .prefix
                    .iter()
                    .all(|word| !word.contains(char::is_whitespace)),
                "a loader word with white space: {:?}",
                setup.prefix
            );
            bash.env("GDOOR_PREFIX", setup.prefix.join(" "));
        }
        if let Some(cwd) = &setup.cwd {
            bash.current_dir(cwd);
        }
        if let Some(first) = &setup.path_first {
            let path = inner
                .get_envs()
                .find(|(name, _)| *name == "PATH")
                .and_then(|(_, value)| value)
                .unwrap()
                .to_owned();
            bash.env(
                "PATH",
                format!("{}:{}", first.display(), path.to_str().unwrap()),
            );
        }
        let out = bash.output().unwrap();
        let read = |name: &str| fs::read_to_string(dir.join(name)).unwrap_or_default();
        GdoorRun {
            status: read("status").trim().parse().ok(),
            lines: fs::read_to_string(self.bin.join("fds.log"))
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect(),
            identity: read("identity").lines().map(str::to_owned).collect(),
            marks: read("mark-pipe") + &read("mark-file"),
            wrapper: read("wrapper-fds"),
            out,
        }
    }
}

/// Lane GDOOR (KI-457; Vesper's answer 0, section 4, items 2, 3 and 5, and section 3): one
/// command family's executing form, run twice on fresh fixtures: with two marker descriptors (a
/// pipe and a file, at numbers bash allocates, open across `exec`) and without. In the marked
/// run: the two markers are bound by their targets (`pipe:[inode]`, the file's path) and neither
/// target appears in any stand-in's table or in the table of the child the Git stand-in starts;
/// no stand-in or Git's child holds any inheritable descriptor above 2; nothing reaches either
/// marker; no stand-in is given the restart marker; each Git runs three parents below the
/// wrapper (the restarted controller's child: the first controller started none, and there was
/// exactly one restart), the clean run's two; the first Git call is the admission's `git
/// version`. Both runs reach `children` (the logs that are not empty) and print the same exit
/// status, standard error and standard output (the fixture's own path and run id aside).
fn no_child_holds_an_inherited_descriptor(family: &str, children: &[&str]) {
    if !deep_diff_forge_testkit::COUNCIL_STARTS_PROGRAMS {
        return;
    }
    gdoor_record_this_test_process();
    let mut runs = Vec::new();
    for how in ["marked", "clean"] {
        let f = Fixture::new();
        f.record_gdoor();
        family_inputs(&f, family);
        let forms = family_forms(&f, family);
        let form = forms.last().unwrap();
        let args: Vec<&str> = form.iter().map(String::as_str).collect();
        let run = f.gdoor(&args, how);
        let place = format!("council {family} ({how})");
        let used: Vec<&str> = f
            .records()
            .iter()
            .filter(|(_, _, calls)| !calls.is_empty())
            .map(|(_, log, _)| *log)
            .collect();
        assert_eq!(
            used,
            children,
            "{place}: the logs that are not empty (exit {:?}; stderr: {})",
            run.status,
            String::from_utf8_lossy(&run.out.stderr)
        );
        if how == "marked" {
            assert_eq!(run.identity.len(), 2, "{place}: the markers' identities");
            assert!(run.identity[0].starts_with("pipe:["), "{:?}", run.identity);
            assert!(
                run.identity[1].ends_with("/mark-file"),
                "{:?}",
                run.identity
            );
            // The control: the process that starts the controller holds both, inheritable.
            for target in &run.identity {
                assert!(
                    run.wrapper
                        .lines()
                        .any(|line| line.ends_with(&format!(" inheritable {target}"))),
                    "{place}: the control: the wrapper does not hold {target} inheritable: {}",
                    run.wrapper
                );
            }
            for target in &run.identity {
                let holders: Vec<&String> = run
                    .lines
                    .iter()
                    .filter(|line| line.ends_with(&format!(" {target}")))
                    .collect();
                assert!(
                    holders.is_empty(),
                    "{place}: a child holds the marker {target}: {holders:?}"
                );
            }
            assert_eq!(run.marks, "", "{place}: a child wrote into a marker");
        }
        let inheritable: Vec<&String> = run
            .lines
            .iter()
            .filter(|line| line.contains(" inheritable ") || line.ends_with(" unreadable"))
            .collect();
        assert!(
            inheritable.is_empty(),
            "{place}: a child holds an inheritable descriptor above 2: {inheritable:?}"
        );
        assert!(
            !run.lines.iter().any(|line| line.ends_with(" marker")),
            "{place}: a child was given the restart marker: {:?}",
            run.lines
        );
        let depths: Vec<&str> = run
            .lines
            .iter()
            .filter(|line| line.starts_with("git ") && line.contains(" depth "))
            .map(|line| line.rsplit(' ').next().unwrap())
            .collect();
        if children.contains(&"git") {
            let parents = if how == "marked" { "3" } else { "2" };
            assert!(!depths.is_empty(), "{place}: no Git depth recorded");
            assert!(
                depths.iter().all(|depth| *depth == parents),
                "{place}: each Git's parents up to the wrapper (3: the restarted controller's \
                 child after one restart; 2: the first controller's): {depths:?}"
            );
            let calls = fs::read_to_string(f.bin.join("calls-git.log")).unwrap();
            assert!(
                calls.lines().next().unwrap().ends_with(" version"),
                "{place}: the first Git call is not the admission's `git version`: {calls}"
            );
        }
        runs.push((
            run.status,
            gdoor_normal(&f, &run.out.stderr),
            gdoor_normal(&f, &run.out.stdout),
        ));
    }
    gdoor_same_answer(family, &runs[0], &runs[1]);
}

/// Lane GDOOR ruling 1, part C: one line, once per test process, straight to standard error (the
/// harness does not hold it back), with how many descriptors above 2 open across `exec` this test
/// process held at its first descriptor member (a count, no target): a hosted runner's test process
/// is started with some, which the wrapper's clean run closes.
fn gdoor_record_this_test_process() {
    use std::io::Write as _;
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let count = fs::read_dir("/proc/thread-self/fd")
            .unwrap()
            .filter_map(|entry| entry.unwrap().file_name().to_str()?.parse::<u32>().ok())
            .filter(|number| *number > 2)
            .filter(|number| {
                fs::read_to_string(format!("/proc/thread-self/fdinfo/{number}"))
                    .ok()
                    .and_then(|info| {
                        info.lines()
                            .find_map(|line| line.strip_prefix("flags:"))
                            .and_then(|flags| u32::from_str_radix(flags.trim(), 8).ok())
                    })
                    .is_some_and(|flags| {
                        flags & nix::fcntl::OFlag::O_CLOEXEC.bits().cast_unsigned() == 0
                    })
            })
            .count();
        let _ = writeln!(
            std::io::stderr(),
            "GDOOR-RECORD: this test process held {count} descriptors above 2 open across exec at its first descriptor member"
        );
    });
}

/// One family's marked and clean runs printed the same exit status, standard error and standard
/// output, line by line after [`gdoor_normal`].
fn gdoor_same_answer(
    family: &str,
    marked: &(Option<i32>, String, String),
    clean: &(Option<i32>, String, String),
) {
    let ((marked_status, marked_err, marked_out), (clean_status, clean_err, clean_out)) =
        (marked, clean);
    assert_eq!(
        marked_status, clean_status,
        "council {family}: the exit status"
    );
    for (what, marked, clean) in [
        ("stderr", marked_err, clean_err),
        ("stdout", marked_out, clean_out),
    ] {
        let differ: Vec<(&str, &str)> = marked
            .lines()
            .zip(clean.lines())
            .filter(|(a, b)| a != b)
            .collect();
        assert!(
            differ.is_empty() && marked.lines().count() == clean.lines().count(),
            "council {family}: the marked run's {what} differs from the clean run's: {differ:?}"
        );
    }
}

/// `text` with what differs between two fixtures' runs of one command replaced: the fixture's
/// root (in its resolved form, which the product prints where the scratch directory is reached
/// through a link, and as made), the run's id, commit, tree and output digests (40 or 64
/// hexadecimal digits in quotes) and the time a run took.
fn gdoor_normal(f: &Fixture, text: &[u8]) -> String {
    let manifest = fs::read(f.run.join("manifest.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
    let resolved = fs::canonicalize(&f.root).unwrap();
    let mut text = String::from_utf8_lossy(text)
        .replace(resolved.to_str().unwrap(), "<ROOT>")
        .replace(f.root.to_str().unwrap(), "<ROOT>");
    if let Some(id) = manifest.as_ref().and_then(|m| m["run_id"].as_str()) {
        text = text.replace(id, "<RUN>");
    }
    // Each fixture's commit has its own id, and so its own tree and output digests; a
    // run's time is its own.
    text.lines()
        .map(|line| {
            if line.trim_start().starts_with("\"elapsed_ms\": ") {
                return "<ELAPSED>".to_owned();
            }
            line.split('"')
                .map(|piece| {
                    let digest = matches!(piece.len(), 40 | 64)
                        && piece.bytes().all(|b| b.is_ascii_hexdigit());
                    if digest { "<DIGEST>" } else { piece }
                })
                .collect::<Vec<_>>()
                .join("\"")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Lane GDOOR ruling 1, Part L (Vesper's answers 3a and 3b on lane PDOOR): the council's line
/// when the restart cannot bind its executable to the running DDF image.
const GDOOR_UNPROVEN_LINE: &str = "error: council: controller restart or supervision failed: the executable to restart could not be bound to the running DDF image\n";

/// What one case of the loader matrix shows, for its record line: the host and the binary.
fn gdoor_l_host() -> String {
    let kernel = fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    let commit = std::env::var("GITHUB_SHA").ok().or_else(|| {
        Command::new("git")
            .args(["-C", env!("CARGO_MANIFEST_DIR"), "rev-parse", "HEAD"])
            .output()
            .ok()
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    });
    let digest = Command::new("sha256sum")
        .arg(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .output()
        .ok()
        .and_then(|out| {
            String::from_utf8_lossy(&out.stdout)
                .split_whitespace()
                .next()
                .map(str::to_owned)
        });
    format!(
        "kernel={} arch={} commit={} binary-sha256={}",
        kernel.trim(),
        std::env::consts::ARCH,
        commit.as_deref().unwrap_or("unknown"),
        digest.as_deref().unwrap_or("unknown")
    )
}

/// A loader case that must refuse: exit 4, exactly [`GDOOR_UNPROVEN_LINE`] on standard error,
/// nothing on standard output, no stand-in started, nothing written into a marker.
fn gdoor_l_refused(f: &Fixture, run: &GdoorRun, case: &str, place: &str) {
    assert_eq!(run.status, Some(4), "{place}: the exit status");
    assert_eq!(
        String::from_utf8_lossy(&run.out.stderr),
        GDOOR_UNPROVEN_LINE,
        "{case}: the fixed restart-failure line"
    );
    assert!(run.out.stdout.is_empty(), "{place}: standard output");
    let used: Vec<&str> = f
        .records()
        .iter()
        .filter(|(_, _, calls)| !calls.is_empty())
        .map(|(_, log, _)| *log)
        .collect();
    assert!(used.is_empty(), "{place}: a child was started: {used:?}");
    assert!(
        run.lines.is_empty(),
        "{place}: a stand-in ran: {:?}",
        run.lines
    );
    assert_eq!(run.marks, "", "{place}: something wrote into a marker");
}

/// One case of [`an_explicit_loader_run_refuses_a_required_restart_and_executes_no_canary`]: its
/// record line and assertions; the answer where the case gives the ordinary one, `None` where it
/// refuses.
fn gdoor_l_case(
    loader: &std::path::Path,
    case: &str,
    words: &[&str],
    how: &str,
    socket: bool,
    record: &dyn Fn(String),
) -> Option<(Option<i32>, String, String)> {
    let f = Fixture::new();
    f.record_gdoor();
    let (cwd, private) = (f.root.join("canary-cwd"), f.root.join("canary-private"));
    for dir in [&cwd, &private] {
        fs::create_dir(dir).unwrap();
        for name in ["council", "deep-diff-forge"] {
            let _ = deep_diff_forge_testkit::place_canary(dir, name);
        }
    }
    let prefix: Vec<String> = words
        .iter()
        .map(|word| match *word {
            "LOADER" => loader.to_str().unwrap().to_owned(),
            "PRIVATE" => private.to_str().unwrap().to_owned(),
            other => other.to_owned(),
        })
        .collect();
    let forms = family_forms(&f, "prepare");
    let args: Vec<&str> = forms[0].iter().map(String::as_str).collect();
    let setup = GdoorSetup {
        socket,
        prefix,
        cwd: Some(cwd.clone()),
        path_first: Some(private.clone()),
    };
    let run = f.gdoor_as(&args, how, &setup);
    let started = deep_diff_forge_testkit::canaries_started(&[&cwd, &private]);
    let invocation = words
        .iter()
        .map(|word| match *word {
            "LOADER" => "loader",
            "PRIVATE" => "DIR",
            other => other,
        })
        .collect::<Vec<_>>()
        .join("+");
    let depths: Vec<&str> = run
        .lines
        .iter()
        .filter(|line| line.starts_with("git ") && line.contains(" depth "))
        .map(|line| line.rsplit(' ').next().unwrap())
        .collect();
    record(format!(
        "case={case} interpreter={} invocation={} descriptors={} exit={:?} git-depths={depths:?}",
        loader.display(),
        if invocation.is_empty() {
            "direct"
        } else {
            &invocation
        },
        if how == "marked" {
            "pipe+file+socket-pair"
        } else {
            "none"
        },
        run.status
    ));
    let place = format!("{case}: {}", String::from_utf8_lossy(&run.out.stderr));
    assert!(
        started.is_empty(),
        "{place}: a canary was executed: {started:?}"
    );
    if how == "marked" {
        assert_eq!(run.identity.len(), 4, "{place}: the markers' identities");
        assert!(
            run.identity[2].starts_with("socket:["),
            "{:?}",
            run.identity
        );
        for target in &run.identity {
            assert!(
                run.wrapper
                    .lines()
                    .any(|line| line.ends_with(&format!(" inheritable {target}"))),
                "{place}: the control: the wrapper does not hold {target} inheritable: {}",
                run.wrapper
            );
        }
    }
    let answer = (
        run.status,
        gdoor_normal(&f, &run.out.stderr),
        gdoor_normal(&f, &run.out.stdout),
    );
    if case.starts_with("loader-") && how == "marked" {
        gdoor_l_refused(&f, &run, case, &place);
        return None;
    }
    assert!(!depths.is_empty(), "{place}: no Git depth recorded");
    let parents = if how == "marked" { "3" } else { "2" };
    assert!(
        depths.iter().all(|depth| *depth == parents),
        "{place}: each Git's parents up to the wrapper (3: exactly one restart; 2: none): {depths:?}"
    );
    Some(answer)
}

/// Lane GDOOR ruling 1, Part L, the council loader matrix (Vesper's answer 3a, section 2.2, and
/// 3b, section 2, member 3), with `council prepare` (its first program is Git): DDF run through
/// its own program interpreter as an explicit loader (with no option, `--library-path DIR`,
/// `--preload libc.so.6`, `--argv0 council`), by a wrapper that holds an identity-bound pipe, a
/// file and an inheritable socket pair, gives the fixed restart-failure line, exit 4 and empty
/// standard output, starts no Git or other child, and executes no canary: canaries named `council`
/// and `deep-diff-forge` stand in the controller's working directory and in a private directory
/// that is first on its `PATH` and is the loader's library directory. Without a descriptor the
/// loader run gives the ordinary answer; a direct run with the pipe, the file and the socket pair
/// restarts exactly once (each Git three parents below the wrapper) and gives the ordinary answer.
/// One `GDOOR-L-RECORD` line per case.
#[test]
fn an_explicit_loader_run_refuses_a_required_restart_and_executes_no_canary() {
    if !deep_diff_forge_testkit::COUNCIL_STARTS_PROGRAMS {
        return;
    }
    let program = PathBuf::from(env!("CARGO_BIN_EXE_deep-diff-forge"));
    let host = gdoor_l_host();
    let record = |line: String| {
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), "GDOOR-L-RECORD: {line} {host}");
    };
    let Some(loader) = deep_diff_forge_testkit::interpreter(&program) else {
        record("case=all interpreter=none exit=not-run".to_owned());
        return;
    };
    let help = Command::new(&loader)
        .arg("--help")
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .unwrap_or_default();
    let cases: [(&str, &[&str], &str, bool); 7] = [
        ("direct-clean", &[], "clean", false),
        ("direct-dirty", &[], "marked", true),
        ("loader-clean", &["LOADER"], "clean", false),
        ("loader-dirty", &["LOADER"], "marked", true),
        (
            "loader-library-path",
            &["LOADER", "--library-path", "PRIVATE"],
            "marked",
            true,
        ),
        (
            "loader-preload",
            &["LOADER", "--preload", "libc.so.6"],
            "marked",
            true,
        ),
        (
            "loader-argv0",
            &["LOADER", "--argv0", "council"],
            "marked",
            true,
        ),
    ];
    let mut clean = None;
    for (case, words, how, socket) in cases {
        if let Some(option) = words.iter().find(|word| word.starts_with("--"))
            && !help.contains(option)
        {
            record(format!(
                "case={case} interpreter={} invocation=loader{option} exit=not-run (the loader has no {option})",
                loader.display()
            ));
            continue;
        }
        let Some(answer) = gdoor_l_case(&loader, case, words, how, socket, &record) else {
            continue;
        };
        match &clean {
            None => clean = Some(answer),
            Some(clean) => gdoor_same_answer(case, &answer, clean),
        }
    }
}

#[test]
fn council_prepare_gives_no_child_an_inherited_descriptor() {
    no_child_holds_an_inherited_descriptor("prepare", &["git"]);
}
#[test]
fn council_status_gives_no_child_an_inherited_descriptor() {
    no_child_holds_an_inherited_descriptor("status", &["git"]);
}
#[test]
fn council_import_gives_no_child_an_inherited_descriptor() {
    no_child_holds_an_inherited_descriptor("import", &["git"]);
}
#[test]
fn council_review_gives_no_child_an_inherited_descriptor() {
    no_child_holds_an_inherited_descriptor("review", &["git", "codex", "codex-version"]);
}
#[test]
fn council_gate_gives_no_child_an_inherited_descriptor() {
    no_child_holds_an_inherited_descriptor("gate", &["git", "podman"]);
}
#[test]
fn council_export_tuicr_gives_no_child_an_inherited_descriptor() {
    no_child_holds_an_inherited_descriptor("export-tuicr", &["tuicr"]);
}
#[test]
fn council_import_tuicr_gives_no_child_an_inherited_descriptor() {
    no_child_holds_an_inherited_descriptor("import-tuicr", &[]);
}

/// Lane PDOOR (KI-460), keeping lane MACX's order: off Linux the CLI builds no descriptor door, so
/// a stray `DDF_RESTARTED_BY` meets the platform refusal first: exit 4 with exactly its line, no
/// output, no run directory, no program started. On Linux the same marker is the door's own
/// refusal (the member after this one), and this member has nothing to run.
#[test]
fn off_linux_a_stray_restart_marker_meets_the_platform_refusal_first() {
    if deep_diff_forge_testkit::COUNCIL_STARTS_PROGRAMS {
        return;
    }
    let f = Fixture::new();
    f.record();
    let out = f
        .command(
            &[
                "prepare",
                f.request.to_str().unwrap(),
                f.run.to_str().unwrap(),
            ],
            "normal",
        )
        .env("DDF_RESTARTED_BY", "not-a-controller")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(4));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        format!("{}\n", deep_diff_forge_testkit::COUNCIL_OFF_LINUX_LINE)
    );
    assert!(out.stdout.is_empty(), "a result was printed");
    assert!(!f.run.exists(), "a run directory off Linux");
    for (family, log, calls) in f.records() {
        assert_eq!(calls, Vec::<String>::new(), "{family} ({log}) was started");
    }
}

/// Lane GDOOR (KI-457; Vesper's answer 0, section 3 and section 4, item 5): a restart marker in
/// the caller's environment that does not name this controller's parent (a process
/// that has ended, or one that is alive but not its parent) is refused with the words that say to
/// unset it, exit 4, before any program: no stand-in is called and no run directory is made. Since
/// lane PDOOR (KI-460) the marker is the product's one door's, `DDF_RESTARTED_BY`.
#[test]
fn a_restart_marker_naming_no_waiting_parent_is_refused_before_any_program() {
    let Some(f) = Fixture::started() else { return };
    f.record();
    let mut ended = Command::new("/bin/true").spawn().unwrap();
    let ended_id = ended.id().to_string();
    ended.wait().unwrap();
    // Alive, and not the controller's parent (this process is).
    let mut other = Command::new("/bin/sleep")
        .arg("60")
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let other_id = other.id().to_string();
    for marker in [ended_id, other_id] {
        f.clear_records();
        let out = f
            .command(
                &[
                    "prepare",
                    f.request.to_str().unwrap(),
                    f.run.to_str().unwrap(),
                ],
                "normal",
            )
            .env("DDF_RESTARTED_BY", &marker)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(4), "{marker}: {stderr}");
        assert!(
            stderr.contains("council: DDF_RESTARTED_BY does not name this process's waiting controller; unset it; no program was started"),
            "{marker}: {stderr}"
        );
        assert!(out.stdout.is_empty(), "{marker}: a result was printed");
        for (family, log, calls) in f.records() {
            assert_eq!(
                calls,
                Vec::<String>::new(),
                "{marker}: {family} ({log}) was started"
            );
        }
        assert!(!f.run.exists(), "{marker}: a run directory was made");
    }
    other.kill().unwrap();
    other.wait().unwrap();
}
