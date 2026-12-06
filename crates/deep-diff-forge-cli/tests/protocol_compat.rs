//! F7.d1: engine protocol 2 as release 0.10.0 published it. `fixtures/protocol/v2-transcript.jsonl`
//! holds every request of `fixtures/protocol/v2-requests.txt` and the line one `rpc` process of the
//! published v0.10.0 binary answered (its SHA-256 in the first line;
//! `scripts/record_protocol_transcript.sh` recorded it). This tree's `rpc` answers the same
//! requests in one process, and each answer is held to the recorded one under the replay rule
//! (docs/reference/mcp-sdk-daemon.md): the shape (member names, types and order), the error
//! codes and the error messages exactly, and every value exactly after the named normalisations.
//!
//! Provenance: the head line names the binary by its SHA-256 ([`PUBLISHED`]), which is the
//! recorder's claim; the file's own SHA-256 is pinned ([`TRANSCRIPT_SHA256`]), so an edited row
//! fails here. `scripts/record_protocol_transcript.sh --check BINARY` records the requests twice
//! with that binary and fails unless the two recordings agree outside the run-dependent values; it
//! does not compare them with this file, so that the rows are the published binary's answers
//! remains the recorder's claim (the pin holds only that they have not changed since). What the
//! replay reaches (and so what
//! `docs/reference/mcp-sdk-daemon.md` may say it holds) is measured by
//! `the_reference_says_what_the_replay_reaches`.
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives real processes, the environment and wall-clock time"
)]

use serde_json::Value;
use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{Command, Stdio};

const TRANSCRIPT: &str = include_str!("../../../fixtures/protocol/v2-transcript.jsonl");
const PUBLISHED: &str = "121503a8d292da951c31e33e8b59bf33b54dd316e3d6ec3055e5c4bfac18e9ff";
/// The SHA-256 of `fixtures/protocol/v2-transcript.jsonl` as recorded (register KI-272: the head
/// line's `binary_sha256` alone let an edited response row pass).
const TRANSCRIPT_SHA256: &str = "2da00c0027dfe4d37d75256f73522e009eeb47fd30274bea6f577fe2d73a4fcb";

/// Methods whose result's top-level `version` is the engine's version (the rule names them;
/// `daemon.metrics` by ruling R-F1).
const VERSIONED_RESULTS: &[&str] = &[
    "engine.initialize",
    "daemon.health",
    "daemon.status",
    "daemon.metrics",
];

/// Values of the run, not of the engine (rulings R-F2/F3), each by its exact path in a method's
/// `result` (`*` is the name of a method in `daemon.metrics`' `methods`). Two recordings of the
/// same published binary differ in these and nothing else
/// (`scripts/record_protocol_transcript.sh --check`). Each becomes a placeholder of its type,
/// an array keeping its length, so the shape is still compared; every other member of these
/// results, the counters included, is compared exactly.
const RUN_DEPENDENT: &[(&str, &[&str])] = &[
    ("daemon.health", &["pid"]),
    ("daemon.status", &["uptime_secs"]),
    ("daemon.metrics", &["admission", "wait_us"]),
    ("daemon.metrics", &["methods", "*", "latency_us", "buckets"]),
    (
        "daemon.metrics",
        &["methods", "*", "latency_us", "p50_at_most"],
    ),
    (
        "daemon.metrics",
        &["methods", "*", "latency_us", "p95_at_most"],
    ),
    (
        "daemon.metrics",
        &["methods", "*", "latency_us", "p99_at_most"],
    ),
];

/// Values of the build, not of the protocol, each by its exact path in a method's `result`: the
/// session-memory estimates, `files.capacity() * size_of::<ReviewFile>()` plus the heap the
/// model holds, so they move whenever a type of the review model grows or shrinks (0.11.0's
/// `PatchTwin::stray_text`, S3.27.h, moved them by 24 bytes a file). One binary gives one value,
/// so `scripts/record_protocol_transcript.sh --check` (two recordings of the published binary)
/// cannot show them; they are named here instead. Where the recorded answer has one, the answer
/// must have it too, a number, greater than zero where the recorded one is; then it becomes its
/// placeholder.
const BUILD_DEPENDENT: &[(&str, &[&str])] = &[
    ("daemon.health", &["retained_bytes"]),
    ("daemon.metrics", &["engine", "peak_retained_bytes"]),
];

