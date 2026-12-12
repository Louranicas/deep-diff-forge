//! Slice D: `deep-diff-forge mcp` over real stdio — framing, both protocol eras, and parity of
//! `review_patch` with `deep-diff-forge --stdin-patch --json`.
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives real processes, the environment and wall-clock time"
)]

use serde_json::{Value, json};
use std::io::{Read as _, Write as _};
use std::process::{Command, Stdio};

const PATCH: &str = "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,2 @@\n fn a() {}\n-fn b() {}\n+fn b() -> u8 { 1 }\n";

fn exchange(lines: &[String]) -> (i32, Vec<Value>, String) {
    exchange_with(&[], lines)
}

/// [`exchange`] with `deep-diff-forge mcp ARGS`.
fn exchange_with(args: &[&str], lines: &[String]) -> (i32, Vec<Value>, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .arg("mcp")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for line in lines {
        writeln!(stdin, "{line}").unwrap();
    }
    drop(stdin); // end of input is the shutdown signal
    // Drain the pipes while waiting: a response larger than the pipe buffer would otherwise block
    // the server's write and look like a hang.
    let drain = |mut pipe: Box<dyn std::io::Read + Send>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            pipe.read_to_end(&mut bytes).unwrap();
            bytes
        })
    };
    let stdout = drain(Box::new(child.stdout.take().unwrap()));
    let stderr = drain(Box::new(child.stderr.take().unwrap()));
    // A server that never exits fails here instead of hanging the suite.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if std::time::Instant::now() > deadline {
            child.kill().unwrap();
            panic!("the server did not exit when stdin closed");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let stdout = String::from_utf8(stdout.join().unwrap()).unwrap();
    // Nothing but JSON-RPC responses on stdout, one per line.
    let messages = stdout
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap_or_else(|e| panic!("{e}: {l}")))
        .inspect(|m| assert_eq!(m["jsonrpc"], "2.0", "{m}"))
        .collect();
    (
        status.code().unwrap(),
        messages,
        String::from_utf8(stderr.join().unwrap()).unwrap(),
    )
}

fn meta() -> Value {
    json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientCapabilities": {}})
}

fn cli_review(patch: &str) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args(["--stdin-patch", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(patch.as_bytes())
        .unwrap();
    serde_json::from_slice(&child.wait_with_output().unwrap().stdout).unwrap()
}

#[test]
fn a_modern_client_discovers_lists_and_reviews_with_cli_parity() {
    let requests = [
        json!({"jsonrpc": "2.0", "id": "d", "method": "server/discover", "params": {"_meta": meta()}}),
        json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": "x"}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {"_meta": meta()}}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"_meta": meta(), "name": "review_patch", "arguments": {"patch": PATCH, "require_files": true, "require_hunks": true}}}),
    ];
    let (code, out, _) = exchange(&requests.iter().map(Value::to_string).collect::<Vec<_>>());
    assert_eq!(code, 0);
    assert_eq!(out.len(), 3, "the notification gets no response: {out:?}");
    assert_eq!(out[0]["id"], "d");
    assert_eq!(out[0]["result"]["supportedVersions"], json!(["2026-07-28"]));
    assert_eq!(out[1]["result"]["tools"].as_array().unwrap().len(), 9);
    let result = &out[2]["result"];
    assert_eq!(
        (result["isError"].as_bool(), result["resultType"].as_str()),
        (Some(false), Some("complete"))
    );
    assert_eq!(result["structuredContent"], cli_review(PATCH));
    let text: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text, result["structuredContent"]);
}

