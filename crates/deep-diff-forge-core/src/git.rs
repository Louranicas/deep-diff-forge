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
        ///
        /// Submodules (lane CFGHOOK of 0.11.2, ruling 6, Vesper's answer 13, verbatim): Server and
        /// one-shot acquisition do not list a checked-out submodule's own Git configuration. Their
        /// fixed 0.11.2 listing, patch and binary-file second-reading commands use
        /// `--ignore-submodules=dirty`; on the admitted Git 2.55 and 2.56 command paths this starts
        /// no Git inside the submodule, so those commands neither read its configuration nor run
        /// one of its hooks or filters. `--no-optional-locks` is not what prevents that child. On
        /// the hooks' path, the scratch-staging `git add --all` can start `git status
        /// --porcelain=2` inside a checked-out submodule; the later judge diff is tree-to-tree and
        /// starts no such child. Before staging, DDF recursively lists each checked-out submodule's
        /// effective configuration, refuses a configuration-hook definition or unreadable listing,
        /// and adds command-scope empty `clean`, `smudge` and `process` values plus
        /// `required=false` for every unprotected filter-driver name found. The child status
        /// inherits those entries. For the audited child-status path, inherited
        /// `GIT_OPTIONAL_LOCKS=0` prevents the optional index write and its `post-index-change`
        /// event; inherited `core.fsmonitor=false`, `GIT_NO_LAZY_FETCH=1` and
        /// `protocol.allow=never` hold the other fixed effects identified in the Git 2.55/2.56
        /// source table. Scratch staging also disables system, global and inherited parent command
        /// configuration. Elsewhere, DDF retains C2's stated trust in protected-scope filters:
        /// where such a scope remains enabled, its filter can run unless an unprotected definition
        /// of the same driver causes that driver to be neutralized. The submodule listing and the
        /// filter-name set retain the stated same-account scan/use race. A future command or
        /// admitted Git that can start a child with another hook-capable or command-starting effect
        /// must add a corresponding control or refuse the read before release.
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
/// `GIT_CONFIG_KEY_<n>` and `GIT_CONFIG_VALUE_<n>` when the set is well formed (ruling 1 of lane
/// HOOKS-ENV, Astra's words): an absent or empty count means zero pairs. Otherwise use unsigned
/// ASCII decimal digits that fit the platform count, with no sign or whitespace. Leading zeroes in
/// the count are accepted. Use canonical indices in the variable names, starting at 0, and set
/// exactly one key and value at every index below the count. A caller using `+1` on 0.11.2 must
/// write `1`.
///
/// # Errors
/// A set that is not well formed, with words that name the variable and what is wrong. A refusal
/// may report the numeric count and environment variable names. It does not echo the contents of
/// a configuration key or its value (a value can hold a credential). No Git is to be started with
/// it.
pub fn hooks_environment(
    vars: impl IntoIterator<Item = (OsString, OsString)>,
) -> Result<Vec<(OsString, OsString)>, String> {
    use std::os::unix::ffi::OsStrExt as _;
    const KEY: &[u8] = b"GIT_CONFIG_KEY_";
    const VALUE: &[u8] = b"GIT_CONFIG_VALUE_";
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
                    "GIT_CONFIG_COUNT must contain unsigned decimal digits and fit the platform \
                     count, so the hooks start no Git with \
                     it: unset GIT_CONFIG_COUNT with its GIT_CONFIG_KEY_<n> and \
                     GIT_CONFIG_VALUE_<n>, or set them whole"
                        .to_owned()
                })?;
            Some((count, value.clone()))
        }
    };
    let below = count.as_ref().map_or(0, |(count, _)| *count);
    // every pair name that is set must be one Git reads: a canonical number below the count
    for (name, _) in &vars {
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
                    "{shown} is set and GIT_CONFIG_COUNT is absent or empty, so the hooks start no \
                     Git with \
                     it: unset {shown}, or set GIT_CONFIG_COUNT with every pair below it"
                ),
                Some((count, _)) => format!(
                    "{shown} is set beside GIT_CONFIG_COUNT={count}, which Git does not read it \
                     under, so the hooks start no Git with it: set GIT_CONFIG_COUNT with exactly \
                     the pairs below it"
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
                        "GIT_CONFIG_COUNT={count} and {name} is not set, so the hooks start no \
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

/// Lane CFGHOOK of 0.11.2 (register KI-429): what every launcher of the product reads before and
/// after a Git command, to refuse a hook the configuration defines. The listing, its reader and
/// the classing of commands live here, beside [`ARGS`], so the patch crate's launcher and the
/// council storage's apply one rule.
/// The arguments of the configuration listing: every key of every scope, its includes read, with
/// its scope, NUL-ended, without values (a value can hold a credential, and none is needed).
pub const LISTING_CONFIG: [&str; 6] = [
    "config",
    "--list",
    "--includes",
    "--show-scope",
    "--null",
    "--name-only",
];

/// The most bytes of a configuration listing that are read; more refuses the read (Git's own
/// `BudgetExceeded` at the launcher).
pub const LISTING_CONFIG_BUDGET: usize = 1024 * 1024;

/// What a configuration listing says of hooks ([`hook_scan`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookScan {
    /// No key defines a hook.
    Clear,
    /// A key defines a hook: `hook.<name>.command` or `hook.<name>.event`.
    Hook,
    /// The listing is not in the form Git writes it.
    Unreadable,
}

