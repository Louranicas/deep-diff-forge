//! End-to-end tests for the `highlight` and `structural` subcommands, including
//! the terminal-injection guarantee at the CLI boundary.

#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives real processes, the environment and wall-clock time"
)]

use deep_diff_forge_testkit::Scratch;
use std::process::Command;

const ESC: u8 = 0x1b;

fn run(args: &[&str]) -> (i32, Vec<u8>) {
    let out = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args(args)
        .output()
        .expect("run binary");
    (out.status.code().unwrap_or(-1), out.stdout)
}

fn write_temp(scratch: &Scratch, name: &str, bytes: &[u8]) -> std::path::PathBuf {
    scratch.write(name, bytes)
}

#[test]
fn highlight_colorizes_rust() {
    let scratch = Scratch::new("synh");
    let path = write_temp(&scratch, "hl.rs", b"fn main() { let x = 1; }\n");
    let (code, out) = run(&["highlight", path.to_str().unwrap(), "--color"]);
    assert_eq!(code, 0);
    // ANSI SGR codes are present, and the identifiers survive.
    assert!(out.contains(&ESC), "forced --color should emit SGR escapes");
    assert!(String::from_utf8_lossy(&out).contains("main"));
}

#[test]
fn highlight_no_color_is_plain() {
    let scratch = Scratch::new("synh");
    let path = write_temp(&scratch, "hlplain.rs", b"fn main() {}\n");
    let (code, out) = run(&["highlight", path.to_str().unwrap(), "--no-color"]);
    assert_eq!(code, 0);
    assert!(!out.contains(&ESC), "--no-color must not emit escapes");
    assert!(String::from_utf8_lossy(&out).contains("fn main()"));
}

/// Piped (the default) and `--no-color` output keep line breaks and still escape other controls:
/// the first fix only covered the coloured path (bug hunt 2026-10-28, H4-01).
#[test]
fn highlight_keeps_line_breaks_without_color() {
    let scratch = Scratch::new("hl-lines");
    let path = scratch.join("hl-lines.rs");
    std::fs::write(&path, "fn a() {}\n// \u{1b}[2J\nfn b() {}\n").unwrap();
    for args in [
        &["highlight", path.to_str().unwrap()][..],
        &["highlight", path.to_str().unwrap(), "--no-color"][..],
    ] {
        let (code, out) = run(args);
        let out = String::from_utf8(out).unwrap();
        assert_eq!(code, 0);
        assert_eq!(out.lines().count(), 3, "{out:?}");
        assert!(!out.contains("\\x0a") && !out.contains('\u{1b}'), "{out:?}");
        assert!(out.contains("\\x1b[2J"), "{out:?}");
    }
}

#[test]
fn highlight_neutralizes_escape_in_source_even_with_color() {
    // A string literal carrying a raw ESC must not leak it: only our SGR codes
    // are raw ESC; the source ESC is rendered as the literal \x1b.
    let scratch = Scratch::new("synh");
    let path = write_temp(&scratch, "evil.rs", b"fn x() { let s = \"\x1b[2Jpwn\"; }\n");
    let (code, out) = run(&["highlight", path.to_str().unwrap(), "--color"]);
    assert_eq!(code, 0);
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("\\x1b[2Jpwn"), "source ESC must be escaped");
    // No raw clear-screen sequence survives.
    assert!(
        !out.windows(4).any(|w| w == [ESC, b'[', b'2', b'J']),
        "raw ESC[2J must not reach the terminal"
    );
}

/// `highlight` with `args`: exit code, stdout, stderr.
fn run_all(args: &[&str]) -> (i32, Vec<u8>, Vec<u8>) {
    let out = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args(args)
        .output()
        .expect("run binary");
    (out.status.code().unwrap_or(-1), out.stdout, out.stderr)
}

