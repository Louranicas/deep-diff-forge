//! `agent check` from the outside (F3, part 1): the judgement a stop gives the uncommitted
//! change, on demand, with the session's base and the installed judge; the session's state is
//! read and never written; a check beside a live stop leaves the stop's scratch alone. Real
//! repositories, a stand-in for the judge (the helpers are copied from `tests/agent_hook.rs`).
#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives real processes, the environment and wall-clock time"
)]

use deep_diff_forge_testkit::Scratch;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const ISOLATE: [(&str, &str); 2] = [
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
];

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(root)
        .envs(ISOLATE)
        .args([
            "-c",
            "user.name=ddf",
            "-c",
            "user.email=ddf@example.invalid",
        ])
        .args([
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

fn this_binary() -> PathBuf {
    std::fs::canonicalize(env!("CARGO_BIN_EXE_deep-diff-forge")).unwrap()
}

/// The binary, with `home` as its home, no project named by a client and no configuration of
/// the user or the system.
fn ddf(home: &Path, cwd: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"));
    command
        .current_dir(cwd)
        .envs(ISOLATE)
        .env("HOME", home)
        .env_remove("XDG_STATE_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("CLAUDE_PROJECT_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn finish(mut command: Command, stdin: &str) -> (i32, String, String) {
    let mut child = command.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

fn hook(home: &Path, event: &str, extra: &[&str], input: &Value) -> (i32, String, String) {
    let mut command = ddf(home, home);
    command
        .args(["agent", "hook", event, "--client", "claude"])
        .args(extra);
    finish(command, &input.to_string())
}

fn input(event: &str, cwd: &Path, session: &str) -> Value {
    json!({"hook_event_name": event, "session_id": session, "cwd": cwd,
           "stop_hook_active": false, "tool_name": "Bash"})
}

/// `agent check <args…>` run in `cwd`, with `path` as `PATH` when given.
fn check(home: &Path, cwd: &Path, args: &[&str], path: Option<&Path>) -> (i32, String, String) {
    let mut command = ddf(home, cwd);
    command.args(["agent", "check"]).args(args);
    if let Some(path) = path {
        command.env("PATH", format!("{}:/usr/bin:/bin", path.display()));
    }
    finish(command, "")
}

fn check_json(home: &Path, cwd: &Path, args: &[&str], path: Option<&Path>) -> Value {
    let mut all = vec!["--json"];
    all.extend_from_slice(args);
    let (code, stdout, stderr) = check(home, cwd, &all, path);
    assert_eq!((code, stderr.as_str()), (0, ""), "{stdout}");
    serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout:?}"))
}

/// A repository with one commit: a source file and a strict policy (`# strict`). The home of
/// its hooks is `scratch/home`.
fn repository(scratch: &Scratch) -> (PathBuf, PathBuf) {
    let home = scratch.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let root = scratch.join("repo");
    std::fs::create_dir(&root).unwrap();
    git(&root, &["init", "--quiet"]);
    std::fs::write(root.join("a.rs"), "fn a() {}\nfn b() {}\n").unwrap();
    std::fs::write(root.join("warden.toml"), "# strict\n").unwrap();
    git(&root, &["add", "--all"]);
    git(&root, &["commit", "--quiet", "-m", "base"]);
    (home, root)
}

/// The change every test makes: a silenced lint in `a.rs`.
fn silence_a_lint(root: &Path) {
    std::fs::write(
        root.join("a.rs"),
        "fn a() {}\n#[allow(dead_code)]\nfn b() {}\n",
    )
    .unwrap();
}

/// Write an executable script through a child process (a file this process had open for
/// writing can still be busy when another test thread forks: ETXTBSY).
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

/// A stand-in for forge-warden that prints a whole, sealed `forge-warden.verdict.v2` (as the
/// one of `tests/agent_hook.rs`). Its answer: `pass`, `fail`, or `policy` (fail when the policy
/// it is given says `# strict`, else pass). With `wait`, it first writes the directory of the
/// patch it was given to `wait/started` and waits, at most 20 seconds, for `wait/release`.
fn judge(path: &Path, answer: &str, wait: Option<&Path>) {
    judge_of("forge-warden.verdict.v2", path, answer, wait);
}

/// [`judge`] printing a document of the verdict schema `schema` (v3 reads as v2 where no claim
/// is bound and no rule is built in).
fn judge_of(schema: &str, path: &Path, answer: &str, wait: Option<&Path>) {
    const SCRIPT: &str = r#"#!/bin/sh
if [ "$1" = check ] && [ "$2" = --help ]; then cat "$0.help" 2>/dev/null; exit 0; fi
policy=; patch=; ranker=; repo=; base=; head=
while [ $# -gt 0 ]; do
  case "$1" in
    --policy) policy="$2";; --patch) patch="$2";; --ranker) ranker="$2";;
    --repo) repo="$2";; --base) base="$2";; --head) head="$2";;
  esac
  shift
done
wait='@WAIT@'
if [ -n "$wait" ]; then
  dirname "$patch" > "$wait/started.part" && mv "$wait/started.part" "$wait/started"
  n=0; while [ ! -e "$wait/release" ] && [ $n -lt 200 ]; do sleep 0.1; n=$((n+1)); done
fi
code=0
case '@ANSWER@' in
  fail) code=7;;
  policy) if grep -q '^# strict' "$policy"; then code=7; fi;;
  marked) if grep -q '^+#\[allow' "$patch"; then code=7; fi;;
  hold) code=8;;
  unreadable) printf 'not a verdict\n'; exit 7;;
esac
sum() { if command -v sha256sum >/dev/null 2>&1; then sha256sum < "$1"; else shasum -a 256 < "$1"; fi | cut -d' ' -f1; }
sum "$patch" >> "$0.patches"
if [ '@ANSWER@' = admit ]; then
  if [ "$(sum "$ranker")" != "$(cat "$0.admit")" ]; then
    echo '{"name":"invalid_input","message":"the policy does not admit this ranker"}' >&2; exit 4
  fi
  if grep -q '^+#\[allow' "$patch"; then code=7; fi
fi
sev=fail
if [ "$code" = 7 ]; then said=fail; name=policy_fail; action=change_input; counts='"passed":0,"waived":0,"held":0,"failed":1'
elif [ "$code" = 8 ]; then said=hold; name=policy_hold; action=review_evidence; sev=hold; counts='"passed":0,"waived":0,"held":1,"failed":0'
else said=pass; name=pass; action=proceed; counts='"passed":1,"waived":0,"held":0,"failed":0'; fi
p="$(sum "$policy")"; f="$(sum "$patch")"; r="$(sum "$ranker")"
seals="{\"policy_sha256\":\"$p\",\"rank_sha256\":\"$f\",\"patch_sha256\":\"$f\",\"patch_facts_sha256\":null,\"provenance\":\"produced\",\"ranked_by\":{\"version\":\"stand-in\",\"sha256\":\"$r\"},\"git\":{\"path\":\"/usr/bin/git\",\"version\":\"git version 2.56.0\",\"sha256\":\"$p\",\"admission\":\"approved\",\"allowlist_sha256\":\"$f\"}}"
if [ -n "$repo" ]; then echo "$base..$head" >> "$0.bound"; seals="${seals%\}},\"claims\":{\"base\":\"$base\",\"head\":\"$head\",\"merge_base\":\"$base\",\"verified\":true}}"; fi
sed -e "s/\"@VERDICT@\"/\"$said\"/g" -e "s/\"@CODE@\"/$code/" -e "s/\"@NAME@\"/\"$name\"/" \
    -e "s/\"@ACTION@\"/\"$action\"/" -e "s|\"@SEALS@\"|$seals|" -e "s/\"@COUNTS@\":0/$counts/" -e "s/\"@SEVERITY@\"/\"$sev\"/" <<'VERDICT'
@VERDICT_DOCUMENT@
VERDICT
exit "$code"
"#;
    let verdict = json!({
        "schema": schema,
        "tool": {"name": "forge-warden", "version": "0.2.0"},
        "evaluated_on": "2026-11-14",
        "seals": "@SEALS@",
        "verdict": "@VERDICT@",
        "exit": {"code": "@CODE@", "name": "@NAME@", "action": "@ACTION@"},
        "summary": {"files": 1, "rules": 1, "@COUNTS@": 0},
        "rules": [{"id": "no-silent-suppression", "kind": "forbid_signal", "severity": "@SEVERITY@",
                   "outcome": "@VERDICT@", "why": "A silenced check hides the next real bug.",
                   "violations": [{"signal": "check_suppressed", "path": "a.rs", "message": "m"}]}],
        "expired_waivers": [], "unused_waivers": [], "notes": [],
    });
    let wait = wait
        .map(|dir| dir.display().to_string())
        .unwrap_or_default();
    write_program(
        path,
        &SCRIPT
            .replace("@WAIT@", &wait)
            .replace("@ANSWER@", answer)
            .replace("@VERDICT_DOCUMENT@", &verdict.to_string()),
    );
}

/// The user's Claude Code settings in `home`, registering the stop hook `agent setup --hooks`
/// prints for this binary and `judge`.
fn install(home: &Path, judge: &Path) {
    install_with(home, judge, None);
}

/// [`install`], the stop command naming `--ranker-dir` when given.
fn install_with(home: &Path, judge: &Path, ranker_dir: Option<&Path>) {
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    let rankers = ranker_dir.map_or_else(String::new, |dir| {
        format!(" --ranker-dir '{}'", dir.display())
    });
    let stop = format!(
        "'{}' agent hook stop --client claude --judge '{}'{rankers}",
        this_binary().display(),
        std::fs::canonicalize(judge).unwrap().display()
    );
    let settings = json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": stop}]}]}});
    std::fs::write(home.join(".claude/settings.json"), settings.to_string()).unwrap();
}

/// Every file of the hooks' state directory: its name, then its bytes' SHA-256, size, mode,
/// inode, and modification and change times to the nanosecond.
fn state_listing(home: &Path) -> BTreeMap<String, String> {
    use std::os::unix::fs::MetadataExt as _;
    let dir = home.join(".local/state/deep-diff-forge/hooks");
    let mut listing = BTreeMap::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let entry = entry.unwrap();
        let meta = entry.metadata().unwrap();
        let bytes = std::fs::read(entry.path()).unwrap_or_default();
        listing.insert(
            entry.file_name().to_string_lossy().into_owned(),
            format!(
                "{} {} {:o} {} {}.{} {}.{}",
                deep_diff_forge_core::sha256_hex(&bytes),
                meta.len(),
                meta.mode(),
                meta.ino(),
                meta.mtime(),
                meta.mtime_nsec(),
                meta.ctime(),
                meta.ctime_nsec()
            ),
        );
    }
    let dir_meta = std::fs::metadata(&dir).unwrap();
    listing.insert(
        ".".to_owned(),
        format!(
            "{}.{} {}.{}",
            dir_meta.mtime(),
            dir_meta.mtime_nsec(),
            dir_meta.ctime(),
            dir_meta.ctime_nsec()
        ),
    );
    listing
}

/// F3.b: the command's usage, the options this build refuses, and the schema of its
/// document, which `docs/reference/output-and-exit-codes.md` names.
#[test]
fn agent_check_says_its_usage_and_names_its_schema() {
    let scratch = Scratch::new("agent-check-usage");
    let home = scratch.join("home");
    let outside = scratch.join("outside");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let usage = "deep-diff-forge agent check [--session ID | --base REV] [--range A..B] [--judge PATH] [--policy NAME] [--ranker-dir DIR] [--require-pass] [--json]";
    let (code, _, stderr) = finish(
        {
            let mut command = ddf(&home, &outside);
            command.arg("agent");
            command
        },
        "",
    );
    assert_eq!(code, 2);
    assert!(stderr.contains(usage), "{stderr}");
    for (args, said) in [
        (
            &["--session", "s", "--base", "HEAD"][..],
            "exclude each other",
        ),
        (&["--teleport"][..], "--teleport"),
    ] {
        let (code, stdout, stderr) = check(&home, &outside, args, None);
        assert_eq!((code, stdout.as_str()), (2, ""), "{args:?}: {stderr}");
        assert!(
            stderr.contains(said) && stderr.contains(usage),
            "{args:?}: {stderr}"
        );
    }
    let (code, stdout, _) = check(&home, &outside, &["--help"], None);
    assert_eq!(code, 0);
    assert!(
        stdout.contains("check [--session ID | --base REV]"),
        "{stdout}"
    );
    // outside any repository: the document, with the reason, and no unit
    let mut command = ddf(&home, &outside);
    command
        .args(["agent", "check", "--json"])
        .env("GIT_CEILING_DIRECTORIES", scratch.join(""));
    let (code, stdout, stderr) = finish(command, "");
    assert_eq!((code, stderr.as_str()), (0, ""));
    let doc: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(doc["schema"], "deep-diff-forge.agent-check.v0");
    assert_eq!(doc["units"], json!([]));
    assert!(
        doc["unjudged"]
            .as_str()
            .is_some_and(|why| why.contains("not in a Git repository")),
        "{doc}"
    );
    assert_eq!(doc["stop"]["whole_answer"], false);
    let table = include_str!("../../../docs/reference/output-and-exit-codes.md");
    assert!(
        table.contains("`agent check --json`")
            && table.contains("`deep-diff-forge.agent-check.v0`"),
        "the schema row is missing"
    );
}

