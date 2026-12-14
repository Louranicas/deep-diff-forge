//! Slice A: the machine contract (`envelope`, `schema`, `explain`) from the outside.
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives real processes, the environment and wall-clock time"
)]

use std::io::Write as _;
use std::process::{Command, Stdio};

const PATCH: &str = "--- a/x\n+++ b/x\n@@ -1,1 +1,1 @@\n-old\n+new\n";

fn run(args: &[&str], stdin: &str) -> (i32, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"));
    // The agent hooks and the gate keep a session's state in the user's state directory. A test
    // must never write there: these runs get a home of their own, and no project is named to
    // them. (Found 2026-11-14: `every_documented_option_is_admitted` ran three stop hooks and the
    // gate with the developer's own `HOME` and left `~/.local/state/deep-diff-forge/hooks`.)
    if args.first() == Some(&"agent") {
        let home = std::env::temp_dir().join(format!("ddf-contract-home-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        command
            .env("HOME", &home)
            .env_remove("XDG_STATE_HOME")
            .env_remove("CLAUDE_PROJECT_DIR");
    }
    let mut child = command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A command that exits without reading stdin closes the pipe first; that is not a failure (the
    // exit code is what is checked). Any other write error is.
    if let Err(error) = child.stdin.take().unwrap().write_all(stdin.as_bytes()) {
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe, "{error}");
    }
    let out = child.wait_with_output().unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

fn envelope(args: &[&str], stdin: &str) -> (i32, serde_json::Value) {
    let (code, stdout, stderr) = run(args, stdin);
    let value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout} {stderr}"));
    (code, value)
}

#[test]
fn envelope_wraps_a_json_command_and_passes_stdin_through() {
    let (code, v) = envelope(&["envelope", "--", "--stdin-patch", "--json"], PATCH);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["schema"], "ddf.result.v1");
    assert_eq!(
        (v["outcome"].as_str(), v["ok"].as_bool()),
        (Some("success"), Some(true))
    );
    assert_eq!(v["stdout_format"], "json");
    assert_eq!(v["stdout"]["schema"], "deep-diff-forge.review.v0");
    assert_eq!(v["command"], serde_json::json!(["--stdin-patch", "--json"]));
}

#[test]
fn envelope_keeps_the_commands_exit_code_and_names_it() {
    let (code, v) = envelope(
        &[
            "envelope",
            "--",
            "--stdin-patch",
            "--json",
            "--require-files",
        ],
        "",
    );
    assert_eq!(code, 7, "{v}");
    assert_eq!(
        (v["outcome"].as_str(), v["ok"].as_bool()),
        (Some("input_contract_refused"), Some(false))
    );
    assert_eq!(v["stdout_format"], "empty");
    assert!(
        v["stderr"].as_str().unwrap().contains("refused: 0 files"),
        "{v}"
    );
    let (code, v) = envelope(&["envelope", "--", "no-such-command"], "");
    assert_eq!((code, v["outcome"].as_str()), (2, Some("usage")));
}

#[test]
fn envelope_names_the_council_family() {
    let (code, v) = envelope(&["envelope", "--", "council", "help"], "");
    assert_eq!(code, 0, "{v}");
    assert_eq!(
        (v["family"].as_str(), v["outcome"].as_str()),
        (Some("council"), Some("completed"))
    );
}

#[test]
fn envelope_usage_errors_exit_2_with_nothing_on_stdout() {
    for args in [
        &["envelope"][..],
        &["envelope", "doctor"],
        &["envelope", "--", "envelope", "--", "doctor"],
    ] {
        let (code, stdout, stderr) = run(args, "");
        assert_eq!(code, 2, "{args:?}");
        assert!(
            stdout.is_empty() && stderr.starts_with("error: "),
            "{args:?}: {stderr}"
        );
    }
}

#[test]
fn explain_and_schema_answer_from_the_registry() {
    let (code, stdout, _) = run(&["explain", "4", "--family", "council"], "");
    assert_eq!(code, 0);
    assert!(stdout.starts_with("council 4 (refused): "), "{stdout}");
    let (code, _, _) = run(&["explain", "5"], "");
    assert_eq!(code, 2);
    let (code, stdout, _) = run(&["schema"], "");
    assert_eq!(code, 0);
    let schema: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(schema["properties"]["schema"]["const"], "ddf.result.v1");
}

#[test]
fn schema_signals_and_explain_signal_answer_from_the_vocabulary() {
    let (code, stdout, _) = run(&["schema", "signals"], "");
    assert_eq!(code, 0);
    let doc: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(doc["schema"], "deep-diff-forge.signals.v0");
    // 21 labels, the five integrity labels since the merge with them, and `diff_suppressed`
    assert_eq!(doc["signals"].as_array().unwrap().len(), 27);
    let (code, stdout, _) = run(&["explain", "signal", "diff_suppressed"], "");
    assert_eq!(code, 0);
    assert!(
        stdout.starts_with("diff_suppressed (security, direct, weight 5): "),
        "{stdout}"
    );
    let (code, stdout, _) = run(&["explain", "signal", "test_removed"], "");
    assert_eq!(code, 0);
    assert!(
        stdout.starts_with("test_removed (integrity, direct, weight 3): "),
        "{stdout}"
    );
    let (code, stdout, _) = run(&["explain", "signal", "test_removed", "--json"], "");
    assert_eq!(code, 0);
    let doc: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(doc["schema"], "deep-diff-forge.signal-explain.v0");
    let (code, stdout, stderr) = run(&["explain", "signal", "no_such_signal"], "");
    assert_eq!((code, stdout.as_str()), (2, ""));
    assert!(
        stderr.contains("unknown signal: no_such_signal"),
        "{stderr}"
    );
    // F7.c1: the audience is agent or person, and anything else is a usage error
    let (code, stdout, _) = run(
        &["explain", "signal", "test_removed", "--audience", "agent"],
        "",
    );
    assert_eq!(code, 0);
    assert!(stdout.ends_with("\naudience: agent\n"), "{stdout}");
    let (code, stdout, stderr) = run(
        &["explain", "signal", "test_removed", "--audience", "x"],
        "",
    );
    assert_eq!((code, stdout.as_str()), (2, ""));
    assert_eq!(stderr, "error: --audience takes agent or person\n");
    let (code, _, stderr) = run(&["schema", "other"], "");
    assert_eq!(code, 2);
    assert!(
        stderr.contains("(result|exit-codes|signals|diagnostics)"),
        "{stderr}"
    );
}

/// The two signal tables of `docs/reference/risk-ranking.md` (once the README's "Risk ranking")
/// name every label of the vocabulary, and each row's score is the weight the scorer uses: one
/// source of truth, and the document is held to it.
#[test]
fn risk_ranking_signal_tables_match_the_vocabulary() {
    let readme = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/reference/risk-ranking.md"
    ))
    .unwrap();
    let start = readme.find("| Signal | When | Score |").unwrap();
    let section = &readme[start..];
    let section = &section[..section.find("\nLanguages come from the extension").unwrap()];
    let (code, stdout, _) = run(&["schema", "signals"], "");
    assert_eq!(code, 0);
    let doc: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let weights: std::collections::BTreeMap<&str, u64> = doc["signals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["label"].as_str().unwrap(), s["weight"].as_u64().unwrap()))
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    for row in section.lines().filter(|l| l.starts_with("| `")) {
        let row = row.trim().trim_start_matches("| ").trim_end_matches(" |");
        let first = row.split(" | ").next().unwrap();
        let last = row.rsplit(" | ").next().unwrap();
        let labels: Vec<&str> = first
            .split('`')
            .skip(1)
            .step_by(2)
            .filter(|word| weights.contains_key(word))
            .collect();
        assert!(!labels.is_empty(), "no known label in {first:?}");
        // A row of one signal has one score cell, whatever it says: a signal that adds nothing
        // explains itself there in words.
        let scores: Vec<&str> = if labels.len() == 1 {
            vec![last]
        } else {
            last.split('\u{b7}').map(str::trim).collect()
        };
        assert_eq!(labels.len(), scores.len(), "{row}");
        for (label, score) in labels.iter().zip(&scores) {
            let weight = weights[label];
            if weight == 0 {
                assert!(!score.starts_with('+'), "{label}: {score}");
            } else {
                assert_eq!(*score, format!("+{weight}"), "{label}");
            }
            assert!(seen.insert(*label), "{label} is in two rows");
        }
    }
    let all: std::collections::BTreeSet<&str> = weights.keys().copied().collect();
    assert_eq!(
        seen, all,
        "the tables of docs/reference/risk-ranking.md and the vocabulary differ"
    );
}

/// The exit-code tables of `docs/reference/output-and-exit-codes.md` (once the README's "Exit
/// codes") and the binary's registry name the same codes, and each row begins with the
/// registry's meaning.
#[test]
fn exit_code_tables_match_the_registry() {
    let readme = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/reference/output-and-exit-codes.md"
    ))
    .unwrap();
    let section = &readme[readme.find("## Exit codes").unwrap()..];
    let section = &section[..section.find("\n## ").unwrap()];
    let (code, stdout, _) = run(&["schema", "exit-codes"], "");
    assert_eq!(code, 0);
    let registry: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    for (family, header) in [
        ("engine", "| Code | Meaning | Next |"),
        ("council", "| Council code | Meaning | Next |"),
    ] {
        let table = &section[section.find(header).unwrap_or_else(|| panic!("{header}"))..];
        let rows: Vec<(i64, String, String)> = table
            .lines()
            .skip(2)
            .take_while(|l| l.starts_with("| "))
            .map(|l| {
                let cells: Vec<&str> = l.trim_matches('|').split(" | ").map(str::trim).collect();
                (
                    cells[0].parse().unwrap(),
                    cells[1].to_owned(),
                    cells[2].trim_matches('`').to_owned(),
                )
            })
            .collect();
        let codes: Vec<&serde_json::Value> = registry["codes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["family"] == family)
            .collect();
        assert_eq!(rows.len(), codes.len(), "{family}: {rows:?}");
        for (row, entry) in rows.iter().zip(codes) {
            assert_eq!(row.0, entry["code"].as_i64().unwrap(), "{family}");
            assert!(
                row.1.starts_with(entry["meaning"].as_str().unwrap()),
                "{family} {}: {}",
                row.0,
                row.1
            );
            assert_eq!(
                row.2,
                entry["action"].as_str().unwrap(),
                "{family} {}",
                row.0
            );
            assert!(
                section.contains(&format!("- `{}`: ", row.2)),
                "docs/reference/output-and-exit-codes.md does not explain the action {}",
                row.2
            );
        }
    }
}

/// True when `rest` begins with a decimal literal (optionally after a minus sign).
fn starts_numeric(rest: &str) -> bool {
    rest.trim_start_matches('-')
        .starts_with(|c: char| c.is_ascii_digit())
}

/// The numeric codes a source line hands over directly: `exit(N)` (qualified or not),
/// `ExitCode::from(N)`, a council `Ok((…, N))`, a `code: N` pattern or field, or a `=> N,` match
/// arm in an exit-code function.
fn numeric_exit(line: &str, exit_arms: bool) -> bool {
    let code = line.trim();
    if code.starts_with("//") {
        return false;
    }
    let call = ["exit(", "ExitCode::from(", "code: "]
        .iter()
        .any(|form| code.split(form).skip(1).any(starts_numeric));
    let pair = code.contains("Ok((")
        && code.rsplit(", ").next().is_some_and(|tail| {
            starts_numeric(tail)
                && tail
                    .trim_end_matches([')', ','])
                    .chars()
                    .all(|c| c.is_ascii_digit())
        });
    let arm = exit_arms
        && code
            .rsplit("=> ")
            .next()
            .is_some_and(|tail| code.contains("=> ") && starts_numeric(tail));
    call || pair || arm
}

/// True when the line holds a JSON-RPC reserved error code literal (`-32000` to `-32768`).
fn json_rpc_literal(line: &str) -> bool {
    let code = line.trim();
    !code.starts_with("//")
        && code.split("-32").skip(1).any(|rest| {
            rest.len() >= 3
                && rest.as_bytes()[..3].iter().all(u8::is_ascii_digit)
                && !rest.as_bytes().get(3).is_some_and(u8::is_ascii_digit)
        })
}

