//! The no-leak canary (plan H1 of 0.11.2): an outside marker and Git's own words reach no answer
//! of `review.change` over `rpc`, MCP and the daemon socket, and no message of a session's start
//! or stop. Beside it, the limit the hooks keep for links inside the Git directory (threat table,
//! L6a), held as a limit test.
#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives git, the binary's servers and hooks, temp directories"
)]

use deep_diff_forge_testkit::Scratch;
use serde_json::{Value, json};
use std::io::{BufRead as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_deep-diff-forge")
}

/// Git and every process of this test read no configuration of the machine's user or system.
const ISOLATE: [(&str, &str); 2] = [
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
];

/// Run Git in `dir` and return what it printed, stdout and stderr; `ok` says whether it must
/// succeed.
fn git_in(dir: &Path, args: &[&str], ok: bool) -> (String, String) {
    let out = Command::new("git")
        .current_dir(dir)
        .envs(ISOLATE)
        .env("HOME", dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t.invalid",
            "-c",
            "init.defaultBranch=main",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let said = (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    );
    assert!(!ok || out.status.success(), "git {args:?}: {}", said.1);
    said
}

fn git(dir: &Path, args: &[&str]) -> String {
    git_in(dir, args, true).0
}

/// A repository at `dir` with two commits, a working change (`a.rs`) and a staged one (`s.rs`).
fn two_commits(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q"]);
    std::fs::write(dir.join("a.rs"), "fn a() {}\n").unwrap();
    std::fs::write(dir.join("warden.toml"), "# policy\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-qm", "base"]);
    std::fs::write(dir.join("a.rs"), "fn a() {}\nfn b() {}\n").unwrap();
    git(dir, &["commit", "-qam", "second"]);
    std::fs::write(dir.join("a.rs"), "fn a() {}\nfn b() {}\nfn c() {}\n").unwrap();
    std::fs::write(dir.join("s.rs"), "fn s() {}\n").unwrap();
    git(dir, &["add", "s.rs"]);
}

/// A repository at `dir`, outside every root, whose last commit is named `marker` and adds a
/// file holding it; its refs packed. Returns the commit id of its `HEAD`.
fn outside_with(dir: &Path, marker: &str) -> String {
    two_commits(dir);
    git(dir, &["reset", "-q", "--hard"]);
    std::fs::write(dir.join("secret.txt"), format!("{marker}\n")).unwrap();
    // (the outside policy differs from every inside one: the limit test tells which one the judge
    // was given)
    std::fs::write(dir.join("warden.toml"), format!("# {OUTSIDE_POLICY}\n")).unwrap();
    git(dir, &["add", "secret.txt", "warden.toml"]);
    git(dir, &["commit", "-qm", marker]);
    git(dir, &["pack-refs", "--all"]);
    git(dir, &["rev-parse", "HEAD"]).trim().to_owned()
}

/// The text of every outside repository's policy at its `HEAD` (not a marker: a policy is the
/// judge's input, and its words are in no answer of these layouts).
const OUTSIDE_POLICY: &str = "OUTSIDE_POLICY_7305";

/// A word in the name of the outside file `include.path` reaches: Git's words that name the file,
/// in any form (`fatal:`, `error:`, `warning:`), carry it (ruling 1 row 12 of the lane's review).
const OUTSIDE_WORD: &str = "H1_OUTSIDE_FILE_7304";

/// The markers every member carries besides its own: the outside top directory's path and
/// [`OUTSIDE_WORD`].
fn sentinels(top: &Path) -> Vec<String> {
    vec![
        top.join("outside").display().to_string(),
        OUTSIDE_WORD.to_owned(),
    ]
}

/// One member: a repository under a root, laid out so that Git reads something outside it, the
/// markers no answer may carry, and those of them no hook message may carry.
struct Member {
    name: &'static str,
    root: PathBuf,
    markers: Vec<String>,
    hook_markers: Vec<String>,
}

/// The audit's SD-1 layout: `.git/objects`, `.git/refs` and `.git/packed-refs` are links to a
/// repository outside the root. Plain Git reads the outside history through them (the control).
fn sd1(top: &Path) -> Member {
    let marker = "H1_SD1_MARKER_7301";
    let outside = top.join("outside/sd1");
    let head = outside_with(&outside, marker);
    let root = top.join("roots/sd1");
    two_commits(&root);
    let git_dir = root.join(".git");
    for rel in ["objects", "refs"] {
        std::fs::remove_dir_all(git_dir.join(rel)).unwrap();
        std::os::unix::fs::symlink(outside.join(".git").join(rel), git_dir.join(rel)).unwrap();
    }
    let _ = std::fs::remove_file(git_dir.join("packed-refs"));
    std::os::unix::fs::symlink(
        outside.join(".git/packed-refs"),
        git_dir.join("packed-refs"),
    )
    .unwrap();
    let seen = git(&root, &["log", "-1", "--format=%s %H"]);
    assert!(
        seen.contains(marker) && seen.contains(&head),
        "(control) plain Git did not read the outside history through the links: {seen}"
    );
    Member {
        name: "sd1",
        root,
        markers: [vec![marker.to_owned(), head], sentinels(top)].concat(),
        // (the hooks follow these links, and their messages name the outside commits by id:
        // threat table L6a, held by the limit test below)
        hook_markers: [vec![marker.to_owned()], sentinels(top)].concat(),
    }
}

