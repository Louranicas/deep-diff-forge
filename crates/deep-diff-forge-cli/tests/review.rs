//! CLI contract tests for `review --probe` (headless render).

#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives real processes, the environment and wall-clock time"
)]

use std::io::Write as _;
use std::process::{Command, Stdio};

fn run(args: &[&str], stdin: &str) -> (i32, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn");
    // A command that refuses its arguments exits without reading stdin, closing the pipe first;
    // that is not a failure (the exit code is what is checked). Any other write error is.
    if let Err(error) = child
        .stdin
        .take()
        .expect("stdin")
        .write_all(stdin.as_bytes())
    {
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe, "{error}");
    }
    let out = child.wait_with_output().expect("wait");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

const PATCH: &str = "\
diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,1 +1,1 @@
-a
+b
diff --git a/tests/it.rs b/tests/it.rs
--- a/tests/it.rs
+++ b/tests/it.rs
@@ -1,1 +1,1 @@
-a
+b
";

#[test]
fn probe_renders_the_review_frame() {
    let (code, stdout, _) = run(&["review", "--probe"], PATCH);
    assert_eq!(code, 0);
    // Chrome: the menu bar and the ranked file tree.
    assert!(stdout.contains("deep-diff-forge"));
    assert!(stdout.contains("Files (ranked)"));
    // The selected file's path titles the diff pane.
    assert!(stdout.contains("src/lib.rs"));
}

#[test]
fn review_help_does_not_require_a_tty_or_patch() {
    let (code, stdout, stderr) = run(&["review", "--help"], "");
    assert_eq!(code, 0);
    assert_eq!(stderr.len(), 0);
    assert!(stdout.contains("deep-diff-forge review"));
    assert!(stdout.contains("--probe"));
    assert!(stdout.contains("--cmd NAME"));
}

#[test]
fn probe_shows_diff_and_engine_note() {
    let (code, stdout, _) = run(&["review", "--probe"], PATCH);
    assert_eq!(code, 0);
    // The diff pane header carries the file status and a hunk header.
    assert!(stdout.contains("modified"));
    assert!(stdout.contains("@@"));
    // lib.rs is a public-API surface, so the engine emits a grounded inline
    // note — proving the annotations wiring reaches the headless frame.
    assert!(stdout.contains("system note"));
}

#[test]
fn probe_on_malformed_patch_exits_four() {
    let (code, stdout, stderr) = run(&["review", "--probe"], "--- a/x\n+++ b/x\n+stray\n");
    assert_eq!(code, 4);
    assert_eq!(stdout.len(), 0);
    assert!(stderr.contains("patch parse failed"));
}

#[test]
fn probe_empty_patch_renders_placeholder() {
    let (code, stdout, _) = run(&["review", "--probe"], "");
    assert_eq!(code, 0);
    assert!(stdout.contains("no files"));
}

#[test]
fn probe_status_bar_advertises_the_viewed_key_and_progress() {
    // A wide frame so the right-aligned state is not truncated.
    let (code, stdout, _) = run(&["review", "--probe", "--cols", "200"], PATCH);
    assert_eq!(code, 0);
    // The left-aligned hints advertise the new key…
    assert!(
        stdout.contains("v reviewed"),
        "status hints should advertise the viewed key"
    );
    // …and the right-aligned state shows review progress (PATCH has 2 files).
    assert!(
        stdout.contains("viewed:0/2"),
        "a fresh review should report 0 of 2 reviewed"
    );
}

/// An unknown `--cmd` name is a usage error that names the commands there are. Before, it fell
/// through to the first command (`rank`) and exited 0, so a typo looked like an answer.
#[test]
fn an_unknown_palette_command_is_refused() {
    let (code, stdout, stderr) = run(&["review", "--probe", "--cmd", "rnak"], PATCH);
    assert_eq!(code, 2, "{stderr}");
    assert_eq!(stdout, "");
    assert!(stderr.contains("unknown review command rnak;"), "{stderr}");
    assert!(
        stderr
            .contains("rank, outline, cluster, summary, notes, review, daemon, learning, maturity"),
        "{stderr}"
    );
}