/// Every `.rs` file under `crates/*/src`, by path relative to `crates/`: a new file is scanned
/// without being listed (anchor B-02).
fn source_files() -> Vec<(String, String)> {
    let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/.."));
    let mut dirs: Vec<_> = std::fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path().join("src"))
        .filter(|dir| dir.is_dir())
        .collect();
    let mut files = Vec::new();
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let name = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                files.push((name, std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    files.sort();
    files
}

/// The non-test lines of a source file, numbered from 1. Each `#[cfg(test)]` item is skipped to
/// its closing brace (or `;`) wherever it sits; cutting at the first one hid the production code
/// after a mid-file test item.
fn production_lines(text: &str) -> Vec<(usize, &str)> {
    let mut kept = Vec::new();
    let mut lines = text.lines().enumerate();
    while let Some((index, line)) = lines.next() {
        if line.trim() != "#[cfg(test)]" {
            kept.push((index + 1, line));
            continue;
        }
        let (mut opens, mut closes) = (0, 0);
        for (_, inner) in lines.by_ref() {
            opens += inner.matches('{').count();
            closes += inner.matches('}').count();
            if (opens > 0 && opens == closes) || (opens == 0 && inner.trim_end().ends_with(';')) {
                break;
            }
        }
    }
    kept
}

/// Files whose exit-code functions are `match` tables, so a numeric `=> N` arm is a code.
const EXIT_ARM_FILES: &[&str] = &["deep-diff-forge-cli/src/git_input.rs"];

/// Where a JSON-RPC error code may be written as a number: its named constant, in the daemon's
/// protocol module or (for MCP's own codes) the MCP server.
const JSON_RPC_CODE_HOMES: &[&str] = &[
    "deep-diff-forge-daemon/src/protocol.rs",
    "deep-diff-forge-cli/src/mcp.rs",
];

/// Every production line in every `crates/*/src` file, with its file and line number.
fn production_sites() -> Vec<(String, usize, String)> {
    source_files()
        .into_iter()
        .flat_map(|(file, text)| {
            production_lines(&text)
                .into_iter()
                .map(|(number, line)| (file.clone(), number, line.to_owned()))
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn the_scans_see_every_file_and_the_code_after_a_mid_file_test_item() {
    let files = source_files();
    let named = |file: &str| {
        let text = &files.iter().find(|(name, _)| name == file).unwrap().1;
        production_lines(text)
            .into_iter()
            .map(|(_, line)| line.to_owned())
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(
        files
            .iter()
            .any(|(name, _)| name == "deep-diff-forge-sdk/src/lib.rs")
    );
    assert!(
        files
            .iter()
            .any(|(name, _)| name == "deep-diff-forge-cli/src/mcp.rs")
    );
    let serve = named("deep-diff-forge-daemon/src/serve.rs");
    // `handle_connection` follows the test-only `test_hooks` module; `release` is inside it.
    assert!(serve.contains("pub fn handle_connection(") && !serve.contains("fn release("));
    let core = named("deep-diff-forge-core/src/lib.rs");
    assert!(core.contains("pub struct PatchTwin") && !core.contains("mod file_status_tests"));
    let lines =
        production_lines("a\n#[cfg(test)]\nuse x;\nb\n#[cfg(test)]\nmod t {\n    {}\n}\nc\n");
    assert_eq!(lines, [(1, "a"), (4, "b"), (9, "c")]);
}

/// Every exit site uses the registry's constants (`deep_diff_forge_core::exit`): a numeric literal
/// would be a code the registry does not own (council sa1).
#[test]
fn exit_sites_use_registry_constants() {
    assert!(numeric_exit("        std::process::exit(4);", false));
    assert!(numeric_exit("        exit(4);", false));
    assert!(numeric_exit("    ExitCode::from(4)", false));
    assert!(numeric_exit(
        "        Self::Rpc { code: 4, .. } => 4,",
        false
    ));
    assert!(numeric_exit("    Ok((HELP.into(), 0)),", false));
    assert!(numeric_exit(
        "        GitAcquireError::Spawn { .. } => 3,",
        true
    ));
    assert!(!numeric_exit(
        "        std::process::exit(exit::IO);",
        false
    ));
    assert!(!numeric_exit("    ExitCode::from(exit::IO)", false));
    for (file, number, line) in production_sites() {
        let exit_arms = EXIT_ARM_FILES.contains(&file.as_str());
        assert!(!numeric_exit(&line, exit_arms), "{file}:{number}: {line}");
    }
}

/// JSON-RPC error codes are named: a literal is allowed only as the constant's own definition in
/// its home module (anchor B-02; before, the MCP server wrote `-32600` six times).
#[test]
fn json_rpc_codes_are_named_constants() {
    assert!(json_rpc_literal("        error(id, -32600, \"bad\", None)"));
    assert!(json_rpc_literal("pub const PARSE_ERROR: i64 = -32700;"));
    assert!(!json_rpc_literal(
        "        error(id, INVALID_REQUEST, \"bad\", None)"
    ));
    assert!(!json_rpc_literal("    let n = -321;"));
    assert!(!json_rpc_literal("    let n = -32_1000;"));
    assert!(!json_rpc_literal("    let n = -320000;"));
    for (file, number, line) in production_sites() {
        let item = line.trim_start();
        let definition = JSON_RPC_CODE_HOMES.contains(&file.as_str())
            && (item.starts_with("const ") || item.starts_with("pub const "));
        assert!(
            !json_rpc_literal(&line) || definition,
            "{file}:{number}: {line}"
        );
    }
}

/// Every `.rs` file under the workspace's crates, tests and benches included, by path relative
/// to `crates/`.
fn every_rust_file() -> Vec<(String, String)> {
    let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/.."));
    let mut dirs = vec![root.to_path_buf()];
    let mut files = Vec::new();
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let name = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                files.push((name, std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    files.sort();
    files
}

/// The lines of `text` that reach the temp dir by name: any `temp_dir`, so neither
/// `std::env::temp_dir()`, an imported `temp_dir` nor a local helper of that name slips by.
fn temp_dir_lines(text: &str) -> Vec<(usize, &str)> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| line.contains("temp_dir"))
        .map(|(index, line)| (index + 1, line))
        .collect()
}

/// DDF-TEST-TMPLEAK-001: a test's files live in a `deep_diff_forge_testkit::Scratch`, which
/// removes them when it drops, pass or panic. Before, about 100 sites built
/// `temp_dir()/ddf-<name>-<pid>` by hand, and one full test run left 51 entries behind.
/// `clippy.toml` disallows `std::env::temp_dir`, but integration tests opt out of
/// `disallowed_methods` file by file, so only a scan of every file can hold the line.
#[test]
fn only_the_testkit_names_the_temp_dir() {
    const DOOR: &str = "deep-diff-forge-testkit/src/lib.rs";
    const THIS: &str = "deep-diff-forge-cli/tests/contract.rs";
    assert_eq!(
        temp_dir_lines("a\nlet d = std::env::temp_dir();\nuse std::env::temp_dir;\nb\n"),
        [
            (2, "let d = std::env::temp_dir();"),
            (3, "use std::env::temp_dir;")
        ]
    );
    let files = every_rust_file();
    assert!(
        files
            .iter()
            .any(|(name, _)| name == "deep-diff-forge-cli/tests/contract.rs"),
        "the scan must see integration tests"
    );
    let offenders: Vec<String> = files
        .iter()
        .filter(|(name, _)| name != DOOR && name != THIS)
        .flat_map(|(name, text)| {
            temp_dir_lines(text)
                .into_iter()
                .map(move |(number, line)| format!("{name}:{number}: {}", line.trim()))
        })
        .collect();
    assert!(
        offenders.is_empty(),
        "use deep_diff_forge_testkit::Scratch, not the temp dir by hand:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn envelope_keeps_the_commands_code_when_its_reader_closes() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args([
            "envelope",
            "--",
            "--stdin-patch",
            "--json",
            "--require-files",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    drop(child.stdout.take()); // the reader goes away before the envelope writes
    drop(child.stdin.take());
    assert_eq!(child.wait().unwrap().code(), Some(7));
}

/// Anchor A-01: a misspelt or invented option is refused with exit 2 and an empty stdout, so a
/// gate typo cannot silently drop the guard it names. Before this, `--require-file` on an empty
/// input exited 0.
#[test]
fn unknown_options_are_refused_not_ignored() {
    for args in [
        &["--stdin-patch", "--require-file"][..],
        &["--stdin-patch", "--requre-files"],
        &["--stdin-patch", "--jsno"],
        &["--stdin-patch", "--json=true"],
        &["--stdin-patch", "--layout"],
        &["--git-staged", "--rpo", "."],
        &["doctor", "--json"],
        &["--version", "extra"],
        &["schema", "result", "extra"],
        &["deploy", "status", "--jsn"],
        &["learn", "status", "--jsonn"],
        &["daemon", "path", "--sockett", "x"],
        &["semantic", "a.rs", "b.rs"],
        &["structural", "a.rs", "b.rs", "--jsn"],
        &["highlight", "a.rs", "--colour"],
        &["review", "--prob"],
    ] {
        let (code, stdout, stderr) = run(args, "");
        assert_eq!(code, 2, "{args:?}: {stderr}");
        assert!(stdout.is_empty(), "{args:?} wrote stdout");
        assert!(stderr.starts_with("error: "), "{args:?}: {stderr}");
    }
    let (_, _, stderr) = run(&["--stdin-patch", "--require-file"], "");
    assert!(
        stderr.contains("unknown option: --require-file\n"),
        "{stderr}"
    );
}

/// The legitimate side of A-01: every option `--help` documents is admitted by a real invocation,
/// and a newly documented option needs a row here.
#[test]
fn every_documented_option_is_admitted() {
    let dir = std::env::temp_dir().join(format!("ddf-a01-{}", std::process::id()));
    let (source, findings) = (
        scratch(&dir, "a.rs", "fn a() {}\n"),
        scratch(&dir, "f.jsonl", ""),
    );
    let socket = dir.join("s.sock");
    let (address, cursor) = view_handles();
    let mut rows = patch_option_rows(&address, &cursor, &findings);
    rows.extend(command_option_rows(&source, socket.to_str().unwrap()));
    // F7.c1: the audience of `explain signal`
    rows.push((
        "--audience",
        vec!["explain", "signal", "new_file", "--audience", "agent"],
    ));
    admits_every_documented_option(&rows);
    let _ = std::fs::remove_dir_all(&dir);
}

/// One admitted invocation for each option of the patch-reading commands.
#[expect(
    clippy::too_many_lines,
    reason = "one row an option, in the order of the help"
)]
fn patch_option_rows<'a>(
    address: &'a str,
    cursor: &'a str,
    findings: &'a str,
) -> Vec<(&'static str, Vec<&'a str>)> {
    let repo = env!("CARGO_MANIFEST_DIR");
    vec![
        ("--json", vec!["--stdin-patch", "--json"]),
        ("--outline", vec!["--stdin-patch", "--outline"]),
        ("--hunks", vec!["--stdin-patch", "--hunks"]),
        (
            "--address",
            vec!["--stdin-patch", "--hunks", "--address", address],
        ),
        ("--path", vec!["--stdin-patch", "--hunks", "--path", "x"]),
        (
            "--max-bytes",
            vec!["--stdin-patch", "--outline", "--max-bytes", "4096"],
        ),
        (
            "--cursor",
            vec!["--stdin-patch", "--outline", "--cursor", cursor],
        ),
        ("--allow-empty", vec!["--stdin-patch", "--allow-empty"]),
        ("--allow-repo", vec!["rpc", "--allow-repo", repo]),
        ("--client", vec!["agent", "setup", "--client", "codex"]),
        (
            "--hooks",
            vec!["agent", "setup", "--client", "claude", "--hooks"],
        ),
        ("--gate", vec!["agent", "doctor", "--gate"]),
        // F3: `agent check` prints its document, with the reason when it cannot judge
        ("--session", vec!["agent", "check", "--session", "x"]),
        ("--base", vec!["agent", "check", "--base", "refs/no/such"]),
        ("--range", vec!["agent", "check", "--range", "HEAD..HEAD"]),
        ("--require-pass", vec!["agent", "check", "--require-pass"]),
        ("--commit", vec!["agent", "policy-accept", "--commit", "x"]),
        (
            "--yes-from-pipe",
            vec!["agent", "policy-accept", "--commit", "x", "--yes-from-pipe"],
        ),
        (
            "--judge",
            vec![
                "agent", "hook", "stop", "--client", "claude", "--judge", "x",
            ],
        ),
        (
            "--policy",
            vec![
                "agent", "hook", "stop", "--client", "claude", "--policy", "x",
            ],
        ),
        (
            "--ranker-dir",
            vec![
                "agent",
                "hook",
                "stop",
                "--client",
                "claude",
                "--ranker-dir",
                "x",
            ],
        ),
        (
            "--fail-on",
            vec!["--stdin-patch", "--rank", "--fail-on", "security,shape"],
        ),
        (
            "--accept-unread",
            vec![
                "--stdin-patch",
                "--rank",
                "--fail-on",
                "security",
                "--accept-unread",
                "binary",
            ],
        ),
        ("--jsonl", vec!["--stdin-patch", "--jsonl"]),
        ("--rank", vec!["--stdin-patch", "--rank"]),
        ("--diagnostics", vec!["--stdin-patch", "--diagnostics"]),
        ("--cluster", vec!["--stdin-patch", "--cluster"]),
        (
            "--parallel",
            vec!["--stdin-patch", "--cluster", "--parallel", "2"],
        ),
        (
            "--layout",
            vec!["--stdin-patch", "--layout", "side-by-side"],
        ),
        ("--require-files", vec!["--stdin-patch", "--require-files"]),
        (
            "--findings",
            vec!["findings", "verify", "--findings", findings],
        ),
        (
            "--require-all",
            vec![
                "findings",
                "verify",
                "--findings",
                findings,
                "--require-all",
            ],
        ),
        (
            "--require-findings",
            vec![
                "findings",
                "verify",
                "--findings",
                findings,
                "--require-findings",
            ],
        ),
        ("--require-hunks", vec!["--stdin-patch", "--require-hunks"]),
        ("--stdin-patch", vec!["--stdin-patch"]),
    ]
}

/// One admitted invocation for each option of the other commands.
#[expect(
    clippy::too_many_lines,
    reason = "one row for each option `--help` documents"
)]
fn command_option_rows<'a>(source: &'a str, socket: &'a str) -> Vec<(&'static str, Vec<&'a str>)> {
    let repo = env!("CARGO_MANIFEST_DIR");
    vec![
        (
            "--git-working-tree",
            vec!["--git-working-tree", "--repo", repo, "--acquisition-json"],
        ),
        (
            "--include-untracked",
            vec![
                "--git-working-tree",
                "--include-untracked",
                "--repo",
                repo,
                "--rank",
            ],
        ),
        (
            "--git-staged",
            vec!["--git-staged", "--repo", repo, "--rank"],
        ),
        (
            "--git-range",
            vec!["--git-range", "HEAD..HEAD", "--repo", repo, "--rank"],
        ),
        ("--repo", vec!["--git-staged", "--repo", repo]),
        (
            "--acquisition-json",
            vec!["--git-staged", "--repo", repo, "--acquisition-json"],
        ),
        ("--socket", vec!["daemon", "path", "--socket", socket]),
        (
            "--foreground",
            // `start` alone takes it; an unbindable socket ends the start at once (exit 6).
            vec![
                "daemon",
                "start",
                "--foreground",
                "--socket",
                "/dev/null/d.sock",
            ],
        ),
        (
            "--log-format",
            vec![
                "daemon",
                "start",
                "--log-format",
                "json",
                "--socket",
                "/dev/null/d.sock",
            ],
        ),
        (
            "--format",
            // `metrics` alone takes it; no daemon answers here (exit 6).
            vec![
                "daemon",
                "metrics",
                "--format",
                "prometheus",
                "--socket",
                socket,
            ],
        ),
        (
            "--out",
            vec![
                "daemon",
                "metrics",
                "--format",
                "prometheus",
                "--out",
                "/dev/null/ddf.prom",
                "--socket",
                socket,
            ],
        ),
        ("--stdin", vec!["learn", "record", "--stdin"]),
        (
            "--quick",
            vec!["bench", "--quick", "--workload", "structural_rust"],
        ),
        (
            "--workload",
            vec!["bench", "--quick", "--workload", "findings_verify"],
        ),
        ("--corpus", vec!["eval", "--corpus", "/nonexistent"]),
        ("--family", vec!["explain", "7", "--family", "engine"]),
        (
            "--allow-unaudited-git-minor",
            vec!["--allow-unaudited-git-minor", "2.57", source, source],
        ),
        ("--color", vec!["highlight", source, "--color"]),
        ("--no-color", vec!["highlight", source, "--no-color"]),
        ("--probe", vec!["review", "--probe"]),
        ("--side", vec!["review", "--probe", "--side"]),
        ("--palette", vec!["review", "--probe", "--palette"]),
        ("--cmd", vec!["review", "--probe", "--cmd", "rank"]),
        ("--cols", vec!["review", "--probe", "--cols", "80"]),
        ("--rows", vec!["review", "--probe", "--rows", "20"]),
        ("--help", vec!["--help"]),
        ("--version", vec!["--version"]),
        ("--self-test", vec!["--self-test"]),
    ]
}

/// A file `name` holding `text` in `dir` (created as needed), by path.
fn scratch(dir: &std::path::Path, name: &str, text: &str) -> String {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path.to_str().unwrap().to_owned()
}

/// `rows` names exactly the options `--help` documents, and each invocation is admitted.
fn admits_every_documented_option(rows: &[(&str, Vec<&str>)]) {
    let (_, help, _) = run(&["--help"], "");
    let (current, _) = help.split_once("WITHDRAWN").unwrap();
    let mut documented: Vec<&str> = current
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .filter(|word| word.starts_with("--") && word.len() > 2)
        .collect();
    documented.sort_unstable();
    documented.dedup();
    let mut covered: Vec<&str> = rows.iter().map(|(option, _)| *option).collect();
    covered.sort_unstable();
    assert_eq!(
        documented, covered,
        "each option in --help needs a row here"
    );
    for (option, args) in rows {
        let (code, _, stderr) = run(args, PATCH);
        assert_ne!(code, 2, "{option} via {args:?} was refused: {stderr}");
    }
}

/// PATCH's one hunk address, and a first-page outline cursor for it, as this engine mints it
/// (the patch, the selection and the engine's listing, then the item and hunk to resume at): a
/// cursor of PATCH in the form of 0.11.1 is refused as another engine's (register KI-277).
fn view_handles() -> (String, String) {
    let (_, outline, _) = run(&["--stdin-patch", "--outline"], PATCH);
    let outline: serde_json::Value = serde_json::from_str(&outline).unwrap();
    let address = outline["files"][0]["hunks"][0]["address"]
        .as_str()
        .unwrap()
        .to_owned();
    let review = deep_diff_forge_patch::SealedReview::new(
        PATCH.as_bytes(),
        deep_diff_forge_patch::InputGuards {
            files: false,
            hunks: false,
        },
        "0.0.0-test",
    )
    .unwrap();
    let cursor = deep_diff_forge_daemon::views::outline_cursor(&review, 0, 0);
    (address, cursor)
}

/// Anchor E-02: help listed `--git`, `review` and `daemon start` as future modes after they
/// shipped, and then `<old> <new>`, `chain`, `cluster` and `loom` as "not yet implemented" with no
/// owner. Help now lists no planned mode; each withdrawn one is refused with exit 2 and names what
/// serves instead, so none reads as a path pair or an unknown word.
#[test]
fn help_lists_no_planned_mode_and_each_withdrawn_one_is_refused() {
    let (_, help, _) = run(&["--help"], "");
    assert!(!help.contains("NOT YET IMPLEMENTED"), "{help}");
    let (_, withdrawn) = help.split_once("WITHDRAWN").unwrap();
    let entries: Vec<(&str, &str)> = withdrawn
        .lines()
        .filter_map(|line| line.trim().strip_prefix("deep-diff-forge "))
        .map(|mode| mode.split_once(": ").unwrap())
        .collect();
    let names: Vec<&str> = entries.iter().map(|(name, _)| *name).collect();
    assert_eq!(names, ["chain", "cluster", "loom"], "{withdrawn}");
    for (name, instead) in entries {
        // A second word would otherwise make it a direct comparison of two paths.
        for args in [vec![name], vec![name, "other"]] {
            let (code, stdout, stderr) = run(&args, "");
            assert_eq!(code, 2, "{args:?} was not refused: {stderr}");
            assert_eq!(stdout, "", "{args:?}");
            // Exactly its own replacement, the one help lists.
            assert_eq!(
                stderr,
                format!("error: `{name}` was withdrawn; {instead}\n"),
                "{args:?}"
            );
        }
    }
}

/// `claude-code-contract` states what ships. Until 0.11.2 it promised "future JSON/JSONL modes"
/// with "stable file, hunk, span, and annotation ids" (JSON had long shipped; there are no span
/// or annotation ids) and a `--human` that was never planned (audit contracts RC-03). Each of
/// its first and last guarantees is checked here against the binary: every contract command
/// refuses an argument with exit 2 and prints the same text twice; every hunk of a review
/// document carries a 64-hex `address` and `body_sha256`, and the same input gives the same bytes.
#[test]
fn claude_code_contract_states_what_ships() {
    let (code, stdout, _) = run(&["claude-code-contract"], "");
    assert_eq!(code, 0);
    assert!(
        stdout.contains(
            "  - a contract command takes no arguments and prints the same fixed text on stdout.\n"
        ),
        "{stdout}"
    );
    assert!(
        stdout.contains(
            "  - the review document (--json, review.v0) gives each hunk an `address` (SHA-256\n    over its path, ranges and body) and a `body_sha256`; the same input gives\n    byte-identical output.\n"
        ),
        "{stdout}"
    );
    for stale in ["future", "--human", "span", "annotation ids"] {
        assert!(!stdout.contains(stale), "{stale}: {stdout}");
    }
    for command in [
        "claude-code-contract",
        "chain-contract",
        "cluster-contract",
        "loom-contract",
    ] {
        let (first, text, _) = run(&[command], "");
        let (second, again, _) = run(&[command], "");
        assert_eq!((first, second), (0, 0), "{command}");
        assert_eq!(text, again, "{command}");
        let (refused, out, _) = run(&[command, "x"], "");
        assert_eq!((refused, out.as_str()), (2, ""), "{command} x");
    }
    let patch = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,2 +1,2 @@\n-a\n+b\n c\n@@ -10,2 +10,2 @@\n x\n-y\n+z\ndiff --git a/g b/g\n--- a/g\n+++ b/g\n@@ -1 +1 @@\n-p\n+q\n";
    let (code, document, err) = run(&["--stdin-patch", "--json"], patch);
    assert_eq!(code, 0, "{err}");
    let (_, again, _) = run(&["--stdin-patch", "--json"], patch);
    assert_eq!(document, again);
    let review: serde_json::Value = serde_json::from_str(&document).unwrap();
    assert_eq!(review["schema"], "deep-diff-forge.review.v0");
    let hex = |v: &serde_json::Value| {
        v.as_str()
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    let mut hunks = 0;
    for file in review["files"].as_array().unwrap() {
        for hunk in file["hunks"].as_array().unwrap() {
            assert!(hex(&hunk["address"]) && hex(&hunk["body_sha256"]), "{hunk}");
            hunks += 1;
        }
    }
    assert_eq!(hunks, 3, "{review}");
}

/// `loom-contract` records the withdrawal instead of promising phases nobody owns.
#[test]
fn loom_contract_records_the_withdrawal() {
    let (code, stdout, _) = run(&["loom-contract"], "");
    assert_eq!(code, 0);
    assert!(
        stdout.starts_with("deep-diff-forge loom-contract v0\n"),
        "{stdout}"
    );
    assert!(
        stdout.contains("withdrawn. No loom runner ships and none is planned;"),
        "{stdout}"
    );
    assert!(!stdout.contains("PLANNED"), "{stdout}");
}

/// Bug hunt 2026-11-01: a `--help` or `-h` after envelope's `--` belongs to the wrapped command.
/// Before, envelope printed its own help as plain text with exit 0 and ran nothing.
#[test]
fn envelope_wraps_the_wrapped_command_s_help() {
    let (code, v) = envelope(&["envelope", "--", "--stdin-patch", "--help"], "");
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["schema"], "ddf.result.v1");
    assert_eq!(v["command"], serde_json::json!(["--stdin-patch", "--help"]));
    assert!(
        v["stdout"]
            .as_str()
            .unwrap()
            .starts_with("Review a unified or Git patch read from stdin."),
        "{v}"
    );
    let (code, v) = envelope(&["envelope", "--", "council", "-h"], "");
    assert_eq!(code, 0, "{v}");
    assert_eq!(
        (v["family"].as_str(), v["outcome"].as_str()),
        (Some("council"), Some("completed"))
    );
}

