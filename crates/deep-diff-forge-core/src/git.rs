// DDF anchor A-02: one hardening set for every Git invocation. Design/status: vault
// Strategy/Anchor Task List 2026-10-27.md (A-02).
//! The hardening every DDF Git invocation applies, as data (this module runs no process; the
//! crate's [`crate::process`] runs bounded processes for its callers).
//!
//! DDF spawns Git from two crates (`patch` for acquisition, `review` for council storage), and
//! their hardening had drifted apart. Measured on 2026-10-27: acquisition in a partial clone ran
//! `git fetch origin` (a lazy promisor fetch, a network effect from a read-only command), and
//! council storage honoured an inherited `GIT_DIR`, so `rev-parse HEAD` named another repository
//! while `--show-toplevel` still passed the top-level check. Both launchers now apply this set.

/// The fixed options [`ARGS`] holds, written once: the hardening of [`ARGS`] below, then for each
/// event of [`HOOK_EVENTS`] both `-c hook.<event>.enabled=false` and `-c hook.<event>.parallel=false`
/// (lane CFGHOOK of 0.11.2, register KI-429), so the one list of events is the one source of both.
macro_rules! shared_git_args {
    ($($event:literal),+ $(,)?) => {
        /// The configuration-hook events of every Git version this release admits (lane CFGHOOK of
        /// 0.11.2, register KI-429): Git 2.55 and 2.56, whose `hook.c` is one file
        /// (`git diff --stat v2.55.0 v2.56.1 -- hook.c hook.h builtin/hook.c` is empty). Git builds
        /// its event list from `Documentation/githooks.adoc` (`tools/generate-hooklist.sh`); the
        /// same 28 names stand in every tag from 2.40.0 to 2.56.1. Held against the checked-in
        /// inventory `git_hook_events.inventory`, which cites the tags it was read from, by the
        /// member `the_event_switches_match_the_cited_inventory_once_each`.
        pub const HOOK_EVENTS: &[&str] = &[$($event),+];

        /// Global options: no optional locks, no replacement refs, no fsmonitor or hooks (which run
        /// code), no transports at all (so no lazy fetch from a promisor remote), no external diff.
        ///
        /// Not in the set, on purpose: `-c diff.autoRefreshIndex=false`. A `git diff` that compares
        /// the working tree refreshes the timestamp cache of the repository's index when a tracked
        /// file's time changed and its content did not, and writes the index for it (taking
        /// `index.lock` for that moment); `--no-optional-locks` does not stop that (measured with Git
        /// 2.56.1, MCP security assessment of 2026-12-01, F1). The setting stops the write, and it
        /// also turns off Git's own skipping of such a file: `--raw` then lists it as modified with
        /// no patch block, the pairing refuses the acquisition (raw records that require more patch
        /// blocks than Git emitted), and every working-tree read of a repository with one touched
        /// file would fail. The refresh is a stated limit instead (SECURITY.md, "Repository reads
        /// are opt-in"); the test `a_tracked_file_touched_and_unchanged_is_no_change` of the patch
        /// crate holds the reason.
        ///
        /// The event switches (lane CFGHOOK of 0.11.2, register KI-429): since Git 2.54 a hook can
        /// be defined in configuration (`hook.<name>.command` with `hook.<name>.event`), which
        /// `core.hooksPath=/dev/null` does not reach: a repository's own `.git/config` made the
        /// working-tree read's `git diff` run its `post-index-change` command (measured on the
        /// published 0.11.1 with Git 2.56.1). Git 2.55 added `hook.<event>.enabled=false`, which
        /// turns an event off for every hook (Git v2.56.1 `hook.c` lines 373 to 385), but only for a
        /// name that is not also a hook's own name: a configuration that gives a hook the event's
        /// name with `.command` or `.parallel=true` makes the switch name that hook alone (lines
        /// 322 to 336), and its command ran (measured with Git 2.56.1). `parallel=false` closes the
        /// `.parallel` way; no command-line value removes a `.command` (stated in `SECURITY.md`).
        /// These values come after the caller's `GIT_CONFIG_COUNT` set, which Git reads first (Git
        /// v2.56.1 `config.c` lines 744 to 793), so the caller cannot turn an event back on.
        pub const ARGS: &[&str] = &[
            "--no-optional-locks",
            "--no-replace-objects",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "protocol.allow=never",
            "-c",
            "diff.external=",
            $(
                "-c",
                concat!("hook.", $event, ".enabled=false"),
                "-c",
                concat!("hook.", $event, ".parallel=false"),
            )+
        ];
    };
}

