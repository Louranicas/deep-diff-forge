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

use std::ffi::OsString;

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
/// (`extensions.refStorage`), which Git reads without the variable. And `GIT_CONFIG_PARAMETERS`
/// (lane C2.9 of 0.11.3, Vesper's answer 1, item 1): Git's own hand-over format for `git -c`, which
/// every Git call of `review_change`, the command line's Git input, `doctor` and the council storage
/// inherited (measured on `d8acb3f7` with a recording `git`; the hooks' Git already started without
/// it). The product's `-c core.hooksPath=/dev/null` and its other fixed controls came after it and
/// won (measured: the canary `post-index-change` ran zero times), so it is removed to keep those
/// controls the one command-line source besides the caller's well-formed `GIT_CONFIG_COUNT` set
/// ([`config_count_set`]), which is kept.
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

/// The inherited variables the hooks' own Git keeps (lane HOOKS-ENV, register KI-365, ruling 0 of
/// the lane): the hooks start their Git from a cleared environment and give it these, as inherited,
/// when set. `PATH` (Git and the programs a filter of the user's configuration names), `HOME` and
/// `XDG_CONFIG_HOME` (the user's configuration, ignore and attributes files), the three variables
/// of Git's protected configuration, `GIT_DISCOVERY_ACROSS_FILESYSTEM` (the reference: "as the
/// session has it"), `GIT_CEILING_DIRECTORIES` (the caller's ceiling finds the project as it is;
/// the hooks' later calls replace it with the ceiling less the project's trees), `TMPDIR`, and
/// `GIT_EXEC_PATH` (where the user's Git finds its own programs, trusted as `PATH` is). Measured without each on the lane's fixtures: without `PATH`, `HOME`,
/// `XDG_CONFIG_HOME`, `GIT_CONFIG_GLOBAL` or `GIT_CONFIG_SYSTEM` (where the user's filter was
/// defined there) a stop named an untouched linked tree as having changes that are not committed;
/// without `HOME` and `XDG_CONFIG_HOME` the user's ignore file was not read and an ignored file
/// entered the judge's patch. Besides these: every name beginning with one of
/// [`HOOKS_KEPT_PREFIXES`], and the caller's `GIT_CONFIG_COUNT` with its pairs when well formed
/// ([`hooks_environment`]). Everything else is left out: `GIT_CONFIG_PARAMETERS`, the locale (the
/// hooks set `LC_ALL=C`), tracing (`GIT_TRACE*`), transports' variables (the hooks' Git has no
/// transport) and every other `GIT_*` name.
pub const HOOKS_KEPT: &[&str] = &[
    "PATH",
    "HOME",
    "XDG_CONFIG_HOME",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
    "GIT_CONFIG_NOSYSTEM",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_CEILING_DIRECTORIES",
    "TMPDIR",
    "GIT_EXEC_PATH",
];

/// The prefixes of the loader's variables, kept as inherited by the hooks' Git (ruling 0 of lane
/// HOOKS-ENV): the hook's own process was started under them before it could clear anything, so
/// leaving them out of its Git protects nothing and can stop a Git that needs a library path.
pub const HOOKS_KEPT_PREFIXES: &[&str] = &["LD_", "DYLD_"];

/// The environment the hooks give their own Git (lane HOOKS-ENV, register KI-365), from the hook's
/// inherited environment `vars`: the names of [`HOOKS_KEPT`] and every name beginning with one of
/// [`HOOKS_KEPT_PREFIXES`], as inherited, and the caller's `GIT_CONFIG_COUNT` with its
/// `GIT_CONFIG_KEY_<n>` and `GIT_CONFIG_VALUE_<n>` when the set is well formed ([`config_count_set`],
/// with the words "the hooks start").
///
/// # Errors
/// A set that is not well formed: [`config_count_set`]'s words. No Git is to be started with it.
pub fn hooks_environment(
    vars: impl IntoIterator<Item = (OsString, OsString)>,
) -> Result<Vec<(OsString, OsString)>, String> {
    use std::os::unix::ffi::OsStrExt as _;
    let vars: Vec<(OsString, OsString)> = vars.into_iter().collect();
    let mut kept: Vec<(OsString, OsString)> = vars
        .iter()
        .filter(|(name, _)| {
            let bytes = name.as_bytes();
            HOOKS_KEPT.iter().any(|kept| bytes == kept.as_bytes())
                || HOOKS_KEPT_PREFIXES
                    .iter()
                    .any(|prefix| bytes.starts_with(prefix.as_bytes()))
        })
        .cloned()
        .collect();
    kept.extend(config_count_set(&vars, HOOKS_START)?);
    Ok(kept)
}

