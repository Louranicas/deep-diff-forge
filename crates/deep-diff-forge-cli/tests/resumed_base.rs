//! Release 0.11.2, package RBASE (register KI-487; Vesper's answer 26): a session that goes on
//! with a conversation (`resume`, `compact`, `clear`) begins from the commit the last session of
//! its working tree began from. Where DDF cannot verify that commit, or cannot read the ledger
//! that names it, the event is held, no base and no `start` record is written, and no later hook
//! of the session takes the commit `HEAD` names in its place.
//!
//! The hooks run as Claude Code runs them, against real repositories, with a `git` first on
//! `PATH` that is the real one but for the one start a test names. The descriptor refusals of the
//! same starts are in `hook_run.rs` (`descriptor_hold_tests`).
#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives real processes, the environment and wall-clock time"
)]

use deep_diff_forge_testkit::{Scratch, hold_lock};
use serde_json::{Value, json};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// Vesper's cause (answer 26, point 2; the text `M2`), written out here: the product's constant is
/// held against it.
const CAUSE: &str = "DDF could not verify the recorded base of this resumed session. No new session start or base was recorded. Earlier history remains unchanged. Resolve the Git or history-reading failure, then retry the resumed start.";
const NO_PASS: &str = "DDF recorded no pass. Each later Stop invocation that reaches this hook is blocked while the cause stands; the client may cap or override repeated blocks.";

const ISOLATE: [(&str, &str); 2] = [
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
];
/// The earlier session, which a start recorded, and the one that goes on with its conversation.
const EARLIER: &str = "k0";
const RESUMED: &str = "k1";

/// A policy that fails a key, and one that fails nothing.
const STRICT: &str = "rule no-secrets fail AKIA\n";
const LOOSE: &str = "rule no-todo hold NEVER-WRITTEN-ANYWHERE\n";
const KEY: &str = "const K: &str = \"AKIAQ7X2P4M9R3T6W8YZ\";\n";

/// The stand-in judge: each line `rule ID SEVERITY WORD` of the policy fails or holds a patch
/// that adds a line with `WORD`. It notes the digest of the policy of each run.
const JUDGE: &str = r#"#!/bin/sh
if [ "$1" = check ] && [ "$2" = --help ]; then echo 'usage: forge-warden check --policy P --patch F --ranker R --json'; exit 0; fi
policy=; patch=; ranker=
while [ $# -gt 0 ]; do
  case "$1" in --policy) policy="$2";; --patch) patch="$2";; --ranker) ranker="$2";; esac
  shift
done
sum() { if command -v sha256sum >/dev/null 2>&1; then sha256sum <"$1"; else shasum -a 256 <"$1"; fi | cut -d' ' -f1; }
p="$(sum "$policy")"; f="$(sum "$patch")"; r="$(sum "$ranker")"
echo "$p" >>'@LOG@'
added="$(grep '^+' "$patch" | grep -v -e '^+++ ' -e '^+rule ')"
rules=; passed=0; held=0; failed=0
while read -r kind id severity word; do
  [ "$kind" = rule ] || continue
  if printf '%s\n' "$added" | grep -qF -- "$word"; then
    outcome="$severity"; violations="[{\"signal\":\"$id\",\"path\":\"p\",\"message\":\"m\"}]"
  else outcome=pass; violations='[]'; fi
  case "$outcome" in pass) passed=$((passed+1));; hold) held=$((held+1));; fail) failed=$((failed+1));; esac
  rules="$rules${rules:+,}{\"id\":\"$id\",\"kind\":\"forbid_signal\",\"severity\":\"$severity\",\"outcome\":\"$outcome\",\"why\":\"w\",\"violations\":$violations}"
done < "$policy"
if [ "$failed" -gt 0 ]; then set -- fail 7 policy_fail change_input
elif [ "$held" -gt 0 ]; then set -- hold 8 policy_hold review_evidence
else set -- pass 0 pass proceed; fi
seals="{\"policy_sha256\":\"$p\",\"rank_sha256\":\"$f\",\"patch_sha256\":\"$f\",\"patch_facts_sha256\":null,\"provenance\":\"produced\",\"ranked_by\":{\"version\":\"stand-in\",\"sha256\":\"$r\"},\"git\":{\"path\":\"/usr/bin/git\",\"version\":\"git version 2.56.0\",\"sha256\":\"$p\",\"admission\":\"approved\",\"allowlist_sha256\":\"$f\"}}"
printf '{"schema":"forge-warden.verdict.v2","tool":{"name":"forge-warden","version":"0.2.0"},"evaluated_on":"2026-11-14","seals":%s,"verdict":"%s","exit":{"code":%s,"name":"%s","action":"%s"},"summary":{"files":1,"rules":%s,"passed":%s,"waived":0,"held":%s,"failed":%s},"rules":[%s],"expired_waivers":[],"unused_waivers":[],"notes":[]}\n' \
  "$seals" "$1" "$2" "$3" "$4" "$((passed+held+failed))" "$passed" "$held" "$failed" "$rules"