shared_git_args!(
    "applypatch-msg",
    "commit-msg",
    "fsmonitor-watchman",
    "p4-changelist",
    "p4-post-changelist",
    "p4-pre-submit",
    "p4-prepare-changelist",
    "post-applypatch",
    "post-checkout",
    "post-commit",
    "post-index-change",
    "post-merge",
    "post-receive",
    "post-rewrite",
    "post-update",
    "pre-applypatch",
    "pre-auto-gc",
    "pre-commit",
    "pre-merge-commit",
    "pre-push",
    "pre-rebase",
    "pre-receive",
    "prepare-commit-msg",
    "proc-receive",
    "push-to-checkout",
    "reference-transaction",
    "sendemail-validate",
    "update",
);

/// Variables that would point Git at another repository, index or object store, or change how it
/// diffs; they are removed from the child's environment. Since lane C2.4 of 0.11.2 (register
/// KI-019) also three more of the variables Git itself clears for a Git process it starts in
/// another repository (`local_repo_env` in Git 2.56.1's `environment.c`): `GIT_SHALLOW_FILE`
/// (measured on the base: a shallow file outside the allowed root naming `HEAD` made a range read
/// answer that `HEAD~1` names no commit, and a FIFO there was opened by every read),
/// `GIT_REPLACE_REF_BASE` and `GIT_IMPLICIT_WORK_TREE` (each changed no answer: replace refs are
/// off, and the acquisition names its Git directory and top level). And two of the pathspec
/// variables (lane C2.4, ruling 0, Q2): measured on the build of row 4, `GIT_LITERAL_PATHSPECS=1`
/// made the hooks read "the base commit has no policy file" where it has one, and
/// `GIT_ICASE_PATHSPECS=1` made their `git ls-tree` of the policy fail (status 128); neither
/// changed an answer of `review_change`, nor did `GIT_GLOB_PATHSPECS` and `GIT_NOGLOB_PATHSPECS`,
/// which stay: each flag enabled alone left the measured hook unchanged; with both flags set to 1,
/// Git refused the combination before the judge ran (lane ENV-2's measurement, stated in
/// `docs/reference/agent-hooks.md`). And `GIT_ATTR_SOURCE` (ruling 1 of the lane, Vesper's V-M1:
/// measured with the value `HEAD`, the hooks' staging in their scratch repository, which has no
/// `HEAD`, failed with `git add` exiting 128 and no judge ran; a resolvable commit had changed
/// nothing in round 1's measurement). And `GIT_CONFIG` (lane ENV-2 of 0.11.2, register KI-372): Git
/// reads it only in `git config`, where it names the one file that command reads, so the product's
/// listing of the filters a repository's configuration defines read that file and not the
/// repository's `.git/config`, while every other Git call read the repository's: a filter the
/// repository defines was not switched off and ran (measured on the base and on 0.11.1, a canary
/// filter over `--git-working-tree` and in the hooks). And `GIT_REFERENCE_BACKEND` with
/// `GIT_QUARANTINE_PATH` (lane ENV-2, registers KI-373 and KI-365): with
/// `GIT_REFERENCE_BACKEND=reftable` an ordinary repository's `HEAD` named no commit, so a
/// working-tree or staged review compared against the empty tree (exit 0, a modified file shown as
/// added), a range was refused and the hooks ran no judge; with `GIT_QUARANTINE_PATH` set,
/// scratch initialization failed on the measured stop and `agent check`, so neither reached its
/// judge, while the session-start probe still reached its judge (measured on the base and on
/// 0.11.1). A repository that uses reftable names its format in its own configuration
/// (`extensions.refStorage`), which Git reads without the variable. And `GIT_CONFIG_PARAMETERS`
/// (lane C2.9 of 0.11.3, Vesper's answer 1, item 1; ported to 0.11.2 by lane CFGHOOK from lane
/// C2.9's commit `d442491f`, the removal alone): Git's own hand-over format for `git -c`, which
/// every Git call of `review_change`, the command line's Git input, `doctor` and the council storage
/// inherited (measured on `d8acb3f7` with a recording `git`; the hooks' Git already started without
/// it). The product's `-c core.hooksPath=/dev/null` and its other fixed controls came after it and
/// won (measured: the canary `post-index-change` ran zero times), so it is removed to keep those
/// controls the one command-line source besides the caller's `GIT_CONFIG_COUNT` set, which is
/// kept. On 0.11.1 a configuration hook it defined ran at every working-tree door (measured by lane
/// CFGHOOK with Git 2.56.1).
pub const ENV_REMOVED: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
    "GIT_EXTERNAL_DIFF",
    "GIT_DIFF_OPTS",
    "GIT_SHALLOW_FILE",
    "GIT_REPLACE_REF_BASE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_LITERAL_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
    "GIT_ATTR_SOURCE",
    "GIT_CONFIG",
    "GIT_REFERENCE_BACKEND",
    "GIT_QUARANTINE_PATH",
    "GIT_CONFIG_PARAMETERS",
];

