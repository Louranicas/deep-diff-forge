//! Release 0.11.2, package NOANS (KI-489): a required reading of Git, of the project's ledger or
//! of the file system that gives no answer is not a "no". Each member has its control (the same
//! steps with nothing wrong), the fault, and, where the row has one, the clean repeat after the
//! fault is taken away; it reads what the hook said, the session's state, the ledger and the
//! judge's log, and lists every expectation that does not hold under the row's name.
//!
//! The faults are of two kinds, and each member says which it uses. A REAL condition is a mode, a
//! damaged object or a damaged repository that the real Git meets. An ARTIFICIAL fault is made by
//! the stand-in `git` that is alone first on `PATH`: it writes down every start, runs the real
//! Git, and at the start it is told to (the nth whose arguments match a pattern, counted in its
//! own file, so no clock decides) fails as a Git that could not read (`fail`: exit 128, no
//! output), writes a line that is no listing (`garble`), writes more than the bound of a short
//! answer (`flood`), runs a script once the real Git has ended (`then`), refuses an option as a
//! Git that does not know it (`unsupported`), or gives the first entry of the list alone and
//! succeeds (`short`).
//!
//! The stand-in judge gives one rule a line of its policy (`rule ID SEVERITY WORD`), logs every
//! run with the range it was bound to, and takes bound mode where the file `judge.bound` stands.
//! A policy line `@verified` holds a change that carries no verified range.
#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives real processes, the environment and wall-clock time"
)]

use deep_diff_forge_testkit::Scratch;
use serde_json::{Value, json};
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The line the rule of [`STRICT`] fails: a word of these tests, nothing like a secret.
const KEY: &str = "const K: &str = \"MARKERWORD-ONE\";\n";
const STRICT: &str = "rule no-marker fail MARKERWORD\n";
const LOOSE: &str = "rule no-todo hold NEVER-WRITTEN-ANYWHERE\n";

/// What every Git of these tests runs with: no configuration of the user or the system, one
/// identity and one time, so that two projects made by the same steps have the same commits.
const ISOLATE: [(&str, &str); 2] = [
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
];
const WHO: [(&str, &str); 6] = [
    ("GIT_AUTHOR_NAME", "ddf"),
    ("GIT_AUTHOR_EMAIL", "ddf@example.invalid"),
    ("GIT_AUTHOR_DATE", "1700000000 +0000"),
    ("GIT_COMMITTER_NAME", "ddf"),
    ("GIT_COMMITTER_EMAIL", "ddf@example.invalid"),
    ("GIT_COMMITTER_DATE", "1700000000 +0000"),
];

const STAND_IN_GIT: &str = r#"#!/bin/sh
d='@DIR@'
printf '%s\n' "$*" >> "$d/starts"
if [ -f "$d/fault" ]; then
  { read -r nth; read -r what; IFS= read -r pat; } < "$d/fault"
  case "$*" in
  $pat)
    n=1
    if [ -f "$d/seen" ]; then while read -r _; do n=$((n+1)); done < "$d/seen"; fi
    echo x >> "$d/seen"
    if [ "$nth" = 0 ] || [ "$nth" = "$n" ]; then
      echo "$n" >> "$d/fired"
      case "$what" in
        fail) echo 'fatal: the stand-in could not read' >&2; exit 128;;
        garble) echo 'commit not-an-id';;
        flood) head -c 3000000 /dev/zero | tr '\0' a; exit 0;;
        then) '@GIT@' "$@"; rc=$?; sh "$d/then" < /dev/null; exit "$rc";;
        unsupported) echo "error: unknown option \`exists'" >&2; exit 129;;
        short) '@GIT@' "$@" | tr '\0' '\n' | sed '/^$/q' | tr '\n' '\0'; exit 0;;
      esac
    fi;;
  esac
fi
exec '@GIT@' "$@"
"#;

const JUDGE: &str = r#"#!/bin/sh
d='@DIR@'
if [ "$1" = check ] && [ "$2" = --help ]; then
  if [ -e "$d/judge.no-help" ]; then echo 'the help could not be written' >&2; exit 3; fi
  if [ -e "$d/judge.bound" ]; then echo 'usage: forge-warden check --policy P --patch F --ranker R --repo D --base B --head H --json'
  else echo 'usage: forge-warden check --policy P --patch F --ranker R --json'; fi
  exit 0
fi
if [ -e "$d/while" ]; then mv "$d/while" "$d/while.run"; sh "$d/while.run" < /dev/null; fi
policy=; patch=; ranker=; repo=; base=; head=
while [ $# -gt 0 ]; do
  case "$1" in
    --policy) policy="$2";; --patch) patch="$2";; --ranker) ranker="$2";;
    --repo) repo="$2";; --base) base="$2";; --head) head="$2";;
  esac
  shift
done
sum() { sha256sum < "$1" | cut -d' ' -f1; }
p="$(sum "$policy")"; f="$(sum "$patch")"; r="$(sum "$ranker")"
added="$(grep '^+' "$patch" | grep -v -e '^+++ ' -e '^+rule ' -e '^+@' -e '^+#pad')"
rules=; passed=0; held=0; failed=0
while read -r kind id severity word; do
  hit=
  case "$kind" in
    @verified) id=claims-verified; severity=hold; if [ -z "$repo" ]; then hit=1; fi;;
    rule) if printf '%s\n' "$added" | grep -qF -- "$word"; then hit=1; fi;;
    '#pad'*) break;;
    *) continue;;
  esac
  if [ -n "$hit" ]; then outcome="$severity"; violations="[{\"signal\":\"$id\",\"path\":\"p\",\"message\":\"m\"}]"
  else outcome=pass; violations='[]'; fi
  case "$outcome" in pass) passed=$((passed+1));; hold) held=$((held+1));; fail) failed=$((failed+1));; esac
  rules="$rules${rules:+,}{\"id\":\"$id\",\"kind\":\"forbid_signal\",\"severity\":\"$severity\",\"outcome\":\"$outcome\",\"why\":\"w\",\"violations\":$violations}"
done < "$policy"
if [ "$failed" -gt 0 ]; then verdict=fail; code=7; name=policy_fail; action=change_input
elif [ "$held" -gt 0 ]; then verdict=hold; code=8; name=policy_hold; action=review_evidence
else verdict=pass; code=0; name=pass; action=proceed; fi
what="${base:--}..${head:--}"
if grep -q '^+# deep-diff-forge doctor probe$' "$patch"; then what=probe; fi
printf '%s %s\n' "$what" "$verdict" >> "$d/judged"
claims=; v=v2
if [ -n "$repo" ]; then v=v3; claims=",\"claims\":{\"base\":\"$base\",\"head\":\"$head\",\"merge_base\":\"$base\",\"verified\":true}"; fi
seals="{\"policy_sha256\":\"$p\",\"rank_sha256\":\"$f\",\"patch_sha256\":\"$f\",\"patch_facts_sha256\":null,\"provenance\":\"produced\",\"ranked_by\":{\"version\":\"stand-in\",\"sha256\":\"$r\"},\"git\":{\"path\":\"/usr/bin/git\",\"version\":\"git version 2.56.0\",\"sha256\":\"$p\",\"admission\":\"approved\",\"allowlist_sha256\":\"$f\"}$claims}"
printf '{"schema":"forge-warden.verdict.%s","tool":{"name":"forge-warden","version":"0.2.0"},"evaluated_on":"2026-11-14","seals":%s,"verdict":"%s","exit":{"code":%s,"name":"%s","action":"%s"},"summary":{"files":1,"rules":%s,"passed":%s,"waived":0,"held":%s,"failed":%s},"rules":[%s],"expired_waivers":[],"unused_waivers":[],"notes":[]}\n' \
  "$v" "$seals" "$verdict" "$code" "$name" "$action" "$((passed+held+failed))" "$passed" "$held" "$failed" "$rules"
exit "$code"
"#;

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

/// The binary in a user and mount namespace of its own, a tmpfs mounted at `at`, as this account
/// and with no capability left (with one it could read what a mode of 000 shuts).
fn mounted(at: &Path) -> Command {
    let mut command = Command::new("unshare");
    command
        .args(["--map-current-user", "--keep-caps", "-m", "sh", "-c"])
        .arg(r#"mount -t tmpfs none "$0" && exec setpriv --ambient-caps=-all --inh-caps=-all "$@""#)
        .arg(at)
        .arg(env!("CARGO_BIN_EXE_deep-diff-forge"));
    command
}

/// Whether [`mounted`] can be made here.
fn mounts_here(dir: &Path) -> bool {
    mounted(dir)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// The Git the tests' own `PATH` finds, which the stand-in runs.
fn real_git() -> PathBuf {
    let path = std::env::var_os("PATH").unwrap();
    std::env::split_paths(&path)
        .map(|dir| dir.join("git"))
        .find(|git| git.is_file())
        .expect("a git on PATH")
}

/// The real Git in `root`, for the steps of a member (never the stand-in).
fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new(real_git())
        .current_dir(root)
        .envs(ISOLATE)
        .envs(WHO)
        .args(["-c", "init.defaultBranch=main", "-c", "gc.auto=0"])
        .args(["-c", "maintenance.auto=false", "-c", "commit.gpgSign=false"])
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// A mode of 000 stops only a user that is not root: a member that uses one says so and proves it
/// before it reads anything else.
fn shut(path: &Path) {
    mode(path, 0);
    let opens = if path.is_dir() {
        std::fs::read_dir(path).is_ok()
    } else {
        std::fs::File::open(path).is_ok()
    };
    assert!(
        !opens,
        "{} can still be read with mode 000: these tests need a user that is not root",
        path.display()
    );
}

/// The expectations of one row: every one that does not hold is listed, so a red member shows the
/// row's whole effect and not its first line alone.
struct Row {
    name: &'static str,
    wrong: Vec<String>,
}

impl Row {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            wrong: Vec::new(),
        }
    }

    /// A control or a step of the fixture: the member is no evidence without it.
    fn control(&self, holds: bool, what: &str, seen: &dyn std::fmt::Debug) {
        assert!(holds, "{} CONTROL: {what}: {seen:?}", self.name);
    }

    /// What the repaired product must do under the fault, or after it.
    fn must(&mut self, holds: bool, what: &str, seen: &dyn std::fmt::Debug) {
        if !holds {
            self.wrong.push(format!("{what}; seen: {seen:?}"));
        }
    }

    fn done(self) {
        assert!(
            self.wrong.is_empty(),
            "{}: a reading that gave no answer was taken for one:\n- {}",
            self.name,
            self.wrong.join("\n- ")
        );
    }
}

/// One scratch project: its repository, the home and state of its hooks, the stand-ins.
struct Project {
    root: PathBuf,
    dir: PathBuf,
    /// `GIT_CEILING_DIRECTORIES` of the hooks, when a member sets one.
    ceiling: std::cell::RefCell<Option<PathBuf>>,
    /// A directory a file system of its own is mounted at, for the hooks alone.
    mount: std::cell::RefCell<Option<PathBuf>>,
    _scratch: Scratch,
}

/// Where a hook runs: the directory of its input, and the one the client names, if it does.
#[derive(Clone, Copy)]
struct At<'a> {
    cwd: &'a Path,
    client: Option<&'a Path>,
}

fn project(label: &str, policy: &str) -> Project {
    let scratch = Scratch::new(&format!("na-{label}"));
    let dir = std::fs::canonicalize(scratch.join(".")).unwrap();
    for made in ["bin", "home/.claude", "s", "repo", "out"] {
        std::fs::create_dir_all(dir.join(made)).unwrap();
    }
    let fill = |body: &str| {
        body.replace("@DIR@", &dir.display().to_string())
            .replace("@GIT@", &real_git().display().to_string())
    };
    write_program(&dir.join("bin/git"), &fill(STAND_IN_GIT));
    write_program(&dir.join("judge"), &fill(JUDGE));
    let command = format!(
        "'{}' agent hook stop --client claude --judge '{}'",
        env!("CARGO_BIN_EXE_deep-diff-forge"),
        dir.join("judge").display()
    );
    let settings =
        json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": command}]}]}});
    std::fs::write(dir.join("home/.claude/settings.json"), settings.to_string()).unwrap();
    let made = Project {
        root: dir.join("repo"),
        dir,
        ceiling: std::cell::RefCell::default(),
        mount: std::cell::RefCell::default(),
        _scratch: scratch,
    };
    Project::repository(&made.root, policy);
    made
}

impl Project {
    /// A repository at `root` with one commit: `a.rs` and the policy.
    fn repository(root: &Path, policy: &str) {
        std::fs::create_dir_all(root).unwrap();
        git(root, &["init", "--quiet"]);
        commit_in(
            root,
            "base",
            &[("a.rs", "fn a() {}\n"), ("warden.toml", policy)],
        );
    }

    fn commit(&self, message: &str, files: &[(&str, &str)]) -> String {
        commit_in(&self.root, message, files)
    }

    fn head(&self) -> String {
        git(&self.root, &["rev-parse", "HEAD"])
    }

    /// Plant an artificial fault for the next run alone (the head of this file): at the `nth`
    /// start whose arguments match `pattern` (0: at every one).
    fn plant(&self, nth: usize, what: &str, pattern: &str) {
        std::fs::write(
            self.dir.join("fault"),
            format!("{nth}\n{what}\n{pattern}\n"),
        )
        .unwrap();
    }

    /// Run the binary with the stand-in Git first on `PATH`; a planted fault is taken away after
    /// it, and how often it was met is the last value.
    fn run(&self, args: &[&str], input: &str, at: At<'_>) -> (Option<i32>, String, usize) {
        for gone in ["starts", "seen", "fired"] {
            let _ = std::fs::remove_file(self.dir.join(gone));
        }
        let path = std::env::var_os("PATH").unwrap();
        let path = std::env::join_paths(
            std::iter::once(self.dir.join("bin")).chain(std::env::split_paths(&path)),
        )
        .unwrap();
        let mut command = match &*self.mount.borrow() {
            Some(at) => mounted(at),
            None => Command::new(env!("CARGO_BIN_EXE_deep-diff-forge")),
        };
        command
            .current_dir(if at.cwd.is_dir() && std::fs::read_dir(at.cwd).is_ok() {
                at.cwd
            } else {
                &self.dir
            })
            .envs(ISOLATE)
            .env("PATH", path)
            .env("HOME", self.dir.join("home"))
            .env("XDG_STATE_HOME", self.dir.join("s"))
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("GIT_CEILING_DIRECTORIES")
            .env_remove("CLAUDE_PROJECT_DIR")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(client) = at.client {
            command.env("CLAUDE_PROJECT_DIR", client);
        }
        if let Some(ceiling) = &*self.ceiling.borrow() {
            command.env("GIT_CEILING_DIRECTORIES", ceiling);
        }
        let mut child = command.spawn().unwrap();
        // (a command that refuses before it reads its input closes it: that is its own answer)
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        let out = child.wait_with_output().unwrap();
        let _ = std::fs::remove_file(self.dir.join("fault"));
        let fired = std::fs::read_to_string(self.dir.join("fired"))
            .unwrap_or_default()
            .lines()
            .count();
        (
            out.status.code(),
            String::from_utf8(out.stdout).unwrap(),
            fired,
        )
    }

    /// The Git starts of the last run, each its arguments on one line.
    fn starts(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("starts"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn hook(&self, event: &str, session: &str, source: &str, at: At<'_>) -> Said {
        let judge = self.dir.join("judge");
        let input = if event == "stop" {
            json!({"hook_event_name": "Stop", "session_id": session, "cwd": at.cwd,
                "stop_hook_active": source == "active"})
        } else if event == "post-tool" {
            json!({"hook_event_name": "PostToolUse", "session_id": session, "cwd": at.cwd,
                "tool_name": "Bash"})
        } else {
            json!({"hook_event_name": "SessionStart", "session_id": session, "cwd": at.cwd,
                "source": source})
        };
        let (code, out, fired) = self.run(
            &[
                "agent",
                "hook",
                event,
                "--client",
                "claude",
                "--judge",
                judge.to_str().unwrap(),
            ],
            &input.to_string(),
            at,
        );
        assert_eq!(code, Some(0), "{event}: a hook exits 0: {out}");
        // (a start says plain text, which Claude Code gives the agent; the others say a document)
        let doc: Value = if out.is_empty() {
            Value::Null
        } else if event != "session-start" {
            serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}"))
        } else {
            json!({"hookSpecificOutput": {"additionalContext": out}})
        };
        let text = [
            &doc["reason"],
            &doc["systemMessage"],
            &doc["hookSpecificOutput"]["additionalContext"],
        ]
        .into_iter()
        .find_map(Value::as_str)
        .unwrap_or_default();
        Said {
            blocks: doc["decision"] == "block",
            text: text.split_whitespace().collect::<Vec<_>>().join(" "),
            fired,
        }
    }

    fn here(&self) -> At<'_> {
        At {
            cwd: &self.root,
            client: None,
        }
    }

    fn start(&self, session: &str) -> Said {
        self.hook("session-start", session, "startup", self.here())
    }

    /// A start that goes on with a conversation: `source` is `resume`, `compact` or `clear`.
    fn go_on(&self, session: &str, source: &str) -> Said {
        self.hook("session-start", session, source, self.here())
    }

    /// A linked working tree at `at`, on no branch.
    fn linked(&self, at: &Path) {
        let at = at.to_str().unwrap();
        git(&self.root, &["worktree", "add", "--quiet", "--detach", at]);
    }

    /// The ledger has a stop's record that something was not judged.
    fn records_unjudged(&self) -> bool {
        of_kind(&self.ledger(), "stop")
            .iter()
            .any(|r| r["outcome"] == "unjudged")
    }

    fn stop(&self, session: &str) -> Said {
        self.hook("stop", session, "", self.here())
    }

    /// A stop that follows a block.
    fn stop_active(&self, session: &str) -> Said {
        self.hook("stop", session, "active", self.here())
    }

    /// `agent check --session S --require-pass --json`: its exit, whether it says its answer is
    /// whole, the document and how often a planted fault was met.
    fn check(&self, session: &str) -> (Option<i32>, Value, Value, usize) {
        let (code, out, fired) = self.run(
            &[
                "agent",
                "check",
                "--session",
                session,
                "--require-pass",
                "--json",
            ],
            "",
            self.here(),
        );
        let doc: Value = serde_json::from_str(&out).unwrap_or(Value::String(out));
        (code, doc["stop"]["whole_answer"].clone(), doc, fired)
    }

    /// The exit of `agent verify-branch RANGE`.
    fn verify(&self, range: &str) -> Option<i32> {
        self.run(
            &["agent", "verify-branch", range, "--json"],
            "",
            self.here(),
        )
        .0
    }

    fn own(&self) -> PathBuf {
        self.root.join(".git/deep-diff-forge")
    }

    /// The records of the ledger; a line that is none is passed over.
    fn ledger(&self) -> Vec<Value> {
        ledger_of(&self.root)
    }

    /// The outcomes the ledger records of the commit `id`, in order.
    fn outcomes(&self, id: &str) -> Vec<String> {
        let unit = format!("commit:{id}");
        self.ledger()
            .iter()
            .filter(|r| r["kind"] == "stop" && r["unit"] == unit.as_str())
            .map(|r| r["outcome"].as_str().unwrap().to_owned())
            .collect()
    }

    /// The commit `id` has been failed, and nothing else was ever recorded of it.
    fn only_failed(&self, id: &str) -> bool {
        let outcomes = self.outcomes(id);
        !outcomes.is_empty() && outcomes.iter().all(|outcome| outcome == "fail")
    }

