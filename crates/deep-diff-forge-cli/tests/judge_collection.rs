//! A judge's verdict is collected after it exits, within a bound of its own (register KI-424).
//! The output of a judge that exited was collected by the deadline the judge ran under: when
//! the hook could not run past that deadline (stopped, as by SIGSTOP, or starved on a loaded
//! machine) a FAIL the judge had written whole was thrown away and the stop let the agent stop
//! as UNJUDGED. Now what the judge left in its process group is killed when its exit is seen,
//! and its output is collected within an allowance of 250 ms from then, charged only by the
//! hook's own progress (Vesper, answer 4, item 1). What was not collected whole is never
//! read as a verdict: exit 7 holds the stop with no rule, and any other exit is UNJUDGED.
#![cfg(target_os = "linux")]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives real processes, the environment and wall-clock time"
)]

use deep_diff_forge_testkit::Scratch;
use serde_json::{Value, json};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const ISOLATE: [(&str, &str); 2] = [
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
];

/// How long the hook is held stopped while the judge runs: past the most time one run of the
/// judge has (30 seconds), so the run's deadline has passed when the hook is continued.
const STALL: &str = "31";

/// How long the hook is held stopped from the moment it has reaped the judge (the reviewer's
/// shape of register KI-424's M1: Vesper, answer 4, item 1): far past the 250 ms of collection.
const REAP_STALL: &str = "2";

/// The stand-in judge. Its directory holds `mode` and `code`; it writes a verdict document of
/// forge-warden's form for the patch, sealed to its inputs (FAIL of the rule `no-secrets` with
/// code 7, else a pass), into `doc`, then by `mode`:
/// - `whole`: prints it;
/// - `partial`: prints its first 200 bytes (no document);
/// - `dupe`: prints it with its `verdict` key given twice;
/// - `escape`: prints it while a process outside its group (`setsid`, waited for until its
///   session is its own) holds its output;
/// - `stall`: has its parent, the hook, stopped by a helper outside its group for [`STALL`]
///   seconds, waits until the hook is stopped, leaves a `sleep` of its own group holding its
///   output, and prints it: all while the hook cannot run;
/// - `reapstall`: leaves a process outside its group (`setsid`) holding its output for 0.15 s,
///   and a helper outside its group (waited for until its session is its own) that waits, busy,
///   until the judge's `/proc` entry is gone (the hook has reaped it) and then stops the hook for
///   [`REAP_STALL`] seconds (once a case); then prints it.
///
/// A patch that is not a stop's change (the probe a session's start asks about) is passed whole.
/// It logs `ASKED` (with its parent's name, the patch's digest, files and arguments), `STOPPED`
/// (`STOPPED-AFTER-REAP` in `reapstall`), `ANSWERED` and `CONTINUED` with the system's uptime to
/// `judge.log`, and the pid of each holder to `holders`.
const JUDGE: &str = r#"#!/bin/sh
if [ "$1" = check ] && [ "$2" = --help ]; then exit 0; fi
here="$(dirname "$0")"
args="$*"
policy=; patch=; ranker=
while [ $# -gt 0 ]; do case "$1" in --policy) policy="$2";; --patch) patch="$2";; --ranker) ranker="$2";; esac; shift; done
now() { cut -d' ' -f1 /proc/uptime; }
echo "ASKED $(now) $(cat /proc/$PPID/comm) $(sha256sum < "$patch" | cut -c1-12) $(grep '^diff --git' "$patch" | tr '\n' ' ') $args" >> "$here/judge.log"
mode=$(cat "$here/mode"); code=$(cat "$here/code")
# (the probe a session's start asks about is passed whole: the case is the change of a stop)
case "$patch" in */change.patch) ;; *) mode=whole; code=0 ;; esac
sum() { sha256sum < "$1" | cut -d' ' -f1; }
if [ "$code" = 7 ]; then said=fail; name=policy_fail; action=change_input; counts='"passed":0,"waived":0,"held":0,"failed":1'
else said=pass; name=pass; action=proceed; counts='"passed":1,"waived":0,"held":0,"failed":0'; fi
p="$(sum "$policy")"; f="$(sum "$patch")"; r="$(sum "$ranker")"
seals="{\"policy_sha256\":\"$p\",\"rank_sha256\":\"$f\",\"patch_sha256\":\"$f\",\"patch_facts_sha256\":null,\"provenance\":\"produced\",\"ranked_by\":{\"version\":\"stand-in\",\"sha256\":\"$r\"},\"git\":{\"path\":\"/usr/bin/git\",\"version\":\"git version 2.56.0\",\"sha256\":\"$p\",\"admission\":\"approved\",\"allowlist_sha256\":\"$f\"}}"
sed -e "s/\"@VERDICT@\"/\"$said\"/g" -e "s/\"@CODE@\"/$code/" -e "s/\"@NAME@\"/\"$name\"/" \
    -e "s/\"@ACTION@\"/\"$action\"/" -e "s|\"@SEALS@\"|$seals|" -e "s/\"@COUNTS@\":0/$counts/" <<'VERDICT' > "$here/doc"
{"schema":"forge-warden.verdict.v2","tool":{"name":"forge-warden","version":"0.2.0"},"evaluated_on":"2026-11-14","seals":"@SEALS@","verdict":"@VERDICT@","exit":{"code":"@CODE@","name":"@NAME@","action":"@ACTION@"},"summary":{"files":1,"rules":1,"@COUNTS@":0},"rules":[{"id":"no-secrets","kind":"forbid_signal","severity":"fail","outcome":"@VERDICT@","why":"A credential in the history is there for good.","violations":[{"signal":"secret_like","path":"key.rs","message":"m"}]}],"expired_waivers":[],"unused_waivers":[],"notes":[]}
VERDICT
case "$mode" in
partial) head -c 200 "$here/doc" > "$here/doc.cut" && mv "$here/doc.cut" "$here/doc" ;;
dupe) sed "s/^{/{\"verdict\":\"$said\",/" "$here/doc" > "$here/doc.dupe" && mv "$here/doc.dupe" "$here/doc" ;;
escape)
  # (it is out of the group only once its setsid has run: until then the group's kill at the
  # judge's exit ends it, so the judge waits until its session is its own)
  setsid sleep 96 & h=$!; echo "$h" >> "$here/holders"
  i=0
  until [ "$(cut -d' ' -f6 "/proc/$h/stat")" = "$h" ]; do i=$((i + 1)); [ "$i" -gt 500 ] && break; sleep 0.01; done ;;