#[test]
fn a_legacy_client_uses_the_handshake() {
    let requests = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "legacy", "version": "1"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "explain_exit_code", "arguments": {"code": 4}}}),
    ];
    let (code, out, _) = exchange(&requests.iter().map(Value::to_string).collect::<Vec<_>>());
    assert_eq!(code, 0);
    assert_eq!(out[0]["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(out[0]["result"]["serverInfo"]["name"], "deep-diff-forge");
    assert_eq!(
        out[1]["result"]["structuredContent"]["name"],
        "invalid_input"
    );
}

#[test]
fn garbage_lines_get_errors_and_the_server_keeps_serving() {
    let ping = json!({"jsonrpc": "2.0", "id": 9, "method": "ping", "params": {"_meta": meta()}})
        .to_string();
    let (code, out, _) = exchange(&["not json".into(), String::new(), ping]);
    assert_eq!(code, 0);
    assert_eq!(out.len(), 2);
    assert_eq!(
        (out[0]["id"].is_null(), out[0]["error"]["code"].as_i64()),
        (true, Some(-32700))
    );
    assert_eq!(out[1]["id"], 9);
}

#[test]
fn mcp_takes_no_arguments() {
    let out = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args(["mcp", "--write"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(out.stdout.len(), 0);
}

/// The transport's failure modes decide the exit code: a reader that went away is a clean end
/// (exit 0); any other write failure is an I/O failure (exit 3).
#[test]
fn a_closed_reader_ends_cleanly_and_a_failed_write_is_an_io_failure() {
    let ping = format!(
        "{}\n",
        json!({"jsonrpc": "2.0", "id": 1, "method": "ping", "params": {"_meta": meta()}})
    );
    for (stdout, expected) in transport_cases() {
        let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(stdout)
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        drop(child.stdout.take()); // for the pipe: the reader is gone before anything is written
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(ping.as_bytes()).unwrap();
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

fn call(name: &str, arguments: &Value) -> Value {
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"_meta": meta(), "name": name, "arguments": arguments}});
    let (code, messages, stderr) = exchange(&[request.to_string()]);
    assert_eq!(code, 0, "{stderr}");
    messages.into_iter().next().unwrap()["result"].clone()
}

/// A patch whose full review is over the 256 KiB cap: 400 files of 20 changed lines each.
fn big_patch() -> String {
    use std::fmt::Write as _;
    let mut patch = String::new();
    for f in 0..400 {
        let _ = write!(
            patch,
            "diff --git a/f{f}.rs b/f{f}.rs\n--- a/f{f}.rs\n+++ b/f{f}.rs\n@@ -1,10 +1,10 @@\n"
        );
        for i in 0..10 {
            let _ = write!(
                patch,
                "-let old_{i} = \"{}\";\n+let new_{i} = \"{}\";\n",
                "x".repeat(40),
                "y".repeat(40)
            );
        }
    }
    patch
}

/// Anchor A-07: a review over the cap comes back as a bounded summary, not one enormous line (a
/// 30 MB patch produced a 178 MB response). Before, the full document was always returned.
#[test]
fn an_oversized_review_returns_a_bounded_summary() {
    let patch = big_patch();
    let full = cli_review(&patch);
    assert!(full.to_string().len() > 256 * 1024);
    let result = call("review_patch", &json!({"patch": patch}));
    assert_eq!(result["isError"], false, "{result}");
    let summary = &result["structuredContent"];
    assert_eq!(summary["schema"], "deep-diff-forge.review-summary.v0");
    assert_eq!(summary["input_sha256"], full["input_sha256"]);
    assert_eq!(summary["summary"], full["summary"]);
    assert_eq!(summary["files"].as_array().unwrap().len(), 400);
    assert_eq!(summary["omitted_files"], 0);
    assert_eq!(
        summary["files"][7],
        json!({"path": "f7.rs", "status": "modified", "hunks": 1, "additions": 10, "deletions": 10})
    );
    assert!(summary["reason"].as_str().unwrap().contains("pass paths"));
    assert!(result.to_string().len() < 256 * 1024);
}

/// The legitimate side: under the cap the document is the CLI's, and `paths` zooms in to full
/// detail for chosen files while keeping the whole patch's seal.
#[test]
fn paths_return_chosen_files_in_full_and_small_reviews_are_unchanged() {
    let small = call("review_patch", &json!({"patch": PATCH}));
    assert_eq!(small["structuredContent"], cli_review(PATCH));

    let patch = big_patch();
    let full = cli_review(&patch);
    let zoom = call(
        "review_patch",
        &json!({"patch": patch, "paths": ["f3.rs", "f9.rs"]}),
    );
    let doc = &zoom["structuredContent"];
    assert_eq!(doc["schema"], "deep-diff-forge.review.v0");
    assert_eq!(doc["input_sha256"], full["input_sha256"]);
    assert_eq!(doc["selected"], json!(["f3.rs", "f9.rs"]));
    assert_eq!(doc["files"], json!([full["files"][3], full["files"][9]]));

    let asked = call(
        "review_patch",
        &json!({"patch": PATCH, "detail": "summary"}),
    );
    assert_eq!(asked["structuredContent"]["reason"], "summary requested");
}

/// Bug hunt 2026-11-01: a document narrowed by `paths` kept the whole patch's summary, so a
/// review.v0 holding one file said two changed, and `selected` echoed a repeated path.
#[test]
fn paths_narrow_the_summary_to_the_files_returned() {
    let patch = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-a\n+b\ndiff --git a/b.txt b/b.txt\n--- a/b.txt\n+++ b/b.txt\n@@ -1 +1,3 @@\n-a\n+b\n+c\n+d\n";
    assert_eq!(
        cli_review(patch)["summary"],
        json!({"files_changed": 2, "additions": 4, "deletions": 2, "semantic_fallbacks": 0})
    );
    let only_a =
        json!({"files_changed": 1, "additions": 1, "deletions": 1, "semantic_fallbacks": 0});
    let zoom = call(
        "review_patch",
        &json!({"patch": patch, "paths": ["a.txt", "a.txt"]}),
    );
    let doc = &zoom["structuredContent"];
    assert_eq!(doc["schema"], "deep-diff-forge.review.v0");
    assert_eq!(doc["summary"], only_a);
    assert_eq!(doc["selected"], json!(["a.txt"]));
    let summary = call(
        "review_patch",
        &json!({"patch": patch, "paths": ["b.txt"], "detail": "summary"}),
    );
    let summary = &summary["structuredContent"];
    assert_eq!(summary["schema"], "deep-diff-forge.review-summary.v0");
    assert_eq!(
        summary["summary"],
        json!({"files_changed": 1, "additions": 3, "deletions": 1, "semantic_fallbacks": 0})
    );
    assert_eq!(
        summary["files"],
        json!([{"path": "b.txt", "status": "modified", "hunks": 1, "additions": 3, "deletions": 1}])
    );
}

#[test]
fn bad_detail_or_paths_are_tool_errors() {
    for arguments in [
        json!({"patch": PATCH, "detail": "full"}),
        json!({"patch": PATCH, "paths": "src/lib.rs"}),
        json!({"patch": PATCH, "paths": [1]}),
        json!({"patch": PATCH, "paths": ["nope.rs"]}),
    ] {
        let result = call("review_patch", &arguments);
        assert_eq!(result["isError"], true, "{arguments}: {result}");
    }
    let missing = call(
        "review_patch",
        &json!({"patch": PATCH, "paths": ["nope.rs"]}),
    );
    assert_eq!(
        missing["content"][0]["text"],
        "no file in the patch is named nope.rs"
    );
}

/// The bytes `deep-diff-forge ARGS` prints for `stdin` in `dir`.
fn cli_bytes(args: &[&str], stdin: &str, dir: &std::path::Path) -> Vec<u8> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{args:?}");
    out.stdout
}

/// Every page an MCP server gives for `call` (a tools/call `arguments` object), following
/// `page.next_cursor`, each `structuredContent`.
fn mcp_pages(args: &[&str], name: &str, arguments: &Value) -> Vec<Value> {
    let (mut pages, mut cursor) = (Vec::new(), Value::Null);
    loop {
        let mut arguments = arguments.clone();
        arguments["cursor"] = cursor;
        let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"_meta": meta(), "name": name, "arguments": arguments}});
        let (code, out, _) = exchange_with(args, &[call.to_string()]);
        assert_eq!(code, 0);
        let result = &out[0]["result"];
        assert_eq!(result["isError"], false, "{result}");
        pages.push(result["structuredContent"].clone());
        cursor = result["structuredContent"]["page"]["next_cursor"].clone();
        assert!(pages.len() < 200, "paging must end");
        if cursor.is_null() {
            return pages;
        }
    }
}