/// F3.c: with `--session`, the policy is the one at the base the session recorded, and the
/// judge is the one the registered Stop hook names, not one on `PATH`. A committed loosening
/// of the policy and a passing judge on `PATH` leave the check where the stop is: FAIL.
#[test]
fn check_uses_the_session_base_and_the_installed_judge() {
    let scratch = Scratch::new("agent-check-installed");
    let (home, root) = repository(&scratch);
    let installed = scratch.join("installed-judge");
    judge(&installed, "policy", None);
    install(&home, &installed);
    // what PATH holds: a judge that passes everything
    let bin = scratch.join("bin");
    std::fs::create_dir(&bin).unwrap();
    judge(&bin.join("forge-warden"), "pass", None);
    let (code, _, stderr) = hook(
        &home,
        "session-start",
        &[],
        &input("SessionStart", &root, "s1"),
    );
    assert_eq!((code, stderr.as_str()), (0, ""));
    let base = git(&root, &["rev-parse", "HEAD"]).trim().to_owned();
    std::fs::write(root.join("warden.toml"), "# loosened\n").unwrap();
    git(&root, &["commit", "--quiet", "-am", "loosen the policy"]);
    silence_a_lint(&root);

    let (code, stdout, _) = hook(
        &home,
        "stop",
        &["--judge", installed.to_str().unwrap()],
        &input("Stop", &root, "s1"),
    );
    assert_eq!(code, 0);
    assert!(
        stdout.contains("\"decision\":\"block\""),
        "the stop did not block: {stdout}"
    );

    let doc = check_json(&home, &root, &["--session", "s1"], Some(&bin));
    let outcome = &doc["units"][0]["outcome"];
    assert_eq!(
        outcome, "fail",
        "check says {outcome} where the stop blocked: {doc}"
    );
    assert_eq!(doc["base"], json!({"commit": base, "from": "session"}));
    assert_eq!(
        doc["judge"]["program"],
        std::fs::canonicalize(&installed).unwrap().to_str().unwrap()
    );
    assert_eq!(doc["stop"]["same_inputs"], true, "{doc}");
    assert_eq!(doc["units"][0]["rules"][0]["id"], "no-silent-suppression");
    let (_, text, _) = check(&home, &root, &["--session", "s1"], Some(&bin));
    assert!(text.starts_with("The uncommitted change: FAIL\n"), "{text}");
    // (the session's one commit, the loosening, is judged too: every unit the stop answers for)
    assert_eq!(doc["units"][1]["unit"], "commit", "{doc}");
    assert_eq!(doc["stop"]["whole_answer"], true, "{doc}");
    assert!(
        text.contains("The check found no tracked difference between its units and inputs and those of a stop of this session."),
        "{text}"
    );

    // Without a session the base is HEAD, whose policy is the loosened one: the check says
    // which base and judge it used and claims no equality.
    let doc = check_json(&home, &root, &[], Some(&bin));
    assert_eq!(doc["units"][0]["outcome"], "pass", "{doc}");
    assert_eq!(doc["base"]["from"], "HEAD");
    assert_eq!(doc["stop"]["same_inputs"], false);
    let (_, text, _) = check(&home, &root, &[], Some(&bin));
    assert!(!text.contains("Judged with what a stop"), "{text}");
    assert!(text.contains("Not as the stop: no session"), "{text}");

    // A judge named here that is not the Stop hook's is said, and the inputs are not the stop's.
    let doc = check_json(
        &home,
        &root,
        &[
            "--session",
            "s1",
            "--judge",
            bin.join("forge-warden").to_str().unwrap(),
        ],
        None,
    );
    assert_eq!(doc["stop"]["same_inputs"], false, "{doc}");
    assert_eq!(
        doc["stop"]["differences"][0],
        "--judge is not the registered Stop hook's"
    );

    // No registered Stop hook and no --judge: nothing is looked up on PATH.
    std::fs::remove_file(home.join(".claude/settings.json")).unwrap();
    // (since the second part: a check with no judge stages nothing and has no unit)
    let doc = check_json(&home, &root, &["--session", "s1"], Some(&bin));
    assert_eq!(doc["units"], json!([]), "{doc}");
    assert!(
        doc["unjudged"]
            .as_str()
            .is_some_and(|why| why.starts_with("no judge")),
        "{doc}"
    );
}

/// F3.c: the session's state is read and never written: every file of the state directory,
/// and the directory itself, are byte for byte and time for time what they were.
#[test]
fn check_leaves_the_session_state_byte_identical() {
    let scratch = Scratch::new("agent-check-read-only");
    let (home, root) = repository(&scratch);
    let installed = scratch.join("installed-judge");
    judge(&installed, "fail", None);
    install(&home, &installed);
    let (code, _, _) = hook(
        &home,
        "session-start",
        &[],
        &input("SessionStart", &root, "s1"),
    );
    assert_eq!(code, 0);
    // a commit of the session (answered by the stop: the file of judged commits), a staged
    // change and an uncommitted one
    std::fs::write(root.join("c.rs"), "fn c() {}\n").unwrap();
    git(&root, &["add", "c.rs"]);
    git(
        &root,
        &["commit", "--quiet", "-m", "a commit of the session"],
    );
    std::fs::write(root.join("s.rs"), "fn s() {}\n").unwrap();
    git(&root, &["add", "s.rs"]);
    silence_a_lint(&root);
    let (_, stdout, _) = hook(
        &home,
        "stop",
        &["--judge", installed.to_str().unwrap()],
        &input("Stop", &root, "s1"),
    );
    assert!(stdout.contains("\"decision\":\"block\""), "{stdout}");
    let before = state_listing(&home);
    for kind in ["json", "tips", "judged", "lock"] {
        assert!(
            before
                .keys()
                .any(|name| Path::new(name).extension().is_some_and(|e| e == kind)),
            "no .{kind} file: {before:?}"
        );
    }
    // (times are compared to the nanosecond: a write within the same tick still changes ctime)
    std::thread::sleep(Duration::from_millis(20));
    let ledger = root.join(".git/deep-diff-forge/ledger.jsonl");
    let lines = |file: &Path| -> Vec<Value> {
        std::fs::read_to_string(file)
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    };
    let recorded = lines(&ledger);
    let doc = check_json(&home, &root, &["--session", "s1"], None);
    assert_eq!(doc["units"][0]["outcome"], "fail", "{doc}");
    assert_eq!(doc["units"][2]["unit"], "commit", "{doc}");
    let _ = check(&home, &root, &["--session", "s1"], None);
    let _ = check(
        &home,
        &root,
        &["--session", "s1", "--range", "HEAD~1..HEAD"],
        None,
    );
    let _ = check(&home, &root, &["--session", "another"], None);
    assert_eq!(
        state_listing(&home),
        before,
        "agent check changed the session's state"
    );
    // F11: the ledger is the one file a check of a session grows: one record for each of the
    // three runs of s1 that had a judge (the session "another" has no state: nothing judged),
    // and the stop after them says how many there were
    let now = lines(&ledger);
    assert_eq!(
        now[..recorded.len()],
        recorded[..],
        "the ledger was rewritten"
    );
    let key = &deep_diff_forge_core::sha256_hex(b"s1")[..16];
    let added = &now[recorded.len()..];
    assert_eq!(added.len(), 3, "{added:?}");
    for record in added {
        assert_eq!(
            (&record["kind"], &record["session"], &record["failed"]),
            (&json!("check"), &json!(key), &json!(record["units"])),
            "{record}"
        );
    }
    let (_, stdout, _) = hook(
        &home,
        "stop",
        &["--judge", installed.to_str().unwrap()],
        &input("Stop", &root, "s1"),
    );
    let after = lines(&ledger);
    let stop = after.last().unwrap_or_else(|| panic!("{stdout}"));
    assert_eq!(stop["kind"], "stop", "{stop}");
    assert_eq!(
        stop["agent_checks"],
        json!({"runs": 3, "failed": 3}),
        "{stop}"
    );
}

/// Ends the stop it holds if the test ends before the stop does.
struct Running(std::process::Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// F3.a: a check run in another PID namespace (a container) beside a live stop. The scratch
/// directory of a hook was named by its process id and removed by the next hook when `/proc`
/// had no such id: in another namespace `/proc` has none of the stop's, so the check removed
/// the stop's scratch in the middle of its judging. A scratch directory is owned by a lock now.
#[test]
fn a_check_in_another_pid_namespace_leaves_a_live_stop_s_scratch() {
    let namespaces = Command::new("unshare")
        .args([
            "--user",
            "--map-root-user",
            "--pid",
            "--fork",
            "--mount-proc",
            "true",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !namespaces {
        eprintln!("SKIPPED: user and PID namespaces cannot be made here (unshare)");
        return;
    }
    let scratch = Scratch::new("agent-check-pid-namespace");
    let (home, root) = repository(&scratch);
    let (slow, fast, wait) = (
        scratch.join("slow-judge"),
        scratch.join("judge"),
        scratch.join("wait"),
    );
    std::fs::create_dir(&wait).unwrap();
    judge(&slow, "fail", Some(&wait));
    judge(&fast, "pass", None);
    let (code, _, _) = hook(
        &home,
        "session-start",
        &[],
        &input("SessionStart", &root, "s1"),
    );
    assert_eq!(code, 0);
    silence_a_lint(&root);

    let (mut stop, stops) = a_stop_that_waits(&home, &root, &slow, &wait);

    let mut command = Command::new("unshare");
    command
        .args([
            "--user",
            "--map-root-user",
            "--pid",
            "--fork",
            "--mount-proc",
        ])
        .arg(this_binary())
        .args([
            "agent",
            "check",
            "--json",
            "--judge",
            fast.to_str().unwrap(),
        ])
        .current_dir(&root)
        .envs(ISOLATE)
        .env("HOME", &home)
        .env_remove("XDG_STATE_HOME")
        .env_remove("CLAUDE_PROJECT_DIR")
        .stdin(Stdio::null());
    let out = command.output().unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stderr)));
    assert_eq!(doc["units"][0]["outcome"], "pass", "{doc}");
    assert!(
        stops.is_dir(),
        "a check in another PID namespace removed the live stop's scratch directory {}",
        stops.display()
    );

    let out = released(&mut stop, &wait);
    assert!(
        out.contains("\"decision\":\"block\""),
        "the stop's outcome changed: {out}"
    );
    assert!(!stops.exists(), "the stop left its scratch directory");
}

/// A stop of session `s1` started in the background with the judge `slow`, once that judge
/// has started: the stop, and its scratch directory (where the judge was given its patch).
fn a_stop_that_waits(home: &Path, root: &Path, slow: &Path, wait: &Path) -> (Running, PathBuf) {
    let mut command = ddf(home, home);
    command.args([
        "agent",
        "hook",
        "stop",
        "--client",
        "claude",
        "--judge",
        slow.to_str().unwrap(),
    ]);
    let mut stop = Running(command.spawn().unwrap());
    stop.0
        .stdin
        .take()
        .unwrap()
        .write_all(input("Stop", root, "s1").to_string().as_bytes())
        .unwrap();
    let started = wait.join("started");
    let until = Instant::now() + Duration::from_secs(20);
    while !started.exists() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
    }
    // the judge is given its patch in the stop's scratch directory
    let stops = PathBuf::from(
        std::fs::read_to_string(&started)
            .expect("the stop's judge did not start")
            .trim(),
    );
    let name = stops.file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        name.starts_with("tmp-") && stops.is_dir(),
        "{}",
        stops.display()
    );
    (stop, stops)
}

/// Let the waiting judge of `stop` answer, and what the stop then printed.
fn released(stop: &mut Running, wait: &Path) -> String {
    std::fs::write(wait.join("release"), "").unwrap();
    let Running(child) = stop;
    let until = Instant::now() + Duration::from_secs(40);
    while child.try_wait().unwrap().is_none() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut stdout = String::new();
    std::io::Read::read_to_string(child.stdout.as_mut().unwrap(), &mut stdout).unwrap();
    stdout
}

/// The index file's SHA-256 and `git status --porcelain=v2` of `root`, in that order: the index
/// is read first, before `git status` can refresh it.
fn index_and_status(root: &Path) -> (String, String) {
    let index = deep_diff_forge_core::sha256_hex(&std::fs::read(root.join(".git/index")).unwrap());
    (index, git(root, &["status", "--porcelain=v2"]))
}

/// Part 1's probe by the coordinator: a check with no judge left an empty `.git/deep-diff-forge/`.
/// A check that cannot judge makes nothing; one that judges removes its scratch and the hooks'
/// directory when it made it and left it empty; neither changes the index or the working tree.
#[test]
fn a_check_leaves_nothing_behind_and_changes_neither_index_nor_tree() {
    let scratch = Scratch::new("agent-check-leaves-nothing");
    let (home, root) = repository(&scratch);
    let fast = scratch.join("judge");
    judge(&fast, "fail", None);
    silence_a_lint(&root);
    std::fs::write(root.join("new.rs"), "fn n() {}\n").unwrap();
    git(&root, &["add", "new.rs"]);
    let _ = index_and_status(&root); // (a first `git status` may refresh the index)
    let before = index_and_status(&root);
    let own = root.join(".git/deep-diff-forge");

    // no hook registered and no --judge: nothing is staged, nothing is made
    let doc = check_json(&home, &root, &[], None);
    assert_eq!(doc["units"], json!([]), "{doc}");
    assert!(
        doc["unjudged"]
            .as_str()
            .is_some_and(|why| why.starts_with("no judge")),
        "{doc}"
    );
    assert!(
        !own.exists(),
        "a check that cannot judge made {}",
        own.display()
    );

    // with a judge: judged, and its scratch and the directory it made are gone again; a
    // check without a session records nothing in the project's ledger (F11)
    let doc = check_json(&home, &root, &["--judge", fast.to_str().unwrap()], None);
    assert_eq!(doc["ledger"], Value::Null, "{doc}");
    assert_eq!(doc["units"][0]["outcome"], "fail", "{doc}");
    assert!(!own.exists(), "a check left {} behind", own.display());
    assert_eq!(
        index_and_status(&root),
        before,
        "a check changed the index or the working tree"
    );

    // a directory that was there stays, and holds no scratch of the check
    std::fs::create_dir(&own).unwrap();
    let _ = check_json(&home, &root, &["--judge", fast.to_str().unwrap()], None);
    assert!(own.is_dir(), "a check removed a directory it did not make");
    assert_eq!(std::fs::read_dir(&own).unwrap().count(), 0);
}

/// What a stop decided, as a check names an outcome: a block is `fail`, a HOLD message `hold`,
/// silence `pass`.
fn stop_outcome(stdout: &str) -> &'static str {
    if stdout.contains("\"decision\":\"block\"") {
        "fail"
    } else if stdout.contains("HOLD.") {
        "hold"
    } else if stdout.trim().is_empty() {
        "pass"
    } else {
        "other"
    }
}

/// A session `s1` in a new repository whose Stop hook names a stand-in judge of `schema` that
/// gives `answer`; `change` then makes the session's work. The stop's output, and the check's
/// document with `--session s1`.
fn stop_and_check(schema: &str, answer: &str, change: impl FnOnce(&Path)) -> (String, Value) {
    let scratch = Scratch::new("agent-check-equal");
    let (home, root) = repository(&scratch);
    let judge_path = scratch.join("judge");
    judge_of(schema, &judge_path, answer, None);
    install(&home, &judge_path);
    let (code, _, _) = hook(
        &home,
        "session-start",
        &[],
        &input("SessionStart", &root, "s1"),
    );
    assert_eq!(code, 0);
    change(&root);
    let (_, stdout, _) = hook(
        &home,
        "stop",
        &["--judge", judge_path.to_str().unwrap()],
        &input("Stop", &root, "s1"),
    );
    (stdout, check_json(&home, &root, &["--session", "s1"], None))
}