/// The member of `value` at `path`, when it has one.
fn member<'a>(value: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(value, |at, name| at.get(*name))
}

/// [`BUILD_DEPENDENT`]'s checks of one answer against the recorded one: what does not hold.
fn build_dependent(method: &str, recorded: &Value, answer: &Value) -> Vec<String> {
    let mut wrong = Vec::new();
    for (_, path) in BUILD_DEPENDENT.iter().filter(|(m, _)| *m == method) {
        // an answer that is an error (a refused request) has no result to hold
        let Some(was) = recorded.get("result").and_then(|r| member(r, path)) else {
            continue;
        };
        let Some(now) = answer.get("result").and_then(|r| member(r, path)) else {
            wrong.push(format!(".result.{}: missing", path.join(".")));
            continue;
        };
        let positive = |v: &Value| v.as_u64().is_some_and(|n| n > 0);
        if !now.is_number() || (positive(was) && !positive(now)) {
            wrong.push(format!(".result.{}: {was} -> {now}", path.join(".")));
        }
    }
    wrong
}

/// The placeholder of a run-dependent value: 0 for a number, each item's for an array.
fn placeholder(value: &mut Value) {
    match value {
        Value::Number(_) => *value = Value::from(0),
        Value::Array(items) => items.iter_mut().for_each(placeholder),
        _ => {}
    }
}

fn at_path(value: &mut Value, path: &[&str]) {
    match path {
        [] => placeholder(value),
        ["*", rest @ ..] => {
            if let Some(members) = value.as_object_mut() {
                members.values_mut().for_each(|v| at_path(v, rest));
            }
        }
        [name, rest @ ..] => {
            if let Some(next) = value.get_mut(*name) {
                at_path(next, rest);
            }
        }
    }
}

struct Record {
    request: String,
    response: String,
}

fn transcript() -> Vec<Record> {
    assert_eq!(
        deep_diff_forge_core::sha256_hex(TRANSCRIPT.as_bytes()),
        TRANSCRIPT_SHA256,
        "the transcript is not the one recorded"
    );
    let mut lines = TRANSCRIPT.lines();
    let head: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    assert_eq!(head["binary_sha256"], PUBLISHED, "{head}");
    assert_eq!(head["binary"], "the published v0.10.0 binary");
    let records: Vec<Record> = lines
        .map(|line| {
            let record: Value = serde_json::from_str(line).unwrap();
            Record {
                request: record["request"].as_str().unwrap().to_owned(),
                response: record["response"].as_str().unwrap().to_owned(),
            }
        })
        .collect();
    assert_eq!(head["requests"], records.len());
    records
}

/// Every request line through one `rpc` process of this tree, its answer lines in order.
fn replay(records: &[Record]) -> Vec<String> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .arg("rpc")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let input: String = records.iter().fold(String::new(), |mut all, r| {
        all.push_str(&r.request);
        all.push('\n');
        all
    });
    let writer = std::thread::spawn(move || {
        // The last request ends the session; anything the process no longer reads is not ours.
        let _ = stdin.write_all(input.as_bytes());
    });
    let answers: Vec<String> = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .map(Result::unwrap)
        .collect();
    writer.join().unwrap();
    let _ = child.kill();
    let _ = child.wait();
    answers
}