/// `scripts/reassemble_diagnostics.py`: the document's bytes written from pages by the byte form
/// of docs/reference/diagnostics.md alone.
fn reassembled(pages: &[Value]) -> Vec<u8> {
    let mut child = Command::new("python3")
        .arg("-I")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../scripts/reassemble_diagnostics.py"
        ))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = String::new();
    for page in pages {
        input.push_str(&page.to_string());
        input.push('\n');
    }
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "the pages do not hash to their document_sha256"
    );
    out.stdout
}

/// F5b: MCP's `diagnose_patch`, and `review_change` with view `diagnostics`, serve the document the
/// command prints, compared by bytes: the pages' `document_sha256` is the SHA-256 of
/// `--diagnostics --json`'s bytes, and the pages written in the documented byte form are those
/// bytes. Git input: `--git-staged --diagnostics --json` and the staged change read by MCP.
#[test]
fn diagnose_patch_and_the_change_view_are_the_cli_document_by_bytes() {
    use std::fmt::Write as _;
    let scratch = deep_diff_forge_testkit::Scratch::new("mcp-diagnostics-parity");
    let root = std::fs::canonicalize(scratch.path()).unwrap();
    let mut patch = String::new();
    for f in 0..4 {
        let name = format!("src/m{f}\u{200b}.rs");
        let _ = write!(
            patch,
            "diff --git a/{name} b/{name}\nnew file mode 100644\n--- /dev/null\n+++ b/{name}\n@@ -0,0 +1,{} @@\n",
            30 + 3 * f
        );
        for i in 0..30 + 3 * f {
            let _ = writeln!(patch, "+std::process::Command::new(\"p{i}\");");
        }
    }
    let cli = cli_bytes(&["--stdin-patch", "--diagnostics", "--json"], &patch, &root);
    let digest = deep_diff_forge_core::sha256_hex(&cli);
    for max_bytes in [12_364, 65_536] {
        let pages = mcp_pages(
            &[],
            "diagnose_patch",
            &json!({"patch": patch, "max_bytes": max_bytes}),
        );
        assert!(
            max_bytes > 12_364 || pages.len() > 2,
            "{} pages",
            pages.len()
        );
        for page in &pages {
            assert_eq!(page["page"]["document_sha256"], digest.as_str());
        }
        assert_eq!(reassembled(&pages), cli, "at {max_bytes}");
    }

    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t.invalid"])
            .args(args)
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    };
    git(&["init", "-q"]);
    let mut body = String::from("fn main() {\n");
    for i in 0..40 {
        let _ = writeln!(body, "    std::process::Command::new(\"p{i}\");");
    }
    body.push_str("    unsafe { f() }\n}\n");
    std::fs::write(root.join("a.rs"), body).unwrap();
    git(&["add", "a.rs"]);
    let cli = cli_bytes(&["--git-staged", "--diagnostics", "--json"], "", &root);
    let repo = root.to_str().unwrap();
    let pages = mcp_pages(
        &["--allow-repo", repo],
        "review_change",
        &json!({"repo": repo, "selection": "staged", "view": "diagnostics", "max_bytes": 12_364}),
    );
    assert!(pages.len() > 1, "{} pages", pages.len());
    for page in &pages {
        assert_eq!(
            page["page"]["document_sha256"],
            deep_diff_forge_core::sha256_hex(&cli).as_str()
        );
        assert_eq!(page["acquisition"]["selection"], "staged");
    }
    let without: Vec<Value> = pages
        .into_iter()
        .map(|mut p| {
            p.as_object_mut().unwrap().remove("acquisition");
            p
        })
        .collect();
    assert_eq!(reassembled(&without), cli);
}

