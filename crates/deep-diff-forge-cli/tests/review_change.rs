//! `review.change` (expert circle 2026-10-28, Tier 1): an agent reviews a change straight from Git
//! without pasting a patch, but only in a repository the operator allowed, and gets what the
//! CLI's Git selections print for the same change.
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives git, the binary, temp directories"
)]

use deep_diff_forge_daemon::{
    Engine, GIT_FAILED, INPUT_CONTRACT_REFUSED, INVALID_PARAMS, dispatch, parse_request,
};
use deep_diff_forge_testkit::Scratch;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

struct Dir(
    PathBuf,
    #[expect(dead_code, reason = "held for its Drop, which removes the directory")] Scratch,
);

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", dir)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

/// A repository with one commit, a `sub/` directory, and a staged change in `src/lib.rs`.
fn repo(name: &str) -> Dir {
    let root = Scratch::new(&format!("review-change-{name}"));
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("sub")).unwrap();
    let dir = Dir(std::fs::canonicalize(root.path()).unwrap(), root);
    git(&dir.0, &["init", "-q"]);
    std::fs::write(dir.0.join("src/lib.rs"), "fn a() {}\n").unwrap();
    std::fs::write(dir.0.join("sub/x.txt"), "x\n").unwrap();
    git(&dir.0, &["add", "."]);
    git(&dir.0, &["commit", "-qm", "base"]);
    std::fs::write(dir.0.join("src/lib.rs"), "fn a() {}\nfn b() {}\n").unwrap();
    git(&dir.0, &["add", "src/lib.rs"]);
    dir
}

fn call(engine: &Engine, params: &Value) -> Result<Value, deep_diff_forge_daemon::RpcError> {
    let line = json!({"method": "review.change", "params": params}).to_string();
    dispatch(&parse_request(&line)?, engine)
}

fn allowing(roots: &[&Path]) -> Engine {
    let roots: Vec<PathBuf> = roots.iter().map(|r| r.to_path_buf()).collect();
    Engine::new().allowing_repos(&roots).unwrap()
}

#[test]
fn nothing_is_read_unless_the_operator_allows_it() {
    let r = repo("off");
    let err = call(&Engine::new(), &json!({"repo": r.0, "selection": "staged"})).unwrap_err();
    assert_eq!(err.code, INVALID_PARAMS);
    assert!(err.message.contains("--allow-repo"), "{}", err.message);
}

/// Outside every root, through a symlink that leaves the root, or at a subdirectory whose Git top
/// level lies above the root: each is refused, and no change is returned.
#[test]
fn only_repositories_inside_an_allowed_root_are_read() {
    let (a, b) = (repo("a"), repo("b"));
    let engine = allowing(&[&a.0]);
    let outside = call(&engine, &json!({"repo": b.0, "selection": "staged"})).unwrap_err();
    assert!(
        outside
            .message
            .contains("does not resolve to a path under the roots"),
        "{}",
        outside.message
    );
    let link = a.0.join("sub/escape");
    std::os::unix::fs::symlink(&b.0, &link).unwrap();
    let escaped = call(&engine, &json!({"repo": link, "selection": "staged"})).unwrap_err();
    assert!(
        escaped
            .message
            .contains("does not resolve to a path under the roots"),
        "{}",
        escaped.message
    );
    // (a subdirectory of a repository above the root: Git looks no higher than the root since
    // lane C2 of 0.11.2, C2.2, and finds no repository; before, it found the one above and the
    // refusal named its top level)
    let narrow = allowing(&[&a.0.join("sub")]);
    let above = call(
        &narrow,
        &json!({"repo": a.0.join("sub"), "selection": "staged"}),
    )
    .unwrap_err();
    assert!(
        above
            .message
            .contains("Git could not name the repository's directories"),
        "{}",
        above.message
    );
}

/// The outline of a staged change is the CLI's `--git-staged --outline` for the same repository,
/// sealed over the same bytes, plus an `acquisition` member naming what was compared.
#[test]
fn a_staged_change_matches_the_cli() {
    let r = repo("staged");
    let engine = allowing(&[&r.0]);
    let mut answer = call(&engine, &json!({"repo": r.0, "selection": "staged"})).unwrap();
    let acquisition = answer
        .as_object_mut()
        .unwrap()
        .remove("acquisition")
        .unwrap();
    assert_eq!(acquisition["selection"], "staged");
    assert_eq!(acquisition["repo"], r.0.to_string_lossy().as_ref());
    let out = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args(["--git-staged", "--outline", "--repo"])
        .arg(&r.0)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let cli: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(answer, cli);
    assert_eq!(answer["files"][0]["path"], "src/lib.rs");
    let hunks = call(
        &engine,
        &json!({"repo": r.0, "selection": "staged", "view": "hunks", "paths": ["src/lib.rs"]}),
    )
    .unwrap();
    assert_eq!(hunks["hunks"][0]["lines"][1]["text"], "fn b() {}");
    assert_eq!(hunks["input_sha256"], answer["input_sha256"]);
}

#[test]
fn bad_requests_and_contracts_are_refused() {
    let r = repo("bad");
    let engine = allowing(&[&r.0]);
    let selection = call(&engine, &json!({"repo": r.0, "selection": "everything"})).unwrap_err();
    assert_eq!(selection.code, INVALID_PARAMS);
    let view = call(
        &engine,
        &json!({"repo": r.0, "selection": "staged", "view": "pdf"}),
    )
    .unwrap_err();
    assert_eq!(view.code, INVALID_PARAMS);
    git(&r.0, &["commit", "-qm", "staged"]);
    let empty = call(
        &engine,
        &json!({"repo": r.0, "selection": "staged", "require_files": true}),
    )
    .unwrap_err();
    assert_eq!(
        (empty.code, empty.message.as_str()),
        (
            INPUT_CONTRACT_REFUSED,
            "refused: 0 files in input (--require-files)"
        )
    );
    let range = call(
        &engine,
        &json!({"repo": r.0, "selection": "range", "range": "nope..HEAD"}),
    )
    .unwrap_err();
    assert!(
        matches!(range.code, INVALID_PARAMS | GIT_FAILED),
        "{range:?}"
    );
}

/// `--allow-repo` names roots that must exist, and only on the servers that read Git.
#[test]
fn allow_repo_is_checked_where_it_is_given() {
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap()
    };
    for server in ["mcp", "rpc"] {
        let out = run(&[server, "--allow-repo", "/nonexistent/ddf-root"]);
        assert_eq!(out.status.code(), Some(2), "{server}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("--allow-repo /nonexistent/ddf-root")
        );
        let out = run(&[server, "--allow-repo"]);
        assert_eq!(out.status.code(), Some(2), "{server} without a value");
    }
    let out = run(&["daemon", "status", "--allow-repo", "/tmp"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("only to `daemon start`"));
}

/// A `.git` file inside an allowed root that points at a repository outside it, and a repository
/// that borrows objects through `objects/info/alternates`, are refused before anything is read
/// (bug hunt 2026-10-28, H2-02).
#[test]
fn git_directories_outside_the_root_are_refused() {
    let (inside, outside) = (repo("gitfile-in"), repo("gitfile-out"));
    let link = inside.0.join("sub/escape");
    std::fs::create_dir_all(&link).unwrap();
    std::fs::write(
        link.join(".git"),
        format!("gitdir: {}\n", outside.0.join(".git").display()),
    )
    .unwrap();
    let engine = allowing(&[&inside.0]);
    let escaped = call(&engine, &json!({"repo": link, "selection": "staged"})).unwrap_err();
    // (named by the path as sent, never by where the `.git` file points: MCP assessment, F2)
    assert_eq!(
        escaped.message,
        format!(
            "repo {}: the repository's Git directory is outside the roots this server may read (--allow-repo)",
            link.display()
        )
    );
    let alternates = inside.0.join(".git/objects/info/alternates");
    std::fs::write(
        &alternates,
        format!("{}\n", outside.0.join(".git/objects").display()),
    )
    .unwrap();
    let borrowed = call(&engine, &json!({"repo": inside.0, "selection": "staged"})).unwrap_err();
    assert!(
        borrowed.message.contains("alternates"),
        "{}",
        borrowed.message
    );
}

/// MCP security assessment of 2026-12-01, F2: with a root allowed, a `repo` that does not resolve
/// to a path under it gets one answer, whatever the cause, naming only the path as sent. Before,
/// the answer told any path's errno ("No such file or directory", "Permission denied") and the
/// path a link resolved to, so a client with no file access of its own could probe the whole file
/// system. A subdirectory of a larger repository is named by the path as sent too, not by Git's
/// top level above the root.
#[test]
fn a_repo_that_does_not_resolve_under_a_root_gets_one_answer() {
    use std::os::unix::fs::PermissionsExt as _;
    let (root, other) = (repo("one-answer-root"), repo("one-answer-other"));
    let engine = allowing(&[&root.0]);
    let shut = other.0.join("sub/shut");
    std::fs::create_dir_all(shut.join("inner")).unwrap();
    std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o000)).unwrap();
    let link = root.0.join("sub/elsewhere");
    std::os::unix::fs::symlink(&other.0, &link).unwrap();
    let cases = [
        ("a path that does not exist", other.0.join("no-such-dir")),
        ("a repository outside the root", other.0.clone()),
        ("a path that cannot be read", shut.join("inner")),
        ("a link in the root to a repository outside", link),
        (
            "a path in the root that does not exist",
            root.0.join("no-such-dir"),
        ),
    ];
    for (what, sent) in cases {
        let refused = call(&engine, &json!({"repo": sent, "selection": "staged"})).unwrap_err();
        assert_eq!(
            (refused.code, refused.message.as_str()),
            (
                INVALID_PARAMS,
                format!(
                    "repo {} does not resolve to a path under the roots this server may read (--allow-repo)",
                    sent.display()
                )
                .as_str()
            ),
            "{what}"
        );
    }
    std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o700)).unwrap();
    // (lane C2 of 0.11.2, C2.2: a repository above the root is not found, so the one sentence of a
    // directory Git cannot place is said; before, "the repository's top level is outside the
    // roots" told a client that a directory above the root is a repository)
    let narrow = allowing(&[&root.0.join("sub")]);
    let sub = root.0.join("sub");
    let above = call(&narrow, &json!({"repo": sub, "selection": "staged"})).unwrap_err();
    assert_eq!(
        above.message,
        format!(
            "repo {}: Git could not name the repository's directories (not a Git repository, or Git refused or failed); Git's own words are not repeated to a client: run the command in the repository to see them (`git rev-parse --show-toplevel`)",
            sub.display()
        )
    );
    // (control) the root itself is read
    call(&engine, &json!({"repo": root.0, "selection": "staged"})).unwrap();
}

/// Review of C1, Vesper M3: an answer of `review.change` repeats none of Git's words. A
/// repository whose configuration includes a file outside the root, which sets a value Git
/// refuses, made Git quote that value ("bad numeric config value '…'"), and the answer carried it.
/// Now the answer names the command, its status and that Git's words are not repeated; the
/// command line's Git input still prints them (the control that Git read the value). A directory
/// under the root that is no repository, and a `.git` file that points nowhere, get one sentence
/// that names the path as sent.
#[test]
fn an_answer_repeats_none_of_gits_words() {
    let (inside, outside) = (repo("words-in"), repo("words-out"));
    let marker = "SECRET_VALUE_FROM_OUTSIDE_94817";
    let leak = outside.0.join("leak.cfg");
    std::fs::write(&leak, format!("[diff]\n\trenameLimit = {marker}\n")).unwrap();
    git(
        &inside.0,
        &["config", "include.path", leak.to_str().unwrap()],
    );
    std::fs::write(inside.0.join("src/lib.rs"), "fn c() {}\n").unwrap();
    let engine = allowing(&[&inside.0]);
    let failed = call(
        &engine,
        &json!({"repo": inside.0, "selection": "working_tree"}),
    )
    .unwrap_err();
    assert_eq!(
        (failed.code, failed.message.as_str()),
        (
            GIT_FAILED,
            "`git diff` exited with status 128; Git's own words are not repeated to a client: run the command in the repository to see them"
        ),
        "an answer repeated Git's words"
    );
    let cli = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args(["--git-working-tree", "--outline", "--repo"])
        .arg(&inside.0)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", &inside.0)
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&cli.stderr).contains(marker),
        "(control) Git did not read the included value"
    );
    let lone = Scratch::new("review-change-lone");
    let plain = std::fs::canonicalize(lone.path()).unwrap();
    let pointer = inside.0.join("nowhere");
    std::fs::create_dir_all(&pointer).unwrap();
    std::fs::write(
        pointer.join(".git"),
        format!("gitdir: {}\n", outside.0.join("no-such.git").display()),
    )
    .unwrap();
    let narrow = allowing(&[plain.as_path(), pointer.as_path()]);
    for sent in [&plain, &pointer] {
        let refused = call(&narrow, &json!({"repo": sent, "selection": "staged"})).unwrap_err();
        assert_eq!(
            (refused.code, refused.message),
            (
                GIT_FAILED,
                format!(
                    "repo {}: Git could not name the repository's directories (not a Git repository, or Git refused or failed); Git's own words are not repeated to a client: run the command in the repository to see them (`git rev-parse --show-toplevel`)",
                    sent.display()
                )
            ),
            "a discovery failure repeated Git's words or a path Git named"
        );
    }
}

/// Review of C1, Claude M1: a `repo` with a `..` component is refused before anything is
/// resolved, with the one sentence. `R/../../…/etc/../…/R` was answered with a review when the
/// directory between exists and refused when it does not, so any directory's existence could be
/// learned through it. The same path without the detour is read (the control).
#[test]
fn a_repo_with_a_parent_component_is_refused_before_it_is_resolved() {
    let root = repo("detour");
    let engine = allowing(&[&root.0]);
    call(&engine, &json!({"repo": root.0, "selection": "staged"})).unwrap();
    let depth = root.0.components().count() - 1;
    let up = "../".repeat(depth);
    let down = root.0.strip_prefix("/").unwrap().display().to_string();
    for between in ["etc", "no-such-directory-xyz"] {
        let sent = format!("{}/{up}{between}/../{down}", root.0.display());
        let refused = call(&engine, &json!({"repo": sent, "selection": "staged"}))
            .err()
            .unwrap_or_else(|| panic!("a repo through {between} was answered with a review"));
        assert_eq!(
            (refused.code, refused.message),
            (
                INVALID_PARAMS,
                format!(
                    "repo {sent} does not resolve to a path under the roots this server may read (--allow-repo)"
                )
            ),
            "a repo through {between} was not refused with the one sentence"
        );
    }
}

/// A param a method does not take is refused, not ignored: a misspelt `require_file` let an empty
/// review pass (bug hunt 2026-10-28, H5-01).
#[test]
fn unknown_params_are_refused() {
    let line = json!({"method": "diff.compute", "params": {"patch": "", "require_file": true}})
        .to_string();
    let err = dispatch(&parse_request(&line).unwrap(), &Engine::new()).unwrap_err();
    assert_eq!(err.code, INVALID_PARAMS);
    assert!(err.message.contains("require_file"), "{}", err.message);
    let r = repo("unknown");
    let engine = allowing(&[&r.0]);
    let typo = call(
        &engine,
        &json!({"repo": r.0, "selection": "staged", "max_byte": 1}),
    )
    .unwrap_err();
    assert!(typo.message.contains("max_byte"), "{}", typo.message);
}

/// `mcp --allow-repo` and `rpc --allow-repo` really grant the roots they name: the binary serves a
/// staged change through MCP `review_change` and JSON-RPC `review.change`.
#[test]
fn the_servers_grant_the_roots_they_are_given() {
    use std::io::Write as _;
    let r = repo("served");
    let root = r.0.to_str().unwrap();
    let serve = |args: &[&str], lines: &[Value]| -> Vec<Value> {
        let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        for line in lines {
            writeln!(input, "{line}").unwrap();
        }
        drop(input);
        let out = child.wait_with_output().unwrap();
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    };
    let rpc = serve(
        &["rpc", "--allow-repo", root],
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "review.change", "params": {"repo": root, "selection": "staged"}}),
        ],
    );
    assert_eq!(
        rpc[0]["result"]["files"][0]["path"], "src/lib.rs",
        "{}",
        rpc[0]
    );
    let mcp = serve(
        &["mcp", "--allow-repo", root],
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "review_change", "arguments": {"repo": root, "selection": "staged"}}}),
        ],
    );
    assert_eq!(mcp[1]["result"]["isError"], false, "{}", mcp[1]);
    assert_eq!(
        mcp[1]["result"]["structuredContent"]["files"][0]["path"],
        "src/lib.rs"
    );
}

/// A repository with one commit and a staged change of `name`, at `dir` (made here).
fn staged_repo_at(dir: &Path, name: &str) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q"]);
    std::fs::write(dir.join(name), "a\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-qm", "base"]);
    std::fs::write(dir.join(name), "b\n").unwrap();
    git(dir, &["add", name]);
}

/// A server of the binary, asked one line at a time.
struct Served {
    child: std::process::Child,
    input: std::process::ChildStdin,
    output: std::io::BufReader<std::process::ChildStdout>,
}

impl Served {
    fn start(args: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = std::io::BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            input,
            output,
        }
    }

    fn ask(&mut self, line: &Value) -> Value {
        use std::io::{BufRead as _, Write as _};
        writeln!(self.input, "{line}").unwrap();
        self.input.flush().unwrap();
        let mut answer = String::new();
        self.output.read_line(&mut answer).unwrap();
        serde_json::from_str(&answer).unwrap()
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        // Closing stdin ends the server; its own pid is waited for.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Register KI-027: a root is the directory its path named when the server started. On `rpc`,
/// `mcp` (the outline and the diagnostics view of `review_change`) and the daemon's engine: a
/// repository moved inside the root is still served; the root renamed away and made again at its
/// path is refused with a fixed sentence; the root replaced by a link to a directory outside it
/// is refused (before 0.11.2 MCP resolved its roots at every call and served the link's target).
#[test]
fn a_root_replaced_while_the_server_runs_is_no_root() {
    let scratch = Scratch::new("review-change-root-replaced");
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    let root = base.join("root");
    let r = root.join("R");
    staged_repo_at(&r, "original.rs");
    let outside = base.join("elsewhere");
    staged_repo_at(&outside.join("R"), "elsewhere.rs");
    let root_arg = root.to_str().unwrap();
    let mut rpc = Served::start(&["rpc", "--allow-repo", root_arg]);
    let mut mcp = Served::start(&["mcp", "--allow-repo", root_arg]);
    mcp.ask(&json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}}));
    let engine = allowing(&[&root]);
    // What each surface answers for `R`: the changed paths, or the refusal's words.
    let mut ask = |when: &str| -> Vec<String> {
        let params = json!({"repo": r, "selection": "staged"});
        let rpc = rpc
            .ask(&json!({"jsonrpc": "2.0", "id": 1, "method": "review.change", "params": params}));
        let rpc = rpc["result"]["files"][0]["path"]
            .as_str()
            .map_or_else(|| rpc["error"]["message"].to_string(), str::to_owned);
        let daemon = call(&engine, &params).map_or_else(
            |e| e.message,
            |v| v["files"][0]["path"].as_str().unwrap().to_owned(),
        );
        let mut answers = vec![rpc, daemon];
        for view in ["outline", "diagnostics"] {
            let mut arguments = params.clone();
            arguments["view"] = json!(view);
            let answer = mcp.ask(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "review_change", "arguments": arguments}}));
            let result = &answer["result"];
            answers.push(if result["isError"] == true {
                result["content"][0]["text"].to_string()
            } else {
                // Served: which repository the answer is about.
                let repo = result["structuredContent"]["acquisition"]["repo"]
                    .as_str()
                    .unwrap()
                    .to_owned();
                format!("served {repo}")
            });
        }
        eprintln!("{when}: {answers:?}");
        answers
    };
    // Control: as started, every surface serves `R`.
    let served = ask("as started");
    assert_eq!(&served[..2], ["original.rs", "original.rs"], "{served:?}");
    for answer in &served[2..] {
        assert_eq!(answer, &format!("served {}", r.display()));
    }
    // A repository moved inside the root and a new one made at `R`: the root is the same
    // directory, so the new `R` is served (nothing here is refused that 0.11.1 served).
    std::fs::rename(&r, root.join("R.moved")).unwrap();
    staged_repo_at(&r, "moved.rs");
    let moved = ask("moved inside the root");
    assert_eq!(&moved[..2], ["moved.rs", "moved.rs"], "{moved:?}");
    // The root renamed away and made again at its path, with a repository `R` in it; then the
    // root replaced by a link to a directory outside it that holds a repository `R`. Every
    // surface is judged in both, and every surface that serves is named at the end.
    let surfaces = ["rpc", "daemon", "mcp outline", "mcp diagnostics"];
    let mut served_where_refused = Vec::new();
    std::fs::rename(&root, base.join("root.away")).unwrap();
    staged_repo_at(&r, "replacement.rs");
    for (surface, answer) in surfaces.iter().zip(ask("root made again")) {
        if !answer.contains("is no longer the directory the server was started with")
            || !answer.contains("restart the server")
            || answer.contains("replacement.rs")
        {
            served_where_refused.push(format!("{surface}, root made again: {answer}"));
        }
    }
    std::fs::remove_dir_all(&root).unwrap();
    std::os::unix::fs::symlink(&outside, &root).unwrap();
    for (surface, answer) in surfaces.iter().zip(ask("root replaced by a link")) {
        if !answer.contains("does not resolve to a path under the roots")
            || answer.contains("elsewhere")
        {
            served_where_refused.push(format!("{surface}, root replaced by a link: {answer}"));
        }
    }
    assert!(
        served_where_refused.is_empty(),
        "a replaced root was not refused on: {served_where_refused:#?}"
    );
}

/// `rpc`, `mcp` and the daemon's engine, each allowed `roots`, asked one question at a time for
/// the staged change of `repo`: per surface (rpc, daemon, MCP outline, MCP diagnostics) the
/// changed path or `served <repo>`, or the refusal's words.
fn root_surfaces(roots: &[&Path]) -> impl FnMut(&Path) -> Vec<String> + use<> {
    let mut args = Vec::new();
    for root in roots {
        args.push("--allow-repo".to_owned());
        args.push(root.to_str().unwrap().to_owned());
    }
    let with = |what: &str| -> Vec<String> {
        let mut all = vec![what.to_owned()];
        all.extend(args.iter().cloned());
        all
    };
    let rpc_args = with("rpc");
    let mcp_args = with("mcp");
    let mut rpc = Served::start(&rpc_args.iter().map(String::as_str).collect::<Vec<_>>());
    let mut mcp = Served::start(&mcp_args.iter().map(String::as_str).collect::<Vec<_>>());
    mcp.ask(&json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}}));
    let engine = allowing(roots);
    move |repo: &Path| {
        let params = json!({"repo": repo, "selection": "staged"});
        let answer = rpc
            .ask(&json!({"jsonrpc": "2.0", "id": 1, "method": "review.change", "params": params}));
        let rpc_said = answer["result"]["files"][0]["path"]
            .as_str()
            .map_or_else(|| answer["error"]["message"].to_string(), str::to_owned);
        let daemon = call(&engine, &params).map_or_else(
            |e| e.message,
            |v| v["files"][0]["path"].as_str().unwrap().to_owned(),
        );
        let mut answers = vec![rpc_said, daemon];
        for view in ["outline", "diagnostics"] {
            let mut arguments = params.clone();
            arguments["view"] = json!(view);
            let answer = mcp.ask(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "review_change", "arguments": arguments}}));
            let result = &answer["result"];
            answers.push(if result["isError"] == true {
                result["content"][0]["text"].to_string()
            } else {
                let served = result["structuredContent"]["acquisition"]["repo"]
                    .as_str()
                    .unwrap()
                    .to_owned();
                format!("served {served}")
            });
        }
        answers
    }
}

/// Round 1 of review, F1 (KI-027): a root deleted (not renamed) and made again at its path, with
/// another repository in it. On ext4 the new directory was given the freed inode number and was
/// served on every surface; the root is now held open, so its inode is not freed and the new
/// directory is refused on rpc, MCP (outline and diagnostics) and the daemon.
#[test]
fn a_root_deleted_and_made_again_is_no_root() {
    let scratch = Scratch::new("review-change-root-deleted");
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    let root = base.join("root");
    let r = root.join("R");
    staged_repo_at(&r, "original.rs");
    let mut ask = root_surfaces(&[root.as_path()]);
    let served = ask(r.as_path());
    assert_eq!(&served[..2], ["original.rs", "original.rs"], "{served:?}");
    std::fs::remove_dir_all(&root).unwrap();
    staged_repo_at(&r, "recreated.rs");
    let surfaces = ["rpc", "daemon", "mcp outline", "mcp diagnostics"];
    let mut served_where_refused = Vec::new();
    for (surface, answer) in surfaces.iter().zip(ask(r.as_path())) {
        if !answer.contains("is no longer the directory the server was started with")
            || answer.contains("recreated.rs")
        {
            served_where_refused.push(format!("{surface}: {answer}"));
        }
    }
    assert!(
        served_where_refused.is_empty(),
        "a deleted root made again was not refused on: {served_where_refused:#?}"
    );
}

