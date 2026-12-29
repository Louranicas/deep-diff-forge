# Command reference

`deep-diff-forge --help` is the authoritative list, and `deep-diff-forge <command> --help` prints one command's usage and what it does, with exit 0. A test runs it for every command `--help` lists.

## Review a change

```bash
deep-diff-forge --stdin-patch [MODE] [--require-files] [--require-hunks] [--allow-empty]
deep-diff-forge {--git-working-tree [--include-untracked] | --git-staged | --git-range A..B} [--allow-unaudited-git-minor MAJOR.MINOR] [--repo PATH] [MODE | --acquisition-json] [--require-files] [--require-hunks]
deep-diff-forge [--allow-unaudited-git-minor MAJOR.MINOR] [--] <old> <new> [MODE] [--require-files] [--require-hunks]
# MODE: --json | --jsonl | --rank [--fail-on LIST [--accept-unread KINDS]] | --diagnostics [--fail-on LIST [--accept-unread KINDS]]
#       | --cluster [--parallel serial|auto|N] | --layout inline|side-by-side
#       | --outline | --hunks [--address A]... [--path P]...   (both: [--max-bytes N] [--cursor C])
```

Choose one MODE: a second is refused with exit 2 before any input is read. `--json` also
selects the JSON form of `--rank`, `--diagnostics` and `--cluster` (and is accepted, redundantly, with
`--outline` and `--hunks`, which always print JSON). An option that takes one value is
refused when given twice; here only `--address` and `--path` repeat (and `--allow-repo` and
`--workload` repeat on their own commands).

On Linux, commands that may start a program require readable `/proc/thread-self/fd` and `/proc/thread-self/fdinfo`. This interface requires Linux 3.17 or later; an older, hidden, non-procfs or incompatible procfs fails closed for child-producing commands. Each descriptor reading has a five-second wall-time limit; exceeding it is an uncertain-reading refusal, including under host load. A caller's inheritable descriptor above 2 can cause one automatic restart before the command runs. The restart is attempted only after DDF binds the file backing its live code; inability to prove or launch that file refuses the command. Leave `DDF_RESTARTED_BY` unset. If the initial check cannot complete, engine commands exit 3, council commands exit 4 and hooks return an event document with exit 0. See [Exit codes](output-and-exit-codes.md#exit-codes) and [Agent hooks](agent-hooks.md).

Before repository work DDF checks the selected Git version. A refused version, a hook definition in the effective configuration, a malformed configuration listing or failure to complete a required post-command listing stops a one-shot Git read with exit 3. RPC and daemon `review.change` return error 3 for a refused Git version and -32602 for those configuration refusals. If the descriptor check refuses a Git start during admission or patch acquisition, they return error 3 with the fixed refusal message, even when the refused start was the required post-command configuration listing. MCP `review_change` reports each refusal in a tool result with `isError: true`. If Git fails to start for a binary file’s second reading as text or for its required version check or pre-command configuration listing, one-shot Git selections exit 3, RPC and daemon `review.change` return error 3 and MCP `review_change` returns a tool error. None of these refusals returns a review. Council preparation reports its own refusal. See [Git admission](../../SECURITY.md) for the version table and risks.

To admit one exact newer minor for this process, give `--allow-unaudited-git-minor MAJOR.MINOR` once after the Git selection, `rpc`, `mcp`, `daemon start` or `council`. Only a direct file comparison takes it first. The agent commands have no override. After finding a repository, `agent verify-branch`, `agent doctor --gate` and `agent policy-accept` make an initial configuration listing. A refused version, a hook definition at that check or a failed listing gives exit 3 without a document.