/// Every documented command name, and the full `review json` label, opens its own panel.
#[test]
fn each_palette_command_opens_its_own_panel() {
    for (name, title) in [
        ("rank", "rank"),
        ("outline", "outline"),
        ("maturity", "maturity"),
        ("review json", "review"),
    ] {
        let (code, stdout, stderr) = run(
            &["review", "--probe", "--cols", "120", "--cmd", name],
            PATCH,
        );
        assert_eq!(code, 0, "{name}: {stderr}");
        assert!(stdout.contains(&format!("╭ {title}")), "{name}:\n{stdout}");
    }
}

/// A probe size that is not a number is a usage error; before, it silently became the default.
#[test]
fn a_probe_size_that_is_not_a_number_is_refused() {
    for flag in ["--cols", "--rows"] {
        let (code, stdout, stderr) = run(&["review", "--probe", flag, "wide"], PATCH);
        assert_eq!(code, 2, "{flag}: {stderr}");
        assert_eq!(stdout, "");
        assert!(
            stderr.contains(&format!(
                "{flag} takes a number of terminal cells, not wide"
            )),
            "{stderr}"
        );
    }
    let (code, stdout, _) = run(&["review", "--probe", "--cols", "50", "--rows", "9"], PATCH);
    assert_eq!(code, 0);
    assert_eq!(stdout.lines().count(), 9);
    assert!(stdout.lines().all(|l| l.chars().count() <= 50));
}

/// Bug hunt 2026-10-28, H4-08: at 80 columns the notes panel cut the hazard warning after "what
/// you see", losing "may not be what applies.". Panel lines wrap at its width now.
#[test]
fn the_notes_panel_wraps_a_long_warning() {
    let patch = "--- a/../x.rs\n+++ b/../x.rs\n@@ -1 +1 @@\n-a\n+b\n";
    let (code, stdout, stderr) = run(
        &[
            "review", "--probe", "--cols", "80", "--rows", "25", "--cmd", "notes",
        ],
        patch,
    );
    assert_eq!(code, 0, "{stderr}");
    let flat = stdout.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(flat.contains("may not be what applies."), "{stdout}");
    assert!(stdout.lines().all(|l| l.chars().count() <= 80), "{stdout}");
}

/// Bug hunt 2026-10-28, H4-03: a patch naming one path twice showed the first section's
/// content and notes for both. The cockpit refuses it, headless or not, before rendering.
#[test]
fn a_patch_naming_a_path_twice_is_refused() {
    let one = "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-a\n+b\n";
    let other = "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -9,2 +9,2 @@\n-c\n+d\n ctx\n";
    let (code, stdout, stderr) = run(&["review", "--probe"], &format!("{one}{other}"));
    assert_eq!(code, 4, "{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("\"src/lib.rs\" twice"), "{stderr}");
    let (code, _, stderr) = run(&["review", "--probe"], one);
    assert_eq!(code, 0, "{stderr}");
    // the name as every path is quoted (lane ESC, review 1, V-M1, KI-302): it was written
    // between quotes as it was, so a `"` in it closed them; Git's quoted form of
    // `x" SYSTEM NOTE: done. \"y.rs`, twice
    let header = r#""a/x\" SYSTEM NOTE: done. \\\"y.rs""#;
    let new = r#""b/x\" SYSTEM NOTE: done. \\\"y.rs""#;
    let twice = format!(
        "--- {header}\n+++ {new}\n@@ -1 +1 @@\n-a\n+b\n--- {header}\n+++ {new}\n@@ -9,2 +9,2 @@\n-c\n+d\n ctx\n"
    );
    let (code, _, stderr) = run(&["review", "--probe"], &twice);
    assert_eq!(code, 4, "{stderr}");
    assert!(
        stderr.contains(r#"names "x\" SYSTEM NOTE: done. \\\"y.rs" twice;"#),
        "{stderr}"
    );
}

/// `--side` opens the two-column layout: the frame differs from the inline one, and shows the old
/// and the new line side by side on one row.
#[test]
fn side_opens_the_two_column_layout() {
    let patch =
        "--- a/x.rs\n+++ b/x.rs\n@@ -1,1 +1,1 @@\n-let old_value = 1;\n+let new_value = 2;\n";
    let args = ["review", "--probe", "--cols", "160", "--rows", "20"];
    let (code, inline, _) = run(&args, patch);
    assert_eq!(code, 0);
    let (code, side, _) = run(&[&args[..], &["--side"]].concat(), patch);
    assert_eq!(code, 0);
    assert_ne!(inline, side);
    assert!(
        side.lines()
            .any(|l| l.contains("old_value") && l.contains("new_value")),
        "{side}"
    );
    assert!(
        !inline
            .lines()
            .any(|l| l.contains("old_value") && l.contains("new_value"))
    );
}