/// Round 1 of review, F2 (KI-027): a repository under one root whose Git directory lies under a
/// second root (`git init --separate-git-dir`, and a linked worktree whose main repository is
/// under the second root). The second root replaced after the first answer (by a copy of itself,
/// so the content is the same): before, only the repository's own path was checked by identity
/// and the copy's Git directory was read; now every directory is checked against the roots that
/// still name their held directory, and each surface refuses.
#[test]
fn a_git_directory_under_a_replaced_second_root_is_refused() {
    let scratch = Scratch::new("review-change-second-root");
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    let (r1, r2) = (base.join("r1"), base.join("r2"));
    std::fs::create_dir_all(&r1).unwrap();
    std::fs::create_dir_all(&r2).unwrap();
    // A repository at r1/sep whose Git directory is r2/g.git.
    let sep = r1.join("sep");
    let gitdir = r2.join("g.git");
    git(
        &base,
        &[
            "init",
            "-q",
            &format!("--separate-git-dir={}", gitdir.display()),
            sep.to_str().unwrap(),
        ],
    );
    std::fs::write(sep.join("a.rs"), "a\n").unwrap();
    git(&sep, &["add", "."]);
    git(&sep, &["commit", "-qm", "base"]);
    std::fs::write(sep.join("a.rs"), "b\n").unwrap();
    git(&sep, &["add", "a.rs"]);
    // A linked worktree at r1/wt whose main repository is r2/main.
    let main = r2.join("main");
    staged_repo_at(&main, "main.rs");
    git(&main, &["commit", "-qm", "staged"]);
    let wt = r1.join("wt");
    git(&main, &["worktree", "add", "-q", wt.to_str().unwrap()]);
    std::fs::write(wt.join("main.rs"), "c\n").unwrap();
    git(&wt, &["add", "main.rs"]);
    let mut ask = root_surfaces(&[r1.as_path(), r2.as_path()]);
    for repo in [&sep, &wt] {
        let served = ask(repo.as_path());
        assert!(
            served[..2].iter().all(|a| a == "a.rs" || a == "main.rs"),
            "the control serves {}: {served:?}",
            repo.display()
        );
    }
    let copied = std::process::Command::new("cp")
        .args([
            "-a",
            r2.to_str().unwrap(),
            base.join("r2.copy").to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(copied.success());
    std::fs::rename(&r2, base.join("r2.away")).unwrap();
    std::fs::rename(base.join("r2.copy"), &r2).unwrap();
    let surfaces = ["rpc", "daemon", "mcp outline", "mcp diagnostics"];
    let mut served_where_refused = Vec::new();
    for repo in [&sep, &wt] {
        for (surface, answer) in surfaces.iter().zip(ask(repo.as_path())) {
            if answer == "a.rs" || answer == "main.rs" || answer.starts_with("served ") {
                served_where_refused.push(format!("{} on {surface}: {answer}", repo.display()));
            }
        }
    }
    assert!(
        served_where_refused.is_empty(),
        "a Git directory under a replaced second root was read on: {served_where_refused:#?}"
    );
}

/// The stated limit L3b (SECURITY.md; `docs/reference/mcp-sdk-daemon.md`): a root replaced
/// while a call runs is not seen. A stand-in `git` first on `rpc`'s `PATH` swaps the root for
/// another directory holding a repository at the same place just before the call's third Git
/// command (after the roots were checked and the repository's directories looked at): the
/// replacement's staged change is served. This pins the limit as stated, so that no sentence
/// broadens "since the server started" to cover a call already running (Vesper, round 1, L1).
#[test]
fn a_root_replaced_during_a_call_is_read_as_stated() {
    let scratch = Scratch::new("review-change-root-in-call");
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    let root = base.join("root");
    staged_repo_at(&root.join("R"), "original.rs");
    let swap = base.join("swap");
    staged_repo_at(&swap.join("R"), "replacement.rs");
    let real = Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    let real = String::from_utf8(real.stdout).unwrap().trim().to_owned();
    assert!(!real.is_empty(), "no git on PATH");
    let stand_in = base.join("bin");
    std::fs::create_dir_all(&stand_in).unwrap();
    let count = base.join("count");
    let script = format!(
        "#!/bin/sh\necho x >> '{count}'\nn=$(wc -l < '{count}')\nif [ $((n)) -eq 3 ]; then mv '{root}' '{away}' && mv '{swap}' '{root}'; fi\nexec '{real}' \"$@\"\n",
        count = count.display(),
        root = root.display(),
        away = base.join("root.away").display(),
        swap = swap.display(),
    );
    std::fs::write(stand_in.join("git"), script).unwrap();
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(stand_in.join("git"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
    }
    let path = format!(
        "{}:{}",
        stand_in.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args(["rpc", "--allow-repo", root.to_str().unwrap()])
        .env("PATH", path)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::Write as _;
        let mut input = child.stdin.take().unwrap();
        writeln!(
            input,
            "{}",
            json!({"jsonrpc": "2.0", "id": 1, "method": "review.change", "params": {"repo": root.join("R"), "selection": "staged"}})
        )
        .unwrap();
    }
    let out = child.wait_with_output().unwrap();
    let answer: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        base.join("root.away").exists(),
        "the stand-in did not swap the root: {answer}"
    );
    assert_eq!(
        answer["result"]["files"][0]["path"], "replacement.rs",
        "the stated limit: a root replaced during a call is read: {answer}"
    );
    let words = |file: &str| -> String {
        let text = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(file),
        )
        .unwrap();
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    assert!(
        words("SECURITY.md").contains("a root replaced while a call runs is not seen (L3b)"),
        "SECURITY.md no longer states the limit this member pins"
    );
    assert!(
        words("docs/reference/mcp-sdk-daemon.md")
            .contains("a root replaced after it, while the call runs, is not seen"),
        "mcp-sdk-daemon.md no longer states the limit this member pins"
    );
}

/// Bug hunt 2026-10-28, H5-03: an untracked nested repository is not captured, and the sealed
/// answer's `acquisition` names it, so an agent knows the review is not the whole change.
#[test]
fn an_omitted_nested_repository_is_named_in_the_acquisition() {
    let r = repo("nested");
    std::fs::create_dir_all(r.0.join("vendor/inner")).unwrap();
    git(&r.0.join("vendor/inner"), &["init", "-q"]);
    std::fs::write(r.0.join("vendor/inner/y.txt"), "y\n").unwrap();
    std::fs::write(r.0.join("new.txt"), "n\n").unwrap();
    let engine = allowing(&[&r.0]);
    let answer = call(
        &engine,
        &json!({"repo": r.0, "selection": "working_tree", "include_untracked": true}),
    )
    .unwrap();
    assert_eq!(
        answer["acquisition"]["omitted_untracked"],
        json!(["vendor/inner/"])
    );
    let staged = call(&engine, &json!({"repo": r.0, "selection": "staged"})).unwrap();
    assert_eq!(staged["acquisition"]["omitted_untracked"], json!([]));
}

/// What `review.change` says of a repository whose Git directory holds a link, a FIFO or a device
/// (lane C2 of 0.11.2, C2.1). Lane T1.4 of 0.11.2 (register KI-119) changed its words only, for the
/// same inputs: old "…holds a symbolic link, a FIFO or a device where Git reads its data (as
/// `git-new-workdir` makes), which this server does not follow" (untrue for a link under `hooks`,
/// which is refused too), new "…holds a symbolic link (as `git-new-workdir` makes), a FIFO or a
/// device, which this server does not read through".
fn link_refusal(sent: &Path) -> String {
    format!(
        "repo {}: the repository's Git directory holds a symbolic link (as `git-new-workdir` makes), a FIFO or a device, which this server does not read through",
        sent.display()
    )
}

/// The three selections, each asked of `repo`.
fn every_selection(
    engine: &Engine,
    repo: &Path,
) -> Vec<Result<Value, deep_diff_forge_daemon::RpcError>> {
    [
        json!({"repo": repo, "selection": "range", "range": "HEAD~1..HEAD"}),
        json!({"repo": repo, "selection": "working_tree"}),
        json!({"repo": repo, "selection": "staged"}),
    ]
    .iter()
    .map(|params| call(engine, params))
    .collect()
}

/// A repository with two commits, a working change and a staged change.
fn two_commits(name: &str) -> Dir {
    let r = repo(name);
    git(&r.0, &["commit", "-qm", "second"]);
    std::fs::write(r.0.join("src/lib.rs"), "fn a() {}\nfn b() {}\nfn c() {}\n").unwrap();
    std::fs::write(r.0.join("sub/x.txt"), "x\ny\n").unwrap();
    git(&r.0, &["add", "sub/x.txt"]);
    r
}

/// Move `rel` of the Git directory `git_dir` to `outside` and put a symbolic link to it in its
/// place: Git, which follows the link, reads the entry from outside the root.
fn move_out(git_dir: &Path, rel: &str, outside: &Path) -> PathBuf {
    let there = outside.join(rel.replace('/', "_"));
    std::fs::rename(git_dir.join(rel), &there).unwrap();
    std::os::unix::fs::symlink(&there, git_dir.join(rel)).unwrap();
    there
}

/// The one file directly under `dir` whose name ends with `suffix`.
fn the_file(dir: &Path, suffix: &str) -> String {
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .find(|name| name.ends_with(suffix))
        .unwrap_or_else(|| panic!("no *{suffix} in {}", dir.display()))
}

/// Lane C2 of 0.11.2, C2.1 (measured on 0.11.1 and C1's build: the outside history in the answer
/// of a range and of a working-tree selection). A repository under the root whose `.git/objects`,
/// `.git/refs` and `.git/packed-refs` are links to a repository outside it is refused for every
/// selection, with one sentence that names no path but the one sent; the same repository
/// without the links is answered for every selection (the control).
#[test]
fn links_inside_the_git_directory_to_another_repository_are_refused() {
    let (inside, outside) = (two_commits("sd1-in"), two_commits("sd1-out"));
    let marker = "SD1_SECRET_IN_OUTSIDE_HISTORY";
    std::fs::write(outside.0.join("secret.txt"), format!("{marker}\n")).unwrap();
    git(&outside.0, &["add", "secret.txt"]);
    git(&outside.0, &["commit", "-qm", marker]);
    git(&outside.0, &["pack-refs", "--all"]);
    let engine = allowing(&[&inside.0]);
    for (n, answer) in every_selection(&engine, &inside.0).into_iter().enumerate() {
        answer.unwrap_or_else(|e| panic!("(control) selection {n} was refused: {}", e.message));
    }
    let git_dir = inside.0.join(".git");
    for rel in ["objects", "refs"] {
        std::fs::remove_dir_all(git_dir.join(rel)).unwrap();
        std::os::unix::fs::symlink(outside.0.join(".git").join(rel), git_dir.join(rel)).unwrap();
    }
    let _ = std::fs::remove_file(git_dir.join("packed-refs"));
    std::os::unix::fs::symlink(
        outside.0.join(".git/packed-refs"),
        git_dir.join("packed-refs"),
    )
    .unwrap();
    for (n, answer) in every_selection(&engine, &inside.0).into_iter().enumerate() {
        let refused = answer.err().unwrap_or_else(|| {
            panic!("selection {n}: links inside the Git directory were followed and answered")
        });
        assert_eq!(
            (refused.code, refused.message.as_str()),
            (INVALID_PARAMS, link_refusal(&inside.0).as_str()),
            "selection {n}"
        );
        assert!(!refused.message.contains(marker));
    }
    // X1 (review of C2 round 2, C2-CL-R2-H1; closing ruling row 1): the common directory under
    // `.git/hooks/c` by `commondir`, its `objects` and `refs` links to the repository outside.
    // Round 2 passed `hooks` by name and so skipped the whole common directory: the outside
    // history was in the range and working-tree answers again. Control: real directories there.
    for link in [false, true] {
        let x1 = two_commits(&format!("x1-{link}"));
        let git_dir = x1.0.join(".git");
        let common = git_dir.join("hooks/c");
        std::fs::remove_dir_all(git_dir.join("hooks")).unwrap();
        std::fs::create_dir_all(&common).unwrap();
        for entry in std::fs::read_dir(&git_dir).unwrap().filter_map(Result::ok) {
            let name = entry.file_name();
            if !["HEAD", "index", "hooks"].contains(&name.to_str().unwrap()) {
                std::fs::rename(entry.path(), common.join(&name)).unwrap();
            }
        }
        std::fs::write(git_dir.join("commondir"), "hooks/c\n").unwrap();
        if link {
            for rel in ["objects", "refs"] {
                std::fs::remove_dir_all(common.join(rel)).unwrap();
                std::os::unix::fs::symlink(outside.0.join(".git").join(rel), common.join(rel))
                    .unwrap();
            }
            // (the outside repository's refs are packed: its `packed-refs` too, as in the
            // member above, so that a look that skips the links answers with its history)
            let _ = std::fs::remove_file(common.join("packed-refs"));
            std::os::unix::fs::symlink(
                outside.0.join(".git/packed-refs"),
                common.join("packed-refs"),
            )
            .unwrap();
        }
        let engine = allowing(&[&x1.0]);
        for (n, answer) in every_selection(&engine, &x1.0).into_iter().enumerate() {
            if link {
                let refused = answer.err().unwrap_or_else(|| {
                    panic!(
                        "X1 selection {n}: a common directory under hooks was followed and answered"
                    )
                });
                assert_eq!(refused.message, link_refusal(&x1.0), "X1 selection {n}");
            } else {
                answer.unwrap_or_else(|e| {
                    panic!("X1 (control) selection {n} was refused: {}", e.message)
                });
            }
        }
    }
}

/// Lane C2 of 0.11.2, C2.1, the members of the adversary's pre-brief: each entry Git reads under
/// the Git directory or the common directory, made a link to the entry moved outside the root
/// (top-level files, a single loose object, a pack and its index, the commit-graph, the
/// multi-pack index, a nested loose ref, a leaf under `logs/`, `info/attributes` and
/// `info/exclude`, a linked tree's `commondir`, `gitdir` and `index`), a FIFO in place of the
/// index, and the working tree's `.git` as a link to a `gitfile`: each is refused for every
/// selection, with the one sentence, and the control of each (the same layout before the change)
/// is answered. An index that is a link is written through by a working-tree read of a
/// stat-dirty file (measured on the base): refused, the file it leads to is not changed. `HEAD` as
/// a link outside is refused by Git itself (its discovery fails), with the discovery sentence.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one fixture per member, each with its control, in the pre-brief's order"
)]
fn each_link_fifo_or_device_git_reads_is_refused() {
    let lone = Scratch::new("look-outside");
    let outside = std::fs::canonicalize(lone.path()).unwrap();
    let mut n = 0;
    let mut member = |what: &str, layout: &dyn Fn(&Dir, &Path)| {
        n += 1;
        let r = two_commits(&format!("look-{n}"));
        let engine = allowing(&[&r.0]);
        for answer in every_selection(&engine, &r.0) {
            answer.unwrap_or_else(|e| panic!("(control) {what}: {}", e.message));
        }
        let away = outside.join(n.to_string());
        std::fs::create_dir(&away).unwrap();
        layout(&r, &away);
        for (s, answer) in every_selection(&engine, &r.0).into_iter().enumerate() {
            let refused = answer
                .err()
                .unwrap_or_else(|| panic!("{what}: selection {s} was answered through the link"));
            assert_eq!(
                (refused.code, refused.message.clone()),
                (INVALID_PARAMS, link_refusal(&r.0)),
                "{what}: selection {s}"
            );
        }
    };
    for rel in [
        "packed-refs",
        "config",
        "shallow",
        "logs/HEAD",
        "info/exclude",
    ] {
        member(rel, &|r, away| {
            let git_dir = r.0.join(".git");
            if rel == "packed-refs" {
                git(&r.0, &["pack-refs", "--all"]);
            }
            if rel == "shallow" {
                std::fs::write(git_dir.join("shallow"), "").unwrap();
            }
            if rel == "info/exclude" && !git_dir.join(rel).exists() {
                std::fs::create_dir_all(git_dir.join("info")).unwrap();
                std::fs::write(git_dir.join(rel), "").unwrap();
            }
            move_out(&git_dir, rel, away);
        });
    }
    member("info/attributes", &|r, away| {
        let there = away.join("attributes");
        std::fs::write(&there, "*.rs -diff\n").unwrap();
        std::fs::create_dir_all(r.0.join(".git/info")).unwrap();
        std::os::unix::fs::symlink(&there, r.0.join(".git/info/attributes")).unwrap();
    });
    member(
        "index, a working-tree read over a stat-dirty file",
        &|r, away| {
            let there = move_out(&r.0.join(".git"), "index", away);
            let before = std::fs::read(&there).unwrap();
            // (`sub/x.txt` is staged as it is: stat-dirty, its content the index's)
            let file = std::fs::File::options()
                .write(true)
                .open(r.0.join("sub/x.txt"))
                .unwrap();
            file.set_modified(
                std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000),
            )
            .unwrap();
            let engine = allowing(&[&r.0]);
            let _ = call(&engine, &json!({"repo": r.0, "selection": "working_tree"}));
            assert_eq!(
                std::fs::read(&there).unwrap(),
                before,
                "a working-tree read wrote the index outside the root through its link"
            );
        },
    );
    member("a FIFO in place of the index", &|r, _| {
        let index = r.0.join(".git/index");
        std::fs::remove_file(&index).unwrap();
        let made = Command::new("mkfifo").arg(&index).status().unwrap();
        assert!(made.success());
    });
    member("a loose object", &|r, away| {
        let blob = String::from_utf8(
            Command::new("git")
                .current_dir(&r.0)
                .args(["rev-parse", "HEAD:src/lib.rs"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        let blob = blob.trim();
        move_out(
            &r.0.join(".git"),
            &format!("objects/{}/{}", &blob[..2], &blob[2..]),
            away,
        );
    });
    for suffix in [".pack", ".idx"] {
        member(suffix, &|r, away| {
            git(&r.0, &["repack", "-q", "-a", "-d"]);
            let pack = r.0.join(".git/objects/pack");
            move_out(
                &r.0.join(".git"),
                &format!("objects/pack/{}", the_file(&pack, suffix)),
                away,
            );
        });
    }
    member("objects/info/commit-graph", &|r, away| {
        git(&r.0, &["commit-graph", "write", "--reachable"]);
        move_out(&r.0.join(".git"), "objects/info/commit-graph", away);
    });
    member("objects/pack/multi-pack-index", &|r, away| {
        git(&r.0, &["repack", "-q", "-a", "-d"]);
        git(&r.0, &["multi-pack-index", "write"]);
        move_out(&r.0.join(".git"), "objects/pack/multi-pack-index", away);
    });
    member("a nested loose ref", &|r, away| {
        git(&r.0, &["update-ref", "refs/heads/deep/er", "HEAD"]);
        move_out(&r.0.join(".git"), "refs/heads/deep/er", away);
    });
    member(
        "the working tree's .git as a link to a gitfile",
        &|r, away| {
            let parked = r.0.join("sub/parked.git");
            std::fs::rename(r.0.join(".git"), &parked).unwrap();
            let gitfile = away.join("gitfile");
            std::fs::write(&gitfile, format!("gitdir: {}\n", parked.display())).unwrap();
            std::os::unix::fs::symlink(&gitfile, r.0.join(".git")).unwrap();
        },
    );
    // a linked working tree under the root: its own records as links
    let tree_member = |what: &str, rel: &'static str| {
        let r = two_commits(&format!("look-wt-{rel}"));
        let tree = r.0.join("sub/wt");
        git(
            &r.0,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "side",
                tree.to_str().unwrap(),
            ],
        );
        std::fs::write(tree.join("src/lib.rs"), "fn linked() {}\n").unwrap();
        let engine = allowing(&[&r.0]);
        let ask = |selection: &str| call(&engine, &json!({"repo": tree, "selection": selection}));
        ask("working_tree").unwrap_or_else(|e| panic!("(control) {what}: {}", e.message));
        let admin = r.0.join(".git/worktrees/wt");
        let away = outside.join(format!("wt-{rel}"));
        std::fs::create_dir(&away).unwrap();
        move_out(&admin, rel, &away);
        for selection in ["working_tree", "staged"] {
            let refused = ask(selection)
                .err()
                .unwrap_or_else(|| panic!("{what}: {selection} was answered through the link"));
            assert_eq!(refused.message, link_refusal(&tree), "{what}: {selection}");
        }
    };
    tree_member("a linked tree's commondir", "commondir");
    tree_member("a linked tree's gitdir", "gitdir");
    tree_member("a linked tree's index", "index");
    // HEAD: Git itself does not follow a link to a file outside its `refs/`
    let r = two_commits("look-head");
    let engine = allowing(&[&r.0]);
    move_out(&r.0.join(".git"), "HEAD", &outside);
    let refused = call(&engine, &json!({"repo": r.0, "selection": "staged"})).unwrap_err();
    assert!(
        refused
            .message
            .contains("Git could not name the repository's directories"),
        "HEAD: {}",
        refused.message
    );
}

/// Lane C2 of 0.11.2, C2.1: the legitimate layouts the look must not refuse are read, each a
/// positive control (a Git directory made apart with `--separate-git-dir` under the root, a
/// linked working tree under it, an absorbed submodule); a `git-new-workdir` layout, whose
/// entries are links, is refused also when every link leads under the root (a compatibility
/// cut, in the CHANGELOG); a Git directory that contains a `reftable/tables.list` entry (a reftable
/// repository, or an ordinary file there) is refused by its own sentence.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one fixture per layout, each answered or refused by its own sentence"
)]
fn layouts_git_makes_are_read_and_links_and_reftable_are_refused() {
    let root = Scratch::new("look-layouts");
    let root = std::fs::canonicalize(root.path()).unwrap();
    let engine = allowing(&[&root]);
    let ask = |repo: &Path, selection: &str| {
        call(&engine, &json!({"repo": repo, "selection": selection}))
    };
    // --separate-git-dir
    let apart = root.join("apart");
    std::fs::create_dir(&apart).unwrap();
    git(
        &apart,
        &[
            "init",
            "-q",
            &format!("--separate-git-dir={}", root.join("apart.git").display()),
        ],
    );
    std::fs::write(apart.join("a.txt"), "a\n").unwrap();
    git(&apart, &["add", "a.txt"]);
    git(&apart, &["commit", "-qm", "a"]);
    std::fs::write(apart.join("a.txt"), "a\nb\n").unwrap();
    for selection in ["working_tree", "staged"] {
        ask(&apart, selection)
            .unwrap_or_else(|e| panic!("separate-git-dir {selection}: {}", e.message));
    }
    // a linked working tree
    let main = root.join("main");
    std::fs::create_dir(&main).unwrap();
    git(&main, &["init", "-q"]);
    std::fs::write(main.join("m.txt"), "m\n").unwrap();
    git(&main, &["add", "m.txt"]);
    git(&main, &["commit", "-qm", "m"]);
    let linked = root.join("linked");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "side",
            linked.to_str().unwrap(),
        ],
    );
    std::fs::write(linked.join("m.txt"), "m\nlinked\n").unwrap();
    ask(&linked, "working_tree").unwrap_or_else(|e| panic!("linked tree: {}", e.message));
    // an absorbed submodule
    let sup = root.join("super");
    std::fs::create_dir(&sup).unwrap();
    git(&sup, &["init", "-q"]);
    std::fs::write(sup.join("t.txt"), "t\n").unwrap();
    git(&sup, &["add", "t.txt"]);
    git(&sup, &["commit", "-qm", "t"]);
    git(
        &sup,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "-q",
            "add",
            main.to_str().unwrap(),
            "mod",
        ],
    );
    git(&sup, &["commit", "-qm", "sub"]);
    assert!(
        sup.join("mod/.git").is_file(),
        "the submodule is not absorbed"
    );
    std::fs::write(sup.join("mod/m.txt"), "m\nin the submodule\n").unwrap();
    for repo in [&sup, &sup.join("mod")] {
        ask(repo, "working_tree").unwrap_or_else(|e| panic!("{}: {}", repo.display(), e.message));
    }
    // git-new-workdir: every entry a link to the repository `main`, under the root
    let workdir = root.join("workdir");
    std::fs::create_dir_all(workdir.join(".git/logs")).unwrap();
    for rel in [
        "config",
        "refs",
        "objects",
        "info",
        "hooks",
        "packed-refs",
        "logs/refs",
    ] {
        if main.join(".git").join(rel).exists() {
            std::os::unix::fs::symlink(main.join(".git").join(rel), workdir.join(".git").join(rel))
                .unwrap();
        }
    }
    std::fs::copy(main.join(".git/HEAD"), workdir.join(".git/HEAD")).unwrap();
    git(&workdir, &["checkout", "-q", "-f", "HEAD"]);
    let refused = ask(&workdir, "working_tree")
        .err()
        .unwrap_or_else(|| panic!("git-new-workdir was answered"));
    assert_eq!(refused.message, link_refusal(&workdir), "git-new-workdir");
    // reftable
    let table = root.join("table");
    std::fs::create_dir(&table).unwrap();
    git(&table, &["init", "-q", "--ref-format=reftable"]);
    std::fs::write(table.join("r.txt"), "r\n").unwrap();
    git(&table, &["add", "r.txt"]);
    git(&table, &["commit", "-qm", "r"]);
    let refused = ask(&table, "working_tree")
        .err()
        .unwrap_or_else(|| panic!("a reftable repository was answered"));
    assert_eq!(
        refused.message,
        format!(
            "repo {}: the repository's Git directory contains a reftable/tables.list entry, which this server does not inspect",
            table.display()
        )
    );
    // (closing ruling row 3, Astra's member; rule 4: old words "the repository keeps its refs in
    // a storage this server does not look into (reftable)", which this member showed untrue: an
    // ordinary file at `.git/reftable/tables.list` in a repository whose refs are in the files
    // backend is refused for the entry, and the words now say only that)
    let marker = root.join("marker");
    std::fs::create_dir(&marker).unwrap();
    git(&marker, &["init", "-q"]);
    std::fs::write(marker.join("m.txt"), "m\n").unwrap();
    git(&marker, &["add", "m.txt"]);
    git(&marker, &["commit", "-qm", "m"]);
    std::fs::create_dir(marker.join(".git/reftable")).unwrap();
    std::fs::write(marker.join(".git/reftable/tables.list"), "").unwrap();
    for selection in ["working_tree", "staged"] {
        let refused = ask(&marker, selection)
            .err()
            .unwrap_or_else(|| panic!("{selection}: a tables.list entry was answered"));
        assert_eq!(
            refused.message,
            format!(
                "repo {}: the repository's Git directory contains a reftable/tables.list entry, which this server does not inspect",
                marker.display()
            )
        );
    }
}

