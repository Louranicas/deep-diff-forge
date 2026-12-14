//! Anchor B-07: the local replica `scripts/ci_local.sh` runs every step of the CI gate jobs. Each
//! replica step is labelled with the exact name of the `ci.yml` step it replicates; this compares
//! the two lists (it is not a YAML executor), so a CI step added without a replica step, or a
//! replica step whose CI step was renamed or removed, fails.

use std::collections::BTreeSet;

/// The CI jobs the replica stands in for. The council sandbox and diff-mutation jobs need Podman
/// or hours of mutation and are run separately (`scripts/diff_mutation.sh`); the macOS job needs a
/// macOS runner.
const GATE_JOBS: &[&str] = &["secrets", "msrv", "gate", "supply-chain"];

/// CI steps that only install a tool the replica expects on the machine already.
const SETUP_ONLY: &[&str] = &["install host cargo-deny", "install cargo-audit"];

/// Steps only the local gate runs. GitHub is a mirror here and its workflow is not changed for
/// them; each must be a label of `scripts/ci_local.sh` and no CI step's name (S3.17b.b).
const LOCAL_ONLY: &[&str] = &[
    "release-script self-test",
    "comparison corpus manifest",
    "diagnostics contract",
    "contract matrix",
    "council sandbox planted breaches (real Podman)",
];

/// One step of a CI job: its name (if any) and whether it has a `run:` (else it `uses:` an action).
#[derive(Debug, PartialEq)]
struct CiStep {
    job: String,
    name: Option<String>,
    runs: bool,
}

/// The steps of every job in a workflow, read line by line from its fixed two-space layout.
fn ci_steps(workflow: &str) -> Vec<CiStep> {
    let mut steps: Vec<CiStep> = Vec::new();
    let mut job = None;
    let mut in_jobs = false;
    for line in workflow.lines() {
        if line == "jobs:" {
            in_jobs = true;
            continue;
        }
        if !in_jobs {
            continue;
        }
        if let Some(key) = line
            .strip_prefix("  ")
            .and_then(|rest| rest.strip_suffix(':'))
            && !key.starts_with(' ')
            && !key.contains(' ')
        {
            job = Some(key.to_owned());
            continue;
        }
        let Some(job) = &job else { continue };
        let (body, starts) = match line.strip_prefix("      - ") {
            Some(body) => (body, true),
            None => match line.strip_prefix("        ") {
                Some(body) if !body.starts_with(' ') => (body, false),
                _ => continue,
            },
        };
        if starts {
            steps.push(CiStep {
                job: job.clone(),
                name: None,
                runs: false,
            });
        }
        let Some(step) = steps.last_mut().filter(|step| &step.job == job) else {
            continue;
        };
        if let Some(name) = body.strip_prefix("name: ") {
            step.name = Some(name.trim().trim_matches('"').to_owned());
        } else if body.starts_with("run:") {
            step.runs = true;
        }
    }
    steps
}

/// The replica's labels that name neither a CI step in `ci` nor a member of `local_only`.
fn unlisted<'a>(
    labels: &'a BTreeSet<String>,
    ci: &BTreeSet<String>,
    local_only: &[&str],
) -> Vec<&'a String> {
    labels
        .iter()
        .filter(|label| !ci.contains(*label) && !local_only.contains(&label.as_str()))
        .collect()
}

/// The CI step names the replica's `step "<label>"` calls claim, without any ` :: <part>`.
fn replica_labels(script: &str) -> BTreeSet<String> {
    script
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("step \""))
        .filter_map(|rest| rest.split_once('"').map(|(label, _)| label))
        .map(|label| label.split(" :: ").next().unwrap().to_owned())
        .collect()
}