/// The method a request line names, for the rule's per-method normalisations.
fn method(request: &str) -> String {
    serde_json::from_str::<Value>(request)
        .ok()
        .and_then(|r| r.get("method").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_default()
}

/// The normalisations the replay rule names: every `tool.version` (and the `version` of
/// [`VERSIONED_RESULTS`]) becomes a placeholder, every `tool.scorer_sha256` is dropped, in a
/// `canonical_json` text (a rank document's exact bytes) the same two members of its `tool` line,
/// and each [`RUN_DEPENDENT`] and [`BUILD_DEPENDENT`] value becomes its placeholder.
fn normalise(method: &str, answer: &mut Value) {
    let Some(result) = answer.get_mut("result") else {
        return;
    };
    if VERSIONED_RESULTS.contains(&method)
        && let Some(version) = result.get_mut("version")
    {
        *version = Value::from("<version>");
    }
    for (_, path) in RUN_DEPENDENT
        .iter()
        .chain(BUILD_DEPENDENT)
        .filter(|(m, _)| *m == method)
    {
        at_path(result, path);
    }
    normalise_tools(result);
}

fn normalise_tools(value: &mut Value) {
    match value {
        Value::Object(members) => {
            if let Some(Value::Object(tool)) = members.get_mut("tool") {
                if tool.contains_key("version") {
                    tool.insert("version".into(), Value::from("<version>"));
                }
                tool.remove("scorer_sha256");
            }
            if let Some(Value::String(text)) = members.get_mut("canonical_json") {
                *text = canonical_tool_line(text);
            }
            members.values_mut().for_each(normalise_tools);
        }
        Value::Array(items) => items.iter_mut().for_each(normalise_tools),
        _ => {}
    }
}

/// A canonical document's text with its `tool` line's version replaced and its scorer dropped;
/// every other byte is kept, so member order and spacing are still compared.
fn canonical_tool_line(text: &str) -> String {
    text.split_inclusive('\n')
        .map(|line| {
            let Some(rest) = line.strip_prefix("  \"tool\": ") else {
                return line.to_owned();
            };
            let mut line = format!("  \"tool\": {rest}");
            if let Some(at) = line.find("\"version\": \"") {
                let start = at + "\"version\": \"".len();
                if let Some(len) = line[start..].find('"') {
                    line.replace_range(start..start + len, "<version>");
                }
            }
            let scorer = ", \"scorer_sha256\": \"";
            if let Some(at) = line.find(scorer) {
                line.replace_range(at..=at + scorer.len() + 64, "");
            }
            line
        })
        .collect()
}

/// Every place two values differ, as `path: before -> after` (a member added or missing, a
/// changed type or value, an array of another length).
fn differences(path: &str, before: &Value, after: &Value, out: &mut Vec<String>) {
    match (before, after) {
        (Value::Object(b), Value::Object(a)) => {
            for (key, value) in b {
                match a.get(key) {
                    Some(other) => differences(&format!("{path}.{key}"), value, other, out),
                    None => out.push(format!("{path}.{key}: member gone (was {})", short(value))),
                }
            }
            for key in a.keys().filter(|k| !b.contains_key(*k)) {
                out.push(format!("{path}.{key}: member added ({})", short(&a[key])));
            }
        }
        (Value::Array(b), Value::Array(a)) if b.len() == a.len() => {
            for (i, (x, y)) in b.iter().zip(a).enumerate() {
                differences(&format!("{path}[{i}]"), x, y, out);
            }
        }
        (Value::String(b), Value::String(a)) if b.contains('\n') && b != a => {
            let line = b.lines().zip(a.lines()).position(|(x, y)| x != y);
            out.push(format!(
                "{path}: text differs at line {line:?}: {} -> {}",
                short(&Value::from(
                    line.and_then(|n| b.lines().nth(n)).unwrap_or("")
                )),
                short(&Value::from(
                    line.and_then(|n| a.lines().nth(n)).unwrap_or("")
                ))
            ));
        }
        _ if before != after => {
            out.push(format!("{path}: {} -> {}", short(before), short(after)));
        }
        _ => {}
    }
}

fn short(value: &Value) -> String {
    let text = value.to_string();
    match text.char_indices().nth(160) {
        Some((at, _)) => format!("{}...", &text[..at]),
        None => text,
    }
}

/// The replay rule (F7.d1). Each answer is one JSON value written as the daemon writes every
/// answer (serde's compact form, members sorted, then `json_line_safe`), so equal values mean
/// equal member order on the wire; a `canonical_json` text is compared byte for byte but for the
/// named members of its `tool` line. A difference names its request line and member.
#[test]
fn a_protocol_2_transcript_keeps_its_shapes() {
    let records = transcript();
    let answers = replay(&records);
    let (mut found, mut changed) = (Vec::new(), Vec::new());
    if answers.len() != records.len() {
        found.push(format!(
            "{} requests, {} answers",
            records.len(),
            answers.len()
        ));
    }
    for (n, (record, answer)) in records.iter().zip(&answers).enumerate() {
        let line = n + 2;
        let method = method(&record.request);
        let mut before: Value = serde_json::from_str(&record.response).unwrap();
        let mut after: Value = serde_json::from_str(answer).unwrap();
        for (who, raw, value) in [
            ("recorded", &record.response, &before),
            ("tree", answer, &after),
        ] {
            let written = deep_diff_forge_core::json_line_safe(&value.to_string()).into_owned();
            if &written != raw {
                found.push(format!(
                    "transcript line {line} ({method}): the {who} answer is not in the wire form"
                ));
            }
        }
        if let Some(change) = protocol_3(&record.request, &mut before, &after) {
            changed.push(format!("transcript line {line} ({method}): {change}"));
        }
        found.extend(
            build_dependent(&method, &before, &after)
                .into_iter()
                .map(|d| format!("transcript line {line} ({method}) {d}")),
        );
        normalise(&method, &mut before);
        normalise(&method, &mut after);
        let mut here = Vec::new();
        differences("", &before, &after, &mut here);
        found.extend(
            here.into_iter()
                .map(|d| format!("transcript line {line} ({method}) {d}")),
        );
    }
    assert!(
        found.is_empty(),
        "{} differences from the published protocol 2:\n{}",
        found.len(),
        found.join("\n")
    );
    // Every named change of protocol 3 was met, and no other.
    assert_eq!(changed.len(), PROTOCOL_3_CHANGES, "{}", changed.join("\n"));
}

/// How many transcript answers protocol 3 and the releases after it change, each named in
/// [`protocol_3`]: twelve of protocol 3, and the two view cursors of 0.11.2 (register KI-277).
const PROTOCOL_3_CHANGES: usize = 14;

/// The changes of protocol 3 to a recorded protocol-2 answer (F5a.2, the replay rule's named
/// members), applied to `recorded` so that the rest is compared exactly: the `protocol` that
/// `engine.initialize` (when the client names none), `engine.methods`, `daemon.health` and
/// `daemon.status` report; `diff.diagnostics` added to the lists; the four refusals of a
/// protocol the daemon does not speak, whose message states the newest it speaks; and the two
/// requests a protocol-2 daemon refused and this one serves (`protocol: 3` and the method
/// itself), checked by what they must hold. Since 0.11.2 (register KI-277), also the
/// `next_cursor` of a view page: a cursor binds the engine whose listing it pages, so its second
/// field is the selection key and the engine part (16 hex digits each, joined by `-`), while its
/// patch part and its positions are the recorded ones exactly. Returns the change it named.
fn protocol_3(request: &str, recorded: &mut Value, tree: &Value) -> Option<String> {
    let request: Value = serde_json::from_str(request).ok()?;
    let method = request.get("method")?.as_str()?;
    let asked = request
        .get("params")
        .and_then(|p| p.get("protocol"))
        .cloned();
    let entry = |m: &deep_diff_forge_daemon::MethodSpec| serde_json::json!({"name": m.name, "params": m.params, "result": m.result, "since": m.since});
    let added = deep_diff_forge_daemon::METHODS
        .iter()
        .find(|m| m.name == "diff.diagnostics")?;
    let refused = recorded.get("error").is_some();
    match (method, asked, refused) {
        ("engine.initialize", None, false) => {
            recorded["result"]["protocol"] = 3.into();
            recorded["result"]["methods"]
                .as_array_mut()?
                .push(added.name.into());
            Some("protocol 3; methods lists diff.diagnostics".into())
        }
        ("engine.methods", _, false) => {
            recorded["result"]["protocol"] = 3.into();
            recorded["result"]["methods"]
                .as_array_mut()?
                .push(entry(added));
            Some("protocol 3; one methods entry, diff.diagnostics since 3".into())
        }
        ("daemon.health" | "daemon.status", _, false) => {
            recorded["result"]["protocol"] = 3.into();
            Some("protocol 3".into())
        }
        ("engine.initialize", Some(asked), true) if asked == 3 => {
            let served = &tree["result"];
            assert_eq!(served["protocol"], 3, "{tree}");
            assert!(
                served["methods"].as_array()?.contains(&added.name.into()),
                "{tree}"
            );
            *recorded = tree.clone();
            Some("protocol 3 is served (error 2 before), listing diff.diagnostics".into())
        }
        ("engine.initialize", Some(_), true) => {
            let message = recorded["error"]["message"].as_str()?;
            let now = message.strip_suffix("this daemon speaks 0 to 2")?;
            recorded["error"]["message"] = format!("{now}this daemon speaks 0 to 3").into();
            Some("the refusal names the newest protocol, 3".into())
        }
        ("review.outline" | "review.hunks", _, false)
            if recorded["result"]["next_cursor"].is_string() =>
        {
            let was = recorded["result"]["next_cursor"].as_str()?.to_owned();
            let now = tree["result"]["next_cursor"].as_str().unwrap_or_default();
            let (old, new): (Vec<&str>, Vec<&str>) =
                (was.split('.').collect(), now.split('.').collect());
            let hex = |s: &str| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit());
            let bound = new.get(1).and_then(|field| field.split_once('-'));
            assert!(
                old.len() == 4
                    && new.len() == 4
                    && (old[0], old[2], old[3]) == (new[0], new[2], new[3])
                    && bound.is_some_and(|(selection, engine)| hex(selection) && hex(engine)),
                "a view cursor keeps its patch part and its positions: {was} -> {now}"
            );
            recorded["result"]["next_cursor"] = now.into();
            Some(
                "the view cursor binds the engine (KI-277): its patch part and positions kept"
                    .into(),
            )
        }
        ("diff.diagnostics", _, true) => {
            assert_eq!(
                tree["result"]["schema"], "deep-diff-forge.diagnostics.v0",
                "{tree}"
            );
            *recorded = tree.clone();
            Some("diff.diagnostics is served (-32601 before)".into())
        }
        _ => None,
    }
}

