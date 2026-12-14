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

/// KI-342: off Linux the controller refuses every gate with this sentence, before Podman is asked
/// anything but `image inspect` and before any container starts (`judge_platform` in the review
/// crate's `sandbox.rs`).
const OFF_LINUX_REFUSAL: &str = "gate sandbox refused: the council's gates run on Linux only; on this system the controller cannot measure the machine its containers run on";

thread_local! {
    /// Each gate member's mismatch with the refusal off Linux, reported whole at the end of the
    /// test (see [`Fixture`]'s `Drop`), so one run shows every member.
    static OFF_LINUX_MISMATCHES: std::cell::RefCell<Vec<String>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// While a [`Members`] guard is held, dropping a fixture does not report: a test with a fixture
    /// per member reports once, after its last member.
    static MEMBERS_HELD: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Report the gate members that did not end in the refusal off Linux. Never on Linux, where none
/// is recorded.
fn report_off_linux_mismatches() {
    let mismatches = OFF_LINUX_MISMATCHES.take();
    assert!(
        mismatches.is_empty() || std::thread::panicking(),
        "{} gate member(s) did not end in the refusal of every gate off Linux (KI-342):\n{}",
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

/// Held by a test with a fixture per member: its gate members off Linux are reported together
/// when it drops.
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

/// The calls logged before a gate call, for [`gate_ran`]'s count (lane MAC2, ruling 2 row 4).
fn calls_before(f: &Fixture) -> Vec<String> {
    runtime_calls(f).unwrap_or_else(|error| panic!("the runtime's call log: {:?}", error.kind()))
}

/// What the refusal of every gate off Linux (KI-342) requires of one gate call whose fixture
/// completed preparation and image lookup, each with its evidence read (ruling 2, row 4: an
/// unreadable piece of evidence is a mismatch, never an empty one): exit 4; a line of stderr that
/// is exactly `error: ` and the sentence; a jobs directory that can be read, every entry of it too,
/// with no gate or sandbox job; and, since `before` (the log before the call), exactly one call of
/// the runtime, `image inspect`. Returns the mismatches.
fn refusal_mismatches(f: &Fixture, out: &Output, before: &[String]) -> Vec<String> {
    let mut wrong = Vec::new();
    if out.status.code() != Some(4) {
        wrong.push(format!("exit {:?}, expected Some(4)", out.status.code()));
    }
    let line = format!("error: {OFF_LINUX_REFUSAL}");
    if !String::from_utf8_lossy(&out.stderr)
        .lines()
        .any(|seen| seen == line)
    {
        wrong.push("no stderr line is the complete diagnostic".to_owned());
    }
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
    match fs::read_to_string(f.bin.join("runtime-calls.log")) {
        Err(error) => wrong.push(format!(
            "the runtime's call log could not be read: {:?}",
            error.kind()
        )),
        Ok(log) => {
            let calls = log.lines().collect::<Vec<_>>();
            if calls.len() < before.len() || calls[..before.len()] != *before {
                wrong.push("the runtime's call log changed before this call".to_owned());
            } else if calls[before.len()..] != [r#"["image", "inspect"]"#] {
                wrong.push(format!(
                    "the runtime was asked {:?}, expected one image inspect",
                    &calls[before.len()..]
                ));
            }
        }
    }
    wrong
}

/// A gate member's output. On Linux: true, and the member goes on to its own expectations,
/// unchanged. Off Linux (KI-342) the platform's true expectation is the refusal of every gate
/// ([`refusal_mismatches`], `before` the runtime's call log before the call); a mismatch is
/// recorded for the report at the end of the test, and false ends the member there.
fn gate_ran(f: &Fixture, out: &Output, before: &[String], member: &str) -> bool {
    if cfg!(target_os = "linux") {
        return true;
    }
    let wrong = refusal_mismatches(f, out, before);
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
    false
}

/// A gate member: `ran!(&f, f.gate("tests"), "member", return)` is the gate's output on Linux;
/// off Linux it checks the refusal of every gate ([`gate_ran`], against the runtime's call log
/// read before the gate call) and ends the member with the given words (`return`, `continue`, or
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

/// Lane MAC2 (ruling 2, row 4): the refusal check of every gate off Linux fails without its
/// evidence, on every system (it is used off Linux only). Control: exit 4, the complete line,
/// a readable empty jobs directory, one `image inspect` since `before`: no mismatch. Each member
/// takes one piece away or changes it and must be named by its own words.
#[test]
fn the_refusal_check_needs_its_evidence() {
    use std::os::unix::process::ExitStatusExt as _;
    let f = Fixture::new();
    let jobs = f.run.join("jobs");
    let log = f.bin.join("runtime-calls.log");
    let inspect = "[\"image\", \"inspect\"]\n";
    let refused = |code: i32, stderr: &str| Output {
        status: std::process::ExitStatus::from_raw(code << 8),
        stdout: Vec::new(),
        stderr: stderr.as_bytes().to_vec(),
    };
    let line = format!("error: {OFF_LINUX_REFUSAL}\n");
    let reset = || {
        fs::create_dir_all(&jobs).unwrap();
        fs::write(&log, inspect).unwrap();
    };
    reset();
    assert_eq!(
        refusal_mismatches(&f, &refused(4, &line), &[]),
        Vec::<String>::new(),
        "(control)"
    );
    let words = |out: &Output, before: &[String]| refusal_mismatches(&f, out, before).join("; ");
    assert!(words(&refused(0, &line), &[]).contains("expected Some(4)"));
    let appended = format!("error: {OFF_LINUX_REFUSAL} and more\n");
    assert!(words(&refused(4, &appended), &[]).contains("complete diagnostic"));
    fs::write(&log, format!("{inspect}{inspect}")).unwrap();
    assert!(words(&refused(4, &line), &[]).contains("expected one image inspect"));
    fs::write(&log, "[\"info\", \"--format\"]\n").unwrap();
    assert!(words(&refused(4, &line), &[]).contains("expected one image inspect"));
    fs::remove_file(&log).unwrap();
    assert!(words(&refused(4, &line), &[]).contains("call log could not be read"));
    reset();
    let other = vec!["[\"rm\", \"--force\"]".to_owned()];
    assert!(words(&refused(4, &line), &other).contains("changed before this call"));
    fs::create_dir(jobs.join("gate-tests")).unwrap();
    assert!(words(&refused(4, &line), &[]).contains("a job was made: gate-tests"));
    fs::remove_dir(jobs.join("gate-tests")).unwrap();
    fs::remove_dir(&jobs).unwrap();
    assert!(words(&refused(4, &line), &[]).contains("jobs directory could not be read"));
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
    with open(os.path.join(here,'fds-'+os.path.basename(sys.argv[0])+tag+'.json'),'w') as f:json.dump({'fds':seen,'fd9':nine},f)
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
    let f = Fixture::new();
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
        let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = Fixture::new();
    f.prepare();
    fs::write(f.repository.join("x.rs"), "fn changed() {}\n").unwrap();
    assert_eq!(f.status().status.code(), Some(7));
    assert_eq!(
        f.review("correctness-codex", "independent", "normal")
            .status
            .code(),
        Some(4)
    );
    let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = Fixture::new();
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
/// (logging both to `fake-bin/runtime-control.log`). Every container is created, initialised, read
/// and started as the controller does it since lane GATE-MOUNTS: `create` records the container
/// (its `--volume`s, `--tmpfs`, `--env`s, working directory, network and command; a gate's argv is
/// appended as one JSON line to `<work>/runtime-argv.json`) and prints its id; `init` gives it a
/// process number and writes its OCI `config.json` under the fake graph root; `inspect` names both;
/// `unshare /usr/bin/head` prints its own mount table, Podman 6.2.1's set as read after `init`
/// with its own files bound to its id under the graph and run roots `info` reports, the
/// controller's volumes at their real device and source root, and its cgroup; `unshare
/// /usr/bin/readlink` its network namespace; `start --attach` runs the probe's report or the gate
/// argv with ONLY the `--env` values plus a PATH to the fake tools (no inherited environment), with
/// `/work`, `/src`, `/cargo-home` and `/vendor` mapped to their host paths, propagating the exit
/// code. Leading global flags are logged to `fake-bin/runtime-flags.log`. `DDF_FAKE_RUNTIME`
/// (inherited from the controller, never passed into the gate) plants runtime faults:
/// `hang_inspect`, `bad_id`, `orphan_inspect` (answers, then leaves a descendant holding the output
/// pipe), `linger` (the container never goes away) and `hang_exists`; `mode:job` limits a removal
/// fault to containers whose name contains `job`. A name listed in `fake-bin/occupied-names` is
/// refused as in use, like a container another invocation still holds. `info` answers rootless
/// (`rootful`: not; `bad_store`: storage it cannot parse), the rootless probe container reports the
/// caller's uid (`root_probe`: 0) and maps it to id 0 of Podman's namespace (`stand_in_map`: its
/// uid map is `0 5000 1`); its table holds (`extra_mount`) a bind at `/ddf-cn-hostile`, (`device`)
/// `/dev/fuse`; every container's (`host_shm`) its `/dev/shm` on a device of the caller's own mount
/// table, (`suffix_hostname`) a host file ending `/userdata/hostname` at `/etc/hostname`,
/// (`other_passwd`) another container's own `passwd`; a gate's but not the probe's
/// (`gate_changed`) a host bind at `/ddf-gm-changed`; (`hooks`) a declared OCI hook;
/// (`netns_host`) the networked container in the caller's network namespace; (`big_table`) a mount
/// table over the controller's cap (`+exits_after`: then a non-zero exit), (`exact_table`) an
/// answer of exactly the cap, 65,536 bytes, and a successful exit; (`job_create_fails`)
/// a job's `create` exits 125 after a passed probe; and `other_image`
/// resolves the tag to another image ID. The first two words of every call go to
/// `fake-bin/runtime-calls.log` (one JSON line each).
const FAKE_RUNTIME: &str = r"#!/usr/bin/python3
import hashlib,json,os,re,shutil,subprocess,sys,time
args=sys.argv[1:]
flags=[]
while args and args[0].startswith('--'):flags.append(args.pop(0))
here=os.path.dirname(os.path.abspath(__file__))
mode,_,only=os.environ.get('DDF_FAKE_RUNTIME','normal').partition(':')
modes=set(mode.split('+'))
image_id='0123456789abcdef'*4
state=os.path.join(here,'containers');os.makedirs(state,exist_ok=True)
graph=os.path.join(here,'storage');run_root=os.path.join(here,'run-root')
def control():
    with open(os.path.join(here,'runtime-control.log'),'a') as log:log.write(json.dumps(args)+'\n')
with open(os.path.join(here,'runtime-env.log'),'a') as seen:seen.write(' '.join(sorted(os.environ))+'\n')
with open(os.path.join(here,'runtime-calls.log'),'a') as calls:calls.write(json.dumps(args[:2])+'\n')
with open(os.path.join(here,'runtime-flags.log'),'a') as seen:seen.write(json.dumps(flags)+'\n')
def load(name):
    path=os.path.join(state,name+'.json')
    return json.load(open(path)) if os.path.exists(path) else None
def save(st):json.dump(st,open(os.path.join(state,st['name']+'.json'),'w'))
def by_pid(pid):
    for entry in os.listdir(state):
        st=json.load(open(os.path.join(state,entry)))
        if str(st.get('pid'))==pid:return st
    sys.exit(125)
def locate(path):
    path=os.path.realpath(path);best=None
    for line in open('/proc/self/mountinfo').read().splitlines():
        f=line.split(' ');point=f[4]
        if point=='/' or path==point or path.startswith(point+'/'):
            if best is None or len(point)>=len(best[2]):best=(f[2],f[3],point)
    dev,root,point=best;rest=path if point=='/' else path[len(point):]
    return dev,('/' if not rest else rest) if root=='/' else root+rest
def by_id(cid):
    for entry in os.listdir(state):
        st=json.load(open(os.path.join(state,entry)))
        if st['id']==cid:return st
    return None
def own(root,st,name):return root.rstrip('/')+'/overlay-containers/'+st['id']+'/userdata/'+name
if args[:2]==['image','inspect']:
    if 'hang_inspect' in modes:time.sleep(120)
    if args[-1]!='fake-gate':sys.exit(125)
    if 'orphan_inspect' in modes:
        pidfile=os.path.join(here,'orphan.pid')
        if os.fork()==0:
            # A descendant that keeps the output pipe open after the runtime itself exits.
            with open(pidfile+'.tmp','w') as out:out.write(str(os.getpid()))
            os.rename(pidfile+'.tmp',pidfile)
            time.sleep(120);os._exit(0)
        # Exit only once the descendant is recorded, so the controller cannot kill it first.
        while not os.path.exists(pidfile):time.sleep(0.01)
    shown='fedcba9876543210'*4 if 'other_image' in modes else image_id
    declared='not json' if 'bad_env_json' in modes else json.dumps(['PATH=/usr/bin:/bin','LANG=C.UTF-8'])
    print('not-an-image-id' if 'bad_id' in modes else 'sha256:'+shown+' '+declared);sys.exit(0)
if args[:1]==['info']:
    if '.Store' in ' '.join(args):
        os.makedirs(graph,exist_ok=True);os.makedirs(run_root,exist_ok=True)
        print('not json' if 'bad_store' in modes else ' '.join(json.dumps(p) for p in (graph,run_root,'overlay')));sys.exit(0)
    maps=json.dumps({'uidmap':[{'container_id':0,'host_id':os.geteuid(),'size':1}],'gidmap':[{'container_id':0,'host_id':os.getegid(),'size':1}]})
    print(('false ' if 'rootful' in modes else 'true ')+maps);sys.exit(0)
if args[:1]==['rm']:
    control()
    if os.path.exists(os.path.join(state,args[-1]+'.json')):os.remove(os.path.join(state,args[-1]+'.json'))
    sys.exit(0)
if args[:2]==['container','exists']:
    control()
    if only not in args[-1]:sys.exit(1)
    if 'hang_exists' in modes:time.sleep(120)
    sys.exit(0 if 'linger' in modes else 1)
if args[:1]==['create']:
    if 'job_create_fails' in modes and not any('-rootless-probe-' in x for x in args):
        print('Error: planted create failure',file=sys.stderr);sys.exit(125)
    mounts={};env={};workdir=None;name=None;tmpfs=[];network=None;i=1
    while args[i].startswith('--'):
        flag,_,value=args[i].partition('=')
        if flag=='--volume':
            host,target,_=value.split(':');mounts[target]=host
        elif flag=='--env':
            key,_,val=value.partition('=');env[key]=val
        elif flag=='--workdir':workdir=value
        elif flag=='--name':name=value
        elif flag=='--tmpfs':tmpfs.append(value.split(':')[0])
        elif flag=='--network':network=value
        i+=1
    image=args[i];inner=args[i+1:]
    assert '-rootless-probe-' in name or image==image_id,image
    occupied=os.path.join(here,'occupied-names')
    if os.path.exists(occupied) and name in open(occupied).read().split():
        print('container name in use: '+name,file=sys.stderr);sys.exit(125)
    if '/work' in mounts:
        with open(os.path.join(mounts['/work'],'runtime-argv.json'),'a') as log:log.write(json.dumps(sys.argv)+'\n')
    st={'id':hashlib.sha256(name.encode()).hexdigest(),'name':name,'mounts':mounts,'env':env,'workdir':workdir,'inner':inner,'tmpfs':tmpfs,'network':network,'probe':'-rootless-probe-' in name}
    save(st);print(st['id']);sys.exit(0)
if args[:1]==['init']:
    st=load(args[-1])
    if st is None:sys.exit(125)
    st['pid']=100000+len(os.listdir(state))+int(time.time()*1000)%100000;save(st)
    if 'env_blocked' in modes and not st['probe'] and '/work' in st['mounts']:os.makedirs(os.path.join(os.path.dirname(st['mounts']['/work']),'environment.json'),exist_ok=True)
    if 'no_config' in modes:sys.exit(0)
    bundle=os.path.dirname(own(graph,st,'config.json'));os.makedirs(bundle,exist_ok=True)
    hooks={'prestart':[{'path':'/usr/bin/true'}]} if 'hooks' in modes else {}
    json.dump({'ociVersion':'1.0.0','hooks':hooks},open(os.path.join(bundle,'config.json'),'w'));sys.exit(0)
if args[:1]==['inspect']:
    st=load(args[-1])
    if st is None:sys.exit(125)
    pid='0' if 'bad_pid0' in modes else 'x%d'%st['pid'] if 'bad_pidx' in modes else str(st['pid'])
    print('%s %s'%(pid,'0c68ad57'*8 if 'inspect_other_id' in modes else st['id']));sys.exit(0)
if args[:2]==['unshare','/usr/bin/readlink']:
    st=by_pid(args[-1].split('/')[2])
    print('nonsense' if 'bad_netns' in modes else os.readlink('/proc/self/ns/net') if 'netns_host' in modes and st['network']=='private' else 'net:[1]');sys.exit(0)
if args[:2]==['unshare','/usr/bin/head']:
    pid=args[-1].split('/')[2];st=by_pid(pid)
    gdev,groot=locate(graph);rdev,rroot=locate(run_root)
    MOUNTS=[('/etc/hostname','tmpfs',own(rroot,st,'hostname'),rdev),('/dev/shm','tmpfs','/',None),('/etc/passwd','btrfs',own(groot,st,'passwd'),gdev),('/etc/group','btrfs',own(groot,st,'group'),gdev),('/run/.containerenv','tmpfs',own(rroot,st,'.containerenv'),rdev),('/dev/null','devtmpfs','/null',None),('/dev/zero','devtmpfs','/zero',None),('/dev/full','devtmpfs','/full',None),('/dev/tty','devtmpfs','/tty',None),('/dev/random','devtmpfs','/random',None),('/dev/urandom','devtmpfs','/urandom',None),('/','overlay','/',None),('/run','tmpfs','/',None),('/tmp','tmpfs','/',None),('/proc','proc','/',None),('/dev','tmpfs','/',None),('/sys','sysfs','/',None),('/var/tmp','tmpfs','/',None),('/dev/pts','devpts','/',None),('/dev/mqueue','mqueue','/',None),('/sys/fs/cgroup','cgroup2','/fake.slice/libpod-'+st['id']+'.scope/container',None),('/proc/acpi','tmpfs','/',None),('/proc/scsi','tmpfs','/',None),('/proc/kcore','devtmpfs','/null',None),('/proc/keys','devtmpfs','/null',None),('/proc/latency_stats','devtmpfs','/null',None),('/sys/devices/virtual/powercap','tmpfs','/',None),('/proc/timer_list','devtmpfs','/null',None),('/sys/firmware','tmpfs','/',None),('/sys/fs/selinux','tmpfs','/',None),('/proc/interrupts','devtmpfs','/null',None),('/proc/asound','proc','/asound',None),('/proc/bus','proc','/bus',None),('/proc/fs','proc','/fs',None),('/proc/irq','proc','/irq',None),('/proc/sys','proc','/sys',None),('/proc/sysrq-trigger','proc','/sysrq-trigger',None)]
    if st['network']=='private':MOUNTS.append(('/etc/resolv.conf','tmpfs',own(rroot,st,'resolv.conf'),rdev))
    for target,host in st['mounts'].items():
        dev,root=locate(host);MOUNTS.append((target,'ext4',root,dev))
    for target in st['tmpfs']:MOUNTS.append((target,'tmpfs','/',None))
    if st['probe'] and 'extra_mount' in modes:MOUNTS.append(('/ddf-cn-hostile','ext4','/x',None))
    if st['probe'] and 'device' in modes:MOUNTS.append(('/dev/fuse','devtmpfs','/fuse',None))
    if 'host_shm' in modes:MOUNTS[1]=('/dev/shm','tmpfs','/',open('/proc/self/mountinfo').read().split()[2])
    if 'suffix_hostname' in modes:
        hostile=os.path.join(here,'hostile','userdata');os.makedirs(hostile,exist_ok=True);open(os.path.join(hostile,'hostname'),'w').write('x\n')
        MOUNTS[0]=('/etc/hostname','tmpfs')+tuple(reversed(locate(os.path.join(hostile,'hostname'))))
    if 'other_passwd' in modes:MOUNTS[2]=('/etc/passwd','btrfs',groot.rstrip('/')+'/overlay-containers/'+'0c68ad57'*8+'/userdata/passwd',gdev)
    if 'gate_changed' in modes and not st['probe']:
        dev,root=locate(here);MOUNTS.append(('/ddf-gm-changed','ext4',root,dev))
    lines=['%d 1 %s %s %s ro - %s %s rw'%(i,dev or '0:%d'%(90000+i),r,p,k,'shm' if p=='/dev/shm' and dev is None else k) for i,(p,k,r,dev) in enumerate(MOUNTS)]
    cid='0c68ad57'*8 if 'cgroup_other' in modes else st['id']
    if 'cgroup_other' in modes:lines=[l.replace('libpod-'+st['id'],'libpod-'+cid) for l in lines]
    if 'big_table' in modes:lines+=['%d 1 0:99999 / /ddf-big-%d ro - tmpfs tmpfs rw'%(i,i) for i in range(2000)]
    answer='==> /proc/%s/mountinfo <==\n%s\n\n==> /proc/%s/cgroup <==\n0::/fake.slice/libpod-%s.scope/container\n'%(pid,'\n'.join(lines),pid,cid)
    if 'exact_table' in modes:answer+=' '*(65536-len(answer.encode()))
    sys.stdout.write(answer)
    if 'exits_after' in modes:
        # The arm64 schedule, on purpose: the writer exits non-zero after a table over the cap.
        try:sys.stdout.flush()
        except Exception:pass
        os._exit(120)
    sys.exit(0)
assert args[:2]==['start','--attach'],args
st=by_id(args[-1])
if st is None:
    st=load(args[-1])
    if st is not None and 'swap_after_judge' in modes:
        print('started the container now named '+args[-1]+', not the judged one',file=sys.stderr);sys.exit(97)
if st is None:sys.exit(125)
os.remove(os.path.join(state,st['name']+'.json'))
if st['probe']:
    if 'probe_fail' in modes:sys.exit(125)
    uid=0 if 'root_probe' in modes else os.geteuid();gid=os.getegid()
    maps='0 5000 1' if 'stand_in_map' in modes else '0 1 %d\n%d 0 1'%(uid,uid)
    print('==> /proc/self/status <==\nUid:\t%d\t%d\t%d\t%d\nGid:\t%d\t%d\t%d\t%d\n\n==> /proc/self/uid_map <==\n%s\n\n==> /proc/self/gid_map <==\n0 1 %d\n%d 0 1\n'%(uid,uid,uid,uid,gid,gid,gid,gid,maps,gid,gid));sys.exit(0)
mounts=st['mounts'];inner=st['inner']
def host(text):
    return re.sub(r'(^|=)(/work|/vendor|/src|/cargo-home)(?=/|$)',lambda m:m.group(1)+mounts[m.group(2)],text)
env={key:host(val) for key,val in st['env'].items()}
env['PATH']=here+':/usr/bin:/bin'
exe=shutil.which(inner[0],path=env['PATH'])
sys.exit(subprocess.run([exe]+[host(a) for a in inner[1:]],cwd=host(st['workdir']),env=env).returncode)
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
        let f = Fixture::new();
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
        let f = Fixture::new();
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
        let f = Fixture::new();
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
    let f = Fixture::new();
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

fn oracle_fixture(mode: &str) -> Fixture {
    let f = Fixture::new();
    f.commit("src/lib.rs", ORACLE_LIB);
    f.commit("src/hidden.txt", "pub fn hidden() -> u32 {\n    3\n}\n");
    f.long_budget();
    f.prepare();
    f.install_gate(mode);
    f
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
        let f = oracle_fixture(mode);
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
    let f = oracle_fixture("hidden_test");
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
        let f = oracle_fixture(mode);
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
    let f = oracle_fixture("neutral_fails");
    let result = ran!(&f, f.gate("mutation"), "neutral_fails", return);
    assert_eq!(result.status.code(), Some(4));
    assert_eq!(oracle_witness(&f)["state"], "refused");
}

#[test]
fn a_test_harness_that_stops_building_is_still_test_code() {
    // A neutralised test-only `const fn` used in a test constant breaks only the harness.
    let f = oracle_fixture("harness_fails");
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
    let f = oracle_fixture("unreproducible");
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
    let f = oracle_fixture("restores");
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
    let f = oracle_fixture("hidden_test");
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
    let f = oracle_fixture("drift_on_pass");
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
    let f = oracle_fixture("foreign_reads_tree");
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
        let f = oracle_fixture(mode);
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
    let f = Fixture::new();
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
    let f = oracle_fixture("path_dep_ships");
    let result = ran!(&f, f.gate("mutation"), "path_dep_ships", return);
    assert_eq!(result.status.code(), Some(4));
    let witness = oracle_witness(&f);
    assert_eq!(witness["state"], "refused", "{witness}");
    assert_eq!(witness["refused"][0]["function"], "hidden", "{witness}");
}

#[test]
fn a_build_script_setting_cfg_test_is_refused_from_cargos_report() {
    let f = oracle_fixture("build_script_cfg");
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
    let f = oracle_fixture("incremental_history");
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
    let f = oracle_fixture("drifts");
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
    let f = oracle_fixture("mir_blind");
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
        let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = Fixture::new();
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

/// Register KI-432, lane INPUT (Vesper's answer 0, Q4: a pin, no product change): `prepare`
/// uses two forms of Git standard input, an object to re-hash (`--stdin`) and the snapshot's
/// paths (`--stdin-paths`). A Git that exits 0 reading none of them and printing nothing is
/// refused by what its output must be, an object's own ID and one ID per path, before any run
/// exists. The stand-in Git ahead of the real one on `PATH` does so for one form; a stand-in that
/// passes every call through prepares the same change (the control).
#[test]
fn prepare_refuses_a_git_that_hashes_no_input() {
    let real = std::env::var_os("PATH")
        .and_then(|path| {
            std::env::split_paths(&path)
                .map(|dir| dir.join("git"))
                .find(|git| git.is_absolute() && git.is_file())
        })
        .expect("a Git on PATH");
    for (form, refusal) in [
        ("", ""),
        ("--stdin ", "a base object does not hash to its ID"),
        ("--stdin-paths ", "snapshot hashing was incomplete"),
    ] {
        let f = Fixture::new();
        // (the pattern `" --stdin "` does not match `--stdin-paths`, which a space follows)
        let stand_in = format!(
            "#!/bin/sh\ncase \" $* \" in\n  *\" hash-object \"*\" {form}\"*) exit 0;;\nesac\nexec '{}' \"$@\"\n",
            real.display()
        );
        let git_path = f.bin.join("git");
        fs::write(
            &git_path,
            if form.is_empty() {
                format!("#!/bin/sh\nexec '{}' \"$@\"\n", real.display())
            } else {
                stand_in
            },
        )
        .unwrap();
        fs::set_permissions(&git_path, fs::Permissions::from_mode(0o700)).unwrap();
        // (a file outside the analysis, changed after the base: its base blob is re-hashed and the
        // snapshot hashed, as in `a_forged_base_object_is_refused_before_any_run_exists`)
        f.commit("y.rs", "pub fn before() {}\n");
        let result = prepare_with_mutation_base(&f, |f| {
            fs::write(f.repository.join("y.rs"), "pub fn after() {}\n").unwrap();
        });
        let said = String::from_utf8_lossy(&result.stderr);
        if form.is_empty() {
            assert!(
                result.status.success(),
                "(control) prepare through a Git that reads its input failed: {said}"
            );
            continue;
        }
        assert!(
            said.contains(refusal),
            "expected Git refusal containing {refusal:?} for {form}: {said}"
        );
        assert_eq!(result.status.code(), Some(4), "{form}: {said}");
        assert!(!f.run.exists(), "{form}: a run exists after the refusal");
    }
}

#[test]
fn a_binary_base_file_turned_into_rust_is_in_scope() {
    let f = Fixture::new();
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
    let f = Fixture::new();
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
        let f = Fixture::new();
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
    let f = Fixture::new();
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
        let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = Fixture::new();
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

    let f = Fixture::new();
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
    let f = Fixture::new();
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
        let f = Fixture::new();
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
        let f = Fixture::new();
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
    let f = Fixture::new();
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
        let f = Fixture::new();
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
        let f = Fixture::new();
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
    let f = Fixture::new();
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
        let f = Fixture::new();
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
    let f = Fixture::new();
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
        let f = Fixture::new();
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
        let f = Fixture::new();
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
    let f = Fixture::new();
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
        let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = Fixture::new();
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

    let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = Fixture::new();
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
/// The fake runtime's modes each refused before any job slot by [`a_gate_runs_only_under_measured_rootless_podman`],
/// with the words its refusal must show.
const REFUSED_BEFORE_ANY_SLOT: &[(&str, &str)] = &[
    ("rootful", "Podman reports rootless=false"),
    ("root_probe", "the probe container ran as 0:"),
    ("stand_in_map", "the probe container's maps put its"),
    ("extra_mount", "/ddf-cn-hostile (ext4)"),
    ("device", "/dev/fuse (devtmpfs)"),
    ("host_shm", "/dev/shm (tmpfs, on host device "),
    // Lane GATE-MOUNTS (KI-307): Podman's own files are this container's, not a host file
    // whose path ends as Podman's does, nor another container's.
    (
        "suffix_hostname",
        "/etc/hostname (tmpfs, not this container's own file in Podman's storage)",
    ),
    (
        "other_passwd",
        "/etc/passwd (btrfs, not this container's own file in Podman's storage)",
    ),
    (
        "hooks",
        "the container's OCI configuration declares hooks (prestart)",
    ),
    ("bad_store", "Podman's storage (`podman info`: GraphRoot"),
    // Ruling 1, rows 3 and 4: the judge's inputs, each refused by its words.
    ("bad_netns", "not net:[<inode>]"),
    ("cgroup_other", "does not name it (libpod-<id>)"),
    (
        "inspect_other_id",
        "did not name its process and the id `podman create` printed",
    ),
    (
        "bad_pid0",
        "did not name its process and the id `podman create` printed",
    ),
    (
        "bad_pidx",
        "did not name its process and the id `podman create` printed",
    ),
    (
        "no_config",
        "the container's OCI configuration (config.json) could not be read",
    ),
    (
        "big_table",
        "reached the controller's read limit (65536 bytes)",
    ),
    // Ruling 2, row 5: over the cap and then a non-zero exit (CI's arm64 schedule, built on
    // purpose): still refused for the size.
    (
        "big_table+exits_after",
        "reached the controller's read limit (65536 bytes)",
    ),
    // KI-385: exactly the cap and a successful exit: refused, read whole, by the same words
    // ("is larger than the controller reads" was said of it).
    (
        "exact_table",
        "reached the controller's read limit (65536 bytes)",
    ),
    (
        "probe_fail",
        "the rootless probe container exited with status 125",
    ),
    ("linger:rootless-probe", "-rootless-probe-"),
    (
        "bad_env_json",
        "declared environment (`Config.Env` of `podman image inspect`)",
    ),
];

#[test]
fn a_gate_runs_only_under_measured_rootless_podman() {
    let _members = members();
    for &(mode, words) in REFUSED_BEFORE_ANY_SLOT {
        let f = Fixture::new();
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
        assert!(
            stderr.contains(words),
            "{mode}: not refused by its words: {stderr}"
        );
        assert_eq!(result.status.code(), Some(4), "{mode}: {stderr}");
        assert_eq!(
            fs::read_dir(f.run.join("jobs")).unwrap().count(),
            0,
            "{mode}"
        );
    }
    let f = Fixture::new();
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
    assert_eq!(rootless["probe_mounts"].as_array().unwrap().len(), 37);
    // Lane GATE-MOUNTS: the gate's own container was judged too, and every call of the runtime
    // ended its global flags with the council's empty default-mounts file (KI-381).
    assert_eq!(
        environment["container"]["mounts"].as_array().unwrap().len(),
        41
    );
    // Ruling 1, row 6: the measured namespaces, the container's and the controller's.
    assert_eq!(environment["container"]["network_namespace"], "net:[1]");
    assert_ne!(
        environment["container"]["controller_network_namespace"],
        environment["container"]["network_namespace"]
    );
    assert_eq!(environment["container"]["hooks"], serde_json::json!([]));
    let flags = fs::read_to_string(f.bin.join("runtime-flags.log")).unwrap();
    assert!(
        flags
            .lines()
            .all(|line| line.ends_with("\"--default-mounts-file=/dev/null\"]")),
        "{flags}"
    );
    // The probe container was proved gone like every gate container.
    assert!(
        f.control_log()
            .iter()
            .any(|c| c[..2] == ["container", "exists"] && c[2].contains("-rootless-probe-"))
    );
}

/// Ruling 1, row 1: a job's container refused after its slot exists (its own table judged, or its
/// record not written) is removed, and when its removal is not proved (`rm` fails and `container
/// exists` says it is still there: `linger`) the refusal keeps the first cause and says which
/// container was not removed.
#[test]
fn a_refused_job_container_that_was_not_removed_is_named() {
    let _members = members();
    for (mode, cause) in [
        (
            "gate_changed+linger:sandbox-vendor",
            "/ddf-gm-changed (ext4, on host device ",
        ),
        (
            "env_blocked+linger:sandbox-vendor",
            "environment.json: entity already exists",
        ),
    ] {
        let f = Fixture::new();
        f.prepare();
        f.install_gate("valid");
        let before = calls_before(&f);
        let result = f.gate_with("tests", mode);
        if !gate_ran(&f, &result, &before, mode) {
            continue;
        }
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains(cause)
                && stderr.contains("gate container was not provably removed: ddf-council-")
                && stderr.contains("-sandbox-vendor-"),
            "{mode}: the refusal did not keep both causes: {stderr}"
        );
        assert_eq!(result.status.code(), Some(4), "{mode}: {stderr}");
        assert!(
            !f.run.join("jobs/sandbox-vendor/execution.json").exists(),
            "{mode}"
        );
    }
}

/// Ruling 2, row 1 (Astra's control): after a passed probe, a job's `podman create` exits 125.
/// No container existed to judge, so the refusal and the job's marker keep the create's own words
/// and make no judgment claim; the two-line diagnostic prefixes rejection by the job's sandbox
/// judge only.
#[test]
fn a_failed_job_create_keeps_its_own_words() {
    let f = Fixture::new();
    f.prepare();
    f.install_gate("valid");
    let result = ran!(
        &f,
        f.gate_with("tests", "job_create_fails"),
        "create",
        return
    );
    let stderr = String::from_utf8_lossy(&result.stderr);
    let marker = fs::read_to_string(f.run.join("jobs/sandbox-vendor/sandbox-refusal.txt"))
        .unwrap_or_default();
    assert!(
        !stderr.contains("failed its own sandbox check")
            && !marker.contains("failed its own sandbox check"),
        "a failed create was called a sandbox check: {stderr} / {marker}"
    );
    assert!(
        marker.contains("`podman create` of the container ddf-council-")
            && marker.contains("exited with status 125"),
        "the create's cause did not survive in the marker: {marker}"
    );
    assert_eq!(result.status.code(), Some(4), "{stderr}");
}

/// Ruling 1, row 2: the judged container is started by the id it was judged under. The fake's
/// `swap_after_judge` mode starts another container when it is asked by name (exit 97).
#[test]
fn the_judged_container_is_started_by_its_id() {
    let f = Fixture::new();
    f.prepare();
    f.install_gate("valid");
    let result = ran!(&f, f.gate_with("tests", "swap_after_judge"), "swap", return);
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        !stderr.contains("not the judged one") && result.status.code() == Some(0),
        "a container other than the judged one was started: {stderr}"
    );
}

/// Ruling 1, row 5: `head` and `readlink`, which `podman unshare` runs to read a container's own
/// table, are found in absolute `PATH` entries; with a `PATH` that holds neither, every gate is
/// refused before any slot, naming the program.
#[test]
fn the_host_tools_are_found_in_absolute_path_entries() {
    let f = Fixture::new();
    f.prepare();
    f.install_gate("valid");
    let before = calls_before(&f);
    let refused = f
        .command(
            &["gate", f.run.to_str().unwrap(), "tests", "--execute"],
            "normal",
        )
        .env("PATH", &f.bin)
        .output()
        .unwrap();
    if !gate_ran(&f, &refused, &before, "no head") {
        return;
    }
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("`head` is not found in an absolute PATH entry"),
        "a missing head was not refused by name: {stderr}"
    );
    assert_eq!(refused.status.code(), Some(4), "{stderr}");
    assert_eq!(fs::read_dir(f.run.join("jobs")).unwrap().count(), 0);
}

/// KI-381: the council passes its own empty default-mounts file on every Podman call, so the
/// operator's runtime words may not carry one: refused by name before any job slot, and before
/// Podman is asked anything. The control: the same runtime without the flag runs the gate.
#[test]
fn the_operators_default_mounts_file_is_refused_end_to_end() {
    let f = Fixture::new();
    f.prepare();
    f.install_gate("valid");
    let runtime = format!(
        "{} --default-mounts-file=/etc/mounts.conf",
        f.bin.join("podman").display()
    );
    let before = calls_before(&f);
    let refused = f
        .command(
            &["gate", f.run.to_str().unwrap(), "tests", "--execute"],
            "normal",
        )
        .env("DDF_COUNCIL_PODMAN", &runtime)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("DDF_COUNCIL_PODMAN holds --default-mounts-file=/etc/mounts.conf"),
        "the operator's --default-mounts-file was not refused by name: {stderr}"
    );
    assert_eq!(refused.status.code(), Some(4), "{stderr}");
    assert_eq!(fs::read_dir(f.run.join("jobs")).unwrap().count(), 0);
    assert_eq!(runtime_calls(&f).unwrap(), before);
    let ran = ran!(&f, f.gate("tests"), "control", return);
    assert_eq!(
        ran.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&ran.stderr)
    );
}

/// Lane GATE-MOUNTS: a gate's own container is judged after its slot exists, before its command
/// starts. A configuration that changed after the probe (`gate_changed`: a host bind in the gate's
/// table only), and a networked vendoring container in the controller's own network namespace
/// (`netns_host`, KI-380), are refused with the point's or the namespace's words; the job says so
/// in `sandbox-refusal.txt`, no receipt is written and the gate's command never started.
#[test]
fn a_gate_container_that_differs_from_the_probe_is_refused_before_it_starts() {
    let _members = members();
    for (mode, job, words) in [
        (
            "gate_changed",
            "sandbox-vendor",
            "/ddf-gm-changed (ext4, on host device ",
        ),
        (
            "netns_host",
            "sandbox-vendor",
            "network namespace is the controller's own",
        ),
    ] {
        let f = Fixture::new();
        f.prepare();
        f.install_gate("valid");
        let before = calls_before(&f);
        let result = f.gate_with("tests", mode);
        if !gate_ran(&f, &result, &before, mode) {
            continue;
        }
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains(
                "This job's container failed its own sandbox check before its command started."
            ) && stderr.contains(words),
            "{mode}: the gate's own container was not refused: {stderr}"
        );
        assert_eq!(result.status.code(), Some(4), "{mode}: {stderr}");
        let jobdir = f.run.join("jobs").join(job);
        let said = fs::read_to_string(jobdir.join("sandbox-refusal.txt")).unwrap();
        assert!(said.contains(words), "{mode}: {said}");
        assert!(!jobdir.join("execution.json").exists(), "{mode}");
        assert!(!jobdir.join("environment.json").exists(), "{mode}");
        let calls = runtime_calls(&f).unwrap();
        assert_eq!(
            calls
                .iter()
                .filter(|call| call.starts_with("[\"start\""))
                .count(),
            1,
            "{mode}: only the probe started: {calls:?}"
        );
        // The refused container was proved gone.
        assert!(
            f.control_log()
                .iter()
                .any(|c| c[..2] == ["container", "exists"] && c[2].contains(&format!("-{job}-"))),
            "{mode}"
        );
    }
}

