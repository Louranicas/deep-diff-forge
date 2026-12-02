//! Slice C: `deep-diff-forge rpc` over real stdio, as the SDKs use it.
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives real processes, the environment and wall-clock time"
)]

use std::io::Write as _;
use std::process::{Command, Stdio};

#[test]
fn rpc_answers_on_stdout_and_ends_at_shutdown() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .arg("rpc")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, r#"{{"id":1,"method":"engine.initialize"}}"#).unwrap();
    writeln!(stdin, r#"{{"id":2,"method":"daemon.shutdown"}}"#).unwrap();
    writeln!(stdin, r#"{{"id":3,"method":"daemon.health"}}"#).unwrap();
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    let lines: Vec<serde_json::Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "nothing after shutdown: {lines:?}");
    assert_eq!(
        lines[0]["result"]["protocol"],
        deep_diff_forge_daemon::PROTOCOL_VERSION
    );
    assert_eq!(lines[1]["result"]["stopping"], true);
}

/// A reader that went away is a clean end (exit 0); any other write failure is exit 3.
#[test]
fn a_closed_reader_ends_cleanly_and_a_failed_write_is_an_io_failure() {
    for (stdout, expected) in transport_cases() {
        let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .arg("rpc")
            .stdin(Stdio::piped())
            .stdout(stdout)
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        drop(child.stdout.take());
        let mut stdin = child.stdin.take().unwrap();
        writeln!(stdin, r#"{{"id":1,"method":"daemon.health"}}"#).unwrap();
        drop(stdin);
        assert_eq!(child.wait().unwrap().code(), Some(expected));
    }
}

/// A pipe whose reader is gone (exit 0) and, on Linux, `/dev/full`, where every write fails with
/// ENOSPC (exit 3). macOS has no `/dev/full`, and no portable stand-in: a read-only descriptor
/// fails with EBADF, which Rust's stdout deliberately reports as success.
fn transport_cases() -> Vec<(Stdio, i32)> {
    let mut cases = vec![(Stdio::piped(), 0)];
    if cfg!(target_os = "linux") {
        let full = std::fs::OpenOptions::new().write(true).open("/dev/full");
        cases.push((Stdio::from(full.unwrap()), 3));
    }
    cases
}

#[test]
fn rpc_takes_no_arguments() {
    let out = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args(["rpc", "x"])
        .output()
        .unwrap();
    assert_eq!((out.status.code(), out.stdout.len()), (Some(2), 0));
}

/// Every line of `requests` through one `rpc` process (with `args` after `rpc`), the answers in
/// order.
fn answers(args: &[&str], requests: &[serde_json::Value]) -> Vec<serde_json::Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .arg("rpc")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for request in requests {
        writeln!(stdin, "{request}").unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// Registers KI-282 and KI-283 over real stdio: `max_bytes: 4096.0` is 4096, `null` is an
/// absent optional param, a whole number outside the range is refused as outside it whatever
/// its size, and `review.change` refuses a `view` that is not a string.
#[test]
fn params_are_read_as_their_schema_says() {
    let patch = "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n";
    let request = |method: &str, params: serde_json::Value| serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let with = |member: &str, value: serde_json::Value| {
        let mut params = serde_json::json!({"patch": patch});
        params[member] = value;
        params
    };
    for method in ["review.outline", "review.hunks", "diff.diagnostics"] {
        let got = answers(
            &[],
            &[
                request(method, with("max_bytes", serde_json::json!(8192))),
                request(method, with("max_bytes", serde_json::json!(8192.0))),
                request(method, serde_json::json!({"patch": patch})),
                request(method, with("max_bytes", serde_json::Value::Null)),
                request(method, with("cursor", serde_json::Value::Null)),
                request(
                    method,
                    with("max_bytes", serde_json::json!(1.844_674_407_370_955_2e19)),
                ),
            ],
        );
        assert!(got[0]["result"].is_object(), "{method}: {}", got[0]);
        assert_eq!(got[1], got[0], "{method}: 8192.0");
        assert!(got[2]["result"].is_object(), "{method}: {}", got[2]);
        assert_eq!((&got[3], &got[4]), (&got[2], &got[2]), "{method}: null");
        let least = if method == "diff.diagnostics" {
            4096
        } else {
            1024
        };
        assert_eq!(
            got[5]["error"]["message"],
            format!("max_bytes 18446744073709551616 is outside {least}..=16777216"),
            "{method}"
        );
    }
    let scratch = deep_diff_forge_testkit::Scratch::new("rpc-view");
    let root = std::fs::canonicalize(scratch.path()).unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["-c", "user.name=t", "-c", "user.email=t@t.invalid"])
            .args(args)
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}");
    };
    git(&["init", "-q"]);
    std::fs::write(root.join("a.rs"), "fn a() {}\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "--no-gpg-sign", "-m", "base"]);
    std::fs::write(root.join("a.rs"), "fn b() {}\n").unwrap();
    let change = |view: serde_json::Value| {
        request(
            "review.change",
            serde_json::json!({"repo": root.to_str().unwrap(), "selection": "working_tree", "view": view}),
        )
    };
    let got = answers(
        &["--allow-repo", root.to_str().unwrap()],
        &[
            change(serde_json::json!("outline")),
            change(serde_json::Value::Null),
            change(serde_json::json!(5)),
        ],
    );
    assert_eq!(
        got[0]["result"]["schema"], "deep-diff-forge.review-outline.v0",
        "{}",
        got[0]
    );
    assert_eq!(got[1], got[0]);
    assert_eq!(
        got[2]["error"],
        serde_json::json!({"code": -32602, "message": "view must be outline, hunks, review or rank, not 5"})
    );
}

/// Register KI-276 over real stdio: a view page whose one item alone is larger than `max_bytes`
/// is marked `over_budget: true`, and the same page at exactly its size is not.
#[test]
fn a_page_over_its_budget_is_marked_and_one_at_it_is_not() {
    let long = format!("src/{}.rs", "p".repeat(1500));
    let patch = format!(
        "--- /dev/null\n+++ b/{long}\n@@ -0,0 +1 @@\n+{}\n",
        "x".repeat(3000)
    );
    for method in ["review.outline", "review.hunks"] {
        let request = |max_bytes: usize| serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": {"patch": patch, "max_bytes": max_bytes}});
        let whole = answers(&[], &[request(16_777_216)]).remove(0);
        let size = whole["result"].to_string().len();
        let got = answers(&[], &[request(size), request(size - 1)]);
        assert_eq!(got[0], whole, "{method} at {size}");
        assert!(whole["result"].get("over_budget").is_none(), "{method}");
        assert_eq!(
            got[1]["result"]["over_budget"],
            true,
            "{method} at {}",
            size - 1
        );
    }
}