/// Bug hunt 2026-11-01: a wrapped command ended by signal N makes envelope exit 128 + N, the
/// status a shell reports for it. Before, it exited 1, a code the registry does not list.
#[cfg(target_os = "linux")]
#[test]
fn envelope_exits_128_plus_the_signal_that_ended_the_command() {
    let mut envelope = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args(["envelope", "--", "mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // `mcp` serves until stdin closes; the open pipe keeps it alive until it is killed.
    let children = format!("/proc/{0}/task/{0}/children", envelope.id());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let child = loop {
        let listed = std::fs::read_to_string(&children).unwrap_or_default();
        if let Some(pid) = listed.split_whitespace().next() {
            break pid.to_owned();
        }
        assert!(std::time::Instant::now() < deadline, "no child appeared");
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let killed = Command::new("kill")
        .args(["-TERM", &child])
        .status()
        .unwrap();
    assert!(killed.success());
    let stdin = envelope.stdin.take();
    let out = envelope.wait_with_output().unwrap();
    drop(stdin);
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        (v["outcome"].as_str(), v["signal"].as_i64()),
        (Some("signal"), Some(15)),
        "{v}"
    );
    assert_eq!(out.status.code(), Some(128 + 15));
}

/// The front page stays short and the documents it hands over stay linked (the landing tidy of
/// 2026-11-18): `README.md` is under 400 lines and links both indexes; every relative link, inline
/// or reference-style, in `README.md`, `CHANGELOG.md`, `docs/release-notes/*.md` and
/// `docs/reference/*.md` stays inside the repository, names a file that exists and, with a
/// fragment, a heading of that file; every document in the two directories but their
/// `README.md` indexes is linked from `README.md`, `CHANGELOG.md` or an index; and the version
/// headings of the changelog and the files of `docs/release-notes/` but its index correspond
/// both ways, each file non-empty and beginning with a line that names its version as a whole
/// word. It does not check external URLs, or whether a host renders an anchor differently from
/// the rule of `headings`; and it takes a link inside an HTML comment, or a reference definition
/// nothing uses, for a link. Four consequences, observed in its review (2026-11-22) and kept:
/// `docs/release-notes/` holds release notes only, since any other Markdown file there fails as a
/// version with no changelog heading; a first line that joins punctuation to the version
/// (`v0.9.0`, `(0.9.0)`, `0.9.0,`) fails, because the version must be a whole word; an index is
/// recognised only by the exact name `README.md`; and a protocol-relative target (`//host/x`) has
/// no scheme, so it is read as a path under the root and fails as naming no file.
#[test]
fn the_front_page_stays_short_and_its_documents_stay_linked() {
    use std::path::{Path, PathBuf};
    // Fragments no heading defines: `#top` is the top of any page.
    const NO_HEADING: [&str; 1] = ["top"];
    let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .canonicalize()
        .unwrap();
    let readme = std::fs::read_to_string(root.join("README.md")).unwrap();
    let lines = readme.lines().count();
    assert!(lines < 400, "README.md has {lines} lines");
    let mut files = vec![root.join("README.md"), root.join("CHANGELOG.md")];
    for dir in ["docs/release-notes", "docs/reference"] {
        let mut listed: Vec<PathBuf> = std::fs::read_dir(root.join(dir))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
            .collect();
        listed.sort();
        assert!(!listed.is_empty(), "{dir} has no documents");
        files.extend(listed);
    }
    let mut anchors = std::collections::BTreeMap::new();
    let mut from_readme = std::collections::BTreeSet::new();
    let mut from_front = std::collections::BTreeSet::new();
    let front = [
        "README.md",
        "CHANGELOG.md",
        "docs/reference/README.md",
        "docs/release-notes/README.md",
    ]
    .map(|path| root.join(path));
    let mut checked = 0;
    for file in &files {
        let text = std::fs::read_to_string(file).unwrap();
        let mut fence = false;
        for (n, line) in text.lines().enumerate() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                fence = !fence;
                continue;
            }
            if fence {
                continue;
            }
            for target in relative_links(line) {
                let at = format!("{}:{}: {target}", file.display(), n + 1);
                let (path, fragment) = target.split_once('#').unwrap_or((target, ""));
                let resolved = if path.is_empty() {
                    file.clone()
                } else {
                    let dir = file.parent().unwrap();
                    inside(&root, dir, path).unwrap_or_else(|| panic!("{at} leaves the repository"))
                };
                checked += 1;
                assert!(resolved.exists(), "{at} names no file");
                if *file == root.join("README.md") {
                    from_readme.insert(resolved.clone());
                }
                if front.contains(file) {
                    from_front.insert(resolved.clone());
                }
                let markdown = resolved.extension().is_some_and(|ext| ext == "md");
                if fragment.is_empty() || !markdown || NO_HEADING.contains(&fragment) {
                    continue;
                }
                let known = anchors
                    .entry(resolved.clone())
                    .or_insert_with(|| headings(&std::fs::read_to_string(&resolved).unwrap()));
                assert!(known.contains(fragment), "{at}: no heading {fragment}");
            }
        }
    }
    assert!(checked > 100, "only {checked} relative links were found");
    for index in ["docs/reference/README.md", "docs/release-notes/README.md"] {
        assert!(
            from_readme.contains(&root.join(index)),
            "README.md does not link {index}"
        );
    }
    for file in files.iter().skip(2).filter(|file| !front.contains(file)) {
        assert!(
            from_front.contains(file),
            "{} is linked from no index",
            file.display()
        );
    }
    release_notes_match_the_changelog(&root);
}

/// The version headings of `CHANGELOG.md` and the Markdown files of `docs/release-notes/` but its
/// `README.md` correspond both ways; each such file is non-empty and its first line names its
/// version as a whole word (`10.9.0` does not name `0.9.0`).
fn release_notes_match_the_changelog(root: &std::path::Path) {
    let changelog = std::fs::read_to_string(root.join("CHANGELOG.md")).unwrap();
    let versions: Vec<&str> = changelog
        .lines()
        .filter_map(|line| line.strip_prefix("## [")?.split(']').next())
        .filter(|version| *version != "Unreleased")
        .collect();
    assert!(!versions.is_empty(), "the changelog names no version");
    for version in &versions {
        let notes = root.join(format!("docs/release-notes/{version}.md"));
        assert!(
            notes.is_file(),
            "{version} has no file in docs/release-notes/"
        );
    }
    for entry in std::fs::read_dir(root.join("docs/release-notes")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let Some(version) = name.strip_suffix(".md").filter(|stem| *stem != "README") else {
            continue;
        };
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.trim().is_empty(), "{name} is empty");
        let first = text.lines().next().unwrap_or("");
        assert!(
            first.split_whitespace().any(|word| word == version),
            "{name} begins {first:?}"
        );
        assert!(
            versions.contains(&version),
            "{name} has no heading in the changelog"
        );
    }
}

/// The path a link names from `dir`, resolved by its components under `root`, a leading `/`
/// meaning `root` as it does on the hosts; `None` when it climbs out of `root`.
fn inside(root: &std::path::Path, dir: &std::path::Path, path: &str) -> Option<std::path::PathBuf> {
    use std::path::{Component, Path};
    let mut parts: Vec<_> = dir.strip_prefix(root).ok()?.components().collect();
    for part in Path::new(path).components() {
        match part {
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::Normal(_) => parts.push(part),
            Component::RootDir => parts.clear(),
            _ => {}
        }
    }
    Some(
        parts
            .iter()
            .fold(root.to_path_buf(), |path, part| path.join(part)),
    )
}

/// The anchors of a Markdown text: each heading by the slug rule GitHub and GitLab use (lower
/// case; letters, digits, `-` and `_` kept, a space made `-`, the rest dropped; a repeated slug
/// gains `-1`, `-2`, ...), and each `<a id="...">` or `<a name="...">`. The rule was checked
/// against GitLab's rendering on 2026-11-18: `Reconciled score: 86 / 100` is
/// `reconciled-score-86--100`, both hyphens kept.
fn headings(text: &str) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    let mut fence = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fence = !fence;
            continue;
        }
        let level = line.chars().take_while(|&c| c == '#').count();
        if !fence && (1..=6).contains(&level) && line[level..].starts_with(' ') {
            let slug: String = line[level..]
                .trim()
                .to_lowercase()
                .chars()
                .filter(|&c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
                .map(|c| if c == ' ' { '-' } else { c })
                .collect();
            let mut unique = slug.clone();
            for n in 1.. {
                if !out.contains(&unique) {
                    break;
                }
                unique = format!("{slug}-{n}");
            }
            out.insert(unique);
        }
        for attribute in ["<a id=\"", "<a name=\""] {
            for part in line.split(attribute).skip(1) {
                out.insert(part.split('"').next().unwrap().to_owned());
            }
        }
    }
    out
}

/// The relative link targets of one line of Markdown, outside inline code: `](target)`,
/// `src="target"`, `href="target"` and a reference definition `[label]: target`, each without
/// a scheme.
fn relative_links(line: &str) -> Vec<&str> {
    let mut found = Vec::new();
    if let Some((_, target)) = line
        .trim_start()
        .strip_prefix('[')
        .and_then(|rest| rest.split_once("]: "))
    {
        found.push(target.split_whitespace().next().unwrap_or(""));
    }
    for part in line.split('`').step_by(2) {
        for (open, close) in [("](", ')'), ("src=\"", '"'), ("href=\"", '"')] {
            let mut rest = part;
            while let Some(at) = rest.find(open) {
                rest = &rest[at + open.len()..];
                let end = rest.find(close).unwrap_or(rest.len());
                found.push(rest[..end].split_whitespace().next().unwrap_or(""));
                rest = &rest[end..];
            }
        }
    }
    found.retain(|target| {
        let scheme = target.split_once(':').is_some_and(|(scheme, _)| {
            !scheme.is_empty()
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
        });
        !target.is_empty() && !scheme
    });
    found
}

/// No tracked file holds a link in the `obsidian` URI scheme (the scheme name followed by
/// `://`), the scheme that opens the owner's private Obsidian vault, which no reader of the
/// repository can follow (S3.17b.a, N72). Every file `git ls-files` lists is read as bytes from
/// the working tree, so an edited tracked file is read as edited; an untracked file is not read,
/// and a symbolic link is read as its target's name. Any line holding the scheme fails the test,
/// named by file and line. The test says nothing about absolute paths of the owner's machine.
/// Where the crate is not in its Git checkout (an unpacked or vendored crate: no `.git` beside
/// `crates/deep-diff-forge-cli` two directories up), or no `git` program exists, there is no list
/// of tracked files: the test says so on stderr and passes. In the checkout it fails unless
/// `git ls-files` succeeds and lists this test's own file, so it cannot pass on an empty list.
#[test]
fn no_tracked_file_links_the_private_vault() {
    // Assembled from two parts, so that this file does not hold what it forbids.
    let scheme = ["obsid", "ian://"].concat();
    let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    let own = "crates/deep-diff-forge-cli/tests/contract.rs";
    if !root.join(".git").exists() || !root.join(own).is_file() {
        eprintln!(
            "{} is not this crate's Git checkout: no tracked files to read",
            root.display()
        );
        return;
    }
    let listing = match Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "-z"])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::null())
        .output()
    {
        Ok(output) => output,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("no git program: no tracked files to read");
            return;
        }
        Err(error) => panic!("git ls-files: {error}"),
    };
    assert!(
        listing.status.success(),
        "git ls-files: {}",
        String::from_utf8_lossy(&listing.stderr)
    );
    let names: Vec<String> = listing
        .stdout
        .split(|&byte| byte == 0)
        .filter(|name| !name.is_empty())
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect();
    assert!(
        names.iter().any(|name| name == own),
        "git ls-files lists {} files but not {own}",
        names.len()
    );
    let mut found = Vec::new();
    for name in &names {
        let path = root.join(name);
        let bytes = match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => std::fs::read_link(&path)
                .unwrap()
                .into_os_string()
                .into_encoded_bytes(),
            Ok(meta) if meta.is_file() => std::fs::read(&path).unwrap(),
            // Deleted in the working tree, or a submodule's directory.
            _ => continue,
        };
        for (n, line) in bytes.split(|&byte| byte == b'\n').enumerate() {
            if line
                .windows(scheme.len())
                .any(|window| window == scheme.as_bytes())
            {
                found.push(format!("{name}:{}", n + 1));
            }
        }
    }
    assert!(
        found.is_empty(),
        "lines of tracked files that link the private vault ({scheme}): {}: {}{}",
        found.len(),
        found
            .iter()
            .take(40)
            .cloned()
            .collect::<Vec<_>>()
            .join(", "),
        if found.len() > 40 { ", ..." } else { "" }
    );
}

/// Run the binary with `stdin` written to it and the given stdout and stderr; its exit code.
fn exit_with(args: &[&str], stdin: &[u8], stdout: Stdio, stderr: Stdio) -> i32 {
    let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(stdout)
        .stderr(stderr)
        .spawn()
        .unwrap();
    // A command that exits before reading all of stdin closes the pipe first; not a failure.
    let _ = child.stdin.take().unwrap().write_all(stdin);
    child.wait().unwrap().code().unwrap_or(-1)
}

/// S3.17a.g: a diagnostic that cannot be written does not change the exit code. std's
/// `eprintln!` panicked on a failed stderr write, and the panic exited 101: `no-such-command
/// 2>/dev/full` exited 101, not 2.
#[test]
fn an_unwritable_error_stream_keeps_the_exit_code() {
    let full = || std::fs::OpenOptions::new().write(true).open("/dev/full");
    if full().is_err() {
        return; // no /dev/full on this platform (Linux has it; the gate runs on Linux)
    }
    let over_budget = vec![b'x'; deep_diff_forge_patch::DEFAULT_BYTE_BUDGET + 1];
    for (args, stdin, code) in [
        (&["no-such-command"][..], &b""[..], 2),
        // an option refused in another module of the binary (`args.rs`)
        (&["--stdin-patch", "--no-such-option"][..], &b""[..], 2),
        (&["--stdin-patch"][..], &over_budget[..], 4),
    ] {
        let stderr = Stdio::from(full().unwrap());
        assert_eq!(
            exit_with(args, stdin, Stdio::null(), stderr),
            code,
            "{args:?} with stderr at /dev/full"
        );
    }
}

/// `SECURITY.md` ("Untrusted input and output"): stdin is bounded before unbounded allocation.
/// Its reader refuses a patch over `DEFAULT_BYTE_BUDGET` itself, by its own message (the parser's
/// budget would refuse the same input with the same exit 4 and another message, so the exit code
/// cannot tell the two apart), and stops reading one byte past the budget: the writer of a longer
/// stdin finds the pipe closed. The 8 MiB past the budget is more than a pipe buffers, so a
/// reader that read on would take it all.
#[test]
fn stdin_is_bounded_by_its_own_reader() {
    let budget = deep_diff_forge_patch::DEFAULT_BYTE_BUDGET;
    let stdin = vec![b'x'; budget + 1 + (8 << 20)];
    let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .arg("--stdin-patch")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let written = child.stdin.take().unwrap().write_all(&stdin);
    let out = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(4), "{stderr}");
    assert!(
        stderr.contains(&format!("stdin exceeds the {budget}-byte input budget")),
        "stdin over the budget was not refused by its reader: {stderr}"
    );
    assert!(
        written.is_err(),
        "all {} bytes of stdin were read: the reader did not stop past the budget",
        stdin.len()
    );
}

