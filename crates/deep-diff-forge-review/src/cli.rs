// Review council: Explicit preparation/status/import and opt-in execution commands; manual reports cannot mint provider evidence.
// Design/status: docs/REVIEW_COUNCIL.md#council-cli
// Module index: docs/REVIEW_COUNCIL.md#cratesdeep-diff-forge-reviewsrcclirs
//! Small explicit CLI: preparation/status are local; execution requires --execute.
use crate::{
    Gate, Outcome, Persona, Profile, Provider, Report, Request, Result, ReviewFailure, Reviewer,
    Round, assess, load_manifest, prepare, require, run_gate, run_reviewer, source_fingerprint,
    storage, validate_report,
};
use deep_diff_forge_core::exit;
use std::path::Path;

/// Execute council CLI arguments, returning a machine-readable result and appropriate exit code.
/// A refusal whose message has lines after its first (the mount points of a mount refusal, the path
/// of an unreadable receipt) prints those lines on stderr, each shown safely, and refuses with its
/// first line: the CLI shows only both ends of a long refusal (lane CN closing, row 4).
/// # Errors
/// Refuses unknown flags, invalid JSON, stale artifacts and execution without --execute.
pub fn dispatch(args: &[String]) -> Result<(String, i32)> {
    dispatch_command(args).map_err(|ReviewFailure(message)| match message.split_once('\n') {
        Some((first, details)) => {
            for line in details.lines() {
                eprintln!("  {}", deep_diff_forge_core::display_safe(line));
            }
            ReviewFailure(first.to_owned())
        }
        None => ReviewFailure(message),
    })
}
fn dispatch_command(args: &[String]) -> Result<(String, i32)> {
    if args
        .iter()
        .any(|arg| matches!(arg.as_str(), "--help" | "-h"))
    {
        return Ok((HELP.into(), exit::COUNCIL_COMPLETED));
    }
    let command = args.first().map_or("help", String::as_str);
    // Off Linux every command that may start a program refuses here, whole, before any argument
    // is read and before any program starts (KI-454, lane MACX); help and `example` start none.
    if CHILD_PROGRAM_COMMANDS.contains(&command) {
        crate::child_programs_admitted()?;
    }
    if matches!(command, "review" | "gate" | "export-tuicr" | "import-tuicr")
        && let Some(code) = start_without_inherited_descriptors()?
    {
        // The re-started controller has printed its result; this one exits as it exited.
        return Ok((String::new(), code));
    }
    match command {
        // A template for `prepare` to read, not a result: `Request` refuses unknown fields.
        "example" if args.len() == 1 => output(&example(), true),
        "prepare" if args.len() == 3 => {
            let request: Request = storage::read_json(Path::new(&args[1]), 128 * 1024)?;
            // The manifest names its own schema (`deep-diff-forge.council.v1`).
            output(&prepare(request, Path::new(&args[2]))?, true)
        }
        "status" if args.len() == 2 => status(Path::new(&args[1])),
        "review" if args.len() == 5 && args[4] == "--execute" => {
            let round = match args[3].as_str() {
                "independent" => Round::Independent,
                "challenge" => Round::Challenge,
                _ => {
                    return Err(ReviewFailure(
                        "round must be independent or challenge".into(),
                    ));
                }
            };
            let result = run_reviewer(Path::new(&args[1]), &args[2], round)?;
            // Only a provider that ran and failed or timed out, with no protocol error, is told
            // which names it had: one that never started (`Unavailable`) had none, and a stale,
            // over-long or malformed answer is not the environment's doing.
            if matches!(result.outcome, Outcome::Failed | Outcome::TimedOut)
                && let Some(remedy) = crate::execution::provider_remedy(
                    &std::fs::canonicalize(&args[1])?,
                    &result.job,
                )
            {
                eprintln!("council review {}: {remedy}", result.job);
            }
            stamped("review", &result, result.outcome == Outcome::Passed)
        }
        "gate" if args.len() == 4 && args[3] == "--execute" => {
            let gate: Gate = serde_json::from_str(&format!("{:?}", args[2]))?;
            let results = run_gate(Path::new(&args[1]), gate)?;
            stamped(
                "gate",
                &results,
                results.iter().all(|r| r.outcome == Outcome::Passed),
            )
        }
        "import" if args.len() == 3 => import(Path::new(&args[1]), Path::new(&args[2])),
        "export-tuicr" => export_tuicr(&args[1..]),
        "import-tuicr" => import_tuicr(&args[1..]),
        "help" | "--help" | "-h" if args.len() <= 1 => Ok((HELP.into(), exit::COUNCIL_COMPLETED)),
        _ => Err(ReviewFailure(
            "invalid council command or missing explicit --execute; use council help".into(),
        )),
    }
}
/// The variable a re-started controller carries: the process id of the controller that started it.
/// No program the council starts is given it (lane CN closing, row 6).
pub(crate) const RESTARTED_BY: &str = "DDF_COUNCIL_RESTARTED_BY";
/// The descriptor door of `review`, `gate`, `export-tuicr` and `import-tuicr`, reached on Linux
/// only: on another system the dispatch has refused them (KI-454, lane MACX). On Linux the
/// controller lists `/dev/fd` and checks the metadata of entries numbered above 2. It skips an
/// entry on a directory-entry or metadata error; such an error could omit a live descriptor.
/// `prepare`, `status`, and `import` start hardened Git outside this door; when their controller
/// holds a non-close-on-exec descriptor, those commands pass that descriptor to Git.
///
/// The descriptors a controller opens itself are close-on-exec (Rust's standard library opens
/// each so); the ones it was started with may not be, and would reach every program it starts.
/// Closing or marking one in place needs a descriptor made from a number, which is `unsafe`,
/// forbidden in this workspace. So a controller that holds any re-starts itself through
/// `posix_spawn` with a close action for each, waits, and exits as the re-started one exited. The
/// closing runs in the child between fork and exec, before the child has a thread or opens a file:
/// race-free whatever this controller's threads do. Returns the re-started controller's exit status
/// (128 plus the signal that ended it), or `None` where this controller holds no inherited
/// descriptor and goes on. The re-started controller finds none and goes on; one that still finds
/// one refuses rather than re-starting again.
#[expect(
    clippy::disallowed_methods,
    reason = "the descriptor door: reads the re-start marker, re-starts the controller and waits for it"
)]
fn start_without_inherited_descriptors() -> Result<Option<i32>> {
    use nix::spawn::{PosixSpawnAttr, PosixSpawnFileActions, posix_spawn};
    use nix::sys::wait::{WaitStatus, waitpid};
    use std::os::unix::ffi::OsStringExt as _;
    let inherited = inherited_descriptors()?;
    if let Some(starter) = std::env::var_os(RESTARTED_BY) {
        // Stop when the controller that waits for this one stops.
        #[cfg(target_os = "linux")]
        nix::sys::prctl::set_pdeathsig(nix::sys::signal::Signal::SIGTERM).map_err(spawn_failure)?;
        require(
            starter.to_str() == Some(nix::unistd::getppid().to_string().as_str()),
            "council: DDF_COUNCIL_RESTARTED_BY is set in the caller's environment but names no controller waiting for this one (it marks a controller the council re-started itself): unset it",
        )?;
        require(
            inherited.is_empty(),
            format!(
                "council: descriptors {inherited:?} stayed open after the controller re-started itself without them; no program is started with them"
            ),
        )?;
        return Ok(None);
    }
    if inherited.is_empty() {
        return Ok(None);
    }
    let c_string = |bytes: Vec<u8>| {
        std::ffi::CString::new(bytes)
            .map_err(|_| ReviewFailure("council: an argument or variable holds a NUL byte".into()))
    };
    let args = std::env::args_os()
        .map(|arg| c_string(arg.into_vec()))
        .collect::<Result<Vec<_>>>()?;
    let mut env = std::env::vars_os()
        .filter(|(key, _)| key != RESTARTED_BY)
        .map(|(key, value)| {
            let mut pair = key.into_vec();
            pair.push(b'=');
            pair.extend(value.into_vec());
            c_string(pair)
        })
        .collect::<Result<Vec<_>>>()?;
    env.push(c_string(
        format!("{RESTARTED_BY}={}", nix::unistd::getpid()).into_bytes(),
    )?);
    let mut actions = PosixSpawnFileActions::init().map_err(spawn_failure)?;
    for descriptor in &inherited {
        actions.add_close(*descriptor).map_err(spawn_failure)?;
    }
    let attributes = PosixSpawnAttr::init().map_err(spawn_failure)?;
    // Linux names this very executable even if its file was replaced since it started.
    let program = if cfg!(target_os = "linux") {
        std::path::PathBuf::from("/proc/self/exe")
    } else {
        std::env::current_exe()?
    };
    let child = posix_spawn(program.as_path(), &actions, &attributes, &args, &env)
        .map_err(spawn_failure)?;
    loop {
        match waitpid(child, None) {
            Ok(WaitStatus::Exited(_, code)) => return Ok(Some(code)),
            Ok(WaitStatus::Signaled(_, signal, _)) => {
                return Ok(Some(128_i32.saturating_add(signal as i32)));
            }
            Ok(_) | Err(nix::errno::Errno::EINTR) => {}
            Err(error) => return Err(spawn_failure(error)),
        }
    }
}
/// The descriptors above 2 this process holds, from `/dev/fd` (Linux and macOS list a process's
/// own there); the listing's own descriptor is closed again by the time they are returned.
fn inherited_descriptors() -> Result<Vec<std::os::fd::RawFd>> {
    let listed: Vec<std::os::fd::RawFd> = std::fs::read_dir("/dev/fd")?
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .collect();
    Ok(listed
        .into_iter()
        .filter(|fd| {
            *fd > 2
                && Path::new(&format!("/dev/fd/{fd}"))
                    .symlink_metadata()
                    .is_ok()
        })
        .collect())
}
fn spawn_failure(error: nix::errno::Errno) -> ReviewFailure {
    ReviewFailure(format!(
        "council: could not re-start the controller without its inherited descriptors: {error}"
    ))
}
/// The council's subcommands that may start a program (Git, a reviewer, a provider probe, Podman
/// or tuicr), refused whole off Linux, dry runs and malformed invocations included (KI-454, lane
/// MACX: Vesper's answer 0, Q3). `help` and `example` start none.
const CHILD_PROGRAM_COMMANDS: [&str; 7] = [
    "prepare",
    "status",
    "review",
    "gate",
    "import",
    "export-tuicr",
    "import-tuicr",
];
const HELP: &str = "council [--allow-unaudited-git-minor MAJOR.MINOR] example | prepare <request.json> <new-run-dir> | status <run-dir> | review <run-dir> <reviewer-id> <independent|challenge> --execute | gate <run-dir> <format|check|clippy|pedantic|tests|antipatterns|fuzz|mutation> --execute | import <run-dir> <report.json> | export-tuicr <run-dir> --session <tuicr-session.json> [--allow-review-level] [--execute] | import-tuicr <run-dir> --session <tuicr-session.json> [--execute]\n";
/// The schema of a council result that had none: `deep-diff-forge.council-<command>.v1`, for
/// `review`, `gate`, `status` and `import`. Before, those results did not say which shape they
/// were (low-severity finding of the 2026-11-04 assessment), so a consumer could not tell a
/// changed shape from a broken one. `prepare`, `export-tuicr` and `import-tuicr` already named
/// theirs.
#[must_use]
pub fn result_schema(command: &str) -> String {
    format!("deep-diff-forge.council-{command}.v1")
}
/// Name the schema in a result: in the object, or in each object of an array (`gate` prints
/// one result per gate, and stays an array so readers of it keep working).
fn stamp(command: &str, value: &impl serde::Serialize) -> Result<serde_json::Value> {
    let schema = serde_json::Value::String(result_schema(command));
    let mut value = serde_json::to_value(value)?;
    let objects: Vec<&mut serde_json::Map<String, serde_json::Value>> = match &mut value {
        serde_json::Value::Object(object) => vec![object],
        serde_json::Value::Array(items) => items
            .iter_mut()
            .map(|item| item.as_object_mut())
            .collect::<Option<_>>()
            .ok_or_else(|| {
                ReviewFailure(format!("council {command}: a result is not an object"))
            })?,
        _ => {
            return Err(ReviewFailure(format!(
                "council {command}: the result is not an object"
            )));
        }
    };
    for object in objects {
        require(
            object.insert("schema".into(), schema.clone()).is_none(),
            "a council result already has a schema field",
        )?;
    }
    Ok(value)
}
fn stamped(command: &str, value: &impl serde::Serialize, passed: bool) -> Result<(String, i32)> {
    output(&stamp(command, value)?, passed)
}
fn output(value: &impl serde::Serialize, passed: bool) -> Result<(String, i32)> {
    Ok((
        render(value)?,
        if passed {
            exit::COUNCIL_COMPLETED
        } else {
            exit::COUNCIL_HOLD
        },
    ))
}
fn render(value: &impl serde::Serialize) -> Result<String> {
    Ok(
        deep_diff_forge_core::json_line_safe(&serde_json::to_string_pretty(value)?).into_owned()
            + "\n",
    )
}
fn status(directory: &Path) -> Result<(String, i32)> {
    let manifest = load_manifest(directory)?;
    let reports = storage::reports(directory, &manifest)?;
    let executions = storage::executions(directory, &manifest)?;
    let tree = source_fingerprint(Path::new(&manifest.request.repository))?;
    let mut result = assess(&manifest, &reports, &executions, &tree)?;
    if directory.join("controller.lock").exists() {
        result.state = crate::AssessmentState::Hold;
        result
            .reasons
            .push("controller execution is active or interrupted".into());
    }
    stamped(
        "status",
        &result,
        result.state == crate::AssessmentState::ReadyForHumanReview,
    )
}
fn import(directory: &Path, path: &Path) -> Result<(String, i32)> {
    let manifest = load_manifest(directory)?;
    let report: Report = storage::read_json(path, storage::REPORT_CAP)?;
    validate_report(&manifest, &report)?;
    let qualification = storage::job_dir(
        directory,
        &format!("review-{}-{}", report.reviewer_id, report.round.label()),
    )?
    .join("qualification.json");
    require(
        !qualification.exists(),
        "reviewer slot already has a controller qualification; manual import refused",
    )?;
    require(
        source_fingerprint(Path::new(&manifest.request.repository))? == manifest.source_tree,
        "source changed; import would be stale",
    )?;
    storage::write_json(
        &storage::report_path(directory, &report.reviewer_id, report.round)?,
        &report,
    )?;
    stamped(
        "import",
        &serde_json::json!({
            "imported": true,
            "provenance": "manual_unverified",
            "satisfies_execution_gate": false,
        }),
        true,
    )
}
/// Parse `export-tuicr <run-dir> --session <path> [--allow-review-level] [--execute]`; dry run by default.
fn export_tuicr(args: &[String]) -> Result<(String, i32)> {
    let usage = || {
        ReviewFailure(
            "usage: council export-tuicr <run-dir> --session <tuicr-session.json> [--allow-review-level] [--execute]"
                .into(),
        )
    };
    let (run, rest) = args.split_first().ok_or_else(usage)?;
    let mut session = None;
    let mut options = crate::ExportOptions::default();
    let mut rest = rest.iter();
    while let Some(flag) = rest.next() {
        match flag.as_str() {
            "--session" if session.is_none() => session = Some(rest.next().ok_or_else(usage)?),
            "--execute" if !options.execute => options.execute = true,
            "--allow-review-level" if !options.allow_review_level => {
                options.allow_review_level = true;
            }
            _ => return Err(usage()),
        }
    }
    let session = session.ok_or_else(usage)?;
    // Names its own schema (`deep-diff-forge.tuicr-export.v1`).
    output(
        &crate::export_tuicr(Path::new(run), Path::new(session), options)?,
        true,
    )
}
/// Parse `import-tuicr <run-dir> --session <path> [--execute]`; dry run by default. Exit 7 when the
/// planned or appended events include a conflict; exit 3 when they were recorded but a later
/// write failed.
fn import_tuicr(args: &[String]) -> Result<(String, i32)> {
    let usage = || {
        ReviewFailure(
            "usage: council import-tuicr <run-dir> --session <tuicr-session.json> [--execute]"
                .into(),
        )
    };
    let (run, rest) = args.split_first().ok_or_else(usage)?;
    let mut session = None;
    let mut options = crate::ImportOptions::default();
    let mut rest = rest.iter();
    while let Some(flag) = rest.next() {
        match flag.as_str() {
            "--session" if session.is_none() => session = Some(rest.next().ok_or_else(usage)?),
            "--execute" if !options.execute => options.execute = true,
            _ => return Err(usage()),
        }
    }
    let session = session.ok_or_else(usage)?;
    let result = match crate::import_tuicr(Path::new(run), Path::new(session), options) {
        // Not a refusal: the decision is recorded and the same import completes it.
        Err(incomplete @ crate::TuicrImportError::Incomplete { .. }) => {
            eprintln!(
                "error: {}",
                deep_diff_forge_core::display_safe_bounded_ends(&incomplete.to_string(), 1024)
            );
            return Ok((String::new(), exit::COUNCIL_RECORDED_INCOMPLETE));
        }
        other => other?,
    };
    let verb = if result.executed {
        "repair"
    } else {
        "would repair"
    };
    for what in &result.repairs {
        eprintln!(
            "note: tuicr import {verb}: {}",
            deep_diff_forge_core::display_safe(what)
        );
    }
    // Names its own schema (`deep-diff-forge.tuicr-import.v1`).
    output(&result, result.conflicts == 0)
}
/// Portable request template; caller chooses concrete paths and available model IDs.
#[must_use]
pub fn example() -> Request {
    Request {
        repository: "/path/to/repository".into(),
        analysis_file: "/path/to/analysis.json".into(),
        decision_file: "/path/to/decision.md".into(),
        context_files: vec![],
        builder_family: crate::BuilderFamily::Openai,
        profile: Profile::ImportantDecision,
        reviewers: vec![
            Reviewer {
                id: "correctness-codex".into(),
                provider: Provider::Codex,
                model: None,
                persona: Persona::Correctness,
            },
            Reviewer {
                id: "security-claude".into(),
                provider: Provider::ClaudeCode,
                model: None,
                persona: Persona::Security,
            },
            Reviewer {
                id: "architecture-claude".into(),
                provider: Provider::ClaudeCode,
                model: None,
                persona: Persona::Architecture,
            },
            Reviewer {
                id: "falsifier-codex".into(),
                provider: Provider::Codex,
                model: None,
                persona: Persona::Falsifier,
            },
            Reviewer {
                id: "performance-claude".into(),
                provider: Provider::ClaudeCode,
                model: None,
                persona: Persona::Performance,
            },
            Reviewer {
                id: "subtractor-codex".into(),
                provider: Provider::Codex,
                model: None,
                persona: Persona::Subtractor,
            },
        ],
        mutation_package: "deep-diff-forge-review".into(),
        mutation_base: None,
        fuzz_targets: vec!["council_report".into()],
        timeout_seconds: 600,
        fuzz_seconds: 30,
    }
}