/// F3.d: on the same tree each unit's answer under `agent check --session` is the stop's
/// decision, for verdict v2 and v3, PASS, HOLD, FAIL and an exit 7 whose document cannot be
/// read, and for a staged change the tree no longer has; every unit was judged, so the check
/// says it found no tracked difference from the stop (0.11.2; it said "Equal to the stop in its
/// units and inputs" until lane C3's closing).
#[test]
fn check_equals_the_stop_on_the_same_tree() {
    let v2 = "forge-warden.verdict.v2";
    let v3 = "forge-warden.verdict.v3";
    for (schema, answer) in [
        (v2, "pass"),
        (v2, "hold"),
        (v2, "fail"),
        (v2, "unreadable"),
        (v3, "hold"),
        (v3, "fail"),
    ] {
        let (stop, doc) = stop_and_check(schema, answer, silence_a_lint);
        let units = doc["units"].as_array().unwrap();
        assert_eq!(units.len(), 1, "{schema} {answer}: {doc}");
        assert_eq!(units[0]["unit"], "uncommitted", "{doc}");
        assert_eq!(
            units[0]["outcome"],
            stop_outcome(&stop),
            "{schema} {answer}: the check is not the stop: {stop} / {doc}"
        );
        assert_eq!(doc["stop"]["whole_answer"], true, "{doc}");
    }
    // staged, then repaired in the working tree without `git add`: the staged change is the unit
    let (stop, doc) = stop_and_check(v2, "marked", |root| {
        silence_a_lint(root);
        git(root, &["add", "a.rs"]);
        std::fs::write(root.join("a.rs"), "fn a() {}\nfn b() {}\n").unwrap();
    });
    assert_eq!(stop_outcome(&stop), "fail", "{stop}");
    assert_eq!(
        doc["units"],
        json!([doc["units"][0].clone()]),
        "one unit: {doc}"
    );
    assert_eq!(doc["units"][0]["unit"], "staged", "{doc}");
    assert_eq!(doc["units"][0]["outcome"], "fail", "{doc}");
}