exit "$2"
"#;

/// The stand-in `git`: the real one, but for a start whose arguments hold the words in
/// `@AT@/words`: its `nth` such start (0: each of them) does what `mode` says and notes `met`.
const GIT: &str = r#"#!/bin/sh
at='@AT@'
if [ -e "$at/mode" ]; then
  IFS= read -r words <"$at/words"; IFS= read -r nth <"$at/nth"; IFS= read -r mode <"$at/mode"
  case " $* " in *"$words"*)
    n=0; if [ -e "$at/count" ]; then IFS= read -r n <"$at/count"; fi
    n=$((n+1)); echo "$n" >"$at/count"
    if [ "$nth" -eq 0 ] || [ "$n" -eq "$nth" ]; then
      echo $$ >"$at/met.new"; mv "$at/met.new" "$at/met"
      case "$mode" in
        none) exit 1;;
        fatal) echo 'fatal: a failure of the stand-in' >&2; exit 128;;
        empty) exit 0;;
        garbage) echo 'no commit id'; exit 0;;
        other) echo bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb; exit 0;;
        killed) kill -9 $$;;
        hang) exec sleep 60;;
      esac
    fi;;
  esac
fi
exec '@GIT@' "$@"
"#;

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(root)
        .envs(ISOLATE)
        .args(["-c", "user.name=ddf", "-c", "commit.gpgSign=false"])
        .args(["-c", "user.email=ddf@example.invalid"])
        .args(["-c", "init.defaultBranch=main"])
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// Write an executable script through a child process: a file this process had open for
/// writing can still be busy when another test thread forks (ETXTBSY).
fn write_program(path: &Path, body: &str) {
    let mut writer = Command::new("sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    writer
        .stdin
        .take()
        .unwrap()
        .write_all(body.as_bytes())
        .unwrap();
    assert!(writer.wait().unwrap().success());
}

/// The hook that comes after a resumed start which recorded nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    /// The resumed start again.
    Start,
    /// A tool's end, with no start between.
    Tool,
    /// A stop, with no start between.
    Stop,
}

const EACH_NEXT: [Next; 3] = [Next::Start, Next::Tool, Next::Stop];

/// A project of one test, whose earlier session began at `base` and whose `HEAD` is a later commit
/// that wrote the policy, with a change of the working tree beside it.
struct Project {
    scratch: Scratch,
    root: PathBuf,
    /// The commit the earlier session began from.
    base: String,
    /// The commit `HEAD` names.
    head: String,
}

/// The project: `first` is the policy at the first commit (none: no policy file), `then` the
/// policy the conversation's own commit writes, `work` the change that is not committed.
fn project(name: &str, first: Option<&str>, then: &str, work: &str) -> Project {
    let scratch = Scratch::new(&format!("resumed-{name}"));
    for dir in ["home", "repo", "bin", "at"] {
        std::fs::create_dir(scratch.join(dir)).unwrap();
    }
    let root = scratch.join("repo");
    git(&root, &["init", "--quiet"]);
    std::fs::write(root.join("a.rs"), "fn a() {}\n").unwrap();
    if let Some(policy) = first {
        std::fs::write(root.join("warden.toml"), policy).unwrap();
    }
    git(&root, &["add", "--all"]);
    git(&root, &["commit", "--quiet", "-m", "base"]);
    let real = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join("git"))
        .find(|git| git.is_file())
        .expect("the real Git");
    let shown = |path: PathBuf| path.display().to_string();
    let stand_in = GIT
        .replace("@AT@", &shown(scratch.join("at")))
        .replace("@GIT@", &shown(real));
    write_program(&scratch.join("bin/git"), &stand_in);
    let judge = JUDGE.replace("@LOG@", &shown(scratch.join("judged")));
    write_program(&scratch.join("judge"), &judge);
    let base = git(&root, &["rev-parse", "HEAD"]).trim().to_owned();
    let mut project = Project {
        scratch,
        root,
        head: base.clone(),
        base,
    };
    let said = project.start(EARLIER, "startup");
    assert!(
        !said.contains("HOLD"),
        "(control) the earlier start: {said}"
    );
    assert_eq!(
        project.starts(),
        [(EARLIER.to_owned(), project.base.clone())]
    );
    std::fs::write(project.root.join("warden.toml"), then).unwrap();
    git(&project.root, &["add", "--all"]);
    git(&project.root, &["commit", "--quiet", "-m", "a policy"]);
    git(&project.root, &["rev-parse", "HEAD"])
        .trim()
        .clone_into(&mut project.head);
    std::fs::write(project.root.join("a.rs"), format!("fn a() {{}}\n{work}")).unwrap();
    project
}