/// Run the binary with stdout on a pipe whose reader has already gone; its exit code and stderr.
fn run_with_stdout_closed(args: &[&str], stdin: &[u8]) -> (Option<i32>, String) {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::from(writer))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(stdin);
    let out = child.wait_with_output().unwrap();
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// S3.17a.g2 (DDF-2026-010): every `--require-*` refusal exits 7 with its reason when the reader
/// of stdout has gone, or stdout cannot be written. `findings verify --require-findings` and `--require-all` wrote the verdict
/// first and treated the broken pipe as a clean exit 0 with an empty stderr, so a gate that
/// closed its reader early passed; `--require-files` and `--require-hunks` refuse before writing.
/// F7.h2: `--require-all` names its reason (it wrote none before 0.11.0).
#[test]
fn a_pending_refusal_survives_a_closed_stdout() {
    let scratch = deep_diff_forge_testkit::Scratch::new("pending-refusal");
    let empty = scratch.write("empty.jsonl", "");
    let refused = scratch.write(
        "refused.jsonl",
        "{\"agent\": \"codex\", \"severity\": \"low\", \"title\": \"u\", \"body\": \"c\", \"path\": \"nope\"}\n",
    );
    let (empty, refused) = (empty.to_str().unwrap(), refused.to_str().unwrap());
    let no_files = "just some prose that is not a diff\n";
    let header_only = "diff --git a/x b/x\nold mode 100644\nnew mode 100755\n";
    for (args, stdin, reason) in [
        (
            &["--stdin-patch", "--json", "--require-files"][..],
            no_files,
            "refused: 0 files in input (--require-files)\n",
        ),
        (
            &["--stdin-patch", "--json", "--require-hunks"][..],
            header_only,
            "refused: 0 hunks in input (--require-hunks)\n",
        ),
        (
            &[
                "findings",
                "verify",
                "--findings",
                empty,
                "--require-findings",
            ][..],
            PATCH,
            "refused: 0 findings in the findings file (--require-findings)\n",
        ),
        (
            &["findings", "verify", "--findings", refused, "--require-all"][..],
            PATCH,
            "refused: 1 of 1 findings were refused or over the limit (--require-all)\n",
        ),
    ] {
        // The same refusal with stdout open, and with its reader gone.
        let (code, stdout, stderr) = run(args, stdin);
        assert_eq!(
            (code, stderr.as_str()),
            (7, reason),
            "{args:?} open: {stdout}"
        );
        let (code, stderr) = run_with_stdout_closed(args, stdin.as_bytes());
        assert_eq!(
            (code, stderr.as_str()),
            (Some(7), reason),
            "{args:?} with the reader of stdout gone"
        );
        // F3 of the 0.10.0 tree review: a write error that is not a broken pipe (a full disk)
        // gave exit 3, "write failed", and lost the refusal.
        if let Ok(full) = std::fs::OpenOptions::new().write(true).open("/dev/full") {
            let out = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::from(full))
                .stderr(Stdio::piped())
                .spawn()
                .and_then(|mut child| {
                    let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
                    child.wait_with_output()
                })
                .unwrap();
            assert_eq!(
                (
                    out.status.code(),
                    String::from_utf8_lossy(&out.stderr).as_ref()
                ),
                (Some(7), reason),
                "{args:?} with stdout at /dev/full"
            );
        }
    }
}

/// S3.8.d (F6): a status line written before a tag ("0.9.0 prepared", "superseded once `v0.9.0`
/// is tagged") is false from the tag on, and the class came back with every release. These
/// documents say what they describe, so no line of theirs waits on a tag.
/// `docs/RELEASE_AND_PUBLICATION.md` joins the list once its status heading does.
#[test]
fn status_lines_hold_after_the_tag() {
    const STALE: [&str; 9] = [
        " prepared)",
        "is tagged",
        "once tagged",
        "not yet tagged",
        "until tagged",
        "will be tagged",
        "to be tagged",
        "not yet released",
        "not yet published",
    ];
    let mut found = Vec::new();
    for doc in [
        "SECURITY.md",
        "docs/RELEASE_AND_PUBLICATION.md",
        "README.md",
        "CONTRIBUTING.md",
        "docs/OPERATIONS_AND_DAEMON.md",
        "docs/reference/supported-platforms.md",
    ] {
        let path = format!("{}/../../{doc}", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(&path).unwrap();
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let flat = flat.to_lowercase();
        found.extend(
            STALE
                .iter()
                .filter(|stale| flat.contains(*stale))
                .map(|stale| format!("{doc}: {stale:?}")),
        );
    }
    assert!(
        found.is_empty(),
        "a status line that goes stale at the tag; say what the document describes: {found:?}"
    );
}

/// The repository's text file at `path`, relative to its root.
fn repo_text(path: &str) -> String {
    std::fs::read_to_string(format!("{}/../../{path}", env!("CARGO_MANIFEST_DIR")))
        .unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The rows of the Markdown table under `header` in `text`, split into trimmed cells.
fn table_rows(text: &str, header: &str) -> Vec<Vec<String>> {
    let table = &text[text.find(header).unwrap_or_else(|| panic!("{header}"))..];
    table
        .lines()
        .skip(2)
        .take_while(|l| l.starts_with("| "))
        .map(|l| {
            l.trim_matches('|')
                .split(" | ")
                .map(|cell| cell.trim().to_owned())
                .collect()
        })
        .collect()
}

/// F7.h1: the reason classes of exit 7 are one registry. The table "Refusal reasons (exit 7)" of
/// `docs/reference/output-and-exit-codes.md`, `schema exit-codes`, `explain 7 --json` and the MCP
/// tools `explain_exit_code` (code 7) and `exit_code_registry` list the same classes in the same
/// order, with the same tag, commands, stdout, action and release; each documented reason line is
/// `refused: <text> (<tag>)`.
#[test]
fn refusal_reasons_match_the_registry() {
    let (code, stdout, _) = run(&["schema", "exit-codes"], "");
    assert_eq!(code, 0);
    let schema: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let registry = schema["refusals"]
        .as_array()
        .expect("schema exit-codes has refusals");
    let (code, stdout, _) = run(&["explain", "7", "--json"], "");
    assert_eq!(code, 0);
    let explained: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        &explained["refusals"], &schema["refusals"],
        "explain 7 --json"
    );
    let (code, stdout, _) = run(&["explain", "4", "--json"], "");
    assert_eq!(code, 0);
    assert!(serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["refusals"].is_null());
    let lines = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"contract","version":"1"}}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"explain_exit_code","arguments":{"code":7}}}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"exit_code_registry","arguments":{}}}"#,
    ];
    let (code, stdout, stderr) = run(&["mcp"], &format!("{}\n", lines.join("\n")));
    assert_eq!(code, 0, "{stderr}");
    let answers: Vec<serde_json::Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    for id in [2, 3] {
        let answer = answers.iter().find(|a| a["id"] == id).unwrap();
        assert_eq!(
            &answer["result"]["structuredContent"]["refusals"], &schema["refusals"],
            "MCP answer {id}"
        );
    }
    let rows = table_rows(
        &repo_text("docs/reference/output-and-exit-codes.md"),
        "| Class | Tag | Commands | Stdout | Next | Since | Reason line |",
    );
    let names: Vec<&str> = registry
        .iter()
        .map(|r| r["class"].as_str().unwrap())
        .collect();
    for (row, entry) in rows.iter().zip(registry) {
        let class = entry["class"].as_str().unwrap();
        let cell = |name: &str| format!("`{}`", entry[name].as_str().unwrap());
        assert_eq!(
            row[..6],
            [
                cell("class"),
                cell("tag"),
                entry["commands"].as_str().unwrap().to_owned(),
                cell("stdout"),
                cell("action"),
                entry["since"].as_str().unwrap().to_owned(),
            ],
            "the documented row of the class {class}"
        );
        let line = row[6].trim_matches('`');
        assert!(
            line.starts_with("refused: ")
                && line.ends_with(&format!(" ({})", entry["tag"].as_str().unwrap())),
            "{class}: {line}"
        );
    }
    let documented: Vec<&str> = rows.iter().map(|r| r[0].trim_matches('`')).collect();
    assert_eq!(
        documented, names,
        "the documented classes and the registry's"
    );
}

/// F7.h1: the codes of `deep-diff-forge.diagnostics.v0`. `fixtures/diagnostics/codes.v0.txt` (it
/// only grows) equals the code table of `docs/reference/diagnostics.md`, line for line; every line
/// is `<label>@line` or `<label>@file`; the table names every label of `schema signals` once, with
/// its class, and every label has an `@file` code.
#[test]
fn diagnostics_codes_are_pinned_and_documented() {
    let pinned = repo_text("fixtures/diagnostics/codes.v0.txt");
    let pinned: Vec<&str> = pinned.lines().collect();
    let doc = repo_text("docs/reference/diagnostics.md");
    let rows = table_rows(&doc, "| Label | Class | Codes |");
    let mut documented = Vec::new();
    for row in &rows {
        for code in row[2].split(", ") {
            let anchor = code.trim_matches('`');
            documented.push(format!("{}{anchor}", row[0].trim_matches('`')));
        }
    }
    assert_eq!(
        pinned, documented,
        "codes.v0.txt and the table of diagnostics.md"
    );
    let (code, stdout, _) = run(&["schema", "signals"], "");
    assert_eq!(code, 0);
    let signals: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let signals: Vec<(String, String)> = signals["signals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["label"].as_str().unwrap().to_owned(),
                s["class"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    for line in &pinned {
        let (label, anchor) = line
            .split_once('@')
            .unwrap_or_else(|| panic!("{line}: not <label>@<anchor>"));
        assert!(
            ["line", "file"].contains(&anchor) && signals.iter().any(|(l, _)| l == label),
            "{line}: not <label>@line or <label>@file of a known label"
        );
    }
    let mut labels: Vec<(String, String)> = rows
        .iter()
        .map(|r| (r[0].trim_matches('`').to_owned(), r[1].clone()))
        .collect();
    let mut known = signals.clone();
    labels.sort();
    known.sort();
    assert_eq!(
        labels, known,
        "the labels and classes of the code table and of schema signals"
    );
    for (label, _) in &signals {
        assert!(
            pinned.contains(&format!("{label}@file").as_str()),
            "{label} has no @file code"
        );
    }
}

/// F7.h1: no action text reachable from exit 7 advises dropping the contract that refused. The
/// two definitions are pinned byte for byte in `docs/reference/output-and-exit-codes.md` and in
/// the `NextAction` doc comments; every reason class carries the action of this table, and none
/// says `fix_invocation`.
#[test]
fn action_texts_reachable_from_exit_7_are_pinned() {
    const CHANGE_INPUT: &str = "change the input or the state the message names (a stale admission, an existing artifact); the same input is refused again.";
    const REVIEW_EVIDENCE: &str = "read the reason and the evidence the message or the council reported; a person decides what changes; rerunning does not change it.";
    let doc = repo_text("docs/reference/output-and-exit-codes.md");
    // The action list, each item joined across its wrapped lines.
    let mut items: Vec<String> = Vec::new();
    for line in doc.lines() {
        if line.starts_with("- `") {
            items.push(line.to_owned());
        } else if let (Some(last), true) = (items.last_mut(), line.starts_with("  ")) {
            last.push(' ');
            last.push_str(line.trim());
        }
    }
    let item = |name: &str| {
        items
            .iter()
            .find_map(|i| i.strip_prefix(&format!("- `{name}`: ")))
            .unwrap_or_else(|| panic!("no action item {name}"))
            .to_owned()
    };
    assert_eq!(item("change_input"), CHANGE_INPUT);
    assert_eq!(item("review_evidence"), REVIEW_EVIDENCE);
    // The doc comments: the sentence starts with a capital there.
    let source = repo_text("crates/deep-diff-forge-core/src/exit.rs");
    let comment = |variant: &str| {
        let before = &source[..source
            .find(&format!("    {variant},\n"))
            .unwrap_or_else(|| panic!("{variant}"))];
        let lines: Vec<&str> = before
            .lines()
            .rev()
            .take_while(|l| l.trim_start().starts_with("///"))
            .collect();
        lines
            .iter()
            .rev()
            .map(|l| l.trim_start().trim_start_matches("///").trim())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let capital = |s: &str| {
        let mut chars = s.chars();
        chars.next().map_or_else(String::new, |c| {
            c.to_ascii_uppercase().to_string() + chars.as_str()
        })
    };
    assert_eq!(comment("ChangeInput"), capital(CHANGE_INPUT));
    assert_eq!(comment("ReviewEvidence"), capital(REVIEW_EVIDENCE));
    let (code, stdout, _) = run(&["schema", "exit-codes"], "");
    assert_eq!(code, 0);
    let schema: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let actions: Vec<(&str, &str)> = schema["refusals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["class"].as_str().unwrap(), r["action"].as_str().unwrap()))
        .collect();
    assert_eq!(
        actions,
        [
            ("require_files", "change_input"),
            ("require_hunks", "change_input"),
            ("require_findings", "review_evidence"),
            ("require_all", "review_evidence"),
            ("eval_failed", "review_evidence"),
            ("chain_not_ready", "check_environment"),
            ("fail_on_label", "review_evidence"),
            ("fail_on_truncated", "review_evidence"),
            ("fail_on_unread", "review_evidence"),
            ("require_pass_no_unit", "review_evidence"),
            ("require_pass_not_pass", "review_evidence"),
            ("branch_unverified", "review_evidence"),
        ]
    );
    for (class, action) in &actions {
        assert_ne!(*action, "fix_invocation", "{class}");
        let text = item(action);
        assert!(!text.contains("drop the contract"), "{class}: {text}");
    }
}

/// The function a line declares (`fn name(` or `fn name<`), if any.
fn declared_fn(line: &str) -> Option<String> {
    if line.trim_start().starts_with("//") {
        return None;
    }
    let rest = &line[line.find("fn ")? + 3..];
    let name: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    let next = rest[name.len()..].chars().next();
    (!name.is_empty() && matches!(next, Some('(' | '<'))).then_some(name)
}

/// Every production line in every `crates/*/src` file, with the function it is in (the nearest
/// `fn` before it).
fn production_sites_in_fns() -> Vec<(String, usize, String, String)> {
    let mut sites = Vec::new();
    for (file, text) in source_files() {
        let mut functions = Vec::new();
        let mut current = String::new();
        for line in text.lines() {
            if let Some(name) = declared_fn(line) {
                current = name;
            }
            functions.push(current.clone());
        }
        for (number, line) in production_lines(&text) {
            sites.push((
                file.clone(),
                number,
                line.to_owned(),
                functions[number - 1].clone(),
            ));
        }
    }
    sites
}

/// The registry constants of value 7: the engine's refusal and council's HOLD.
const SEVEN: [&str; 3] = ["EXIT_REFUSED", "INPUT_CONTRACT_REFUSED", "COUNCIL_HOLD"];

/// Where a process exits with a code it did not name: each forwards a code another part chose,
/// none of them 7 but the council's own.
const PASS_THROUGH_EXITS: &[(&str, &str, &str)] = &[
    (
        "deep-diff-forge-cli/src/policy_accept.rs",
        "refused",
        "usage, io, invalid_input or daemon_or_terminal, by the refusal (never 7)",
    ),
    (
        "deep-diff-forge-cli/src/main.rs",
        "main",
        "council's code (its HOLD is 7) and analysis errors",
    ),
    (
        "deep-diff-forge-cli/src/main.rs",
        "run_envelope",
        "the wrapped command's code",
    ),
    (
        "deep-diff-forge-cli/src/main.rs",
        "sealed_review_or_exit",
        "a parse error's code",
    ),
    (
        "deep-diff-forge-cli/src/main.rs",
        "learn_record",
        "io or invalid_input, by error kind",
    ),
    (
        "deep-diff-forge-cli/src/main.rs",
        "eval_cmd",
        "io or invalid_input, by error kind",
    ),
    (
        "deep-diff-forge-cli/src/main.rs",
        "deploy_doctor",
        "success or daemon_or_terminal",
    ),
    (
        "deep-diff-forge-cli/src/file_pair.rs",
        "run",
        "a Git acquisition error's code",
    ),
    (
        "deep-diff-forge-cli/src/git_input.rs",
        "fail",
        "a Git acquisition error's code",
    ),
    (
        "deep-diff-forge-daemon/src/serve.rs",
        "watch_signals",
        "128 + the signal that ended the drain",
    ),
];

/// F7.h2: exit 7 has one door. A constant of value 7 appears in a `process::exit` (or
/// `ExitCode::from`) only in `refusal.rs` or the council's own crate, and a code that is not a
/// named constant only at a listed pass-through site, so no process reaches exit 7 without a
/// registered reason class (council's HOLD is its own family).
#[test]
fn exit_7_goes_through_a_registered_refusal() {
    let mut used = Vec::new();
    for (file, number, line, function) in production_sites_in_fns() {
        for form in ["process::exit(", "ExitCode::from("] {
            let Some(at) = line.find(form) else { continue };
            let arg = line[at + form.len()..]
                .split(')')
                .next()
                .unwrap_or("")
                .trim();
            let name = arg.rsplit("::").next().unwrap_or("");
            let constant = !name.is_empty()
                && arg
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
                && name
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
            if constant {
                assert!(
                    !SEVEN.contains(&name)
                        || file == "deep-diff-forge-cli/src/refusal.rs"
                        || file.starts_with("deep-diff-forge-review/"),
                    "{file}:{number}: exit 7 outside the refusal door: {}",
                    line.trim()
                );
            } else {
                let site = PASS_THROUGH_EXITS
                    .iter()
                    .position(|(f, n, _)| *f == file && *n == function);
                assert!(
                    site.is_some(),
                    "{file}:{number} (fn {function}): an exit code that is not a named constant: {}",
                    line.trim()
                );
                used.extend(site);
            }
        }
    }
    for (i, (file, function, _)) in PASS_THROUGH_EXITS.iter().enumerate() {
        assert!(
            used.contains(&i),
            "{file} fn {function}: a listed site with no exit"
        );
    }
}

/// Where `BrokenPipe` may be named: the refusal door, and the places that are not a command's
/// verdict on stdout.
const BROKEN_PIPE_SITES: &[(&str, &str, &str)] = &[
    (
        "deep-diff-forge-cli/src/main.rs",
        "run_rpc",
        "the rpc transport ends a session",
    ),
    (
        "deep-diff-forge-cli/src/main.rs",
        "run_mcp",
        "the MCP transport ends a session",
    ),
    (
        "deep-diff-forge-cli/src/main.rs",
        "run_envelope",
        "forwards the wrapped command's code",
    ),
    (
        "deep-diff-forge-cli/src/main.rs",
        "daemon_failure",
        "a daemon connection, not stdout",
    ),
    (
        "deep-diff-forge-daemon/src/serve.rs",
        "closed_by_daemon",
        "classifies a daemon connection the daemon closed, not stdout",
    ),
    (
        "deep-diff-forge-core/src/process.rs",
        "input_writer",
        "a child's input pipe the child closed, not stdout (KI-424; Vesper, answer 5)",
    ),
];

/// F7.h2: a closed stdout is handled in one place, `refusal::stdout_closed`, which keeps a
/// pending verdict refusal. `BrokenPipe` is named in production code only in `refusal.rs` and at
/// the listed sites, none of which writes a verdict: before, `emit` turned it into exit 0 whatever
/// was pending (M27).
#[test]
fn broken_pipe_is_handled_only_by_the_refusal_door() {
    let mut used = Vec::new();
    let mut door = false;
    for (file, number, line, function) in production_sites_in_fns() {
        if !line.contains("BrokenPipe") || line.trim_start().starts_with("//") {
            continue;
        }
        if file == "deep-diff-forge-cli/src/refusal.rs" {
            door = true;
            continue;
        }
        let site = BROKEN_PIPE_SITES
            .iter()
            .position(|(f, n, _)| *f == file && *n == function);
        assert!(
            site.is_some(),
            "{file}:{number} (fn {function}) handles BrokenPipe outside the refusal door: {}",
            line.trim()
        );
        used.extend(site);
    }
    assert!(door, "refusal.rs no longer handles BrokenPipe");
    for (i, (file, function, _)) in BROKEN_PIPE_SITES.iter().enumerate() {
        assert!(
            used.contains(&i),
            "{file} fn {function}: a listed site that names no BrokenPipe"
        );
    }
}

/// How to make each reason class of exit 7 hold: the arguments, stdin, the directory to run in,
/// and the exact first reason line. Every class of `schema exit-codes` must have one.
#[expect(
    clippy::too_many_lines,
    reason = "one driver per refusal class, in the registry's order"
)]
fn refusal_driver(
    class: &str,
    scratch: &deep_diff_forge_testkit::Scratch,
) -> (Vec<String>, String, std::path::PathBuf, String) {
    let here = scratch.path().to_path_buf();
    let owned = |args: &[&str]| args.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>();
    let findings = |name: &str, text: &str| scratch.write(name, text).to_str().unwrap().to_owned();
    match class {
        "require_files" => (
            owned(&["--stdin-patch", "--json", "--require-files"]),
            "just some prose that is not a diff\n".into(),
            here,
            "refused: 0 files in input (--require-files)".into(),
        ),
        "require_hunks" => (
            owned(&["--stdin-patch", "--json", "--require-hunks"]),
            "diff --git a/x b/x\nold mode 100644\nnew mode 100755\n".into(),
            here,
            "refused: 0 hunks in input (--require-hunks)".into(),
        ),
        "require_findings" => (
            owned(&[
                "findings",
                "verify",
                "--findings",
                &findings("empty.jsonl", ""),
                "--require-findings",
            ]),
            PATCH.into(),
            here,
            "refused: 0 findings in the findings file (--require-findings)".into(),
        ),
        "require_all" => (
            owned(&[
                "findings",
                "verify",
                "--findings",
                &findings(
                    "refused.jsonl",
                    "{\"agent\": \"codex\", \"severity\": \"low\", \"title\": \"u\", \"body\": \"c\", \"path\": \"nope\"}\n",
                ),
                "--require-all",
            ]),
            PATCH.into(),
            here,
            "refused: 1 of 1 findings were refused or over the limit (--require-all)".into(),
        ),
        "eval_failed" => {
            // One ranking case that cannot hold: a docs edit must outrank an unsafe spawn.
            let patch = "diff --git a/docs/a.md b/docs/a.md\n--- a/docs/a.md\n+++ b/docs/a.md\n@@ -1 +1 @@\n-a\n+b\ndiff --git a/src/run.rs b/src/run.rs\n--- a/src/run.rs\n+++ b/src/run.rs\n@@ -1 +1,2 @@\n fn f() {}\n+fn g() { unsafe { std::process::Command::new(\"sh\"); } }\n";
            std::fs::create_dir_all(scratch.join("corpus/ranking")).unwrap();
            scratch.write("corpus/ranking/r.patch", patch);
            let manifest = serde_json::json!({
                "schema": "deep-diff-forge.eval-manifest.v0",
                "cases": [{"id": "ranking/r", "kind": "ranking", "patch": "ranking/r.patch", "origin": "contract test", "must_outrank": [["docs/a.md", "src/run.rs"]], "sha256": deep_diff_forge_core::sha256_hex(patch.as_bytes())}],
            });
            scratch.write("corpus/MANIFEST.json", manifest.to_string());
            let corpus = scratch.join("corpus");
            (
                owned(&["eval", "--corpus", corpus.to_str().unwrap()]),
                String::new(),
                here,
                "refused: 1 cases failed (eval)".into(),
            )
        }
        // Outside a Git repository the links a judged stop needs cannot hold.
        "chain_not_ready" => (
            owned(&["agent", "doctor", "--gate"]),
            String::new(),
            here,
            // (14 since 0.11.1: the link policy_accepted)
            "refused: 14 checks failed (agent doctor)".into(),
        ),
        "fail_on_label" => (
            owned(&[
                "--stdin-patch",
                "--rank",
                "--json",
                "--fail-on",
                "unsafe_added",
            ]),
            "--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1 +1,2 @@\n fn a() {}\n+fn b() { unsafe {} }\n"
                .into(),
            here,
            "refused: 1 files carry a label of unsafe_added (--fail-on)".into(),
        ),
        // 33 spawn rows in one file: the evidence list is cut at 32, and the list selects no
        // label the file carries, so the cut is the only reason.
        "fail_on_truncated" => (
            owned(&["--stdin-patch", "--rank", "--fail-on", "secret_like"]),
            format!(
                "--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1 +1,34 @@\n fn a() {{\n{}",
                "+    let _ = std::process::Command::new(\"sh\");\n".repeat(33)
            ),
            here,
            "refused: the evidence of 1 files was cut at 32 rows (--fail-on evidence_truncated)"
                .into(),
        ),
        // KI-029: a binary on stdin is not read, and a class reads content
        "fail_on_unread" => (
            owned(&["--stdin-patch", "--rank", "--json", "--fail-on", "security"]),
            "diff --git a/i.png b/i.png\nindex 1111111..2222222 100644\nBinary files a/i.png and b/i.png differ\n".into(),
            here,
            "refused: 1 files were not read, so security cannot say what they hold (--fail-on unread)"
                .into(),
        ),
        // F3.e: outside any repository there is no unit to judge
        "require_pass_no_unit" => (
            owned(&["agent", "check", "--require-pass"]),
            String::new(),
            here,
            "refused: there is no unit to judge (--require-pass no_unit)".into(),
        ),
        // a change and a judge that gives no verdict (`false`): one unit, not a pass
        "require_pass_not_pass" => {
            let repo = a_repository_with_a_change(scratch, "require-pass");
            (
                owned(&["agent", "check", "--require-pass", "--judge", "/bin/false"]),
                String::new(),
                repo,
                "refused: 1 of 1 units did not pass (--require-pass not_pass)".into(),
            )
        }
        // F11.b: a commit no stop recorded is not verified by the ledger
        "branch_unverified" => {
            let repo = a_repository_with_a_change(scratch, "verify-branch");
            let ok = Command::new("git")
                .current_dir(&repo)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args([
                    "-c",
                    "user.name=ddf",
                    "-c",
                    "user.email=ddf@example.invalid",
                ])
                .args(["commit", "--quiet", "--allow-empty", "-m", "unrecorded"])
                .output()
                .unwrap();
            assert!(ok.status.success());
            (
                owned(&["agent", "verify-branch", "HEAD~1..HEAD"]),
                String::new(),
                repo,
                "refused: 1 of 1 commits are not verified by the ledger (verify-branch)".into(),
            )
        }
        other => panic!("no driver for the refusal class {other}: add one"),
    }
}

/// A repository with a committed policy and an untracked file: one unit for `agent check`.
fn a_repository_with_a_change(
    scratch: &deep_diff_forge_testkit::Scratch,
    name: &str,
) -> std::path::PathBuf {
    let repo = scratch.join(name);
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let ok = Command::new("git")
            .current_dir(&repo)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "-c",
                "user.name=ddf",
                "-c",
                "user.email=ddf@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(ok.status.success(), "git {args:?}");
    };
    git(&["init", "--quiet"]);
    std::fs::write(repo.join("warden.toml"), "# policy\n").unwrap();
    git(&["add", "--all"]);
    git(&["commit", "--quiet", "-m", "base"]);
    std::fs::write(repo.join("a.rs"), "fn a() {}\n").unwrap();
    repo
}

/// Where a refusal run's stdout goes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Out {
    /// A pipe the test reads.
    Piped,
    /// A pipe whose reader has gone (`| head` that has finished).
    Closed,
    /// `/dev/full`: every write fails with "no space left".
    Full,
}

