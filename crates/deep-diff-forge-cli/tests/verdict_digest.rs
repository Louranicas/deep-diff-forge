//! A stop record's verdict digest is evidence of a verdict deep-diff-forge accepted, and says so
//! (register KI-434; Vesper, answers 0 and 1). Before, the ledger's `seals.verdict_sha256` was the
//! SHA-256 of the selected commit run’s collected stdout when it passed the UTF-8, duplicate-key
//! and JSON checks (`{}`, `[]`, a document sealed to other inputs, one whose claims name another
//! commit pair) before deep-diff-forge decided whether it was a verdict. Now a commit's record
//! carries the digest only of the exact collected output the base verdict validator accepted for
//! the run's exit, policy, patch and ranker and, in bound mode, whose claims name the commit pair;
//! `seals.verdict_sha256_status` says which: `accepted` (with the digest), `no_accepted_verdict`
//! (with null), `omitted_for_tree`. A `seals` object without a status is read in the legacy
//! format; its digest alone establishes no acceptance. A null `seals` value has no digest to
//! qualify. An unknown status, or one inconsistent with the unit or digest, causes `agent
//! verify-branch` to refuse the ledger. The stop's frontier continues to use the recorded outcome.
//!
//! The writer must satisfy this invariant from Vesper: "a ledger digest is emitted only from the
//! final accepted token corresponding to the same policy, patch, ranker, exit and, when bound,
//! commit pair recorded for that unit." `Case::invariant` checks the recorded status and digest
//! against captured runs in the cases that call it. Individual tests assert the expected decisions,
//! selected run and reader behaviour.
#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives real processes and the environment"
)]

use deep_diff_forge_core::sha256_hex;
use deep_diff_forge_testkit::Scratch;
use serde_json::{Value, json};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const ISOLATE: [(&str, &str); 2] = [
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
];

/// The stand-in judge. Its directory holds `mode` and `code`, and optionally `bound` (`match` or
/// `liar`: it takes bound mode, and claims the pair it was asked about or another head) and `admit`
/// (the name of the one ranker it admits: every other is refused with exit 4, after a whole
/// document sealed to that ranker is printed) and `refuse` (when it is given `--repo` it refuses
/// bound mode: it logs `BOUND-REFUSED` and exits 4, printing nothing). It writes a verdict document
/// of forge-warden's form for the patch, sealed to its inputs (a FAIL of the rule `no-secrets` for
/// code 7, a HOLD of it for 8, else a pass), then prints, by `mode`:
/// - `whole`: it; `ws`: it with harmless whitespace added (another digest, the same meaning);
/// - `partial`: its first 200 bytes; `empty`: `{}`; `array`: `[]`;
/// - `schema`: it naming an unknown schema; `missing`: it without its `summary`;
/// - `dupe`: it with its `verdict` key given twice; `rules`: it with a rule of a wrong shape;
/// - `wpolicy`, `wpatch`, `wranker`: it with that seal wrong;
/// - `mismatch`: a PASS document, whatever the exit;
/// - `signal`: it, and then the judge kills itself (no exit code).
///
/// What it printed for a stop's change is kept in `last.<n>` (`n` counts the runs on a change)
/// and logged with the ranker it was given to `judge.log` (`ASKED`), with whether it was given
/// `--repo` (`RUN <n> repo=<yes|no>`). A patch that is not a stop's
/// change (the probe a session's start asks about) is passed whole. The digest is the system's
/// `sha256sum`, or `shasum -a 256` where there is none.
const JUDGE: &str = r#"#!/bin/sh
here="$(dirname "$0")"
if [ "$1" = check ] && [ "$2" = --help ]; then
  [ -e "$here/bound" ] && echo "usage: check --repo R --base B --head H"
  exit 0
fi
policy=; patch=; ranker=; repo=; base=; head=
while [ $# -gt 0 ]; do case "$1" in --policy) policy="$2";; --patch) patch="$2";; --ranker) ranker="$2";; --repo) repo="$2";; --base) base="$2";; --head) head="$2";; esac; shift; done
if [ -n "$repo" ] && [ -e "$here/refuse" ]; then echo "BOUND-REFUSED" >> "$here/judge.log"; echo "bound mode refused" >&2; exit 4; fi
mode=$(cat "$here/mode"); code=$(cat "$here/code")
change=no
case "$patch" in */change.patch) change=yes ;; *) mode=whole; code=0 ;; esac
if [ "$change" = yes ] && [ -e "$here/admit" ] && [ "$(basename "$ranker")" != "$(cat "$here/admit")" ]; then
  mode=whole; code=4