/// F3.d: each commit is judged by its own patch: a session of two commits, the second failing,
/// gives two units that agree with the stop; a range of one of them is one unit and the check
/// no longer says it found no tracked difference (until lane C3's closing: "This is not the
/// stop's whole answer"); a range that is not one line, or that holds a commit from
/// before the session, is refused.
#[test]
#[expect(clippy::too_many_lines, reason = "one session, its ranges in turn")]
fn a_range_is_judged_commit_by_commit() {
    let scratch = Scratch::new("agent-check-range");
    let (home, root) = repository(&scratch);
    std::fs::write(root.join("c.rs"), "fn c() {}\n").unwrap();
    git(&root, &["add", "c.rs"]);
    git(&root, &["commit", "--quiet", "-m", "before the session"]);
    let marked = scratch.join("judge");
    judge(&marked, "marked", None);
    install(&home, &marked);
    let (code, _, _) = hook(
        &home,
        "session-start",
        &[],
        &input("SessionStart", &root, "s1"),
    );
    assert_eq!(code, 0);
    std::fs::write(root.join("c.rs"), "fn c() {}\nfn d() {}\n").unwrap();
    git(&root, &["commit", "--quiet", "-am", "passes"]);
    silence_a_lint(&root);
    git(&root, &["commit", "--quiet", "-am", "fails"]);
    let (_, stop, _) = hook(
        &home,
        "stop",
        &["--judge", marked.to_str().unwrap()],
        &input("Stop", &root, "s1"),
    );
    assert_eq!(stop_outcome(&stop), "fail", "{stop}");
    let outcomes = |doc: &Value| -> Vec<(String, String)> {
        doc["units"]
            .as_array()
            .unwrap()
            .iter()
            .map(|u| {
                (
                    u["unit"].as_str().unwrap().to_owned(),
                    u["outcome"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    };
    let two = vec![
        ("commit".to_owned(), "pass".to_owned()),
        ("commit".to_owned(), "fail".to_owned()),
    ];
    let doc = check_json(&home, &root, &["--session", "s1"], None);
    assert_eq!(outcomes(&doc), two, "{doc}");
    assert_eq!(doc["stop"]["whole_answer"], true, "{doc}");
    let doc = check_json(
        &home,
        &root,
        &["--session", "s1", "--range", "HEAD~2..HEAD"],
        None,
    );
    assert_eq!(
        outcomes(&doc),
        two,
        "the range is not judged commit by commit: {doc}"
    );
    let (_, text, _) = check(
        &home,
        &root,
        &["--session", "s1", "--range", "HEAD~2..HEAD"],
        None,
    );
    assert!(
        text.contains("The check found no tracked difference between its units and inputs and those of a stop of this session."),
        "{text}"
    );

    let doc = check_json(
        &home,
        &root,
        &["--session", "s1", "--range", "HEAD~1..HEAD"],
        None,
    );
    assert_eq!(outcomes(&doc), two[1..].to_vec(), "{doc}");
    assert_eq!(doc["stop"]["whole_answer"], false, "{doc}");
    assert_eq!(
        doc["stop"]["differences"][0],
        "1 of the session's 2 commits were not judged here (the range leaves them out)"
    );
    let (_, text, _) = check(
        &home,
        &root,
        &["--session", "s1", "--range", "HEAD~1..HEAD"],
        None,
    );
    assert!(!text.contains("The check found no tracked difference between its units and inputs and those of a stop of this session."), "{text}");
    assert!(
        text.contains(
            "The check could not establish that its units and inputs match a stop of this session."
        ),
        "{text}"
    );

    // a commit from before the session
    let doc = check_json(
        &home,
        &root,
        &["--session", "s1", "--range", "HEAD~3..HEAD"],
        None,
    );
    assert!(
        doc["unjudged"]
            .as_str()
            .is_some_and(|why| why.contains("does not judge")),
        "{doc}"
    );
    // not one line: a merge brings in a commit of another branch
    git(&root, &["switch", "--quiet", "-c", "side", "HEAD~2"]);
    std::fs::write(root.join("s.rs"), "fn s() {}\n").unwrap();
    git(&root, &["add", "s.rs"]);
    git(&root, &["commit", "--quiet", "-m", "side"]);
    git(&root, &["switch", "--quiet", "main"]);
    git(&root, &["merge", "--quiet", "--no-ff", "--no-edit", "side"]);
    let doc = check_json(
        &home,
        &root,
        &["--session", "s1", "--range", "HEAD~1..HEAD"],
        None,
    );
    assert!(
        doc["unjudged"]
            .as_str()
            .is_some_and(|why| why.contains("not one line")),
        "{doc}"
    );
}

/// The digests of the patches the stand-in judge at `judge` was given since this was last
/// asked, each once, in order; the log is emptied.
fn patches_given(judge: &Path) -> Vec<String> {
    let log = PathBuf::from(format!("{}.patches", judge.display()));
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    std::fs::write(&log, "").unwrap();
    let mut seen: Vec<String> = text.lines().map(str::to_owned).collect();
    seen.sort();
    seen.dedup();
    seen
}

/// F3.d, the stop and the check read the same units of the same tree: the judge is given the
/// same patches, byte for byte (by digest), by a stop and by `agent check --session`, for a
/// session with two commits, a staged change and an uncommitted change that differs from it.
#[test]
fn a_check_gives_the_judge_the_patches_a_stop_gives() {
    let scratch = Scratch::new("agent-check-same-patches");
    let (home, root) = repository(&scratch);
    let marked = scratch.join("judge");
    judge(&marked, "marked", None);
    install(&home, &marked);
    let (code, _, _) = hook(
        &home,
        "session-start",
        &[],
        &input("SessionStart", &root, "s1"),
    );
    assert_eq!(code, 0);
    std::fs::write(root.join("c.rs"), "fn c() {}\n").unwrap();
    git(&root, &["add", "c.rs"]);
    git(&root, &["commit", "--quiet", "-m", "passes"]);
    silence_a_lint(&root);
    git(&root, &["commit", "--quiet", "-am", "fails"]);
    std::fs::write(root.join("e.rs"), "fn e() {}\n").unwrap();
    git(&root, &["add", "e.rs"]);
    std::fs::write(root.join("e.rs"), "fn e() {}\nfn f() {}\n").unwrap();
    let _ = patches_given(&marked);
    let (_, stop, _) = hook(
        &home,
        "stop",
        &["--judge", marked.to_str().unwrap()],
        &input("Stop", &root, "s1"),
    );
    assert_eq!(stop_outcome(&stop), "fail", "{stop}");
    let by_stop = patches_given(&marked);
    assert_eq!(
        by_stop.len(),
        4,
        "the tree, the index and two commits: {by_stop:?}"
    );
    let doc = check_json(&home, &root, &["--session", "s1"], None);
    assert_eq!(doc["units"].as_array().map(Vec::len), Some(4), "{doc}");
    assert_eq!(
        patches_given(&marked),
        by_stop,
        "the check gave the judge other patches than the stop: {doc}"
    );
}

/// S3.25.b, ruling 6: `agent check` judges a commit as a stop does: a commit with one parent in
/// bound mode (`--repo`, `--base` its parent, `--head` it) when the judge's usage names
/// `--repo`, the uncommitted change without.
#[test]
fn a_check_judges_a_commit_in_bound_mode_as_a_stop_does() {
    let scratch = Scratch::new("agent-check-bound");
    let (home, root) = repository(&scratch);
    let bound = scratch.join("judge");
    judge_of("forge-warden.verdict.v3", &bound, "pass", None);
    std::fs::write(
        scratch.join("judge.help"),
        "      --repo <DIR>     Bound mode\n",
    )
    .unwrap();
    install(&home, &bound);
    let (code, _, _) = hook(
        &home,
        "session-start",
        &[],
        &input("SessionStart", &root, "s1"),
    );
    assert_eq!(code, 0);
    for name in ["c", "d"] {
        std::fs::write(
            root.join(format!("{name}.rs")),
            format!("fn {name}() {{}}\n"),
        )
        .unwrap();
        git(&root, &["add", "--all"]);
        git(&root, &["commit", "--quiet", "-m", name]);
    }
    std::fs::write(root.join("e.rs"), "fn e() {}\n").unwrap();
    let pairs = format!(
        "{}..{}\n{}..{}\n",
        git(&root, &["rev-parse", "HEAD~2"]).trim(),
        git(&root, &["rev-parse", "HEAD~1"]).trim(),
        git(&root, &["rev-parse", "HEAD~1"]).trim(),
        git(&root, &["rev-parse", "HEAD"]).trim(),
    );
    let log = scratch.join("judge.bound");
    let (_, stop, _) = hook(
        &home,
        "stop",
        &["--judge", bound.to_str().unwrap()],
        &input("Stop", &root, "s1"),
    );
    assert_eq!(stop_outcome(&stop), "pass", "{stop}");
    assert_eq!(std::fs::read_to_string(&log).unwrap(), pairs, "{stop}");
    std::fs::write(&log, "").unwrap();
    let doc = check_json(&home, &root, &["--session", "s1"], None);
    assert_eq!(doc["units"].as_array().map(Vec::len), Some(3), "{doc}");
    assert_eq!(std::fs::read_to_string(&log).unwrap(), pairs, "{doc}");
}

/// F3.e: `--require-pass` exits 7 through the one door when there is no unit (a clean
/// checkout with no session: the vacuous pass) and when a unit is not a pass; the document is
/// printed first. A passing unit without a session exited 0 until 0.11.1; since lane C3 of 0.11.2
/// it exits 7 too, by its own reason: a check without a session always finds a tracked difference.
#[test]
fn require_pass_refuses_when_there_is_no_unit() {
    let scratch = Scratch::new("agent-check-require-pass");
    let (home, root) = repository(&scratch);
    let marked = scratch.join("judge");
    judge(&marked, "marked", None);
    let judge_arg = marked.to_str().unwrap();
    let (code, stdout, stderr) = check(
        &home,
        &root,
        &["--json", "--require-pass", "--judge", judge_arg],
        None,
    );
    assert_eq!(code, 7, "a clean checkout passed --require-pass: {stdout}");
    assert_eq!(
        stderr.trim_end(),
        "refused: there is no unit to judge (--require-pass no_unit)"
    );
    let doc: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(doc["units"], json!([]));
    std::fs::write(root.join("c.rs"), "fn c() {}\n").unwrap();
    let (code, _, stderr) = check(
        &home,
        &root,
        &["--require-pass", "--judge", judge_arg],
        None,
    );
    assert_eq!(
        (code, stderr.trim_end()),
        (
            7,
            "refused: 1 of 1 units passed here, but the check could not establish that a stop of this session judges the same, for 2 reason(s), listed in stop.differences (--require-pass not_pass)"
        ),
        "a passing unit without a session passed --require-pass"
    );
    silence_a_lint(&root);
    let (code, stdout, stderr) = check(
        &home,
        &root,
        &["--require-pass", "--judge", judge_arg],
        None,
    );
    assert_eq!(code, 7, "{stdout}");
    assert_eq!(
        stderr.trim_end(),
        "refused: 1 of 1 units did not pass (--require-pass not_pass)"
    );
    assert!(
        stdout.starts_with("The uncommitted change: FAIL"),
        "{stdout}"
    );
}

/// A ranker directory in `scratch` holding one stand-in ranker whose body after reading its
/// input is `then`, and a stand-in judge (`admit`) that admits that ranker alone (exit 4 for any
/// other, this binary included) and fails a silenced lint. The judge and the directory.
fn admitting(scratch: &Scratch, then: &str) -> (PathBuf, PathBuf) {
    admitting_body(scratch, &format!("cat >/dev/null\n{then}"))
}

/// [`admitting`], the stand-in ranker's whole body being `body`: it reads its input only if
/// `body` does.
fn admitting_body(scratch: &Scratch, body: &str) -> (PathBuf, PathBuf) {
    let dir = scratch.join("rankers");
    std::fs::create_dir(&dir).unwrap();
    let ranker = dir.join("ranker");
    write_program(&ranker, &format!("#!/bin/sh\n{body}\n"));
    let judge_path = scratch.join("judge");
    judge(&judge_path, "admit", None);
    let digest = deep_diff_forge_core::sha256_hex(&std::fs::read(&ranker).unwrap());
    std::fs::write(format!("{}.admit", judge_path.display()), digest).unwrap();
    (judge_path, dir)
}

/// The input seal of the patch the stand-in judge of [`admitting`] hashed last, as a shell word:
/// the unit's patch, which the check gives the admitted ranker next (it judges a unit, then asks
/// the ranker about the same bytes). A stand-in ranker can name it without reading its input.
const JUDGED_SEAL: &str = r#""$(sed -n '$p' "$(dirname "$0")/../judge.patches")""#;

/// A stand-in ranker's line that prints a rank document raising `signals` on `a.rs`, its input
/// seal the shell word `seal` (lane INPUT: a rank document names the patch it is about).
fn rank_line(signals: &str, seal: &str) -> String {
    format!(
        r#"printf '{{"schema":"deep-diff-forge.rank.v0","input_sha256":"%s","ranked":[{{"path":"a.rs","signals":[{signals}]}}]}}\n' {seal}"#
    )
}

/// What a ranker that raises no label on `a.rs` prints, for the patch it was given.
fn no_label() -> String {
    rank_line("", JUDGED_SEAL)
}

/// F3.f: the policy admits a ranker of the ranker directory and not this binary: the stop and
/// the check are judged with that one, the check says so, and the label this binary raises that
/// it does not is marked advice only.
#[test]
fn check_runs_the_admitted_ranker() {
    let scratch = Scratch::new("agent-check-admitted");
    let (home, root) = repository(&scratch);
    let (judge_path, dir) = admitting(&scratch, &no_label());
    install_with(&home, &judge_path, Some(&dir));
    let (code, _, _) = hook(
        &home,
        "session-start",
        &[],
        &input("SessionStart", &root, "s1"),
    );
    assert_eq!(code, 0);
    silence_a_lint(&root);
    let (_, stop, _) = hook(
        &home,
        "stop",
        &[
            "--judge",
            judge_path.to_str().unwrap(),
            "--ranker-dir",
            dir.to_str().unwrap(),
        ],
        &input("Stop", &root, "s1"),
    );
    assert_eq!(stop_outcome(&stop), "fail", "{stop}");
    let doc = check_json(&home, &root, &["--session", "s1"], None);
    let unit = &doc["units"][0];
    assert_eq!(unit["outcome"], "fail", "the check is not the stop: {doc}");
    assert_eq!(
        unit["ranker"],
        dir.join("ranker").to_str().unwrap(),
        "{doc}"
    );
    assert_eq!(
        unit["advice_only"],
        json!([{"path": "a.rs", "label": "check_suppressed"}]),
        "{doc}"
    );
    assert_eq!(doc["stop"]["whole_answer"], true, "{doc}");
    let (_, text, _) = check(&home, &root, &["--session", "s1"], None);
    assert!(
        text.contains("judged with the ranker the policy admits"),
        "{text}"
    );
    assert!(
        text.contains("advice only, not judged by the pinned ranker: check_suppressed in \"a.rs\""),
        "{text}"
    );
}

/// F3.f: an admitted ranker that hangs, fails or prints no rank document leaves what is advice
/// only unknown, and the unit says so: never an empty list by default.
#[test]
fn a_ranker_that_hangs_fails_or_is_unreadable_leaves_the_advice_unknown() {
    for (then, said) in [
        ("exit 3", "the admitted ranker exited 3"),
        (
            "echo not a ranking",
            "the admitted ranker printed no rank document",
        ),
        ("sleep 60", "the admitted ranker gave no ranking"),
    ] {
        let scratch = Scratch::new("agent-check-ranker-trouble");
        let (home, root) = repository(&scratch);
        let (judge_path, dir) = admitting(&scratch, then);
        silence_a_lint(&root);
        let args = [
            "--judge",
            judge_path.to_str().unwrap(),
            "--ranker-dir",
            dir.to_str().unwrap(),
        ];
        let doc = check_json(&home, &root, &args, None);
        let unit = &doc["units"][0];
        assert_eq!(unit["outcome"], "fail", "{then}: {doc}");
        assert_eq!(unit["advice_only"], Value::Null, "{then}: {doc}");
        assert!(
            unit["advice_unread"]
                .as_str()
                .is_some_and(|why| why.starts_with(said)),
            "{then}: {doc}"
        );
    }
}

/// What `agent check` says of an admitted ranker that exited 0 with its input closed early
/// (register KI-432; Vesper, answer 0 of lane INPUT, Q1).
const CLOSED_EARLY: &str =
    "the admitted ranker closed its input before deep-diff-forge could write the whole patch";

/// What it says of a rank document whose input seal is not the patch's (Q2 of the same answer).
const OTHER_PATCH: &str = "the admitted ranker's rank document is not for this patch";

/// The clause after a finished ranker's failure or early close when it wrote standard error
/// (Q3 of the same answer).
const STDERR_CLAUSE: &str = "; the admitted ranker also wrote standard error, which is not repeated because it may quote the patch";

/// Bytes of the change [`beyond_the_pipe`] adds: 4 MiB, four times the largest default pipe
/// capacity there is (Linux's 16 pages are 1 MiB on a kernel with 64 KiB pages, and 1 MiB is
/// also the most an unprivileged process may raise a pipe to by default; nothing here raises
/// one). A ranker that exits without reading leaves most of it unwritten on every platform.
const BEYOND_THE_PIPE: usize = 4 * 1024 * 1024;

/// Add to the change in `root` an untracked text file of [`BEYOND_THE_PIPE`] bytes, so the
/// unit's patch cannot fit in the ranker's input pipe.
fn beyond_the_pipe(root: &Path) {
    let line = format!("{}\n", "x".repeat(63));
    std::fs::write(
        root.join("big.txt"),
        line.repeat(BEYOND_THE_PIPE / line.len()),
    )
    .unwrap();
}

/// `agent check --json` with the judge and the ranker directory of [`admitting`]: its unit.
fn advice_unit(home: &Path, root: &Path, judge: &Path, dir: &Path) -> Value {
    let args = [
        "--judge",
        judge.to_str().unwrap(),
        "--ranker-dir",
        dir.to_str().unwrap(),
    ];
    let doc = check_json(home, root, &args, None);
    doc["units"][0].clone()
}

/// KI-432 (Q1): an admitted ranker that exits 0 without reading a patch larger than any pipe,
/// printing the document a reader of that patch prints, leaves the advice unknown with words that
/// do not say how much it read; the same document from a ranker that reads the patch is advice.
#[test]
fn a_successful_ranker_that_closes_early_leaves_advice_unknown() {
    let (reads, unread) = (format!("cat >/dev/null\n{}", no_label()), no_label());
    for (body, closed) in [(reads.as_str(), false), (unread.as_str(), true)] {
        let scratch = Scratch::new("agent-check-ranker-closes-early");
        let (home, root) = repository(&scratch);
        let (judge_path, dir) = admitting_body(&scratch, body);
        silence_a_lint(&root);
        beyond_the_pipe(&root);
        let unit = advice_unit(&home, &root, &judge_path, &dir);
        assert_eq!(unit["outcome"], "fail", "{body}: {unit}");
        if closed {
            assert_eq!(
                unit["advice_unread"], CLOSED_EARLY,
                "a ranker that closed its input early gave advice: {unit}"
            );
            assert_eq!(unit["advice_only"], Value::Null, "{unit}");
        } else {
            assert_eq!(
                unit["advice_only"],
                json!([{"path": "a.rs", "label": "check_suppressed"}]),
                "(control) a ranker that read the patch gave no advice: {unit}"
            );
        }
    }
}

/// KI-432 (Q2): a rank document is advice only for the patch its `input_sha256` names: another
/// patch's digest, none, or this patch's digest in capitals leaves the advice unknown.
#[test]
fn a_rank_document_for_another_patch_is_not_advice() {
    let other = format!("'{}'", "a".repeat(64));
    let capitals = r#""$(sed -n '$p' "$(dirname "$0")/../judge.patches" | tr a-f A-F)""#;
    let missing = r#"printf '%s\n' '{"schema":"deep-diff-forge.rank.v0","ranked":[{"path":"a.rs","signals":[]}]}'"#;
    for (case, then) in [
        ("another patch's digest", rank_line("", &other)),
        ("no digest", missing.to_owned()),
        ("this patch's digest in capitals", rank_line("", capitals)),
    ] {
        let scratch = Scratch::new("agent-check-ranker-other-patch");
        let (home, root) = repository(&scratch);
        let (judge_path, dir) = admitting(&scratch, &then);
        silence_a_lint(&root);
        let unit = advice_unit(&home, &root, &judge_path, &dir);
        assert_eq!(
            unit["advice_unread"], OTHER_PATCH,
            "{case}: a rank document not for this patch gave advice: {unit}"
        );
        assert_eq!(unit["advice_only"], Value::Null, "{case}: {unit}");
    }
}

/// KI-432 (Q1): a ranker that fails without reading a patch larger than any pipe is said to have
/// exited as it did: its status comes before the early close.
#[test]
fn a_failing_ranker_that_closes_early_keeps_its_exit() {
    let scratch = Scratch::new("agent-check-ranker-fails-early");
    let (home, root) = repository(&scratch);
    let (judge_path, dir) = admitting_body(&scratch, "exit 3");
    silence_a_lint(&root);
    beyond_the_pipe(&root);
    let unit = advice_unit(&home, &root, &judge_path, &dir);
    assert_eq!(
        unit["advice_unread"], "the admitted ranker exited 3",
        "a failing ranker's status was not said: {unit}"
    );
    assert_eq!(unit["advice_only"], Value::Null, "{unit}");
}

/// KI-432 (Q3): what an admitted ranker writes on its standard error appears nowhere in what
/// `agent check` prints, as text or JSON: it may quote the patch. A finished ranker that failed or
/// closed its input early and wrote some is followed by one fixed clause; a ranker that succeeded,
/// printed no rank document or was stopped is not.
#[test]
fn ranker_stderr_is_not_repeated() {
    const SENTINEL: &str = "INPUT-SENTINEL-5d2c";
    const QUOTED: &str = "+fn quoted_patch_line_4b1e() {}";
    let wrote = format!(r"printf '%s\033[31m\007%s\n' '{SENTINEL}' '{QUOTED}' >&2");
    for (case, read, then, big, want) in [
        (
            "failed",
            true,
            "exit 3".to_owned(),
            false,
            Some(format!("the admitted ranker exited 3{STDERR_CLAUSE}")),
        ),
        (
            "closed early",
            false,
            no_label(),
            true,
            Some(format!("{CLOSED_EARLY}{STDERR_CLAUSE}")),
        ),
        (
            "printed no rank document",
            true,
            "echo not a ranking".to_owned(),
            false,
            Some("the admitted ranker printed no rank document".to_owned()),
        ),
        ("succeeded", true, no_label(), false, None),
        ("stopped", true, "exec yes".to_owned(), false, None),
    ] {
        let scratch = Scratch::new("agent-check-ranker-stderr");
        let (home, root) = repository(&scratch);
        let body = format!(
            "{}{wrote}\n{then}",
            if read { "cat >/dev/null\n" } else { "" }
        );
        let (judge_path, dir) = admitting_body(&scratch, &body);
        silence_a_lint(&root);
        if big {
            beyond_the_pipe(&root);
        }
        let args = [
            "--judge",
            judge_path.to_str().unwrap(),
            "--ranker-dir",
            dir.to_str().unwrap(),
        ];
        let mut json_args = vec!["--json"];
        json_args.extend_from_slice(&args);
        let (_, json_out, json_err) = check(&home, &root, &json_args, None);
        let (_, text_out, text_err) = check(&home, &root, &args, None);
        for (what, said) in [
            ("JSON", &json_out),
            ("JSON stderr", &json_err),
            ("text", &text_out),
            ("text stderr", &text_err),
        ] {
            for repeated in [SENTINEL, QUOTED, "\u{1b}", "\u{7}"] {
                assert!(
                    !said.contains(repeated),
                    "{case}: the ranker's standard error ({repeated:?}) was repeated in the {what}: {said}"
                );
            }
        }
        let unit = &serde_json::from_str::<Value>(&json_out).unwrap()["units"][0];
        match (case, &want) {
            ("stopped", _) => assert!(
                unit["advice_unread"]
                    .as_str()
                    .is_some_and(|why| why.starts_with("the admitted ranker gave no ranking")
                        && !why.contains(STDERR_CLAUSE)),
                "{case}: {unit}"
            ),
            (_, Some(words)) => assert_eq!(unit["advice_unread"], words.as_str(), "{case}: {unit}"),
            (_, None) => {
                assert_eq!(unit["advice_unread"], Value::Null, "{case}: {unit}");
                assert!(!json_out.contains(STDERR_CLAUSE), "{case}: {json_out}");
            }
        }
    }
}

/// A session `s1` in a new repository (`repository`) whose registered Stop hook runs this binary
/// with the stand-in judge `marked` (a silenced lint fails, anything else passes): the scratch,
/// the home of its hooks, the repository and the judge.
fn a_session(name: &str) -> (Scratch, PathBuf, PathBuf, PathBuf) {
    let scratch = Scratch::new(name);
    let (home, root) = repository(&scratch);
    let marked = scratch.join("judge");
    judge(&marked, "marked", None);
    install(&home, &marked);
    let (code, _, _) = hook(
        &home,
        "session-start",
        &[],
        &input("SessionStart", &root, "s1"),
    );
    assert_eq!(code, 0);
    (scratch, home, root, marked)
}

/// Commit `name` with `text` in `root`.
fn commit_file(root: &Path, name: &str, text: &str) {
    std::fs::write(root.join(name), text).unwrap();
    git(root, &["add", "--all"]);
    git(root, &["commit", "--quiet", "-m", name]);
}

/// `agent check --json --require-pass <args…>` where every unit passes and one line of
/// `stop.differences` begins with `cause`: the check could not establish that a stop of the session
/// judges the same, and `--require-pass` exits 7 with its reason after the document (lane C3 of
/// 0.11.2; 0.11.1 exited 0). The document.
fn refused_as_not_whole(home: &Path, cwd: &Path, args: &[&str], cause: &str) -> Value {
    let mut all = vec!["--json", "--require-pass"];
    all.extend_from_slice(args);
    let (code, stdout, stderr) = check(home, cwd, &all, None);
    let doc: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout:?}"));
    let units = doc["units"].as_array().unwrap();
    assert!(
        !units.is_empty() && units.iter().all(|unit| unit["outcome"] == "pass"),
        "{cause}: not every unit passed, so this is not the case under test: {doc}"
    );
    assert_eq!(doc["stop"]["whole_answer"], false, "{cause}: {doc}");
    let differences = doc["stop"]["differences"].as_array().unwrap();
    assert!(
        differences
            .iter()
            .any(|why| why.as_str().is_some_and(|why| why.starts_with(cause))),
        "{cause}: not among the differences: {doc}"
    );
    assert_eq!(
        code, 7,
        "{cause}: --require-pass passed although the check found a tracked difference: {stderr} {doc}"
    );
    let n = units.len();
    assert_eq!(
        stderr.trim_end(),
        format!(
            "refused: {n} of {n} units passed here, but the check could not establish that a stop of this session judges the same, for {} reason(s), listed in stop.differences (--require-pass not_pass)",
            differences.len()
        ),
        "{cause}"
    );
    doc
}

/// Lane C3, the control: every unit a stop of the session answers for passes and the answer is
/// whole, so `--require-pass` exits 0, and a stop of the session lets the change through.
#[test]
fn require_pass_passes_the_stop_s_whole_answer() {
    let (_scratch, home, root, marked) = a_session("agent-check-whole-pass");
    commit_file(&root, "c.rs", "fn c() {}\n");
    let (code, stdout, stderr) = check(
        &home,
        &root,
        &["--json", "--require-pass", "--session", "s1"],
        None,
    );
    assert_eq!(
        (code, stderr.as_str()),
        (0, ""),
        "a check with no tracked difference was refused: {stdout}"
    );
    let doc: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(doc["stop"]["whole_answer"], true, "{doc}");
    let (_, stop, _) = hook(
        &home,
        "stop",
        &["--judge", marked.to_str().unwrap()],
        &input("Stop", &root, "s1"),
    );
    assert_eq!(stop_outcome(&stop), "pass", "{stop}");
}

/// Lane C3: without `--session` the check reads the policy at `--base`, else at `HEAD` (a branch
/// can loosen it), and never the project's accepted policy, so whatever passes is not a stop's
/// answer: `--require-pass` exits 7 for the uncommitted change, with `--base` and with `--range`.
#[test]
fn require_pass_refuses_a_check_without_a_session() {
    let (_scratch, home, root, marked) = a_session("agent-check-no-session");
    let base = git(&root, &["rev-parse", "HEAD"]);
    commit_file(&root, "c.rs", "fn c() {}\n");
    std::fs::write(root.join("a.rs"), "fn a() {}\nfn b() {}\nfn e() {}\n").unwrap();
    let judge_arg = marked.to_str().unwrap();
    let range = format!("{}..HEAD", base.trim());
    for args in [
        vec!["--judge", judge_arg],
        vec!["--judge", judge_arg, "--base", base.trim()],
        vec!["--judge", judge_arg, "--range", range.as_str()],
    ] {
        refused_as_not_whole(&home, &root, &args, "no session: ");
    }
}

/// Lane C3: a range that leaves a commit of the session out: a stop judges that one too.
#[test]
fn require_pass_refuses_when_the_range_leaves_a_session_commit_out() {
    let (_scratch, home, root, _) = a_session("agent-check-range-out");
    silence_a_lint(&root);
    git(&root, &["commit", "--quiet", "-am", "fails"]);
    commit_file(&root, "c.rs", "fn c() {}\n");
    refused_as_not_whole(
        &home,
        &root,
        &["--session", "s1", "--range", "HEAD~1..HEAD"],
        "1 of the session's 2 commits were not judged here",
    );
}

/// Lane C3: the session's list of the commits there when it began cannot be read: a stop then
/// judges its commits otherwise (as the stateless stop does), and the check judges none of them.
#[test]
fn require_pass_refuses_when_the_session_s_commits_cannot_be_told() {
    let (_scratch, home, root, _) = a_session("agent-check-tips-damaged");
    commit_file(&root, "c.rs", "fn c() {}\n");
    std::fs::write(root.join("a.rs"), "fn a() {}\nfn b() {}\nfn e() {}\n").unwrap();
    let dir = home.join(".local/state/deep-diff-forge/hooks");
    let tips: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "tips"))
        .collect();
    assert_eq!(tips.len(), 1, "{tips:?}");
    std::fs::write(&tips[0], "not a commit id\n").unwrap();
    refused_as_not_whole(
        &home,
        &root,
        &["--session", "s1"],
        "a stop of this session tells none of its commits from the others",
    );
}

/// Lane C3: a commit the project's ledger has no verdict for, made after it first recorded the
/// project (a session that ended before its stop left it): a stop of the next session judges it.
#[test]
fn require_pass_refuses_with_a_commit_a_stop_judges_by_the_frontier() {
    let (_scratch, home, root, _) = a_session("agent-check-frontier");
    silence_a_lint(&root);
    git(&root, &["commit", "--quiet", "-am", "left by s1"]);
    let (code, _, _) = hook(
        &home,
        "session-start",
        &[],
        &input("SessionStart", &root, "s2"),
    );
    assert_eq!(code, 0);
    commit_file(&root, "c.rs", "fn c() {}\n");
    refused_as_not_whole(
        &home,
        &root,
        &["--session", "s2"],
        "a stop of this session also judges 1 commits the project's ledger has no verdict for",
    );
}

/// Lane C3: the project's accepted policy is not the one at the session's base (a stop judges
/// every unit under both, the stricter answer standing), or it cannot be read (what passes is
/// UNJUDGED at a stop).
#[test]
fn require_pass_refuses_when_the_accepted_policy_differs_or_cannot_be_read() {
    let (_scratch, home, root, _) = a_session("agent-check-accepted");
    commit_file(&root, "warden.toml", "# loose\n");
    let (code, _, _) = hook(
        &home,
        "session-start",
        &[],
        &input("SessionStart", &root, "s2"),
    );
    assert_eq!(code, 0);
    commit_file(&root, "c.rs", "fn c() {}\n");
    refused_as_not_whole(
        &home,
        &root,
        &["--session", "s2"],
        "a stop of this session also judges every unit under the project's accepted policy",
    );
    let ledger = root.join(".git/deep-diff-forge/ledger.jsonl");
    std::fs::remove_file(&ledger).unwrap();
    std::fs::create_dir(&ledger).unwrap();
    refused_as_not_whole(
        &home,
        &root,
        &["--session", "s2"],
        "a stop of this session cannot read the project's accepted policy",
    );
}

/// Lane C3: a linked working tree: a stop from inside it also judges that tree's changes.
#[test]
fn require_pass_refuses_with_a_linked_tree() {
    let (scratch, home, root, _) = a_session("agent-check-linked");
    commit_file(&root, "c.rs", "fn c() {}\n");
    let tree = scratch.join("tree");
    git(
        &root,
        &[
            "worktree",
            "add",
            "--quiet",
            tree.to_str().unwrap(),
            "-b",
            "side",
        ],
    );
    refused_as_not_whole(
        &home,
        &root,
        &["--session", "s1"],
        "the project has linked working trees",
    );
}

/// Lane C3: the check's judge, policy or ranker directory are not a stop's: no Stop hook in the
/// settings it reads (a stop registered elsewhere runs with its own), a Stop hook that runs another
/// program, or an option that replaces the registered hook's.
#[test]
fn require_pass_refuses_when_the_inputs_are_not_the_stop_s() {
    let (scratch, home, root, marked) = a_session("agent-check-other-inputs");
    commit_file(&root, "c.rs", "fn c() {}\n");
    let another = scratch.join("another-judge");
    judge(&another, "marked", None);
    refused_as_not_whole(
        &home,
        &root,
        &["--session", "s1", "--judge", another.to_str().unwrap()],
        "--judge is not the registered Stop hook's",
    );
    let settings = home.join(".claude/settings.json");
    let stop = format!(
        "/usr/bin/true agent hook stop --client claude --judge '{}'",
        marked.display()
    );
    let other = json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": stop}]}]}});
    std::fs::write(&settings, other.to_string()).unwrap();
    refused_as_not_whole(
        &home,
        &root,
        &["--session", "s1"],
        "the registered Stop hook runs \"/usr/bin/true\", not this binary",
    );
    std::fs::remove_file(&settings).unwrap();
    refused_as_not_whole(
        &home,
        &root,
        &["--session", "s1", "--judge", marked.to_str().unwrap()],
        "no settings file Claude Code reads for this project registers a Stop hook",
    );
}

/// A stand-in judge that holds with one note only, `unknown_signal` (a version gap), when the
/// patch adds a line `frobnicate`, and passes anything else.
const GAP_JUDGE: &str = r#"#!/bin/sh
if [ "$1" = check ] && [ "$2" = --help ]; then echo 'usage: forge-warden check --policy P --patch F --ranker R --json'; exit 0; fi
policy=; patch=; ranker=
while [ $# -gt 0 ]; do case "$1" in --policy) policy="$2";; --patch) patch="$2";; --ranker) ranker="$2";; esac; shift; done
sum() { if command -v sha256sum >/dev/null 2>&1; then sha256sum < "$1"; else shasum -a 256 < "$1"; fi | cut -d' ' -f1; }
p="$(sum "$policy")"; f="$(sum "$patch")"; r="$(sum "$ranker")"
seals="{\"policy_sha256\":\"$p\",\"rank_sha256\":\"$f\",\"patch_sha256\":\"$f\",\"patch_facts_sha256\":null,\"provenance\":\"produced\",\"ranked_by\":{\"version\":\"stand-in\",\"sha256\":\"$r\"},\"git\":{\"path\":\"/usr/bin/git\",\"version\":\"git version 2.56.0\",\"sha256\":\"$p\",\"admission\":\"approved\",\"allowlist_sha256\":\"$f\"}}"
if grep -q '^+frobnicate' "$patch"; then verdict=hold; code=8; name=policy_hold; action=review_evidence
  notes='[{"code":"unknown_signal","detail":"the signal `frobnicate` is not known to this build","path":"p"}]'
else verdict=pass; code=0; name=pass; action=proceed; notes='[]'; fi
printf '{"schema":"forge-warden.verdict.v2","tool":{"name":"forge-warden","version":"0.2.0"},"evaluated_on":"2026-11-14","seals":%s,"verdict":"%s","exit":{"code":%s,"name":"%s","action":"%s"},"summary":{"files":1,"rules":1,"passed":1,"waived":0,"held":0,"failed":0},"rules":[{"id":"quiet","kind":"forbid_signal","severity":"hold","outcome":"pass","why":"w","violations":[]}],"expired_waivers":[],"unused_waivers":[],"notes":%s}\n' "$seals" "$verdict" "$code" "$name" "$action" "$notes"
exit "$code"
"#;

/// Lane C3, part 2 (F12): a cause that a stop holds once for (paths marked skip-worktree, a file
/// this account cannot read, a hold whose only cause is a label the judge does not know) is
/// UNJUDGED or HOLD in the check, and the first stop that meets it blocks: the check says so in a
/// line "The stop may differ", as it does for a failure, and `--require-pass` exits 7. A hold of
/// a rule is not such a cause, and that line is not said for it.
#[test]
fn a_cause_a_stop_holds_once_is_said_to_block_the_first_stop() {
    use std::os::unix::fs::PermissionsExt as _;
    const ONCE: &str = "The stop may differ: a working-tree cause that cannot pass as it is (paths marked skip-worktree, a file a stop cannot read, a hold whose only cause is a label the judge does not know) can block the first stop of a turn that encounters it. If it first appears on a stop already following a block, it waits for a fresh turn. A later turn's first stop blocks again only when the cause's state has changed, at most three stops of the session; otherwise it is UNJUDGED, or HOLD for the label (the session's memory of it is not read here)";
    for (name, once) in [
        ("skip-worktree", true),
        ("unreadable", true),
        ("version gap", true),
        ("a rule's hold", false),
    ] {
        let scratch = Scratch::new("agent-check-once");
        let (home, root) = repository(&scratch);
        let judge_path = scratch.join("judge");
        if name == "a rule's hold" {
            judge(&judge_path, "hold", None);
        } else {
            write_program(&judge_path, GAP_JUDGE);
        }
        install(&home, &judge_path);
        let (code, _, _) = hook(
            &home,
            "session-start",
            &[],
            &input("SessionStart", &root, "s1"),
        );
        assert_eq!(code, 0);
        match name {
            "skip-worktree" => {
                git(&root, &["update-index", "--skip-worktree", "a.rs"]);
                silence_a_lint(&root);
            }
            "unreadable" => {
                let file = root.join("secret.txt");
                std::fs::write(&file, "x\n").unwrap();
                std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
            }
            "version gap" => {
                std::fs::write(root.join("a.rs"), "fn a() {}\nfrobnicate\nfn b() {}\n").unwrap();
            }
            _ => std::fs::write(root.join("a.rs"), "fn a() {}\nheld\nfn b() {}\n").unwrap(),
        }
        if name == "unreadable" && std::fs::read(root.join("secret.txt")).is_ok() {
            // (an account that reads every file has nothing to hold: the row is skipped, and says so)
            eprintln!(
                "skipped row \"unreadable\": this account reads a file of mode 000 (root, or a capability that passes file modes by), so no file is unreadable here"
            );
            continue;
        }
        let (code, text, _) = check(&home, &root, &["--session", "s1", "--require-pass"], None);
        assert_eq!(code, 7, "{name}: {text}");
        assert_eq!(
            text.contains(ONCE),
            once,
            "{name}: the check does not say whether a first stop blocks for this cause: {text}"
        );
        let (_, stop, _) = hook(
            &home,
            "stop",
            &["--judge", judge_path.to_str().unwrap()],
            &input("Stop", &root, "s1"),
        );
        assert_eq!(
            stop.contains("\"decision\":\"block\""),
            once,
            "{name}: the first stop: {stop}"
        );
    }
}

/// Lane C3 part two, R1: the project lock cannot be taken (its name is a directory, or a link): a
/// stop then has no accepted policy and what passes is UNJUDGED, so the check names it and
/// `--require-pass` exits 7. (0.11.1 said nothing: the check reads the policy without the lock.)
#[test]
fn require_pass_refuses_when_a_stop_cannot_take_the_project_lock() {
    for kind in ["a directory", "a link"] {
        let (scratch, home, root, marked) = a_session("agent-check-project-lock");
        commit_file(&root, "c.rs", "fn c() {}\n");
        let lock = root.join(".git/deep-diff-forge/project.lock");
        if lock.symlink_metadata().is_ok() {
            std::fs::remove_file(&lock).unwrap();
        }
        if kind == "a directory" {
            std::fs::create_dir(&lock).unwrap();
        } else {
            let elsewhere = scratch.join("elsewhere.lock");
            std::fs::write(&elsewhere, "").unwrap();
            std::os::unix::fs::symlink(&elsewhere, &lock).unwrap();
        }
        let doc = refused_as_not_whole(
            &home,
            &root,
            &["--session", "s1"],
            "a stop of this session cannot take the project lock",
        );
        let (_, stop, _) = hook(
            &home,
            "stop",
            &["--judge", marked.to_str().unwrap()],
            &input("Stop", &root, "s1"),
        );
        assert!(
            stop.contains("UNJUDGED"),
            "{kind}: the stop let it through without UNJUDGED: {stop} / {doc}"
        );
    }
}

/// Lane C3 part two, R2: an earlier stop of the session recorded a failure for a commit that the
/// check now passes (here the judge was replaced in place): a stop reports the recorded answer
/// (FAIL STANDS) and does not ask the judge again, so the check names it and `--require-pass` exits
/// 7. A recorded pass is the stop's answer too: the common flow (a stop, then a check) exits 0.
#[test]
fn require_pass_refuses_a_commit_a_stop_recorded_as_not_a_pass() {
    let (_scratch, home, root, marked) = a_session("agent-check-recorded");
    commit_file(&root, "c.rs", "fn c() {}\n");
    let stop = |home: &Path, root: &Path| {
        hook(
            home,
            "stop",
            &["--judge", marked.to_str().unwrap()],
            &input("Stop", root, "s1"),
        )
        .1
    };
    assert_eq!(stop_outcome(&stop(&home, &root)), "pass");
    let (code, stdout, stderr) = check(
        &home,
        &root,
        &["--json", "--require-pass", "--session", "s1"],
        None,
    );
    assert_eq!(
        (code, stderr.as_str()),
        (0, ""),
        "a commit a stop passed and recorded was refused: {stdout}"
    );
    silence_a_lint(&root);
    git(&root, &["commit", "--quiet", "-am", "fails"]);
    assert_eq!(stop_outcome(&stop(&home, &root)), "fail");
    judge(&marked, "pass", None);
    refused_as_not_whole(
        &home,
        &root,
        &["--session", "s1"],
        "1 of the commits that pass here have an answer an earlier stop of this session recorded that is not a pass",
    );
    let again = stop(&home, &root);
    assert!(again.contains("FAIL STANDS"), "{again}");
}

/// Lane C3 round 2 (ruling 1, row 3; Vesper M1): another process holds the project lock when the
/// check looks: a stop waits for it only so long and then leaves what passes UNJUDGED, so the
/// check names it and `--require-pass` exits 7. With the lock free (before) the check exits 0;
/// after that stop the commit has no verdict yet, which the check names too.
#[test]
fn require_pass_refuses_while_another_process_holds_the_project_lock() {
    let (scratch, home, root, marked) = a_session("agent-check-held-lock");
    commit_file(&root, "c.rs", "fn c() {}\n");
    let (code, stdout, stderr) = check(
        &home,
        &root,
        &["--json", "--require-pass", "--session", "s1"],
        None,
    );
    assert_eq!(
        (code, stderr.as_str()),
        (0, ""),
        "with the lock free the check was refused: {stdout}"
    );
    let lock = root.join(".git/deep-diff-forge/project.lock");
    let go = scratch.join("go");
    let mut holder = deep_diff_forge_testkit::hold_lock(&lock, &go);
    refused_as_not_whole(
        &home,
        &root,
        &["--session", "s1"],
        "another process holds the project lock now",
    );
    let (_, stop, _) = hook(
        &home,
        "stop",
        &["--judge", marked.to_str().unwrap()],
        &input("Stop", &root, "s1"),
    );
    std::fs::remove_file(&go).unwrap();
    holder.wait().unwrap();
    assert!(
        stop.contains("UNJUDGED"),
        "the stop passed under a held lock: {stop}"
    );
    refused_as_not_whole(
        &home,
        &root,
        &["--session", "s1"],
        "1 of the commits that pass here have an answer an earlier stop of this session recorded that is not a pass",
    );
}

/// Lane C3 round 2 (row 4; Claude F1): a session state a stop cannot use (the hooks' key is not a
/// usable key; the state directory's name is a link): a stop then judges as a stateless stop does,
/// so the check names it and `--require-pass` exits 7.
#[test]
fn require_pass_refuses_a_state_a_stop_cannot_use() {
    for damage in ["key", "directory link"] {
        let (scratch, home, root, _) = a_session("agent-check-unusable-state");
        commit_file(&root, "c.rs", "fn c() {}\n");
        let dir = home.join(".local/state/deep-diff-forge/hooks");
        if damage == "key" {
            assert!(dir.join("key").is_file(), "no key was made");
            std::fs::write(dir.join("key"), "short").unwrap();
        } else {
            let moved = scratch.join("hooks-moved");
            std::fs::rename(&dir, &moved).unwrap();
            std::os::unix::fs::symlink(&moved, &dir).unwrap();
        }
        refused_as_not_whole(
            &home,
            &root,
            &["--session", "s1"],
            "a stop of this session cannot use its state",
        );
    }
}

/// Lane C3 round 2 (row 5; Claude F2, Astra M1): a session commit an earlier stop answered with no
/// verdict (the judge gave none) and that the check now passes: a stop asks about it again only
/// in its turn and can leave it UNJUDGED, so the check names it and `--require-pass` exits 7.
#[test]
fn require_pass_refuses_a_commit_with_no_verdict_yet() {
    let (_scratch, home, root, marked) = a_session("agent-check-no-verdict");
    commit_file(&root, "c.rs", "fn c() {}\n");
    write_program(&marked, "#!/bin/sh\nexit 9\n");
    let (_, stop, _) = hook(
        &home,
        "stop",
        &["--judge", marked.to_str().unwrap()],
        &input("Stop", &root, "s1"),
    );
    assert!(stop.contains("UNJUDGED"), "{stop}");
    judge(&marked, "marked", None);
    let doc = refused_as_not_whole(
        &home,
        &root,
        &["--session", "s1"],
        "1 of the commits that pass here have an answer an earlier stop of this session recorded that is not a pass",
    );
    assert!(
        doc["stop"]["may_differ"]
            .as_array()
            .unwrap()
            .iter()
            .any(|line| line.as_str().is_some_and(|line| line
                .contains("a commit with no verdict yet is asked about again in its turn"))),
        "{doc}"
    );
}

/// Lane C3 round 2 (row 6; Astra H1, measured): a session commit at the edge of a shallow clone
/// (its parent cut off, brought in by a merge): a stop cannot read its own change and gives it no
/// verdict, while the check judged it as if it added the whole tree; the check names it and
/// `--require-pass` exits 7. A true root commit of the session in a whole clone is no such commit
/// (control: exit 0).
#[test]
fn require_pass_refuses_a_commit_at_the_edge_of_a_shallow_clone() {
    let scratch = Scratch::new("agent-check-shallow");
    let home = scratch.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let src = scratch.join("src");
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "--quiet"]);
    std::fs::write(src.join("a.rs"), "fn a() {}\nfn b() {}\n").unwrap();
    std::fs::write(src.join("warden.toml"), "# strict\n").unwrap();
    git(&src, &["add", "--all"]);
    git(&src, &["commit", "--quiet", "-m", "base"]);
    commit_file(&src, "one.rs", "fn one() {}\n");
    let root = scratch.join("repo");
    let url = format!("file://{}", src.display());
    git(
        src.parent().unwrap(),
        &[
            "-c",
            "protocol.file.allow=always",
            "clone",
            "--quiet",
            "--depth",
            "1",
            &url,
            "repo",
        ],
    );
    let marked = scratch.join("judge");
    judge(&marked, "marked", None);
    install(&home, &marked);
    let (code, _, _) = hook(
        &home,
        "session-start",
        &[],
        &input("SessionStart", &root, "s1"),
    );
    assert_eq!(code, 0);
    git(&src, &["switch", "--quiet", "-c", "side"]);
    commit_file(&src, "side0.rs", "fn side0() {}\n");
    commit_file(&src, "side1.rs", "fn side1() {}\n");
    git(
        &root,
        &[
            "-c",
            "protocol.file.allow=always",
            "fetch",
            "--quiet",
            "--depth",
            "1",
            "origin",
            "side",
        ],
    );
    git(
        &root,
        &[
            "merge",
            "--quiet",
            "--no-edit",
            "--allow-unrelated-histories",
            "FETCH_HEAD",
        ],
    );
    refused_as_not_whole(
        &home,
        &root,
        &["--session", "s1"],
        "1 of the commits judged here are at the edge of this shallow clone",
    );
    let (_, stop, _) = hook(
        &home,
        "stop",
        &["--judge", marked.to_str().unwrap()],
        &input("Stop", &root, "s1"),
    );
    assert!(
        stop.contains("UNJUDGED"),
        "the stop judged a commit at the edge: {stop}"
    );
    // the control: a true root commit of the session, in a whole clone
    let (_scratch, home, root, _) = a_session("agent-check-true-root");
    git(&root, &["switch", "--quiet", "--orphan", "fresh"]);
    commit_file(&root, "r.rs", "fn r() {}\n");
    let (code, stdout, stderr) = check(
        &home,
        &root,
        &["--json", "--require-pass", "--session", "s1"],
        None,
    );
    assert_eq!(
        (code, stderr.as_str()),
        (0, ""),
        "a true root commit of the session was refused: {stdout}"
    );
}