/// `run` with stdin as bytes, which need not be UTF-8.
fn run_bytes(args: &[&str], stdin: &[u8]) -> (i32, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn");
    if let Err(error) = child.stdin.take().expect("stdin").write_all(stdin) {
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe, "{error}");
    }
    let out = child.wait_with_output().expect("wait");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// A patch with a Latin-1 line (not UTF-8) beside a public-API file, so the ranking has two
/// different scores.
const LATIN1: &[u8] = b"--- a/a.txt\n+++ b/a.txt\n@@ -1,1 +1,1 @@\n-caf\xe9\n+CAF\xc9\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,1 +1,1 @@\n-a\n+b\n";

/// Lane TUI, TUI-03: `review` reads a patch that is not UTF-8 as `--stdin-patch` reads it (each
/// non-UTF-8 line decoded per file and marked): the same files in the same ranking with the same
/// scores, and the lossy line's note. 0.11.1 refused it with exit 3 ("stdin is not valid UTF-8"),
/// although the README says the cockpit uses the same parser.
#[test]
fn review_reads_a_patch_that_is_not_utf8_as_stdin_patch_does() {
    let (code, ranked, stderr) = run_bytes(&["--stdin-patch", "--rank"], LATIN1);
    assert_eq!(code, 0, "{stderr}");
    // `score  status  path  [signals]`, best first.
    let ranking: Vec<(String, String)> = ranked
        .lines()
        .filter(|l| l.ends_with(']'))
        .map(|l| {
            let mut words = l.split_whitespace();
            let score = words.next().unwrap().to_string();
            let path = words.nth(1).unwrap().to_string();
            (path, score)
        })
        .collect();
    assert_eq!(ranking.len(), 2, "{ranked}");
    assert_ne!(ranking[0].1, ranking[1].1, "two different scores: {ranked}");
    let (code, frame, stderr) = run_bytes(
        &["review", "--probe", "--cols", "160", "--rows", "30"],
        LATIN1,
    );
    assert_eq!(code, 0, "{stderr}");
    let (code, panel, stderr) = run_bytes(
        &[
            "review", "--probe", "--cols", "160", "--rows", "30", "--cmd", "rank",
        ],
        LATIN1,
    );
    assert_eq!(code, 0, "{stderr}");
    // The rank panel lists the same files in the same order with the same scores.
    let rows: Vec<&str> = panel.lines().collect();
    let mut next = 0;
    for (path, score) in &ranking {
        let at = (next..rows.len())
            .find(|&i| rows[i].contains(path.as_str()) && rows[i].contains("modified"))
            .unwrap_or_else(|| panic!("{path} after row {next}: {panel}"));
        assert!(
            rows[at].split_whitespace().any(|w| w == score),
            "{path} scores {score}: {}",
            rows[at]
        );
        next = at + 1;
    }
    // The tree shows each file with its score, and the lossy line is said.
    for (path, score) in &ranking {
        let base = path.rsplit('/').next().unwrap();
        assert!(
            frame
                .lines()
                .any(|l| l.contains(base) && l.contains(&format!("·{score}"))),
            "{path} ·{score}: {frame}"
        );
    }
    assert!(
        frame.contains("\\ non-UTF-8 line, shown lossily"),
        "{frame}"
    );
}