/// Run the binary in `dir`, with `home` as its `HOME`, and stdout as `out` says. The home lies
/// outside the repository a class runs in: since lane C2.4 of 0.11.2 `agent check` refuses
/// where the hooks' scratch directory would lie inside the project (a home that is the working
/// tree; `a_check_whose_state_directory_lies_inside_the_project_refuses` holds that member),
/// and these runs drive the refusal classes, not that one.
fn run_refusal(
    args: &[String],
    stdin: &str,
    (dir, home): (&std::path::Path, &std::path::Path),
    out: Out,
) -> (Option<i32>, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"));
    command
        .args(args)
        .current_dir(dir)
        .env("HOME", home)
        .env_remove("XDG_STATE_HOME")
        .env_remove("CLAUDE_PROJECT_DIR")
        .stdin(Stdio::piped())
        .stderr(Stdio::piped());
    // The class `chain_not_ready` counts the links of `agent doctor --gate` that fail, and the
    // link that finds the judge on `PATH` passes on a host that has installed `forge-warden`
    // (13 failing links instead of 14: found 2026-11-28 when ~/.local/bin/forge-warden was
    // installed). The refusal must not depend on what the host has installed: the judge is
    // taken off `PATH` for these runs, every other tool stays.
    if let Some(path) = std::env::var_os("PATH") {
        let without_judge: Vec<std::path::PathBuf> = std::env::split_paths(&path)
            .filter(|directory| !directory.join("forge-warden").exists())
            .collect();
        command.env("PATH", std::env::join_paths(without_judge).unwrap());
    }
    match out {
        Out::Piped => command.stdout(Stdio::piped()),
        Out::Closed => {
            let (reader, writer) = std::io::pipe().unwrap();
            drop(reader);
            command.stdout(Stdio::from(writer))
        }
        Out::Full => command.stdout(Stdio::from(
            std::fs::OpenOptions::new()
                .write(true)
                .open("/dev/full")
                .unwrap(),
        )),
    };
    let mut child = command.spawn().unwrap();
    let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
    let out = child.wait_with_output().unwrap();
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// The registered classes as `schema exit-codes` lists them: (class, tag, stdout).
fn refusal_classes() -> Vec<(String, String, String)> {
    let (code, stdout, _) = run(&["schema", "exit-codes"], "");
    assert_eq!(code, 0);
    let schema: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    schema["refusals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            let s = |k: &str| r[k].as_str().unwrap().to_owned();
            (s("class"), s("tag"), s("stdout"))
        })
        .collect()
}

/// The first stderr line in the reason grammar `refused: <text> (<tag>)`, as (line, tag).
fn first_reason(stderr: &str) -> Option<(&str, &str)> {
    stderr.lines().find_map(|line| {
        let rest = line.strip_prefix("refused: ")?.strip_suffix(')')?;
        let (text, tag) = rest.rsplit_once(" (")?;
        let bare = tag.trim_start_matches('-');
        let (head, tail) = bare.split_once(' ').unwrap_or((bare, ""));
        let fits = !text.is_empty()
            && tag.len() - bare.len() <= 2
            && head.starts_with(|c: char| c.is_ascii_lowercase())
            && head.bytes().all(|c| c.is_ascii_lowercase() || c == b'-')
            && tail.bytes().all(|c| c.is_ascii_lowercase() || c == b'_');
        fits.then_some((line, tag))
    })
}

/// F7.h2: every reason class of exit 7 is driven: exit 7, the first stderr line in the reason
/// grammar is the class's line with its tag, and stdout is empty for an input refusal and holds
/// the document for a verdict refusal. Before, `--require-all`, `eval` and `agent doctor` named no
/// reason (M3).
#[test]
fn every_refusal_names_its_reason_on_stderr() {
    let scratch = deep_diff_forge_testkit::Scratch::new("refusal-reasons");
    let home = scratch.join("home");
    std::fs::create_dir_all(&home).unwrap();
    for (class, tag, form) in refusal_classes() {
        let (args, stdin, dir, want) = refusal_driver(&class, &scratch);
        let (code, stdout, stderr) = run_refusal(&args, &stdin, (&dir, &home), Out::Piped);
        assert_eq!(code, Some(7), "{class}: {stderr}");
        assert_eq!(
            first_reason(&stderr),
            Some((want.as_str(), tag.as_str())),
            "{class}: the reason line on stderr: {stderr}"
        );
        assert_eq!(
            stdout.is_empty(),
            form == "empty",
            "{class}: stdout {form}: {stdout}"
        );
    }
}

/// F7.h2 (M27): a verdict refusal is decided before its document is written, so a reader that has
/// closed stdout before the run still gets exit 7 and the reason, for every verdict class. Before,
/// `eval` and `agent doctor` exited 0 with no reason when the reader had gone (DDF-2026-011). The
/// same holds for a stdout that cannot be written at all (`>/dev/full`): the refusal wins over
/// the write error, which alone exits 3 (F3 of the 0.10.0 tree review, through the one door).
#[test]
fn a_closed_stdout_keeps_every_verdict_refusal() {
    let scratch = deep_diff_forge_testkit::Scratch::new("closed-stdout");
    let home = scratch.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let full = std::path::Path::new("/dev/full").exists();
    let mut verdicts = 0;
    for (class, tag, form) in refusal_classes() {
        if form != "document" {
            continue;
        }
        verdicts += 1;
        let (args, stdin, dir, want) = refusal_driver(&class, &scratch);
        for out in [Out::Closed, Out::Full] {
            if out == Out::Full && !full {
                continue; // no /dev/full on this platform (Linux has it; the gate runs on Linux)
            }
            let (code, _, stderr) = run_refusal(&args, &stdin, (&dir, &home), out);
            assert_eq!(
                (code, first_reason(&stderr)),
                (Some(7), Some((want.as_str(), tag.as_str()))),
                "{class} with stdout {out:?}: {stderr}"
            );
        }
    }
    assert!(verdicts >= 4, "{verdicts} verdict classes");
}

/// F6.c: the stated limits of the advice after a tool call name what it never notices (files
/// Git ignores, what `.git/info/exclude` hides, `.git/info/attributes`, `.git/config`) and that
/// the stop's `--policy` can differ from the advice's.
#[test]
fn the_advice_states_what_it_never_notices() {
    let doc = repo_text("docs/reference/agent-hooks.md");
    let flat = doc.split_whitespace().collect::<Vec<_>>().join(" ");
    for words in [
        "What the advice never notices (F6.c).",
        "leaves out files Git ignores (`.gitignore`, the user's excludes file, and what `.git/info/exclude` hides) unless they are in the index",
        "an edit of `.git/info/attributes`, `.git/info/exclude` or `.git/config` gets no item and no guard notice",
        "The advice's `--policy` and the stop's are each the one their command in the client's settings names.",
        "The stops read their policy at the session's base whatever the advice said.",
    ] {
        assert!(flat.contains(words), "agent-hooks.md: {words}");
    }
}

/// The hooks' reason classes (`crates/deep-diff-forge-cli/src/reason.rs`, the rows of
/// `ReasonClass::row` between its marks) and the table "Reason classes" of
/// `docs/reference/agent-hooks.md` are the same rows in the same order: code, what the stop
/// prints for it, whether it holds a stop. A class without a row cannot compile (the match is
/// exhaustive); a row the document lacks, or a row it has that the code does not, fails here.
#[test]
fn reason_classes_match_the_document() {
    let source = repo_text("crates/deep-diff-forge-cli/src/reason.rs");
    let begin = source
        .find("// TABLE BEGIN")
        .expect("the table's first mark");
    let end = source.find("// TABLE END").expect("the table's last mark");
    // every string literal of the table, in order (none holds a quote): four to a row
    let literals: Vec<&str> = source[begin..end].split('"').skip(1).step_by(2).collect();
    assert_eq!(literals.len() % 4, 0, "{literals:?}");
    let coded: Vec<Vec<String>> = literals
        .chunks(4)
        .map(|row| {
            vec![
                format!("`{}`", row[0]),
                row[1].to_owned(),
                row[2].to_owned(),
            ]
        })
        .collect();
    assert!(coded.len() >= 49, "{}", coded.len());
    let doc = repo_text("docs/reference/agent-hooks.md");
    let documented = table_rows(&doc, "| Code | The stop prints | Holds a stop |");
    assert_eq!(
        documented, coded,
        "the table of agent-hooks.md and the rows of reason.rs"
    );
    let flat = doc.split_whitespace().collect::<Vec<_>>().join(" ");
    for words in [
        "a code's meaning never changes",
        "codes are added without a version change",
        "a consumer treats an unknown code as not a PASS",
        "removing one is a new ledger version",
    ] {
        assert!(flat.contains(words), "agent-hooks.md: {words}");
    }
}

/// The header of `SECURITY.md`'s table "Deployments and adversaries" (lane C2 of 0.11.2).
const THREAT_HEADER: &str = "| Row | Deployment and adversary | Static or concurrent | May read | May execute | May write | Words returned | Authority | Ways out |";