/// KI-425: unstalled forced colour is coloured and stderr is empty (the note is only for a
/// parse cut by its time budget; the cut itself is held in-process, `highlight_text`).
#[test]
fn unstalled_forced_colour_is_coloured_and_stderr_is_empty() {
    let scratch = Scratch::new("hl-note");
    let path = write_temp(&scratch, "hl.rs", b"fn main() { let x = 1; }\n");
    let (code, out, err) = run_all(&["highlight", path.to_str().unwrap(), "--color"]);
    assert_eq!(code, 0);
    assert!(out.contains(&ESC), "forced --color should emit SGR escapes");
    assert_eq!(
        String::from_utf8_lossy(&err),
        "",
        "unstalled forced colour: no note"
    );
}

/// KI-425: `--no-color` prints the safe plain text and nothing on stderr.
#[test]
fn no_color_is_the_safe_plain_text_and_stderr_is_empty() {
    let scratch = Scratch::new("hl-note");
    let path = write_temp(&scratch, "plain.rs", b"fn a() {}\n// \x1b[2J\nfn b() {}\n");
    let (code, out, err) = run_all(&["highlight", path.to_str().unwrap(), "--no-color"]);
    assert_eq!(code, 0);
    assert_eq!(String::from_utf8_lossy(&err), "", "--no-color: no note");
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "fn a() {}\n// \\x1b[2J\nfn b() {}\n"
    );
}

/// KI-425: for an unsupported extension, an empty file and a blank file, both colour settings
/// produce the same terminal-safe plain text, exit 0 and empty stderr. An input over the byte
/// limit has its own member (KI-436). The in-process renderer tests inject the node-limit,
/// depth-limit, grammar-load and unavailable-query outcomes. The CLI uses bundled query text
/// and offers no option to supply a different query.
#[test]
fn the_silent_causes_print_the_plain_text_with_colour_and_say_nothing() {
    let scratch = Scratch::new("hl-causes");
    for (name, source) in [
        ("unsupported.txt", "fn main() {}\n// \u{1b}[2J\n".to_owned()),
        ("empty.rs", String::new()),
        ("blank.rs", "\n\n".to_owned()),
    ] {
        let path = write_temp(&scratch, name, source.as_bytes());
        let path = path.to_str().unwrap();
        let (code, coloured, err) = run_all(&["highlight", path, "--color"]);
        let (plain_code, plain, plain_err) = run_all(&["highlight", path, "--no-color"]);
        assert_eq!((code, plain_code), (0, 0), "{name}");
        assert_eq!(String::from_utf8_lossy(&err), "", "{name}");
        assert_eq!(String::from_utf8_lossy(&plain_err), "", "{name}");
        assert!(coloured == plain, "{name}: --color differs from --no-color");
        assert_eq!(
            String::from_utf8(coloured).unwrap(),
            deep_diff_forge_syntax::display_safe_lines(&source),
            "{name}"
        );
    }
}

/// KI-436: an input one byte over the 2 MiB byte limit. With `--color`: exit 0, the same
/// terminal-safe plain text as `--no-color`, and stderr exactly the byte-limit note and one
/// line feed. With `--no-color`, with both flags in either order and with neither flag (stdout
/// is a pipe here): exit 0, the same text, empty stderr.
#[test]
fn over_the_byte_limit_colour_prints_the_plain_text_and_one_note() {
    let scratch = Scratch::new("hl-bytes");
    let source = format!("//{}\n", "a".repeat(2 * 1024 * 1024 - 2));
    assert_eq!(source.len(), 2 * 1024 * 1024 + 1);
    let path = write_temp(&scratch, "bytes.rs", source.as_bytes());
    let path = path.to_str().unwrap();
    let plain = deep_diff_forge_syntax::display_safe_lines(&source);
    let (code, out, err) = run_all(&["highlight", path, "--color"]);
    assert_eq!(code, 0);
    assert_eq!(
        String::from_utf8_lossy(&err),
        "note: syntax highlighting was unavailable (source byte limit exceeded); showing terminal-safe uncoloured text\n",
        "--color over the byte limit: exactly the one note"
    );
    assert!(!out.contains(&ESC));
    assert!(
        String::from_utf8(out).unwrap() == plain,
        "--color: the plain text"
    );
    for args in [
        &["--no-color"][..],
        &["--no-color", "--color"][..],
        &["--color", "--no-color"][..],
        &[][..],
    ] {
        let mut all = vec!["highlight", path];
        all.extend_from_slice(args);
        let (code, out, err) = run_all(&all);
        assert_eq!(code, 0, "{args:?}");
        assert_eq!(String::from_utf8_lossy(&err), "", "{args:?}: no note");
        assert!(
            String::from_utf8(out).unwrap() == plain,
            "{args:?}: the plain text"
        );
    }
}