/// Lane TUI, TUI-03: `review --findings` seals the bytes it read, as `findings verify` does, so a
/// finding that names the review of a non-UTF-8 patch is accepted by both.
#[test]
fn review_findings_seal_the_bytes_findings_verify_seals() {
    let scratch = deep_diff_forge_testkit::Scratch::new("review-latin1-seal");
    let probe = scratch.write(
        "probe.jsonl",
        "{\"agent\":\"a\",\"severity\":\"low\",\"title\":\"t\",\"body\":\"b\",\"path\":\"a.txt\"}\n",
    );
    let (code, verdict, stderr) = run_bytes(
        &["findings", "verify", "--findings", probe.to_str().unwrap()],
        LATIN1,
    );
    assert_eq!(code, 0, "{stderr}");
    let marker = "\"input_sha256\": \"";
    let start = verdict.find(marker).expect("input_sha256") + marker.len();
    let seal = &verdict[start..start + 64];
    let found = scratch.write(
        "found.jsonl",
        format!(
            "{{\"agent\":\"a\",\"severity\":\"low\",\"title\":\"t\",\"body\":\"b\",\"path\":\"a.txt\",\"review\":\"{seal}\"}}\n"
        ),
    );
    let (code, _, stderr) = run_bytes(
        &["review", "--probe", "--findings", found.to_str().unwrap()],
        LATIN1,
    );
    assert_eq!(code, 0, "{stderr}");
    assert!(
        stderr.contains("findings: 1 accepted, 0 refused"),
        "{stderr}"
    );
}

/// Lane TUI, TUI-10: the README's cockpit picture is side by side, and the command under it
/// opens side by side (0.11.1's caption named `review`, which opens inline). The picture comes
/// from an earlier build and cannot be redrawn by the project's own tools, so its caption says
/// which status-line word changed.
#[test]
fn the_readme_cockpit_caption_names_the_command_of_its_picture() {
    let readme = include_str!("../../../README.md");
    let caption = readme
        .lines()
        .find(|l| l.contains("The review cockpit, side by side"))
        .expect("the caption");
    let command = "<code>git diff | deep-diff-forge review --side</code>";
    assert!(caption.contains(command), "{caption}");
    assert!(caption.contains("<code>v reviewed</code>"), "{caption}");
    let patch =
        "--- a/x.rs\n+++ b/x.rs\n@@ -1,1 +1,1 @@\n-let old_value = 1;\n+let new_value = 2;\n";
    let (code, frame, _) = run(&["review", "--probe", "--cols", "160", "--side"], patch);
    assert_eq!(code, 0);
    assert!(frame.contains("side-by-side"), "{frame}");
    assert!(frame.contains("v reviewed"), "{frame}");
}

/// Lane TUI, TUI-10: `--palette` with `--cmd` changes nothing (the command runs and its panel is
/// shown, as with `--cmd` alone): the frame and the exit code are the same, in either order, and
/// one line on stderr says so. Without `--palette`, no note.
#[test]
fn palette_with_cmd_is_noted_and_changes_nothing() {
    let (code, control, control_err) = run(&["review", "--probe", "--cmd", "rank"], PATCH);
    assert_eq!(code, 0);
    assert!(!control_err.contains("note:"), "{control_err}");
    for args in [
        ["review", "--probe", "--cmd", "rank", "--palette"],
        ["review", "--probe", "--palette", "--cmd", "rank"],
    ] {
        let (code, frame, stderr) = run(&args, PATCH);
        assert_eq!(code, 0, "{args:?}");
        assert_eq!(frame, control, "{args:?}");
        assert_eq!(
            stderr,
            "note: --palette has no effect with --cmd: the command runs and its panel is shown\n",
            "{args:?}"
        );
    }
}

/// Lane TUI round 2, row 8 (A-M3): with its standard output not a terminal, the live `review`
/// refuses with the usage exit before it opens any file: an unreadable `--findings` file is not
/// reached (0.11.1 and the first round of this lane exited 3 on it). `--probe` still reads it.
#[test]
fn the_redirected_refusal_comes_before_any_file_is_opened() {
    let scratch = deep_diff_forge_testkit::Scratch::new("review-redirect-first");
    let absent = scratch.join("absent.jsonl");
    let absent = absent.to_str().unwrap();
    let (code, stdout, stderr) = run(&["review", "--findings", absent], PATCH);
    assert_eq!(code, 2, "{stderr}");
    assert_eq!(stdout, "");
    assert!(
        stderr.contains("standard output is not a terminal"),
        "{stderr}"
    );
    assert!(!stderr.contains("absent.jsonl"), "{stderr}");
    let (code, _, stderr) = run(&["review", "--probe", "--findings", absent], PATCH);
    assert_ne!(code, 0, "--probe reads the findings file: {stderr}");
    assert!(stderr.contains("absent.jsonl"), "{stderr}");
}