/// F5a.2: the two requests a protocol-2 daemon refused, which this tree's `rpc` serves. The first
/// two assertions check the fixture: the transcript's recorded answers of the published 0.10.0
/// (`engine.initialize` with `protocol: 3` is error 2 naming the versions it speaks,
/// `diff.diagnostics` is -32601), the answers both SDKs' old-daemon tests serve from it
/// (`client.rs` `an_old_daemon_is_named_never_worked_around`, Python
/// `test_an_old_daemon_raises_protocol_too_old`), which turn them into `ProtocolTooOld`. This test
/// runs no client (register KI-272): it holds that this tree's `rpc` serves both requests.
#[test]
fn this_tree_serves_the_two_requests_a_protocol_2_daemon_refused() {
    let records = transcript();
    let old = |method: &str, protocol: Option<u64>| -> (&Record, Value) {
        let record = records
            .iter()
            .find(|r| {
                let request: Value = serde_json::from_str(&r.request).unwrap_or_default();
                request["method"] == method
                    && protocol.is_none_or(|p| request["params"]["protocol"] == p)
            })
            .unwrap();
        (record, serde_json::from_str(&record.response).unwrap())
    };
    let (init, refused) = old("engine.initialize", Some(3));
    assert_eq!(
        refused["error"],
        serde_json::json!({"code": 2, "message": "protocol 3 is not supported; this daemon speaks 0 to 2"})
    );
    let (call, missing) = old("diff.diagnostics", None);
    assert_eq!(
        missing["error"],
        serde_json::json!({"code": -32601, "message": "method not found: diff.diagnostics"})
    );
    let shutdown = records.last().unwrap();
    let new: Vec<Value> = replay(&[
        Record {
            request: init.request.clone(),
            response: String::new(),
        },
        Record {
            request: call.request.clone(),
            response: String::new(),
        },
        Record {
            request: shutdown.request.clone(),
            response: String::new(),
        },
    ])
    .iter()
    .map(|a| serde_json::from_str(a).unwrap())
    .collect();
    assert_eq!(new[0]["result"]["protocol"], 3, "{}", new[0]);
    assert_eq!(
        new[1]["result"]["schema"], "deep-diff-forge.diagnostics.v0",
        "{}",
        new[1]
    );
}

