// DDF integration: R02, R03, R07. Structured Git input for the CLI: acquire with raw-record identities, seal the exact Git patch bytes, and feed the same review/rank/JSON outputs as `--stdin-patch`.
// Design/status: docs/RECOMMENDATION_INTEGRATION.md#patch-truth
// Module index: docs/RECOMMENDATION_INTEGRATION.md#patch-truth
//! `--git-working-tree`, `--git-staged` and `--git-range A..B`.
//!
//! Unlike `git diff | deep-diff-forge --stdin-patch`, these selections run Git
//! themselves (fixed argv, no shell), take every path from Git's NUL-delimited
//! raw records instead of display headers, and can include untracked files
//! (`--include-untracked`, working tree only) without staging anything (Git can refresh cached
//! stat data in the index for a working-tree read).
//!
//! Exit codes: 2 = usage error or invalid selection, 3 = Git could not be run
//! or failed, 4 = structured output was malformed, mismatched, over budget or
//! failed to parse, or a changed file's name is not UTF-8 (S3.27.f),
//! 7 = `--require-files` / `--require-hunks` refusal.

use crate::{InputGuards, emit, emit_review, flag_value, seal_of, validate_review_options_or_exit};
use deep_diff_forge_core::exit;
use deep_diff_forge_core::{display_safe, json_escape};
use deep_diff_forge_patch::{
    GitAcquireError, GitAcquireOptions, GitAcquisition, GitPath, GitSelection, PatchParseError,
    acquire_git,
};

/// Flags that choose a structured Git selection.
const SELECTORS: &[&str] = &["--git-working-tree", "--git-staged", "--git-range"];

/// `--stdin-patch` reads a patch someone else produced; a Git selection makes
/// DDF produce it. Combining them is ambiguous, so it is a usage error.
pub(crate) fn reject_with_stdin(opts: &[String]) {
    if let Some(flag) = opts.iter().find(|a| SELECTORS.contains(&a.as_str())) {
        eprintln!("error: --stdin-patch cannot be combined with {flag}; choose one input source");
        std::process::exit(exit::USAGE);
    }
}

fn usage(message: &str) -> ! {
    eprintln!("error: {message}");
    eprintln!(
        "usage: deep-diff-forge {{--git-working-tree [--include-untracked] | --git-staged | --git-range A..B}} [--allow-unaudited-git-minor MAJOR.MINOR] [--repo PATH] [--acquisition-json | --json | --jsonl | --rank [--fail-on LIST [--accept-unread KINDS]] | --diagnostics [--fail-on LIST [--accept-unread KINDS]] | --cluster | --layout inline|side-by-side] [--require-files] [--require-hunks]"
    );
    std::process::exit(exit::USAGE);
}

pub(crate) fn exit_code(err: &GitAcquireError) -> i32 {
    match err {
        GitAcquireError::InvalidSelection { .. } => exit::USAGE,
        GitAcquireError::Spawn { .. }
        | GitAcquireError::CommandFailed { .. }
        | GitAcquireError::TimedOut { .. }
        // a reading that ended with no answer (package NOANS of 0.11.2): as a Git failure, never
        // as an input that is not valid
        | GitAcquireError::NoAnswer { .. }
        | GitAcquireError::ResponseTooLarge { .. }
        | GitAcquireError::NonUtf8Path { .. }
        | GitAcquireError::FileUnreadable { .. }
        // a hook the configuration defines, or a listing that cannot be read for one (lane
        // CFGHOOK of 0.11.2): the repository cannot be read as it stands, as for a Git failure
        | GitAcquireError::ConfigurationHook { .. }
        | GitAcquireError::ConfigurationUnreadable
        // the listing after a command that can run a hook did not complete (ruling 8 of the lane)
        | GitAcquireError::ConfigurationUnchecked
        // the second reading of a binary change could not be started (lane SPAWNF): as `Spawn`
        | GitAcquireError::RequiredStartFailed
        // a Git version not admitted for hook-free reads: as Git that cannot be run
        | GitAcquireError::GitNotAdmitted(_) => exit::IO,
        // A header Git wrote that is not UTF-8 (a file name) is the change's own: retrying
        // never helps, so it is not `io` (S3.27.f).
        GitAcquireError::Parse(PatchParseError::LossyHeader { .. }) => exit::INVALID_INPUT,
        GitAcquireError::Parse(error) => error.exit_code(),
        _ => exit::INVALID_INPUT,
    }
}