/// Variables set in the child: replacement objects, grafts and lazy fetches stay off even where
/// a repository's configuration would turn them on, and Git does not read its implicit system
/// attributes file (`$(prefix)/etc/gitattributes`, `git var GIT_ATTR_SYSTEM`; since 0.11.2,
/// before only the file-pair comparison set it). Set on the command, so an inherited
/// `GIT_ATTR_NOSYSTEM=0` cannot switch it off at the product's own call sites. An attributes file
/// that configuration names with `core.attributesFile` (the system's, the user's or the
/// repository's) is still read, that one too (`SECURITY.md`: limit L2a states it for the
/// repository's configuration; the same holds for the user's and the system's). The system's
/// configuration file is read: its filters are the user's own (`SECURITY.md`, "The user's own Git
/// configuration is trusted for filters only").
pub const ENV_SET: &[(&str, &str)] = &[
    ("GIT_NO_REPLACE_OBJECTS", "1"),
    ("GIT_GRAFT_FILE", "/dev/null"),
    ("GIT_NO_LAZY_FETCH", "1"),
    ("GIT_ATTR_NOSYSTEM", "1"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_set_turns_off_transports_hooks_and_foreign_locations() {
        for pair in [
            ["-c", "protocol.allow=never"],
            ["-c", "core.hooksPath=/dev/null"],
            ["-c", "core.fsmonitor=false"],
        ] {
            assert!(ARGS.windows(2).any(|w| w == pair), "{pair:?}");
        }
        for name in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_SHALLOW_FILE",
            "GIT_REPLACE_REF_BASE",
            "GIT_IMPLICIT_WORK_TREE",
            "GIT_LITERAL_PATHSPECS",
            "GIT_ICASE_PATHSPECS",
            "GIT_ATTR_SOURCE",
            "GIT_CONFIG",
            "GIT_REFERENCE_BACKEND",
            "GIT_QUARANTINE_PATH",
            "GIT_CONFIG_PARAMETERS",
        ] {
            assert!(ENV_REMOVED.contains(&name), "{name}");
        }
        assert!(!ENV_REMOVED.contains(&"GIT_CONFIG_COUNT"));
        assert!(ENV_SET.contains(&("GIT_NO_LAZY_FETCH", "1")));
        assert!(
            ENV_SET.contains(&("GIT_ATTR_NOSYSTEM", "1")),
            "the system's attributes file is read by DDF's Git calls"
        );
    }

    /// Lane CFGHOOK of 0.11.2 (register KI-429; Vesper's answer 0, member 5, with her answer 2,
    /// item 1): every event of the admitted Git versions is switched off at command scope, both
    /// `enabled=false` and `parallel=false`, exactly once each, after `core.hooksPath=/dev/null`;
    /// and the list is the checked-in inventory read from Git's own source at the cited tags, not
    /// the list compared with itself.
    #[test]
    fn the_event_switches_match_the_cited_inventory_once_each() {
        let inventory: Vec<&str> = include_str!("git_hook_events.inventory")
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .collect();
        assert_eq!(inventory.len(), 28, "the inventory names 28 events");
        let mut sorted = inventory.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            sorted, inventory,
            "the inventory is sorted and has no duplicate"
        );
        assert_eq!(HOOK_EVENTS, inventory.as_slice());
        let values: Vec<&str> = ARGS
            .windows(2)
            .filter(|pair| pair[0] == "-c")
            .map(|pair| pair[1])
            .collect();
        let hooks_path = values
            .iter()
            .position(|value| *value == "core.hooksPath=/dev/null")
            .expect("core.hooksPath=/dev/null stays");
        for event in &inventory {
            for key in ["enabled", "parallel"] {
                let wanted = format!("hook.{event}.{key}=false");
                let at: Vec<usize> = values
                    .iter()
                    .enumerate()
                    .filter(|(_, value)| **value == wanted)
                    .map(|(at, _)| at)
                    .collect();
                assert_eq!(at.len(), 1, "{wanted} once");
                assert!(at[0] > hooks_path, "{wanted} after core.hooksPath");
            }
        }
        let hook_values = values
            .iter()
            .filter(|value| value.starts_with("hook."))
            .count();
        assert_eq!(hook_values, 2 * inventory.len(), "no other hook value");
    }
}