| Mode | Output |
| --- | --- |
| *(none)* | One line per file: status, path, `+adds -dels`, hunk count. |
| `--json` | One `deep-diff-forge.review.v0` document: files, hunks, line anchors, summary, seal. |
| `--jsonl` | One `{"event":"diff.file",…}` event per file, streamed. |
| `--rank` | Files by review risk, highest first, with their signals. Add `--json` for `deep-diff-forge.rank.v0`. |
| `--diagnostics` | Every label of the ranking at the evidence row that locates it or at its file: a text form for agents (each path quoted and escaped, the line, the code, the vocabulary ids and their sentences), or with `--json` `deep-diff-forge.diagnostics.v0` ([Diagnostics](diagnostics.md#on-the-command-line)). The ranking is the one `--rank` prints and the input is refused as `--rank` refuses it. |
| `--cluster [--parallel serial\|auto\|N]` | The same ranking through bounded parallel lanes with a deterministic join and a receipt. Add `--json` for `deep-diff-forge.cluster.v0`. |
| `--layout inline` / `--layout side-by-side` | Text projections with old and new line numbers, as wide as the file's largest. A `\` note row follows what a row cannot show: a non-UTF-8 line shown lossily, `\ No newline at end of file`, and a removed/added pair whose printed text looks the same (a tab against the spaces it advances to, a literal `\x1b` against a raw `ESC`, a trailing or no-break space, or in side-by-side a change past the column width). Inline prints tabs raw and judges them by 8-column tab stops; side-by-side shows a tab as four spaces. Letters that only look alike (Cyrillic `а` against Latin `a`) are not noted. |
| `--require-files` | Refuse a patch with 0 files: exit 7, empty stdout, `refused: 0 files in input (--require-files)`. |
| `--require-hunks` | Refuse a patch with 0 hunks or 0 changed lines (header-only, rename-only, context-only): exit 7, `refused: 0 hunks in input (--require-hunks)`. |
| `--fail-on LIST` | With `--rank` or `--diagnostics` only (any other mode: exit 2, `error: --fail-on needs --rank or --diagnostics`), on `--stdin-patch`, the Git selections and `<old> <new>`. A gate on the ranking, with one verdict under both modes: `LIST` is comma-separated, no spaces, each token a class (`security`, `integrity`, `shape`) or a label `deep-diff-forge schema signals` lists; any other token, an empty one included, is exit 2 before the input is read. The ranking or the diagnostics are printed as without the flag; then the command exits 7 when any file's `signals[]` holds a selected label (`refused: N files carry a label of LIST (--fail-on)`) or when any file's evidence list was cut at 32 rows, whatever the list (`refused: the evidence of N files was cut at 32 rows (--fail-on evidence_truncated)`), each reason line followed by the files it names, and exits 7 even when the reader closed stdout. It reads `signals[]`, not the evidence rows, so a label with no row (`hazardous_text`) or one whose rows were cut still refuses. A list that names a class, or a label of class security or integrity, also refuses a file whose content the product did not read (a binary section no text of which was read, a submodule pointer, a rename or copy at 100 % or with no hunks and no similarity line): `refused: N files were not read, so LIST cannot say what they hold (--fail-on unread)`, then the files with their kind, up to 32 paths per reason or acceptance note, followed by the omitted count, then what makes the product read them ([Diagnostics](diagnostics.md#gates---fail-on)). |
| `--accept-unread KINDS` | With `--fail-on` only (without it: exit 2, `error: --accept-unread needs --fail-on`). `KINDS` is comma-separated, each `binary`, `submodule` or `renamed` (any other token, an empty one included, is exit 2): files of those kinds are not refused for being unread; they are listed in a `note: N files were not read and are accepted (--accept-unread)` on stderr, up to 32 paths per reason or acceptance note, followed by the omitted count. An unread note is emitted only when LIST includes a class or a security/integrity label. Accepting a kind suppresses only its unread refusal. Other selected labels still decide the exit. |
| `--allow-empty` | `--stdin-patch` only, Git's flag with Git's meaning: input in which Git finds no patch (zero bytes, whitespace, prose, a commit message alone) is an empty change, exit 0 with 0 files. Without it that input is refused as `git apply` refuses it: exit 4, empty stdout, stderr `error: no_patch_in_input: …`. The Git selections on a clean tree and a file pair of identical files still answer 0 files with exit 0. |
| `--outline` | `deep-diff-forge.review-outline.v0`: files in review-risk order, each hunk's address, ranges, `@@` heading and counts, no line text. |
| `--hunks [--address A]... [--path P]...` | `deep-diff-forge.review-hunks.v0`: the chosen hunks verbatim (all, by address or by path). A long hunk continues at a line (`complete: false`). |
| `--max-bytes N` · `--cursor C` | For `--outline` / `--hunks`: the most bytes the answer may take (1 KiB–16 MiB, default 64 KiB), and the `next_cursor` of the previous page (a cursor of another engine, an earlier release's included, exits 2: `invalid cursor: it belongs to another engine…`); required metadata can exceed the budget even when the listing is empty (that page is marked and has no next cursor); for a nonempty listing, a page is over its budget only when its smallest step (for `--outline` one file's entry with its first hunk (a file with no hunks is a step by itself), or one hunk of a file continued; for `--hunks` one hunk's header with its first line, or one line of a hunk continued; with the page's own members) is larger than the budget; it then holds that one step, is marked `over_budget: true`, and, if more items remain, `next_cursor` continues after that step; otherwise it is null. The page prints as one line of JSON, the daemon's page byte for byte. |
| `--acquisition-json` | Git input only: the `deep-diff-forge.git-acquisition.v0` identity of what Git returned. |

One-shot Git selections use fixed arguments and a 120 s acquisition deadline. A timeout that ends the read gives `TimedOut` and exit 3. The second-reading fallback and separate configuration-listing allowance are described below. A repository's own content filters (from its
local or worktree configuration and their includes) never run; the user's global and system
filters, such as Git LFS, stay on by decision, and nothing else they configure runs
([SECURITY.md](../../SECURITY.md#residual-risks-and-non-goals)). A filter name that is not UTF-8
refuses the acquisition (`InvalidSelection`, which exits 2 today, measured 2026-11-01).

The repository also decides which of its files Git calls binary: `-diff`, the `binary` macro or
a `diff=` driver with `binary = true`, in a `.gitattributes` (committed, staged or never added),
in `.git/info/attributes`, or in a file its own `core.attributesFile` names; or one NUL byte in a
text file. Up to 0.9.0 such a file's change was reviewed as a binary change, and no evidence rule
read it ([DDF-2026-006](../advisories/DDF-2026-006.md)). Since 0.10.0 every change Git gives as
binary is asked for once more with `--text`, the same selection and flags. When the answer is
the same change, as text, valid UTF-8 (NUL bytes included), within what is left of the 64 MiB
byte budget, and the parser reads it, it replaces the binary section: the two apply to the same
bytes. The file then carries the signal `diff_suppressed`, and `rank.v0` and
`git-acquisition.v0` say why (`"diff_suppressed": "attribute"` when a `diff` attribute is unset
or names a driver for the path, `"encoding"` for a UTF-16 or UTF-32 file, `"unread"` when it
could not be read again within the limits below, else `"content"`).
A file hidden by a `diff` attribute carries the label also when its text cannot be read back
(a byte that is not UTF-8, the byte budget): it then stays `binary_changed`. A UTF-16 or
UTF-32 file is labelled and not decoded, so its code evidence is not found; its byte order mark
is seen only when the change shows line 1, so wide text outside Latin-1 edited elsewhere, with
no mark in the change, is not labelled. No attribute is trusted or looked for first,
and attributes keep every other effect (line endings, the user's filters). Still read as binary,
with `binary_change` and no new label: a change no attribute hides whose second reading is
not UTF-8, on a path of no language the readers read, and either holds more than 128 odd bytes
per KiB of what it shows (bytes UTF-8 decoding replaces, and controls other than tab, carriage
return and form feed), a real binary most often, or gives no code evidence (since 0.11.0,
S3.27.h: a reading under that bound, text with a few stray bytes, is decoded lossily and read
for code evidence beside the binary change, and a file it gives evidence for carries
`"diff_suppressed": "content"`, as does every such change on a path of a language the readers
read, whatever its share of odd bytes; nothing of the decoding reaches a document but positions
and labels).
If the byte budget cuts short a binary file's second reading or the 120 s deadline cuts short that reading or `git check-attr`, the file stays `binary_changed` unless DDF must refuse the read. It keeps an established `"diff_suppressed": "attribute"` label. Otherwise it gets `"diff_suppressed": "unread"`. If DDF cannot pass the path to `git check-attr` or that command fails for another reason, including exceeding its 64 KiB output cap, DDF counts an attribute unless the failure requires refusal. Since 0.11.2 DDF refuses the read if Git cannot start for the second reading or for its required version check or pre-command configuration listing. It also refuses the read if either check exits with an error, if DDF cannot read its output or if the version check exceeds its 4 KiB output limit. If either check times out or the pre-command listing exceeds its output cap, DDF keeps the file’s label as before. DDF takes paths in Git's order, allowing each the space left by all other sections as they stand. A byte cut leaves later paths eligible. Once time runs out, DDF starts no further second reading and marks the remaining binary changes `unread`.

During patch acquisition, DDF checks the Git configuration again after each command that can run a hook. If the command times out, or if less than one second remains when DDF prepares the check after a command that finished in time, the listing gets up to one second from its own start. Otherwise it uses the rest of the read's time. A listing that finishes before the ordinary deadline consumes no extension and work may continue. One listing per top-level acquisition look may complete at or after that deadline; after it does, the look starts no further Git command that can run a hook. A clear listing preserves the command's result, including a timeout. A hook definition, a malformed listing or a listing that does not complete stops the read without a review. In a Stop, time spent on the listing counts against the shared deadline for looking at trees. A binary section stays
unlabelled only when no attribute covers it and Git's second reading of it succeeded, is
not valid UTF-8 (nor UTF-16 or UTF-32), and is either over the bound above or gives no code
evidence when read lossily, and its path names no language the readers read. A change Git
pairs with another as a copy (two changes in one reading) is not read lossily, and a text
drowned in stray bytes (more than one in eight of what the change shows) is read as bytes: its
lines stay unread, a stated limit; on a source path it is labelled `"content"`. Every other
outcome that does not end in a used text section keeps a known cause or is `unread`: a reading
Git failed or cut, and a valid UTF-8 reading not used for any reason (the parser refused it
alone, more than 1,000,000 lines say; Git answered it as more than one change, a copy under
the repository's `diff.renames=copies` say; or the whole patch with the readings did not
parse) (each binary change costs up to
two more Git calls, about 8 ms each: 300 changed images took 2.4 s instead of 0.25 s, measured
2026-11-22). `--stdin-patch` reviews the patch it is given: a binary section a
caller pipes in cannot be read again. A file pair (below) also shows a file with a NUL byte as
binary.

### Compare two files

`deep-diff-forge <old> <new>` reviews two regular files: Git writes the patch with
`git diff --no-index`, and DDF seals those exact bytes and prints any MODE above. A direct file-pair comparison also requires an admitted Git because DDF starts `git diff --no-index`. On the audited Git rows that command is non-event-capable and takes no repository configuration listing. An operator may place `--allow-unaudited-git-minor MAJOR.MINOR` before `--` or the two paths to admit exactly one newer minor with the stated unaudited-minor residual; the admission does not disable any other control. Git runs from
`/` on the canonical paths, with no attributes file and no CRLF conversion, so neither a
repository around the files nor the user's attributes can run a filter or change the bytes
compared. File headers therefore name the canonical path without its leading `/`
(`a/home/me/old.rs`). Two different paths are Git's rename of the old file's canonical path to
the new one's (status `renamed`, also when the names are equal and the directories differ), and
the signals that read a path read the new file's canonical path. Put `--` first when a path is also a command name
(`deep-diff-forge -- doctor notes.txt`).

| Refusal | Exit |
| --- | --- |
| A path that does not exist or cannot be inspected (`cannot read the old file: …`) | 3 |
| The path itself is a symbolic link, a directory, or a FIFO, socket or device (`old file refused: … is a directory, not a regular file`); a linked parent directory is resolved, not refused | 4 |
| Git cannot open a file it was given, as when it is removed after the checks (`` `git diff --no-index` exited with status 1: error: Could not access … ``) | 3 |
| Two files whose sizes together exceed the 64 MiB input budget, checked before Git reads them | 4 |
| Fewer than two paths, an unknown option, or conflicting modes | 2 |
| A first word that is neither a command nor an existing path, without `--` (`unknown command: …`) | 2 |

Directories are out of scope: a tree comparison brings nested repositories, links and special
files with it, which `--git-range` and the working-tree selections already handle for a
repository. The check and Git's read are separate steps, so a concurrent writer can still
change a file in between; compare files you control. Git's answer is checked too: exit 0 must
come with no patch and exit 1 with one, and anything on Git's stderr is a failure (exit 3), so a
file that vanishes in between is never reviewed as unchanged.

A gate should **always pass both guards**. When both fail, the files guard reports first.

## The review cockpit

```bash
git diff | deep-diff-forge review                    # interactive: needs a terminal on standard output (redirected, exit 2)
git diff | deep-diff-forge review --side             # start side by side
git diff | deep-diff-forge review --findings found.jsonl   # load verified agent findings as notes
git diff | deep-diff-forge review --probe            # one headless frame for CI and agents
git diff | deep-diff-forge review --probe --cols 120 --rows 40 --cmd rank
```

| Key | Action |
| --- | --- |
| `j` / `k` · `↓` / `↑` | next / previous file, in rank order |
| `g` / `G` · `Home` / `End` | first / last file |
| `h` / `l` · `←` / `→` | focus the file tree / the diff |
| `Enter` | open the selected file's diff (focus it), or run the selected palette command |
| `s` · `Tab` · `t` | toggle inline and side-by-side |
| `z` · `w` · `n` | fold context · wrap rows · show notes |
| `v` · `Space` | mark the file reviewed and move on |
| `T` | cycle theme (dark · midnight · mono) |
| `:` · `?` | command palette · key help |
| `Ctrl-d` / `Ctrl-u` · `PageDown` / `PageUp` | scroll the diff |
| `q` · `Ctrl-C` · `Esc` | quit · quit · close the overlay |

The mouse works too: the wheel scrolls, and clicks select the file on the row clicked, focus
the diff when inside its pane and open menus; a click on a border or the status bar does
nothing. The palette (`:` in the app, or `--palette` / `--cmd NAME` headless) runs `rank`,
`outline`, `cluster`, `summary`, `notes`, `review`, `daemon`, `learning` and `maturity`
against the loaded review; the wheel moves through it. An unknown name or a non-numeric size is
a usage error (exit 2); `--cols` or `--rows` without `--probe`, and `--palette` with `--cmd`, have
no effect and say so in one `note:` line on stderr.

SIGTERM, SIGHUP and SIGINT give the terminal back as `q` does and exit with 128 plus the signal's
number. The cockpit shows the `\ No newline at end of file` and `\ non-UTF-8 line, shown lossily`
notes wherever the layouts print them (a context line that carries one is never folded); the
look-alike note (`\ differs from its pair only in bytes shown alike`) is judged by the cells each
surface shows, so `--layout` and the cockpit can differ on it in either direction. The judgement
compares each line's text as the cockpit lays it out; a character the terminal library paints in
no cell (a combining mark with no base before it) is not seen by it, so two lines that differ only
in such characters carry no note, as in 0.11.1. A note's title
reads source · grounding word · file, and every body row of an agent's note box begins with `agent │ `.

## Source files

```bash
deep-diff-forge semantic <path> [--json]       # top-level symbols with line ranges (semantic.v0)
deep-diff-forge highlight <path> [--color|--no-color]
deep-diff-forge structural <old> <new> [--json]   # token-level, reformat-aware (structural.v0)
```

Rust is supported today. Other extensions degrade explicitly to `fallback:UnsupportedLanguage`,
never to a guess. Parsing is byte- and node-budgeted, and a malformed file reports
`parsed_with_errors:N` instead of failing. Highlighting is **terminal-injection-safe**: source
text passes through a control-character sanitiser, so the only raw escapes are fixed colour codes.

## Machine surfaces

```bash
deep-diff-forge envelope -- <command…>          # any command as one ddf.result.v1 object
deep-diff-forge schema [result|exit-codes|signals|diagnostics]  # the envelope's JSON Schema, the registry, the signal vocabulary, or the JSON Schema of diagnostics.v0
deep-diff-forge explain {<code> [--family engine|council] | signal <label> [--audience agent|person]} [--json]
deep-diff-forge mcp [--allow-unaudited-git-minor MAJOR.MINOR] [--allow-repo PATH]...      # read-only MCP server over stdio; --allow-repo lets review_change read those repositories
deep-diff-forge rpc [--allow-unaudited-git-minor MAJOR.MINOR] [--allow-repo PATH]...      # the daemon's JSON-RPC over stdio, no daemon; --allow-repo as for mcp
deep-diff-forge agent setup --client claude|codex [--allow-repo PATH]... [--hooks [--judge PATH] [--policy NAME] [--ranker-dir DIR]] [--json]  # print the MCP registration and the hooks, never written; --hooks with --client claude only (codex: exit 2) (agent-hooks.md)
deep-diff-forge agent doctor [--gate [--judge PATH] [--policy NAME] [--ranker-dir DIR]] [--json]  # the agent surfaces agree and the selected Git is admitted; --gate: every link a judged stop needs
deep-diff-forge agent hook session-start|post-tool|stop --client claude [--judge PATH] [--policy NAME] [--ranker-dir DIR]  # the hook commands agent setup --hooks prints
deep-diff-forge agent check [--session ID | --base REV] [--range A..B] [--judge PATH] [--policy NAME] [--ranker-dir DIR] [--require-pass] [--json]  # the working-tree, staged and selected commit units the check reconstructs, judged with the selected judge and base policy (agent-hooks.md: which, with a session, by default and by an option)
deep-diff-forge agent verify-branch BASE..HEAD [--json]  # every commit of the range passed by a stop in the project's ledger, else exit 7 (agent-hooks.md)
deep-diff-forge agent policy-accept --commit C [--policy NAME] [--judge PATH] [--yes-from-pipe]  # record an acceptance of the policy at C: a local convention any process running as this user can invoke, not authentication (agent-hooks.md)
deep-diff-forge daemon {path|start [--allow-unaudited-git-minor MAJOR.MINOR] [--foreground] [--allow-repo PATH]... [--log-format text|json]|health|status|metrics [--format json|prometheus] [--out PATH]|stop} [--socket PATH]
```

## Learning, analysis, deployment and diagnostics

```bash
deep-diff-forge findings verify --findings FILE [--require-all] [--require-findings] [--require-files] [--require-hunks]  # verified-agent-findings.md
deep-diff-forge bench [--quick] [--workload NAME]... [--json]   # evaluation.md (deep-diff-forge.bench.v0)
deep-diff-forge eval [--corpus DIR] [--json]                    # evaluation.md (deep-diff-forge.eval.v0; exit 7 on failure); the default corpus is fixtures/eval under the current directory: run it from a clone's root or give --corpus DIR (else exit 3, MANIFEST.json not found)
deep-diff-forge learn status [--json]                 # local receipts, scores, trust verdict
echo '<receipt>' | deep-diff-forge learn record --stdin
deep-diff-forge analyze <patch-file> <base-dir> <candidate-dir>   # deep-diff-forge.analysis.v1
deep-diff-forge deploy status [--json]                # declared maturity and gate stack; the gates it names run from a clone (scripts/ci_local.sh, or just ci)
deep-diff-forge deploy release [--json]               # per-target publication posture
deep-diff-forge deploy doctor [--json] [--socket PATH] # can this machine run the daemon and Git? exit 6 if not
deep-diff-forge doctor                                # runtime, cache, state and socket paths, and git=: whether the selected Git is admitted
deep-diff-forge --self-test
deep-diff-forge {claude-code-contract|chain-contract|cluster-contract|loom-contract}
```

`learn` is local-only. A receipt holds hashes, counts and timings, never a path or a source
line. Receipts live under `$XDG_STATE_HOME/deep-diff-forge/learning/` (an absolute path; a
relative one is ignored for `$HOME/.local/state`). An invalid receipt exits 4.

`analyze` checks that a patch turns the captured base directory into the candidate before it
attaches semantics.

`doctor`, `agent doctor` without `--gate` and the text form of `agent setup` each request the product's Git version admission once and show its result, with the program name the admission was given. This is one admission request, not a promise of one Git process. The existing capability probe for an eligible Apple build can make two scratch repositories in DDF's state directory, write and read its own Git configuration, and ask for the version before and after the probe. The probe refuses if its scratch place lies inside the current directory or a server's allowed root, so admission can differ between working directories. This admission check does not acquire a repository of yours or inspect its Git configuration. An admitted version does not establish a successful repository read or promise that a later Stop will be judged. In `doctor` the line is `git=admitted: …` or `git=not usable: …` with the reason; its first line, `doctor ok: bootstrap binary is executable`, is about the binary alone, and a Git that is not usable leaves exit 0. In `agent doctor` it is the check `git`: a Git that is not admitted, or whose version could not be read, fails it and exits 7 (`chain_not_ready`), apart from the parity checks, whose failure exits 101. `agent doctor --gate` keeps its own `git` link and its exits. In `agent setup` the diagnostic is one `#` comment line about the directory and environment that printed the settings; it changes no registration or hook argument, and Git refusal alone does not change setup's successful exit. A client may later start the hooks or server in another directory or environment. `agent setup --json` starts no Git and says nothing of it. On Linux these commands pass the descriptor check above, whose refusal is exit 3. `agent setup --json` does not pass it, but it prints its own path: on Linux, where `/proc` is hidden, it exits 3 with nothing on standard output.

`deploy release` is a declared snapshot. From 0.10.0 every target is `published`: the owner's
signed tag and a local release on GitLab (the place of release), Gitea and Forgejo; GitHub as a
mirror of the source (`github`) and of the release page (`github-release`); the crates on
crates.io from the tag. 0.8.4 and 0.9.0 declared `github` and `github-release` `skipped` and
crates.io `blocked`.

DDF reads a patch as a plain `git apply` reads it in Git's default configuration; the
settings that change what Git writes are in
[SECURITY.md](../../SECURITY.md#git-settings-that-change-what-git-apply-writes).

## Review council

```bash
deep-diff-forge council [--allow-unaudited-git-minor MAJOR.MINOR] {example|prepare|review|gate|status|import|export-tuicr|import-tuicr}
```

Council help and `council example` remain available on all supported systems. The other seven council subcommands require Linux, including both tuicr commands without `--execute`. Off Linux, once the CLI has parsed startup options and handled help, those subcommands exit 4 before starting any program. The diagnostic is `council: this operation requires Linux because the council cannot ensure inherited descriptors are closed on this system; no program was started`. See
[Review council and evidence gates](quality-gates.md#review-council-and-evidence-gates).

On Linux, the seven commands above require readable procfs, including `/proc/thread-self/fd` and `/proc/thread-self/fdinfo`. This interface requires Linux 3.17 or later; an older, hidden or incompatible procfs fails closed for child-producing council commands. A sandbox that hides these directories cannot run them. If the controller cannot complete its initial descriptor check, the command exits 4 with empty standard output and prints `error: council: inherited descriptors could not be checked completely; no program was started` on standard error. Each descriptor reading has a five-second wall-time limit; exceeding it is an uncertain-reading refusal, including under host load.

If the first check finds descriptors above 2 that would remain open across `exec`, the controller restarts once with a close action for each. The restarted controller checks again and refuses if it cannot complete the check or still finds such a descriptor. Leave `DDF_RESTARTED_BY` unset. Council help and `council example` do not require this check.

See [SECURITY.md](../../SECURITY.md) under “Council child programs” for how DDF binds the executable used for a restart and when an explicit-loader, emulator or instrumentation-wrapper invocation is refused.

---

See also: [`CLAUDE_CODE_BASH_CLI`](../CLAUDE_CODE_BASH_CLI.md) · [`BASH_API_CONTRACTS`](../BASH_API_CONTRACTS.md).