/// Lane C3 round 2 (row 7; Claude F5): the registered Stop hook names this very binary through a
/// link: it is compared by its canonical path, so it is the stop's and `--require-pass` exits 0
/// (exit 7 at the base). A different program is still not the stop's (control).
#[test]
fn the_same_binary_through_a_link_is_the_stop_s() {
    let (scratch, home, root, marked) = a_session("agent-check-program-link");
    commit_file(&root, "c.rs", "fn c() {}\n");
    let link = scratch.join("ddf-link");
    std::os::unix::fs::symlink(this_binary(), &link).unwrap();
    let register = |program: &Path| {
        let stop = format!(
            "'{}' agent hook stop --client claude --judge '{}'",
            program.display(),
            std::fs::canonicalize(&marked).unwrap().display()
        );
        let settings =
            json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": stop}]}]}});
        std::fs::write(home.join(".claude/settings.json"), settings.to_string()).unwrap();
    };
    register(&link);
    let (code, stdout, stderr) = check(
        &home,
        &root,
        &["--json", "--require-pass", "--session", "s1"],
        None,
    );
    assert_eq!(
        (code, stderr.as_str()),
        (0, ""),
        "the same binary through a link was taken for another program: {stdout}"
    );
    register(Path::new("/usr/bin/true"));
    refused_as_not_whole(
        &home,
        &root,
        &["--session", "s1"],
        "the registered Stop hook runs \"/usr/bin/true\", not this binary",
    );
}

