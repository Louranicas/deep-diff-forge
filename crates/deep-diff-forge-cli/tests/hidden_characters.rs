//! Register KI-028: every JSON the product writes decodes to the input's characters exactly, and
//! its bytes hold no raw control character, line or paragraph separator, bidi control or invisible
//! character (one rule, `docs/reference/output-and-exit-codes.md`). Before 0.11.2 the command
//! line's JSON forms, `--acquisition-json`, `envelope` and the daemon's and `rpc`'s protocol-2
//! methods wrote bidi and invisible characters raw, and `envelope` also DEL, C1 and the
//! separators.
#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives the binary and git"
)]

use deep_diff_forge_testkit::Scratch;
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::io::Write as _;
use std::process::{Command, Stdio};

/// One of each class: a bidi override and isolate, a zero-width space, a C0 control, a C1
/// control, an escape, DEL, a line separator, a tag character (above U+FFFF).
const HIDDEN: &str = "\u{202e}\u{2066}\u{200b}\u{1}\u{85}\u{1b}\u{7f}\u{2028}\u{e0041}";

/// Whether `c` must not stand raw in a JSON line (a line feed and a tab may, between tokens).
fn forbidden(c: char) -> bool {
    HIDDEN.contains(c) || (c.is_control() && !matches!(c, '\n' | '\t'))
}

/// The path, with every hidden character, as Git quotes it.
fn path() -> String {
    format!("p{HIDDEN}.rs")
}

fn quoted(prefix: &str) -> String {
    let mut out = format!("\"{prefix}");
    for c in path().chars() {
        if c.is_ascii_graphic() && c != '"' && c != '\\' {
            out.push(c);
        } else {
            for b in c.to_string().bytes() {
                let _ = write!(out, "\\{b:03o}");
            }
        }
    }
    out.push('"');
    out
}

fn patch() -> String {
    let (a, b) = (quoted("a/"), quoted("b/"));
    format!(
        "diff --git {a} {b}\nindex 1111111..2222222 100644\n--- {a}\n+++ {b}\n@@ -1 +1,2 @@\n-a\n+let s = \"{HIDDEN}\";\n+b\n"
    )
}

fn run(args: &[&str], stdin: &str) -> Vec<u8> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

/// Every string anywhere in `value`, and in a string that holds JSON, in its value.
fn strings(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(s) => {
            if let Ok(inner) = serde_json::from_str::<Value>(s)
                && (inner.is_object() || inner.is_array())
            {
                strings(&inner, out);
            }
            out.push(s.clone());
        }
        Value::Array(items) => items.iter().for_each(|v| strings(v, out)),
        Value::Object(members) => members.values().for_each(|v| strings(v, out)),
        _ => {}
    }
}

/// The surface's bytes hold no forbidden character raw, every line parses, and some string of
/// its value is (or holds) `want` exactly. Returns what failed, named by `surface`.
fn judge(surface: &str, bytes: &[u8], want: &str) -> Vec<String> {
    let mut failed = Vec::new();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    let raw: Vec<String> = text
        .chars()
        .filter(|c| forbidden(*c))
        .map(|c| format!("U+{:04X}", u32::from(c)))
        .collect();
    if !raw.is_empty() {
        failed.push(format!("{surface}: raw {raw:?}"));
    }
    let mut found = Vec::new();
    let values: Vec<Value> = match serde_json::from_str::<Value>(&text) {
        Ok(value) => vec![value],
        Err(_) => text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).unwrap_or(Value::Null))
            .collect(),
    };
    for value in &values {
        strings(value, &mut found);
    }
    if !found.iter().any(|s| s.contains(want)) {
        failed.push(format!("{surface}: no value holds the input's characters"));
    }
    failed
}

/// The command line's JSON forms, `envelope`, `rpc` and MCP: no raw hidden character, the true
/// path and line in the value.
#[test]
fn every_json_surface_escapes_hidden_characters_and_keeps_the_value() {
    let patch = patch();
    let mut failed = Vec::new();
    for mode in [
        &["--json"][..],
        &["--jsonl"],
        &["--rank", "--json"],
        &["--diagnostics", "--json"],
        &["--outline", "--json"],
        &["--hunks", "--json"],
        &["--cluster", "--json"],
    ] {
        let mut args = vec!["--stdin-patch"];
        args.extend(mode);
        failed.extend(judge(&args.join(" "), &run(&args, &patch), &path()));
    }
    for (inner, want) in [
        (&["--stdin-patch", "--rank", "--json"][..], path()),
        (
            &["--stdin-patch", "--hunks", "--json"][..],
            HIDDEN.to_owned(),
        ),
    ] {
        let mut args = vec!["envelope", "--"];
        args.extend(inner);
        failed.extend(judge(&args.join(" "), &run(&args, &patch), &want));
    }
    let methods = [
        "diff.compute",
        "diff.rank",
        "diff.diagnostics",
        "review.outline",
        "review.hunks",
    ];
    let mut lines = String::new();
    for (i, m) in methods.iter().enumerate() {
        let _ = writeln!(
            lines,
            "{}",
            json!({"jsonrpc": "2.0", "id": i, "method": m, "params": {"patch": patch}})
        );
    }
    let answers = run(&["rpc"], &lines);
    for (i, line) in String::from_utf8(answers).unwrap().lines().enumerate() {
        failed.extend(judge(
            &format!("rpc {}", methods[i]),
            line.as_bytes(),
            &path(),
        ));
    }
    let init = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}});
    let tools = [
        "review_patch",
        "rank_patch",
        "review_outline",
        "review_hunks",
    ];
    let mut lines = format!("{init}\n");
    for (i, tool) in tools.iter().enumerate() {
        let _ = writeln!(
            lines,
            "{}",
            json!({"jsonrpc": "2.0", "id": i + 1, "method": "tools/call", "params": {"name": tool, "arguments": {"patch": patch}}})
        );
    }
    let answers = String::from_utf8(run(&["mcp"], &lines)).unwrap();
    for (i, line) in answers.lines().skip(1).enumerate() {
        failed.extend(judge(
            &format!("mcp {}", tools[i]),
            line.as_bytes(),
            &path(),
        ));
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// `--acquisition-json` and `--git-working-tree --json`: a file whose name holds a bidi control,
/// a zero-width space and a C1 control (names every supported file system takes).
#[test]
fn a_git_selection_escapes_hidden_characters_in_a_name() {
    let scratch = Scratch::new("hidden-acquisition");
    let root = std::fs::canonicalize(scratch.path()).unwrap();
    let git = |args: &[&str]| {
        let ok = Command::new("git")
            .current_dir(&root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(["-c", "commit.gpgSign=false"])
            .args(args)
            .status()
            .unwrap();
        assert!(ok.success(), "git {args:?}");
    };
    let name = "n\u{202e}\u{200b}\u{85}.txt";
    git(&["init", "-q"]);
    std::fs::write(root.join(name), "a\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-qm", "base"]);
    std::fs::write(root.join(name), "b\n").unwrap();
    let repo = root.to_str().unwrap();
    let mut failed = Vec::new();
    for mode in ["--acquisition-json", "--json", "--jsonl"] {
        let args = ["--git-working-tree", "--repo", repo, mode];
        failed.extend(judge(&args.join(" "), &run(&args, ""), name));
    }
    assert!(failed.is_empty(), "{failed:#?}");
}