fi
sum() { if command -v sha256sum >/dev/null 2>&1; then sha256sum < "$1"; else shasum -a 256 < "$1"; fi | cut -d' ' -f1; }
said_code=$code; [ "$code" = 4 ] && said_code=7; [ "$mode" = mismatch ] && said_code=0
case "$said_code" in
7) said=fail; name=policy_fail; action=change_input; sev=fail; counts='"passed":0,"waived":0,"held":0,"failed":1';;
8) said=hold; name=policy_hold; action=review_evidence; sev=hold; counts='"passed":0,"waived":0,"held":1,"failed":0';;
*) said=pass; name=pass; action=proceed; sev=fail; counts='"passed":1,"waived":0,"held":0,"failed":0';;
esac
p="$(sum "$policy")"; f="$(sum "$patch")"; r="$(sum "$ranker")"
z=0000000000000000000000000000000000000000000000000000000000000000
case "$mode" in wpolicy) p=$z;; wpatch) f=$z;; wranker) r=$z;; esac
seals="{\"policy_sha256\":\"$p\",\"rank_sha256\":\"$f\",\"patch_sha256\":\"$f\",\"patch_facts_sha256\":null,\"provenance\":\"produced\",\"ranked_by\":{\"version\":\"stand-in\",\"sha256\":\"$r\"},\"git\":{\"path\":\"/usr/bin/git\",\"version\":\"git version 2.56.0\",\"sha256\":\"$p\",\"admission\":\"approved\",\"allowlist_sha256\":\"$f\"}}"
v3='s/^$//'
if [ -n "$repo" ]; then
  [ "$(cat "$here/bound")" = liar ] && head=0000000000000000000000000000000000000000
  seals="${seals%\}},\"claims\":{\"base\":\"$base\",\"head\":\"$head\",\"merge_base\":\"$base\",\"verified\":true}}"
  v3='s/"forge-warden.verdict.v2"/"forge-warden.verdict.v3"/'
fi
doc="$here/doc.$$"
sed -e "$v3" -e "s/\"@VERDICT@\"/\"$said\"/g" -e "s/\"@CODE@\"/$said_code/" -e "s/\"@NAME@\"/\"$name\"/" -e "s/\"@SEV@\"/\"$sev\"/" \
    -e "s/\"@ACTION@\"/\"$action\"/" -e "s|\"@SEALS@\"|$seals|" -e "s/\"@COUNTS@\":0/$counts/" <<'VERDICT' > "$doc"
{"schema":"forge-warden.verdict.v2","tool":{"name":"forge-warden","version":"0.2.0"},"evaluated_on":"2026-11-14","seals":"@SEALS@","verdict":"@VERDICT@","exit":{"code":"@CODE@","name":"@NAME@","action":"@ACTION@"},"summary":{"files":1,"rules":1,"@COUNTS@":0},"rules":[{"id":"no-secrets","kind":"forbid_signal","severity":"@SEV@","outcome":"@VERDICT@","why":"A credential in the history is there for good.","violations":[{"signal":"secret_like","path":"key.rs","message":"m"}]}],"expired_waivers":[],"unused_waivers":[],"notes":[]}
VERDICT
case "$mode" in
ws) sed -e 's/^{/{  /' -e 's/,"verdict"/, "verdict"/' "$doc" > "$doc.c" && mv "$doc.c" "$doc" ;;
partial) head -c 200 "$doc" > "$doc.c" && mv "$doc.c" "$doc" ;;
empty) printf '{}' > "$doc" ;;
array) printf '[]' > "$doc" ;;
schema) sed 's/forge-warden.verdict.v2/forge-warden.verdict.v9/' "$doc" > "$doc.c" && mv "$doc.c" "$doc" ;;
missing) sed 's/"summary":{[^}]*},//' "$doc" > "$doc.c" && mv "$doc.c" "$doc" ;;
dupe) sed "s/^{/{\"verdict\":\"$said\",/" "$doc" > "$doc.c" && mv "$doc.c" "$doc" ;;
rules) sed 's/"rules":\[{.*}\],"expired_waivers"/"rules":[{"id":1}],"expired_waivers"/' "$doc" > "$doc.c" && mv "$doc.c" "$doc" ;;
esac
if [ "$change" = yes ]; then
  n=$(cat "$here/runs" 2>/dev/null || echo 0); n=$((n + 1)); echo "$n" > "$here/runs"
  cp "$doc" "$here/last.$n"
  echo "RUN $n repo=$([ -n "$repo" ] && echo yes || echo no)" >> "$here/judge.log"
  echo "ASKED $n $(basename "$ranker") exit $code" >> "$here/judge.log"