/// A socket at `path`: bound in a scratch directory of a short name and moved there, since a
/// socket's path must fit `sun_path` (107 bytes on Linux, 103 on macOS) and a scratch path under
/// the gate's temp dir did not (the gate of round 2: "path must be shorter than `SUN_LEN`"). The
/// file stays a socket after its listener is gone.
fn socket_at(path: &Path) {
    let short = Scratch::new("sk");
    let bound = short.join("s");
    drop(std::os::unix::net::UnixListener::bind(&bound).unwrap());
    std::fs::rename(&bound, path).unwrap();
}

/// Review of C2 part one, ruling 1: what the look passes. Row 6 (Astra M1): a files-backend
/// repository with a regular file, or an empty directory, named `reftable` in its Git directory
/// is read, as 0.11.1 reads it (only a directory with Git's `tables.list` is the reftable
/// storage). `hooks` as a link to a directory outside the roots, and links inside a real
/// `hooks`, are refused with the link sentence (round 2 answered them; the closing ruling took
/// that exemption out), and no hook runs.
/// Row 3 (Vesper M1): a socket is let through: at `index` Git fails and the answer is Git's
/// failure in DDF's words, no outside byte; elsewhere the repository is read. Row 13
/// (C2-CL-L1): `objects` as a link outside gets the link sentence whether or not the store it
/// leads to has `info/alternates`.
#[test]
fn what_the_look_passes_and_which_sentence_comes_first() {
    let lone = Scratch::new("look-passes-outside");
    let outside = std::fs::canonicalize(lone.path()).unwrap();
    let ran = outside.join("hook-ran");
    for hook in [
        "pre-commit",
        "post-index-change",
        "reference-transaction",
        "post-checkout",
    ] {
        let path = outside.join(hook);
        std::fs::write(
            &path,
            format!("#!/bin/sh\necho {hook} >> {}\n", ran.display()),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
    }
    let answered = |what: &str, layout: &dyn Fn(&Path)| {
        let r = two_commits(&format!("passes-{}", what.replace(' ', "-")));
        layout(&r.0);
        let engine = allowing(&[&r.0]);
        for (n, answer) in every_selection(&engine, &r.0).into_iter().enumerate() {
            answer.unwrap_or_else(|e| panic!("{what}: selection {n} was refused: {}", e.message));
        }
    };
    answered("a regular file named reftable", &|r| {
        std::fs::write(r.join(".git/reftable"), "not a ref storage\n").unwrap();
    });
    answered("an empty directory named reftable", &|r| {
        std::fs::create_dir(r.join(".git/reftable")).unwrap();
    });
    // (closing ruling row 1; rule 4: round 2 answered these two, by its `hooks` exemption, now
    // taken out; 0.11.1 answered them, round 1 refused them, as now)
    let refused = |what: &str, layout: &dyn Fn(&Path)| {
        let r = two_commits(&format!("refused-{}", what.replace(' ', "-")));
        layout(&r.0);
        let engine = allowing(&[&r.0]);
        for (n, answer) in every_selection(&engine, &r.0).into_iter().enumerate() {
            let error = answer
                .err()
                .unwrap_or_else(|| panic!("{what}: selection {n} was answered"));
            assert_eq!(error.message, link_refusal(&r.0), "{what}: selection {n}");
        }
    };
    refused("hooks as a link outside the roots", &|r| {
        let _ = std::fs::remove_dir_all(r.join(".git/hooks"));
        std::os::unix::fs::symlink(&outside, r.join(".git/hooks")).unwrap();
    });
    refused("links inside hooks", &|r| {
        std::fs::create_dir_all(r.join(".git/hooks")).unwrap();
        std::os::unix::fs::symlink(outside.join("pre-commit"), r.join(".git/hooks/pre-commit"))
            .unwrap();
        std::os::unix::fs::symlink(r.join("src/lib.rs"), r.join(".git/hooks/post-index-change"))
            .unwrap();
    });
    assert!(!ran.exists(), "a hook ran");
    answered("a socket elsewhere", &|r| {
        socket_at(&r.join(".git/monitor.sock"));
    });
    let r = two_commits("passes-socket-index");
    std::fs::remove_file(r.0.join(".git/index")).unwrap();
    socket_at(&r.0.join(".git/index"));
    let engine = allowing(&[&r.0]);
    let failed = call(&engine, &json!({"repo": r.0, "selection": "working_tree"})).unwrap_err();
    // (rule 4, C2.8: old, `git diff` was the first Git command to read the index; new, the
    // listing of the index's gitlinks before a working-tree read, `git ls-files`)
    assert_eq!(
        (failed.code, failed.message.as_str()),
        (
            GIT_FAILED,
            "`git ls-files` exited with status 128; Git's own words are not repeated to a client: run the command in the repository to see them"
        ),
        "a socket at index"
    );
    for with_alternates in [false, true] {
        let store = two_commits(&format!("passes-store-{with_alternates}"));
        if with_alternates {
            std::fs::write(
                store.0.join(".git/objects/info/alternates"),
                format!("{}\n", store.0.join(".git/objects").display()),
            )
            .unwrap();
        }
        let r = two_commits(&format!("passes-alternates-{with_alternates}"));
        std::fs::remove_dir_all(r.0.join(".git/objects")).unwrap();
        std::os::unix::fs::symlink(store.0.join(".git/objects"), r.0.join(".git/objects")).unwrap();
        let engine = allowing(&[&r.0]);
        let refused =
            call(&engine, &json!({"repo": r.0, "selection": "working_tree"})).unwrap_err();
        assert_eq!(
            refused.message,
            link_refusal(&r.0),
            "with alternates in the store outside: {with_alternates}"
        );
    }
}

/// A repository outside every root whose last commit adds `secret.txt` holding `marker`.
fn outside_with(name: &str, marker: &str) -> Dir {
    let outside = two_commits(name);
    std::fs::write(outside.0.join("secret.txt"), format!("{marker}\n")).unwrap();
    git(&outside.0, &["add", "secret.txt"]);
    git(&outside.0, &["commit", "-qm", marker]);
    outside
}

/// The commit id `HEAD` names in the repository at `dir`.
fn head_of(dir: &Path) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// Review of C2 part two (Vesper H1, C2P2-CL-H1; ruling 3 row 1): a submodule's Git directory
/// placed under a `hooks` directory, with `objects` and `refs` linked to a repository outside the
/// root. Vesper's form: the superproject's `.git/hooks/sub-git`; the outer look walks it and
/// refuses all three selections (with C2.9's passed `hooks` the working-tree answer carried the
/// outside HEAD). The reviewer's form 2: `sub_b/.git` names `../sub_a/.git/hooks/b`; C2.8 walks
/// it and refuses the working-tree read; staged and range read none of it. Controls: the same
/// layouts with real directories, answered.
#[test]
fn a_submodule_git_directory_under_hooks_is_walked() {
    let outside = outside_with("hooks-sub-outside", "HOOKS_SUB_OUTSIDE_5512");
    let outside_head = head_of(&outside.0);
    let embed = |sup: &Path, name: &str| -> PathBuf {
        let sub = sup.join(name);
        std::fs::create_dir(&sub).unwrap();
        git(&sub, &["init", "-q"]);
        std::fs::write(sub.join("f.txt"), "f\n").unwrap();
        git(&sub, &["add", "f.txt"]);
        git(&sub, &["commit", "-qm", name]);
        git(sup, &["-c", "advice.addEmbeddedRepo=false", "add", name]);
        git(sup, &["commit", "-qm", name]);
        sub
    };
    let link_out = |git_dir: &Path| {
        for entry in ["objects", "refs"] {
            std::fs::remove_dir_all(git_dir.join(entry)).unwrap();
            std::os::unix::fs::symlink(outside.0.join(".git").join(entry), git_dir.join(entry))
                .unwrap();
        }
        std::fs::copy(outside.0.join(".git/HEAD"), git_dir.join("HEAD")).unwrap();
        let _ = std::fs::remove_file(git_dir.join("packed-refs"));
        std::os::unix::fs::symlink(
            outside.0.join(".git/packed-refs"),
            git_dir.join("packed-refs"),
        )
        .unwrap();
    };
    let ask = |engine: &Engine, repo: &Path, selection: &str| {
        let mut params = json!({"repo": repo, "selection": selection, "view": "hunks"});
        if selection == "range" {
            params["range"] = json!("HEAD~1..HEAD");
        }
        call(engine, &params)
    };
    for link in [false, true] {
        // Vesper's form
        let sup = two_commits(&format!("hooks-sub-vesper-{link}"));
        let sub = embed(&sup.0, "m");
        let moved = sup.0.join(".git/hooks/sub-git");
        std::fs::create_dir_all(sup.0.join(".git/hooks")).unwrap();
        std::fs::rename(sub.join(".git"), &moved).unwrap();
        std::fs::write(sub.join(".git"), "gitdir: ../.git/hooks/sub-git\n").unwrap();
        if link {
            link_out(&moved);
        }
        let engine = allowing(&[&sup.0]);
        for selection in ["working_tree", "staged", "range"] {
            let answer = ask(&engine, &sup.0, selection);
            if link {
                let error = answer.err().unwrap_or_else(|| {
                    panic!("Vesper's form, {selection}: a submodule Git directory under hooks was answered")
                });
                assert_eq!(
                    error.message,
                    link_refusal(&sup.0),
                    "Vesper's form, {selection}"
                );
            } else {
                answer.unwrap_or_else(|e| {
                    panic!(
                        "(control) Vesper's form, {selection}: refused: {}",
                        e.message
                    )
                });
            }
        }
        // the reviewer's form 2
        let sup = two_commits(&format!("hooks-sub-form2-{link}"));
        let sub_a = embed(&sup.0, "sub_a");
        let sub_b = embed(&sup.0, "sub_b");
        let b_dir = sub_a.join(".git/hooks/b");
        std::fs::create_dir_all(sub_a.join(".git/hooks")).unwrap();
        std::fs::rename(sub_b.join(".git"), &b_dir).unwrap();
        std::fs::write(sub_b.join(".git"), "gitdir: ../sub_a/.git/hooks/b\n").unwrap();
        if link {
            link_out(&b_dir);
        }
        let engine = allowing(&[&sup.0]);
        for selection in ["working_tree", "staged", "range"] {
            let answer = ask(&engine, &sup.0, selection);
            if link && selection == "working_tree" {
                let error = answer.err().unwrap_or_else(|| {
                    panic!(
                        "form 2, {selection}: a submodule Git directory under hooks was answered"
                    )
                });
                assert_eq!(error.message, submodule_refusal(&sup.0), "form 2");
            } else {
                let answer = answer.unwrap_or_else(|e| {
                    panic!("form 2, {selection} (link {link}): refused: {}", e.message)
                });
                assert!(
                    !answer.to_string().contains(&outside_head),
                    "form 2, {selection}: the outside HEAD is in the answer"
                );
            }
        }
    }
}

/// `selection` of the repository at `repo`, served with `root` allowed, in a thread of its own:
/// `None` when no answer came within 60 s (a read that blocks, as a FIFO's; the thread is left
/// behind and the test fails by name).
fn ask_within(
    root: &Path,
    repo: &Path,
    selection: &str,
) -> Option<Result<Value, deep_diff_forge_daemon::RpcError>> {
    let (root, repo, selection) = (root.to_path_buf(), repo.to_path_buf(), selection.to_owned());
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let engine = allowing(&[&root]);
        let mut params = json!({"repo": repo, "selection": selection, "view": "hunks"});
        if selection == "range" {
            params["range"] = json!("HEAD~1..HEAD");
        }
        let _ = send.send(call(&engine, &params));
    });
    receive
        .recv_timeout(std::time::Duration::from_secs(60))
        .ok()
}

/// A superproject under its own root with a checked-out embedded submodule `m` whose Git
/// directory was moved to `<sup>/gd` (inside the root), and a link `<sup>/gd-out` to the Git
/// directory of `outside`. Returns the superproject and `m`.
fn moved_submodule(name: &str, outside: &Path) -> (Dir, PathBuf) {
    let sup = two_commits(name);
    let sub = sup.0.join("m");
    std::fs::create_dir(&sub).unwrap();
    git(&sub, &["init", "-q"]);
    std::fs::write(sub.join("f.txt"), "f\n").unwrap();
    git(&sub, &["add", "f.txt"]);
    git(&sub, &["commit", "-qm", "m"]);
    git(&sup.0, &["-c", "advice.addEmbeddedRepo=false", "add", "m"]);
    git(&sup.0, &["commit", "-qm", "m"]);
    std::fs::rename(sub.join(".git"), sup.0.join("gd")).unwrap();
    std::os::unix::fs::symlink(outside.join(".git"), sup.0.join("gd-out")).unwrap();
    (sup, sub)
}

/// Review of part two, C2P2-CL-H2 (ruling 3 row 2): a submodule's `.git` file and a `commondir`
/// file are read exactly as Git reads them, or the working-tree read is refused. Git keeps a
/// final space or tab as part of the path and strips only final `\n` and `\r`; a trimmed read
/// took `gitdir: ../gd \n`, where `gd ` is a link outside, for the clean `gd`. The trailing space
/// and tab members (their names links outside) and the long member are refused (working tree;
/// the outside HEAD in no answer; staged and range answered), beside a plain-named control
/// (`gd-out`, outside: refused) and a clean control (answered). The long member is about 4,100
/// bytes whose first 4,096 name the clean directory and whose whole names the outside one: a
/// prefix read is not enough (its path is refused whole: 4,096 bytes or more). Rule 4, lane C2.8b
/// (KI-044): the carriage-return and two-final-newline members name the clean directory as Git
/// reads them (every final `\n` and `\r` dropped): old refused, new answered.
#[test]
fn a_submodules_git_file_and_commondir_are_read_exactly_or_refused() {
    let outside = outside_with("exact-outside", "EXACT_OUTSIDE_7733");
    let outside_head = head_of(&outside.0);
    // `../gd` and five "/." to a length past 4,096, then back out to `gd-out`
    let long = |lead: &str| {
        let mut text = lead.to_owned();
        while text.len() < 4100 {
            text.push_str("/.");
        }
        text.push_str("/../gd-out\n");
        assert!(text.len() > 4096 && text.len() < 5000);
        text
    };
    let gitfile_forms: [(&str, String, Option<&str>); 7] = [
        ("clean", "gitdir: ../gd\n".to_owned(), None),
        (
            "plain-named outside",
            "gitdir: ../gd-out\n".to_owned(),
            None,
        ),
        ("trailing space", "gitdir: ../gd \n".to_owned(), Some("gd ")),
        ("trailing tab", "gitdir: ../gd\t\n".to_owned(), Some("gd\t")),
        ("carriage return", "gitdir: ../gd\r\n".to_owned(), None),
        ("two final newlines", "gitdir: ../gd\n\n".to_owned(), None),
        ("long", long("gitdir: ../gd"), None),
    ];
    for (n, (form, text, link)) in gitfile_forms.iter().enumerate() {
        let (sup, sub) = moved_submodule(&format!("exact-gitfile-{n}"), &outside.0);
        if let Some(link) = link {
            std::os::unix::fs::symlink(outside.0.join(".git"), sup.0.join(link)).unwrap();
        }
        std::fs::write(sub.join(".git"), text).unwrap();
        exact_member(
            &sup.0,
            &format!(".git file, {form}"),
            matches!(*form, "clean" | "carriage return" | "two final newlines"),
            &outside_head,
        );
    }
    // `commondir` in the submodule's own Git directory (`m/.git` a directory): `.` names that
    // directory itself; its forms as above, the long one leading from `.`
    let commondir_forms: [(&str, String, Option<&str>); 7] = [
        ("clean", ".\n".to_owned(), None),
        ("plain-named outside", "../../gd-out\n".to_owned(), None),
        ("trailing space", ". \n".to_owned(), Some(". ")),
        ("trailing tab", ".\t\n".to_owned(), Some(".\t")),
        ("carriage return", ".\r\n".to_owned(), None),
        ("two final newlines", ".\n\n".to_owned(), None),
        (
            "long",
            long(".").replace("/../gd-out", "/../../gd-out"),
            None,
        ),
    ];
    for (n, (form, text, link)) in commondir_forms.iter().enumerate() {
        let (sup, sub) = moved_submodule(&format!("exact-commondir-{n}"), &outside.0);
        std::fs::rename(sup.0.join("gd"), sub.join(".git")).unwrap();
        if let Some(link) = link {
            std::os::unix::fs::symlink(outside.0.join(".git"), sub.join(".git").join(link))
                .unwrap();
        }
        std::fs::write(sub.join(".git/commondir"), text).unwrap();
        exact_member(
            &sup.0,
            &format!("commondir, {form}"),
            matches!(*form, "clean" | "carriage return" | "two final newlines"),
            &outside_head,
        );
    }
}

/// One member of the exact-read test: the working tree answered (`clean`) or refused with the
/// submodule sentence; staged and range answered; the outside HEAD in no answer.
fn exact_member(sup: &Path, what: &str, clean: bool, outside_head: &str) {
    for selection in ["working_tree", "staged", "range"] {
        let answer = ask_within(sup, sup, selection)
            .unwrap_or_else(|| panic!("{what}, {selection}: no answer within 60 s"));
        if selection == "working_tree" && !clean {
            let error = answer
                .err()
                .unwrap_or_else(|| panic!("{what}: the working tree was answered"));
            assert_eq!(error.message, submodule_refusal(sup), "{what}");
        } else {
            let answer =
                answer.unwrap_or_else(|e| panic!("{what}, {selection}: refused: {}", e.message));
            assert!(
                !answer.to_string().contains(outside_head),
                "{what}, {selection}: the outside HEAD is in the answer"
            );
        }
    }
}

/// Review of part two, Astra A3-M6 and C2P2-CL-M1 (ruling 3 row 3): nothing under a submodule's
/// Git directory is opened before that directory is known to lie under a root, and nothing
/// that is not a regular file is read. A FIFO at `<m>/.git/commondir` (inside the root) had a
/// working-tree read wait with no end; a link at `commondir` to a regular file outside; a
/// `.git` file naming a Git directory outside the roots whose `commondir` is a FIFO (a hang would
/// show a read outside). Each refused at once (the test's own 60 s bound, never a margin).
#[test]
fn a_submodules_commondir_is_read_only_as_a_bounded_regular_file_inside_the_roots() {
    let outside = outside_with("fifo-cd-outside", "FIFO_CD_OUTSIDE_8844");
    let mkfifo = |path: &Path| {
        let made = Command::new("mkfifo").arg(path).status().unwrap();
        assert!(made.success());
    };
    let (sup, sub) = moved_submodule("fifo-cd-inside", &outside.0);
    std::fs::rename(sup.0.join("gd"), sub.join(".git")).unwrap();
    mkfifo(&sub.join(".git/commondir"));
    let error = ask_within(&sup.0, &sup.0, "working_tree")
        .unwrap_or_else(|| panic!("a FIFO at commondir was opened: no answer within 60 s"))
        .err()
        .unwrap_or_else(|| panic!("a FIFO at commondir was answered"));
    assert_eq!(
        error.message,
        submodule_refusal(&sup.0),
        "a FIFO at commondir"
    );

    let (sup, sub) = moved_submodule("link-cd", &outside.0);
    std::fs::rename(sup.0.join("gd"), sub.join(".git")).unwrap();
    std::fs::write(outside.0.join("cd-target"), ".\n").unwrap();
    std::os::unix::fs::symlink(outside.0.join("cd-target"), sub.join(".git/commondir")).unwrap();
    let error = ask_within(&sup.0, &sup.0, "working_tree")
        .unwrap_or_else(|| panic!("a link at commondir: no answer within 60 s"))
        .err()
        .unwrap_or_else(|| panic!("a link at commondir to a file outside was answered"));
    assert_eq!(
        error.message,
        submodule_refusal(&sup.0),
        "a link at commondir"
    );

    let far = two_commits("fifo-cd-far");
    mkfifo(&far.0.join(".git/commondir"));
    let (sup, sub) = moved_submodule("fifo-cd-outside-dir", &outside.0);
    std::fs::write(
        sub.join(".git"),
        format!("gitdir: {}\n", far.0.join(".git").display()),
    )
    .unwrap();
    let error = ask_within(&sup.0, &sup.0, "working_tree")
        .unwrap_or_else(|| {
            panic!("a commondir under a Git directory outside the roots was opened: no answer within 60 s")
        })
        .err()
        .unwrap_or_else(|| panic!("a Git directory outside the roots was answered"));
    assert_eq!(
        error.message,
        submodule_refusal(&sup.0),
        "a Git directory outside"
    );
}

/// The output budget of C2.8's `git ls-files --stage -z` (64 MiB) until lane STREAM read it as a stream.
const LISTING_BUDGET: usize = 64 * 1024 * 1024;

/// The longest whole path, in bytes, a fixture of this file makes: macOS allows 1,024 bytes for
/// a path and 255 for a component, Linux 4,096 and 255. Lane C2's first fixture made paths of
/// about 3,900 bytes, which macOS refused ("File name too long"; CI of `bd85e59e`, register
/// KI-251).
const PATH_MOST: usize = 1000;

/// What `git ls-files --stage -z` lists for one stage-0 gitlink on a path of `path` bytes:
/// `160000 <40 hex> 0<TAB><path><NUL>`.
const fn listed_bytes(path: usize) -> usize {
    "160000 ".len() + 40 + " 0\t".len() + path + 1
}

/// The directory, relative to `root`, under which [`many_gitlinks`] puts its gitlinks: as many
/// components of 240 bytes as keep each gitlink's whole path (`root` included, the gate's long
/// temporary directory with it) within [`PATH_MOST`]; under a temporary root so long that not one
/// such component fits, one shorter component (more gitlinks then make the same listing). A root
/// that leaves fewer than 16 bytes is refused, naming the ceiling for the canonical fixture
/// repository path (975 bytes), not for TMPDIR, under which the test makes that repository.
fn long_prefix(root: &Path) -> String {
    let used = root.as_os_str().len() + "/".len() + "/m000000".len();
    let left = PATH_MOST
        .checked_sub(used)
        .filter(|left| *left >= 16)
        .unwrap_or_else(|| {
            panic!(
                "the fixture repository {} ({} bytes) leaves fewer than 16 of the {PATH_MOST} bytes a path of this fixture may have. The canonical fixture repository path must be at most {} bytes. Choose a shorter TMPDIR to leave room for the generated repository directory.",
                root.display(),
                root.as_os_str().len(),
                PATH_MOST - "/".len() - "/m000000".len() - 16
            )
        });
    if left >= 240 {
        vec!["x".repeat(240); (left + 1) / 241].join("/")
    } else {
        "x".repeat(left)
    }
}

