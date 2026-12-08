//! Lane DEPS-3 (0.11.2): RUSTSEC-2026-0649 and RUSTSEC-2026-0650, both against `serde_json` before
//! 1.0.157. Both turn on the key `$serde_json::private::RawValue`, which `serde_json` reads as a raw
//! value only when its `raw_value` feature is compiled in: 0650's payload nests that key so that a
//! `Value` parse parses each raw value again below the depth limit, and 0649 is about the
//! `RawValue` type that only that feature has. The product builds `serde_json` without it (measured
//! with `cargo tree -e features -i serde_json` in lane DEPS-3), so the payload is an ordinary object
//! with one string member. These tests hold that: the advisory's own payload, built here at run
//! time, is answered at the daemon's line door on a thread of the socket server's stack size, and at
//! the `rpc`, `mcp` and hook doors of the binary; never a crash.
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives real processes and the environment"
)]

use deep_diff_forge_testkit::Scratch;
use serde_json::Value;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

/// The key the two advisories turn on.
const TOKEN: &str = "$serde_json::private::RawValue";

/// RUSTSEC-2026-0650's payload, as the advisory writes it: `layers` raw-value objects, each holding
/// 120 brackets around the next, escaped as a JSON string.
fn payload(layers: usize) -> String {
    let mut nested = "1".to_owned();
    for _ in 0..layers {
        let text = format!("{}{nested}{}", "[".repeat(120), "]".repeat(120))
            .replace('\\', "\\u005c")
            .replace('"', "\\u0022");
        nested = format!(r#"{{"{TOKEN}":"{text}"}}"#);
    }
    nested
}

/// The build the doors share: the key is an ordinary member. With `raw_value` the object is read
/// as the raw value it names (here the array `[1]`), and the advisories apply.
#[test]
fn serde_json_reads_the_raw_value_key_as_an_ordinary_member() {
    let value: Value = serde_json::from_str(&format!(r#"{{"{TOKEN}":"[1]"}}"#)).unwrap();
    assert_eq!(
        value.get(TOKEN).and_then(Value::as_str),
        Some("[1]"),
        "serde_json is built with raw_value: the key {TOKEN} is read as a raw value \
         (RUSTSEC-2026-0649 and RUSTSEC-2026-0650 apply): {value}"
    );
}

/// The daemon's line door (the socket server and `rpc` answer each line with `process_line`), on a
/// thread with the standard library's default stack of 2 MiB, as the socket server's connection
/// threads have: the payload alone, and as a request's parameters.
#[test]
fn the_payload_is_answered_at_the_daemon_line_door_on_a_two_mib_thread() {
    let lines = [
        payload(400),
        format!(
            r#"{{"id":1,"method":"daemon.health","params":{}}}"#,
            payload(400)
        ),
    ];
    let answers = std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let engine = deep_diff_forge_daemon::Engine::new();
            lines
                .iter()
                .map(|line| deep_diff_forge_daemon::process_line(line, &engine))
                .collect::<Vec<_>>()
        })
        .unwrap()
        .join()
        .unwrap();
    let error = |answer: &str| -> (Option<i64>, String) {
        let value: Value = serde_json::from_str(answer).unwrap();
        (
            value["error"]["code"].as_i64(),
            value["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        )
    };
    let (code, message) = error(&answers[0]);
    assert_eq!(code, Some(-32600), "the payload alone: {}", answers[0]);
    assert!(message.contains("method"), "the payload alone: {message}");
    let (code, message) = error(&answers[1]);
    assert_eq!(code, Some(-32602), "the payload as params: {}", answers[1]);
    assert!(message.contains(TOKEN), "the payload as params: {message}");
}

/// Run the binary with `args`, `input` on its standard input, and a home of its own.
fn run(home: &Path, args: &[&str], input: String) -> (Option<i32>, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args(args)
        .current_dir(home)
        .env("HOME", home)
        .env_remove("XDG_STATE_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_DATA_HOME")
        .env_remove("XDG_CACHE_HOME")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Written from a thread: the input is larger than a pipe's buffer, and the answers are read
    // while it is written.
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || {
        // A door may stop reading early; what it answered is what is checked.
        let _ = stdin.write_all(input.as_bytes());
    });
    let out = child.wait_with_output().unwrap();
    writer.join().unwrap();
    assert!(
        out.status.code().is_some(),
        "deep-diff-forge {args:?} ended by a signal ({:?}): {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.code(), String::from_utf8(out.stdout).unwrap())
}

fn lines(stdout: &str) -> Vec<Value> {
    stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}")))
        .collect()
}

/// The binary's standard-input doors: `rpc`, `mcp` (the payload alone and as a tool's arguments)
/// and a hook's input from its client.
#[test]
fn the_payload_is_answered_at_the_rpc_mcp_and_hook_doors() {
    let scratch = Scratch::new("serde-json-advisories");
    let home = scratch.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let p = payload(400);

    let (code, out) = run(
        &home,
        &["rpc"],
        format!(
            "{p}\n{{\"id\":1,\"method\":\"daemon.health\",\"params\":{p}}}\n{{\"id\":2,\"method\":\"daemon.health\"}}\n"
        ),
    );
    let out = lines(&out);
    assert_eq!(code, Some(0), "rpc: {out:?}");
    assert_eq!(out.len(), 3, "rpc answers every line: {out:?}");
    assert_eq!(out[0]["error"]["code"], -32600, "rpc, the payload alone");
    assert_eq!(
        out[1]["error"]["code"], -32602,
        "rpc, the payload as params"
    );
    assert_eq!(out[2]["result"]["status"], "ok", "rpc, the next request");

    let (code, out) = run(
        &home,
        &["mcp"],
        format!(
            "{}\n{}\n{p}\n{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{{\"name\":\"explain_exit_code\",\"arguments\":{p}}}}}\n{}\n",
            r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2026-07-28","capabilities":{},"clientInfo":{"name":"deps3","version":"0"}}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
        ),
    );
    let out = lines(&out);
    assert_eq!(code, Some(0), "mcp: {out:?}");
    let ids: Vec<&Value> = out.iter().map(|m| &m["id"]).collect();
    assert_eq!(ids, [0, 1, 2], "mcp answers each request: {out:?}");
    assert_eq!(
        out[1]["result"]["isError"], true,
        "mcp, the payload as arguments"
    );
    assert!(
        out[1]["result"]["content"][0]["text"]
            .as_str()
            .is_some_and(|text| text.contains(TOKEN)),
        "mcp names the unknown argument: {}",
        out[1]
    );

    let (code, out) = run(
        &home,
        &["agent", "hook", "post-tool", "--client", "claude"],
        p,
    );
    assert_eq!(code, Some(0), "hook: {out}");
    let said: Value = serde_json::from_str(out.trim()).unwrap();
    assert!(
        said["systemMessage"]
            .as_str()
            .is_some_and(|m| m.contains("Nothing was judged")),
        "the hook says it did not run: {said}"
    );
}