/// Who starts no Git on a malformed set, in the hooks' words ([`hooks_environment`]).
pub const HOOKS_START: &str = "the hooks start";

/// Who starts no Git on a malformed set, in the words of every other launcher: `review_change`,
/// the command line's Git input, `doctor` and the council storage ([`inherited_config_refusal`]).
pub const PRODUCT_START: &str = "deep-diff-forge starts";

/// The caller's `GIT_CONFIG_COUNT` with its `GIT_CONFIG_KEY_<n>` and `GIT_CONFIG_VALUE_<n>`, from
/// `vars`, when the set is well formed (ruling 1 of lane HOOKS-ENV, Astra's words): an absent or
/// empty count means zero pairs. Otherwise use unsigned ASCII decimal digits that fit the platform
/// count, with no sign or whitespace. Leading zeroes in the count are accepted. Use canonical
/// indices in the variable names, starting at 0, and set exactly one key and value at every index
/// below the count. A caller using `+1` on 0.11.2 must write `1`. Returned: the pairs below the
/// count in order, then the count; nothing for an absent or empty count. Since lane C2.9 of 0.11.3
/// (Vesper's answer 1, item 1) every Git launcher of the product holds this one rule, not only the
/// hooks: a well-formed set is kept, a malformed one is refused (`starts` names who starts no Git:
/// [`HOOKS_START`] or [`PRODUCT_START`]).
///
/// # Errors
/// A set that is not well formed, with words that name the variable and what is wrong. A refusal
/// may report the numeric count and environment variable names. It does not echo the contents of
/// a configuration key or its value (a value can hold a credential). No Git is to be started with
/// it.
pub fn config_count_set(
    vars: &[(OsString, OsString)],
    starts: &str,
) -> Result<Vec<(OsString, OsString)>, String> {
    use std::os::unix::ffi::OsStrExt as _;
    const KEY: &[u8] = b"GIT_CONFIG_KEY_";
    const VALUE: &[u8] = b"GIT_CONFIG_VALUE_";
    let mut kept = Vec::new();
    let count = match vars
        .iter()
        .find(|(name, _)| name.as_bytes() == b"GIT_CONFIG_COUNT")
    {
        None => None,
        Some((_, value)) if value.is_empty() => None,
        Some((_, value)) => {
            let digits = value.as_bytes();
            let count = digits
                .iter()
                .all(u8::is_ascii_digit)
                .then(|| std::str::from_utf8(digits).ok()?.parse::<usize>().ok())
                .flatten()
                .ok_or_else(|| {
                    format!(
                        "GIT_CONFIG_COUNT must contain unsigned decimal digits and fit the platform \
                         count, so {starts} no Git with \
                         it: unset GIT_CONFIG_COUNT with its GIT_CONFIG_KEY_<n> and \
                         GIT_CONFIG_VALUE_<n>, or set them whole"
                    )
                })?;
            Some((count, value.clone()))
        }
    };
    let below = count.as_ref().map_or(0, |(count, _)| *count);
    // every pair name that is set must be one Git reads: a canonical number below the count
    for (name, _) in vars {
        let bytes = name.as_bytes();
        let Some(number) = bytes
            .strip_prefix(KEY)
            .or_else(|| bytes.strip_prefix(VALUE))
        else {
            continue;
        };
        let read = std::str::from_utf8(number)
            .ok()
            .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            .filter(|n| *n == "0" || !n.starts_with('0'))
            .and_then(|n| n.parse::<usize>().ok())
            .is_some_and(|n| n < below);
        if !read {
            let lossy = name.to_string_lossy();
            let shown = crate::display_safe(&lossy);
            return Err(match &count {
                None => format!(
                    "{shown} is set and GIT_CONFIG_COUNT is absent or empty, so {starts} no \
                     Git with \
                     it: unset all GIT_CONFIG_KEY_<n> and GIT_CONFIG_VALUE_<n> variables, or \
                     set GIT_CONFIG_COUNT with every pair below it"
                ),
                Some((count, _)) => format!(
                    "{shown} is set beside GIT_CONFIG_COUNT={count}, outside the numbered \
                     pairs Git reads for that count, so {starts} no Git with it: set \
                     GIT_CONFIG_COUNT with exactly the pairs below it"
                ),
            });
        }
    }
    if let Some((count, value)) = count {
        for n in 0..count {
            for prefix in ["GIT_CONFIG_KEY_", "GIT_CONFIG_VALUE_"] {
                let name = format!("{prefix}{n}");
                let pair = vars
                    .iter()
                    .find(|(set, _)| set.as_bytes() == name.as_bytes());
                let Some(pair) = pair else {
                    return Err(format!(
                        "GIT_CONFIG_COUNT={count} and {name} is not set, so {starts} no \
                         Git with it: set every GIT_CONFIG_KEY_<n> and GIT_CONFIG_VALUE_<n> \
                         below the count, or unset them all"
                    ));
                };
                kept.push(pair.clone());
            }
        }
        kept.push((OsString::from("GIT_CONFIG_COUNT"), value));
    }
    Ok(kept)
}

