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
    // Off Linux every command that may start a program refuses here, whole, before
    // subcommand-specific processing and before any program starts (KI-454, lane MACX); help and
    // `example` start none. On Linux all seven have passed the product's descriptor door before
    // this dispatch ([`may_start_programs`]).
    if may_start_programs(args) {
        crate::child_programs_admitted()?;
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
/// Whether the council command `args` (after `council`) may start a program (Git, a reviewer, a
/// provider probe, Podman or tuicr): one of the seven child-program commands, help not asked. The
/// product's descriptor door (lane PDOOR of 0.11.2, register KI-460) reads this table: such a
/// command passes it at the start of the program; no other council command does.
///
/// The descriptor door of the seven child-producing commands is reached on Linux only: on another
/// system the dispatch refuses them (KI-454, lane MACX). In Vesper's words (lane GDOOR, answer
/// 0, D(d), with Astra's A-L2 as Vesper's answer 2 accepted it): On Linux, after startup-option and
/// help handling, before subcommand-specific processing or any council program start, the
/// child-producing council commands completely read the process's descriptor table. A first
/// controller with an inheritable descriptor above 2 restarts once with close actions for every
/// such descriptor and waits; the restarted controller never restarts and refuses unless its own
/// complete reading finds none. Every reading error or bound is a refusal. This CLI proof relies on
/// the pre-dispatch process being single-threaded and creating or closing no inheritable descriptor
/// between the reading and `posix_spawn`; members pin that interval and the restarted check. It
/// does not claim an atomic boundary for direct calls to the review library.
///
/// That door is the product's one (Vesper's answer 0 on lane PDOOR's plan, section 1: "do not
/// nest a second council restart or marker"); the council keeps its own words for the door's
/// refusals ([`door_refusal_words`]) and its own exit code.
#[must_use]
pub fn may_start_programs(args: &[String]) -> bool {
    !args
        .iter()
        .any(|arg| matches!(arg.as_str(), "--help" | "-h"))
        && CHILD_PROGRAM_COMMANDS.contains(&args.first().map_or("help", String::as_str))
}

/// Why the product's descriptor door refused a council command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DoorRefusal {
    /// The restarted controller's own reading found an inheritable descriptor above 2.
    Survivor,
    /// A reading did not complete.
    Unchecked,
    /// The controller could not be restarted: the error's words.
    RestartFailed(String),
    /// The restart marker names no controller waiting for this one.
    Marker,
}

/// The council's words for a refusal of the product's descriptor door: lane GDOOR's reviewed
/// words; the marker's sentence names the product-wide marker (lane PDOOR).
#[must_use]
pub fn door_refusal_words(refusal: &DoorRefusal) -> String {
    match refusal {
        DoorRefusal::Survivor => STAYED_OPEN.to_owned(),
        DoorRefusal::Unchecked => ENTRY_UNCERTAIN.to_owned(),
        DoorRefusal::RestartFailed(error) => {
            format!("council: controller restart or supervision failed: {error}")
        }
        DoorRefusal::Marker => STRAY_MARKER.to_owned(),
    }
}
/// The restarted controller's refusal when its own complete reading finds an inheritable
/// descriptor above 2 (Vesper's answer 2 on lane GDOOR, section 3, Astra's A-M3).
const STAYED_OPEN: &str = "council: the restarted controller found an inheritable descriptor outside standard input, output and error and refused the command";
/// The CLI door's uncertainty refusal, its first reading's and the restarted controller's: a
/// separate constant from the per-child line (Vesper's answer 2 on lane GDOOR, section 3).
pub(crate) const ENTRY_UNCERTAIN: &str =
    "council: inherited descriptors could not be checked completely; no program was started";
/// The refusal of a restart marker that names no waiting controller (lane PDOOR; Vesper's answer
/// 2 on the lane's door, section 1 (c), verbatim: her line C4's shape with the council's prefix;
/// the council's exit 4 is kept).
const STRAY_MARKER: &str = "council: DDF_RESTARTED_BY does not name this process's waiting controller; unset it; no program was started";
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
        // A caller's re-start marker that cannot name a decimal parent: if anything answered the
        // marker before the platform refusal, it would answer in its own words and this member
        // would fall. Since lane PDOOR the marker is the product's one door's (`DDF_RESTARTED_BY`),
        // the door is the CLI's, before the dispatch, and off Linux it is not built at all; the
        // dispatch reads no marker (the CLI member
        // `off_linux_a_stray_restart_marker_meets_the_platform_refusal_first` holds the order
        // through the binary).
        rerun_alone(
            MEMBER,
            &bin,
            &[(
                deep_diff_forge_core::descriptors::RESTARTED_BY,
                "not-a-controller".into(),
            )],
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