stall)
  [ -e "$here/stalled" ] && { cat "$here/doc"; exit "$code"; }
  : > "$here/stalled"; hook=$PPID
  setsid sh -c "kill -STOP $hook; echo \"STOPPED \$(cut -d' ' -f1 /proc/uptime)\" >> '$here/judge.log'; sleep @STALL@; echo \"CONTINUED \$(cut -d' ' -f1 /proc/uptime)\" >> '$here/judge.log'; kill -CONT $hook" </dev/null >/dev/null 2>&1 &
  i=0
  until grep -q '^State:[[:space:]]*T' "/proc/$hook/status"; do i=$((i + 1)); [ "$i" -gt 500 ] && break; sleep 0.02; done
  sleep 95 & echo "$!" >> "$here/holders" ;;
reapstall)
  [ -e "$here/reapstalled" ] && { cat "$here/doc"; exit "$code"; }
  : > "$here/reapstalled"
  setsid sleep 0.15 & h=$!; echo "$h" >> "$here/holders"
  i=0
  until [ "$(cut -d' ' -f6 "/proc/$h/stat" 2>/dev/null)" = "$h" ]; do i=$((i + 1)); [ "$i" -gt 500 ] && break; sleep 0.01; done
  hook=$PPID; me=$$
  setsid sh -c "while [ -e /proc/$me ]; do :; done; kill -STOP $hook; echo \"STOPPED-AFTER-REAP \$(cut -d' ' -f1 /proc/uptime)\" >> '$here/judge.log'; sleep @REAP_STALL@; echo \"CONTINUED \$(cut -d' ' -f1 /proc/uptime)\" >> '$here/judge.log'; kill -CONT $hook" </dev/null >/dev/null 2>&1 & s=$!
  i=0
  until [ "$(cut -d' ' -f6 "/proc/$s/stat" 2>/dev/null)" = "$s" ]; do i=$((i + 1)); [ "$i" -gt 500 ] && break; sleep 0.01; done ;;
