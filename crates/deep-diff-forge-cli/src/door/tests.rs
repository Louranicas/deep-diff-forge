use super::{
    CHILD_FREE, DAEMON_CHILD_FREE, DEPLOY_CHILD_FREE, Policy, Refusal, Surface, policy, testing,
};
use crate::hook::Event;
#[cfg(target_os = "linux")]
use deep_diff_forge_core::descriptors::Mode;
#[cfg(target_os = "linux")]
use std::ffi::OsStr;

fn words(line: &str) -> Vec<String> {
    line.split_whitespace().map(str::to_owned).collect()
}

/// Every top-level command word that is not in [`CHILD_FREE`] passes the door: this list. A new
/// command word in `COMMAND_WORDS` fails here until it is decided (Vesper's answer 0, section 2:
/// "a new command is doored by default"; this member is the drift alarm, the behaviour below the
/// proof).
const DOORED_WORDS: &[&str] = &[
    "doctor",
    "bench",
    "deploy",
    "council",
    "daemon",
    "--git-working-tree",
    "--git-staged",
    "--git-range",
    "envelope",
    "mcp",
    "agent",
    "rpc",
];

#[test]
fn every_command_word_is_decided_and_the_child_free_list_is_closed() {
    for word in CHILD_FREE {
        assert!(
            crate::COMMAND_WORDS.contains(word),
            "{word}: in the child-free list but no command"
        );
    }
    let doored: Vec<&str> = crate::COMMAND_WORDS
        .iter()
        .copied()
        .filter(|word| !CHILD_FREE.contains(word))
        .collect();
    assert_eq!(doored, DOORED_WORDS, "the command words that pass the door");
    assert_eq!(
        CHILD_FREE.len() + DOORED_WORDS.len(),
        crate::COMMAND_WORDS.len()
    );
}

/// The table, form by form (lane PDOOR's plan, section 2; Vesper's answer 0, section 2): the
/// child-free forms.
#[test]
fn the_policy_table_leaves_every_child_free_form_undoored() {
    for line in [
        "",
        "--help",
        "-h",
        "help",
        "--version",
        "version",
        "self-test",
        "findings",
        "eval",
        "analyze x",
        "semantic",
        "highlight",
        "structural",
        "review",
        "learn",
        "--stdin-patch",
        "schema",
        "explain",
        "claude-code-contract",
        "loom-contract",
        "chain",
        "cluster a b",
        "loom",
        "agent setup --json",
        "agent setup --client claude --hooks --json",
        "agent setup --json --client codex --json",
        "agent hook seal-rankers",
        "agent hook seal-rankers --ranker-dir /x",
        "deploy status",
        "deploy --json release",
        "daemon path",
        "daemon health",
        "daemon --socket /x status",
        "daemon metrics",
        "daemon stop",
        "council",
        "council help",
        "council example",
        "council prepare --help",
        "council -h",
        "council nonsense",
    ] {
        assert_eq!(policy(&words(line)), Policy::ChildFree, "{line:?}");
    }
}

/// The table's doored forms: the engine surface for every command but a hook event and a
/// child-producing council command.
#[test]
fn the_policy_table_doors_every_child_producing_form() {
    let engine = Policy::Doored(Surface::Engine);
    for line in [
        "--git-working-tree",
        "--git-staged --repo .",
        "--git-range a..b",
        "rpc",
        "mcp",
        "daemon start",
        "daemon --socket /x start",
        "daemon",
        "daemon bogus",
        "deploy doctor",
        "deploy",
        "bench",
        "envelope -- --git-working-tree",
        "-- a b",
        "a b",
        "a-new-command",
        "agent",
        "agent check",
        "agent verify-branch",
        "agent policy-accept",
        "doctor",
        "agent setup",
        "agent setup --client codex",
        "agent setup --client claude --hooks",
        "agent doctor",
        "agent doctor --json",
        "agent doctor --gate",
        "agent doctor --json --gate",
        "agent doctor --judge --gate",
        "agent unknown",
    ] {
        assert_eq!(policy(&words(line)), engine, "{line:?}");
    }
    for (line, event) in [
        ("agent hook stop --client claude", Some(Event::Stop)),
        (
            "agent hook session-start --client claude",
            Some(Event::SessionStart),
        ),
        (
            "agent hook post-tool --client claude",
            Some(Event::PostTool),
        ),
        ("agent hook --client claude", None),
        ("agent hook seal-rankers stop", Some(Event::Stop)),
    ] {
        assert_eq!(
            policy(&words(line)),
            Policy::Doored(Surface::Hook(event)),
            "{line:?}"
        );
    }
    for line in [
        "council prepare r.json d",
        "council status d",
        "council review d r independent --execute",
        "council gate d fmt --execute",
        "council import d r.json",
        "council export-tuicr d --session s.json",
        "council import-tuicr d --session s.json",
    ] {
        assert_eq!(
            policy(&words(line)),
            Policy::Doored(Surface::Council),
            "{line:?}"
        );
    }
    for sub in DAEMON_CHILD_FREE {
        assert_ne!(*sub, "start");
    }
    for sub in DEPLOY_CHILD_FREE {
        assert_ne!(*sub, "doctor");
    }
}

