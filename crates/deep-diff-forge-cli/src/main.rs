// DDF integration: R02, R09, R19, R21. Validate that a patch transforms the captured base into the captured candidate before attaching semantics; export explicit coverage and snapshot scope.
// Design/status: docs/RECOMMENDATION_INTEGRATION.md#shared-service
// Module index: docs/RECOMMENDATION_INTEGRATION.md#shared-service

/// `eprintln!` for this crate: a diagnostic that cannot be written is dropped, so the exit code
/// chosen after it still reaches the caller. std's `eprintln!` panics when stderr cannot be
/// written (`2>/dev/full`), and that panic exited 101 whatever the error was (S3.17a.g). Declared
/// before every module, so it stands in for std's in the whole binary crate.
macro_rules! eprintln {
    ($($arg:tt)*) => {{
        use ::std::io::Write as _;
        let _ = ::std::writeln!(::std::io::stderr(), $($arg)*);
    }};
}

mod analysis;
mod args;
mod bench;
mod contract;
mod diagnostics_text;
mod eval;
mod fail_on;
mod file_pair;
mod git_input;
mod highlight_text;
mod limiter;
mod mcp;
mod refusal;
mod regular;
mod rpc;
mod textfile;
use deep_diff_forge_core::exit;
use deep_diff_forge_core::{InputSeal, ReviewDocument, display_safe, display_safe_bounded};

/// Write `s` to stdout, treating a reader that closed the pipe (`… | head`) as
/// a clean exit unless a verdict refusal is pending ([`refusal::stdout_failed`]). Rust ignores
/// SIGPIPE, so a bare `print!`/`println!` panics with `BrokenPipe` (exit 101) the moment the
/// downstream consumer goes away; routing bulk output through here keeps `deep-diff-forge … |
/// head` a normal success.
/// std-only, no `unsafe`.
///
/// Stdout is line-buffered, so the flush is what writes a tail after the last newline: before,
/// that tail was written at exit, where a failure is dropped, and `highlight` of a file without
/// a final newline into `/dev/full` exited 0 (bug hunt 2026-11-01).
fn emit(s: &str) {
    use std::io::Write as _;
    // The unlocked handle, as before the flush was added: CodeQL's Rust models read a write
    // through a `StdoutLock` as logging, and flagged every value printed here by its name
    // (`trusted`, `session_id`) as cleartext logging on PR #83. Output is single-threaded.
    let mut stdout = std::io::stdout();
    if let Err(err) = stdout.write_all(s.as_bytes()).and_then(|()| stdout.flush()) {
        refusal::stdout_failed(&err);
    }
}

/// `println!`-shaped wrapper over [`emit`] for broken-pipe-tolerant line output.
macro_rules! emitln {
    () => { emit("\n") };
    ($($arg:tt)*) => { emit(&format!("{}\n", format_args!($($arg)*))) };
}

/// Print a serde-built JSON document, pretty, through `json_line_safe`: serde escapes only C0,
/// and a document can carry patch paths and other untrusted text holding DEL, C1 (the 8-bit CSI
/// `U+009B`) or `U+2028`/`U+2029`. Every pretty-printed `--json` document goes out here.
fn emit_pretty_json(document: &serde_json::Value) {
    let text = serde_json::to_string_pretty(document).unwrap_or_default();
    emitln!("{}", deep_diff_forge_core::json_line_safe(&text));
}

// Declared after `emitln!`, which it uses (a `macro_rules!` is visible only below it).
mod agent;
mod agent_check;
mod doctor;
mod hook;
mod hook_run;
mod ledger;
mod policy_accept;
mod policy_record;
mod verdict_v2;

/// Read all of `reader` into a `String`, but never buffer more than the patch
/// byte budget. `what` names the source for diagnostics.
///
/// Untrusted input (stdin, a source file) is read with a hard `budget + 1` cap,
/// so a pathological or unbounded stream is a graceful `exit 4` rather than a
/// memory-exhaustion denial of service — the process never allocates past the
/// budget. The
/// parser re-checks the budget, but this is the read-side enforcement that
/// closes the gap between "input arrives" and "parser sees it". Exits the
/// process on any failure (3 = read/encoding, 4 = over budget).
fn read_capped_or_exit(reader: impl std::io::Read, what: &str) -> String {
    let buf = read_capped_bytes_or_exit(reader, what);
    let Ok(text) = String::from_utf8(buf) else {
        eprintln!("error: {what} is not valid UTF-8");
        std::process::exit(exit::IO);
    };
    text
}

/// [`read_capped_or_exit`] without the UTF-8 requirement: a patch's non-UTF-8 lines are decoded
/// per file instead (anchor C-12), and its seal covers these exact bytes.
fn read_capped_bytes_or_exit(reader: impl std::io::Read, what: &str) -> Vec<u8> {
    use std::io::Read as _;
    let cap = deep_diff_forge_patch::DEFAULT_BYTE_BUDGET;
    let mut buf = Vec::new();
    // take(cap + 1): one byte past the budget is enough to detect overflow
    // without ever buffering an unbounded amount.
    if let Err(err) = reader.take(cap as u64 + 1).read_to_end(&mut buf) {
        eprintln!("error: could not read {what}: {err}");
        std::process::exit(exit::IO);
    }
    if buf.len() > cap {
        eprintln!("error: {what} exceeds the {cap}-byte input budget");
        std::process::exit(exit::INVALID_INPUT);
    }
    buf
}

fn main() {
    // The internal limited-Git role is taken before any argument is decoded or read (lane PIDX,
    // L1): argument 1 exactly its name ([`limiter`]).
    let raw: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if limiter::requested(&raw) {
        limiter::run(&raw);
    }
    let args = admit_unaudited_git_or_exit(argv_or_exit());
    deep_diff_forge_core::git_admission::set_probe_scratch(hook_run::probe_scratch);
    let command = args.first().map(String::as_str);
    let rest = args.get(1..).unwrap_or_default();
    if command.is_some_and(|command| command_help(command, rest)) {
        return;
    }
    refuse_arguments_to_bare_commands(command, rest.first());
    match command {
        None | Some("--help" | "-h" | "help") => print_help(),
        Some("--version" | "-V" | "version") => print_version(),
        Some("--self-test" | "self-test") => self_test(),
        Some("doctor") => doctor(),
        Some("findings") => findings_cmd(rest),
        Some("bench") => bench_cmd(rest),
        Some("eval") => eval_cmd(rest),
        Some("deploy") => {
            deploy_cmd(rest);
        }
        Some("council") => match deep_diff_forge_review::cli::dispatch(rest) {
            Ok((output, code)) => {
                emit(&output);
                if code != 0 {
                    std::process::exit(code);
                }
            }
            // Both ends: a refusal's last words say what was not written (P3 of 0.11.1).
            Err(error) => {
                eprintln!(
                    "error: {}",
                    deep_diff_forge_core::display_safe_bounded_ends(&error.to_string(), 200)
                );
                std::process::exit(exit::COUNCIL_REFUSED);
            }
        },
        Some("analyze") => {
            analyze_paths_or_exit(rest);
            match analysis::run(rest) {
                Ok(json) => emit(&json),
                Err(error) => {
                    eprintln!("error: {error}");
                    std::process::exit(error.exit_code());
                }
            }
        }
        Some("semantic") => semantic_cmd(rest),
        Some("highlight") => highlight_cmd(rest),
        Some("structural") => structural_cmd(rest),
        Some("review") => review_cmd(rest),
        Some("daemon") => daemon_cmd(rest),
        Some("learn") => learn_cmd(rest),
        Some("--stdin-patch") => stdin_patch(rest),
        Some(selector @ ("--git-working-tree" | "--git-staged" | "--git-range")) => {
            git_input::run(selector, rest);
        }
        Some("schema") => schema_cmd(rest),
        Some("explain") => contract_output(contract::explain(rest)),
        Some("envelope") => run_envelope(rest),
        Some("mcp") => run_mcp(rest),
        Some("agent") => agent::run(rest),
        Some("rpc") => run_rpc(rest),
        Some("claude-code-contract") => claude_code_contract(),
        Some("chain-contract") => chain_contract(),
        Some("cluster-contract") => cluster_contract(),
        Some("loom-contract") => loom_contract(),
        Some("--") => file_pair::run(&args),
        Some(name) if WITHDRAWN.iter().any(|(withdrawn, _)| *withdrawn == name) => {
            refuse_withdrawn(name);
        }
        Some(_) if file_pair::requested(rest) => file_pair::run(&args),
        // (one word alone that names an existing path is half of a comparison, not a command:
        // register KI-362; the exit status is the same)
        Some(path) if std::fs::symlink_metadata(path).is_ok() => {
            file_pair::one_path(path, !rest.is_empty());
        }
        Some(command) => {
            eprintln!("unknown command: {}", display_safe_bounded(command, 200));
            eprintln!("run `deep-diff-forge --help` for supported bootstrap commands");
            std::process::exit(exit::USAGE);
        }
    }
}

/// The start-up option `--allow-unaudited-git-minor MAJOR.MINOR` (lane CFGHOOK of 0.11.2,
/// Vesper's answers 1 and 2): taken out of `args` and set for the process, for the commands that
/// take it: a one-shot Git read (`--git-working-tree`, `--git-staged`, `--git-range`), `rpc`,
/// `mcp`, `daemon start` and `council`; and, placed first, the direct comparison of two files
/// (Vesper's answer 4, item 2). Any other command (the hooks and `agent check` among them) leaves
/// it in place, and its own reading refuses it as an unknown option. Given twice, or a value that
/// is not one exact minor newer than the audited table: exit 2.
fn admit_unaudited_git_or_exit(mut args: Vec<String>) -> Vec<String> {
    const OPTION: &str = "--allow-unaudited-git-minor";
    // The direct comparison of two files (Vesper's answer 4, item 2, choice (i)): the option
    // first, then `[--] OLD NEW [options]`; taken out and checked before the comparison is
    // recognised. What follows it must be a direct comparison: `--`, or two words that are not
    // options of which the first is no command (a misplaced, repeated or command-led occurrence
    // is a usage error).
    if args.first().map(String::as_str) == Some(OPTION) {
        let file_pair = format!(
            "{OPTION} first is taken only by a direct comparison: {}",
            file_pair::USAGE
        );
        let Some(value) = args.get(1) else {
            eprintln!("error: {OPTION} needs a value (one exact MAJOR.MINOR, such as 2.57)");
            std::process::exit(exit::USAGE);
        };
        if let Err(words) = deep_diff_forge_core::git_admission::admit_unaudited_minor(value) {
            eprintln!("error: {words}");
            std::process::exit(exit::USAGE);
        }
        let rest = args.split_off(2);
        match rest.first().map(String::as_str) {
            Some("--") => {}
            Some(OPTION) => {
                eprintln!("error: {OPTION} is given once");
                std::process::exit(exit::USAGE);
            }
            Some(first)
                if !first.starts_with('-')
                    && !COMMAND_WORDS.contains(&first)
                    && !WITHDRAWN.iter().any(|(withdrawn, _)| *withdrawn == first)
                    && file_pair::requested(&rest[1..]) => {}
            _ => {
                eprintln!("error: {file_pair}");
                std::process::exit(exit::USAGE);
            }
        }
        return rest;
    }
    let takes = match args.first().map(String::as_str) {
        Some("--git-working-tree" | "--git-staged" | "--git-range" | "rpc" | "mcp" | "council") => {
            true
        }
        Some("daemon") => args.iter().skip(1).any(|arg| arg == "start"),
        _ => false,
    };
    if !takes {
        return args;
    }
    let mut kept = Vec::with_capacity(args.len());
    let mut given = 0usize;
    let mut drained = args.drain(..);
    while let Some(arg) = drained.next() {
        if arg != OPTION {
            kept.push(arg);
            continue;
        }
        given += 1;
        let Some(value) = drained.next() else {
            eprintln!("error: {OPTION} needs a value (one exact MAJOR.MINOR, such as 2.57)");
            std::process::exit(exit::USAGE);
        };
        if given > 1 {
            eprintln!("error: {OPTION} is given once");
            std::process::exit(exit::USAGE);
        }
        if let Err(words) = deep_diff_forge_core::git_admission::admit_unaudited_minor(&value) {
            eprintln!("error: {words}");
            std::process::exit(exit::USAGE);
        }
    }
    kept
}

/// The first words `main` reads as a command (a direct comparison is the other form).
const COMMAND_WORDS: &[&str] = &[
    "--help",
    "-h",
    "help",
    "--version",
    "-V",
    "version",
    "--self-test",
    "self-test",
    "doctor",
    "findings",
    "bench",
    "eval",
    "deploy",
    "council",
    "analyze",
    "semantic",
    "highlight",
    "structural",
    "review",
    "daemon",
    "learn",
    "--stdin-patch",
    "--git-working-tree",
    "--git-staged",
    "--git-range",
    "schema",
    "explain",
    "envelope",
    "mcp",
    "agent",
    "rpc",
    "claude-code-contract",
    "chain-contract",
    "cluster-contract",
    "loom-contract",
];

/// Decode process arguments without `std::env::args`' non-UTF-8 panic. Paths remain UTF-8 at the
/// current CLI contract; an undecodable argument is therefore an input-read failure, not a bug.
fn argv_or_exit() -> Vec<String> {
    std::env::args_os()
        .skip(1)
        .map(|argument| {
            argument.into_string().unwrap_or_else(|argument| {
                eprintln!(
                    "error: argument is not valid UTF-8: {}",
                    display_safe_bounded(&argument.to_string_lossy(), 200)
                );
                std::process::exit(exit::IO);
            })
        })
        .collect()
}

/// The commands that take no arguments: an extra one is refused, not ignored (anchor A-01).
fn refuse_arguments_to_bare_commands(command: Option<&str>, extra: Option<&String>) {
    if let (
        Some(
            name @ ("--help"
            | "-h"
            | "help"
            | "--version"
            | "-V"
            | "version"
            | "--self-test"
            | "self-test"
            | "doctor"
            | "claude-code-contract"
            | "chain-contract"
            | "cluster-contract"
            | "loom-contract"),
        ),
        Some(extra),
    ) = (command, extra)
    {
        args::admit_or_exit(
            std::slice::from_ref(extra),
            &args::NONE,
            &format!("deep-diff-forge {name}"),
        );
    }
}