fi
cat "$doc"; rm -f "$doc"
[ "$mode" = signal ] && kill -KILL $$
exit "$code"
"#;

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(root)
        .envs(ISOLATE)
        .args([
            "-c",
            "user.name=ddf",
            "-c",
            "user.email=ddf@example.invalid",
            "-c",
            "init.defaultBranch=main",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// One case: a repository with a base commit, a home of its own and the stand-in judge in
/// `mode` with exit `code`.
struct Case {
    home: PathBuf,
    root: PathBuf,
    judge: PathBuf,
    dir: PathBuf,
    base: String,
    /// More arguments of every hook run (`--ranker-dir DIR`).
    more: Vec<String>,
}

impl Case {
    fn new(scratch: &Scratch, name: &str, mode: &str, code: &str) -> Self {
        let dir = scratch.join(name);
        let (home, root) = (dir.join("home"), dir.join("repo"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "--quiet"]);
        std::fs::write(root.join("a.rs"), "fn a() {}\n").unwrap();
        std::fs::write(root.join("warden.toml"), "# policy\n").unwrap();
        git(&root, &["add", "--all"]);
        git(&root, &["commit", "--quiet", "-m", "base"]);
        let base = git(&root, &["rev-parse", "HEAD"]).trim().to_owned();
        std::fs::write(dir.join("mode"), mode).unwrap();
        std::fs::write(dir.join("code"), code).unwrap();
        // written by a child process, so no open handle of this process can make it busy
        let judge = dir.join("judge");
        let mut writer = Command::new("sh")
            .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
            .arg(&judge)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        writer
            .stdin
            .take()
            .unwrap()
            .write_all(JUDGE.as_bytes())
            .unwrap();
        assert!(writer.wait().unwrap().success());
        Self {
            home,
            root,
            judge,
            dir,
            base,
            more: Vec::new(),
        }
    }

    /// The judge takes bound mode and claims the pair it was asked about (`match`) or another
    /// head (`liar`).
    fn bound(self, claims: &str) -> Self {
        std::fs::write(self.dir.join("bound"), claims).unwrap();
        self
    }

    /// The judge refuses bound mode (exit 4 when it is given `--repo`).
    fn refuse_bound(self) -> Self {
        std::fs::write(self.dir.join("refuse"), "").unwrap();
        self
    }

    /// Run `agent hook <event> --client claude --judge JUDGE` the way Claude Code does, in
    /// `session`: its exit code and its standard output.
    fn hook(&self, event: &str, name: &str, session: &str) -> (i32, String) {
        let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .envs(ISOLATE)
            .env("HOME", &self.home)
            .env_remove("XDG_STATE_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("CLAUDE_PROJECT_DIR")
            .args(["agent", "hook", event, "--client", "claude", "--judge"])
            .arg(&self.judge)
            .args(&self.more)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let input = json!({"hook_event_name": name, "session_id": session, "cwd": self.root,
                           "stop_hook_active": false});
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.to_string().as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        (
            out.status.code().unwrap(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )
    }

    /// Start session `s1`, commit `key.rs` (or leave it uncommitted, `committed` false), and
    /// stop: the stop's decision, and the commit's id (the base's for a tree).
    fn change_and_stop(&self, committed: bool) -> (Value, String) {
        assert_eq!(self.hook("session-start", "SessionStart", "s1").0, 0);
        std::fs::write(self.root.join("key.rs"), "const KEY: &str = \"SECRET\";\n").unwrap();
        if committed {
            git(&self.root, &["add", "--all"]);
            git(&self.root, &["commit", "--quiet", "-m", "key"]);
        }
        let id = git(&self.root, &["rev-parse", "HEAD"]).trim().to_owned();
        (self.stop("s1"), id)
    }

    fn stop(&self, session: &str) -> Value {
        let (code, stdout) = self.hook("stop", "Stop", session);
        assert_eq!(code, 0, "{stdout}");
        if stdout.trim().is_empty() {
            return json!({});
        }
        serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout:?}"))
    }

    /// A new session's start and stop: how many times the judge was asked about a change then.
    fn next_session(&self, session: &str) -> usize {
        let before = self.asked();
        assert_eq!(self.hook("session-start", "SessionStart", session).0, 0);
        let _ = self.stop(session);
        self.asked() - before
    }

    fn asked(&self) -> usize {
        self.log()
            .lines()
            .filter(|l| l.starts_with("ASKED "))
            .count()
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("judge.log")).unwrap_or_default()
    }

    /// The bytes the judge printed on its `n`th run on a change (counted from 1).
    fn printed(&self, n: usize) -> Vec<u8> {
        std::fs::read(self.dir.join(format!("last.{n}")))
            .unwrap_or_else(|e| panic!("no run {n} on a change: {e}: {}", self.log()))
    }

    fn ledger(&self) -> PathBuf {
        self.root.join(".git/deep-diff-forge/ledger.jsonl")
    }

    /// The stop records of units that are not the unit `stop`, in order.
    fn records(&self) -> Vec<Value> {
        let text = std::fs::read_to_string(self.ledger()).unwrap_or_default();
        text.lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|r| r["kind"] == "stop" && r["unit"] != "stop")
            .collect()
    }

    /// The first record of the commit `id`.
    fn record(&self, id: &str) -> Value {
        self.records()
            .into_iter()
            .find(|r| r["unit"] == format!("commit:{id}"))
            .unwrap_or_else(|| panic!("no record of commit {id}: {:?}", self.records()))
    }

    /// `agent verify-branch BASE..HEAD --json`: its exit code and document.
    fn verify(&self) -> (i32, Value) {
        let head = git(&self.root, &["rev-parse", "HEAD"]).trim().to_owned();
        let out = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .current_dir(&self.root)
            .envs(ISOLATE)
            .env("HOME", &self.home)
            .args([
                "agent",
                "verify-branch",
                &format!("{}..{head}", self.base),
                "--json",
            ])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        (
            out.status.code().unwrap(),
            serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout:?}")),
        )
    }

    /// Rewrite the ledger's stop records of units that are not `stop` with `change`.
    fn rewrite(&self, change: impl Fn(&mut Value)) {
        let text = std::fs::read_to_string(self.ledger()).unwrap();
        let mut out = String::new();
        for line in text.lines() {
            let mut record: Value = serde_json::from_str(line).unwrap();
            if record["kind"] == "stop" && record["unit"] != "stop" {
                change(&mut record);
            }
            out.push_str(&record.to_string());
            out.push('\n');
        }
        std::fs::write(self.ledger(), out).unwrap();
    }

    /// The invariant (Vesper, answer 1): "a ledger digest is emitted only from the final accepted
    /// token corresponding to the same policy, patch, ranker, exit and, when bound, commit pair
    /// recorded for that unit." For the sealed commit and tree records inspected here, check the
    /// status and verdict digest together. For each accepted digest, find a matching captured
    /// output and compare its policy, patch and ranker with the record and its stated exit with the
    /// logged exit. If claims are present, check their head and base against the commit and its
    /// parent. Return the accepted digests in record order.
    fn invariant(&self) -> Vec<String> {
        let runs = self.asked();
        let printed: Vec<(Vec<u8>, i32)> = (1..=runs)
            .map(|n| {
                let exit = self
                    .log()
                    .lines()
                    .filter(|l| l.starts_with("ASKED "))
                    .nth(n - 1)
                    .and_then(|l| l.rsplit(' ').next())
                    .and_then(|code| code.parse().ok())
                    .unwrap();
                (self.printed(n), exit)
            })
            .collect();
        let mut accepted = Vec::new();
        for record in self.records() {
            let seals = &record["seals"];
            if seals.is_null() {
                continue;
            }
            let unit = record["unit"].as_str().unwrap();
            let (digest, status) = (&seals["verdict_sha256"], &seals["verdict_sha256_status"]);
            if unit.starts_with("tree:") {
                assert_eq!(
                    (digest, status.as_str()),
                    (&Value::Null, Some("omitted_for_tree")),
                    "a tree's verdict digest was written: {record}"
                );
                continue;
            }
            if status == "no_accepted_verdict" {
                assert!(digest.is_null(), "{record}");
                continue;
            }
            assert_eq!(status, "accepted", "{record}");
            let digest = digest.as_str().unwrap();
            let (document, exit) = printed
                .iter()
                .find(|(bytes, _)| sha256_hex(bytes) == digest)
                .unwrap_or_else(|| {
                    panic!("an accepted digest is of no output the judge printed: {record}")
                });
            let document: Value = serde_json::from_slice(document).unwrap();
            let said = &document["seals"];
            assert_eq!(
                (
                    &said["policy_sha256"],
                    &said["patch_sha256"],
                    &said["ranked_by"]["sha256"],
                    &document["exit"]["code"],
                ),
                (
                    &seals["policy_sha256"],
                    &seals["patch_sha256"],
                    &seals["ranker_sha256"],
                    &json!(exit),
                ),
                "an accepted digest is of a document for other inputs or another exit: {record}"
            );
            if let Some(claims) = said.get("claims") {
                let id = unit.strip_prefix("commit:").unwrap();
                let parent = git(&self.root, &["rev-parse", &format!("{id}^")]);
                assert_eq!(
                    (claims["head"].as_str(), claims["base"].as_str()),
                    (Some(id), Some(parent.trim())),
                    "an accepted digest is of a verdict about another pair: {record}"
                );
            }
            accepted.push(digest.to_owned());
        }
        accepted
    }
}