/// Why a Git launcher that starts its Git from the caller's environment (less [`ENV_REMOVED`])
/// starts none: the caller's `GIT_CONFIG_COUNT` set in `vars` is not well formed
/// ([`config_count_set`], with [`PRODUCT_START`]); `None` where it is well formed or absent, and
/// Git is then given it as inherited (lane C2.9 of 0.11.3, Vesper's answer 1, item 1: before, a
/// malformed set reached Git, which refused some forms itself and read others its own way).
#[must_use]
pub fn inherited_config_refusal(vars: &[(OsString, OsString)]) -> Option<String> {
    config_count_set(vars, PRODUCT_START).err()
}

/// The internal role of the product's own executable that starts Git with a per-file write limit
/// (lane PIDX, L1; Vesper's answer 3: "a separate, minimal internal exec role"). Argument 1 of the
/// executable is exactly this name, argument 2 the absolute path of the Git program, and the
/// rest are Git's own arguments. The role is dispatched before any other argument is read; it
/// sets the limit ([`PRIVATE_FILE_MOST`]) and then executes Git, and it does nothing else.
pub const LIMITED_GIT_ROLE: &str = "__ddf-limited-git";

/// The most bytes any single regular file may reach that a Git started through
/// [`LIMITED_GIT_ROLE`], or a process it starts, writes: its `RLIMIT_FSIZE`, soft and hard
/// (1 GiB). A compiled constant: no option, variable, configuration or request sets it. The
/// operating system's limit is per file, not per directory.
pub const PRIVATE_FILE_MOST: u64 = 1 << 30;

/// The exit status of [`LIMITED_GIT_ROLE`] when its arguments are not what the product gives it,
/// or the limit cannot be set, or Git cannot be executed. It is internal between the product's own
/// processes and is not a documented exit code of a command (not in [`crate::exit`]'s registry);
/// Git itself exits 0, 1, 128, 129, or with a signal.
pub const LIMITED_GIT_FAILED: i32 = 122;