/// A repository under its own root whose index records stage-0 gitlinks on long paths, each
/// with an empty directory checked out where it lies, as many as make `git ls-files --stage -z`
/// list `permille` thousandths of [`LISTING_BUDGET`] (rounded up to a whole gitlink). Built with
/// `update-index --index-info` (Vesper's fixture, review of part two round 2, M1). Returns the
/// repository and the bytes the listing holds.
fn many_gitlinks(name: &str, permille: usize) -> (Dir, usize) {
    use std::io::Write as _;
    let r = repo(name);
    git(&r.0, &["commit", "-qm", "staged"]);
    let out = Command::new("git")
        .current_dir(&r.0)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    let id = String::from_utf8(out.stdout).unwrap().trim().to_owned();
    assert_eq!(id.len(), 40, "a SHA-1 repository: {id}");
    let prefix = long_prefix(&r.0);
    let record = listed_bytes(prefix.len() + "/m000000".len());
    let count = (LISTING_BUDGET * permille).div_ceil(1000 * record);
    let mut records = Vec::new();
    for n in 0..count {
        records.extend_from_slice(format!("160000 {id}\t{prefix}/m{n:06}").as_bytes());
        records.push(0);
    }
    let mut child = Command::new("git")
        .current_dir(&r.0)
        .args(["update-index", "-z", "--index-info"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&records).unwrap();
    assert!(child.wait().unwrap().success());
    git(&r.0, &["commit", "-qm", "many gitlinks"]);
    let base = r.0.join(&prefix);
    std::fs::create_dir_all(&base).unwrap();
    for n in 0..count {
        let made = base.join(format!("m{n:06}"));
        assert!(made.as_os_str().len() <= PATH_MOST, "{}", made.display());
        std::fs::create_dir(made).unwrap();
    }
    // (stage-0 entries of the repository's own files are listed too, a few hundred bytes)
    (r, count * record)
}

/// Lane STREAM (KI-045), which changes the outcome pinned by review of part two round 2, Vesper
/// M1 (ruling 4 row 1): a working-tree read lists the whole index with C2.8's `git ls-files
/// --stage`, now read as a stream that keeps the gitlinks only. Gitlinks on long paths whose
/// listing is about 5 % over 64 MiB were refused with "Git output exceeds the 67108864-byte
/// budget" (old outcome, at `b2f5f051`); they are answered now (new outcome), as 0.11.1 and part
/// one answered them, and as many as make it about 7 % under are answered as before (with no file:
/// each gitlink's empty directory is checked out). Every path is at most 1,000 bytes (macOS allows
/// 1,024); the member passes on Linux, and macOS is shown only by a run there (register KI-251:
/// the first fixture's paths of about 3,900 bytes were refused on macOS).
#[test]
fn a_working_tree_index_listing_over_64_mib_is_answered() {
    for (name, permille) in [("listing-under", 930), ("listing-over", 1050)] {
        let (r, listed) = many_gitlinks(name, permille);
        assert_eq!(
            listed > LISTING_BUDGET,
            permille > 1000,
            "{name}: {listed} bytes listed"
        );
        let engine = allowing(&[&r.0]);
        let answer = call(&engine, &json!({"repo": r.0, "selection": "working_tree"}))
            .unwrap_or_else(|e| panic!("{name}: the listing was refused: {}", e.message));
        assert_eq!(answer["files"], json!([]), "{name}: answered with changes");
        if permille > 1000 {
            // a gitlink listed after the first 64 MiB, its Git directory outside the root: the
            // stream reads to the listing's end, and this one is looked at and refused
            let outside = outside_with("listing-over-outside", "LISTING_OVER_OUTSIDE");
            let last = embedded_at(&r.0, "zz");
            std::fs::remove_dir_all(last.join(".git")).unwrap();
            std::fs::write(
                last.join(".git"),
                format!("gitdir: {}\n", outside.0.join(".git").display()),
            )
            .unwrap();
            let refused = call(&engine, &json!({"repo": r.0, "selection": "working_tree"}))
                .err()
                .unwrap_or_else(|| panic!("{name}: the gitlink after 64 MiB was not looked at"));
            assert_eq!(refused.message, submodule_refusal(&r.0), "{name}");
        }
    }
}

/// C2.8c (review of part two round 2, C2P2-CL-R2-M1; ruling 4 row 2), narrowed by C2.8b (KI-042):
/// nothing where a gitlink's link leads is looked at by the server. The reviewer's four targets
/// of a link at the entry itself (a repository outside; a directory with no `.git`; a directory
/// whose `.git` file names a clean Git directory under the root; a directory with a FIFO at
/// `.git`) and a dangling link: answered as the acquisition answers them (old: refused, since
/// C2.8c; new: answered, since C2.8b; 0.11.1 answered): Git reads such a gitlink as a type change,
/// `lstat`s the entry and reads the link's text, and opens nothing through it (measured with Git
/// 2.56.1, lane C2.8b `out/c28b-trace-m1.txt` T3 to T6, the FIFO never opened). A link in a
/// component above the gitlink stays refused (Git opens `<component>/.gitattributes` through it:
/// T7b). No outside HEAD in any answer; staged and range answered, except a range that compares the
/// gitlink under a link to outside (lane C2.10, KI-297: old answered, as 0.11.1 did, Git having
/// opened `<p>/.gitattributes` outside; new refused with the link-on-the-way sentence). Control:
/// the plain checked-out gitlink, answered.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one member per link target, each read with all three selections"
)]
fn a_gitlink_entry_that_is_a_link_is_answered_and_one_under_a_link_refused() {
    let outside = outside_with("linkentry-outside", "LINKENTRY_OUTSIDE_3391");
    let outside_head = head_of(&outside.0);
    let elsewhere = Scratch::new("linkentry-targets");
    let elsewhere = std::fs::canonicalize(elsewhere.path()).unwrap();
    for (n, form) in [
        "control",
        "a repository",
        "no `.git`",
        "a `.git` file naming a clean directory",
        "a `.git` file naming the outside repository",
        "a FIFO at `.git`",
        "a dangling link",
        "a link above the gitlink",
    ]
    .into_iter()
    .enumerate()
    {
        let sup = two_commits(&format!("linkentry-{n}"));
        let parent = sup.0.join("p");
        std::fs::create_dir(&parent).unwrap();
        let sub = parent.join("m");
        std::fs::create_dir(&sub).unwrap();
        git(&sub, &["init", "-q"]);
        std::fs::write(sub.join("f.txt"), "f\n").unwrap();
        git(&sub, &["add", "f.txt"]);
        git(&sub, &["commit", "-qm", "m"]);
        git(
            &sup.0,
            &["-c", "advice.addEmbeddedRepo=false", "add", "p/m"],
        );
        git(&sup.0, &["commit", "-qm", "m"]);
        let target = elsewhere.join(format!("t{n}"));
        match form {
            "control" => {}
            "a repository" => {
                std::fs::remove_dir_all(&sub).unwrap();
                std::os::unix::fs::symlink(&outside.0, &sub).unwrap();
            }
            "no `.git`" => {
                std::fs::create_dir(&target).unwrap();
                std::fs::remove_dir_all(&sub).unwrap();
                std::os::unix::fs::symlink(&target, &sub).unwrap();
            }
            "a `.git` file naming a clean directory" => {
                std::fs::create_dir(&target).unwrap();
                std::fs::rename(sub.join(".git"), sup.0.join("gd")).unwrap();
                std::fs::write(
                    target.join(".git"),
                    format!("gitdir: {}\n", sup.0.join("gd").display()),
                )
                .unwrap();
                std::fs::remove_dir_all(&sub).unwrap();
                std::os::unix::fs::symlink(&target, &sub).unwrap();
            }
            "a `.git` file naming the outside repository" => {
                // (round 2 row 10: a server that read `<entry>/.git` through the link would reach
                // the outside repository; the control shows plain Git does from the target)
                std::fs::create_dir(&target).unwrap();
                std::fs::write(
                    target.join(".git"),
                    format!("gitdir: {}\n", outside.0.join(".git").display()),
                )
                .unwrap();
                assert_eq!(
                    head_of(&target),
                    outside_head,
                    "(control) plain Git does not read the outside HEAD from the target"
                );
                std::fs::remove_dir_all(&sub).unwrap();
                std::os::unix::fs::symlink(&target, &sub).unwrap();
            }
            "a FIFO at `.git`" => {
                std::fs::create_dir(&target).unwrap();
                let made = Command::new("mkfifo")
                    .arg(target.join(".git"))
                    .status()
                    .unwrap();
                assert!(made.success());
                std::fs::remove_dir_all(&sub).unwrap();
                std::os::unix::fs::symlink(&target, &sub).unwrap();
            }
            "a dangling link" => {
                std::fs::remove_dir_all(&sub).unwrap();
                std::os::unix::fs::symlink(elsewhere.join("nothing-here"), &sub).unwrap();
            }
            _ => {
                std::fs::rename(&parent, &target).unwrap();
                std::os::unix::fs::symlink(&target, &parent).unwrap();
            }
        }
        for selection in ["working_tree", "staged", "range"] {
            let answer = ask_within(&sup.0, &sup.0, selection)
                .unwrap_or_else(|| panic!("{form}, {selection}: no answer within 60 s"));
            if selection == "working_tree" && form == "a link above the gitlink" {
                let error = answer
                    .err()
                    .unwrap_or_else(|| panic!("{form}: a working-tree read was answered"));
                assert_eq!(error.message, submodule_refusal(&sup.0), "{form}");
            } else if selection == "working_tree" && form != "control" {
                answer.unwrap_or_else(|e| {
                    panic!(
                        "C2.8b, {form}: the working-tree read was refused: {}",
                        e.message
                    )
                });
                answered_as_the_acquisition(
                    &sup.0,
                    form,
                    "p/m",
                    (&outside_head, "LINKENTRY_OUTSIDE_3391"),
                );
            } else if selection == "range" && form == "a link above the gitlink" {
                let error = answer
                    .err()
                    .unwrap_or_else(|| panic!("{form}: a range read was answered"));
                assert_eq!(error.message, way_refusal(&sup.0), "{form}");
            } else {
                let answer = answer
                    .unwrap_or_else(|e| panic!("{form}, {selection}: refused: {}", e.message));
                assert!(
                    !answer.to_string().contains(&outside_head),
                    "{form}, {selection}: the outside HEAD is in the answer"
                );
            }
        }
    }
}

/// Ruling 4 row 4 (Astra A4-M1): a submodule Git directory that requires a separate walk and
/// contains a `reftable/tables.list` entry refuses the working-tree review (an embedded
/// submodule whose refs are in reftable); an absorbed submodule under an already walked
/// directory can be answered (the same submodule's Git directory moved under the
/// superproject's `.git/modules`, named by a `.git` file).
#[test]
fn a_reftable_submodule_is_refused_where_it_needs_a_walk_and_answered_where_absorbed() {
    for absorbed in [false, true] {
        let sup = two_commits(&format!("reftable-sub-{absorbed}"));
        let sub = sup.0.join("m");
        std::fs::create_dir(&sub).unwrap();
        git(&sub, &["init", "-q", "--ref-format=reftable"]);
        std::fs::write(sub.join("f.txt"), "f\n").unwrap();
        git(&sub, &["add", "f.txt"]);
        git(&sub, &["commit", "-qm", "m"]);
        git(&sup.0, &["-c", "advice.addEmbeddedRepo=false", "add", "m"]);
        git(&sup.0, &["commit", "-qm", "m"]);
        if absorbed {
            std::fs::create_dir_all(sup.0.join(".git/modules")).unwrap();
            std::fs::rename(sub.join(".git"), sup.0.join(".git/modules/m")).unwrap();
            std::fs::write(sub.join(".git"), "gitdir: ../.git/modules/m\n").unwrap();
        }
        let engine = allowing(&[&sup.0]);
        let answer = call(
            &engine,
            &json!({"repo": sup.0, "selection": "working_tree"}),
        );
        if absorbed {
            answer.unwrap_or_else(|e| {
                panic!("an absorbed reftable submodule was refused: {}", e.message)
            });
        } else {
            let error = answer
                .err()
                .unwrap_or_else(|| panic!("an embedded reftable submodule was answered"));
            assert_eq!(error.message, submodule_refusal(&sup.0));
        }
    }
}

/// What `review.change` says of a repository with a submodule whose Git directory it could not
/// verify (lane C2 of 0.11.2, C2.8; rule 4, review of part two, ruling 3 row 4: old "a
/// checked-out submodule's Git directory lies outside the allowed roots, holds a symbolic link, a
/// FIFO or a device, or could not be looked through within this server's bounds, and a
/// working-tree read would read through it", which claimed what the code had not established;
/// rule 4 again, ruling 4 row 4: old "this server could not verify a submodule's Git directory, so
/// it does not read the working tree: the directory must lie under the allowed roots, …", whose
/// reftable rule was not general).
fn submodule_refusal(sent: &Path) -> String {
    format!(
        "repo {}: This server could not establish that the working-tree paths Git may treat as repositories satisfy its allowed-root checks, so it refuses this working-tree review.",
        sent.display()
    )
}

/// Lane C2 of 0.11.2, C2.8 (review of C2 part one, C2-CL-H2; ruling 1 row 2): a working-tree
/// read carried the commit id of a checked-out submodule's HEAD, read through the submodule's
/// own Git directory, also where that lay outside the allowed roots (0.9.0 to 0.11.1 and part one,
/// measured; part one's limit test held it). Now each checked-out submodule's Git directory is
/// looked at first: outside the roots (a gitfile, a link) or holding links (inner links to an
/// outside store) the working-tree read is refused with one sentence and no outside byte; staged
/// and range reads, which read none of it, are answered as before. Inside members answered with
/// the submodule's HEAD as on 0.11.1: absorbed (`git submodule add`), embedded, a gitfile and a
/// link to a Git directory under the root; a gitlink not checked out; a FIFO at `.git` refused.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one member per layout, each read with all three selections"
)]
fn a_submodules_own_git_directory_is_looked_at_before_a_working_tree_read() {
    let outside = outside_with("gitlink-outside", "GITLINK_OUTSIDE_4411");
    let outside_head = head_of(&outside.0);
    for form in [
        "embedded",
        "absorbed",
        "gitfile inside",
        "link inside",
        "not checked out",
        "gitfile",
        "link",
        "inner links",
        "fifo",
    ] {
        let sup = two_commits(&format!("gitlink-{}", form.replace(' ', "-")));
        let sub = sup.0.join("m");
        std::fs::create_dir(&sub).unwrap();
        git(&sub, &["init", "-q"]);
        std::fs::write(sub.join("f.txt"), "f\n").unwrap();
        git(&sub, &["add", "f.txt"]);
        git(&sub, &["commit", "-qm", "m"]);
        git(&sup.0, &["-c", "advice.addEmbeddedRepo=false", "add", "m"]);
        git(&sup.0, &["commit", "-qm", "gitlink"]);
        // (the inside forms: a Git directory under the root, the second repository at the root)
        let inside = sup.0.join("inside");
        let marker = match form {
            "embedded" => {
                std::fs::write(sub.join("f.txt"), "g\n").unwrap();
                git(&sub, &["commit", "-qam", "m2"]);
                Some(head_of(&sub))
            }
            "absorbed" => {
                // (as `git submodule absorbgitdirs` leaves it: the Git directory under the
                // superproject's `.git/modules`, named by a gitfile)
                std::fs::create_dir_all(sup.0.join(".git/modules")).unwrap();
                std::fs::rename(sub.join(".git"), sup.0.join(".git/modules/m")).unwrap();
                std::fs::write(sub.join(".git"), "gitdir: ../.git/modules/m\n").unwrap();
                std::fs::write(sub.join("f.txt"), "g\n").unwrap();
                git(&sub, &["commit", "-qam", "m2"]);
                Some(head_of(&sub))
            }
            "gitfile inside" | "link inside" => {
                std::fs::rename(sub.join(".git"), &inside).unwrap();
                if form == "link inside" {
                    std::os::unix::fs::symlink(&inside, sub.join(".git")).unwrap();
                } else {
                    std::fs::write(sub.join(".git"), format!("gitdir: {}\n", inside.display()))
                        .unwrap();
                }
                std::fs::write(sub.join("f.txt"), "g\n").unwrap();
                git(&sub, &["commit", "-qam", "m2"]);
                Some(head_of(&sub))
            }
            "not checked out" => {
                std::fs::remove_dir_all(&sub).unwrap();
                std::fs::create_dir(&sub).unwrap();
                None
            }
            "gitfile" => {
                std::fs::remove_dir_all(sub.join(".git")).unwrap();
                std::fs::write(
                    sub.join(".git"),
                    format!("gitdir: {}\n", outside.0.join(".git").display()),
                )
                .unwrap();
                None
            }
            "link" => {
                std::fs::remove_dir_all(sub.join(".git")).unwrap();
                std::os::unix::fs::symlink(outside.0.join(".git"), sub.join(".git")).unwrap();
                None
            }
            "inner links" => {
                for entry in ["objects", "refs"] {
                    std::fs::remove_dir_all(sub.join(".git").join(entry)).unwrap();
                    std::os::unix::fs::symlink(
                        outside.0.join(".git").join(entry),
                        sub.join(".git").join(entry),
                    )
                    .unwrap();
                }
                std::fs::copy(outside.0.join(".git/HEAD"), sub.join(".git/HEAD")).unwrap();
                None
            }
            _ => {
                std::fs::remove_dir_all(sub.join(".git")).unwrap();
                let made = Command::new("mkfifo")
                    .arg(sub.join(".git"))
                    .status()
                    .unwrap();
                assert!(made.success());
                None
            }
        };
        let engine = allowing(&[&sup.0]);
        let ask = |selection: &str| {
            let mut params = json!({"repo": sup.0, "selection": selection, "view": "hunks"});
            if selection == "range" {
                params["range"] = json!("HEAD~1..HEAD");
            }
            call(&engine, &params)
        };
        let refused = matches!(form, "gitfile" | "link" | "inner links" | "fifo");
        let worktree = ask("working_tree");
        if refused {
            let error = worktree
                .err()
                .unwrap_or_else(|| panic!("{form}: a working-tree read was answered"));
            assert_eq!(error.message, submodule_refusal(&sup.0), "{form}");
            assert!(!error.message.contains(&outside_head), "{form}");
        } else {
            let answer = worktree.unwrap_or_else(|e| panic!("{form}: refused: {}", e.message));
            if let Some(marker) = &marker {
                assert!(
                    answer.to_string().contains(marker.as_str()),
                    "{form}: the submodule's HEAD is not in the answer as on 0.11.1"
                );
            }
        }
        for selection in ["staged", "range"] {
            let answer = ask(selection).unwrap_or_else(|e| {
                panic!("{form}: a {selection} read was refused: {}", e.message)
            });
            assert!(
                !answer.to_string().contains(&outside_head),
                "{form}: a {selection} read carried the outside HEAD"
            );
        }
    }
}

/// A checked-out embedded submodule at `rel` (a path under `sup`, its directories made), committed
/// as a gitlink of `sup`. Returns its directory.
fn embedded_at(sup: &Path, rel: &str) -> PathBuf {
    let sub = sup.join(rel);
    std::fs::create_dir_all(&sub).unwrap();
    git(&sub, &["init", "-q"]);
    std::fs::write(sub.join("f.txt"), "f\n").unwrap();
    git(&sub, &["add", "f.txt"]);
    git(&sub, &["commit", "-qm", rel]);
    git(sup, &["-c", "advice.addEmbeddedRepo=false", "add", rel]);
    git(sup, &["commit", "-qm", rel]);
    sub
}