/// What a stop said: its reason when it blocked, else its message, else nothing.
fn words(decision: &Value) -> &str {
    decision["reason"]
        .as_str()
        .or_else(|| decision["systemMessage"].as_str())
        .unwrap_or_default()
}

/// Vesper, answer 0, member 1: exit 7 with a whole FAIL, with output cut short and with `{}`.
/// Each blocks the stop; only the whole FAIL names its rule and records the exact digest of what
/// the judge printed as `accepted`; the other two record null and `no_accepted_verdict`.
#[test]
fn exit_7_records_an_accepted_digest_only_for_a_whole_fail() {
    let scratch = Scratch::new("verdict-digest-exit-7");
    for mode in ["whole", "partial", "empty"] {
        let case = Case::new(&scratch, mode, mode, "7");
        let (decision, id) = case.change_and_stop(true);
        assert_eq!(decision["decision"], "block", "{mode}: {decision}");
        let record = case.record(&id);
        assert_eq!(
            (record["outcome"].as_str(), record["class"].as_str()),
            (Some("fail"), Some("fail.new")),
            "{mode}: {record}"
        );
        let digest = &record["seals"]["verdict_sha256"];
        let status = &record["seals"]["verdict_sha256_status"];
        if mode == "whole" {
            assert!(words(&decision).contains("no-secrets"), "{decision}");
            assert_eq!(
                digest.as_str(),
                Some(sha256_hex(&case.printed(1)).as_str()),
                "the whole FAIL's record does not carry the exact digest of what the judge printed: {record}"
            );
            assert_eq!(status, "accepted", "{record}");
        } else {
            assert!(
                !words(&decision).contains("no-secrets"),
                "{mode}: {decision}"
            );
            assert!(
                digest.is_null(),
                "an unaccepted JSON value was given an accepted verdict digest: {mode}: {record}"
            );
            assert_eq!(status, "no_accepted_verdict", "{mode}: {record}");
        }
        case.invariant();
    }
}