/// Lane CN round 2, row 4: Podman's documented remote selectors, in the controller's environment
/// or in the runtime's words, refuse the gate before any job slot.
#[test]
fn a_remote_podman_selector_refuses_the_gate_before_a_slot() {
    let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = Fixture::new();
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
/// the caller's environment is refused with words that say to unset it.
#[test]
fn the_restart_marker_reaches_no_child_and_a_stray_one_is_named() {
    let f = Fixture::new();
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
        !seen.contains("DDF_COUNCIL_RESTARTED_BY"),
        "the marker reached the runtime"
    );
    let stray = f
        .command(
            &["gate", f.run.to_str().unwrap(), "format", "--execute"],
            "normal",
        )
        .env("DDF_COUNCIL_RESTARTED_BY", "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&stray.stderr);
    assert_eq!(stray.status.code(), Some(4), "{stderr}");
    assert!(
        stderr.contains("DDF_COUNCIL_RESTARTED_BY is set in the caller's environment"),
        "{stderr}"
    );
}

/// Lane CN round 2, row 1: a provider starts, in its review and in its `--version` run, with
/// descriptors 0, 1 and 2 only, whatever the controller was started with. Here the controller is
/// started with descriptor 9 open on a canary file and inheritable; the control shows that a
/// program started that way reads the canary.
#[test]
fn a_provider_starts_with_no_descriptor_of_the_controller() {
    let f = Fixture::new();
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

/// Lane CN round 2, row 12: a provider whose answer is malformed (a protocol error) is not told
/// which environment names it had: the environment is not what failed.
#[test]
fn a_malformed_answer_gets_no_environment_remedy() {
    let f = Fixture::new();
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
        let f = Fixture::new();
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

/// KI-087: a run directory whose path holds `:` or `,` is refused at `prepare`, before anything
/// exists, instead of passing every review round and having each gate refused later.
#[test]
fn a_run_path_with_a_colon_or_comma_is_refused_at_prepare() {
    for name in ["run:x", "run,x"] {
        let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = Fixture::new();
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
    let f = oracle_fixture("hidden_test");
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

// ===== KI454 CI-ONLY MEASUREMENT (investigation MAC3, register KI-454): never merged. =====
// Vesper's points 7, 8 and 9 (mac3-review/vesper-answer-0-the-filter-on-macos.md, section 2).
// Every member is `#[ignore]`; the CI-only workflow runs them by name. Each prints lines that
// start with `KI454-MEASURE`; the controllers' own trace (crate `deep-diff-forge-review`,
// module `ki454`) is written only because these members set `DDF_KI454_TRACE_DIR`.

/// Starts the controller with exactly the descriptors the spec names (`NUM:PATH:i` inheritable,
/// `NUM:PATH:c` close-on-exec; the path `STDIN` is the wrapper's standard input, which the test
/// makes the write end of a pipe it reads, and which is then replaced by `/dev/null`); every other
/// descriptor above 2 the wrapper was itself handed is marked close-on-exec first and recorded
/// (what the test process hands down, explanation N1).
const KI454_WRAP: &str = r"import os,sys,json,resource
spec,out=sys.argv[1],sys.argv[2]
want={}
for item in filter(None,spec.split(',')):
    num,path,how=item.split(':')
    want[int(num)]=(path,how)
found=[]
soft=resource.getrlimit(resource.RLIMIT_NOFILE)[0]
top=4096 if soft<0 or soft>4096 else soft
for n in range(3,top):
    if n in want:continue
    try:
        st=os.fstat(n)
    except OSError:
        continue
    try:inh=os.get_inheritable(n)
    except OSError:inh=None
    found.append({'fd':n,'id':'%o/%d/%d'%(st.st_mode,st.st_dev,st.st_ino),'inheritable':inh})
    try:os.set_inheritable(n,False)
    except OSError:pass
made={}
for num,(path,how) in want.items():
    fd=os.dup(0) if path=='STDIN' else os.open(path,os.O_RDONLY)
    os.dup2(fd,num,inheritable=(how=='i'))
    os.close(fd)
    st=os.fstat(num)
    made[num]={'id':'%o/%d/%d'%(st.st_mode,st.st_dev,st.st_ino),'inheritable':os.get_inheritable(num)}
null=os.open('/dev/null',os.O_RDONLY);os.dup2(null,0);os.close(null)
with open(out,'a') as f:f.write(json.dumps({'pid':os.getpid(),'ppid':os.getppid(),'handed_down':found,'made':{str(k):v for k,v in made.items()}})+'\n')
os.execv(sys.argv[3],sys.argv[3:])
";

/// The provider: the stand-in of this file, which first appends what it holds at the given numbers
/// (identity by `fstat`, the close-on-exec bit by `fcntl`) and writes a marker line to each
/// (Vesper's point 7: a pipe marker; the test reads its own end of that pipe).
fn ki454_provider(numbers: &[i32], out: &std::path::Path) -> String {
    let recorder = format!(
        r"import fcntl
def _ki454():
    rec={{'pid':os.getpid(),'ppid':os.getppid(),'argv1':sys.argv[1:2]}}
    for k in {numbers:?}:
        try:
            st=os.fstat(k)
            rec[str(k)]={{'id':'%o/%d/%d'%(st.st_mode,st.st_dev,st.st_ino),'cloexec':bool(fcntl.fcntl(k,fcntl.F_GETFD)&fcntl.FD_CLOEXEC)}}
            try:os.write(k,('KI454-MARKER fd=%d pid=%d ppid=%d argv1=%s\n'%(k,os.getpid(),os.getppid(),sys.argv[1:2])).encode());rec[str(k)]['marker']='written'
            except OSError as e:rec[str(k)]['marker']='errno %d'%e.errno
        except OSError as e:
            rec[str(k)]={{'errno':e.errno}}
    with open({out:?},'a') as f:f.write(json.dumps(rec)+'\n')
_ki454()
",
        out = out.display().to_string()
    );
    FAKE.replacen(
        "import sys,json,os,time\n",
        &format!("import sys,json,os,time\n{recorder}"),
        1,
    )
}

/// Every line of every trace file in `dir`, in file order.
fn ki454_trace(dir: &std::path::Path) -> Vec<String> {
    let mut lines = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return lines;
    };
    let mut files: Vec<PathBuf> = entries.filter_map(|e| Some(e.ok()?.path())).collect();
    files.sort();
    for file in files {
        lines.extend(
            fs::read_to_string(&file)
                .unwrap_or_default()
                .lines()
                .map(str::to_owned),
        );
    }
    lines
}

/// The value of `key=` in a trace line (up to the next space).
fn ki454_field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let at = line.find(&format!(" {key}="))? + key.len() + 2;
    Some(line[at..].split(' ').next().unwrap_or(""))
}

struct Ki454Attempt {
    trace: Vec<String>,
    provider: Vec<serde_json::Value>,
    wrap: Vec<serde_json::Value>,
    markers: Vec<String>,
    status: Option<i32>,
    stderr: String,
}

/// One review in a run directory of its own, the controller started through the wrapper. With
/// `pipe`, the wrapper's standard input is the write end of a pipe whose read end this test reads
/// after the controller exited: the markers a provider wrote there.
fn ki454_attempt(
    f: &Fixture,
    label: &str,
    spec: &str,
    env: &[(&str, &str)],
    level: &str,
    pipe: bool,
) -> Ki454Attempt {
    let run = f.root.join(format!("ki454-run-{label}"));
    let trace = f.root.join(format!("ki454-trace-{label}"));
    let provider = f.bin.join("ki454-provider.jsonl");
    let wrap = f.root.join(format!("ki454-wrap-{label}.jsonl"));
    let _ = fs::remove_file(&provider);
    let prepared = f.call(
        &["prepare", f.request.to_str().unwrap(), run.to_str().unwrap()],
        "normal",
    );
    assert!(
        prepared.status.success(),
        "{}",
        String::from_utf8_lossy(&prepared.stderr)
    );
    let inner = f.command(
        &[
            "review",
            run.to_str().unwrap(),
            "correctness-codex",
            "independent",
            "--execute",
        ],
        "normal",
    );
    let mut outer = Command::new("/usr/bin/python3");
    outer
        .arg("-I")
        .arg("-c")
        .arg(KI454_WRAP)
        .arg(spec)
        .arg(&wrap)
        .arg(inner.get_program())
        .args(inner.get_args());
    for (key, value) in inner.get_envs() {
        match value {
            Some(value) => outer.env(key, value),
            None => outer.env_remove(key),
        };
    }
    outer
        .env("DDF_KI454_TRACE_DIR", &trace)
        .env("DDF_KI454_TRACE_LEVEL", level)
        .env_remove("DDF_KI454_INJECT_FC_DROP")
        .env_remove("DDF_KI454_INJECT_RC_DROP");
    for (key, value) in env {
        outer.env(key, value);
    }
    let reader = if pipe {
        let (reader, writer) = std::io::pipe().unwrap();
        outer.stdin(Stdio::from(writer));
        Some(reader)
    } else {
        outer.stdin(Stdio::null());
        None
    };
    let out = outer.output().unwrap();
    // The test's copy of the write end goes with the command; then the read end sees its end.
    drop(outer);
    let markers = match reader {
        None => Vec::new(),
        Some(mut reader) => {
            let (send, receive) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let mut text = String::new();
                let _ = std::io::Read::read_to_string(&mut reader, &mut text);
                let _ = send.send(text);
            });
            match receive.recv_timeout(Duration::from_secs(30)) {
                Ok(text) => text.lines().map(str::to_owned).collect(),
                Err(_) => vec!["READER-TIMEOUT (a process still holds the write end)".to_owned()],
            }
        }
    };
    let read_jsonl = |path: &std::path::Path| -> Vec<serde_json::Value> {
        fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    };
    Ki454Attempt {
        trace: ki454_trace(&trace),
        provider: read_jsonl(&provider),
        wrap: read_jsonl(&wrap),
        markers,
        status: out.status.code(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

/// What one attempt shows, as one `KI454-MEASURE e2e` line and the trace; returns the outcome.
/// "Reached" means a provider's marker came out of the test's own end of the pipe handed at `k`
/// (the identity of the open pipe, not the number); "parent" is the marker's `ppid` against the
/// controllers' pids in the trace.
fn ki454_judge(case: &str, a: &Ki454Attempt, k: i32) -> String {
    let pids = |role: &str| -> Vec<String> {
        a.trace
            .iter()
            .filter(|l| l.starts_with(&format!("KI454-MEASURE door role={role} ")))
            .filter_map(|l| ki454_field(l, "pid").map(str::to_owned))
            .collect()
    };
    let first_pids = pids("first");
    let rc_pids = pids("restarted");
    let has = |prefix: &str| a.trace.iter().any(|l| l.starts_with(prefix));
    let restarted = !rc_pids.is_empty();
    let spawned = has("KI454-MEASURE spawned");
    let fail_open_first = has("KI454-MEASURE FAIL-OPEN role=first");
    let fail_open_rc = has("KI454-MEASURE FAIL-OPEN role=restarted");
    let refused = has("KI454-MEASURE REFUSE");
    let marker_parent = |marker: &str| -> &'static str {
        let ppid = ki454_field(marker, "ppid").unwrap_or("");
        if first_pids.iter().any(|p| p == ppid) {
            "first"
        } else if rc_pids.iter().any(|p| p == ppid) {
            "restarted"
        } else {
            "other"
        }
    };
    let markers: Vec<String> = a
        .markers
        .iter()
        .filter(|m| m.starts_with("KI454-MARKER"))
        .map(|m| format!("{m} parent={}", marker_parent(m)))
        .collect();
    let from = |parent: &str| markers.iter().any(|m| m.ends_with(&format!("parent={parent}")));
    let outcome = if refused {
        "refused"
    } else if fail_open_first && from("first") && !restarted && !spawned {
        "fail-open-first-proved"
    } else if fail_open_rc && from("restarted") {
        "fail-open-restarted-proved"
    } else if fail_open_first || fail_open_rc {
        "fail-open-traced-not-proved"
    } else if !markers.is_empty() {
        "reached-without-fail-open-trace"
    } else if restarted {
        "restarted-clean"
    } else {
        "no-restart-nothing-reached"
    };
    let provider: Vec<String> = a
        .provider
        .iter()
        .map(|rec| format!("{}:ppid={}:at_k={}", rec["argv1"], rec["ppid"], rec[k.to_string()]))
        .collect();
    println!(
        "KI454-MEASURE e2e case={case} k={k} outcome={outcome} exit={:?} first_pids={first_pids:?} restarted={restarted} spawned={spawned} rc_pids={rc_pids:?} markers={markers:?} other_pipe_lines={:?} provider=[{}] wrap={} stderr_tail={:?}",
        a.status,
        a.markers.iter().filter(|m| !m.starts_with("KI454-MARKER")).collect::<Vec<_>>(),
        provider.join(";"),
        serde_json::to_string(&a.wrap).unwrap_or_default(),
        a.stderr.lines().last().unwrap_or("")
    );
    for line in &a.trace {
        println!(
            "KI454-MEASURE e2e-trace case={case} {}",
            line.strip_prefix("KI454-MEASURE ").unwrap_or(line)
        );
    }
    outcome.to_owned()
}

fn ki454_install_provider(f: &Fixture, numbers: &[i32]) {
    let script = ki454_provider(numbers, &f.bin.join("ki454-provider.jsonl"));
    for name in ["codex", "claude"] {
        fs::write(f.bin.join(name), &script).unwrap();
    }
}

/// Points 7 (controlled form), 8 (controlled form) and 9: seven cases, each once, each with its
/// expected outcome; every case is printed before the one assertion at the end. `k` is the write
/// end of a pipe the test reads (the only inheritable descriptor above 2 where the case names
/// only `k`); `j` is `/dev/null`.
#[test]
#[ignore = "KI454 CI-only measurement"]
fn ki454_e2e_controlled_cases() {
    let f = Fixture::new();
    let k = 140;
    let j = 141;
    ki454_install_provider(&f, &[k, j]);
    let ks = k.to_string();
    let inject_first = [("DDF_KI454_INJECT_FC_DROP", ks.as_str())];
    let inject_both = [
        ("DDF_KI454_INJECT_FC_DROP", ks.as_str()),
        ("DDF_KI454_INJECT_RC_DROP", ks.as_str()),
    ];
    let none: &[(&str, &str)] = &[];
    let inject_first: &[(&str, &str)] = &inject_first[..];
    let inject_both: &[(&str, &str)] = &inject_both[..];
    let cases: Vec<(&str, String, &[(&str, &str)], &str)> = vec![
        // Point 9: no descriptor above 2 (the pipe is not handed on: the wrapper's stdin only).
        ("none", String::new(), none, "no-restart-nothing-reached"),
        // Point 9: the pipe at k, close-on-exec.
        ("cloexec", format!("{k}:STDIN:c"), none, "no-restart-nothing-reached"),
        // The door's ordinary work: k kept, the controller re-started without it.
        ("restart", format!("{k}:STDIN:i"), none, "restarted-clean"),
        // Point 7, controlled: exactly one inheritable descriptor, the first controller's look at
        // k answers "not open" (injected); a marker through k proves the leak and no re-start.
        ("inject-first-drop", format!("{k}:STDIN:i"), inject_first, "fail-open-first-proved"),
        // Point 9, positive refusal: the first keeps j only; the re-started one finds k.
        ("refusal-positive", format!("{k}:STDIN:i,{j}:/dev/null:i"), inject_first, "refused"),
        // Point 8, controlled: as above, and the re-started controller's look at k also fails.
        ("inject-both-drop", format!("{k}:STDIN:i,{j}:/dev/null:i"), inject_both, "fail-open-restarted-proved"),
        // Point 9: an ordinary refusal without injection is not possible to make without a race;
        // this case repeats "restart" with j as well (two kept, both closed).
        ("restart-two", format!("{k}:STDIN:i,{j}:/dev/null:i"), none, "restarted-clean"),
    ];
    let mut wrong = Vec::new();
    for (case, spec, env, expected) in &cases {
        let a = ki454_attempt(&f, case, spec, env, "full", true);
        let got = ki454_judge(case, &a, k);
        println!(
            "KI454-MEASURE e2e-expect case={case} expected={expected} got={got} match={}",
            got == *expected
        );
        if got != *expected {
            wrong.push(format!("{case}: expected {expected}, got {got}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// Points 7 and 8, natural form: no injection. Sibling processes hold descriptor `k` open (on
/// `/dev/null`) and look it up in `/dev/fd` in a loop (the same-number pressure of candidate C2a)
/// while reviews run, each controller handed exactly one inheritable descriptor at `k`: the write
/// end of a pipe this test reads. Each attempt is judged as in the controlled cases; counts are
/// printed. `DDF_KI454_E2E_SECONDS` (default 240), `DDF_KI454_E2E_PRESSURE` (default 8),
/// `DDF_KI454_E2E_FD` (default 140), `DDF_KI454_E2E_LEVEL` (default `minimal`).
#[test]
#[ignore = "KI454 CI-only measurement"]
fn ki454_e2e_natural_under_same_number_pressure() {
    let number = |name: &str, default: u64| -> u64 {
        std::env::var(name)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    };
    let seconds = number("DDF_KI454_E2E_SECONDS", 240);
    let pressure = number("DDF_KI454_E2E_PRESSURE", 8);
    let k = i32::try_from(number("DDF_KI454_E2E_FD", 140)).unwrap();
    let level = std::env::var("DDF_KI454_E2E_LEVEL").unwrap_or_else(|_| "minimal".to_owned());
    let f = Fixture::new();
    ki454_install_provider(&f, &[k]);
    let stop = f.root.join("ki454-stop");
    let looker = format!(
        r"import os,sys,time
fd=os.open('/dev/null',os.O_RDONLY);os.dup2(fd,{k},inheritable=False);os.close(fd)
path='/dev/fd/{k}';n=0;errs={{}}
stop={stop:?}
end=time.time()+{limit}
while time.time()<end and not os.path.exists(stop):
    for _ in range(200):
        n+=1
        try:os.lstat(path)
        except OSError as e:errs[e.errno]=errs.get(e.errno,0)+1
print('KI454-MEASURE e2e-pressure pid=%d looks=%d errnos=%s'%(os.getpid(),n,sorted(errs.items())),flush=True)
",
        stop = stop.display().to_string(),
        limit = seconds + 60
    );
    let lookers: Vec<_> = (0..pressure)
        .map(|_| {
            Command::new("/usr/bin/python3")
                .arg("-I")
                .arg("-c")
                .arg(&looker)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let started = Instant::now();
    let mut counts: std::collections::BTreeMap<String, u32> = std::collections::BTreeMap::new();
    let mut attempt = 0_u32;
    while started.elapsed() < Duration::from_secs(seconds) {
        attempt += 1;
        let label = format!("n{attempt}");
        let a = ki454_attempt(&f, &label, &format!("{k}:STDIN:i"), &[], &level, true);
        let outcome = ki454_judge(&label, &a, k);
        *counts.entry(outcome).or_default() += 1;
        let _ = fs::remove_dir_all(f.root.join(format!("ki454-run-{label}")));
    }
    fs::write(&stop, b"").unwrap();
    for looker in lookers {
        let done = looker.wait_with_output().unwrap();
        print!("{}", String::from_utf8_lossy(&done.stdout));
    }
    println!(
        "KI454-MEASURE e2e-natural attempts={attempt} seconds={} pressure={pressure} k={k} level={level} counts={counts:?}",
        started.elapsed().as_secs()
    );
}

/// The test process's own descriptors above 2 (what every controller a test starts may be handed;
/// explanation N1), with identity by a duplicate made through `/dev/fd/N`.
#[test]
#[ignore = "KI454 CI-only measurement"]
fn ki454_test_process_descriptors() {
    use std::os::unix::fs::MetadataExt as _;
    let listed: Vec<String> = fs::read_dir("/dev/fd")
        .unwrap()
        .map(|e| match e {
            Ok(e) => e.file_name().to_string_lossy().into_owned(),
            Err(e) => format!("ERR{:?}", e.raw_os_error()),
        })
        .collect();
    println!(
        "KI454-MEASURE testproc pid={} ppid_unknown listed={listed:?}",
        std::process::id()
    );
    for n in 3..2048 {
        let path = format!("/dev/fd/{n}");
        let dup = fs::File::open(&path).or_else(|_| fs::OpenOptions::new().write(true).open(&path));
        if let Ok(file) = dup {
            let id = file
                .metadata()
                .map(|m| format!("{:o}/{}/{}", m.mode(), m.dev(), m.ino()))
                .unwrap_or_else(|e| format!("err{:?}", e.raw_os_error()));
            println!("KI454-MEASURE testproc fd={n} id={id}");
        }
    }
}