/// The rows of that table, cell by cell, as the document must have them.
const THREAT_ROWS: [[&str; 9]; 12] = [
    [
        "1",
        "A patch's author; the tools that take a patch (the CLI's patch input, `review_patch`, `rank_patch`, `review_outline`, `review_hunks`, `diagnose_patch`, `verify_findings`, and the socket's and `rpc`'s patch methods)",
        "static",
        "the patch only; no repository and no file it names",
        "nothing",
        "nothing",
        "its paths and lines, escaped for a terminal and in JSON; the text reaches a model as data",
        "the gate flags (`--require-*`) and the judge decide; a review is evidence",
        "defects",
    ],
    [
        "2",
        "A repository's author, its files written before the call; `review_change` under `--allow-repo`",
        "static",
        "what Git reads under the root for the selection; outside the root, Git read it: files the repository's configuration names (L2a), and before the look, files its first Git process reads through a link (L2b); a hard link under the root (L2c). The look covers the repository's own Git directories in every selection (it opens and lists the directories under them, an absorbed submodule's among them) and, before a working-tree read, the Git directory of each submodule with a `.git` entry (since C2.8). Only a working-tree read reads a submodule's HEAD, and a working-tree answer can carry the changed submodule's HEAD (0.9.0 to 0.11.1 put an outside HEAD's commit id in one, measured). A submodule Git directory this server cannot verify (outside the allowed roots, reached through a symbolic link above the gitlink's entry, named by a `.git` entry in a form it does not read as Git reads it, holding a symbolic link, a FIFO or a device, or not looked through within its bounds) refuses the working-tree read. A gitlink is told by its mode's type bits, whatever its other bits, as Git decides it (since lane STREAM); a regular file or a symbolic link of the index whose working-tree entry has become a directory, with no symbolic link on the way to it, is looked at as a submodule too; an index entry of any other type refuses the working-tree read (0.11.1 and the earlier commits of 0.11.2 put an outside HEAD's commit id in a working-tree answer through a gitlink of mode 160755 and through a tracked file replaced by such a directory, measured). An index entry marked assume-unchanged or skip-worktree is looked at too, although Git's working-tree comparison does not examine it: where such an entry's working-tree path is a directory whose `.git` leads outside the roots or cannot be verified, the read is refused (0.11.1 answered; stated limit L2h). A gitlink whose working-tree entry is a regular file or a symbolic link, or lies under a regular file, is not looked at (since C2.8b). Git can open a regular file that replaced the entry and include its contents in the diff; it does not descend into that file as a submodule. For a symbolic link at the entry Git reads the link's text and nothing through the link. Where a regular file stands above the entry, a read with untracked files can read that file as an untracked file. Measured with Git 2.56.1. These entry-type decisions describe the tree as it stood when it was looked at (L3b). A working-tree review is refused when a submodule Git directory that requires a separate walk contains a reftable/tables.list entry. An absorbed submodule under an already walked directory can be answered. Staged and range skip the submodule-specific check. Their initial repository walk can enumerate an absorbed submodule's Git directory and can refuse the request. In the measured cases these selections did not open the submodule's HEAD. A working-tree read lists the whole index (`git ls-files --stage`) as a stream (since lane STREAM; before, a listing over 64 MiB was refused, \"Git output exceeds the 67108864-byte budget\"); a record over 64 MiB or not in the form Git writes, or more kept than a cap below, refuses the read. The reader holds one record of at most 64 MiB at a time. The front-coded paths selected for the submodule look are separately capped at 64 MiB, and the tracked-directory tree is capped at 64 MiB by its names/nodes/slots accounting. Transient buffers, allocator capacity and the directory-type cache are additional bounded memory. The selected paths include gitlinks and regular-file or symlink index entries whose working-tree entries Git will examine as directories, and such entries marked assume-unchanged or skip-worktree, which Git does not examine. Before any Git command that compares content, the directories on the way to every path the read compares are looked at by `lstat` (since C2.10): a symbolic link among them that resolves outside the roots, or does not resolve, refuses the read; Git opens `<directory>/.gitattributes` through such a link in every selection (0.11.1 read it, measured). A directory on the way that cannot be looked at refuses the read as not looked at; a lookup that fails because the path or one of its components is too long refuses it with a sentence that names both causes (since C2.10b; stated limit L2g). With untracked files, a listed untracked symbolic link that resolves to a FIFO refuses the read; a listed path that is found to be a FIFO when its type is looked at also refuses: `git diff --no-index` reads either as a pipe (0.11.1 put the bytes a writer sent into an outside FIFO in an answer, measured). A FIFO already present in the work tree is not listed by Git and is absent from the answer; it is not opened. A link to anything else is shown as its own text, except a link to a directory, which is refused as before (since C2.10). A listed untracked entry whose type cannot be read refuses the read as not looked at. With untracked files, the directories Git's untracked listing probes, and the tracked directories on the way, are looked at for a `.git` first, and one that leads outside the roots (it, the Git directory it names, that directory's `commondir`, `objects`, `refs`) or does not resolve refuses the read, as does a nested Git directory whose `HEAD` is neither a regular file nor a link or whose `commondir` is not a regular file: Git's listing reads a nested repository's `HEAD` there (since C2.10; 0.11.1 read an outside one, measured). An untracked directory this process may not search is not entered and does not refuse the read (since C2.10b; 0.11.1 answered, the earlier 0.11.2 refused): the kernel refuses this process a search of it and its `.git` cannot be looked at (EACCES each), so Git, started by this server, cannot look at its `.git` or open anything under it either (measured by the shim and the inotify watch of lane C2.10b; stated limit L2f). Any other error on the way to a nested `.git` (EPERM among them) still refuses the read as not looked at.",
        "no program the repository's configuration defines; the user's protected filters run where its attributes choose them (row 9)",
        "the index's cached stat data, and a shared split-index file's modification time (L2d)",
        "the review; a refusal names the path as sent and a kind of directory; Git's own words are not repeated",
        "the operator's roots",
        "stated limits L2a, L2b, L2c, L2d, L2e, L2f, L2g, L2h",
    ],
    [
        "3",
        "A repository's author and a process writing under the root while a `review_change` call runs",
        "concurrent",
        "as row 2, and a checked path replaced by a link is read, its bytes in the answer (L3b)",
        "a filter written into the configuration after the listing runs (L3a)",
        "as row 2",
        "as row 2",
        "none beyond row 2: every check is followed by a use",
        "stated limits L3a, L3b",
    ],
    [
        "4",
        "A client of `mcp`, `rpc` or the daemon socket of a server given `--allow-repo ROOT`",
        "static",
        "every repository under the roots, its untracked files that are not ignored, and every commit a revision names; no list per repository",
        "as row 2",
        "as row 2",
        "as row 2",
        "the operator who starts the server and names the roots; a stdio client is the process that started the server, and a socket client must be the same user",
        "stated limits L4a, L4b",
    ],
    [
        "5",
        "An agent confined to its workspace (the root) while the server is not",
        "static and concurrent",
        "rows 2 and 3, the agent in both roles: the server reads for it what it cannot",
        "rows 2 and 3",
        "rows 2 and 3",
        "as row 2",
        "the agent's confinement, which does not reach Git started by the server",
        "**Decision 7:** stated limits L2a, L2b, L3a, L3b, L5a",
    ],
    [
        "6",
        "The hooks, outside an agent's sandbox, with the agent confined to its workspace",
        "static and concurrent",
        "the project's Git directory and object store (L6a), and its `info/exclude`, which the hooks copy only when a regular file stands at that name; a checked-out submodule's Git directory wherever its `.git` names it (L6a); files outside the workspace that the repository's configuration names (`include.path`, `core.attributesFile`, `diff.orderFile`): read by Git, not repeated in a hook's words (L6g)",
        "the hooks' Git calls that compare a working tree run with the repository's and each submodule's own filters switched off; a filter written into the configuration while a hook runs (L6f); a filter written into the hooks' scratch configuration by a process that can write the user's state directory (row 8)",
        "the hooks' records under the Git common directory; the state directory, the hooks' scratch repositories in it included; the index's cached stat data; through an `index` that is a link, the file it points at, also outside the workspace, and through an `objects` link, the modification times of existing objects there (L6a)",
        "the hooks' messages to the agent, with the ids of commits read through links inside the Git directory (L6a); a failing Git command is named with its exit status and a fixed sentence, as `review_change` names it",
        "the judge on the pull request; the hooks are advice",
        "the decision of row 5: stated limits L6a, L6f, L6g",
    ],
    [
        "7",
        "An agent or shell running as the user, unconfined, and the hooks",
        "static and concurrent",
        "everything the user can",
        "everything the user can",
        "the settings, Git's records, the hooks' state, key, ledger, scratch and judge",
        "the hooks' messages",
        "the judge on the pull request; the hooks are advice, not a boundary",
        "stated limit L7a",
    ],
    [
        "8",
        "Another process of the same user",
        "concurrent",
        "everything the user can, between any check and its use",
        "everything the user can",
        "everything the user can",
        "none of DDF's",
        "the OS account is the boundary: owner-only modes, socket credentials and private directories do not keep it out",
        "stated limit L8a",
    ],
    [
        "9",
        "The user's protected Git configuration (global, system, command) and the filters it installs",
        "static",
        "(trusted)",
        "its filters, on the files a repository's attributes choose, unless the repository's configuration names the same driver (\"Repository reads are opt-in\", below)",
        "what its filters write",
        "their output, which is what the repository stores (a Git LFS pointer)",
        "the user, as Git's own model has it",
        "trusted (decided 2026-10-31)",
    ],
    [
        "10",
        "Another user or an unrelated tenant on the host",
        "static and concurrent",
        "nothing of the daemon: it serves only its own user",
        "nothing",
        "nothing",
        "nothing",
        "not supported: use an OS account of its own",
        "out of scope",
    ],
    [
        "11",
        "The administrator or the kernel",
        "static and concurrent",
        "everything",
        "everything",
        "everything",
        "everything",
        "trusted",
        "out of scope",
    ],
    [
        "12",
        "A program that shows MCP or JSON answers to a person",
        "static",
        "the answers",
        "nothing",
        "nothing",
        "the wire text is escaped; strings decoded from it carry their raw control characters",
        "the program that renders them",
        "stated limit L12a",
    ],
];

/// The stated limits under that table, each item whole (its lines joined by one space), as the
/// document must have them (review of C2 part one, Astra M4 and C2-CL-M3: only ids and rows were
/// read, and a limit's prose could change unseen).
const THREAT_LIMITS: [&str; 19] = [
    "- **L2a** (row 2): files the repository's configuration names outside the root (`include.path`, `core.attributesFile`, `core.excludesFile`, `diff.orderFile`) are read by Git; their words are not in an answer, and they can influence it. Open until Git is confined.",
    "- **L2b** (row 2): the static look refuses a symbolic link, a FIFO or a device under the Git directory and the common directory, a `.git` that is a link, and a Git directory that contains a `reftable/tables.list` entry (the enumerated layouts; \"Repository reads are opt-in\", below). A socket is let through: it cannot be opened as a file, and Git's file-system monitor is switched off; a socket at an unused path did not affect the measured answers; at a path Git reads, the Git operation can fail. The look covers the repository's own Git directories in every selection (it opens and lists the directories under them, an absorbed submodule's among them) and, before a working-tree read, the Git directory of each submodule with a `.git` entry (since C2.8). Only a working-tree read reads a submodule's HEAD, and a working-tree answer can carry the changed submodule's HEAD (0.9.0 to 0.11.1 put an outside HEAD's commit id in one, measured). A submodule Git directory this server cannot verify (outside the allowed roots, reached through a symbolic link above the gitlink's entry, named by a `.git` entry in a form it does not read as Git reads it, holding a symbolic link, a FIFO or a device, or not looked through within its bounds) refuses the working-tree read. A gitlink is told by its mode's type bits, whatever its other bits, as Git decides it (since lane STREAM); a regular file or a symbolic link of the index whose working-tree entry has become a directory, with no symbolic link on the way to it, is looked at as a submodule too; an index entry of any other type refuses the working-tree read (0.11.1 and the earlier commits of 0.11.2 put an outside HEAD's commit id in a working-tree answer through a gitlink of mode 160755 and through a tracked file replaced by such a directory, measured). An index entry marked assume-unchanged or skip-worktree is looked at too, although Git's working-tree comparison does not examine it: where such an entry's working-tree path is a directory whose `.git` leads outside the roots or cannot be verified, the read is refused (0.11.1 answered; stated limit L2h). A gitlink whose working-tree entry is a regular file or a symbolic link, or lies under a regular file, is not looked at (since C2.8b). Git can open a regular file that replaced the entry and include its contents in the diff; it does not descend into that file as a submodule. For a symbolic link at the entry Git reads the link's text and nothing through the link. Where a regular file stands above the entry, a read with untracked files can read that file as an untracked file. Measured with Git 2.56.1. These entry-type decisions describe the tree as it stood when it was looked at (L3b). A working-tree review is refused when a submodule Git directory that requires a separate walk contains a reftable/tables.list entry. An absorbed submodule under an already walked directory can be answered. Staged and range skip the submodule-specific check. Their initial repository walk can enumerate an absorbed submodule's Git directory and can refuse the request. In the measured cases these selections did not open the submodule's HEAD. A working-tree read lists the whole index (`git ls-files --stage`) as a stream (since lane STREAM; before, a listing over 64 MiB was refused, \"Git output exceeds the 67108864-byte budget\"); a record over 64 MiB or not in the form Git writes, or more kept than a cap below, refuses the read. The reader holds one record of at most 64 MiB at a time. The front-coded paths selected for the submodule look are separately capped at 64 MiB, and the tracked-directory tree is capped at 64 MiB by its names/nodes/slots accounting. Transient buffers, allocator capacity and the directory-type cache are additional bounded memory. The selected paths include gitlinks and regular-file or symlink index entries whose working-tree entries Git will examine as directories, and such entries marked assume-unchanged or skip-worktree, which Git does not examine. Before the look, the server's first Git process reads the repository's control files (`.git`, `HEAD`, `commondir`, `config` with its includes, `config.worktree`) through such a link; its answer is three directories, each checked. Layouts the look does not enumerate stay open until Git is confined. On 0.11.1, `objects` and `refs` as links to a repository outside the root put its history in a range and a working-tree answer, and an `index` that is a link had a working-tree read refresh the file outside (measured). On macOS, which resolves no path of 1,024 bytes or more, a submodule whose `.git` file or `commondir` names its directory by a joined spelling that long is refused (already observed before C2.8m on the macOS CI image: C2.8b's own check, by the system's path limit). Git can resolve a long `commondir` spelling when the resolved path it builds stays within the system's limit, and does not resolve the target of such a `.git` file (it checks the spelling with `/HEAD` appended): the refusals measured on the macOS CI job, Git's reading from its source.",
    "- **L2c** (row 2): a file under a root is in scope by its name there: an untracked hard link to a file that also has a name outside the roots is read (measured).",
    "- **L2d** (row 2): a working-tree read can have Git refresh the cached stat data of the repository's index, as a plain `git diff` does (\"Repository reads are opt-in\", below). A staged read can update the modification time of a shared split-index file (contents unchanged; measured on 0.11.1, the lane's base and this build). With a sparse index, a `working_tree` review over RPC, MCP or the daemon socket can update existing tree objects' modification times and write a new tree object into the repository's object store. The new object was observed in the changed fixture with Git 2.56.1 on Linux at the lane base and on the 0.11.2 candidate. This sparse-index effect was not measured on 0.11.1, on macOS or with another Git version (KI-412).",
    "- **L2e** (row 2): a FIFO (or another file that blocks on open) at a `.gitattributes` or `.gitignore` inside the repository can hold a read until the 30-second Git limit when its input does not arrive, and the read then ends in the time-out error; nothing outside the roots is read.",
    "- **L2f** (row 2): an untracked directory this process may not search is skipped after a search of the directory and a lookup of its `.git` both fail with EACCES and a subsequent no-follow type check through the same parent descriptor still reports a directory (since C2.10b; the search is asked of the directory itself with the effective credentials and without following a link, `faccessat` with `X_OK`, `AT_EACCESS` and `AT_SYMLINK_NOFOLLOW`, from its parent opened as a directory without following its final component if that component is a link, `O_DIRECTORY | O_NOFOLLOW` (an earlier component replaced concurrently: L3b); only a raw EACCES counts) on the condition that the Git this server starts runs as this process runs: the same effective user and group ids, supplementary groups, file-system ids, capabilities, security-module domain, root directory and mount and user namespaces, with no set-id, file-capability or policy transition when Git is executed. By reading (`Runner::command` in `git_acquire.rs`): the server starts Git with `std::process::Command`, a working directory and an environment, and changes no credential, root or namespace between the look and the child; what it cannot know is a set-id or file-capability Git program, or a security policy that gives Git another domain at `exec`. By reading the Linux raw backend of rustix 1.1.6; not measured: when the kernel returns ENOSYS for `faccessat2`, this flag combination has no fallback. The review is refused as in 0.11.2. Before lane PIDX, that backend fell back to the old `faccessat` call when the real and effective ids were equal (lane C2.10b's reading of rustix): this trades that fallback for the no-follow check.",
    "- **L2g** (row 2): a review is refused when a filesystem lookup this server needs for it fails because the path or one of its components is too long (a whole path of 4,096 bytes or more on Linux, 1,024 on macOS; a component exceeding the filesystem's name limit), with a sentence that names both causes: a shorter checkout helps only when the whole path is too long, and a staged or range review may succeed if it avoids the failing lookup (since C2.10b; 0.11.1 answered: measured by lane C2.10b, whose scan of 509 local repositories found no tracked path longer than 348 bytes, and by Astra, whose 256-byte gitlink leaf was refused at 326 bytes by its absolute name).",
    "- **L2h** (row 2): an index entry marked assume-unchanged or skip-worktree whose working-tree path is a directory whose `.git` leads outside the roots or cannot be verified refuses the working-tree read, although Git's working-tree comparison does not examine such an entry (0.11.1 answered an empty review). It is not given back: in a sparse checkout Git clears the skip-worktree mark of a path that exists when it reads the index (measured with Git 2.56.1: `ls-files -v` prints `H`, its comparison read the outside `HEAD` (by the shim and the inotify watch), and 0.11.1 put the outside commit id in its answer), so a mark read otherwise than from Git's own reading of the same index would let that read through (`a_sparse_checkout_entry_git_unmarks_over_an_outside_repository_is_refused`).",
    "- **L3a** (row 3): a filter written into the repository's configuration after the server listed its filters runs (measured).",
    "- **L3b** (row 3): a checked path replaced by a link during a call is read, the answer naming the path under the root (measured). A change of a gitlink entry's type in either direction between the look and Git's read (a regular file or a symbolic link that becomes a directory, or a directory that becomes either) is the same stated limit (since C2.8b). A directory on the way to a compared path that is replaced by a link, or a link there retargeted, between the look and Git's open is read the same way (since C2.10). An untracked link retargeted to a FIFO between the look and Git's read is read the same way (since C2.10). An untracked `.git`, or what it names, changed between the look and Git's listing is read the same way (since C2.10). During the L2f check of an untracked directory, or before Git lists it, the directory may become searchable, or the directory or its parent may change. Git may then observe a different entry or different permissions. This is a stated limit. The race was not measured.",
    "- **L4a** (row 4): the roots are the only grant: any client of the server reads every change under them.",
    "- **L4b** (row 4): over stdio a request has no deadline of its own; each Git call of a `review_change` has 30 s.",
    "- **L5a** (row 5): a confined agent that can write under a root can use rows 2 and 3 to have the server read or run what the agent itself cannot.",
    "- **L6a** (row 6): links inside the project's Git directory are followed by the hooks' Git, for reads and for the index's refresh, which rewrites the file an `index` link points at (measured: a stop and `agent check`, 0.11.1 and this build; `an_index_link_outside_the_workspace_is_rewritten_by_a_stop_as_stated`). With `objects` and `refs` linked to a repository outside the workspace, that repository's history is the project's to the hooks: a session's start and its stops name its commits by their ids, the project's records under the Git common directory (`ledger.jsonl`, `policy.jsonl`) keep those ids, the judge is given that repository's content in the patch and the policy at that repository's commit, and staging refreshes the modification times of existing objects in the object store the `objects` link names. A checked-out submodule whose `.git` names a Git directory outside the workspace puts that directory's `HEAD` into the patch given to the judge, not into a hook's message: the hooks do not run the look `review_change` runs. The patch lies in the stop's scratch directory while the stop runs: in the user's state directory since 0.11.2 (`deep-diff-forge/scratch`), under the Git common directory before. At normal exit the hook attempts to remove its scratch directory. Interruption or cleanup failure can leave the patch there. A later scratch allocation examines up to 4,096 entries in each applicable directory and attempts to remove eligible stale scratch. (\"One deadline for each hook\" in [the agent hooks reference](docs/reference/agent-hooks.md); measured on 0.11.1 and this build; `links_inside_the_git_directory_are_followed_by_the_hooks_as_stated`.)",
    "- **L6f** (row 6): a process that rewrites the repository's configuration while a hook runs can have its filter run by the hook's Git.",
    "- **L6g** (row 6): files the repository's configuration names outside the workspace (`include.path`, `core.attributesFile`, `diff.orderFile`) are read by the hooks' Git; their words are not in a hook's message, and they can influence it (measured for each key with a FIFO there, which held the hooks' Git until a hook's time ran out, on 0.11.1 and this build; `core.excludesFile` named there was not read by a hook). Open until Git is confined.",
    "- **L7a** (row 7): an agent that runs as the user can edit everything the hooks read and keep; the hooks guard against honest mistakes (\"Not a boundary\", under Agent hooks). Two cases of it are stated where they are built (0.11.3, lane HOOKS-2). The session's record of the refs there were when it began is bound by an HMAC-SHA-256 under the hooks' key; that HMAC does not authenticate the surrounding plain state or cross a same-UID boundary. In particular, a same-user process that can read the key can forge it, and a same-user rewrite/downgrade of the state can suppress the advisory line that names a commit with a recorded FAIL or HOLD (register KI-401); the line is not authoritative, tamper-proof or a branch gate. The project's ledger is same-user-writable evidence, not an authenticated authority: its records carry no binding, and it does not preserve which cause stopped a judge run that gave no exit code (register KI-397). `agent verify-branch` and the independent judge on the pull request remain the enforcement path.",
    "- **L8a** (row 8): another process of the same user is not isolated from the daemon, the hooks, their state or the repository.",
    "- **L12a** (row 12): a program that decodes the JSON strings must make them safe to show.",
];