/// Vesper, answer 0, member 2: whole pass, hold and fail documents at their exits record the
/// SHA-256 of the exact bytes printed, also with harmless whitespace added (another digest, the
/// same outcome).
#[test]
fn an_accepted_verdict_records_the_digest_of_the_exact_bytes_printed() {
    let scratch = Scratch::new("verdict-digest-accepted");
    for code in ["0", "8", "7"] {
        let mut seen = Vec::new();
        for mode in ["whole", "ws"] {
            let case = Case::new(&scratch, &format!("{mode}-{code}"), mode, code);
            let (_, id) = case.change_and_stop(true);
            let record = case.record(&id);
            let printed = sha256_hex(&case.printed(1));
            assert_eq!(
                (
                    &record["seals"]["verdict_sha256"],
                    &record["seals"]["verdict_sha256_status"]
                ),
                (&json!(printed), &json!("accepted")),
                "{mode} {code}: an accepted verdict's record is not the digest of the exact bytes: {record}"
            );
            assert_eq!(case.invariant(), std::slice::from_ref(&printed));
            seen.push((printed, record["outcome"].clone(), record["class"].clone()));
        }
        assert_ne!(
            seen[0].0, seen[1].0,
            "{code}: the whitespace changed no byte"
        );
        assert_eq!((&seen[0].1, &seen[0].2), (&seen[1].1, &seen[1].2), "{code}");
    }
}

/// Vesper, answer 0, member 3. Rejected documents, output rejected before parsing for a duplicate
/// key and a whole document followed by a fatal signal all leave the digest null. Exit 7 still
/// blocks without a named rule for these rejected documents. Rejected documents at exits 0 and 8
/// and the signal case are UNJUDGED.
#[test]
fn output_that_is_not_an_accepted_verdict_records_no_digest() {
    let scratch = Scratch::new("verdict-digest-unaccepted");
    let fail = ("fail", "fail.new");
    let not_a_verdict = ("unjudged", "chain.not_a_verdict");
    let cases: &[(&str, &str, (&str, &str))] = &[
        ("empty", "7", fail),
        ("array", "7", fail),
        ("schema", "7", fail),
        ("missing", "7", fail),
        ("dupe", "7", fail),
        ("wpolicy", "7", fail),
        ("wpatch", "7", fail),
        ("wranker", "7", fail),
        ("mismatch", "7", fail),
        ("rules", "7", fail),
        ("empty", "0", not_a_verdict),
        ("wpolicy", "0", not_a_verdict),
        ("empty", "8", not_a_verdict),
        ("mismatch", "8", not_a_verdict),
        ("signal", "7", ("unjudged", "time.judge_stopped")),
    ];
    for (mode, code, (outcome, class)) in cases {
        let case = Case::new(&scratch, &format!("{mode}-{code}"), mode, code);
        let (decision, id) = case.change_and_stop(true);
        let record = case.record(&id);
        assert!(
            record["seals"]["verdict_sha256"].is_null(),
            "an unaccepted JSON value was given an accepted verdict digest: {mode} {code}: {record}"
        );
        assert_eq!(
            record["seals"]["verdict_sha256_status"], "no_accepted_verdict",
            "{mode} {code}: {record}"
        );
        assert_eq!(
            (record["outcome"].as_str(), record["class"].as_str()),
            (Some(*outcome), Some(*class)),
            "{mode} {code}: {record}"
        );
        assert_eq!(
            decision["decision"] == "block",
            *outcome == "fail",
            "{mode} {code}: {decision}"
        );
        assert_eq!(case.invariant(), Vec::<String>::new());
    }
}