/// Lane C2.8b of 0.11.2, the first step of its brief: every form a working-tree read must still
/// refuse, written before any of the forms the package answers, green on the base `1327e556` and
/// in every commit of the package. A form answered later must not switch the look off for these,
/// nor for another gitlink of the same index (the members with a second gitlink `z`: one benign
/// form at `m`, a Git directory outside at `z`, `m` first in the index's order).
///
/// Members (each with an outside repository whose HEAD and marker must be in no answer):
/// a `.git` file naming an outside Git directory (no-leak canary's submodule member); a `.git`
/// link to one; `objects` and `refs` linked outside; a `commondir` naming an outside directory;
/// a `commondir` that is a link to a file outside; a FIFO at `.git`, in the Git directory, at
/// `commondir`, at the gitlink's entry and as a component above it; a symbolic link in a
/// component above the gitlink, also where nothing is checked out where it leads (Git opens
/// `<component>/.gitattributes` through it, measured with Git 2.56.1: lane C2.8b,
/// `out/c28b-trace-m1.txt` T7b); a regular file at `m` and a
/// symbolic link at `m`, each beside a gitfile outside at `z`; a `.git` file whose path holds a
/// NUL (Git ends the path there), whose joined path is 4,096 bytes or more, or which is larger
/// than 1 MiB; a final space in a `.git` file's or a `commondir`'s path where that name is a
/// link outside; a `.git` that is a link to a `.git` file outside the roots, and one inside
/// them (Git reads two different directories through it, measured: T-form G7); an embedded
/// submodule whose refs are in reftable. Round 2 (ruling 1 rows 4, 5, 6, 7, 9): a `.git` file whose
/// first line names a directory inside and whose whole name, a line end in it, leads outside (a
/// reader that stops at the first line end would answer: the reviewer's Y1); a `.git` file naming
/// an outside Git directory whose `commondir` lies under the root (B11: only the Git directory's own
/// roots check refuses it); a `.git` file of 1 MiB and one byte; a `commondir` through a regular file
/// and `..` (Git resolves it component by component; this server's walk refuses it);
/// the forms the list "Changed from 0.11.1" names: a `.git` file not beginning `gitdir: ` (a byte
/// order mark, empty, one byte), naming nothing, naming a path that does not exist or a regular
/// file; a `commondir` of line ends only; a socket at `.git`; an unreadable directory above the
/// gitlink. Lane C2.8m (KI-323): the siblings of the `..` form (a regular file, `..` and `..`; a
/// directory, `..`, a regular file and `..`; a name that does not exist and `..`; a `.git` file
/// through a regular file and `..`), each refused on every system by this server's walk, and a
/// `commondir` through a link and `..` that leads outside (Git takes the link before the `..`; a
/// reading that took `lnk/..` by its text would land on a store under the root). Every member
/// is asked and the differences are reported together at the end. The assertion is the
/// refusal's code and sentence, the whole of the answer.
///
/// Not members: a device (making one needs a privilege the tests do not have; the look refuses
/// any entry that is not a directory, a regular file or a socket); and the concurrent limit: an
/// entry that is a regular file when the look runs and a directory whose `.git` leads outside
/// when Git runs is read (`SECURITY.md`, L3b), which no static member can show.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one member per form that stays refused, built in place"
)]
fn what_a_working_tree_read_still_refuses_among_submodule_forms() {
    let outside = outside_with("still-outside", "STILL_OUTSIDE_6120");
    let elsewhere = Scratch::new("still-elsewhere");
    let elsewhere = std::fs::canonicalize(elsewhere.path()).unwrap();
    let mkfifo = |path: &Path| {
        let made = Command::new("mkfifo").arg(path).status().unwrap();
        assert!(made.success(), "mkfifo {}", path.display());
    };
    let gitfile_out = format!("gitdir: {}\n", outside.0.join(".git").display());
    let mut wrong = Mismatches::default();
    for (n, form) in [
        "a gitfile naming a Git directory outside",
        "a .git link to a Git directory outside",
        "objects and refs linked outside",
        "a commondir naming a directory outside",
        "a commondir that is a link to a file outside",
        "a FIFO at .git",
        "a FIFO in the Git directory",
        "a FIFO at commondir",
        "a FIFO at the gitlink's entry",
        "a FIFO above the gitlink",
        "a link above the gitlink",
        "a link above the gitlink, nothing checked out where it leads",
        "a regular file at m beside a gitfile outside at z",
        "a link at m beside a gitfile outside at z",
        "a gitfile path holding a NUL",
        "a gitfile path of 4,096 bytes or more",
        "a gitfile larger than 1 MiB",
        "a gitfile name with a final space that is a link outside",
        "a commondir name with a final space that is a link outside",
        "a .git link to a gitfile outside",
        "a .git link to a gitfile inside",
        "an embedded reftable submodule",
        "a gitfile whose first line names inside and whose whole name leads outside",
        "a gitfile naming an outside Git directory whose commondir lies under the root",
        "a gitfile of 1 MiB and one byte",
        "a commondir through a regular file and ..",
        "a .git file beginning with a byte order mark",
        "an empty .git file",
        "a .git file of one byte",
        "a .git file naming nothing (gitdir: and a newline)",
        "a .git file naming nothing (gitdir: and line ends)",
        "a commondir of line ends only",
        "a .git file naming a path that does not exist",
        "a .git file naming a regular file",
        "a socket at .git",
        "an unreadable directory above the gitlink",
        // (lane C2.8m: the siblings of A-M4's form, refused on every system by this server's
        // walk; Linux's `realpath(3)` refused each before it)
        "a commondir through a regular file, .. and ..",
        "a commondir through a directory, .., a regular file and ..",
        "a commondir through a name that does not exist and ..",
        "a gitfile through a regular file and ..",
        "a commondir through a link and .. that leads outside",
    ]
    .into_iter()
    .enumerate()
    {
        let sup = two_commits(&format!("still-{n}"));
        let deep = matches!(
            form,
            "a FIFO above the gitlink"
                | "a link above the gitlink"
                | "a link above the gitlink, nothing checked out where it leads"
                | "an unreadable directory above the gitlink"
        );
        let sub = if form == "an embedded reftable submodule" {
            let sub = sup.0.join("m");
            std::fs::create_dir(&sub).unwrap();
            git(&sub, &["init", "-q", "--ref-format=reftable"]);
            std::fs::write(sub.join("f.txt"), "f\n").unwrap();
            git(&sub, &["add", "f.txt"]);
            git(&sub, &["commit", "-qm", "m"]);
            git(&sup.0, &["-c", "advice.addEmbeddedRepo=false", "add", "m"]);
            git(&sup.0, &["commit", "-qm", "m"]);
            sub
        } else {
            embedded_at(&sup.0, if deep { "p/m" } else { "m" })
        };
        let target = elsewhere.join(format!("t{n}"));
        match form {
            "a gitfile naming a Git directory outside" => {
                std::fs::remove_dir_all(sub.join(".git")).unwrap();
                std::fs::write(sub.join(".git"), &gitfile_out).unwrap();
            }
            "a .git link to a Git directory outside" => {
                std::fs::remove_dir_all(sub.join(".git")).unwrap();
                std::os::unix::fs::symlink(outside.0.join(".git"), sub.join(".git")).unwrap();
            }
            "objects and refs linked outside" => {
                for entry in ["objects", "refs"] {
                    std::fs::remove_dir_all(sub.join(".git").join(entry)).unwrap();
                    std::os::unix::fs::symlink(
                        outside.0.join(".git").join(entry),
                        sub.join(".git").join(entry),
                    )
                    .unwrap();
                }
                std::fs::copy(outside.0.join(".git/HEAD"), sub.join(".git/HEAD")).unwrap();
            }
            "a commondir naming a directory outside" => {
                std::fs::write(
                    sub.join(".git/commondir"),
                    format!("{}\n", outside.0.join(".git").display()),
                )
                .unwrap();
            }
            "a commondir that is a link to a file outside" => {
                std::fs::write(&target, format!("{}\n", outside.0.join(".git").display())).unwrap();
                std::os::unix::fs::symlink(&target, sub.join(".git/commondir")).unwrap();
            }
            "a FIFO at .git" => {
                std::fs::remove_dir_all(sub.join(".git")).unwrap();
                mkfifo(&sub.join(".git"));
            }
            "a FIFO in the Git directory" => mkfifo(&sub.join(".git/FETCH_HEAD")),
            "a FIFO at commondir" => mkfifo(&sub.join(".git/commondir")),
            "a FIFO at the gitlink's entry" => {
                std::fs::remove_dir_all(&sub).unwrap();
                mkfifo(&sub);
            }
            "a FIFO above the gitlink" => {
                std::fs::remove_dir_all(sup.0.join("p")).unwrap();
                mkfifo(&sup.0.join("p"));
            }
            "a link above the gitlink" => {
                // (`p` leads to a directory whose `m` is a repository with the outside HEAD, and
                // whose `.gitattributes` Git would open through the link)
                std::fs::rename(sup.0.join("p"), &target).unwrap();
                std::fs::remove_dir_all(target.join("m/.git")).unwrap();
                std::os::unix::fs::symlink(outside.0.join(".git"), target.join("m/.git")).unwrap();
                std::fs::write(target.join(".gitattributes"), "* diff\n").unwrap();
                std::os::unix::fs::symlink(&target, sup.0.join("p")).unwrap();
            }
            "a link above the gitlink, nothing checked out where it leads" => {
                // (no `.git` where it leads, so no look finds a Git directory outside: what
                // refuses is the link on the way, which Git follows to `.gitattributes`)
                std::fs::rename(sup.0.join("p"), &target).unwrap();
                std::fs::remove_dir_all(target.join("m")).unwrap();
                std::fs::create_dir(target.join("m")).unwrap();
                std::fs::write(target.join(".gitattributes"), "* diff\n").unwrap();
                std::os::unix::fs::symlink(&target, sup.0.join("p")).unwrap();
            }
            "a regular file at m beside a gitfile outside at z"
            | "a link at m beside a gitfile outside at z" => {
                let z = embedded_at(&sup.0, "z");
                std::fs::remove_dir_all(z.join(".git")).unwrap();
                std::fs::write(z.join(".git"), &gitfile_out).unwrap();
                std::fs::remove_dir_all(&sub).unwrap();
                if form.starts_with("a regular file") {
                    std::fs::write(&sub, &gitfile_out).unwrap();
                } else {
                    std::os::unix::fs::symlink(&outside.0, &sub).unwrap();
                }
            }
            "a gitfile path holding a NUL" => {
                std::fs::rename(sub.join(".git"), sup.0.join("gd")).unwrap();
                std::fs::write(sub.join(".git"), b"gitdir: ../gd\0/../gd-out\n").unwrap();
                std::os::unix::fs::symlink(outside.0.join(".git"), sup.0.join("gd-out")).unwrap();
            }
            "a gitfile path of 4,096 bytes or more" => {
                std::fs::rename(sub.join(".git"), sup.0.join("gd")).unwrap();
                let mut text = "gitdir: ../gd".to_owned();
                while text.len() < 4200 {
                    text.push_str("/.");
                }
                text.push('\n');
                std::fs::write(sub.join(".git"), text).unwrap();
            }
            "a gitfile larger than 1 MiB" => {
                std::fs::rename(sub.join(".git"), sup.0.join("gd")).unwrap();
                let mut text = b"gitdir: ../gd".to_vec();
                text.resize(text.len() + (1 << 20), b'\n');
                std::fs::write(sub.join(".git"), text).unwrap();
            }
            "a gitfile name with a final space that is a link outside" => {
                std::fs::rename(sub.join(".git"), sup.0.join("gd")).unwrap();
                std::os::unix::fs::symlink(outside.0.join(".git"), sup.0.join("gd ")).unwrap();
                std::fs::write(sub.join(".git"), "gitdir: ../gd \n").unwrap();
            }
            "a commondir name with a final space that is a link outside" => {
                std::os::unix::fs::symlink(outside.0.join(".git"), sub.join(".git/cd ")).unwrap();
                std::fs::write(sub.join(".git/commondir"), "cd \n").unwrap();
            }
            "a .git link to a gitfile outside" => {
                std::fs::rename(sub.join(".git"), sup.0.join("gd")).unwrap();
                std::fs::write(&target, format!("gitdir: {}\n", sup.0.join("gd").display()))
                    .unwrap();
                std::os::unix::fs::symlink(&target, sub.join(".git")).unwrap();
            }
            "a .git link to a gitfile inside" => {
                // (Git reads `gd` through it for HEAD and `x/gd` for the configuration and the
                // object store: two readings; `x/gd` holds the outside repository's)
                std::fs::rename(sub.join(".git"), sup.0.join("gd")).unwrap();
                std::fs::create_dir_all(sup.0.join("x/y")).unwrap();
                std::os::unix::fs::symlink(outside.0.join(".git"), sup.0.join("x/gd")).unwrap();
                std::fs::write(sup.0.join("x/y/gf"), "gitdir: ../gd\n").unwrap();
                std::os::unix::fs::symlink(sup.0.join("x/y/gf"), sub.join(".git")).unwrap();
            }
            "a gitfile whose first line names inside and whose whole name leads outside" => {
                // (the reviewer's Y1: Git reads `m/../gd\n/../o`, the link `o` outside; a reader
                // that stops at the first line end takes `../gd`, inside, and would answer)
                std::fs::rename(sub.join(".git"), sup.0.join("gd")).unwrap();
                std::fs::create_dir(sup.0.join("gd\n")).unwrap();
                std::os::unix::fs::symlink(outside.0.join(".git"), sup.0.join("o")).unwrap();
                std::fs::write(sub.join(".git"), "gitdir: ../gd\n/../o\n").unwrap();
            }
            "a gitfile naming an outside Git directory whose commondir lies under the root" => {
                // (the reviewer's B11: only the Git directory's own roots check refuses it, before
                // `commondir` beneath the outside directory is touched)
                let cd = sup.0.join("cd");
                std::fs::create_dir(&cd).unwrap();
                for entry in ["objects", "refs", "config"] {
                    std::fs::rename(sub.join(".git").join(entry), cd.join(entry)).unwrap();
                }
                std::fs::rename(sub.join(".git"), &target).unwrap();
                std::fs::create_dir(target.join("refs")).unwrap();
                std::fs::write(target.join("commondir"), format!("{}\n", cd.display())).unwrap();
                std::fs::write(sub.join(".git"), format!("gitdir: {}\n", target.display()))
                    .unwrap();
            }
            "a gitfile of 1 MiB and one byte" => {
                std::fs::rename(sub.join(".git"), sup.0.join("gd")).unwrap();
                let mut text = b"gitdir: ../gd".to_vec();
                text.resize((1 << 20) + 1, b'\n');
                std::fs::write(sub.join(".git"), text).unwrap();
            }
            "a commondir through a regular file and .." => {
                // (Astra's A-M4 case: Git resolves `cd/ordinary/..` component by component to
                // `cd`; this server's walk refuses a `..` after a regular file on every system:
                // Linux's `realpath(3)` refuses it too, macOS's takes it by its text, lane C2.8m)
                let cd = sup.0.join("cd");
                std::fs::create_dir(&cd).unwrap();
                for entry in ["objects", "refs", "config"] {
                    std::fs::rename(sub.join(".git").join(entry), cd.join(entry)).unwrap();
                }
                std::fs::create_dir(sub.join(".git/refs")).unwrap();
                std::fs::write(cd.join("ordinary"), "x\n").unwrap();
                std::fs::write(sub.join(".git/commondir"), "../../cd/ordinary/..\r\n").unwrap();
            }
            "a commondir through a regular file, .. and .."
            | "a commondir through a directory, .., a regular file and .."
            | "a commondir through a name that does not exist and .." => {
                // (each spelling names `cd`, a store under the root, when `..` is taken by its
                // text: as Git and macOS's `realpath(3)` take it; the kernel and Linux's
                // `realpath(3)` refuse it. Git stops on a component that does not exist)
                let cd = sup.0.join("cd");
                std::fs::create_dir_all(cd.join("x")).unwrap();
                for entry in ["objects", "refs", "config"] {
                    std::fs::rename(sub.join(".git").join(entry), cd.join(entry)).unwrap();
                }
                std::fs::create_dir(sub.join(".git/refs")).unwrap();
                std::fs::write(cd.join("ordinary"), "x\n").unwrap();
                std::fs::write(cd.join("x/ordinary"), "x\n").unwrap();
                let name = match form {
                    "a commondir through a regular file, .. and .." => "../../cd/x/ordinary/../..",
                    "a commondir through a directory, .., a regular file and .." => {
                        "../../cd/x/../ordinary/.."
                    }
                    _ => "../../cd/missing/..",
                };
                std::fs::write(sub.join(".git/commondir"), format!("{name}\n")).unwrap();
            }
            "a gitfile through a regular file and .." => {
                // (Git checks the spelling with `/HEAD` appended by `lstat`, which fails on a
                // regular file: it reads nothing there; taken by its text it names `gd`)
                std::fs::rename(sub.join(".git"), sup.0.join("gd")).unwrap();
                std::fs::write(sup.0.join("gd/ordinary"), "x\n").unwrap();
                std::fs::write(sub.join(".git"), "gitdir: ../gd/ordinary/..\n").unwrap();
            }
            "a commondir through a link and .. that leads outside" => {
                // (`lnk` leads to `x` outside, whose parent holds `cd`, a link to the outside Git
                // directory: Git resolves the link before the `..` (`strbuf_realpath`) and reads
                // there; `cd` under the root, a store, is where a reading that took `lnk/..` by
                // its text would land)
                let cd = sup.0.join("cd");
                std::fs::create_dir(&cd).unwrap();
                for entry in ["objects", "refs", "config"] {
                    std::fs::rename(sub.join(".git").join(entry), cd.join(entry)).unwrap();
                }
                std::fs::create_dir(sub.join(".git/refs")).unwrap();
                std::fs::create_dir_all(target.join("x")).unwrap();
                std::os::unix::fs::symlink(outside.0.join(".git"), target.join("cd")).unwrap();
                std::os::unix::fs::symlink(target.join("x"), sup.0.join("lnk")).unwrap();
                std::fs::write(
                    sub.join(".git/commondir"),
                    format!("{}\n", sup.0.join("lnk/../cd").display()),
                )
                .unwrap();
            }
            "a .git file beginning with a byte order mark"
            | "an empty .git file"
            | "a .git file of one byte"
            | "a .git file naming nothing (gitdir: and a newline)"
            | "a .git file naming nothing (gitdir: and line ends)"
            | "a .git file naming a path that does not exist"
            | "a .git file naming a regular file" => {
                std::fs::rename(sub.join(".git"), sup.0.join("gd")).unwrap();
                std::fs::write(sup.0.join("gf"), "x\n").unwrap();
                let text: &[u8] = match form {
                    "a .git file beginning with a byte order mark" => {
                        b"\xef\xbb\xbfgitdir: ../gd\n"
                    }
                    "an empty .git file" => b"",
                    "a .git file of one byte" => b"g",
                    "a .git file naming nothing (gitdir: and a newline)" => b"gitdir: \n",
                    "a .git file naming nothing (gitdir: and line ends)" => b"gitdir: \n\r\n",
                    "a .git file naming a path that does not exist" => b"gitdir:  ../gd\n",
                    _ => b"gitdir: ../gf\n",
                };
                std::fs::write(sub.join(".git"), text).unwrap();
            }
            "a commondir of line ends only" => {
                std::fs::write(sub.join(".git/commondir"), "\n").unwrap();
            }
            "a socket at .git" => {
                std::fs::remove_dir_all(sub.join(".git")).unwrap();
                drop(std::os::unix::net::UnixListener::bind(sub.join(".git")).unwrap());
            }
            "an unreadable directory above the gitlink" => {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(sup.0.join("p"), std::fs::Permissions::from_mode(0o000))
                    .unwrap();
            }
            _ => {}
        }
        // (every member refused on every system: lane C2.8m's walk refuses the `..` forms on
        // macOS too, where the system's `realpath(3)` takes `<file>/..` by its text)
        let got = refusal_differs(&sup.0);
        if form == "an unreadable directory above the gitlink" {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(sup.0.join("p"), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        wrong.note(
            &format!("still refused, {form}"),
            "the submodule refusal",
            got,
        );
    }
    wrong.finish("what_a_working_tree_read_still_refuses_among_submodule_forms");
}

/// The C2.8b differential: the working-tree answer for `sup` is the acquisition's own, the one
/// the command line gives for the same repository (`--git-working-tree --outline`, which runs no
/// submodule look: the reading 0.11.1's server answered with; the three-binary measurement against
/// the published 0.11.1 is in the lane's record), its files name `changed`, and neither the outline
/// nor the hunks carry `outside_head` or `marker`.
fn answered_as_the_acquisition(sup: &Path, what: &str, changed: &str, outside: (&str, &str)) {
    if let Some(differs) = acquisition_differs(sup, changed, outside) {
        panic!("C2.8b, {what}: {differs}");
    }
}

/// What differs from [`answered_as_the_acquisition`]'s expectation for `sup`, or `None` where it
/// holds (lane C2.8m: the members of C2.8b's four tests report every difference at the end).
fn acquisition_differs(sup: &Path, changed: &str, outside: (&str, &str)) -> Option<String> {
    let engine = allowing(&[sup]);
    let mut answer = match call(&engine, &json!({"repo": sup, "selection": "working_tree"})) {
        Ok(answer) => answer,
        Err(e) => return Some(format!("the working-tree read was refused: {}", e.message)),
    };
    if answer
        .as_object_mut()
        .and_then(|fields| fields.remove("acquisition"))
        .is_none()
    {
        return Some(format!("an answer without its acquisition: {answer}"));
    }
    let out = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args(["--git-working-tree", "--outline", "--repo"])
        .arg(sup)
        .output()
        .unwrap();
    if !out.status.success() {
        return Some(format!(
            "(control) the command line failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let Ok(cli) = serde_json::from_slice::<Value>(&out.stdout) else {
        return Some("(control) the command line printed no JSON".to_owned());
    };
    if answer != cli {
        return Some("the working-tree answer is not the acquisition's own".to_owned());
    }
    if !answer["files"]
        .as_array()
        .is_some_and(|files| files.iter().any(|file| file["path"] == changed))
    {
        return Some(format!("the answer does not name {changed}: {answer}"));
    }
    let hunks = match call(
        &engine,
        &json!({"repo": sup, "selection": "working_tree", "view": "hunks"}),
    ) {
        Ok(hunks) => hunks,
        Err(e) => return Some(format!("the hunks view was refused: {}", e.message)),
    };
    [answer.to_string(), hunks.to_string()]
        .iter()
        .any(|text| text.contains(outside.0) || text.contains(outside.1))
        .then(|| "the outside repository is in the answer".to_owned())
}

/// What differs from the submodule refusal (its code and sentence, the whole of the answer) for a
/// working-tree read of `sup`, or `None` where it is that refusal.
fn refusal_differs(sup: &Path) -> Option<String> {
    match ask_within(sup, sup, "working_tree") {
        None => Some("no answer within 60 s".to_owned()),
        Some(Ok(_)) => Some("a working-tree read was answered".to_owned()),
        Some(Err(error)) => (error.code != INVALID_PARAMS
            || error.message != submodule_refusal(sup))
        .then(|| format!("another refusal: {} {}", error.code, error.message)),
    }
}

/// The shortest spelling macOS refuses to resolve: its `PATH_MAX` is 1,024 bytes with the final
/// NUL, and its `realpath(3)`, which this server resolves a submodule's `.git` file and `commondir`
/// by, refuses a path of 1,024 bytes or more (lane C2.8m, KI-323: run 46953212791 on the CI's macOS
/// job showed the first such refusals, each test stopping at its first mismatch; run 46997799196
/// showed every enabled member below whose spelling is that long refused). The members sample
/// lengths near 4 KiB; the exact 1,023/1,024 boundary is not measured. Git checks a `.git` file's
/// spelling with `/HEAD` appended by `lstat` (`is_git_directory`), which fails there too, and does
/// not resolve its target; it can resolve a long `commondir` spelling when the resolved path it
/// builds one component at a time (`strbuf_realpath`) stays within the system's limit.
const MACOS_SPELLING_REFUSED: usize = 1024;

/// The mismatches of one of C2.8b's four tests, `member: expected …, got …`, reported together at
/// its end, so that one run shows every member that differs, not the first (lane C2.8m).
#[derive(Default)]
struct Mismatches(Vec<String>, usize);

impl Mismatches {
    fn note(&mut self, member: &str, expected: &str, got: Option<String>) {
        self.1 += 1;
        if let Some(got) = got {
            self.0
                .push(format!("{member}: expected {expected}, got: {got}"));
        }
    }

    /// `member` (the superproject `sup`) refused with the submodule refusal where `refused`, else
    /// answered as the acquisition answers it.
    fn expect(
        &mut self,
        member: &str,
        refused: bool,
        sup: &Path,
        changed: &str,
        outside: (&str, &str),
    ) {
        if refused {
            self.note(member, "the submodule refusal", refusal_differs(sup));
        } else {
            self.note(
                member,
                "answered as the acquisition",
                acquisition_differs(sup, changed, outside),
            );
        }
    }

    fn finish(self, test: &str) {
        assert!(
            self.0.is_empty(),
            "{test}: {} of {} members differ (on {}):\n{}",
            self.0.len(),
            self.1,
            std::env::consts::OS,
            self.0.join("\n")
        );
    }
}

/// Lane C2.8b of 0.11.2, KI-041: a gitlink whose working-tree entry is a regular file, or lies
/// under one (the ordinary change from a submodule to a file, not yet staged), is answered as the
/// acquisition answers it: Git reads it as a type change (or, under a file, a deletion): it can
/// open the file at the entry and put its content in the diff, and it does not descend into it as
/// a submodule. Measured with Git 2.56.1 on every Git command a working-tree read runs
/// (lane C2.8b, `out/c28b-trace-m1.txt` T1 and T2: `lstat` and the file's own content, nothing
/// beneath it; no open outside); Git's source: `ce_match_stat_basic` reads a gitlink's HEAD only
/// for a directory. 0.11.1 answered both; part two of lane C2 refused them. The file's bytes name
/// an outside Git directory as a `.git` file would: nothing reads them so.
#[test]
fn a_gitlink_entry_that_is_a_regular_file_or_lies_under_one_is_answered() {
    let outside = outside_with("file-entry-outside", "FILE_ENTRY_OUTSIDE_2207");
    let outside_head = head_of(&outside.0);
    let gitfile_out = format!("gitdir: {}\n", outside.0.join(".git").display());
    for (n, (form, gitlink, replaced)) in [
        ("a regular file at the entry", "m", "m"),
        ("a regular file above the entry", "p/m", "p"),
        ("a regular file beside a checked-out submodule", "m", "m"),
    ]
    .into_iter()
    .enumerate()
    {
        let sup = two_commits(&format!("file-entry-{n}"));
        embedded_at(&sup.0, gitlink);
        if form.ends_with("checked-out submodule") {
            embedded_at(&sup.0, "z");
        }
        std::fs::remove_dir_all(sup.0.join(replaced)).unwrap();
        std::fs::write(sup.0.join(replaced), &gitfile_out).unwrap();
        // (positive control, round 2 row 10: read as a `.git` file, these bytes lead Git to the
        // outside repository, whose HEAD is the one no answer may carry)
        let resolved = Command::new("git")
            .args(["rev-parse", "--resolve-git-dir"])
            .arg(sup.0.join(replaced))
            .output()
            .unwrap();
        let resolved = String::from_utf8(resolved.stdout).unwrap();
        let reached = Command::new("git")
            .arg("--git-dir")
            .arg(resolved.trim())
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8(reached.stdout).unwrap().trim(),
            outside_head,
            "(control) {form}: the file's bytes do not lead Git outside"
        );
        answered_as_the_acquisition(
            &sup.0,
            form,
            gitlink,
            (&outside_head, "FILE_ENTRY_OUTSIDE_2207"),
        );
    }
}

/// A KI-044 member: a superproject whose checked-out submodule `m` has a commit its gitlink does
/// not record; its Git directory (`commondir` false) or its objects, refs and configuration (true)
/// moved to `<sup>/<real>`; `m/.git` (a file) or `m/.git/commondir` holding `bytes`; and a link
/// `<sup>/<decoy>` to `outside`'s Git directory where another reading of `bytes` would land.
/// Returns the superproject and the submodule's HEAD.
fn named_by(
    n: usize,
    commondir: bool,
    bytes: &[u8],
    (real, decoy): (&[u8], Option<&[u8]>),
    outside: &Path,
) -> (Dir, String) {
    use std::os::unix::ffi::OsStrExt as _;
    let sup = two_commits(&format!("named-{commondir}-{n}"));
    let sub = embedded_at(&sup.0, "m");
    std::fs::write(sub.join("f.txt"), "g\n").unwrap();
    git(&sub, &["commit", "-qam", "m2"]);
    let head = head_of(&sub);
    let real = sup.0.join(std::ffi::OsStr::from_bytes(real));
    if commondir {
        std::fs::create_dir(&real).unwrap();
        for entry in ["objects", "refs", "config", "packed-refs"] {
            if sub.join(".git").join(entry).exists() {
                std::fs::rename(sub.join(".git").join(entry), real.join(entry)).unwrap();
            }
        }
        std::fs::create_dir(sub.join(".git/refs")).unwrap();
        std::fs::write(sub.join(".git/commondir"), bytes).unwrap();
    } else {
        std::fs::rename(sub.join(".git"), &real).unwrap();
        std::fs::write(sub.join(".git"), bytes).unwrap();
    }
    if let Some(decoy) = decoy {
        std::os::unix::fs::symlink(
            outside.join(".git"),
            sup.0.join(std::ffi::OsStr::from_bytes(decoy)),
        )
        .unwrap();
    }
    (sup, head)
}

/// Lane C2.8b of 0.11.2, KI-044: a submodule's `.git` file and `commondir` have their prefix and
/// final line ends read as Git 2.56.1 reads them, the name's bytes unchanged (`read_gitfile_raw`, `get_common_dir_noenv`: every final `\n` and `\r`
/// dropped, nothing else; a final space or tab, a control byte, a byte that is not UTF-8 kept;
/// a `.git` file up to 1 MiB), and each such form is answered as the acquisition answers it,
/// carrying the submodule's own HEAD. Measured: Git reads the directory these bytes name and not
/// the one another reading would (lane C2.8b, `out/c28b-trace-m1.txt` G1 to G6, G9, G10, C1 to
/// C6). Each member has a decoy: a link to an outside Git directory at the name a trimmed, a
/// one-newline or a lossy reading lands on, so a reader that differs from Git's reads outside and
/// is refused (or answers with the outside HEAD). 0.11.1 answered each; C2.8 refused each.
/// Lane C2.8m (KI-323): a `commondir` through a link and `..` that leads to a store under the
/// root is answered (Git takes the link before the `..`); every member is asked and the
/// differences are reported together at the end; the 4,093-byte spelling is refused on macOS.
/// One KI-044 member: its name, whether the bytes are a `commondir`, the bytes, the name Git
/// reads them as, and the decoy's name.
type NamedForm<'a> = (&'a str, bool, Vec<u8>, &'a [u8], Option<&'a [u8]>);

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one member per byte form, at `.git` and at `commondir`"
)]
fn submodule_git_file_and_commondir_forms_git_reads_are_answered() {
    let outside = outside_with("named-outside", "NAMED_OUTSIDE_5150");
    let outside_head = head_of(&outside.0);
    let mut many_newlines = b"gitdir: ../gd".to_vec();
    many_newlines.resize(5000, b'\n');
    let mut forms: Vec<NamedForm> = vec![
        (
            "a final space",
            false,
            b"gitdir: ../gd \n".to_vec(),
            b"gd ",
            Some(b"gd"),
        ),
        (
            "a final tab",
            false,
            b"gitdir: ../gd\t\n".to_vec(),
            b"gd\t",
            Some(b"gd"),
        ),
        (
            "a final \\r\\n",
            false,
            b"gitdir: ../gd\r\n".to_vec(),
            b"gd",
            Some(b"gd\r"),
        ),
        (
            "two final newlines",
            false,
            b"gitdir: ../gd\n\n".to_vec(),
            b"gd",
            Some(b"gd\n"),
        ),
        (
            "final \\n\\r\\n\\r",
            false,
            b"gitdir: ../gd\n\r\n\r".to_vec(),
            b"gd",
            Some(b"gd\n"),
        ),
        (
            "a control byte",
            false,
            b"gitdir: ../g\x01d\n".to_vec(),
            b"g\x01d",
            Some(b"gd"),
        ),
        ("a file of 5,000 bytes", false, many_newlines, b"gd", None),
        (
            "commondir, a final space",
            true,
            b"../../cd \n".to_vec(),
            b"cd ",
            Some(b"cd"),
        ),
        (
            "commondir, a final tab",
            true,
            b"../../cd\t\n".to_vec(),
            b"cd\t",
            Some(b"cd"),
        ),
        (
            "commondir, a final \\r\\n",
            true,
            b"../../cd\r\n".to_vec(),
            b"cd",
            Some(b"cd\r"),
        ),
        (
            "commondir, two final newlines",
            true,
            b"../../cd\n\n".to_vec(),
            b"cd",
            Some(b"cd\n"),
        ),
    ];
    let mut one_mib = b"gitdir: ../gd".to_vec();
    one_mib.resize(1 << 20, b'\n');
    forms.extend([
        // (round 2, ruling 1 row 3: a name ending in Unicode white space the base refused)
        (
            "a final no-break space",
            false,
            "gitdir: ../gd\u{a0}\n".into(),
            "gd\u{a0}".as_bytes(),
            Some(b"gd".as_slice()),
        ),
        (
            "a final em space",
            false,
            "gitdir: ../gd\u{2003}\n".into(),
            "gd\u{2003}".as_bytes(),
            Some(b"gd".as_slice()),
        ),
        (
            "a final ideographic space",
            false,
            "gitdir: ../gd\u{3000}\n".into(),
            "gd\u{3000}".as_bytes(),
            Some(b"gd".as_slice()),
        ),
        (
            "commondir, a final no-break space",
            true,
            "../../cd\u{a0}\n".into(),
            "cd\u{a0}".as_bytes(),
            Some(b"cd".as_slice()),
        ),
        (
            "commondir, a final em space",
            true,
            "../../cd\u{2003}\n".into(),
            "cd\u{2003}".as_bytes(),
            Some(b"cd".as_slice()),
        ),
        (
            "commondir, a final ideographic space",
            true,
            "../../cd\u{3000}\n".into(),
            "cd\u{3000}".as_bytes(),
            Some(b"cd".as_slice()),
        ),
        // (row 6: an inner `\r`; a reader that stops at the first line end takes `g`, outside)
        (
            "an inner \\r",
            false,
            b"gitdir: ../g\rd\n".to_vec(),
            b"g\rd".as_slice(),
            Some(b"g".as_slice()),
        ),
        (
            "commondir, an inner \\r",
            true,
            b"../../c\rd\n".to_vec(),
            b"c\rd".as_slice(),
            Some(b"c".as_slice()),
        ),
        // (row 9: exactly 1 MiB, Git's bound, answered; 1 MiB and one byte is refused)
        (
            "a file of exactly 1 MiB",
            false,
            one_mib,
            b"gd".as_slice(),
            None,
        ),
    ]);
    // (a name that is not UTF-8: Linux keeps its bytes; macOS file systems refuse such a name)
    if cfg!(target_os = "linux") {
        forms.push((
            "a byte that is not UTF-8",
            false,
            b"gitdir: ../gd\xff\n".to_vec(),
            b"gd\xff",
            Some("gd\u{fffd}".as_bytes()),
        ));
        forms.push((
            "commondir, a byte that is not UTF-8",
            true,
            b"../../cd\xff\n".to_vec(),
            b"cd\xff",
            Some("cd\u{fffd}".as_bytes()),
        ));
    }
    let marker = (outside_head.as_str(), "NAMED_OUTSIDE_5150");
    let mut wrong = Mismatches::default();
    for (n, (form, commondir, bytes, real, decoy)) in forms.into_iter().enumerate() {
        let (sup, head) = named_by(n, commondir, &bytes, (real, decoy), &outside.0);
        wrong.note(
            &format!("C2.8b, {form}"),
            "answered with the submodule's own HEAD",
            answered_with_head(&sup.0, &head, marker),
        );
    }
    // (lane C2.8m: a `commondir` through a link and `..` that leads to a store under the root:
    // Git resolves the link before the `..` (`strbuf_realpath`), and so do this server's walk and
    // the system's `realpath(3)`, which must agree; `<sup>/cd`, where a reading that took
    // `lnk/..` by its text would land, is a link to the outside Git directory)
    {
        let sup = two_commits("named-link-dotdot");
        let sub = embedded_at(&sup.0, "m");
        std::fs::write(sub.join("f.txt"), "g\n").unwrap();
        git(&sub, &["commit", "-qam", "m2"]);
        let head = head_of(&sub);
        let cd = sup.0.join("a/cd");
        std::fs::create_dir_all(sup.0.join("a/x")).unwrap();
        std::fs::create_dir(&cd).unwrap();
        for entry in ["objects", "refs", "config", "packed-refs"] {
            if sub.join(".git").join(entry).exists() {
                std::fs::rename(sub.join(".git").join(entry), cd.join(entry)).unwrap();
            }
        }
        std::fs::create_dir(sub.join(".git/refs")).unwrap();
        std::os::unix::fs::symlink(sup.0.join("a/x"), sup.0.join("lnk")).unwrap();
        std::os::unix::fs::symlink(outside.0.join(".git"), sup.0.join("cd")).unwrap();
        std::fs::write(
            sub.join(".git/commondir"),
            format!("{}\n", sup.0.join("lnk/../cd").display()),
        )
        .unwrap();
        wrong.note(
            "C2.8m, a commondir through a link and .. that leads inside",
            "answered with the submodule's own HEAD",
            answered_with_head(&sup.0, &head, marker),
        );
    }
    // (round 2, ruling 1 row 4, Astra A-M4: a 4,102-byte `.git` file naming a Git directory under
    // the root by a 4,093-byte absolute spelling. Git does not resolve it (it checks the spelling
    // with `/HEAD` appended, past the system's bound); this server does on Linux. Answered as the
    // acquisition answers it, without the submodule's HEAD: an answer carries a changed
    // submodule's id only where Git resolves the submodule and reports it. On macOS refused: the
    // spelling is past what macOS resolves (`MACOS_SPELLING_REFUSED`); Git reads nothing there
    // either, lane C2.8m)
    let (sup, sub) = moved_store("named-abs-4093", false);
    let head = head_of(&sup.0.join("gd"));
    let name = padded(&sup.0.join("gd").to_string_lossy(), 4093);
    std::fs::write(sub.join(".git"), format!("gitdir: {name}\n")).unwrap();
    let what = "C2.8b, a 4,093-byte absolute spelling";
    let refused = cfg!(target_os = "macos") && name.len() >= MACOS_SPELLING_REFUSED;
    wrong.expect(what, refused, &sup.0, "src/lib.rs", marker);
    if !refused {
        let carried = call(
            &allowing(&[&sup.0]),
            &json!({"repo": sup.0, "selection": "working_tree", "view": "hunks"}),
        )
        .is_ok_and(|hunks| hunks.to_string().contains(&head));
        wrong.note(
            what,
            "no submodule HEAD in the hunks, which Git does not resolve",
            carried.then(|| "the submodule's HEAD is in the answer".to_owned()),
        );
    }
    wrong.finish("submodule_git_file_and_commondir_forms_git_reads_are_answered");
}