/// The door's lines and the hooks' reasons are Vesper's (answer 1, section 4) and name no
/// number; each refusal has its line and its reason.
#[test]
fn each_refusal_has_its_fixed_line_and_reason() {
    for (refusal, line, reason) in [
        (Refusal::Survivor, super::SURVIVOR, super::HOOK_SURVIVOR),
        (Refusal::Unchecked, super::UNCHECKED, super::HOOK_UNCHECKED),
        (
            Refusal::RestartFailed("an error's words".into()),
            super::RESTART_FAILED,
            super::HOOK_RESTART_FAILED,
        ),
        (Refusal::Marker, super::MARKER, super::HOOK_MARKER),
    ] {
        assert_eq!(refusal.line(), line);
        assert_eq!(refusal.hook_reason(), reason);
        assert!(line.starts_with("deep-diff-forge: "), "{line}");
        assert!(!reason.starts_with("deep-diff-forge"), "{reason}");
        for text in [line, reason] {
            assert!(!text.bytes().any(|b| b.is_ascii_digit()), "{text}");
            assert!(!text.contains("an error's words"), "{text}");
        }
    }
}

/// The council's words for a stray marker: Vesper's line (her answer 2 on lane PDOOR's door,
/// section 1 (c)), verbatim: her line C4's shape with the council's prefix.
#[test]
fn the_council_s_marker_line_is_hers() {
    assert_eq!(
        Refusal::Marker.council(),
        "council: DDF_RESTARTED_BY does not name this process's waiting controller; unset it; no program was started"
    );
}

/// The restarted controller trusts the marker only when it is exactly the decimal process id of
/// its live waiting parent (every other value refuses before any reading); with the right value
/// it is admitted on a clean table, refused on a table that holds an inheritable pipe (no number
/// in the words), and refused on every fault of the reading. A first controller that holds only
/// close-on-exec descriptors goes on without a restart; an uncertain first reading refuses.
#[cfg(target_os = "linux")]
#[test]
fn the_restarted_check_trusts_only_the_waiting_parent_and_a_clean_table() {
    deep_diff_forge_testkit::clean_rerun!(
        the_restarted_check_trusts_only_the_waiting_parent_and_a_clean_table
    );
    let parent = std::os::unix::process::parent_id().to_string();
    let own = std::process::id().to_string();
    for wrong in [
        String::new(),
        "1".into(),
        "abc".into(),
        own,
        format!("{parent}0"),
        format!(" {parent}"),
        format!("{parent} "),
        format!("+{parent}"),
        format!("0{parent}"),
        format!("{parent}\n"),
    ] {
        assert_eq!(
            super::restarted(OsStr::new(&wrong)),
            Err(Refusal::Marker),
            "the marker {wrong:?}"
        );
    }
    testing::modes();
    assert_eq!(super::restarted(OsStr::new(&parent)), Ok(()), "the parent");
    assert_eq!(
        testing::modes(),
        [Mode::EntryStrict],
        "the restarted controller's reading is the strict one"
    );
    assert_eq!(
        super::decide(),
        Ok(None),
        "a clean first controller goes on"
    );
    assert_eq!(
        testing::modes(),
        [Mode::EntryStrict],
        "the first controller's reading is the strict one"
    );
    let (cloexec_read, cloexec_write) = std::io::pipe().unwrap();
    let file = std::fs::File::open("/dev/null").unwrap();
    assert_eq!(
        super::restarted(OsStr::new(&parent)),
        Ok(()),
        "close-on-exec"
    );
    assert_eq!(super::reading(), Ok(vec![]), "a close-on-exec-only table");
    for fault in [Refusal::Unchecked, Refusal::Survivor] {
        assert_eq!(
            testing::with_fault(fault.clone(), || super::restarted(OsStr::new(&parent))),
            Err(fault)
        );
    }
    let (read, write) = nix::unistd::pipe().unwrap();
    assert_eq!(
        super::restarted(OsStr::new(&parent)),
        Err(Refusal::Survivor),
        "a non-empty restarted reading"
    );
    drop((read, write, cloexec_read, cloexec_write, file));
    assert_eq!(
        super::restarted(OsStr::new(&parent)),
        Ok(()),
        "after the close"
    );
}

/// A test's clean re-run holds no inheritable descriptor of the run that started it (the helper's
/// dirty control: the outer run holds an inheritable pipe when it starts the re-run).
#[cfg(target_os = "linux")]
#[test]
fn a_clean_rerun_holds_no_inheritable_descriptor_of_its_starter() {
    let held = deep_diff_forge_testkit::rerun::hold(|| nix::unistd::pipe().unwrap());
    deep_diff_forge_testkit::clean_rerun!(
        a_clean_rerun_holds_no_inheritable_descriptor_of_its_starter,
        beside held
    );
    assert_eq!(super::reading(), Ok(vec![]));
    drop(held);
}

/// Lane RERUN (Vesper's answer 15, section 2): in this binary too, a holder that asks for the
/// guard between a sibling's close plan and its spawn waits for the spawn.
#[cfg(target_os = "linux")]
#[test]
fn a_holder_waits_until_a_clean_rerun_has_started() {
    deep_diff_forge_testkit::rerun::handshake::a_holder_waits_for_the_spawn(|| {
        assert!(!deep_diff_forge_testkit::rerun::clean_here(concat!(
            module_path!(),
            "::the_restarted_check_trusts_only_the_waiting_parent_and_a_clean_table"
        )));
    });
}
