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
    (
        "deep-diff-forge-core/src/descriptors.rs",
        "end_as",
        "the restarted controller's own code (each refusal its own door's), or 128 + its signal after the signal itself (lane PDOOR)",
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
        "what Git reads under the root for the selection; outside the root, Git read it: files the repository's configuration names (L2a), and before the look, files its first Git process reads through a link (L2b); a hard link under the root (L2c). The look covers the repository's own Git directories in every selection (it opens and lists the directories under them, an absorbed submodule's among them) and, before a working-tree read, the Git directory of each submodule with a `.git` entry (since C2.8). Only a working-tree read reads a submodule's HEAD, and a working-tree answer can carry the changed submodule's HEAD (0.9.0 to 0.11.1 put an outside HEAD's commit id in one, measured). A submodule Git directory this server cannot verify (outside the allowed roots, reached through a symbolic link above the gitlink's entry, named by a `.git` entry in a form it does not read as Git reads it, holding a symbolic link, a FIFO or a device, or not looked through within its bounds) refuses the working-tree read. A gitlink is told by its mode's type bits, whatever its other bits, as Git decides it (since lane STREAM); a regular file or a symbolic link of the index whose working-tree entry has become a directory, with no symbolic link on the way to it, is looked at as a submodule too; an index entry of any other type refuses the working-tree read (0.11.1 and the earlier commits of 0.11.2 put an outside HEAD's commit id in a working-tree answer through a gitlink of mode 160755 and through a tracked file replaced by such a directory, measured). An index entry marked assume-unchanged or skip-worktree is looked at too, although Git's working-tree comparison does not examine it: where such an entry's working-tree path is a directory whose `.git` leads outside the roots or cannot be verified, the read is refused (0.11.1 answered). A gitlink whose working-tree entry is a regular file or a symbolic link, or lies under a regular file, is not looked at (since C2.8b). Git can open a regular file that replaced the entry and include its contents in the diff; it does not descend into that file as a submodule. For a symbolic link at the entry Git reads the link's text and nothing through the link. Where a regular file stands above the entry, a read with untracked files can read that file as an untracked file. Measured with Git 2.56.1. These entry-type decisions describe the tree as it stood when it was looked at (L3b). A working-tree review is refused when a submodule Git directory that requires a separate walk contains a reftable/tables.list entry. An absorbed submodule under an already walked directory can be answered. Staged and range skip the submodule-specific check. Their initial repository walk can enumerate an absorbed submodule's Git directory and can refuse the request. In the measured cases these selections did not open the submodule's HEAD. A working-tree read lists the whole index (`git ls-files --stage`) as a stream (since lane STREAM; before, a listing over 64 MiB was refused, \"Git output exceeds the 67108864-byte budget\"); a record over 64 MiB or not in the form Git writes, or more kept than a cap below, refuses the read. The reader holds one record of at most 64 MiB at a time. The front-coded paths selected for the submodule look are separately capped at 64 MiB, and the tracked-directory tree is capped at 64 MiB by its names/nodes/slots accounting. Transient buffers, allocator capacity and the directory-type cache are additional bounded memory. The selected paths include gitlinks and regular-file or symlink index entries whose working-tree entries Git will examine as directories, and such entries marked assume-unchanged or skip-worktree, which Git does not examine. Before any Git command that compares content, the directories on the way to every path the read compares are looked at by `lstat` (since C2.10): a symbolic link among them that resolves outside the roots, or does not resolve, refuses the read; Git opens `<directory>/.gitattributes` through such a link in every selection (0.11.1 read it, measured). A directory on the way that cannot be looked at (a path of 4,096 bytes or more by its absolute name among them) refuses the read as not looked at. With untracked files, a listed untracked symbolic link that resolves to a FIFO refuses the read; a listed path that is found to be a FIFO when its type is looked at also refuses: `git diff --no-index` reads either as a pipe (0.11.1 put the bytes a writer sent into an outside FIFO in an answer, measured). A FIFO already present in the work tree is not listed by Git and is absent from the answer; it is not opened. A link to anything else is shown as its own text, except a link to a directory, which is refused as before (since C2.10). A listed untracked entry whose type cannot be read refuses the read as not looked at. With untracked files, the directories Git's untracked listing probes, and the tracked directories on the way, are looked at for a `.git` first, and one that leads outside the roots (it, the Git directory it names, that directory's `commondir`, `objects`, `refs`) or does not resolve refuses the read, as does a nested Git directory whose `HEAD` is neither a regular file nor a link or whose `commondir` is not a regular file: Git's listing reads a nested repository's `HEAD` there (since C2.10; 0.11.1 read an outside one, measured). An unignored untracked directory whose metadata cannot be inspected can refuse the whole read. Ignore that directory, review tracked changes only, or restore the intended search permissions.",
        "no program the repository's configuration defines; the user's protected filters run where its attributes choose them (row 9)",
        "the index's cached stat data, and a shared split-index file's modification time (L2d)",
        "the review; a refusal names the path as sent and a kind of directory; Git's own words are not repeated",
        "the operator's roots",
        "stated limits L2a, L2b, L2c, L2d, L2e",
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
const THREAT_LIMITS: [&str; 16] = [
    "- **L2a** (row 2): files the repository's configuration names outside the root (`include.path`, `core.attributesFile`, `core.excludesFile`, `diff.orderFile`) are read by Git; their words are not in an answer, and they can influence it. Open until Git is confined.",
    "- **L2b** (row 2): the static look refuses a symbolic link, a FIFO or a device under the Git directory and the common directory, a `.git` that is a link, and a Git directory that contains a `reftable/tables.list` entry (the enumerated layouts; \"Repository reads are opt-in\", below). A socket is let through: it cannot be opened as a file, and Git's file-system monitor is switched off; a socket at an unused path did not affect the measured answers; at a path Git reads, the Git operation can fail. The look covers the repository's own Git directories in every selection (it opens and lists the directories under them, an absorbed submodule's among them) and, before a working-tree read, the Git directory of each submodule with a `.git` entry (since C2.8). Only a working-tree read reads a submodule's HEAD, and a working-tree answer can carry the changed submodule's HEAD (0.9.0 to 0.11.1 put an outside HEAD's commit id in one, measured). A submodule Git directory this server cannot verify (outside the allowed roots, reached through a symbolic link above the gitlink's entry, named by a `.git` entry in a form it does not read as Git reads it, holding a symbolic link, a FIFO or a device, or not looked through within its bounds) refuses the working-tree read. A gitlink is told by its mode's type bits, whatever its other bits, as Git decides it (since lane STREAM); a regular file or a symbolic link of the index whose working-tree entry has become a directory, with no symbolic link on the way to it, is looked at as a submodule too; an index entry of any other type refuses the working-tree read (0.11.1 and the earlier commits of 0.11.2 put an outside HEAD's commit id in a working-tree answer through a gitlink of mode 160755 and through a tracked file replaced by such a directory, measured). An index entry marked assume-unchanged or skip-worktree is looked at too, although Git's working-tree comparison does not examine it: where such an entry's working-tree path is a directory whose `.git` leads outside the roots or cannot be verified, the read is refused (0.11.1 answered). A gitlink whose working-tree entry is a regular file or a symbolic link, or lies under a regular file, is not looked at (since C2.8b). Git can open a regular file that replaced the entry and include its contents in the diff; it does not descend into that file as a submodule. For a symbolic link at the entry Git reads the link's text and nothing through the link. Where a regular file stands above the entry, a read with untracked files can read that file as an untracked file. Measured with Git 2.56.1. These entry-type decisions describe the tree as it stood when it was looked at (L3b). A working-tree review is refused when a submodule Git directory that requires a separate walk contains a reftable/tables.list entry. An absorbed submodule under an already walked directory can be answered. Staged and range skip the submodule-specific check. Their initial repository walk can enumerate an absorbed submodule's Git directory and can refuse the request. In the measured cases these selections did not open the submodule's HEAD. A working-tree read lists the whole index (`git ls-files --stage`) as a stream (since lane STREAM; before, a listing over 64 MiB was refused, \"Git output exceeds the 67108864-byte budget\"); a record over 64 MiB or not in the form Git writes, or more kept than a cap below, refuses the read. The reader holds one record of at most 64 MiB at a time. The front-coded paths selected for the submodule look are separately capped at 64 MiB, and the tracked-directory tree is capped at 64 MiB by its names/nodes/slots accounting. Transient buffers, allocator capacity and the directory-type cache are additional bounded memory. The selected paths include gitlinks and regular-file or symlink index entries whose working-tree entries Git will examine as directories, and such entries marked assume-unchanged or skip-worktree, which Git does not examine. Before the look, the server's first Git process reads the repository's control files (`.git`, `HEAD`, `commondir`, `config` with its includes, `config.worktree`) through such a link; its answer is three directories, each checked. Layouts the look does not enumerate stay open until Git is confined. On 0.11.1, `objects` and `refs` as links to a repository outside the root put its history in a range and a working-tree answer, and an `index` that is a link had a working-tree read refresh the file outside (measured). On macOS, which resolves no path of 1,024 bytes or more, a submodule whose `.git` file or `commondir` names its directory by a joined spelling that long is refused (already observed before C2.8m on the macOS CI image: C2.8b's own check, by the system's path limit). Git can resolve a long `commondir` spelling when the resolved path it builds stays within the system's limit, and does not resolve the target of such a `.git` file (it checks the spelling with `/HEAD` appended): the refusals measured on the macOS CI job, Git's reading from its source.",
    "- **L2c** (row 2): a file under a root is in scope by its name there: an untracked hard link to a file that also has a name outside the roots is read (measured).",
    "- **L2d** (row 2): a working-tree read can have Git refresh the cached stat data of the repository's index, as a plain `git diff` does (\"Repository reads are opt-in\", below). A staged read can update the modification time of a shared split-index file (contents unchanged; measured on 0.11.1, the lane's base and this build). With a sparse index, a `working_tree` review over RPC, MCP or the daemon socket can update existing tree objects' modification times and write a new tree object into the repository's object store. The new object was observed in the changed fixture with Git 2.56.1 on Linux at the lane base and on the 0.11.2 candidate. This sparse-index effect was not measured on 0.11.1, on macOS or with another Git version (KI-412).",
    "- **L2e** (row 2): a FIFO (or another file that blocks on open) at a `.gitattributes` or `.gitignore` inside the repository can hold a read until the 30-second Git limit when its input does not arrive, and the read then ends in the time-out error; nothing outside the roots is read.",
    "- **L3a** (row 3): a filter written into the repository's configuration after the server listed its filters runs (measured).",
    "- **L3b** (row 3): a checked path replaced by a link during a call is read, the answer naming the path under the root (measured). A change of a gitlink entry's type in either direction between the look and Git's read (a regular file or a symbolic link that becomes a directory, or a directory that becomes either) is the same stated limit (since C2.8b). A directory on the way to a compared path that is replaced by a link, or a link there retargeted, between the look and Git's open is read the same way (since C2.10). An untracked link retargeted to a FIFO between the look and Git's read is read the same way (since C2.10). An untracked `.git`, or what it names, changed between the look and Git's listing is read the same way (since C2.10).",
    "- **L4a** (row 4): the roots are the only grant: any client of the server reads every change under them.",
    "- **L4b** (row 4): over stdio a request has no deadline of its own; each Git call of a `review_change` has 30 s.",
    "- **L5a** (row 5): a confined agent that can write under a root can use rows 2 and 3 to have the server read or run what the agent itself cannot.",
    "- **L6a** (row 6): links inside the project's Git directory are followed by the hooks' Git, for reads and for the index's refresh, which rewrites the file an `index` link points at (measured: a stop and `agent check`, 0.11.1 and this build; `an_index_link_outside_the_workspace_is_rewritten_by_a_stop_as_stated`). With `objects` and `refs` linked to a repository outside the workspace, that repository's history is the project's to the hooks: a session's start and its stops name its commits by their ids, the project's records under the Git common directory (`ledger.jsonl`, `policy.jsonl`) keep those ids, the judge is given that repository's content in the patch and the policy at that repository's commit, and staging refreshes the modification times of existing objects in the object store the `objects` link names. A checked-out submodule whose `.git` names a Git directory outside the workspace puts that directory's `HEAD` into the patch given to the judge, not into a hook's message: the hooks do not run the look `review_change` runs. The patch lies in the stop's scratch directory while the stop runs: in the user's state directory since 0.11.2 (`deep-diff-forge/scratch`), under the Git common directory before. At normal exit the hook attempts to remove its scratch directory. Interruption or cleanup failure can leave the patch there. A later scratch allocation examines up to 4,096 entries in each applicable directory and attempts to remove eligible stale scratch. (\"Hook work budgets\" in [the agent hooks reference](docs/reference/agent-hooks.md); measured on 0.11.1 and this build; `links_inside_the_git_directory_are_followed_by_the_hooks_as_stated`.)",
    "- **L6f** (row 6): a process that rewrites the repository's configuration while a hook runs can have its filter run by the hook's Git.",
    "- **L6g** (row 6): files the repository's configuration names outside the workspace (`include.path`, `core.attributesFile`, `diff.orderFile`) are read by the hooks' Git; their words are not in a hook's message, and they can influence it (measured for each key with a FIFO there, which held the hooks' Git until a hook's time ran out, on 0.11.1 and this build; `core.excludesFile` named there was not read by a hook). Open until Git is confined.",
    "- **L7a** (row 7): an agent that runs as the user can edit everything the hooks read and keep; the hooks guard against honest mistakes (\"Not a boundary\", under Agent hooks).",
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

/// Lane MACX (KI-454), Vesper's answer 0, Q9: her four shipped texts, byte for byte.
// Superseded by lane GDOOR (KI-457): Vesper's GDOOR answer 1, section 1.
const MACX_SECURITY: &str = GDOOR_SECURITY;
const MACX_RELEASE_NOTE: &str = r"On systems other than Linux, `council prepare`, `status`, `review`, `gate`, `import`, `export-tuicr`, and `import-tuicr` now refuse before starting any program; help and `example` remain available. This fail-closed restriction closes KI-454, in which concurrent same-number `/dev/fd` lookup on macOS could make the controller omit its sole live inherited descriptor and pass that descriptor to a provider. Linux remains admitted with the descriptor limits stated in SECURITY.md.";
const MACX_COMMAND_REFERENCE: &str = r"Council help and `council example` remain available on all supported systems. The other seven council subcommands require Linux, including both tuicr commands without `--execute`. Off Linux, once the CLI has parsed startup options and handled help, those subcommands exit 4 before starting any program. The diagnostic is `council: this operation requires Linux because the council cannot ensure inherited descriptors are closed on this system; no program was started`.";
// Superseded by lane GDOOR (KI-457): Vesper's GDOOR answer 0, section 5(b), row 60.
const MACX_ROW_60: &str = GDOOR_ROW_60;

/// Lane MACX (KI-454), Vesper's answer 0, Q10, member 8: the exact diagnostic, the platform table
/// (the council's commands other than `example` are the seven the texts name), the SECURITY
/// limit, the release-note change and the row-60 replacement, each once in its document.
#[test]
fn macx_council_child_program_texts_are_shipped_and_the_categorical_claims_are_not() {
    let line = deep_diff_forge_testkit::COUNCIL_OFF_LINUX_LINE;
    let diagnostic = line.strip_prefix("error: ").unwrap();
    assert!(
        MACX_COMMAND_REFERENCE.contains(&format!("`{diagnostic}`")),
        "the command reference does not quote the exact diagnostic"
    );
    // (the binary prints it: the members of `tests/council.rs` run every family)
    assert!(MACX_SECURITY.contains(GDOOR_LIBRARY_LIMIT));
    let security = gdoor_security_as_placed();
    for (document, text, name) in [
        ("SECURITY.md", security.as_str(), "the SECURITY limit"),
        (
            "docs/release-notes/0.11.2.md",
            MACX_RELEASE_NOTE,
            "the release-note change",
        ),
        (
            "docs/reference/commands.md",
            MACX_COMMAND_REFERENCE,
            "the command reference (platform table)",
        ),
        (
            "docs/release-notes/0.11.2.md",
            MACX_ROW_60,
            "the row-60 replacement",
        ),
    ] {
        assert_eq!(
            repo_text(document).matches(text).count(),
            1,
            "{name}: not once in {document}"
        );
    }
    let row_60 = repo_text("docs/release-notes/0.11.2.md")
        .lines()
        .find(|row| row.starts_with("| 60 | "))
        .map(str::to_owned)
        .unwrap();
    assert!(
        row_60.starts_with(&format!("| 60 | {MACX_ROW_60} |")),
        "row 60's change is not the replacement: {row_60}"
    );
    // The platform table: `council --help`'s commands, `example` aside, are the seven the texts
    // name as refused off Linux.
    let (code, help, _) = run(&["council", "--help"], "");
    assert_eq!(code, 0, "council --help");
    let listed: Vec<&str> = help
        .trim_end()
        .split(" | ")
        .map(|form| {
            form.split(' ')
                .find(|word| {
                    !word.is_empty()
                        && !word.starts_with(['[', '<'])
                        && !word.ends_with(']')
                        && *word != "council"
                })
                .unwrap_or_default()
        })
        .collect();
    let seven = [
        "prepare",
        "status",
        "review",
        "gate",
        "import",
        "export-tuicr",
        "import-tuicr",
    ];
    let mut refused: Vec<&str> = listed
        .iter()
        .copied()
        .filter(|name| *name != "example")
        .collect();
    refused.sort_unstable();
    let mut named = seven.to_vec();
    named.sort_unstable();
    assert_eq!(refused, named, "the platform table: help lists {listed:?}");
    assert!(listed.contains(&"example"), "help lists {listed:?}");
    for name in seven {
        assert!(
            MACX_RELEASE_NOTE.contains(&format!("`{name}`"))
                || MACX_RELEASE_NOTE.contains(&format!("`council {name}`")),
            "the release-note change does not name {name}"
        );
    }
}

/// Lane MACX (KI-454), Vesper's answer 0, Q9 and Q10, member 8: neither categorical descriptor
/// sentence is retained in a shipped document ("Do not retain ... for Linux until F closes").
#[test]
fn macx_neither_categorical_descriptor_sentence_is_retained() {
    for (claim, words) in [
        (
            "categorical sentence 1",
            "no program the council starts inherits a controller descriptor",
        ),
        ("categorical sentence 2", "descriptors 0, 1 and 2 only"),
    ] {
        for document in [
            "SECURITY.md",
            "README.md",
            "docs/release-notes/0.11.2.md",
            "docs/reference/commands.md",
            "docs/REVIEW_COUNCIL.md",
            "docs/advisories/DDF-2026-013.md",
        ] {
            assert!(
                !repo_text(document).contains(words),
                "{claim} is retained in {document}: {words:?}"
            );
        }
    }
}

// Lane POSTL of 0.11.2, ruling 3: the KI-468 texts of the fix round, each verbatim from Vesper's
// answer 7a, section 3 (`carry-review/ruling-texts/fix-round/`).
/// `docs/reference/commands.md`, the listing after a command that can run a hook.
const POSTL_K1: &str = "During patch acquisition, DDF checks the Git configuration again after each command that can run a hook. If the command times out, or if less than one second remains when DDF prepares the check after a command that finished in time, the listing gets up to one second from its own start. Otherwise it uses the rest of the read's time. A listing that finishes before the ordinary deadline consumes no extension and work may continue. One listing per top-level acquisition look may complete at or after that deadline; after it does, the look starts no further Git command that can run a hook. A clear listing preserves the command's result, including a timeout. A hook definition, a malformed listing or a listing that does not complete stops the read without a review. In a Stop, time spent on the listing counts against the shared deadline for looking at trees.";
/// `SECURITY.md`, the listing after such a command (KI-451, KI-468).
const POSTL_K2: &str = "Every acquisition command that can run a hook requires a configuration listing after it starts, including when the command times out (KI-451, KI-468). The listing follows the command and uses the same admitted Git, environment, directory and 1 MiB output cap. If the command timed out, DDF gives the listing a separate one-second deadline (`POST_TIMEOUT_LISTING_ALLOWANCE`). If the command ended in time, DDF uses the ordinary read deadline when at least one second remains. With less time left, including when that deadline has just passed, DDF gives that listing up to one second from its own start. Completing before the ordinary deadline consumes no extension. Completing at or after it consumes the top-level acquisition look's one extension, after which that look starts no later Git command that can run a hook. A clear listing preserves the command's result, including a timeout. If a binary file's second reading times out, the file stays `binary_changed` with the established `attribute` label if present, otherwise `unread`. A hook definition (`ConfigurationHook`), a malformed listing (`ConfigurationUnreadable`) or a listing that cannot start or complete within its time and output limits, be read or be waited for (`ConfigurationUnchecked`) refuses the read without an answer.";
/// `SECURITY.md`, the first sentence group of the one extension per look.
const POSTL_K3: &str = "Each top-level acquisition look can consume at most one separate one-second listing extension, whether the command timed out or finished in time. Selecting the one-second deadline does not consume the extension when the listing completes before the ordinary deadline; work may continue and a later listing may select it again. A listing that completes at or after the ordinary deadline consumes it. No later Git command that can run a hook starts in that look, including from another helper read; commands that cannot run a hook remain subject to the ordinary deadline. Related helper reads share an explicit private allowance scope.";

/// Lane POSTL of 0.11.2, ruling 3: each KI-468 text of the fix round byte for byte in its place,
/// the member sentence after the kept member list (her answer 7's sentence, amended by the lane in
/// its member names only), and none of the strings they replaced, nor the granted form her answer
/// 7a superseded, in the file that held or would have held it.
#[test]
fn lane_postl_ki468_texts_stand_and_what_they_replaced_is_gone() {
    let commands = repo_text("docs/reference/commands.md");
    let security = repo_text("SECURITY.md");
    let members = "KI-468 is covered by `an_in_time_listing_cut_by_the_reads_deadline_has_the_allowance_once`, `a_definition_at_the_allowance_listing_is_the_answer`, `an_allowance_listing_that_does_not_complete_refuses_with_no_answer`, `an_allowance_listing_not_in_gits_form_is_unreadable`, `a_status_with_more_than_a_second_left_takes_no_allowance`, `a_listing_that_completes_before_the_deadline_consumes_no_extension`, `a_listing_that_completes_past_the_deadline_consumes_the_extension`, `the_second_keyed_read_of_a_look_whose_extension_is_consumed_starts_nothing`, `a_timed_out_command_s_clear_listing_consumes_the_look_s_extension`, `one_look_s_status_and_submodule_walk_share_one_extension` and `a_slow_listing_after_a_submodule_status_keeps_the_256_answer_and_a_hook_or_an_overlong_one_holds`. The control is `out_of_ordinary_time_leaves_commands_that_cannot_run_a_hook`. The Linux surface check is `an_in_time_second_reading_whose_allowance_listing_does_not_complete_gives_no_answer_at_any_surface`.";
    assert_eq!(
        commands
            .matches(&format!("\n{POSTL_K1} A binary section stays\n"))
            .count(),
        1,
        "commands.md: the KI-468 text not once in its place"
    );
    for place in [
        format!("\n  {POSTL_K2} {SPAWNF_SECURITY} A Git command refused before launch"),
        format!("_by_at_most_the_listing_allowance`. {members}\n"),
        format!("\n  {POSTL_K3} In a Stop that looks at several trees,"),
    ] {
        assert_eq!(
            security.matches(&place).count(),
            1,
            "SECURITY.md: not once in its place: {place}"
        );
    }
    for (file, text, stale) in [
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
        ("SECURITY.md", &security, "the documented `unread`"),
        (
            "SECURITY.md",
            &security,
            "A listing before a command that never started keeps its own error",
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
    ] {
        assert!(
            !text.contains(stale),
            "{file}: a superseded string stands: {stale}"
        );
    }
}

// Lane POSTL of 0.11.2, brief 4: what the two documents say of a hook's time, each paragraph
// verbatim from Astra's report 4 (`postl-review/ruling-texts/merge-5/`). The first two of the hooks',
// the first of the stop's and the notes' are since KI-504 those of her report 2 on the words
// (`words-a/ruling-texts/astra-report-2/`, texts 1b, 1c and 1d), the first of each as her report 5
// has it (`astra-report-5/`, section 1).
/// `docs/reference/agent-hooks.md`, "Hook work budgets."
const POSTL_TIME_HOOKS: [&str; 3] = [
    "A stop budgets 45 seconds for Git, hashing the rankers and all runs of the judge across all trees and commits. Advice has 4 seconds and a session start has 8. Before any of these budgets starts, DDF can check up to two directories. In each directory, Git discovery and the configuration listing start separate 20-second budgets. If discovery runs `git version`, the first call gets up to 10 seconds or the time left for discovery, whichever is shorter. When Apple Git needs a capability probe, each Git command in the probe gets its own 10-second limit, as does the second `git version` after a successful probe. The discovery deadline does not limit those additional commands. The client is configured to wait 60 seconds for a stop, 5 for advice and 10 for a session start. Its wait can already be running during the Linux startup check, a restart and the initial Git checks.",
    "Most steps draw on the time left. When checking for uncommitted work, DDF gives `git status` a time limit. If the status is clean, the submodule walk starts a new deadline with the full time originally given to the status. During patch acquisition, DDF must list the Git configuration after a Git command that can run a hook. If the command times out or less than one second remains when DDF prepares the listing, the listing gets up to one second from its own start. All helper reads in one top-level acquisition look, including the status and the walk, share one extension. A listing that finishes before its phase's ordinary deadline leaves the extension available. One that finishes at or after that deadline uses it, and that look starts no further Git command that can run a hook. Time spent on the walk and the listing leaves less time for other trees and can eat into the stop's reserve.",
    "Process startup, waiting, termination, cleanup and scheduling can add elapsed time. The client can time out and drop the response, even with the configured five-second wait for advice.",
];
/// `SECURITY.md`, "A stop's work budget."
const POSTL_TIME_STOP: [&str; 2] = [
    "Git, the helper that hashes the rankers and every judge run across all working trees share an ordinary 45-second budget. Before it starts, DDF can check up to two directories. In each directory, Git discovery and the configuration listing start separate 20-second budgets. If discovery runs `git version`, the first call gets up to 10 seconds or the time left for discovery, whichever is shorter. When Apple Git needs a capability probe, each Git command in the probe gets its own 10-second limit, as does the second `git version` after a successful probe. The discovery deadline does not limit those additional commands. Most later steps draw on the time left. In a check for uncommitted work, a clean `git status` can be followed by a submodule walk with a fresh deadline for the full time originally given to the status. During patch acquisition, a Git command that can run a hook requires a configuration listing afterwards. If the command times out or less than one second remains when DDF prepares the listing, the listing gets up to one second from its own start. All helper reads in a top-level acquisition look, including the status and the walk, share one extension. A listing that finishes before its phase's ordinary deadline leaves the extension available. One that finishes at or after that deadline uses it, and that look starts no further Git command that can run a hook. The walk and the listing can leave less time for other trees and use up the stop's reserve.",
    "The client is configured to wait 60 seconds. `agent doctor --gate` rejects a registered stop timeout below 50 seconds. Startup checks, a restart, process overhead, cleanup and scheduling can add elapsed time, so the client can still time out and drop the response.",
];
// Brief 5: four sentences verbatim from Vesper's report 6 (the same directory).
/// The last sentence but one of both texts.
const POSTL_TIME_WRITE_TURN: &str = "A wait for the state-directory write turn has a minimum even after the ordinary work deadline has passed.";
/// The last sentence of the text in `docs/reference/agent-hooks.md`.
const POSTL_TIME_HOOKS_POINTER: &str =
    "See the detailed acquisition-listing rule in `SECURITY.md`, “Residual risks and non-goals.”";
/// The last sentence of the text in `SECURITY.md`.
const POSTL_TIME_STOP_POINTER: &str =
    "See the detailed acquisition-listing rule under “Residual risks and non-goals” below.";
/// `docs/release-notes/0.11.2.md`, before the exclude file's limits.
const POSTL_TIME_NOTES: &str = "Before a hook's ordinary work budget starts, DDF can check up to two directories. In each directory, Git discovery and the configuration listing start separate 20-second budgets. If discovery runs `git version`, the first call gets up to 10 seconds or the time left for discovery, whichever is shorter. When Apple Git needs a capability probe, each Git command in the probe gets its own 10-second limit, as does the second `git version` after a successful probe. The discovery deadline does not limit those additional commands. Most later subprocess limits derive from the time left. After a clean `git status`, the submodule walk starts a fresh deadline with the full time originally given to the status. The two phases share the top-level acquisition look's one extension for required post-command configuration listings, described after R78 and in K16. These budgets do not bound elapsed time.";

/// Lane POSTL of 0.11.2, briefs 4 and 5: the texts byte for byte between the words before them and
/// the sentence they stand before, and in none of the files, however its lines are broken, an
/// absolute sentence they replaced, nor since KI-504 an absolute phrase its texts displaced.
#[test]
fn lane_postl_time_statements_stand_and_what_they_replaced_is_gone() {
    let hooks = repo_text("docs/reference/agent-hooks.md");
    let security = repo_text("SECURITY.md");
    let notes = repo_text("docs/release-notes/0.11.2.md");
    for (file, text, place) in [
        (
            "agent-hooks.md",
            &hooks,
            format!(
                "\n- **Hook work budgets.** {} {POSTL_TIME_WRITE_TURN} {POSTL_TIME_HOOKS_POINTER}\n  The exclude-file read rejects",
                POSTL_TIME_HOOKS.join("\n  ")
            ),
        ),
        (
            "SECURITY.md",
            &security,
            format!(
                "\n- **A stop's work budget.** {} {POSTL_TIME_WRITE_TURN} {POSTL_TIME_STOP_POINTER}\n  Before, the steps' own limits",
                POSTL_TIME_STOP.join("\n  ")
            ),
        ),
        (
            "release notes",
            &notes,
            format!("patch crate's tests). {POSTL_TIME_NOTES} The exclude-file read rejects"),
        ),
    ] {
        assert_eq!(
            text.matches(&place).count(),
            1,
            "{file}: not once in its place: {place}"
        );
        let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
        for stale in [
            "never a limit of its own on top",
            "advice has 4 of 5 and a start 8 of 10",
            "Each step is given the time that is left.",
            "The subprocess steps share the hook's deadline.",
            // (KI-504)
            "One deadline for each hook",
            "**A stop has one deadline.**",
            "Each step normally gets only the time left.",
            "a stop's time (45 seconds in all",
            "each within the stop's 45 seconds",
            "all within the stop's time (45 seconds less four",
            "One limit: 45 seconds for everything",
            "6 seconds together; one `git status` may take half of what is left of them",
            "no stop takes longer than the 45",
            "Ordinary subprocess time limits derive from the hook's remaining work budget",
            // (the fix round of KI-504)
            "in six seconds of their own",
            "all six when it is the only other tree",
            "the six seconds a stop has for looking",
            "all six for a single other tree",
            "Git discovery (including the version check)",
            "one `git status` of at most 2 seconds says",
            "From a linked tree with nothing else to judge: 30 seconds",
        ] {
            assert!(
                !joined.contains(stale),
                "{file}: a superseded string stands: {stale}"
            );
        }
    }
}

/// Lane POSTL of 0.11.2, ruling 1 (its one fix round; Vesper's answers 8 and 8b): the KI-451
/// sentence of her answer 8 section A in `CHANGELOG.md` and R77; the unnumbered KI-468 paragraph
/// after R78, K16 after K14 (her K15, renumbered at the merge of the release line, where K15 is lane
/// PDOOR's) and the complete count line (her section B); the `CHANGELOG.md` entry
/// after the KI-451 entry for a completed command (section C); "required" for "ordinary" in that
/// entry and R78 (section D); and none of the strings they replaced, nor the sentence on failing to
/// read or update the scope (her answer 8b point 3), in the file that held it.
#[test]
fn lane_postl_fix_round_texts_stand_and_what_they_replaced_is_gone() {
    const KI451: &str = "When a Git command that can run a hook times out during patch acquisition, DDF gives its required post-command configuration listing up to one second from the listing's own start. A clear listing that finishes at or after the ordinary deadline consumes the one extension shared by all helper reads in that top-level acquisition look. The look then starts no further Git command that can run a hook.";
    const AFTER_R78: &str = "**Changed behaviour (POSTL, KI-468).** In an earlier 0.11.2 candidate, a Git command could finish in time but leave too little time for its required post-command configuration listing. During a submodule check this could block the whole Stop. If less than one second remains when DDF prepares the listing, it now gives the listing up to one second from its own start. A clear listing that finishes before the ordinary deadline leaves the extension available and work may continue. A clear listing that finishes at or after the deadline consumes the one extension shared by the entire top-level acquisition look. No further Git command that can run a hook starts in that look. A hook definition, a malformed listing or an incomplete listing still refuses the read without an answer. See K16 for the time cost.";
    const K16: &str = "- **K16.** (POSTL, KI-468) The required post-command configuration listing can extend a top-level acquisition look past its ordinary deadline. The listing has up to one second from its own start; the extension is shared by all helper reads in that look as described after R78. In a Stop, that time counts against the remaining time for other trees. Process termination, launch, waiting and scheduling can add wall time.";
    const LINE_43: &str = "entry). Counts: 86 refusals or reductions, 5 newly accepted cases, 68 changes in reporting and 16 costs (175 entries). The [contract changes](#contract-changes) table covers the registered changes. See also the post-cut CFGHOOK entries R74–R78, A5, P67, P68 and K14, MACX R79, GDOOR R80, PDOOR R81–R84 and K15, SPAWNF R85, RBASE R86, and POSTL K16. The tree review's second pass";
    const CHANGELOG_KI468: &str = "- **Changed behaviour (KI-468).** A Git command could finish in time but leave too little time for its required post-command configuration listing. That could block an entire Stop during the submodule check. If less than one second remains when DDF prepares the listing, it now gives that listing up to one second from its own start. A listing that still completes before the ordinary deadline consumes no extension and work may continue. One listing per top-level acquisition look may complete at or after that deadline; after it does, the look starts no further Git command that can run a hook. A hook definition, a malformed listing or an incomplete listing still refuses the read without an answer.";
    const REQUIRED: &str = "When an event-capable Git command completes but its required post-command configuration listing fails to launch";
    let security = repo_text("SECURITY.md");
    let changelog = repo_text("CHANGELOG.md");
    let notes = repo_text("docs/release-notes/0.11.2.md");
    let placed: [(&str, &str, String); 8] = [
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
            "release notes R78",
            &notes,
            format!("(CFGHOOK, KI-451) {REQUIRED}"),
        ),
        (
            "release notes after R78",
            &notes,
            format!("{PDOOR20_RPC}\n\n{AFTER_R78}\n\n- **R85.** (SPAWNF, KI-479)"),
        ),
        (
            "release notes K16",
            &notes,
            format!("\n{K16}\n\n## How to upgrade\n"),
        ),
        ("release notes line 43", &notes, format!("\n{LINE_43}\n")),
        (
            "CHANGELOG.md",
            &changelog,
            format!("after a completed command.** {REQUIRED}"),
        ),
        (
            "CHANGELOG.md",
            &changelog,
            format!(
                "keeps its existing refusal.\n{CHANGELOG_KI468}\n{SPAWNF_CHANGELOG}\n{SPAWNF_CHANGELOG_RUST}\n- **Changed behaviour for resumed sessions (KI-487).**"
            ),
        ),
    ];
    for (file, text, place) in &placed {
        assert_eq!(
            text.matches(place.as_str()).count(),
            1,
            "{file}: not once in its place: {place}"
        );
    }
    let gone: [(&str, &str, &str); 8] = [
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
        ("release notes", &notes, "14 costs (166 entries)"),
        (
            "release notes",
            &notes,
            "and K14, and the post-cut MACX entry R79.",
        ),
        (
            "SECURITY.md",
            &security,
            "Failure to read or update that scope refuses later hook-capable work.",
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

/// Lane GDOOR (KI-457), Vesper's answers 0, 1 and 2 (ruling 1: her F texts and Astra's G texts as
/// she accepted them): the shipped texts, byte for byte.
const GDOOR_SECURITY: &str = r"**Council child programs.** In 0.11.2, every council operation that may start Git, a reviewer, a provider probe, Podman or tuicr refuses on systems other than Linux before starting any program; council help and `example` remain available. On Linux, all seven child-producing council commands pass through the descriptor door before their first program. The controller lists `/proc/thread-self/fd` and reads the `flags` field in `/proc/thread-self/fdinfo` for each listed descriptor above 2. A listing, entry, open, read, parse or limit error at this check stops the command. If the initial check finds any such descriptors open across `exec`, the controller restarts once with a close action for each. The restarted controller must complete the same check and find no inheritable descriptor above 2 before it can proceed. On Linux, a descriptor-closing restart executes the same file that backs DDF's live code through a held, identity-checked descriptor; it does not re-execute a loader, use `argv[0]` as an executable path or search a program name. The restart proof compares at most 64 MiB of non-writable ELF load bytes and checks a five-second elapsed-time bound after each comparison chunk; excess or an incomplete comparison refuses the restart. With an explicit dynamic loader (including invocations with `--library-path`, `--preload` or `--argv0`), an emulator or an instrumentation wrapper, `/proc/thread-self/exe` may identify a different file from the one backing DDF's live code. If `/proc/thread-self/exe` is not the same file-backed object as the mapping that contains DDF's live code, or that identity cannot be proved, a required restart fails closed before a replacement process starts. Direct review-library calls check descriptors before each child-program operation. Another thread can change the descriptor table between the check and the launch, so a multithreaded embedder must serialize descriptor changes with child creation or invoke the council CLI, which checks before dispatch and checks again if it restarts. Do not pass secret- or authority-bearing descriptors to a council controller or direct library call.";
const GDOOR_RELEASE_NOTE: &str = r"On Linux, `council prepare`, `status` and `import` now enter the same inherited-descriptor door as `review`, `gate`, `export-tuicr` and `import-tuicr`. If the initial check finds inheritable descriptors above 2, the controller restarts once with a close action for each. Before the restart, DDF binds the replacement to the file backing its live code; inability to prove or launch that file refuses the council operation. The restarted controller supplies the ordinary output and exit status. The council refuses before starting Git, a reviewer, a provider probe, Podman or tuicr if either controller check cannot complete within its limits, the restart cannot be launched or the restarted controller still finds an inheritable descriptor above 2. A direct review-library call refuses the pending child launch if its check finds such a descriptor or returns an uncertain result. It does not restart the embedding process. This closes KI-457's measured Linux path, inherited from 0.11.1, in which `prepare`, `status` and `import` passed an inherited controller descriptor to Git. The multithreaded-library limit is stated in SECURITY.md.";
const GDOOR_ROW_60: &str = r"On Linux, all seven child-producing council CLI commands check for inheritable descriptors above 2. If the first check finds any, the controller restarts once with a close action for each. The replacement is launched only from an identity-bound DDF executable; inability to prove or launch it refuses the command. The restarted controller must complete a second check and find no inheritable descriptor above 2. Direct review-library calls refuse a child launch if their check finds such a descriptor or is uncertain. See SECURITY.md for the limits of this check in a multithreaded process. On systems other than Linux, every council operation that may start a program refuses before doing so.";
/// Lane PDOOR, ruling 5: the library clause in Astra's words.
const GDOOR_ADVISORY: &str = r"**Linux council Git children (KI-457).** In 0.11.1 and the 0.11.2 candidate before lane GDOOR, `council prepare`, `status` and `import` started Git outside the inherited-descriptor door. When their controller held a non-close-on-exec descriptor, those commands passed it to Git; an identity-bound pipe recorder reproduced the inheritance on every Linux control. DDF 0.11.2 repairs this path by putting all seven child-producing council CLI commands through a fail-closed `/proc` descriptor reading, one restart with close actions when needed, and a second complete reading in the restarted controller. Direct library calls refuse the pending launch on a detected inheritable descriptor above 2 or an uncertain reading. SECURITY.md describes what other threads can change between the check and the launch. KI-457 is inherited from 0.11.1; it was not introduced by MACX.";
/// Lane GDOOR, ruling 1 (Vesper's answer 1 on lane PDOOR's question, section 1): her exact
/// direct-library limit, in `SECURITY.md` directly after [`GDOOR_LIBRARY_LIMIT`] and in the shared
/// crate's descriptor module.
const GDOOR_SNAPSHOT_LIMIT: &str = r"At a direct library child boundary, DDF takes one bounded descriptor snapshot while an embedding process may have other threads. A descriptor number listed by that snapshot and then lost with `ENOENT` while its metadata is opened or read is treated as closed; every other incomplete or malformed record refuses. Another thread can close, reuse or create a descriptor after it was observed and before the program starts, so embedders that require an atomic boundary must serialize descriptor mutation with child creation.";
/// The SECURITY paragraph as placed: [`GDOOR_SECURITY`]. Its snapshot limit
/// ([`GDOOR_SNAPSHOT_LIMIT`]) stood directly after [`GDOOR_LIBRARY_LIMIT`] until lane PDOOR moved
/// it, once, to follow the D8 sentence in the paragraph "Patch and agent child descriptors."
/// ([`pdoor_security_as_placed`]; Vesper's answer 2 on lane PDOOR's door, section 2, and ruling 2).
/// Lane PDOOR's ruling 5 replaces its five door sentences with Astra's fold
/// ([`PDOOR_COUNCIL_FOLD`]; Vesper's answer 7, section 4).
fn gdoor_security_as_placed() -> String {
    let start = GDOOR_SECURITY
        .find(
            "On Linux, all seven child-producing council commands pass through the descriptor door",
        )
        .unwrap();
    let last = "find no inheritable descriptor above 2 before it can proceed.";
    let end = GDOOR_SECURITY.find(last).unwrap() + last.len();
    format!(
        "{}{PDOOR_COUNCIL_FOLD}{}",
        &GDOOR_SECURITY[..start],
        &GDOOR_SECURITY[end..]
    )
}
const GDOOR_LIBRARY_LIMIT: &str = r"Direct review-library calls check descriptors before each child-program operation. Another thread can change the descriptor table between the check and the launch, so a multithreaded embedder must serialize descriptor changes with child creation or invoke the council CLI, which checks before dispatch and checks again if it restarts.";
const GDOOR_DOOR_COMMENT: &str = r"On Linux, after startup-option and help handling, before subcommand-specific processing or any council program start, the child-producing council commands completely read the process's descriptor table. A first controller with an inheritable descriptor above 2 restarts once with close actions for every such descriptor and waits; the restarted controller never restarts and refuses unless its own complete reading finds none. Every reading error or bound is a refusal. This CLI proof relies on the pre-dispatch process being single-threaded and creating or closing no inheritable descriptor between the reading and `posix_spawn`; members pin that interval and the restarted check. It does not claim an atomic boundary for direct calls to the review library.";
const GDOOR_FOUND: &str = r"council: an inheritable descriptor was found outside standard input, output and error; the requested child was not started";
const GDOOR_UNCERTAIN: &str = r"council: inherited descriptors could not be checked completely; the requested child was not started";

/// Lane GDOOR, ruling 1 (Vesper's answer 2, section 3): the CLI door's own uncertainty line, the
/// restarted controller's line and the restart wrapper's format string.
const GDOOR_CLI_UNCERTAIN: &str =
    r"council: inherited descriptors could not be checked completely; no program was started";
const GDOOR_RESTARTED: &str = r"council: the restarted controller found an inheritable descriptor outside standard input, output and error and refused the command";
const GDOOR_WRAPPER: &str = r"council: controller restart or supervision failed: {error}";
/// Lane GDOOR, ruling 1, W10: Astra's A-M1 paragraphs as Vesper's answer 2 amended them (the
/// `/proc/thread-self` paths, her Linux 3.17 sentence, the CLI's line, her five-second sentence).
/// Lane PDOOR, ruling 5: its second paragraph is Vesper's answer 8, section 3 (the marker is the
/// product door's `DDF_RESTARTED_BY`).
const GDOOR_COMMANDS_LINUX: &str = r"On Linux, the seven commands above require readable procfs, including `/proc/thread-self/fd` and `/proc/thread-self/fdinfo`. This interface requires Linux 3.17 or later; an older, hidden or incompatible procfs fails closed for child-producing council commands. A sandbox that hides these directories cannot run them. If the controller cannot complete its initial descriptor check, the command exits 4 with empty standard output and prints `error: council: inherited descriptors could not be checked completely; no program was started` on standard error. Each descriptor reading has a five-second wall-time limit; exceeding it is an uncertain-reading refusal, including under host load.

If the first check finds descriptors above 2 that would remain open across `exec`, the controller restarts once with a close action for each. The restarted controller checks again and refuses if it cannot complete the check or still finds such a descriptor. Leave `DDF_RESTARTED_BY` unset. Council help and `council example` do not require this check.";
/// Lane GDOOR, ruling 1, Part L (Vesper's answers 3a and 3b on lane PDOOR): the restart's
/// unproven-executable words (F14), its stated limit in `SECURITY.md` (F11, in [`GDOOR_SECURITY`])
/// and the command reference's pointer sentence (ruling 2, H1: Vesper's answer 3, section 1; F15
/// is superseded).
const GDOOR_EXECUTABLE_UNPROVEN: &str =
    r"the executable to restart could not be bound to the running DDF image";
const GDOOR_COMMANDS_POINTER: &str = r"See [SECURITY.md](../../SECURITY.md) under “Council child programs” for how DDF binds the executable used for a restart and when an explicit-loader, emulator or instrumentation-wrapper invocation is refused.";
/// Lane GDOOR, ruling 1, W11 and W12: Astra's A-L1 texts as Vesper's answer 2 accepted them.
/// Lane PDOOR, ruling 5: Astra's `REVIEW_COUNCIL` paragraph replaces the restart sentences.
const GDOOR_GUIDE_RESTART: &str = r"On Linux, `prepare`, `status`, `review`, `gate`, `import`, `export-tuicr` and `import-tuicr` share the CLI's one permitted restart. The waiting process returns the restarted process's ordinary exit code. If the restarted process dies from a signal, the waiting process raises the same signal on itself. It exits with 128 plus the signal number only if it survives that signal.";
/// Lane PDOOR, ruling 5: the exit-4 list gains "a refused Linux startup check".
const GDOOR_GUIDE_EXIT_4: &str = r"Exit 4 covers malformed input, stale admission, an existing artifact, a protocol or I/O failure, an unsupported platform, a refused Linux startup check, or a failed controller descriptor check or restart.";
/// Lane PDOOR, ruling 5: Astra's P39.
const GDOOR_P39: &str = r"- **P39.** (CN, PDOOR) If a signal ends the restarted process, the waiting process raises the same signal on itself. If it survives, it exits with 128 plus the signal number. Distinguish signal termination from a normal council exit.";
/// Lane PDOOR, ruling 5: Astra's bullet.
const GDOOR_CHANGES_SIGNAL: &str = r"- On Linux the council shares the CLI's reserved `DDF_RESTARTED_BY` marker. Leave it unset. A marker that does not name the parent causes exit 4. If the restarted process dies from a signal, the waiting process raises that signal on itself and falls back to exit 128 plus the signal number if it survives.";
/// Lane PDOOR, ruling 5: Astra's R59, whole.
const GDOOR_R59_CLAUSE: &str = r"- **R59.** `export-tuicr` skips a report whose model text or model name holds `[DDF-COUNCIL ` or `[ddf:` (KI-024). Such a report is not exported. On Linux, leave `DDF_RESTARTED_BY` unset for all seven council commands in R79. A value that does not match the parent's decimal process ID causes a startup refusal (exit 4).";

/// Lane GDOOR, ruling 1: the value of the string constant `name` in `code`.
fn const_value<'a>(code: &'a str, name: &str) -> &'a str {
    let after = &code[code.find(&format!("const {name}: &str =")).unwrap()..];
    after.split('"').nth(1).unwrap()
}

/// Lane GDOOR, ruling 1 (Vesper's answer 2; Astra's report 1 as she accepted it): every new text
/// once in its place, the CLI's three lines in the review crate's code, and the shared reading's
/// procfs directory `/proc/thread-self`.
#[test]
fn gdoor_ruling_1_texts_are_shipped_once() {
    for (document, text, name) in [
        (
            "docs/reference/commands.md",
            GDOOR_COMMANDS_LINUX,
            "the Linux command-reference paragraphs",
        ),
        (
            "docs/REVIEW_COUNCIL.md",
            GDOOR_GUIDE_RESTART,
            "the guide's restart sentences",
        ),
        (
            "docs/REVIEW_COUNCIL.md",
            GDOOR_GUIDE_EXIT_4,
            "the guide's exit-4 sentence",
        ),
        ("docs/release-notes/0.11.2.md", GDOOR_P39, "P39"),
        (
            "docs/reference/commands.md",
            GDOOR_COMMANDS_POINTER,
            "the command reference's pointer to the restart's binding (H1)",
        ),
        (
            "docs/release-notes/0.11.2.md",
            GDOOR_CHANGES_SIGNAL,
            "the changes' signal line",
        ),
        (
            "docs/release-notes/0.11.2.md",
            GDOOR_R59_CLAUSE,
            "R59's clause",
        ),
    ] {
        assert_eq!(
            repo_text(document).matches(text).count(),
            1,
            "{name}: not once in {document}"
        );
    }
    assert!(
        GDOOR_COMMANDS_LINUX.contains(&format!("`error: {GDOOR_CLI_UNCERTAIN}`")),
        "the command reference quotes the CLI's line"
    );
    let cli = repo_text("crates/deep-diff-forge-review/src/cli.rs");
    assert_eq!(
        const_value(&cli, "ENTRY_UNCERTAIN"),
        GDOOR_CLI_UNCERTAIN,
        "the CLI's uncertainty line"
    );
    assert_eq!(
        const_value(&cli, "STAYED_OPEN"),
        GDOOR_RESTARTED,
        "the restarted controller's line"
    );
    assert_eq!(
        cli.matches(&format!("\"{GDOOR_WRAPPER}\"")).count(),
        1,
        "the restart wrapper's format string"
    );
    let shared = repo_text("crates/deep-diff-forge-core/src/descriptors.rs");
    assert_eq!(
        const_value(&shared, "PROCFS"),
        "/proc/thread-self",
        "the shared reading's procfs directory"
    );
    assert_eq!(
        const_value(&shared, "EXECUTABLE_UNPROVEN"),
        GDOOR_EXECUTABLE_UNPROVEN,
        "the restart's unproven-executable words (F14)"
    );
    // The council's line for it is the wrapper's format with these words as its error.
    assert!(
        GDOOR_WRAPPER.ends_with(": {error}"),
        "the wrapper names its error last"
    );
    // No shipped text or the restart's code names a candidate Part L removed.
    for document in [
        "SECURITY.md",
        "docs/reference/commands.md",
        "docs/release-notes/0.11.2.md",
        "docs/REVIEW_COUNCIL.md",
        "docs/advisories/DDF-2026-013.md",
        "crates/deep-diff-forge-core/src/descriptors.rs",
        "crates/deep-diff-forge-core/src/descriptors/image.rs",
        "crates/deep-diff-forge-review/src/cli.rs",
    ] {
        // Vesper's answer-4 paragraph (lane PDOOR, ruling 5) names `/proc/self/exe` once, as what
        // DDF does not re-execute: that negation aside.
        let text = repo_text(document).replace(PDOOR_SECURITY, "");
        for words in [
            "map_files",
            "mount id",
            "mount_id",
            "/proc/self/exe",
            "current_exe",
        ] {
            assert!(
                !text.contains(words),
                "{document} names {words:?}, which the restart no longer uses"
            );
        }
    }
}

/// Lane GDOOR, ruling 1: the texts ruling 1 replaced are in no document and in no code or comment
/// of the review crate's door, its lines and its library documentation; no document names the
/// shared reading's former `/proc/self` paths.
#[test]
fn gdoor_ruling_1_former_texts_are_gone() {
    let former = [
        r"The door completely reads `/proc/self/fd` and each listed descriptor's `flags` record, refuses every entry, open, read, parse or bound uncertainty, and restarts the controller once with close actions for every descriptor above 2 that is open across `exec`; the restarted controller refuses unless a second complete reading finds none.",
        r"Direct review-library calls make a fail-closed descriptor reading immediately before each child-program boundary, but the library does not stop another thread in the embedding process from creating or clearing close-on-exec on a descriptor after that reading. A multithreaded embedder must serialize inheritable-descriptor creation across the call or invoke the council CLI, whose pre-dispatch restart and second reading provide the supported containment boundary.",
        r"If the caller supplies a descriptor above 2 that is open across `exec`, the controller restarts once with a close action for it; ordinary output and exit status then come from the restarted controller. Every child-producing council command refuses before a program starts if the descriptor reading is unavailable, malformed or over its bounds, if restart fails, or if the restarted controller still finds an inheritable descriptor. A direct review-library call refuses rather than restarts when its pre-child reading finds one or is uncertain.",
        r"On Linux, all seven child-producing council CLI commands completely check inherited descriptors before their first program, restart once with close actions when needed, and require the restarted controller's second complete check to find none. Direct review-library calls refuse before a child when their check finds an inheritable descriptor or is uncertain; their multithreaded look-to-spawn limit is stated in SECURITY.md.",
        r"Direct library calls refuse on a found descriptor or an uncertain reading and retain the multithreaded look-to-spawn limit stated in SECURITY.md.",
        r"council: a direct library call holds an inherited descriptor outside standard input, output and error; no program was started",
        r"council: an inherited descriptor outside standard input, output and error stayed open after the controller restarted itself; no program was started",
        r"council: could not re-start the controller without its inherited descriptors: {error}",
        r"A child-producing council command (`prepare`, `status`, `review`, `gate`, `import`, `export-tuicr` or `import-tuicr`) that re-started itself without the descriptors it inherited exits as the re-started controller exited; if a signal ended that one, it exits 128 plus the signal, which is not a council exit code.",
        r"Exit 4 is malformed input, stale admission, existing artifact or protocol/IO failure.",
        r"A controller ended by a signal after re-starting itself",
        r"`DDF_COUNCIL_RESTARTED_BY` set in the caller's environment is refused",
        r"before argument parsing or any program start",
        r"before any argument is read",
        r"no thread of this process exists yet",
        r"names the live parent that waits",
        r"`/proc/self/fd`",
        r"`/proc/self/fdinfo`",
        // Ruling 2, step 3 (Vesper's answer 3): F15 and the loader sentence H2 replaced.
        r"See `SECURITY.md`, “Patch and agent child descriptors,” for how DDF binds the replacement executable and which explicit-loader, emulator or instrumentation-wrapper invocations fail closed when a restart is required.",
        r"works only while no restart is required",
    ];
    let review = [
        "crates/deep-diff-forge-review/src/cli.rs",
        "crates/deep-diff-forge-review/src/descriptors.rs",
        "crates/deep-diff-forge-review/src/lib.rs",
    ]
    .map(|file| {
        let code = repo_text(file);
        format!("{code}\n{}", comment_words(&code))
    });
    for words in former {
        for document in [
            "SECURITY.md",
            "README.md",
            "CHANGELOG.md",
            "docs/release-notes/0.11.2.md",
            "docs/reference/commands.md",
            "docs/REVIEW_COUNCIL.md",
            "docs/advisories/DDF-2026-013.md",
        ] {
            assert!(
                !repo_text(document).contains(words),
                "{document} retains {words:?}"
            );
        }
        for code in &review {
            assert!(!code.contains(words), "the review crate retains {words:?}");
        }
    }
}

/// `text` with each comment line's marker (`//!`, `///`, `//`) taken off and the lines joined by
/// one space: a comment's words as one line.
fn comment_words(text: &str) -> String {
    text.lines()
        .filter_map(|line| {
            let line = line.trim_start();
            ["//! ", "/// ", "// ", "//!", "///", "//"]
                .iter()
                .find_map(|marker| line.strip_prefix(marker))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Lane GDOOR (KI-457), Vesper's answer 0, section 4, item 7, and answer 1: every exact text once
/// in its place (the SECURITY paragraph with the library limit in it; the changed-behaviour entry;
/// row 60; the advisory's section 15 with the library limit after its repair sentence; the limit
/// in the release notes' stated limits and in the review crate's crate-level documentation; the
/// CLI door's comment); the one refusal pair in the review crate, used at the shared Git boundary
/// and the four other process doors.
#[test]
fn gdoor_council_descriptor_door_texts_are_shipped_once() {
    let repair = "DDF 0.11.2 repairs this path by putting all seven child-producing council CLI commands through a fail-closed `/proc` descriptor reading, one restart with close actions when needed, and a second complete reading in the restarted controller.";
    let advisory = GDOOR_ADVISORY.replace(repair, &format!("{repair} {GDOOR_LIBRARY_LIMIT}"));
    assert_ne!(advisory, GDOOR_ADVISORY, "the advisory's repair sentence");
    let security = gdoor_security_as_placed();
    assert!(
        security.contains(GDOOR_LIBRARY_LIMIT),
        "the SECURITY paragraph's library limit"
    );
    for (document, text, name) in [
        ("SECURITY.md", security.as_str(), "the SECURITY paragraph"),
        (
            "SECURITY.md",
            GDOOR_LIBRARY_LIMIT,
            "the library limit in SECURITY.md",
        ),
        (
            "docs/release-notes/0.11.2.md",
            GDOOR_RELEASE_NOTE,
            "the changed-behaviour entry",
        ),
        ("docs/release-notes/0.11.2.md", GDOOR_ROW_60, "row 60"),
        (
            "docs/release-notes/0.11.2.md",
            GDOOR_LIBRARY_LIMIT,
            "the stated limit",
        ),
        (
            "docs/advisories/DDF-2026-013.md",
            advisory.as_str(),
            "the advisory's section 15",
        ),
        (
            "docs/advisories/DDF-2026-013.md",
            GDOOR_LIBRARY_LIMIT,
            "the advisory's limit",
        ),
    ] {
        assert_eq!(
            repo_text(document).matches(text).count(),
            1,
            "{name}: not once in {document}"
        );
    }
    let section_15 = repo_text("docs/advisories/DDF-2026-013.md");
    let section_15 =
        &section_15[section_15.find("## 15. ").unwrap()..section_15.find("## 16. ").unwrap()];
    assert!(
        section_15.contains(&advisory),
        "the advisory text is not in section 15"
    );
    let library = comment_words(&repo_text("crates/deep-diff-forge-review/src/lib.rs"));
    assert_eq!(
        library.matches(GDOOR_LIBRARY_LIMIT).count(),
        1,
        "the crate-level limit"
    );
    let door = comment_words(&repo_text("crates/deep-diff-forge-review/src/cli.rs"));
    assert_eq!(
        door.matches(GDOOR_DOOR_COMMENT).count(),
        1,
        "the CLI door's comment"
    );
    let lines = repo_text("crates/deep-diff-forge-review/src/descriptors.rs");
    for (name, line) in [("FOUND", GDOOR_FOUND), ("UNCERTAIN", GDOOR_UNCERTAIN)] {
        let after = &lines[lines.find(&format!("const {name}: &str =")).unwrap()..];
        let value = after.split('"').nth(1).unwrap();
        assert_eq!(value, line, "the review crate's {name}");
    }
    for (file, doors) in [
        ("storage.rs", 1),
        ("execution.rs", 2),
        ("sandbox.rs", 1),
        ("tuicr.rs", 1),
    ] {
        let code = repo_text(&format!("crates/deep-diff-forge-review/src/{file}"));
        assert_eq!(
            code.matches("crate::descriptors::refuse_inheritable()?;")
                .count(),
            doors,
            "the process doors of {file}"
        );
    }
}

/// Lane GDOOR, ruling 1 (Vesper's answer 1 on lane PDOOR's question, section 1): her
/// direct-library snapshot limit once in `SECURITY.md`, directly after the two-sentence library
/// limit (the paragraph as placed is checked above), and once in the shared descriptor module's
/// documentation; not in the release notes or the advisory (placed there only by a ruling).
#[test]
fn gdoor_the_snapshot_limit_is_placed_once() {
    assert_eq!(
        repo_text("SECURITY.md")
            .matches(&format!("{PDOOR_SECURITY} {GDOOR_SNAPSHOT_LIMIT}"))
            .count(),
        1,
        "the snapshot limit directly after Vesper's answer-4 paragraph in SECURITY.md (lane PDOOR)"
    );
    assert_eq!(
        repo_text("SECURITY.md")
            .matches(GDOOR_SNAPSHOT_LIMIT)
            .count(),
        1,
        "the snapshot limit once in SECURITY.md"
    );
    let shared = comment_words(&repo_text("crates/deep-diff-forge-core/src/descriptors.rs"));
    assert_eq!(
        shared.matches(GDOOR_SNAPSHOT_LIMIT).count(),
        1,
        "the snapshot limit in the shared descriptor module"
    );
    for (document, name) in [
        ("docs/release-notes/0.11.2.md", "the release notes"),
        ("docs/advisories/DDF-2026-013.md", "the advisory"),
    ] {
        assert_eq!(
            repo_text(document).matches(GDOOR_SNAPSHOT_LIMIT).count(),
            0,
            "the snapshot limit is placed in {name} only by a ruling"
        );
    }
}

/// Lane GDOOR (KI-457), Vesper's answer 0, section 4, item 7: the former texts that said the
/// council may pass, or does pass, a controller descriptor to Git, and the four-command door, are
/// in no document and no door comment.
#[test]
fn gdoor_the_former_descriptor_texts_are_gone() {
    for words in [
        "so Git may inherit a non-close-on-exec controller descriptor",
        "those commands pass that descriptor to Git",
        "may pass it a non-close-on-exec controller descriptor",
        "close actions for those the inspection returns",
        "the inherited descriptors the inspection returns",
        "enumerates `/proc/self/fd` and treats a directory-entry or metadata error as absence",
        "the descriptors it was started with that the inspection returns",
        "A `review`, `gate`, `export-tuicr` or `import-tuicr` that re-started itself",
    ] {
        for document in [
            "SECURITY.md",
            "README.md",
            "CHANGELOG.md",
            "docs/release-notes/0.11.2.md",
            "docs/reference/commands.md",
            "docs/REVIEW_COUNCIL.md",
            "docs/advisories/DDF-2026-013.md",
        ] {
            assert!(
                !repo_text(document).contains(words),
                "{document} retains {words:?}"
            );
        }
        let door = comment_words(&repo_text("crates/deep-diff-forge-review/src/cli.rs"));
        assert!(!door.contains(words), "cli.rs retains {words:?}");
    }
}

// Lane PDOOR (KI-460): Vesper's texts and places (her answer 2 on the lane's door, section 2;
// ruling 2). The documents are the held copies; each constant of the door is held against them by
// its literal in `src/door.rs`.
const PDOOR_EXIT_3_LEAD_IN: &str = r"On Linux, a command that may start a child can restart once to close inheritable descriptors above 2. If the entry check refuses an engine command, including `rpc`, `mcp`, `daemon start` or `agent check`, the CLI exits 3 (`check_environment`). C1, C2, C4 and a C3 produced before a replacement process launches leave standard output empty. A C3 produced after DDF loses supervision of a launched replacement may follow output already written by that process. Council commands use their own diagnostics and exit 4. Agent hooks return an event document on standard output and exit 0. These rules apply at startup, before command dispatch consumes protocol or event input.";
const PDOOR_HOOK_LEAD_IN: &str = r"On Linux, if the initial check finds an inheritable descriptor above 2, the hook can restart once to close it before reading the event or changing hook state. Leave `DDF_RESTARTED_BY` unset. If the startup check refuses the hook, the hook exits 0 and returns a did-not-run document for SessionStart or PostToolUse, or an UNJUDGED document for Stop, with one of these reasons:";
const PDOOR_HOOK_BOUNDARY: &str = r"These reasons contain no descriptor number, target, identity, raw operating-system error or caller-controlled marker value.";
/// Ruling 5: Vesper's final paragraph (her answer 4), then the snapshot limit, then her pointer
/// (answer 7, section 1: [`PDOOR_RESTART_POINTER`]). It replaces her answer-2 paragraph and D8.
const PDOOR_SECURITY: &str = r"**Patch and agent child descriptors.** On Linux, before dispatching a command that may start a child, DDF lists `/proc/thread-self/fd` and checks the `flags` field of each listed descriptor above 2 in `/proc/thread-self/fdinfo`. This interface requires Linux 3.17 or later; an older, hidden, non-procfs or incompatible procfs fails closed for child-producing commands. A descriptor with close-on-exec clear is inheritable. If the first check finds any, DDF binds the replacement to the file that backs its live DDF code and restarts once through a held, identity-checked descriptor with a close action for each inherited descriptor. Failure to prove or launch that executable refuses the command; DDF does not re-execute `/proc/self/exe` or search a program name. The restarted process checks its parent marker and must complete the descriptor check again with no inheritable descriptor above 2. An incomplete, malformed or over-budget startup reading refuses the command. Engine commands exit 3, council commands exit 4 and agent hooks return a did-not-run or UNJUDGED document with exit 0. Commands classified as child-free skip this check. RPC and MCP retain standard input and output. The daemon creates its listener and lock after the check. Direct library calls do not restart the host process. At a checked child launch, a detected inheritable descriptor above 2 or an uncertain reading prevents that launch.";
/// Superseded by Vesper's answer-4 paragraph (ruling 5): in no document.
const PDOOR_D8: &str = r"On Linux, every child-producing command requires a complete bounded reading of `/proc/self/fd` and its descriptor metadata before any Git, judge or helper program starts; if procfs is absent, hidden, malformed, changes incompatibly during the reading or cannot be read, DDF starts no program and exits with `check_environment`. Proved child-free commands do not require procfs.";
const PDOOR_LIBRARY_POINTER: &str = r"See `SECURITY.md`, “Patch and agent child descriptors,” for the multithreaded descriptor-snapshot limit on direct library child starts.";
const PDOOR_RESTART_POINTER: &str = r"On Linux, a restart required by the startup descriptor door uses the executable-binding and fail-closed identity proof stated under “Council child programs,” including its 64 MiB/five-second comparison ceiling and its explicit-loader, emulator and instrumentation-wrapper limit. Patch and agent child paths do not define or perform a second restart.";
/// Ruling 5: Astra's council fold in the council's SECURITY paragraph (Vesper's answer 7, section 4).
const PDOOR_COUNCIL_FOLD: &str = r"On Linux the seven council commands that may start programs use the same startup check as other child-producing commands. There is no second council restart. A refusal at council startup leaves standard output empty and exits 4.";
const PDOOR_DOOR_LINES: [&str; 4] = [
    r"deep-diff-forge: the restarted process found an inheritable descriptor outside standard input, output and error and refused the command",
    r"deep-diff-forge: inherited descriptors could not be checked completely; command dispatch refused",
    r"deep-diff-forge: the command could not complete restart or supervision",
    r"deep-diff-forge: DDF_RESTARTED_BY does not name this process's waiting controller; unset it; no program was started",
];
const PDOOR_HOOK_REASONS: [&str; 4] = [
    r"the restarted hook found an inheritable descriptor outside standard input, output and error",
    r"inherited descriptors could not be checked completely",
    r"the hook could not complete restart or supervision",
    r"DDF_RESTARTED_BY does not name this hook's waiting controller; unset it",
];
/// The SECURITY paragraph "Patch and agent child descriptors." as placed (ruling 5): her answer-4
/// paragraph, the direct-library snapshot limit (moved there from the council's paragraph), then
/// her answer-7 pointer.
fn pdoor_security_as_placed() -> String {
    format!("{PDOOR_SECURITY} {GDOOR_SNAPSHOT_LIMIT} {PDOOR_RESTART_POINTER}")
}

/// `items` as the numbered list of code spans the documents carry, each line after `indent`.
fn pdoor_list(items: &[&str], indent: &str) -> String {
    use std::fmt::Write as _;
    items
        .iter()
        .enumerate()
        .fold(String::new(), |mut list, (n, item)| {
            let _ = writeln!(list, "{indent}{}. `{item}`", n + 1);
            list
        })
}

/// The door's four lines C1 to C4 beside exit 3, under her lead-in, as one exact list; each is
/// the literal of its constant in the door.
#[test]
fn pdoor_the_door_lines_are_placed_beside_exit_3() {
    let block = format!(
        "| 101 | Internal error (a panic). Report it as a bug. | `report_bug` |\n\n{PDOOR_EXIT_3_LEAD_IN}\n\n{}\n",
        pdoor_list(&PDOOR_DOOR_LINES, "")
    );
    assert_eq!(
        repo_text("docs/reference/output-and-exit-codes.md")
            .matches(&block)
            .count(),
        1,
        "the lead-in and the four lines beside the exit codes"
    );
    let door = repo_text("crates/deep-diff-forge-cli/src/door.rs");
    for line in PDOOR_DOOR_LINES {
        assert_eq!(door.matches(&format!("\"{line}\"")).count(), 1, "{line}");
    }
}

/// The hooks' four reasons H1 to H4 under her lead-in, then her boundary sentence; each is the
/// literal of its constant in the door.
#[test]
fn pdoor_the_hook_reasons_are_placed() {
    let block = format!(
        "  {PDOOR_HOOK_LEAD_IN}\n\n{}\n  {PDOOR_HOOK_BOUNDARY}\n",
        pdoor_list(&PDOOR_HOOK_REASONS, "  ")
    );
    assert_eq!(
        repo_text("docs/reference/agent-hooks.md")
            .matches(&block)
            .count(),
        1,
        "the lead-in, the four reasons and the boundary sentence"
    );
    let door = repo_text("crates/deep-diff-forge-cli/src/door.rs");
    for reason in PDOOR_HOOK_REASONS {
        assert_eq!(
            door.matches(&format!("\"{reason}\"")).count(),
            1,
            "{reason}"
        );
    }
}

/// Her paragraph, then the snapshot limit, then her pointer, once in SECURITY.md, as its own paragraph
/// directly after the council's.
#[test]
fn pdoor_the_security_paragraph_is_placed() {
    let security = repo_text("SECURITY.md");
    let placed = pdoor_security_as_placed();
    assert_eq!(
        security.matches(&format!("\n\n{placed}\n\n")).count(),
        1,
        "the paragraph"
    );
    assert_eq!(
        security
            .matches(&format!("{}\n\n{placed}", gdoor_security_as_placed()))
            .count(),
        1,
        "directly after the council's paragraph"
    );
    for text in [PDOOR_SECURITY, PDOOR_RESTART_POINTER] {
        assert_eq!(security.matches(text).count(), 1, "{text}");
    }
    assert_eq!(security.matches(PDOOR_D8).count(), 0, "D8 is superseded");
}

/// Her pointer, once in the patch crate's documentation of Git acquisition and once at each of
/// the two public core-admission entries that read the descriptors (`require`,
/// `require_within`); the full paragraph is in none of them.
#[test]
fn pdoor_the_library_pointer_is_placed() {
    for (file, count) in [
        ("crates/deep-diff-forge-patch/src/lib.rs", 1),
        ("crates/deep-diff-forge-core/src/git_admission.rs", 2),
    ] {
        let words = comment_words(&repo_text(file));
        assert_eq!(
            words.matches(PDOOR_LIBRARY_POINTER).count(),
            count,
            "{file}"
        );
        assert_eq!(words.matches(PDOOR_SECURITY).count(), 0, "{file}");
    }
}

// Lane PDOOR, ruling 5 PART W: the readers' texts (files of `ruling-texts/fix-round/`, byte for
// byte) in the places the ruling and Vesper's answers name.
const PDOOR5_EXIT_4_CELL: &str = r"Malformed input, stale admission, an existing artifact, an unsupported council platform, a refused Linux startup check, or a protocol or I/O failure.";
const PDOOR5_EXIT_3_CELL: &str = r"I/O or encoding failure: reading input (stdin, a file, Git, the learning store), non-UTF-8 input, writing output, or a refused Linux descriptor check at engine startup.";
const PDOOR5_WAIT_LOSS: &str = r"If DDF loses the result while waiting for a restarted process, the diagnostic alone cannot establish whether that process ran the command or wrote output.";
const PDOOR5_EXIT_POINTER: &str = r"C3 includes failure to bind the replacement to the running DDF executable; see `SECURITY.md`, “Patch and agent child descriptors,” for the restart boundary and its explicit-loader and wrapper limit.";
const PDOOR5_HOOKS_POINTER: &str = r"See `SECURITY.md`, “Patch and agent child descriptors,” for how DDF binds the replacement hook executable and which explicit-loader, emulator or instrumentation-wrapper invocations fail closed when a restart is required.";
/// (Replaced with the rest of its item by lane POSTL, and again with its item by lane WORDSB:
/// Astra's report 3 on the words, section 2, of 2026-12-28. This is the sentence that says the same
/// now.)
const PDOOR5_HOOK_DEADLINE: &str = r"Its wait can already be running during the Linux startup check, a restart and the initial Git checks.";
const PDOOR5_COMMANDS: &str = r"On Linux, commands that may start a program require readable `/proc/thread-self/fd` and `/proc/thread-self/fdinfo`. This interface requires Linux 3.17 or later; an older, hidden, non-procfs or incompatible procfs fails closed for child-producing commands. Each descriptor reading has a five-second wall-time limit; exceeding it is an uncertain-reading refusal, including under host load. A caller's inheritable descriptor above 2 can cause one automatic restart before the command runs. The restart is attempted only after DDF binds the file backing its live code; inability to prove or launch that file refuses the command. Leave `DDF_RESTARTED_BY` unset. If the initial check cannot complete, engine commands exit 3, council commands exit 4 and hooks return an event document with exit 0. See [Exit codes](output-and-exit-codes.md#exit-codes) and [Agent hooks](agent-hooks.md).";
const PDOOR5_R81: &str = r"- **R81.** (PDOOR, KI-460) On Linux, the CLI checks inherited descriptors before dispatching commands that may start a child. These include one-shot Git reads and file comparisons, `rpc`, `mcp`, `daemon start`, `bench`, `deploy doctor`, `agent check`, `agent doctor --gate`, agent hooks and the seven council commands in R79. An inheritable descriptor above 2 can cause one restart (K15). If the startup check cannot complete, including where procfs is hidden, or the restarted process still finds such a descriptor, engine commands exit 3, council commands exit 4 and hooks return a did-not-run or UNJUDGED document with exit 0. The check precedes the server protocol or hook event. Git admission, patch acquisition, the configured judge, policy checks, the ranker and the seal helper also check before child operations. Leave `DDF_RESTARTED_BY` unset. See the direct-library limit below.";
const PDOOR5_R81_INSERT: &str = r"Before that restart, DDF binds the replacement to the file backing its live code; inability to prove or launch that file is a startup refusal.";
const PDOOR5_K15: &str = r"- **K15.** (PDOOR, KI-460) Each Linux startup check reads the descriptor listing and the flags of descriptors above 2. If any are inheritable, one extra process waits while the restarted process checks again and runs the command. For a daemon the wait can last for its lifetime. This is the same restart counted in K9. Child launch checks add further reads.";
const PDOOR5_LIBRARY_LIMIT: &str = r"- **Direct library calls on Linux (KI-460).** Patch acquisition and Git admission check for inheritable descriptors above 2 before child operations. A direct call refuses the pending launch on a detected inheritable descriptor or an uncertain check. It cannot restart the embedding process. Another thread can change the table between the snapshot and the launch. Serialize descriptor changes with child creation or use the CLI. See “Patch and agent child descriptors” in `SECURITY.md`.";
const PDOOR5_ROW_126_AFTER: &str = r"One restart from an identity-bound DDF executable if needed, then a fresh check. On startup refusal the engine exits 3, the council exits 4 and hooks return an event document with exit 0. Direct library checks refuse the pending launch instead of restarting the host. See R81, K15 and the stated limit.";
const PDOOR5_ROW_60_AFTER: &str = r"On Linux the seven commands in R79 use the shared CLI check in row 126. If the initial check finds inheritable descriptors above 2, DDF restarts once through `posix_spawn` with a close action for each. A marker that does not name the parent causes exit 4. Signal termination follows P39. Off Linux the seven commands refuse before starting a program.";
const PDOOR5_CHANGELOG: &str = r"- **Linux council Git children (KI-457).** `council prepare`, `status` and `import` join the other four child-producing council commands in checking inherited descriptors before Git starts.
- **Linux child processes (KI-460).** One shared CLI startup check covers Git, judges, helpers and council programs. An inheritable descriptor above 2 can cause one restart from an identity-bound DDF executable. A failed startup check or inability to bind and launch that executable refuses the operation. See R81 and K15 in the [release notes](docs/release-notes/0.11.2.md) for exit codes, costs and direct-library limits.";
const PDOOR5_EVIDENCE: &str = r"**Linux descriptor checks, 2026-12-14 (pre-tag candidates).** For KI-457 the council `prepare` comparison on `1deccedc` recorded 13 Git starts per case. Plain, handed-file and lock-wrapper runs returned identical output. None of those Git processes held a descriptor above 2. In the MACX control under the same lock wrapper, all 13 held the lock descriptor.

For KI-460 the one-shot working-tree comparison on `dac778a6` recorded seven Git starts in each of the plain, handed-file and lock-wrapper cases. The answers matched and no Git process held a descriptor above 2. In the corresponding handed-file and lock-wrapper controls on `1deccedc`, all seven Git processes received the handed descriptor. These observations do not establish what other clients supply.

The local gate on `dac778a6` passed 39 of 39 steps. Its build container could not run the hidden-procfs case. The lane's supplied host receipt reports that the earlier descriptor suite required that case and passed 14 of 14; this block does not independently reproduce that run. The first gate's hook-state permission failure did not recur in two isolated runs or the second gate, and its cause remains unknown. These checks do not establish an atomic snapshot for multithreaded library users or equivalent behaviour on macOS.";
const PDOOR5_ADVISORY: &str = r"**KI-460 — inherited child descriptors.** On Linux, 0.11.1 and the pre-repair 0.11.2 candidate passed caller-supplied inheritable pipe and socket capabilities to Git on the measured one-shot, RPC, MCP, daemon and agent-hook paths and to the configured judge on `agent check` and Stop. The behavior was inherited from 0.11.1, not introduced by CFGHOOK. An intermediate PDOOR candidate, when invoked through the dynamic loader and forced to restart, re-executed the loader and could execute the first positional file instead of DDF. DDF 0.11.2 checks descriptors before dispatch, binds any replacement controller to the file backing live DDF code and restarts once if necessary; inability to prove or launch that executable refuses the operation. Direct child checks refuse the pending launch on a detected inheritable descriptor above 2 or an uncertain reading. See SECURITY.md for the multithreaded-library limit.";
const PDOOR5_PROVIDER_RESERVED: &str = r"DDF_COUNCIL_PROVIDER_ENV holds DDF_RESTARTED_BY, which is reserved for DDF and cannot be passed to a provider";
const PDOOR5_DAEMON_RESTART_SIGNAL: &str = r"After a descriptor-closing restart, if SIGTERM or SIGINT sent only to the waiting first controller ends that controller, the caller observes that signal. The running daemon receives SIGTERM when its parent dies and handles socket removal and graceful shutdown independently. The caller can therefore observe the first controller's exit before the daemon finishes draining.";

/// Ruling 5 PART W: every text once in its place; R81 carries Vesper's sentence after its K15
/// sentence; the daemon's restart-signal sentence (Vesper's answer 8, section 2) once, in the
/// daemon guide directly after its opening lifecycle bullet, and in no other document (her answer
/// 8a, section (c)); her provider-variable error is the review crate's constant.
#[test]
fn pdoor_ruling_5_texts_are_placed() {
    let k15 = "An inheritable descriptor above 2 can cause one restart (K15).";
    let r81 = PDOOR5_R81.replace(k15, &format!("{k15} {PDOOR5_R81_INSERT}"));
    let row_126 = format!(
        "| {PDOOR5_ROW_126_AFTER} | CLI wrappers, agent clients, RPC and MCP hosts, daemon operators and library embedders |"
    );
    let exit_3 = format!("| 3 | {PDOOR5_EXIT_3_CELL} | `check_environment` |");
    let exit_4 = format!("| 4 | {PDOOR5_EXIT_4_CELL} | `change_input` |");
    let exit_pointer = format!("{PDOOR5_WAIT_LOSS} {PDOOR5_EXIT_POINTER}");
    let hooks_pointer = format!("  {PDOOR5_WAIT_LOSS} {PDOOR5_HOOKS_POINTER}");
    let row_60 = format!("| {PDOOR5_ROW_60_AFTER} |");
    for (document, text) in [
        ("docs/reference/output-and-exit-codes.md", exit_3.as_str()),
        ("docs/reference/output-and-exit-codes.md", exit_4.as_str()),
        (
            "docs/reference/output-and-exit-codes.md",
            exit_pointer.as_str(),
        ),
        ("docs/reference/agent-hooks.md", hooks_pointer.as_str()),
        ("docs/reference/agent-hooks.md", PDOOR5_HOOK_DEADLINE),
        ("docs/reference/commands.md", PDOOR5_COMMANDS),
        ("docs/release-notes/0.11.2.md", r81.as_str()),
        ("docs/release-notes/0.11.2.md", PDOOR5_K15),
        ("docs/release-notes/0.11.2.md", PDOOR5_LIBRARY_LIMIT),
        ("docs/release-notes/0.11.2.md", row_126.as_str()),
        ("docs/release-notes/0.11.2.md", row_60.as_str()),
        (
            "docs/release-notes/0.11.2.md",
            "86 refusals or reductions, 5 newly accepted cases, 68 changes in reporting and 16 costs (175 entries)",
        ),
        (
            "docs/release-notes/0.11.2.md",
            "register (126 rows, every one with a",
        ),
        ("CHANGELOG.md", PDOOR5_CHANGELOG),
        ("EVIDENCE.md", PDOOR5_EVIDENCE),
        ("docs/advisories/DDF-2026-013.md", PDOOR5_ADVISORY),
        ("SECURITY.md", PDOOR_COUNCIL_FOLD),
    ] {
        assert_eq!(
            repo_text(document).matches(text).count(),
            1,
            "not once in {document}: {text}"
        );
    }
    let lifecycle = "  agent ship in `contrib/` ([running as a service](#running-as-a-service)).\n";
    assert_eq!(
        repo_text("docs/OPERATIONS_AND_DAEMON.md")
            .matches(&format!("{lifecycle}- {PDOOR5_DAEMON_RESTART_SIGNAL}\n"))
            .count(),
        1,
        "the daemon's restart-signal sentence directly after the lifecycle bullet"
    );
    for document in PDOOR5_DOCUMENTS {
        let count = repo_text(document)
            .matches(PDOOR5_DAEMON_RESTART_SIGNAL)
            .count();
        let once = usize::from(document == "docs/OPERATIONS_AND_DAEMON.md");
        assert_eq!(
            count, once,
            "the daemon's restart-signal sentence in {document}"
        );
    }
    let execution = repo_text("crates/deep-diff-forge-review/src/execution.rs");
    assert_eq!(
        const_value(&execution, "RESERVED_PROVIDER_NAME"),
        PDOOR5_PROVIDER_RESERVED,
        "the provider list's reserved-name error"
    );
}

/// Ruling 11, row O1 (Vesper's answer 12, section 3): what a daemon's operator reads of a
/// descriptor refusal.
const PDOOR11_DAEMON_REFUSAL: &str = r"On Linux, a request can fail closed if another thread in the daemon holds an inheritable descriptor outside standard input, output and error when Git admission or acquisition checks the descriptor table. An incomplete descriptor reading also refuses the requested Git start. The refusal does not mean that earlier Git commands in the request did not run.";

/// Her operator paragraph once, as its own paragraph directly after the daemon guide's table of
/// failures, and in no other document ruling 5 changed.
#[test]
fn pdoor_the_daemon_refusal_paragraph_is_placed() {
    let guide = repo_text("docs/OPERATIONS_AND_DAEMON.md");
    let (_, section) = guide
        .split_once("\n## Failure Handling\n")
        .expect("the daemon guide's failure section");
    let (section, _) = section.split_once("\n## ").expect("the section after it");
    assert!(
        section.ends_with(&format!(" |\n\n{PDOOR11_DAEMON_REFUSAL}\n")),
        "the paragraph directly after the table of failures"
    );
    for document in PDOOR5_DOCUMENTS {
        assert_eq!(
            repo_text(document).matches(PDOOR11_DAEMON_REFUSAL).count(),
            usize::from(document == "docs/OPERATIONS_AND_DAEMON.md"),
            "the operator paragraph in {document}"
        );
    }
}

/// Vesper's two texts for a stop whose Git start the descriptor reading refused (ruling 13 of
/// lane PDOOR, her answer 14, section 2), verbatim: `H2` (one was found) and `H3` (the reading did
/// not complete).
const PDOOR13_STOP_HOLDS: [&str; 2] = [
    "HOLD (this stop is blocked): DDF found an inheritable descriptor outside standard input, output and error. The requested Git process was not started. DDF recorded no pass. Earlier work and records may remain. Resolve the descriptor inheritance before retrying.",
    "HOLD (this stop is blocked): DDF could not check inherited descriptors completely. The requested Git process was not started. DDF recorded no pass. Earlier work and records may remain. Check the process's descriptor handling and the host's descriptor-table access, then retry.",
];

/// Each of [`PDOOR13_STOP_HOLDS`] is one constant of the hooks' source, whole.
#[test]
fn pdoor_the_descriptor_hold_texts_are_hers() {
    let source = repo_text("crates/deep-diff-forge-cli/src/hook_run.rs");
    for (name, text) in ["HOLD_DESCRIPTOR_FOUND", "HOLD_DESCRIPTORS_UNCHECKED"]
        .into_iter()
        .zip(PDOOR13_STOP_HOLDS)
    {
        let whole = format!("const {name}: &str = \"{text}\";");
        assert_eq!(source.matches(&whole).count(), 1, "{name} is not her text");
    }
}

/// Vesper's two lines for `agent policy-accept` whose reading back the descriptor reading refused
/// (ruling 15 of lane PDOOR, her answer 20, section 2), verbatim: `P1` (one was found) and `P2`
/// (the reading did not complete).
const PDOOR15_AFTER_THE_APPEND: [&str; 2] = [
    "error: policy-accept appended an acceptance record, but could not read back the policy. The record remains and may already apply. HOLD: this process holds an inheritable descriptor outside standard input, output and error. The requested Git process was not started.",
    "error: policy-accept appended an acceptance record, but could not read back the policy. The record remains and may already apply. HOLD: inherited descriptors could not be checked completely. The requested Git process was not started.",
];

/// What the hooks' reference says of that outcome (ruling 15, R15: her answer 20 asks for it).
const PDOOR15_INSPECT_THE_RECORD: &str = "An exit 3 can also follow a committed acceptance record: when the descriptor check refuses a Git start while the policy is read back after the append, the record remains and may already apply, and standard error says so. Resolve the refusal, then inspect the existing record before repeating acceptance; the command does not retry the append.";

/// Each of [`PDOOR15_AFTER_THE_APPEND`] is one constant of the command's source, whole, and the
/// reference says once, directly after the command's exit codes, what a caller does then.
#[test]
fn pdoor_policy_accept_after_its_append_is_hers_and_documented() {
    let source = repo_text("crates/deep-diff-forge-cli/src/policy_accept.rs");
    for (name, text) in [
        "APPENDED_DESCRIPTOR_FOUND",
        "APPENDED_DESCRIPTORS_UNCHECKED",
    ]
    .into_iter()
    .zip(PDOOR15_AFTER_THE_APPEND)
    {
        let whole = format!("const {name}: &str = \"{text}\";");
        assert_eq!(source.matches(&whole).count(), 1, "{name} is not her text");
    }
    let codes = "6 the typed digest could not be read from the terminal.";
    let reference = repo_text("docs/reference/agent-hooks.md");
    let placed = format!("{codes}\n  {PDOOR15_INSPECT_THE_RECORD}\n- **");
    assert_eq!(reference.matches(&placed).count(), 1, "the sentence");
    assert_eq!(reference.matches(PDOOR15_INSPECT_THE_RECORD).count(), 1);
}

// Lane PDOOR, ruling 20: Astra's row texts (her fourth report on the lane, files of
// `ruling-texts/r20/` and, for ruling 21 and her fifth report, `r21/`, and her sixth report, byte for
// byte) in the places she names.
/// The outcome of a Git start refused during a hook's event (row `n1` without its label).
const PDOOR20_HOOK: &str = r"If the descriptor check refuses a Git start during an event, SessionStart and PostToolUse report HOLD. DDF blocks each Stop that encounters this refusal after dispatch. If the command never started, DDF schedules no following listing. If it ran and the check refused its required following configuration listing, the hook keeps the late hold for an incomplete check. In either case the held Stop discards all pending unit results, including earlier passes. It saves no judging results in session state and appends no verdicts to the ledger, even as UNJUDGED. Earlier history and project or base setup already written remain.";
/// Row `n2`: the four agent commands.
const PDOOR20_COMMANDS: &str = r"**Agent commands.** A recognized descriptor refusal at a Git start makes `agent check`, `agent doctor --gate`, `agent verify-branch` and `agent policy-accept` exit 3 with HOLD on standard error and no normal result. This includes repository discovery in the gate. A session check withholds its pending ledger record even if a judge ran.";
/// Row `n3`: `agent policy-accept`.
const PDOOR20_ACCEPTANCE: &str = r"**Policy acceptance.** Before the append, this refusal means the command accepted nothing. During readback after the append, exit 3 leaves the record in place and it may already apply. Standard error says so. Standard output retains the plan already shown and adds no success result. Resolve the refusal and inspect the record before repeating acceptance. DDF does not repeat the append.";
/// What introduces [`PDOOR20_HOOK`] in the hooks' reference.
const PDOOR20_EXCEPTION: &str =
    r"A Git start refused by the descriptor check during the event is an exception.";
/// What qualifies the two statements that a stop records in the ledger.
const PDOOR20_UNLESS: &str = r"unless the descriptor check refuses a Git start during this Stop";
/// What follows it at the second.
const PDOOR20_DISCARDS: &str = r"In that case DDF discards even completed units from this Stop before saving judging state or appending verdicts.";
/// The exit codes of `agent doctor --gate`.
const PDOOR20_GATE: &str = r"If the descriptor check refuses a Git start, including during discovery, the gate exits 3 with HOLD and emits no readiness report. For a completed report, exit 0 means every link is ready and 7 means at least one is not.";
/// `agent check`.
const PDOOR20_CHECK: &str = r"If the descriptor check refuses a Git start, the check exits 3 without a judgement document. With `--session` it also withholds the pending check record, even if a judge already ran.";
/// `agent verify-branch`.
const PDOOR20_BRANCH: &str = r"If the descriptor check refuses a Git start, `agent verify-branch` exits 3 with HOLD and emits no verification document.";
/// `review.change` and `review_change`.
const PDOOR20_RPC: &str = r"When the descriptor check refuses a Git start in admission or patch acquisition, RPC and daemon `review.change` return error 3 with the fixed refusal message, even if that start was the required post-command listing. MCP `review_change` returns a tool error. No review is returned.";
/// `review.change` in the commands' reference (her fifth report).
const PDOOR21_COMMANDS: &str = r"If the descriptor check refuses a Git start during admission or patch acquisition, they return error 3 with the fixed refusal message, even when the refused start was the required post-command configuration listing.";
/// The stops without their state that judge a commit again (her sixth report).
const PDOOR21_STATELESS: &str = r"such stops can judge a commit again if a held Stop discarded its verdict. They can also judge it again if its only recorded verdicts are sealed passes and either the accepted policy cannot be read or all those passes were sealed to policies that were never accepted";
/// The listing after a command.
const PDOOR20_LISTING: &str = r"A Git command refused before launch gets no post-command listing. If a hook-capable command ran and the descriptor check refuses its required following listing, acquisition returns the descriptor refusal and the hook retains the late configuration hold.";
/// The discovery of `agent doctor --gate`.
const PDOOR20_DISCOVERY: &str = r"A descriptor refusal during discovery makes `agent doctor --gate` exit 3 without a readiness report.";

/// Each of her texts once where she places it, with the words before and after it.
#[test]
fn pdoor_the_descriptor_refusal_rows_are_placed() {
    const HOOKS: &str = "docs/reference/agent-hooks.md";
    const NOTES: &str = "docs/release-notes/0.11.2.md";
    let tag = "(PDOOR, KI-460; Linux, after dispatch)";
    let hold = PDOOR20_LISTING.strip_suffix('.').expect("a sentence's end");
    for (name, document, placed) in [
        (
            "the rows R82 to R84 after R81",
            NOTES,
            format!(
                " See the direct-library limit below.\n- **R82.** {tag} **Git starts during a hook.** {PDOOR20_HOOK}\n- **R83.** {tag} {PDOOR20_COMMANDS}\n- **R84.** {tag} {PDOOR20_ACCEPTANCE}\n- **R50.**"
            ),
        ),
        (
            "the hooks' exception before the startup check",
            HOOKS,
            format!(
                "not after every tool call.\n\n  {PDOOR20_EXCEPTION} {PDOOR20_HOOK}\n\n  {PDOOR_HOOK_LEAD_IN}\n"
            ),
        ),
        (
            "the stop without its state",
            HOOKS,
            format!("records each in the ledger, {PDOOR20_UNLESS}, and blocks on a failing one"),
        ),
        (
            "the commits such stops judge again",
            HOOKS,
            format!("  same rule; {PDOOR21_STATELESS} (a session\n"),
        ),
        (
            "the ledger's records",
            HOOKS,
            format!(
                "write to the same file), {PDOOR20_UNLESS}. {PDOOR20_DISCARDS} One JSON object a line:"
            ),
        ),
        (
            "the gate's exit codes",
            HOOKS,
            format!("never as fine. {PDOOR20_GATE} Stderr then carries"),
        ),
        (
            "the check",
            HOOKS,
            format!("or 7 with --require-pass. {PDOOR20_CHECK} It\n"),
        ),
        (
            "the branch's verification",
            HOOKS,
            format!("a reader that has gone still gets exit 7. {PDOOR20_BRANCH} A\n"),
        ),
        (
            "the server's reference",
            "docs/reference/mcp-sdk-daemon.md",
            format!("None of these refusals returns a review. {PDOOR20_RPC} `--allow-"),
        ),
        (
            "the notes' R78",
            NOTES,
            format!("completed listing keeps its existing refusal. {PDOOR20_RPC}\n"),
        ),
        (
            "the listings around a command",
            "SECURITY.md",
            format!("a hook may already have run. {PDOOR20_LISTING} Commands in"),
        ),
        (
            "the listing after every command",
            "SECURITY.md",
            format!("keeps its own error. {hold} (`ConfigurationUnchecked`). Members:"),
        ),
        (
            "the notes' listing",
            NOTES,
            format!("always gives a late hold. {PDOOR20_LISTING} A refused Git version"),
        ),
        (
            "the commands' reference",
            "docs/reference/commands.md",
            format!(
                "-32602 for those configuration refusals. {PDOOR21_COMMANDS} MCP `review_change` reports"
            ),
        ),
        (
            "the gate's discovery",
            "SECURITY.md",
            format!("policy acceptance writes nothing. {PDOOR20_DISCOVERY}\n"),
        ),
    ] {
        assert_eq!(
            repo_text(document).matches(&placed).count(),
            1,
            "NOT HER TEXT, OR NOT IN ITS PLACE: {name} in {document}"
        );
    }
    assert!(
        !repo_text(HOOKS).contains("Exit 0 only when every link is ready"),
        "the gate's older exit codes stand beside hers"
    );
}

// Lane SPAWNF (KI-479), rulings 4 to 6: the readers' final words, byte for byte, in the places they name.
/// What `SECURITY.md` says of the listings around a second reading. (Its first three sentences, on
/// the listing after a command, are [`POSTL_K2`]'s since the merge of lane POSTL.)
const SPAWNF_SECURITY: &str = r"When an ordinary launch failure prevents Git from starting for a binary file's second reading, tracked or untracked, or for its required version check or pre-command configuration listing, DDF refuses the read with no answer and one fixed message that names no command, path or system error (`RequiredStartFailed`, KI-479). An ordinary failure to start `git check-attr` retains the attribute fallback and still requires the second reading, subject to the read's existing limits. A recognized descriptor or configuration refusal keeps its own refusal treatment. For `git version`, this fixed message applies to an ordinary launch failure when admission is being checked for the second reading itself. During initial repository discovery, a failed version start keeps discovery's own diagnostic. If another request clears the shared admission decision before `git check-attr`, an ordinary failed version start there can take the attribute fallback without a separate diagnostic. Any second reading that follows must still pass admission and its required configuration checks. If the second reading cannot start, DDF reports the failed start and schedules no listing after it. The refusal does not say that the configuration is free of hooks. If the required version check or pre-command configuration listing exits with an error, or if DDF encounters an I/O error while reading its output, DDF refuses the read with that check's own error. The same applies if the version check exceeds its 4 KiB output limit. If either prerequisite times out or the pre-command listing exceeds its output cap, DDF keeps the file's label as before. For commands other than the binary second reading, a pre-command listing that cannot start keeps its own error.";
/// Row R85.
const SPAWNF_R85: &str = r#"- **R85.** (SPAWNF, KI-479) DDF uses a second Git reading as text for binary changes when the existing read limits and path checks permit it. In 0.11.1, if Git failed to start for that second reading, DDF could return the file as a binary change without its lines or their hazards and without reporting the failed start. An ordinary failure to start Git for that second reading, or for the version check or configuration listing required before it, now refuses the repository read with this fixed message. "DDF could not start a Git process required for this repository read. The repository read has no answer." Recognized descriptor and configuration refusals keep their own messages. For `git version`, this fixed message applies to an ordinary launch failure when admission is being checked for the second reading itself. During initial repository discovery, a failed version start keeps discovery's own diagnostic. If another request clears the shared admission decision before `git check-attr`, an ordinary failed version start there can take the attribute fallback without a separate diagnostic. Any second reading that follows must still pass admission and its required configuration checks. If the required version check or pre-command configuration listing exits with an error, or if DDF encounters an I/O error while reading its output, DDF refuses the read with that check's own error. The same applies if the version check exceeds its 4 KiB output limit. For the ordinary start failures and prerequisite errors covered by R85, one-shot Git selections exit 3 with nothing on standard output, RPC and daemon requests return error 3 and MCP returns a tool error. A completed but malformed configuration listing remains a configuration refusal. RPC and daemon `review.change` return error -32602 in that case. Timeouts of either prerequisite and the pre-command listing's output limit keep their existing treatment. So do failures, timeouts and byte-budget cuts during a second reading that started. Correct the reported launch or prerequisite error before repeating the read. If the selected input exceeds the operating system's limit on command arguments, retrying the same range under the same limits will not help. Change the input to this read so the required Git command can start, or review the affected change another way. Reviewing only the other files leaves the range incomplete. A separate review does not complete the refused DDF read."#;
/// The server's reference.
const SPAWNF_MCP: &str = r"They return error 3 with the fixed message for an ordinary failure to start Git for a binary file's second reading as text. RPC and daemon `review.change` return the same error and message for an ordinary failure to start Git for the version check or pre-command configuration listing required before that reading (see [R85](../release-notes/0.11.2.md)). For `git version`, this fixed message applies to an ordinary launch failure when admission is being checked for the second reading itself. During initial repository discovery, a failed version start keeps discovery's own diagnostic. If another request clears the shared admission decision before `git check-attr`, an ordinary failed version start there can take the attribute fallback without a separate diagnostic. Any second reading that follows must still pass admission and its required configuration checks.";
/// The changelog's row.
const SPAWNF_CHANGELOG: &str = r"- **Changed behaviour, refused where 0.11.1 answered (KI-479).** If Git failed to start for a binary file’s second reading as text, 0.11.1 could return the binary change without its lines or their hazards. DDF now refuses the read if Git cannot start for that reading or for the required version check or configuration listing before it. It also refuses the read if either check exits with an error, if DDF cannot read its output or if the version check exceeds its 4 KiB output limit. See R85 in the [release notes](docs/release-notes/0.11.2.md).";
/// The changelog's row on what a Rust caller changes (Astra's report 7, item 7).
const SPAWNF_CHANGELOG_RUST: &str = r"- **Rust source compatibility (KI-479).** Handle the new `GitAcquireError::RequiredStartFailed` variant and update constructors and field patterns for `GitAcquireError::Spawn` and `NotAdmitted::Launch`. The patch crate now exports `SpawnStage` and `REQUIRED_START_FAILED`. See R85 in the [release notes](docs/release-notes/0.11.2.md).";
/// The commands' reference: what a second reading refuses.
const SPAWNF_READING: &str = r"Since 0.11.2 DDF refuses the read if Git cannot start for the second reading or for its required version check or pre-command configuration listing. It also refuses the read if either check exits with an error, if DDF cannot read its output or if the version check exceeds its 4 KiB output limit. If either check times out or the pre-command listing exceeds its output cap, DDF keeps the file’s label as before.";
/// The commands' reference: what each surface answers.
const SPAWNF_SURFACES: &str = r"If Git fails to start for a binary file’s second reading as text or for its required version check or pre-command configuration listing, one-shot Git selections exit 3, RPC and daemon `review.change` return error 3 and MCP `review_change` returns a tool error.";
/// The output's reference.
const SPAWNF_OUTPUT: &str = r#"If the byte budget or time limit cuts short a binary change's second reading and DDF returns a result, `rank.v0` and `git-acquisition.v0` show `"diff_suppressed": "attribute"` if that label was already established and `"diff_suppressed": "unread"` otherwise. The `review.v0` document returned by `--git-* --json` omits this field. Since 0.11.2, if Git cannot start for the second reading, DDF refuses the read. One-shot Git selections exit 3 and RPC and daemon requests return error 3."#;
/// The diagnostics' reference: the causes of `unread`.
const SPAWNF_UNREAD: &str = r"the second reading started but failed, on a non-Unix system DDF could not supply a renamed file's old path for the second reading, or DDF could not use the result";
/// The diagnostics' reference: no document.
const SPAWNF_NO_DOCUMENT: &str = r"If Git cannot start for a required second reading, DDF refuses the read and returns no diagnostics document.";

/// Each of her texts once where she places it, with the words before and after it; and the message
/// R85 quotes is the constant the product prints (Vesper's, answer 16, section 2).
#[test]
fn spawnf_texts_are_placed() {
    const NOTES: &str = "docs/release-notes/0.11.2.md";
    const COMMANDS: &str = "docs/reference/commands.md";
    const DIAGNOSTICS: &str = "docs/reference/diagnostics.md";
    for (document, placed) in [
        (
            "SECURITY.md",
            format!(
                "\n  {POSTL_K2} {SPAWNF_SECURITY} A Git command refused before launch gets no post-command listing."
            ),
        ),
        (NOTES, format!("\n{SPAWNF_R85}\n")),
        (
            "docs/reference/mcp-sdk-daemon.md",
            format!("can run a hook. {SPAWNF_MCP} MCP `review_change` reports each refusal"),
        ),
        ("CHANGELOG.md", format!("\n{SPAWNF_CHANGELOG}\n")),
        ("CHANGELOG.md", format!("\n{SPAWNF_CHANGELOG_RUST}\n")),
        // (and no copy of it inside another line, or on a last line without its end)
        ("CHANGELOG.md", SPAWNF_CHANGELOG_RUST.to_owned()),
        (
            COMMANDS,
            format!("unless the failure requires refusal. {SPAWNF_READING} DDF takes paths"),
        ),
        (
            COMMANDS,
            format!("with `isError: true`. {SPAWNF_SURFACES} None of these refusals"),
        ),
        (
            "docs/reference/output-and-exit-codes.md",
            format!("(an argument that is not UTF-8). {SPAWNF_OUTPUT} File statuses"),
        ),
        (
            DIAGNOSTICS,
            format!("byte budget or the time limit, {SPAWNF_UNREAD} (a copy Git gives"),
        ),
        (
            DIAGNOSTICS,
            format!("so that is not a repair.\n\n{SPAWNF_NO_DOCUMENT}\n\n## Readings\n"),
        ),
        (
            DIAGNOSTICS,
            "or\ndoes not parse). In some of these ways an attribute is".to_owned(),
        ),
    ] {
        assert_eq!(
            repo_text(document).matches(&placed).count(),
            1,
            "not once in {document}: {placed}"
        );
    }
    let source = repo_text("crates/deep-diff-forge-core/src/git.rs");
    let printed = const_value(&source, "REQUIRED_START_FAILED");
    assert!(SPAWNF_R85.contains(&format!("message. \"{printed}\"")));
}

/// Register KI-491 (Astra's report 8, accepted in Vesper's report 9): the long paths, one text in
/// two documents, first of the paragraphs of R85 and in the commands' reference.
const KI491_LONG_PATHS: &str = r"**Long paths (KI-491).** A binary file's path can exceed the operating system's limit on command arguments and prevent Git from starting for the required second reading as text, even when Git is working correctly. Since 0.11.2, DDF then refuses the entire selected read, including other files it could read, and returns no review. The fixed error message neither names the path nor distinguishes this limit from other reasons Git could not start. Repeating the same range under the same limits will fail again. Reinstalling a working copy of Git will not help.";
/// The same register entry's evidence, among the stated limits.
const KI491_EVIDENCE: &str = r"- **Long paths in binary changes (KI-491, R85).** On Linux, a two-commit range created with `git fast-import` contained a file with a 140,705-byte path and a file named `short.bin`. The 0.11.2 build under review refused the whole range with each of `--json`, `--rank` and `--outline`. With `--json`, standard output was empty and standard error carried the fixed message quoted in R85. In the review JSON from both older builds tested, the entry for the long path had no hunks and the entry for `short.bin` included its text. The reviewer reported the suppression label `attribute` for the long path. The review JSON omits that field, so those documents cannot confirm the label. The result suggests `E2BIG`, but there was no system call trace. The path length is an example. The failure threshold was not measured. The test did not cover macOS, whether a hosting service would accept such a path, or other commands that take paths as arguments.";

/// The commands' reference has the long paths once, between the binary reading and the listing
/// after a command; the notes have the evidence once, outside the bullet on SA3.
#[test]
fn ki491_texts_are_placed() {
    for (document, before, text, after) in [
        (
            "docs/reference/commands.md",
            "marks the remaining binary changes `unread`.\n\n",
            KI491_LONG_PATHS,
            "\n\nDuring patch acquisition, DDF checks the Git configuration again",
        ),
        (
            "docs/release-notes/0.11.2.md",
            "architectural change that closes them is planned (SA3), not in this release.\n",
            KI491_EVIDENCE,
            "\n- **The hooks' stated limits**",
        ),
    ] {
        let words = repo_text(document);
        assert_eq!(
            words.matches(text).count(),
            1,
            "KI-491: not once in {document}: {text}"
        );
        assert!(
            words.contains(&format!("{before}{text}{after}")),
            "KI-491: in another place of {document}: {text}"
        );
    }
}

/// R85 goes on with these (Astra's report 7, item 7): the admission's diagnostics.
const SPAWNF_DIAGNOSTICS: &str = r"**Git admission diagnostics.** If an admission command starts but an I/O error prevents DDF from reading its result, the error detail now says “`{what}` was started, but its result could not be read: {e}”. Here `{what}` names the command and `{e}` is the I/O error. Clients can receive a general Git error without that detail. The fixed message in R85 applies only to the ordinary start failures described there.";
/// And what a Rust caller changes.
const SPAWNF_RUST_SOURCE: &str = r"**Rust source compatibility.** `deep_diff_forge_patch` now exports `SpawnStage` and re-exports `deep_diff_forge_core::git::REQUIRED_START_FAILED`. Exhaustive matches on `GitAcquireError` must handle the new `RequiredStartFailed` variant, which refuses the whole read. `GitAcquireError::Spawn` gains `stage: SpawnStage` (`NotStarted`, `VersionCheck` or `Started`). In `deep_diff_forge_core::git_admission`, `NotAdmitted::Launch` gains `started: bool`. Supply the new fields when constructing these variants. In patterns, bind the fields or use `..` to ignore them.";

/// The paragraphs of R85 once each, and in their order between its first line and R86.
#[test]
fn spawnf_the_paragraphs_of_r85_are_placed_in_order() {
    let notes = repo_text("docs/release-notes/0.11.2.md");
    for text in [KI491_LONG_PATHS, SPAWNF_DIAGNOSTICS, SPAWNF_RUST_SOURCE] {
        assert_eq!(notes.matches(text).count(), 1, "not once: {text}");
    }
    let unit = format!(
        "\n{SPAWNF_R85}\n\n  {KI491_LONG_PATHS}\n\n  {SPAWNF_DIAGNOSTICS}\n\n  {SPAWNF_RUST_SOURCE}\n\n- **R86.** (RBASE, KI-487)"
    );
    assert!(notes.contains(&unit), "R85 goes on otherwise than: {unit}");
}

/// Package RBASE (register KI-487): the documents' texts of rulings 4, 4a, 5a and 7, Astra's words
/// with Vesper's replacements, each with its document.
const RBASE_TEXTS: [(&str, &str); 35] = [
    // W1
    (
        "docs/reference/agent-hooks.md",
        r"Since 0.11.2 (KI-487), if DDF cannot verify that commit or read the ledger back to the required `start` record, it holds the resumption and records neither a session base nor a `start` record. While the note is present and the resumption is pending, later hooks that reach the check use only the history eligible when the resumption began. A later start cannot replace the earlier one. If the original history establishes that this working tree had no earlier start and the note records no failed lookup, the session can begin at the commit `HEAD` names when the check finishes. Once the session has a recorded base, these hooks do not repeat the resumption lookup.",
    ),
    // W2
    (
        "docs/reference/agent-hooks.md",
        r#"**A resumed session can be held before it has a base (since 0.11.2, KI-487).** If DDF cannot verify the earlier start, the hold message includes "DDF could not verify the recorded base of this resumed session. No new session start or base was recorded. Earlier history remains unchanged. Resolve the Git or history-reading failure, then retry the resumed start." A descriptor refusal, Git version refusal or configuration hold keeps its own message. Each Stop that reaches the check and cannot resolve the resumption blocks and records no pass, even after a previous block.

DDF tries to save a pending-resumption note before the initial Git check. If it cannot save the note, make the state directory usable and retry the resumed start. A later hook may otherwise have no evidence of the resumption. The note can preserve which earlier start to check. If it does, resolve the Git or ledger problem and retry the resumed start. A later `PostToolUse` or `Stop` can also complete the check and record the earlier base without another `SessionStart`. No particular hook is guaranteed to do so. If DDF could not establish which history was eligible, today's ledger alone cannot settle the question. A changed or truncated ledger must match the required original history before DDF can use it again.

DDF cannot tell a missing commit from one it cannot read. If the earlier commit is gone, the resumption stays held. New resumptions in that working tree can encounter the same hold. With a valid project baseline and readable ledger and accepted policy, a fresh `startup` session can record a later start for subsequent new resumptions. It cannot change the earlier start of a pending resumption or repair a damaged ledger.

If the hold message names a note file, the owner can deliberately abandon that resumption. Removing just that note gives up protection against starting from a later commit. It recovers no earlier base. Start a new session with `source` `startup`, subject to the project's ledger, policy and initialization checks. Earlier work is outside its own session range, but the project ledger may still require that work to be judged. Repeating `resume` on the held session does not start a fresh session. DDF does not abandon the resumption automatically. These rules describe how a resumed session finds its base. A fresh start has separate checks on the project's ledger and policy record."#,
    ),
    // W3
    (
        "docs/reference/agent-hooks.md",
        r"When a conversation resumes under a new session ID with `source` `resume`, `compact` or `clear`, DDF looks for the last eligible start of that working tree. If DDF cannot verify the earlier base, the resumption stays held while the lookup is unresolved. When the session takes that base, the policy there judges the conversation as it would have in the original session. A policy the conversation tightened later does not apply to that earlier work either.",
    ),
    // W4
    (
        "docs/reference/agent-hooks.md",
        r"A session-start hook holds the lock while it reads and records session state. If it cannot get the lock in two seconds, a first start records no session base and says so. A resumed start can still leave a pending-resumption note before it tries to acquire the lock. If the earlier base cannot be verified, the resumption stays held while the lookup is unresolved. A repeated start preserves the session's recorded baseline and can report it even when another hook holds the session lock. For `resume`, `compact` or `clear`, DDF opens the session's state directory and keeps it open. Before using the baseline, DDF checks that the path still names that directory. If DDF can look up files by name but cannot open the directory for reading, the resumed start cannot complete. Unless another hold takes precedence, DDF reports that it could not save the pending-resumption note, even if a baseline is already recorded. The saved baseline remains unchanged. Restore read access to the state directory, then retry the resumed start.",
    ),
    // W5
    (
        "docs/reference/agent-hooks.md",
        r"and a `SessionStart` with `source` `resume`, `compact` or `clear` looks for the last eligible start of that working tree if the session has no base yet. The resumption stays held if DDF cannot verify the earlier base. The agent can edit or remove the ledger and its project baseline. Removing the ledger after a failed lookup does not release the session while its pending-resumption note records that failure. DDF needs matching history and a verified earlier start. If the same account also removes the note, DDF can lose the evidence that the lookup failed. A genuinely fresh `startup` can choose `HEAD` as its session base only when the required project-history, policy and initialization checks permit it; that commit may contain a policy loosened earlier in the conversation. The project's accepted policy also applies where the ledger still establishes it.",
    ),
    // W6a
    (
        "docs/reference/agent-hooks.md",
        r", `.resuming` (the pending-resumption note, since 0.11.2)",
    ),
    // W6b
    (
        "docs/reference/agent-hooks.md",
        r"The pending-resumption note is one line of JSON with a 4,096-byte read limit. It identifies the session and records how far the resumption got. When possible it identifies the repository and working tree and records byte counts and SHA-256 digests for the ledger and its readable prefix as the resumption began. Otherwise it records why DDF could not establish that history. The note establishes neither a session base nor a ledger `start` record.",
    ),
    // W7
    (
        "SECURITY.md",
        r"A `SessionStart` held at the initial Git check writes no session base or ledger record. For `resume`, `compact` or `clear` without a recorded base, DDF first tries to save a pending-resumption note in the user's state directory (`session-<hash>.resuming`). This requires no Git command. The note can survive an initial Git hold. The hook reports a failure to save it. In that case, make the state directory usable and retry the resumed start. A later hook cannot infer a resumption from evidence that was never saved.

  Until the session has a base, a hook that finds the note must resolve the resumption before relying on a new base. Where the note identifies the repository, working tree and original ledger history, DDF checks that history and restricts the lookup to starts eligible at the time. Later appends cannot move the selection forward. An unreadable or unrecognized note, a note without a usable history boundary, or a mismatch in the required history keeps the resumption held. Damage that could hide the applicable start cannot be ignored. If the note records a failed lookup, finding no earlier start does not release the hold. A Stop that reaches this check and cannot resolve it blocks and records no pass. A readable, intact history showing no earlier start for this working tree allows a session with a `begun` note to use the current `HEAD`. A `held` note requires the earlier start to be verified.

  This protection requires a note saved in the same supported state directory and a compatible build. It cannot cover a start that never ran, a failed publication, a different state directory, an older build that ignores the note or removal of the note by the same account. Failure to inspect the directory does not establish that the note is absent. If DDF cannot inspect the state directory to determine whether a pending-resumption note exists, it cannot safely establish the base to use. `PostToolUse` reports an initialization-state hold and `Stop` blocks and records no pass. This can also affect a new session. Restore access to the state directory and retry.

  When the initial hold leaves neither a recorded base nor a pending-resumption note, DDF can lose the distinction between that start and a missing start hook (BASE-1). Without other evidence of the start, a later unheld hook can record the project and the then-current base with `by_start` false. Work already present then lies outside this session's range. The hook reports the gap. The project ledger may independently identify commits still due for judgement. A repository writer who can introduce a hold, make commits and remove the hold can therefore move the unprotected session's base forward. Resolve the hold before starting a fresh session. That session does not recover the earlier range.",
    ),
    // W8 in SECURITY.md
    (
        "SECURITY.md",
        r"before it runs a judge or records a session base or ledger state. ",
    ),
    // W8 in docs/reference/agent-hooks.md
    (
        "docs/reference/agent-hooks.md",
        r"before it runs a judge or records a session base or ledger state. ",
    ),
    // W8 in docs/release-notes/0.11.2.md
    (
        "docs/release-notes/0.11.2.md",
        r"before it runs a judge or records a session base or ledger state. ",
    ),
    // W8 in CHANGELOG.md
    (
        "CHANGELOG.md",
        r"before it runs a judge or records a session base or ledger state. ",
    ),
    // W8 appended
    (
        "SECURITY.md",
        r"Before the initial Git check, a resumed start without a recorded base can save a pending-resumption note even if the check then holds the hook (BASE-1). If DDF cannot verify the earlier base, it holds the resumption (KI-487).",
    ),
    // W8b
    (
        "docs/release-notes/0.11.2.md",
        r"If a resumed start kept a pending-resumption note, later hooks that reach the check must resolve the resumption before taking a base (KI-487). The missing-start fallback described here applies when no such note or other start evidence remains.",
    ),
    // W8b companion
    (
        "docs/reference/agent-hooks.md",
        r"If no session-start hook recorded the project and base and no pending-resumption note or other start evidence remains, a later hook can record them using the then-current `HEAD`.",
    ),
    // W9
    (
        "docs/release-notes/0.11.2.md",
        r"- **R86.** (RBASE, KI-487) A session with no recorded base that starts with `source` `resume`, `compact` or `clear` looks for the last eligible start of its working tree. A reading of the 0.11.1 source shows that a failed lookup could be treated as no earlier start. The session could take `HEAD` permanently and a stop could pass under a policy committed during the conversation. DDF now holds the resumption if it cannot verify the earlier base or read the history needed to find it. It records neither a session base nor a ledger `start` record for that unresolved lookup. A damaged or unrecognized record encountered before the applicable start is found can prevent verification. If the original history establishes that there was no earlier start and the note records no failed lookup, the session can still begin at `HEAD`. An initial Git hold keeps its own message and can leave a pending-resumption note. Once that hold clears, DDF still has to resolve the pending resumption.

  Resolve the Git or history problem and retry the resumed start. A later hook that reaches the check can also recover the earlier base if the note preserved enough evidence and verification succeeds. An intervening session cannot supply a substitute start. If the earlier commit is gone, the resumption remains held. With a sound project baseline, ledger and accepted policy, a fresh `startup` session can establish a later start for new resumptions. It cannot release the old one or repair unreadable history. If the message identifies a note file, the owner can deliberately abandon that resumption by removing only the named note and starting a fresh session. This gives up protection against a later base. A fresh session still has to satisfy the project's ledger, policy and initialization checks. Earlier work is outside its own session range, but the project ledger may still require that work to be judged.",
    ),
    // W10
    (
        "CHANGELOG.md",
        r"- **Changed behaviour for resumed sessions (KI-487).** When a resumed session has no recorded base and DDF cannot verify the earlier base or read the history needed to find it, DDF holds the resumption and records no base. In 0.11.1 the session could instead begin at `HEAD`.",
    ),
    // W11
    (
        "docs/CLAUDE_CODE_BASH_CLI.md",
        r"Establishes the session's project, base commit and baseline commit list and runs the `agent doctor --gate` readiness check. On `resume`, `compact` or `clear` without a recorded base, DDF looks for the earlier start of this working tree. An unresolved lookup holds the resumption. A fresh `startup` can begin at `HEAD` when the required project-history, policy and initialization checks permit it.",
    ),
    // W11 Stop
    (
        "docs/CLAUDE_CODE_BASH_CLI.md",
        r"A failing verdict can block once per failing line. A Git hold or an unresolved resumption can block repeated Stop invocations without a failing verdict.",
    ),
    // ruling 4a, q1
    (
        "SECURITY.md",
        r"If DDF cannot inspect the state directory to determine whether a pending-resumption note exists, it cannot safely establish the base to use. `PostToolUse` reports an initialization-state hold and `Stop` blocks and records no pass. This can also affect a new session. Restore access to the state directory and retry.",
    ),
    // ruling 4a, q2
    (
        "docs/reference/agent-hooks.md",
        r"**Exception for unknown pending-resumption status.** If DDF cannot inspect the state directory to determine whether a pending-resumption note exists, `PostToolUse` reports an initialization-state hold and `Stop` blocks and records no pass, even for a new session. A Stop that reaches a known resumption's check and cannot resolve it also blocks. The stateless fallback below does not apply in either case. An unusable session-state file alone does not trigger this exception when DDF can establish that no pending-resumption note exists.",
    ),
    // ruling 4a, q3
    (
        "docs/reference/agent-hooks.md",
        r"- **A stop whose state cannot be used can still judge the tree** (0.11.0, F12.d; owner decision OD-J, with the pending-resumption exception added in 0.11.2, KI-487). This stateless fallback applies only when no unresolved pending-resumption note or unknown note-presence condition requires a hold as described above. An unusable state file, a schema this build cannot read, an unusable directory where note absence can be established, an invalid key, mismatched lists or another hook holding the session's lock can still take this fallback. It judges without using the session's saved memory or lists and does not write those state files. Checking whether a pending note exists precedes that fallback; failure to inspect its directory is not proof of absence. With no session memory, it finds the project from its input as a new session does,",
    ),
    // ruling 4a, q4
    (
        "docs/reference/agent-hooks.md",
        r"A Stop whose session state cannot be used follows the stateless judging and recording rules above only when the pending-resumption check permits that fallback. An unresolved known resumption or unknown pending-note status takes the hold path first; it is not one of these once-per-turn stateless outcomes.",
    ),
    // ruling 4a, q5
    (
        "docs/release-notes/0.11.2.md",
        r"Since 0.11.2, if DDF cannot inspect the state directory to determine whether a pending-resumption note exists, `PostToolUse` reports an initialization-state hold and `Stop` blocks without judging or recording a pass, even for a new session. This narrows the stateless-stop fallback documented in 0.11.0 under OD-J for an unusable state directory. An unusable state file alone still permits that fallback when no pending note exists and its absence can be established.",
    ),
    // ruling 4a, q6
    (
        "CHANGELOG.md",
        r"The stateless-stop fallback now excludes an uninspectable state directory when DDF cannot determine whether a pending-resumption note exists; Stop blocks in that case, including for a new session. An unusable state file with verified absence of a note retains the stateless fallback.",
    ),
    // ruling 5a, 2a
    (
        "docs/reference/agent-hooks.md",
        r"**Why a retry can still be held.** To establish which earlier starts are eligible for a resumption, DDF must acquire a shared lock before reading an existing ledger. The 200 ms deadline applies only to acquiring that lock. It does not limit the time spent on file I/O or the time until the hook returns. If the file system lacks ledger locks or DDF cannot acquire the lock by the deadline, DDF skips the read. If it saves an `unanchored` pending-resumption note with reason `ledger_unread`, releasing the lock or restoring access later cannot establish which starts were eligible when the resumption began. With no usable recorded session base, that saved unresolved note keeps the resumption held. If the note already preserves the original history boundary, a temporary lock failure on a later lookup can be retried against that same history.",
    ),
    // ruling 5a, 2b
    (
        "docs/reference/agent-hooks.md",
        r"If a resumed start cannot read or recognize its saved session state and no earlier usable note preserves the resumption's context, DDF can save an `unanchored` note with reason `state_unread`. It leaves the state file unchanged. Removing that file or replacing it with an empty state does not resolve the note. With no usable recorded session base, later hooks that encounter the unresolved note remain held. The owner can abandon the resumption as described above, giving up the note's protection. DDF does not abandon it automatically.",
    ),
    // ruling 5a, 2c
    (
        "docs/release-notes/0.11.2.md",
        r"A resumed start can leave an unanchored pending note if DDF cannot read the saved session state or cannot lock an existing ledger to capture the original history. The lock can be unavailable because the file system lacks ledger locks or the lock remains busy through the 200 ms acquisition deadline. If such a note is saved, restoring access or removing a damaged state file cannot reconstruct the missing history boundary. With no usable recorded session base, that saved unresolved note keeps the resumption held unless its owner abandons it as described above.",
    ),
    // ruling 5a, 3a
    (
        "docs/reference/agent-hooks.md",
        r"If neither `XDG_STATE_HOME` nor `HOME` supplies a state location, DDF has nowhere to create the hook's scratch directory. A Stop that reaches this missing-state/scratch refusal reports UNJUDGED, judges nothing and does not block. The lack of a state location does not itself trigger an initialization-state hold. An earlier Git version, configuration or descriptor hold still blocks.",
    ),
    // ruling 5a, 3b
    (
        "docs/reference/agent-hooks.md",
        r"If DDF can look up the note by name and establish that it is absent, inability to list the directory does not by itself trigger this hold.",
    ),
    // ruling 5a, before a state file that is there
    (
        "docs/reference/agent-hooks.md",
        r"The following stateless behaviour is subject to the pending-resumption check. If the note's presence is unknown or a known resumption cannot be resolved, Stop blocks instead.",
    ),
    // ruling 5a, a removed state file
    (
        "docs/reference/agent-hooks.md",
        r"Removing the session state file does not remove the pending-resumption note or resolve a held resumption. Where no pending-resumption hold applies, the missing-start rules (F13.b) govern a removed state file. A Stop can use the stateless fallback while the unusable file remains.",
    ),
    // ruling 5a, a newer state file
    (
        "docs/reference/agent-hooks.md",
        r"The newer state file remains unchanged. A Stop can judge without it under the stateless rules above only when the pending-resumption check permits that fallback.",
    ),
    // ruling 5a, startup
    (
        "docs/reference/agent-hooks.md",
        r"With `startup`, the session can begin at `HEAD` if the required project-history, policy and initialization checks permit it.",
    ),
    // ruling 7, the end of R86
    (
        "docs/release-notes/0.11.2.md",
        r"For `resume`, `compact` or `clear`, DDF can refuse the start even when the session already has a recorded baseline. Reading individual files by name is insufficient. DDF must open the state directory for reading and verify that it is still using the same directory. If DDF cannot open the directory, the saved baseline remains unchanged. Restore access to the original directory and retry the resumed start. If another directory takes its place during the start, DDF cannot substitute the replacement's base or pending note for the original. A replacement detected at the directory check can put the start on hold. If the directory is replaced later, DDF can record the original verified base in the ledger and still report that it could not save the session state.",
    ),
];

/// Each of those texts stands once in its document; the hold sentence the hooks' reference quotes
/// is the constant the product prints (Vesper's, answer 26, point 2). The last of them ends the
/// entry R86, and the register's row 27 says where its words were narrowed since (ruling 7).
#[test]
fn rbase_texts_are_placed() {
    for (document, text) in RBASE_TEXTS {
        assert_eq!(
            repo_text(document).matches(text).count(),
            1,
            "not once in {document}: {text}"
        );
    }
    let source = repo_text("crates/deep-diff-forge-cli/src/hook_run.rs");
    let printed = const_value(&source, "HOLD_UNVERIFIED_BASE");
    let quoted = printed.trim_start_matches("HOLD (this stop is blocked): ");
    let (_, reference) = RBASE_TEXTS[1];
    assert!(reference.contains(&format!("includes \"{quoted}\"")));

    let notes = repo_text("docs/release-notes/0.11.2.md");
    let ((_, before), (_, last)) = (RBASE_TEXTS[27], RBASE_TEXTS[34]);
    let end = format!("\n  {before}\n\n  {last}\n\n### Accepts where 0.11.1 refused\n");
    assert_eq!(notes.matches(&end).count(), 1, "THE END OF R86 is another");
    let narrowed = r"*(Lane snapshot. For `resume`, `compact` or `clear`, DDF can preserve the baseline without reporting it if it cannot open the state directory for reading. See R86 for the release behaviour.)*";
    let row = "| 27 | a first session start under a held session lock records nothing and says so ";
    let cell = format!(
        "\n{row}(a repeated start with a saved baseline reports the baseline) {narrowed}; "
    );
    assert_eq!(notes.matches(narrowed).count(), 1, "THE NOTE ON ROW 27");
    assert_eq!(notes.matches(&cell).count(), 1, "ROW 27 has it elsewhere");
}

/// Ruling 2 of package SCRDIR (KI-493, KI-494): Astra's texts on the hooks' scratch directory, each
/// with its document, a paragraph a row.
const SCRDIR_TEXTS: [(&str, &str); 30] = [
    // D1
    (
        "docs/release-notes/0.11.2.md",
        r"Before writing `.gitignore` or clearing stale entries there, DDF must open the scratch directory for reading, verify its location and confirm that its path still names the open directory. DDF checks ownership and mode on the open directory and refuses if the effective user does not own it or its group or others can write it. DDF does not check the owner and mode of every parent (KI-366). Use a readable directory you own (mode 0700), or set `XDG_STATE_HOME` to the absolute path of a private, writable directory you own.",
    ),
    // D2
    (
        "docs/release-notes/0.11.2.md",
        r"Before writing the scratch directory's `.gitignore` or clearing stale entries there, DDF opens the directory for reading without following a final symbolic link. It checks the owner, mode and resolved location of the open directory and confirms that the original path still refers to it. A directory the hook cannot open for reading is refused, even if the user can write to it and enter it (mode 0300). DDF can also refuse if it runs out of file descriptors or the file system cannot supply consistent identities for the path and the open directory. Neither failure proves that the directory moved.",
    ),
    // D2
    (
        "docs/release-notes/0.11.2.md",
        r"DDF examines up to 4,096 entries in each applicable directory. It lists and opens stale entries through the open scratch directory in the user's state location. If DDF detects during cleanup that the scratch path is missing, no longer names the open directory or cannot be checked, it stops cleanup and refuses the allocation. It checks that path again after cleanup, before attempting to create a directory for the hook. A failed check at either point means DDF creates no new hook directory in that attempt. Earlier removals stand.",
    ),
    // D2
    (
        "docs/release-notes/0.11.2.md",
        r"Use a state location whose path others cannot change. When clearing stale entries under `deep-diff-forge/scratch` in the user's state directory, DDF rechecks the scratch directory and the stale entry before recursive removal, then removes the entry by path. A lock on an open directory leaves its name free to change. Anyone who can change a name or a parent directory after the check can redirect removal. The same risk applies when DDF finds or creates parent directories, when Git, the judge or the hook later uses the path, and when the hook removes its directory at normal exit. Cleanup of older scratch directories under the Git common directory still runs separately, before DDF opens the scratch directory under the user's state directory.",
    ),
    // D3
    (
        "SECURITY.md",
        r"Keep the hooks' state in a location whose path untrusted users and processes cannot change. DDF checks containment before creating the scratch directory under the user's state location or any of its parents. By then DDF may already have created the separate `deep-diff-forge/` directory under the Git common directory and cleaned up older scratch directories there. It opens `deep-diff-forge/scratch` for reading without following a final symbolic link, checks that the effective user owns the open directory and that neither its group nor others can write it, and verifies its location and pathname identity before publishing `.gitignore` or clearing stale entries there. When allocating scratch space for a hook, DDF refuses to proceed if it cannot open the scratch directory for reading or verify its location and identity. DDF uses the open scratch directory to publish `.gitignore`, list and open stale candidates without following their final links, and request a new `tmp-r…` directory with mode 0700. It opens that entry in a separate step. Before returning its path, DDF verifies that the directory it opened is empty, belongs to the effective user and grants no permissions to its group or others. It also checks that the scratch path and the entry's path still name the two open directories. Where locking works, DDF holds the child's lock through these checks and until it accepts the directory. The same checks apply where locking is unavailable.",
    ),
    // D3
    (
        "SECURITY.md",
        r"A scratch allocation examines up to 4,096 entries in each applicable directory. A hook holds a lock on its `tmp-r…` directory while it works where the file system supports locks. Cleanup skips a current-format entry if it cannot acquire the lock without waiting (`a_check_of_another_repository_leaves_a_live_stop_s_scratch`). For pre-0.11.0 names (`tmp-<pid>`), cleanup relies on `/proc` to report that the process is gone. Hooks in different process ID namespaces can mistake a live process for a dead one. Cleanup can then remove a legacy `tmp-<pid>` directory that a hook in another process ID namespace is still using.",
    ),
    // D3
    (
        "SECURITY.md",
        r"When cleaning up under `deep-diff-forge/scratch` in the user's state directory, DDF opens each candidate as a directory without following a final symbolic link. Before recursive removal, DDF checks that the scratch path still names the open scratch directory and that the candidate's path, checked without following a final link, has the same device and inode numbers as the open candidate. If only the candidate check fails, DDF skips that entry. If the scratch path is missing, no longer names the open scratch directory or cannot be checked, DDF stops clearing entries and refuses the allocation. It checks the scratch path again after cleanup, before attempting to create the hook's directory. If either check of the scratch path fails, DDF creates no new hook directory in that attempt, even if the name later matches again. For a `tmp-r…` entry, DDF holds the directory lock through removal. The lock cannot prevent a name change. Removal uses the path in a separate step. Anyone able to replace the entry, the base or an ancestor after the check can redirect it.",
    ),
    // D3
    (
        "SECURITY.md",
        r"DDF also uses paths to find and create parents, without checking each parent's owner and mode. Git, the judge, later reads and writes of commit lists, policies and patches, and cleanup at normal exit still use paths that can be redirected. Mode 0700 on the final directory alone cannot prevent this. DDF separately checks for scratch directories left by pre-0.11.2 builds under `deep-diff-forge/` in the Git common directory before opening the scratch directory in the user's state directory.",
    ),
    // D4
    (
        "docs/advisories/DDF-2026-013.md",
        r"Before publishing `.gitignore` or clearing stale entries, DDF checks the owner, mode and location of the scratch directory it opened for reading and confirms that the path still refers to that directory. DDF uses that open directory to list and open stale candidates and to create and open the hook's own directory. It checks both paths again before returning the new one. Recursive removal still uses a path after a separate check. Later file and subprocess operations and cleanup at normal exit also use paths that anyone able to replace a name or an ancestor can redirect. Apple's Git capability probe still checks and uses this directory by path.",
    ),
    // D5
    (
        "SECURITY.md",
        r"In 0.11.2 DDF lists `.gitignore.<hex>.partial` names in the state or scratch directory it holds open and removes matching entries through that same open directory. A matching name does not establish that the publisher has stopped. Cleanup can still remove a partial file another hook is publishing and cause that publication to fail.",
    ),
    // D5
    (
        "docs/advisories/DDF-2026-013.md",
        r"In 0.11.2 DDF lists `.gitignore.<hex>.partial` names in the state or scratch directory it holds open and removes matching entries through that same open directory. A matching name does not establish that the publisher has stopped. Cleanup can still remove a partial file another hook is publishing and cause that publication to fail.",
    ),
    // D6
    (
        "docs/reference/agent-hooks.md",
        r"When allocating scratch space for a hook, DDF refuses to proceed if it cannot open the scratch directory for reading or verify its location and identity. Check that you own the directory, can read and write it and can traverse its parents. If necessary, set `XDG_STATE_HOME` to the absolute path of a private, writable directory you own outside the judged trees and Git directories, then retry.",
    ),
    // D7
    (
        "docs/release-notes/0.11.2.md",
        r"- **Apple Git capability probe (KI-496, open in 0.11.2).** The probe still needs a protected state location because anyone who can replace a path component after the probe checks ownership, mode and location by path (including the allowed roots and current directory) can redirect creation of `git-probe-…`, file operations, Git runs, size checks or removal.",
    ),
    // before KI-494
    (
        "SECURITY.md",
        r"Before KI-494, DDF listed the state or scratch directory by path but removed only matching `.gitignore.<hex>.partial` entries through the directory it already held open. By replacing the directory at that path, a process running under the same account could cause DDF to remove a matching partial file in the open directory and interrupt publication. It could neither redirect removal into the replacement directory nor select a name outside that pattern.",
    ),
    // before KI-494
    (
        "docs/advisories/DDF-2026-013.md",
        r"Before KI-494, DDF listed the state or scratch directory by path but removed only matching `.gitignore.<hex>.partial` entries through the directory it already held open. By replacing the directory at that path, a process running under the same account could cause DDF to remove a matching partial file in the open directory and interrupt publication. It could neither redirect removal into the replacement directory nor select a name outside that pattern.",
    ),
    // ruling 13
    (
        "SECURITY.md",
        r"**KI-493 retained limit — scratch child creation/open substitution.** Creation and opening are separate operations. DDF validates the directory it opened but cannot prove it created that directory. A writer able to change the entry or an ancestor can put an empty directory with the same owner and no group or other permissions in its place before the open. Such a directory can pass the checks. A lock cannot prevent a writer with that authority from changing a name after a check.",
    ),
    // ruling 13
    (
        "SECURITY.md",
        r"Only cleanup of legacy `tmp-<pid>` directories relies on `/proc` to establish that the process is gone. For a `tmp-r…` directory, cleanup tries to lock the directory without waiting and skips it if it cannot obtain the lock.",
    ),
    // ruling 13
    (
        "SECURITY.md",
        r"Cleanup of older scratch directories under the Git common directory still uses paths without the new scratch/candidate identity comparisons. Apple's Git capability probe also remains outside this binding: it checks ownership, mode and location by path, including the allowed-root and current-directory checks, then creates and uses `git-probe-…`, checks its size and removes it by path (KI-496).",
    ),
    // ruling 13
    (
        "SECURITY.md",
        r"If DDF refuses the allocation because the newly opened candidate fails validation or cannot be checked, DDF leaves that candidate in place. A later allocation can remove the `tmp-r…` directory and its contents as stale scratch if DDF locks it without waiting and verifies both paths, but cleanup skips it if locking is unavailable. A refusal can leave a published `.gitignore` or an unused directory. DDF does not undo removals already completed.",
    ),
    // ruling 13
    (
        "docs/release-notes/0.11.2.md",
        r"**KI-493 retained limit — scratch child creation/open substitution.** DDF uses the open scratch directory to create a `tmp-r…` directory and then open the entry in a separate step. It checks that the directory it opened is empty, belongs to the effective user and grants no permissions to its group or others. It checks both paths against the open directories before returning the child's path. These checks cannot prove that DDF opened the directory it created. An empty replacement with the same owner and no group or other permissions can pass.",
    ),
    // ruling 13
    (
        "docs/release-notes/0.11.2.md",
        r"If DDF refuses the allocation because the candidate fails validation or cannot be checked, it leaves the candidate in place. A later allocation can remove the `tmp-r…` directory and its contents as stale scratch if DDF locks it without waiting and verifies both paths, but cleanup skips it if locking is unavailable. A refusal can also leave a published `.gitignore` or an unused directory.",
    ),
    // ruling 13
    (
        "docs/reference/agent-hooks.md",
        r"With a judge, a check that reaches scratch allocation asks for a `tmp-r<16 hex digits>` directory under `deep-diff-forge/scratch` in the user's state directory (under the Git common directory before 0.11.2). DDF creates the scratch base if needed. If validation fails, DDF refuses the allocation and leaves the candidate in place. On success the check uses the allocated directory for scratch indexes and objects, lists of commits for Git, the policy and patches for the judge.",
    ),
    // ruling 13
    (
        "docs/reference/agent-hooks.md",
        r"Where the file system supports locking, a hook holds a lock (`flock`) on the `tmp-r…` directory it uses. Cleanup skips a `tmp-r…` entry unless it can acquire the lock without waiting. The lock does not prevent the directory's name from changing.",
    ),
    // ruling 13
    (
        "docs/reference/agent-hooks.md",
        r"- Cleanup of a killed hook's `tmp-r…` directory requires a nonblocking directory lock. On a file system without locks, the directory and any patch it holds can remain until someone removes them. For a directory left by a build before 0.11.0 (`tmp-<pid>`), cleanup attempts removal only where `/proc` indicates that the process is gone (Linux).",
    ),
    // ruling 13
    (
        "SECURITY.md",
        r"(`deep-diff-forge/scratch`, mode 0700 requested on creation, beside",
    ),
    // ruling 13
    (
        "docs/release-notes/0.11.2.md",
        r"state directory now (mode 0700 requested on creation, beside",
    ),
    // ruling 13
    (
        "docs/advisories/DDF-2026-013.md",
        r"(`deep-diff-forge/scratch`, mode 0700 requested on creation);",
    ),
    // ruling 14
    (
        "SECURITY.md",
        r"and in 12 to 19 on the base of 0.11.2). At normal exit the hook attempts to remove its own `tmp-r…` directory. The scratch base must lie outside every working tree the hook",
    ),
    // ruling 14
    (
        "docs/release-notes/0.11.2.md",
        r"**New scratch directories (KI-493).** A readable scratch base you own can pass the permission check with mode 0755. DDF requests mode 0700 for each new `tmp-r…` directory and refuses it if the file system reports any permissions for the group or others. If the file system reports such permissions on every new directory, every scratch allocation there fails. Set `XDG_STATE_HOME` to the absolute path of a private, writable directory you own outside the judged working trees and Git directories on a file system that allows new directories with no group or other permissions. The 0.11.1 source had no such check on the new directory, so this refusal can be new in 0.11.2. This comparison is based on source code. No such file system was tested.",
    ),
    // the state files' paragraph
    (
        "SECURITY.md",
        r"When allocating scratch space for a hook, DDF checks the location and looks for a file or symbolic link by path before opening the scratch directory. It checks ownership and permissions on the open directory. Anyone who can replace a name or a parent directory can still redirect later operations that use the path.",
    ),
];

/// Each of those texts stands once in its document, the three refusals' words are the constants the
/// hooks print, and what the texts replaced stands in none of the documents.
#[test]
fn scrdir_texts_are_placed() {
    for (document, text) in SCRDIR_TEXTS {
        assert_eq!(
            repo_text(document).matches(text).count(),
            1,
            "not once in {document}: {text}"
        );
    }
    let source = repo_text("crates/deep-diff-forge-cli/src/hook_run.rs");
    for (name, text) in [
        (
            "SCRATCH_MOVED",
            r"could not be used because the system reported that the path was missing or that the entry at that path did not match the directory DDF opened. Restore a private, readable directory you own at that path, or set XDG_STATE_HOME to the absolute path of a private, writable directory you own. Then retry",
        ),
        (
            "SCRATCH_UNREADABLE",
            r"could not be opened for reading (permission denied). Check that you can read the directory and traverse its parent directories. Restore those permissions on a private directory you own, or set XDG_STATE_HOME to the absolute path of a private, writable directory you own. Then retry",
        ),
        (
            "SCRATCH_UNVERIFIED",
            r"Resolve the reported error and retry with a private, readable directory you own. To use another location, set XDG_STATE_HOME to the absolute path of a private, writable directory you own",
        ),
    ] {
        assert_eq!(const_value(&source, name), text, "{name}");
    }
    // (ruling 13: the refusals for the hook's own directory; the members match them as rendered)
    for text in [
        r"the hook's scratch entry {entry} failed validation. It must be an empty directory owned by the effective user with no permissions for its group or others. DDF did not remove the entry. Check that you own the scratch base {base}, can read, write and enter it, and can keep its path under your control. Alternatively, set XDG_STATE_HOME to the absolute path of a private, writable directory you own outside the judged working trees and Git directories. Then retry so DDF can allocate a fresh directory",
        r"the hook's scratch entry {entry} could not be used because the system reported that the path was missing or did not match the directory DDF opened. DDF did not remove the entry. Check that you own the scratch base {base}, can read, write and enter it, and can keep its path under your control. Alternatively, set XDG_STATE_HOME to the absolute path of a private, writable directory you own outside the judged working trees and Git directories. Then retry so DDF can allocate a fresh directory",
        r"the hook's scratch entry {entry} could not be checked. The system reported {error}. Resolve that error. DDF did not remove the entry. Check that you own the scratch base {base}, can read, write and enter it, and can keep its path under your control. Alternatively, set XDG_STATE_HOME to the absolute path of a private, writable directory you own outside the judged working trees and Git directories. Then retry so DDF can allocate a fresh directory",
        r"the hook's scratch entry {entry} could not be opened. The system reported {error}. Resolve that error. DDF did not remove the entry. Check that you own the scratch base {base}, can read, write and enter it, and can keep its path under your control. Alternatively, set XDG_STATE_HOME to the absolute path of a private, writable directory you own outside the judged working trees and Git directories. Then retry so DDF can allocate a fresh directory",
        r"the hook's scratch entry {entry} could not be locked. The system reported {error}. Resolve that error. DDF did not remove the entry. Check that you own the scratch base {base}, can read, write and enter it, and can keep its path under your control. Alternatively, set XDG_STATE_HOME to the absolute path of a private, writable directory you own outside the judged working trees and Git directories. Then retry so DDF can allocate a fresh directory",
    ] {
        assert_eq!(source.matches(text).count(), 1, "not once: {text}");
    }
    // (ruling 14: no test can make a lock fail for another cause, so the branch is held here)
    let unlocked = "Err((_, errno)) => return Err(own_unlocked(base, &name, &errno.into())),";
    assert_eq!(
        source.matches(unlocked).count(),
        1,
        "the failed lock's words"
    );
    // (R37 goes on with that paragraph, and R38 follows)
    let notes = repo_text("docs/release-notes/0.11.2.md");
    let (_, rest) = notes
        .split_once("\n  working-tree list, restore that listing.\n\n  ")
        .expect("R37's last sentence, and a paragraph after it");
    let (paragraph, _) = rest.split_once("\n\n- **R38.**").expect("R38 after it");
    assert!(
        paragraph.starts_with("**New scratch directories (KI-493).**")
            && SCRDIR_TEXTS.contains(&("docs/release-notes/0.11.2.md", paragraph)),
        "R37's continuation: {paragraph}"
    );
    let comment = "/// KI-493 retained limit — scratch child creation/open substitution.";
    assert_eq!(source.matches(comment).count(), 1, "the allocation's limit");
    for document in [
        "SECURITY.md",
        "docs/release-notes/0.11.2.md",
        "docs/advisories/DDF-2026-013.md",
        "docs/reference/agent-hooks.md",
    ] {
        let words = repo_text(document);
        let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
        for former in [
            "The next release lists through the held directory",
            "In the released hook implementation, discovery of stale",
            "under each directory's lock, never a live one",
            "so a live hook's is never taken",
            "These are checks by path: whoever can swap the directory",
            "its parent's owner and mode are not checked and the check is by name",
            "Before KI-494, discovery of stale",
            "A hook that loses its directory then reports UNJUDGED",
            "still matches the opened directory's device, inode and type",
            "The scratch checks above use an open directory",
            "DDF opens the stale entry as a directory",
            "it checks that the base path still names the open base",
            "DDF checks containment before creating directories",
            "The cleanup of a killed hook's scratch directory needs `/proc`",
            "and create and open a new mode-0700 directory for the hook",
            "Before returning the path, DDF checks the new directory's type",
            "Through the open scratch directory, DDF lists and opens candidates",
            "Before handing the path to the hook, DDF checks that both names",
            "A later refusal can leave a published",
            "If either check fails, DDF skips that removal",
            "It keeps any lock through removal",
            "A refusal after setup can leave a published",
            "DDF checks the scratch directory and the stale entry again before recursive removal",
            "With a judge it writes one scratch directory",
            "A hook holds a lock (`flock`) on its scratch directory",
            "a directory whose lock can be taken has no owner",
            "The scratch directory of a hook that was killed is removed only where",
            "`deep-diff-forge/scratch`, mode 0700,",
            "state directory now (mode 0700,",
            "`deep-diff-forge/scratch`, mode 0700)",
            "It uses the open directory to publish `.gitignore`",
            "A directory left by a build before 0.11.0 (`tmp-<pid>`) is removed where",
            "removed when the hook ends. It must lie outside every working tree the hook",
            "DDF leaves that candidate in place. A refusal can leave a published",
            "it leaves the candidate in place. A refusal can also leave a published",
            "working-tree list, restore that listing. - **R38.**",
        ] {
            assert!(!words.contains(former), "{document} still says: {former}");
        }
    }
}

/// Register KI-507, a stated limit and no numbered entry: Astra's three texts, whole, as Vesper
/// accepted them (her report 9 on KI-493, section 3), each with its document and the words directly
/// before and after it. Apart from [`SCRDIR_TEXTS`], as she asks.
const KI507_TEXTS: [(&str, &str, &str, &str); 3] = [
    (
        "SECURITY.md",
        "The same checks apply where locking is unavailable.\n\n",
        r"  **Locking a new scratch directory (KI-507).** If `flock` returns `EBADF` when DDF tries to lock the newly opened `tmp-r…` directory, DDF refuses the allocation and leaves the entry in place. This error does not establish that the file system lacks locking support. DDF skips a stale `tmp-r…` entry if it cannot lock it. The state directory has a separate rule. If locking that directory returns `EBADF`, there is no write turn and two saves can overlap. The 0.11.1 source also refuses scratch allocation on `EBADF`. This scratch failure was not measured on NFS or any other real file system. Set `XDG_STATE_HOME` to the absolute path of a private, writable directory you own on a local file system that supports exclusive directory locks. Choose a path you can keep under your control outside all judged working trees and Git directories. Changing permissions or choosing another directory on the same file system may leave the error unchanged.",
        "\n\n  **KI-493 retained limit",
    ),
    (
        "docs/reference/agent-hooks.md",
        "outside the judged trees and Git directories, then retry.\n\n",
        r"  **If the hook says a scratch entry could not be locked (KI-507).** If the system returns `EBADF` when the hook tries to lock the newly opened `tmp-r…` directory, DDF refuses that scratch allocation. Set `XDG_STATE_HOME` to the absolute path of a private, writable directory you own on a local file system that supports exclusive directory locks. Keep the path under your control and outside all judged working trees and Git directories. Changing permissions or moving to another directory on the same file system may leave the error unchanged. The 0.11.1 source shows the same refusal. This case was not measured on NFS or any other real file system.",
        "\n\n  Stated: the listing of\n",
    ),
    (
        "docs/release-notes/0.11.2.md",
        "file operations, Git runs, size checks or removal.\n",
        r"- **Scratch directory locking (KI-507, stated limit).** If locking a newly opened `tmp-r…` scratch directory returns `EBADF`, DDF refuses the allocation. The 0.11.1 source shows the same refusal. This comparison is based on source code. The failure was not measured on NFS or any other real file system. Set `XDG_STATE_HOME` to the absolute path of a private, writable directory you own on a local file system that supports exclusive directory locks. Keep the path under your control and outside all judged working trees and Git directories. A permissions change or another path on the same file system may leave the error unchanged. R41 describes a different lock, the state directory's write turn.",
        "\n- **Stated (KI-434)",
    ),
];

/// Each of [`KI507_TEXTS`] stands once in its document, and there in its place.
#[test]
fn ki507_the_stated_limit_is_placed_once_a_document() {
    for (document, before, text, after) in KI507_TEXTS {
        let words = repo_text(document);
        assert_eq!(
            words.matches(text).count(),
            1,
            "KI-507: not once in {document}: {text}"
        );
        assert!(
            words.contains(&format!("{before}{text}{after}")),
            "KI-507: in another place of {document}: {text}"
        );
    }
}

/// Register KI-465, open in 0.11.2 under the owner's exception: the words Vesper ruled on
/// 2026-12-25, whole. The bullet of `SECURITY.md`.
const KI465_SECURITY: &str = r"- **A program DDF started can outlive DDF (KI-465, OPEN, not repaired in 0.11.2).** If a signal ends the DDF process that started an external program, that program and its descendants can keep running after DDF is gone, retaining the invoking account's authority. Linux probes on the published 0.11.1 and on the measured 0.11.2 candidates exercised five stop paths with hung stand-ins for core Git, patch Git, the hook judge, the council's storage Git, provider and Podman, the envelope's product child and the daemon's Git. The probes recorded surviving children and grandchildren after the stop, including at the code's timeout bound plus 5 s where the path had such a bound. There were two qualifications. The patch crate's Git ended under a group SIGINT because it shared the controller's process group. Where the controller survived the stop, it killed its Git at the deadline, but grandchildren survived. Neither result proves termination of the whole process tree. The envelope's wait has no termination bound. The probes did not reach tuicr, and there is no proved macOS custody mechanism. The behaviour was measured on 0.11.1 and is inherited by the measured 0.11.2 candidates. The security review's class-A finding remains open. On 2026-12-25 the owner accepted this inherited limit for 0.11.2 as an explicit compatibility exception. The measured custody prototype requires Linux user and PID namespaces and refused before starting a program on the measured Ubuntu 26.04.1 x86-64 host. That prototype is not a whole-product repair, and the Podman gate, daemon and public-library callers need further integration or separate designs. Package CUSTODY is the first release-blocking package of the next release. Do not treat a DDF process ending, or a direct child's timeout, as proof that all programs it started have ended.";
/// The advisory's "Fixed in" row.
const KI465_FIXED_IN: &str = r"| Fixed in | 0.11.2 for the repaired findings. Findings identified as stated limits remain open, including KI-465 in section 21, which is not repaired in 0.11.2 and is carried under the owner's compatibility exception of 2026-12-25 |";
/// The advisory's summary row.
const KI465_ROW_21: &str = r"| 21 | KI-465 | a program DDF started can outlive DDF | OPEN, not repaired in 0.11.2 (owner's compatibility exception of 2026-12-25) |";
/// The paragraph after the list of the advisory's section 18.
const KI465_SECTION_18: &str = r"KI-465 is a separate open finding, described in section 21. It is not repaired in 0.11.2 and is carried under the owner's explicit compatibility exception of 2026-12-25. Package CUSTODY is the first release-blocking package of the next release.";
/// The advisory's section 21.
const KI465_SECTION_21: &str = r"## 21. A program DDF started can outlive DDF (KI-465, OPEN)

- **Could.** A signal ending DDF could leave an external program it had started, and that program's descendants, running with the invoking account's authority after DDF was gone. A direct child's timeout also did not prove that its descendants had ended.
- **Releases.** Measured on the published 0.11.1 and on 0.11.2 candidates on Linux, across five stop paths with hung stand-ins for core Git, patch Git, the hook judge, the council's storage Git, provider and Podman, the envelope's product child and the daemon's Git. Children and grandchildren survived after the stop, including at the code's timeout bound plus 5 s where the path had such a bound. The patch crate's Git ended under group SIGINT because it shared the controller's group. Where a controller survived the stop, it killed its Git at the deadline, but grandchildren survived. The envelope's wait has no termination bound. Tuicr was not reached by these probes. Earlier releases were not measured, and there is no proved macOS custody mechanism.
- **0.11.2.** Not repaired. KI-465 remains OPEN as an inherited limit under the owner's explicit compatibility exception of 2026-12-25. The limit is stated in SECURITY.md, “Residual risks and non-goals”. The exception does not close the security review's class-A finding.
- **Stays.** The whole finding. Package CUSTODY, to establish kernel-owned custody of every inventoried child-producing surface or refuse before starting an uncovered program, is the first release-blocking package of the next release. A container or systemd unit has not been validated here as a mitigation. Do not treat DDF ending, or a direct child ending, as proof that its descendants have ended.";

/// The bullet of the release notes, Astra's (her report 2 on the words, section 2).
const KI465_NOTES: &str = r"- **A program DDF started can outlive DDF (KI-465, OPEN, not repaired in 0.11.2).** If a signal ends DDF, an external program it started and that program's descendants can keep running with the invoking account's authority. Linux probes observed this on the published 0.11.1 and on 0.11.2 candidates. Neither DDF ending nor a direct child's timeout proves that all descendants have ended. On 2026-12-25 the owner accepted this inherited limit for 0.11.2 as an explicit compatibility exception. The class-A finding remains open. CUSTODY is the first release-blocking package of the next release. See [advisory DDF-2026-013](../advisories/DDF-2026-013.md), section 21, and [SECURITY.md](../../SECURITY.md#residual-risks-and-non-goals).";

/// Each of the six stands once in its document, on lines of its own, and between the words its
/// writer places it by: the bullet first in `SECURITY.md`'s section on residual risks, the notes'
/// among the known issues, row 21 after row 20, the paragraph after section 18's list and before
/// section 19, and section 21 last.
#[test]
fn ki465_the_open_limit_is_placed_once_a_document() {
    const ADVISORY: &str = "docs/advisories/DDF-2026-013.md";
    for (document, before, text, after) in [
        (
            "SECURITY.md",
            "\n## Residual risks and non-goals\n\nKnown limits, first listed at 0.3.0 (production-readiness review, 2026-10-28); each closed item\nsays when it closed:\n\n",
            KI465_SECURITY,
            "\n- **Closed in 0.4.0: one engine serialized daemon requests.**",
        ),
        (
            ADVISORY,
            "the section says \"not measured on earlier releases\" |\n",
            KI465_FIXED_IN,
            "\n| Found | ",
        ),
        (
            ADVISORY,
            "(lane CFGHOOK, found after the cut); the insert-and-remove race stated |\n",
            KI465_ROW_21,
            "\n\n## 1. ",
        ),
        (
            ADVISORY,
            "(a row of the threat table; no change\n  planned).\n\n",
            KI465_SECTION_18,
            "\n\n## 19. ",
        ),
        (ADVISORY, "\n\n", KI465_SECTION_21, "\n"),
        (
            "docs/release-notes/0.11.2.md",
            "build under load, KI-367, open).\n",
            KI465_NOTES,
            "\n- **Apple Git capability probe (KI-496, open in 0.11.2).**",
        ),
    ] {
        let words = repo_text(document);
        assert_eq!(
            words.matches(text).count(),
            1,
            "KI-465: not once in {document}: {text}"
        );
        assert!(
            words.contains(&format!("\n{text}\n")),
            "KI-465: not on lines of its own in {document}: {text}"
        );
        assert!(
            words.contains(&format!("{before}{text}{after}")),
            "KI-465: in another place of {document}: {text}"
        );
    }
    assert!(
        repo_text(ADVISORY).ends_with(&format!("\n{KI465_SECTION_21}\n")),
        "KI-465: section 21 is not the last of {ADVISORY}"
    );
}

/// `number` from 1 to 99 in words.
fn number_word(number: usize) -> String {
    const TO_NINETEEN: [&str; 19] = [
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
    ];
    const TENS: [&str; 8] = [
        "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
    ];
    assert!((1..100).contains(&number), "no word for {number}");
    if number < 20 {
        return TO_NINETEEN[number - 1].to_owned();
    }
    let tens = TENS[number / 10 - 2];
    match number % 10 {
        0 => tens.to_owned(),
        unit => format!("{tens}-{}", TO_NINETEEN[unit - 1]),
    }
}

/// `SECURITY.md` says how many sections the advisory has: as many as it has headings `## N.`.
#[test]
fn security_md_counts_the_advisory_s_sections() {
    let sections = repo_text("docs/advisories/DDF-2026-013.md")
        .lines()
        .filter_map(|line| line.strip_prefix("## ")?.split_once(". "))
        .filter(|(number, _)| {
            !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
        })
        .count();
    let security = repo_text("SECURITY.md");
    let (_, rest) = security
        .split_once("[DDF-2026-013](docs/advisories/DDF-2026-013.md) (")
        .expect("the sentence on the advisory");
    let (said, _) = rest
        .split_once(" sections, each")
        .expect("its count of sections");
    assert_eq!(
        said,
        number_word(sections),
        "SECURITY.md's count of the advisory's {sections} numbered sections"
    );
}

/// A daemon smoke: document, words before it, its two paragraphs, the commands of the fence after
/// each, words after it.
type Ki492Smoke = (
    &'static str,
    &'static str,
    [&'static str; 2],
    [&'static str; 2],
    &'static str,
);
/// Register KI-492 (Astra's report 2 on the words, section 3): the two guides start the daemon in a
/// terminal of its own and wait for its health.
const KI492_SMOKES: [Ki492Smoke; 2] = [
    (
        "docs/END_TO_END_DEPLOYMENT.md",
        "\nDaemon:\n\n",
        [
            "Use the same account in both terminals and set `XDG_RUNTIME_DIR` to the same absolute path in both. Choose a startup wait limit for this smoke test and start with the default socket unused. In the first terminal run the daemon in the foreground. The other commands use this path by default.",
            "In the second terminal run `deep-diff-forge daemon health`. The socket path can appear before the daemon listens. Read the diagnostic as well as the exit code. Retry only if the daemon is still starting and the diagnostic says no daemon answered (exit 6). Wait between attempts and keep to the startup limit. If the diagnostic says this account cannot use the daemon (also exit 6), fail the smoke test immediately. Startup failure, any other health error or an expired wait also fails the test. On failure, interrupt the foreground command if it is still running. Only after health succeeds, run these commands in the second terminal.",
        ],
        [
            "deep-diff-forge daemon start --foreground --socket \"$XDG_RUNTIME_DIR/deep-diff-forge/deep-diff-forge.sock\"",
            "deep-diff-forge daemon status\ndeep-diff-forge daemon stop",
        ],
        "\n\nThe daemon smoke must assert:\n",
    ),
    (
        "docs/DEPLOYMENT_FRAMEWORK.md",
        "\nDaemon, when included:\n\n",
        [
            "Use two terminals in the same directory with the same account and runtime environment. Choose a startup wait limit for this smoke test and start with the default socket unused. In the first terminal run the daemon in the foreground.",
            "In the second terminal run `target/release/deep-diff-forge daemon health`. The socket path can appear before the daemon listens. Read the diagnostic as well as the exit code. Retry only if the daemon is still starting and the diagnostic says no daemon answered (exit 6). Wait between attempts and keep to the startup limit. If the diagnostic says this account cannot use the daemon (also exit 6), fail the smoke test immediately. Startup failure, any other health error or an expired wait also fails the test. On failure, interrupt the foreground command if it is still running. Only after health succeeds, stop the daemon from the second terminal.",
        ],
        [
            "target/release/deep-diff-forge daemon start --foreground",
            "target/release/deep-diff-forge daemon stop",
        ],
        "\n\n`daemon health` prints JSON already and takes no `--json` flag",
    ),
];

/// Each paragraph once in its guide, and each guide's smoke whole in its place: a paragraph, a fence
/// with the start alone, a paragraph, a fence with the commands that follow.
#[test]
fn ki492_the_daemon_smokes_wait_for_health() {
    for (document, before, paragraphs, commands, after) in KI492_SMOKES {
        let words = repo_text(document);
        for text in paragraphs {
            assert_eq!(
                words.matches(text).count(),
                1,
                "KI-492: not once in {document}: {text}"
            );
        }
        let ([start, ready], [first, second]) = (paragraphs, commands);
        let smoke = format!(
            "{before}{start}\n\n```bash\n{first}\n```\n\n{ready}\n\n```bash\n{second}\n```{after}"
        );
        assert_eq!(
            words.matches(&smoke).count(),
            1,
            "KI-492: the smoke of {document} is another than: {smoke}"
        );
    }
}

/// What the ledger's `agent_checks` counts (Astra's report 2 on the words, section 4).
const AGENT_CHECKS_COUNT_ATTEMPTS: &str = r"`agent_checks.runs` and `agent_checks.failed` count attempts. The `failed` count can include UNJUDGED checks. A check held solely because of the configuration can still leave an attempt record and affect the counts. That record gives no verdict and decides neither the policy nor the baseline. Do not read `failed` as the number of checks the judge found to have failed.";

/// It stands once in the hooks' reference, a paragraph between the record's definition and `seals`.
#[test]
fn the_ledger_s_agent_checks_are_said_to_count_attempts() {
    let hooks = repo_text("docs/reference/agent-hooks.md");
    assert_eq!(
        hooks.matches(AGENT_CHECKS_COUNT_ATTEMPTS).count(),
        1,
        "agent_checks: not once in the hooks' reference"
    );
    let place = format!(
        "0.11.0 has none, and is read as before).\n\n  {AGENT_CHECKS_COUNT_ATTEMPTS}\n\n  `seals` records SHA-256 evidence"
    );
    assert!(
        hooks.contains(&place),
        "agent_checks: not in its place: {place}"
    );
}

/// The last row of the table of a stop's order (her report 5, section 3, and report 6, row 5).
const KI504_LAST_ROW: &str = "| the submodules and up to sixteen other working trees, looked at and not judged | The stop budgets 6 seconds for both. It checks the project's own submodules first, with an ordinary limit of up to 3 seconds. Each other tree gets half the time left, or all of it for the last turn. A share under 200 milliseconds is skipped. After verifying the tree's identity, DDF gives the status phase the time left in that share. After a clean status the submodule walk starts afresh with the same allowance as the status phase. |";

/// Texts of KI-504 no other test holds, Astra's (her reports 2 to 7 on the words), and
/// Vesper's row R3 (her report 2 on the words): each once in its document, and once between the
/// words before it and the words after it.
#[test]
fn ki504_the_time_budgets_of_a_stop_are_placed() {
    let after_the_table = format!("  {KI504_LAST_ROW}\n\n  ");
    for (document, before, text, after) in [
        (
            "docs/reference/agent-hooks.md",
            "uncommitted or staged changes: named, as not judged. ",
            "After judging, the stop looks at up to sixteen other working trees, starting with those where a failure has blocked. They share a six-second budget with the submodules. DDF allocates half the time left to the next tree, or all of it for the last turn. It skips a turn whose share is under 200 milliseconds. On a turn it starts, DDF first checks that Git identifies the expected tree, then gives the status check what remains of that share. The stop says how many trees it did not reach, including those beyond the first sixteen, and forgets nothing it remembers about them.",
            " A working tree that was removed by hand: named, with",
        ),
        (
            "docs/reference/agent-hooks.md",
            "preliminary check reports no change, ",
            "DDF uses the reader that makes the\n  judge's patch, with the time left in that tree's share and the work-budget exceptions\n  described above",
            ". An attempted patch-reader look that cannot complete is reported",
        ),
        (
            "SECURITY.md",
            "preliminary check reports no change, ",
            "the extra patch-reader look uses the time left in that\n  tree's share, subject to the work-budget exceptions stated below",
            ". If an attempted\n  patch-reader look cannot complete, the tree is named",
        ),
        (
            "SECURITY.md",
            "directory is in, and the session's commits. ",
            "Another working tree of the project that has changes which are not committed is named as not judged, and so is one that was removed by hand. After judging, the stop looks at up to sixteen other working trees, starting with those where a failure stands. They share a six-second budget with the submodules. The stop checks the project's own submodules first. If there is only one other tree, its share is all the time left. The stop skips the turn if that share is under 200 milliseconds. Even a single tree can be too large for the patch reader to finish in the time left in its share when the stop checks a remembered failure. The stop reports how many trees it did not look at and in how many of those a failure stands.",
            " Named the same way: another repository the",
        ),
        (
            "docs/reference/agent-hooks.md",
            "\n  | the working tree the stop is in: its uncommitted change, then its staged change when that is another | ",
            "For a stop judging under one policy, the time left for judging, less what the asks about commits can need (3 seconds when no commit of the session waits for a verdict; 5 more when one waits for its turn, 5 more when one with fewer attempts waits: 13 at most; a commit waits by the last line the session's file of judged commits has for it), less 5 for its own staged change when there is one, less 3 for the project's tree when the stop is in a linked tree and the project's tree has uncommitted work. To check for that work, the stop gives the `git status` phase up to 2 seconds, limited by the judging time left. After a clean status the submodule walk starts afresh with the same original allowance. Both phases share one listing extension. If the check cannot establish that the tree is clean, the stop counts it as changed. A judge run gets at most 30 seconds. If the deductions would leave less than 3 seconds, the stop makes no deductions for this run and gives it all the remaining judging time, up to 30 seconds. For example, from a linked tree with nothing else to judge, if the full 35 seconds remain, reserving 3 for commits leaves 32 and the run gets 30.",
            " |\n  | the project's tree, when the stop is in a linked one |",
        ),
        (
            "docs/reference/agent-hooks.md",
            "the second took 1 second and judged the last 3. ",
            "A slower judge can spread the work over more stops. Each stop has its own ordinary 45-second budget.",
            " A session's start that writes the baseline says so",
        ),
        (
            "docs/reference/agent-hooks.md",
            "one asked about least recently first; ",
            "all in the time left from the ordinary 45-second budget after the stop's reserves (4 seconds to finish and another 6 when there are submodules or other working trees to look at). No new commit is started with less than 3 seconds of judging time left.",
            " Commits that are not",
        ),
        (
            "docs/reference/agent-hooks.md",
            "and attempts to remove eligible stale scratch.\n  ",
            "(\"Hook work budgets\", below.)",
            "\n  Making the patch stages nothing in the repository",
        ),
        (
            "docs/reference/agent-hooks.md",
            "at that stop; ",
            "and the stop's own order and time limits. A stop budgets 45 seconds for its ordinary work, allows at most 30 seconds per judge run and keeps time for later work. The entry checks and the exceptions under “Hook work budgets” can add elapsed time.",
            " Neither a stop nor a check sees what Git does not list",
        ),
        (
            "docs/reference/agent-hooks.md",
            "such a tree is forgotten when it is no longer listed, as before.\n",
            "- The order of a stop, and its time. Of its ordinary 45-second budget a stop reserves 4 seconds to remember and report what happened. If the project has submodules or other working trees, it reserves another 6 seconds to look at them. That leaves a judging budget of 41 seconds, or 35 with both reserves. Earlier work can use some of that time before the first judge run.",
            "\n\n  The judge-run allowances in the table below describe judging under one policy.",
        ),
        (
            "docs/reference/agent-hooks.md",
            "Earlier work can use some of that time before the first judge run.\n\n  ",
            "The judge-run allowances in the table below describe judging under one policy. When a unit is judged under two policies, its two runs use the allocation described above; each later owed ask reserves 8 seconds rather than 5.",
            "\n\n  | in this order | the time one run of the judge may take |\n",
        ),
        (
            "docs/reference/agent-hooks.md",
            "  | the other commits | what is left; not made with under 3 seconds left |\n  ",
            KI504_LAST_ROW,
            "\n\n  No judge run gets more than 30 seconds.",
        ),
        (
            "docs/reference/agent-hooks.md",
            after_the_table.as_str(),
            "No judge run gets more than 30 seconds. The stop can take longer than 45 seconds for the reasons under “Hook work budgets”.",
            " A\n  run that was stopped says what time it had.",
        ),
    ] {
        let words = repo_text(document);
        assert_eq!(
            words.matches(text).count(),
            1,
            "KI-504: not once in {document}: {text}"
        );
        assert_eq!(
            words.matches(&format!("{before}{text}{after}")).count(),
            1,
            "KI-504: in another place of {document}: {text}"
        );
    }
}

/// The security reader's texts (Vesper's report 2 on the words, rows R1 and R2 and her four texts for
/// KI-520): each whole, once in its document, and once between the words before it and the words
/// after it, however the lines are broken. (R3 is with the table it stands before, above.) Row B of
/// her report 3 is held as three whole rows of the table of versions: the first two end alike.
#[test]
fn vesper_2_the_rows_on_the_words_are_placed() {
    let joined = |document: &str| {
        repo_text(document)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    for (row, document, before, text, after) in [
        (
            "R1",
            "SECURITY.md",
            "| `v0.11.1` (2026-11-30) | Published, superseded | No. Reads, hooks and gates that reached or reported what lay outside what they were given ([DDF-2026-013](docs/advisories/DDF-2026-013.md)); ",
            "0.11.2 repairs the findings identified as fixed in that advisory; its stated limits remain, including the architectural limits in section 18 and KI-465 in section 21 under the owner's compatibility exception of 2026-12-25.",
            " |",
        ),
        (
            "R2a",
            "SECURITY.md",
            "(see \"Git subprocesses have a time limit\" below). ",
            "The judge, the helper that hashes the rankers, and the council's Git and tuicr calls are started as leaders of their own process groups. The process runner attempts to kill the group when a supervised call reaches its normal return or error/timeout cleanup. That depends on the DDF controller remaining alive to execute that cleanup. It is not whole-tree custody: ending DDF by a signal can leave children running, and a process that leaves the group can survive. See KI-465 below. The Claude Code observation that follows is a dated client measurement, not a general DDF cleanup guarantee.",
            " Under Claude Code 2.1.330 the client ends a timed-out hook's descendants",
        ),
        (
            "R2b",
            "docs/reference/agent-hooks.md",
            "cost one blocked turn (below). - ",
            "**A process the judge starts can outlive the hook.** While the DDF controller remains alive to execute its cleanup, it attempts to kill the judge's process group when the supervised call ends. A signal ending DDF can prevent that cleanup, and a process that leaves the group (`setsid`, or a double fork into its own group) can survive it. The following Claude Code result is a dated client measurement, not whole-tree custody supplied by DDF.",
            " Claude Code 2.1.330 ends a timed-out hook's descendants",
        ),
        (
            "F1",
            "docs/reference/agent-hooks.md",
            "names the tree and says at every such stop that a failure stands there. ",
            "Such a stop uses a preliminary check, not the reader that makes the judge's patch. DDF runs `git status` with repository-defined filters off and dirty submodules ignored, then walks the submodules if that status is clean. This check can miss a working-tree edit in an assume-unchanged file, or work still hidden by filters, line-ending conversion or Git's index/stat-cache behavior. It can also find a change that plain `git status` hides. Where a failure is remembered and the preliminary check reports no change, the tree is read as a stop from inside it reads it. Only that reader finding nothing forgets the failure; a change it finds names the tree, and a tree it cannot read, such as a path marked skip-worktree, is named as one that could not be looked at.",
            " What is staged is a failure of its own only in the lines",
        ),
        (
            "F2",
            "SECURITY.md",
            "and it blocked a second time. ",
            "A preliminary look is not the reader that makes the judge's patch. DDF runs `git status` with repository-defined filters off and dirty submodules ignored, then walks submodules after a clean status. The preliminary check can miss work in assume-unchanged files or work hidden by filters, line-ending conversion or Git's index/stat-cache behavior; it can also expose work that plain `git status` hides. Before the remembered-tree repair, a clean preliminary result could make a stop elsewhere forget a failure and print nothing, so the unchanged failure blocked again on return. Now, when a failure is remembered and the preliminary check reports no change, only the reader that makes the judge's patch may establish that nothing remains; an incomplete read leaves the failure standing.",
            " Two limits follow. With no remembered failure",
        ),
        (
            "F3",
            "docs/reference/agent-hooks.md",
            "and prune does not change it. ",
            "Where nothing is remembered of a tree, the preliminary status/submodule check decides whether it is named. For example, a tree with only a working-tree edit in an assume-unchanged file, no staged or submodule change and no remembered failure is not named. A change hidden by a filter or line-ending conversion can also go unnamed; this is not guaranteed, because DDF neutralizes repository-defined filters and Git's index/stat cache affects which changes status detects. Where a failure is remembered and the preliminary check reports no change, DDF uses the reader that makes the judge's patch, with the time left in that tree's share and the work-budget exceptions described above. An attempted patch-reader look that cannot complete is reported as “could not be looked at”, with the failure still standing. A tree whose turn is skipped, or whose preliminary identity, status or submodule check ends with a timeout, is counted as not reached without forgetting its remembered failure. Later stops from elsewhere can repeat this work even after a repair. The reader hashes tracked files again: the recorded warm-cache example read 10,000 files, 314 MB in 0.9 seconds.",
            " A tree in which a failure has blocked is named with that",
        ),
        (
            "F4",
            "SECURITY.md",
            "an incomplete read leaves the failure standing. ",
            "Two limits follow. With no remembered failure, DDF relies on the preliminary status/submodule check and can leave hidden work unnamed; a tree with only a working-tree edit in an assume-unchanged file and no staged or submodule change is one such case. A clean `git status` alone is not the whole decision, because the clean-status path walks submodules. Where a failure is remembered and the preliminary check reports no change, the extra patch-reader look uses the time left in that tree's share, subject to the work-budget exceptions stated below. If an attempted patch-reader look cannot complete, the tree is named “could not be looked at” and the failure remains standing. A tree whose turn is skipped, or whose preliminary identity, status or submodule check ends with a timeout, is counted as not reached without forgetting its remembered failure. Repeated reader looks at later stops from elsewhere can add work even after a repair; the recorded warm-cache example read 10,000 files, 314 MB in 0.9 seconds.",
            " - **The tree a stop is in is the one Git says.**",
        ),
        (
            "B, v0.11.0",
            "SECURITY.md",
            "under the owner's compatibility exception of 2026-12-25. | ",
            "| `v0.11.0` (2026-11-25) | Published, superseded | No. A commit left without its stop could loosen the policy for itself and for the next session's own work ([DDF-2026-012](docs/advisories/DDF-2026-012.md)); 0.11.1 fixes it. Sections 1, 2, 7 and 17 of [DDF-2026-013](docs/advisories/DDF-2026-013.md) were measured on it too; 0.11.2 repairs the findings identified as fixed in those sections; their stated limits remain, including KI-368 in section 17. |",
            " | `v0.10.0` (2026-11-23) | Published, superseded |",
        ),
        (
            "B, v0.10.0",
            "SECURITY.md",
            "0.11.2 repairs the findings identified as fixed in those sections; their stated limits remain, including KI-368 in section 17. | ",
            "| `v0.10.0` (2026-11-23) | Published, superseded | No. `eval` and `agent doctor --gate` with the reader of their output gone ([DDF-2026-011](docs/advisories/DDF-2026-011.md)), and a source file a stray byte makes binary ([DDF-2026-006](docs/advisories/DDF-2026-006.md), the miss it declared); 0.11.0 fixes them. The next session's own work judged under a left commit's edit of the policy ([DDF-2026-012](docs/advisories/DDF-2026-012.md)); 0.11.1 fixes it. Sections 1, 2, 7 and 17 of [DDF-2026-013](docs/advisories/DDF-2026-013.md) were measured on it too; 0.11.2 repairs the findings identified as fixed in those sections; their stated limits remain, including KI-368 in section 17. |",
            " | `v0.9.0` (2026-11-18) | Published, superseded |",
        ),
        (
            "B, v0.9.0",
            "SECURITY.md",
            "0.11.2 repairs the findings identified as fixed in those sections; their stated limits remain, including KI-368 in section 17. | ",
            "| `v0.9.0` (2026-11-18) | Published, superseded | No. A journal one fault could block ([DDF-2026-004](docs/advisories/DDF-2026-004.md)), a quoted CI privilege grant ([DDF-2026-005](docs/advisories/DDF-2026-005.md)), a source change an attribute made unreadable ([DDF-2026-006](docs/advisories/DDF-2026-006.md)), GitLab and fine-grained GitHub tokens ([DDF-2026-007](docs/advisories/DDF-2026-007.md)), a judge's leftover process ([DDF-2026-008](docs/advisories/DDF-2026-008.md)) and a findings gate with its reader gone ([DDF-2026-010](docs/advisories/DDF-2026-010.md)); 0.10.0 fixes them. Sections 1, 2 and 7 of [DDF-2026-013](docs/advisories/DDF-2026-013.md) were measured on it too; 0.11.2 repairs the findings identified as fixed in those sections; their stated limits remain. |",
            " | `v0.8.4` (2026-11-17) | Published, superseded |",
        ),
    ] {
        let joined = joined(document);
        assert_eq!(
            joined.matches(text).count(),
            1,
            "Vesper 2, {row}: not once in {document}: {text}"
        );
        assert_eq!(
            joined.matches(&format!("{before}{text}{after}")).count(),
            1,
            "Vesper 2, {row}: in another place of {document}: {text}"
        );
    }
    // of the passages they replaced, what neither document says again
    for stale in [
        "the whole group is killed when the call ends, however it ends",
        "is not killed by DDF and runs on",
        "is not killed by the hook and runs on after the stop",
        "nor one that a clean filter or the line-ending settings of the repository hide",
        "`git status` saying nothing forgets nothing",
        "nor what a clean filter or the line-ending settings hide",
        "`git status` alone decides whether",
    ] {
        for document in ["SECURITY.md", "docs/reference/agent-hooks.md"] {
            assert!(
                !joined(document).contains(stale),
                "Vesper 2: a displaced phrase stands in {document}: {stale}"
            );
        }
    }
}

/// The documents ruling 5 changed, with the guides that copy the exit codes.
const PDOOR5_DOCUMENTS: [&str; 13] = [
    "SECURITY.md",
    "README.md",
    "CHANGELOG.md",
    "EVIDENCE.md",
    "docs/release-notes/0.11.2.md",
    "docs/reference/commands.md",
    "docs/reference/output-and-exit-codes.md",
    "docs/reference/agent-hooks.md",
    "docs/REVIEW_COUNCIL.md",
    "docs/advisories/DDF-2026-013.md",
    "docs/OPERATIONS_AND_DAEMON.md",
    "docs/BASH_API_CONTRACTS.md",
    "docs/CLAUDE_CODE_BASH_CLI.md",
];

/// Ruling 5 PART W: the texts it replaced are in no document ruling 5 changed and in no code or
/// comment of the product door, `main`, the council's CLI and the exit registry; the council's
/// former marker name is gone with them.
#[test]
fn pdoor_ruling_5_former_texts_are_gone() {
    let code = [
        "crates/deep-diff-forge-cli/src/door.rs",
        "crates/deep-diff-forge-cli/src/main.rs",
        "crates/deep-diff-forge-review/src/cli.rs",
        "crates/deep-diff-forge-review/src/execution.rs",
        "crates/deep-diff-forge-core/src/exit.rs",
    ]
    .map(|file| {
        let text = repo_text(file);
        format!("{text}\n{}", comment_words(&text))
    });
    for words in [
        r"On Linux, a child-producing command may transparently restart once to close inherited descriptors. If it cannot establish the required complete, clean descriptor reading, it writes exactly one of the following lines to standard error, writes nothing to standard output and exits 3 (`check_environment`):",
        r"On Linux, an agent hook may transparently restart once before it reads its event or changes hook state. If it cannot establish the required complete, clean descriptor reading, it retains exit 0 and returns the event-appropriate did-not-run or UNJUDGED document with exactly one of these fixed reasons:",
        r"**Patch and agent child descriptors.** On Linux, every child-producing one-shot, RPC, MCP, daemon and agent command passes through the inherited-descriptor door before its first Git or judge program. The first controller restarts once with close actions when needed, and the restarted controller refuses unless a second complete reading finds no inheritable descriptor above 2. Direct patch and judge library calls refuse on a found descriptor or uncertain reading and retain the multithreaded look-to-spawn limit stated for direct review-library calls. RPC and MCP use standard input and output for their protocol; the daemon creates its listener and lock after the door and keeps them close-on-exec.",
        r"On Linux, every child-producing command requires a complete bounded reading of `/proc/self/fd` and its descriptor metadata before any Git, judge or helper program starts; if procfs is absent, hidden, malformed, changes incompatibly during the reading or cannot be read, DDF starts no program and exits with `check_environment`. Proved child-free commands do not require procfs.",
        r"On Linux, `prepare`, `status`, `review`, `gate`, `import`, `export-tuicr` and `import-tuicr` can restart the controller to close inheritable descriptors above 2. The waiting controller returns the restarted controller's exit code. If a signal ends the restarted controller, the waiting controller returns 128 plus the signal number. This is a signal result, outside the council's exit codes.",
        r"Exit 4 covers malformed input, stale admission, an existing artifact, a protocol or I/O failure, an unsupported platform, or a failed controller descriptor check or restart.",
        r"- **P39.** (CN) If a signal ends the restarted controller, the waiting controller returns 128 plus the signal number. Treat 128+N as a signal result.",
        r"- If a signal ends the restarted controller, the waiting controller returns 128 plus the signal number. Leave `DDF_COUNCIL_RESTARTED_BY` unset. A value that does not name the parent causes a refusal.",
        r"a `DDF_COUNCIL_RESTARTED_BY` value that does not name the parent is refused",
        r"Direct library calls refuse the pending child launch if the check finds an inheritable descriptor above 2 or returns an uncertain result.",
        r"I/O or encoding failure: reading input (stdin, a file, Git, the learning store), non-UTF-8 input, or writing output.",
        r"Malformed input, stale admission, an existing artifact, or a protocol or I/O failure.",
        r"and before the command runs: no thread exists yet and nothing has been read or opened.",
        r"`main`, before any thread, read or open.",
        r"The inherited-descriptor door (lane PDOOR, KI-460): before any command runs",
        r"DDF_COUNCIL_RESTARTED_BY",
        r"68 changes in reporting and 14 costs (167 entries)",
        r"register (125 rows,",
    ] {
        for document in PDOOR5_DOCUMENTS {
            assert!(
                !repo_text(document).contains(words),
                "{document} retains {words:?}"
            );
        }
        for text in &code {
            assert!(!text.contains(words), "the code retains {words:?}");
        }
    }
}