/// `schema [result|exit-codes|signals|diagnostics]`: print a machine contract.
fn schema_cmd(opts: &[String]) {
    args::admit_or_exit(
        opts,
        &SCHEMA,
        "deep-diff-forge schema [result|exit-codes|signals|diagnostics]",
    );
    contract_output(contract::schema(opts));
}

/// The output and guard options shared by `--stdin-patch` and the structured Git selections.
const REVIEW_FLAGS: [&str; 9] = [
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
/// The valued options of `--stdin-patch` and `<old> <new>` (the structured Git selections list
/// theirs in `git_input`, `--repo` and these).
const REVIEW_VALUED: [&str; 8] = [
    "--layout",
    "--parallel",
    "--address",
    "--path",
    "--max-bytes",
    "--cursor",
    "--fail-on",
    "--accept-unread",
];
/// `--stdin-patch`'s flags: the shared ones and Git's `--allow-empty`, admitted nowhere else.
const STDIN_PATCH_FLAGS: [&str; 10] = [
    "--json",
    "--jsonl",
    "--rank",
    "--diagnostics",
    "--cluster",
    "--outline",
    "--hunks",
    "--require-files",
    "--require-hunks",
    "--allow-empty",
];
const STDIN_PATCH: args::Spec = args::Spec {
    flags: &STDIN_PATCH_FLAGS,
    valued: &REVIEW_VALUED,
    positionals: 0,
};
const STDIN_PATCH_USAGE: &str = "deep-diff-forge --stdin-patch [--json | --jsonl | --rank [--fail-on LIST [--accept-unread KINDS]] | --diagnostics [--fail-on LIST [--accept-unread KINDS]] | --cluster [--parallel serial|auto|N] | --layout inline|side-by-side | --outline | --hunks [--address A]... [--path P]...] [--max-bytes N] [--cursor C] [--require-files] [--require-hunks] [--allow-empty]";
const SCHEMA: args::Spec = args::Spec {
    flags: &[],
    valued: &[],
    positionals: 1,
};

/// The `--require-files` / `--require-hunks` input contracts, parsed from the CLI flags; the
/// predicate itself is [`deep_diff_forge_patch::InputGuards`], shared with the daemon.
#[derive(Clone, Copy)]
struct InputGuards(deep_diff_forge_patch::InputGuards);

impl InputGuards {
    /// No input contract: how the hooks read a unit's patch to find its unread files
    /// ([`sealed_review`]).
    const NONE: Self = Self(deep_diff_forge_patch::InputGuards {
        files: false,
        hunks: false,
    });

    fn from_opts(opts: &[String]) -> Self {
        Self(deep_diff_forge_patch::InputGuards {
            files: opts.iter().any(|a| a == "--require-files"),
            hunks: opts.iter().any(|a| a == "--require-hunks"),
        })
    }

    fn any(self) -> bool {
        self.0.files || self.0.hunks
    }

    /// Exit 7 ([`refusal::refuse_input`]) with a one-line stderr reason and an empty stdout on the first
    /// requested contract the input breaks. A gate that feeds a diff into the engine should pass
    /// both, so neither an empty or mis-piped input nor a header-only or rename-only diff can be
    /// mistaken for a clean, zero-risk review.
    fn enforce(self, files: &[deep_diff_forge_core::ReviewFile]) {
        if let Some(reason) = self.0.refusal(files) {
            refusal::refuse_input(reason);
        }
    }
}

/// [`parse_or_exit`] for decoded bytes: a file with non-UTF-8 lines is parsed lossily and marked.
fn parse_decoded_or_exit(
    decoded: &deep_diff_forge_patch::DecodedPatch<'_>,
) -> Vec<deep_diff_forge_core::ReviewFile> {
    match deep_diff_forge_patch::parse_decoded(
        decoded,
        deep_diff_forge_patch::ParseOptions::default(),
    ) {
        Ok(files) => files,
        Err(err) => {
            eprintln!("error: patch parse failed: {err}");
            std::process::exit(exit::INVALID_INPUT);
        }
    }
}

/// Parse a patch or exit 4 with a stderr diagnostic (the CLI contract for a
/// patch parse failure). Shared by every stdin-patch entry point.
fn parse_or_exit(input: &str) -> Vec<deep_diff_forge_core::ReviewFile> {
    match deep_diff_forge_patch::parse(input) {
        Ok(files) => files,
        Err(err) => {
            eprintln!("error: patch parse failed: {err}");
            std::process::exit(exit::INVALID_INPUT);
        }
    }
}

/// Seal the exact input bytes for a machine-readable document. UTF-8
/// validation in [`read_capped_or_exit`] is lossless, so the `String`'s bytes
/// are precisely the bytes read — hashed before any parsing or normalisation.
fn seal_of(input: &[u8]) -> InputSeal {
    InputSeal::of(input, env!("CARGO_PKG_VERSION"))
}

/// Read a unified/Git patch from stdin and emit one of: the
/// `deep-diff-forge.review.v0` JSON document (`--json`), an inline or
/// side-by-side projection (`--layout inline|side-by-side`), or a human review
/// summary (default).
///
/// Exit codes follow the CLI contract: 2 = usage error, 3 = input read failure,
/// 4 = patch parse failure or no patch in the input, 7 = `--require-files` / `--require-hunks`
/// refused a patch with nothing to review.
fn stdin_patch(opts: &[String]) {
    git_input::reject_with_stdin(opts);
    args::admit_or_exit(opts, &STDIN_PATCH, STDIN_PATCH_USAGE);
    validate_review_options_or_exit(opts);
    let bytes = read_capped_bytes_or_exit(std::io::stdin().lock(), "stdin");
    let decoded = deep_diff_forge_patch::decode(&bytes);
    let guards = InputGuards::from_opts(opts);
    let allow_empty = opts.iter().any(|a| a == "--allow-empty");
    // --jsonl streams one event per file through the real pipeline runner.
    if opts.iter().any(|a| a == "--jsonl") {
        if !decoded.is_exact() {
            // The runner parses text and would drop the lossy marks: emit the same events from
            // the marked files instead.
            let files = parse_decoded_or_exit(&decoded);
            guards.enforce(&files);
            refuse_no_patch(&files, allow_empty);
            emit(&deep_diff_forge_pipeline::jsonl_events(&files));
            return;
        }
        if guards.any() || !allow_empty {
            // The pipeline parses internally; the gate needs the counts
            // before anything is streamed, so pre-flight the parse here.
            let files = parse_or_exit(decoded.text());
            guards.enforce(&files);
            refuse_no_patch(&files, allow_empty);
        }
        run_jsonl_pipeline(decoded.text().to_owned());
        return;
    }

    let review = sealed_review_or_exit(&bytes, guards);
    refuse_no_patch(review.files(), allow_empty);
    emit_review(&review, opts);
}

/// Input in which Git finds no patch (no file section, and nothing refused before: zero bytes,
/// whitespace, prose, a commit message alone) is refused as `git apply` refuses it ("No valid
/// patches in input"), with exit 4 and nothing on stdout. 0.9.0 read it as a clean review of
/// zero files, so a mis-piped diff passed. `--allow-empty`, Git's flag with Git's meaning, says
/// an empty change is meant (S3.5). After `--require-files`/`--require-hunks`, which keep exit 7.
fn refuse_no_patch(files: &[deep_diff_forge_core::ReviewFile], allow_empty: bool) {
    if files.is_empty() && !allow_empty {
        eprintln!(
            "error: no_patch_in_input: no patch in the input, as git apply says: No valid patches in input (an empty change is allowed with --allow-empty)"
        );
        std::process::exit(exit::INVALID_INPUT);
    }
}

/// Validate cross-option contracts before acquiring or reading a patch. A recognized option that
/// cannot affect the selected mode is more dangerous than an unknown one: automation otherwise
/// proceeds under a control it only believes was applied.
pub(crate) fn validate_review_options_or_exit(opts: &[String]) {
    let has = |name: &str| opts.iter().any(|arg| arg == name);
    if has("--json") && has("--jsonl") {
        eprintln!("error: --json and --jsonl are mutually exclusive");
        std::process::exit(exit::USAGE);
    }
    // One output mode: before, `--outline --hunks` printed the outline and `--rank --cluster`
    // one of the two, each with exit 0 (bug hunt 2026-10-28, H2-07). `--jsonl`, `--layout`,
    // `--acquisition-json` and a `--json` that is not the format of the mode (`--rank` and
    // `--cluster` print JSON with it; `--outline` and `--hunks` always do) are modes too: before,
    // `--jsonl --rank` printed only JSONL and `--json --layout inline` only JSON, each with exit
    // 0, and `--jsonl --hunks --path nothing` skipped the path check (bug hunt 2026-11-01).
    let json_is_a_format = [
        "--rank",
        "--diagnostics",
        "--cluster",
        "--outline",
        "--hunks",
    ]
    .iter()
    .any(|mode| has(mode));
    let modes: Vec<&str> = [
        "--acquisition-json",
        "--outline",
        "--hunks",
        "--cluster",
        "--rank",
        "--diagnostics",
        "--jsonl",
        "--json",
        "--layout",
    ]
    .into_iter()
    .filter(|mode| has(mode) && !(*mode == "--json" && json_is_a_format))
    .collect();
    if modes.len() > 1 {
        eprintln!(
            "error: {} are separate modes; choose one",
            modes.join(" and ")
        );
        std::process::exit(exit::USAGE);
    }
    if has("--outline")
        && let Some(flag) = ["--address", "--path"].iter().find(|flag| has(flag))
    {
        eprintln!("error: {flag} selects hunks; it requires --hunks, not --outline");
        std::process::exit(exit::USAGE);
    }
    let view = has("--outline") || has("--hunks");
    if !view
        && let Some(flag) = ["--address", "--path", "--max-bytes", "--cursor"]
            .iter()
            .find(|flag| has(flag))
    {
        eprintln!("error: {flag} requires --outline or --hunks");
        std::process::exit(exit::USAGE);
    }
    if has("--address") && has("--path") {
        eprintln!("error: --hunks takes --address or --path, not both");
        std::process::exit(exit::USAGE);
    }
    if has("--parallel") && !has("--cluster") {
        eprintln!("error: --parallel requires --cluster");
        std::process::exit(exit::USAGE);
    }
    if let Some(layout) = flag_value(opts, "--layout")
        && deep_diff_forge_projection::layout_from_str(&layout).is_none()
    {
        eprintln!(
            "error: unknown layout: {} (expected inline|side-by-side)",
            display_safe_bounded(&layout, 200)
        );
        std::process::exit(exit::USAGE);
    }
    if has("--max-bytes") {
        let _ = view_page(opts);
    }
    if has("--parallel") {
        let _ = parse_parallelism(opts);
    }
    if let Some(list) = flag_value(opts, "--fail-on") {
        if !has("--rank") && !has("--diagnostics") {
            eprintln!("error: --fail-on needs --rank or --diagnostics");
            std::process::exit(exit::USAGE);
        }
        let _ = fail_on::FailOn::parse_or_exit(&list);
    }
    if let Some(kinds) = flag_value(opts, "--accept-unread") {
        if !has("--fail-on") {
            eprintln!("error: --accept-unread needs --fail-on");
            std::process::exit(exit::USAGE);
        }
        let _ = fail_on::accepted_kinds_or_exit(&kinds);
    }
}

/// The command line's one reading of a patch's bytes: decoded per file, parsed, guarded, sealed
/// ([`deep_diff_forge_patch::SealedReview`], anchor C-05). `--stdin-patch`, a comparison of two
/// files and `findings verify` read through it, and so do the hooks when they decide which files
/// of a unit's patch were not read (lane HOOKS of 0.11.3, register KI-353): one function, so that
/// a later change of this reading cannot leave the hooks behind. The structured Git selections
/// read Git's capture through `GitDiff::sealed_review` instead.
fn sealed_review(
    bytes: &[u8],
    guards: InputGuards,
) -> Result<deep_diff_forge_patch::SealedReview, deep_diff_forge_patch::ReviewError> {
    deep_diff_forge_patch::SealedReview::new(bytes, guards.0, env!("CARGO_PKG_VERSION"))
}

/// The one parse → guard → seal path ([`sealed_review`], anchor C-05), with
/// the CLI's exits: the parse error's own code for a parse failure
/// ([`deep_diff_forge_patch::PatchParseError::exit_code`]), 7 for a refused contract.
fn sealed_review_or_exit(bytes: &[u8], guards: InputGuards) -> deep_diff_forge_patch::SealedReview {
    use deep_diff_forge_patch::ReviewError;
    match sealed_review(bytes, guards) {
        Ok(review) => review,
        Err(ReviewError::Parse(error)) => {
            eprintln!("error: patch parse failed: {error}");
            std::process::exit(error.exit_code());
        }
        Err(ReviewError::Refused(reason)) => refusal::refuse_input(reason),
    }
}

/// Emit the selected review output for `review`, whose seal covers the exact patch bytes its
/// files were parsed from and goes into machine-readable documents. Shared by `--stdin-patch`
/// and the structured Git selections.
fn emit_review(review: &deep_diff_forge_patch::SealedReview, opts: &[String]) {
    let (files, seal) = (review.files(), review.seal());
    if opts.iter().any(|a| a == "--outline") {
        emit_view(opts, |page| {
            deep_diff_forge_daemon::views::outline(review, page)
        });
    } else if opts.iter().any(|a| a == "--hunks") {
        let addresses = flag_values(opts, "--address");
        let paths = flag_values(opts, "--path");
        // Both together were refused before input was read.
        let selection = match (addresses.is_empty(), paths.is_empty()) {
            (true, true) => deep_diff_forge_daemon::views::Selection::All,
            (false, _) => deep_diff_forge_daemon::views::Selection::Addresses(addresses),
            (true, false) => deep_diff_forge_daemon::views::Selection::Paths(paths),
        };
        emit_view(opts, |page| {
            deep_diff_forge_daemon::views::hunks(review, &selection, page)
        });
    } else if opts.iter().any(|a| a == "--cluster") {
        run_cluster(files, opts, seal);
    } else if let Some(mode) = ["--rank", "--diagnostics"]
        .into_iter()
        .find(|mode| opts.iter().any(|a| a == mode))
    {
        let ranked = deep_diff_forge_graph::rank(files);
        // The gate's verdict is decided before the document, which it does not change (F7.i).
        if let Some(list) = flag_value(opts, "--fail-on") {
            let accepted = flag_value(opts, "--accept-unread")
                .map(|kinds| fail_on::accepted_kinds_or_exit(&kinds))
                .unwrap_or_default();
            fail_on::FailOn::parse_or_exit(&list).decide(&ranked, files, &accepted);
        }
        let json = opts.iter().any(|a| a == "--json");
        if mode == "--rank" {
            if json {
                print_rank_json(&ranked, seal);
            } else {
                print_rank_human(&ranked);
            }
        } else {
            // The builder's bytes, or a text form drawn from them (F5a): no second writer.
            let document = deep_diff_forge_graph::diagnostics(seal, &ranked).to_json();
            emit(&if json {
                document
            } else {
                diagnostics_text::render(&document)
            });
        }
        refusal::finish();
    } else if opts.iter().any(|a| a == "--json") {
        emit(&review.to_json());
    } else if let Some(name) = flag_value(opts, "--layout") {
        if let Some(layout) = deep_diff_forge_projection::layout_from_str(&name) {
            let options = deep_diff_forge_projection::ProjectionOptions {
                layout,
                side_width: deep_diff_forge_projection::DEFAULT_SIDE_WIDTH,
            };
            emit(&deep_diff_forge_projection::render(files, options));
        } else {
            eprintln!(
                "error: unknown layout: {} (expected inline|side-by-side)",
                display_safe(&name)
            );
            std::process::exit(exit::USAGE);
        }
    } else {
        print_patch_summary(files);
    }
}

/// The current declared maturity level (kept in sync with the deployment
/// framework; bumped as each ladder rung ships).
const CURRENT_MATURITY: deep_diff_forge_core::MaturityLevel =
    deep_diff_forge_core::MaturityLevel::L9;

/// `daemon {path|start|health|status|metrics|stop} [--socket PATH]`: drive the optional
/// UDS JSON-RPC review daemon.
const DAEMON_USAGE: &str = "deep-diff-forge daemon {path|start [--allow-unaudited-git-minor MAJOR.MINOR] [--foreground] [--allow-repo PATH]... [--log-format text|json]|health|status|metrics [--format json|prometheus] [--out PATH]|stop} [--socket PATH]";

fn daemon_cmd(opts: &[String]) {
    use deep_diff_forge_daemon::SocketLocation;
    let positionals = args::admit_or_exit(
        opts,
        &args::Spec {
            flags: &["--foreground"],
            valued: &[
                "--socket",
                "--allow-repo",
                "--log-format",
                "--format",
                "--out",
            ],
            positionals: 1,
        },
        DAEMON_USAGE,
    );
    let sub = positionals.first().copied();
    // Validate the subcommand first, so an unknown one reports usage whatever the environment.
    // `start` always serves in the foreground (a supervisor such as systemd owns the process);
    // `--foreground` says so and belongs to `start` alone.
    if sub != Some("start") && opts.iter().any(|a| a == "--foreground") {
        eprintln!("error: --foreground applies only to `daemon start`");
        eprintln!("usage: {DAEMON_USAGE}");
        std::process::exit(exit::USAGE);
    }
    if sub != Some("start") && opts.iter().any(|a| a == "--allow-repo") {
        eprintln!("error: --allow-repo applies only to `daemon start`");
        std::process::exit(exit::USAGE);
    }
    let log_format = match flag_value(opts, "--log-format").as_deref() {
        _ if sub != Some("start") && opts.iter().any(|a| a == "--log-format") => {
            eprintln!("error: --log-format applies only to `daemon start`");
            std::process::exit(exit::USAGE);
        }
        None | Some("text") => deep_diff_forge_daemon::LogFormat::Text,
        Some("json") => deep_diff_forge_daemon::LogFormat::Json,
        Some(other) => {
            eprintln!(
                "error: --log-format takes text or json, not {}",
                display_safe(other)
            );
            std::process::exit(exit::USAGE);
        }
    };
    let metrics_output = metrics_output_or_exit(opts, sub);
    if !matches!(
        sub,
        Some("path" | "start" | "health" | "status" | "metrics" | "stop")
    ) {
        eprintln!("usage: {DAEMON_USAGE}");
        std::process::exit(exit::USAGE);
    }
    // One resolution point: explicit `--socket` override, else $XDG_RUNTIME_DIR,
    // else fail closed (no world-writable /tmp fallback). The result is a
    // valid-by-construction location, so no path `Option` is threaded below.
    let override_path = flag_value(opts, "--socket");
    let Ok(location) = SocketLocation::resolve(override_path.as_deref().map(std::path::Path::new))
    else {
        eprintln!(
            "error: $XDG_RUNTIME_DIR is unset or relative; refusing an insecure world-writable /tmp socket."
        );
        eprintln!("       set XDG_RUNTIME_DIR, or pass an explicit --socket PATH.");
        std::process::exit(exit::USAGE);
    };
    // The system holds a socket path and its NUL in `sun_path` (108 bytes on Linux, 104 on
    // macOS), so a longer one can be neither bound nor reached: refused up front (S3.8.c), by
    // the rule `deploy doctor` applies too. Before, `path` printed it, exit 0.
    if matches!(sub, Some("path" | "start"))
        && let Some(refusal) = doctor::socket_path_refusal(location.path())
    {
        eprintln!("error: {refusal}");
        std::process::exit(exit::USAGE);
    }
    match sub {
        Some("path") => emitln!("{}", location.path().display()),
        Some("start") => {
            let roots: Vec<std::path::PathBuf> = flag_values(opts, "--allow-repo")
                .into_iter()
                .map(std::path::PathBuf::from)
                .collect();
            deep_diff_forge_core::git_admission::note_roots(&roots);
            let engine = engine_allowing_or_exit(&roots).with_log_format(log_format);
            if let Err(err) = deep_diff_forge_daemon::run_server_with(&location, engine) {
                eprintln!("error: daemon failed: {err}");
                std::process::exit(exit::DAEMON_OR_TERMINAL);
            }
        }
        Some("health") => daemon_client(&location, r#"{"id":1,"method":"daemon.health"}"#),
        Some("status") => daemon_client(&location, r#"{"id":1,"method":"daemon.status"}"#),
        Some("metrics") => match metrics_output {
            MetricsOutput::Prometheus(out) => daemon_metrics_prometheus(&location, out.as_deref()),
            MetricsOutput::Json => {
                daemon_client(&location, r#"{"id":1,"method":"daemon.metrics"}"#);
            }
        },
        Some("stop") => daemon_stop(&location),
        _ => {
            eprintln!("usage: {DAEMON_USAGE}");
            std::process::exit(exit::USAGE);
        }
    }
}

/// `daemon stop`: ask the daemon to shut down, then wait for it to exit.
fn daemon_stop(location: &deep_diff_forge_daemon::SocketLocation) {
    // The start lock is opened before the stop, while the socket path still resolves.
    let waiter = location.stop_waiter();
    daemon_client(location, r#"{"id":1,"method":"daemon.shutdown"}"#);
    // `stop` returns once the daemon has exited (its drain done, its start lock free),
    // so a `daemon start` right after it does not find the old daemon in the way.
    match waiter.and_then(|waiter| waiter.wait(deep_diff_forge_daemon::STOP_WAIT)) {
        Ok(true) => {}
        Ok(false) => {
            eprintln!(
                "error: the daemon at {} did not exit within {} s",
                display_safe(&location.path().to_string_lossy()),
                deep_diff_forge_daemon::STOP_WAIT.as_secs()
            );
            std::process::exit(exit::DAEMON_OR_TERMINAL);
        }
        Err(err) => {
            eprintln!(
                "error: cannot tell whether the daemon at {} exited: {err}",
                display_safe(&location.path().to_string_lossy())
            );
            std::process::exit(exit::DAEMON_OR_TERMINAL);
        }
    }
}

/// What `daemon metrics` prints.
enum MetricsOutput {
    /// The `daemon.metrics` answer as the daemon sent it.
    Json,
    /// The Prometheus text, on stdout or written to the `--out` path.
    Prometheus(Option<String>),
}

/// The `--format` and `--out` of `daemon metrics`; exit 2 on one that does not apply.
fn metrics_output_or_exit(opts: &[String], sub: Option<&str>) -> MetricsOutput {
    let prometheus = match flag_value(opts, "--format").as_deref() {
        _ if sub != Some("metrics") && opts.iter().any(|a| a == "--format") => {
            eprintln!("error: --format applies only to `daemon metrics`");
            std::process::exit(exit::USAGE);
        }
        None | Some("json") => false,
        Some("prometheus") => true,
        Some(other) => {
            eprintln!(
                "error: --format takes json or prometheus, not {}",
                display_safe(other)
            );
            std::process::exit(exit::USAGE);
        }
    };
    // `--out` writes the Prometheus text for node_exporter's textfile collector; the JSON answer
    // stays on stdout.
    let out = flag_value(opts, "--out");
    if out.is_some() && !prometheus {
        eprintln!("error: --out applies only to `daemon metrics --format prometheus`");
        std::process::exit(exit::USAGE);
    }
    if prometheus {
        MetricsOutput::Prometheus(out)
    } else {
        MetricsOutput::Json
    }
}

fn daemon_client(location: &deep_diff_forge_daemon::SocketLocation, line: &str) {
    emitln!("{}", daemon_request_or_exit(location, line));
}

/// `daemon metrics --format prometheus [--out PATH]`: the daemon's `daemon.metrics` answer in the
/// Prometheus text format, on stdout or written whole to PATH. A daemon that answers no usable
/// metrics document exits 6 and leaves PATH as it was, so a stale file shows in its mtime.
fn daemon_metrics_prometheus(location: &deep_diff_forge_daemon::SocketLocation, out: Option<&str>) {
    let response = daemon_request_or_exit(location, r#"{"id":1,"method":"daemon.metrics"}"#);
    let reply: serde_json::Value = serde_json::from_str(&response).unwrap_or_default();
    let text = match deep_diff_forge_daemon::exposition::prometheus_text(&reply["result"]) {
        Ok(text) => text,
        Err(reason) => {
            let reason = reply["error"]["message"]
                .as_str()
                .map_or(reason, |message| {
                    format!("the daemon refused daemon.metrics: {message}")
                });
            eprintln!(
                "error: no metrics from the daemon at {}: {}",
                display_safe(&location.path().to_string_lossy()),
                display_safe(&reason)
            );
            std::process::exit(exit::DAEMON_OR_TERMINAL);
        }
    };
    let Some(out) = out else {
        emit(&text);
        return;
    };
    if let Err(err) = textfile::write_atomically(std::path::Path::new(out), text.as_bytes()) {
        eprintln!(
            "error: cannot write {}: {}",
            display_safe(out),
            display_safe(&err.to_string())
        );
        std::process::exit(exit::IO);
    }
}

/// What a failed daemon request says about the daemon, before and after its socket path: `kind`
/// is the request's error kind.
fn daemon_failure(kind: std::io::ErrorKind) -> (&'static str, &'static str) {
    use std::io::ErrorKind;
    match kind {
        // Something is there, but this user may not use it: a daemon of another user, or a
        // socket whose mode refuses the connect.
        ErrorKind::PermissionDenied => ("cannot use the daemon at", ""),
        // A daemon took the connection, then closed it or let it wait unanswered: at its
        // connection limit, it closes a further connection at once. Before, this read "no daemon
        // at" while the daemon ran (bug hunt 2026-11-01).
        // macOS reports a connection the daemon accepted and closed at once as not connected
        // (ENOTCONN, from the peer-credential check), which only a connection that succeeded
        // can be (macOS CI, PR #100).
        ErrorKind::ConnectionReset
        | ErrorKind::BrokenPipe
        | ErrorKind::UnexpectedEof
        | ErrorKind::NotConnected
        | ErrorKind::TimedOut => (
            "no answer from the daemon at",
            " (it may be at its connection limit; retry)",
        ),
        _ => ("no daemon at", ""),
    }
}

/// One request to the daemon and its answer line; exit 6 when no daemon this user may use
/// answers.
fn daemon_request_or_exit(location: &deep_diff_forge_daemon::SocketLocation, line: &str) -> String {
    match deep_diff_forge_daemon::request(location, line) {
        Ok(response) => response,
        Err(err) => {
            let (what, hint) = daemon_failure(err.kind());
            eprintln!(
                "error: {what} {}{hint}: {err}",
                display_safe(&location.path().to_string_lossy())
            );
            std::process::exit(exit::DAEMON_OR_TERMINAL);
        }
    }
}

/// `learn {status|record}`: inspect or feed the L9 local-only learning store.
///
/// The learning loop is local-only and fail-soft: a fresh machine with no store
/// reports zero receipts and no trusted default, never an error.
fn learn_cmd(opts: &[String]) {
    let positionals = args::admit_or_exit(
        opts,
        &args::Spec {
            flags: &["--json", "--stdin"],
            valued: &[],
            positionals: 1,
        },
        "deep-diff-forge learn {status|record --stdin} [--json]",
    );
    let json = opts.iter().any(|a| a == "--json");
    match positionals.first().copied() {
        None | Some("status") => learn_status(json),
        Some("record") => learn_record(opts),
        _ => {
            eprintln!("usage: deep-diff-forge learn {{status|record --stdin}} [--json]");
            std::process::exit(exit::USAGE);
        }
    }
}

/// Report the learning state: store location, receipt count, per-strategy
/// scores, and the trusted-default verdict.
fn learn_status(json: bool) {
    use deep_diff_forge_learning::{LearningReport, store};
    let dir = match store::learning_dir() {
        Ok(d) => d,
        Err(err) => {
            eprintln!("error: {err}");
            std::process::exit(exit::IO);
        }
    };
    let report = match LearningReport::from_dir(&dir) {
        Ok(r) => r,
        Err(err) => {
            eprintln!(
                "error: could not read learning store: {}",
                learn_store_error(&err, "")
            );
            std::process::exit(exit::IO);
        }
    };
    let dir_str = dir.display().to_string();
    let trusted = report
        .trusted_default
        .map(deep_diff_forge_learning::Strategy::label);

    if json {
        use deep_diff_forge_core::json_escape;
        use std::fmt::Write as _;
        let mut scores = String::new();
        for (i, s) in report.scores.iter().enumerate() {
            if i > 0 {
                scores.push_str(", ");
            }
            let _ = write!(
                scores,
                "{{\"strategy\": {}, \"samples\": {}, \"acceptance_rate\": {:.3}, \"helpful_rate\": {:.3}, \"fallback_rate\": {:.3}, \"revisit_rate\": {:.3}, \"mean_elapsed_ms\": {:.1}, \"cache_hit_rate\": {:.3}, \"trusted\": {}}}",
                json_escape(s.strategy.label()),
                s.samples,
                s.acceptance_rate,
                s.helpful_rate,
                s.fallback_rate,
                s.revisit_rate,
                s.mean_elapsed_ms,
                s.cache_hit_rate,
                s.earns_trust(&report.policy)
            );
        }
        let trusted_json = trusted.map_or_else(|| "null".to_string(), json_escape);
        emit(&format!(
            "{{\n  \"schema\": \"deep-diff-forge.learning.v0\",\n  \"store\": {},\n  \"total_receipts\": {},\n  \"trusted_default\": {},\n  \"scores\": [{}]\n}}\n",
            json_escape(&dir_str),
            report.total_receipts,
            trusted_json,
            scores
        ));
    } else {
        emitln!("deep-diff-forge learning (L9)");
        emitln!("store:    {}", display_safe(&dir_str));
        emitln!("receipts: {}", report.total_receipts);
        emitln!(
            "trusted:  {}",
            trusted.unwrap_or("none (insufficient evidence)")
        );
        for s in &report.scores {
            emitln!(
                "  {:<7} n={:<4} accept={:.2} helpful={:.2} fallback={:.2} revisit={:.2} {:>6.1}ms  {}",
                s.strategy.label(),
                s.samples,
                s.acceptance_rate,
                s.helpful_rate,
                s.fallback_rate,
                s.revisit_rate,
                s.mean_elapsed_ms,
                if s.earns_trust(&report.policy) {
                    "[trusted]"
                } else {
                    ""
                }
            );
        }
    }
}

/// `learn record --stdin`: read one JSON
/// [`StrategyReceipt`](deep_diff_forge_learning::StrategyReceipt) from stdin and
/// append it to the local store. The agent/automation entry point for feeding
/// the loop; rejects malformed input rather than silently dropping it.
fn learn_record(opts: &[String]) {
    use deep_diff_forge_learning::{LearningError as E, StrategyReceipt, record_receipt};
    if !opts.iter().any(|a| a == "--stdin") {
        eprintln!("usage: deep-diff-forge learn record --stdin   (reads one JSON receipt)");
        std::process::exit(exit::USAGE);
    }
    let input = read_capped_or_exit(std::io::stdin().lock(), "stdin");
    let receipt = match StrategyReceipt::from_json(input.trim()) {
        Ok(r) => r,
        Err(err) => {
            // The parser's words quote the input (an unknown variant, a string where a number
            // goes): shown safe and cut, never raw (register KI-280).
            eprintln!(
                "error: invalid receipt: {}",
                deep_diff_forge_core::display_safe_bounded_ends(&err.to_string(), LEARN_ECHO_BYTES)
            );
            std::process::exit(exit::INVALID_INPUT);
        }
    };
    if let Err(err) = record_receipt(&receipt) {
        eprintln!(
            "error: could not record receipt: {}",
            learn_store_error(&err, "; nothing was recorded")
        );
        // A refused receipt is the input's fault and repeats on retry; only the store is I/O.
        // Exhaustive, so a new error kind has to choose its exit code.
        let code = match err {
            E::InvalidReceipt(_) => exit::INVALID_INPUT,
            E::NoStateDir | E::Io(_) | E::Serialize(_) | E::Deserialize(_) => exit::IO,
        };
        std::process::exit(code);
    }
    emitln!(
        "recorded: {} receipt for {} ({})",
        receipt.strategy.label(),
        receipt.language,
        receipt.outcome.label()
    );
}

/// The most rendered bytes of an error's own words a `learn` command prints (about its first and
/// its last half, the count of bytes left out between them): the parser's words quote the receipt,
/// and a stored line's error quotes the store (register KI-280); their end says what was expected
/// and where (review 1 of lane LEARN, row 4).
const LEARN_ECHO_BYTES: usize = 1024;

/// What a `learn` command says of a store error. When the store refused the call by one of its
/// budgets or by its replacement, a fixed sentence that names the store's file (a shown path),
/// the cause and what its user can do; nothing trims the store but its user (KI-279, review 1 of
/// lane LEARN). Any other error in its own words through `display_safe_bounded_ends`, so a stored
/// line's text (an error quotes it) reaches the terminal safe and cut (KI-280). `nothing` is
/// "; nothing was recorded" when the call was a write, else empty.
fn learn_store_error(err: &deep_diff_forge_learning::LearningError, nothing: &str) -> String {
    use deep_diff_forge_learning::store::{
        MAX_RECEIPTS, StoreRefusal, learning_dir, read_refusal_words, receipts_path, store_refusal,
    };
    let Some(why) = store_refusal(err) else {
        return deep_diff_forge_core::display_safe_bounded_ends(&err.to_string(), LEARN_ECHO_BYTES);
    };
    let file = learning_dir()
        .map(|dir| {
            format!(
                " {}",
                hook::shown_path(&receipts_path(&dir).to_string_lossy())
            )
        })
        .unwrap_or_default();
    let to_write = format!(
        "Deep-Diff-Forge never trims it: to record more, the store needs fewer than \
         {MAX_RECEIPTS} receipts and room for the record; remove complete receipts from it, or \
         move the file aside to start an empty store."
    );
    let said = match why {
        StoreRefusal::RecordsFull => format!(
            "holds {MAX_RECEIPTS} receipts, its record budget: one more would make it \
             unreadable{nothing}. {to_write}"
        ),
        StoreRefusal::NoRoom { free, needed } => format!(
            "has {free} bytes left of its 64 MiB size budget and this receipt needs \
             {needed}{nothing}. Deep-Diff-Forge never trims it: to record more, the store needs \
             room for the record; remove lines from it (complete receipts, or blank lines), or \
             move the file aside to start an empty store."
        ),
        StoreRefusal::LastLineFull => format!(
            "ends in a line without a final newline that is at the 1 MiB per-record budget: the \
             newline this receipt needs would take that line over{nothing}. Deep-Diff-Forge never \
             trims it: remove that line yourself, or move the file aside to start an empty store."
        ),
        // A store that cannot be read: the learning crate's sentences, which the cockpit's
        // learning panel shows too (lane TUI-W row 7, KI-332).
        StoreRefusal::RecordsOver | StoreRefusal::BytesOver | StoreRefusal::LineOver => {
            read_refusal_words(&why, nothing).unwrap_or_default()
        }
        StoreRefusal::WriteFailed {
            write,
            restore: None,
        } => format!(
            "could not take this receipt: the write failed ({}) and the store was restored: \
             nothing was recorded.",
            display_safe_bounded(&write, 200)
        ),
        StoreRefusal::WriteFailed {
            write,
            restore: Some(restore),
        } => format!(
            "could not take this receipt: the write failed ({}) and restoring the store failed \
             ({}): its last line may be incomplete; if the store cannot be read, remove that \
             line yourself.",
            display_safe_bounded(&write, 200),
            display_safe_bounded(&restore, 200)
        ),
        StoreRefusal::Replaced => format!(
            "was replaced or moved while this write waited for its lock{nothing}. Run the command \
             again to record into the store that is there now."
        ),
    };
    format!("the learning store{file} {said}")
}

/// `review [--probe] [--side] [--palette | --cmd NAME]`: read a patch from stdin
/// and open the review TUI.
///
/// `--probe` renders one frame headlessly (no TTY needed) for CI/agents; bare
/// `review` launches the interactive loop and needs a real terminal. `--side`
/// opens in the two-column side-by-side layout (default is inline). `--palette`
/// opens the command palette; `--cmd NAME` runs a palette command (rank,
/// outline, cluster, summary, notes, review, daemon, learning, maturity) and
/// shows its panel.
const REVIEW_USAGE: &str = "deep-diff-forge review [--probe [--cols N] [--rows N]] [--side] [--palette | --cmd NAME] [--findings FILE]";

fn review_cmd(opts: &[String]) {
    // The help scan skips option values, so `--findings -h` reads the file named `-h`. The word
    // `help` counts only first: before, `--side help` printed help, now `admit` refuses it.
    if args::help_requested(opts) || opts.first().is_some_and(|a| a == "help") {
        print_review_help();
        return;
    }
    args::admit_or_exit(
        opts,
        &args::Spec {
            flags: &["--probe", "--side", "--palette"],
            valued: &["--cmd", "--cols", "--rows", "--findings"],
            positionals: 0,
        },
        REVIEW_USAGE,
    );
    let probe = opts.iter().any(|a| a == "--probe");
    // The live cockpit draws on standard output. Redirected, it put the terminal in raw mode,
    // wrote its escape sequences into the file and waited for `q` (lane TUI, TUI-02); now it is
    // refused as a usage error, as `agent policy-accept` refuses a standard input that is not a
    // terminal, before any file is opened, stdin is read or any terminal is touched (lane TUI
    // round 2, row 8: an unreadable `--findings` file was reported first, with exit 3).
    if !probe && !std::io::IsTerminal::is_terminal(&std::io::stdout()) {
        eprintln!(
            "error: review: standard output is not a terminal; the live cockpit needs one (for one frame as text, use review --probe)"
        );
        std::process::exit(exit::USAGE);
    }
    let findings = flag_value(opts, "--findings").map(|path| read_findings_or_exit(&path));
    // An unknown command name or a size that is not a number is refused before stdin is read.
    // Before, the name fell through to `rank` and the size to its default, both with exit 0.
    let command = flag_value(opts, "--cmd").map(|name| palette_index_or_exit(&name));
    let cols = probe_size_or_exit(opts, "--cols", 100).max(40);
    let rows = probe_size_or_exit(opts, "--rows", 30).max(8);
    // A flag that changes nothing in this run is said, not refused: the run is what it was
    // (lane TUI, TUI-10; before, each was taken in silence).
    for size in ["--cols", "--rows"] {
        if !probe && opts.iter().any(|a| a == size) {
            eprintln!(
                "note: {size} has no effect without --probe: the live cockpit takes the terminal's size"
            );
        }
    }
    if command.is_some() && opts.iter().any(|a| a == "--palette") {
        eprintln!(
            "note: --palette has no effect with --cmd: the command runs and its panel is shown"
        );
    }

    // The patch is read as `--stdin-patch` reads it: the exact bytes, a non-UTF-8 line decoded
    // per file and marked (anchor C-12). Before 0.11.2 `review` refused such a patch (exit 3).
    let input = read_capped_bytes_or_exit(std::io::stdin().lock(), "stdin");
    let files = parse_decoded_or_exit(&deep_diff_forge_patch::decode(&input));
    if let Some(path) = deep_diff_forge_tui::duplicate_path(&files) {
        // (the path as every path is quoted: a `"` in it cannot close the quotes, KI-302)
        eprintln!(
            "error: the patch names {} twice; the cockpit matches content and notes by path and \
             would show one section for both. Review each patch on its own.",
            hook::shown_path(path)
        );
        std::process::exit(exit::INVALID_INPUT);
    }
    // The cockpit builds the engine's own notes (risk signals, semantic changes) itself, as
    // grounded, anchored inline notes; every note passed here is an agent's (KI-253).
    let mut notes = Vec::new();
    // `--findings`: what agents found, checked against this patch first; only accepted findings
    // become notes, as agent notes that are never grounded.
    if let Some(findings) = findings {
        use deep_diff_forge_agent::findings::{annotations, verify};
        let seal = deep_diff_forge_core::sha256_hex(&input);
        let verdict = verify(&files, &seal, findings.lines());
        eprintln!(
            "findings: {} accepted, {} refused, {} over the limit (findings verify shows why)",
            verdict.accepted.len(),
            verdict.refused.len(),
            verdict.over_limit
        );
        notes.extend(annotations(&verdict.accepted, &files));
    }
    let mut app = deep_diff_forge_tui::ReviewApp::from_review_with_annotations(&files, notes);
    // `--side` opens directly in the two-column layout (default is inline).
    if opts.iter().any(|a| a == "--side") {
        app.handle(deep_diff_forge_tui::AppEvent::ToggleLayout);
    }
    // `--cmd <name>` runs a palette command and shows its panel; `--palette`
    // opens the palette. Both give headless access to the in-cockpit commands.
    if let Some(index) = command {
        open_palette_command(&mut app, index);
    } else if opts.iter().any(|a| a == "--palette") {
        app.handle(deep_diff_forge_tui::AppEvent::OpenPalette);
    }
    if probe {
        // Probe size is configurable so callers can render a roomy frame; the
        // floor keeps the layout from degenerating on absurd inputs.
        for line in deep_diff_forge_tui::render_to_lines(&app, cols, rows) {
            emitln!("{line}");
        }
    } else if let Err(err) = deep_diff_forge_tui::run(app) {
        eprintln!("error: review requires an interactive terminal: {err}");
        std::process::exit(exit::DAEMON_OR_TERMINAL);
    }
}

fn print_review_help() {
    emit(
        "deep-diff-forge review

USAGE:
  deep-diff-forge review [--probe [--cols N] [--rows N]] [--side] [--palette | --cmd NAME] [--findings FILE]

Reads a unified/Git patch from stdin and opens the review TUI.

OPTIONS:
  --probe        Render one headless frame; does not require a TTY
  --cols N       Probe width, minimum 40 columns
  --rows N       Probe height, minimum 8 rows
  --side         Start in side-by-side layout
  --palette      Open the command palette before rendering/running
  --cmd NAME     Run a palette command and show its result panel
  --findings F   Add the agent findings in F (JSONL) that pass findings verify, as agent notes
  -h, --help     Show this help

COMMAND NAMES:
  rank, outline, cluster, summary, notes, review, daemon, learning, maturity

",
    );
}

/// The palette position of the command whose label matches `name` (by full label or first
/// word), or a usage error naming the commands there are.
fn palette_index_or_exit(name: &str) -> usize {
    let commands = deep_diff_forge_tui::Command::all();
    commands
        .iter()
        .position(|c| c.label() == name || c.label().split(' ').next() == Some(name))
        .unwrap_or_else(|| {
            let names: Vec<&str> = commands
                .iter()
                .filter_map(|c| c.label().split(' ').next())
                .collect();
            eprintln!(
                "error: unknown review command {}; expected one of: {}",
                display_safe(name),
                names.join(", ")
            );
            std::process::exit(exit::USAGE);
        })
}

/// The value of a probe size flag, `default` when it is absent, or a usage error when it is
/// not a number from 0 to 65535.
fn probe_size_or_exit(opts: &[String], flag: &str, default: u16) -> u16 {
    flag_value(opts, flag).map_or(default, |value| {
        value.parse().unwrap_or_else(|_| {
            eprintln!(
                "error: {flag} takes a number of terminal cells, not {}",
                display_safe(&value)
            );
            std::process::exit(exit::USAGE);
        })
    })
}

/// Open the palette, move to the command at `index`, and run it — leaving the app on that
/// command's panel.
fn open_palette_command(app: &mut deep_diff_forge_tui::ReviewApp, index: usize) {
    use deep_diff_forge_tui::AppEvent;
    app.handle(AppEvent::OpenPalette);
    for _ in 0..index {
        app.handle(AppEvent::Next);
    }
    app.handle(AppEvent::Select);
}

/// Open and read a source file under the byte cap, exiting on failure. The
/// shared helper behind the file-reading subcommands.
fn read_source_file_or_exit(path: &str) -> String {
    match regular::open_regular(std::path::Path::new(path)) {
        Ok(file) => read_capped_or_exit(file, "source file"),
        Err(regular::Refusal::Io(err)) => {
            eprintln!("error: could not read {}: {err}", display_safe(path));
            std::process::exit(exit::IO);
        }
        Err(regular::Refusal::NotRegular) => {
            eprintln!(
                "error: source is not a regular file: {}",
                display_safe_bounded(path, 200)
            );
            // A path that exists but is not a regular file stays one: invalid input, exit 4,
            // as for `<old> <new>` and `eval` (expert circle 2026-11-03, C16).
            std::process::exit(exit::INVALID_INPUT);
        }
    }
}

/// `structural <old> <new> [--json]`: token-level (AST-leaf) structural diff —
/// reformat-aware, never touching patch truth.
fn structural_cmd(opts: &[String]) {
    let paths = args::admit_or_exit(
        opts,
        &args::Spec {
            flags: &["--json"],
            valued: &[],
            positionals: 2,
        },
        "deep-diff-forge structural <old> <new> [--json]",
    );
    let (Some(old_path), Some(new_path)) = (paths.first(), paths.get(1)) else {
        eprintln!("usage: deep-diff-forge structural <old> <new> [--json]");
        std::process::exit(exit::USAGE);
    };
    let old_source = read_source_file_or_exit(old_path);
    let new_source = read_source_file_or_exit(new_path);
    let language = deep_diff_forge_syntax::detect_language(new_path);
    // An unsupported language tokenizes to nothing on both sides, which would
    // otherwise read as a misleading "no token changes (formatting only)". Be
    // explicit instead: structural diffing is Rust-only today.
    if language == deep_diff_forge_syntax::Language::Unsupported {
        eprintln!(
            "error: structural diff is unsupported for {} — only Rust is tokenized today",
            display_safe(new_path)
        );
        std::process::exit(exit::USAGE);
    }
    let diff = deep_diff_forge_syntax::structural_diff(language, &old_source, &new_source);
    if opts.iter().any(|a| a == "--json") {
        print_structural_json(&diff);
    } else {
        print_structural_human(&diff);
    }
}

fn print_structural_human(diff: &deep_diff_forge_syntax::StructuralDiff) {
    use deep_diff_forge_syntax::ChangeKind;
    if let Some(reason) = diff.unavailable() {
        emitln!(
            "structural: unavailable ({}); use patch review",
            reason.wire_name()
        );
        return;
    }
    if diff.reformat_only() {
        emitln!("structural: no token changes (formatting only)");
    }
    for change in &diff.changes {
        if change.kind == ChangeKind::Unchanged {
            continue;
        }
        let marker = match change.kind {
            ChangeKind::Added => '+',
            ChangeKind::Removed => '-',
            ChangeKind::Moved => '~',
            ChangeKind::Unchanged => ' ',
        };
        let line = change.new_line.or(change.old_line).unwrap_or(0);
        emitln!(
            "{marker} {:<10} L{line}  {}",
            change.kind.label(),
            display_safe(&change.text)
        );
    }
    emitln!(
        "summary: {} unchanged, {} added, {} removed, {} moved{}",
        diff.unchanged,
        diff.added,
        diff.removed,
        diff.moved,
        if diff.degraded() {
            " (degraded: input too large for token LCS)"
        } else {
            ""
        }
    );
}

fn print_structural_json(diff: &deep_diff_forge_syntax::StructuralDiff) {
    use deep_diff_forge_core::json_escape;
    use deep_diff_forge_syntax::ChangeKind;
    use std::fmt::Write as _;
    let num = |v: Option<u32>| v.map_or_else(|| "null".to_string(), |n| n.to_string());
    let mut changes = String::new();
    for (i, c) in diff
        .changes
        .iter()
        .filter(|c| c.kind != ChangeKind::Unchanged)
        .enumerate()
    {
        if i > 0 {
            changes.push_str(",\n");
        }
        let _ = write!(
            changes,
            "    {{\"kind\": {}, \"text\": {}, \"old_line\": {}, \"new_line\": {}}}",
            json_escape(c.kind.label()),
            json_escape(&c.text),
            num(c.old_line),
            num(c.new_line)
        );
    }
    let body = if changes.is_empty() {
        String::new()
    } else {
        format!("\n{changes}\n  ")
    };
    let lang = if diff.language == deep_diff_forge_syntax::Language::Rust {
        "rust"
    } else {
        "unsupported"
    };
    emitln!(
        "{{\n  \"schema\": \"deep-diff-forge.structural.v0\",\n  \"language\": {},\n  \"reformat_only\": {},\n  \"degraded\": {},\n  \"unavailable\": {},\n  \"summary\": {{\"unchanged\": {}, \"added\": {}, \"removed\": {}, \"moved\": {}}},\n  \"changes\": [{}]\n}}",
        json_escape(lang),
        diff.reformat_only(),
        diff.degraded(),
        diff.unavailable()
            .map_or_else(|| "null".into(), |reason| json_escape(reason.wire_name())),
        diff.unchanged,
        diff.added,
        diff.removed,
        diff.moved,
        body
    );
}

/// `highlight <path> [--color|--no-color]`: print the file with tree-sitter
/// syntax highlighting.
///
/// Colour is on when stdout is a terminal (or `--color` is forced) and off when
/// piped (or `--no-color`). Either way the output is terminal-safe: the source is
/// routed through the same control-char sanitiser, so a hostile file cannot
/// inject escapes — only fixed SGR colour codes are emitted. With colour on,
/// a parse timeout, an exceeded byte, node or depth limit, a grammar load
/// failure or a query compilation failure produces terminal-safe plain text
/// on stdout and one note on stderr ([`highlight_text`]). An unrecognised
/// extension or a successful query with no spans produces plain text
/// without a note.
fn highlight_cmd(opts: &[String]) {
    use std::io::IsTerminal as _;
    let positionals = args::admit_or_exit(
        opts,
        &args::Spec {
            flags: &["--color", "--no-color"],
            valued: &[],
            positionals: 1,
        },
        "deep-diff-forge highlight <path> [--color|--no-color]",
    );
    let Some(path) = positionals.first().copied() else {
        eprintln!("usage: deep-diff-forge highlight <path> [--color|--no-color]");
        std::process::exit(exit::USAGE);
    };
    let source = read_source_file_or_exit(path);
    let language = deep_diff_forge_syntax::detect_language(path);
    let color = highlight_text::color_selected(opts, std::io::stdout().is_terminal());
    // With colour on, a timeout (KI-425), a byte, node or depth limit, a grammar load failure or
    // a query compilation failure (KI-436) sends terminal-safe plain text to stdout and one note
    // to stderr. With colour off, highlighting is skipped and no note is emitted.
    let (text, note) = highlight_text::render(
        language,
        &source,
        color,
        deep_diff_forge_syntax::highlight_checked,
    );
    if let Err(err) =
        highlight_text::write(&text, note, &mut std::io::stdout(), &mut std::io::stderr())
    {
        refusal::stdout_failed(&err);
    }
}

/// `semantic <path> [--json]`: parse a source file and report its symbols.
fn semantic_cmd(opts: &[String]) {
    let positionals = args::admit_or_exit(
        opts,
        &args::Spec {
            flags: &["--json"],
            valued: &[],
            positionals: 1,
        },
        "deep-diff-forge semantic <path> [--json]",
    );
    let Some(path) = positionals.first().copied() else {
        eprintln!("usage: deep-diff-forge semantic <path> [--json]");
        std::process::exit(exit::USAGE);
    };
    let source = read_source_file_or_exit(path);
    let analysis = deep_diff_forge_syntax::analyze(
        path,
        &source,
        deep_diff_forge_syntax::SyntaxOptions::default(),
    );
    if opts.iter().any(|a| a == "--json") {
        // For `semantic` the sealed input is the source file's exact bytes.
        print_semantic_json(path, &analysis, &seal_of(source.as_bytes()));
    } else {
        print_semantic_human(path, &analysis);
    }
}

fn parse_status_str(status: &deep_diff_forge_core::ParseStatus) -> String {
    use deep_diff_forge_core::ParseStatus;
    match status {
        ParseStatus::Parsed => "parsed".to_string(),
        ParseStatus::ParsedWithErrors { errors } => format!("parsed_with_errors:{errors}"),
        ParseStatus::Fallback { reason } => format!("fallback:{}", reason.wire_name()),
    }
}

fn print_semantic_human(path: &str, analysis: &deep_diff_forge_syntax::SemanticAnalysis) {
    emitln!(
        "semantic: {} ({}, {})",
        display_safe(path),
        analysis.language.name(),
        parse_status_str(&analysis.parse_status)
    );
    for sym in &analysis.symbols {
        // Symbol names come from parsing attacker-controlled source — sanitize.
        emitln!(
            "  {:<9} {}  L{}-L{}",
            sym.kind,
            display_safe(&sym.name),
            sym.start_line,
            sym.end_line
        );
    }
    emitln!("{} symbol(s)", analysis.symbols.len());
}

fn print_semantic_json(
    path: &str,
    analysis: &deep_diff_forge_syntax::SemanticAnalysis,
    seal: &InputSeal,
) {
    use deep_diff_forge_core::json_escape;
    use std::fmt::Write as _;
    let mut symbols = String::new();
    for (i, sym) in analysis.symbols.iter().enumerate() {
        if i > 0 {
            symbols.push_str(", ");
        }
        let _ = write!(
            symbols,
            "{{\"name\": {}, \"kind\": {}, \"start_line\": {}, \"end_line\": {}}}",
            json_escape(&sym.name),
            json_escape(&sym.kind),
            sym.start_line,
            sym.end_line
        );
    }
    emitln!(
        "{{\n  \"schema\": \"deep-diff-forge.semantic.v0\",\n{}  \"path\": {},\n  \"language\": {},\n  \"parse_status\": {},\n  \"symbols\": [{}]\n}}",
        seal.json_members(),
        json_escape(path),
        json_escape(analysis.language.name()),
        json_escape(&parse_status_str(&analysis.parse_status)),
        symbols
    );
}

const BENCH_USAGE: &str = "deep-diff-forge bench [--quick] [--workload NAME]... [--json]";

/// `bench`: time the engine's hot paths on generated inputs (15 repetitions, or 5 with
/// `--quick`) and print `deep-diff-forge.bench.v0` (`--json`) or a table. Exit 2 for an unknown
/// workload.
fn bench_cmd(opts: &[String]) {
    args::admit_or_exit(
        opts,
        &args::Spec {
            flags: &["--quick", "--json"],
            valued: &["--workload"],
            positionals: 0,
        },
        BENCH_USAGE,
    );
    let repetitions = if opts.iter().any(|a| a == "--quick") {
        5
    } else {
        15
    };
    let receipt = match bench::run(&flag_values(opts, "--workload"), repetitions) {
        Ok(receipt) => receipt,
        Err(unknown) => {
            eprintln!(
                "error: no workload {}; the workloads are {}",
                display_safe(&unknown),
                bench::workload_names().join(", ")
            );
            std::process::exit(exit::USAGE);
        }
    };
    if opts.iter().any(|a| a == "--json") {
        emit_pretty_json(&receipt);
        return;
    }
    emitln!(
        "deep-diff-forge bench ({} build, {} repetitions)",
        receipt["profile"].as_str().unwrap_or("?"),
        repetitions
    );
    for w in receipt["workloads"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
    {
        emitln!(
            "  {:<20} median {:>11} ms  p95 {:>11} ms  {:>10} KiB/s",
            w["name"].as_str().unwrap_or("?"),
            bench::millis(w["median_ns"].as_u64().unwrap_or(0)),
            bench::millis(w["p95_ns"].as_u64().unwrap_or(0)),
            w["kib_per_s"].as_u64().unwrap_or(0)
        );
    }
}

const EVAL_USAGE: &str = "deep-diff-forge eval [--corpus DIR] [--json]";
/// What an `eval` without `--corpus` whose manifest could not be read says after its error:
/// which corpus it looked for, and how to reach it.
const EVAL_DEFAULT_CORPUS: &str = "note: the default corpus is fixtures/eval under the current directory: run eval from a clone's root or give --corpus DIR";
/// What an `eval` without `--corpus` whose manifest was read says after any other error (a
/// corpus that is not valid, a case file missing: lane CLI-2, ruling 1 row 7 and ruling 2 row 5,
/// the Claude reviewer's words: the clone's-root advice does not fit a damaged corpus in a
/// clone).
const EVAL_DEFAULT_READ: &str =
    "note: the corpus read is fixtures/eval under the current directory";
/// What an `eval` with `--corpus` says after its error, before the path it was given (Astra's
/// words: the path need not be a directory).
const EVAL_GIVEN_CORPUS: &str = "note: corpus path supplied with --corpus:";

/// `eval`: score the engine against the labelled corpus in DIR (default `fixtures/eval`) and
/// print `deep-diff-forge.eval.v0` (`--json`) or a summary, which lists each declared miss. Exit 0
/// when every case passes, 7 when one fails, 4 when the corpus is malformed or out of date, 3
/// when a file cannot be read.
fn eval_cmd(opts: &[String]) {
    args::admit_or_exit(
        opts,
        &args::Spec {
            flags: &["--json"],
            valued: &["--corpus"],
            positionals: 0,
        },
        EVAL_USAGE,
    );
    let named = flag_value(opts, "--corpus");
    let dir = named.as_deref().unwrap_or("fixtures/eval");
    let receipt = match eval::run(std::path::Path::new(dir)) {
        Ok(receipt) => receipt,
        Err(err) => {
            eprintln!("error: eval: {}", display_safe(&err.to_string()));
            // (which corpus that was: the error names a file of it only; register KI-362)
            if let Some(dir) = &named {
                eprintln!("{EVAL_GIVEN_CORPUS} {}", display_safe(dir));
            } else if err.manifest_unread() {
                eprintln!("{EVAL_DEFAULT_CORPUS}");
            } else {
                eprintln!("{EVAL_DEFAULT_READ}");
            }
            std::process::exit(match err {
                eval::EvalError::Read(_) | eval::EvalError::Encoding(_) => exit::IO,
                eval::EvalError::Corpus(_) => exit::INVALID_INPUT,
            });
        }
    };
    // Decided before the receipt is written (F7.h2): the cases with a failure, by id.
    let failed: std::collections::BTreeSet<&str> = receipt["failures"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| Some(f.as_str()?.split_once(": ").map_or("", |(id, _)| id)))
        .collect();
    if !failed.is_empty() {
        let class = exit::refusal("eval_failed");
        refusal::pending(&[(class, format!("{} cases failed", failed.len()))]);
    }
    if opts.iter().any(|a| a == "--json") {
        emit_pretty_json(&receipt);
    } else {
        emitln!("deep-diff-forge eval: {} cases", receipt["cases"]);
        for (name, m) in receipt["metrics"].as_object().into_iter().flatten() {
            emitln!("  {name:<20} {}/{}", m["right"], m["total"]);
        }
        emitln!(
            "  declared             {}",
            receipt["declared"].as_array().map_or(0, Vec::len)
        );
        for declared in receipt["declared"].as_array().into_iter().flatten() {
            emitln!("  KNOWN {}", declared.as_str().unwrap_or(""));
        }
        for failure in receipt["failures"].as_array().into_iter().flatten() {
            emitln!("  FAIL {}", failure.as_str().unwrap_or(""));
        }
    }
    refusal::finish();
}

const FINDINGS_USAGE: &str = "deep-diff-forge findings verify --findings FILE [--require-all] [--require-findings] [--require-files] [--require-hunks]";

/// `findings verify`: check agent findings (JSONL, one `deep-diff-forge.finding.v0` per line)
/// against the patch on stdin, and print the sealed `deep-diff-forge.findings.v0` verdict.
/// `findings_sha256` covers the file's exact bytes. Exit 0; 7 with `--require-all` when any
/// finding is refused or over the limit, with `--require-findings` when the file holds none (an
/// agent that wrote nothing is not a passing review), or when `--require-files` /
/// `--require-hunks` refuse the patch; 4 when the patch does not parse or the findings file is
/// over 8 MiB; 3 when it cannot be read or is not UTF-8; 2 on a usage error.
fn findings_cmd(opts: &[String]) {
    use deep_diff_forge_agent::findings::{document, verify};
    let positionals = args::admit_or_exit(
        opts,
        &args::Spec {
            flags: &[
                "--require-all",
                "--require-findings",
                "--require-files",
                "--require-hunks",
            ],
            valued: &["--findings"],
            positionals: 1,
        },
        FINDINGS_USAGE,
    );
    let (Some("verify"), Some(path)) =
        (positionals.first().copied(), flag_value(opts, "--findings"))
    else {
        eprintln!("usage: {FINDINGS_USAGE}");
        std::process::exit(exit::USAGE);
    };
    let text = read_findings_or_exit(&path);
    let bytes = read_capped_bytes_or_exit(std::io::stdin().lock(), "stdin");
    let review = sealed_review_or_exit(&bytes, InputGuards::from_opts(opts));
    let seal = review.seal();
    let verdict = verify(review.files(), &seal.input_sha256, text.lines());
    let doc = document(
        &verdict,
        &seal.input_sha256,
        &deep_diff_forge_core::sha256_hex(text.as_bytes()),
        &seal.tool_version,
    );
    let required = |flag: &str| opts.iter().any(|a| a == flag);
    let all_accepted = verdict.refused.is_empty() && verdict.over_limit == 0;
    // Decided before the verdict is written, so a reader that closes stdout cannot turn the
    // refusal into a clean exit (S3.17a.g2, F7.h2).
    let mut reasons = Vec::new();
    if required("--require-findings") && verdict.total() == 0 {
        let text = "0 findings in the findings file".to_owned();
        reasons.push((exit::refusal("require_findings"), text));
    }
    if required("--require-all") && !all_accepted {
        let refused = verdict.refused.len() + verdict.over_limit;
        let text = format!(
            "{refused} of {} findings were refused or over the limit",
            verdict.total()
        );
        reasons.push((exit::refusal("require_all"), text));
    }
    refusal::pending(&reasons);
    emit_pretty_json(&doc);
    refusal::finish();
}

/// A findings file: at most 8 MiB of UTF-8. Exit 3 when it cannot be read or is not UTF-8, 4
/// when it is not a regular file (a FIFO is refused, not waited on: DDF-HUNT-CLI-8) or is over
/// the limit.
fn read_findings_or_exit(path: &str) -> String {
    use deep_diff_forge_agent::findings::MAX_FINDINGS_BYTES;
    use std::io::Read as _;
    let mut findings = Vec::new();
    let read = match regular::open_regular(std::path::Path::new(path)) {
        Ok(file) => file
            .take(MAX_FINDINGS_BYTES as u64 + 1)
            .read_to_end(&mut findings),
        Err(regular::Refusal::Io(err)) => Err(err),
        Err(regular::Refusal::NotRegular) => {
            eprintln!(
                "error: findings {} is not a regular file",
                display_safe(path)
            );
            std::process::exit(exit::INVALID_INPUT);
        }
    };
    if let Err(err) = read {
        eprintln!("error: cannot read findings {}: {err}", display_safe(path));
        std::process::exit(exit::IO);
    }
    if findings.len() > MAX_FINDINGS_BYTES {
        eprintln!(
            "error: findings {} are over the {MAX_FINDINGS_BYTES}-byte limit",
            display_safe(path)
        );
        std::process::exit(exit::INVALID_INPUT);
    }
    String::from_utf8(findings).unwrap_or_else(|_| {
        eprintln!("error: findings {} are not UTF-8", display_safe(path));
        std::process::exit(exit::IO);
    })
}

const DEPLOY_USAGE: &str =
    "deep-diff-forge deploy {status|release|doctor} [--json] [--socket PATH]";

/// Dispatch `deploy` subcommands.
fn deploy_cmd(opts: &[String]) {
    let positionals = args::admit_or_exit(
        opts,
        &args::Spec {
            flags: &["--json"],
            valued: &["--socket"],
            positionals: 1,
        },
        DEPLOY_USAGE,
    );
    let json = opts.iter().any(|a| a == "--json");
    let socket = flag_value(opts, "--socket");
    let sub = positionals.first().copied();
    if socket.is_some() && sub != Some("doctor") {
        eprintln!("error: --socket is accepted only with deploy doctor");
        eprintln!("usage: {DEPLOY_USAGE}");
        std::process::exit(exit::USAGE);
    }
    match sub {
        Some("status") => deploy_status(json),
        Some("release") => deploy_release(json),
        Some("doctor") => deploy_doctor(json, socket.as_deref().map(std::path::Path::new)),
        _ => {
            eprintln!("usage: {DEPLOY_USAGE}");
            std::process::exit(exit::USAGE);
        }
    }
}

/// `deploy doctor`: check the daemon location and Git, then exit 6 if a check failed.
fn deploy_doctor(json: bool, socket: Option<&std::path::Path>) {
    let findings = doctor::gather(socket);
    let checks = doctor::checks(&findings);
    if json {
        emit_pretty_json(&doctor::document(findings.version, &checks));
    } else {
        emit(&doctor::text(&checks));
    }
    std::process::exit(doctor::exit_code(&checks));
}

/// Report the release publication posture for the current version.
///
/// This is a declared snapshot (like `deploy status`): the actual release acts are the
/// owner's signed tag, `scripts/release_local.sh` and `cargo publish`. From 0.10.0 every
/// target is `published`: the signed tag and its release on GitLab (the place of release),
/// Gitea and Forgejo; GitHub as a mirror of the source and of the release page; the crates on
/// crates.io from the tag. 0.8.4 and 0.9.0 declared `github` and `github-release` `skipped`
/// and crates.io `blocked`. A skipped target is not listed as `pending`.
fn deploy_release(json: bool) {
    use deep_diff_forge_core::{ReleasePlan, TargetState};
    let plan = ReleasePlan::new(env!("CARGO_PKG_VERSION"))
        .with_target("github", TargetState::Published)
        .with_target("gitlab", TargetState::Published)
        .with_target("gitea", TargetState::Published)
        .with_target("forgejo", TargetState::Published)
        .with_target("github-release", TargetState::Published)
        .with_target("crates.io", TargetState::Published);
    let pending: Vec<&str> = plan
        .pending()
        .into_iter()
        .filter(|name| plan.target_state(name) != Some(TargetState::Skipped))
        .collect();

    if json {
        use deep_diff_forge_core::json_escape;
        use std::fmt::Write as _;
        let mut targets = String::new();
        for (i, t) in plan.targets.iter().enumerate() {
            if i > 0 {
                targets.push_str(", ");
            }
            let _ = write!(
                targets,
                "{{\"name\": {}, \"state\": {}}}",
                json_escape(&t.name),
                json_escape(t.state.as_str())
            );
        }
        let pending: Vec<String> = pending.iter().map(|p| json_escape(p)).collect();
        emitln!(
            "{{\n  \"schema\": \"deep-diff-forge.release.v0\",\n  \"version\": {},\n  \"fully_published\": {},\n  \"targets\": [{}],\n  \"pending\": [{}]\n}}",
            json_escape(&plan.version),
            plan.fully_published(),
            targets,
            pending.join(", ")
        );
    } else {
        emitln!("deep-diff-forge release v{}", plan.version);
        for t in &plan.targets {
            emitln!("  {:<16} {}", t.name, t.state.as_str());
        }
        if pending.is_empty() {
            emitln!("fully published");
        } else {
            emitln!("pending: {}", pending.join(", "));
        }
    }
}

/// What `deploy status` says after the gates it names: where they run (register KI-362: it said
/// "run them with: just ci" to a user of the binary, who has no justfile).
const DEPLOY_GATES_RUN: &str = "(not run by this command; they run from a clone of the repository: scripts/ci_local.sh, or just ci)";

/// Emit a machine- or human-readable deployment status snapshot.
///
/// Gates are reported `not-run`: this is a static snapshot, not a gate run, and the JSON says so
/// with `"gates_run": false` (anchor E-06). The gates run from a clone of the repository
/// (`scripts/ci_local.sh`, or `just ci`), which a user of the binary alone does not have.
fn deploy_status(json: bool) {
    use deep_diff_forge_core::{DeploymentStatus, GateState};
    const GATES: [&str; 7] = [
        "identity", "format", "compile", "lint", "test", "fixture", "contract",
    ];
    let mut status = DeploymentStatus::new("deep-diff-forge", CURRENT_MATURITY);
    for gate in GATES {
        status = status.with_gate(gate, GateState::NotRun);
    }

    if json {
        use std::fmt::Write as _;
        let mut gates = String::new();
        for (i, g) in status.gates.iter().enumerate() {
            if i > 0 {
                gates.push_str(", ");
            }
            let _ = write!(
                gates,
                "{{\"name\": \"{}\", \"state\": \"{}\"}}",
                g.name,
                g.state.as_str()
            );
        }
        emitln!(
            "{{\n  \"schema\": \"deep-diff-forge.deployment-status.v0\",\n  \"repo\": \"{}\",\n  \"maturity\": \"{}\",\n  \"maturity_name\": \"{}\",\n  \"gates_run\": false,\n  \"gates\": [{}],\n  \"external_observers\": {{\"zellij\": \"observed\", \"habitat\": \"optional\"}}\n}}",
            status.repo,
            status.maturity.as_str(),
            status.maturity.name(),
            gates
        );
    } else {
        emitln!("deep-diff-forge deployment status");
        emitln!("repo:     {}", status.repo);
        emitln!(
            "maturity: {} ({})",
            status.maturity.as_str(),
            status.maturity.name()
        );
        let names: Vec<&str> = status.gates.iter().map(|g| g.name.as_str()).collect();
        emitln!("gates:    {} {DEPLOY_GATES_RUN}", names.join(", "));
    }
}

/// Drive `--jsonl` through the real pipeline runner (ingest → render JSONL).
fn run_jsonl_pipeline(input: String) {
    use deep_diff_forge_pipeline::{IngestStage, Pipeline, PipelineData, RenderStage};
    let pipeline = Pipeline::new()
        .with(Box::new(IngestStage))
        .with(Box::new(RenderStage::jsonl()));
    match pipeline.run(PipelineData::Patch(input)) {
        Ok(PipelineData::Rendered(text)) => emit(&text),
        Ok(_) => {}
        Err(err) => {
            eprintln!("error: {err}");
            std::process::exit(exit::INVALID_INPUT);
        }
    }
}

/// Exit 2 unless `analyze` was given exactly its three paths and no options. Before, a missing
/// path exited 4, which tells a caller to change the input instead of the command line.
fn analyze_paths_or_exit(rest: &[String]) {
    const USAGE: &str =
        "deep-diff-forge analyze <patch-file> <base-directory> <candidate-directory>";
    let spec = args::Spec {
        flags: &[],
        valued: &[],
        positionals: 3,
    };
    let given = args::admit_or_exit(rest, &spec, USAGE).len();
    if given != 3 {
        eprintln!("error: analyze takes 3 paths, got {given}");
        eprintln!("usage: {USAGE}");
        std::process::exit(exit::USAGE);
    }
}

/// Parse `--parallel serial|auto|<n>` into a `Parallelism` (default Auto); anything else is a
/// usage error. Before, an unreadable count quietly became `auto`, and 0 was reported as
/// `fixed:0` while one worker ran.
fn parse_parallelism(opts: &[String]) -> deep_diff_forge_core::Parallelism {
    use deep_diff_forge_core::Parallelism;
    match flag_value(opts, "--parallel").as_deref() {
        Some("serial") => Parallelism::Serial,
        Some("auto") | None => Parallelism::Auto,
        Some(n) => match n.parse::<u16>() {
            Ok(workers) if workers > 0 => Parallelism::Fixed(workers),
            _ => {
                eprintln!(
                    "error: --parallel takes serial, auto or a worker count from 1, not {}",
                    display_safe(n)
                );
                std::process::exit(exit::USAGE);
            }
        },
    }
}

/// Run the patch+risk cluster with bounded parallelism and a deterministic join.
/// `input` is the raw patch text, sealed into the `--json` document.
fn run_cluster(files: &[deep_diff_forge_core::ReviewFile], opts: &[String], seal: &InputSeal) {
    use deep_diff_forge_cluster::{join_label, parallelism_label, run_risk_cluster};
    use deep_diff_forge_core::JoinPolicy;
    let parallelism = parse_parallelism(opts);
    let run = run_risk_cluster(files, parallelism, JoinPolicy::RankedReviewOrder);
    if opts.iter().any(|a| a == "--json") {
        print_cluster_json(&run, seal);
    } else {
        print_rank_human(&run.ranked);
        emitln!(
            "cluster: {} dimension(s), parallelism={}, workers={}, join={}",
            run.receipt.dimensions.len(),
            parallelism_label(run.receipt.parallelism),
            run.receipt.worker_count,
            join_label(run.receipt.join_policy)
        );
    }
}

fn print_cluster_json(run: &deep_diff_forge_cluster::ClusterRun, seal: &InputSeal) {
    use deep_diff_forge_cluster::{dimension_label, join_label, parallelism_label};
    use deep_diff_forge_core::json_escape;
    let dims: Vec<String> = run
        .receipt
        .dimensions
        .iter()
        .map(|d| json_escape(dimension_label(*d)))
        .collect();
    // rank.v0's entry renderer, without the members a cluster list has never carried.
    let ranked: Vec<String> = run
        .ranked
        .iter()
        .map(|rf| deep_diff_forge_graph::entry_json(rf, false))
        .collect();
    let body = if ranked.is_empty() {
        String::new()
    } else {
        format!("\n    {}\n  ", ranked.join(",\n    "))
    };
    emitln!(
        "{{\n  \"schema\": \"deep-diff-forge.cluster.v0\",\n{}  \"receipt\": {{\"dimensions\": [{}], \"parallelism\": {}, \"workers\": {}, \"join_policy\": {}, \"file_count\": {}}},\n  \"ranked\": [{}]\n}}",
        seal.json_members(),
        dims.join(", "),
        json_escape(&parallelism_label(run.receipt.parallelism)),
        run.receipt.worker_count,
        json_escape(join_label(run.receipt.join_policy)),
        run.receipt.file_count,
        body
    );
}

fn print_rank_human(ranked: &[deep_diff_forge_graph::RankedFile]) {
    for rf in ranked {
        let signals: Vec<&str> = rf.signals.iter().map(|s| s.label()).collect();
        emitln!(
            "{:>4}  {:<14} {}  [{}]",
            rf.score,
            rf.status.label(),
            display_safe(&rf.path),
            signals.join(",")
        );
    }
    emitln!("{} file(s) ranked", ranked.len());
}

/// The bytes `--rank --json` prints: the one `rank.v0` renderer's, which the daemon's `diff.rank`,
/// `rpc` and MCP carry too (`agent doctor`'s `rank_parity` compares them byte for byte).
pub(crate) fn rank_json(ranked: &[deep_diff_forge_graph::RankedFile], seal: &InputSeal) -> String {
    deep_diff_forge_graph::RankDocument { seal, ranked }.to_json()
}

fn print_rank_json(ranked: &[deep_diff_forge_graph::RankedFile], seal: &InputSeal) {
    emit(&rank_json(ranked, seal));
}

/// `--max-bytes` and `--cursor` for `--outline` / `--hunks` (the daemon's view budget and page).
fn view_page(opts: &[String]) -> deep_diff_forge_daemon::views::Page {
    let max_bytes = flag_value(opts, "--max-bytes").map_or(
        deep_diff_forge_daemon::views::DEFAULT_MAX_BYTES,
        |value| {
            value.parse().unwrap_or_else(|_| {
                eprintln!(
                    "error: --max-bytes takes a number of bytes, not {}",
                    display_safe(&value)
                );
                std::process::exit(exit::USAGE);
            })
        },
    );
    deep_diff_forge_daemon::views::Page {
        max_bytes,
        cursor: flag_value(opts, "--cursor"),
    }
}

/// Print a view as the one-line JSON the daemon and MCP return for the same page, so
/// `--max-bytes` bounds what is printed (pretty printing added up to half again, bug hunt
/// 2026-10-28, H5-02) and a CLI page is byte-for-byte a daemon page; a refused request
/// (budget, cursor, address, path) exits 2.
fn emit_view(
    opts: &[String],
    view: impl Fn(
        &deep_diff_forge_daemon::views::Page,
    ) -> Result<serde_json::Value, deep_diff_forge_daemon::views::ViewError>,
) {
    match view(&view_page(opts)) {
        Ok(value) => emitln!(
            "{}",
            deep_diff_forge_core::json_line_safe(&value.to_string())
        ),
        Err(error) => {
            eprintln!("error: {error}");
            std::process::exit(exit::USAGE);
        }
    }
}

/// Every value following `name` in `opts`, in order (for repeatable options).
fn flag_values(opts: &[String], name: &str) -> Vec<String> {
    opts.windows(2)
        .filter(|pair| pair[0] == name)
        .map(|pair| pair[1].clone())
        .collect()
}

/// Return the value following `name` in `opts`, if present.
fn flag_value(opts: &[String], name: &str) -> Option<String> {
    opts.iter()
        .position(|a| a == name)
        .and_then(|i| opts.get(i + 1))
        .cloned()
}

fn print_patch_summary(files: &[deep_diff_forge_core::ReviewFile]) {
    use deep_diff_forge_core::PatchLineKind;
    for file in files {
        let mut adds = 0usize;
        let mut dels = 0usize;
        for hunk in &file.patch_twin.hunks {
            for line in &hunk.lines {
                match line.kind {
                    PatchLineKind::Added => adds += 1,
                    PatchLineKind::Removed => dels += 1,
                    PatchLineKind::Context => {}
                }
            }
        }
        let hunks = file.patch_twin.hunks.len();
        let status = file.status.label();
        let lossy = match file.patch_twin.lossy_lines {
            0 => String::new(),
            n => format!("  [{n} non-UTF-8 line(s) shown lossily]"),
        };
        // A move names the file it removes or copies from (DDF-HUNT-PATCH-6).
        let from = deep_diff_forge_patch::old_path(file)
            .map(|old| format!(" (from {})", display_safe(&old)))
            .unwrap_or_default();
        emitln!(
            "{status:>14}  {}{from}  (+{adds} -{dels}, {hunks} hunks){lossy}",
            display_safe(&file.path)
        );
    }
    emitln!("{} file(s) changed", files.len());
}

/// Every command: the name `<name> --help` answers for, its usage line, and what it does. The one
/// source of `--help`'s USAGE section and of each command's own `--help`, so the two cannot drift.
/// Before, `--help` worked only on `review` and `council help`; the other commands exited 2 on it.
const COMMANDS: &[(&str, &str, &str)] = &[
    ("--help", "deep-diff-forge --help", "Print every command."),
    (
        "--version",
        "deep-diff-forge --version",
        "Print the version.",
    ),
    (
        "--self-test",
        "deep-diff-forge --self-test",
        "Check the core model.",
    ),
    (
        "doctor",
        "deep-diff-forge doctor",
        "Print the runtime, cache, state and socket paths.",
    ),
    (
        "deploy",
        DEPLOY_USAGE,
        "Report the declared deployment state or the per-target release posture, or check this machine (doctor: exit 6 when a check fails).",
    ),
    (
        "bench",
        BENCH_USAGE,
        "Time the engine's hot paths on generated inputs; --json prints the deep-diff-forge.bench.v0 receipt that scripts/bench_compare.py compares.",
    ),
    (
        "eval",
        EVAL_USAGE,
        "Score ranking, code evidence and findings against the labelled corpus (deep-diff-forge.eval.v0); exit 7 when a case fails.",
    ),
    (
        "findings",
        FINDINGS_USAGE,
        "Check agent findings (JSONL) against the patch on stdin: each is accepted with its anchor, address and line normalised, or refused with a reason; claims are never verified.",
    ),
    (
        "semantic",
        "deep-diff-forge semantic <path> [--json]",
        "List a source file's top-level symbols with tree-sitter (Rust today).",
    ),
    (
        "highlight",
        "deep-diff-forge highlight <path> [--color|--no-color]",
        "Print terminal-safe source. Colour defaults to terminal stdout. --no-color wins and skips parsing.",
    ),
    (
        "council",
        "deep-diff-forge council [--allow-unaudited-git-minor MAJOR.MINOR] <example|prepare|review|gate|status|import|export-tuicr|import-tuicr>",
        "Run the review council; `council help` has the full usage.",
    ),
    (
        "analyze",
        "deep-diff-forge analyze <patch-file> <base-directory> <candidate-directory>",
        "Check that a patch turns the base into the candidate, then emit deep-diff-forge.analysis.v1.",
    ),
    (
        "structural",
        "deep-diff-forge structural <old> <new> [--json]",
        "Diff two source files by tokens; formatting-only changes report zero change.",
    ),
    (
        "review",
        REVIEW_USAGE,
        "Open the review cockpit on a patch from stdin; --findings adds the agent findings that pass `findings verify`, as agent notes.",
    ),
    (
        "daemon",
        DAEMON_USAGE,
        "Run or query the optional Unix-socket JSON-RPC daemon; --allow-repo lets review.change read those repositories; metrics --format prometheus --out PATH writes a node_exporter textfile.",
    ),
    (
        "learn",
        "deep-diff-forge learn {status|record --stdin} [--json]",
        "Report or feed the local-only learning loop.",
    ),
    (
        "<old>",
        file_pair::USAGE,
        "Review two regular files through Git's hardened diff, sealed over the exact bytes; put `--` first when a path is also a command name.",
    ),
    (
        "--stdin-patch",
        STDIN_PATCH_USAGE,
        "Review a unified or Git patch read from stdin.",
    ),
    (
        "--git-working-tree",
        "deep-diff-forge {--git-working-tree [--include-untracked] | --git-staged | --git-range A..B} [--allow-unaudited-git-minor MAJOR.MINOR] [--repo PATH] [--acquisition-json | <--stdin-patch output flags>]",
        "Review a change Git returns, sealed over the exact bytes.",
    ),
    (
        "agent",
        "deep-diff-forge agent {setup --client claude|codex [--allow-repo PATH]... [--hooks [--judge PATH] [--policy NAME] [--ranker-dir DIR]] [--json] | doctor [--gate [--judge PATH] [--policy NAME] [--ranker-dir DIR]] [--json] | check [--session ID | --base REV] [--range A..B] [--judge PATH] [--policy NAME] [--ranker-dir DIR] [--require-pass] [--json] | verify-branch BASE..HEAD [--json] | policy-accept --commit C [--policy NAME] [--judge PATH] [--yes-from-pipe] | hook session-start|post-tool|stop --client claude [--judge PATH] [--policy NAME] [--ranker-dir DIR]}",
        "Print the MCP and hook setup for Claude Code or Codex (never written), check that every agent surface agrees, judge the uncommitted change with a stop's judge and policy (check), verify a branch against the project's ledger of stops (verify-branch), record an acceptance of a policy, a local convention that any process running as this user can invoke or write the record of, not authentication: the pull request's judge is the authority (policy-accept), or answer a Claude Code hook: advice after a tool call, a judged stop.",
    ),
    (
        "mcp",
        "deep-diff-forge mcp [--allow-unaudited-git-minor MAJOR.MINOR] [--allow-repo PATH]...",
        "Serve the read-only MCP tools over stdio; --allow-repo lets review_change read those repositories.",
    ),
    (
        "rpc",
        "deep-diff-forge rpc [--allow-unaudited-git-minor MAJOR.MINOR] [--allow-repo PATH]...",
        "Speak the daemon's JSON-RPC over stdio, with no daemon; --allow-repo lets review.change read those repositories.",
    ),
    (
        "envelope",
        "deep-diff-forge envelope -- <command> [args…]",
        "Run a command and print its result as one ddf.result.v1 object.",
    ),
    (
        "schema",
        "deep-diff-forge schema [result|exit-codes|signals|diagnostics]",
        "Print the envelope's JSON Schema, the exit-code registry, the signal vocabulary, or the JSON Schema of deep-diff-forge.diagnostics.v0.",
    ),
    (
        "explain",
        "deep-diff-forge explain {<code> [--family engine|council] | signal <label> [--audience agent|person]} [--json]",
        "Name one exit code and the action it asks for, or say why a signal matters and what answers it.",
    ),
    (
        "claude-code-contract",
        "deep-diff-forge claude-code-contract",
        "Print the agent-facing output guarantees.",
    ),
    (
        "chain-contract",
        "deep-diff-forge chain-contract",
        "Print the Unix-filter chaining guarantees.",
    ),
    (
        "cluster-contract",
        "deep-diff-forge cluster-contract",
        "Print the parallel execution guarantees.",
    ),
    (
        "loom-contract",
        "deep-diff-forge loom-contract",
        "Print the loom's withdrawal and the rules that still bind.",
    ),
];

/// `<command> --help` (or `-h`) anywhere before a `--`, and not as an option's value
/// ([`args::help_requested`]): print that command's usage and what it does, and exit 0. `review`
/// prints its own longer help; `council --help` is `council help`, and council's own scan reads
/// every word, values and words after `--` included.
fn command_help(command: &str, args: &[String]) -> bool {
    let asked = args::help_requested(args);
    let name = match command {
        "--git-staged" | "--git-range" => "--git-working-tree",
        other => other,
    };
    let Some((_, line, what)) = COMMANDS
        .iter()
        .find(|(n, _, _)| *n == name && !matches!(*n, "review" | "council" | "--help"))
    else {
        return false;
    };
    if asked {
        emitln!("{what}\n\nUSAGE:\n  {line}\n\nEvery command: deep-diff-forge --help");
    }
    asked
}

fn print_help() {
    use std::fmt::Write as _;
    let mut usage = String::new();
    for (_, line, _) in COMMANDS {
        let _ = writeln!(usage, "  {line}");
    }
    let mut withdrawn = String::new();
    for (name, instead) in WITHDRAWN {
        let _ = writeln!(withdrawn, "  deep-diff-forge {name}: {instead}");
    }
    emitln!(
        "\
deep-diff-forge {version}

USAGE:
{usage}
MATURITY:
  L9 Learning. All engine layers L0-L8 are implemented; the L9 learning loop
  records local-only strategy receipts (learn status|record) and scores them,
  reporting whether a learned default would be trusted; no engine default reads
  the scores yet. It never uploads source and never mutates patch truth.
  A release is a signed tag on GitLab (the place of release), Gitea and Forgejo
  and a local release (binary + checksums, scripts/release_local.sh); GitHub
  mirrors the source and the release page, and the crates are published on
  crates.io from the tag (deploy release --json reports the per-target posture).

MACHINE CONTRACT:
  envelope -- <command…> wraps any command's result in one ddf.result.v1 JSON
  object (exit code, registry outcome, stdout, stderr) and exits with its code.
  schema prints the envelope's JSON Schema, the exit-code registry or the signal
  vocabulary (every label a ranking can carry, with its class, weight and basis);
  explain names one exit code, or says why a signal matters, what answers it and
  what does not (explain signal <label>). mcp serves read-only MCP tools over stdio (review_outline,
  review_hunks, diagnose_patch, review_patch, rank_patch, review_change, verify_findings,
  explain_exit_code, exit_code_registry).
  rpc speaks the daemon's JSON-RPC protocol over stdio without a daemon.

WITHDRAWN (each is refused with exit 2):
{withdrawn}",
        version = env!("CARGO_PKG_VERSION")
    );
}

/// Exit 2 naming what serves instead of the withdrawn subcommand `name`.
fn refuse_withdrawn(name: &str) -> ! {
    for (withdrawn, instead) in WITHDRAWN {
        if withdrawn == name {
            eprintln!("error: `{name}` was withdrawn; {instead}");
        }
    }
    std::process::exit(exit::USAGE);
}

/// Subcommands that were published as planned and then withdrawn, with what serves instead. Each
/// is refused with exit 2 and the replacement, so none is mistaken for a path pair.
const WITHDRAWN: [(&str, &str); 3] = [
    (
        "chain",
        "join single commands with the shell (chain-contract lists them)",
    ),
    (
        "cluster",
        "use the --cluster mode of --stdin-patch, a Git selection or <old> <new>",
    ),
    (
        "loom",
        "nothing replaces it (loom-contract records the withdrawal)",
    ),
];

/// `envelope -- <command…>`: print the `ddf.result.v1` object and leave with the command's code.
fn run_envelope(args: &[String]) {
    match contract::envelope(args) {
        Ok((json, code)) => {
            // Unlike `emit`, a closed reader keeps the command's own exit code (council sa1).
            use std::io::Write as _;
            let mut stdout = std::io::stdout().lock();
            if let Err(err) = stdout
                .write_all(json.as_bytes())
                .and_then(|()| stdout.flush())
                && err.kind() != std::io::ErrorKind::BrokenPipe
            {
                eprintln!("error: write failed: {err}");
                std::process::exit(exit::IO);
            }
            std::process::exit(code);
        }
        Err(error) => {
            eprintln!("error: {error}");
            std::process::exit(exit::USAGE);
        }
    }
}

/// The repository roots named by `--allow-repo`, the only options `rpc` and `mcp` take; each
/// must exist. Nothing is allowed unless the operator names it.
fn allowed_repos_or_exit(args: &[String], usage: &str) -> Vec<std::path::PathBuf> {
    args::admit_or_exit(
        args,
        &args::Spec {
            flags: &[],
            valued: &["--allow-repo"],
            positionals: 0,
        },
        usage,
    );
    flag_values(args, "--allow-repo")
        .into_iter()
        .map(std::path::PathBuf::from)
        .collect()
}

/// An engine allowed to read `roots`, or exit 2 naming the root that does not resolve.
fn engine_allowing_or_exit(roots: &[std::path::PathBuf]) -> deep_diff_forge_daemon::Engine {
    deep_diff_forge_daemon::Engine::new()
        .allowing_repos(roots)
        .unwrap_or_else(|(root, e)| {
            eprintln!(
                "error: --allow-repo {}: {e}",
                display_safe(&root.to_string_lossy())
            );
            std::process::exit(exit::USAGE);
        })
}

/// `rpc`: the daemon's JSON-RPC over stdio, in-process.
fn run_rpc(args: &[String]) {
    let roots = allowed_repos_or_exit(
        args,
        "deep-diff-forge rpc [--allow-unaudited-git-minor MAJOR.MINOR] [--allow-repo PATH]...",
    );
    deep_diff_forge_core::git_admission::note_roots(&roots);
    let (mut input, mut output) = (std::io::stdin().lock(), std::io::stdout().lock());
    let served = if roots.is_empty() {
        rpc::serve(&mut input, &mut output)
    } else {
        rpc::serve_engine(&mut input, &mut output, &engine_allowing_or_exit(&roots))
    };
    match served {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => {}
        Err(err) => {
            eprintln!("error: rpc transport failed: {err}");
            std::process::exit(exit::IO);
        }
    }
}

/// `mcp`: serve the read-only MCP tools over stdio until stdin closes.
fn run_mcp(args: &[String]) {
    let roots = allowed_repos_or_exit(
        args,
        "deep-diff-forge mcp [--allow-unaudited-git-minor MAJOR.MINOR] [--allow-repo PATH]...",
    );
    deep_diff_forge_core::git_admission::note_roots(&roots);
    // Hold every root now, so a typo fails at start rather than at the first call, and a root
    // removed, renamed or replaced while the server runs is refused, not read again (KI-027).
    let held = deep_diff_forge_daemon::AllowedRoots::hold(&roots).unwrap_or_else(|(root, e)| {
        eprintln!(
            "error: --allow-repo {}: {e}",
            display_safe(&root.to_string_lossy())
        );
        std::process::exit(exit::USAGE);
    });
    let (mut input, mut output) = (std::io::stdin().lock(), std::io::stdout().lock());
    let served = if held.is_empty() {
        mcp::serve(&mut input, &mut output)
    } else {
        mcp::serve_allowing(&mut input, &mut output, held)
    };
    match served {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => {}
        Err(err) => {
            eprintln!("error: mcp transport failed: {err}");
            std::process::exit(exit::IO);
        }
    }
}

/// Print a machine-contract answer, or its usage error with exit 2.
fn contract_output(result: Result<String, String>) {
    match result {
        Ok(text) => emit(&text),
        Err(error) => {
            eprintln!("error: {error}");
            std::process::exit(exit::USAGE);
        }
    }
}

fn print_version() {
    emitln!("deep-diff-forge {}", env!("CARGO_PKG_VERSION"));
}

fn self_test() {
    let document = ReviewDocument::empty();
    assert_eq!(document.files.len(), 0);
    emitln!("self-test ok: core model initialized");
}

#[expect(
    clippy::disallowed_methods,
    reason = "the doctor door: reports the XDG cache location"
)]
fn doctor() {
    let cache_dir = std::env::var("XDG_CACHE_HOME").map_or_else(
        |_| "~/.cache/deep-diff-forge".into(),
        |base| format!("{base}/deep-diff-forge"),
    );
    // The state dir is the learning store's parent, through the store's own resolver, so
    // doctor names the place `learn record` writes, even when a relative $XDG_STATE_HOME
    // is ignored.
    let state_dir = deep_diff_forge_learning::store::learning_dir()
        .ok()
        .and_then(|dir| dir.parent().map(|parent| parent.display().to_string()))
        .unwrap_or_else(|| "<unset: set XDG_STATE_HOME or HOME to an absolute path>".into());

    emitln!("doctor ok: bootstrap binary is executable");
    // Report the runtime dir + daemon socket honestly AND consistently: both go
    // through the daemon's own `var_os`-based resolvers (the single source of
    // truth), so doctor and the daemon never disagree — even on a non-UTF-8
    // $XDG_RUNTIME_DIR. Without it the daemon fails closed (no /tmp fallback), so
    // doctor advertises no path the daemon would refuse.
    match deep_diff_forge_daemon::runtime_base() {
        Some(base) => emitln!("runtime_dir={}", base.display()),
        None => emitln!("runtime_dir=<unset: set XDG_RUNTIME_DIR to an absolute path>"),
    }
    emitln!("cache_dir={cache_dir}");
    emitln!("state_dir={state_dir}");
    match deep_diff_forge_daemon::SocketLocation::resolve(None) {
        Ok(location) => emitln!("daemon_socket={}", location.path().display()),
        Err(_) => emitln!("daemon_socket=<unavailable: set XDG_RUNTIME_DIR or pass --socket>"),
    }
    // What this build reads and writes that no document of it names (F4.c, the release
    // manifest): the verdict schemas the stop hook reads, the hook-state schemas it reads and
    // the one it writes, and the version of the project's ledger.
    emitln!("verdict_schemas_read={}", verdict_v2::READS);
    emitln!(
        "hook_state_schemas_read=v{} to v{}; writes {}",
        hook_run::STATE_FLOOR,
        hook_run::STATE_OWN,
        hook_run::STATE_SCHEMA
    );
    emitln!("ledger_version={}", ledger::VERSION);
}

fn claude_code_contract() {
    emitln!(
        "\
deep-diff-forge claude-code-contract v0

GUARANTEES:
  - a contract command takes no arguments and prints the same fixed text on stdout.
  - non-zero exit code means the requested contract failed.
  - patch truth is never replaced by agent annotations.
  - the review document (--json, review.v0) gives each hunk an `address` (SHA-256
    over its path, ranges and body) and a `body_sha256`; the same input gives
    byte-identical output.

BOOTSTRAP COMMANDS:
  deep-diff-forge --self-test
  deep-diff-forge doctor
  deep-diff-forge claude-code-contract
"
    );
}

fn chain_contract() {
    emitln!(
        "\
deep-diff-forge chain-contract v0

GUARANTEES:
  - stdin is read only by --stdin-patch, learn record --stdin, findings verify and
    review (each takes the patch or receipt there), rpc and mcp (their protocol),
    agent hook (the client's event; its seal-rankers helper, the moment its stop
    gives it), agent policy-accept (the typed digest, at a terminal or with
    --yes-from-pipe), and envelope, which hands it to the command it wraps.
  - stdout carries primary records; stderr carries diagnostics and progress.
  - JSON output is one complete document; JSONL output is one event per line.
  - every JSON document names its schema; every JSONL record names its event.
  - a closed stdout pipe (`| head`) exits 0 and the reader keeps what it read;
    any other write failure exits 3 (io). Except: a verdict refusal that is
    pending exits 7 with its reasons in both cases; envelope keeps the wrapped
    command's exit code when its reader closes the pipe; and the review cockpit
    exits 6 when its terminal fails.

SHIPPED MODES (each one command; the shell joins them):
  deep-diff-forge --git-working-tree --json
  deep-diff-forge --stdin-patch --rank --json
  deep-diff-forge --stdin-patch --jsonl
  deep-diff-forge --stdin-patch --layout inline
  deep-diff-forge <old> <new> --json

WITHDRAWN:
  the chain subcommand, its manifests, and the rank, annotate and render
  subcommands. Each served mode is a flag above; agent findings are checked
  with findings verify.
"
    );
}

fn cluster_contract() {
    emitln!(
        "\
deep-diff-forge cluster-contract v0

GUARANTEES:
  - cluster execution preserves patch truth and stable ids across lanes.
  - lanes join in ranked review order, the same order at every parallelism.
  - every run prints its dimensions, parallelism, workers and join policy as a receipt.
  - execution is in-process; no daemon is needed.

SHIPPED MODE:
  deep-diff-forge --stdin-patch --cluster [--parallel serial|auto|N] [--json]
  (the Git selections and <old> <new> take the same flags)

DIMENSIONS RUN:
  patch risk

WITHDRAWN:
  the cluster subcommand, and the semantic, agent, runtime, storage, history and
  presentation lanes.
"
    );
}

fn loom_contract() {
    emitln!(
        "\
deep-diff-forge loom-contract v0

STATUS:
  withdrawn. No loom runner ships and none is planned; `deep-diff-forge loom` is
  refused with exit 2. No command generates plans, fixtures or crate stubs.

STILL BINDING ON ANY CHANGE THAT ADOPTS AN EXEMPLAR'S LESSON:
  - it lands as a reviewed change with its tests; nothing is generated or merged unseen.
  - unsafe code, network access, and destructive file actions are denied by default.
"
    );
}

#[cfg(test)]
mod tests {
    use super::daemon_failure;
    use std::io::ErrorKind;

    /// A connection that got in and then lost its daemon is "no answer" (exit 6, retry), never
    /// "no daemon at", whichever way the platform reports it; only a failed connect is absence.
    #[test]
    fn a_daemon_that_closed_the_connection_is_not_reported_absent() {
        let no_answer = (
            "no answer from the daemon at",
            " (it may be at its connection limit; retry)",
        );
        for kind in [
            ErrorKind::ConnectionReset,
            ErrorKind::BrokenPipe,
            ErrorKind::UnexpectedEof,
            ErrorKind::NotConnected,
            ErrorKind::TimedOut,
        ] {
            assert_eq!(daemon_failure(kind), no_answer, "{kind:?}");
        }
        for kind in [ErrorKind::NotFound, ErrorKind::ConnectionRefused] {
            assert_eq!(daemon_failure(kind), ("no daemon at", ""), "{kind:?}");
        }
        assert_eq!(
            daemon_failure(ErrorKind::PermissionDenied),
            ("cannot use the daemon at", "")
        );
    }
}