/// Lane C3 round 2 (row 8; Astra M3): a commit held only for a label the judge does not know is
/// said apart from a cause in the working tree: it blocks the stop that first judges it, and each
/// further such commit can block a later stop.
#[test]
fn a_commit_held_for_an_unknown_label_is_said_to_block_when_first_judged() {
    let scratch = Scratch::new("agent-check-gap-commit");
    let (home, root) = repository(&scratch);
    let judge_path = scratch.join("judge");
    write_program(&judge_path, GAP_JUDGE);
    install(&home, &judge_path);
    let (code, _, _) = hook(
        &home,
        "session-start",
        &[],
        &input("SessionStart", &root, "s1"),
    );
    assert_eq!(code, 0);
    commit_file(&root, "g.rs", "frobnicate\n");
    let (code, text, _) = check(&home, &root, &["--session", "s1", "--require-pass"], None);
    assert_eq!(code, 7, "{text}");
    assert!(
        text.contains("The stop may differ: a commit held only for a label the judge does not know blocks the stop that first judges it, and each further such commit can block a later stop"),
        "the check does not say how a commit with a version gap blocks: {text}"
    );
    assert!(!text.contains("a working-tree cause"), "{text}");
}

/// Lane C3b (closing, row 5; Claude F5 round 2): the registered program is resolved only when it
/// is an absolute path. A bare word (a shell finds it on PATH) is compared as text, so a file of
/// that name in the directory the check runs in, even a link to this binary, does not make it this
/// binary: refused, as before round 2 (w112C3-2: 7; w112C3-3: 0). An absolute link to this binary
/// is still the stop's (exit 0).
#[test]
fn a_bare_program_word_is_never_resolved_against_the_check_s_directory() {
    let (scratch, home, root, marked) = a_session("agent-check-bare-word");
    commit_file(&root, "c.rs", "fn c() {}\n");
    std::fs::write(root.join(".git/info/exclude"), "deep-diff-forge\n").unwrap();
    std::os::unix::fs::symlink(this_binary(), root.join("deep-diff-forge")).unwrap();
    let register = |program: &str| {
        let stop = format!(
            "{program} agent hook stop --client claude --judge '{}'",
            std::fs::canonicalize(&marked).unwrap().display()
        );
        let settings =
            json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": stop}]}]}});
        std::fs::write(home.join(".claude/settings.json"), settings.to_string()).unwrap();
    };
    register("deep-diff-forge");
    refused_as_not_whole(
        &home,
        &root,
        &["--session", "s1"],
        "the registered Stop hook runs \"deep-diff-forge\", not this binary",
    );
    let link = scratch.join("ddf-link");
    std::os::unix::fs::symlink(this_binary(), &link).unwrap();
    register(&format!("'{}'", link.display()));
    let (code, stdout, stderr) = check(
        &home,
        &root,
        &["--json", "--require-pass", "--session", "s1"],
        None,
    );
    assert_eq!(
        (code, stderr.as_str()),
        (0, ""),
        "an absolute link to this binary was taken for another program: {stdout}"
    );
}