    /// Move the objects `ids` into a pack that cannot be read (mode 000): Git then answers for a
    /// commit of them as for one that is not there. The pack, for its mode to be put right.
    fn pack_away(&self, ids: &[&str]) -> PathBuf {
        let packs = self.root.join(".git/objects/pack");
        let mut packer = Command::new(real_git())
            .current_dir(&self.root)
            .envs(ISOLATE)
            .args(["pack-objects", "-q"])
            .arg(packs.join("pack"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(packer.stdin.take().unwrap(), "{}", ids.join("\n")).unwrap();
        let out = packer.wait_with_output().unwrap();
        assert!(out.status.success());
        let name = String::from_utf8(out.stdout).unwrap();
        let pack = packs.join(format!("pack-{}.pack", name.trim()));
        for id in ids {
            std::fs::remove_file(self.object(id)).unwrap();
        }
        shut(&pack);
        pack
    }

    fn state_file(&self, session: &str) -> PathBuf {
        let name = deep_diff_forge_core::sha256_hex(session.as_bytes());
        self.dir
            .join("s/deep-diff-forge/hooks")
            .join(format!("session-{}.json", &name[..32]))
    }

    /// What the session's state records of its project (`Null`: nothing).
    fn recorded(&self, session: &str) -> Value {
        std::fs::read_to_string(self.state_file(session))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .map_or(Value::Null, |state| state["project"].clone())
    }

    /// Damage the key of the hooks' state, so that the next stop has none it can use; the bytes
    /// that put it right.
    fn spoil_state(&self) -> Vec<u8> {
        let key = self.dir.join("s/deep-diff-forge/hooks/key");
        let kept = std::fs::read(&key).unwrap();
        std::fs::write(&key, "x").unwrap();
        kept
    }

    /// Forget the runs of the judge so far (a session's start asks it about the policy).
    fn forget_runs(&self) {
        let _ = std::fs::remove_file(self.dir.join("judged"));
    }

    /// The runs of the judge since, each `BASE..HEAD VERDICT` (`-..-` for one not bound).
    fn judged(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("judged"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// The file of the loose object `id`.
    fn object(&self, id: &str) -> PathBuf {
        self.root.join(".git/objects").join(&id[..2]).join(&id[2..])
    }

    /// Damage the first line of the ledger that has `mark`: `cut` takes its second half away, and
    /// `digit` changes one digit of the digest a baseline names, which leaves JSON that is no
    /// whole record.
    fn damage_line(&self, mark: &str, how: &str) {
        let path = self.own().join("ledger.jsonl");
        let text = std::fs::read_to_string(&path).unwrap();
        let mut found = false;
        let lines: String = text
            .lines()
            .map(|line| {
                if !found && line.contains(mark) {
                    found = true;
                    if how == "cut" {
                        format!("{}\n", &line[..line.len() / 2])
                    } else {
                        let at = line.find("_sha256\":\"").unwrap() + "_sha256\":\"".len();
                        let other = if line[at..].starts_with('0') {
                            '1'
                        } else {
                            '0'
                        };
                        format!("{}{other}{}\n", &line[..at], &line[at + 1..])
                    }
                } else {
                    format!("{line}\n")
                }
            })
            .collect();
        assert!(found, "no line with {mark}: {text}");
        std::fs::write(&path, lines).unwrap();
    }
}

/// What one hook said, and how often a planted fault was met in it.
struct Said {
    blocks: bool,
    text: String,
    fired: usize,
}

/// Whole: the cause of a red under load can stand at the end of what was said.
impl std::fmt::Debug for Said {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "blocks {}, met {}, said {:?}",
            self.blocks, self.fired, self.text
        )
    }
}

impl Said {
    /// A stop said that something is not judged (what a start says of the stops to come has the
    /// word too: this is asked of a stop alone).
    fn unjudged(&self) -> bool {
        self.text.contains("UNJUDGED")
    }
}

fn commit_in(root: &Path, message: &str, files: &[(&str, &str)]) -> String {
    for (name, text) in files {
        std::fs::write(root.join(name), text).unwrap();
    }
    git(root, &["add", "--all"]);
    git(root, &["commit", "--quiet", "-m", message]);
    git(root, &["rev-parse", "HEAD"])
}

fn ledger_of(root: &Path) -> Vec<Value> {
    let bytes = std::fs::read(root.join(".git/deep-diff-forge/ledger.jsonl")).unwrap_or_default();
    String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn of_kind(ledger: &[Value], kind: &str) -> Vec<Value> {
    ledger
        .iter()
        .filter(|record| record["kind"] == kind)
        .cloned()
        .collect()
}

/// How many of `starts` match all of `words`.
fn count(starts: &[String], words: &[&str]) -> usize {
    starts
        .iter()
        .filter(|start| words.iter().all(|word| start.contains(word)))
        .count()
}

const LISTING: &str = "*for-each-ref*refs/heads refs/tags refs/stash*";
const BEYOND: &str = "*rev-list --topo-order*";
const DISCOVERY: &str = "*rev-parse --show-toplevel --absolute-git-dir --git-common-dir*";

/// Session k0 begins at BASE (policy LOOSE, the accepted one), TIGHT writes `policy`, MARK adds
/// the marked line; then the hooks' state is damaged, so the stop judges without it, under the
/// accepted policy and the one at `HEAD`.
fn second_policy(label: &str, policy: &str) -> (Project, String, Vec<u8>) {
    let p = project(label, LOOSE);
    p.start("k0");
    p.commit("TIGHT", &[("warden.toml", policy)]);
    let mark = p.commit("MARK", &[("m.rs", KEY)]);
    let key = p.spoil_state();
    (p, mark, key)
}

/// A3. The policy at `HEAD` cannot be read at a stop without state: MARK may not pass on the
/// other policy alone. Real: the policy's object with mode 000, and damaged. Artificial: the
/// reading of the commit's tree fails.
#[test]
fn a_second_policy_that_cannot_be_read_passes_nothing() {
    let mut row = Row::new("A3");
    let (p, mark, _) = second_policy("a3", STRICT);
    let said = p.stop("k0");
    row.control(said.blocks, "the stop blocks on MARK", &said);
    row.control(p.only_failed(&mark), "MARK is a fail", &p.outcomes(&mark));

    for how in ["mode 000", "damaged", "failed reading"] {
        let (p, mark, key) = second_policy("a3f", STRICT);
        let base = git(&p.root, &["rev-list", "--max-parents=0", "HEAD"]);
        let object = p.object(&git(&p.root, &["rev-parse", "HEAD:warden.toml"]));
        let bytes = std::fs::read(&object).unwrap();
        match how {
            "mode 000" => shut(&object),
            "damaged" => {
                mode(&object, 0o644);
                let mut damaged = bytes.clone();
                damaged[4] ^= 0x5a;
                damaged[5] ^= 0x5a;
                std::fs::write(&object, damaged).unwrap();
            }
            _ => p.plant(0, "fail", &format!("*ls-tree*{mark}*warden.toml*")),
        }
        let said = p.stop("k0");
        row.control(
            how != "failed reading" || said.fired > 0,
            "the fault was met",
            &said,
        );
        row.must(
            said.unjudged(),
            &format!("{how}: the stop says the unit is UNJUDGED"),
            &said,
        );
        row.must(
            !p.outcomes(&mark).iter().any(|o| o == "pass"),
            &format!("{how}: no pass of MARK is recorded"),
            &p.outcomes(&mark),
        );
        mode(&object, 0o644);
        std::fs::write(&object, &bytes).unwrap();
        let again = p.stop("k0");
        row.must(
            again.blocks && p.outcomes(&mark).iter().any(|o| o == "fail"),
            &format!("{how}: the clean repeat judges MARK again and blocks"),
            &(&again, p.outcomes(&mark)),
        );
        std::fs::write(p.dir.join("s/deep-diff-forge/hooks/key"), key).unwrap();
        let range = format!("{base}..HEAD");
        row.must(
            p.verify(&range) == Some(7),
            &format!("{how}: verify-branch of the range is 7 in the end"),
            &p.verify(&range),
        );
    }
    row.done();
}

/// A3, the bound on a file's size: a policy of more than 64 MiB at `HEAD` was not read, which is
/// not "there is no second policy". Real.
#[test]
fn a_second_policy_past_its_size_bound_passes_nothing() {
    let mut row = Row::new("A3 size");
    let pad = format!("#pad {}\n", "x".repeat(250));
    let large = format!("{STRICT}{}", pad.repeat((65 << 20) / pad.len()));
    let (p, mark, _) = second_policy("a3s", &large);
    // (the stop says UNJUDGED today too, but of TIGHT, whose own patch is over its bound)
    p.stop("k0");
    row.must(
        !p.outcomes(&mark).iter().any(|o| o == "pass"),
        "no pass of MARK is recorded",
        &p.outcomes(&mark),
    );
    row.done();
}

/// Session k0 begins at BASE, C1 changes nothing a rule names, the judge takes bound mode.
fn bound_project(label: &str, policy: &str) -> (Project, String, String) {
    let p = project(label, policy);
    std::fs::write(p.dir.join("judge.bound"), "").unwrap();
    p.start("k0");
    let base = p.head();
    let one = p.commit("C1", &[("b.rs", "fn b() {}\n")]);
    p.forget_runs();
    let range = format!("{base}..{one}");
    (p, one, range)
}

/// A4, the eligibility reading: that C1 has one parent could not be read (artificial: that
/// `rev-list` fails). The judge may not be asked without the range and its answer kept as final.
#[test]
fn an_eligibility_that_cannot_be_read_gives_no_final_verdict() {
    let mut row = Row::new("A4 eligibility");
    for (label, policy) in [
        ("plain", STRICT.to_owned()),
        ("verified", format!("{STRICT}@verified\n")),
    ] {
        let (p, one, range) = bound_project("a4", &policy);
        let said = p.stop("k0");
        row.control(
            p.outcomes(&one) == ["pass"],
            "C1 passes",
            &(&said, p.outcomes(&one)),
        );
        row.control(
            p.judged() == [format!("{range} pass")],
            "the judge is given C1's range",
            &p.judged(),
        );
        let readings = count(&p.starts(), &["rev-list --topo-order"]);
        row.control(readings == 3, "the third such reading is C1's", &p.starts());

        let (p, one, range) = bound_project("a4f", &policy);
        p.plant(readings, "fail", BEYOND);
        let said = p.stop("k0");
        row.control(said.fired == 1, "the fault was met", &said);
        no_final_verdict(&mut row, label, &p, &one, &said);
        let again = p.stop("k0");
        row.must(
            p.judged().contains(&format!("{range} pass"))
                && p.outcomes(&one).last().is_some_and(|o| o == "pass"),
            &format!("{label}: the clean repeat judges C1 with its range"),
            &(&again, p.judged(), p.outcomes(&one)),
        );
    }
    row.done();
}

fn no_final_verdict(row: &mut Row, label: &str, p: &Project, one: &str, said: &Said) {
    row.must(
        !p.judged().iter().any(|run| run.starts_with("-..-")),
        &format!("{label}: the judge is not asked without the range"),
        &p.judged(),
    );
    row.must(
        said.unjudged()
            && !p
                .outcomes(one)
                .iter()
                .any(|o| ["pass", "hold", "fail"].contains(&o.as_str())),
        &format!("{label}: C1 is UNJUDGED, with no final verdict"),
        &(said, p.outcomes(one)),
    );
}

/// A4, the capability reading: `check --help` of the judge fails (exit 3, nothing on standard
/// output), which is not "this judge has no bound mode". A judge whose help is read and names no
/// `--repo` is asked without a range, as before.
#[test]
fn a_failed_capability_probe_is_not_no_bound_mode() {
    let mut row = Row::new("A4 capability");
    let (p, one, _) = bound_project("a4c", STRICT);
    std::fs::remove_file(p.dir.join("judge.bound")).unwrap();
    let said = p.stop("k0");
    row.control(
        p.judged() == ["-..- pass"] && p.outcomes(&one) == ["pass"],
        "a judge that says it has no bound mode is asked without a range",
        &(said, p.judged()),
    );

    let (p, one, range) = bound_project("a4p", STRICT);
    std::fs::write(p.dir.join("judge.no-help"), "").unwrap();
    let said = p.stop("k0");
    no_final_verdict(&mut row, "failed help", &p, &one, &said);
    std::fs::remove_file(p.dir.join("judge.no-help")).unwrap();
    let again = p.stop("k0");
    row.must(
        p.judged().contains(&format!("{range} pass")),
        "the clean repeat judges C1 with its range",
        &(again, p.judged()),
    );
    row.done();
}

/// A5. A listing that cannot be read is not a repository with too much history (artificial: a
/// line that is none of `for-each-ref`'s): the start records no session without a baseline. Where
/// the project has its baseline, a later listing is a reading of what is there now, and MARK is
/// judged; what a project that has none may record later is
/// [`a_later_listing_is_not_the_first_baseline`].
#[test]
fn a_malformed_listing_is_not_a_history_past_its_bound() {
    let mut row = Row::new("A5");
    let p = project("a5", STRICT);
    p.start("k0");
    let mark = p.commit("MARK", &[("m.rs", KEY)]);
    let said = p.stop("k0");
    row.control(
        said.blocks && p.outcomes(&mark) == ["fail"],
        "MARK blocks",
        &said,
    );

    let p = project("a5f", STRICT);
    p.plant(1, "garble", "*for-each-ref*");
    let said = p.start("k0");
    row.control(said.fired == 1, "the fault was met", &said);
    let recorded = p.recorded("k0");
    row.must(
        recorded["no_baseline"].is_null(),
        "the state does not say for good that the session has no baseline",
        &recorded,
    );
    row.must(
        of_kind(&p.ledger(), "baseline").is_empty() && !said.text.is_empty(),
        "no baseline is recorded, and the start says that something is not known",
        &(&said, p.ledger()),
    );

    let p = project("a5e", STRICT);
    p.start("k0");
    p.plant(1, "garble", "*for-each-ref*");
    let said = p.start("k1");
    row.control(said.fired == 1, "the fault was met", &said);
    p.start("k1");
    let mark = p.commit("MARK", &[("m.rs", KEY)]);
    let said = p.stop("k1");
    row.must(
        said.blocks && p.outcomes(&mark) == ["fail"] && !said.unjudged(),
        "beside an established baseline, with the listing readable again, MARK is judged whole",
        &(said, p.outcomes(&mark)),
    );
    row.done();
}

/// A6. A bound met by another reading is not a patch over its bound (artificial: each `git
/// hash-object` of a stop in turn writes more than the 4,096 bytes an id is read in; one of them
/// goes before the diff of MARK). The commit is asked about again at the session's next stop.
/// The genuine contract, a patch over its own bound being final, has its members in
/// `agent_hook.rs`.
#[test]
fn another_reading_past_its_bound_is_not_a_patch_past_its_bound() {
    let mut row = Row::new("A6");
    let make = |label| {
        let p = project(label, STRICT);
        p.start("k0");
        let mark = p.commit("MARK", &[("m.rs", KEY)]);
        (p, mark)
    };
    let (p, mark) = make("a6");
    let said = p.stop("k0");
    row.control(said.blocks && p.only_failed(&mark), "MARK blocks", &said);
    let readings = count(&p.starts(), &["hash-object -t tree --stdin"]);
    row.control(readings > 0, "a stop makes such a reading", &p.starts());

    for nth in 1..=readings {
        let (p, mark) = make("a6f");
        p.plant(nth, "flood", "*hash-object -t tree --stdin*");
        let said = p.stop("k0");
        row.control(said.fired == 1, "the fault was met", &(nth, &said));
        let first = p.outcomes(&mark);
        let again = p.stop("k0");
        row.must(
            p.outcomes(&mark).iter().any(|o| o == "fail"),
            &format!("reading {nth} of {readings}: MARK is judged at this stop or the next"),
            &(first, &said, &again),
        );
    }
    row.done();
}

/// A8. The administrative directory of the linked tree a session begins in cannot be read
/// (artificial in its time: `.git/worktrees` is shut once the start's last Git call has ended).
/// The tree is not another tree for that: no start is recorded under a name made of its path,
/// which the next session that goes on in the tree would not find.
#[test]
fn a_tree_that_cannot_be_identified_is_not_another_tree() {
    let mut row = Row::new("A8");
    let make = |label| {
        let p = project(label, STRICT);
        p.start("k0");
        let tree = p.dir.join("wt");
        git(
            &p.root,
            &[
                "worktree",
                "add",
                "--quiet",
                tree.to_str().unwrap(),
                "-b",
                "side",
            ],
        );
        (p, tree)
    };
    let names = |p: &Project| -> Vec<String> {
        of_kind(&p.ledger(), "start")
            .iter()
            .map(|r| r["worktree"].as_str().unwrap().to_owned())
            .collect()
    };
    let (p, tree) = make("a8");
    let at = At {
        cwd: &tree,
        client: None,
    };
    p.hook("session-start", "k1", "startup", at);
    let known = names(&p);
    row.control(
        known.len() == 2 && known[0] == "m" && !known[1].starts_with('x'),
        "the linked tree is known by its directory",
        &known,
    );
    // (the session's own reading comes first; the look at the chain reads them again)
    let walked = 2;
    row.control(
        count(&p.starts(), &["--walk-reflogs --end-of-options HEAD"]) >= walked,
        "the start reads one reflog a tree",
        &p.starts().len(),
    );

    let (p, tree) = make("a8f");
    let trees = p.root.join(".git/worktrees");
    std::fs::write(
        p.dir.join("then"),
        format!("chmod 000 '{}'\n", trees.display()),
    )
    .unwrap();
    p.plant(walked, "then", "*--walk-reflogs --end-of-options HEAD*");
    let at = At {
        cwd: &tree,
        client: None,
    };
    let said = p.hook("session-start", "k1", "startup", at);
    mode(&trees, 0o755);
    row.control(said.fired == 1, "the fault was met", &said);
    row.must(
        !names(&p).iter().any(|name| name.starts_with('x')),
        "no start is recorded under a name made of the tree's path",
        &(said, names(&p)),
    );
    row.done();
}

/// A9. The directory the client names cannot be looked at (real: its parent has mode 000). That
/// is not "it is gone": the session is not bound to the repository of its working directory.
#[test]
fn a_client_directory_that_cannot_be_read_selects_no_other_project() {
    let mut row = Row::new("A9");
    let make = |label| {
        let p = project(label, LOOSE);
        let named = p.dir.join("shut/named");
        Project::repository(&named, STRICT);
        (p, named)
    };
    let top = |p: &Project| p.recorded("k0")["top"].as_str().map(PathBuf::from);
    let (p, named) = make("a9");
    let at = At {
        cwd: &p.root,
        client: Some(&named),
    };
    p.hook("session-start", "k0", "startup", at);
    row.control(
        top(&p).as_deref() == Some(&named),
        "the named project is taken",
        &p.recorded("k0"),
    );
    let (p, named) = make("a9g");
    std::fs::remove_dir_all(&named).unwrap();
    let at = At {
        cwd: &p.root,
        client: Some(&named),
    };
    p.hook("session-start", "k0", "startup", at);
    row.control(
        top(&p).as_deref() == Some(&p.root),
        "a directory that is gone leaves the working directory's",
        &p.recorded("k0"),
    );

    let (p, named) = make("a9f");
    let at = At {
        cwd: &p.root,
        client: Some(&named),
    };
    mode(&p.dir.join("shut"), 0);
    row.control(
        std::fs::metadata(&named).is_err(),
        "the directory cannot be looked at",
        &named,
    );
    let said = p.hook("session-start", "k0", "startup", at);
    mode(&p.dir.join("shut"), 0o755);
    row.must(
        top(&p).is_none(),
        "no other project is recorded for the session",
        &p.recorded("k0"),
    );
    row.must(
        p.ledger().is_empty(),
        "nothing is recorded in the other project's ledger",
        &p.ledger(),
    );
    row.must(!said.text.is_empty(), "the start says so", &said);
    p.hook("session-start", "k0", "startup", at);
    row.must(
        top(&p).as_deref() == Some(&named),
        "with the directory readable the named project is taken",
        &p.recorded("k0"),
    );
    row.done();
}

/// BASE (LOOSE) with session k0, TIGHT writes STRICT and session k1 begins there (after
/// `before_k1`), LOOSEN writes LOOSE back; k2 goes on with the conversation and adds the marked
/// line. The policy at the base k2 is given decides.
fn continued(
    p: &Project,
    before_k1: impl FnOnce(&Project),
    after_k1: impl FnOnce(&Project),
) -> Said {
    p.start("k0");
    p.commit("TIGHT", &[("warden.toml", STRICT)]);
    before_k1(p);
    let said = p.start("k1");
    after_k1(p);
    p.commit("LOOSEN", &[("warden.toml", LOOSE)]);
    said
}

/// A11. The start record of k1 could not be written (real: the ledger has mode 0400). The start
/// says so, and a session that then goes on with the conversation under another id (`resume`,
/// `compact`, `clear`: component controls; which id Claude Code gives such a session was not
/// measured) may not take the start before it, whose policy is another, for the last one: MARK
/// does not pass, then or for good. The session itself, going on or resumed under its own id, has
/// its base in its own state: that holds today and must stay.
#[test]
fn a_start_that_was_not_recorded_is_not_a_finished_start() {
    let mut row = Row::new("A11 start");
    let ledger = |p: &Project| p.own().join("ledger.jsonl");
    for (failed, session, source) in [
        (false, "k2", "resume"),
        (true, "k1", "goes on"),
        (true, "k1", "resume"),
        (true, "k2", "resume"),
        (true, "k2", "compact"),
        (true, "k2", "clear"),
    ] {
        let p = project("a11", LOOSE);
        let start = continued(
            &p,
            |p| mode(&ledger(p), if failed { 0o400 } else { 0o600 }),
            |p| mode(&ledger(p), 0o600),
        );
        if source != "goes on" {
            p.go_on(session, source);
        }
        let mark = p.commit("MARK", &[("m.rs", KEY)]);
        let said = p.stop(session);
        let code = p.verify("HEAD~1..HEAD");
        let passed = p.outcomes(&mark).iter().any(|o| o == "pass");
        let name = format!("write failed {failed}, {session} {source}");
        if !failed || session == "k1" {
            row.control(
                said.blocks && p.only_failed(&mark) && code == Some(7),
                &format!("{name}: MARK fails under TIGHT's policy"),
                &(&said, p.ledger()),
            );
            continue;
        }
        row.must(
            start.text.contains("could not be opened"),
            &format!("{name}: k1's start says that its record was not written"),
            &start,
        );
        row.must(
            !passed && (said.blocks || said.unjudged()) && code == Some(7),
            &format!("{name}: MARK does not pass under an older base, and verify-branch is 7"),
            &(&said, p.outcomes(&mark), code),
        );
    }
    // the hooks' state cannot be written and the ledger can: the start is in the ledger
    let p = project("a11s", LOOSE);
    let state = p.dir.join("s/deep-diff-forge/hooks");
    continued(&p, |_| mode(&state, 0o500), |_| mode(&state, 0o700));
    row.control(
        !p.state_file("k1").exists() && of_kind(&p.ledger(), "start").len() == 2,
        "k1 has no state and its start is recorded",
        &p.ledger(),
    );
    p.go_on("k2", "resume");
    let mark = p.commit("MARK", &[("m.rs", KEY)]);
    let said = p.stop("k2");
    row.control(
        said.blocks && p.only_failed(&mark) && p.verify("HEAD~1..HEAD") == Some(7),
        "state not writable at k1's start: MARK fails under TIGHT's policy",
        &(said, p.outcomes(&mark)),
    );
    row.done();
}

/// A11, with nothing damaged: another process holds the ledger's lock for as long as k1's start
/// waits for it (real). The record is not written, as above, and the same must hold.
#[test]
fn a_start_that_met_a_busy_ledger_is_not_a_finished_start() {
    use nix::fcntl::{Flock, FlockArg};
    let mut row = Row::new("A11 busy");
    for busy in [false, true] {
        let p = project("a11l", LOOSE);
        let held = std::cell::RefCell::new(None);
        let start = continued(
            &p,
            |p| {
                if busy {
                    let file = std::fs::File::open(p.own().join("ledger.jsonl")).unwrap();
                    let lock = Flock::lock(file, FlockArg::LockExclusiveNonblock);
                    *held.borrow_mut() = Some(lock.map_err(|(_, errno)| errno).unwrap());
                }
            },
            |_| drop(held.borrow_mut().take()),
        );
        let starts = of_kind(&p.ledger(), "start").len();
        row.control(
            starts == if busy { 1 } else { 2 },
            "whether k1's start is in the ledger",
            &starts,
        );
        p.go_on("k2", "resume");
        let mark = p.commit("MARK", &[("m.rs", KEY)]);
        let said = p.stop("k2");
        let code = p.verify("HEAD~1..HEAD");
        let holds = !p.outcomes(&mark).iter().any(|o| o == "pass")
            && (said.blocks || said.unjudged())
            && code == Some(7);
        let seen = (&said, p.outcomes(&mark), code);
        if busy {
            row.must(
                holds,
                "k2 does not pass MARK under an older base, and verify-branch is 7",
                &seen,
            );
            row.must(
                start.text.contains("held its lock"),
                "k1's start says that its record was not written",
                &start,
            );
        } else {
            row.control(holds, "k2 fails MARK under TIGHT's policy", &seen);
        }
    }
    row.done();
}

/// A11, the project's first start, which cannot make the hooks' directory (real: `.git` with mode
/// 0555). That the project was not recorded is said, and the next session's baseline does not
/// move past LEFT, which no stop has judged.
#[test]
fn a_project_that_was_not_recorded_is_not_recorded_later_past_unjudged_work() {
    let mut row = Row::new("A11 first");
    for failed in [false, true] {
        let p = project("a11g", STRICT);
        mode(&p.root.join(".git"), if failed { 0o555 } else { 0o755 });
        let start = p.start("k0");
        mode(&p.root.join(".git"), 0o755);
        row.control(
            p.ledger().is_empty() == failed,
            "whether the project was recorded",
            &p.ledger(),
        );
        let left = p.commit("LEFT", &[("l.rs", KEY)]);
        p.start("k1");
        let said = p.stop("k1");
        if !failed {
            row.control(said.blocks && p.only_failed(&left), "LEFT blocks", &said);
            continue;
        }
        row.must(
            start.text.contains("could not be made"),
            "the first start says that the project was not recorded, and why",
            &start.text,
        );
        row.must(
            said.blocks || said.unjudged(),
            "k1's stop fails LEFT or says UNJUDGED",
            &(said, p.outcomes(&left)),
        );
    }
    row.done();
}

/// A12, a start record. The record of k1's start is damaged (real: half its line is gone). The
/// session that goes on may not take the start before it for the last one.
#[test]
fn a_damaged_start_record_does_not_move_the_base() {
    let mut row = Row::new("A12 start");
    let p = project("a12", LOOSE);
    let tight = |p: &Project| git(&p.root, &["rev-parse", "HEAD~1"]);
    continued(&p, |_| {}, |_| {});
    p.go_on("k2", "resume");
    let base = p.recorded("k2")["base"].to_string();
    row.control(
        base.contains(&tight(&p)),
        "k2 begins from TIGHT",
        &p.recorded("k2"),
    );

    let p = project("a12f", LOOSE);
    continued(
        &p,
        |_| {},
        |p| {
            let id = p.head();
            p.damage_line(&format!("\"base\":\"{id}\""), "cut");
        },
    );
    let said = p.go_on("k2", "resume");
    let mark = p.commit("MARK", &[("m.rs", KEY)]);
    let stop = p.stop("k2");
    row.must(
        !p.outcomes(&mark).iter().any(|o| o == "pass"),
        "MARK does not pass under the base of an older start",
        &(p.recorded("k2")["base"].clone(), p.outcomes(&mark)),
    );
    row.must(
        stop.unjudged() || stop.blocks,
        "the stop says that MARK is UNJUDGED, or fails it",
        &(said, stop),
    );
    row.done();
}

/// A12, the baseline. The project's first `baseline` record is damaged (real: half its line is
/// gone, or one digit of its digest is another), with the policy record beside it and, as a project of 0.11.0 has it, without. No new
/// baseline is made of what the repository names now: LEFT, which no stop has judged, would be
/// history, and its policy the accepted one.
#[test]
fn a_damaged_baseline_is_not_made_anew_from_what_is_there_now() {
    let mut row = Row::new("A12 baseline");
    let left = [("warden.toml", LOOSE), ("l.rs", KEY)];
    for bound in [true, false] {
        let make = |label, damaged: Option<&str>| {
            let p = project(label, STRICT);
            p.start("k0");
            let id = p.commit("LEFT", &left);
            if !bound {
                std::fs::remove_file(p.own().join("policy.jsonl")).unwrap();
            }
            if let Some(how) = damaged {
                p.damage_line("\"kind\":\"baseline\"", how);
            }
            p.start("k1");
            (p, id)
        };
        let (p, id) = make("a12b", None);
        let said = p.stop("k1");
        row.control(
            said.blocks && p.outcomes(&id).last().is_some_and(|o| o == "fail"),
            "LEFT blocks",
            &(bound, &said),
        );

        for how in ["cut", "digit"] {
            let (p, id) = make("a12d", Some(how));
            let said = p.stop("k1");
            let name = format!("{how}, policy record {bound}");
            let whole = of_kind(&p.ledger(), "baseline")
                .iter()
                .filter(|r| r["head"] == id.as_str())
                .count();
            row.must(
                whole == 0,
                &format!("{name}: no new baseline is written that takes LEFT in"),
                &whole,
            );
            row.must(
                said.blocks || said.unjudged(),
                &format!("{name}: the stop is not silent about LEFT"),
                &(said, p.outcomes(&id)),
            );
        }
    }
    row.done();
}

/// STRICT at BASE; k0 leaves LEFT (the marked line) with no stop; k1 begins at LEFT and commits
/// OWN, which is harmless.
fn left_behind(label: &str) -> (Project, String) {
    let p = project(label, STRICT);
    p.start("k0");
    let left = p.commit("LEFT", &[("l.rs", KEY)]);
    p.start("k1");
    p.commit("OWN", &[("o.rs", "fn o() {}\n")]);
    (p, left)
}

/// B1. The commits other sessions left could not be listed (artificial: each listing in turn
/// fails): an explicit UNJUDGED, with a record of it, with the session's state and without.
#[test]
fn a_frontier_that_cannot_be_listed_is_said_as_unjudged() {
    let mut row = Row::new("B1");
    for stateless in [false, true] {
        let make = |label| {
            let (p, left) = left_behind(label);
            if stateless {
                p.spoil_state();
            }
            (p, left)
        };
        let (p, left) = make("b1");
        let said = p.stop("k1");
        row.control(
            said.blocks && p.outcomes(&left) == ["fail"],
            "LEFT blocks",
            &(stateless, &said),
        );
        // with its state the stop lists its own commits first, then the frontier
        let nth = if stateless { 1 } else { 2 };
        for (what, pattern) in [("refs", LISTING), ("commits", BEYOND)] {
            let (p, left) = make("b1f");
            p.plant(nth, "fail", pattern);
            let said = p.stop("k1");
            let name = format!("stateless {stateless}, the listing of {what}");
            row.control(said.fired == 1, "the fault was met", &(&name, &said));
            row.must(
                said.unjudged(),
                &format!("{name}: the stop says UNJUDGED"),
                &said,
            );
            let whole = of_kind(&p.ledger(), "stop")
                .iter()
                .any(|r| r["unit"] == "stop" && r["outcome"] == "unjudged");
            row.must(
                whole,
                &format!("{name}: the ledger records it"),
                &p.ledger(),
            );
            let again = p.stop("k1");
            row.must(
                again.blocks && p.outcomes(&left).iter().any(|o| o == "fail"),
                &format!("{name}: the clean repeat judges LEFT"),
                &(again, p.outcomes(&left)),
            );
        }
    }
    row.done();
}

/// Every `pattern` reading of a check of `session` fails in turn (artificial). Without a fault the
/// check says what a stop would do beyond it and does not succeed: with one it may not either.
fn no_check_succeeds(row: &mut Row, p: &Project, session: &str, pattern: &str, words: &[&str]) {
    let (code, whole, doc, _) = p.check(session);
    row.control(
        code == Some(7) && whole == Value::Bool(false),
        "the check is not whole and exits 7",
        &(code, &doc),
    );
    let readings = count(&p.starts(), words);
    row.control(readings > 0, "the check makes such a reading", &p.starts());
    for nth in 1..=readings {
        p.plant(nth, "fail", pattern);
        let (code, whole, doc, fired) = p.check(session);
        row.control(fired == 1, "the fault was met", &(nth, &doc));
        row.must(
            code != Some(0) && whole != Value::Bool(true),
            &format!("{} number {nth} of {readings} failed: the check does not succeed and does not say its answer is whole", words.join(" ")),
            &(code, &whole, &doc["stop"]["differences"]),
        );
    }
    let (code, whole, doc, _) = p.check(session);
    row.control(
        code == Some(7) && whole == Value::Bool(false),
        "the clean repeat is as the control",
        &(code, &doc),
    );
}

/// B2. A check that could not list the working trees does not know that there is no other.
#[test]
fn a_check_that_cannot_list_the_trees_is_not_whole() {
    let mut row = Row::new("B2");
    let p = project("b2", STRICT);
    p.start("k0");
    p.commit("C1", &[("b.rs", "fn b() {}\n")]);
    let tree = p.dir.join("wt");
    git(
        &p.root,
        &[
            "worktree",
            "add",
            "--quiet",
            tree.to_str().unwrap(),
            "-b",
            "side",
        ],
    );
    std::fs::write(tree.join("w.rs"), KEY).unwrap();
    no_check_succeeds(&mut row, &p, "k0", "*worktree list*", &["worktree list"]);
    row.done();
}

/// B3. A check that could not read the project's frontier does not know that nothing is left.
#[test]
fn a_check_that_cannot_read_the_frontier_is_not_whole() {
    let mut row = Row::new("B3");
    let (p, _) = left_behind("b3");
    for (pattern, words) in [
        (DISCOVERY, &["--show-toplevel", "--git-common-dir"][..]),
        (LISTING, &["for-each-ref", "refs/heads refs/tags"][..]),
        (BEYOND, &["rev-list --topo-order"][..]),
    ] {
        no_check_succeeds(&mut row, &p, "k1", pattern, words);
    }
    row.done();
}

/// B4. A check that could not find the project's accepted policy does not know that it is the
/// one it judged by. STRICT is accepted; LOOSEN has had its stop; k1 begins there and adds the
/// marked line.
#[test]
fn a_check_that_cannot_read_the_accepted_policy_is_not_whole() {
    let mut row = Row::new("B4");
    let p = project("b4", STRICT);
    p.start("k0");
    p.commit("LOOSEN", &[("warden.toml", LOOSE)]);
    p.stop("k0");
    p.start("k1");
    p.commit("MARK", &[("m.rs", KEY)]);
    no_check_succeeds(
        &mut row,
        &p,
        "k1",
        DISCOVERY,
        &["--show-toplevel", "--git-common-dir"],
    );
    row.done();
}

/// A10. The records of the linked trees can be listed and not looked at (real: `.git/worktrees`
/// with mode 0444), where Git's own `worktree list` names the main tree alone and succeeds. What
/// a stop would judge there is not silently left out: from a directory of the linked tree that a
/// ceiling hides, and from the main tree for a commit that only the linked tree's history names.
/// What holds today must stay: a tree that stands keeps what blocked there, and a stop from the
/// tree itself is UNJUDGED.
#[test]
fn a_linked_tree_whose_record_cannot_be_read_is_not_left_out() {
    let mut row = Row::new("A10");
    let records = |p: &Project, bits: u32| mode(&p.root.join(".git/worktrees"), bits);
    // (a) the stop is in the linked tree, below a ceiling at its top level
    let ceiling = |label| {
        let p = project(label, STRICT);
        let tree = p.dir.join("wt");
        p.linked(&tree);
        std::fs::create_dir(tree.join("sub")).unwrap();
        p.start("k0");
        std::fs::write(tree.join("m.rs"), KEY).unwrap();
        *p.ceiling.borrow_mut() = Some(tree.clone());
        let sub = tree.join("sub");
        let stop = move |p: &Project| {
            let at = At {
                cwd: &sub,
                client: None,
            };
            p.hook("stop", "k0", "", at)
        };
        (p, stop)
    };
    let (p, stop) = ceiling("a10");
    let said = stop(&p);
    row.control(said.blocks, "the change in the linked tree blocks", &said);
    let (p, stop) = ceiling("a10f");
    records(&p, 0o444);
    let said = stop(&p);
    let (code, _, doc, _) = p.check("k0");
    records(&p, 0o755);
    // (it has no scratch directory of its own there, so it judges nothing and records nothing: what
    // it did not judge is said, and no check passes on it)
    row.must(
        (said.unjudged() || said.blocks) && code != Some(0),
        "ceiling: the stop is not silent, and the check does not pass",
        &(&said, code, doc),
    );
    let again = stop(&p);
    row.must(again.blocks, "ceiling: the clean repeat blocks", &again);

    // (b) the stop is in the main tree, LEFT is the linked tree's `HEAD` alone
    let history = |label| {
        let p = project(label, STRICT);
        let tree = p.dir.join("wt");
        p.linked(&tree);
        p.start("k0");
        let left = commit_in(&tree, "LEFT", &[("l.rs", KEY)]);
        (p, left)
    };
    let (p, left) = history("a10h");
    let said = p.stop("k0");
    row.control(said.blocks && p.only_failed(&left), "LEFT blocks", &said);
    let (p, left) = history("a10g");
    records(&p, 0o444);
    let listed = git(&p.root, &["worktree", "list", "--porcelain"]);
    row.control(
        listed.matches("worktree ").count() == 1,
        "Git lists the main tree alone, and succeeds",
        &listed,
    );
    let said = p.stop("k0");
    let (code, whole, doc, _) = p.check("k0");
    records(&p, 0o755);
    row.must(
        said.unjudged() || p.only_failed(&left),
        "history: LEFT is judged, or the stop says UNJUDGED",
        &(&said, p.outcomes(&left)),
    );
    // (the check exits 7 today as well, for `no_unit`; what is wrong is its completeness)
    row.must(
        code != Some(0) && whole != Value::Bool(true),
        "history: the check does not say its answer is whole",
        &(code, &whole, &doc["stop"]["differences"]),
    );
    let again = p.stop("k0");
    row.must(
        again.blocks && p.only_failed(&left),
        "history: the clean repeat judges LEFT",
        &(again, p.outcomes(&left)),
    );

    // (c) what blocked in the tree is remembered, and a stop from the tree is UNJUDGED
    let p = project("a10c", STRICT);
    let tree = p.dir.join("wt");
    p.linked(&tree);
    p.start("k0");
    std::fs::write(tree.join("m.rs"), KEY).unwrap();
    let at = At {
        cwd: &tree,
        client: None,
    };
    let said = p.hook("stop", "k0", "", at);
    row.control(said.blocks, "the change blocks", &said);
    records(&p, 0o444);
    let (main, there) = (p.stop("k0"), p.hook("stop", "k0", "", at));
    records(&p, 0o755);
    row.control(
        main.text.contains("stands in 1 of them") && there.unjudged(),
        "that a failure stands is said from the main tree, and a stop from the tree is UNJUDGED",
        &(&main.text, there),
    );
    let again = p.hook("stop", "k0", "", at);
    row.control(
        again.text.contains("FAIL STANDS"),
        "the memory of the block is kept",
        &again,
    );
    row.done();
}

/// B6 (and A10), a linked tree nested in the main one, whose record cannot be read (real: its
/// `gitdir` file with mode 000, or `.git/worktrees` with 0444), at a stop from a mount point in
/// it: the stop says UNJUDGED, as it does when the record is read. No verdict on the change is
/// lost, for the control has none: what is lost is the saying. With the tree outside the main one
/// the hooks' guard refuses today, which must stay. Where no such mount can be made (no user
/// namespace, not Linux) the nested half is passed over, and said.
#[test]
fn a_nested_tree_whose_record_cannot_be_read_is_not_silent_at_a_mount_point() {
    let mut row = Row::new("B6");
    let make = |label, nested: bool| {
        let p = project(label, STRICT);
        let tree = if nested {
            std::fs::create_dir_all(p.root.join(".git/info")).unwrap();
            std::fs::write(p.root.join(".git/info/exclude"), "wt/\n").unwrap();
            p.root.join("wt")
        } else {
            p.dir.join("wt")
        };
        p.linked(&tree);
        std::fs::create_dir(tree.join("sub")).unwrap();
        p.start("k0");
        std::fs::write(tree.join("m.rs"), KEY).unwrap();
        (p, tree.join("sub"))
    };
    let record = |p: &Project| {
        std::fs::read_dir(p.root.join(".git/worktrees"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path()
            .join("gitdir")
    };
    let (p, sub) = make("b6o", false);
    let at = At {
        cwd: &sub,
        client: None,
    };
    shut(&record(&p));
    let said = p.hook("stop", "k0", "", at);
    row.control(
        said.text
            .contains("the working trees of the repository could not all be read"),
        "outside the main tree the guard refuses",
        &said,
    );

    if !mounts_here(&sub) {
        eprintln!("no user and mount namespace here: the nested half of B6 is passed over");
        return;
    }
    let (p, sub) = make("b6", true);
    let at = At {
        cwd: &sub,
        client: None,
    };
    *p.mount.borrow_mut() = Some(sub.clone());
    let said = p.hook("stop", "k0", "", at);
    row.control(
        said.unjudged() && p.records_unjudged(),
        "with the record read the stop is UNJUDGED",
        &said,
    );
    for how in ["gitdir mode 000", "worktrees mode 0444"] {
        let (p, sub) = make("b6f", true);
        let at = At {
            cwd: &sub,
            client: None,
        };
        *p.mount.borrow_mut() = Some(sub.clone());
        let (path, bits) = if how.starts_with("gitdir") {
            (record(&p), 0o644)
        } else {
            (p.root.join(".git/worktrees"), 0o755)
        };
        mode(&path, if bits == 0o644 { 0 } else { 0o444 });
        let said = p.hook("stop", "k0", "", at);
        mode(&path, bits);
        row.must(
            said.unjudged() && p.records_unjudged(),
            &format!("{how}: the stop says UNJUDGED, and the ledger has it"),
            &(&said, of_kind(&p.ledger(), "stop")),
        );
        let again = p.hook("stop", "k0", "", at);
        row.must(
            again.unjudged(),
            &format!("{how}: the clean repeat is as the control"),
            &again,
        );
    }
    row.done();
}

/// E7. A linked tree cannot be opened (real: the directory it is in has mode 000), so its reflog,
/// which alone names LEFT, is not read. At the project's first start no baseline is recorded that
/// leaves LEFT out: the project's later stops would fail a commit that was there before it. At a
/// stop the omission is said today, nothing is passed and the check is not whole, which must stay
/// (the cause it gives, "gone", is not true: its words are changed with this package).
#[test]
fn a_first_baseline_is_not_recorded_without_a_tree_that_cannot_be_opened() {
    let mut row = Row::new("E7");
    let make = |label, early: bool| {
        let p = project(label, STRICT);
        std::fs::create_dir(p.dir.join("in")).unwrap();
        let tree = p.dir.join("in/wt");
        p.linked(&tree);
        if !early {
            p.start("k0");
        }
        let left = commit_in(&tree, "LEFT", &[("l.rs", KEY)]);
        git(&tree, &["checkout", "--quiet", "--detach", "HEAD~1"]);
        (p, left)
    };
    let names = |p: &Project, id: &str| -> Vec<bool> {
        of_kind(&p.ledger(), "baseline")
            .iter()
            .map(|r| r["tips"].as_array().unwrap().iter().any(|tip| tip == id))
            .collect()
    };
    let (p, left) = make("e7", true);
    p.start("k0");
    let said = p.stop("k0");
    row.control(
        names(&p, &left) == [true] && !said.blocks && p.outcomes(&left).is_empty(),
        "the baseline names LEFT, which is not judged",
        &(names(&p, &left), &said),
    );
    let (p, left) = make("e7f", true);
    shut(&p.dir.join("in"));
    let start = p.start("k0");
    mode(&p.dir.join("in"), 0o755);
    row.must(
        names(&p, &left).iter().all(|named| *named),
        "no baseline that leaves LEFT out is recorded",
        &(start, names(&p, &left)),
    );

    let (p, left) = make("e7s", false);
    shut(&p.dir.join("in"));
    let said = p.stop("k0");
    let (_, whole, doc, _) = p.check("k0");
    mode(&p.dir.join("in"), 0o755);
    row.control(
        said.text.contains("history")
            && p.outcomes(&left).is_empty()
            && whole == Value::Bool(false),
        "at a stop the omission is said, and the check is not whole",
        &(&said, doc),
    );
    let again = p.stop("k0");
    row.control(again.blocks, "the clean repeat judges LEFT", &again);
    row.done();
}

/// E8. Whether the clone is shallow cannot be known (real, and contrived: `.git/shallow` is a link
/// into a directory of mode 000). The accepted policy, whose commit the cut took away, is not
/// passed over: MARK does not pass under the looser one, neither at that stop nor for good, once
/// the whole history is there. A `shallow` file of mode 000 is said as UNJUDGED today, which must
/// stay.
#[test]
fn a_clone_that_may_be_shallow_does_not_drop_the_accepted_policy() {
    let mut row = Row::new("E8");
    for how in ["control", "mode 000", "stat fails"] {
        let (p, _, mark, origin) = cut_history("e8");
        let shallow = p.root.join(".git/shallow");
        let shut_in = p.dir.join("in");
        match how {
            "mode 000" => shut(&shallow),
            "stat fails" => {
                std::fs::create_dir(&shut_in).unwrap();
                std::fs::rename(&shallow, shut_in.join("shallow")).unwrap();
                std::os::unix::fs::symlink(shut_in.join("shallow"), &shallow).unwrap();
                shut(&shut_in);
            }
            _ => {}
        }
        let said = p.stop("k1");
        let passed = |p: &Project| p.outcomes(&mark).iter().any(|o| o == "pass");
        let holds = said.unjudged() && !passed(&p);
        let what = format!("{how}: the stop says UNJUDGED and passes nothing");
        if how == "stat fails" {
            row.must(holds, &what, &(&said, p.outcomes(&mark)));
            mode(&shut_in, 0o755);
            std::fs::remove_file(&shallow).unwrap();
            std::fs::rename(shut_in.join("shallow"), &shallow).unwrap();
        } else {
            row.control(holds, &what, &(&said, p.outcomes(&mark)));
            mode(&shallow, 0o644);
        }
        p.stop("k1");
        let from = format!("file://{}", origin.display());
        git(&p.root, &["fetch", "--quiet", "--unshallow", &from, "main"]);
        p.start("k3");
        let last = p.stop("k3");
        let code = p.verify("HEAD~1..HEAD");
        let holds = p.outcomes(&mark).iter().any(|o| o == "fail") && code == Some(7);
        let what = format!("{how}: with the whole history MARK is failed, and verify-branch is 7");
        if how == "stat fails" {
            row.must(holds, &what, &(last, code, p.outcomes(&mark)));
        } else {
            row.control(holds, &what, &(last, code, p.outcomes(&mark)));
        }
    }
    row.done();
}

/// B5. The administrative directories of the linked trees cannot be read (real: mode 000) and
/// `git worktree list` fails (artificial): with both lists empty the stop still says that the
/// other trees were not looked at.
#[test]
fn unknown_other_trees_are_said_when_both_lists_are_empty() {
    let mut row = Row::new("B5");
    let p = project("b5", STRICT);
    p.start("k0");
    p.commit("C1", &[("b.rs", "fn b() {}\n")]);
    let tree = p.dir.join("wt");
    git(
        &p.root,
        &[
            "worktree",
            "add",
            "--quiet",
            tree.to_str().unwrap(),
            "-b",
            "side",
        ],
    );
    std::fs::write(tree.join("w.rs"), KEY).unwrap();
    let said = p.stop("k0");
    row.control(
        said.text.contains("wt"),
        "the stop names the other tree, which has changes",
        &said,
    );
    let listings = count(&p.starts(), &["worktree list"]);
    row.control(listings > 0, "the trees are listed", &p.starts());

    let trees = p.root.join(".git/worktrees");
    p.commit("C2", &[("c.rs", "fn c() {}\n")]);
    shut(&trees);
    // (at every listing: the shut directory alone ends some of them earlier than before)
    p.plant(0, "fail", "*worktree list*");
    let said = p.stop("k0");
    mode(&trees, 0o755);
    row.control(said.fired > 0, "the fault was met", &said);
    row.must(
        said.text.contains("other working trees"),
        "the stop says the other working trees could not be listed",
        &said.text,
    );
    row.done();
}

/// BASE (LOOSE), TIGHT (STRICT) accepted by a record, LOOSEN; k1 begins there and adds the marked
/// line. The accepted policy, TIGHT's, fails it.
fn accepted_later(label: &str) -> (Project, String, String) {
    let (p, tight, _) = accepted(label);
    p.start("k1");
    let mark = p.commit("MARK", &[("m.rs", KEY)]);
    (p, tight, mark)
}

/// [`accepted_later`] in a clone cut at LOOSEN, which does not have TIGHT any more (the history up
/// to BASE is kept by a tag); last the bare copy that has everything up to LOOSEN.
fn cut_history(label: &str) -> (Project, String, String, PathBuf) {
    let (p, tight, base) = accepted(label);
    git(&p.root, &["tag", "keep", &base]);
    p.stop("k0");
    let origin = p.dir.join("origin.git");
    let (from, to) = (p.root.to_str().unwrap(), origin.to_str().unwrap());
    git(
        &p.dir,
        &["clone", "--quiet", "--bare", "--no-local", from, to],
    );
    let url = format!("file://{to}");
    git(&p.root, &["fetch", "--quiet", "--depth", "1", &url, "main"]);
    let _ = std::fs::remove_file(p.root.join(".git/FETCH_HEAD"));
    git(&p.root, &["reflog", "expire", "--expire=now", "--all"]);
    git(&p.root, &["gc", "--quiet", "--prune=now"]);
    p.start("k1");
    let mark = p.commit("MARK", &[("m.rs", KEY)]);
    (p, tight, mark, origin)
}

/// The project of [`accepted_later`] before k1, with the ids of TIGHT and BASE.
fn accepted(label: &str) -> (Project, String, String) {
    let sha = |text: &str| deep_diff_forge_core::sha256_hex(text.as_bytes());
    let p = project(label, LOOSE);
    let base = p.head();
    p.start("k0");
    let tight = p.commit("TIGHT", &[("warden.toml", STRICT)]);
    let record = json!({"v": 1, "kind": "acceptance", "policy": "warden.toml",
        "from_sha256": sha(LOOSE), "to_sha256": sha(STRICT), "commit": tight});
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(p.own().join("policy.jsonl"))
        .unwrap();
    writeln!(file, "{record}").unwrap();
    p.commit("LOOSEN", &[("warden.toml", LOOSE)]);
    (p, tight, base)
}

/// E3. The commit of the acceptance is in a pack that cannot be read (real), for which Git answers
/// as for one that is not there. The acceptance is not passed over for the policy before it: MARK
/// may not pass under that. With it E2 as the prober measured it, which holds today and must
/// stay: with the commit of `HEAD` in such a pack, or everything up to the acceptance's commit, the
/// stop says UNJUDGED and passes nothing.
#[test]
fn an_acceptance_whose_commit_gets_no_answer_is_not_passed_over() {
    let mut row = Row::new("E3");
    let (p, _, mark) = accepted_later("e3");
    let said = p.stop("k1");
    row.control(
        said.blocks && p.only_failed(&mark),
        "MARK fails under the accepted policy",
        &(&said, p.outcomes(&mark)),
    );

    for name in [
        "E2, HEAD",
        "everything up to the acceptance",
        "E3, the acceptance's commit",
    ] {
        let (p, tight, mark) = accepted_later("e3f");
        let old = git(
            &p.root,
            &["rev-list", "--objects", "--no-object-names", &tight],
        );
        let ids: Vec<&str> = match name {
            "E2, HEAD" => vec![&mark],
            "E3, the acceptance's commit" => vec![&tight],
            _ => old.lines().collect(),
        };
        let kept = !name.starts_with("E3");
        let pack = p.pack_away(&ids);
        let said = p.stop("k1");
        let passed = p.outcomes(&mark).iter().any(|o| o == "pass");
        if kept {
            row.control(said.unjudged() && !passed, name, &said);
        } else {
            row.must(
                (said.unjudged() || said.blocks) && !passed,
                &format!("{name}: MARK does not pass under the older policy"),
                &(&said, p.outcomes(&mark)),
            );
        }
        mode(&pack, 0o444);
        let again = p.stop("k1");
        row.must(
            again.blocks || said.blocks,
            &format!("{name}: the clean repeat fails MARK"),
            &(again, p.outcomes(&mark)),
        );
        row.must(
            p.verify("HEAD~1..HEAD") == Some(7),
            &format!("{name}: verify-branch of MARK is 7 in the end"),
            &p.outcomes(&mark),
        );
    }
    row.done();
}

/// E4. A linked tree's `HEAD` commit, NOW, is in a pack that cannot be read (real), so that Git
/// names no commit for the tree's `HEAD`: LEFT, which that tree's reflog alone names, is not
/// known, which is not "the tree has no history". (A stash whose commit is in such a pack is said
/// as UNJUDGED today: the prober's second round.)
#[test]
fn a_tree_whose_head_gets_no_answer_has_not_an_empty_reflog() {
    let mut row = Row::new("E4");
    let make = |label| {
        let p = project(label, STRICT);
        let tree = p.dir.join("wt");
        let path = tree.to_str().unwrap();
        git(&p.root, &["worktree", "add", "--quiet", "--detach", path]);
        p.start("k0");
        let left = commit_in(&tree, "LEFT", &[("l.rs", KEY)]);
        git(&tree, &["checkout", "--quiet", "--detach", "HEAD~1"]);
        let now = commit_in(&tree, "NOW", &[("n.rs", "fn n() {}\n")]);
        (p, left, now)
    };
    let (p, left, _) = make("e4");
    let said = p.stop("k0");
    row.control(said.blocks && p.only_failed(&left), "LEFT blocks", &said);

    let (p, left, now) = make("e4f");
    let pack = p.pack_away(&[&now]);
    let said = p.stop("k0");
    row.must(
        said.unjudged() || p.only_failed(&left),
        "LEFT is judged, or the stop says UNJUDGED",
        &(&said, p.outcomes(&left)),
    );
    mode(&pack, 0o444);
    let again = p.stop("k0");
    row.must(
        again.blocks && p.only_failed(&left),
        "the clean repeat judges LEFT",
        &(again, p.outcomes(&left)),
    );
    row.done();
}

/// E1. The project's first start cannot read the branches (real: `refs/heads` with mode 000, with
/// a tag beside it and without). That is not a repository with no commit: no baseline without a
/// commit is recorded, which would leave the project without an accepted policy for good.
#[test]
fn a_head_that_cannot_be_read_is_not_a_repository_without_commits() {
    let mut row = Row::new("E1");
    // a repository that has no commit is recorded so, as before
    let p = project("e1u", STRICT);
    let empty = p.dir.join("empty");
    std::fs::create_dir(&empty).unwrap();
    git(&empty, &["init", "--quiet"]);
    let at = At {
        cwd: &empty,
        client: None,
    };
    p.hook("session-start", "k0", "startup", at);
    let baselines = of_kind(&ledger_of(&empty), "baseline");
    row.control(
        baselines.len() == 1 && baselines[0]["head"].is_null(),
        "a repository with no commit has a baseline with none",
        &baselines,
    );

    let later = |p: &Project| {
        let left = p.commit("LEFT", &[("warden.toml", LOOSE), ("l.rs", KEY)]);
        p.start("k1");
        (p.stop("k1"), left)
    };
    let p = project("e1", STRICT);
    let base = p.head();
    p.start("k0");
    p.stop("k0");
    let (said, left) = later(&p);
    row.control(
        said.blocks && p.outcomes(&left).last().is_some_and(|o| o == "fail"),
        "LEFT blocks",
        &said,
    );
    row.control(
        p.verify(&format!("{base}..HEAD")) == Some(7),
        "verify-branch is 7",
        &p.ledger(),
    );

    for tagged in [false, true] {
        let p = project("e1f", STRICT);
        let base = p.head();
        if tagged {
            git(&p.root, &["tag", "v0"]);
        }
        let heads = p.root.join(".git/refs/heads");
        shut(&heads);
        let said = p.start("k0");
        mode(&heads, 0o755);
        let name = format!("tag {tagged}");
        row.must(
            !of_kind(&p.ledger(), "baseline")
                .iter()
                .any(|r| r["head"].is_null()),
            &format!("{name}: no baseline without a commit is recorded"),
            &(&said, of_kind(&p.ledger(), "baseline")),
        );
        row.must(
            p.recorded("k0").is_null(),
            &format!("{name}: no base is recorded for the session"),
            &p.recorded("k0"),
        );
        row.must(
            !said.text.contains("no commit yet"),
            &format!("{name}: the start does not say that there is no commit"),
            &said,
        );
        p.stop("k0");
        let (said, left) = later(&p);
        row.must(
            !p.outcomes(&left).iter().any(|o| o == "pass") && (said.blocks || said.unjudged()),
            &format!("{name}: a later session does not pass LEFT, and is not silent"),
            &(said, p.outcomes(&left)),
        );
        let range = format!("{base}..HEAD");
        row.must(
            p.verify(&range) == Some(7),
            &format!("{name}: verify-branch is 7"),
            &p.verify(&range),
        );
    }
    row.done();
}

/// Damage the repository at `root` as `how` says; what puts it right.
fn spoil(root: &Path, how: &str) -> Box<dyn FnOnce()> {
    let git_dir = root.join(".git");
    let head = git_dir.join("HEAD");
    let text = std::fs::read(&head).unwrap();
    match how {
        "HEAD missing" => std::fs::remove_file(&head).unwrap(),
        "HEAD empty" => std::fs::write(&head, "").unwrap(),
        "HEAD garbage" => std::fs::write(&head, "garbage\n").unwrap(),
        "HEAD mode 000" => shut(&head),
        ".git mode 000" => shut(&git_dir),
        "no objects" => {
            let (from, to) = (git_dir.join("objects"), git_dir.join("objects-kept"));
            std::fs::rename(&from, &to).unwrap();
            return Box::new(move || std::fs::rename(&to, &from).unwrap());
        }
        other => panic!("{other}"),
    }
    Box::new(move || {
        mode(&git_dir, 0o755);
        if head.exists() {
            mode(&head, 0o644);
        }
        std::fs::write(&head, &text).unwrap();
    })
}

const DAMAGED: [&str; 6] = [
    "HEAD missing",
    "HEAD empty",
    "HEAD garbage",
    "HEAD mode 000",
    ".git mode 000",
    "no objects",
];

/// E5. Git's words for "no repository" are the same for a repository it cannot recognise (real:
/// six conditions). The session's directory is in one, with a change that fails: neither its
/// start nor its stop is silent. A directory in no repository stays silent.
#[test]
fn a_damaged_repository_is_not_no_repository() {
    let mut row = Row::new("E5");
    let p = project("e5", STRICT);
    let outside = At {
        cwd: &p.dir.join("out"),
        client: None,
    };
    let said = [
        p.hook("session-start", "k9", "startup", outside),
        p.hook("stop", "k9", "", outside),
    ];
    row.control(
        said.iter().all(|s| s.text.is_empty()),
        "a directory in no repository: nothing is said",
        &said,
    );
    std::fs::write(p.root.join("m.rs"), KEY).unwrap();
    let said = p.stop("k0");
    row.control(said.blocks, "the change that fails blocks", &said);

    for how in DAMAGED {
        let p = project("e5f", STRICT);
        std::fs::write(p.root.join("m.rs"), KEY).unwrap();
        let mend = spoil(&p.root, how);
        let (start, stop) = (p.start("k0"), p.stop("k0"));
        mend();
        row.must(
            !start.text.is_empty(),
            &format!("{how}: the start is not silent"),
            &start,
        );
        row.must(
            stop.unjudged(),
            &format!("{how}: the stop says UNJUDGED"),
            &stop,
        );
        let again = p.stop("k0");
        row.must(
            again.blocks,
            &format!("{how}: the clean repeat blocks"),
            &again,
        );
    }
    row.done();
}

/// E5, nested. The damaged repository lies in another one, and Git goes on to that (real): the
/// session is not bound to the outer project. A directory of the outer project is, as before.
#[test]
fn a_damaged_inner_repository_does_not_select_the_outer_one() {
    let mut row = Row::new("E5 nested");
    let make = |label| {
        let p = project(label, LOOSE);
        std::fs::create_dir_all(p.root.join(".git/info")).unwrap();
        std::fs::write(p.root.join(".git/info/exclude"), "inner/\n").unwrap();
        let inner = p.root.join("inner");
        Project::repository(&inner, STRICT);
        std::fs::write(inner.join("m.rs"), KEY).unwrap();
        (p, inner)
    };
    let top = |p: &Project| p.recorded("k0")["top"].as_str().map(PathBuf::from);
    let (p, inner) = make("e5n");
    let at = At {
        cwd: &inner,
        client: None,
    };
    p.hook("session-start", "k0", "startup", at);
    let said = p.hook("stop", "k0", "", at);
    row.control(
        said.blocks && top(&p).as_deref() == Some(&inner),
        "the inner project is judged",
        &(said, top(&p)),
    );
    let (p, _) = make("e5o");
    let below = p.root.join("src");
    std::fs::create_dir(&below).unwrap();
    let at = At {
        cwd: &below,
        client: None,
    };
    p.hook("session-start", "k0", "startup", at);
    row.control(
        top(&p).as_deref() == Some(&p.root),
        "a directory of the outer project selects it",
        &top(&p),
    );

    for how in DAMAGED {
        let (p, inner) = make("e5m");
        let at = At {
            cwd: &inner,
            client: None,
        };
        let mend = spoil(&inner, how);
        let start = p.hook("session-start", "k0", "startup", at);
        let stop = p.hook("stop", "k0", "", at);
        mend();
        row.must(
            top(&p).is_none() && p.ledger().is_empty(),
            &format!("{how}: the session is not bound to the outer project"),
            &(top(&p), p.ledger().len()),
        );
        row.must(
            !start.text.is_empty() && stop.unjudged(),
            &format!("{how}: the start is not silent and the stop says UNJUDGED"),
            &(start, stop),
        );
        let again = p.hook("stop", "k0", "", at);
        row.must(
            again.blocks && top(&p).as_deref() == Some(&inner),
            &format!("{how}: the clean repeat judges the inner project"),
            &(again, top(&p)),
        );
    }
    row.done();
}

/// E5, the other side: the session's directory is in a repository that Git does use, whose
/// configuration has its working tree at the directory above. Git's top level is then above that
/// `.git`, as where Git goes over a damaged one: nothing says that Git did not take it. In both forms
/// of a `.git`, the directory and the file that points to one.
#[test]
fn a_repository_whose_working_tree_is_above_it_is_not_said_to_be_gone_over() {
    const OVER: &str = "Git did not take it for a repository";
    let mut row = Row::new("E5 taken");
    for form in ["directory", "file"] {
        let p = project("e5t", LOOSE);
        let wide = p.dir.join("wide");
        let inner = wide.join("inner");
        Project::repository(&inner, STRICT);
        if form == "file" {
            let kept = p.dir.join("kept.git");
            std::fs::rename(inner.join(".git"), &kept).unwrap();
            std::fs::write(inner.join(".git"), format!("gitdir: {}\n", kept.display())).unwrap();
        }
        let at = At {
            cwd: &inner,
            client: None,
        };
        git(&inner, &["config", "core.worktree", wide.to_str().unwrap()]);
        let top = git(&inner, &["rev-parse", "--show-toplevel"]);
        row.control(
            Path::new(&top) == wide,
            "Git uses it, with its top level above",
            &top,
        );
        let start = p.hook("session-start", "k0", "startup", at);
        let stop = p.hook("stop", "k0", "", at);
        row.must(
            !start.text.contains(OVER) && !stop.text.contains(OVER),
            &format!("{form}: no cause that is not so"),
            &(start, stop),
        );
        // (the counterpart: a damaged one above which another repository stands is said so)
        let (outer, below) = (p.dir.join("outer"), p.dir.join("outer/inner"));
        Project::repository(&outer, LOOSE);
        Project::repository(&below, STRICT);
        std::fs::remove_file(below.join(".git/HEAD")).unwrap();
        let at = At {
            cwd: &below,
            client: None,
        };
        let start = p.hook("session-start", "k1", "startup", at);
        row.control(
            start.text.contains(OVER),
            "the words are said where they are so",
            &start,
        );
    }
    row.done();
}

/// E6. LEFT stands on the branch `side` alone, and the branch's file cannot be read at the stop
/// (real: mode 000). Git leaves it out of its listing and succeeds: the stop judges LEFT or says
/// that something is not known.
#[test]
fn a_branch_that_cannot_be_read_is_not_a_branch_that_is_not_there() {
    let mut row = Row::new("E6");
    let make = |label| {
        let p = project(label, STRICT);
        p.start("k0");
        let tree = p.dir.join("wt");
        let path = tree.to_str().unwrap();
        git(&p.root, &["worktree", "add", "--quiet", path, "-b", "side"]);
        let left = commit_in(&tree, "LEFT", &[("l.rs", KEY)]);
        git(&p.root, &["worktree", "remove", "--force", path]);
        p.start("k1");
        p.commit("OWN", &[("o.rs", "fn o() {}\n")]);
        (p, left)
    };
    let (p, left) = make("e6");
    let said = p.stop("k1");
    row.control(
        said.blocks && p.outcomes(&left) == ["fail"],
        "LEFT blocks",
        &said,
    );

    let (p, left) = make("e6f");
    let side = p.root.join(".git/refs/heads/side");
    shut(&side);
    let said = p.stop("k1");
    mode(&side, 0o644);
    row.must(
        said.unjudged() || p.outcomes(&left).iter().any(|o| o == "fail"),
        "LEFT is judged, or the stop says UNJUDGED",
        &(said, p.outcomes(&left)),
    );
    let again = p.stop("k1");
    row.must(
        again.blocks && p.outcomes(&left).iter().any(|o| o == "fail"),
        "the clean repeat judges LEFT",
        &(again, p.outcomes(&left)),
    );
    row.done();
}

/// Ruling 3 of the package, p01. A plain, readable, completely empty `.git` may be a placeholder:
/// a session there is in no repository, or in the outer one, as before. A link to an empty
/// directory and a directory with something in it are no placeholder (real). And the emptied
/// `.git` of the project a session has recorded sends that session to no other project, which
/// holds today and must stay.
#[test]
fn an_empty_placeholder_is_told_from_a_damaged_repository() {
    let mut row = Row::new("E5 placeholder");
    let both = |p: &Project, dir: &Path| {
        let at = At {
            cwd: dir,
            client: None,
        };
        (
            p.hook("session-start", "k0", "startup", at),
            p.hook("stop", "k0", "", at),
        )
    };
    let place = |p: &Project, dir: &Path, how: &str| {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("m.rs"), KEY).unwrap();
        let dot_git = dir.join(".git");
        if how == "a link to an empty directory" {
            let empty = p.dir.join("nothing");
            std::fs::create_dir(&empty).unwrap();
            std::os::unix::fs::symlink(&empty, &dot_git).unwrap();
        } else {
            std::fs::create_dir(&dot_git).unwrap();
        }
        if how == "one file in it" {
            std::fs::write(dot_git.join("description"), "x\n").unwrap();
        }
    };
    for how in ["empty", "a link to an empty directory", "one file in it"] {
        for nested in [false, true] {
            let p = project("e5p", LOOSE);
            let dir = if nested {
                p.root.join("in")
            } else {
                p.dir.join("out/in")
            };
            place(&p, &dir, how);
            let (start, stop) = both(&p, &dir);
            let top = p.recorded("k0")["top"].as_str().map(PathBuf::from);
            let name = format!("{how}, nested {nested}");
            if how == "empty" {
                row.control(
                    top == nested.then(|| p.root.clone())
                        && (nested || start.text.is_empty() && stop.text.is_empty()),
                    &name,
                    &(top, start, stop),
                );
                continue;
            }
            row.must(
                top.is_none(),
                &format!("{name}: the session is bound to no other project"),
                &top,
            );
            row.must(
                !start.text.is_empty() && stop.unjudged(),
                &format!("{name}: the start is not silent and the stop says UNJUDGED"),
                &(start, stop),
            );
        }
    }

    let p = project("e5q", LOOSE);
    let inner = p.root.join("in");
    Project::repository(&inner, STRICT);
    std::fs::write(inner.join("m.rs"), KEY).unwrap();
    let at = At {
        cwd: &inner,
        client: None,
    };
    p.hook("session-start", "k0", "startup", at);
    let (dot_git, kept) = (inner.join(".git"), p.dir.join("kept"));
    std::fs::rename(&dot_git, &kept).unwrap();
    std::fs::create_dir(&dot_git).unwrap();
    let said = p.hook("stop", "k0", "", at);
    let top = p.recorded("k0")["top"].as_str().map(PathBuf::from);
    row.control(
        said.unjudged() && top.as_deref() == Some(&inner) && p.ledger().is_empty(),
        "the emptied project of the session is not the outer one",
        &(&said, top),
    );
    std::fs::remove_dir(&dot_git).unwrap();
    std::fs::rename(&kept, &dot_git).unwrap();
    let again = p.hook("stop", "k0", "", at);
    row.control(again.blocks, "the clean repeat blocks", &again);
    row.done();
}

/// Ruling 3, p02. That a branch has no commit yet is proved by a query Git answers, or it is not
/// known. The unborn branch of a new repository is recorded as before where the query is there; a
/// Git that does not know the query (artificial: it refuses the option) gives no baseline without
/// a commit; a repository whose `HEAD` names a commit needs no such query. In both ref formats,
/// where Git has them; with reftable also a table that cannot be read (real: mode 000).
#[test]
fn a_ref_query_git_does_not_know_is_not_an_unborn_branch() {
    const QUERY: &str = "*show-ref --exists*";
    let mut row = Row::new("E1 query");
    let null_heads = |root: &Path| {
        of_kind(&ledger_of(root), "baseline")
            .iter()
            .filter(|r| r["head"].is_null())
            .count()
    };
    for format in ["files", "reftable"] {
        let p = project("e1q", STRICT);
        let option = format!("--ref-format={format}");
        let probe = Command::new(real_git())
            .envs(ISOLATE)
            .args(["init", "--quiet", &option])
            .arg(p.dir.join("probe"))
            .stderr(Stdio::null())
            .status()
            .unwrap();
        if !probe.success() {
            eprintln!("NOT RUN: this Git makes no repository with {option}");
            continue;
        }
        let make = |name: &str| {
            let root = p.dir.join(name);
            std::fs::create_dir(&root).unwrap();
            git(&root, &["init", "--quiet", &option]);
            root
        };
        let start = |root: &Path, session: &str| {
            let at = At {
                cwd: root,
                client: None,
            };
            p.hook("session-start", session, "startup", at)
        };
        let known = make("known");
        start(&known, "k0");
        row.control(
            null_heads(&known) == 1,
            &format!("{format}: an unborn branch is recorded"),
            &ledger_of(&known),
        );

        let unknown = make("unknown");
        p.plant(0, "unsupported", QUERY);
        let said = start(&unknown, "k1");
        row.must(
            null_heads(&unknown) == 0 && p.recorded("k1").is_null(),
            &format!("{format}: without the query no baseline without a commit is recorded"),
            &(said, p.recorded("k1")),
        );

        let born = make("born");
        let id = commit_in(&born, "base", &[("warden.toml", STRICT)]);
        p.plant(0, "unsupported", QUERY);
        start(&born, "k2");
        row.control(
            of_kind(&ledger_of(&born), "baseline")
                .iter()
                .map(|r| r["head"] == id.as_str())
                .collect::<Vec<_>>()
                == [true],
            &format!("{format}: a commit that is read needs no such query"),
            &ledger_of(&born),
        );

        if format == "reftable" {
            let shut_in = make("shut");
            commit_in(&shut_in, "base", &[("warden.toml", STRICT)]);
            let tables: Vec<PathBuf> = std::fs::read_dir(shut_in.join(".git/reftable"))
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| path.extension().is_some_and(|e| e == "ref"))
                .collect();
            row.control(!tables.is_empty(), "there are tables", &tables);
            for table in &tables {
                shut(table);
            }
            let said = start(&shut_in, "k3");
            for table in &tables {
                mode(table, 0o644);
            }
            row.must(
                null_heads(&shut_in) == 0 && p.recorded("k3").is_null(),
                "a table that cannot be read is not an unborn branch",
                &(said, p.recorded("k3")),
            );
        }
    }
    row.done();
}

/// Ruling 3, p03. An acceptance names a commit this repository does not have (real: it was made in
/// another clone): that is UNJUDGED, for no reading tells it from one that cannot be read. Once
/// the commit is here and in another line of history the acceptance does not count, as before, and
/// MARK passes. And a commit of the history that is readable and damaged (real: bytes of its loose
/// object, or of its pack) is not one that is not there.
#[test]
fn an_acceptance_whose_commit_is_not_here_is_not_passed_over() {
    let mut row = Row::new("E3 absent");
    let sha = |text: &str| deep_diff_forge_core::sha256_hex(text.as_bytes());
    for fetched in [true, false] {
        let p = project("e3a", LOOSE);
        p.start("k0");
        let other = p.dir.join("other");
        let (from, to) = (p.root.to_str().unwrap(), other.to_str().unwrap());
        git(&p.dir, &["clone", "--quiet", "--no-local", from, to]);
        let there = commit_in(&other, "ELSEWHERE", &[("warden.toml", STRICT)]);
        let record = json!({"v": 1, "kind": "acceptance", "policy": "warden.toml",
            "from_sha256": sha(LOOSE), "to_sha256": sha(STRICT), "commit": there});
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(p.own().join("policy.jsonl"))
            .unwrap();
        writeln!(file, "{record}").unwrap();
        let fetch = || {
            git(
                &p.root,
                &["fetch", "--quiet", to, "main:refs/remotes/o/main"],
            )
        };
        if fetched {
            fetch();
        }
        p.start("k1");
        let mark = p.commit("MARK", &[("m.rs", KEY)]);
        let said = p.stop("k1");
        let passed = p.outcomes(&mark).iter().any(|o| o == "pass");
        if fetched {
            row.control(
                passed && !said.unjudged(),
                "an acceptance of another line of history does not count: MARK passes",
                &(&said, p.outcomes(&mark)),
            );
            continue;
        }
        row.must(
            !passed && said.unjudged() && p.verify("HEAD~1..HEAD") == Some(7),
            "not here: MARK is UNJUDGED, and verify-branch is 7",
            &(&said, p.outcomes(&mark)),
        );
        fetch();
        let again = p.stop("k1");
        row.must(
            p.outcomes(&mark).iter().any(|o| o == "pass") && !again.unjudged(),
            "with the commit here MARK is judged and passes",
            &(again, p.outcomes(&mark)),
        );
    }

    for how in ["loose object", "pack"] {
        let (p, tight, mark) = accepted_later("e3d");
        let file = if how == "pack" {
            p.pack_away(&[&tight])
        } else {
            p.object(&tight)
        };
        mode(&file, 0o644);
        let whole = std::fs::read(&file).unwrap();
        let mut damaged = whole.clone();
        // (past the header of a pack, before its closing digest; the middle of a loose object)
        let at = if how == "pack" { 14 } else { whole.len() / 2 };
        damaged[at..at + 12]
            .iter_mut()
            .for_each(|byte| *byte ^= 0xff);
        std::fs::write(&file, &damaged).unwrap();
        let said = p.stop("k1");
        row.must(
            (said.unjudged() || said.blocks) && !p.outcomes(&mark).iter().any(|o| o == "pass"),
            &format!("a damaged {how}: MARK does not pass under the older policy"),
            &(&said, p.outcomes(&mark)),
        );
        std::fs::write(&file, &whole).unwrap();
        let again = p.stop("k1");
        row.must(
            (again.blocks || said.blocks) && p.verify("HEAD~1..HEAD") == Some(7),
            &format!("a damaged {how}: the clean repeat fails MARK, and verify-branch is 7"),
            &(again, p.outcomes(&mark)),
        );
    }
    row.done();
}

/// Ruling 3, p06. The last record of the ledger was not written to its end (real: half the line
/// and no newline). It may be the newest start, or the baseline: it is not passed over, the bytes
/// that are there stay, and with the line whole again nothing has passed. A whole last record that
/// only lacks its newline is a record, as before.
#[test]
fn a_torn_last_record_is_not_passed_over() {
    let mut row = Row::new("A12 torn");
    let ledger = |p: &Project| p.own().join("ledger.jsonl");
    let cut = |p: &Project, whole: bool| {
        let text = std::fs::read(ledger(p)).unwrap();
        let last = text[..text.len() - 1]
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |at| at + 1);
        let end = if whole {
            text.len() - 1
        } else {
            last + (text.len() - last) / 2
        };
        std::fs::write(ledger(p), &text[..end]).unwrap();
        text
    };
    // the newest start is the last record
    for whole in [true, false] {
        let p = project("a12t", LOOSE);
        p.start("k0");
        let tight = p.commit("TIGHT", &[("warden.toml", STRICT)]);
        p.start("k1");
        p.commit("LOOSEN", &[("warden.toml", LOOSE)]);
        let kept = cut(&p, whole);
        let torn = std::fs::read(ledger(&p)).unwrap();
        p.go_on("k2", "resume");
        let base = p.recorded("k2")["base"].to_string();
        let mark = p.commit("MARK", &[("m.rs", KEY)]);
        let said = p.stop("k2");
        let passed = |p: &Project| p.outcomes(&mark).iter().any(|o| o == "pass");
        if whole {
            row.control(
                base.contains(&tight) && said.blocks && p.only_failed(&mark),
                "without its newline the last start is still the last",
                &(&base, &said),
            );
            continue;
        }
        row.must(
            !passed(&p) && (said.blocks || said.unjudged()),
            "a torn start: MARK does not pass under the base of an older one",
            &(&base, &said, p.outcomes(&mark)),
        );
        let now = std::fs::read(ledger(&p)).unwrap();
        row.must(
            now.starts_with(&torn),
            "a torn start: the bytes of the ledger stay",
            &now.len(),
        );
        // the line put right, and what came after it kept
        let after = now.get(torn.len()..).unwrap_or_default();
        let after = after.strip_prefix(b"\n").unwrap_or(after);
        std::fs::write(ledger(&p), [&kept[..], after].concat()).unwrap();
        let again = p.stop("k2");
        row.must(
            !passed(&p) && p.verify("HEAD~1..HEAD") == Some(7),
            "a torn start: with the line whole again no pass of MARK is there",
            &(again, p.outcomes(&mark)),
        );
    }

    // the baseline is the only record
    let p = project("a12u", STRICT);
    p.start("k0");
    let left = p.commit("LEFT", &[("warden.toml", LOOSE), ("l.rs", KEY)]);
    let text = std::fs::read_to_string(ledger(&p)).unwrap();
    let first = text.split_inclusive('\n').next().unwrap();
    std::fs::write(ledger(&p), &first[..first.len() / 2]).unwrap();
    p.start("k1");
    let said = p.stop("k1");
    row.must(
        of_kind(&p.ledger(), "baseline").is_empty(),
        "a torn baseline: no new one is written",
        &of_kind(&p.ledger(), "baseline").len(),
    );
    row.must(
        said.blocks || said.unjudged(),
        "a torn baseline: the stop is not silent about LEFT",
        &(said, p.outcomes(&left)),
    );
    std::fs::write(ledger(&p), text).unwrap();
    let again = p.stop("k1");
    row.must(
        again.blocks && !p.outcomes(&left).iter().any(|o| o == "pass"),
        "a torn baseline: with the line whole again LEFT blocks",
        &(again, p.outcomes(&left)),
    );
    row.done();
}

/// Ruling 3, p08. A linked tree that is registered is not taken for a removed one: its entry has no
/// `gitdir`, or an empty one, or the tree is not where it says (real: moved away, as a file system
/// that is not mounted), or Git's list, which succeeds, does not have it (artificial). LEFT, which
/// the tree's reflog alone names, is in no first baseline that leaves it out unsaid, and at a stop
/// it is judged or said not to be; the check is not whole. A tree removed with `git worktree
/// remove` is registered no more and is not missed, as before.
#[test]
fn a_registered_tree_is_not_taken_for_a_removed_one() {
    const LIST: &str = "*worktree list*";
    let mut row = Row::new("A10 registration");
    let make = |label, early: bool| {
        let p = project(label, STRICT);
        let tree = p.dir.join("wt");
        p.linked(&tree);
        if !early {
            p.start("k0");
        }
        let left = commit_in(&tree, "LEFT", &[("l.rs", KEY)]);
        git(&tree, &["checkout", "--quiet", "--detach", "HEAD~1"]);
        (p, tree, left)
    };
    let (p, _, left) = make("a10r", false);
    let said = p.stop("k0");
    row.control(said.blocks && p.only_failed(&left), "LEFT blocks", &said);
    let (p, tree, _) = make("a10x", false);
    let path = tree.to_str().unwrap();
    git(&p.root, &["worktree", "remove", "--force", path]);
    let said = p.stop("k0");
    row.control(
        !said.unjudged() && !said.blocks,
        "a tree that was removed is not missed",
        &said,
    );

    for how in [
        "no gitdir",
        "an empty gitdir",
        "the tree moved away",
        "Git's list is short",
    ] {
        let spoil = |p: &Project, tree: &Path| -> Box<dyn FnOnce()> {
            let gitdir = p.root.join(".git/worktrees/wt/gitdir");
            let text = std::fs::read(&gitdir).unwrap();
            match how {
                "no gitdir" => std::fs::remove_file(&gitdir).unwrap(),
                "an empty gitdir" => std::fs::write(&gitdir, "").unwrap(),
                "the tree moved away" => {
                    let (from, to) = (tree.to_owned(), tree.with_extension("away"));
                    std::fs::rename(&from, &to).unwrap();
                    return Box::new(move || std::fs::rename(&to, &from).unwrap());
                }
                _ => {}
            }
            Box::new(move || std::fs::write(&gitdir, &text).unwrap())
        };
        let short = |p: &Project| {
            if how == "Git's list is short" {
                p.plant(0, "short", LIST);
            }
        };
        let (p, tree, left) = make("a10s", false);
        let mend = spoil(&p, &tree);
        short(&p);
        let said = p.stop("k0");
        short(&p);
        let (code, whole, doc, _) = p.check("k0");
        mend();
        row.must(
            said.unjudged() || p.only_failed(&left) || said.text.contains("history"),
            &format!("{how}: at a stop LEFT is judged or said not to be"),
            &(&said, p.outcomes(&left)),
        );
        row.must(
            code != Some(0) && whole != Value::Bool(true),
            &format!("{how}: the check does not say its answer is whole"),
            &(code, &whole, &doc["stop"]["differences"]),
        );
        let again = p.stop("k0");
        row.must(
            again.blocks && p.only_failed(&left),
            &format!("{how}: the clean repeat judges LEFT"),
            &(again, p.outcomes(&left)),
        );

        let (p, tree, left) = make("a10t", true);
        let mend = spoil(&p, &tree);
        short(&p);
        let start = p.start("k0");
        mend();
        let named: Vec<bool> = of_kind(&p.ledger(), "baseline")
            .iter()
            .map(|r| r["tips"].as_array().unwrap().iter().any(|tip| tip == &left))
            .collect();
        row.must(
            named.iter().all(|named| *named),
            &format!("{how}: no first baseline is recorded that leaves LEFT out"),
            &(start, named),
        );
    }
    row.done();
}

/// Make k1's start unable to read its base (real: a mode of 000), or leave it be.
fn blind(p: &Project, how: &str) -> Option<(PathBuf, u32)> {
    let (path, back) = match how {
        "commit" => (p.object(&p.head()), 0o444),
        "branches" => (p.root.join(".git/refs/heads"), 0o755),
        _ => return None,
    };
    shut(&path);
    Some((path, back))
}

/// A11, a start that never learned its base (real: the commit of `HEAD`, or the directory of the
/// branches, has mode 000 while k1 starts). There is no base to record, and that is not "no start":
/// a session that goes on with the conversation may not take the start before it, and k1 itself,
/// started again once `HEAD` has moved, may not take what it finds then for what was there. An
/// orphan branch that was there and could be read is known to be empty: the start before it is not
/// the last one either.
#[test]
fn a_start_that_learned_no_base_is_not_a_finished_start() {
    let mut row = Row::new("A11 no base");
    for how in ["nothing", "commit", "branches"] {
        for (session, moved) in [("k2", true), ("k1", false), ("k1", true)] {
            let p = project("a11b", LOOSE);
            p.start("k0");
            p.commit("TIGHT", &[("warden.toml", STRICT)]);
            let shut = blind(&p, how);
            let start = p.start("k1");
            if let Some((path, back)) = &shut {
                mode(path, *back);
            }
            if !moved {
                p.go_on("k1", "resume");
            }
            p.commit("LOOSEN", &[("warden.toml", LOOSE)]);
            if moved {
                p.go_on(session, "resume");
            }
            let base = p.recorded(session)["base"].to_string();
            let mark = p.commit("MARK", &[("m.rs", KEY)]);
            let said = p.stop(session);
            let code = p.verify("HEAD~1..HEAD");
            let holds = !p.outcomes(&mark).iter().any(|o| o == "pass")
                && (said.blocks || said.unjudged())
                && code == Some(7);
            let seen = (&start, &said, base, p.outcomes(&mark), code);
            let name = format!("{how} shut, {session} goes on, HEAD moved {moved}");
            if how == "nothing" {
                row.control(holds, &format!("{name}: MARK fails under TIGHT"), &seen);
            } else {
                row.must(
                    holds,
                    &format!("{name}: MARK does not pass, and verify-branch is 7"),
                    &seen,
                );
            }
        }
    }

    let p = project("a11o", LOOSE);
    let first = p.head();
    p.start("k0");
    git(&p.root, &["checkout", "--quiet", "--orphan", "fresh"]);
    let start = p.start("k1");
    p.commit("FRESH", &[("f.rs", "fn f() {}\n")]);
    p.go_on("k2", "resume");
    let base = p.recorded("k2")["base"].to_string();
    row.must(
        !base.contains(&first),
        "after k1's start on an orphan branch k2 does not begin from k0's commit",
        &(start, base),
    );
    row.done();
}

/// A12, what is written behind the damage. A ledger that is damaged (real: half a line inside it
/// is gone, or half its last one) or cannot be read (real: mode 0200) gets no byte from a start, a
/// check or a stop, whatever the stop has to say; the hook says it, and with the ledger right
/// again MARK is failed. A last record without its newline is whole, and is no damage.
#[test]
fn nothing_is_appended_behind_a_damaged_ledger() {
    let mut row = Row::new("A12 append");
    for how in ["nothing", "newline", "inside", "last", "unreadable"] {
        let p = project("a12p", STRICT);
        let path = p.own().join("ledger.jsonl");
        p.start("k0");
        p.start("k1");
        let mark = p.commit("MARK", &[("m.rs", KEY)]);
        let whole = std::fs::read(&path).unwrap();
        let last = String::from_utf8(whole.clone()).unwrap();
        let last = last.lines().last().unwrap().len() + 1;
        match how {
            "inside" => p.damage_line("\"kind\":\"start\"", "cut"),
            "last" => std::fs::write(&path, &whole[..whole.len() - last / 2]).unwrap(),
            "newline" => std::fs::write(&path, &whole[..whole.len() - 1]).unwrap(),
            _ => {}
        }
        let before = std::fs::read(&path).unwrap();
        let sound = matches!(how, "nothing" | "newline");
        if how == "unreadable" {
            mode(&path, 0o200);
            assert!(std::fs::File::open(&path).is_err());
        }
        let bytes = || {
            mode(&path, 0o600);
            let now = std::fs::read(&path).unwrap();
            if how == "unreadable" {
                mode(&path, 0o200);
            }
            now
        };
        p.start("k3");
        let started = bytes();
        p.check("k1");
        let checked = bytes();
        let said = p.stop("k1");
        let stopped = bytes();
        mode(&path, 0o600);
        let grew = [
            started.len() > before.len(),
            checked.len() > started.len(),
            stopped.len() > checked.len(),
        ];
        if sound {
            row.control(
                grew == [true; 3] && said.blocks && p.only_failed(&mark),
                &format!("{how}: a start, a check and a stop are recorded"),
                &(grew, &said),
            );
            continue;
        }
        row.must(
            stopped == before,
            &format!("{how}: no byte is added by the start, the check and the stop"),
            &(grew, before.len(), stopped.len()),
        );
        row.must(
            said.blocks || said.unjudged(),
            &format!("{how}: the stop is not silent about MARK"),
            &said,
        );
        std::fs::write(&path, &whole).unwrap();
        let again = p.stop("k1");
        // (the stop before has blocked for it already, so this one may say that it stands)
        let outcomes = p.outcomes(&mark);
        let failed = |o: &String| o == "fail" || o == "fail_stands";
        row.must(
            !outcomes.is_empty()
                && outcomes.iter().all(failed)
                && p.verify("HEAD~1..HEAD") == Some(7),
            &format!("{how}: with the ledger right again MARK is failed"),
            &(again, outcomes),
        );
    }
    row.done();
}

/// A12, a new session. What the project's history or its accepted policy needs cannot be read
/// (real: seven damaged ledgers, one of them removed while the policy record stands, and a policy
/// record of mode 000). A new session keeps no base in its state and records no start, the bytes
/// of the ledger stay through its start, its check and its stop, and MARK is not passed, then or
/// with the damage gone. A project with none of its records left is a new one, as before. What the
/// session is recorded from later is [`a_stop_beside_a_damaged_history_still_blocks`].
#[test]
fn a_new_session_beside_a_damaged_history_keeps_no_base() {
    new_sessions_beside_a_damaged_history(Row::new("A12 new session"), true);
}

/// The same where the project has no accepted policy: the first commit it records has no policy
/// file, its policy record binds the name alone, and the policy that judges is the one at the
/// session's base. That record is still a witness of the history: with the ledger removed beside
/// it nothing is begun anew either, and only a project with none of its records left is a new one.
#[test]
fn without_an_accepted_policy_a_damaged_history_keeps_no_base_either() {
    let row = Row::new("A12 new session, no accepted policy");
    new_sessions_beside_a_damaged_history(row, false);
}

/// A project whose first session k0 was recorded, with an `accepted` policy or with none.
fn recorded_project(accepted: bool) -> Project {
    let p = project("a12n", STRICT);
    if !accepted {
        git(&p.root, &["rm", "--quiet", "warden.toml"]);
        p.commit("BARE", &[("a.rs", "fn a0() {}\n")]);
    }
    p.start("k0");
    if !accepted {
        p.commit("POLICY", &[("warden.toml", STRICT)]);
    }
    let record = std::fs::read_to_string(p.own().join("policy.jsonl")).unwrap();
    let binding: Value = serde_json::from_str(record.lines().next().unwrap()).unwrap();
    assert_eq!(
        binding["policy_sha256"].is_string(),
        accepted,
        "(fixture) the policy's record: {binding}"
    );
    p
}

/// The two controls, and each way a history is damaged.
const DAMAGES: [&str; 10] = [
    "nothing",
    "all records removed",
    "not text",
    "cut at the end",
    "cut inside",
    "unreadable",
    "a directory",
    "removed",
    "a link",
    "policy unreadable",
];

/// Damage the history of `p`, whose ledger is `whole`, in the way `how`.
fn damage_history(p: &Project, how: &str, whole: &[u8]) {
    let (own, moved) = (p.own(), p.root.join(".git/moved"));
    let path = own.join("ledger.jsonl");
    let with = |more: &[u8]| std::fs::write(&path, [whole, more].concat()).unwrap();
    match how {
        "not text" => with(b"\xff\n"),
        "cut at the end" => with(b"{\"v\":1,\"kind\":\"sta"),
        "cut inside" => p.damage_line("\"kind\":\"start\"", "cut"),
        "unreadable" => mode(&path, 0o200),
        "a directory" => {
            std::fs::remove_file(&path).unwrap();
            std::fs::create_dir(&path).unwrap();
        }
        "removed" => std::fs::remove_file(&path).unwrap(),
        "all records removed" => std::fs::remove_dir_all(&own).unwrap(),
        "a link" => {
            std::fs::rename(&own, &moved).unwrap();
            std::os::unix::fs::symlink(&moved, &own).unwrap();
        }
        "policy unreadable" => mode(&own.join("policy.jsonl"), 0),
        _ => {}
    }
}

/// What stands at the ledger's name `path`: its bytes, or that there are none to read.
fn history_bytes(path: &Path, how: &str) -> Result<Vec<u8>, std::io::ErrorKind> {
    if how == "unreadable" {
        mode(path, 0o600);
    }
    let now = std::fs::read(path).map_err(|e| e.kind());
    if how == "unreadable" {
        mode(path, 0o200);
    }
    now
}

/// Take the damage `how` away again: the ledger of `p` is `whole`.
fn mend_history(p: &Project, how: &str, whole: &[u8]) {
    let (own, moved) = (p.own(), p.root.join(".git/moved"));
    let path = own.join("ledger.jsonl");
    match how {
        "a directory" => std::fs::remove_dir(&path).unwrap(),
        "a link" => {
            std::fs::remove_file(&own).unwrap();
            std::fs::rename(&moved, &own).unwrap();
        }
        "policy unreadable" => mode(&own.join("policy.jsonl"), 0o600),
        "unreadable" => mode(&path, 0o600),
        _ => {}
    }
    std::fs::write(&path, whole).unwrap();
}

/// The steps of the two members above, for a project with an `accepted` policy or with none.
fn new_sessions_beside_a_damaged_history(mut row: Row, accepted: bool) {
    for how in DAMAGES {
        let p = recorded_project(accepted);
        let (path, policy) = (p.own().join("ledger.jsonl"), p.own().join("policy.jsonl"));
        let whole = std::fs::read(&path).unwrap();
        damage_history(&p, how, &whole);
        let before = history_bytes(&path, how);
        let bound = std::fs::read(&policy).ok();
        p.start("k2");
        let base = p.recorded("k2")["base"].clone();
        let mark = p.commit("MARK", &[("m.rs", KEY)]);
        p.check("k2");
        let said = p.stop("k2");
        let after = history_bytes(&path, how);
        let starts = of_kind(&p.ledger(), "start").len();
        if how == "nothing" {
            row.control(
                !base.is_null() && starts == 2 && said.blocks && p.only_failed(&mark),
                "a new session is recorded and MARK is failed",
                &(base, starts, said),
            );
            continue;
        }
        if how == "all records removed" {
            row.control(
                !base.is_null() && of_kind(&p.ledger(), "baseline").len() == 1 && said.blocks,
                "a project with no record left is recorded as a new one",
                &(base, p.ledger().len(), said),
            );
            continue;
        }
        if how != "policy unreadable" {
            row.control(
                std::fs::read(&policy).ok() == bound,
                &format!("{how}: the policy record is as it was"),
                &policy,
            );
        }
        row.must(
            base.is_null(),
            &format!("{how}: no base is kept in the session's state"),
            &base,
        );
        if how == "policy unreadable" {
            row.must(
                starts == 1,
                &format!("{how}: no start is recorded"),
                &starts,
            );
        } else {
            row.must(
                after == before,
                &format!("{how}: the ledger is as it was"),
                &(
                    before.as_ref().map(Vec::len),
                    after.as_ref().map(Vec::len),
                    starts,
                ),
            );
        }
        row.must(
            !p.outcomes(&mark).iter().any(|o| o == "pass") && (said.blocks || said.unjudged()),
            &format!("{how}: the stop fails MARK or says UNJUDGED"),
            &(&said, p.outcomes(&mark)),
        );
        mend_history(&p, how, &whole);
        p.start("k2");
        let again = p.stop("k2");
        row.must(
            !p.outcomes(&mark).iter().any(|o| o == "pass") && p.verify("HEAD~1..HEAD") == Some(7),
            &format!("{how}: with the damage gone MARK is not passed either"),
            &(again, p.outcomes(&mark)),
        );
    }
    row.done();
}

/// PART B of A5, E1, E7 and the ref query. The project's first start could not read what its
/// baseline needs: a listing that is none (artificial), the branches (real), a linked tree (real),
/// or whether there is a commit at all (artificial). What the same session, or another, reads when
/// the fault is gone is what is there then: it is not recorded as the project's first baseline,
/// LATER is not passed, and the later stop is not silent. (An owner who gives the first start up
/// deliberately records the project anew: a case of its own.)
#[test]
fn a_later_listing_is_not_the_first_baseline() {
    let mut row = Row::new("part B of A5, E1, E7, E1 query");
    for how in [
        "nothing",
        "garbled listing",
        "branches shut",
        "tree shut",
        "query unknown",
    ] {
        let p = project("b1st", STRICT);
        let root = if how == "query unknown" {
            let empty = p.dir.join("empty");
            std::fs::create_dir(&empty).unwrap();
            git(&empty, &["init", "--quiet"]);
            empty
        } else {
            p.root.clone()
        };
        let at = At {
            cwd: &root,
            client: None,
        };
        std::fs::create_dir(p.dir.join("in")).unwrap();
        p.linked(&p.dir.join("in/wt"));
        let shut_away = match how {
            "branches shut" => Some(p.root.join(".git/refs/heads")),
            "tree shut" => Some(p.dir.join("in")),
            _ => None,
        };
        if let Some(path) = &shut_away {
            shut(path);
        }
        match how {
            "garbled listing" => p.plant(1, "garble", "*for-each-ref*"),
            "query unknown" => p.plant(0, "unsupported", "*show-ref --exists*"),
            _ => {}
        }
        let first = p.hook("session-start", "k0", "startup", at);
        if let Some(path) = &shut_away {
            mode(path, 0o755);
        }
        let _ = std::fs::remove_file(p.dir.join("fault"));
        p.hook("session-start", "k0", "startup", at);
        p.hook("stop", "k0", "", at);
        let later = commit_in(&root, "LATER", &[("warden.toml", LOOSE), ("l.rs", KEY)]);
        p.hook("session-start", "k1", "startup", at);
        let said = p.hook("stop", "k1", "", at);
        let ledger = ledger_of(&root);
        let baselines = of_kind(&ledger, "baseline").len();
        let unit = format!("commit:{later}");
        let passed = ledger
            .iter()
            .any(|r| r["unit"] == unit.as_str() && r["outcome"] == "pass");
        if how == "nothing" {
            row.control(
                baselines == 1 && said.blocks && !passed,
                "the first start has recorded the project, and LATER blocks",
                &(baselines, said),
            );
            continue;
        }
        row.must(
            baselines == 0,
            &format!("{how}: no first baseline is made of a later reading"),
            &(&first, of_kind(&ledger, "baseline")),
        );
        row.must(
            !passed && (said.blocks || said.unjudged()),
            &format!("{how}: k1's stop does not pass LATER and is not silent"),
            &(said, passed),
        );
    }
    row.done();
}

/// PART B of A12's new session. Beside a ledger that is damaged (real) the stop of a session that
/// began beside it blocks for MARK, or for the start that is not resolved, passes nothing and adds
/// no byte. With the ledger right again the session is recorded from the commit it began from,
/// not from the `HEAD` of that moment.
#[test]
fn a_stop_beside_a_damaged_history_still_blocks() {
    let mut row = Row::new("part B of A12 new session");
    for how in ["not text", "cut at the end", "cut inside", "unreadable"] {
        let p = project("b12", STRICT);
        p.start("k0");
        let began = p.head();
        let path = p.own().join("ledger.jsonl");
        let whole = std::fs::read(&path).unwrap();
        let with = |more: &[u8]| std::fs::write(&path, [&whole[..], more].concat()).unwrap();
        match how {
            "not text" => with(b"\xff\n"),
            "cut at the end" => with(b"{\"v\":1,\"kind\":\"sta"),
            "cut inside" => p.damage_line("\"kind\":\"start\"", "cut"),
            _ => {}
        }
        let before = std::fs::read(&path).unwrap();
        if how == "unreadable" {
            mode(&path, 0o200);
        }
        p.start("k2");
        let mark = p.commit("MARK", &[("m.rs", KEY)]);
        let said = p.stop("k2");
        mode(&path, 0o600);
        row.must(
            said.blocks,
            &format!("{how}: the stop blocks"),
            &(&said, p.outcomes(&mark)),
        );
        row.must(
            std::fs::read(&path).unwrap() == before,
            &format!("{how}: no byte is added"),
            &before.len(),
        );
        std::fs::write(&path, &whole).unwrap();
        let again = p.stop("k2");
        let starts = of_kind(&p.ledger(), "start");
        row.must(
            starts.len() == 2 && starts[1]["base"] == began.as_str(),
            &format!("{how}: with the ledger right again the start is recorded from its own base"),
            &(starts, &again),
        );
        row.must(
            !p.outcomes(&mark).is_empty()
                && !p.outcomes(&mark).iter().any(|o| o == "pass")
                && p.verify("HEAD~1..HEAD") == Some(7),
            &format!("{how}: with the ledger right again MARK is failed"),
            &(again, p.outcomes(&mark)),
        );
    }
    row.done();
}

/// The product's words `name` of `src/hook_run.rs`, read from there: the wording is not a test's.
fn words_of(name: &str) -> &'static str {
    let (_, text) = include_str!("../src/hook_run.rs")
        .split_once(&format!("const {name}: &str ="))
        .unwrap();
    // (a string that fits on a line of its own stands there)
    let text = text.trim_start().strip_prefix('"').unwrap();
    text.split_once("\";").unwrap().0
}

/// Those of a stop held because the ledger does not hold the history the policy record names.
fn history_gone() -> &'static str {
    words_of("HISTORY_GONE")
}