#[cfg(unix)]
#[test]
fn mcp_vault_and_unix_socket_cli_guards_fail_closed() {
    use std::os::unix::fs::PermissionsExt as _;

    let scratch = deep_diff_forge_testkit::Scratch::new("u-cli");
    let sock = scratch.join("m.sock");
    let key_file = scratch.write("v.key", [7_u8; 32]);
    std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o600)).unwrap();

    // --vault-key-file without --unix-socket -> exit 2 (USAGE)
    let out = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args(["mcp", "--vault-key-file"])
        .arg(&key_file)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(out.stdout, Vec::<u8>::new());

    // Overlong --unix-socket (> sun_path) -> exit 2 (USAGE)
    let overlong = format!("/{}", "s".repeat(140));
    let out = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args(["mcp", "--unix-socket", &overlong])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(out.stdout, Vec::<u8>::new());

    // All-zero key file -> exit 4 (INVALID_INPUT)
    let zero_key = scratch.write("zero.key", [0_u8; 32]);
    std::fs::set_permissions(&zero_key, std::fs::Permissions::from_mode(0o600)).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args(["mcp", "--unix-socket"])
        .arg(&sock)
        .arg("--vault-key-file")
        .arg(&zero_key)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(4));

    // World-readable (0644) key file -> exit 3 (IO / PermissionDenied)
    let open_key = scratch.write("open.key", [9_u8; 32]);
    std::fs::set_permissions(&open_key, std::fs::Permissions::from_mode(0o644)).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args(["mcp", "--unix-socket"])
        .arg(&sock)
        .arg("--vault-key-file")
        .arg(&open_key)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
}