/// Lane C2.4 of 0.11.2 (register KI-011), answer (a) of C2.4-Q1: where the hooks' scratch
/// directory (`deep-diff-forge/scratch` in the user's state directory) would lie inside the
/// project, a check that reaches its scratch refuses: its reason on stderr with the remedy, exit
/// 3, nothing on stdout; never "there is no unit to judge", with `--require-pass`, `--json` and
/// (where the session resolves) `--session` too (a session that does not resolve ends earlier:
/// `a_check_whose_session_cannot_be_resolved_answers_before_the_scratch`). 0.11.1 made its
/// scratch under the Git common directory and judged (a CI
/// agent whose home is the workspace). With no judge nothing is staged, and the check is
/// UNJUDGED for that reason as before. The control: the same change with the home outside is
/// judged.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "the members in turn: the working tree, the common directory from a linked tree and through a link, the linked tree, then the controls"
)]
fn a_check_whose_state_directory_lies_inside_the_project_refuses() {
    let scratch = Scratch::new("agent-check-scratch-inside");
    let (home, root) = repository(&scratch);
    let fail = scratch.join("judge");
    judge(&fail, "fail", None);
    silence_a_lint(&root);
    let judge_arg = fail.to_str().unwrap();
    let own = root.join(".git/deep-diff-forge");
    let refused = |code: i32, stdout: &str, stderr: &str, what: &str| {
        assert_eq!(code, 3, "{what}: exit {code}: {stdout} {stderr}");
        assert!(stdout.is_empty(), "{what}: stdout {stdout:?}");
        assert!(
            stderr.starts_with("error: the check judged nothing: the hooks' scratch directory ")
                && stderr.contains("lies inside the project's")
                && stderr.contains(
                    "Set XDG_STATE_HOME to a writable absolute directory outside the named tree or Git directory. If XDG_STATE_HOME is unset, move HOME outside it"
                ),
            "{what}: the reason on stderr: {stderr}"
        );
        assert!(!stderr.contains("no unit to judge"), "{what}: {stderr}");
    };
    // HOME = the working tree
    for args in [
        vec!["--judge", judge_arg],
        vec!["--json", "--judge", judge_arg],
        vec!["--require-pass", "--judge", judge_arg],
    ] {
        let (code, stdout, stderr) = check(&root, &root, &args, None);
        refused(
            code,
            &stdout,
            &stderr,
            &format!("HOME = the tree, {args:?}"),
        );
        assert!(
            stderr.contains("lies inside the project's working tree"),
            "{stderr}"
        );
    }
    // from a linked tree, the state directory in the common Git directory (not in that tree, so
    // its hooks keep a session there), and the same through a link: with `--session` too
    let linked = scratch.join("linked");
    git(
        &root,
        &[
            "worktree",
            "add",
            "--quiet",
            "-b",
            "side",
            linked.to_str().unwrap(),
        ],
    );
    silence_a_lint(&linked);
    let in_git = root.join(".git/state");
    let link = scratch.join("state-link");
    std::os::unix::fs::symlink(&in_git, &link).unwrap();
    for (what, state) in [("in .git", &in_git), ("a link into .git", &link)] {
        let mut start = ddf(&home, &home);
        start.env("XDG_STATE_HOME", state).args([
            "agent",
            "hook",
            "session-start",
            "--client",
            "claude",
        ]);
        let (code, _, _) = finish(start, &input("SessionStart", &linked, "s1").to_string());
        assert_eq!(code, 0, "{what}");
        for args in [
            vec!["--judge", judge_arg],
            vec!["--session", "s1", "--judge", judge_arg],
            vec!["--session", "s1", "--require-pass", "--judge", judge_arg],
        ] {
            let mut command = ddf(&home, &linked);
            command
                .env("XDG_STATE_HOME", state)
                .args(["agent", "check"])
                .args(&args);
            let (code, stdout, stderr) = finish(command, "");
            refused(code, &stdout, &stderr, &format!("{what}, {args:?}"));
            assert!(
                stderr.contains("lies inside the project's common Git directory"),
                "{what}: {stderr}"
            );
        }
    }
    // from the main tree, the state directory in the linked tree, which a check from the main
    // tree does not judge: judged as 0.11.1 judged (ruling 0 of the lane, Q1: case (iii)), the
    // scratch made there
    let mut command = ddf(&home, &root);
    command
        .env("XDG_STATE_HOME", linked.join("state"))
        .args(["agent", "check", "--json", "--judge", judge_arg]);
    let (code, stdout, stderr) = finish(command, "");
    assert_eq!(
        (code, stderr.as_str()),
        (0, ""),
        "in the linked tree: {stdout}"
    );
    let doc: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        doc["units"][0]["outcome"], "fail",
        "in the linked tree: {doc}"
    );
    assert!(linked.join("state/deep-diff-forge/scratch").is_dir());
    // nothing of a scratch was made in the repository
    let made: Vec<String> = [
        own,
        in_git.join("deep-diff-forge"),
        root.join(".local/state/deep-diff-forge"),
    ]
    .iter()
    .filter_map(|dir| std::fs::read_dir(dir).ok())
    .flatten()
    .filter_map(Result::ok)
    .map(|entry| entry.file_name().to_string_lossy().into_owned())
    .filter(|name| name.starts_with("tmp-") || name == "scratch")
    .collect();
    assert_eq!(
        made,
        Vec::<String>::new(),
        "a scratch was made in the repository"
    );
    // no judge: UNJUDGED for that reason, as before (exit 0, a document)
    let doc = check_json(&root, &root, &[], None);
    assert!(
        doc["unjudged"]
            .as_str()
            .is_some_and(|why| why.starts_with("no judge")),
        "{doc}"
    );
    // (control) the home outside the project: judged
    let doc = check_json(&home, &root, &["--judge", judge_arg], None);
    assert_eq!(doc["units"][0]["outcome"], "fail", "{doc}");
}

/// Lane C2.4 of 0.11.2: a state directory that cannot be made is refused with words, as the one
/// inside the project is (exit 3), and nothing is made in the repository instead; the stand-in
/// for a full disk, which this test cannot make (the same branch: the directory cannot be
/// created). Skipped where the process can write a directory of mode 0500 (root).
#[test]
fn a_check_whose_scratch_directory_cannot_be_made_refuses() {
    use std::os::unix::fs::PermissionsExt as _;
    let scratch = Scratch::new("agent-check-scratch-unmade");
    let (home, root) = repository(&scratch);
    let fail = scratch.join("judge");
    judge(&fail, "fail", None);
    silence_a_lint(&root);
    let locked = scratch.join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
    if std::fs::create_dir(locked.join("probe")).is_ok() {
        eprintln!("SKIPPED: a directory of mode 0500 can be written here (root)");
        return;
    }
    let mut command = ddf(&home, &root);
    command.env("XDG_STATE_HOME", locked.join("state")).args([
        "agent",
        "check",
        "--judge",
        fail.to_str().unwrap(),
    ]);
    let (code, stdout, stderr) = finish(command, "");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!((code, stdout.as_str()), (3, ""), "{stderr}");
    assert!(
        stderr.starts_with(
            "error: the check judged nothing: its state directory could not be made: "
        ),
        "{stderr}"
    );
    assert!(
        !root.join(".git/deep-diff-forge").exists(),
        "a scratch was made in the repository instead"
    );
}

/// Lane C2.4 of 0.11.2: the scratch directories of every repository's hooks share the hooks'
/// scratch directory now, so a check of another repository clears what killed hooks left there
/// while a stop of this one judges: the stop's scratch directory, locked, stays (and lies in the
/// user's state directory, not in the repository), and the stop's outcome does not change.
#[test]
fn a_check_of_another_repository_leaves_a_live_stop_s_scratch() {
    let scratch = Scratch::new("agent-check-two-repositories");
    let (home, root) = repository(&scratch);
    let other = scratch.join("other");
    std::fs::create_dir(&other).unwrap();
    git(&other, &["init", "--quiet"]);
    std::fs::write(other.join("warden.toml"), "# strict\n").unwrap();
    git(&other, &["add", "--all"]);
    git(&other, &["commit", "--quiet", "-m", "base"]);
    std::fs::write(other.join("o.rs"), "fn o() {}\n").unwrap();
    let (slow, fast, wait) = (
        scratch.join("slow-judge"),
        scratch.join("judge"),
        scratch.join("wait"),
    );
    std::fs::create_dir(&wait).unwrap();
    judge(&slow, "fail", Some(&wait));
    judge(&fast, "pass", None);
    let (code, _, _) = hook(
        &home,
        "session-start",
        &[],
        &input("SessionStart", &root, "s1"),
    );
    assert_eq!(code, 0);
    silence_a_lint(&root);
    let (mut stop, stops) = a_stop_that_waits(&home, &root, &slow, &wait);
    let base = home.join(".local/state/deep-diff-forge/scratch");
    assert!(
        stops.starts_with(std::fs::canonicalize(&base).unwrap()) || stops.starts_with(&base),
        "the stop's scratch directory {} is not in {}",
        stops.display(),
        base.display()
    );
    // a directory a killed hook left beside it, unlocked: cleared by the check
    let left = base.join("tmp-r0123456789abcdef");
    std::fs::create_dir_all(left.join("work")).unwrap();
    let doc = check_json(&home, &other, &["--judge", fast.to_str().unwrap()], None);
    assert_eq!(doc["units"][0]["outcome"], "pass", "{doc}");
    assert!(
        stops.is_dir(),
        "a check of another repository removed the live stop's scratch directory {}",
        stops.display()
    );
    assert!(!left.exists(), "what a killed hook left was not cleared");
    let out = released(&mut stop, &wait);
    assert!(
        out.contains("\"decision\":\"block\""),
        "the stop's outcome changed: {out}"
    );
    assert!(!stops.exists(), "the stop left its scratch directory");
}

/// Lane C2.4 of 0.11.2, ruling 1 row 4 (Vesper's V-L1, the Claude reviewer's C-L5): the ranker a
/// policy admits, which `agent check` runs itself for its advice, inherited the whole
/// environment. It is started as the judge is now: without `GIT_DIR`, `GIT_CONFIG_COUNT` with its
/// key and value, and the product's `ENV_REMOVED` (here `GIT_NAMESPACE`); with `PATH` and `HOME`.
#[test]
fn the_admitted_ranker_is_started_without_the_widening_variables() {
    let scratch = Scratch::new("agent-check-ranker-environment");
    let (home, root) = repository(&scratch);
    let seen = scratch.join("ranker-environment");
    let (judge_path, dir) = admitting(
        &scratch,
        &format!("/usr/bin/env > '{}'\n{}", seen.display(), no_label()),
    );
    install_with(&home, &judge_path, Some(&dir));
    let (code, _, _) = hook(
        &home,
        "session-start",
        &[],
        &input("SessionStart", &root, "s1"),
    );
    assert_eq!(code, 0);
    silence_a_lint(&root);
    let other = scratch.join("other");
    let mut command = ddf(&home, &root);
    command
        .env("GIT_DIR", other.join(".git"))
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "core.hooksPath")
        .env("GIT_CONFIG_VALUE_0", other.join("hooks"))
        .env("GIT_NAMESPACE", "elsewhere")
        .args(["agent", "check", "--json", "--session", "s1"]);
    let (_, stdout, _) = finish(command, "");
    let text = std::fs::read_to_string(&seen)
        .unwrap_or_else(|e| panic!("(control) the admitted ranker did not run ({e}): {stdout}"));
    let names: Vec<&str> = text
        .lines()
        .filter_map(|line| line.split_once('=').map(|(name, _)| name))
        .collect();
    let inherited: Vec<&str> = [
        "GIT_DIR",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_KEY_0",
        "GIT_CONFIG_VALUE_0",
        "GIT_NAMESPACE",
    ]
    .into_iter()
    .filter(|name| names.contains(name))
    .collect();
    assert!(
        inherited.is_empty(),
        "the admitted ranker inherited {inherited:?}"
    );
    for kept in ["PATH", "HOME"] {
        assert!(
            names.contains(&kept),
            "(control) the ranker was started without {kept}"
        );
    }
}

/// Lane C2.4 of 0.11.2, ruling 1 row 6 (the Claude reviewer's C-L1): `XDG_STATE_HOME=<o>/lnk/../
/// missing/..` with `<o>/lnk` a link into the working tree passed the check made before anything
/// is made (read by name it lies outside), and `missing/` and `deep-diff-forge/scratch/` were made
/// in the working tree before the check after the making refused. A part before a `..` that does
/// not exist yet is refused before anything is made now: the check exits 3 with words, and the
/// working tree's listing is unchanged.
#[test]
fn a_dot_dot_after_a_link_makes_nothing_in_the_working_tree() {
    let scratch = Scratch::new("agent-check-dotdot-link");
    let (home, root) = repository(&scratch);
    let fail = scratch.join("judge");
    judge(&fail, "fail", None);
    silence_a_lint(&root);
    std::fs::create_dir(root.join("sub")).unwrap();
    std::fs::write(root.join("sub/kept.rs"), "fn k() {}\n").unwrap();
    git(&root, &["add", "sub/kept.rs"]);
    git(&root, &["commit", "--quiet", "-m", "sub"]);
    let outside = scratch.join("o");
    std::fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(root.join("sub"), outside.join("lnk")).unwrap();
    let listing = |root: &Path| {
        let mut all: Vec<String> = walk_names(root);
        all.sort();
        all
    };
    let before = listing(&root);
    let state = format!("{}/lnk/../missing/..", outside.display());
    let mut command = ddf(&home, &root);
    command.env("XDG_STATE_HOME", &state).args([
        "agent",
        "check",
        "--judge",
        fail.to_str().unwrap(),
    ]);
    let (code, stdout, stderr) = finish(command, "");
    assert_eq!(
        listing(&root),
        before,
        "directories were made in the working tree before the refusal"
    );
    assert_eq!((code, stdout.as_str()), (3, ""), "{stderr}");
    assert!(
        stderr.contains("names a directory that does not exist yet before a `..`"),
        "{stderr}"
    );
}

/// Every path under `dir`, relative, without what is under `.git`.
fn walk_names(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(at) = stack.pop() {
        for entry in std::fs::read_dir(&at).unwrap().flatten() {
            let path = entry.path();
            let name = path
                .strip_prefix(dir)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            if name == ".git" {
                continue;
            }
            if entry.file_type().unwrap().is_dir() {
                stack.push(path.clone());
            }
            out.push(name);
        }
    }
    out
}

/// Lane C2.4 of 0.11.2, ruling 1 row 9 (the Claude reviewer's register item 2): an existing
/// `deep-diff-forge/scratch` was used whatever its mode or owner. One that group or others can
/// write is refused now with words (exit 3), and nothing is made in it; the same directory made
/// the user's alone again is used (the control).
#[test]
fn a_scratch_directory_others_can_write_is_refused() {
    use std::os::unix::fs::PermissionsExt as _;
    let scratch = Scratch::new("agent-check-scratch-shared");
    let (home, root) = repository(&scratch);
    let fail = scratch.join("judge");
    judge(&fail, "fail", None);
    silence_a_lint(&root);
    let base = home.join(".local/state/deep-diff-forge/scratch");
    std::fs::create_dir_all(&base).unwrap();
    std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o777)).unwrap();
    let (code, stdout, stderr) = check(&home, &root, &["--judge", fail.to_str().unwrap()], None);
    assert_eq!(
        std::fs::read_dir(&base).unwrap().count(),
        0,
        "something was made in a scratch directory others can write"
    );
    assert_eq!((code, stdout.as_str()), (3, ""), "{stderr}");
    assert!(stderr.contains("is not the user's alone"), "{stderr}");
    std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o700)).unwrap();
    let doc = check_json(&home, &root, &["--judge", fail.to_str().unwrap()], None);
    assert_eq!(doc["units"][0]["outcome"], "fail", "(control) {doc}");
}