/// Register KI-271: the replay holds every protocol-2 method's params, results, codes and messages
/// only where its requests reach, and the reference says where that is. Measured here from the
/// transcript: the methods with a result row (`review.change` has none: its rows are its missing
/// `repo` and its refusal without `--allow-repo`, both required), the error codes answered, and the
/// longest request and answer; the sentence of `docs/reference/mcp-sdk-daemon.md` that names them must be the
/// one these figures give.
#[test]
fn the_reference_says_what_the_replay_reaches() {
    let records = transcript();
    let (mut codes, mut change, mut longest) = (std::collections::BTreeSet::new(), Vec::new(), 0);
    let mut longest_answer = 0;
    let mut answered = std::collections::BTreeSet::new();
    for record in &records {
        longest = longest.max(record.request.len());
        longest_answer = longest_answer.max(record.response.len());
        let answer: Value = serde_json::from_str(&record.response).unwrap();
        if let Some(code) = answer["error"]["code"].as_i64() {
            codes.insert(code);
        }
        if answer.get("result").is_some() {
            answered.insert(method(&record.request));
        }
        if method(&record.request) == "review.change" {
            change.push(answer["error"]["message"].as_str().map(str::to_owned));
        }
    }
    // Both refusals are reached, and nothing else of `review.change` (review round 1: an `all`
    // did not require both).
    let change: std::collections::BTreeSet<Option<String>> = change.into_iter().collect();
    assert_eq!(
        change,
        [
            "missing string param 'repo'",
            "this server reads no repositories; start it with --allow-repo <path>"
        ]
        .into_iter()
        .map(|m| Some(m.to_owned()))
        .collect(),
        "the review.change rows"
    );
    let protocol_2: std::collections::BTreeSet<String> = deep_diff_forge_daemon::METHODS
        .iter()
        .filter(|m| m.since <= 2 && m.name != "review.change")
        .map(|m| m.name.to_owned())
        .collect();
    assert_eq!(answered, protocol_2, "the methods with a result row");
    for unreached in [3, 6, 8, -32000] {
        assert!(
            !codes.contains(&unreached),
            "error {unreached} is reached now"
        );
    }
    let codes: Vec<String> = codes.iter().map(i64::to_string).collect();
    // The line cap is 80 MiB: an answer of a few KiB is not near it.
    assert!(longest_answer < 1 << 20, "{longest_answer}");
    let thousands = |n: usize| {
        let digits = n.to_string();
        let mut out = String::new();
        for (i, c) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i).is_multiple_of(3) {
                out.push(',');
            }
            out.push(c);
        }
        out
    };
    let sentence = format!(
        "the replay reaches the {} requests a published 0.10.0 binary answered: the results of every protocol-2 method but `review.change`; errors {}; no request longer than {} bytes; and no answer longer than {} bytes. The replay checks the missing repo parameter and the refusal without --allow-repo. It reaches no successful review.change result or validation of its other parameters. It does not reach errors 3, 6, 8 or -32000, or a request or answer near the line cap.",
        records.len(),
        codes.join(", "),
        thousands(longest),
        thousands(longest_answer)
    );
    let reference = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/reference/mcp-sdk-daemon.md"
    ))
    .unwrap();
    let reference = reference.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        reference.contains(&sentence),
        "docs/reference/mcp-sdk-daemon.md does not say what the replay reaches: {sentence}"
    );
}