/// The project of the finding: no policy at the first commit, and a commit of the conversation
/// that adds one which passes everything.
fn finding(name: &str) -> Project {
    project(name, None, LOOSE, "fn b() {}\n")
}

/// A session's key in the ledger.
fn key(session: &str) -> String {
    deep_diff_forge_core::sha256_hex(session.as_bytes())[..16].to_owned()
}

impl Project {
    /// The hook of `event`, started with `input` and not waited for.
    fn spawn(&self, event: &str, input: &Value) -> Child {
        let mut path = self.scratch.join("bin").into_os_string();
        path.push(":");
        path.push(std::env::var_os("PATH").unwrap());
        let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .envs(ISOLATE)
            .env("PATH", path)
            .env("HOME", self.scratch.join("home"))
            .env_remove("XDG_STATE_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("CLAUDE_PROJECT_DIR")
            .args(["agent", "hook", event, "--client", "claude", "--judge"])
            .arg(self.scratch.join("judge"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let text = input.to_string();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
        child
    }

    fn hook(&self, event: &str, input: &Value) -> String {
        let out = self.spawn(event, input).wait_with_output().unwrap();
        assert_eq!(
            (
                out.status.code(),
                String::from_utf8_lossy(&out.stderr).as_ref()
            ),
            (Some(0), ""),
            "{event}"
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn start_input(&self, session: &str, source: &str) -> Value {
        json!({"hook_event_name": "SessionStart", "session_id": session, "cwd": self.root,
            "source": source})
    }

    fn start(&self, session: &str, source: &str) -> String {
        self.hook("session-start", &self.start_input(session, source))
    }

    /// A hook of `session`: the resumed start, a tool's end or a stop.
    fn next(&self, next: Next, session: &str) -> String {
        match next {
            Next::Start => self.start(session, "resume"),
            Next::Tool => self.hook(
                "post-tool",
                &json!({"hook_event_name": "PostToolUse", "session_id": session,
                    "cwd": self.root, "tool_name": "Bash"}),
            ),
            Next::Stop => self.hook(
                "stop",
                &json!({"hook_event_name": "Stop", "session_id": session, "cwd": self.root,
                    "stop_hook_active": false}),
            ),
        }
    }

    fn at(&self, name: &str) -> PathBuf {
        self.scratch.join("at").join(name)
    }

    /// From now on the `nth` start of Git whose arguments hold `words` (0: each) does `mode`.
    fn arm(&self, words: &str, nth: usize, mode: &str) {
        self.disarm();
        std::fs::write(self.at("words"), format!("{words}\n")).unwrap();
        std::fs::write(self.at("nth"), format!("{nth}\n")).unwrap();
        std::fs::write(self.at("mode"), format!("{mode}\n")).unwrap();
    }

    /// Git is the real one again; whether the start [`Project::arm`] named was met.
    fn disarm(&self) -> bool {
        let met = self.at("met").exists();
        for name in ["mode", "words", "nth", "count", "met"] {
            let _ = std::fs::remove_file(self.at(name));
        }
        met
    }

    /// The three Git starts that verify the earlier base, each as the words of its arguments and
    /// which start with those words it is.
    fn verifying(&self) -> [(String, usize); 3] {
        let named = format!("{}^{{commit}}", self.base);
        let common = format!("merge-base {0} {0}", self.base);
        [(named.clone(), 1), (named, 2), (common, 1)]
    }

    fn ledger_file(&self) -> PathBuf {
        self.root.join(".git/deep-diff-forge/ledger.jsonl")
    }

    fn ledger_text(&self) -> String {
        std::fs::read_to_string(self.ledger_file()).unwrap_or_default()
    }

    fn ledger(&self) -> Vec<Value> {
        self.ledger_text()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    /// The `start` records: each session (by the name a test gives it) and its base.
    fn starts(&self) -> Vec<(String, String)> {
        let name = |found: &Value| {
            [EARLIER, RESUMED, "k2", "k3"]
                .into_iter()
                .find(|session| found["session"] == key(session).as_str())
                .unwrap_or("?")
                .to_owned()
        };
        self.ledger()
            .iter()
            .filter(|record| record["kind"] == "start")
            .map(|record| (name(record), record["base"].as_str().unwrap().to_owned()))
            .collect()
    }

    fn state_file(&self, session: &str, kind: &str) -> PathBuf {
        let hash = deep_diff_forge_core::sha256_hex(session.as_bytes());
        self.scratch.join(format!(
            "home/.local/state/deep-diff-forge/hooks/session-{}.{kind}",
            &hash[..32]
        ))
    }

    /// The base the state of `session` holds; `None` with no state that can be read, or none of a
    /// project.
    fn kept_base(&self, session: &str) -> Option<String> {
        let text = std::fs::read_to_string(self.state_file(session, "json")).ok()?;
        let state: Value = serde_json::from_str(&text).ok()?;
        Some(state["project"]["base"].as_str()?.to_owned())
    }

    /// The outcome and the class of each stop record of the working tree's change.
    fn trees(&self) -> Vec<(String, String)> {
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        self.ledger()
            .iter()
            .filter(|r| r["unit"].as_str().is_some_and(|u| u.starts_with("tree:")))
            .map(|r| (text(&r["outcome"]), text(&r["class"])))
            .collect()
    }

    /// The digests of the policies the judge ran under.
    fn judged_under(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.scratch.join("judged")).unwrap_or_default();
        text.lines().map(str::to_owned).collect()
    }

    /// `what` was held for the unverified base with nothing recorded: `before` is the ledger as it
    /// was, and the session has no base.
    fn is_held(&self, next: Next, said: &str, before: &str, what: &str) {
        let doc: Value = serde_json::from_str(said).unwrap_or(Value::Null);
        let expected = if next == Next::Stop {
            json!({"decision": "block", "reason": format!("HOLD (this stop is blocked): {CAUSE}")})
        } else {
            json!({"systemMessage": format!("deep-diff-forge: HOLD. {CAUSE} {NO_PASS}")})
        };
        assert_eq!(doc, expected, "{what}: NO HOLD, or other words: {said}");
        assert_eq!(self.ledger_text(), before, "{what}: THE LEDGER was changed");
        assert_eq!(self.kept_base(RESUMED), None, "{what}: A BASE was kept");
    }

    /// After a resumed start that recorded nothing, `next` with nothing in its way records the
    /// earlier base, in the ledger and in the state, and the stop that follows judges under it.
    fn recovers(&self, next: Next, what: &str) {
        let trees = self.trees().len();
        let said = self.next(next, RESUMED);
        assert!(!said.contains("HOLD"), "{what}, {next:?}: {said}");
        assert_eq!(
            self.kept_base(RESUMED).as_ref(),
            Some(&self.base),
            "{what}, {next:?}: ANOTHER BASE is kept (HEAD is {}): {said}",
            self.head
        );
        assert_eq!(
            self.starts(),
            [
                (EARLIER.to_owned(), self.base.clone()),
                (RESUMED.to_owned(), self.base.clone())
            ],
            "{what}, {next:?}: the start records"
        );
        assert!(
            !self.state_file(RESUMED, "resuming").exists(),
            "{what}, {next:?}: the note of an unresolved start is left"
        );
        if next != Next::Stop {
            let said = self.next(Next::Stop, RESUMED);
            assert!(!said.contains("HOLD"), "{what}, {next:?}: {said}");
        }
        assert_eq!(
            self.trees()[trees..],
            [("unjudged".to_owned(), "chain.policy_missing".to_owned())],
            "{what}, {next:?}: judged under another policy than the earlier base's"
        );
    }
}

/// Control 1, a continuation candidate that is present: the resumed session begins from it, from
/// each source, and its stop does not judge under the policy the conversation's commit added.
#[test]
fn a_verified_earlier_base_is_the_resumed_sessions() {
    finding("present").recovers(Next::Start, "nothing refused");
    for source in ["compact", "clear"] {
        let p = finding(&format!("present-{source}"));
        let said = p.start(RESUMED, source);
        assert!(!said.contains("HOLD"), "{source}: {said}");
        assert_eq!(p.kept_base(RESUMED).as_ref(), Some(&p.base), "{source}");
    }
}

/// How a case makes its ledger of the project's; `None`: it is removed.
type Ledger<'a> = Option<&'a dyn Fn(&str) -> String>;

/// Control 2, legitimately no candidate: no ledger, a ledger with no start of this working tree,
/// and one whose damage is older than nothing (an empty file). The session begins from `HEAD`.
#[test]
fn a_resumed_session_with_no_earlier_start_begins_from_head() {
    let other =
        |text: &str| text.replace("\"worktree\":\"m\"", "\"worktree\":\"0123456789abcdef\"");
    let empty = |_: &str| String::new();
    let cases: [(&str, Ledger); 3] = [
        ("no-ledger", None),
        ("empty", Some(&empty)),
        ("another-tree", Some(&other)),
    ];
    for (name, ledger) in cases {
        let p = finding(name);
        match ledger {
            None => std::fs::remove_file(p.ledger_file()).unwrap(),
            Some(text) => {
                let text = text(&p.ledger_text());
                std::fs::write(p.ledger_file(), text).unwrap();
            }
        }
        let said = p.start(RESUMED, "resume");
        assert!(!said.contains("HOLD"), "{name}: {said}");
        assert_eq!(p.kept_base(RESUMED).as_ref(), Some(&p.head), "{name}");
        assert_eq!(
            p.starts().last(),
            Some(&(RESUMED.to_owned(), p.head.clone())),
            "{name}"
        );
        assert!(!p.state_file(RESUMED, "resuming").exists(), "{name}");
    }
}

/// Control 3, unavailable verification: at each of the three Git starts that verify the earlier
/// base, each way Git can give no answer (its own exit 1 with no output among them: no error is
/// read as "that commit is gone") holds the resumed start and records nothing, and the hook after
/// it, whichever it is, records the earlier base.
#[test]
fn an_unverified_earlier_base_holds_and_records_nothing() {
    let p = finding("unverified");
    let ledger = p.ledger_text();
    for (at, (words, nth)) in p.verifying().into_iter().enumerate() {
        for mode in ["none", "fatal", "empty", "garbage", "other", "killed"] {
            let what = format!("start {at}, {mode}");
            p.arm(&words, nth, mode);
            let said = p.start(RESUMED, "resume");
            assert!(p.disarm(), "{what}: (control) the start was not met");
            p.is_held(Next::Start, &said, &ledger, &what);
        }
    }
    p.recovers(Next::Start, "after every failure");
}

/// The same start out of its time: held, and the start after it records the earlier base.
#[test]
fn an_earlier_base_not_verified_in_time_holds() {
    let p = finding("time");
    let ledger = p.ledger_text();
    let [(words, nth), ..] = p.verifying();
    p.arm(&words, nth, "hang");
    let said = p.start(RESUMED, "resume");
    assert!(p.disarm(), "(control) the start was not met");
    p.is_held(Next::Start, &said, &ledger, "out of time");
    p.recovers(Next::Start, "out of time");
}

/// A held resumed start followed at once by a clean tool's end, and by a clean stop: neither takes
/// `HEAD` for the session's base, and the change stays UNJUDGED under the earlier one.
#[test]
fn no_later_hook_moves_an_unresolved_base_to_head() {
    for next in EACH_NEXT {
        for at in 0..3 {
            let p = finding(&format!("later-{at}"));
            let ledger = p.ledger_text();
            let (words, nth) = p.verifying()[at].clone();
            p.arm(&words, nth, "fatal");
            let said = p.start(RESUMED, "resume");
            assert!(p.disarm(), "(control) the start was not met");
            p.is_held(Next::Start, &said, &ledger, "the start");
            p.recovers(next, &format!("start {at}"));
        }
    }
}

/// While the failure stands each later hook of the session is held, every stop is blocked, one
/// that follows a block too, and no stop records a pass or anything else; also where Git fails
/// before the look-up is reached.
#[test]
fn each_hook_of_an_unresolved_session_is_held_while_the_failure_stands() {
    let p = finding("stands");
    let ledger = p.ledger_text();
    let named = format!("{}^{{commit}}", p.base);
    p.arm(&named, 0, "fatal");
    let said = p.start(RESUMED, "resume");
    p.is_held(Next::Start, &said, &ledger, "the start");
    for words in [named.as_str(), "for-each-ref"] {
        p.arm(words, 0, "fatal");
        for next in [Next::Tool, Next::Stop, Next::Stop, Next::Start, Next::Tool] {
            let said = p.next(next, RESUMED);
            p.is_held(next, &said, &ledger, &format!("{words}, {next:?}"));
        }
        assert!(p.disarm(), "(control) the start was not met");
    }
    let active = json!({"hook_event_name": "Stop", "session_id": RESUMED, "cwd": p.root,
        "stop_hook_active": true});
    p.arm(&named, 0, "fatal");
    let said = p.hook("stop", &active);
    p.is_held(Next::Stop, &said, &ledger, "a stop that follows a block");
    p.disarm();
    p.recovers(Next::Stop, "after the holds");
}

/// A stop that cannot take the session's lock, or cannot read its state, works without the state:
/// while the earlier base is unresolved it is held, and records nothing.
#[test]
fn a_stop_without_its_state_is_held_while_the_base_is_unresolved() {
    let p = finding("stateless");
    let ledger = p.ledger_text();
    let [(words, nth), ..] = p.verifying();
    p.arm(&words, nth, "fatal");
    let said = p.start(RESUMED, "resume");
    p.disarm();
    p.is_held(Next::Start, &said, &ledger, "the start");
    let go = p.scratch.join("go");
    let mut holder = hold_lock(&p.state_file(RESUMED, "lock"), &go);
    let said = p.next(Next::Stop, RESUMED);
    std::fs::remove_file(&go).unwrap();
    assert!(holder.wait().unwrap().success());
    p.is_held(Next::Stop, &said, &ledger, "the lock is held");
    let state = p.state_file(RESUMED, "json");
    std::fs::write(&state, "{").unwrap();
    for next in [Next::Tool, Next::Stop] {
        let said = p.next(next, RESUMED);
        p.is_held(next, &said, &ledger, "the state cannot be read");
    }
    std::fs::remove_file(&state).unwrap();
    p.recovers(Next::Stop, "without the state");
}

/// A resumed start that ended before it looked the earlier base up (Git failed as the project was
/// recorded; the client killed it) recorded nothing: no later hook takes `HEAD` for the base.
#[test]
fn a_resumed_start_that_ended_early_leaves_no_way_to_head() {
    for next in EACH_NEXT {
        let p = finding("early-failed");
        p.arm("for-each-ref", 1, "fatal");
        let said = p.start(RESUMED, "resume");
        assert!(p.disarm(), "(control) the start was not met");
        assert_eq!(p.kept_base(RESUMED), None, "{said}");
        p.recovers(next, "a start whose Git failed");

        let p = finding("early-killed");
        p.arm(&p.verifying()[0].0, 1, "hang");
        let mut start = p.spawn("session-start", &p.start_input(RESUMED, "resume"));
        while !p.at("met").exists() {
            assert_eq!(start.try_wait().unwrap(), None, "(control) it ended");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        start.kill().unwrap();
        start.wait().unwrap();
        // (the Git it started outlives it)
        let git = std::fs::read_to_string(p.at("met")).unwrap();
        let ended = Command::new("kill").arg(git.trim()).status().unwrap();
        assert!(ended.success(), "the stand-in Git");
        p.disarm();
        p.recovers(next, "a start that was killed");
    }
}

/// A resumed start that finds the session's lock taken records nothing, as before, but it looks the
/// earlier base up and names it, and no later hook takes `HEAD` for it; one that cannot verify it
/// is held.
#[test]
fn a_resumed_start_that_finds_the_lock_taken_leaves_no_way_to_head() {
    for (next, verified) in [
        (Next::Tool, true),
        (Next::Stop, true),
        (Next::Tool, false),
        (Next::Stop, false),
    ] {
        let p = finding("lock-taken");
        let ledger = p.ledger_text();
        let go = p.scratch.join("go");
        let mut holder = hold_lock(&p.state_file(RESUMED, "lock"), &go);
        if !verified {
            let [(words, nth), ..] = p.verifying();
            p.arm(&words, nth, "fatal");
        }
        let said = p.start(RESUMED, "resume");
        assert_eq!(p.disarm(), !verified, "(control) the armed start");
        std::fs::remove_file(&go).unwrap();
        assert!(holder.wait().unwrap().success());
        if verified {
            let named = said.contains(&p.base[..7]);
            assert!(
                named && said.contains("so this start recorded nothing"),
                "{said}"
            );
            assert_eq!((p.kept_base(RESUMED), p.ledger_text()), (None, ledger));
        } else {
            p.is_held(Next::Start, &said, &ledger, "the lock is taken");
        }
        p.recovers(next, "a start that found the lock taken");
    }
}

/// Control 4, unavailable history: a ledger that cannot be read whole, or whose damage may be this
/// tree's last start, is not an empty one. The resumed start and what follows it are held, nothing
/// is written, and with the history back the earlier base is recorded.
#[test]
fn an_unreadable_or_malformed_history_holds() {
    let p = finding("history");
    let (file, text) = (p.ledger_file(), p.ledger_text());
    let own = p.root.join(".git/deep-diff-forge");
    let moved = p.root.join(".git/moved");
    let start = text.lines().last().unwrap();
    assert!(start.contains("\"kind\":\"start\""), "(control) {start}");
    let appended = |line: &str| format!("{text}{line}\n").into_bytes();
    let mut not_text = text.clone().into_bytes();
    not_text.extend_from_slice(b"\xff\n");
    let damaged = [
        ("not text", not_text),
        ("a cut line", appended(&start[..start.len() / 2])),
        ("a line that is no object", appended("[]")),
        ("a key given twice", appended("{\"v\":1,\"v\":1}")),
        (
            "a newer build's record",
            appended(&start.replace("\"v\":1", "\"v\":2")),
        ),
        ("a record with no version", appended("{\"kind\":\"start\"}")),
        ("an unknown kind", appended("{\"v\":1,\"kind\":\"begin\"}")),
        (
            "a start with no commit",
            appended(&start.replace(&p.base, "none")),
        ),
        (
            "a start with no tree",
            appended(&start.replace("worktree", "tree")),
        ),
    ];
    for (what, bytes) in &damaged {
        std::fs::write(&file, bytes).unwrap();
        for next in [Next::Start, Next::Tool, Next::Stop] {
            let said = p.next(next, RESUMED);
            let after = std::fs::read(&file).unwrap();
            std::fs::write(&file, &text).unwrap();
            p.is_held(next, &said, &text, &format!("{what}, {next:?}"));
            assert!(after == *bytes, "THE LEDGER was written to: {what}");
            std::fs::write(&file, bytes).unwrap();
        }
    }
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    let said = p.start(RESUMED, "resume");
    std::fs::remove_dir(&file).unwrap();
    std::fs::write(&file, &text).unwrap();
    p.is_held(Next::Start, &said, &text, "a directory");

    let long = std::fs::File::options().append(true).open(&file).unwrap();
    long.set_len((64 << 20) + 1).unwrap();
    let said = p.start(RESUMED, "resume");
    long.set_len(text.len() as u64).unwrap();
    p.is_held(Next::Start, &said, &text, "a ledger over its bound");

    std::fs::rename(&own, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &own).unwrap();
    let said = p.start(RESUMED, "resume");
    std::fs::remove_file(&own).unwrap();
    std::fs::rename(&moved, &own).unwrap();
    p.is_held(Next::Start, &said, &text, "the hooks' directory is a link");
    p.recovers(Next::Start, "after every damage");
}

/// Damage before this tree's last start cannot hide a later one: the earlier base is taken.
#[test]
fn damage_before_the_last_start_does_not_hold() {
    let p = finding("older-damage");
    let text = p.ledger_text();
    std::fs::write(p.ledger_file(), format!("{{\"v\":1,\"ki\n{text}")).unwrap();
    p.recovers(Next::Start, "older damage");
}

/// Where the project has an accepted policy (its first recorded commit has the file) a stop judges
/// under that one too, whatever the base: the scope of the finding's cost. The held start and its
/// recovery are the same there, and the stop then judges once, under the one policy that is both
/// the earlier base's and the accepted one: the key fails, and the loosened policy judges nothing.
#[test]
fn with_an_accepted_policy_the_recovered_session_is_judged_under_it() {
    let p = project("accepted", Some(STRICT), LOOSE, KEY);
    let ledger = p.ledger_text();
    let [(words, nth), ..] = p.verifying();
    p.arm(&words, nth, "fatal");
    let said = p.start(RESUMED, "resume");
    p.disarm();
    p.is_held(Next::Start, &said, &ledger, "the start");
    let said = p.next(Next::Stop, RESUMED);
    assert_eq!(p.kept_base(RESUMED).as_ref(), Some(&p.base), "{said}");
    let doc: Value = serde_json::from_str(&said).unwrap();
    assert_eq!(doc["decision"], "block", "{said}");
    assert!(!said.contains("HOLD (this stop is blocked)"), "{said}");
    let trees = p.trees();
    assert!(
        !trees.is_empty() && trees.iter().all(|(outcome, _)| outcome == "fail"),
        "{trees:?}"
    );
    let strict = deep_diff_forge_core::sha256_hex(STRICT.as_bytes());
    let under = p.judged_under();
    assert!(
        !under.is_empty() && under.iter().all(|policy| *policy == strict),
        "judged under another policy: {under:?}"
    );
}

/// The consequence the ruling states: Git's answer for a commit that is really gone is not told
/// from a failure, so a resumed session whose earlier base was removed from the repository is held
/// at each of its hooks, and so is the next resumed one; a new session (`startup`) is not, and a
/// session resumed after it begins from the new one's base.
#[test]
fn a_base_that_is_gone_holds_until_a_new_session() {
    let p = finding("gone");
    git(&p.root, &["checkout", "--quiet", "--orphan", "other"]);
    git(&p.root, &["commit", "--quiet", "-m", "another history"]);
    git(&p.root, &["branch", "-D", "main"]);
    git(&p.root, &["reflog", "expire", "--expire=now", "--all"]);
    git(&p.root, &["gc", "--quiet", "--prune=now"]);
    let there = Command::new("git")
        .current_dir(&p.root)
        .envs(ISOLATE)
        .args(["cat-file", "-e", &p.base])
        .stderr(Stdio::null())
        .status();
    assert!(!there.unwrap().success(), "(control) the base is there");
    let head = git(&p.root, &["rev-parse", "HEAD"]).trim().to_owned();
    let ledger = p.ledger_text();
    for next in [Next::Start, Next::Tool, Next::Stop, Next::Stop, Next::Start] {
        let said = p.next(next, RESUMED);
        p.is_held(next, &said, &ledger, &format!("{next:?}"));
    }
    let said = p.start("k3", "resume");
    assert!(said.contains(CAUSE), "another resumed session: {said}");
    let said = p.start("k2", "startup");
    assert!(!said.contains("HOLD"), "a new session: {said}");
    assert_eq!(p.kept_base("k2").as_ref(), Some(&head));
    // (the commit the ledger first recorded is gone too: a new session does not repair that)
    let stop = p.next(Next::Stop, "k2");
    assert!(stop.contains("UNJUDGED"), "a new session's stop: {stop}");
    let passed = p.trees().iter().any(|(outcome, _)| outcome == "pass");
    assert!(
        !passed,
        "A PASS beside a project whose first commit is gone"
    );
    let said = p.start("k3", "resume");
    assert!(!said.contains("HOLD"), "resumed after the new one: {said}");
    assert_eq!(p.kept_base("k3").as_ref(), Some(&head));
}

/// What a new session does beside a history that cannot be read (Vesper's answer 27, section 5):
/// its stops pass nothing. That is all this build does: the start still takes `HEAD` for its base
/// and says that the accepted policy cannot be read. It is no part of a resumed session's way, and
/// a later package may refuse the base too. Where only a line of the ledger is damaged the
/// session is judged as beside a whole one.
#[test]
fn a_new_session_beside_an_unreadable_history_passes_nothing() {
    for first in [None, Some(STRICT)] {
        for what in [
            "whole",
            "a cut line",
            "not text",
            "a directory",
            "removed",
            "a link",
        ] {
            let p = project("new", first, LOOSE, "const K: u8 = 1;\n");
            let (file, own) = (p.ledger_file(), p.root.join(".git/deep-diff-forge"));
            let mut bytes = p.ledger_text().into_bytes();
            match what {
                "a cut line" => bytes.extend_from_slice(b"{\"v\":1,\"kind\":\"sta\n"),
                "not text" => bytes.extend_from_slice(b"\xff\n"),
                _ => {}
            }
            std::fs::remove_file(&file).unwrap();
            match what {
                "a directory" => std::fs::create_dir(&file).unwrap(),
                "removed" => {}
                _ => std::fs::write(&file, &bytes).unwrap(),
            }
            if what == "a link" {
                std::fs::rename(&own, p.root.join(".git/moved")).unwrap();
                std::os::unix::fs::symlink(p.root.join(".git/moved"), &own).unwrap();
            }
            let start = p.start("k2", "startup");
            let stop = p.next(Next::Stop, "k2");
            let record = std::fs::read(&file).unwrap_or_default();
            let passed = String::from_utf8_lossy(&record).contains("\"outcome\":\"pass\"");
            let shown = format!(
                "{what}, accepted policy {}: {start} {stop}",
                first.is_some()
            );
            assert!(!start.contains("HOLD"), "{shown}");
            assert_eq!(p.kept_base("k2").as_ref(), Some(&p.head), "{shown}");
            let readable = matches!(what, "whole" | "a cut line");
            assert_eq!(passed, readable, "A PASS, or none: {shown}");
            assert_eq!(stop.contains("UNJUDGED"), !readable, "{shown}");
            let said = start.contains("accepted policy cannot be read");
            assert_eq!(said, !readable, "{shown}");
        }
    }
}