fn fail(err: &GitAcquireError) -> ! {
    let class = match err {
        GitAcquireError::Parse(PatchParseError::LossyHeader { .. }) => {
            "refused (a file name that is not UTF-8): "
        }
        _ => "",
    };
    eprintln!(
        "error: structured Git acquisition failed: {class}{}",
        display_safe(&err.to_string())
    );
    std::process::exit(exit_code(err));
}

/// The structured Git selections' own options plus the shared review output and guard options.
const GIT_FLAGS: [&str; 11] = [
    "--include-untracked",
    "--acquisition-json",
    "--json",
    "--jsonl",
    "--rank",
    "--diagnostics",
    "--cluster",
    "--outline",
    "--hunks",
    "--require-files",
    "--require-hunks",
];

/// Entry point: `selector` is the first argument, `opts` the rest.
pub(crate) fn run(selector: &str, opts: &[String]) {
    if opts.iter().any(|a| a == "--stdin-patch") {
        usage(&format!(
            "{selector} cannot be combined with --stdin-patch; choose one input source"
        ));
    }
    let (selection, opts) = match selector {
        "--git-working-tree" => (GitSelection::WorkingTree, opts),
        "--git-staged" => (GitSelection::Staged, opts),
        _ => match opts.split_first() {
            Some((spec, rest)) if !spec.starts_with("--") => (
                GitSelection::parse_range(spec).unwrap_or_else(|e| fail(&e)),
                rest,
            ),
            _ => usage("--git-range needs a value A..B"),
        },
    };
    if let Some(extra) = opts.iter().find(|a| SELECTORS.contains(&a.as_str())) {
        usage(&format!("{selector} cannot be combined with {extra}"));
    }
    let spec = crate::args::Spec {
        flags: &GIT_FLAGS,
        valued: &[
            "--repo",
            "--layout",
            "--parallel",
            "--address",
            "--path",
            "--max-bytes",
            "--cursor",
            "--fail-on",
            "--accept-unread",
        ],
        positionals: 0,
    };
    if let Err(reason) = crate::args::admit(opts, &spec) {
        usage(&display_safe(&reason));
    }
    validate_review_options_or_exit(opts);
    let include_untracked = opts.iter().any(|a| a == "--include-untracked");
    if include_untracked && selection != GitSelection::WorkingTree {
        usage("--include-untracked is only valid with --git-working-tree");
    }
    let repo = if opts.iter().any(|a| a == "--repo") {
        match flag_value(opts, "--repo") {
            Some(path) if !path.starts_with("--") => path,
            _ => usage("--repo needs a path"),
        }
    } else {
        ".".to_owned()
    };
    let options = GitAcquireOptions {
        include_untracked,
        ..GitAcquireOptions::default()
    };
    let acquisition =
        acquire_git(std::path::Path::new(&repo), &selection, &options).unwrap_or_else(|e| fail(&e));
    for omitted in acquisition.omitted_untracked() {
        eprintln!(
            "note: untracked directory not captured (nested repository?): {}",
            display_safe(&omitted.display_lossy())
        );
    }
    let captured = acquisition.diff().capture().unwrap_or_else(|e| fail(&e));
    let review = acquisition
        .diff()
        .sealed_review(&captured, env!("CARGO_PKG_VERSION"))
        .unwrap_or_else(|e| fail(&e));
    let input = captured.original_bytes();
    let guards = InputGuards::from_opts(opts);
    guards.enforce(review.files());
    if opts.iter().any(|a| a == "--acquisition-json") {
        emit(&acquisition_json(&acquisition, include_untracked, input));
    } else if opts.iter().any(|a| a == "--jsonl") {
        emit(&deep_diff_forge_pipeline::jsonl_events(review.files()));
    } else {
        emit_review(&review, opts);
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

fn path_json(path: Option<&GitPath>) -> String {
    path.map_or_else(
        || "null".to_owned(),
        |p| {
            format!(
                "{{\"utf8\": {}, \"hex\": \"{}\"}}",
                p.to_utf8().map_or_else(|| "null".to_owned(), json_escape),
                hex(p.as_bytes())
            )
        },
    )
}

fn opt_json(value: Option<&str>) -> String {
    value.map_or_else(|| "null".to_owned(), json_escape)
}

fn mode_json(mode: Option<u32>) -> String {
    mode.map_or_else(|| "null".to_owned(), |m| format!("\"{m:06o}\""))
}

/// The `deep-diff-forge.git-acquisition.v0` document: the structured records
/// alongside the seal of the exact patch bytes they describe.
fn acquisition_json(acq: &GitAcquisition, include_untracked: bool, input: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut changes = String::new();
    for (i, c) in acq.diff().changes().iter().enumerate() {
        if i > 0 {
            changes.push_str(",\n");
        }
        let _ = write!(
            changes,
            "    {{\"status\": {}, \"score\": {}, \"origin\": {}, \"old_path\": {}, \"new_path\": {}, \"old_mode\": {}, \"new_mode\": {}, \"old_blob\": {}, \"new_blob\": {}, \"binary\": {}, \"patch_offset\": {}, \"patch_len\": {}, \"blocks\": {}",
            json_escape(c.kind.label()),
            c.score.map_or_else(|| "null".to_owned(), |s| s.to_string()),
            json_escape(c.origin.label()),
            path_json(c.old_path.as_ref()),
            path_json(c.new_path.as_ref()),
            mode_json(c.old_mode),
            mode_json(c.new_mode),
            opt_json(c.old_blob.as_deref()),
            opt_json(c.new_blob.as_deref()),
            c.binary,
            c.patch_range.start,
            c.patch_range.len(),
            c.block_count
        );
        if let Some(cause) = c.diff_suppressed {
            let _ = write!(changes, ", \"diff_suppressed\": \"{}\"", cause.label());
        }
        changes.push('}');
    }
    let omitted: Vec<String> = acq
        .omitted_untracked()
        .iter()
        .map(|p| path_json(Some(p)))
        .collect();
    let body = if changes.is_empty() {
        String::new()
    } else {
        format!("\n{changes}\n  ")
    };
    format!(
        "{{\n  \"schema\": \"deep-diff-forge.git-acquisition.v0\",\n{}  \"selection\": {},\n  \"base\": {},\n  \"target\": {},\n  \"include_untracked\": {include_untracked},\n  \"patch_bytes\": {},\n  \"changes\": [{body}],\n  \"omitted_untracked\": [{}]\n}}\n",
        seal_of(input).json_members(),
        json_escape(acq.selection().label()),
        json_escape(acq.base()),
        opt_json(acq.target()),
        input.len(),
        omitted.join(", ")
    )
}

/// Lane SPAWNF (Vesper's answer 22): the errors of a `git version` that ran and failed before a
/// second reading exit the one-shot command as every Git failure does (the daemon's mapper has its
/// member in `handler.rs`, MCP's in `mcp.rs`).
#[cfg(test)]
mod version_check_mapper_tests {
    use super::{GitAcquireError, exit, exit_code};
    use deep_diff_forge_patch::SpawnStage;

    #[test]
    fn a_failed_version_check_before_a_second_reading_exits_as_a_git_failure() {
        for stage in [
            SpawnStage::NotStarted,
            SpawnStage::VersionCheck,
            SpawnStage::Started,
        ] {
            let error = GitAcquireError::Spawn {
                command: "git diff --text",
                stage,
                detail: "`git version` wrote more than its output limit".to_owned(),
            };
            assert_eq!(exit_code(&error), exit::IO, "{stage:?}");
        }
        assert_eq!(exit_code(&GitAcquireError::RequiredStartFailed), exit::IO);
        assert_eq!(exit::IO, 3);
    }
}

#[cfg(test)]
mod no_answer_mapper_tests {
    use super::{GitAcquireError, exit, exit_code};

    /// Package NOANS of 0.11.2 (KI-489): a reading with no answer is Git's failure (3), not an
    /// input that is not valid (4), which the catch-all below it gives; a selection that cannot be
    /// used and a real size limit keep their exits.
    #[test]
    fn a_reading_with_no_answer_ends_as_a_git_failure() {
        let unanswered = GitAcquireError::NoAnswer {
            command: "git x",
            detail: "y",
        };
        assert_eq!(exit_code(&unanswered), exit::IO);
        let over = GitAcquireError::ResponseTooLarge {
            reading: "git x",
            limit_bytes: 1,
        };
        assert_eq!(exit_code(&over), exit::IO);
        let detail = String::new();
        assert_eq!(
            exit_code(&GitAcquireError::InvalidSelection { detail }),
            exit::USAGE
        );
        assert_eq!(
            exit_code(&GitAcquireError::BudgetExceeded { limit_bytes: 1 }),
            exit::INVALID_INPUT
        );
    }
}