#[test]
fn the_replica_runs_every_ci_gate_step_and_only_those() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let workflow = std::fs::read_to_string(format!("{root}/.github/workflows/ci.yml")).unwrap();
    let script = std::fs::read_to_string(format!("{root}/scripts/ci_local.sh")).unwrap();
    let steps: Vec<_> = ci_steps(&workflow)
        .into_iter()
        .filter(|step| GATE_JOBS.contains(&step.job.as_str()))
        .collect();
    let unnamed: Vec<_> = steps
        .iter()
        .filter(|step| step.runs && step.name.is_none())
        .collect();
    assert!(unnamed.is_empty(), "name these CI steps: {unnamed:?}");
    let named = |runs_only: bool| -> BTreeSet<String> {
        steps
            .iter()
            .filter(|step| step.runs || !runs_only)
            .filter_map(|step| step.name.clone())
            .collect()
    };
    let (runs, all) = (named(true), named(false));
    let labels = replica_labels(&script);
    let unreplicated: Vec<_> = runs
        .iter()
        .filter(|name| !labels.contains(*name) && !SETUP_ONLY.contains(&name.as_str()))
        .collect();
    let orphaned = unlisted(&labels, &all, LOCAL_ONLY);
    let stale: Vec<_> = SETUP_ONLY
        .iter()
        .filter(|name| !runs.contains(**name))
        .collect();
    assert!(
        unreplicated.is_empty() && orphaned.is_empty() && stale.is_empty(),
        "scripts/ci_local.sh and ci.yml disagree.\n  CI steps with no replica step: {unreplicated:?}\n  replica steps naming no CI step and not in LOCAL_ONLY: {orphaned:?}\n  setup-only names no CI step has: {stale:?}"
    );
}

/// S3.17b.b: a step only the local gate runs is listed in [`LOCAL_ONLY`], not added to GitHub's
/// workflow. Every member is a label of the script and no CI step's name, so the list cannot
/// rot; a label in neither ci.yml nor the list is refused.
#[test]
fn a_local_only_gate_step_is_listed_and_named() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let workflow = std::fs::read_to_string(format!("{root}/.github/workflows/ci.yml")).unwrap();
    let script = std::fs::read_to_string(format!("{root}/scripts/ci_local.sh")).unwrap();
    let labels = replica_labels(&script);
    let ci: BTreeSet<String> = ci_steps(&workflow)
        .into_iter()
        .filter_map(|step| step.name)
        .collect();
    let unlabelled: Vec<_> = LOCAL_ONLY
        .iter()
        .filter(|name| !labels.contains(**name))
        .collect();
    let in_ci: Vec<_> = LOCAL_ONLY
        .iter()
        .filter(|name| ci.contains(**name))
        .collect();
    assert!(
        unlabelled.is_empty() && in_ci.is_empty(),
        "LOCAL_ONLY has names that are no label of scripts/ci_local.sh: {unlabelled:?}; names of CI steps: {in_ci:?}"
    );
    let planted = replica_labels("step \"one\" true\nstep \"local\" true\nstep \"neither\" true\n");
    let ci_one = BTreeSet::from(["one".to_owned()]);
    assert_eq!(
        unlisted(&planted, &ci_one, &["local"]),
        ["neither"],
        "a label in neither ci.yml nor LOCAL_ONLY must be refused, and only that one"
    );
}

#[test]
fn the_parsers_read_steps_jobs_and_labels() {
    let workflow = "on:\n  push:\njobs:\n  a:\n    steps:\n      - uses: x\n      - name: one\n        run: echo\n      - run: bare\n  b:\n    steps:\n      - name: \"two\"\n        uses: y\n";
    let step = |job: &str, name: Option<&str>, runs| CiStep {
        job: job.into(),
        name: name.map(Into::into),
        runs,
    };
    assert_eq!(
        ci_steps(workflow),
        [
            step("a", None, false),
            step("a", Some("one"), true),
            step("a", None, true),
            step("b", Some("two"), false),
        ]
    );
    let labels = replica_labels("step \"one\" echo\n  step \"two :: $c\" x\n# step \"no\"\n");
    assert_eq!(labels.into_iter().collect::<Vec<_>>(), ["one", "two"]);
}

/// The `toolchain:` each job of a workflow pins, in order.
fn ci_toolchains(workflow: &str) -> Vec<(String, String)> {
    let mut pins = Vec::new();
    let mut job = None;
    for line in workflow.lines().skip_while(|line| *line != "jobs:") {
        if let Some(key) = line
            .strip_prefix("  ")
            .and_then(|rest| rest.strip_suffix(':'))
            && !key.starts_with(' ')
            && !key.contains(' ')
        {
            job = Some(key.to_owned());
        } else if let (Some(job), Some(pin)) = (&job, line.trim_start().strip_prefix("toolchain: "))
        {
            pins.push((job.clone(), pin.trim().to_owned()));
        }
    }
    pins
}