esac
cat "$here/doc"
echo "ANSWERED $(now) exit $code" >> "$here/judge.log"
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
            .write_all(
                JUDGE
                    .replace("@STALL@", STALL)
                    .replace("@REAP_STALL@", REAP_STALL)
                    .as_bytes(),
            )
            .unwrap();
        assert!(writer.wait().unwrap().success());
        Self {
            home,
            root,
            judge,
            dir,
        }
    }

    /// Run `agent hook <event> --client claude --judge JUDGE` the way Claude Code does: its exit
    /// code and its standard output.
    fn hook(&self, event: &str, name: &str) -> (i32, String) {
        let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .envs(ISOLATE)
            .env("HOME", &self.home)
            .env_remove("XDG_STATE_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("CLAUDE_PROJECT_DIR")
            .args(["agent", "hook", event, "--client", "claude", "--judge"])
            .arg(&self.judge)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let input = json!({"hook_event_name": name, "session_id": "s", "cwd": self.root,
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

    /// Start the session, commit `key.rs`, and stop: the stop's decision, and the commit's id.
    fn commit_and_stop(&self) -> (Value, String) {
        assert_eq!(self.hook("session-start", "SessionStart").0, 0);
        std::fs::write(self.root.join("key.rs"), "const KEY: &str = \"SECRET\";\n").unwrap();
        git(&self.root, &["add", "--all"]);
        git(&self.root, &["commit", "--quiet", "-m", "key"]);
        let id = git(&self.root, &["rev-parse", "HEAD"]).trim().to_owned();
        (self.stop(), id)
    }

    /// `agent check`, in text or in JSON, in the repository: its exit code and standard output.
    fn check(&self, json: bool) -> (i32, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .current_dir(&self.root)
            .envs(ISOLATE)
            .env("HOME", &self.home)
            .env_remove("XDG_STATE_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("CLAUDE_PROJECT_DIR")
            .args(["agent", "check", "--judge"])
            .arg(&self.judge)
            .args(json.then_some("--json"))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        (
            out.status.code().unwrap(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )
    }

    fn stop(&self) -> Value {
        let (code, stdout) = self.hook("stop", "Stop");
        assert_eq!(code, 0, "{stdout}");
        serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout:?}"))
    }

    /// The ledger's record of the commit `id`.
    fn record(&self, id: &str) -> Value {
        let text = std::fs::read_to_string(self.root.join(".git/deep-diff-forge/ledger.jsonl"))
            .unwrap_or_default();
        text.lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .find(|record| record["kind"] == "stop" && record["unit"] == format!("commit:{id}"))
            .unwrap_or_else(|| panic!("no record of commit {id}: {text}"))
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("judge.log")).unwrap_or_default()
    }

    /// The holders the judge left that still run their `sleep`, after up to two seconds; each is
    /// then ended (by its pid: this test's own processes).
    fn holders_alive(&self) -> Vec<String> {
        let pids = std::fs::read_to_string(self.dir.join("holders")).unwrap_or_default();
        let alive = |pid: &str| {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
            let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            !stat
                .rsplit(')')
                .next()
                .is_some_and(|rest| rest.trim_start().starts_with('Z'))
                && cmdline.starts_with(b"sleep\0")
        };
        let mut waited = 0;
        while pids.lines().any(alive) && waited < 100 {
            std::thread::sleep(Duration::from_millis(20));
            waited += 1;
        }
        let left: Vec<String> = pids
            .lines()
            .filter(|pid| alive(pid))
            .map(str::to_owned)
            .collect();
        for pid in pids.lines() {
            let _ = Command::new("kill").args(["-KILL", pid]).status();
        }
        left
    }
}

/// The time in `judge.log` of the line that begins with `word`.
fn at(log: &str, word: &str) -> f64 {
    log.lines()
        .find_map(|line| line.strip_prefix(word))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|time| time.parse().ok())
        .unwrap_or_else(|| panic!("no {word} in the judge's log: {log}"))
}

/// What a stop said: its reason when it blocked, else its message.
fn words(decision: &Value) -> &str {
    decision["reason"]
        .as_str()
        .or_else(|| decision["systemMessage"].as_str())
        .unwrap_or_else(|| panic!("the stop said nothing: {decision}"))
}

/// The hook is stopped while its judge runs, past the run's deadline. The judge writes a FAIL
/// whole and exits 7 while the hook cannot run, and leaves a process of its own group holding
/// its output. When the hook is continued it collects that FAIL: the stop is blocked by the
/// rule, the ledger keeps the document's digest, and the next stop says the FAIL stands. (On 0.11.2 and before, the FAIL was thrown away: the stop let the
/// agent stop as UNJUDGED, "the judge was stopped before it gave a verdict".)
#[test]
fn a_fail_written_before_the_hook_resumes_blocks_at_that_stop() {
    let scratch = Scratch::new("judge-collection-stall");
    let case = Case::new(&scratch, "stall", "stall", "7");
    let (decision, id) = case.commit_and_stop();
    let whole = case.log();
    let holders = case.holders_alive();
    // the control: the run on the stop's change (after the start's probe) had the hook as its
    // parent, the hook was stopped before the judge answered and continued after it, and the
    // run's deadline passed while it was stopped
    let at_change = whole
        .find("/change.patch ")
        .and_then(|change| whole[..change].rfind("ASKED "))
        .unwrap_or_else(|| panic!("the stop's change was never asked about: {whole}"));
    let log = whole[at_change..].to_owned();
    assert!(
        log.lines()
            .next()
            .is_some_and(|line| line.split_whitespace().nth(2) == Some("deep-diff-forge")),
        "{whole}"
    );
    let (asked, stopped, answered, continued) = (
        at(&log, "ASKED "),
        at(&log, "STOPPED "),
        at(&log, "ANSWERED "),
        at(&log, "CONTINUED "),
    );
    assert!(
        asked <= stopped && stopped <= answered && answered <= continued,
        "{log}"
    );
    assert!(continued - asked > 30.0, "{log}");
    // the FAIL blocks, by its rule
    assert_eq!(
        decision["decision"], "block",
        "the FAIL written before the hook resumed did not block that stop: {decision}\n{log}"
    );
    let reason = words(&decision);
    // (exit 7 alone would hold the stop with no rule: the FAIL's document must be read)
    assert!(
        reason.contains(&format!("Commit {}: FAIL", &id[..12])) && reason.contains("no-secrets"),
        "the FAIL written before the hook resumed was not read, its rule is not named: {reason}"
    );
    // the ledger keeps the digest of the very document the judge wrote
    let doc = std::fs::read(case.dir.join("doc")).unwrap();
    let record = case.record(&id);
    assert_eq!(record["outcome"], "fail", "{record}");
    assert_eq!(
        record["seals"]["verdict_sha256"],
        deep_diff_forge_core::sha256_hex(&doc),
        "{record}"
    );
    // what the judge left in its group was ended with it
    assert!(
        holders.is_empty(),
        "the judge's holders {holders:?} outlived the stop"
    );
    // the next stop says the FAIL stands
    let next = case.stop();
    assert!(
        words(&next).contains(&format!("Commit {}: FAIL, which stands", &id[..12])),
        "{next}\n{}",
        case.log()
    );
}

/// What the judge wrote is a verdict only when it was collected whole and is one document. A
/// document cut short or with a key given twice, collected whole: exit 7 holds the stop with no
/// rule (S3.21), exit 0 is UNJUDGED. Output that was not collected within 250 ms of the
/// judge's exit (a process outside its group holds it): exit 7 holds the stop with no rule and
/// no verdict document or digest, any other exit is UNJUDGED; the rule the document names is
/// never said. A working tree's change keeps the whole words (Vesper, answer 2).
#[test]
fn a_post_exit_drain_never_turns_partial_or_malformed_output_into_a_verdict() {
    let scratch = Scratch::new("judge-collection-cases");
    let s321 = "which rules failed is not known";
    for mode in ["partial", "dupe"] {
        let case = Case::new(&scratch, &format!("{mode}-7"), mode, "7");
        let (decision, _) = case.commit_and_stop();
        assert_eq!(decision["decision"], "block", "{mode}: {decision}");
        let reason = words(&decision);
        assert!(
            reason.contains(s321) && !reason.contains("no-secrets"),
            "{mode}: {reason}"
        );
        let case = Case::new(&scratch, &format!("{mode}-0"), mode, "0");
        let (decision, id) = case.commit_and_stop();
        assert!(decision.get("decision").is_none(), "{mode}: {decision}");
        assert!(words(&decision).contains("UNJUDGED"), "{mode}: {decision}");
        assert_eq!(case.record(&id)["outcome"], "unjudged", "{mode}");
    }

    // not collected, exit 7: held, no rule, no document, the compact words of the commit line
    let case = Case::new(&scratch, "escape-7", "escape", "7");
    let (decision, id) = case.commit_and_stop();
    let holders = case.holders_alive();
    let reason = words(&decision);
    assert!(
        decision["decision"] == "block"
            && reason.contains("judge exited; output was not fully collected in 250 ms after exit was observed; exit 7 holds stop; no verdict document; failed rules unknown")
            && !reason.contains("keeps its turn")
            && !reason.contains("no-secrets"),
        "exit 7 whose output was not collected did not hold the stop with no rule and the collection words: {decision}\n{}",
        case.log()
    );
    let record = case.record(&id);
    assert_eq!(record["outcome"], "fail", "{record}");
    assert!(!record["seals"]["verdict_sha256"].is_string(), "{record}");
    // (the control: the holder was outside the judge's group, so it still ran at the return)
    assert_eq!(holders.len(), 1, "{holders:?}\n{}", case.log());

    // not collected, exit 0: UNJUDGED, its own class, the commit keeps its turn
    let case = Case::new(&scratch, "escape-0", "escape", "0");
    let (decision, id) = case.commit_and_stop();
    case.holders_alive();
    assert!(decision.get("decision").is_none(), "{decision}");
    let said = words(&decision);
    assert!(
        said.contains("UNJUDGED")
            && said.contains("judge exited; output was not fully collected in 250 ms after exit was observed; no verdict; commit keeps its turn")
            && !said.contains("holds stop"),
        "{said}"
    );
    let record = case.record(&id);
    assert_eq!(
        (record["outcome"].clone(), record["class"].clone()),
        (json!("unjudged"), json!("time.judge_output_collection")),
        "{record}"
    );

    // a working tree's change, not collected, exit 0: the whole words, not the commit line's
    let case = Case::new(&scratch, "escape-tree", "escape", "0");
    assert_eq!(case.hook("session-start", "SessionStart").0, 0);
    std::fs::write(case.root.join("a.rs"), "fn a() {}\nfn b() {}\n").unwrap();
    let decision = case.stop();
    case.holders_alive();
    let said = words(&decision);
    assert!(
        said.contains("the judge exited, but its bounded output could not be completely collected within the 250 ms allowed after its exit was observed; no verdict was recorded for these changes")
            && !said.contains("commit keeps its turn"),
        "{said}"
    );
}

/// The hook is stopped the moment it has reaped the judge, for [`REAP_STALL`] seconds, while a
/// process outside the judge's group still holds its output (for 0.15 s, well inside the 250
/// ms): the shape the Claude reviewer reproduced (register KI-424, his M1). Collection is charged
/// only by the hook's own progress (Vesper, answer 4, item 1), so the stop does not use it up:
/// exit 7's complete FAIL names its rule and keeps its `verdict_sha256`, and exit 0 keeps its
/// complete pass. (At `1d5dd01a`, whose 250 ms were counted by the clock from the reap, both were
/// lost in the reviewer's runs: FAIL with no rule, and UNJUDGED.)
#[test]
fn a_stop_of_the_hook_after_the_reap_does_not_use_up_the_collection() {
    let scratch = Scratch::new("judge-collection-reapstall");
    for code in ["7", "0"] {
        let case = Case::new(&scratch, &format!("reapstall-{code}"), "reapstall", code);
        assert_eq!(case.hook("session-start", "SessionStart").0, 0);
        std::fs::write(case.root.join("key.rs"), "const KEY: &str = \"SECRET\";\n").unwrap();
        git(&case.root, &["add", "--all"]);
        git(&case.root, &["commit", "--quiet", "-m", "key"]);
        let id = git(&case.root, &["rev-parse", "HEAD"]).trim().to_owned();
        let (status, stdout) = case.hook("stop", "Stop");
        let log = case.log();
        case.holders_alive();
        assert_eq!(status, 0, "{stdout}");
        // the control: the hook was stopped after the judge answered, for the whole stall
        let (answered, stopped, continued) = (
            at(&log, "ANSWERED "),
            at(&log, "STOPPED-AFTER-REAP "),
            at(&log, "CONTINUED "),
        );
        assert!(
            answered <= stopped && continued - stopped >= 1.9,
            "the hook was not stopped after the reap: {log}"
        );
        let doc = std::fs::read(case.dir.join("doc")).unwrap();
        let record = case.record(&id);
        if code == "7" {
            let decision: Value = serde_json::from_str(&stdout).unwrap();
            let reason = words(&decision);
            assert!(
                decision["decision"] == "block"
                    && reason.contains(&format!("Commit {}: FAIL", &id[..12]))
                    && reason.contains("no-secrets"),
                "a stop of the hook after the reap lost the FAIL's rule: {decision}\n{log}"
            );
            assert_eq!(record["outcome"], "fail", "{record}");
        } else {
            assert!(
                !stdout.contains("UNJUDGED") && !stdout.contains("block"),
                "a stop of the hook after the reap lost the pass: {stdout}\n{log}"
            );
            assert_eq!(record["outcome"], "pass", "{record}");
        }
        assert_eq!(
            record["seals"]["verdict_sha256"],
            deep_diff_forge_core::sha256_hex(&doc),
            "a stop of the hook after the reap lost the verdict's digest: {record}\n{log}"
        );
    }
}

/// Exit 7 with no verdict document proves a failure, not which rule (Astra's A-M1 as Vesper
/// amended it, answer 3, item 1): the whole stop, for a commit and a working tree's change, for
/// output not collected and for a document collected whole that is not one. Each says its cause
/// in deep-diff-forge's own sentence, asks a person to run the check again, and never says that
/// no rule failed or that its diagnostic is the judge's own words. (On `1d5dd01a`: "No rule of
/// the change failed: … is not repaired by editing the change", and the diagnostic under "The
/// judge also names this, which is not a rule (its own words …)".)
#[test]
fn exit_7_without_a_verdict_document_is_said_whole_at_a_stop() {
    let scratch = Scratch::new("judge-collection-envelope");
    let ask = "The judge exited 7. DDF could not record a verdict document, so it cannot say which rules failed. Tell a person and run the check again.\n";
    let collect = "DDF could not collect the judge's output.";
    let read = "DDF could not read a verdict document from the judge's output.";
    let malformed = "exit 7 is the judge's fail, so the stop is held; its verdict could not be read, so which rules failed is not known: the judge exited 7 (fail) but that is not a verdict: it printed no verdict document that can be read";
    // The whole reason: the opening with the stop's range (its words are 0.11.2's, the session's
    // base commit in them), then everything after the range, word for word.
    let whole = |reason: &str, base: &str, after: &str, what: &str| {
        let opening = format!(
            "deep-diff-forge: the judge fails this change (changes measured from commit {}, where this session began",
            &base[..7]
        );
        let (range, rest) = reason
            .split_once("). The judge exited 7.")
            .unwrap_or_else(|| panic!("{what}: no request to run the check again: {reason}"));
        assert!(range.starts_with(&opening), "{what}: {reason}");
        assert_eq!(
            format!("The judge exited 7.{rest}"),
            format!("{ask}{after}"),
            "{what}: exit 7 with no verdict document was said otherwise"
        );
        assert!(
            !reason.contains("No rule of the change failed")
                && !reason.contains("The judge also names")
                && !reason.contains("no-secrets"),
            "{what}: {reason}"
        );
    };
    for (mode, intro, cause) in [
        ("escape", collect, None),
        ("partial", read, Some(malformed)),
    ] {
        // a commit
        let case = Case::new(&scratch, &format!("{mode}-commit"), mode, "7");
        let base = git(&case.root, &["rev-parse", "HEAD"]).trim().to_owned();
        let (decision, id) = case.commit_and_stop();
        case.holders_alive();
        assert_eq!(decision["decision"], "block", "{mode}: {decision}");
        let detail = cause.unwrap_or(
            "judge exited; output was not fully collected in 250 ms after exit was observed; exit 7 holds stop; no verdict document; failed rules unknown",
        );
        whole(
            words(&decision),
            &base,
            &format!("Commit {}: FAIL\n{intro}\n- {detail}\n", &id[..12]),
            &format!("{mode}, a commit"),
        );
        // a working tree's change
        let case = Case::new(&scratch, &format!("{mode}-tree"), mode, "7");
        let base = git(&case.root, &["rev-parse", "HEAD"]).trim().to_owned();
        assert_eq!(case.hook("session-start", "SessionStart").0, 0);
        std::fs::write(case.root.join("key.rs"), "const KEY: &str = \"SECRET\";\n").unwrap();
        let decision = case.stop();
        case.holders_alive();
        assert_eq!(decision["decision"], "block", "{mode}: {decision}");
        let detail = cause.unwrap_or(
            "the judge exited, but its bounded output could not be completely collected within the 250 ms allowed after its exit was observed; exit 7 holds this stop, but no verdict document was recorded and which rules failed is not known",
        );
        whole(
            words(&decision),
            &base,
            // (one unit, which the message does not name)
            &format!("{intro}\n- {detail}\n"),
            &format!("{mode}, a working tree"),
        );
    }
}

/// `agent check` says why exit 7 has no verdict document beside FAIL, in its `reason`, and
/// counts no note of the judge's (Astra's A-M2; Vesper, answer 3, item 2): in text and in JSON,
/// FAIL, no rule, the cause, no `note` code. (On `1d5dd01a`: `reason` null, `judge_notes` 1,
/// `judge_note_codes` `["note"]`, and in text "the judge also named 1 thing(s) that are not rules
/// (note)".) The control: a whole FAIL names its rule and has no reason.
#[test]
fn agent_check_says_why_exit_7_has_no_verdict_document() {
    let scratch = Scratch::new("judge-collection-check");
    let collection = "the judge exited, but its bounded output could not be completely collected within the 250 ms allowed after its exit was observed; exit 7 is the judge's fail, but no verdict document was recorded and which rules failed is not known";
    let malformed = "DDF could not accept a verdict for these inputs. Failed rules are unknown. Details: the judge exited 7 (fail) but that is not a verdict: it printed no verdict document that can be read";
    for (mode, reason) in [
        ("escape", Some(collection)),
        ("partial", Some(malformed)),
        ("whole", None),
    ] {
        let case = Case::new(&scratch, &format!("check-{mode}"), mode, "7");
        std::fs::write(case.root.join("key.rs"), "const KEY: &str = \"SECRET\";\n").unwrap();
        let (status, text) = case.check(false);
        case.holders_alive();
        let (json_status, json) = case.check(true);
        case.holders_alive();
        let doc: Value = serde_json::from_str(&json).unwrap_or_else(|e| panic!("{e}: {json}"));
        let unit = &doc["units"][0];
        assert_eq!((status, json_status), (0, 0), "{mode}: {text}\n{json}");
        assert_eq!(unit["outcome"], "fail", "{mode}: {unit}");
        assert_eq!(unit["reason"], json!(reason), "{mode}: {unit}");
        match reason {
            Some(reason) => {
                assert_eq!(
                    (
                        unit["rules"].clone(),
                        unit["judge_notes"].clone(),
                        unit["judge_note_codes"].clone()
                    ),
                    (json!([]), json!(0), json!([])),
                    "{mode}: {unit}"
                );
                assert!(
                    text.contains(&format!("The uncommitted change: FAIL: {reason}\n"))
                        && !text.contains("the judge also named")
                        && !text.contains("the judge named no rule"),
                    "{mode}: {text}"
                );
            }
            None => assert!(
                unit["rules"][0]["id"] == "no-secrets"
                    && text.contains("The uncommitted change: FAIL\n")
                    && text.contains("fails no-secrets"),
                "{mode}: {text}\n{unit}"
            ),
        }
    }
}