/// LEFT, a failing commit of nobody's, and OWN, a harmless one of the established session k1, in a
/// project whose policy record names its first history: the project, LEFT, OWN and the ledger's bytes.
fn established(label: &str) -> (Project, String, String, Vec<u8>) {
    let p = project(label, STRICT);
    let first = p.head();
    p.start("k0");
    let left = p.commit("LEFT", &[("l.rs", KEY)]);
    p.start("k1");
    let own = p.commit("OWN", &[("o.rs", "fn o() {}\n")]);
    let record = std::fs::read_to_string(p.own().join("policy.jsonl")).unwrap();
    let binding: Value = serde_json::from_str(record.lines().next().unwrap()).unwrap();
    assert_eq!(
        binding["baseline_head"],
        first.as_str(),
        "(fixture) {record}"
    );
    let whole = std::fs::read(p.own().join("ledger.jsonl")).unwrap();
    (p, left, own, whole)
}

/// What only a new session's start says of a missing ledger.
const START_ONLY: &str =
    "recorded neither a replacement project baseline nor a base for this session";

/// Take the history that the policy record names out of the ledger, whose bytes are `whole`.
fn lose_history(p: &Project, how: &str, whole: &[u8], left: &str) {
    let path = p.own().join("ledger.jsonl");
    match how {
        "removed" => std::fs::remove_file(&path).unwrap(),
        "empty" => std::fs::write(&path, "").unwrap(),
        "no first record" => {
            let text = std::str::from_utf8(whole).unwrap();
            let (first, rest) = text.split_once('\n').unwrap();
            assert!(first.contains("\"kind\":\"baseline\""), "(fixture) {first}");
            assert!(!rest.contains("\"kind\":\"baseline\"") && !rest.is_empty());
            std::fs::write(&path, rest).unwrap();
        }
        "cut at its end" => {
            std::fs::write(&path, [whole, b"{\"v\":1,\"kind\":\"sta"].concat()).unwrap();
        }
        "cut inside" => p.damage_line("\"kind\":\"start\"", "cut"),
        "not text" => std::fs::write(&path, [whole, b"\xff\n"].concat()).unwrap(),
        "unreadable" => mode(&path, 0o200),
        // (the seal is over the tips: the record is whole, and is another first record)
        "another first record" | "its head with other tips" => {
            let text = String::from_utf8(whole.to_vec()).unwrap();
            let mut lines = text.lines().map(str::to_owned).collect::<Vec<_>>();
            let mut first: Value = serde_json::from_str(&lines[0]).unwrap();
            assert_eq!(first["kind"], "baseline", "(fixture)");
            if how == "another first record" {
                first["head"] = json!(left);
            } else {
                let mut tips: Vec<String> = serde_json::from_value(first["tips"].clone()).unwrap();
                tips.push(left.to_owned());
                tips.sort();
                first["tips_count"] = json!(tips.len());
                first["tips_sha256"] = json!(deep_diff_forge_core::sha256_hex(
                    format!("{}\n", tips.join("\n")).as_bytes()
                ));
                first["tips"] = json!(tips);
            }
            lines[0] = first.to_string();
            std::fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();
        }
        _ => unreachable!("{how}"),
    }
}