/// Lane C2 of 0.11.2 (C2.5): `SECURITY.md`'s table of deployments and adversaries is held word for
/// word, every row of it read (not a prefix); each stated limit under it (`- **L<id>** (row <n>):`)
/// is named in the "Ways out" cell of the row it names, every limit a cell names is listed, and
/// one cell, row 5's, carries the owner's decision 7, so that either answer is that one cell's
/// change. Each "threat table, L…" a sentence of `SECURITY.md` cites is a listed limit.
#[test]
fn the_threat_table_is_held_word_for_word() {
    let text = repo_text("SECURITY.md");
    let rows = table_rows(&text, THREAT_HEADER);
    let expected: Vec<Vec<String>> = THREAT_ROWS
        .iter()
        .map(|row| row.iter().map(|cell| (*cell).to_owned()).collect())
        .collect();
    assert_eq!(rows, expected, "the threat table of SECURITY.md");
    let list = &text[text
        .find("Stated limits by row:")
        .expect("the list of stated limits")..];
    let limits: Vec<(String, String)> = list
        .lines()
        .skip(2)
        .take_while(|line| line.starts_with("- **L") || line.starts_with("  "))
        .filter_map(|line| {
            let rest = line.strip_prefix("- **")?;
            let (id, rest) = rest.split_once("** (row ")?;
            let (row, _) = rest.split_once("):")?;
            Some((id.to_owned(), row.to_owned()))
        })
        .collect();
    assert!(limits.len() >= 10, "{limits:?}");
    let whole: Vec<String> = list
        .lines()
        .skip(2)
        .take_while(|line| line.starts_with("- **L") || line.starts_with("  "))
        .fold(Vec::new(), |mut items: Vec<String>, line| {
            if line.starts_with("- **L") {
                items.push(line.trim().to_owned());
            } else if let Some(last) = items.last_mut() {
                last.push(' ');
                last.push_str(line.trim());
            }
            items
        });
    assert_eq!(
        whole,
        THREAT_LIMITS.map(str::to_owned).to_vec(),
        "a stated limit of SECURITY.md is not the one the contract holds"
    );
    let named = |cell: &str| -> Vec<String> {
        cell.split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|word| {
                word.len() > 1
                    && word.starts_with('L')
                    && word[1..].starts_with(|c: char| c.is_ascii_digit())
            })
            .map(str::to_owned)
            .collect()
    };
    for (id, row) in &limits {
        let cells = rows
            .iter()
            .find(|cells| cells[0] == *row)
            .unwrap_or_else(|| panic!("{id} names row {row}, which the table does not have"));
        assert!(
            named(&cells[8]).contains(id),
            "{id} is not named by its row {row}: {}",
            cells[8]
        );
    }
    for cells in &rows {
        for id in named(&cells[8]) {
            assert!(
                limits.iter().any(|(listed, _)| *listed == id),
                "row {} names {id}, which is not listed",
                cells[0]
            );
        }
    }
    let decisions: Vec<&str> = rows
        .iter()
        .filter(|cells| cells.iter().any(|cell| cell.contains("Decision 7")))
        .map(|cells| cells[0].as_str())
        .collect();
    assert_eq!(decisions, ["5"], "the one cell of the owner's decision 7");
    assert!(rows[4][8].starts_with("**Decision 7:** "), "{}", rows[4][8]);
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    for cited in flat.split("threat table, ").skip(1) {
        let end = cited.find(')').unwrap_or(cited.len());
        for id in named(&cited[..end]) {
            assert!(
                limits.iter().any(|(listed, _)| *listed == id),
                "SECURITY.md cites {id}, which is not listed"
            );
        }
    }
}

/// Ruling 1 of lane CLI, row 10, and ruling 2, row 4: the first-run block and the hook table of
/// `docs/reference/agent-hooks.md` quote the doctor's `error:` line, a session's start and the
/// advice in the words the code writes. Each quote is made here from the code's own literal
/// (`agent.rs`, `hook.rs`), so a change of the code's words turns this red until the reference
/// follows.
#[test]
fn the_reference_quotes_the_readiness_and_advice_words_the_code_writes() {
    let doc = repo_text("docs/reference/agent-hooks.md")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let agent = repo_text("crates/deep-diff-forge-cli/src/agent.rs");
    let hook = repo_text("crates/deep-diff-forge-cli/src/hook.rs");
    // the first string literal of `source` that begins with `opening`, without its quotes
    let literal = |source: &str, opening: &str, name: &str| -> String {
        let at = source
            .find(&format!("\"{opening}"))
            .unwrap_or_else(|| panic!("{name}: no literal in the code"));
        let rest = &source[at + 1..];
        rest[..rest.find('"').unwrap()].to_owned()
    };
    let error = literal(&agent, "error: the chain is not ready: ", "the error line");
    let weak = literal(
        &agent,
        "the judge answered the readiness probe.",
        "the doctor's weak checks",
    );
    let start = literal(
        &hook,
        "- The judge answered the readiness probe.",
        "the start's weak checks",
    );
    let advice = literal(
        &hook,
        "changes still present in the working tree relative to commit {short}, where",
        "the advice's range",
    );
    // step 6: the doctor's line under the starter policy, and the start's words for it
    let quoted = error.replace("{}", &weak.replace("{}", "claims_verified"));
    assert!(
        doc.contains(&format!("says \"{quoted}\"")),
        "the doctor's weak checks: agent-hooks.md"
    );
    let begun = start
        .trim_start_matches("- ")
        .replace("{}.", "claims_verified: ");
    assert!(
        doc.contains(&begun),
        "the start's weak checks: agent-hooks.md"
    );
    // the PostToolUse cell: the advice's words as the code writes them
    assert!(
        doc.contains(&format!("the advice says \"{advice}\"")),
        "the advice's range: agent-hooks.md"
    );
}

/// Lane CLI-2 (register KI-362): the product code of `source`, the part before its
/// `#[cfg(test)] mod tests`.
fn product_part(source: &str) -> &str {
    source
        .find("#[cfg(test)]\nmod tests")
        .map_or(source, |at| &source[..at])
}

/// Lane CLI-2 (register KI-362): the string literal of the constant `name` in the product code of
/// `source` (the part before its `#[cfg(test)] mod tests`, so that a test's expected string is
/// never taken for it), without its quotes; a literal continued over lines with `\` is joined
/// as the compiler joins it.
fn product_const(source: &str, name: &str) -> String {
    let product = product_part(source);
    let start = format!("const {name}: &str =");
    let at = product
        .find(&start)
        .unwrap_or_else(|| panic!("{name}: no such constant in the product code"))
        + start.len();
    let rest = product[at..]
        .trim_start()
        .strip_prefix('"')
        .unwrap_or_else(|| panic!("{name}: not a string literal"));
    let raw = &rest[..rest
        .find("\";\n")
        .unwrap_or_else(|| panic!("{name}: no end"))];
    let mut joined = String::new();
    let mut lines = raw.split("\\\n");
    joined.push_str(lines.next().unwrap_or_default());
    for line in lines {
        joined.push_str(line.trim_start());
    }
    joined
}