/// Vesper, answer 0, member 4: a ranker the judge refuses (exit 4, after it printed a whole
/// document sealed to that ranker) and then one it admits: the record carries only the admitted
/// run's accepted digest, or null when that run gave no accepted verdict; no earlier
/// candidate's digest is carried forward.
#[test]
fn the_record_carries_only_the_selected_runs_accepted_digest() {
    let scratch = Scratch::new("verdict-digest-selected");
    for (mode, accepted) in [("whole", true), ("empty", false)] {
        let mut case = Case::new(&scratch, &format!("selected-{mode}"), mode, "7");
        let rankers = case.dir.join("rankers");
        std::fs::create_dir(&rankers).unwrap();
        std::fs::write(rankers.join("ddf-admitted"), "stand-in ranker\n").unwrap();
        std::fs::write(case.dir.join("admit"), "ddf-admitted").unwrap();
        case.more = vec!["--ranker-dir".to_owned(), rankers.display().to_string()];
        let (decision, id) = case.change_and_stop(true);
        let log = case.log();
        // the control: this binary was refused first, the admitted ranker answered last
        let runs: Vec<&str> = log.lines().filter(|l| l.starts_with("ASKED ")).collect();
        assert!(
            runs.len() == 2
                && runs[0].ends_with(" exit 4")
                && runs[1].contains(" ddf-admitted exit 7"),
            "{log}"
        );
        let refused = sha256_hex(&case.printed(1));
        let selected = sha256_hex(&case.printed(2));
        assert_ne!(refused, selected);
        let record = case.record(&id);
        let digest = &record["seals"]["verdict_sha256"];
        assert_ne!(
            digest.as_str(),
            Some(refused.as_str()),
            "a refused candidate's digest was carried forward: {record}"
        );
        if accepted {
            assert!(words(&decision).contains("no-secrets"), "{decision}");
            assert_eq!(
                digest.as_str(),
                Some(selected.as_str()),
                "the record is not of the selected run's accepted verdict: {record}"
            );
            assert_eq!(record["seals"]["verdict_sha256_status"], "accepted");
        } else {
            assert!(digest.is_null(), "{record}");
            assert_eq!(
                record["seals"]["verdict_sha256_status"],
                "no_accepted_verdict"
            );
        }
        // the record's ranker seal is the admitted ranker's
        assert_eq!(
            record["seals"]["ranker_sha256"],
            json!(sha256_hex(b"stand-in ranker\n")),
            "{record}"
        );
        case.invariant();
    }
}