/// The toolchain the replica pins for every step (`toolchain=<x>`), and the one its MSRV step
/// names (`cargo +<x>`).
fn replica_toolchains(script: &str) -> (Option<&str>, Option<&str>) {
    let pinned = script
        .lines()
        .find_map(|line| line.strip_prefix("toolchain="));
    let msrv = script
        .lines()
        .filter(|line| line.starts_with("step \"check on Rust "))
        .find_map(|line| line.split("cargo +").nth(1)?.split_whitespace().next());
    (pinned, msrv)
}

#[test]
fn the_replica_runs_on_the_toolchains_ci_pins() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let workflow = std::fs::read_to_string(format!("{root}/.github/workflows/ci.yml")).unwrap();
    let script = std::fs::read_to_string(format!("{root}/scripts/ci_local.sh")).unwrap();
    let (pinned, msrv) = replica_toolchains(&script);
    let pins: Vec<_> = ci_toolchains(&workflow)
        .into_iter()
        .filter(|(job, _)| GATE_JOBS.contains(&job.as_str()))
        .collect();
    assert!(
        pins.len() >= 3,
        "only {pins:?} pinned: the reader is broken"
    );
    for (job, pin) in &pins {
        let replica = if job == "msrv" { msrv } else { pinned };
        assert_eq!(
            replica,
            Some(pin.as_str()),
            "ci.yml job `{job}` runs on Rust {pin}; scripts/ci_local.sh must run its steps on the same toolchain (a floating default drifts on the next `rustup update`)"
        );
    }
}

#[test]
fn the_toolchain_readers_read_pins() {
    let workflow = "on:\njobs:\n  a:\n    steps:\n      - uses: x\n        with:\n          toolchain: 1.2.3\n  b:\n    steps:\n      - with:\n          toolchain: 1.0.0\n";
    assert_eq!(
        ci_toolchains(workflow),
        [("a".into(), "1.2.3".into()), ("b".into(), "1.0.0".into())]
    );
    let script =
        "toolchain=1.2.3\nstep \"check on Rust 1.0\" cargo +1.0.0 check\nstep \"x\" cargo +9 y\n";
    assert_eq!(replica_toolchains(script), (Some("1.2.3"), Some("1.0.0")));
    assert_eq!(replica_toolchains("step \"x\" cargo check\n"), (None, None));
}

/// The one-line `run:` of the step named `name` in `job` of a workflow (`None` when the step is
/// not there or its `run:` is a block).
fn ci_run(workflow: &str, job: &str, name: &str) -> Option<String> {
    let mut in_job = false;
    let mut in_step = false;
    for line in workflow.lines().skip_while(|line| *line != "jobs:") {
        if let Some(key) = line
            .strip_prefix("  ")
            .and_then(|rest| rest.strip_suffix(':'))
            && !key.starts_with(' ')
            && !key.contains(' ')
        {
            in_job = key == job;
            in_step = false;
            continue;
        }
        if !in_job {
            continue;
        }
        if let Some(body) = line.strip_prefix("      - ") {
            in_step = body
                .strip_prefix("name: ")
                .map(|step| step.trim().trim_matches('"'))
                == Some(name);
        } else if in_step && let Some(run) = line.strip_prefix("        run: ") {
            let run = run.trim();
            return (run != "|" && run != ">").then(|| run.to_owned());
        }
    }
    None
}

/// The command of the replica's `step "<label>" <command>` line.
fn replica_command<'a>(script: &'a str, label: &str) -> Option<&'a str> {
    let head = format!("step \"{label}\" ");
    script
        .lines()
        .find_map(|line| line.strip_prefix(head.as_str()))
        .map(str::trim)
}