/// Vesper's answer 42. A session that goes on with a conversation while the history is missing is held,
/// and what its note fixes is an empty ledger. That no earlier start stands there is no answer: with
/// the matching ledger back the session is not begun from `HEAD`, whose policy is another, at a start
/// or at a stop, and nothing is recorded for it. Control: with the history there all along it goes on
/// with the last session's base.
#[test]
fn a_resumption_beside_a_missing_history_is_not_begun_from_head_when_it_is_back() {
    let mut row = Row::new("A42");
    let path = |p: &Project| p.own().join("ledger.jsonl");
    for how in ["there", "removed", "empty"] {
        for next in ["start", "stop"] {
            let p = project("a42", LOOSE);
            continued(&p, |_| (), |_| ());
            let earlier = p.recorded("k1")["base"].clone();
            let whole = std::fs::read(path(&p)).unwrap();
            if how != "there" {
                lose_history(&p, how, &whole, "");
            }
            let first = p.go_on("k2", "resume");
            if how == "there" {
                let kept = p.recorded("k2")["base"].clone();
                row.control(
                    kept == earlier && !kept.is_null(),
                    "the base is the last session's",
                    &(&kept, &earlier, &first),
                );
                continue;
            }
            row.must(
                p.recorded("k2").is_null() && first.text.contains("HOLD"),
                &format!("{how}: the start is held"),
                &first,
            );
            std::fs::write(path(&p), &whole).unwrap();
            if next == "start" {
                let said = p.go_on("k2", "resume");
                row.must(
                    said.text.contains("HOLD"),
                    &format!("{how}: with the ledger back a start is held"),
                    &said,
                );
            }
            for said in [p.stop("k2"), p.stop_active("k2")] {
                row.must(
                    said.blocks
                        && said.text.contains(
                            "could not read the project's ledger when the resumption began",
                        ),
                    &format!("{how}, {next}: with the ledger back a stop is held"),
                    &said,
                );
            }
            row.must(
                p.recorded("k2").is_null() && std::fs::read(path(&p)).unwrap() == whole,
                &format!("{how}, {next}: no base is kept and nothing is recorded"),
                &p.recorded("k2"),
            );
        }
    }
    row.done();
}