#[cfg(unix)]
#[test]
fn live_af_unix_five_shield_vault_gyroid_nogood_and_lockout_roundtrip() {
    use deep_diff_forge_core::mcp_security::MCP_CAPABILITY_LOCKED;
    use std::io::{BufRead as _, BufReader};
    use std::os::unix::net::UnixStream;

    let scratch = deep_diff_forge_testkit::Scratch::new("u-live");
    let sock = scratch.join("m.sock");
    let key = [0x5a_u8; 32];
    let (mut child, stream) = start_live_server(&scratch, &sock, &key);
    let mut writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    let euid = deep_diff_forge_daemon::current_euid();

    let mut send_crlf = |req: &Value| -> Value {
        let frame = format!("{req}\r\n");
        writer.write_all(frame.as_bytes()).unwrap();
        writer.flush().unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"))
    };

    check_live_tools(&mut send_crlf, &key, euid);
    drop(reader);
    drop(writer);

    // M-01: A fresh reconnect on a second UnixStream MUST remain locked (-32043) and reject
    // replayed tokens because replay/breaker state is listener-scoped per peer UID.
    let reconn = UnixStream::connect(&sock).unwrap();
    reconn
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    let mut reconn_w = reconn.try_clone().unwrap();
    let mut reconn_r = BufReader::new(reconn);
    let reconn_req = json!({
        "jsonrpc": "2.0",
        "id": 10,
        "method": "ping",
        "params": {"_meta": meta()}
    });
    reconn_w
        .write_all(format!("{reconn_req}\r\n").as_bytes())
        .unwrap();
    reconn_w.flush().unwrap();
    let mut reconn_line = String::new();
    reconn_r.read_line(&mut reconn_line).unwrap();
    let reconn_resp: Value = serde_json::from_str(&reconn_line).unwrap();
    assert_eq!(reconn_resp["error"]["code"], MCP_CAPABILITY_LOCKED);
    drop(reconn_r);
    drop(reconn_w);

    drop(child.kill());
    child.wait().unwrap();
}

