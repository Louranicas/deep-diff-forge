//! `agent policy-accept --commit C [--policy NAME] [--judge PATH] [--yes-from-pipe]` (release
//! 0.11.1, package L1c, R4): the one way a project's accepted policy changes. It shows the
//! accepted digest now and the digest of `C:<name>`, the whole diff of the policy file between
//! them, the bound name and a new one, and the change of the producer pins; it refuses a standard
//! input that is not a terminal unless told otherwise; the person types the new digest in full;
//! then one acceptance record is appended to the project's policy record, applied by the hooks as
//! a compare-and-swap.
//!
//! **A local convention, not authentication:** any process running as this user can run this
//! command or write the record it appends. The pull request's judge, under the target branch's
//! policy, is the authority. Nothing is written before the digest is typed; the project lock is
//! not held while the command waits for it.

use crate::emit;
use crate::hook_run::Appended;
use deep_diff_forge_core::exit;
use deep_diff_forge_patch::DescriptorCause;
use std::io::{BufRead as _, IsTerminal as _, Read as _, Write as _};

pub(crate) const USAGE: &str = "deep-diff-forge agent policy-accept --commit C [--policy NAME] [--judge PATH] [--yes-from-pipe]";

/// What the command says before it asks (T14).
pub(crate) const CONVENTION: &str = "A policy acceptance record is a local convention, not authentication: any process running as this user can run this command or write the record it appends. The judge on the pull request, under the target branch's policy, is the authority.";

/// What the command's refusals of usage say of it: what every text that names it says.
pub(crate) const SCOPE: &str = "agent policy-accept records an acceptance of a policy: a local convention that any process running as this user can invoke or write the record of, not authentication; the pull request's judge, under the target branch's policy, is the authority.";

/// The usage a refusal of the command's arguments prints: the syntax, then what it is not.
const USAGE_AND_SCOPE: &str = "deep-diff-forge agent policy-accept --commit C [--policy NAME] [--judge PATH] [--yes-from-pipe]\nagent policy-accept records an acceptance of a policy: a local convention that any process running as this user can invoke or write the record of, not authentication; the pull request's judge, under the target branch's policy, is the authority.";

/// Vesper's line for a Git start refused after the append because the descriptor reading found one
/// (answer 20 on lane PDOOR, section 2), verbatim.
const APPENDED_DESCRIPTOR_FOUND: &str = "error: policy-accept appended an acceptance record, but could not read back the policy. The record remains and may already apply. HOLD: this process holds an inheritable descriptor outside standard input, output and error. The requested Git process was not started.";

/// Vesper's line for a Git start refused after the append because that reading did not complete
/// (there), verbatim.
const APPENDED_DESCRIPTORS_UNCHECKED: &str = "error: policy-accept appended an acceptance record, but could not read back the policy. The record remains and may already apply. HOLD: inherited descriptors could not be checked completely. The requested Git process was not started.";

/// The longest line read for the typed digest.
const TYPED_BYTES: u64 = 1024;

/// End the command with `code` and `why` on standard error; before the append, "nothing was
/// written" is said with it (`before`).
fn refused_as(code: i32, why: &str, before: bool) -> ! {
    eprintln!(
        "error: {}{}",
        deep_diff_forge_core::display_safe(why),
        if before { "; nothing was written" } else { "" }
    );
    refused(code)
}

/// The one exit of a refusal: `code` is one of the command's (2, 3, 4, 6; never 7).
fn refused(code: i32) -> ! {
    debug_assert!(matches!(
        code,
        exit::USAGE | exit::IO | exit::INVALID_INPUT | exit::DAEMON_OR_TERMINAL
    ));
    std::process::exit(code)
}

/// The command under a hold, or refused at its door: nothing was appended.
fn held(refused: &crate::hook_run::DoorRefused) -> ! {
    eprintln!("error: policy-accept accepted nothing: {}", refused.words());
    std::process::exit(exit::IO);
}