/// Vesper, answer 0, member 5: the stop's decisions read the outcome, not the digest. A whole
/// FAIL and a `{}` at exit 7 both keep the commit out of a later stop's frontier and make
/// `agent verify-branch` refuse; the same with the digest and its status removed (a record of
/// an earlier build). With the digest removed and `accepted` kept (a damaged new pair) the
/// frontier is the same and `verify-branch` refuses the ledger as not whole. An accepted pass
/// verifies the branch.
#[test]
fn the_stops_decisions_do_not_read_the_digest() {
    let scratch = Scratch::new("verdict-digest-decisions");
    for mode in ["whole", "empty"] {
        let case = Case::new(&scratch, &format!("decide-{mode}"), mode, "7");
        let (decision, _) = case.change_and_stop(true);
        assert_eq!(decision["decision"], "block", "{decision}");
        assert_eq!(case.next_session("s2"), 0, "{mode}: {}", case.log());
        let (code, verified) = case.verify();
        assert_eq!(
            (
                code,
                &verified["commits"][0]["outcome"],
                &verified["verified"]
            ),
            (7, &json!("fail"), &json!(false)),
            "{mode}: {verified}"
        );
        // a record of an earlier build: no status, no digest
        case.rewrite(|r| {
            let seals = r["seals"].as_object_mut().unwrap();
            seals.remove("verdict_sha256_status");
            seals.insert("verdict_sha256".to_owned(), Value::Null);
        });
        assert_eq!(case.next_session("s3"), 0, "{mode}: {}", case.log());
        let (code, legacy) = case.verify();
        assert_eq!(
            (
                code,
                &legacy["commits"][0]["outcome"],
                &legacy["unverified"]
            ),
            (7, &json!("fail"), &Value::Null),
            "{mode}: {legacy}"
        );
        // a damaged new pair: `accepted` beside no digest
        case.rewrite(|r| {
            if r["seals"].is_object() && r["seals"].get("verdict_sha256_status").is_none() {
                r["seals"]["verdict_sha256_status"] = json!("accepted");
            }
        });
        assert_eq!(case.next_session("s4"), 0, "{mode}: {}", case.log());
        let (code, damaged) = case.verify();
        let why = damaged["unverified"].as_str().unwrap_or_default();
        assert!(
            code == 7
                && damaged["verified"] == false
                && why.contains("of the ledger")
                && why.contains("is not a record of this build"),
            "a newly written inconsistent status/digest pair was accepted: {mode}: {damaged}"
        );
    }
    let case = Case::new(&scratch, "decide-pass", "whole", "0");
    let _ = case.change_and_stop(true);
    let (code, verified) = case.verify();
    assert_eq!(
        (code, &verified["verified"]),
        (0, &json!(true)),
        "{verified}"
    );
    assert_eq!(case.invariant().len(), 1);
}

/// Vesper, answer 0, member 6: a tree's record never carries a verdict digest, also when its
/// verdict was accepted (`omitted_for_tree`, null patch and verdict digests); the same change
/// committed and judged the same way records `accepted` and the exact digest.
#[test]
fn a_trees_record_omits_the_verdict_digest() {
    let scratch = Scratch::new("verdict-digest-tree");
    let case = Case::new(&scratch, "tree", "whole", "7");
    let (decision, _) = case.change_and_stop(false);
    assert!(words(&decision).contains("no-secrets"), "{decision}");
    let trees: Vec<Value> = case
        .records()
        .into_iter()
        .filter(|r| r["unit"].as_str().is_some_and(|u| u.starts_with("tree:")))
        .collect();
    assert!(!trees.is_empty(), "{:?}", case.records());
    for tree in &trees {
        assert_eq!(
            (
                &tree["seals"]["patch_sha256"],
                &tree["seals"]["verdict_sha256"],
                &tree["seals"]["verdict_sha256_status"],
            ),
            (&Value::Null, &Value::Null, &json!("omitted_for_tree")),
            "a tree's verdict digest was written: {tree}"
        );
    }
    git(&case.root, &["add", "--all"]);
    git(&case.root, &["commit", "--quiet", "-m", "key"]);
    let id = git(&case.root, &["rev-parse", "HEAD"]).trim().to_owned();
    let _ = case.stop("s1");
    let record = case.record(&id);
    let last = sha256_hex(&case.printed(case.asked()));
    assert_eq!(
        (
            &record["seals"]["verdict_sha256"],
            &record["seals"]["verdict_sha256_status"]
        ),
        (&json!(last), &json!("accepted")),
        "{record}"
    );
    case.invariant();
}

/// Vesper, answer 0, member 7: a record written before KI-434 (a digest and no status) is read as
/// it was (its pass verifies the branch, its fail refuses it); a newly written pair that
/// disagrees refuses the ledger, with the line named.
#[test]
fn a_legacy_record_is_read_as_before_and_a_damaged_pair_is_refused() {
    let scratch = Scratch::new("verdict-digest-legacy");
    for (code, verified) in [("0", true), ("7", false)] {
        let case = Case::new(&scratch, &format!("legacy-{code}"), "whole", code);
        let _ = case.change_and_stop(true);
        let control = case.verify();
        // a legacy line: the digest kept, the status removed
        case.rewrite(|r| {
            r["seals"]
                .as_object_mut()
                .unwrap()
                .remove("verdict_sha256_status");
        });
        let legacy = case.verify();
        assert_eq!(
            (legacy.0, &legacy.1["verified"], &legacy.1["commits"]),
            (control.0, &json!(verified), &control.1["commits"]),
            "{code}: a legacy record was not read as before: {}",
            legacy.1
        );
        // a new pair that disagrees: no_accepted_verdict beside a digest
        case.rewrite(|r| {
            r["seals"]["verdict_sha256_status"] = json!("no_accepted_verdict");
        });
        let (rc, damaged) = case.verify();
        let why = damaged["unverified"].as_str().unwrap_or_default();
        assert!(
            rc == 7 && why.contains("line ") && why.contains("is not a record of this build"),
            "a newly written inconsistent status/digest pair was accepted: {code}: {damaged}"
        );
    }
}