/// The one line [`LIMITED_GIT_ROLE`] writes to its standard error when it exits with
/// [`LIMITED_GIT_FAILED`]. It names none of its arguments.
pub const LIMITED_GIT_FAILED_WORDS: &str =
    "deep-diff-forge: the internal limited-Git role could not limit or start Git";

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

    fn env(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        pairs
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect()
    }

    fn names(kept: &[(OsString, OsString)]) -> Vec<String> {
        let mut names: Vec<String> = kept
            .iter()
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_hooks_git_keeps_the_named_list_and_nothing_else() {
        let kept = hooks_environment(env(&[
            ("PATH", "/usr/bin"),
            ("HOME", "/h"),
            ("XDG_CONFIG_HOME", "/h/c"),
            ("XDG_STATE_HOME", "/h/s"),
            ("GIT_EXEC_PATH", "/x"),
            ("LD_LIBRARY_PATH", "/l"),
            ("DYLD_LIBRARY_PATH", "/d"),
            ("GIT_CONFIG_PARAMETERS", "'a.b'='c'"),
            ("GIT_TRACE", "/t"),
            ("GIT_ALLOC_LIMIT", "1"),
            ("LANG", "de_DE.UTF-8"),
            ("LC_ALL", "de_DE.UTF-8"),
            ("http_proxy", "http://p"),
            ("TMPDIR", "/tmp/x"),
        ]))
        .unwrap();
        assert_eq!(
            names(&kept),
            [
                "DYLD_LIBRARY_PATH",
                "GIT_EXEC_PATH",
                "HOME",
                "LD_LIBRARY_PATH",
                "PATH",
                "TMPDIR",
                "XDG_CONFIG_HOME"
            ]
        );
    }

    #[test]
    fn a_well_formed_config_count_is_kept_whole() {
        let kept = hooks_environment(env(&[
            ("GIT_CONFIG_COUNT", "2"),
            ("GIT_CONFIG_KEY_0", "safe.directory"),
            ("GIT_CONFIG_VALUE_0", "*"),
            ("GIT_CONFIG_KEY_1", "filter.x.clean"),
            ("GIT_CONFIG_VALUE_1", "x"),
        ]))
        .unwrap();
        assert_eq!(
            names(&kept),
            [
                "GIT_CONFIG_COUNT",
                "GIT_CONFIG_KEY_0",
                "GIT_CONFIG_KEY_1",
                "GIT_CONFIG_VALUE_0",
                "GIT_CONFIG_VALUE_1"
            ]
        );
        // an empty count is no set, as Git reads it
        assert_eq!(
            names(&hooks_environment(env(&[("GIT_CONFIG_COUNT", "")])).unwrap()),
            Vec::<String>::new()
        );
        assert!(
            names(&hooks_environment(env(&[("GIT_CONFIG_COUNT", "0")])).unwrap())
                .contains(&"GIT_CONFIG_COUNT".to_owned())
        );
    }

    /// Lane C2.9 of 0.11.3 (Vesper's answer 1, item 1): every launcher holds the hooks' one rule
    /// for the caller's `GIT_CONFIG_COUNT` set: the hooks' words are word for word those of lane
    /// HOOKS-ENV, and every other launcher's differ from them only in who starts no Git; a
    /// well-formed set is kept whole by both, an absent one gives nothing; `GIT_CONFIG_PARAMETERS`
    /// is among the removed variables.
    #[test]
    fn every_launcher_holds_the_hooks_rule_for_a_config_count_set() {
        let malformed: [(Vec<(&str, &str)>, &str); 4] = [
            (
                vec![("GIT_CONFIG_COUNT", "x")],
                "GIT_CONFIG_COUNT must contain unsigned decimal digits and fit the platform count, so the hooks start no Git with it: unset GIT_CONFIG_COUNT with its GIT_CONFIG_KEY_<n> and GIT_CONFIG_VALUE_<n>, or set them whole",
            ),
            (
                vec![("GIT_CONFIG_KEY_0", "a.b"), ("GIT_CONFIG_VALUE_0", "v")],
                "GIT_CONFIG_KEY_0 is set and GIT_CONFIG_COUNT is absent or empty, so the hooks start no Git with it: unset all GIT_CONFIG_KEY_<n> and GIT_CONFIG_VALUE_<n> variables, or set GIT_CONFIG_COUNT with every pair below it",
            ),
            (
                vec![
                    ("GIT_CONFIG_COUNT", "1"),
                    ("GIT_CONFIG_KEY_0", "a.b"),
                    ("GIT_CONFIG_VALUE_0", "v"),
                    ("GIT_CONFIG_KEY_1", "c.d"),
                ],
                "GIT_CONFIG_KEY_1 is set beside GIT_CONFIG_COUNT=1, outside the numbered pairs Git reads for that count, so the hooks start no Git with it: set GIT_CONFIG_COUNT with exactly the pairs below it",
            ),
            (
                vec![("GIT_CONFIG_COUNT", "1")],
                "GIT_CONFIG_COUNT=1 and GIT_CONFIG_KEY_0 is not set, so the hooks start no Git with it: set every GIT_CONFIG_KEY_<n> and GIT_CONFIG_VALUE_<n> below the count, or unset them all",
            ),
        ];
        for (set, words) in malformed {
            assert_eq!(hooks_environment(env(&set)).unwrap_err(), words);
            assert_eq!(
                inherited_config_refusal(&env(&set)).as_deref(),
                Some(
                    words
                        .replace("the hooks start", "deep-diff-forge starts")
                        .as_str()
                ),
                "{set:?}"
            );
        }
        let well = env(&[
            ("PATH", "/usr/bin"),
            ("GIT_CONFIG_COUNT", "01"),
            ("GIT_CONFIG_KEY_0", "safe.directory"),
            ("GIT_CONFIG_VALUE_0", "*"),
        ]);
        assert_eq!(inherited_config_refusal(&well), None);
        assert_eq!(
            names(&config_count_set(&well, PRODUCT_START).unwrap()),
            ["GIT_CONFIG_COUNT", "GIT_CONFIG_KEY_0", "GIT_CONFIG_VALUE_0"]
        );
        assert_eq!(inherited_config_refusal(&env(&[("PATH", "/x")])), None);
        assert!(ENV_REMOVED.contains(&"GIT_CONFIG_PARAMETERS"));
        assert!(!ENV_REMOVED.contains(&"GIT_CONFIG_COUNT"));
    }

    #[test]
    fn a_config_count_set_that_is_not_well_formed_is_refused_by_name() {
        let pair = [
            ("GIT_CONFIG_KEY_0", "a.b"),
            ("GIT_CONFIG_VALUE_0", "secret"),
        ];
        for (set, said) in [
            (
                vec![("GIT_CONFIG_COUNT", "1")],
                "GIT_CONFIG_KEY_0 is not set",
            ),
            (
                vec![("GIT_CONFIG_COUNT", "x")],
                "must contain unsigned decimal digits and fit the platform count",
            ),
            (
                vec![("GIT_CONFIG_COUNT", " 1")],
                "must contain unsigned decimal digits and fit the platform count",
            ),
            (
                vec![("GIT_CONFIG_COUNT", "+1")],
                "must contain unsigned decimal digits and fit the platform count",
            ),
            (
                vec![("GIT_CONFIG_COUNT", "-1")],
                "must contain unsigned decimal digits and fit the platform count",
            ),
            (
                vec![("GIT_CONFIG_COUNT", "99999999999999999999999")],
                "must contain unsigned decimal digits and fit the platform count",
            ),
            (
                vec![("GIT_CONFIG_COUNT", "1"), ("GIT_CONFIG_KEY_0", "a.b")],
                "GIT_CONFIG_VALUE_0 is not set",
            ),
            (
                vec![("GIT_CONFIG_COUNT", ""), pair[0], pair[1]],
                "GIT_CONFIG_KEY_0 is set and GIT_CONFIG_COUNT is absent or empty",
            ),
            (
                vec![pair[0], pair[1]],
                "GIT_CONFIG_KEY_0 is set and GIT_CONFIG_COUNT is absent or empty",
            ),
            (
                vec![
                    ("GIT_CONFIG_COUNT", "1"),
                    pair[0],
                    pair[1],
                    ("GIT_CONFIG_KEY_1", "c.d"),
                ],
                "GIT_CONFIG_KEY_1 is set beside GIT_CONFIG_COUNT=1",
            ),
            (
                vec![
                    ("GIT_CONFIG_COUNT", "1"),
                    pair[0],
                    pair[1],
                    ("GIT_CONFIG_VALUE_01", "v"),
                ],
                "GIT_CONFIG_VALUE_01 is set beside",
            ),
        ] {
            let words = hooks_environment(env(&set)).unwrap_err();
            assert!(
                words.contains(said),
                "{set:?}: the refusal does not say {said:?}: {words}"
            );
            assert!(!words.contains("secret"), "a value was said: {words}");
        }
    }
}
