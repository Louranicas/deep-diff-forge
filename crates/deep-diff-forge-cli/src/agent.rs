// Expert circle 2026-10-28, Tier 3: turnkey agent setup and a parity doctor.
//! `agent setup` prints, never writes, the configuration that registers this binary's MCP server
//! with Claude Code or Codex, and with `--hooks` the Claude Code hooks that run it during a
//! session. `agent doctor` proves, in-process, that the surfaces an agent will use agree: the MCP
//! handshake and tool list, and one sealed document across the CLI path, the daemon's dispatcher
//! and MCP. `agent hook` answers one hook event ([`crate::hook_run`]).

use crate::{emit, mcp};
use deep_diff_forge_core::{display_safe, exit, json_escape};
use serde_json::{Value, json};

const SETUP_USAGE: &str = "deep-diff-forge agent setup --client claude|codex [--allow-repo PATH]... [--hooks [--judge PATH] [--policy NAME] [--ranker-dir DIR]] [--json]";
const DOCTOR_USAGE: &str = "deep-diff-forge agent doctor [--gate [--judge PATH] [--policy NAME] [--ranker-dir DIR]] [--json]";

/// `agent setup`, `agent doctor`, `agent check`, `agent verify-branch`, `agent policy-accept` or
/// `agent hook`.
pub(crate) fn run(args: &[String]) {
    let rest = args.get(1..).unwrap_or_default();
    match args.first().map(String::as_str) {
        Some("setup") => setup(rest),
        Some("doctor") => doctor(rest),
        Some("check") => crate::agent_check::run(rest),
        Some("verify-branch") => crate::ledger::verify_branch(rest),
        Some("policy-accept") => crate::policy_accept::run(rest),
        Some("hook") => crate::hook_run::run(rest),
        _ => {
            eprintln!("usage: {SETUP_USAGE}");
            eprintln!("       {DOCTOR_USAGE}");
            eprintln!("       {}", crate::agent_check::CHECK_USAGE);
            eprintln!("       {}", crate::ledger::VERIFY_USAGE);
            eprintln!("       {}", crate::policy_accept::USAGE);
            eprintln!("{}", crate::policy_accept::SCOPE);
            eprintln!("       {}", crate::hook_run::USAGE);
            std::process::exit(exit::USAGE);
        }
    }
}