#[test]
fn structural_reports_reformat_only() {
    let scratch = Scratch::new("synh");
    let old = write_temp(&scratch, "a.rs", b"fn main(){let x=1;}\n");
    let new = write_temp(&scratch, "b.rs", b"fn   main ( ) {\n    let x = 1 ;\n}\n");
    let (code, out) = run(&["structural", old.to_str().unwrap(), new.to_str().unwrap()]);
    assert_eq!(code, 0);
    assert!(String::from_utf8_lossy(&out).contains("formatting only"));
}

#[test]
fn structural_json_reports_token_changes() {
    let scratch = Scratch::new("synh");
    let old = write_temp(&scratch, "c.rs", b"fn f() { a(); b(); }\n");
    let new = write_temp(&scratch, "d.rs", b"fn f() { a(); c(); }\n");
    let (code, out) = run(&[
        "structural",
        old.to_str().unwrap(),
        new.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0);
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("\"schema\": \"deep-diff-forge.structural.v0\""));
    assert!(text.contains("\"reformat_only\": false"));
    assert!(text.contains("\"text\": \"b\""));
    assert!(text.contains("\"text\": \"c\""));
}

#[test]
fn structural_missing_args_is_usage_error() {
    let scratch = Scratch::new("synh");
    let only = write_temp(&scratch, "one.rs", b"fn main() {}\n");
    let (code, _) = run(&["structural", only.to_str().unwrap()]);
    assert_eq!(code, 2);
}

#[test]
fn structural_unsupported_language_errors_not_reformat_only() {
    // A non-Rust file must NOT silently report "formatting only" (both sides
    // tokenize empty); it errors explicitly instead.
    let scratch = Scratch::new("synh");
    let a = write_temp(&scratch, "a.txt", b"hello\n");
    let b = write_temp(&scratch, "b.txt", b"world\n");
    let (code, out) = run(&["structural", a.to_str().unwrap(), b.to_str().unwrap()]);
    assert_eq!(code, 2);
    assert!(!String::from_utf8_lossy(&out).contains("formatting only"));
}

#[cfg(unix)]
#[test]
fn source_commands_refuse_a_fifo_without_blocking() {
    let scratch = Scratch::new("source-fifo");
    let fifo = scratch.join("fifo");
    assert!(
        Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let output = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .arg("semantic")
        .arg(&fifo)
        .output()
        .unwrap();
    // Not a regular file is invalid input, exit 4, in every command (expert circle C16).
    assert_eq!(output.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&output.stderr).contains("not a regular file"));
}

/// Bug hunt 2026-11-01: output after the last newline stayed in stdout's line buffer and was
/// written at exit, where a failure is dropped, so this exited 0 with the output lost. Linux only:
/// macOS has no `/dev/full`.
#[cfg(target_os = "linux")]
#[test]
fn a_failed_write_of_output_without_a_final_newline_exits_3() {
    let scratch = Scratch::new("synh");
    for (name, source) in [("tail.rs", &b"fn a(){}"[..]), ("line.rs", b"fn a(){}\n")] {
        let path = write_temp(&scratch, name, source);
        let full = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .arg("highlight")
            .arg(&path)
            .stdout(full)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(3), "{name}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("error: write failed"),
            "{name}"
        );
    }
}