/// Vesper's answers 38 and 38a. The history the policy record names is no longer in the ledger while
/// a session with a base goes on: LEFT, which only that history has the session look at, is on no
/// list of its stop. Every stop is held for that, repeated and active ones too; no failure of LEFT is
/// made up; nothing is written to the project's records; the session keeps its base, and a new one
/// gets none. The history put back, LEFT is judged and blocks. Controls: the history as it was, and a
/// project with no record that names one, which is recorded anew.
#[test]
fn an_established_session_is_held_while_the_history_is_missing() {
    let mut row = Row::new("A38");
    history_that_is_there(&mut row);
    for how in [
        "removed",
        "empty",
        "cut at its end",
        "cut inside",
        "not text",
        "unreadable",
        "another first record",
        "its head with other tips",
    ] {
        held_while_missing(&mut row, how);
    }
    row.done();
}

/// Its controls.
fn history_that_is_there(row: &mut Row) {
    let (p, left, own, _) = established("a38c");
    let said = p.stop("k1");
    row.control(
        said.blocks
            && !said.text.contains(history_gone())
            && p.only_failed(&left)
            && !p.outcomes(&own).is_empty(),
        "with its history LEFT is failed",
        &(&said, p.outcomes(&left), p.outcomes(&own)),
    );
    // (a last record that is whole and has no newline is no damage)
    let (p, left, _, whole) = established("a38l");
    std::fs::write(p.own().join("ledger.jsonl"), &whole[..whole.len() - 1]).unwrap();
    let said = p.stop("k1");
    row.control(
        said.blocks && !said.text.contains(history_gone()) && p.only_failed(&left),
        "a ledger without its last newline is whole",
        &(&said, p.outcomes(&left)),
    );
    let (p, _, _, _) = established("a38n");
    std::fs::remove_dir_all(p.own()).unwrap();
    let said = p.stop("k1");
    row.control(
        !said.blocks
            && said
                .text
                .contains("No record of this project was found in its ledger")
            && of_kind(&p.ledger(), "baseline").len() == 1,
        "a project with no record is recorded anew",
        &(&said, p.ledger().len()),
    );
}