/// Read the output of `git config --list --includes --show-scope --null --name-only` for hooks
/// (lane CFGHOOK of 0.11.2, register KI-429; Vesper's answer 0, item 2.1): raw bytes, never text.
/// Git writes `<scope>\0<key>\0` for each key, so the listing is a whole number of pairs, each
/// field ended by a NUL and none empty; anything else, an empty listing among it, is
/// [`HookScan::Unreadable`]. A key that,
/// compared ASCII-case-insensitively, begins with `hook.` and ends with `.command` or `.event` is
/// [`HookScan::Hook`], whatever lies between (a friendly name of any bytes, dots in it, or none),
/// whatever its scope, value, repetition or an `enabled` key beside it says: Git's meaning of
/// those is not read again here. A key that only contains those words elsewhere
/// (`xhook.a.command`, `hook.a.commands`) is not.
#[must_use]
pub fn hook_scan(listing: &[u8]) -> HookScan {
    // (never empty from the product's Git: its own `-c` values are listed in the `command` scope)
    let Some(body) = listing.strip_suffix(b"\0") else {
        return HookScan::Unreadable;
    };
    let fields: Vec<&[u8]> = body.split(|&byte| byte == 0).collect();
    if !fields.len().is_multiple_of(2) || fields.iter().any(|field| field.is_empty()) {
        return HookScan::Unreadable;
    }
    let mut found = HookScan::Clear;
    for pair in fields.chunks(2) {
        let key = pair[1];
        let starts = key.len() >= 5 && key[..5].eq_ignore_ascii_case(b"hook.");
        let ends = |tail: &[u8]| {
            key.len() >= tail.len() && key[key.len() - tail.len()..].eq_ignore_ascii_case(tail)
        };
        if starts && (ends(b".command") || ends(b".event")) {
            found = HookScan::Hook;
        }
    }
    found
}

/// Which Git commands of the product can run a hook (lane CFGHOOK of 0.11.2; Vesper's answer 2,
/// item 1: a command that cannot be classed is classed as able). The subcommand is the first
/// argument that is not a global option (`-c` with its value, or one beginning with `-`). Not
/// able, by Git v2.56.1's source: a command that writes neither the index nor a ref and calls no
/// hook. Every command that runs a hook does it from `run_hooks*` or a ref transaction
/// (`refs.c` line 2676, `reference-transaction`) or an index write (`read-cache.c` line 3179,
/// `post-index-change`); `git grep` over `builtin/` for an index or ref write finds none in
/// `version`, `config`, `rev-parse`, `rev-list`, `merge-base`, `for-each-ref`, `ls-files`,
/// `ls-tree`, `cat-file`, `hash-object`, `check-ignore`, `check-attr`, and none in `worktree
/// list` (only `worktree add` writes a ref, `builtin/worktree.c` line 562); `diff --no-index`
/// exits before the index refresh (`builtin/diff.c` lines 514 to 517, the refresh at line 650).
/// Able: `diff`, `status`, `add`, `read-tree`, `write-tree`, `update-index`, `init`, and any
/// other.
///
/// The rule (Vesper's answer 9, section 2, verbatim): Only the fixed option/subcommand prefix
/// before the first `--` may classify a Git command as audited non-event-capable. Every word
/// after the first `--` is an operand or path and must not affect that classification. A
/// repository-controlled path may never turn an otherwise event-capable command into a
/// read-class command. Unknown, malformed or ambiguous argument shapes are able.
///
/// So a global option that takes its value as the next word (`-C`, `--git-dir`, `--work-tree`,
/// `--namespace`, `--config-env`, `--attr-source`) is an ambiguous shape: the command is able
/// (the product passes none of them; ruling 6 of lane CFGHOOK, row C2a, the audit of every word
/// test).
#[must_use]
pub fn able_to_run_a_hook<S: AsRef<std::ffi::OsStr>>(args: &[S]) -> bool {
    const NOT_ABLE: &[&str] = &[
        "version",
        "config",
        "rev-parse",
        "rev-list",
        "merge-base",
        "for-each-ref",
        "ls-files",
        "ls-tree",
        "cat-file",
        "hash-object",
        "check-ignore",
        "check-attr",
    ];
    let mut words = args.iter();
    let subcommand = loop {
        match words.next().map(|word| word.as_ref().as_encoded_bytes()) {
            // (no subcommand, or a global option whose value is the next word: an ambiguous
            // shape is able)
            None
            | Some(
                b"-C" | b"--git-dir" | b"--work-tree" | b"--namespace" | b"--config-env"
                | b"--attr-source",
            ) => return true,
            Some(b"-c") => {
                let _ = words.next();
            }
            Some(word) if word.starts_with(b"-") => {}
            Some(word) => break word,
        }
    };
    let rest: Vec<&[u8]> = words.map(|word| word.as_ref().as_encoded_bytes()).collect();
    match subcommand {
        // (Git looks for `--no-index` only before `--`, `builtin/diff.c` v2.56.1 lines 446 to
        // 452: past it the word is a path, and the diff is an ordinary one that can refresh the
        // index; review of lane CFGHOOK, the Claude reviewer's L1)
        b"diff" => !rest
            .split(|word| *word == b"--".as_slice())
            .next()
            .is_some_and(|options| options.contains(&b"--no-index".as_slice())),
        b"worktree" => rest.first() != Some(&b"list".as_slice()),
        word => !NOT_ABLE.iter().any(|name| name.as_bytes() == word),
    }
}