/// P5b: the gate's test step is one script, `scripts/test_step.sh`, which CI's job `gate` and
/// the replica both run (its behaviour: `repo_scripts.rs`,
/// `the_test_step_runs_every_load_sensitive_test_alone_after_the_others`), and so does CI's job
/// `macos` (C1 of 0.11.1: in PR #131's two macOS runs, tests of `LOAD_SENSITIVE` failed there
/// while the whole suite ran at once). And no run of the workspace's tests in ci.yml, the
/// replica or that script stops at the first failing test binary: each has `--no-fail-fast`.
#[test]
fn the_test_step_is_one_script_and_never_stops_at_the_first_failing_binary() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let read = |path: &str| std::fs::read_to_string(format!("{root}/{path}")).unwrap();
    let (workflow, script, step) = (
        read(".github/workflows/ci.yml"),
        read("scripts/ci_local.sh"),
        read("scripts/test_step.sh"),
    );
    assert_eq!(
        ci_run(&workflow, "gate", "test").as_deref(),
        Some("scripts/test_step.sh")
    );
    assert_eq!(
        ci_run(&workflow, "macos", "test on macOS").as_deref(),
        Some("scripts/test_step.sh"),
        "the macOS job runs the gate's test step, so the tests LOAD_SENSITIVE names run alone there"
    );
    assert_eq!(
        replica_command(&script, "test"),
        Some("scripts/test_step.sh")
    );
    let stops: Vec<(&str, &str)> = [
        (".github/workflows/ci.yml", workflow.as_str()),
        ("scripts/ci_local.sh", script.as_str()),
        ("scripts/test_step.sh", step.as_str()),
    ]
    .into_iter()
    .flat_map(|(file, text)| {
        text.lines()
            .filter(|line| !line.trim_start().starts_with('#'))
            .filter(|line| line.contains("cargo test --workspace"))
            .filter(|line| !line.contains("--no-fail-fast"))
            .map(move |line| (file, line))
    })
    .collect();
    assert!(
        stops.is_empty(),
        "these runs of the workspace's tests stop at the first failing test binary: {stops:?}"
    );
    // (and, before them, asks the test targets for their lists: two calls with `--list`, which
    // run no test; lane TESTS-1, KI-396)
    assert_eq!(
        step.lines()
            .filter(|line| line.contains("cargo test --workspace"))
            .filter(|line| !line.contains(" -- --list "))
            .count(),
        2,
        "scripts/test_step.sh runs the workspace's tests in two passes"
    );
    assert_eq!(
        step.lines()
            .filter(|line| line.contains("cargo test --workspace"))
            .filter(|line| line.contains(" -- --list "))
            .count(),
        2,
        "scripts/test_step.sh lists the test targets' tests, and those ignored, before its passes"
    );
}

/// P3 of 0.11.1: the replica's test step runs under a temp directory as long and as indirect
/// as macOS's, made by `scripts/long_tmpdir.sh` in the gate's scratch directory, and only that
/// step: the gate's own `TMPDIR` comes back right after it. Under `/tmp` six tests that fail on
/// macOS passed here (the product's bounds met no long path). CI's job is not changed: a
/// runner's temp directory is its own.
#[test]
fn the_replica_s_test_step_runs_under_a_long_linked_tmpdir() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let script = std::fs::read_to_string(format!("{root}/scripts/ci_local.sh")).unwrap();
    let lines: Vec<&str> = script.lines().map(str::trim).collect();
    let at = |wanted: &dyn Fn(&str) -> bool| lines.iter().position(|line| wanted(line));
    let test = at(&|line| line == "step \"test\" scripts/test_step.sh").expect("the test step");
    let made = at(&|line| {
        line.contains("\"$here/long_tmpdir.sh\" \"$scratch\")") && !line.starts_with('#')
    })
    .expect("the long temp directory is made by scripts/long_tmpdir.sh in the scratch directory");
    let set = at(&|line| line == "export TMPDIR=\"$long_tmp\"").expect("TMPDIR is set to it");
    assert!(
        made < set && set + 1 == test,
        "the long TMPDIR is made, then set right before the test step"
    );
    assert!(
        lines[test + 1].starts_with(
            "if [ -n \"$gate_tmpdir\" ]; then export TMPDIR=\"$gate_tmpdir\"; else unset TMPDIR; fi"
        ),
        "the gate's TMPDIR comes back right after the test step: {}",
        lines[test + 1]
    );
    assert!(
        !lines[..set]
            .iter()
            .any(|line| line.starts_with("export TMPDIR")),
        "no step before the test step runs under the long TMPDIR"
    );
}