/// A word the shell passes through unquoted, or the word in single quotes.
fn sh_quote(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_./-:@%+=,".contains(&b));
    if plain {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

fn setup(args: &[String]) {
    crate::args::admit_or_exit(
        args,
        &crate::args::Spec {
            flags: &["--json", "--hooks"],
            valued: &[
                "--client",
                "--allow-repo",
                "--judge",
                "--policy",
                "--ranker-dir",
            ],
            positionals: 0,
        },
        SETUP_USAGE,
    );
    let client = crate::flag_value(args, "--client").unwrap_or_default();
    if !matches!(client.as_str(), "claude" | "codex") {
        setup_refused("--client must be claude or codex");
    }
    let hooks = args.iter().any(|a| a == "--hooks");
    if hooks && client != "claude" {
        setup_refused("--hooks is for --client claude; hooks for Codex are not designed yet");
    }
    let judged_by = judged_options(args, hooks);
    let judge = judged_by
        .iter()
        .find(|(option, _)| *option == "--judge")
        .map(|(_, path)| path.clone());
    let judged_by: Vec<(&str, &str)> = judged_by
        .iter()
        .map(|(option, value)| (*option, value.as_str()))
        .collect();
    let binary = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .unwrap_or_else(|e| {
            eprintln!("error: cannot find this binary's path: {e}");
            std::process::exit(exit::IO);
        });
    let mut server_args = vec!["mcp".to_owned()];
    for root in crate::flag_values(args, "--allow-repo") {
        let canonical = std::fs::canonicalize(&root).unwrap_or_else(|e| {
            eprintln!("error: --allow-repo {}: {e}", display_safe(&root));
            std::process::exit(exit::USAGE);
        });
        server_args.push("--allow-repo".to_owned());
        server_args.push(canonical.to_string_lossy().into_owned());
    }
    let command = binary.to_string_lossy().into_owned();
    if args.iter().any(|a| a == "--json") {
        let mut document = json!({"schema": "deep-diff-forge.agent-setup.v0", "client": client, "name": "deep-diff-forge", "command": command, "args": server_args});
        if hooks {
            document["hooks"] = hook_settings(&command, &judged_by)["hooks"].clone();
            document["judge"] = json!(judge);
        }
        // (the one escape of every JSON line the product writes, KI-028)
        emitln!(
            "{}",
            deep_diff_forge_core::json_line_safe(&document.to_string())
        );
        return;
    }
    // (said where the line is printed: only standard error said it, register KI-362, a real
    // client session of 0.11.2)
    let no_repo = if server_args.len() == 1 {
        NO_ALLOW_REPO
    } else {
        ""
    };
    if client == "claude" {
        let words: Vec<String> = server_args.iter().map(|a| sh_quote(a)).collect();
        emitln!(
            "# Claude Code: register deep-diff-forge's MCP server for your user (run once):\n{no_repo}claude mcp add --scope user deep-diff-forge -- {} {}\n\n# Or, for one project, in its .mcp.json:\n{}",
            sh_quote(&command),
            words.join(" "),
            json!({"mcpServers": {"deep-diff-forge": {"command": command, "args": server_args}}})
        );
    } else {
        let toml_args: Vec<String> = server_args.iter().map(|a| json_escape(a)).collect();
        emitln!(
            "# Codex: add to ~/.codex/config.toml\n{no_repo}[mcp_servers.deep-diff-forge]\ncommand = {}\nargs = [{}]",
            json_escape(&command),
            toml_args.join(", ")
        );
    }
    if hooks {
        emitln!(
            "\n# Claude Code hooks: merge into .claude/settings.json (one project) or ~/.claude/settings.json (every project).\n# Nothing is written for you. After a tool call the hook gives advice and never blocks; at a stop it\n# asks forge-warden for a verdict on the working tree and the commits made since the session began, and only a fail holds the stop.\n# {}\n{:#}",
            match &judge {
                Some(judge) => format!(
                    "The judge is named by its path as found now: {}",
                    display_safe(judge)
                ),
                None => "forge-warden was not found on PATH: install it and print these settings again, or print them with --judge /absolute/path. Until then a stop is UNJUDGED.".to_owned(),
            },
            hook_settings(&command, &judged_by)
        );
    }
    if server_args.len() == 1 {
        eprintln!(
            "note: no --allow-repo: review_change will read no repository; review_outline and review_hunks still work on a patch."
        );
    }
}

/// What `agent doctor --gate`'s `error:` line says after "the chain is not ready: ", from the
/// links that are not, in the words of each state that a session's start uses too (Astra's, ruling
/// 1 of lane CLI, row 1): the weak ones alone, where the judge answered the readiness probe and
/// no more is known (a later change can still make it refuse: "stops here will be judged" was
/// said and the next stop was UNJUDGED); the advice hook alone, where a stop's own links passed;
/// otherwise the links that failed. It said "a stop here would not be judged, or the policy would
/// not hold" in each (register KI-362, a real client session of 0.11.2). The checks are written
/// after this line, on standard output.
fn not_ready_words(checks: &[Check]) -> String {
    let weak = [crate::hook::PROTECTS_ITSELF, crate::hook::CLAIMS_VERIFIED];
    let failed: Vec<&str> = checks.iter().filter(|c| !c.ok).map(|c| c.name).collect();
    if !failed.is_empty() && failed.iter().all(|name| weak.contains(name)) {
        format!(
            "the judge answered the readiness probe. Weak checks: {}.",
            failed.join(", ")
        )
    } else if failed == [crate::hook::ADVICE_REGISTERED] {
        "PostToolUse advice is not registered. The stop readiness checks passed.".to_owned()
    } else {
        format!(
            "Readiness checks failed: {}. See each check's detail.",
            failed.join(", ")
        )
    }
}

/// The comment line `agent setup` prints before an MCP registration with no `--allow-repo`.
const NO_ALLOW_REPO: &str = "# With no --allow-repo, review_change reads no repository (review_outline and review_hunks still work on a patch): print this again with --allow-repo PATH to name one.\n";

/// Refuses `agent setup`'s command line: the reason, the usage, exit 2.
fn setup_refused(reason: &str) -> ! {
    eprintln!("error: {reason}");
    eprintln!("usage: {SETUP_USAGE}");
    std::process::exit(exit::USAGE);
}

/// The options of the two judged hooks, in the order `--judge`, `--policy`, `--ranker-dir`,
/// each with its value: the judge named by `--judge` or found now on `PATH` and the ranker
/// directory, both by their absolute paths, and the policy as given. They go into the
/// session-start and stop commands: the stop runs with them, and the start of a session and
/// `agent doctor --gate` compare a registered stop's with their own. Without `--hooks` nothing
/// would carry them, so naming one is refused; so are a judge named that is no file and a
/// ranker directory that is not one.
fn judged_options(args: &[String], hooks: bool) -> Vec<(&'static str, String)> {
    if !hooks
        && ["--judge", "--policy", "--ranker-dir"]
            .iter()
            .any(|option| crate::flag_value(args, option).is_some())
    {
        setup_refused("--judge, --policy and --ranker-dir go into the hook commands: add --hooks");
    }
    let judge = match crate::hook_run::judge_program(args, &[]) {
        Ok(path) => Some(path.to_string_lossy().into_owned()),
        Err(_) => match crate::flag_value(args, "--judge") {
            Some(named) => setup_refused(&format!(
                "--judge {}: {}",
                display_safe(&named),
                crate::agent_check::JUDGE_UNRESOLVED
            )),
            None => None,
        },
    };
    let ranker_dir = crate::flag_value(args, "--ranker-dir").map(|dir| {
        let shown = display_safe(&dir);
        match std::fs::canonicalize(&dir) {
            Ok(path) if path.is_dir() => match path.to_str() {
                Some(path) => path.to_owned(),
                None => setup_refused(&format!("--ranker-dir {shown}: not UTF-8")),
            },
            Ok(_) => setup_refused(&format!("--ranker-dir {shown}: not a directory")),
            Err(e) => setup_refused(&format!("--ranker-dir {shown}: {e}")),
        }
    });
    [
        ("--judge", judge),
        ("--policy", crate::flag_value(args, "--policy")),
        ("--ranker-dir", ranker_dir),
    ]
    .into_iter()
    .filter_map(|(option, value)| Some((option, value?)))
    .collect()
}

/// The `hooks` block of a Claude Code settings file that runs this binary: at the start of a
/// session, after every tool call (no matcher: a shell command can write files too) and at a
/// stop. Each timeout is in seconds; a hook that runs past it is dropped by the client and
/// decides nothing.
///
/// `judged_by` are the options of the two hooks that use a judge (`--judge`, `--policy`,
/// `--ranker-dir`, in that order, each with its value); the hook after a tool call is given
/// `--policy` alone, so that it knows the policy file's name. The judge is the one found or named
/// when the settings are printed, by its absolute path, so that the program is chosen once by
/// the person who installs the hooks and not at every stop by whatever `PATH` holds then
/// (review V4, VD4-H-1).
fn hook_settings(command: &str, judged_by: &[(&str, &str)]) -> Value {
    let hook = |event: &str, timeout: u64, judged: bool| {
        let mut judge = String::new();
        // the advice is told the policy's name, to name an edit of it (F6.b); it runs no judge
        for (option, value) in judged_by
            .iter()
            .filter(|(option, _)| judged || *option == "--policy")
        {
            judge.push(' ');
            judge.push_str(option);
            judge.push(' ');
            judge.push_str(&sh_quote(value));
        }
        json!([{"hooks": [{
            "type": "command",
            "command": format!("{} agent hook {event} --client claude{judge}", sh_quote(command)),
            "timeout": timeout,
        }]}])
    };
    json!({"hooks": {
        "SessionStart": hook("session-start", 10, true),
        "PostToolUse": hook("post-tool", 5, false),
        "Stop": hook("stop", 60, true),
    }})
}

/// The patch every doctor check reviews: two files, one with a section heading.
const PROBE: &str = "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,2 @@ fn a()\n fn a() {}\n-fn b() {}\n+fn b() -> u8 { 1 }\ndiff --git a/README.md b/README.md\n--- a/README.md\n+++ b/README.md\n@@ -1 +1 @@\n-x\n+y\n";

struct Check {
    name: &'static str,
    ok: bool,
    detail: String,
}

fn mcp_call(server: &mut mcp::Server, id: u64, name: &str, arguments: &Value) -> Value {
    let line = json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": arguments}}).to_string();
    server
        .handle_line(&line)
        .map_or(Value::Null, |v| v["result"]["structuredContent"].clone())
}

/// MCP's text copy of a tool's answer: for `rank_patch`, the document's canonical bytes.
fn mcp_text(server: &mut mcp::Server, id: u64, name: &str, arguments: &Value) -> String {
    let line = json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": arguments}}).to_string();
    server.handle_line(&line).map_or(String::new(), |v| {
        v["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    })
}

fn daemon_call(method: &str, params: &Value) -> Value {
    let line = json!({"method": method, "params": params}).to_string();
    deep_diff_forge_daemon::parse_request(&line)
        .and_then(|request| {
            deep_diff_forge_daemon::dispatch(&request, &deep_diff_forge_daemon::Engine::new())
        })
        .unwrap_or(Value::Null)
}

/// MCP answered `initialize` at the protocol version, lists `review_outline`, and every tool
/// declares an object `outputSchema`.
fn handshake_ok(init: Option<&Value>, names: &[&str], schemas: bool) -> bool {
    init.is_some_and(|v| v["result"]["protocolVersion"] == "2025-11-25")
        && names.contains(&"review_outline")
        && schemas
}

/// The CLI's `review.v0` is of the probe, and the daemon and MCP return the same document.
fn review_parity_ok(expected: &str, cli: &Value, daemon: &Value, via_mcp: &Value) -> bool {
    cli["input_sha256"] == expected && cli == daemon && daemon == via_mcp
}

/// The CLI's `rank.v0` bytes are of the probe, the daemon's `canonical_json` is those same bytes,
/// and MCP's text is those bytes as the MCP server writes every text (`mcp::safe_text`: each
/// hidden character as a `\u` escape, so the same value to a parser). Bytes, not values (S3.15:
/// one byte form on every surface; a value check would pass a surface that reorders or re-spaces
/// the document); on the probe, which holds no hidden character, MCP's text is the CLI's bytes.
fn rank_parity_ok(expected: &str, cli: &str, daemon: &Value, mcp_text: &str) -> bool {
    serde_json::from_str::<Value>(cli).is_ok_and(|document| {
        document["schema"] == "deep-diff-forge.rank.v0" && document["input_sha256"] == expected
    }) && daemon["canonical_json"].as_str() == Some(cli)
        && mcp_text == mcp::safe_text(cli)
}

/// The bytes of one diagnostics page as the daemon writes it (`diff.diagnostics`), which MCP's
/// text copy of `diagnose_patch` is: the same escape as every MCP text.
fn page_bytes(page: &Value) -> String {
    mcp::safe_text(&page.to_string())
}

/// The command's `diagnostics.v0` bytes are of the probe; the daemon's `diff.diagnostics` page
/// and MCP's `diagnose_patch` page each hold the whole document and name the SHA-256 of those
/// bytes as `document_sha256`; and MCP's text is the daemon's page byte for byte (F5c). A hash
/// and bytes, never parsed values: a surface whose bytes differ fails even when its values agree.
fn diagnostics_parity_ok(
    expected: &str,
    cli: &str,
    daemon: &Value,
    via_mcp: &Value,
    mcp_text: &str,
) -> bool {
    let digest = deep_diff_forge_core::sha256_hex(cli.as_bytes());
    let whole = |page: &Value| {
        page["page"]["document_sha256"] == digest.as_str()
            && page["page"]["first"] == 0
            && page["page"]["next_cursor"].is_null()
    };
    serde_json::from_str::<Value>(cli).is_ok_and(|document| {
        document["schema"] == "deep-diff-forge.diagnostics.v0"
            && document["input_sha256"] == expected
    }) && whole(daemon)
        && whole(via_mcp)
        && mcp_text == page_bytes(daemon)
}

/// The outline is of the probe, and the hunk fetched by its address is that hunk, within budget.
fn views_ok(expected: &str, outline: &Value, address: &Value, hunks: &Value) -> bool {
    outline["input_sha256"] == expected
        && hunks["hunks"][0]["address"] == *address
        && hunks.to_string().len() <= 1024
}

fn checks() -> Vec<Check> {
    let mut checks = Vec::new();
    let mut server = mcp::Server::default();
    let init = server.handle_line(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "deep-diff-forge-doctor", "version": "1"}}}).to_string());
    let tools = server
        .handle_line(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#)
        .map_or(Value::Null, |v| v["result"]["tools"].clone());
    let names: Vec<&str> = tools
        .as_array()
        .map(|t| t.iter().filter_map(|t| t["name"].as_str()).collect())
        .unwrap_or_default();
    let schemas = tools
        .as_array()
        .is_some_and(|t| t.iter().all(|t| t["outputSchema"]["type"] == "object"));
    checks.push(Check {
        name: "mcp_handshake",
        ok: handshake_ok(init.as_ref(), &names, schemas),
        detail: format!("{} tools: {}", names.len(), names.join(", ")),
    });

    let expected = deep_diff_forge_core::sha256_hex(PROBE.as_bytes());
    let review = deep_diff_forge_patch::SealedReview::new(
        PROBE.as_bytes(),
        deep_diff_forge_patch::InputGuards {
            files: true,
            hunks: true,
        },
        env!("CARGO_PKG_VERSION"),
    )
    .ok();
    let cli = review
        .as_ref()
        .and_then(|review| serde_json::from_str::<Value>(&review.to_json()).ok())
        .unwrap_or(Value::Null);
    let daemon = daemon_call("diff.compute", &json!({"patch": PROBE}));
    let via_mcp = mcp_call(&mut server, 3, "review_patch", &json!({"patch": PROBE}));
    checks.push(Check {
        name: "review_parity",
        ok: review_parity_ok(&expected, &cli, &daemon, &via_mcp),
        detail: format!(
            "CLI, daemon and MCP review.v0 for {}",
            crate::hook::short_id(&expected, 16)
        ),
    });

    let cli_rank = review.as_ref().map_or(String::new(), |review| {
        crate::rank_json(&deep_diff_forge_graph::rank(review.files()), review.seal())
    });
    let rank = daemon_call("diff.rank", &json!({"patch": PROBE}));
    let rank_mcp = mcp_text(&mut server, 4, "rank_patch", &json!({"patch": PROBE}));
    checks.push(Check {
        name: "rank_parity",
        ok: rank_parity_ok(&expected, &cli_rank, &rank, &rank_mcp),
        detail:
            "CLI --rank --json bytes equal daemon diff.rank canonical_json and MCP rank_patch text"
                .into(),
    });

    let cli_diagnostics = review.as_ref().map_or(String::new(), |review| {
        let ranked = deep_diff_forge_graph::rank(review.files());
        deep_diff_forge_graph::diagnostics(review.seal(), &ranked).to_json()
    });
    let diagnostics = daemon_call("diff.diagnostics", &json!({"patch": PROBE}));
    let arguments = json!({"patch": PROBE});
    let via_mcp = mcp_call(&mut server, 7, "diagnose_patch", &arguments);
    let text = mcp_text(&mut server, 8, "diagnose_patch", &arguments);
    checks.push(Check {
        name: "diagnostics_parity",
        ok: diagnostics_parity_ok(&expected, &cli_diagnostics, &diagnostics, &via_mcp, &text),
        detail: "SHA-256 of CLI --diagnostics --json bytes equals daemon diff.diagnostics and MCP diagnose_patch document_sha256; MCP text is the daemon page's bytes".into(),
    });

    let outline = mcp_call(&mut server, 5, "review_outline", &json!({"patch": PROBE}));
    let address = outline["files"][0]["hunks"][0]["address"].clone();
    let hunks = mcp_call(
        &mut server,
        6,
        "review_hunks",
        &json!({"patch": PROBE, "addresses": [address], "max_bytes": 2048}),
    );
    checks.push(Check {
        name: "views",
        ok: views_ok(&expected, &outline, &address, &hunks),
        detail: "outline then one hunk by address, within budget".into(),
    });
    checks
}

fn doctor(args: &[String]) {
    crate::args::admit_or_exit(
        args,
        &crate::args::Spec {
            flags: &["--json", "--gate"],
            valued: &["--judge", "--policy", "--ranker-dir"],
            positionals: 0,
        },
        DOCTOR_USAGE,
    );
    // Lane CFGHOOK of 0.11.2 (Vesper's answer 10, point 1): the refusal mark is cleared once, at
    // this request's entry, before any check that may start Git; nothing clears it again before
    // the gate's guard below reads it (point 2).
    deep_diff_forge_patch::clear_configuration_refusal_met();
    let mut checks = checks();
    let surfaces_agree = checks.iter().all(|c| c.ok);
    // `--gate`: also every link a judged stop depends on, in this directory's repository.
    if args.iter().any(|a| a == "--gate") {
        let cwd = std::env::current_dir().unwrap_or_else(|e| {
            eprintln!("error: cannot find the current directory: {e}");
            std::process::exit(exit::IO);
        });
        // Lane CFGHOOK of 0.11.2 (Vesper's answers 4 and 5): one discovery, and the door-wide
        // configuration listing of the repository it found, before the policy, the ledger or any
        // other repository data is read. A discovery Git failed is a place that is not ready
        // (no link that needs the repository is checked); a timeout, a hold or a listing that
        // failed checks nothing.
        let gate = match crate::hook_run::door(&cwd) {
            Ok(door) => crate::hook_run::gate(&door, args),
            Err(refused) => {
                if let Some(reason) = refused.not_ready() {
                    crate::hook_run::gate_not_ready(&cwd, reason, args)
                } else {
                    eprintln!(
                        "error: agent doctor --gate could not complete its repository checks: {}",
                        refused.words()
                    );
                    std::process::exit(exit::IO);
                }
            }
        };
        // Lane CFGHOOK of 0.11.2 (Vesper's answer 10, the final one-shot guard): a hook
        // definition, an unreadable listing or a refused Git first met during the gate is a hold
        // with its late words: exit 3, nothing on stdout, one line on stderr. It is read at once
        // after the gate returns, before the checks are extended, readiness is decided, a refusal
        // is pending or anything is written (point 3); only those three refusals are kept in the
        // mark, and an ordinary failed link is not promoted (point 4); the mark is this one-shot
        // process's own, and no server request reads it (point 5).
        if let Some(hold) = deep_diff_forge_patch::configuration_refusal_met()
            .as_ref()
            .and_then(crate::hook_run::Hold::met_on_the_way)
        {
            eprintln!(
                "error: agent doctor --gate could not complete its repository checks: HOLD: {}",
                hold.cause_words()
            );
            std::process::exit(exit::IO);
        }
        checks.extend(gate.into_iter().map(|c| Check {
            name: c.name,
            ok: c.ok,
            detail: c.detail,
        }));
    }
    let ok = checks.iter().all(|c| c.ok);
    // A chain not ready is decided before the checks are written (F7.h2); surfaces that disagree
    // are a bug (exit 101), not a refusal.
    if surfaces_agree && !ok {
        eprintln!(
            "error: the chain is not ready: {}",
            not_ready_words(&checks)
        );
        let failed = checks.iter().filter(|c| !c.ok).count();
        let class = exit::refusal("chain_not_ready");
        crate::refusal::pending(&[(class, format!("{failed} checks failed"))]);
    }
    if args.iter().any(|a| a == "--json") {
        let list: Vec<Value> = checks
            .iter()
            .map(|c| json!({"name": c.name, "ok": c.ok, "detail": c.detail}))
            .collect();
        emitln!(
            "{}",
            json!({"schema": "deep-diff-forge.agent-doctor.v0", "tool": {"name": "deep-diff-forge", "version": env!("CARGO_PKG_VERSION")}, "ok": ok, "checks": list})
        );
    } else {
        // A second guard: a detail's names are shown quoted and escaped where they are written
        // (`hook_run::shown`); whatever else a detail holds (Git's or a file's words) reaches the
        // terminal with no control character, the tab included (V-H1 of lane ESC's review).
        for c in &checks {
            emitln!(
                "{}  {:<22} {}",
                if c.ok { "ok  " } else { "FAIL" },
                c.name,
                display_safe(&c.detail).replace('\t', "\\x09")
            );
        }
    }
    if !surfaces_agree {
        eprintln!("error: the agent surfaces disagree; report this as a bug");
        std::process::exit(exit::PANIC);
    }
    crate::refusal::finish();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_doctor_check_passes_on_this_build() {
        for check in checks() {
            assert!(check.ok, "{}: {}", check.name, check.detail);
        }
    }

    /// Register KI-362 and ruling 1 of lane CLI, row 1: the doctor's `error:` line says, in Astra's
    /// words, no more than the checks show: the judge answered the readiness probe where only
    /// weak links are not ready (one, as under `forge-warden init`'s starter policy, or both); the
    /// stop's own links passed where only the advice hook is not registered; otherwise which
    /// checks failed.
    #[test]
    fn the_not_ready_words_say_no_more_than_the_checks_show() {
        let links = |failed: &[&'static str]| -> Vec<Check> {
            [
                "git",
                "chain",
                "policy_protects_itself",
                "claims_verified",
                "advice_hook_registered",
            ]
            .into_iter()
            .map(|name| Check {
                name,
                ok: !failed.contains(&name),
                detail: String::new(),
            })
            .collect()
        };
        assert_eq!(
            not_ready_words(&links(&["claims_verified"])),
            "the judge answered the readiness probe. Weak checks: claims_verified."
        );
        assert_eq!(
            not_ready_words(&links(&["policy_protects_itself", "claims_verified"])),
            "the judge answered the readiness probe. Weak checks: policy_protects_itself, claims_verified."
        );
        assert_eq!(
            not_ready_words(&links(&["advice_hook_registered"])),
            "PostToolUse advice is not registered. The stop readiness checks passed."
        );
        assert_eq!(
            not_ready_words(&links(&["claims_verified", "advice_hook_registered"])),
            "Readiness checks failed: claims_verified, advice_hook_registered. See each check's detail."
        );
        assert_eq!(
            not_ready_words(&links(&["git", "chain"])),
            "Readiness checks failed: git, chain. See each check's detail."
        );
    }

    /// Each condition of each check fails it on its own.
    #[test]
    fn every_check_condition_can_fail_its_check() {
        let init = json!({"result": {"protocolVersion": "2025-11-25"}});
        let old = json!({"result": {"protocolVersion": "2024-11-05"}});
        assert!(handshake_ok(Some(&init), &["review_outline"], true));
        assert!(!handshake_ok(Some(&old), &["review_outline"], true));
        assert!(!handshake_ok(None, &["review_outline"], true));
        assert!(!handshake_ok(Some(&init), &["review_patch"], true));
        assert!(!handshake_ok(Some(&init), &["review_outline"], false));

        let doc = json!({"input_sha256": "e"});
        let other = json!({"input_sha256": "e", "extra": 1});
        assert!(review_parity_ok("e", &doc, &doc, &doc));
        assert!(!review_parity_ok("f", &doc, &doc, &doc));
        assert!(!review_parity_ok("e", &doc, &other, &other));
        assert!(!review_parity_ok("e", &doc, &doc, &other));

        let rank = "{\"schema\": \"deep-diff-forge.rank.v0\", \"input_sha256\": \"e\"}\n";
        let wrong = "{\"schema\": \"deep-diff-forge.review.v0\", \"input_sha256\": \"e\"}\n";
        let spaced = "{\"schema\": \"deep-diff-forge.rank.v0\",  \"input_sha256\": \"e\"}\n";
        let daemon = |bytes: &str| json!({"canonical_json": bytes});
        assert!(rank_parity_ok("e", rank, &daemon(rank), rank));
        assert!(!rank_parity_ok("e", wrong, &daemon(wrong), wrong));
        assert!(!rank_parity_ok("f", rank, &daemon(rank), rank));
        assert!(!rank_parity_ok("e", rank, &daemon(spaced), rank));
        assert!(!rank_parity_ok("e", rank, &json!({}), rank));
        assert!(!rank_parity_ok("e", rank, &daemon(rank), spaced));
        assert!(!rank_parity_ok("e", spaced, &daemon(rank), rank));
        // A path with a hidden character: MCP's text is the bytes with it escaped, never raw.
        let hidden = "{\"schema\": \"deep-diff-forge.rank.v0\", \"input_sha256\": \"e\", \"p\": \"a\u{202e}\"}\n";
        let escaped = hidden.replace('\u{202e}', "\\u202e");
        assert!(rank_parity_ok("e", hidden, &daemon(hidden), &escaped));
        assert!(!rank_parity_ok("e", hidden, &daemon(hidden), hidden));

        let cli = "{\"schema\": \"deep-diff-forge.diagnostics.v0\", \"input_sha256\": \"e\"}\n";
        let spaced = "{\"schema\": \"deep-diff-forge.diagnostics.v0\",  \"input_sha256\": \"e\"}\n";
        let page = |bytes: &str| {
            let digest = deep_diff_forge_core::sha256_hex(bytes.as_bytes());
            json!({"page": {"first": 0, "next_cursor": null, "document_sha256": digest}})
        };
        let good = page(cli);
        let text = page_bytes(&good);
        assert!(diagnostics_parity_ok("e", cli, &good, &good, &text));
        assert!(!diagnostics_parity_ok("f", cli, &good, &good, &text));
        let rank = cli.replace("diagnostics.v0", "rank.v0");
        assert!(!diagnostics_parity_ok(
            "e",
            &rank,
            &page(&rank),
            &page(&rank),
            &page_bytes(&page(&rank))
        ));
        // The same values in other bytes: every surface that names another document's hash fails.
        assert!(!diagnostics_parity_ok("e", spaced, &good, &good, &text));
        assert!(!diagnostics_parity_ok(
            "e",
            cli,
            &page(spaced),
            &good,
            &text
        ));
        assert!(!diagnostics_parity_ok(
            "e",
            cli,
            &good,
            &page(spaced),
            &text
        ));
        let mut second = good.clone();
        second["page"]["first"] = json!(1);
        assert!(!diagnostics_parity_ok("e", cli, &second, &good, &text));
        let mut more = good.clone();
        more["page"]["next_cursor"] = json!("dg0.x");
        assert!(!diagnostics_parity_ok("e", cli, &good, &more, &text));
        assert!(!diagnostics_parity_ok(
            "e",
            cli,
            &good,
            &good,
            &format!("{text} ")
        ));

        let outline = json!({"input_sha256": "e"});
        let address = json!("a1");
        let hunks = json!({"hunks": [{"address": "a1"}]});
        let big = json!({"hunks": [{"address": "a1", "pad": "x".repeat(1100)}]});
        assert!(views_ok("e", &outline, &address, &hunks));
        assert!(!views_ok("f", &outline, &address, &hunks));
        assert!(!views_ok("e", &outline, &json!("a2"), &hunks));
        assert!(!views_ok("e", &outline, &address, &big));
    }

    /// The printed hooks run this binary for the three events, with no matcher on the tool event
    /// (a shell command writes files too) and a timeout on each.
    #[test]
    fn hook_settings_name_three_events_with_timeouts_and_a_quoted_command() {
        let settings = hook_settings("/opt/my tools/deep-diff-forge", &[]);
        let hooks = settings["hooks"].as_object().unwrap();
        let events: std::collections::BTreeSet<&str> = hooks.keys().map(String::as_str).collect();
        assert_eq!(
            events,
            ["PostToolUse", "SessionStart", "Stop"]
                .into_iter()
                .collect()
        );
        for (event, word, timeout) in [
            ("SessionStart", "session-start", 10),
            ("PostToolUse", "post-tool", 5),
            ("Stop", "stop", 60),
        ] {
            let entry = &hooks[event][0];
            assert!(entry.get("matcher").is_none(), "{event}");
            let hook = &entry["hooks"][0];
            assert_eq!(hook["type"], "command");
            assert_eq!(hook["timeout"], timeout);
            assert_eq!(
                hook["command"],
                format!("'/opt/my tools/deep-diff-forge' agent hook {word} --client claude")
            );
        }
        // a judge found at setup is named by its path in the commands that use one
        let settings = hook_settings("/bin/ddf", &[("--judge", "/opt/my tools/forge-warden")]);
        let command = |event: &str| {
            settings["hooks"][event][0]["hooks"][0]["command"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        for (event, word) in [("SessionStart", "session-start"), ("Stop", "stop")] {
            assert_eq!(
                command(event),
                format!(
                    "/bin/ddf agent hook {word} --client claude --judge '/opt/my tools/forge-warden'"
                )
            );
        }
        assert_eq!(
            command("PostToolUse"),
            "/bin/ddf agent hook post-tool --client claude"
        );
    }

    /// D1: the judged hooks' options are written so that the reader of a registered hook (the
    /// one `agent doctor --gate` and the start of a session use to compare) reads each back,
    /// quoted paths included.
    #[test]
    fn the_judged_options_read_back_as_a_registered_hook_is_read() {
        let judged_by = [
            ("--judge", "/opt/my tools/forge-warden"),
            ("--policy", "ci/policy.toml"),
            ("--ranker-dir", "/srv/ddf rankers"),
        ];
        let settings = hook_settings("/bin/ddf", &judged_by);
        // the advice hook is told the policy's name alone (F6.b)
        let advice = settings["hooks"]["PostToolUse"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap();
        assert_eq!(
            advice,
            "/bin/ddf agent hook post-tool --client claude --policy ci/policy.toml"
        );
        let read = crate::hook::hook_command(advice, "post-tool").unwrap();
        assert_eq!(read.policy.as_deref(), Some(judged_by[1].1), "{advice}");
        assert_eq!((read.judge, read.ranker_dir), (None, None), "{advice}");
        for (event, word) in [("SessionStart", "session-start"), ("Stop", "stop")] {
            let command = settings["hooks"][event][0]["hooks"][0]["command"]
                .as_str()
                .unwrap();
            let read = crate::hook::hook_command(command, word)
                .unwrap_or_else(|| panic!("{event} not read back: {command}"));
            assert_eq!(read.program, "/bin/ddf");
            assert_eq!(read.judge.as_deref(), Some(judged_by[0].1), "{command}");
            assert_eq!(read.policy.as_deref(), Some(judged_by[1].1), "{command}");
            assert_eq!(
                read.ranker_dir.as_deref(),
                Some(judged_by[2].1),
                "{command}"
            );
        }
    }

    /// Independent review of the hooks, HR-L-1 and HR-M-4: the timeout the printed settings
    /// give each hook is longer than everything that hook may take, and the stop hook's is at
    /// least what `agent doctor --gate` asks of a registered one. The steps' own limits used
    /// to add up to several times the sixty seconds printed for a stop.
    #[test]
    fn the_printed_timeouts_leave_each_hook_its_time() {
        let settings = hook_settings("/bin/ddf", &[]);
        let timeout = |event: &str| {
            settings["hooks"][event][0]["hooks"][0]["timeout"]
                .as_u64()
                .unwrap()
        };
        for (event, limit) in crate::hook_run::LIMITS {
            assert!(timeout(event) > limit.as_secs(), "{event}");
            assert!(
                event != "Stop"
                    || u64::from(crate::hook_run::STOP_TIMEOUT_NEEDED) > limit.as_secs(),
                "the gate asks for less than a stop can take"
            );
        }
        assert!(timeout("Stop") >= u64::from(crate::hook_run::STOP_TIMEOUT_NEEDED));
    }

    #[test]
    fn shell_words_are_quoted_only_when_needed() {
        assert_eq!(sh_quote("/usr/bin/ddf"), "/usr/bin/ddf");
        assert_eq!(sh_quote("/a b/ddf"), "'/a b/ddf'");
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
        assert_eq!(sh_quote(""), "''");
    }
}