/// Lane C2.4 of 0.11.2, ruling 1 row 10 (Astra's A-M1): with HOME the project's working tree, a
/// configured judge and a session started there (whose state the hooks refuse: it would lie in
/// the tree), the three outputs differ. A check that reaches scratch allocation exits 3 with the
/// refusal on stderr and nothing on stdout; with `--session`, the session cannot be resolved first
/// and the check emits an UNJUDGED document with no units, exit 0; with `--require-pass` too,
/// that document and exit 7 with "no unit to judge" on stderr. No judge runs in any of them.
#[test]
fn a_check_whose_session_cannot_be_resolved_answers_before_the_scratch() {
    let scratch = Scratch::new("agent-check-session-before-scratch");
    let (_, root) = repository(&scratch);
    let log = scratch.join("judge-runs");
    let judge_path = scratch.join("judge");
    std::fs::write(
        &judge_path,
        format!("#!/bin/sh\necho run >> '{}'\nexit 1\n", log.display()),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&judge_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    install_with(&root, &judge_path, None);
    silence_a_lint(&root);
    let (code, _, _) = hook(
        &root,
        "session-start",
        &[],
        &input("SessionStart", &root, "audit"),
    );
    assert_eq!(code, 0);
    // reaches its scratch: exit 3, the refusal on stderr, stdout empty
    let (code, stdout, stderr) = check(&root, &root, &["--json"], None);
    assert_eq!((code, stdout.as_str()), (3, ""), "{stderr}");
    assert!(
        stderr.starts_with("error: the check judged nothing: the hooks' scratch directory "),
        "{stderr}"
    );
    // the session cannot be resolved first: an UNJUDGED document with no units, exit 0
    let (code, stdout, stderr) = check(&root, &root, &["--json", "--session", "audit"], None);
    assert_eq!((code, stderr.as_str()), (0, ""), "{stdout}");
    let doc: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout}"));
    assert_eq!(doc["units"], json!([]), "{doc}");
    assert_eq!(doc["stop"]["whole_answer"], json!(false), "{doc}");
    // with --require-pass: the same document, exit 7, "no unit to judge" on stderr
    let (code, stdout, stderr) = check(
        &root,
        &root,
        &["--json", "--session", "audit", "--require-pass"],
        None,
    );
    assert_eq!(code, 7, "{stdout} {stderr}");
    let doc: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout}"));
    assert_eq!(doc["units"], json!([]), "{doc}");
    assert!(stderr.contains("there is no unit to judge"), "{stderr}");
    assert!(!log.exists(), "a judge ran");
}

/// Lane C2.4 of 0.11.2, ruling 2 row 1 (the Claude reviewer, measured in a user namespace): an
/// existing scratch directory another account owns (mode 0700) was refused only after the check
/// wrote its `.gitignore` into it and cleared that account's stale `tmp-r…`. In a user namespace
/// (`unshare --map-root-user --map-auto`: uid 0 there is this account, uid 1000 there a
/// subordinate id, another account) the check is refused with the words and the other account's
/// directory is as it was: its listing and its stale entry. Skipped, with the cause, where the
/// setup itself cannot be done: no such namespace can be made, or the directory cannot be given to
/// another account inside it (a runner that restricts unprivileged namespaces). The order holds
/// on every platform by the unit member
/// `another_accounts_scratch_directory_is_refused_before_its_gitignore_is_written`.
#[test]
fn a_scratch_directory_another_account_owns_is_left_as_it_was() {
    let scratch = Scratch::new("agent-check-scratch-other-account");
    let (home, root) = repository(&scratch);
    let fail = scratch.join("judge");
    judge(&fail, "fail", None);
    silence_a_lint(&root);
    let base = home.join(".local/state/deep-diff-forge/scratch");
    std::fs::create_dir_all(base.join("tmp-r0123456789abcdef/work")).unwrap();
    let out = scratch.join("seen");
    std::fs::create_dir(&out).unwrap();
    // in the namespace: the directory given to uid 1000 there (the setup), the check run, what is
    // there after read, and the directory given back to this account (uid 0 there) for the cleanup
    let inner = r#"set -u
B=$1; S=$2; J=$3; O=$4
if chown -R 1000:1000 "$S" && chmod 0700 "$S"; then
  "$B" agent check --judge "$J" </dev/null >"$O/stdout" 2>"$O/stderr"; echo $? >"$O/rc"
  ls -A "$S" >"$O/after"; ls -A "$S/tmp-r0123456789abcdef" >"$O/after-stale"
  stat -c %u "$S" >"$O/owner"
else
  echo setup >"$O/rc"
fi
chown -R 0:0 "$S"
exit 0
"#;
    let done = Command::new("unshare")
        .args(["--map-root-user", "--map-auto", "sh", "-c", inner, "sh"])
        .arg(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .arg(&base)
        .arg(&fail)
        .arg(&out)
        .current_dir(&root)
        .envs(ISOLATE)
        .env("HOME", &home)
        .env_remove("XDG_STATE_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("CLAUDE_PROJECT_DIR")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output();
    let read = |name: &str| std::fs::read_to_string(out.join(name)).unwrap_or_default();
    // The skip is decided by the setup itself, never by a separate probe.
    let said =
        |done: &std::process::Output| String::from_utf8_lossy(&done.stderr).trim().to_owned();
    match &done {
        Err(e) => {
            eprintln!("SKIPPED: unshare could not be started: {e}");
            return;
        }
        Ok(done) if !done.status.success() || read("rc").is_empty() => {
            eprintln!(
                "SKIPPED: no user namespace with subordinate ids could be made here ({}): {}",
                done.status,
                said(done)
            );
            return;
        }
        Ok(done) if read("rc").trim() == "setup" => {
            eprintln!(
                "SKIPPED: the directory could not be given to another account in the user namespace: {}",
                said(done)
            );
            return;
        }
        Ok(_) => {}
    }
    assert_eq!(
        read("owner").trim(),
        "1000",
        "(control) the directory was not another account's"
    );
    assert_eq!(
        (read("after").trim(), read("after-stale").trim()),
        ("tmp-r0123456789abcdef", "work"),
        "the other account's scratch directory was written into or cleared before the refusal"
    );
    assert_eq!(read("rc").trim(), "3", "{}", read("stderr"));
    assert!(read("stdout").is_empty(), "{}", read("stdout"));
    assert!(
        read("stderr").contains("is not the user's alone"),
        "{}",
        read("stderr")
    );
}

// ---- Lane CLI-2 of 0.11.3 (register KI-362, item 4): its members, kept together here ----

/// Lane CLI-2, the ruling on its QUESTION 4: `agent check --judge X` where X is not a regular
/// file (a name that does not exist, an absolute path that does not exist, a directory, a
/// dangling link, a bare word that names a program on `PATH`) goes on as before: every unit UNJUDGED, no ledger record
/// (`ledger: null`), exit 0, and 7 with `--require-pass`. Only the unit's reason changed: it says
/// setup's words for the same value, "--judge X: could not resolve this path to a regular file"
/// (ruling 1 row 1), where it said "forge-warden was not found (install it, or name it with
/// --judge PATH)" to someone who named it. A bare word is
/// a path from the current directory and is never looked up on `PATH`: the program of that name
/// on `PATH` does not run. The control: the judge the hook names judges the unit.
#[test]
fn a_judge_named_that_is_no_file_is_said_in_setup_s_words() {
    let scratch = Scratch::new("cli2-judge-no-file");
    let (home, root) = repository(&scratch);
    let judge_path = scratch.join("forge-warden");
    judge(&judge_path, "policy", None);
    install(&home, &judge_path);
    silence_a_lint(&root);
    // a program named forge-warden on PATH, which must not run
    let on_path = scratch.join("bin");
    std::fs::create_dir(&on_path).unwrap();
    let ran = scratch.join("ran-from-path");
    write_program(
        &on_path.join("forge-warden"),
        &format!("#!/bin/sh\ntouch '{}'\nexit 0\n", ran.display()),
    );
    let missing = scratch.join("no-such-judge");
    let directory = scratch.join("home");
    let dangling = scratch.join("dangling-judge");
    std::os::unix::fs::symlink(scratch.join("nowhere"), &dangling).unwrap();
    for (named, path) in [
        ("nonexist", None),
        (missing.to_str().unwrap(), None),
        (directory.to_str().unwrap(), None),
        (dangling.to_str().unwrap(), None),
        ("forge-warden", Some(on_path.as_path())),
    ] {
        let doc = check_json(&home, &root, &["--judge", named], path);
        assert_eq!(doc["judge"]["program"], named, "{doc:#}");
        assert_eq!(doc["ledger"], Value::Null, "no ledger record: {named}");
        assert_eq!(doc["unjudged"], Value::Null, "{named}: {doc:#}");
        let units = doc["units"].as_array().unwrap();
        assert!(!units.is_empty(), "{named}: {doc:#}");
        for unit in units {
            assert_eq!(unit["outcome"], "unjudged", "{named}: {unit:#}");
            assert_eq!(
                unit["reason"],
                format!("--judge {named}: could not resolve this path to a regular file"),
                "{named}: the reason"
            );
        }
        let (code, stdout, stderr) = check(&home, &root, &["--judge", named], path);
        assert_eq!((code, stderr.as_str()), (0, ""), "{named}: {stdout}");
        assert!(
            stdout.starts_with(&format!(
                "The uncommitted change: UNJUDGED: --judge {named}: could not resolve this path to a regular file\n"
            )),
            "{named}: the text form: {stdout}"
        );
        let (code, _, stderr) = check(&home, &root, &["--require-pass", "--judge", named], path);
        assert_eq!(code, 7, "{named}: --require-pass: {stderr}");
    }
    assert!(!ran.exists(), "the forge-warden on PATH ran");
    // a unit refused before judge selection keeps its own reason (ruling 1 row 2): the base
    // commit has no policy file
    let bare = scratch.join("repo-without-policy");
    std::fs::create_dir(&bare).unwrap();
    git(&bare, &["init", "--quiet"]);
    std::fs::write(bare.join("a.rs"), "fn a() {}\nfn b() {}\n").unwrap();
    git(&bare, &["add", "--all"]);
    git(&bare, &["commit", "--quiet", "-m", "base"]);
    silence_a_lint(&bare);
    let doc = check_json(&home, &bare, &["--judge", "nonexist"], None);
    assert_eq!(doc["ledger"], Value::Null, "no ledger record: no policy");
    let units = doc["units"].as_array().unwrap();
    assert!(!units.is_empty(), "no policy: {doc:#}");
    for unit in units {
        assert_eq!(unit["outcome"], "unjudged", "no policy: {unit:#}");
        assert_eq!(
            unit["reason"], "the base commit has no policy file \"warden.toml\"",
            "no policy: a unit refused earlier keeps its own reason"
        );
    }
    // the control: the judge the Stop hook names
    let doc = check_json(&home, &root, &[], None);
    assert_eq!(doc["units"][0]["outcome"], "fail", "the control: {doc:#}");
}

/// Lane CLI-2, the ruling on its QUESTION 4: the words of a judge that is not found stay as they
/// were for every caller but `agent check`: a stop whose hook names a judge that is no file is
/// UNJUDGED with "forge-warden was not found (install it, or name it with --judge PATH)".
#[test]
fn a_stop_whose_hook_names_a_missing_judge_keeps_its_words() {
    let scratch = Scratch::new("cli2-stop-missing-judge");
    let (home, root) = repository(&scratch);
    silence_a_lint(&root);
    let missing = scratch.join("no-such-judge");
    let (code, stdout, stderr) = hook(
        &home,
        "stop",
        &["--judge", missing.to_str().unwrap()],
        &input("Stop", &root, "cli2-missing"),
    );
    assert_eq!(code, 0, "{stderr}");
    assert!(
        stdout.contains("forge-warden was not found (install it, or name it with --judge PATH)"),
        "{stdout}"
    );
    assert!(
        !stdout.contains("could not resolve this path to a regular file"),
        "{stdout}"
    );
}

/// Lane CLI-2, item 4's second half: a check that stops before it judges (no judge: the
/// registered Stop hook names none) said "base: none (none)" in its text form, also with
/// `--session` and `--base`, as if no base were there. It now says that it reported none and
/// that why is on its first line (ruling 1 row 6: "not reported", since a user can have named a
/// base); the `--json` form keeps `base: null`, and the exit status stays 0.
#[test]
fn a_check_that_judges_nothing_says_it_named_no_base() {
    let scratch = Scratch::new("cli2-no-base");
    let (home, root) = repository(&scratch);
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    let stop = format!(
        "'{}' agent hook stop --client claude",
        this_binary().display()
    );
    let settings = json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": stop}]}]}});
    std::fs::write(home.join(".claude/settings.json"), settings.to_string()).unwrap();
    silence_a_lint(&root);
    let empty = scratch.join("empty-path");
    std::fs::create_dir(&empty).unwrap();
    let (code, _, stderr) = hook(
        &home,
        "session-start",
        &[],
        &input("SessionStart", &root, "cli2-nobase"),
    );
    assert_eq!(code, 0, "{stderr}");
    for args in [&[][..], &["--session", "cli2-nobase"], &["--base", "HEAD"]] {
        let (code, stdout, stderr) = check(&home, &root, args, Some(&empty));
        assert_eq!((code, stderr.as_str()), (0, ""), "{args:?}: {stdout}");
        let lines: Vec<&str> = stdout.lines().collect();
        assert!(
            lines[0].starts_with("UNJUDGED: the registered Stop hook names no --judge"),
            "{args:?}: {stdout}"
        );
        assert!(
            lines.contains(
                &"base: not reported: the check stopped before it judged (the UNJUDGED line above says why)"
            ),
            "{args:?}: {stdout}"
        );
        assert!(!stdout.contains("base: none (none)"), "{args:?}: {stdout}");
        let doc = check_json(&home, &root, args, Some(&empty));
        assert_eq!(doc["base"], Value::Null, "{args:?}: {doc:#}");
    }
}