/// The `timeout-minutes:` of `job` itself in a workflow (four spaces in; a step's own limit, eight
/// spaces in, is not the job's). `None` when the job has none.
fn ci_timeout_minutes(workflow: &str, job: &str) -> Option<u32> {
    let mut in_job = false;
    for line in workflow.lines().skip_while(|line| *line != "jobs:") {
        if let Some(key) = line
            .strip_prefix("  ")
            .and_then(|rest| rest.strip_suffix(':'))
            && !key.starts_with(' ')
            && !key.contains(' ')
        {
            in_job = key == job;
            continue;
        }
        if in_job && let Some(value) = line.strip_prefix("    timeout-minutes: ") {
            return value.trim().parse().ok();
        }
    }
    None
}

/// C2 of 0.11.1: the review controller's mutation is judged by the review crate's own tests, the
/// ones its baseline times. cargo-mutants 27.1.0 runs the baseline as `cargo test
/// --package=<the mutated package>` whatever `--test-workspace` says (measured on a scratch
/// workspace of two packages), so with `--test-workspace true` each mutant ran the whole
/// workspace against a timeout that baseline never measured: in PR #131's runs (45670721783,
/// 45701563166) every mutant logged "TIMEOUT … 300s test" and the job was cancelled at 75
/// minutes. The scope is the two functions the step names, by file too, since `--re` does not
/// filter struct-field mutants (journal.rs's 24 entered the job). And the job ends inside its
/// limit even if every mutant hangs.
#[test]
fn the_review_controller_mutation_runs_what_its_baseline_measured() {
    // Measured at 0.11.1 (lane C2): 22 mutants, each built in at most 8 s and tested in at most
    // 19 s locally; a mutant build of the whole workspace took 23 s on the runner; every other
    // step of the job took at most 10.9 minutes in its last three green runs.
    const MUTANTS: u32 = 22;
    const SLOWEST_TEST_S: u32 = 19;
    const BUILD_S: u32 = 30;
    const OTHER_STEPS_S: u32 = 11 * 60;
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let workflow = std::fs::read_to_string(format!("{root}/.github/workflows/ci.yml")).unwrap();
    let run = ci_run(
        &workflow,
        "review-controller-evidence",
        "scoped mutation of admission and receipt qualification",
    )
    .expect("the mutation step has a one-line run");
    let args: Vec<&str> = run.split_whitespace().collect();
    let after = |flag: &str| -> Vec<&str> {
        args.windows(2)
            .filter(|pair| pair[0] == flag)
            .map(|pair| pair[1])
            .collect()
    };
    assert_eq!(
        args[..4],
        ["cargo", "mutants", "--package", "deep-diff-forge-review"],
        "{args:?}"
    );
    assert_eq!(after("--re"), ["'identifier|check_execution'"], "{args:?}");
    assert_eq!(
        after("--test-workspace"),
        ["false"],
        "each mutant runs the mutated package's tests, the ones its baseline timed: {args:?}"
    );
    assert!(
        !args
            .iter()
            .any(|arg| arg.starts_with("--test-workspace=") || arg.starts_with("--test-package")),
        "each mutant runs the mutated package's tests, the ones its baseline timed: {args:?}"
    );
    assert_eq!(
        after("--file"),
        [
            "crates/deep-diff-forge-review/src/lib.rs",
            "crates/deep-diff-forge-review/src/policy.rs"
        ],
        "--re does not filter struct-field mutants: the files of the two functions bound the scope: {args:?}"
    );
    assert!(
        !args
            .iter()
            .any(|arg| ["--timeout", "-t"].contains(arg) || arg.starts_with("--timeout=")),
        "a fixed --timeout also bounds the baseline: {args:?}"
    );
    let floor: u32 = after("--minimum-test-timeout")
        .first()
        .and_then(|value| value.parse().ok())
        .expect("a floor under the timeout cargo-mutants sets from the baseline");
    assert!(
        floor >= 3 * SLOWEST_TEST_S,
        "the floor is at least three times the slowest mutant's tests: {floor}"
    );
    let limit = ci_timeout_minutes(&workflow, "review-controller-evidence").expect("a job limit");
    assert!(
        MUTANTS * (floor + BUILD_S) + OTHER_STEPS_S <= limit * 60,
        "the job must end inside its {limit} minutes even if every mutant hangs (floor {floor} s)"
    );
}

