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

/// Global options: no optional locks, no replacement refs, no fsmonitor or hooks (which run
/// code), no transports at all (so no lazy fetch from a promisor remote), no external diff.
///
/// Not in the set, on purpose: `-c diff.autoRefreshIndex=false`. A `git diff` that compares the
/// working tree refreshes the timestamp cache of the repository's index when a tracked file's
/// time changed and its content did not, and writes the index for it (taking `index.lock` for
/// that moment); `--no-optional-locks` does not stop that (measured with Git 2.56.1, MCP security
/// assessment of 2026-12-01, F1). The setting stops the write, and it also turns off Git's own
/// skipping of such a file: `--raw` then lists it as modified with no patch block, the pairing
/// refuses the acquisition (raw records that require more patch blocks than Git emitted), and
/// every working-tree read of a repository with one touched file would fail. The refresh is a
/// stated limit instead (SECURITY.md, "Repository reads are opt-in"); the test
/// `a_tracked_file_touched_and_unchanged_is_no_change` of the patch crate holds the reason.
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
];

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
/// (`extensions.refStorage`), which Git reads without the variable.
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
        ] {
            assert!(ENV_REMOVED.contains(&name), "{name}");
        }
        assert!(ENV_SET.contains(&("GIT_NO_LAZY_FETCH", "1")));
        assert!(
            ENV_SET.contains(&("GIT_ATTR_NOSYSTEM", "1")),
            "the system's attributes file is read by DDF's Git calls"
        );
    }
}
