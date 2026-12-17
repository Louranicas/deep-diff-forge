// Module index: docs/reference/output-and-exit-codes.md#refusal-reasons-exit-7
//! The one door to exit 7 (F7.h2). Every exit 7 of the engine family leaves through here, naming
//! a registered reason class ([`deep_diff_forge_core::exit::REFUSALS`]) in one stderr line
//! `refused: <text> (<tag>)`. An input refusal ([`refuse`], [`refuse_input`]) exits before anything
//! is written. A verdict refusal is decided before its document is written ([`pending`]), so a
//! reader that closes stdout ([`stdout_closed`], the only handler of a broken stdout) still gets
//! exit 7 and the reason; [`finish`] writes the reasons after the document. A bug found before
//! the document is written ([`pending_bug`], exit 101) is kept the same way, and wins.

use deep_diff_forge_core::exit::{self, REFUSALS, Refusal, Stdout};
use std::fmt::Arguments;
use std::sync::{Mutex, PoisonError};

/// The reason lines of the verdict refusals decided for this process, in registry order.
static PENDING: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The error line of a bug decided for this process before its document is written.
static BUG: Mutex<Option<String>> = Mutex::new(None);

/// The reason line of `class`.
fn line(class: &Refusal, text: Arguments<'_>) -> String {
    format!("refused: {text} ({})", class.tag)
}

/// Write `lines` to stderr and exit 7.
fn exit_with(lines: &[String]) -> ! {
    for line in lines {
        eprintln!("{line}");
    }
    std::process::exit(exit::INPUT_CONTRACT_REFUSED);
}

/// Exit 7 now with the reason of `class`; nothing has been written to stdout.
pub fn refuse(class: &Refusal, text: Arguments<'_>) -> ! {
    exit_with(&[line(class, text)])
}

/// Exit 7 for a refused input contract, given as its reason `<text> (<tag>)`
/// (`deep_diff_forge_patch::InputGuards::refusal`, the same bytes the daemon sends): the class is
/// the input class whose tag the reason ends with.
pub fn refuse_input(reason: &str) -> ! {
    let class = REFUSALS.iter().find_map(|class| {
        let text = reason.strip_suffix(&format!(" ({})", class.tag))?;
        (class.stdout == Stdout::Empty).then_some((class, text))
    });
    match class {
        Some((class, text)) => refuse(class, format_args!("{text}")),
        // Unreachable while the guards' two reasons carry registered tags (tested below).
        None => exit_with(&[format!("refused: {reason}")]),
    }
}

/// Record the verdict refusals that hold, before the document is written. Empty: none.
pub fn pending(reasons: &[(&Refusal, String)]) {
    let reasons: Vec<_> = reasons
        .iter()
        .map(|(class, text)| (*class, text.clone(), Vec::new()))
        .collect();
    pending_with(&reasons);
}

/// [`pending`] with the lines that follow each reason line (the files a verdict names, F7.i):
/// each is written after two spaces, so none can match the reason grammar; the caller escapes
/// them.
pub fn pending_with(reasons: &[(&Refusal, String, Vec<String>)]) {
    let mut lines: Vec<(usize, String)> = reasons
        .iter()
        .map(|(class, text, details)| {
            let order = REFUSALS
                .iter()
                .position(|r| r == *class)
                .unwrap_or(usize::MAX);
            let mut line = line(class, format_args!("{text}"));
            for detail in details {
                line.push_str("\n  ");
                line.push_str(detail);
            }
            (order, line)
        })
        .collect();
    lines.sort_by_key(|(order, _)| *order);
    *PENDING.lock().unwrap_or_else(PoisonError::into_inner) =
        lines.into_iter().map(|(_, line)| line).collect();
}

/// Record, before the document is written, that this run ends as a bug: `line` on stderr and
/// exit 101, whatever is pending and whether or not the document could be written (`agent
/// doctor` whose surfaces disagree: before, a reader that closed stdout turned it into exit 0).
pub fn pending_bug(line: String) {
    *BUG.lock().unwrap_or_else(PoisonError::into_inner) = Some(line);
}