#[cfg(test)]
mod child_programs_tests {
    use super::{HELP, dispatch};
    use crate::child_programs_testing::{
        STAND_INS, calls, is_rerun_of, make_stand_ins, off_linux, rerun_alone,
    };
    use crate::{CHILD_PROGRAMS_REFUSAL, ReviewFailure};
    const MEMBER: &str =
        "cli::child_programs_tests::each_child_program_command_is_refused_whole_off_linux";

    /// Lane MACX (KI-454; Vesper's answer 0, members 2 and 6 at the dispatch): off Linux the
    /// dispatch refuses each of the seven commands that may start a program (`prepare`, `status`,
    /// `review`, `gate`, `import`, `export-tuicr`, `import-tuicr`) with the one exact line before
    /// it reads an argument: a well-formed call, a dry run and a malformed call alike. `help`,
    /// `--help`, `-h` and `example` still answer. The calls run in a child process of their own,
    /// alone, with the five stand-ins first on PATH and as `DDF_COUNCIL_PODMAN`: none of them
    /// logs a call. On Linux through the test seam (as if on macOS); on macOS as it is.
    #[test]
    fn each_child_program_command_is_refused_whole_off_linux() {
        if is_rerun_of(MEMBER) {
            dispatch_calls();
            println!("MACX-RERUN-DONE");
            return;
        }
        let scratch = deep_diff_forge_testkit::Scratch::new("macx-dispatch");
        let bin = scratch.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        make_stand_ins(&bin);
        // A caller's re-start marker that cannot name a decimal parent: if the descriptor door runs
        // before the platform refusal, it answers in its own words and this member falls.
        rerun_alone(
            MEMBER,
            &bin,
            &[("DDF_COUNCIL_RESTARTED_BY", "not-a-controller".into())],
        );
        for name in STAND_INS {
            assert_eq!(
                calls(&bin, name),
                Vec::<String>::new(),
                "the stand-in {name} was called"
            );
        }
    }