/// KI-277 against a real old engine: the transcript's view pages carry cursors the published
/// 0.10.0 minted (`c3f7427a57931d6f.31867882.1.0`, `c3f7427a57931d6f.5ef5ef03.0.4`). Given the
/// same request with that cursor, this tree refuses each as another engine's and continues
/// neither: 0.11.1 continued from such a cursor and, where its order differed from 0.10.0's,
/// listed one file twice and another never.
#[test]
fn the_published_0_10_0_view_cursors_are_refused_as_another_engines() {
    let records = transcript();
    let mut asked = Vec::new();
    for record in &records {
        // (the transcript holds requests that are not JSON, on purpose)
        let Ok(mut request) = serde_json::from_str::<Value>(&record.request) else {
            continue;
        };
        let answer: Value = serde_json::from_str(&record.response).unwrap();
        let (Some(method), Some(cursor)) = (
            request["method"].as_str(),
            answer["result"]["next_cursor"].as_str(),
        ) else {
            continue;
        };
        assert!(method.starts_with("review."), "{method}");
        request["params"]["cursor"] = cursor.into();
        request["id"] = Value::from(10_000 + asked.len());
        asked.push(Record {
            request: request.to_string(),
            response: String::new(),
        });
    }
    let cursors = asked.len();
    assert_eq!(cursors, 2, "the transcript's minted view cursors");
    asked.push(Record {
        request: records.last().unwrap().request.clone(),
        response: String::new(),
    });
    let answers = replay(&asked);
    for answer in &answers[..cursors] {
        let answer: Value = serde_json::from_str(answer).unwrap();
        assert_eq!(
            answer["error"],
            serde_json::json!({"code": -32602, "message": "invalid cursor: it belongs to another engine (a cursor of release 0.11.1 or earlier); ask for the first page again, without a cursor"}),
            "{answer}"
        );
    }
}