/// What differs, for a working-tree read of `sup`, from an answer that carries the submodule's
/// own `head` (in the outline, else in the hunks) and is the acquisition's own, or `None`.
fn answered_with_head(sup: &Path, head: &str, outside: (&str, &str)) -> Option<String> {
    let answer = match ask_within(sup, sup, "working_tree") {
        None => return Some("no answer within 60 s".to_owned()),
        Some(Err(e)) => {
            return Some(format!("the working-tree read was refused: {}", e.message));
        }
        Some(Ok(answer)) => answer,
    };
    if !answer.to_string().contains(head) {
        match call(
            &allowing(&[sup]),
            &json!({"repo": sup, "selection": "working_tree", "view": "hunks"}),
        ) {
            Err(e) => return Some(format!("the hunks view was refused: {}", e.message)),
            Ok(hunks) if !hunks.to_string().contains(head) => {
                return Some("the submodule's own HEAD is not in the answer".to_owned());
            }
            Ok(_) => {}
        }
    }
    acquisition_differs(sup, "m", outside)
}

/// `lead` padded with `/.` (and one final `/` for an odd count) to exactly `len` bytes: a spelling
/// of the same directory of the length a member needs.
fn padded(lead: &str, len: usize) -> String {
    assert!(len >= lead.len(), "{lead} is longer than {len}");
    let mut name = lead.to_owned();
    while name.len() + 2 <= len {
        name.push_str("/.");
    }
    if name.len() < len {
        name.push('/');
    }
    assert_eq!(name.len(), len);
    name
}

/// A superproject whose checked-out submodule `m` has a commit its gitlink does not record, its
/// Git directory moved to `<sup>/gd` (`commondir` false) or its objects, refs and configuration
/// moved to `<sup>/cd` (true). The caller writes `m/.git` or `m/.git/commondir`.
fn moved_store(name: &str, commondir: bool) -> (Dir, PathBuf) {
    let sup = two_commits(name);
    let sub = embedded_at(&sup.0, "m");
    std::fs::write(sub.join("f.txt"), "g\n").unwrap();
    git(&sub, &["commit", "-qam", "m2"]);
    if commondir {
        let cd = sup.0.join("cd");
        std::fs::create_dir(&cd).unwrap();
        for entry in ["objects", "refs", "config", "packed-refs"] {
            if sub.join(".git").join(entry).exists() {
                std::fs::rename(sub.join(".git").join(entry), cd.join(entry)).unwrap();
            }
        }
        std::fs::create_dir(sub.join(".git/refs")).unwrap();
    } else {
        std::fs::rename(sub.join(".git"), sup.0.join("gd")).unwrap();
    }
    (sup, sub)
}

/// Review of C2.8b, ruling 1 row 1 (Astra A-M1, C28B-CL-1): the base's answers are kept. A
/// `.git` file or a `commondir` the base `1327e556` read (at most 4,096 bytes; an unchanged regular
/// file whose whole read has the length `lstat` gave) is resolved as the base resolved it, with
/// no bound on the joined path: a 4,096-byte `commondir`
/// with no final newline naming a store under the root by an absolute spelling (Astra's
/// `common-4096-no-lf`); a relative `commondir` whose joined spelling is 4,096 bytes (Astra's
/// `common-relative4096`); a `commondir` of `../../cd` and `/.` to a name of 4,088 bytes (the
/// reviewer's C8); a `.git` file `gitdir: ../gd` and `/.` to a name of 4,087 bytes (B2: Git
/// resolves nothing there, the base answered). Each is answered as the acquisition answers it
/// (the three-binary table in the lane's record shows each equal to the base's answer). A file
/// over 4,096 bytes (read only since C2.8b) keeps this server's own bound: a 4,097-byte `.git`
/// file whose join is 4,095 bytes is answered, one whose join is 4,096 bytes is refused.
/// Lane C2.8m (KI-323): on macOS every member is refused, each spelling being past what macOS
/// resolves (`MACOS_SPELLING_REFUSED`); every member is asked and the differences are reported
/// together at the end.
#[test]
fn the_base_answers_are_kept_for_a_git_file_or_commondir_of_at_most_4096_bytes() {
    let outside = outside_with("kept-outside", "KEPT_OUTSIDE_4096");
    let outside_head = head_of(&outside.0);
    let marker = (outside_head.as_str(), "KEPT_OUTSIDE_4096");
    // (lane C2.8m, KI-323: each spelling below is 1,024 bytes or more joined, past what macOS
    // resolves (`MACOS_SPELLING_REFUSED`), so each is refused there. Git reads the `commondir`
    // members there (it resolves a `commondir` one component at a time) and reads nothing of the
    // `.git` file members (it checks the spelling with `/HEAD` appended): a stated limit of macOS)
    let macos = |joined: usize| cfg!(target_os = "macos") && joined >= MACOS_SPELLING_REFUSED;
    let mut wrong = Mismatches::default();
    // Astra's common-4096-no-lf: 4,096 bytes, an absolute spelling, no final newline
    let (sup, sub) = moved_store("kept-abs-4096", true);
    let name = padded(&sup.0.join("cd").to_string_lossy(), 4096);
    std::fs::write(sub.join(".git/commondir"), &name).unwrap();
    wrong.expect(
        "the base's answers are kept, commondir 4,096 bytes absolute",
        macos(name.len()),
        &sup.0,
        "m",
        marker,
    );
    // Astra's common-relative4096: the joined spelling 4,096 bytes
    let (sup, sub) = moved_store("kept-rel-4096", true);
    let base = sub.join(".git").as_os_str().len() + 1;
    let name = padded("../../cd", 4096 - base);
    std::fs::write(sub.join(".git/commondir"), format!("{name}\n")).unwrap();
    wrong.expect(
        "the base's answers are kept, commondir joined to 4,096 bytes",
        macos(base + name.len()),
        &sup.0,
        "m",
        marker,
    );
    // the reviewer's C8: a name of 4,088 bytes
    let (sup, sub) = moved_store("kept-c8", true);
    let name = padded("../../cd", 4088);
    std::fs::write(sub.join(".git/commondir"), format!("{name}\n")).unwrap();
    wrong.expect(
        "the base's answers are kept, commondir name of 4,088 bytes",
        macos(sub.join(".git").as_os_str().len() + 1 + name.len()),
        &sup.0,
        "m",
        marker,
    );
    // the reviewer's B2: a `.git` file whose name is 4,087 bytes
    let (sup, sub) = moved_store("kept-b2", false);
    let name = padded("../gd", 4087);
    std::fs::write(sub.join(".git"), format!("gitdir: {name}\n")).unwrap();
    wrong.expect(
        "the base's answers are kept, .git file name of 4,087 bytes",
        macos(sub.as_os_str().len() + 1 + name.len()),
        &sup.0,
        "src/lib.rs",
        marker,
    );
    // a file over 4,096 bytes: this server's own bound, both sides of it
    for (joined, answered) in [(4095, true), (4096, false)] {
        let (sup, sub) = moved_store(&format!("kept-long-{joined}"), false);
        let at = sub.as_os_str().len() + 1;
        let mut text = format!("gitdir: {}", padded("../gd", joined - at)).into_bytes();
        text.resize(4097.max(text.len() + 1), b'\n');
        assert!(text.len() > 4096);
        std::fs::write(sub.join(".git"), &text).unwrap();
        let what = format!("a .git file of {} bytes joined to {joined}", text.len());
        wrong.expect(
            &what,
            !answered || macos(joined),
            &sup.0,
            "src/lib.rs",
            marker,
        );
    }
    wrong.finish("the_base_answers_are_kept_for_a_git_file_or_commondir_of_at_most_4096_bytes");
}

/// Review of C2.8b, the closing ruling row 1 (Vesper M1, Astra A-M1, C28B-CL-1): the join bound is
/// skipped only for an unchanged regular file whose whole read has the length `lstat` gave and
/// which the earlier reader's parser accepted with the same name, decided on the file's original
/// bytes; a form only this package reads keeps it in a short file too. Each member is a
/// `.git` file of at most 4,096 bytes naming the submodule's Git directory, moved to `<sup>/<dir>`
/// under the root: joined to 4,096 bytes it is refused (round 2 exempted it by its size, and
/// answered the terminator forms where the base and round 1 refused: Vesper's two inputs among
/// them); joined to 4,095 bytes it is answered as the acquisition answers it (a form this package
/// reads). The forms: a final `\r`, `\r\n`, `\n\n`, `\n\r`; an ASCII space and a tab at the end;
/// U+00A0, U+2003, U+3000, U+1680, U+2028 at the end; U+0085, DEL, U+0090, a tab and a `\r`
/// inside; a byte that is not UTF-8 (Linux). Lane C2.8m (KI-323): on macOS the members joined to
/// 4,095 bytes are refused too, the spelling being past what macOS resolves; every member is
/// asked and the differences are reported together at the end.
#[test]
fn a_form_only_this_package_reads_keeps_the_join_bound_in_a_short_file() {
    use std::os::unix::ffi::OsStrExt as _;
    let outside = outside_with("short-form-outside", "SHORT_FORM_OUTSIDE_4158");
    let outside_head = head_of(&outside.0);
    let mut forms: Vec<(&str, Vec<u8>, &[u8])> = vec![
        ("a final \\r", b"gd".to_vec(), b"\r"),
        ("a final \\r\\n", b"gd".to_vec(), b"\r\n"),
        ("two final \\n", b"gd".to_vec(), b"\n\n"),
        ("a final \\n\\r", b"gd".to_vec(), b"\n\r"),
        ("an ASCII space at the end", b"gd ".to_vec(), b"\n"),
        ("a tab at the end", b"gd\t".to_vec(), b"\n"),
        ("U+00A0 at the end", "gd\u{a0}".into(), b"\n"),
        ("U+2003 at the end", "gd\u{2003}".into(), b"\n"),
        ("U+3000 at the end", "gd\u{3000}".into(), b"\n"),
        ("U+1680 at the end", "gd\u{1680}".into(), b"\n"),
        ("U+2028 at the end", "gd\u{2028}".into(), b"\n"),
        ("U+0085 inside", "g\u{85}d".into(), b"\n"),
        ("DEL inside", b"g\x7fd".to_vec(), b"\n"),
        ("U+0090 inside", "g\u{90}d".into(), b"\n"),
        ("a tab inside", b"g\td".to_vec(), b"\n"),
        ("a \\r inside", b"g\rd".to_vec(), b"\n"),
    ];
    // (a name that is not UTF-8: Linux keeps its bytes; macOS file systems refuse such a name)
    if cfg!(target_os = "linux") {
        forms.push(("a byte that is not UTF-8", b"gd\xff".to_vec(), b"\n"));
    }
    let mut wrong = Mismatches::default();
    for (n, (form, dir, tail)) in forms.into_iter().enumerate() {
        for joined in [4096, 4095] {
            let sup = two_commits(&format!("short-form-{n}-{joined}"));
            let sub = embedded_at(&sup.0, "m");
            std::fs::write(sub.join("f.txt"), "g\n").unwrap();
            git(&sub, &["commit", "-qam", "m2"]);
            std::fs::rename(
                sub.join(".git"),
                sup.0.join(std::ffi::OsStr::from_bytes(&dir)),
            )
            .unwrap();
            // `../`, one more `/` for an odd count, `./` as needed, then the directory's name
            let want = joined - sub.as_os_str().len() - 1;
            let mut name = b"../".to_vec();
            if (want - name.len() - dir.len()) % 2 == 1 {
                name.push(b'/');
            }
            while name.len() + dir.len() < want {
                name.extend_from_slice(b"./");
            }
            name.extend_from_slice(&dir);
            assert_eq!(name.len(), want, "{form}");
            let text = [b"gitdir: ".as_slice(), &name, tail].concat();
            assert!(
                text.len() <= 4096,
                "{form}: the file is {} bytes",
                text.len()
            );
            std::fs::write(sub.join(".git"), &text).unwrap();
            let what = format!(
                "C2.8b closing, {form}, a file of {} bytes joined to {joined}",
                text.len()
            );
            // (joined to 4,096 bytes: this server's own bound, on every system; joined to 4,095
            // bytes: answered, except on macOS, where the spelling is past what it resolves
            // (`MACOS_SPELLING_REFUSED`) and Git, which checks it with `/HEAD` appended, reads
            // nothing there either; lane C2.8m)
            let refused =
                joined == 4096 || (cfg!(target_os = "macos") && joined >= MACOS_SPELLING_REFUSED);
            wrong.expect(
                &what,
                refused,
                &sup.0,
                "src/lib.rs",
                (&outside_head, "SHORT_FORM_OUTSIDE_4158"),
            );
        }
    }
    wrong.finish("a_form_only_this_package_reads_keeps_the_join_bound_in_a_short_file");
}

/// Lane C2 of 0.11.2, a limit the look states, shown to hold as written: a pack hard linked from
/// outside the root is read (a file under the root is in scope by its name there: threat table
/// L2c). The marker's commit is in the inside repository only through that pack.
#[test]
fn a_pack_hard_linked_from_outside_is_read_as_stated() {
    let inside = two_commits("limit-in");
    let marker = "LIMIT_MARKER_OUTSIDE_6602";
    let outside = outside_with("limit-out", marker);
    git(&outside.0, &["repack", "-q", "-a", "-d"]);
    let packs = outside.0.join(".git/objects/pack");
    for entry in std::fs::read_dir(&packs).unwrap().filter_map(Result::ok) {
        std::fs::hard_link(
            entry.path(),
            inside.0.join(".git/objects/pack").join(entry.file_name()),
        )
        .unwrap();
    }
    let tip = String::from_utf8(
        Command::new("git")
            .current_dir(&outside.0)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let engine = allowing(&[&inside.0]);
    let answer = call(
        &engine,
        &json!({"repo": inside.0, "selection": "range", "range": format!("{}~1..{}", tip.trim(), tip.trim()), "view": "hunks"}),
    )
    .unwrap_or_else(|e| panic!("a hard-linked pack was refused: {}", e.message));
    assert!(
        answer.to_string().contains(marker),
        "the hard-linked pack's commit was not read: the limit L2c no longer holds as stated"
    );
}

/// Lane C2 of 0.11.2, a limit the look states, shown to hold as written: a path replaced by a link
/// after the look is read (threat table L3b; a `git` first in `PATH` swaps the repository for a
/// link to one outside the root when the acquisition's first Git command has answered, as
/// Vesper's M2 schedules it, and puts it back after the diff). Control: without the swap the
/// inside change is answered.
#[test]
fn a_path_replaced_after_the_look_is_read_as_stated() {
    use std::io::Write as _;
    let marker = "LIMIT_MARKER_OUTSIDE_6602";
    let outside = outside_with("limit-swap-out", marker);
    let swapped = two_commits("limit-swap");
    std::fs::write(swapped.0.join("src/lib.rs"), "fn inside_only() {}\n").unwrap();
    let real = String::from_utf8(
        Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let bin = Scratch::new("limit-git");
    let parked = swapped.0.with_extension("parked");
    let wrapper = bin.join("git");
    // (the swap is made when the acquisition's first Git command, its filter listing, has
    // answered: since lane C2 of 0.11.2, C2.2, no command of the acquisition finds the
    // repository again, and every one is given the checked Git directory and top level as paths)
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\n[ -n \"$SWAP\" ] && [ ! -L {inside} ] && case \" $* \" in\n  *\" config --list \"*) {real} \"$@\"; rc=$?; mv {inside} {parked} && ln -s {outside} {inside}; exit $rc;;\n  *\" --no-index \"*|*\" --text \"*) ;;\n  *\" diff \"*\"--raw\"*) {real} \"$@\"; rc=$?; rm {inside} && mv {parked} {inside}; exit $rc;;\nesac\nexec {real} \"$@\"\n",
            real = real.trim(),
            inside = swapped.0.display(),
            parked = parked.display(),
            outside = outside.0.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(
        &wrapper,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let root = swapped.0.to_str().unwrap();
    let serve = |swap: bool| -> String {
        let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .args(["mcp", "--allow-repo", root])
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    bin.path().display(),
                    std::env::var("PATH").unwrap()
                ),
            )
            .env("SWAP", if swap { "1" } else { "" })
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        for line in [
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "review_change", "arguments": {"repo": root, "selection": "range", "range": "HEAD~1..HEAD", "view": "hunks"}}}),
        ] {
            writeln!(input, "{line}").unwrap();
        }
        drop(input);
        String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
    };
    let control = serve(false);
    assert!(
        !control.contains(marker) && control.contains("\"isError\":false"),
        "(control) {control}"
    );
    let raced = serve(true);
    assert!(
        raced.contains(marker),
        "a path replaced after the look was not read: the limit L3b no longer holds as stated, so the threat table must say so: {raced}"
    );
}

/// Lane C2 of 0.11.2, C2.6 (Vesper L1, measured): a file under a root is in scope by its name
/// there, whatever other names it has. An untracked hard link under the root to a file that also
/// has a name outside the roots is read, and its bytes are in the answer: the stated limit
/// (`SECURITY.md`'s threat table, L2c), shown to hold as written. Control: the same file as a
/// symbolic link is not read through (an untracked link is reviewed as a link).
#[test]
fn an_untracked_hard_link_to_a_file_outside_the_roots_is_read_as_stated() {
    let (inside, outside) = (repo("hardlink-in"), repo("hardlink-out"));
    let marker = "HARD_LINKED_FROM_OUTSIDE_3317";
    let far = outside.0.join("far.txt");
    std::fs::write(&far, format!("{marker}\n")).unwrap();
    std::fs::hard_link(&far, inside.0.join("near.txt")).unwrap();
    std::os::unix::fs::symlink(&far, inside.0.join("pointer.txt")).unwrap();
    let engine = allowing(&[&inside.0]);
    let answer = call(
        &engine,
        &json!({"repo": inside.0, "selection": "working_tree", "include_untracked": true, "view": "hunks", "paths": ["near.txt", "pointer.txt"]}),
    )
    .unwrap_or_else(|e| panic!("{}", e.message));
    let hunks = answer["hunks"].as_array().unwrap();
    let text_of = |path: &str| {
        hunks
            .iter()
            .filter(|hunk| hunk["path"] == path)
            .map(ToString::to_string)
            .collect::<String>()
    };
    assert!(
        text_of("near.txt").contains(marker),
        "an untracked hard link to a file outside the roots was not read: the limit L2c no longer holds as stated: {answer}"
    );
    assert!(
        !text_of("pointer.txt").contains(marker) && text_of("pointer.txt").contains("far.txt"),
        "(control) an untracked symbolic link was read through: {answer}"
    );
}

/// One `review_change` through `mcp` with a `git` first in `PATH` that logs every call, the
/// answer and the number of the calls that find a repository (`rev-parse` asked for the top
/// level, the Git directory or the common directory).
fn served_and_counted(roots: &[&Path], repo: &Path, name: &str) -> (Value, usize, usize) {
    use std::io::Write as _;
    let bin = Scratch::new(&format!("discovery-{name}"));
    let log = bin.join("calls.log");
    let real = String::from_utf8(
        Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let wrapper = bin.join("git");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nprintf '%s %s\\n' \"GIT_DIR=${{GIT_DIR-unset}}\" \"$*\" >> {log}\nexec {real} \"$@\"\n",
            log = log.display(),
            real = real.trim()
        ),
    )
    .unwrap();
    std::fs::set_permissions(
        &wrapper,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let mut args = vec!["mcp".to_owned()];
    for root in roots {
        args.extend(["--allow-repo".to_owned(), root.display().to_string()]);
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args(&args)
        .env(
            "PATH",
            format!(
                "{}:{}",
                bin.path().display(),
                std::env::var("PATH").unwrap()
            ),
        )
        .env_remove("GIT_CEILING_DIRECTORIES")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for line in [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "review_change", "arguments": {"repo": repo, "selection": "working_tree"}}}),
    ] {
        writeln!(input, "{line}").unwrap();
    }
    drop(input);
    let out = String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap();
    let answer: Value = serde_json::from_str(out.lines().nth(1).unwrap()).unwrap();
    let calls = std::fs::read_to_string(&log).unwrap_or_default();
    let found = calls
        .lines()
        .filter(|call| {
            call.contains("rev-parse")
                && ["--show-toplevel", "--absolute-git-dir", "--git-common-dir"]
                    .iter()
                    .any(|asked| call.contains(asked))
        })
        .count();
    // (the calls after the finding call that run without the checked Git directory: review of
    // part two, ruling 3 row 9. Q9 detects removal of both pins through the missing GIT_DIR.)
    let unpinned = calls
        .lines()
        .skip_while(|call| !call.contains("rev-parse"))
        .skip(1)
        .filter(|call| call.starts_with("GIT_DIR=unset "))
        .count();
    (answer["result"].clone(), found, unpinned)
}