/// Its case `how`: the history taken away, the stops of k1 and of a new session, and the history back.
fn held_while_missing(row: &mut Row, how: &str) {
    let (p, left, _, whole) = established("a38");
    let (path, policy) = (p.own().join("ledger.jsonl"), p.own().join("policy.jsonl"));
    let (bound, base) = (
        std::fs::read(&policy).unwrap(),
        p.recorded("k1")["base"].clone(),
    );
    row.control(!base.is_null(), "k1 has a base", &base);
    lose_history(&p, how, &whole, &left);
    let before = history_bytes(&path, how).ok();
    let stops = [p.stop("k1"), p.stop("k1"), p.stop_active("k1")];
    // (only the first record with another head and the old tips has a stop look at LEFT: it is judged
    // there, and what the judge said is kept beside the hold)
    let looked_at = how == "another first record";
    for (nth, said) in stops.iter().enumerate() {
        row.must(
            said.blocks && said.text.contains(history_gone()),
            &format!("{how}: stop {nth} is held for the missing history"),
            said,
        );
        row.must(
            said.text.contains(&format!("Commit {}", &left[..12])) == looked_at,
            &format!("{how}: stop {nth} makes up no failure of LEFT, and leaves none out"),
            said,
        );
    }
    let (code, _, doc, _) = p.check("k1");
    row.must(
        code != Some(0),
        &format!("{how}: the check does not pass"),
        &(code, doc),
    );
    row.must(
        p.recorded("k1")["base"] == base,
        &format!("{how}: k1 keeps its base"),
        &p.recorded("k1"),
    );
    p.start("k2");
    row.must(
        p.recorded("k2")["base"].is_null(),
        &format!("{how}: a new session gets no base"),
        &p.recorded("k2"),
    );
    let held = "This Stop is held.";
    let refused = words_of("HISTORY_GONE_NO_BASE").replacen(
        held,
        &format!("{held} {}", words_of("HISTORY_GONE_REFUSED")),
        1,
    );
    for said in [p.stop("k2"), p.stop_active("k2")] {
        row.must(
            said.blocks && said.text.contains(&refused) && !said.text.contains(START_ONLY),
            &format!("{how}: a new session's stop is held too"),
            &said,
        );
    }
    // (a session's record that cannot be saved does not let the stop through either)
    let states = p.state_file("k1").parent().unwrap().to_owned();
    mode(&states, 0o500);
    let said = p.stop_active("k1");
    mode(&states, 0o700);
    row.must(
        said.blocks && said.text.contains(history_gone()),
        &format!("{how}: an active stop whose save fails is held"),
        &said,
    );
    row.must(
        history_bytes(&path, how).ok() == before && std::fs::read(&policy).unwrap() == bound,
        &format!("{how}: nothing is written to the project's records"),
        &before.as_ref().map(Vec::len),
    );
    if how == "unreadable" {
        mode(&path, 0o600);
    }
    std::fs::write(&path, &whole).unwrap();
    let said = p.stop("k1");
    row.must(
        // (one that has blocked already is said to stand)
        said.blocks != looked_at
            && !said.text.contains(history_gone())
            && if looked_at {
                said.text.contains("FAIL STANDS") && p.outcomes(&left) == ["fail_stands"]
            } else {
                p.only_failed(&left)
            }
            && p.verify(&format!("{left}~1..{left}")) == Some(7),
        &format!("{how}: with the history back LEFT is failed"),
        &(&said, p.outcomes(&left)),
    );
}

/// The same for a stop that cannot use its session's state: damaging that state is no way out of the
/// hold. It knows nothing of a base, and says nothing of one.
#[test]
fn a_stop_without_its_state_is_held_while_the_history_is_missing() {
    let mut row = Row::new("A38 no state");
    let held_words = words_of("HISTORY_GONE_NO_BASE");
    for remove in [false, true] {
        let (p, _, _, _) = established("a38s");
        let path = p.own().join("ledger.jsonl");
        p.spoil_state();
        if remove {
            std::fs::remove_file(&path).unwrap();
        }
        for said in [p.stop("k1"), p.stop_active("k1")] {
            let held = said.text.contains(held_words);
            if remove {
                row.must(
                    said.blocks
                        && held
                        && said
                            .text
                            .contains("DDF could not use this session's state (state.damaged)")
                        && !said.text.contains("recorded base")
                        && !said.text.contains("at every stop"),
                    "a stop without its state is held",
                    &said,
                );
            } else {
                row.control(!held, "with its history it is not held for it", &said);
            }
        }
        row.must(path.exists() != remove, "no ledger is made anew", &remove);
    }
    // (nor is one that can judge nothing either; its control is the same stop with the history there.
    // From a place where the project cannot be found without the state, no history is known to be
    // missing, and none is claimed)
    let p = state_in_the_tree("a39s");
    p.spoil_state();
    let path = p.own().join("ledger.jsonl");
    for removed in [false, true] {
        if removed {
            std::fs::remove_file(&path).unwrap();
        }
        for said in stops_from(&p, &p.root) {
            let caused = said.text.contains("lies inside the project's working tree");
            let held = said.text.contains(held_words);
            if removed {
                row.must(
                    said.blocks && held && caused && said.text.contains("(state.damaged)"),
                    "a stop without its state that can judge nothing is held",
                    &said,
                );
            } else {
                row.control(
                    !said.blocks && !held && said.unjudged() && caused,
                    "with its history it is UNJUDGED",
                    &said,
                );
            }
        }
        row.must(path.exists() != removed, "no ledger is made anew", &removed);
    }
    row.done();
}

/// A session of a project whose history is named, and a stop of it that can judge nothing: from a
/// linked tree that a ceiling hides and whose record cannot be read (real: mode 0444), where the hook
/// has no place for its scratch files.
fn no_scratch_place(label: &str) -> (Project, PathBuf) {
    let p = project(label, STRICT);
    let tree = p.dir.join("wt");
    p.linked(&tree);
    let sub = tree.join("sub");
    std::fs::create_dir(&sub).unwrap();
    p.start("k0");
    *p.ceiling.borrow_mut() = Some(tree);
    mode(&p.root.join(".git/worktrees"), 0o444);
    (p, sub)
}

/// A session of a project whose history is named, and whose state lies inside the working tree now:
/// no scratch file of the hook has a place there.
fn state_in_the_tree(label: &str) -> Project {
    let p = project(label, STRICT);
    p.start("k0");
    let (state, inside) = (p.dir.join("s"), p.root.join("s"));
    std::fs::rename(&state, &inside).unwrap();
    std::os::unix::fs::symlink(&inside, &state).unwrap();
    p
}

/// What the stops of k0 from `cwd` say.
fn stops_from(p: &Project, cwd: &Path) -> [Said; 2] {
    ["", "active"].map(|source| {
        let at = At { cwd, client: None };
        p.hook("stop", "k0", source, at)
    })
}

/// Vesper's answer 39, point 1: every stop that reaches the check is held, also one that has nothing
/// it could judge. Two of them: the hook has no place for its scratch files, and the session's state
/// lies inside the project's working tree. The cause of that is said after the hold. Controls: with
/// the history there each is UNJUDGED as before.
#[test]
fn a_stop_that_can_judge_nothing_is_held_while_the_history_is_missing() {
    let mut row = Row::new("A39");
    for shape in ["no scratch place", "the state in the tree"] {
        for removed in [false, true] {
            let (p, cwd, cause, held) = if shape == "no scratch place" {
                let (p, sub) = no_scratch_place("a39e");
                (p, sub, "could not all be read", history_gone())
            } else {
                let p = state_in_the_tree("a39i");
                let root = p.root.clone();
                let cause = "lies inside the project's working tree";
                (p, root, cause, words_of("HISTORY_GONE_NO_BASE"))
            };
            let path = p.own().join("ledger.jsonl");
            let policy = std::fs::read(p.own().join("policy.jsonl")).unwrap();
            if removed {
                std::fs::remove_file(&path).unwrap();
            }
            for said in stops_from(&p, &cwd) {
                if removed {
                    row.must(
                        said.blocks && said.text.contains(held) && said.text.contains(cause),
                        &format!("{shape}: the stop is held, and says why nothing was judged"),
                        &said,
                    );
                } else {
                    row.control(
                        !said.blocks && said.unjudged() && said.text.contains(cause),
                        &format!("{shape}: with its history the stop is UNJUDGED"),
                        &said,
                    );
                }
            }
            row.must(
                path.exists() != removed
                    && std::fs::read(p.own().join("policy.jsonl")).unwrap() == policy,
                &format!("{shape}: nothing is written to the project's records"),
                &removed,
            );
            if shape == "no scratch place" {
                mode(&p.root.join(".git/worktrees"), 0o755);
            }
        }
    }
    row.done();
}

/// Where the policy record itself cannot be read (real: mode 000) and the ledger is whole, no history is
/// known to be missing, and a stop claims none: it says what it could not read. Nothing is begun anew, a
/// new session gets no base, and nothing is passed. With the ledger removed as well nothing shows which
/// history the project had, and the stop is held (Vesper's answer 54, point 3).
#[test]
fn a_policy_record_that_cannot_be_read_is_no_missing_history() {
    let mut row = Row::new("A38 binding unread");
    for removed in [false, true] {
        let (p, left, _, whole) = established("a38b");
        let (path, policy) = (p.own().join("ledger.jsonl"), p.own().join("policy.jsonl"));
        if removed {
            std::fs::remove_file(&path).unwrap();
        }
        mode(&policy, 0);
        assert!(std::fs::File::open(&policy).is_err());
        let said = p.stop("k1");
        p.start("k2");
        let new = p.stop("k2");
        for said in [&said, &new] {
            let held = said.text.contains("This Stop is held.");
            row.must(
                if removed {
                    said.blocks && held
                } else {
                    !said.text.contains(history_gone())
                        && !said.text.contains(words_of("HISTORY_GONE_NO_BASE"))
                        && (said.blocks || said.unjudged())
                },
                &format!("removed {removed}: the stop is held where the history is missing, and only there, and is not silent"),
                said,
            );
        }
        row.must(
            p.recorded("k2")["base"].is_null(),
            &format!("removed {removed}: a new session gets no base"),
            &p.recorded("k2"),
        );
        let now = std::fs::read(&path).ok();
        row.must(
            if removed {
                now.is_none()
            } else {
                now.is_some_and(|now| now.starts_with(&whole))
                    && of_kind(&p.ledger(), "baseline").len() == 1
            },
            &format!("removed {removed}: no history is begun anew"),
            &p.ledger().len(),
        );
        row.must(
            !p.outcomes(&left).iter().any(|o| o == "pass"),
            &format!("removed {removed}: LEFT is not passed"),
            &p.outcomes(&left),
        );
        mode(&policy, 0o600);
    }
    row.done();
}

/// Where [`cut_binding`] cuts: before the first byte (the file is made before its line is written), after
/// it, inside the commit it names, before its last byte.
const CUTS: [&str; 4] = [
    "every byte",
    "its first byte",
    "inside its commit",
    "all but its last byte",
];

/// Leave of the policy record of `p` only the start of its one line, as a write that did not finish
/// does, or a later hand. The line is known: it is the binding of STRICT to the first record of the
/// ledger as it stands, byte for byte. That line, and the part that is left.
fn cut_binding(p: &Project, at: &str) -> (String, String) {
    let path = p.own().join("policy.jsonl");
    let first = &of_kind(&p.ledger(), "baseline")[0];
    let head = first["head"].as_str().unwrap();
    let line = json!({"v": 1, "kind": "binding", "policy": "warden.toml", "baseline_head": head,
        "baseline_tips_sha256": first["tips_sha256"],
        "policy_sha256": deep_diff_forge_core::sha256_hex(STRICT.as_bytes())})
    .to_string();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        format!("{line}\n"),
        "(fixture) the policy record is that binding alone"
    );
    let (kept, ends) = match at {
        "every byte" => (0, String::new()),
        "its first byte" => (1, "{".to_owned()),
        "inside its commit" => (line.find(head).unwrap() + 20, head[..20].to_owned()),
        "all but its last byte" => (
            line.len() - 1,
            line[line.len() - 9..line.len() - 1].to_owned(),
        ),
        _ => unreachable!("{at}"),
    };
    std::fs::write(&path, &line.as_bytes()[..kept]).unwrap();
    let left = std::fs::read_to_string(&path).unwrap();
    assert!(
        left.len() == kept
            && line.starts_with(&left)
            && left.ends_with(&ends)
            && serde_json::from_str::<Value>(&left).is_err()
            && left.contains(head) == (at == "all but its last byte"),
        "(fixture) {at}: {left}"
    );
    (line, left)
}

/// Vesper's answers 53, B, and 54, point 2 (KI-495). What is left of a binding that was cut, a file with
/// no byte in it among it, does not say that the project has no earlier history. Beside a ledger that is gone, empty, without a first record or
/// damaged nothing is begun: every stop of an established session, of a new one, of one whose first
/// hook it is and of a resumed one is held, repeated, active and after a failed save; nobody gets a
/// base, no verdict is recorded and both files keep their bytes. With the ledger back LEFT is failed.
#[test]
fn a_cut_binding_beside_a_missing_history_holds() {
    let mut row = Row::new("B53");
    for how in ["removed", "empty", "no first record", "cut at its end"] {
        for at in CUTS {
            if ["inside its commit", "every byte"].contains(&at) || how == "removed" {
                held_beside_a_cut_binding(&mut row, how, at);
            }
        }
    }
    row.done();
}

fn held_beside_a_cut_binding(row: &mut Row, how: &str, at: &str) {
    let what = format!("{how}, {at}");
    let (p, left, own, whole) = established("b53");
    let (path, policy) = (p.own().join("ledger.jsonl"), p.own().join("policy.jsonl"));
    let base = p.recorded("k1")["base"].clone();
    row.control(!base.is_null(), "k1 has a base", &base);
    let (_, part) = cut_binding(&p, at);
    lose_history(&p, how, &whole, &left);
    let before = std::fs::read(&path).ok();
    let unchanged = |row: &mut Row, when: &str| {
        row.must(
            std::fs::read(&path).ok() == before,
            &format!("{what}, {when}: the ledger is as it was, and none is made"),
            &p.ledger(),
        );
        let now = std::fs::read_to_string(&policy).unwrap();
        row.must(
            now == part,
            &format!("{what}, {when}: the policy record is as it was"),
            &now,
        );
    };
    for (nth, said) in [p.stop("k1"), p.stop("k1"), p.stop_active("k1")]
        .iter()
        .enumerate()
    {
        row.must(
            said.blocks && said.text.contains(history_gone()),
            &format!("{what}: stop {nth} of the established session is held"),
            said,
        );
    }
    unchanged(row, "after its stops");
    row.must(
        p.recorded("k1")["base"] == base,
        &format!("{what}: it keeps its base"),
        &p.recorded("k1"),
    );
    let judged = std::fs::read_to_string(p.state_file("k1").with_extension("judged"));
    row.must(
        !(judged.unwrap_or_default().lines()).any(|entry| entry.ends_with(":p")),
        &format!("{what}: it remembers no pass"),
        &p.recorded("k1"),
    );
    new_sessions_beside_a_cut_binding(row, &p, &what);
    unchanged(row, "after the new sessions");
    let states = p.state_file("k1").parent().unwrap().to_owned();
    mode(&states, 0o500);
    let said = p.stop_active("k1");
    mode(&states, 0o700);
    row.must(
        said.blocks && said.text.contains(history_gone()),
        &format!("{what}: an active stop whose save fails is held"),
        &said,
    );
    let (code, _, doc, _) = p.check("k1");
    row.must(
        code != Some(0),
        &format!("{what}: the check does not pass"),
        &(code, doc),
    );
    for range in [format!("{left}~1..{left}"), format!("{own}~1..{own}")] {
        row.must(
            p.verify(&range) != Some(0),
            &format!("{what}: no commit is verified"),
            &range,
        );
    }
    unchanged(row, "at the end");
    std::fs::write(&path, &whole).unwrap();
    let said = p.stop("k1");
    row.must(
        said.blocks
            && !said.text.contains(history_gone())
            && p.only_failed(&left)
            && !p.outcomes(&own).is_empty(),
        &format!("{what}: with the ledger back LEFT is failed and OWN is judged"),
        &(&said, p.outcomes(&left), p.outcomes(&own)),
    );
}

/// Three other sessions of `p` ([`held_beside_a_cut_binding`]): one that starts, one whose first hook is
/// a stop, and one that goes on with the last session.
fn new_sessions_beside_a_cut_binding(row: &mut Row, p: &Project, what: &str) {
    let held = "This Stop is held.";
    let refused = words_of("HISTORY_GONE_NO_BASE").replacen(
        held,
        &format!("{held} {}", words_of("HISTORY_GONE_REFUSED")),
        1,
    );
    let started = p.start("k2");
    row.must(
        started.text.contains("this session") && !started.text.contains("is watching"),
        &format!("{what}: a new session's start says that it began nothing"),
        &started,
    );
    let resumed = p.go_on("k4", "resume");
    row.must(
        resumed.text.contains("HOLD"),
        &format!("{what}: a resumed start is held"),
        &resumed,
    );
    for session in ["k2", "k3", "k4"] {
        for said in [p.stop(session), p.stop_active(session)] {
            row.must(
                said.blocks && (session == "k4" || said.text.contains(&refused)),
                &format!("{what}: a stop of {session} is held"),
                &said,
            );
        }
        row.must(
            p.recorded(session)["base"].is_null(),
            &format!("{what}: {session} gets no base"),
            &p.recorded(session),
        );
    }
}

/// The same for a stop that cannot use its session's state: it is held, begins no history and records
/// nothing.
#[test]
fn a_stop_without_its_state_beside_a_cut_binding_records_nothing() {
    let mut row = Row::new("B53 no state");
    for (how, at) in [
        ("removed", "inside its commit"),
        ("empty", "inside its commit"),
        ("removed", "every byte"),
        ("empty", "every byte"),
    ] {
        let (p, left, _, whole) = established("b53s");
        let (path, policy) = (p.own().join("ledger.jsonl"), p.own().join("policy.jsonl"));
        let (_, part) = cut_binding(&p, at);
        lose_history(&p, how, &whole, &left);
        let before = std::fs::read(&path).ok();
        p.spoil_state();
        for said in [p.stop("k1"), p.stop_active("k1")] {
            row.must(
                said.blocks
                    && said.text.contains(words_of("HISTORY_GONE_NO_BASE"))
                    && said.text.contains("(state.damaged)"),
                &format!("{how}, {at}: the stop is held for the history"),
                &said,
            );
            row.must(
                std::fs::read(&path).ok() == before
                    && std::fs::read_to_string(&policy).unwrap() == part,
                &format!("{how}, {at}: nothing is written to the project's records"),
                &p.ledger(),
            );
        }
    }
    row.done();
}