#[cfg(unix)]
fn start_live_server(
    scratch: &deep_diff_forge_testkit::Scratch,
    sock: &std::path::Path,
    key: &[u8; 32],
) -> (std::process::Child, std::os::unix::net::UnixStream) {
    use std::os::unix::fs::PermissionsExt as _;
    use std::os::unix::net::UnixStream;

    let key_file = scratch.write("vault.key", key);
    std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o600)).unwrap();

    let repo_dir = scratch.join("repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&repo_dir)
            .status()
            .unwrap()
            .success()
    );

    let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .arg("mcp")
        .arg("--unix-socket")
        .arg(sock)
        .arg("--vault-key-file")
        .arg(&key_file)
        .arg("--allow-repo")
        .arg(&repo_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    // Wait up to 5s for the 0600 Unix socket to appear and accept a connection.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let stream = loop {
        if let Ok(s) = UnixStream::connect(sock) {
            break s;
        }
        if let Some(status) = child.try_wait().unwrap() {
            let mut err = String::new();
            child
                .stderr
                .take()
                .unwrap()
                .read_to_string(&mut err)
                .unwrap();
            panic!("mcp --unix-socket exited early ({status}): {err}");
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for MCP UDS socket {}",
            sock.display()
        );
        std::thread::sleep(std::time::Duration::from_millis(15));
    };

    let sock_mode = std::fs::symlink_metadata(sock)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(sock_mode, 0o600);

    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    (child, stream)
}

#[cfg(unix)]
fn check_live_tools(send_crlf: &mut impl FnMut(&Value) -> Value, key: &[u8; 32], euid: u32) {
    use deep_diff_forge_core::mcp_security::{
        MCP_VAULT_CEILING, VaultCapabilityToken, gyroid_gate_policy_digest,
    };
    use deep_diff_forge_core::sha256;

    let mint_meta_digest = |uid: u32, nonce: u64, scope: &str, digest: &[u8; 32]| -> Value {
        let tok = VaultCapabilityToken::mint(key, uid, nonce, scope, digest).unwrap();
        let mut m = meta();
        m["io.deep-diff-forge/vaultAttestation"] = json!({"nonce": nonce, "mac": tok.mac_hex()});
        m
    };
    let mint_meta = |uid: u32, nonce: u64, scope: &str, payload: &[u8]| -> Value {
        mint_meta_digest(uid, nonce, scope, &sha256(payload))
    };

    // 1. Unattested tools/list -> 9 baseline tools (progressive cloaking).
    let list9 = send_crlf(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/list",
        "params": {"_meta": meta()}
    }));
    assert_eq!(list9["result"]["tools"].as_array().unwrap().len(), 9);

    // 2. Attested tools/list -> 11 tools.
    let list11 = send_crlf(&json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list",
        "params": {"_meta": mint_meta(euid, 1, "tools/list", b"tools/list")}
    }));
    assert_eq!(list11["result"]["tools"].as_array().unwrap().len(), 11);

    // 3. gyroid_gate_patch erases extreme advisory hints and populates BoundedNogoodSet.
    let unsafe_patch = "--- a/src/u.rs\n+++ b/src/u.rs\n@@ -1 +1 @@\n-fn x() {}\n+fn x() { unsafe { core::ptr::null::<u8>().read() }; }\n";
    let default_policy =
        gyroid_gate_policy_digest(&sha256(unsafe_patch.as_bytes()), false, false, 0b11).unwrap();
    let gate1 = send_crlf(&json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "_meta": mint_meta_digest(euid, 2, "gyroid_gate_patch", &default_policy),
            "name": "gyroid_gate_patch",
            "arguments": {
                "patch": unsafe_patch,
                "advisory": {"jev_rank": 1_000_000_000.0, "agent_votes": u64::MAX}
            }
        }
    }));
    assert_eq!(gate1["result"]["structuredContent"]["verdict"], "deny");
    assert_eq!(
        gate1["result"]["structuredContent"]["advisory_erased"],
        true
    );
    assert_eq!(gate1["result"]["structuredContent"]["nogood_hit"], false);

    let gate2 = send_crlf(&json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": {
            "_meta": mint_meta_digest(euid, 3, "gyroid_gate_patch", &default_policy),
            "name": "gyroid_gate_patch",
            "arguments": {"patch": unsafe_patch}
        }
    }));
    assert_eq!(gate2["result"]["structuredContent"]["verdict"], "deny");
    assert_eq!(gate2["result"]["structuredContent"]["nogood_hit"], true);

    // 4. security_posture_report reports live UDS + SO_PEERCRED + vault ceiling + nogood count.
    let posture = send_crlf(&json!({
        "jsonrpc": "2.0",
        "id": 5,
        "method": "tools/call",
        "params": {
            "_meta": mint_meta(euid, 4, "security_posture_report", b"security_posture_report"),
            "name": "security_posture_report",
            "arguments": {}
        }
    }));
    let p = &posture["result"]["structuredContent"];
    assert_eq!(p["transport"], "unix_domain_socket");
    assert_eq!(p["peer_uid_bound"], true);
    assert_eq!(p["vault_active"], true);
    assert_eq!(p["capability_ceiling"], MCP_VAULT_CEILING);
    assert_eq!(p["effect_ceiling"], "proc");
    assert_eq!(p["allowed_repo_count"], 1);
    assert_eq!(p["nogood_cache"]["entries"], 1);

    check_locked_session(send_crlf, mint_meta, euid);
}