/// Vesper, answer 1, Q1: in bound mode the claims are part of the verdict's acceptance. A verdict
/// whose claims name the commit and its parent records `accepted` and its digest at exits 0, 8
/// and 7; one that names another head records null and `no_accepted_verdict` at each, also at
/// exit 7, where the FAIL and its rule still hold the stop.
#[test]
fn in_bound_mode_a_verdict_about_another_pair_records_no_digest() {
    let scratch = Scratch::new("verdict-digest-bound");
    for claims in ["match", "liar"] {
        for code in ["0", "8", "7"] {
            let case =
                Case::new(&scratch, &format!("{claims}-{code}"), "whole", code).bound(claims);
            let (decision, id) = case.change_and_stop(true);
            // the control: the run was in bound mode
            let record = case.record(&id);
            let printed = case.printed(1);
            let document: Value = serde_json::from_slice(&printed).unwrap();
            assert_eq!(
                document["schema"], "forge-warden.verdict.v3",
                "{claims} {code}: not in bound mode"
            );
            if claims == "match" {
                assert_eq!(
                    (
                        &record["seals"]["verdict_sha256"],
                        &record["seals"]["verdict_sha256_status"]
                    ),
                    (&json!(sha256_hex(&printed)), &json!("accepted")),
                    "{claims} {code}: {record}"
                );
            } else {
                assert!(
                    record["seals"]["verdict_sha256"].is_null(),
                    "a verdict about another pair was given an accepted verdict digest: {claims} {code}: {record}"
                );
                assert_eq!(
                    record["seals"]["verdict_sha256_status"], "no_accepted_verdict",
                    "{claims} {code}: {record}"
                );
            }
            if code == "7" {
                assert_eq!(decision["decision"], "block", "{claims}: {decision}");
                assert!(
                    words(&decision).contains("no-secrets"),
                    "{claims}: {decision}"
                );
                assert_eq!(record["outcome"], "fail", "{record}");
            }
            case.invariant();
        }
    }
}

/// The Claude reviewer's M1 (ruling 1): after the judge refused bound mode, the stop runs it again
/// without `--repo`, and that run's verdict has no claims to check. A whole FAIL at 7 records
/// `accepted` with the SHA-256 of the bytes the run made again printed, and blocks naming
/// `no-secrets`; `{}` at 7 records null and `no_accepted_verdict`. The control: the judge
/// logged the refusal, and the run that printed was given no `--repo`.
#[test]
fn after_a_refused_bound_mode_the_run_made_again_records_its_own_accepted_digest() {
    let scratch = Scratch::new("verdict-digest-refused-bound");
    for mode in ["whole", "empty"] {
        let case = Case::new(&scratch, &format!("refused-{mode}"), mode, "7")
            .bound("match")
            .refuse_bound();
        let (decision, id) = case.change_and_stop(true);
        // the control: bound mode was asked for and refused, then the judge ran without --repo
        let log = case.log();
        assert_eq!(
            log.lines().filter(|l| *l == "BOUND-REFUSED").count(),
            1,
            "{mode}: bound mode was not asked for and refused once: {log}"
        );
        assert!(
            log.lines().any(|l| l == "RUN 1 repo=no") && !log.contains("repo=yes"),
            "{mode}: the run made again was given --repo: {log}"
        );
        assert_eq!(decision["decision"], "block", "{mode}: {decision}");
        let record = case.record(&id);
        assert_eq!(record["outcome"], "fail", "{mode}: {record}");
        let (digest, status) = (
            &record["seals"]["verdict_sha256"],
            &record["seals"]["verdict_sha256_status"],
        );
        if mode == "whole" {
            assert!(words(&decision).contains("no-secrets"), "{decision}");
            assert_eq!(
                (digest.as_str(), status.as_str()),
                (
                    Some(sha256_hex(&case.printed(1)).as_str()),
                    Some("accepted")
                ),
                "the run made again after a refused bound mode lost its accepted verdict digest: {record}"
            );
        } else {
            assert!(
                !words(&decision).contains("no-secrets"),
                "{mode}: {decision}"
            );
            assert_eq!(
                (digest, status.as_str()),
                (&Value::Null, Some("no_accepted_verdict")),
                "an unaccepted JSON value was given an accepted verdict digest after a refused bound mode: {record}"
            );
        }
        case.invariant();
    }
}