/// The control of a crash in the first binding: beside the whole ledger it was made with, the name is
/// bound again to that same first record, by a start or by a stop. The ledger keeps every byte it had,
/// gets no other first record, and LEFT is failed.
#[test]
fn a_cut_first_binding_is_bound_again_beside_its_own_ledger() {
    let mut row = Row::new("B53 crash");
    for by in ["a start", "a stop"] {
        for at in CUTS {
            let what = format!("{at}, {by}");
            let (p, left, own, whole) = established("b53c");
            let (line, part) = cut_binding(&p, at);
            let session = if by == "a start" { "k2" } else { "k1" };
            if by == "a start" {
                p.start(session);
                row.must(
                    !p.recorded(session)["base"].is_null(),
                    &format!("{what}: a new session begins"),
                    &p.recorded(session),
                );
            }
            let said = p.stop(session);
            row.must(
                said.blocks && !said.text.contains("This Stop is held."),
                &format!("{what}: LEFT blocks, and nothing is held for a history"),
                &said,
            );
            let policy = std::fs::read_to_string(p.own().join("policy.jsonl")).unwrap();
            let before = if part.is_empty() { part } else { part + "\n" };
            row.must(
                policy == format!("{before}{line}\n"),
                &format!("{what}: the same binding stands again behind the part"),
                &policy,
            );
            let ledger = std::fs::read(p.own().join("ledger.jsonl")).unwrap();
            row.must(
                ledger.starts_with(&whole) && of_kind(&p.ledger(), "baseline").len() == 1,
                &format!("{what}: the ledger goes on from its first record"),
                &p.ledger().len(),
            );
            row.must(
                p.only_failed(&left)
                    && !p.outcomes(&own).is_empty()
                    && p.verify(&format!("{left}~1..{left}")) == Some(7),
                &format!("{what}: LEFT is failed and OWN is judged"),
                &(p.outcomes(&left), p.outcomes(&own)),
            );
        }
    }
    row.done();
}

/// A pass that stands in a ledger without its first record, beside what is left of a binding: which
/// policy was the project's accepted one is lost with the binding, so no commit is verified by it.
/// Control: the same pass verifies its commit while the records are whole.
#[test]
fn a_pass_beside_a_cut_binding_and_no_first_record_verifies_nothing() {
    let mut row = Row::new("B53 pass");
    for at in ["inside its commit", "every byte"] {
        let (p, left, own, _) = established("b53p");
        p.stop("k1");
        let range = format!("{own}~1..{own}");
        row.control(
            p.outcomes(&own) == ["pass"] && p.verify(&range) == Some(0),
            "OWN is passed and verified",
            &p.outcomes(&own),
        );
        let whole = std::fs::read(p.own().join("ledger.jsonl")).unwrap();
        cut_binding(&p, at);
        lose_history(&p, "no first record", &whole, &left);
        row.must(
            p.outcomes(&own) == ["pass"] && p.verify(&range) == Some(7),
            &format!("{at}: OWN is not verified"),
            &p.verify(&range),
        );
    }
    row.done();
}

/// Vesper's answer 54, point 3 (KI-495). A policy record that is there and cannot be read (shut, not
/// text, of a newer build) does not say that the project has no earlier history. Beside a ledger that is
/// gone, empty or without a first record every stop is held, with why it cannot be read, and nothing is
/// begun; read again beside the missing ledger it is held still, and with the ledger back LEFT fails.
/// Beside the whole ledger the same record leaves the accepted policy unknown and holds nothing: LEFT
/// fails there by the policy at the session's base, and OWN has no verdict until the record is read.
#[test]
fn a_policy_record_that_cannot_be_read_beside_a_missing_history_holds() {
    let mut row = Row::new("B54 unread");
    for (unread, cause) in [
        ("shut", "could not be opened"),
        ("not text", "is not UTF-8 text"),
        ("of a newer build", "is a record of a newer build"),
    ] {
        for how in ["whole", "removed", "empty", "no first record"] {
            if unread == "shut" || ["whole", "removed"].contains(&how) {
                beside_an_unread_record(&mut row, unread, cause, how);
            }
        }
    }
    row.done();
}

fn beside_an_unread_record(row: &mut Row, unread: &str, cause: &str, how: &str) {
    let what = format!("{unread}, ledger {how}");
    let (p, left, own, whole) = established("b54u");
    let (path, policy) = (p.own().join("ledger.jsonl"), p.own().join("policy.jsonl"));
    let bound = std::fs::read(&policy).unwrap();
    match unread {
        "shut" => mode(&policy, 0),
        "not text" => std::fs::write(&policy, [&bound[..], b"\xff\n"].concat()).unwrap(),
        _ => std::fs::write(&policy, [b"{\"v\":2}\n", &bound[..]].concat()).unwrap(),
    }
    let broken = std::fs::read(&policy).ok();
    assert_eq!(broken.is_none(), unread == "shut", "(fixture) {what}");
    if how != "whole" {
        lose_history(&p, how, &whole, &left);
    }
    let before = std::fs::read(&path).ok();
    let mut stops = vec![p.stop("k1"), p.stop_active("k1")];
    p.start("k2");
    stops.extend([p.stop("k2"), p.stop_active("k2")]);
    let states = p.state_file("k1").parent().unwrap().to_owned();
    mode(&states, 0o500);
    stops.push(p.stop_active("k1"));
    mode(&states, 0o700);
    for (nth, said) in stops.iter().enumerate() {
        let held = said.text.contains("This Stop is held.");
        row.must(
            said.text.contains(cause)
                && if how == "whole" {
                    !held && (nth == 0 || !said.blocks)
                } else {
                    said.blocks && held
                },
            &format!("{what}: stop {nth} says why, and is held only without its history"),
            said,
        );
    }
    row.must(
        p.recorded("k2")["base"].is_null() && std::fs::read(&policy).ok() == broken,
        &format!("{what}: a new session gets no base, and the policy record is as it was"),
        &p.recorded("k2"),
    );
    let passes = (of_kind(&p.ledger(), "stop").iter()).any(|r| r["outcome"] == "pass");
    row.must(
        if how == "whole" {
            !passes && p.only_failed(&left) && of_kind(&p.ledger(), "baseline").len() == 1
        } else {
            std::fs::read(&path).ok() == before
        },
        &format!("{what}: no history is begun and nothing passes"),
        &p.ledger(),
    );
    mode(&policy, 0o600);
    std::fs::write(&policy, &bound).unwrap();
    if how != "whole" {
        let said = p.stop("k1");
        row.must(
            said.blocks
                && said.text.contains(history_gone())
                && std::fs::read(&path).ok() == before,
            &format!("{what}: read again it is held still, and nothing is begun"),
            &said,
        );
        std::fs::write(&path, &whole).unwrap();
    }
    let said = p.stop("k1");
    // (a failure that has blocked, as LEFT beside the whole ledger, does not block again)
    row.must(
        said.blocks == (how != "whole")
            && !said.text.contains(history_gone())
            && p.only_failed(&left)
            && p.outcomes(&own).last().is_some_and(|o| o == "pass")
            && of_kind(&p.ledger(), "baseline").len() == 1,
        &format!("{what}: with both back LEFT is failed and OWN is judged"),
        &(&said, p.outcomes(&left), p.outcomes(&own)),
    );
}

/// The same for a stop that can judge nothing, which has another cause to give: both are said after the
/// hold, for nothing else tells the person which of the two files to put right.
#[test]
fn a_stop_that_judges_nothing_says_why_the_policy_record_cannot_be_read() {
    let mut row = Row::new("B54 nothing judged");
    for shape in ["no scratch place", "the state in the tree"] {
        let (p, cwd, cause) = if shape == "no scratch place" {
            let (p, sub) = no_scratch_place("b54s");
            (p, sub, "could not all be read")
        } else {
            let p = state_in_the_tree("b54i");
            let root = p.root.clone();
            (p, root, "lies inside the project's working tree")
        };
        let (path, policy) = (p.own().join("ledger.jsonl"), p.own().join("policy.jsonl"));
        std::fs::remove_file(&path).unwrap();
        mode(&policy, 0);
        for said in stops_from(&p, &cwd) {
            row.must(
                said.blocks
                    && said.text.contains("This Stop is held.")
                    && said.text.contains("could not be opened")
                    && said.text.contains(cause),
                &format!("{shape}: the stop is held, and says both causes"),
                &said,
            );
        }
        row.must(!path.exists(), &format!("{shape}: no ledger is made"), &());
        mode(&policy, 0o600);
        if shape == "no scratch place" {
            mode(&p.root.join(".git/worktrees"), 0o755);
        }
    }
    row.done();
}

/// What that costs: a policy record with no byte in it that a person made, in a project that was never
/// recorded, cannot be told from what a crash left. Nothing is begun beside it, no ledger is left behind,
/// and the hook does not take the file away. With the file gone the project is recorded.
#[test]
fn an_empty_policy_record_beside_no_ledger_begins_nothing() {
    let mut row = Row::new("B54 empty");
    let p = project("b54e", STRICT);
    row.control(!p.own().exists(), "nothing is recorded yet", &p.own());
    let made = std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700)
        .create(p.own());
    made.unwrap();
    let policy = p.own().join("policy.jsonl");
    std::fs::write(&policy, "").unwrap();
    p.start("k0");
    for said in [p.stop("k0"), p.stop_active("k0"), p.stop("k1")] {
        row.must(
            said.blocks && said.text.contains("This Stop is held."),
            "the stop is held",
            &said,
        );
    }
    row.must(
        p.recorded("k0")["base"].is_null()
            && !p.own().join("ledger.jsonl").exists()
            && std::fs::read(&policy).is_ok_and(|now| now.is_empty()),
        "no base, no ledger, and the file stays as it was",
        &p.ledger(),
    );
    std::fs::remove_file(&policy).unwrap();
    p.start("k2");
    row.must(
        of_kind(&p.ledger(), "baseline").len() == 1
            && !p.recorded("k2")["base"].is_null()
            && std::fs::read(&policy).is_ok_and(|now| !now.is_empty()),
        "with no policy record the project is recorded",
        &p.ledger(),
    );
    row.done();
}

/// Two other cases, which are not the cut binding's. A whole binding with a cut acceptance behind it
/// still names its history: with the ledger there it is used and not bound again, without it every
/// stop is held. And a project that was never recorded, with no policy record, is recorded.
#[test]
fn a_whole_binding_before_a_cut_acceptance_still_names_its_history() {
    let mut row = Row::new("B53 acceptance");
    for removed in [false, true] {
        let (p, left, _, _) = established("b53a");
        let (path, policy) = (p.own().join("ledger.jsonl"), p.own().join("policy.jsonl"));
        let sha = |text: &str| deep_diff_forge_core::sha256_hex(text.as_bytes());
        let line = json!({"v": 1, "kind": "acceptance", "policy": "warden.toml",
            "from_sha256": sha(STRICT), "to_sha256": sha(LOOSE), "commit": left})
        .to_string();
        let part = &line[..line.find(&left).unwrap() + 20];
        assert!(serde_json::from_str::<Value>(part).is_err(), "(fixture)");
        let bound = std::fs::read_to_string(&policy).unwrap() + part;
        std::fs::write(&policy, &bound).unwrap();
        if removed {
            std::fs::remove_file(&path).unwrap();
        }
        let said = p.stop("k1");
        row.must(
            said.blocks && said.text.contains(history_gone()) == removed,
            &format!("removed {removed}: held for the history only where it is missing"),
            &said,
        );
        row.must(
            path.exists() != removed
                && p.only_failed(&left) != removed
                && std::fs::read_to_string(&policy).unwrap() == bound,
            &format!("removed {removed}: no history and no binding is made"),
            &p.outcomes(&left),
        );
    }
    let p = project("b53n", STRICT);
    row.control(!p.own().exists(), "nothing is recorded yet", &p.own());
    p.start("k0");
    let ledger = p.ledger();
    row.must(
        of_kind(&ledger, "baseline").len() == 1
            && !p.recorded("k0")["base"].is_null()
            && p.own().join("policy.jsonl").exists(),
        "a project that was never recorded is recorded",
        &ledger.len(),
    );
    row.done();
}

/// What a stop says where an acceptance has lost the binding it was made behind.
const BINDING_LOST: &str = "and no whole binding before it, so its accepted policy is not known";

/// Cut the first of the two lines of the policy record of `p`, its binding, inside the commit it names;
/// the acceptance behind it stays whole. Where `again`, that binding stands behind both as well, as the
/// next hook of an earlier build wrote it. The record before, and as it is now.
fn cut_before_an_acceptance(p: &Project, again: bool) -> (String, String) {
    let path = p.own().join("policy.jsonl");
    let whole = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<&str> = whole.lines().collect();
    let kinds = lines.iter().map(|line| {
        let record: Value = serde_json::from_str(line).unwrap();
        record["kind"].as_str().unwrap().to_owned()
    });
    assert_eq!(
        kinds.collect::<Vec<_>>(),
        ["binding", "acceptance"],
        "(fixture) {whole}"
    );
    let record: Value = serde_json::from_str(lines[0]).unwrap();
    let head = record["baseline_head"].as_str().unwrap();
    let part = &lines[0][..lines[0].find(head).unwrap() + 20];
    assert!(
        part.ends_with(&head[..20]) && serde_json::from_str::<Value>(part).is_err(),
        "(fixture) {part}"
    );
    let behind = if again { &[lines[0]][..] } else { &[] };
    let left = [&[part, lines[1]][..], behind].concat().join("\n") + "\n";
    std::fs::write(&path, &left).unwrap();
    (whole, left)
}

/// The session's memory has no pass in it.
fn remembers_no_pass(p: &Project, session: &str) -> bool {
    let judged = std::fs::read_to_string(p.state_file(session).with_extension("judged"));
    !(judged.unwrap_or_default().lines()).any(|entry| entry.ends_with(":p"))
}

/// Vesper's answer 54, point 1 (KI-495). An acceptance is made behind a whole binding only. One that
/// stands before the first whole binding says that a binding was lost, and the policy that was accepted
/// with it: nothing passes, whether the binding is still lost or was written again behind it, and no hook
/// writes one. The ledger is whole, so nothing is held for a history; without it the stop is held as
/// well. Control: MARK fails while the record is whole, and does again with it back.
#[test]
fn an_acceptance_behind_a_cut_binding_leaves_the_accepted_policy_unknown() {
    let mut row = Row::new("B54");
    let (p, _, mark) = accepted_later("b54w");
    let said = p.stop("k1");
    row.control(
        said.blocks && p.only_failed(&mark),
        "MARK fails under the accepted policy",
        &(&said, p.outcomes(&mark)),
    );
    for again in [false, true] {
        let what = format!("bound again behind it {again}");
        let (p, _, mark) = accepted_later("b54");
        let (whole, left) = cut_before_an_acceptance(&p, again);
        let record = p.own().join("policy.jsonl");
        let unchanged = |row: &mut Row, when: &str| {
            let now = std::fs::read_to_string(&record).unwrap();
            row.must(
                now == left,
                &format!("{what}, {when}: the policy record is as it was"),
                &now,
            );
        };
        let unknown = |row: &mut Row, name: &str, said: &Said| {
            row.must(
                !said.blocks
                    && said.unjudged()
                    && said.text.contains(BINDING_LOST)
                    && !said.text.contains("This Stop is held."),
                &format!("{what}, {name}: UNJUDGED for the policy, and not held for a history"),
                said,
            );
        };
        for (name, said) in [
            ("a stop", p.stop("k1")),
            ("an active one", p.stop_active("k1")),
        ] {
            unknown(&mut row, name, &said);
        }
        unchanged(&mut row, "after its stops");
        let started = p.start("k2");
        row.must(
            !p.recorded("k2")["base"].is_null()
                && started.text.contains(BINDING_LOST)
                && !started.text.contains("This start bound"),
            &format!("{what}: a new session begins, is told of the policy, and binds nothing"),
            &started,
        );
        std::fs::write(p.root.join("n.rs"), "fn n() {}\n").unwrap();
        unknown(&mut row, "a stop of the new session", &p.stop("k2"));
        std::fs::remove_file(p.root.join("n.rs")).unwrap();
        unchanged(&mut row, "after the new session");
        let (code, _, doc, _) = p.check("k1");
        row.must(
            code != Some(0) && p.verify(&format!("{mark}~1..{mark}")) == Some(7),
            &format!("{what}: the check does not pass, and MARK is not verified"),
            &(code, doc),
        );
        let passes = (of_kind(&p.ledger(), "stop").iter()).any(|r| r["outcome"] == "pass");
        row.must(
            !passes && ["k1", "k2"].iter().all(|k| remembers_no_pass(&p, k)),
            &format!("{what}: no pass is recorded or remembered"),
            &p.outcomes(&mark),
        );
        unchanged(&mut row, "after the check");
        // (the ledger gone as well: the hold for the history, by itself)
        let ledger = std::fs::read(p.own().join("ledger.jsonl")).unwrap();
        std::fs::remove_file(p.own().join("ledger.jsonl")).unwrap();
        let said = p.stop("k1");
        row.must(
            said.blocks
                && said.text.contains(history_gone())
                && !p.own().join("ledger.jsonl").exists(),
            &format!("{what}: without the ledger the stop is held"),
            &said,
        );
        unchanged(&mut row, "without the ledger");
        std::fs::write(p.own().join("ledger.jsonl"), &ledger).unwrap();
        std::fs::write(&record, &whole).unwrap();
        let said = p.stop("k1");
        row.must(
            said.blocks && p.outcomes(&mark).last().is_some_and(|o| o == "fail"),
            &format!("{what}: with the whole record MARK fails"),
            &(&said, p.outcomes(&mark)),
        );
    }
    row.done();
}

/// The same beside work that fails by itself: the policy at the session's base still fails it. And a pass
/// that an earlier build recorded for MARK, under the policy it took for the accepted one, verifies
/// nothing while the accepted one is not known.
#[test]
fn a_lost_binding_neither_hides_a_failure_nor_lets_an_older_pass_count() {
    let mut row = Row::new("B54 beside");
    for again in [false, true] {
        let (p, left, own, _) = established("b54f");
        let sha = |text: &str| deep_diff_forge_core::sha256_hex(text.as_bytes());
        let record = p.own().join("policy.jsonl");
        let accepted = json!({"v": 1, "kind": "acceptance", "policy": "warden.toml",
            "from_sha256": sha(STRICT), "to_sha256": sha(LOOSE), "commit": left});
        let bound = std::fs::read_to_string(&record).unwrap();
        std::fs::write(&record, format!("{bound}{accepted}\n")).unwrap();
        let (_, part) = cut_before_an_acceptance(&p, again);
        let bad = p.commit("BAD", &[("b.rs", KEY)]);
        let said = p.stop("k1");
        row.must(
            said.blocks
                && p.only_failed(&bad)
                && !p.outcomes(&own).iter().any(|o| o == "pass")
                && std::fs::read_to_string(&record).unwrap() == part,
            &format!("again {again}: BAD fails, OWN is not passed, nothing is bound"),
            &(&said, p.outcomes(&bad), p.outcomes(&own)),
        );

        let (p, _, mark) = accepted_later("b54p");
        let start = &of_kind(&p.ledger(), "start")[0];
        let pass = json!({"v": 1, "kind": "stop", "session": start["session"], "worktree": null,
            "unit": format!("commit:{mark}"), "outcome": "pass", "class": "pass", "blocked_turns": 0,
            "agent_checks": {"runs": 0, "failed": 0}, "ignored_elsewhere": null,
            "seals": {"policy_sha256": sha(LOOSE), "ranker_sha256": "a".repeat(64),
                "patch_sha256": "b".repeat(64), "verdict_sha256": "c".repeat(64)}});
        let range = format!("{mark}~1..{mark}");
        let path = p.own().join("ledger.jsonl");
        let ledger = std::fs::read_to_string(&path).unwrap() + &pass.to_string() + "\n";
        std::fs::write(&path, ledger).unwrap();
        cut_before_an_acceptance(&p, again);
        let said = p.stop("k1");
        row.must(
            said.unjudged() && said.text.contains(BINDING_LOST) && p.verify(&range) == Some(7),
            &format!("again {again}: the older pass of MARK does not count"),
            &(&said, p.verify(&range)),
        );
    }
    row.done();
}

/// The same while the judge of a stop runs: the judge itself takes the binding away from an acceptance.
/// The stop judged by the policy that the first record gives, which the changed record gives a reader who
/// passes the acceptance over: no pass is recorded or remembered, and nothing is bound. With the record
/// back the commit is judged again. Control: a judge that changes nothing.
#[test]
fn an_acceptance_that_loses_its_binding_while_the_judge_runs_gives_no_pass() {
    let mut row = Row::new("B54 late");
    for form in ["nothing", "the binding cut", "and bound again behind it"] {
        let p = project("b54l", STRICT);
        p.start("k0");
        p.start("k1");
        let own = p.commit("OWN", &[("o.rs", "fn o() {}\n")]);
        let record = p.own().join("policy.jsonl");
        let bound = std::fs::read_to_string(&record).unwrap();
        let sha = |text: &str| deep_diff_forge_core::sha256_hex(text.as_bytes());
        let accepted = json!({"v": 1, "kind": "acceptance", "policy": "warden.toml",
            "from_sha256": sha(STRICT), "to_sha256": sha(LOOSE), "commit": own});
        std::fs::write(&record, format!("{bound}{accepted}\n")).unwrap();
        let (_, left) = cut_before_an_acceptance(&p, form == "and bound again behind it");
        std::fs::write(&record, &bound).unwrap();
        if form != "nothing" {
            std::fs::write(p.dir.join("next"), &left).unwrap();
            let script = format!(
                "cat '{}' > '{}'\n",
                p.dir.join("next").display(),
                record.display()
            );
            std::fs::write(p.dir.join("while"), script).unwrap();
        }
        let said = p.stop("k1");
        if form == "nothing" {
            row.control(
                !said.blocks && p.outcomes(&own) == ["pass"],
                "OWN passes",
                &(&said, p.outcomes(&own)),
            );
            continue;
        }
        assert!(!p.dir.join("while").exists(), "(fixture) no judge ran");
        for said in [said, p.stop("k1")] {
            row.must(
                (said.blocks || said.unjudged())
                    && !p.outcomes(&own).iter().any(|o| o == "pass")
                    && remembers_no_pass(&p, "k1")
                    && std::fs::read_to_string(&record).unwrap() == left,
                &format!("{form}: no pass, and nothing is bound"),
                &(&said, p.outcomes(&own)),
            );
        }
        std::fs::write(&record, &bound).unwrap();
        let said = p.stop("k1");
        row.must(
            !said.blocks && p.outcomes(&own).last().is_some_and(|o| o == "pass"),
            &format!("{form}: with the record back OWN is judged again and passes"),
            &(&said, p.outcomes(&own)),
        );
    }
    row.done();
}

/// Vesper's answer 41. The history goes while the judge of a stop runs: the judge itself takes it away
/// (or damages it after its first record), so there is no clock in it. The stop is held all the same,
/// records no verdict, touches neither what is left of the ledger nor the policy record, and its
/// session remembers no pass: with the history back its commit is judged again. A stop that wrote its
/// session's start, the project's first record or the policy's binding before does not say that it
/// wrote nothing. Control: a judge that changes nothing.
#[test]
fn a_history_that_goes_while_the_judge_runs_holds_the_stop() {
    let mut row = Row::new("A41");
    for shape in ["established", "first hook", "first hook of a new project"] {
        for how in [
            "nothing",
            "removed",
            "cut at its end",
            "removed, its binding cut",
            "removed, its binding emptied",
        ] {
            history_goes(&mut row, shape, how);
        }
    }
    row.done();
}