/// Round 2 (VIEWS-A-M3): the two cursors this tree mints for the transcript's paged requests (ids
/// 113 and 120) continue their listings: following each from its page to the last gives every
/// hunk (outline) or line (hunks) of the one-page listing, once and in order.
#[test]
fn the_tree_continues_the_two_cursors_it_mints_for_the_transcript() {
    let records = transcript();
    let shutdown = records.last().unwrap().request.clone();
    let ask = |request: &Value| -> Value {
        let answers = replay(&[
            Record {
                request: request.to_string(),
                response: String::new(),
            },
            Record {
                request: shutdown.clone(),
                response: String::new(),
            },
        ]);
        serde_json::from_str(&answers[0]).unwrap()
    };
    let units = |method: &str, page: &Value| -> Vec<Value> {
        let result = &page["result"];
        if method == "review.outline" {
            result["files"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|f| {
                    f["hunks"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|h| h["address"].clone())
                })
                .collect()
        } else {
            result["hunks"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|h| {
                    h["lines"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|l| serde_json::json!([h["address"], l]))
                        .collect::<Vec<_>>()
                })
                .collect()
        }
    };
    let mut continued = 0;
    for record in &records {
        let Ok(request) = serde_json::from_str::<Value>(&record.request) else {
            continue;
        };
        let recorded: Value = serde_json::from_str(&record.response).unwrap();
        if recorded["result"]["next_cursor"].as_str().is_none() {
            continue;
        }
        let method = request["method"].as_str().unwrap().to_owned();
        let mut whole = request.clone();
        whole["params"].as_object_mut().unwrap().remove("max_bytes");
        let expected = units(&method, &ask(&whole));
        let mut page = ask(&request);
        let mut seen = units(&method, &page);
        let mut pages = 1;
        while let Some(cursor) = page["result"]["next_cursor"].as_str() {
            let mut next = request.clone();
            next["params"]["cursor"] = cursor.into();
            page = ask(&next);
            assert!(page["result"].is_object(), "{method}: {page}");
            seen.extend(units(&method, &page));
            pages += 1;
            assert!(pages < 100, "{method}: the pages did not end");
        }
        assert!(pages > 1, "{method}: one page");
        assert_eq!(seen, expected, "{method}");
        continued += 1;
    }
    assert_eq!(continued, 2);
}