/// C2 of 0.11.1: the gate job's limit holds its measured runs with room. PR #131's took 38.5 and
/// 37.3 minutes (runs 45670721783 and 45701563166; the test step 2,200 s and 2,131 s), and the
/// old 45 left 17% over the slower; the limit is at least one and a half times the slower run.
#[test]
fn the_gate_job_s_limit_holds_its_measured_runs() {
    const SLOWER_RUN_S: u32 = 2_310;
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let workflow = std::fs::read_to_string(format!("{root}/.github/workflows/ci.yml")).unwrap();
    let limit = ci_timeout_minutes(&workflow, "gate").expect("the gate job has a limit");
    assert!(
        2 * limit * 60 >= 3 * SLOWER_RUN_S,
        "the gate job's {limit} minutes are under one and a half times its slower measured run (38.5 minutes)"
    );
}

#[test]
fn the_run_reader_reads_one_line_runs() {
    let workflow = "on:\njobs:\n  a:\n    timeout-minutes: 7\n    steps:\n      - name: test\n        run: one\n      - name: block\n        run: |\n          x\n  b:\n    steps:\n      - name: test\n        timeout-minutes: 5\n        run: two\n";
    assert_eq!(ci_timeout_minutes(workflow, "a"), Some(7));
    assert_eq!(ci_timeout_minutes(workflow, "b"), None);
    assert_eq!(ci_timeout_minutes(workflow, "c"), None);
    assert_eq!(ci_run(workflow, "a", "test").as_deref(), Some("one"));
    assert_eq!(ci_run(workflow, "b", "test").as_deref(), Some("two"));
    assert_eq!(ci_run(workflow, "a", "block"), None);
    assert_eq!(ci_run(workflow, "a", "none"), None);
    assert_eq!(
        replica_command("step \"test\" scripts/x.sh\nstep \"t\" y\n", "test"),
        Some("scripts/x.sh")
    );
}

/// The KI-413 (lane GATE-3) supply-chain block of `scripts/ci_local.sh`, as reviewed: each online
/// audit immediately before the deny check for the same lock.
const SUPPLY_CHAIN_BLOCK: &str = concat!(
    "step \"cargo audit (strict advisory gate)\" cargo audit --deny warnings\n",
    "step \"cargo-deny (bans, licenses, sources, advisories)\" cargo deny --locked check\n",
    "step \"cargo audit fuzz lockfile\" cargo audit --deny warnings --file fuzz/Cargo.lock\n",
    "step \"cargo-deny fuzz harness\" cargo deny --manifest-path fuzz/Cargo.toml --locked check\n",
);

/// The four step labels of [`SUPPLY_CHAIN_BLOCK`].
const SUPPLY_CHAIN_LABELS: [&str; 4] = [
    "cargo audit (strict advisory gate)",
    "cargo-deny (bans, licenses, sources, advisories)",
    "cargo audit fuzz lockfile",
    "cargo-deny fuzz harness",
];

/// What a script text breaks of the pin of
/// [`the_reviewed_supply_chain_pairs_are_pinned_as_one_block`], one message per failed
/// assertion; empty when the script contains [`SUPPLY_CHAIN_BLOCK`] exactly once as whole lines
/// and each quoted label of [`SUPPLY_CHAIN_LABELS`] exactly once.
fn supply_chain_pin_failures(script: &str) -> Vec<String> {
    let mut failures = Vec::new();
    if script.matches(&format!("\n{SUPPLY_CHAIN_BLOCK}")).count() != 1 {
        failures.push(
            "scripts/ci_local.sh must contain the reviewed KI-413 supply-chain block exactly once, \
             byte for byte and in this order; any command, argument, wrapping or adjacency change \
             requires review"
                .to_owned(),
        );
    }
    for label in SUPPLY_CHAIN_LABELS {
        let count = script.matches(&format!("\"{label}\"")).count();
        if count != 1 {
            failures.push(format!(
                "scripts/ci_local.sh must contain the reviewed KI-413 step label \"{label}\" \
                 exactly once; found {count}"
            ));
        }
    }
    failures
}