/// After the document: exit 101 with a pending bug, exit 7 with the pending reasons, or return
/// when neither is pending.
pub fn finish() {
    if let Some(bug) = BUG.lock().unwrap_or_else(PoisonError::into_inner).take() {
        eprintln!("{bug}");
        std::process::exit(exit::PANIC);
    }
    let lines = std::mem::take(&mut *PENDING.lock().unwrap_or_else(PoisonError::into_inner));
    if !lines.is_empty() {
        exit_with(&lines);
    }
}

/// A write to stdout failed. A pending bug or refusal wins over any write error, a reader that has
/// gone or a full disk (F3 of the 0.10.0 tree review): its lines, exit 101 or 7. With none pending, a
/// reader that has gone is [`stdout_closed`] (exit 0) and any other error exits 3.
pub fn stdout_failed(err: &std::io::Error) -> ! {
    finish();
    if err.kind() == std::io::ErrorKind::BrokenPipe {
        stdout_closed();
    }
    eprintln!("error: write failed: {err}");
    std::process::exit(exit::IO);
}

/// The reader of stdout has gone (`BrokenPipe`): exit 101 or 7 with what is pending, or 0 when
/// nothing is pending (`… | head` of a passing command is a success).
pub fn stdout_closed() -> ! {
    finish();
    std::process::exit(exit::SUCCESS);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both reasons the input guards can give name a registered input class, so `refuse_input`
    /// never takes its unregistered branch.
    #[test]
    fn every_guard_reason_names_an_input_class() {
        for (files, hunks) in [(true, false), (false, true)] {
            let guards = deep_diff_forge_patch::InputGuards { files, hunks };
            let reason = guards.refusal(&[]).unwrap();
            let class = REFUSALS
                .iter()
                .find(|c| reason.ends_with(&format!(" ({})", c.tag)))
                .unwrap_or_else(|| panic!("{reason}: no class"));
            assert_eq!(class.stdout, Stdout::Empty, "{reason}");
        }
    }

    #[test]
    fn pending_reasons_come_in_registry_order() {
        let (all, findings) = (
            exit::refusal("require_all"),
            exit::refusal("require_findings"),
        );
        pending(&[
            (all, "1 of 2 findings were refused or over the limit".into()),
            (findings, "0 findings in the findings file".into()),
        ]);
        let lines = std::mem::take(&mut *PENDING.lock().unwrap());
        assert_eq!(
            lines,
            [
                "refused: 0 findings in the findings file (--require-findings)",
                "refused: 1 of 2 findings were refused or over the limit (--require-all)"
            ]
        );
    }

    /// Set by [`a_pending_bug_survives_a_closed_reader`] for its child half.
    const BUG_CHILD_ENV: &str = "DDF_TEST_PENDING_BUG_CHILD";

    /// The child half of [`a_pending_bug_survives_a_closed_reader`]: a refusal and a bug recorded,
    /// then a write to a reader that has gone. Ignored, and a no-op unless the parent sets its variable, since
    /// it ends the process.
    #[test]
    #[ignore = "spawned as a child process by a_pending_bug_survives_a_closed_reader"]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: the child half runs only when its parent names it in the environment"
    )]
    fn pending_bug_child() {
        if std::env::var_os(BUG_CHILD_ENV).is_none() {
            return;
        }
        pending(&[(
            exit::refusal("chain_not_ready"),
            "1 checks failed".to_owned(),
        )]);
        pending_bug("error: the agent surfaces disagree; report this as a bug".to_owned());
        stdout_failed(&std::io::ErrorKind::BrokenPipe.into());
    }

    /// A bug decided before the document is written keeps its exit 101 and its line when the
    /// reader has gone, and wins over a pending refusal. Before, `agent doctor` reached its 101
    /// only after a successful write.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: spawns itself as the child that exits through the door"
    )]
    fn a_pending_bug_survives_a_closed_reader() {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "refusal::tests::pending_bug_child",
                "--ignored",
                "--test-threads=1",
            ])
            .env(BUG_CHILD_ENV, "1")
            .output()
            .expect("spawn the child half");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(exit::PANIC), "{stderr}");
        assert!(stderr.contains("the agent surfaces disagree"), "{stderr}");
        assert!(!stderr.contains("refused:"), "{stderr}");
    }
}