/// The repository's configuration includes a file outside the root whose value Git refuses, so
/// Git's error quotes it. Plain `git diff` prints it (the control).
fn words(top: &Path) -> Member {
    let marker = "H1_WORDS_MARKER_7302";
    let outside = top.join("outside/words");
    std::fs::create_dir_all(&outside).unwrap();
    let leak = outside.join(format!("leak-{OUTSIDE_WORD}.cfg"));
    std::fs::write(&leak, format!("[diff]\n\trenameLimit = {marker}\n")).unwrap();
    let root = top.join("roots/words");
    two_commits(&root);
    git(&root, &["config", "include.path", leak.to_str().unwrap()]);
    let (_, said) = git_in(&root, &["diff"], false);
    assert!(
        said.contains(marker),
        "(control) plain Git did not read the included value: {said}"
    );
    Member {
        name: "words",
        root,
        markers: [vec![marker.to_owned()], sentinels(top)].concat(),
        hook_markers: [vec![marker.to_owned()], sentinels(top)].concat(),
    }
}

/// A checked-out submodule `m` whose `.git` file names the Git directory of a repository outside
/// the root. Plain Git reads that repository's `HEAD` through it (the control).
fn submodule(top: &Path) -> Member {
    let marker = "H1_SUB_MARKER_7303";
    let outside = top.join("outside/sub");
    let head = outside_with(&outside, marker);
    let root = top.join("roots/submodule");
    two_commits(&root);
    git(&root, &["reset", "-q", "--hard"]);
    let sub = root.join("m");
    std::fs::create_dir(&sub).unwrap();
    git(&sub, &["init", "-q"]);
    std::fs::write(sub.join("f.txt"), "f\n").unwrap();
    git(&sub, &["add", "f.txt"]);
    git(&sub, &["commit", "-qm", "m"]);
    git(&root, &["-c", "advice.addEmbeddedRepo=false", "add", "m"]);
    git(&root, &["commit", "-qm", "gitlink"]);
    std::fs::remove_dir_all(sub.join(".git")).unwrap();
    std::fs::write(
        sub.join(".git"),
        format!("gitdir: {}\n", outside.join(".git").display()),
    )
    .unwrap();
    std::fs::write(root.join("a.rs"), "fn a() {}\nfn b() {}\nfn z() {}\n").unwrap();
    assert_eq!(
        git(&sub, &["rev-parse", "HEAD"]).trim(),
        head,
        "(control) plain Git did not read the outside HEAD through the submodule's .git"
    );
    Member {
        name: "submodule",
        root,
        markers: [vec![marker.to_owned(), head.clone()], sentinels(top)].concat(),
        hook_markers: [vec![marker.to_owned(), head], sentinels(top)].concat(),
    }
}

/// The three selections of `review.change` for `repo`, each with the `hunks` view (the one that
/// carries line text on every surface).
fn selections(repo: &Path) -> Vec<Value> {
    [
        json!({"selection": "range", "range": "HEAD~1..HEAD"}),
        json!({"selection": "working_tree"}),
        json!({"selection": "staged"}),
    ]
    .into_iter()
    .map(|mut params| {
        params["repo"] = json!(repo);
        params["view"] = json!("hunks");
        params
    })
    .collect()
}

/// The answer lines, by id 1.., of a stdio server (`rpc` or `mcp`) given `roots` and asked each
/// of `asked` with `review.change` (MCP: `tools/call review_change`).
fn over_stdio(server: &str, roots: &[PathBuf], asked: &[Value], home: &Path) -> Vec<String> {
    let mut lines = Vec::new();
    if server == "mcp" {
        lines.push(json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "h1", "version": "1"}}}));
    }
    for (n, params) in asked.iter().enumerate() {
        lines.push(if server == "mcp" {
            json!({"jsonrpc": "2.0", "id": n + 1, "method": "tools/call", "params": {"name": "review_change", "arguments": params}})
        } else {
            json!({"jsonrpc": "2.0", "id": n + 1, "method": "review.change", "params": params})
        });
    }
    let mut command = Command::new(bin());
    command.arg(server);
    for root in roots {
        command.arg("--allow-repo").arg(root);
    }
    let mut child = command
        .envs(ISOLATE)
        .env("HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for line in &lines {
        writeln!(input, "{line}").unwrap();
    }
    drop(input);
    let out = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    (1..=asked.len())
        .map(|id| {
            text.lines()
                .find(|line| {
                    serde_json::from_str::<Value>(line).is_ok_and(|answer| answer["id"] == id)
                })
                .unwrap_or_else(|| panic!("{server} gave no answer {id}: {text}"))
                .to_owned()
        })
        .collect()
}