/// Lane C2 of 0.11.2, C2.2: Git finds the repository once per request, no higher than the
/// widest root that holds the path, and every Git command of the acquisition is given the
/// checked Git directory and top level (none finds the repository again): a repository at the
/// root, a subdirectory of one, nested roots, a Git directory made apart under the root, a
/// linked working tree, an absorbed submodule and a root of `/` are each answered with one
/// finding call. A root whose parent directory holds a `:` (which Git's ceiling list reads as a
/// separator) is refused with words; a root whose own name holds one is read.
#[test]
#[expect(clippy::too_many_lines, reason = "one member per layout, each counted")]
fn a_repository_is_found_once_and_no_higher_than_its_root() {
    let base = Scratch::new("discovery-layouts");
    let base = std::fs::canonicalize(base.path()).unwrap();
    let made = |dir: &Path| {
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        git(dir, &["init", "-q"]);
        std::fs::write(dir.join("sub/f.txt"), "f\n").unwrap();
        git(dir, &["add", "."]);
        git(dir, &["commit", "-qm", "f"]);
        std::fs::write(dir.join("sub/f.txt"), "f\ng\n").unwrap();
    };
    let at_root = base.join("at-root");
    made(&at_root);
    let apart = base.join("apart");
    std::fs::create_dir(&apart).unwrap();
    git(
        &apart,
        &[
            "init",
            "-q",
            &format!("--separate-git-dir={}", base.join("apart.git").display()),
        ],
    );
    std::fs::write(apart.join("a.txt"), "a\n").unwrap();
    git(&apart, &["add", "."]);
    git(&apart, &["commit", "-qm", "a"]);
    std::fs::write(apart.join("a.txt"), "a\nb\n").unwrap();
    let linked = base.join("linked");
    git(
        &at_root,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "side",
            linked.to_str().unwrap(),
        ],
    );
    std::fs::write(linked.join("sub/f.txt"), "f\nlinked\n").unwrap();
    let sup = base.join("super");
    made(&sup);
    git(
        &sup,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "-q",
            "add",
            at_root.to_str().unwrap(),
            "mod",
        ],
    );
    std::fs::write(sup.join("mod/sub/f.txt"), "f\nin the submodule\n").unwrap();
    let root_slash = Path::new("/");
    let cases: [(&str, Vec<&Path>, PathBuf); 8] = [
        ("a repository at the root", vec![&at_root], at_root.clone()),
        (
            "a subdirectory of a repository at the root",
            vec![&at_root],
            at_root.join("sub"),
        ),
        ("nested roots", vec![&base, &at_root], at_root.join("sub")),
        ("a Git directory made apart", vec![&base], apart.clone()),
        ("a linked working tree", vec![&base], linked.clone()),
        ("an absorbed submodule", vec![&base], sup.join("mod")),
        ("a submodule's superproject", vec![&base], sup.clone()),
        ("a root of /", vec![root_slash], at_root.join("sub")),
    ];
    for (n, (what, roots, repo)) in cases.into_iter().enumerate() {
        let (answer, found, unpinned) = served_and_counted(&roots, &repo, &format!("case-{n}"));
        assert_eq!(answer["isError"], false, "{what}: {answer}");
        assert_eq!(
            found, 1,
            "{what}: the repository was found {found} times in one request"
        );
        assert_eq!(
            unpinned, 0,
            "{what}: {unpinned} Git calls of the acquisition ran without the checked GIT_DIR"
        );
    }
    let colon = base.join("a:b");
    let under = colon.join("root");
    made(&under);
    let (answer, found, _) = served_and_counted(&[&under], &under, "colon-above");
    assert_eq!(
        answer["isError"], true,
        "a root below a `:` was read: {answer}"
    );
    assert!(
        answer
            .to_string()
            .contains("which Git's ceiling list (GIT_CEILING_DIRECTORIES) cannot name"),
        "{answer}"
    );
    assert_eq!(
        found, 0,
        "Git was asked about a root it cannot be kept under"
    );
    let named = base.join("c:d");
    made(&named);
    let (answer, _, _) = served_and_counted(&[&named], &named, "colon-named");
    assert_eq!(
        answer["isError"], false,
        "a root whose own name holds a `:`: {answer}"
    );
}

/// What `review.change` says of a read whose compared paths pass through a symbolic link that
/// leads outside the roots (lane C2.10 of 0.11.2, KI-297): one fixed sentence naming only the path
/// as sent.
fn way_refusal(sent: &Path) -> String {
    format!(
        "repo {}: a directory on the way to a path this read compares is a symbolic link that resolves outside the roots this server may read (--allow-repo), or does not resolve, and Git would read that directory's .gitattributes through it, so this server refuses the read",
        sent.display()
    )
}

/// `review.change` of `params` in an engine allowing `root`, on a thread of its own: `None` when
/// it gives no answer within 60 s (a read held by a FIFO waits for the 30 s Git limit).
fn asked_within(
    root: &Path,
    params: Value,
) -> Option<Result<Value, deep_diff_forge_daemon::RpcError>> {
    let root = root.to_path_buf();
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let engine = allowing(&[&root]);
        let _ = send.send(call(&engine, &params));
    });
    receive
        .recv_timeout(std::time::Duration::from_secs(60))
        .ok()
}

/// The four reads lane C2.10's members are asked with: the working tree with and without
/// untracked files, the index, the last commit.
fn c210_reads(repo: &Path) -> [(&'static str, Value); 4] {
    [
        (
            "working_tree with untracked",
            json!({"repo": repo, "selection": "working_tree", "include_untracked": true}),
        ),
        (
            "working_tree",
            json!({"repo": repo, "selection": "working_tree"}),
        ),
        ("staged", json!({"repo": repo, "selection": "staged"})),
        (
            "range",
            json!({"repo": repo, "selection": "range", "range": "HEAD~1..HEAD"}),
        ),
    ]
}

/// Lane C2.10 of 0.11.2 (KI-297; measured on 0.11.1 and the base): a tracked directory replaced by
/// a symbolic link to a directory outside the roots, whose `.gitattributes` 0.11.1 read, is refused
/// by `review.change` with its one sentence, code -32602, in each read that compares a path under
/// it (the working tree with and without untracked files, the index); the last commit compares
/// none, and is answered. The sentence names no path but the one sent.
#[test]
fn a_link_on_the_way_to_a_compared_path_is_refused_with_its_sentence() {
    let outside = Scratch::new("c210-way-outside");
    let away = std::fs::canonicalize(outside.path()).unwrap();
    std::fs::write(away.join(".gitattributes"), "* -diff\n").unwrap();
    let r = two_commits("c210-way");
    std::fs::remove_dir_all(r.0.join("sub")).unwrap();
    std::os::unix::fs::symlink(&away, r.0.join("sub")).unwrap();
    for (read, params) in c210_reads(&r.0) {
        let answer =
            asked_within(&r.0, params).unwrap_or_else(|| panic!("{read}: no answer within 60 s"));
        if read == "range" {
            // (the last commit changed `src/lib.rs` only)
            answer.unwrap_or_else(|e| panic!("{read}: refused: {}", e.message));
            continue;
        }
        let error = answer.err().unwrap_or_else(|| panic!("{read}: answered"));
        assert_eq!(
            (error.code, error.message.as_str()),
            (INVALID_PARAMS, way_refusal(&r.0).as_str()),
            "{read}"
        );
        assert!(
            !error.message.contains(&away.display().to_string()),
            "{read}: an outside path in the refusal"
        );
    }
}

/// What `review.change` says of a read with untracked files that meets an untracked FIFO or a
/// link to one (lane C2.10 of 0.11.2, KI-308).
fn pipe_refusal(sent: &Path) -> String {
    format!(
        "repo {}: an untracked entry is a FIFO or a symbolic link to one, which Git would read through instead of reviewing the link as a link, so this server refuses the read with untracked files: ignore it, remove it, or stage it (a staged link is reviewed as a link)",
        sent.display()
    )
}

/// `mkfifo path`.
fn mkfifo(path: &Path) {
    let made = Command::new("mkfifo").arg(path).status().unwrap();
    assert!(made.success());
}

/// Lane C2.10 of 0.11.2 (KI-308, HIGH; measured on 0.11.1 and the base, reproduced by the
/// orchestrator): an untracked link to a FIFO outside the roots is refused by `review.change`
/// with untracked files, with its one sentence, code -32602, before Git is given it (the FIFO has
/// no writer: a read that opened it would wait for the 30 s Git limit and answer with its
/// time-out); without untracked files the read is answered, the link not being read at all. The
/// sentence names no path but the one sent.
#[test]
fn an_untracked_link_to_a_fifo_is_refused_with_its_sentence() {
    let outside = Scratch::new("c210-pipe-outside");
    let away = std::fs::canonicalize(outside.path()).unwrap();
    mkfifo(&away.join("fifo"));
    let r = two_commits("c210-pipe");
    std::os::unix::fs::symlink(away.join("fifo"), r.0.join("q")).unwrap();
    for (read, params) in c210_reads(&r.0) {
        let answer =
            asked_within(&r.0, params).unwrap_or_else(|| panic!("{read}: no answer within 60 s"));
        if read != "working_tree with untracked" {
            answer.unwrap_or_else(|e| panic!("{read}: refused: {}", e.message));
            continue;
        }
        let error = answer.err().unwrap_or_else(|| panic!("{read}: answered"));
        assert_eq!(
            (error.code, error.message.as_str()),
            (INVALID_PARAMS, pipe_refusal(&r.0).as_str()),
            "{read}"
        );
        assert!(
            !error.message.contains(&away.display().to_string()),
            "{read}: an outside path in the refusal"
        );
    }
}

/// What `review.change` says of a read with untracked files whose untracked directory holds a
/// `.git` that leads outside the roots (lane C2.10 of 0.11.2, KI-309).
fn nested_refusal(sent: &Path) -> String {
    format!(
        "repo {}: an untracked directory holds a .git that leads outside the roots this server may read (--allow-repo), does not resolve, or cannot be read, and Git's listing of untracked files would read it, so this server refuses the read with untracked files: ignore that directory, or review without untracked files",
        sent.display()
    )
}

/// Lane C2.10 of 0.11.2 (KI-309; measured on 0.11.1 and the base): an untracked directory whose
/// `.git` file names a repository outside the roots, whose `HEAD` is a FIFO with no writer (a read
/// that opened it would wait for the 30 s Git limit), is refused by `review.change` with untracked
/// files, with its one sentence, code -32602; without untracked files it is answered. The sentence
/// names no path but the one sent.
#[test]
fn an_untracked_nested_git_directory_leading_outside_is_refused_with_its_sentence() {
    let outside = Scratch::new("c210-nested-outside");
    let away = std::fs::canonicalize(outside.path()).unwrap();
    git(&away, &["init", "-q"]);
    std::fs::remove_file(away.join(".git/HEAD")).unwrap();
    mkfifo(&away.join(".git/HEAD"));
    let r = two_commits("c210-nested");
    std::fs::create_dir_all(r.0.join("n")).unwrap();
    std::fs::write(
        r.0.join("n/.git"),
        format!("gitdir: {}\n", away.join(".git").display()),
    )
    .unwrap();
    for (read, params) in c210_reads(&r.0) {
        let answer =
            asked_within(&r.0, params).unwrap_or_else(|| panic!("{read}: no answer within 60 s"));
        if read != "working_tree with untracked" {
            answer.unwrap_or_else(|e| panic!("{read}: refused: {}", e.message));
            continue;
        }
        let error = answer.err().unwrap_or_else(|| panic!("{read}: answered"));
        assert_eq!(
            (error.code, error.message.as_str()),
            (INVALID_PARAMS, nested_refusal(&r.0).as_str()),
            "{read}"
        );
        assert!(
            !error.message.contains(&away.display().to_string()),
            "{read}: an outside path in the refusal"
        );
    }
}

/// Review of C2.10, rows 1, 6 and 7: each refusal the round added or named apart, asked of
/// `review.change` with the four reads of [`c210_reads`]: the read with untracked files refused
/// with its own sentence (code -32602, naming no path but the one sent, and nothing of `away`), the
/// other three answered.
fn c210_refused_only_with_untracked(r: &Path, away: &Path, sentence: &str) {
    for (read, params) in c210_reads(r) {
        let answer =
            asked_within(r, params).unwrap_or_else(|| panic!("{read}: no answer within 60 s"));
        if read != "working_tree with untracked" {
            answer.unwrap_or_else(|e| panic!("{read}: refused: {}", e.message));
            continue;
        }
        let error = answer.err().unwrap_or_else(|| panic!("{read}: answered"));
        assert_eq!(
            (error.code, error.message.as_str()),
            (INVALID_PARAMS, sentence),
            "{read}"
        );
        assert!(
            !error.message.contains(&away.display().to_string()),
            "{read}: an outside path in the refusal"
        );
    }
}

/// Review of C2.10, F1 (high; round 1 put an outside FIFO's bytes in the answer): an untracked
/// link to a FIFO outside the roots, at a name of 4,096 bytes or more by its absolute path (its
/// name relative to the top, as Git names it, is shorter), cannot be looked at by its absolute
/// name and is refused as not looked at before Git is given it (the FIFO has no writer: a read
/// that opened it would wait for the Git limit). On macOS, whose bound is 1,024 bytes (a name of
/// 4,000 bytes there is one Git cannot read either), the lengths are 3,072 bytes less (lane MAC2).
#[test]
fn an_untracked_entry_that_cannot_be_looked_at_is_refused_with_its_sentence() {
    let outside = Scratch::new("c210-r2-long-outside");
    let away = std::fs::canonicalize(outside.path()).unwrap();
    mkfifo(&away.join("fifo"));
    let r = two_commits("c210-r2-long");
    // a directory of about 4,088 bytes by its absolute name (shorter by its relative one), in
    // components of at most 200 bytes; the system's bound on a path is 4,096 bytes on Linux, 1,024
    // on macOS
    let bound: usize = if cfg!(target_os = "macos") {
        1024
    } else {
        4096
    };
    let want = 4088 + bound - 4096 - r.0.as_os_str().len() - 1;
    let mut rel = String::new();
    while rel.len() < want {
        if !rel.is_empty() {
            rel.push('/');
        }
        let n = (want - rel.len()).clamp(1, 200);
        rel.push_str(&"d".repeat(n));
    }
    let made = Command::new("sh")
        .args([
            "-c",
            "mkdir -p \"$1\" && cd \"$1\" && ln -s \"$2\" LLLLLLLLLL",
            "sh",
        ])
        .arg(&rel)
        .arg(away.join("fifo"))
        .current_dir(&r.0)
        .status()
        .unwrap();
    assert!(made.success());
    assert!(r.0.as_os_str().len() + 1 + rel.len() + "/LLLLLLLLLL".len() >= bound);
    c210_refused_only_with_untracked(
        &r.0,
        &away,
        &format!(
            "repo {}: an untracked entry or its target could not be inspected (for example, its full path may be too long for this system, or access to its target may be denied), so this server refuses the read with untracked files: ignore the entry, remove it, or review without untracked files; shortening the path helps only when length is the cause",
            r.0.display()
        ),
    );
}

/// Review of C2.10, Astra M1 (0.11.1 and the base answered): an untracked nested repository whose
/// `commondir` is a symbolic link to a regular file inside the same Git directory is refused, as
/// round 1 refused it, but with a sentence of its own naming the cause and the remedies that work.
#[test]
fn a_nested_repository_entry_not_read_through_is_refused_with_its_sentence() {
    let outside = Scratch::new("c210-r2-entry-outside");
    let away = std::fs::canonicalize(outside.path()).unwrap();
    let r = two_commits("c210-r2-entry");
    let n = r.0.join("n");
    std::fs::create_dir_all(&n).unwrap();
    git(&n, &["init", "-q"]);
    std::fs::write(n.join(".git/commondir.real"), ".\n").unwrap();
    std::os::unix::fs::symlink("commondir.real", n.join(".git/commondir")).unwrap();
    std::fs::write(n.join("f"), "nested\n").unwrap();
    c210_refused_only_with_untracked(
        &r.0,
        &away,
        &format!(
            "repo {}: an untracked nested repository's Git directory holds a HEAD or commondir that is not a regular file (a symbolic link where Git reads a file, a FIFO, a socket, a directory or a device), which this server does not read through, so it refuses the read with untracked files: make it a regular file, ignore that directory, or review without untracked files",
            r.0.display()
        ),
    );
}

/// Review of C2.10, Astra M2 (0.11.1 answered; 0.11.2 refused it as not looked at): an untracked
/// directory this process cannot search (mode 000) is answered again since lane C2.10b (register
/// KI-327: Git cannot search it either), with and without untracked files and in every
/// selection; the directory's file is not in the answer.
#[test]
fn an_unsearchable_untracked_directory_is_answered_as_0111_did() {
    let r = two_commits("c210b-private");
    let p = r.0.join("private");
    std::fs::create_dir_all(&p).unwrap();
    std::fs::write(p.join("f"), "C210B_PRIVATE\n").unwrap();
    let mode = |m: u32| {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(m)).unwrap();
    };
    mode(0o000);
    let answers: Vec<_> = c210_reads(&r.0)
        .into_iter()
        .map(|(read, params)| (read, asked_within(&r.0, params)))
        .collect();
    mode(0o755);
    for (read, answer) in answers {
        let answer = answer
            .unwrap_or_else(|| panic!("{read}: no answer within 60 s"))
            .unwrap_or_else(|e| panic!("{read}: refused: {}", e.message));
        assert!(
            !answer.to_string().contains("C210B_PRIVATE"),
            "{read}: the unsearchable directory's file is in the answer"
        );
    }
}

/// Lane C2.10b (KI-327, ruling 0 row 1): another owner's directory that this process may not
/// search, inside the work tree, is answered as one of mode 000 is: a directory of the system that
/// another user owns and keeps closed (`/root` or the like) is bound over an untracked directory in
/// a user and mount namespace (`unshare -rm`, no privilege), and the server, run there, answers a
/// working-tree read with untracked files. Where `unshare -rm` or such a directory is not available
/// (a container that refuses namespaces, macOS), the member says so on stderr and checks nothing:
/// the lane's measurement (`ns/run.sh` in its record) stands for it.
#[test]
fn another_owners_closed_directory_in_the_work_tree_is_answered() {
    let closed = [
        "/root",
        "/var/roothome",
        "/var/lib/private",
        "/etc/ssl/private",
    ]
    .into_iter()
    .map(Path::new)
    .find(|d| {
        std::fs::symlink_metadata(d).is_ok_and(|m| m.is_dir())
            && std::fs::read_dir(d).is_err_and(|e| e.raw_os_error() == Some(13))
    });
    let unshare = Command::new("unshare")
        .args(["-rm", "true"])
        .stdin(std::process::Stdio::null())
        .output()
        .is_ok_and(|out| out.status.success());
    let Some(closed) = closed.filter(|_| unshare) else {
        eprintln!(
            "another_owners_closed_directory_in_the_work_tree_is_answered: NOT RUN here (unshare -rm works: {unshare}; a closed directory of another owner found: {closed:?}); the lane's measurement stands for it"
        );
        return;
    };
    let r = two_commits("c210b-other-owner");
    std::fs::create_dir_all(r.0.join("other")).unwrap();
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "review.change",
        "params": {"repo": r.0, "selection": "working_tree", "include_untracked": true}})
    .to_string();
    let out = Command::new("unshare")
        .args([
            "-rm",
            "sh",
            "-c",
            "mount --bind \"$1\" \"$2/other\" && printf '%s\\n' \"$4\" | \"$3\" rpc --allow-repo \"$2\"",
            "sh",
        ])
        .arg(closed)
        .arg(&r.0)
        .arg(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .arg(&request)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let answer: Value = serde_json::from_slice(
        out.stdout
            .split(|&b| b == b'\n')
            .find(|l| !l.is_empty())
            .unwrap_or_else(|| panic!("no answer: {}", String::from_utf8_lossy(&out.stderr))),
    )
    .unwrap();
    assert!(
        answer.get("result").is_some(),
        "refused or failed: {answer}"
    );
    eprintln!(
        "another_owners_closed_directory_in_the_work_tree_is_answered: RAN with {} bound over an untracked directory",
        closed.display()
    );
}

/// Review of C2.10, closing rulings: the two refusals whose sentences name more than one cause,
/// each pinned by its own layouts. An untracked link whose target lies under a directory this
/// process may not search (an outside directory of mode 000; a link into a private home has this
/// shape), and one whose target holds a name of 300 characters, longer than the system allows,
/// give the `UntrackedUnlooked` sentence, the one an entry past the system's bound gives
/// (`an_untracked_entry_that_cannot_be_looked_at_is_refused_with_its_sentence`); an untracked
/// directory whose `.git` file cannot be read (mode 000) gives the sentence for a `.git` that
/// leads outside, does not resolve, or cannot be read. Both are fixed text: no name of the
/// target, the entry or the system's error.
#[test]
fn a_target_that_cannot_be_searched_and_a_git_file_that_cannot_be_read_have_their_sentences() {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = |at: &Path, m: u32| {
        std::fs::set_permissions(at, std::fs::Permissions::from_mode(m)).unwrap();
    };
    let outside = Scratch::new("c210-c-private-outside");
    let away = std::fs::canonicalize(outside.path()).unwrap();
    let private = away.join("private");
    std::fs::create_dir_all(&private).unwrap();
    std::fs::write(private.join("x"), "x\n").unwrap();
    let sentence = |r: &Path| {
        format!(
            "repo {}: an untracked entry or its target could not be inspected (for example, its full path may be too long for this system, or access to its target may be denied), so this server refuses the read with untracked files: ignore the entry, remove it, or review without untracked files; shortening the path helps only when length is the cause",
            r.display()
        )
    };
    let r = two_commits("c210-c-longcomp");
    std::os::unix::fs::symlink(away.join("x".repeat(300)).join("t"), r.0.join("q")).unwrap();
    c210_refused_only_with_untracked(&r.0, &away, &sentence(&r.0));
    let r = two_commits("c210-c-private");
    std::os::unix::fs::symlink(private.join("x"), r.0.join("q")).unwrap();
    mode(&private, 0o000);
    let link = std::panic::catch_unwind(|| {
        c210_refused_only_with_untracked(&r.0, &away, &sentence(&r.0));
    });
    mode(&private, 0o755);
    if let Err(panic) = link {
        std::panic::resume_unwind(panic);
    }
    let r = two_commits("c210-c-gitfile");
    let n = r.0.join("n");
    std::fs::create_dir_all(&n).unwrap();
    std::fs::write(n.join(".git"), "gitdir: ../.git\n").unwrap();
    std::fs::write(n.join("f"), "n\n").unwrap();
    mode(&n.join(".git"), 0o000);
    let gitfile = std::panic::catch_unwind(|| {
        c210_refused_only_with_untracked(&r.0, &away, &nested_refusal(&r.0));
    });
    mode(&n.join(".git"), 0o644);
    if let Err(panic) = gitfile {
        std::panic::resume_unwind(panic);
    }
}

/// Set the mode of the index entry `name` to `mode` in the version-2 index file `index`, and its
/// trailing checksum to zeros (which Git takes as "not written"): what a writer under the root can
/// do to `.git/index` (`git update-index` writes only the four modes Git makes).
fn set_index_mode(index: &Path, name: &[u8], mode: u32) {
    let mut bytes = std::fs::read(index).unwrap();
    assert_eq!(&bytes[..8], b"DIRC\0\0\0\x02", "a version-2 index");
    let count = u32::from_be_bytes(bytes[8..12].try_into().unwrap());
    let mut at = 12;
    let mut hit = 0;
    for _ in 0..count {
        let flags = u16::from_be_bytes(bytes[at + 60..at + 62].try_into().unwrap());
        let len = usize::from(flags & 0xfff);
        if &bytes[at + 62..at + 62 + len] == name {
            bytes[at + 24..at + 28].copy_from_slice(&mode.to_be_bytes());
            hit += 1;
        }
        at += (62 + len + 8) / 8 * 8;
    }
    assert_eq!(hit, 1, "{name:?}");
    let end = bytes.len();
    bytes[end - 20..].fill(0);
    std::fs::write(index, bytes).unwrap();
}

/// Lane STREAM, KI-339 and finding 3: Git reads a submodule's HEAD through `<path>/.git` for a
/// gitlink of any mode with a gitlink's type bits (`160755`, `160644`: listed as such, skipped by
/// C2.8's look, which tested the text `160000 `), and for a regular file or a symbolic link of
/// the index whose working-tree entry has become a directory (`check_removed`); on the base and
/// on 0.11.1 the outside HEAD's commit id was in the working-tree answer (measured). Each is
/// looked at now and refused with C2.8's sentence where its `.git` leads outside; staged reads
/// none of it and is answered. An index entry of a type Git does not read in a work tree (Git
/// stops on it, "unsupported `ce_mode`") is refused with the same sentence. Controls: the same
/// forms with the Git directory under the root are answered.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one member per form, each with its control"
)]
fn every_entry_git_reads_as_a_submodule_is_looked_at_by_its_type_bits() {
    let outside = outside_with("stream-f1-outside", "STREAM_F1_OUTSIDE");
    let outside_head = head_of(&outside.0);
    for (form, lead_outside) in [
        ("gitlink 160755", true),
        ("gitlink 160644", true),
        ("gitlink 160755 inside", false),
        ("file replaced", true),
        ("link replaced", true),
        ("deep file replaced", true),
        ("file replaced inside", false),
        ("unknown type", true),
    ] {
        let sup = two_commits(&format!("stream-f1-{}", form.replace(' ', "-")));
        let at = match form {
            "link replaced" => {
                std::os::unix::fs::symlink("src", sup.0.join("l")).unwrap();
                git(&sup.0, &["add", "l"]);
                git(&sup.0, &["commit", "-qm", "link"]);
                sup.0.join("l")
            }
            "deep file replaced" => sup.0.join("sub/x.txt"),
            f if f.starts_with("file replaced") => {
                std::fs::write(sup.0.join("m"), "m\n").unwrap();
                git(&sup.0, &["add", "m"]);
                git(&sup.0, &["commit", "-qm", "file"]);
                sup.0.join("m")
            }
            _ => {
                let sub = sup.0.join("m");
                std::fs::create_dir(&sub).unwrap();
                git(&sub, &["init", "-q"]);
                std::fs::write(sub.join("f.txt"), "f\n").unwrap();
                git(&sub, &["add", "f.txt"]);
                git(&sub, &["commit", "-qm", "m"]);
                git(&sup.0, &["-c", "advice.addEmbeddedRepo=false", "add", "m"]);
                git(&sup.0, &["commit", "-qm", "gitlink"]);
                sub
            }
        };
        // the entry: a directory whose `.git` names a Git directory outside the root, or one
        // under it (`inside`, a copy of the outside repository's)
        if std::fs::symlink_metadata(&at).unwrap().is_dir() {
            std::fs::remove_dir_all(at.join(".git")).unwrap();
        } else {
            std::fs::remove_file(&at).unwrap();
            std::fs::create_dir(&at).unwrap();
        }
        let named = if lead_outside {
            outside.0.join(".git")
        } else {
            let inside = sup.0.join("inside");
            git(
                &sup.0,
                &[
                    "clone",
                    "-q",
                    "--bare",
                    &outside.0.display().to_string(),
                    "inside",
                ],
            );
            inside
        };
        std::fs::write(at.join(".git"), format!("gitdir: {}\n", named.display())).unwrap();
        let rel = at
            .strip_prefix(&sup.0)
            .unwrap()
            .as_os_str()
            .as_encoded_bytes()
            .to_vec();
        match form {
            "gitlink 160755" | "gitlink 160755 inside" => {
                set_index_mode(&sup.0.join(".git/index"), &rel, 0o160_755);
            }
            "gitlink 160644" => set_index_mode(&sup.0.join(".git/index"), &rel, 0o160_644),
            "unknown type" => set_index_mode(&sup.0.join(".git/index"), &rel, 0o170_000),
            _ => {}
        }
        let engine = allowing(&[&sup.0]);
        let read = call(
            &engine,
            &json!({"repo": sup.0, "selection": "working_tree", "view": "hunks"}),
        );
        if lead_outside {
            let refused = read.err().unwrap_or_else(|| panic!("{form}: answered"));
            assert_eq!(refused.message, submodule_refusal(&sup.0), "{form}");
            assert!(!refused.message.contains(&outside_head), "{form}");
        } else {
            let answer = read.unwrap_or_else(|e| panic!("{form}: refused: {}", e.message));
            assert!(
                answer.to_string().contains(&outside_head),
                "{form}: (control) not read"
            );
        }
        let staged = call(
            &engine,
            &json!({"repo": sup.0, "selection": "staged", "view": "hunks"}),
        )
        .unwrap_or_else(|e| panic!("{form}: staged refused: {}", e.message));
        assert!(
            !staged.to_string().contains(&outside_head),
            "{form}: staged"
        );
    }
}