/// What `ConfigurationHook` of the patch crate's `GitAcquireError` says when the hook was found before the command
/// (lane CFGHOOK of 0.11.2; the lane's words, for a reader).
pub const CONFIGURATION_HOOK_BEFORE: &str = "the Git configuration this read would use defines a hook (a hook.<name>.command or hook.<name>.event key), so deep-diff-forge refuses this read: remove that hook definition, or scope it away from this repository and from deep-diff-forge's Git configuration";

/// What `ConfigurationHook` of the patch crate's `GitAcquireError` says when the hook was found after the command
/// (lane CFGHOOK of 0.11.2; "a hook may already have run" is Vesper's, answer 2, item 1; the rest
/// is the lane's, for a reader).
pub const CONFIGURATION_HOOK_AFTER: &str = "the Git configuration defined a hook (a hook.<name>.command or hook.<name>.event key) after a Git command of this read that can run one, so a hook may already have run; the answer is discarded: remove that hook definition, or scope it away from this repository and from deep-diff-forge's Git configuration";

/// What `ConfigurationUnreadable` of the patch crate's `GitAcquireError` says (lane CFGHOOK of 0.11.2; the lane's
/// words, for a reader).
pub const CONFIGURATION_UNREADABLE: &str = "Git's configuration listing was not in the form Git writes, so whether it defines a hook is not known, and deep-diff-forge refuses the read";