/// The hold of a Git start the descriptor reading refused after the door, whatever the reading it
/// belonged to made of it (lane PDOOR; Vesper's answer 19, section 2): called where nothing was
/// appended. The configuration's words come first where it left a refusal too
/// ([`crate::hook_run::Hold::met`]). `asked`: after the prompt, which has no newline of its own.
fn held_by_descriptors(asked: bool) {
    if deep_diff_forge_patch::descriptor_refusal_met().is_some()
        && let Some(hold) = crate::hook_run::Hold::met()
    {
        if asked {
            eprintln!();
        }
        held(&crate::hook_run::DoorRefused::Hold(hold));
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "what the command shows, in the order a person reads it"
)]
pub(crate) fn run(args: &[String]) {
    crate::args::admit_or_exit(
        args,
        &crate::args::Spec {
            flags: &["--yes-from-pipe"],
            valued: &["--commit", "--policy", "--judge"],
            positionals: 0,
        },
        USAGE_AND_SCOPE,
    );
    let Some(commit) = crate::flag_value(args, "--commit") else {
        eprintln!("error: --commit C is missing");
        eprintln!("usage: {USAGE}");
        eprintln!("{SCOPE}");
        std::process::exit(exit::USAGE);
    };
    let dir = std::env::current_dir().unwrap_or_else(|e| {
        refused_as(
            exit::IO,
            &format!("the current directory cannot be read: {e}"),
            true,
        )
    });
    // Lane CFGHOOK of 0.11.2 (Vesper's answers 4 and 5): one discovery, and the door-wide
    // configuration listing of the repository it found, before the policy record, the commit or
    // the ledger is read; the plan reads the repository that discovery found and no other.
    crate::hook_run::Hold::begin_request();
    let door = crate::hook_run::door(&dir).unwrap_or_else(|refused| held(&refused));
    let name = crate::flag_value(args, "--policy");
    let plan = crate::hook_run::policy_accept_plan(&door, &commit, name.as_deref(), args);
    held_by_descriptors(false);
    let plan = plan.unwrap_or_else(|(code, why)| refused_as(code, &why, true));
    let safe = |text: &str| deep_diff_forge_core::display_safe(text).into_owned();
    if plan.same {
        emitln!(
            "The policy {} at commit {} (sha256 {}) is already this project's accepted policy: nothing to accept, and nothing was written.",
            safe(&plan.name),
            crate::hook::short_id(&plan.commit, 12),
            plan.to
        );
        return;
    }
    if !plan.disagreements.is_empty() {
        emitln!(
            "This project's accepted policy cannot be had: acceptances in this tree's history do not follow from the policy reached before them (as after a merge of two branches' acceptances). Accepting here settles it; the policy to accept replaces each of them:"
        );
        for (commit, digest, name, _) in &plan.disagreements {
            emitln!(
                "  disagreeing acceptance: sha256 {digest} (at commit {}), policy name {}",
                crate::hook::short_id(commit, 12),
                safe(name)
            );
        }
    }
    emitln!("Policy record: {}", plan.record);
    emitln!("Bound policy name: {}", safe(&plan.bound));
    if plan.name != plan.bound {
        emitln!("New policy name: {} (accepting binds it)", safe(&plan.name));
    }
    match &plan.from {
        Some((digest, at)) if !plan.disagreements.is_empty() => emitln!(
            "Policy reached before them: sha256 {digest} (the file at commit {})",
            crate::hook::short_id(at, 12)
        ),
        None if !plan.disagreements.is_empty() => {
            emitln!("Policy reached before them: none");
        }
        Some((digest, at)) => emitln!(
            "Accepted policy now: sha256 {digest} (the file at commit {})",
            crate::hook::short_id(at, 12)
        ),
        None => emitln!(
            "Accepted policy now: none (this project has no accepted policy yet: accepting this one supplies the first, and the diff below is the whole file)"
        ),
    }
    emitln!(
        "Policy to accept:    sha256 {} ({} at commit {})",
        plan.to,
        safe(&plan.name),
        crate::hook::short_id(&plan.commit, 12)
    );
    emitln!("Producer pins: {}", plan.pins);
    if plan.disagreements.is_empty() {
        emitln!("The whole diff of the policy file, accepted policy to policy to accept:");
        crate::emit(&plan.diff);
    } else {
        emitln!("The whole diff of the policy file, policy reached to policy to accept:");
        crate::emit(&plan.diff);
        for (commit, _, _, diff) in &plan.disagreements {
            emitln!(
                "The whole diff of the policy file, the disagreeing acceptance at commit {} to policy to accept:",
                crate::hook::short_id(commit, 12)
            );
            crate::emit(diff);
        }
    }
    emitln!("{CONVENTION}");
    let terminal = std::io::stdin().is_terminal();
    if !terminal && !args.iter().any(|a| a == "--yes-from-pipe") {
        refused_as(
            exit::USAGE,
            "standard input is not a terminal: a person types the new digest at a terminal",
            true,
        );
    }
    eprint!("Type the new digest (64 hex digits) to accept it: ");
    let _ = std::io::stderr().flush();
    let mut typed = String::new();
    if let Err(e) = std::io::stdin()
        .lock()
        .take(TYPED_BYTES)
        .read_line(&mut typed)
    {
        refused_as(
            exit::DAEMON_OR_TERMINAL,
            &format!("the typed digest could not be read: {e}"),
            true,
        );
    }
    if typed.trim() != plan.to {
        refused_as(
            exit::INVALID_INPUT,
            "the digest typed is not the digest of the policy to accept",
            true,
        );
    }
    match crate::hook_run::policy_accept_write(&plan) {
        Ok(Appended::ReadBack(words)) => emitln!("{words}"),
        Ok(Appended::NotReadBack(cause)) => {
            // (the prompt above has no newline of its own: Vesper's answer 21)
            eprintln!();
            eprintln!(
                "{}",
                match cause {
                    DescriptorCause::Found => APPENDED_DESCRIPTOR_FOUND,
                    DescriptorCause::Unchecked => APPENDED_DESCRIPTORS_UNCHECKED,
                }
            );
            std::process::exit(exit::IO);
        }
        // (the words say what is on disk: nothing, or a part of a record that readers pass over)
        Err((code, why)) => {
            held_by_descriptors(true);
            refused_as(code, &why, false)
        }
    }
}