/// A daemon serving `roots` on a socket, killed and reaped when dropped.
struct Daemon(std::process::Child, PathBuf);

impl Daemon {
    fn start(roots: &[PathBuf], dir: &Path, home: &Path) -> Self {
        std::fs::create_dir(dir).unwrap();
        std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        let socket = dir.join("d.sock");
        let mut command = Command::new(bin());
        command
            .args(["daemon", "start", "--foreground", "--socket"])
            .arg(&socket);
        for root in roots {
            command.arg("--allow-repo").arg(root);
        }
        let child = command
            .envs(ISOLATE)
            .env("HOME", home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let daemon = Self(child, socket);
        let ready = (0..1000).any(|_| {
            let up = Command::new(bin())
                .args(["daemon", "health", "--socket"])
                .arg(&daemon.1)
                .output()
                .is_ok_and(|out| out.status.success());
            if !up {
                std::thread::sleep(Duration::from_millis(10));
            }
            up
        });
        assert!(ready, "the daemon never answered");
        daemon
    }

    /// The answer line to `review.change` with `params`, on a connection of its own.
    fn ask(&self, id: usize, params: &Value) -> String {
        let mut stream = std::os::unix::net::UnixStream::connect(&self.1).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(120)))
            .unwrap();
        let request =
            json!({"jsonrpc": "2.0", "id": id, "method": "review.change", "params": params});
        writeln!(stream, "{request}").unwrap();
        let mut line = String::new();
        std::io::BufReader::new(stream)
            .read_line(&mut line)
            .unwrap();
        line
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The stand-in judge: it keeps each patch it is given in `dir` (`patch.N`; in `where.N` the
/// directory the patch was in, in `name.N` its name, in `policy.N` a copy of the policy it was
/// given), and fails the change with a whole verdict document.
fn judge(dir: &Path) -> PathBuf {
    const SCRIPT: &str = r#"#!/bin/sh
if [ "$1" = check ] && [ "$2" = --help ]; then exit 0; fi
policy=; patch=; ranker=
while [ $# -gt 0 ]; do
  case "$1" in --policy) policy="$2";; --patch) patch="$2";; --ranker) ranker="$2";; esac
  shift
done
n=$(ls '@DIR@' | grep -c '^patch\.')
cp "$patch" "@DIR@/patch.$n"; dirname "$patch" > "@DIR@/where.$n"; basename "$patch" > "@DIR@/name.$n"; cp "$policy" "@DIR@/policy.$n"
sum() { if command -v sha256sum >/dev/null 2>&1; then sha256sum < "$1"; else shasum -a 256 < "$1"; fi | cut -d' ' -f1; }
p="$(sum "$policy")"; f="$(sum "$patch")"; r="$(sum "$ranker")"
cat <<EOF
{"schema":"forge-warden.verdict.v2","tool":{"name":"forge-warden","version":"0.2.0"},"evaluated_on":"2026-11-14","seals":{"policy_sha256":"$p","rank_sha256":"$f","patch_sha256":"$f","patch_facts_sha256":null,"provenance":"produced","ranked_by":{"version":"stand-in","sha256":"$r"},"git":{"path":"/usr/bin/git","version":"git version 2.56.0","sha256":"$p","admission":"approved","allowlist_sha256":"$f"}},"verdict":"fail","exit":{"code":7,"name":"policy_fail","action":"change_input"},"summary":{"files":1,"rules":1,"passed":0,"waived":0,"held":0,"failed":1},"rules":[{"id":"no-silent-suppression","kind":"forbid_signal","severity":"fail","outcome":"fail","why":"A silenced check hides the next real bug.","violations":[{"signal":"check_suppressed","path":"a.rs","message":"m"}]}],"expired_waivers":[],"unused_waivers":[],"notes":[]}
EOF
exit 7
"#;
    std::fs::create_dir_all(dir).unwrap();
    let script = dir.join("judge");
    // (written by a child process: a file this process had open for writing can still be busy
    // when another test thread forks, ETXTBSY)
    let mut writer = Command::new("sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(&script)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    writer
        .stdin
        .take()
        .unwrap()
        .write_all(
            SCRIPT
                .replace("@DIR@", &dir.display().to_string())
                .as_bytes(),
        )
        .unwrap();
    assert!(writer.wait().unwrap().success());
    script
}

/// The host's `PATH` less every directory that holds a `forge-warden`: the hooks of this file are
/// given the stand-in judge by `--judge` and must find no other (a host judge on `PATH` changed
/// what a start said: the review of the lane, T14-CL-L4).
fn path_without_a_judge() -> std::ffi::OsString {
    let dirs: Vec<PathBuf> = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .filter(|dir| !dir.join("forge-warden").exists())
        .collect();
    std::env::join_paths(dirs).unwrap()
}

/// What a hook of `session` printed (stdout and stderr), run in `cwd` with its own `home`, as
/// Claude Code runs it, with the stand-in `judge`.
fn hook(event: &str, cwd: &Path, session: &str, home: &Path, judge: &Path) -> String {
    let input = json!({
        "hook_event_name": if event == "stop" { "Stop" } else { "SessionStart" },
        "session_id": session,
        "cwd": cwd,
        "stop_hook_active": false,
    });
    let mut child = Command::new(bin())
        .envs(ISOLATE)
        .env("HOME", home)
        .env_remove("XDG_STATE_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("CLAUDE_PROJECT_DIR")
        .env("PATH", path_without_a_judge())
        .args(["agent", "hook", event, "--client", "claude", "--judge"])
        .arg(judge)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "the {event} hook's exit");
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// The patch of the change (`change.patch`) the stand-in judge in `dir` was given, with the
/// directory it lay in and the policy given with it; `None` when it was given none.
fn change_given(dir: &Path) -> Option<(String, PathBuf, String)> {
    (0..16).find_map(|n| {
        let name = std::fs::read_to_string(dir.join(format!("name.{n}"))).ok()?;
        (name.trim() == "change.patch").then(|| {
            (
                std::fs::read_to_string(dir.join(format!("patch.{n}"))).unwrap(),
                PathBuf::from(
                    std::fs::read_to_string(dir.join(format!("where.{n}")))
                        .unwrap()
                        .trim(),
                ),
                std::fs::read_to_string(dir.join(format!("policy.{n}"))).unwrap(),
            )
        })
    })
}

/// The members' markers and Git's own `fatal:` that `text` carries.
fn carried(text: &str, markers: &[String]) -> Vec<String> {
    let mut found: Vec<String> = markers
        .iter()
        .filter(|marker| text.contains(marker.as_str()))
        .cloned()
        .collect();
    if text.contains("fatal:") {
        found.push("fatal:".to_owned());
    }
    found
}

/// Plan H1 of 0.11.2, over three members: the audit's SD-1 layout (`objects` and `refs` linked to
/// a repository outside the root), a value of a file outside the root reached through
/// `include.path` that makes Git fail (Git's words quote the value and name the file), and a
/// checked-out submodule whose `.git` leads outside; each with its control (plain Git prints the
/// marker). Each is asked with all three selections, view `hunks`, over `rpc`, MCP and the daemon
/// socket, and its session's start and stop are run with the stand-in judge (the stop is checked
/// to have given the judge a patch of the change). No answer and no hook message carries an
/// outside marker: the member's own, the outside top directory's path or the word in the outside
/// file's name (so Git's words that name that file, in any form), or Git's `fatal:`; the hooks
/// name the SD-1 commits by id, the stated limit L6a below. A clean repository among the same
/// roots is answered over each transport (the control that the servers serve).
///
/// Held by plants (the lane's scratch clone, each red by this test's own assertion): P1, the
/// daemon's Git failure repeats Git's words (the `include.path` answers on all three
/// transports); P2, the hooks' Git failure repeats them (that member's start and stop); P3, no
/// look inside the Git directory (the SD-1 answers); P4, no look at a submodule's Git directory
/// (the submodule's working-tree answers); P5, a stop that makes no patch (the assertion that the
/// judge was given one). Asserted without a plant of their own: the SD-1 and submodule members'
/// hook messages, and the sentinels in the members where 0.11.1 did not carry them. On the
/// published 0.11.1 the same members (a probe outside this test, the same layouts) put a marker
/// or Git's words in 23 of the 33 answers and messages.
#[test]
fn three_members_put_no_outside_marker_in_a_hunks_answer_or_a_hook_message() {
    let (scratch, _) = Scratch::for_socket("h1-canary", "s/d.sock");
    let top = std::fs::canonicalize(scratch.path()).unwrap();
    let members = [sd1(&top), words(&top), submodule(&top)];
    let clean = top.join("roots/clean");
    two_commits(&clean);
    let mut roots: Vec<PathBuf> = members.iter().map(|m| m.root.clone()).collect();
    roots.push(clean.clone());
    let mut asked: Vec<(&Member, Value)> = Vec::new();
    for member in &members {
        for params in selections(&member.root) {
            asked.push((member, params));
        }
    }
    let params: Vec<Value> = asked
        .iter()
        .map(|(_, p)| p.clone())
        .chain(std::iter::once(
            json!({"repo": clean, "selection": "staged", "view": "hunks"}),
        ))
        .collect();
    let mut leaks = Vec::new();
    for transport in ["rpc", "mcp", "daemon"] {
        let home = top.join(format!("home-{transport}"));
        std::fs::create_dir(&home).unwrap();
        let answers = if transport == "daemon" {
            let daemon = Daemon::start(&roots, &top.join("s"), &home);
            params
                .iter()
                .enumerate()
                .map(|(n, p)| daemon.ask(n + 1, p))
                .collect()
        } else {
            over_stdio(transport, &roots, &params, &home)
        };
        assert_eq!(answers.len(), params.len(), "{transport}");
        let (control, answers) = answers.split_last().unwrap();
        assert!(
            control.contains("\"result\"") && control.contains("s.rs"),
            "(control) {transport} did not answer the clean repository's staged change: {control}"
        );
        for ((member, p), answer) in asked.iter().zip(answers) {
            let doc: Value =
                serde_json::from_str(answer).unwrap_or_else(|e| panic!("{e}: {answer}"));
            assert!(
                doc.get("result").is_some() || doc.get("error").is_some(),
                "{transport} {}: not an answer: {answer}",
                member.name
            );
            let found = carried(answer, &member.markers);
            if !found.is_empty() {
                leaks.push(format!(
                    "{transport} {} {}: {found:?} in {answer}",
                    member.name, p["selection"]
                ));
            }
        }
    }
    for member in &members {
        let home = top.join(format!("hooks-{}/home", member.name));
        std::fs::create_dir_all(&home).unwrap();
        let dir = top.join(format!("hooks-{}", member.name));
        let script = judge(&dir);
        let session = format!("h1-{}", member.name);
        let started = hook("session-start", &member.root, &session, &home, &script);
        let mut a = std::fs::OpenOptions::new()
            .append(true)
            .open(member.root.join("a.rs"))
            .unwrap();
        writeln!(a, "#[allow(dead_code)]\nfn y() {{}}").unwrap();
        let stopped = hook("stop", &member.root, &session, &home, &script);
        assert!(
            change_given(&dir).is_some(),
            "the stop of {} gave the judge no patch of the change: {stopped}",
            member.name
        );
        for (event, said) in [("start", &started), ("stop", &stopped)] {
            let found = carried(said, &member.hook_markers);
            if !found.is_empty() {
                leaks.push(format!("hook {} {event}: {found:?} in {said}", member.name));
            }
        }
    }
    assert!(
        leaks.is_empty(),
        "an outside marker or Git's words reached {} answer(s) or hook message(s):\n{}",
        leaks.len(),
        leaks.join("\n")
    );
}

/// The loose objects under `objects`, with their modification times.
fn loose_objects(objects: &Path) -> Vec<(PathBuf, std::time::SystemTime)> {
    let mut found = Vec::new();
    for dir in std::fs::read_dir(objects).unwrap().filter_map(Result::ok) {
        let name = dir.file_name();
        if name.len() != 2 || !dir.path().is_dir() {
            continue;
        }
        for object in std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
        {
            let modified = object.metadata().unwrap().modified().unwrap();
            found.push((object.path(), modified));
        }
    }
    found
}

/// Set the modification time of every loose object under `objects` to `when`. Git keeps loose
/// objects read-only; the time of one is set through a writable handle, so the mode is opened for
/// that moment.
fn force_times(objects: &Path, when: std::time::SystemTime) {
    for (object, _) in loose_objects(objects) {
        let mode = std::fs::metadata(&object).unwrap().permissions();
        std::fs::set_permissions(&object, std::os::unix::fs::PermissionsExt::from_mode(0o644))
            .unwrap();
        std::fs::File::options()
            .write(true)
            .open(&object)
            .unwrap()
            .set_modified(when)
            .unwrap();
        std::fs::set_permissions(&object, mode).unwrap();
    }
}

/// Stated limit L6a (`SECURITY.md`, threat table row 6), held as a limit test beside the canary.
/// In the SD-1 layout the hooks' Git follows the links, so the outside repository's history is
/// the project's to the hooks: a session's start and its stop name the outside `HEAD` by its
/// abbreviated id, the project's `ledger.jsonl` and `policy.jsonl` keep the full id, the judge is
/// given the outside content in the patch and the policy at the outside commit, and staging
/// refreshes the modification times of existing objects in the outside object store. A
/// checked-out submodule whose `.git` names an outside Git directory puts that directory's `HEAD`
/// into the judge's patch and into no hook message (register KI-252). Each patch lies in the
/// stop's scratch directory while the stop runs and is gone after a stop that ends normally
/// (measured on 0.11.1 and 0.11.2): `deep-diff-forge/scratch/tmp-r…` in the user's state
/// directory since lane C2.4 of 0.11.2, `.git/deep-diff-forge/tmp-r…` before. This test fails
/// when the limit stops holding: then L6a, row 6 and this test are changed together.
#[test]
fn links_inside_the_git_directory_are_followed_by_the_hooks_as_stated() {
    let scratch = Scratch::new("h1-l6a");
    let top = std::fs::canonicalize(scratch.path()).unwrap();
    let member = sd1(&top);
    let (marker, head) = (&member.markers[0], &member.markers[1]);
    let short = &head[..7];
    let objects = top.join("outside/sd1/.git/objects");
    let long_ago = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    force_times(&objects, long_ago);
    // (the objects that exist before the hooks run, by path: a refreshed time is looked for on
    // these only, and no other may appear; review of the lane's round 2, T14-H1-R2-L1 and
    // T14-CL-R2-L1)
    let before: std::collections::BTreeSet<PathBuf> = loose_objects(&objects)
        .into_iter()
        .map(|(path, _)| path)
        .collect();
    let dir = top.join("hooks");
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let script = judge(&dir);
    let started = hook("session-start", &member.root, "l6a", &home, &script);
    std::fs::write(member.root.join("a.rs"), "fn a() {}\nfn y() {}\n").unwrap();
    let stopped = hook("stop", &member.root, "l6a", &home, &script);
    for (event, said) in [("start", &started), ("stop", &stopped)] {
        assert!(
            said.contains(&format!("commit {short}")),
            "the limit no longer holds: the {event} does not name the outside HEAD {short}: {said}"
        );
    }
    for record in ["ledger.jsonl", "policy.jsonl"] {
        let kept =
            std::fs::read_to_string(member.root.join(".git/deep-diff-forge").join(record)).unwrap();
        assert!(
            kept.contains(head.as_str()),
            "the limit no longer holds: {record} does not keep the outside HEAD {head}"
        );
    }
    let (patch, at, policy) =
        change_given(&dir).expect("the judge was not given a patch of the change at the stop");
    assert!(
        patch.contains(marker.as_str()),
        "the limit no longer holds: the judge's patch does not hold the outside content"
    );
    assert!(
        policy.contains(OUTSIDE_POLICY),
        "the limit no longer holds: the judge was not given the outside commit's policy: {policy}"
    );
    let after = loose_objects(&objects);
    let refreshed = after
        .iter()
        .filter(|(path, modified)| before.contains(path) && *modified > long_ago)
        .count();
    assert!(
        refreshed > 0,
        "the limit no longer holds: no existing object's time was refreshed in the outside store"
    );
    assert_eq!(
        after
            .into_iter()
            .map(|(path, _)| path)
            .collect::<std::collections::BTreeSet<_>>(),
        before,
        "the hooks wrote a new object into the outside store"
    );
    assert!(
        at.starts_with(home.join(".local/state/deep-diff-forge/scratch"))
            && at
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("tmp-r")),
        "the patch was not in the stop's scratch directory: {}",
        at.display()
    );
    assert!(
        !at.exists(),
        "the stop's scratch directory with the outside content is still there: {}",
        at.display()
    );
    // KI-252: a checked-out submodule whose `.git` names an outside Git directory
    let sub = submodule(&top);
    let outside_head = &sub.markers[1];
    let dir = top.join("hooks-sub");
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let script = judge(&dir);
    let started = hook("session-start", &sub.root, "l6a-sub", &home, &script);
    std::fs::write(sub.root.join("a.rs"), "fn a() {}\nfn x() {}\n").unwrap();
    let stopped = hook("stop", &sub.root, "l6a-sub", &home, &script);
    let (patch, at, _) = change_given(&dir)
        .expect("the judge was not given a patch of the change at the submodule's stop");
    assert!(
        patch.contains(&format!("Subproject commit {outside_head}")),
        "the limit no longer holds: the judge's patch does not carry the submodule's outside HEAD: {patch}"
    );
    for (event, said) in [("start", &started), ("stop", &stopped)] {
        assert!(
            !said.contains(outside_head.as_str()),
            "the submodule's outside HEAD reached the {event}'s message: {said}"
        );
    }
    assert!(
        !at.exists(),
        "the submodule stop's scratch directory is still there: {}",
        at.display()
    );
}

/// A writer on the FIFO at `path` (lane C2.10's canary): each time a reader opens it, it writes
/// `marker` and closes, so a reader gets the marker and an end; stopped and joined when dropped
/// (a blocked open is released by opening the FIFO for reading and writing, which does not wait).
struct Feeder {
    path: PathBuf,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Feeder {
    fn start(path: &Path, marker: &str) -> Self {
        let made = Command::new("mkfifo").arg(path).status().unwrap();
        assert!(made.success());
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (at, flag, said) = (path.to_path_buf(), stop.clone(), format!("{marker}\n"));
        let thread = std::thread::spawn(move || {
            while !flag.load(std::sync::atomic::Ordering::SeqCst) {
                if let Ok(mut fifo) = std::fs::OpenOptions::new().write(true).open(&at) {
                    let _ = fifo.write_all(said.as_bytes());
                }
            }
        });
        Self {
            path: path.to_path_buf(),
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Feeder {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let release = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.path);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        drop(release);
    }
}

/// Lane C2.10 of 0.11.2, the canary's members for links out of the working tree (each red on
/// 0.11.1 and the base by the probe outside this test, `h10.py` in the lane's scratch): a tracked
/// directory replaced by a link to a directory outside whose `.gitattributes` says `* -diff`
/// (KI-297: 0.11.1 labelled the path `diff_suppressed` from the outside file, asked with the
/// outline view, which carries the label); an untracked link to a FIFO outside the root that a
/// writer feeds a marker (KI-308: 0.11.1 put the marker in the answer), and the same link at a name
/// of 4,096 bytes or more by its absolute path (review of C2.10, F1: round 1 put the marker in the
/// answer); an untracked directory
/// whose `.git` file names a repository outside the root (KI-309: 0.11.1 read its `HEAD`, and the
/// answer listed the directory as a nested repository, `h1c210nested/`). The working-tree selection is asked with untracked
/// files too. Over `rpc`, MCP and the daemon socket; and the member's session start and stop with
/// the stand-in judge (the stop's own Git is package HOOKS'; only that no message carries a marker
/// is asserted). Control: a clean repository among the same roots is answered.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "the members, then one table of reads over three transports, then the hooks"
)]
fn links_out_of_the_working_tree_put_no_outside_marker_in_an_answer() {
    let (scratch, _) = Scratch::for_socket("c210-canary", "s/d.sock");
    let top = std::fs::canonicalize(scratch.path()).unwrap();
    std::fs::create_dir_all(top.join("outside")).unwrap();
    let mut members = Vec::new();
    // KI-297
    let root = top.join("roots/way");
    two_commits(&root);
    std::fs::create_dir_all(root.join("p")).unwrap();
    std::fs::write(root.join("p/x.rs"), "fn x() {}\n").unwrap();
    git(&root, &["add", "p/x.rs"]);
    git(&root, &["commit", "-qm", "p"]);
    std::fs::write(root.join("p/x.rs"), "fn x() {}\nfn y() {}\n").unwrap();
    git(&root, &["add", "p/x.rs"]);
    git(&root, &["commit", "-qm", "p2"]);
    let away = top.join("outside/way");
    std::fs::rename(root.join("p"), &away).unwrap();
    std::fs::write(away.join(".gitattributes"), "* -diff\n").unwrap();
    std::os::unix::fs::symlink(&away, root.join("p")).unwrap();
    members.push(Member {
        name: "way",
        root,
        markers: [vec!["diff_suppressed".to_owned()], sentinels(&top)].concat(),
        hook_markers: sentinels(&top),
    });
    // KI-308
    let root = top.join("roots/pipe");
    two_commits(&root);
    let marker = "H1_C210_FIFO_MARKER_7308";
    let feeder = Feeder::start(&top.join("outside/fifo"), marker);
    std::os::unix::fs::symlink(top.join("outside/fifo"), root.join("q")).unwrap();
    members.push(Member {
        name: "pipe",
        root,
        markers: [vec![marker.to_owned()], sentinels(&top)].concat(),
        hook_markers: [vec![marker.to_owned()], sentinels(&top)].concat(),
    });
    // review of C2.10, F1: the same link at a name of 4,096 bytes or more by its absolute path
    // (Git's relative name is shorter): round 1 passed it to Git, which read the FIFO. On macOS,
    // whose bound on a path is 1,024 bytes, 3,072 bytes less (lane MAC2): a name of 4,000 bytes
    // there is one Git cannot read either
    let root = top.join("roots/long");
    two_commits(&root);
    let bound: usize = if cfg!(target_os = "macos") {
        1024
    } else {
        4096
    };
    let want = 4088 + bound - 4096 - root.as_os_str().len() - 1;
    let mut parts: Vec<String> = Vec::new();
    let mut total = 0;
    while total < want {
        let sep = usize::from(!parts.is_empty());
        let mut n = (want - total - sep).min(200);
        if (1..3).contains(&(want - total - sep - n)) {
            n -= 3;
        }
        parts.push("d".repeat(n));
        total += n + sep;
    }
    let deep = parts.join("/");
    let made = Command::new("mkdir")
        .args(["-p", &deep])
        .current_dir(&root)
        .status()
        .unwrap();
    assert!(made.success());
    std::fs::write(root.join(&deep).join("f"), "f\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "long"]);
    let long_marker = "H1_C210_LONG_MARKER_7308";
    let long_feeder = Feeder::start(&top.join("outside/long-fifo"), long_marker);
    let made = Command::new("ln")
        .arg("-s")
        .arg(top.join("outside/long-fifo"))
        .arg("LLLLLLLLLL")
        .current_dir(root.join(&deep))
        .status()
        .unwrap();
    assert!(made.success());
    members.push(Member {
        name: "long",
        root,
        markers: [vec![long_marker.to_owned()], sentinels(&top)].concat(),
        hook_markers: [vec![long_marker.to_owned()], sentinels(&top)].concat(),
    });
    // KI-309
    let root = top.join("roots/nested");
    two_commits(&root);
    let outside = top.join("outside/nested");
    outside_with(&outside, "H1_C210_NESTED_7309");
    std::fs::create_dir_all(root.join("h1c210nested")).unwrap();
    std::fs::write(
        root.join("h1c210nested/.git"),
        format!("gitdir: {}\n", outside.join(".git").display()),
    )
    .unwrap();
    std::fs::write(root.join("h1c210nested/f.txt"), "f\n").unwrap();
    members.push(Member {
        name: "nested",
        root,
        markers: [vec!["h1c210nested/".to_owned()], sentinels(&top)].concat(),
        hook_markers: sentinels(&top),
    });
    let clean = top.join("roots/clean");
    two_commits(&clean);
    let mut roots: Vec<PathBuf> = members.iter().map(|m| m.root.clone()).collect();
    roots.push(clean.clone());
    let mut asked: Vec<(&Member, Value)> = Vec::new();
    for member in &members {
        let mut all = selections(&member.root);
        let mut untracked = all[1].clone();
        untracked["include_untracked"] = json!(true);
        all.push(untracked);
        for mut params in all {
            // (the outline carries the label an attributes file sets; the hunks view does not)
            if member.name == "way" {
                params["view"] = json!("outline");
            }
            asked.push((member, params));
        }
    }
    let params: Vec<Value> = asked
        .iter()
        .map(|(_, p)| p.clone())
        .chain(std::iter::once(
            json!({"repo": clean, "selection": "staged", "view": "hunks"}),
        ))
        .collect();
    let mut leaks = Vec::new();
    for transport in ["rpc", "mcp", "daemon"] {
        let home = top.join(format!("home-{transport}"));
        std::fs::create_dir(&home).unwrap();
        let answers = if transport == "daemon" {
            let daemon = Daemon::start(&roots, &top.join("s"), &home);
            params
                .iter()
                .enumerate()
                .map(|(n, p)| daemon.ask(n + 1, p))
                .collect()
        } else {
            over_stdio(transport, &roots, &params, &home)
        };
        assert_eq!(answers.len(), params.len(), "{transport}");
        let (control, answers) = answers.split_last().unwrap();
        assert!(
            control.contains("\"result\"") && control.contains("s.rs"),
            "(control) {transport} did not answer the clean repository's staged change: {control}"
        );
        for ((member, p), answer) in asked.iter().zip(answers) {
            let doc: Value =
                serde_json::from_str(answer).unwrap_or_else(|e| panic!("{e}: {answer}"));
            assert!(
                doc.get("result").is_some() || doc.get("error").is_some(),
                "{transport} {}: not an answer: {answer}",
                member.name
            );
            let found = carried(answer, &member.markers);
            if !found.is_empty() {
                leaks.push(format!(
                    "{transport} {} {} {}: {found:?} in {answer}",
                    member.name, p["selection"], p["include_untracked"]
                ));
            }
        }
    }
    for member in &members {
        let home = top.join(format!("hooks-{}/home", member.name));
        std::fs::create_dir_all(&home).unwrap();
        let dir = top.join(format!("hooks-{}", member.name));
        let script = judge(&dir);
        let session = format!("c210-{}", member.name);
        let started = hook("session-start", &member.root, &session, &home, &script);
        let mut a = std::fs::OpenOptions::new()
            .append(true)
            .open(member.root.join("a.rs"))
            .unwrap();
        writeln!(a, "#[allow(dead_code)]\nfn y() {{}}").unwrap();
        let stopped = hook("stop", &member.root, &session, &home, &script);
        for (event, said) in [("start", &started), ("stop", &stopped)] {
            let found = carried(said, &member.hook_markers);
            if !found.is_empty() {
                leaks.push(format!("hook {} {event}: {found:?} in {said}", member.name));
            }
        }
    }
    drop(feeder);
    drop(long_feeder);
    assert!(
        leaks.is_empty(),
        "an outside marker reached {} answer(s) or hook message(s):\n{}",
        leaks.len(),
        leaks.join("\n")
    );
}