/// KI-413 (lane GATE-3): pin the local gate's two supply-chain pairs as one reviewed,
/// consecutive byte-for-byte block. Each online audit is immediately before the deny check for
/// the same lock, with the reviewed lock arguments and no intervening line. The deliberate exact
/// pin makes every command, argument, wrapping, order or adjacency change require review. It does
/// not interpret shell code or prove the commands' runtime environment or that refresh succeeded;
/// those limits are stated in `EVIDENCE.md`.
///
/// - This is an exact source-text pin, not a shell parser or an execution proof.
/// - It does not inspect the implementation of `step`, sourced files, shell startup state,
///   functions, aliases, command lookup through `PATH`, or changes made before the pinned block
///   runs.
/// - It does not establish that the four pinned lines run as commands: a line ending in `\`
///   directly above the block, a heredoc, a conditional or an `exit` before it can keep them from
///   running while the pinned text is unchanged.
/// - It does not establish the process's starting `HOME`, `CARGO_HOME`, Cargo
///   network/registry/index/protocol variables, or other inherited environment.
/// - It does not inspect user-level `$CARGO_HOME/audit.toml` or other user-level Cargo
///   configuration. Checkout-local advisory configuration remains covered by the separate existing
///   member.
/// - It does not prove that cargo-audit refreshed every relevant index entry, that the registry
///   response was current, or that cargo-deny consumed the refreshed state.
/// - It cannot cover a yank published after the audit, an unreported index-update failure, a
///   changed admitted tool's semantics, or concurrent external mutation of the shared cache.
#[test]
fn the_reviewed_supply_chain_pairs_are_pinned_as_one_block() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let script = std::fs::read_to_string(format!("{root}/scripts/ci_local.sh")).unwrap();
    let failures = supply_chain_pin_failures(&script);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The pin of [`the_reviewed_supply_chain_pairs_are_pinned_as_one_block`] passes a script built
/// from [`SUPPLY_CHAIN_BLOCK`] and refuses six edits of that script. Five edit the block: `-n` on
/// a continuation line of the main audit, `--offline` on the main deny, no `--file` on the fuzz
/// audit, no `--manifest-path` on the fuzz deny, and a `:` line between the main audit and its
/// deny; each fails only the block assertion. The sixth repeats the fuzz deny step after the
/// block and fails only that label's assertion.
#[test]
fn the_supply_chain_pin_refuses_each_planted_edit() {
    let green = format!("#!/bin/bash\nset -u\n{SUPPLY_CHAIN_BLOCK}step \"other\" true\n");
    assert_eq!(supply_chain_pin_failures(&green), Vec::<String>::new());
    let edit = |old: &str, new: &str| {
        assert_eq!(green.matches(old).count(), 1, "the plant's text: {old}");
        green.replacen(old, new, 1)
    };
    let block = "scripts/ci_local.sh must contain the reviewed KI-413 supply-chain block exactly \
                 once, byte for byte and in this order; any command, argument, wrapping or \
                 adjacency change requires review"
        .to_owned();
    for planted in [
        edit(
            "cargo audit --deny warnings\n",
            "cargo audit --deny warnings \\\n  -n\n",
        ),
        edit(
            "cargo deny --locked check\n",
            "cargo deny --offline --locked check\n",
        ),
        edit(" --file fuzz/Cargo.lock\n", "\n"),
        edit(
            "cargo deny --manifest-path fuzz/Cargo.toml --locked check\n",
            "cargo deny --locked check\n",
        ),
        edit(
            "warnings\nstep \"cargo-deny (bans",
            "warnings\n:\nstep \"cargo-deny (bans",
        ),
    ] {
        assert_eq!(
            supply_chain_pin_failures(&planted),
            vec![block.clone()],
            "{planted}"
        );
    }
    let repeated = format!(
        "{green}step \"cargo-deny fuzz harness\" cargo deny --manifest-path fuzz/Cargo.toml \
         --locked check\n"
    );
    assert_eq!(
        supply_chain_pin_failures(&repeated),
        vec![
            "scripts/ci_local.sh must contain the reviewed KI-413 step label \
             \"cargo-deny fuzz harness\" exactly once; found 2"
                .to_owned()
        ]
    );
}