/// What `ConfigurationUnchecked` of the patch crate's `GitAcquireError` says: the configuration
/// listing after a Git command that can run a hook did not complete (lane CFGHOOK of 0.11.2,
/// ruling 8: Vesper's answer 18, section (c), verbatim).
pub const CONFIGURATION_UNCHECKED: &str = "DDF could not complete Git's configuration listing after a command that can run a hook. DDF cannot establish that the configuration was hook-free after that command, so the repository read has no answer.";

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

    /// Lane CFGHOOK of 0.11.2 (Vesper's answer 0, member 4): only the two anchored key forms
    /// refuse, compared ASCII-case-insensitively over raw bytes (a friendly name of any bytes,
    /// with dots, duplicated, in any scope, whatever an `enabled` key beside it says), and a
    /// listing not in Git's form fails closed: truncated (no final NUL), an odd number of
    /// fields, an empty field, empty. A near name refuses nothing.
    #[test]
    fn the_hook_key_reader_refuses_the_two_anchored_forms_and_fails_closed() {
        let listing = |pairs: &[(&[u8], &[u8])]| {
            let mut out = Vec::new();
            for (scope, key) in pairs {
                out.extend_from_slice(scope);
                out.push(0);
                out.extend_from_slice(key);
                out.push(0);
            }
            out
        };
        let clear: &[(&[u8], &[u8])] = &[
            (b"command", b"core.hookspath"),
            (b"command", b"hook.post-index-change.enabled"),
            (b"command", b"hook.post-index-change.parallel"),
            (b"local", b"xhook.a.command"),
            (b"local", b"hook.a.commands"),
            (b"local", b"hook.a.eventual"),
            (b"local", b"hooks.a.command"),
            (b"global", b"core.hookspathcommand"),
        ];
        assert_eq!(hook_scan(&listing(clear)), HookScan::Clear);
        for key in [
            b"hook.a.command".as_slice(),
            b"hook.a.event",
            b"HOOK.A.COMMAND",
            b"Hook.Mixed.Case.Event",
            b"hook.with.many.dots.command",
            b"hook.\xff\xfe.event",
            b"hook..command",
            b"hook.post-index-change.command",
        ] {
            for scope in [
                b"local".as_slice(),
                b"worktree",
                b"global",
                b"system",
                b"command",
            ] {
                let mut pairs = clear.to_vec();
                pairs.push((scope, key));
                pairs.push((scope, key));
                assert_eq!(
                    hook_scan(&listing(&pairs)),
                    HookScan::Hook,
                    "{} in {}",
                    String::from_utf8_lossy(key),
                    String::from_utf8_lossy(scope)
                );
            }
        }
        let hook = listing(&[(b"local", b"hook.a.command")]);
        let fine = listing(clear);
        for (name, bad) in [
            ("empty", Vec::new()),
            ("truncated: no final NUL", hook[..hook.len() - 1].to_vec()),
            (
                "truncated: no final NUL, no hook",
                fine[..fine.len() - 1].to_vec(),
            ),
            ("an odd field", {
                let mut odd = fine.clone();
                odd.extend_from_slice(b"local\0");
                odd
            }),
            ("an empty key", {
                let mut empty = fine.clone();
                empty.extend_from_slice(b"local\0\0");
                empty
            }),
            ("an empty scope", {
                let mut empty = fine.clone();
                empty.extend_from_slice(b"\0core.bare\0");
                empty
            }),
            ("NUL framing lost", b"local\0hook.a.command".to_vec()),
        ] {
            assert_eq!(hook_scan(&bad), HookScan::Unreadable, "{name}");
        }
    }

    /// Lane CFGHOOK of 0.11.2 (Vesper's answer 2, item 1): the commands classed as unable to run
    /// a hook are the listed reads, by subcommand after the global options; every other command,
    /// one no list names among them, is able.
    #[test]
    fn a_command_is_able_to_run_a_hook_unless_classed_as_a_read() {
        for args in [
            &["diff", "--raw", "HEAD"][..],
            &["--no-optional-locks", "status", "--porcelain=v2"],
            &["add", "--all"],
            &["read-tree", "HEAD"],
            &["write-tree"],
            &["update-index", "--refresh"],
            &["init", "--bare", "x"],
            &["worktree", "add", "x"],
            &["-c", "a.b=c", "diff", "--cached"],
            &["gc", "--auto"],
            &["commit"],
            // (a path named `--no-index` after `--` is a path: review of lane CFGHOOK, L1)
            &["diff", "HEAD", "--", "--no-index"],
            &[
                "--literal-pathspecs",
                "diff",
                "--text",
                "HEAD",
                "--",
                "--no-index",
            ],
            // (a global option whose value is the next word: an ambiguous shape is able)
            &["-C", "x", "rev-parse"],
            &["--git-dir", "rev-parse", "diff", "--no-index", "a", "b"],
            &[],
            &["-c"],
        ] {
            assert!(able_to_run_a_hook(args), "{args:?}");
        }
        for args in [
            &["version"][..],
            &["config", "--list"],
            &["rev-parse", "HEAD"],
            &["rev-list", "HEAD"],
            &["merge-base", "a", "b"],
            &["for-each-ref"],
            &["ls-files", "--stage", "-z"],
            &["ls-tree", "HEAD"],
            &["cat-file", "-p", "HEAD"],
            &["hash-object", "-t", "tree", "--stdin"],
            &["check-ignore", "--stdin"],
            &["check-attr", "diff"],
            &["worktree", "list", "--porcelain"],
            &[
                "-c",
                "core.attributesFile=/dev/null",
                "diff",
                "--no-index",
                "a",
                "b",
            ],
            // (Vesper's answer 9, section 2: `--no-index` before `--` is the comparison of two
            // files)
            &["diff", "--no-index", "--", "old", "new"],
        ] {
            assert!(!able_to_run_a_hook(args), "{args:?}");
        }
    }
}