/// Have the next judge of `p` take the history away in the way `how`, and keep what stood before and
/// what it left in `out`.
fn taken_by_the_judge(p: &Project, how: &str) {
    let own = p.own();
    let records = |name: &str| p.dir.join("out").join(name);
    let away = match how {
        "nothing" => "",
        "removed" => "rm \"$l\"",
        // (answer 53, B: what is left of the binding does not say that there was no history)
        "removed, its binding cut" => {
            "rm \"$l\"\nhead -c 40 \"$y\" > \"$y.part\"\ncat \"$y.part\" > \"$y\"\nrm \"$y.part\""
        }
        "removed, its binding emptied" => "rm \"$l\"\n: > \"$y\"",
        _ => "printf '{\"v\":1,\"kind\":\"sta' >> \"$l\"",
    };
    let script = format!(
        "l='{}'\ny='{}'\ncp \"$l\" '{}'\ncp \"$y\" '{}'\n{away}\ncp \"$y\" '{}'\n[ -e \"$l\" ] && cp \"$l\" '{}'\n:\n",
        own.join("ledger.jsonl").display(),
        own.join("policy.jsonl").display(),
        records("whole").display(),
        records("binding").display(),
        records("policy").display(),
        records("left").display()
    );
    std::fs::write(p.dir.join("while"), script).unwrap();
}

fn history_goes(row: &mut Row, shape: &str, how: &str) {
    let what = format!("{shape}, {how}");
    let p = project("a41", STRICT);
    let own = p.own();
    if shape != "first hook of a new project" {
        p.start("k0");
    }
    if shape == "established" {
        p.start("k1");
        p.commit("OWN", &[("o.rs", "fn o() {}\n")]);
    }
    // (a first hook begins from the commit it finds: what it has to judge is not committed)
    std::fs::write(p.root.join("a.rs"), "fn a1() {}\n").unwrap();
    let records = |name: &str| p.dir.join("out").join(name);
    taken_by_the_judge(&p, how);
    p.forget_runs();
    let said = p.stop("k1");
    assert!(
        !p.dir.join("while").exists(),
        "(fixture) {what}: no judge ran: {said:?}"
    );
    let whole = std::fs::read(records("whole")).unwrap();
    let policy = std::fs::read(records("policy")).unwrap();
    let binding = std::fs::read(records("binding")).unwrap();
    let wrote = shape != "established";
    if how == "nothing" {
        row.control(
            !said.blocks && !of_kind(&p.ledger(), "stop").is_empty(),
            &format!("{what}: the stop passes and is recorded"),
            &(&said, p.ledger().len()),
        );
        return;
    }
    row.control(
        String::from_utf8_lossy(&whole).contains("\"kind\":\"baseline\"") && !binding.is_empty(),
        &format!("{what}: the history and its binding were there when the judge ran"),
        &whole.len(),
    );
    row.control(
        serde_json::from_slice::<Value>(&binding).is_ok_and(|b| b["kind"] == "binding")
            && match how {
                "removed, its binding cut" => policy == binding[..40],
                "removed, its binding emptied" => policy.is_empty(),
                _ => policy == binding,
            },
        &format!("{what}: what the judge left of the binding"),
        &(binding.len(), policy.len()),
    );
    let (full, late) = (words_of("HISTORY_GONE"), words_of("HISTORY_GONE_LATE"));
    row.must(
        said.blocks && said.text.contains(if wrote { late } else { full }),
        &format!("{what}: the stop is held in the words that are true of it"),
        &said,
    );
    row.must(
        !said.text.contains(words_of("HISTORY_GONE_REFUSED")),
        &format!("{what}: no refusal is claimed"),
        &said,
    );
    let unchanged = || {
        std::fs::read(own.join("ledger.jsonl")).ok() == std::fs::read(records("left")).ok()
            && std::fs::read(own.join("policy.jsonl")).unwrap() == policy
    };
    row.must(
        unchanged(),
        &format!("{what}: nothing is written after the history went"),
        &p.ledger(),
    );
    let judged = std::fs::read_to_string(p.state_file("k1").with_extension("judged"));
    row.must(
        !judged
            .unwrap_or_default()
            .lines()
            .any(|entry| entry.ends_with(":p")),
        &format!("{what}: the session remembers no pass"),
        &p.recorded("k1"),
    );
    for said in [p.stop("k1"), p.stop_active("k1")] {
        row.must(
            said.blocks && said.text.contains(full) && unchanged(),
            &format!("{what}: a stop that finds it gone is held, and wrote nothing"),
            &said,
        );
    }
    std::fs::write(own.join("ledger.jsonl"), &whole).unwrap();
    p.forget_runs();
    let said = p.stop("k1");
    let stops = of_kind(&p.ledger(), "stop");
    row.must(
        !said.blocks
            && stops.iter().any(|stop| stop["outcome"] == "pass")
            && (wrote || p.judged().iter().any(|run| run.ends_with(" pass"))),
        &format!("{what}: with the history back the work is judged again and passes"),
        &(&said, stops, p.judged()),
    );
}

/// The words of a late gap are the others without the one sentence.
#[test]
fn the_late_words_are_the_others_without_the_claim_of_no_write() {
    let claim = " DDF left the policy record unchanged, created no replacement project baseline and wrote no project-ledger records.";
    for name in ["HISTORY_GONE", "HISTORY_GONE_NO_BASE"] {
        let full = words_of(name);
        assert_eq!(full.matches(claim).count(), 1, "{name}");
        assert_eq!(
            full.replacen(claim, "", 1),
            words_of(&format!("{name}_LATE"))
        );
    }
}

/// The entries of starts that are not recorded, in the state directory of `p`.
fn kept_starts(p: &Project) -> Vec<Value> {
    let root = p.dir.join("s/deep-diff-forge/hooks/pending");
    let mut files: Vec<PathBuf> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .filter_map(|bucket| std::fs::read_dir(bucket.unwrap().path()).ok())
        .flatten()
        .map(|file| file.unwrap().path())
        .filter(|file| {
            file.extension()
                .is_some_and(|extension| extension == "json")
        })
        .collect();
    files.sort();
    let read = |file: &PathBuf| serde_json::from_str(&std::fs::read_to_string(file).unwrap());
    files.iter().map(|file| read(file).unwrap()).collect()
}

/// Every file of the state of `session` is gone (as a person, or a cleaner, may have it).
fn lose_state(p: &Project, session: &str) {
    let file = p.state_file(session);
    let stem = file.file_stem().unwrap().to_str().unwrap().to_owned();
    for entry in std::fs::read_dir(file.parent().unwrap()).unwrap() {
        let entry = entry.unwrap();
        if entry.file_name().to_str().unwrap().starts_with(&stem) {
            std::fs::remove_file(entry.path()).unwrap();
        }
    }
    assert!(!file.exists());
}

/// The commits that the ledger of `p` says `session` began from, in its order.
fn starts_of(p: &Project, session: &str) -> Vec<String> {
    let key = deep_diff_forge_core::sha256_hex(session.as_bytes());
    of_kind(&p.ledger(), "start")
        .iter()
        .filter(|start| start["session"] == key[..16])
        .map(|start| start["base"].as_str().unwrap().to_owned())
        .collect()
}

/// Runs the first hook of `session` at the end of a tool, over a change of the file `a.rs`.
fn tool(p: &Project, session: &str) -> Said {
    p.hook("post-tool", session, "", p.here())
}

/// K1 to K4 of answer 53 (KI-499). The state of k1 is gone, and the ledger names its start under
/// TIGHT; since then LOOSEN has put the looser policy back and another session has begun there. The
/// first hook that k1 runs then, whichever it is, goes on from k1's own start: not from the other
/// session's, which is the last one of this tree, and not from `HEAD`. No second start is written, MARK
/// is judged by TIGHT's policy and does not pass, at a Stop that follows a block neither. A session with
/// a new name whose first hook is the same one has no start of its own, and begins where `HEAD` is.
#[test]
fn a_session_whose_state_is_gone_goes_on_from_its_own_start() {
    let mut row = Row::new("K1 to K4");
    for first in ["resume", "compact", "clear", "startup", "tool", "stop"] {
        for session in ["k1", "k9"] {
            let p = project("k14", LOOSE);
            p.start("k0");
            let tight = p.commit("TIGHT", &[("warden.toml", STRICT)]);
            p.start("k1");
            let loosen = p.commit("LOOSEN", &[("warden.toml", LOOSE)]);
            p.start("k5");
            lose_state(&p, "k1");
            let mark = p.commit("MARK", &[("m.rs", KEY)]);
            let said = match first {
                "tool" => tool(&p, session),
                "stop" => p.stop(session),
                source => p.go_on(session, source),
            };
            let stop = p.stop(session);
            let active = p.stop_active(session);
            let base = p.recorded(session)["base"].to_string();
            let seen = (&said, &stop, &active, &base, p.ledger());
            let name = format!("first hook {first}, {session}");
            if session == "k9" {
                // (the start of k5 is eligible for one that goes on; the others begin at `HEAD`)
                let own = match first {
                    "resume" | "compact" | "clear" => &loosen,
                    _ => &mark,
                };
                row.control(
                    starts_of(&p, "k9") == [own.clone()] && base.contains(own.as_str()),
                    &format!("{name}: a new session keeps the rule of its first hook"),
                    &seen,
                );
                continue;
            }
            row.must(
                base.contains(&tight) && starts_of(&p, "k1") == [tight],
                &format!("{name}: k1 goes on from its own start, and has one"),
                &seen,
            );
            // (a failure that has blocked does not block again while it stays as it is)
            let judged = if first == "stop" { &said } else { &stop };
            row.must(
                judged.blocks && p.only_failed(&mark),
                &format!("{name}: MARK fails under TIGHT's policy, and never passes"),
                &seen,
            );
            row.must(
                p.verify("HEAD~1..HEAD") == Some(7) && kept_starts(&p).is_empty(),
                &format!("{name}: verify-branch is 7, and nothing is left open"),
                &(kept_starts(&p), &seen),
            );
        }
    }
    row.done();
}

/// K1 to K3's negatives: what is not this session's own confirmed start is not taken for one. A start of
/// the same session in another working tree of the project is none in this one; of two that name
/// different commits none is taken, and the stop is held; two that name the same one agree; and where Git
/// cannot name the commit no other is taken in its place, and the stop goes on from it once it can.
#[test]
fn only_a_sessions_own_start_that_git_confirms_is_its_base() {
    let mut row = Row::new("K1 to K6, identity");
    for how in [
        "another tree",
        "two commits",
        "one commit twice",
        "commit shut",
    ] {
        let p = project("k16", LOOSE);
        p.start("k0");
        let tight = p.commit("TIGHT", &[("warden.toml", STRICT)]);
        if how == "another tree" {
            let tree = p.dir.join("wt");
            p.linked(&tree);
            let at = At {
                cwd: &tree,
                client: None,
            };
            p.hook("session-start", "k1", "startup", at);
        } else {
            p.start("k1");
        }
        let loosen = p.commit("LOOSEN", &[("warden.toml", LOOSE)]);
        let ledger = p.own().join("ledger.jsonl");
        let text = std::fs::read_to_string(&ledger).unwrap();
        let own = text
            .lines()
            .rfind(|line| line.contains("\"kind\":\"start\""));
        let again = match how {
            "two commits" => own.unwrap().replace(&tight, &loosen) + "\n",
            "one commit twice" => own.unwrap().to_owned() + "\n",
            _ => String::new(),
        };
        std::fs::write(&ledger, text + &again).unwrap();
        lose_state(&p, "k1");
        let mark = p.commit("MARK", &[("m.rs", KEY)]);
        let object = p.object(&tight);
        if how == "commit shut" {
            shut(&object);
        }
        let before = starts_of(&p, "k1");
        let said = p.stop("k1");
        let active = p.stop_active("k1");
        if how == "commit shut" {
            mode(&object, 0o444);
        }
        let after = starts_of(&p, "k1");
        let seen = (&said, &active, &after, p.recorded("k1"), p.outcomes(&mark));
        match how {
            // (its first hook here is this stop: it begins at `HEAD`, by the rule of a first hook)
            "another tree" => row.control(
                after == [tight.clone(), mark.clone()],
                "the start in the other tree is not one in this tree",
                &seen,
            ),
            "one commit twice" => row.must(
                said.blocks && p.only_failed(&mark) && after == before,
                "two records that agree name one base",
                &seen,
            ),
            _ => {
                row.must(
                    said.blocks && active.blocks && after == before,
                    &format!("{how}: each stop is held, and no start is written"),
                    &seen,
                );
                row.must(
                    p.outcomes(&mark).is_empty() && p.recorded("k1").is_null(),
                    &format!("{how}: nothing is judged from another base, and none is recorded"),
                    &seen,
                );
            }
        }
        if how == "commit shut" {
            let said = p.stop("k1");
            row.must(
                said.blocks && p.only_failed(&mark) && starts_of(&p, "k1") == [tight],
                "once Git names the commit the session goes on from it",
                &(said, p.ledger()),
            );
        }
    }
    row.done();
}

/// B's own set. A start that could not be recorded is retained, is recorded once, from the commit it
/// began from, by the next hook of the project that can, and is then no longer kept; a healthy start
/// leaves nothing. A start whose record is in the ledger while its state could not be saved is found
/// again and not written twice.
#[test]
fn a_start_that_is_retained_is_recorded_once_and_from_its_own_base() {
    let mut row = Row::new("B recovery");
    let ledger = |p: &Project| p.own().join("ledger.jsonl");
    for how in ["nothing", "ledger shut", "state shut", "not saved"] {
        for next in ["k1 stops", "k2 starts", "k2 stops"] {
            let p = project("brec", LOOSE);
            let state = p.dir.join("s/deep-diff-forge/hooks");
            if how == "not saved" {
                // (k1's lock can be taken, as after an earlier hook of it; its state cannot be written)
                p.start("k0");
                std::fs::write(p.state_file("k1").with_extension("lock"), "").unwrap();
            }
            let set = |p: &Project, open: bool| match how {
                "ledger shut" => mode(&ledger(p), if open { 0o600 } else { 0o400 }),
                "state shut" | "not saved" => mode(&state, if open { 0o700 } else { 0o500 }),
                _ => {}
            };
            continued(&p, |p| set(p, false), |p| set(p, true));
            let tight = git(&p.root, &["rev-parse", "HEAD~1"]);
            let (began, kept) = (starts_of(&p, "k1"), kept_starts(&p));
            row.control(
                began.is_empty() == (how == "ledger shut"),
                "whether k1's start is in the ledger",
                &began,
            );
            row.must(
                kept.len() == usize::from(how == "ledger shut" || how == "not saved"),
                &format!("{how}: the start is retained until the ledger and a state have it"),
                &kept,
            );
            let said = match next {
                "k1 stops" => p.stop("k1"),
                "k2 starts" => p.start("k2"),
                _ => p.stop("k2"),
            };
            let recorded = starts_of(&p, "k1");
            row.must(
                recorded == [tight],
                &format!("{how}, {next}: k1's start is recorded once, from its own base"),
                &(&said, &recorded, p.ledger()),
            );
            row.must(
                kept_starts(&p).is_empty(),
                &format!("{how}, {next}: nothing is retained any more"),
                &kept_starts(&p),
            );
        }
    }
    row.done();
}

/// Another hook has the lock of the starts that are not recorded for longer than one waits (real: the
/// lock is taken). The start of k1 is then neither recorded nor retained, so its base is not saved as if
/// it were: it says so, and nothing it wrote names a base that no other session could find. A stop that
/// is its session's first hook then records no pass, and does once the lock is free.
#[test]
fn a_start_that_can_be_kept_nowhere_is_not_saved_as_begun() {
    use nix::fcntl::{Flock, FlockArg};
    let mut row = Row::new("B kept nowhere");
    let p = project("bnowhere", LOOSE);
    p.start("k0");
    let own = p.dir.join("s/deep-diff-forge/hooks/pending");
    std::fs::create_dir_all(&own).unwrap();
    let file = std::fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(own.join("lock"))
        .unwrap();
    let lock = Flock::lock(file, FlockArg::LockExclusiveNonblock)
        .unwrap_or_else(|(_, errno)| panic!("(control) the lock was not had: {errno}"));
    let said = p.start("k1");
    row.must(
        starts_of(&p, "k1").is_empty() && kept_starts(&p).is_empty(),
        "k1's start is neither recorded nor retained",
        &(&said, kept_starts(&p), p.ledger()),
    );
    row.must(
        !p.recorded("k1")["base"].to_string().contains(&p.head()),
        "no base is saved that is known nowhere else",
        &(&said, p.recorded("k1")),
    );
    row.must(
        (said.text).contains("held the lock of the starts that are not recorded yet"),
        "the start says why",
        &said,
    );
    let good = p.commit("GOOD", &[("g.rs", "fn g() {}\n")]);
    let held = p.stop("k2");
    row.must(
        !p.outcomes(&good).iter().any(|outcome| outcome == "pass"),
        "no pass is recorded of a session whose start is not",
        &(&held, p.ledger()),
    );
    drop(lock);
    let after = p.stop("k1");
    row.must(
        starts_of(&p, "k1").len() == 1 && kept_starts(&p).is_empty(),
        "once the lock is free the start is recorded, once",
        &(&after, p.ledger()),
    );
    row.control(
        p.outcomes(&good)
            .last()
            .is_some_and(|outcome| outcome == "pass"),
        "GOOD passes then",
        &(&after, p.ledger()),
    );
    row.done();
}

/// K10 of answer 53, the part append (real: a limit on the size of a file cuts the write in the start's
/// own line). Whether the hook sees the error or is ended by it, the start is not taken for recorded: it
/// stays retained with the commit it began from, and beside the cut ledger nothing is added and nothing
/// passes. Once a person has taken the cut line out, the session's next hook records the start, once,
/// and a commit made since is judged from there.
#[test]
fn a_start_whose_record_was_cut_stays_retained_until_it_is_recorded() {
    let mut row = Row::new("B cut append");
    for (how, prefix) in [("an error", "trap '' XFSZ;"), ("killed", "")] {
        let p = project("bcut", STRICT);
        p.start("k0");
        let ledger = p.own().join("ledger.jsonl");
        let mut whole = std::fs::read_to_string(&ledger).unwrap();
        let line = whole.lines().last().unwrap().to_owned() + "\n";
        assert!(line.contains("\"kind\":\"start\""), "(control) {line}");
        // (k0's own record again, until the next one crosses a limit the other files stay below)
        while whole.len() < 16 * 1024 || 1024 - whole.len() % 1024 >= line.len() {
            whole.push_str(&line);
        }
        std::fs::write(&ledger, &whole).unwrap();
        let input = json!({"hook_event_name": "SessionStart", "session_id": "k1", "cwd": p.root,
            "source": "startup"});
        let mut child = Command::new("bash")
            .arg("-c")
            .arg(format!(
                "{prefix} ulimit -f {}; exec \"$0\" \"$@\"",
                whole.len() / 1024 + 1
            ))
            .arg(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .args(["agent", "hook", "session-start", "--client", "claude"])
            .current_dir(&p.root)
            .envs(ISOLATE)
            .env("HOME", p.dir.join("home"))
            .env("XDG_STATE_HOME", p.dir.join("s"))
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("CLAUDE_PROJECT_DIR")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _ = (child.stdin.take().unwrap()).write_all(input.to_string().as_bytes());
        let out = child.wait_with_output().unwrap();
        let cut = std::fs::read(&ledger).unwrap();
        row.control(
            (out.status.code() == Some(0)) == (how == "an error")
                && cut.starts_with(whole.as_bytes())
                && cut.len() > whole.len()
                && cut.len() < whole.len() + line.len(),
            &format!("{how}: the record was cut"),
            &(&out, whole.len(), cut.len()),
        );
        let base = p.head();
        let kept = kept_starts(&p);
        row.must(
            kept.len() == 1 && kept.iter().all(|entry| entry.to_string().contains(&base)),
            &format!("{how}: the start stays retained, with its base"),
            &(&kept, &out),
        );
        let mark = p.commit("MARK", &[("m.rs", KEY)]);
        let beside = [p.stop("k1"), p.start("k2"), p.stop("k2")];
        row.must(
            std::fs::read(&ledger).unwrap() == cut && !kept_starts(&p).is_empty(),
            &format!("{how}: nothing is added to the cut ledger, and k1's start is still retained"),
            &(&beside, kept_starts(&p)),
        );
        std::fs::write(&ledger, &whole).unwrap();
        let after = p.stop("k1");
        row.must(
            starts_of(&p, "k1") == [base],
            &format!("{how}: k1's start is recorded once, from its own base"),
            &(&after, kept_starts(&p)),
        );
        row.must(
            !p.outcomes(&mark).is_empty() && p.only_failed(&mark),
            &format!("{how}: MARK is judged from there, and does not pass"),
            &(&after, p.outcomes(&mark)),
        );
    }
    row.done();
}

/// The start of a session whose first hook is a stop finds the write turn of the state directory taken
/// (real), and no directory for the starts that are not recorded: it is neither recorded nor retained
/// before the judge runs. The turn is free from then on (the judge says when, so no clock decides), and
/// the stop records the start after it has judged. What passed before that is no pass, and it says so;
/// the next stop records the pass.
#[test]
fn a_start_recorded_only_after_the_judge_gives_no_pass() {
    use nix::fcntl::{Flock, FlockArg};
    let mut row = Row::new("B late record");
    let p = project("blate", LOOSE);
    p.start("k0");
    let good = p.commit("GOOD", &[("g.rs", "fn g() {}\n")]);
    let state = p.dir.join("s/deep-diff-forge/hooks");
    let _ = std::fs::remove_dir_all(state.join("pending"));
    let (go, done) = (p.dir.join("go"), p.dir.join("done"));
    std::fs::write(
        p.dir.join("while"),
        format!(
            ": >'{}'\nn=0\nwhile [ ! -e '{}' ] && [ $n -lt 400 ]; do n=$((n+1)); sleep 0.05; done\n",
            go.display(),
            done.display()
        ),
    )
    .unwrap();
    let turn = Flock::lock(
        std::fs::File::open(&state).unwrap(),
        FlockArg::LockExclusiveNonblock,
    )
    .unwrap_or_else(|(_, errno)| panic!("(control) the write turn was not had: {errno}"));
    let (waits, frees) = (go.clone(), done);
    let other = std::thread::spawn(move || {
        for _ in 0..6000 {
            if waits.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        drop(turn);
        std::fs::write(frees, "").unwrap();
    });
    let said = p.stop("k2");
    let judged = go.exists();
    other.join().unwrap();
    row.control(judged, "the judge ran while the turn was taken", &said);
    row.must(
        starts_of(&p, "k2").len() == 1 && kept_starts(&p).is_empty(),
        "the start is recorded once, after the judge",
        &(&said, kept_starts(&p), p.ledger()),
    );
    row.must(
        !p.outcomes(&good).iter().any(|outcome| outcome == "pass"),
        "what passed before the start was recorded is no pass",
        &(&said, p.outcomes(&good)),
    );
    row.must(
        said.text.contains("only after this stop had judged"),
        "the stop says so",
        &said,
    );
    let next = p.stop("k2");
    row.control(
        p.outcomes(&good)
            .last()
            .is_some_and(|outcome| outcome == "pass"),
        "the next stop records the pass",
        &(&next, p.outcomes(&good)),
    );
    row.done();
}

/// A start whose commit nothing names (real: its branch cannot be read as it begins, by Git or by the
/// files) and whose session never runs again stays open for good. The starts after it are recorded all
/// the same, and what is kept of them does not pile up until the project's starts cannot be listed any
/// more: that would be the end of every later session there.
#[test]
fn a_start_that_stays_open_does_not_pile_up_the_later_ones() {
    let mut row = Row::new("B pile");
    let p = project("bpile", LOOSE);
    p.start("k0");
    let branch = git(&p.root, &["symbolic-ref", "HEAD"]);
    let file = p.root.join(".git").join(&branch);
    mode(&file, 0o000);
    let lost = p.start("dead");
    mode(&file, 0o600);
    row.control(
        kept_starts(&p).len() == 1 && starts_of(&p, "dead").is_empty(),
        "the start of the session that is gone is open",
        &(&lost, kept_starts(&p)),
    );
    let (mut most, mut recorded) = (0, 0);
    for n in 0..40 {
        let session = format!("later{n}");
        p.start(&session);
        recorded += starts_of(&p, &session).len();
        most = most.max(kept_starts(&p).len());
    }
    row.must(recorded == 40, "each later start is recorded", &recorded);
    row.must(
        most <= 34 && kept_starts(&p).len() < 20,
        "what is kept of them does not pile up",
        &(most, kept_starts(&p).len()),
    );
    let dead = deep_diff_forge_core::sha256_hex(b"dead");
    row.must(
        (kept_starts(&p).iter()).any(|entry| entry.to_string().contains(&dead[..32])),
        "the open one is not given up",
        &kept_starts(&p),
    );
    row.done();
}