/// Lane CLI-2 (register KI-362): each reference sentence that quotes one of the lane's product
/// words is made here from the code's own constant, so a change of the code's words turns this
/// red until the reference follows.
#[test]
fn the_reference_quotes_the_words_of_lane_cli2_as_the_code_writes_them() {
    let flat = |path: &str| {
        repo_text(path)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mcp = repo_text("crates/deep-diff-forge-cli/src/mcp.rs");
    let daemon = flat("docs/reference/mcp-sdk-daemon.md");
    // item 1: the MCP server's instructions, in each configuration
    for name in ["WITH_REPOS", "WITHOUT_REPOS"] {
        let words = product_const(&mcp, name);
        assert!(
            daemon.contains(&format!("\"{words}\"")),
            "the instructions' sentence {name}: mcp-sdk-daemon.md"
        );
    }
    let commands = flat("docs/reference/commands.md");
    // item 2: one word alone that names an existing path
    let pair = repo_text("crates/deep-diff-forge-cli/src/file_pair.rs");
    let two = product_const(&pair, "TWO_PATHS");
    let two = two.strip_prefix("error: ").unwrap_or(&two);
    assert!(
        commands.contains(&format!("Fewer than two paths (`{two}`;")),
        "the one-path refusal: commands.md"
    );
    let first = product_const(&pair, "PATHS_FIRST");
    let first = first.strip_prefix("error: ").unwrap_or(&first);
    assert!(
        commands.contains(&format!(
            "when the next argument begins with a dash `{first}`"
        )),
        "the paths-first refusal: commands.md"
    );
    // item 3: what hook_timeout says where a Stop hook was found and not taken
    let hooks = flat("docs/reference/agent-hooks.md");
    let hook_run = repo_text("crates/deep-diff-forge-cli/src/hook_run.rs");
    let timeout = product_const(&hook_run, "TIMEOUT_NOT_READ");
    assert!(
        hooks.contains(&format!("`hook_timeout` says \"not checked: {timeout}\"")),
        "hook_timeout's words: agent-hooks.md"
    );
    for (name, said) in [
        ("READ_HERE", "followed by \""),
        ("NO_COMMAND_STOP_HOOK", "`hooks_registered` says \""),
        ("TIMEOUT_NONE", "`hook_timeout` says \"not checked: "),
    ] {
        let words = product_const(&hook_run, name);
        assert!(
            hooks.contains(&format!("{said}{words}\"")),
            "{name}: agent-hooks.md"
        );
    }
    // item 4: agent check's reason for a judge named that is no file (setup's words), and the
    // base line of a check that judged nothing
    let check = repo_text("crates/deep-diff-forge-cli/src/agent_check.rs");
    let agent = repo_text("crates/deep-diff-forge-cli/src/agent.rs");
    let unresolved = product_const(&check, "JUDGE_UNRESOLVED");
    assert!(
        product_part(&agent).contains("crate::agent_check::JUDGE_UNRESOLVED"),
        "agent check's words are setup's: agent.rs"
    );
    assert!(
        hooks.contains(&format!(
            "Its reason names that path: \"--judge X: {unresolved}\""
        )),
        "agent check's judge words: agent-hooks.md"
    );
    assert!(
        hooks.contains(&format!("refused with \"--judge X: {unresolved}\"")),
        "setup's judge words: agent-hooks.md"
    );
    let no_base = product_const(&check, "NO_BASE");
    assert!(
        hooks.contains(&format!("its text form says \"{no_base}\"")),
        "agent check's base line: agent-hooks.md"
    );
    // item 5: what eval says after its error without --corpus
    let main = repo_text("crates/deep-diff-forge-cli/src/main.rs");
    let corpus = product_const(&main, "EVAL_DEFAULT_CORPUS");
    assert!(
        commands.contains(&format!("the error is followed by \"{corpus}\"")),
        "eval's note: commands.md"
    );
    let read = product_const(&main, "EVAL_DEFAULT_READ");
    assert!(
        commands.contains(&format!("a case file missing), by \"{read}\"")),
        "eval's note for a corpus read: commands.md"
    );
    let given = product_const(&main, "EVAL_GIVEN_CORPUS");
    assert!(
        commands.contains(&format!("with --corpus, by \"{given} DIR\"")),
        "eval's note for --corpus: commands.md"
    );
    // item 6: where deploy status says the gates run
    let gates = product_const(&main, "DEPLOY_GATES_RUN");
    assert!(
        commands.contains(&format!("from 0.11.3 it says \"{gates}\"")),
        "deploy status's gates: commands.md"
    );
}

/// Lane CLI-2, ruling 3 (Astra's CLI2-A-R3-M1): the reference quotes where a session's start ends a
/// missing-registration link and the line it says once after its list, each from the code's own
/// constant in `hook.rs`.
#[test]
fn the_reference_quotes_the_start_s_settings_line_as_the_code_writes_it() {
    let hooks = repo_text("docs/reference/agent-hooks.md")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let hook_rs = repo_text("crates/deep-diff-forge-cli/src/hook.rs");
    let checked = product_const(&hook_rs, "SETTINGS_CHECKED");
    let seen = product_const(&hook_rs, "REGISTRATION_SEEN");
    assert!(
        hooks.contains(&format!("ends there at \"{seen}\"")),
        "REGISTRATION_SEEN: agent-hooks.md"
    );
    assert!(
        hooks.contains(&format!("the start says once after the list \"{checked}\"")),
        "SETTINGS_CHECKED: agent-hooks.md"
    );
}

/// Vesper's residual for a start from a held directory (lane CARRY of 0.11.3, Q-V2; her answer 3,
/// section 4), verbatim.
const PROBE_RESIDUAL: &str = "Even where the Apple-Git capability probe starts Git from a held directory identity, Git can derive and later reopen an absolute work-tree path while invoking the probe hook. DDF cannot bind that Git-internal pathname use; a concurrent rename after Git derives the path can make the probe refuse or can direct that hook lookup through the replacement name.";
/// Her sentence while the strict policy is the default (her answer 4, section 2), verbatim.
const PROBE_STRICT: &str = "On macOS, when the selected Git is Apple-family Git, the strict policy refuses every DDF path that would start Git because the safe supported interfaces cannot run the general-admission capability probe from the held scratch-directory identity; Git-free commands remain available.";
/// Her operator sentence (her answer 5), verbatim.
const PROBE_OPERATOR: &str = "To use Git-backed DDF commands on macOS under this policy, install an audited non-Apple Git and put its directory first on the controlled `PATH` used to start `deep-diff-forge`; the selected program remains subject to DDF's normal identity, version, configuration and environment admission checks.";

/// Lane CARRY of 0.11.3, Q-V2 (Vesper's answers 3 to 5): each of her placed texts byte for byte in
/// each of its places: the residual and the strict sentence in `SECURITY.md` beside the Apple-Git
/// probe's limitation and in the probe's source; the operator sentence right after the strict one
/// in `SECURITY.md` and as a bullet under "macOS minimums" in the platforms reference; the strict
/// sentence on the strict policy's own variant, and the residual on the start policy, in the
/// source.
#[test]
fn the_apple_probe_policy_texts_stand_in_their_places() {
    let security = repo_text("SECURITY.md");
    let probe = repo_text("crates/deep-diff-forge-core/src/git_admission/probe.rs");
    let platforms = repo_text("docs/reference/supported-platforms.md");
    let beside = format!(
        "  executable and its truthful version are operator-trusted.\n  {PROBE_RESIDUAL}\n  {PROBE_STRICT}\n  {PROBE_OPERATOR}\n"
    );
    assert_eq!(security.matches(&beside).count(), 1, "SECURITY.md");
    for text in [PROBE_RESIDUAL, PROBE_STRICT, PROBE_OPERATOR] {
        assert_eq!(security.matches(text).count(), 1, "SECURITY.md: {text}");
    }
    assert!(
        probe.contains(&format!("    ///\n    /// {PROBE_STRICT}\n    Refused,\n")),
        "probe.rs: the strict sentence above the strict policy"
    );
    assert!(
        probe.contains(&format!(
            "/// {PROBE_RESIDUAL}\n///\n/// The platform's start policy:"
        )),
        "probe.rs: the residual above the start policy"
    );
    for text in [PROBE_RESIDUAL, PROBE_STRICT] {
        assert_eq!(probe.matches(text).count(), 1, "probe.rs: {text}");
    }
    assert!(
        platforms.contains(&format!(
            "  runner's current macOS, not on those versions.\n  {CARRY_PLATFORMS}\n  - {PROBE_OPERATOR}\n"
        )),
        "supported-platforms.md: the operator sentence under macOS minimums"
    );
}

// Lane CARRY of 0.11.3, ruling 3 PART W: the texts of its fix round, each verbatim from its
// reader (`carry-review/ruling-texts/fix-round/`).
/// Vesper's answer 7a, section 3: `docs/reference/commands.md`, the listing after a command that can run a hook (KI-468).
const CARRY_K1: &str = "During patch acquisition, DDF checks the Git configuration again after each command that can run a hook. If the command times out, or if less than one second remains when DDF prepares the check after a command that finished in time, the listing gets up to one second from its own start. Otherwise it uses the rest of the read's time. A listing that finishes before the ordinary deadline consumes no extension and work may continue. One listing per top-level acquisition look may complete at or after that deadline; after it does, the look starts no further Git command that can run a hook. A clear listing preserves the command's result, including a timeout. A hook definition, a malformed listing or a listing that does not complete stops the read without a review. In a Stop, time spent on the listing counts against the shared deadline for looking at trees.";
/// Her answer 7a, section 3: `SECURITY.md`, the listing after such a command (KI-451, KI-468).
const CARRY_K2: &str = "Every acquisition command that can run a hook requires a configuration listing after it starts, including when the command times out (KI-451, KI-468). The listing follows the command and uses the same admitted Git, environment, directory and 1 MiB output cap. If the command timed out, DDF gives the listing a separate one-second deadline (`POST_TIMEOUT_LISTING_ALLOWANCE`). If the command ended in time, DDF uses the ordinary read deadline when at least one second remains. With less time left, including when that deadline has just passed, DDF gives that listing up to one second from its own start. Completing before the ordinary deadline consumes no extension. Completing at or after it consumes the top-level acquisition look's one extension, after which that look starts no later Git command that can run a hook. A clear listing keeps the command's own result, including its timeout (for a binary second reading, the documented `unread`). A hook definition (`ConfigurationHook`), a malformed listing (`ConfigurationUnreadable`) or a listing that cannot start or complete within its time and output limits, be read or be waited for (`ConfigurationUnchecked`) refuses the read without an answer. A listing before a command that never started keeps its own error.";
/// Her answer 7a, section 3: `SECURITY.md`, the first sentence group of the one extension per look.
const CARRY_K3: &str = "Each top-level acquisition look can consume at most one separate one-second listing extension, whether the command timed out or finished in time. Selecting the one-second deadline does not consume the extension when the listing completes before the ordinary deadline; work may continue and a later listing may select it again. A listing that completes at or after the ordinary deadline consumes it. No later Git command that can run a hook starts in that look, including from another helper read; commands that cannot run a hook remain subject to the ordinary deadline. Related helper reads share an explicit private allowance scope.";
/// Her answer 7a, section 3: the changed behaviour of KI-468 in `[Unreleased]`.
const CARRY_K4: &str = "- **Changed behaviour (KI-468).** A Git command could finish in time but leave too little time for its required configuration listing. That could block an entire Stop during the submodule check. If less than one second remains when DDF prepares the listing, it now gives that listing up to one second from its own start. A listing that still completes before the ordinary deadline consumes no extension and work may continue. One listing per top-level acquisition look may complete at or after that deadline; after it does, the look starts no further Git command that can run a hook. A hook definition, a malformed listing or an incomplete listing still prevents an answer.";
/// Astra's Q-A as her answer 7 settled it: `SECURITY.md`, Apple Git's admission.
const CARRY_QA: &str = "Only Linux builds with held-directory support can admit an Apple Git version line (`git version X.Y.Z (Apple Git-N)`), and only with an upstream base below 2.54. DDF runs `git version` to identify the build. On other systems the strict policy refuses Apple Git before starting Git in a probe repository or running the requested repository command. On Linux, the probe starts Git through the held directory’s `/proc/self/fd/N` path with `HOME=/dev/null`. If DDF cannot resolve that path to the held directory, the probe refuses. In two fresh repositories outside the allowed roots, a filesystem `post-index-change` hook must run and the same canary defined as a configuration hook must stay silent. DDF rechecks the version line and caches successful evidence for the absolute executable and exact line within the process. This behavioural check cannot rule out a different vendor implementation that the probe does not exercise. The refusal of static `hook.*.command` or `.event` definitions still applies. DDF refuses all other vendor builds.";
/// Astra's Q-B: the admission module's list item for Apple Git.
const CARRY_QB: &str = "//! - Apple Git (`git version X.Y.Z (Apple Git-N)`): eligible only on Linux with held-directory\n//!   support and a base below 2.54. Admission requires [`apple_probe`] and an unchanged version\n//!   line. Other systems refuse Apple Git. Every other vendor suffix refuses.";
/// Astra's Q-C: the opening of `apple_probe`'s documentation.
const CARRY_QC: &str = "/// Check Apple Git at `exe`. On systems other than Linux the strict policy refuses before\n/// creating a probe repository or starting a probe Git command. The caller may already have\n/// run `git version`. On Linux with held-directory support, the probe uses a new directory\n/// under `parent` and starts Git through the held working directory’s `/proc/self/fd/N` path.";
/// Astra's Q-D: the changed behaviour of KI-461 in `[Unreleased]`.
const CARRY_QD: &str = "- **Changed behaviour (KI-461).** On macOS, DDF now refuses Apple Git for Git-backed operations, including direct file comparisons. DDF can still run `git version` to identify Git. With Apple Git selected, `agent check` exits 3, the standard Claude Stop hook blocks when it reaches this refusal, and `deploy doctor` warns on its Git row. Reading a patch with `--stdin-patch` still works. Put an audited non-Apple Git first on the controlled `PATH` used to launch DDF. Normal admission checks still apply.";
/// Her answer 7: the comment above `STRICT_REFUSAL`.
const CARRY_PROBE_COMMENT: &str =
    "/// Reason reported when the strict policy prevents the capability probe from starting.";
/// Astra's addition as her answer 7 settled it: the platforms reference, before the operator sentence.
const CARRY_PLATFORMS: &str = "- On macOS, DDF refuses Apple Git for Git-backed operations. Git-free commands such as `--stdin-patch` remain available.";
/// Astra's three probe strings as her answer 7 settled them: `STRICT_REFUSAL`.
const CARRY_STRICT: &str = "this system cannot start Git from the held scratch directory under the strict policy, so DDF did not run the probe";
/// `MISMATCH_BEFORE`.
const CARRY_BEFORE: &str = "DDF could not confirm the scratch directory’s identity before the next probe command, so it did not start that command";
/// `MISMATCH_AFTER`.
const CARRY_AFTER: &str = "DDF could not confirm the scratch directory’s identity after the probe command attempt, so it discarded the result";
/// Astra's addition: the comment of the off-Linux member of `tests/git_admission.rs`.
const CARRY_CLI_COMMENT: &str = "/// Lane CARRY, Q-V2. Off Linux the strict policy refuses the eligible Apple line after\n/// version identification. The stand-in records no probe or repository Git command.\n/// RPC returns an error without a result. MCP returns a tool error. Council may shorten\n/// the refusal. The Git row of `deploy doctor` warns. An audited non-Apple line passes\n/// admission at each tested door. The Git-free patch read still answers.";

/// Lane CARRY of 0.11.3, ruling 3 PART W: each text of its fix round byte for byte in its place
/// (Vesper's answers 7 and 7a; Astra's rows Q-A to Q-D and her three additions). The KI-468 member
/// sentence of `SECURITY.md` is the lane's amendment of her answer 7's sentence, in its member
/// names only.
#[test]
fn lane_carry_fix_round_texts_stand_in_their_places() {
    let commands = repo_text("docs/reference/commands.md");
    let security = repo_text("SECURITY.md");
    let changelog = repo_text("CHANGELOG.md");
    let admission = repo_text("crates/deep-diff-forge-core/src/git_admission.rs");
    let probe = repo_text("crates/deep-diff-forge-core/src/git_admission/probe.rs");
    let platforms = repo_text("docs/reference/supported-platforms.md");
    let cli_tests = repo_text("crates/deep-diff-forge-cli/tests/git_admission.rs");
    let members = "KI-468 is covered by `an_in_time_listing_cut_by_the_reads_deadline_has_the_allowance_once`, `a_definition_at_the_allowance_listing_is_the_answer`, `an_allowance_listing_that_does_not_complete_refuses_with_no_answer`, `an_allowance_listing_not_in_gits_form_is_unreadable`, `a_status_with_more_than_a_second_left_takes_no_allowance`, `a_listing_that_completes_before_the_deadline_consumes_no_extension`, `a_listing_that_completes_past_the_deadline_consumes_the_extension`, `the_second_keyed_read_of_a_look_whose_extension_is_consumed_starts_nothing`, `a_timed_out_command_s_clear_listing_consumes_the_look_s_extension`, `one_look_s_status_and_submodule_walk_share_one_extension` and `a_slow_listing_after_a_submodule_status_keeps_the_256_answer_and_a_hook_or_an_overlong_one_holds`. The control is `out_of_ordinary_time_leaves_commands_that_cannot_run_a_hook`. The Linux surface check is `an_in_time_second_reading_whose_allowance_listing_does_not_complete_gives_no_answer_at_any_surface`.";
    let placed: [(&str, &str, String); 14] = [
        (
            "commands.md",
            &commands,
            format!("\n{CARRY_K1} A binary section stays\n"),
        ),
        (
            "SECURITY.md",
            &security,
            format!("\n  {CARRY_K2} Members: `"),
        ),
        (
            "SECURITY.md",
            &security,
            format!("_by_at_most_the_listing_allowance`. {members}\n"),
        ),
        (
            "SECURITY.md",
            &security,
            format!("\n  {CARRY_K3} In a Stop that looks at several trees,"),
        ),
        (
            "SECURITY.md",
            &security,
            format!(
                "sanitized and bounded.\n  {CARRY_QA} The selected Git\n  executable and its truthful version are operator-trusted.\n"
            ),
        ),
        (
            "CHANGELOG.md",
            &changelog,
            format!(
                "## [Unreleased]\n\n### Changed behaviour (KI-468 and KI-461)\n\n{CARRY_K4}\n{CARRY_QD}\n\n"
            ),
        ),
        (
            "git_admission.rs",
            &admission,
            format!("\n{CARRY_QB}\n//! - a pre-release"),
        ),
        (
            "git_admission.rs",
            &admission,
            format!("\n{CARRY_QC}\n///\n/// 1. in a new repository"),
        ),
        (
            "probe.rs",
            &probe,
            format!(
                "\n{CARRY_PROBE_COMMENT}\npub const STRICT_REFUSAL: &str = \"{CARRY_STRICT}\";\n"
            ),
        ),
        (
            "probe.rs",
            &probe,
            format!("\npub const MISMATCH_BEFORE: &str = \"{CARRY_BEFORE}\";\n"),
        ),
        (
            "probe.rs",
            &probe,
            format!("\npub const MISMATCH_AFTER: &str = \"{CARRY_AFTER}\";\n"),
        ),
        (
            "supported-platforms.md",
            &platforms,
            format!("\n  {CARRY_PLATFORMS}\n  - To use Git-backed"),
        ),
        (
            "tests/git_admission.rs",
            &cli_tests,
            format!("\n{CARRY_CLI_COMMENT}\n#[cfg(not(target_os = \"linux\"))]\n"),
        ),
        ("SECURITY.md", &security, CARRY_K2.to_owned()),
    ];
    for (file, text, place) in &placed {
        assert_eq!(
            text.matches(place.as_str()).count(),
            1,
            "{file}: not once in its place: {place}"
        );
    }
    for text in [CARRY_K2, CARRY_K3, CARRY_QA, members] {
        assert_eq!(
            security.matches(text).count(),
            1,
            "SECURITY.md: not exactly once: {text}"
        );
    }
}

/// Lane CARRY of 0.11.3, ruling 3 PART W: none of the strings its fix-round texts replaced, nor the
/// earlier forms a reader's later answer superseded, anywhere in the file that held or would have
/// held it.
#[test]
fn lane_carry_fix_round_replaced_strings_are_gone() {
    let commands = repo_text("docs/reference/commands.md");
    let security = repo_text("SECURITY.md");
    let changelog = repo_text("CHANGELOG.md");
    let admission = repo_text("crates/deep-diff-forge-core/src/git_admission.rs");
    let probe = repo_text("crates/deep-diff-forge-core/src/git_admission/probe.rs");
    let cli_tests = repo_text("crates/deep-diff-forge-cli/tests/git_admission.rs");
    // The superseded strings, each with the file that held it or would have held it, compared
    // with the file's whitespace joined (a wrapped sentence is found whole).
    let gone: [(&str, &str, &str); 14] = [
        (
            "commands.md",
            &commands,
            "DDF gives its required post-command configuration listing a separate one-second allowance, at most once per read",
        ),
        (
            "SECURITY.md",
            &security,
            "Every command classed as able to run a hook has its listing after it",
        ),
        (
            "SECURITY.md",
            &security,
            "Each acquisition read can start at most one separate post-timeout listing",
        ),
        (
            "SECURITY.md",
            &security,
            "Each acquisition read can use at most one separate one-second listing allowance",
        ),
        (
            "SECURITY.md",
            &security,
            "DDF records the in-time allowance by absolute deadline",
        ),
        (
            "SECURITY.md",
            &security,
            "a_read_that_took_the_allowance_starts_no_later_command_that_can_run_a_hook",
        ),
        (
            "SECURITY.md",
            &security,
            "is admitted only after a capability probe, once per process for its absolute executable and exact line",
        ),
        (
            "SECURITY.md",
            &security,
            "Every other vendor build is refused.",
        ),
        (
            "CHANGELOG.md",
            &changelog,
            "it now gives that listing the same one-second allowance used after a timeout, at most once per read",
        ),
        (
            "git_admission.rs",
            &admission,
            "with an upstream base below 2.54: admitted",
        ),
        (
            "git_admission.rs",
            &admission,
            "Apple's capability probe (Vesper's answer 3, section 1), for the absolute executable",
        ),
        (
            "probe.rs",
            &probe,
            "strict start policy starts no probe Git",
        ),
        ("probe.rs", &probe, "named another directory"),
        (
            "probe.rs",
            &probe,
            "could not be proved to identify the held directory",
        ),
    ];
    for (file, text, stale) in gone {
        let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            !joined.contains(stale),
            "{file}: a superseded string stands: {stale}"
        );
    }
    assert!(
        !cli_tests.contains("selecting an Apple-family Git makes\n/// every DDF path"),
        "tests/git_admission.rs: the off-Linux member's superseded comment stands"
    );
}

/// Lane CARRY of 0.11.3, ruling 4 (the closing; Vesper's answers 8, 8a and 8b): the KI-451
/// sentence of her answer 8 section A in place of the "at most once per read" sentence, in
/// `CHANGELOG.md` and in the release notes' R77; "required" for "ordinary" in the KI-451 entry
/// after a completed command (`CHANGELOG.md` and R78; her section D); the sentence on failing to
/// read or update the scope gone from `SECURITY.md` (her answer 8b point 3).
#[test]
fn lane_carry_closing_texts_stand_and_what_they_replaced_is_gone() {
    const KI451: &str = "When a Git command that can run a hook times out during patch acquisition, DDF gives its required post-command configuration listing up to one second from the listing's own start. A clear listing that finishes at or after the ordinary deadline consumes the one extension shared by all helper reads in that top-level acquisition look. The look then starts no further Git command that can run a hook.";
    const REQUIRED: &str = "When an event-capable Git command completes but its required post-command configuration listing fails to launch";
    let security = repo_text("SECURITY.md");
    let changelog = repo_text("CHANGELOG.md");
    let notes = repo_text("docs/release-notes/0.11.2.md");
    let placed: [(&str, &str, String); 4] = [
        (
            "CHANGELOG.md",
            &changelog,
            format!("still return a review. {KI451} A clear listing preserves"),
        ),
        (
            "release notes R77",
            &notes,
            format!("still return a review. {KI451} A clear listing preserves"),
        ),
        (
            "CHANGELOG.md",
            &changelog,
            format!("after a completed command.** {REQUIRED}"),
        ),
        (
            "release notes R78",
            &notes,
            format!("(CFGHOOK, KI-451) {REQUIRED}"),
        ),
    ];
    for (file, text, place) in &placed {
        assert_eq!(
            text.matches(place.as_str()).count(),
            1,
            "{file}: not once in its place: {place}"
        );
    }
    let gone: [(&str, &str, &str); 7] = [
        ("CHANGELOG.md", &changelog, "at most once per read"),
        ("release notes", &notes, "at most once per read"),
        ("SECURITY.md", &security, "at most once per read"),
        (
            "CHANGELOG.md",
            &changelog,
            "its ordinary post-command configuration listing",
        ),
        (
            "release notes",
            &notes,
            "its ordinary post-command configuration listing",
        ),
        (
            "SECURITY.md",
            &security,
            "Failure to read or update that scope refuses later hook-capable work.",
        ),
        (
            "CHANGELOG.md",
            &changelog,
            "### Changed behaviour (lane CARRY, KI-468 and KI-461)",
        ),
    ];
    for (file, text, stale) in gone {
        let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            !joined.contains(stale),
            "{file}: a superseded string stands: {stale}"
        );
    }
}