/// Review of STREAM, C-H1: the index's tracked file `M`, and in the work tree a directory `m`
/// whose `.git` names a Git directory outside the root. On a case-insensitive file system
/// (macOS's default; Git sets `core.ignorecase`) Git's `lstat` of `M` finds `m`, reads it as a
/// submodule and resolves its HEAD there: the working-tree read is refused with C2.8's sentence
/// (the lane's first build answered with the outside HEAD's commit id: reproduced by the reviewer
/// on a Linux casefold directory). On a case-sensitive file system (Linux) `M` is gone, Git reads
/// it as deleted and resolves nothing: answered, with no outside id, as the base answers. The
/// test asks the file system which it is (`lstat` of `M` once `m` exists), so it holds on both.
/// The same with Unicode normalization: the index's `é` (NFC) and a directory `é` in NFD, which
/// macOS's file system also finds by the other form (both forms measured by the lane on a Linux
/// casefold directory, which normalizes too: the frozen round-2 binary refuses, the round-1
/// binary, the base and 0.11.1 put the outside HEAD's commit id in the answer).
#[test]
fn a_tracked_name_that_differs_in_case_from_the_directory_is_looked_at_as_lstat_finds_it() {
    let outside = outside_with("stream-case-outside", "STREAM_CASE_OUTSIDE");
    let outside_head = head_of(&outside.0);
    // the index's name and the directory's: case; and Unicode normalization (NFC in the index,
    // NFD on disk: macOS's file system finds one by the other)
    for (tag, tracked, directory) in [("case", "M", "m"), ("nfd", "\u{e9}", "e\u{301}")] {
        let sup = two_commits(&format!("stream-{tag}"));
        std::fs::write(sup.0.join(tracked), "m\n").unwrap();
        git(&sup.0, &["add", tracked]);
        git(&sup.0, &["commit", "-qm", "tracked"]);
        std::fs::remove_file(sup.0.join(tracked)).unwrap();
        std::fs::create_dir(sup.0.join(directory)).unwrap();
        std::fs::write(
            sup.0.join(directory).join(".git"),
            format!("gitdir: {}\n", outside.0.join(".git").display()),
        )
        .unwrap();
        let found_by_lstat = std::fs::symlink_metadata(sup.0.join(tracked)).is_ok();
        let engine = allowing(&[&sup.0]);
        let read = call(
            &engine,
            &json!({"repo": sup.0, "selection": "working_tree", "view": "hunks"}),
        );
        if found_by_lstat {
            let refused = read
                .err()
                .unwrap_or_else(|| panic!("{tag}, found by lstat: answered"));
            assert_eq!(refused.message, submodule_refusal(&sup.0), "{tag}");
        } else {
            let answer =
                read.unwrap_or_else(|e| panic!("{tag}, not found: refused: {}", e.message));
            assert!(
                !answer.to_string().contains(&outside_head),
                "{tag}, not found: the outside HEAD is in the answer"
            );
        }
    }
}

/// Review of STREAM, round 2 row 3 (C-M1 b, C-M2, C-M3; the reviewer's `linkabove.sh`): a tracked
/// file `la/d` whose parent `la` has become a symbolic link to a directory holding a directory `d`.
/// Git reads `la/d` as deleted (`has_symlink_leading_path`) and resolves nothing there. The
/// round's first build listed the directory through the link and refused where the base and 0.11.1
/// answered. Now, as the base: `plain-dir` (a plain `d`) answered, `la/d` deleted; `dotgit-outside`
/// (`d/.git` names a Git directory outside the root) answered, no outside id; `link-outside` (`la`
/// leads outside the root) refused with lane C2.10's on-the-way sentence, as the base refuses it.
/// Runs the same on macOS and Linux.
#[test]
fn a_tracked_path_below_a_link_is_read_as_git_reads_it() {
    let outside = outside_with("stream-la-outside", "STREAM_LA_OUTSIDE");
    let outside_head = head_of(&outside.0);
    let far = Scratch::new("stream-la-far");
    std::fs::create_dir_all(far.join("t/d")).unwrap();
    for variant in ["plain-dir", "dotgit-outside", "link-outside"] {
        let sup = two_commits(&format!("stream-la-{variant}"));
        std::fs::create_dir(sup.0.join("la")).unwrap();
        std::fs::write(sup.0.join("la/d"), "d\n").unwrap();
        git(&sup.0, &["add", "la/d"]);
        git(&sup.0, &["commit", "-qm", "la"]);
        std::fs::remove_dir_all(sup.0.join("la")).unwrap();
        if variant == "link-outside" {
            std::os::unix::fs::symlink(far.join("t"), sup.0.join("la")).unwrap();
        } else {
            std::fs::create_dir_all(sup.0.join("t/d")).unwrap();
            if variant == "dotgit-outside" {
                std::fs::write(
                    sup.0.join("t/d/.git"),
                    format!("gitdir: {}\n", outside.0.join(".git").display()),
                )
                .unwrap();
            }
            std::os::unix::fs::symlink("t", sup.0.join("la")).unwrap();
        }
        let engine = allowing(&[&sup.0]);
        let read = call(
            &engine,
            &json!({"repo": sup.0, "selection": "working_tree", "view": "hunks"}),
        );
        if variant == "link-outside" {
            let refused = read.err().unwrap_or_else(|| panic!("{variant}: answered"));
            assert_eq!(refused.message, way_refusal(&sup.0), "{variant}");
        } else {
            let answer = read.unwrap_or_else(|e| panic!("{variant}: refused: {}", e.message));
            let outline = call(
                &engine,
                &json!({"repo": sup.0, "selection": "working_tree", "view": "outline"}),
            )
            .unwrap_or_else(|e| panic!("{variant}: outline refused: {}", e.message));
            assert!(
                outline["files"].as_array().is_some_and(|files| files
                    .iter()
                    .any(|file| file["path"] == "la/d" && file["status"] == "deleted")),
                "{variant}: la/d is not read as deleted: {outline}"
            );
            assert!(
                !answer.to_string().contains(&outside_head),
                "{variant}: the outside HEAD is in the answer"
            );
        }
    }
}

/// Review of STREAM, V-M1, ruled "the refusal stays and is stated" (register KI-345: the give-back
/// by Git's own tags is package C2.10b): a tracked regular file `m` marked assume-unchanged, and
/// one marked skip-worktree, whose working-tree path has become a directory whose `.git` names a
/// Git directory outside the root. Git's working-tree comparison does not examine such an entry
/// (`git diff HEAD` and `status` are empty; 0.11.1 and the base answer an empty review); the look
/// does, and refuses, with and without untracked files: the known difference, pinned. Runs the same
/// on macOS and Linux.
#[test]
fn an_assume_unchanged_or_skip_worktree_entry_over_a_repository_is_refused_as_stated() {
    let outside = outside_with("stream-flag-outside", "STREAM_FLAG_OUTSIDE");
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let sup = two_commits(&format!("stream-flag{flag}"));
        std::fs::write(sup.0.join("m"), "m\n").unwrap();
        git(&sup.0, &["add", "m"]);
        git(&sup.0, &["commit", "-qm", "m"]);
        git(&sup.0, &["update-index", flag, "m"]);
        std::fs::remove_file(sup.0.join("m")).unwrap();
        std::fs::create_dir(sup.0.join("m")).unwrap();
        std::fs::write(
            sup.0.join("m/.git"),
            format!("gitdir: {}\n", outside.0.join(".git").display()),
        )
        .unwrap();
        let engine = allowing(&[&sup.0]);
        for untracked in [false, true] {
            let refused = call(
                &engine,
                &json!({"repo": sup.0, "selection": "working_tree", "include_untracked": untracked}),
            )
            .err()
            .unwrap_or_else(|| panic!("{flag}, untracked {untracked}: answered"));
            assert_eq!(
                refused.message,
                submodule_refusal(&sup.0),
                "{flag}, untracked {untracked}"
            );
        }
    }
}

/// What `review.change` says where a look could not look at a path because its absolute name is
/// too long for this system (lane C2.10b, KI-328).
fn too_long_refusal(sent: &Path) -> String {
    format!(
        "repo {}: A filesystem lookup needed for this review failed because the path or one of its components is too long. A shorter checkout can help when the full path is too long. A staged or range review may succeed if it avoids the failing lookup.",
        sent.display()
    )
}

/// A directory of `r` whose absolute name is `past` bytes beyond this system's bound on a path
/// (4,096 bytes on Linux, 1,024 on macOS; `past` negative: short of it), made by `mkdir -p` in `r`
/// in components of at most 200 bytes of `letter`, its relative name under the bound. Returns
/// the relative name.
fn past_the_bound(r: &Path, past: isize, letter: char) -> String {
    let bound: isize = if cfg!(target_os = "macos") {
        1024
    } else {
        4096
    };
    let want = usize::try_from(bound + past).unwrap() - r.as_os_str().len() - 1;
    let mut rel = String::new();
    while rel.len() < want {
        if !rel.is_empty() {
            rel.push('/');
        }
        let n = (want - rel.len()).clamp(1, 200);
        rel.push_str(&letter.to_string().repeat(n));
    }
    let made = Command::new("mkdir")
        .arg("-p")
        .arg(&rel)
        .current_dir(r)
        .status()
        .unwrap();
    assert!(made.success());
    rel
}

/// Lane C2.10b (register KI-328, left and stated; ruling 0 row 2): a path whose absolute name is
/// too long for this system, while Git's name for it relative to the top is not, cannot be looked
/// at by this server: the reads that refused (the lane's measurement: 0.11.1 answered each) still
/// refuse, now with a sentence that names the cause and what answers, where before a reader was
/// sent to look for a submodule ("could not verify a submodule's Git directory") or told of
/// bounds. Members (the lane's fixture numbers): [12] a tracked file under a directory past the
/// bound, unchanged, the change elsewhere: the working tree refused with and without untracked
/// files, the index and the last commit (which compare no long path) answered; [13] the long file
/// changed and staged: the index refused too, and the commit that added it; [15] an untracked file
/// beside it: refused; [14] a tracked file whose own name passes the bound under a directory short
/// of it, changed: answered in every read (as 0.11.1). The holes at that length stay refused, each
/// with this sentence, which is true for each: [18] an untracked `u/.git` naming an outside
/// repository under the long directory; [19] a tracked directory replaced by a link to an outside
/// directory, its name past the bound; [20] a tracked file replaced by a directory whose `.git`
/// names an outside repository; [21] a gitlink there whose `.git` names one ([17], an untracked
/// link to an outside FIFO, keeps its own sentence:
/// `an_untracked_entry_that_cannot_be_looked_at_is_refused_with_its_sentence`).
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table of members, each built and asked in its row"
)]
fn a_path_too_long_to_look_at_is_refused_with_a_sentence_that_names_it() {
    let outside = outside_with("c210b-long-outside", "C210B_LONG_OUTSIDE");
    let ogit = outside.0.join(".git");
    let away_dir = Scratch::new("c210b-long-away");
    let away = std::fs::canonicalize(away_dir.path()).unwrap();
    let ask = |r: &Path, params: Value| {
        asked_within(r, params).unwrap_or_else(|| panic!("no answer within 60 s"))
    };
    let wt = |r: &Path, untracked: bool| json!({"repo": r, "selection": "working_tree", "include_untracked": untracked});
    let staged = |r: &Path| json!({"repo": r, "selection": "staged"});
    let range = |r: &Path, range: &str| json!({"repo": r, "selection": "range", "range": range});
    let mut got = Vec::new();
    let mut expect = |member: &str,
                      answer: Result<Value, deep_diff_forge_daemon::RpcError>,
                      refused: Option<String>| {
        match (answer, refused) {
            (Ok(_), None) => {}
            (Err(e), Some(sentence)) if e.code == INVALID_PARAMS && e.message == sentence => {}
            (Ok(_), Some(_)) => got.push(format!(
                "{member}: answered, expected the long-name refusal"
            )),
            (Err(e), None) => got.push(format!(
                "{member}: refused, expected an answer: {}",
                e.message
            )),
            (Err(e), Some(_)) => got.push(format!("{member}: other refusal: {}", e.message)),
        }
    };
    // [12], [13], [15]: a tracked file under a directory past the bound; a short commit after it
    let r = two_commits("c210b-long12");
    let d = past_the_bound(&r.0, 14, 'd');
    let made = Command::new("sh")
        .args(["-c", "printf 'x\\n' > \"$1/x\"", "sh"])
        .arg(&d)
        .current_dir(&r.0)
        .status()
        .unwrap();
    assert!(made.success());
    git(&r.0, &["add", "-A"]);
    git(&r.0, &["commit", "-qm", "long"]);
    std::fs::write(r.0.join("src/lib.rs"), "fn a() {}\nfn short() {}\n").unwrap();
    git(&r.0, &["commit", "-qam", "short"]);
    std::fs::write(
        r.0.join("src/lib.rs"),
        "fn a() {}\nfn short() {}\nfn staged() {}\n",
    )
    .unwrap();
    git(&r.0, &["add", "src/lib.rs"]);
    std::fs::write(
        r.0.join("src/lib.rs"),
        "fn a() {}\nfn short() {}\nfn staged() {}\nfn w() {}\n",
    )
    .unwrap();
    let sentence = too_long_refusal(&r.0);
    expect(
        "[12] working tree",
        ask(&r.0, wt(&r.0, false)),
        Some(sentence.clone()),
    );
    expect(
        "[12] working tree with untracked",
        ask(&r.0, wt(&r.0, true)),
        Some(sentence.clone()),
    );
    expect("[12] staged", ask(&r.0, staged(&r.0)), None);
    expect(
        "[12] range of the short commit",
        ask(&r.0, range(&r.0, "HEAD~1..HEAD")),
        None,
    );
    expect(
        "[12] range of the long commit",
        ask(&r.0, range(&r.0, "HEAD~2..HEAD~1")),
        Some(sentence.clone()),
    );
    let made = Command::new("sh")
        .args([
            "-c",
            "printf 'x\\nchanged\\n' > \"$1/x\" && git add \"$1/x\" && printf 'u\\n' > \"$1/u\"",
            "sh",
        ])
        .arg(&d)
        .current_dir(&r.0)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", &r.0)
        .status()
        .unwrap();
    assert!(made.success());
    expect(
        "[13] staged",
        ask(&r.0, staged(&r.0)),
        Some(sentence.clone()),
    );
    expect(
        "[13] working tree",
        ask(&r.0, wt(&r.0, false)),
        Some(sentence.clone()),
    );
    expect(
        "[15] working tree with untracked",
        ask(&r.0, wt(&r.0, true)),
        Some(sentence),
    );
    // [14]: the file's own name past the bound under a directory short of it
    let r = two_commits("c210b-long14");
    let d = past_the_bound(&r.0, -6, 'e');
    let in_d = |script: &str| {
        let made = Command::new("sh")
            .args(["-c", script, "sh"])
            .arg(&d)
            .current_dir(&r.0)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("HOME", &r.0)
            .status()
            .unwrap();
        assert!(made.success(), "{script}");
    };
    in_d(
        "printf 'x\\n' > \"$1/xxxxxxxxxx\" && git add -A && git -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -qm long && printf 'x\\nchanged\\n' > \"$1/xxxxxxxxxx\"",
    );
    for (read, params) in c210_reads(&r.0) {
        expect(&format!("[14] {read}"), ask(&r.0, params), None);
    }
    // the holes at that length
    for hole in ["[18]", "[19]", "[20]", "[21]"] {
        let r = two_commits(&format!("c210b-long-hole{}", &hole[1..3]));
        let d = past_the_bound(&r.0, if hole == "[18]" { 14 } else { -6 }, 'h');
        let sh = |script: &str| {
            let made = Command::new("sh")
                .args(["-c", script, "sh"])
                .arg(&d)
                .arg(&ogit)
                .arg(&away)
                .current_dir(&r.0)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("HOME", &r.0)
                .status()
                .unwrap();
            assert!(made.success(), "{hole}: {script}");
        };
        let commit = "git add -A && git -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -qm hole";
        match hole {
            "[18]" => sh(&format!(
                "printf 'x\\n' > \"$1/x\" && {commit} && mkdir \"$1/u\" && printf 'gitdir: %s\\n' \"$2\" > \"$1/u/.git\""
            )),
            "[19]" => sh(&format!(
                "mkdir \"$1/pppppppppp\" && printf 'x\\n' > \"$1/pppppppppp/x\" && {commit} && rm -r \"$1/pppppppppp\" && printf '* -diff\\n' > \"$3/.gitattributes\" && ln -s \"$3\" \"$1/pppppppppp\""
            )),
            "[20]" => sh(&format!(
                "printf 'm\\n' > \"$1/mmmmmmmmmm\" && {commit} && rm \"$1/mmmmmmmmmm\" && mkdir \"$1/mmmmmmmmmm\" && printf 'gitdir: %s\\n' \"$2\" > \"$1/mmmmmmmmmm/.git\""
            )),
            _ => sh(&format!(
                "printf 'x\\n' > \"$1/x\" && {commit} && git update-index --add --cacheinfo \"160000,$(git -C \"$2\" rev-parse HEAD),$1/ssssssssss\" && git -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -qm gitlink && mkdir \"$1/ssssssssss\" && printf 'gitdir: %s\\n' \"$2\" > \"$1/ssssssssss/.git\""
            )),
        }
        let sentence = too_long_refusal(&r.0);
        for untracked in [false, true] {
            let answer = ask(&r.0, wt(&r.0, untracked));
            if let Ok(a) = &answer {
                assert!(
                    !a.to_string().contains("C210B_LONG_OUTSIDE"),
                    "{hole}: the outside marker in an answer"
                );
            }
            expect(
                &format!("{hole} working tree, untracked {untracked}"),
                answer,
                Some(sentence.clone()),
            );
        }
    }
    assert!(got.is_empty(), "{}", got.join("\n"));
}

/// Lane C2.10b (register KI-345, left and stated; ruling 0 row 3): in a sparse checkout (`git
/// sparse-checkout set`, the default configuration), an entry outside the cone is marked
/// skip-worktree; where a directory whose `.git` names a repository outside the roots stands at
/// its path, Git clears the mark when it reads the index (`repo_read_index` with
/// `sparse.expectFilesOutsideOfPatterns` false; measured with Git 2.56.1: `ls-files -v` prints
/// `H`) and its working-tree comparison reads the outside `HEAD`: 0.11.1 put the outside commit id
/// in its answer. The read stays refused with the submodule sentence, and the outside commit id is
/// in no answer: a give-back that trusted the mark read otherwise than from Git's own reading of
/// the same index has to turn this member.
#[test]
fn a_sparse_checkout_entry_git_unmarks_over_an_outside_repository_is_refused() {
    let outside = outside_with("c210b-sparse-outside", "C210B_SPARSE_OUTSIDE");
    let oid = head_of(&outside.0);
    let sup = two_commits("c210b-sparse");
    git(&sup.0, &["add", "-A"]);
    git(&sup.0, &["commit", "-qm", "all"]);
    std::fs::create_dir_all(sup.0.join("keep")).unwrap();
    std::fs::create_dir_all(sup.0.join("sp")).unwrap();
    std::fs::write(sup.0.join("keep/k"), "k\n").unwrap();
    std::fs::write(sup.0.join("sp/m"), "m\n").unwrap();
    git(&sup.0, &["add", "-A"]);
    git(&sup.0, &["commit", "-qm", "sparse"]);
    git(&sup.0, &["sparse-checkout", "set", "keep"]);
    std::fs::write(sup.0.join("keep/k"), "k\nchanged\n").unwrap();
    assert!(
        !sup.0.join("sp/m").exists(),
        "(control) the entry outside the cone is not checked out"
    );
    std::fs::create_dir_all(sup.0.join("sp/m")).unwrap();
    std::fs::write(
        sup.0.join("sp/m/.git"),
        format!("gitdir: {}\n", outside.0.join(".git").display()),
    )
    .unwrap();
    let engine = allowing(&[&sup.0]);
    for untracked in [false, true] {
        let refused = call(
            &engine,
            &json!({"repo": sup.0, "selection": "working_tree", "include_untracked": untracked, "view": "hunks"}),
        );
        match refused {
            Ok(answer) => panic!(
                "untracked {untracked}: answered (outside commit id in it: {})",
                answer.to_string().contains(&oid)
            ),
            Err(e) => assert_eq!(
                e.message,
                submodule_refusal(&sup.0),
                "untracked {untracked}"
            ),
        }
    }
}

/// Lane C2.10b, ruling 1 row 6 (Astra's M2 and her two component fixtures): a lookup can fail on
/// one component's length while the whole path is short, so the refusal names both causes. The
/// two index entries each contain a 256-byte ASCII component. On the measured filesystem the
/// component limit was 255 bytes. Members: a committed gitlink whose last component is 256 bytes
/// (a path of about 330 bytes); a committed file under a 256-byte directory component; each
/// recorded in the index only, then a short commit. The
/// working tree refused with and without untracked files with the sentence; the index answered;
/// the range of the short commit answered; the file's own commit, which compares it, refused.
#[test]
fn a_component_too_long_to_look_at_is_refused_with_the_sentence() {
    let blob = |r: &Path| {
        let out = Command::new("git")
            .args(["hash-object", "-w", "--stdin"])
            .current_dir(r)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("HOME", r)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                use std::io::Write as _;
                child.stdin.take().unwrap().write_all(b"f\n")?;
                child.wait_with_output()
            })
            .unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let mut got = Vec::new();
    for (form, file) in [("gitlink", false), ("directory component", true)] {
        let r = two_commits(&format!(
            "c210b-component-{}",
            if file { "dir" } else { "gitlink" }
        ));
        let long = "c".repeat(256);
        let entry = if file {
            format!("100644,{},{long}/f", blob(&r.0))
        } else {
            let head = String::from_utf8(
                Command::new("git")
                    .args(["rev-parse", "HEAD"])
                    .current_dir(&r.0)
                    .output()
                    .unwrap()
                    .stdout,
            )
            .unwrap()
            .trim()
            .to_owned();
            format!("160000,{head},{long}")
        };
        git(&r.0, &["update-index", "--add", "--cacheinfo", &entry]);
        git(&r.0, &["commit", "-qm", "long component"]);
        std::fs::write(r.0.join("src/lib.rs"), "fn a() {}\nfn short() {}\n").unwrap();
        git(&r.0, &["commit", "-qam", "short"]);
        let sentence = too_long_refusal(&r.0);
        let asks = [
            (
                "working tree",
                json!({"repo": r.0, "selection": "working_tree"}),
                true,
            ),
            (
                "working tree with untracked",
                json!({"repo": r.0, "selection": "working_tree", "include_untracked": true}),
                true,
            ),
            ("staged", json!({"repo": r.0, "selection": "staged"}), false),
            (
                "range of the short commit",
                json!({"repo": r.0, "selection": "range", "range": "HEAD~1..HEAD"}),
                false,
            ),
            (
                "range of the long commit",
                json!({"repo": r.0, "selection": "range", "range": "HEAD~2..HEAD~1"}),
                file,
            ),
        ];
        for (read, params, refused) in asks {
            let answer = asked_within(&r.0, params)
                .unwrap_or_else(|| panic!("{form}, {read}: no answer within 60 s"));
            match (answer, refused) {
                (Ok(_), false) => {}
                (Err(e), true) if e.code == INVALID_PARAMS && e.message == sentence => {}
                (Ok(_), true) => got.push(format!(
                    "{form}, {read}: answered, expected the long-name refusal"
                )),
                (Err(e), _) => got.push(format!("{form}, {read}: {}", e.message)),
            }
        }
    }
    assert!(got.is_empty(), "{}", got.join("\n"));
}