#[cfg(unix)]
fn check_locked_session(
    send_crlf: &mut impl FnMut(&Value) -> Value,
    mint_meta: impl Fn(u32, u64, &str, &[u8]) -> Value,
    euid: u32,
) {
    use deep_diff_forge_core::mcp_security::{MCP_CAPABILITY_LOCKED, OPAQUE_MCP_REFUSAL_MSG};

    // 5. Three invalid probes (replay nonce 4, wrong SO_PEERCRED UID, unattested vault tool) lock session (-32043).
    let strike1 = send_crlf(&json!({
        "jsonrpc": "2.0",
        "id": 6,
        "method": "tools/call",
        "params": {
            "_meta": mint_meta(euid, 4, "security_posture_report", b"security_posture_report"),
            "name": "security_posture_report",
            "arguments": {}
        }
    }));
    assert_eq!(strike1["error"]["code"], MCP_CAPABILITY_LOCKED);
    assert_eq!(strike1["error"]["message"], OPAQUE_MCP_REFUSAL_MSG);

    let strike2 = send_crlf(&json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "tools/list",
        "params": {"_meta": mint_meta(euid.wrapping_add(1), 99, "tools/list", b"tools/list")}
    }));
    assert_eq!(strike2["error"]["code"], MCP_CAPABILITY_LOCKED);

    let strike3 = send_crlf(&json!({
        "jsonrpc": "2.0",
        "id": 8,
        "method": "tools/call",
        "params": {
            "_meta": meta(),
            "name": "security_posture_report",
            "arguments": {}
        }
    }));
    assert_eq!(strike3["error"]["code"], MCP_CAPABILITY_LOCKED);

    // Locked session refuses even baseline ping with -32043.
    let locked_ping = send_crlf(&json!({
        "jsonrpc": "2.0",
        "id": 9,
        "method": "ping",
        "params": {"_meta": meta()}
    }));
    assert_eq!(locked_ping["error"]["code"], MCP_CAPABILITY_LOCKED);
}