    /// In the re-run: every form of the seven commands is refused; help and `example` answer.
    fn dispatch_calls() {
        let run = "/nonexistent/ddf-macx/run";
        let session = "/nonexistent/ddf-macx/session.json";
        let refused: &[&[&str]] = &[
            &["prepare", "/nonexistent/ddf-macx/request.json", run],
            &["prepare"],
            &["status", run],
            &["status"],
            &[
                "review",
                run,
                "correctness-codex",
                "independent",
                "--execute",
            ],
            &["review", run, "correctness-codex", "independent"],
            &["review"],
            &["gate", run, "tests", "--execute"],
            &["gate", run, "tests"],
            &["gate"],
            &["import", run, "/nonexistent/ddf-macx/report.json"],
            &["import"],
            &["export-tuicr", run, "--session", session, "--execute"],
            &["export-tuicr", run, "--session", session],
            &["export-tuicr"],
            &["import-tuicr", run, "--session", session, "--execute"],
            &["import-tuicr", run, "--session", session],
            &["import-tuicr", "--session"],
        ];
        for args in refused {
            let args: Vec<String> = args.iter().map(|&arg| arg.to_owned()).collect();
            match off_linux(|| dispatch(&args)) {
                Err(ReviewFailure(words)) => {
                    assert_eq!(words, CHILD_PROGRAMS_REFUSAL, "{args:?}");
                }
                Ok(answer) => panic!("{args:?} answered off Linux: {answer:?}"),
            }
        }
        let help: &[&[&str]] = &[
            &[],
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
        ];
        for args in help {
            let args: Vec<String> = args.iter().map(|&arg| arg.to_owned()).collect();
            match off_linux(|| dispatch(&args)) {
                Ok((answer, 0)) => assert_eq!(answer, HELP, "{args:?}"),
                other => panic!("{args:?} off Linux: {other:?}"),
            }
        }
        match off_linux(|| dispatch(&["example".to_owned()])) {
            Ok((answer, 0)) => assert!(answer.contains("\"reviewers\""), "{answer}"),
            other => panic!("example off Linux: {other:?}"),
        }
    }
}
