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

Before repository work DDF checks the selected Git version. A refused version, a hook definition in the effective configuration, a malformed configuration listing or failure to complete a required post-command listing stops a one-shot Git read with exit 3. RPC and daemon `review.change` return error 3 for a refused Git version and -32602 for those configuration refusals. MCP `review_change` reports each refusal in a tool result with `isError: true`. None of these refusals returns a review. Council preparation reports its own refusal. See [Git admission](../../SECURITY.md) for the version table and risks.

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
If the byte budget cuts short a binary file's second reading or the 120 s deadline cuts short that reading or `git check-attr`, the file stays `binary_changed` unless DDF must refuse the read. It keeps an established `"diff_suppressed": "attribute"` label. Otherwise it gets `"diff_suppressed": "unread"`. If DDF cannot pass the path to `git check-attr` or that command fails for another reason, including exceeding its 64 KiB output cap, DDF counts an attribute unless the failure requires refusal. DDF takes paths in Git's order, allowing each the space left by all other sections as they stand. A byte cut leaves later paths eligible. Once time runs out, DDF starts no further second reading and marks the remaining binary changes `unread`.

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
(`deep-diff-forge -- doctor notes.txt`). A lone unrecognized word naming a directory entry, including a dangling symbolic link, gets the two-path usage. If the next argument begins with a dash, the usage explains where to put the paths. Recognized command names still run as commands.

| Refusal | Exit |
| --- | --- |
| A path that does not exist or cannot be inspected (`cannot read the old file: …`) | 3 |
| The path itself is a symbolic link, a directory, or a FIFO, socket or device (`old file refused: … is a directory, not a regular file`); a linked parent directory is resolved, not refused | 4 |
| Git cannot open a file it was given, as when it is removed after the checks (`` `git diff --no-index` exited with status 1: error: Could not access … ``) | 3 |
| Two files whose sizes together exceed the 64 MiB input budget, checked before Git reads them | 4 |
| Fewer than two paths (`a direct comparison needs two paths`; from 0.11.3 also for an unrecognized first word that names a directory entry with nothing after it, and when the next argument begins with a dash `put OLD and NEW before the output options. If NEW begins with a dash, use -- OLD NEW.`, where both were called an unknown command), an unknown option, or conflicting modes | 2 |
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
notes wherever the layouts print them (a context line that carries one is never folded). The layout
printers and the cockpit can warn on different pairs. The cockpit's note reads `\ different bytes
look alike under at least one width model for this view`. The longer note can wrap onto more rows
and push later notes below the visible area. Scroll in the cockpit or increase `--rows` with
`review --probe` to see more of the document. For changed pairs with different text,
the cockpit warns if any completed reading finds the rows alike at this view's width and wrap
setting. It uses unicode-width 0.2.3, its CJK reading and the renderer's CellWidth. The first two
compare display-safe strings. The renderer compares drawn cells, including the cockpit's
code-point tokens. A visible ASCII difference can settle all three readings at once. An
unresolved pair gets a note or is counted in the frame warning. These models cover common
terminal-width conventions, not every terminal and font. A terminal whose width table or glyph
rendering matches none of them can still make rows look alike without this warning, so absence of
the note is not proof that every terminal will distinguish the source. Across frames the cockpit can
reuse three results for a matching view and pair: the lines look alike, the lines differ, or their
terminal width is uncertain. It does not carry over an inconsistent-geometry result, a
comparison-budget refusal or a skipped comparison counted in the frame warning. When the stored
line texts are byte-for-byte equal, the cockpit gives no look-alike warning and stores no result for
that pair. For pairs with different text it reuses the first result within the frame. For a fresh
comparison it applies the released reading first and keeps every look-alike result from it. TUI-W
budgets only the CJK and renderer-model comparisons it adds. Its
bounded admission counter charges the display-safe, tab-expanded bytes and renderer cells it
admits and stops once a pair or frame limit is known to be exceeded. If the admission counter
finds that a pair exceeds its own limit, that pair gets a budget note. When the frame limit stops
the added comparisons first, the frame warning counts that pair and later pairs that still need
those comparisons. A quick proof, a cached result or a match on
the released reading can still settle a later pair. An undecided pair carries one of three notes:
`\ look-alike judgement undecided because drawn-cell geometry was inconsistent`, `\ look-alike
judgement undecided because terminal cell width may differ from the renderer's model` (a keycap,
emoji modifier or regional indicator reached the width check after the three readings differed),
or `\ cockpit did not compare this pair under every declared width model: comparison budget
exceeded`; the frame's warning, `\ cockpit did not run every added width-model comparison in this
frame: comparison budget exceeded; the released unicode-width reading still ran`, stands in
reversed rows at the foot of the diff pane, below the document, in both layouts. The warning
includes the number of pairs given only the released reading, shown as '9999 or more' from 9999
onward. Where that warning and one document row do not fit, the foot holds a compact warning
instead, two reversed rows: `Width budget reached` and `Base-only pairs: N`, where `9999+` means
9999 or more. When the warning is due and the inner pane has fewer than 22 columns or fewer than
3 rows, the cockpit hides the document. With at least one row it shows `Resize pane (22x3)` at 18
or more columns and `RESIZE` at 6 to 17 columns. Below six columns or with no rows it shows no
text. The warning is never shown in part. The pane measures every row in the renderer's own cells, so a
halfwidth kana with its sound mark or an Arabic lam with alef no longer moves the side-by-side
divider or hides a row's last cell. After display escaping, the cockpit shows zero-cell graphemes
and leading Prepend characters joined to another character as code-point tokens such as
`\u{0301}`. The interactive view reverses their style. A plain-text probe omits styling, so a
literal spelling can look identical. The cockpit does not normalize source spellings and does not
compare font glyphs. Byte-different source that is NFC-equivalent can therefore render alike
without a canonical-equivalence warning. A font can also draw a one-cell character such as U+2800
BRAILLE PATTERN BLANK like whitespace without a warning; DDF still treats that character as
source, not as a space. Which other characters look blank or alike depends on the terminal and
font and has not been measured here. The readings are pinned to unicode-width 0.2.3,
unicode-segmentation 1.13.3, ratatui-core 0.1.2 and ratatui-widgets 0.3.2. A lockfile version
mismatch fails the reference test. Rerun the scalar sweep before updating its expected versions.
The rendering checks used cockpit frames and `review --probe`. The tmux measurements below report
process CPU ticks per key press. Elapsed response time was not measured. Terminal font and glyph
rendering were not tested. A note's title
reads source · grounding word · file, and every body row of an agent's note box begins with `agent │ `.

Large patches can still be expensive to redraw. In two tmux runs of the one-view build (TUI-W3) at
80×20 with 300,000 keycap pairs inline, the first `j` used 88–89 CPU ticks and the next five used
6–8 each. In separate sequences the first Ctrl-d used 89–90 ticks and the next five used 6–8 each.
With 20,000 flag pairs, either key used 0–1 ticks per press inline at 80×20 and side by side at
100×20. A zero means the sample recorded no whole tick.

Side by side at 100×20 on a 986,435-line patch ending in 100,000 keycap pairs, `j` and Ctrl-d on
TUI-W3 used 10–12 ticks per press. On development build `079836dd`, unchanged context lines filled
the cache before those pairs and the same keys used 154–261 ticks per press.

In two tmux runs on a 300,001-pair patch at 80×20, we pressed each toggle six times in its own
sequence. On this build the first press used 369–555 CPU ticks for wrap (`w`), 254–440 for layout
(`s`) and 248–433 for theme (`T`). The sixth press used 8–11, 6–10 and 6–10 ticks respectively. On
the one-view build (TUI-W3) the sixth press used 244–433, 250–432 and 247–420 ticks respectively.

A return can still be expensive while skipped comparisons remain. For example, the fourth, fifth and
sixth wrap presses used 8, 43 and 8 ticks in one run. Cycling through five views with
`T T w T w T T w T w` used 238–554 ticks per press on this build and 242–554 on TUI-W3. These
measurements describe CPU use on a loaded machine. They do not predict elapsed response time.

The cockpit keeps look-alike results for up to four views of one review. A view is an exact
combination of diff-pane width, layout, wrap setting and palette. Each view can hold up to 524,288
stable results for pairs with different text. The views share a limit of 1,048,576 entries. Each
stored pair needs two patch lines, so a patch within the 1,000,000-line limit of `review` cannot
fill one view's entry allowance. The same patch revisited under several exact views can reach the
shared entry limit. Unchanged context lines use no pair entries, but a view containing only equal
pairs can still take a view slot.

Adding a fifth view drops the least recently used view. The shared entry and allocation limits can
force the cockpit to drop one or more other views sooner, least recently used first. Starting a
frame for another review clears all the previous review's view tables.

The retained tables cap their requested backing allocation at 63 MiB and keep the counted store
objects below 1 MiB. This is an allocation-request bound, not a process-RSS bound: allocator
metadata, page rounding, unrelated process pages and memory retained by the allocator can make the
resident high-water rise larger. The release receipt records the isolated requested-byte peak and
the allocator-specific RSS corroboration separately.

On a large patch, the comparison-budget warning can disappear when you scroll. The cockpit can reuse
stable results from the previous frame, leaving more of the new frame's budget for comparisons it
previously skipped. The warning describes the current frame only.

The cockpit retains stable completed look-alike decisions for a bounded number of views of the
current immutable review. Returning to an exact width, layout, wrap and palette can therefore reuse
prior decisions. Cache hits consume no frame comparison budget, so the current frame's “pairs given
only the released reading” warning can be smaller or absent. A first visit, an evicted view, or a
different review gets no decisions from these retained tables.

Having no retained table does not mean that every comparison is recomputed. A separate cache can
still answer a comparison with matching text and rendering inputs. Because that separate cache has
its own history and can share a key between distinct views, a first visit after returns need not
complete the same pairs as the one-view build within the frame budget; every pair it does not
complete is included in the warning. Returning to a retained view can let the cockpit finish
comparisons it previously skipped. A look-alike or uncertain-width note can then appear beside its
pair. A comparison that finds a difference adds no note. Existing source rows and completed notes
keep their content and styling. New notes and a change in warning height can shift which rows are
visible.

## Source files

```bash
deep-diff-forge semantic <path> [--json]       # top-level symbols with line ranges (semantic.v0)
deep-diff-forge highlight <path> [--color|--no-color]
deep-diff-forge structural <old> <new> [--json]   # token-level, reformat-aware (structural.v0)
```

Rust (`.rs`) is supported. In its text output, `semantic` reports `fallback:UnsupportedLanguage` for
an unsupported extension and `parsed_with_errors:N` when the parser returns a tree with errors.
`structural` refuses unsupported languages. Parsing has byte and node limits.

`highlight` selects colour by default when stdout is a terminal. Use `--color` to request colour
even through a pipe. `--no-color` takes precedence over `--color` and skips parsing. The command
escapes control characters in the source, preserves line breaks and uses only fixed escape sequences
for colour.

If a parser progress check stops highlighting for exceeding its time budget, `highlight` prints
terminal-safe uncoloured text to stdout, exits 0 and writes this one line to stderr.

    note: syntax highlighting was unavailable (parse time budget exceeded); showing terminal-safe uncoloured text

With colour on and a recognised extension, `highlight` also prints terminal-safe uncoloured text to
stdout and exits 0 if the source exceeds the byte limit or the syntax tree exceeds the node or depth
limit. It does the same on
failure to load the grammar for a supported language or to compile the highlight query. In each case
it writes one line to stderr in the format above, naming the cause in parentheses.

An unrecognised extension or a successful query with no spans gives uncoloured text without a note.
A successful highlight also emits no note. With colour off, `highlight` skips the highlighting checks
and emits none of these notes.

## Machine surfaces

```bash
deep-diff-forge envelope -- <command…>          # any command as one ddf.result.v1 object
deep-diff-forge schema [result|exit-codes|signals|diagnostics]  # the envelope's JSON Schema, the registry, the signal vocabulary, or the JSON Schema of diagnostics.v0
deep-diff-forge explain {<code> [--family engine|council] | signal <label> [--audience agent|person]} [--json]
deep-diff-forge mcp [--allow-unaudited-git-minor MAJOR.MINOR] [--allow-repo PATH]...      # read-only MCP server over stdio; --allow-repo lets review_change read those repositories
deep-diff-forge rpc [--allow-unaudited-git-minor MAJOR.MINOR] [--allow-repo PATH]...      # the daemon's JSON-RPC over stdio, no daemon; --allow-repo as for mcp
deep-diff-forge agent setup --client claude|codex [--allow-repo PATH]... [--hooks [--judge PATH] [--policy NAME] [--ranker-dir DIR]] [--json]  # print the MCP registration and the hooks, never written; --hooks with --client claude only (codex: exit 2) (agent-hooks.md)
deep-diff-forge agent doctor [--gate [--judge PATH] [--policy NAME] [--ranker-dir DIR]] [--json]  # the agent surfaces agree; --gate: every link a judged stop needs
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
deep-diff-forge eval [--corpus DIR] [--json]                    # evaluation.md (deep-diff-forge.eval.v0; exit 7 on failure); the default corpus is fixtures/eval under the current directory: run it from a clone's root or give --corpus DIR (else exit 3, MANIFEST.json not found; from 0.11.3 the error is followed by "note: the default corpus is fixtures/eval under the current directory: run eval from a clone's root or give --corpus DIR"; where the default corpus's manifest was read (a corpus that is not valid, or a case file missing), by "note: the corpus read is fixtures/eval under the current directory"; with --corpus, by "note: corpus path supplied with --corpus: DIR")
deep-diff-forge learn status [--json]                 # local receipts, scores, trust verdict
echo '<receipt>' | deep-diff-forge learn record --stdin
deep-diff-forge analyze <patch-file> <base-dir> <candidate-dir>   # deep-diff-forge.analysis.v1
deep-diff-forge deploy status [--json]                # declared maturity and gate stack; the gates it names run from a clone (scripts/ci_local.sh, or just ci): from 0.11.3 it says "(not run by this command; they run from a clone of the repository: scripts/ci_local.sh, or just ci)"
deep-diff-forge deploy release [--json]               # per-target publication posture
deep-diff-forge deploy doctor [--json] [--socket PATH] # can this machine run the daemon and Git? exit 6 if not
deep-diff-forge doctor                                # runtime, cache, state and socket paths
deep-diff-forge --self-test
deep-diff-forge {claude-code-contract|chain-contract|cluster-contract|loom-contract}
```

`learn` is local-only. A receipt holds hashes, counts and timings, never a path or a source
line. Receipts live under `$XDG_STATE_HOME/deep-diff-forge/learning/` (an absolute path; a
relative one is ignored for `$HOME/.local/state`). An invalid receipt exits 4.

`analyze` checks that a patch turns the captured base directory into the candidate before it
attaches semantics.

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

The eight gates run on Linux only: off Linux `council gate` refuses every gate before a container
starts (exit 4); the commands that start no gate are not affected. See
[Review council and evidence gates](quality-gates.md#review-council-and-evidence-gates).

---

See also: [`CLAUDE_CODE_BASH_CLI`](../CLAUDE_CODE_BASH_CLI.md) · [`BASH_API_CONTRACTS`](../BASH_API_CONTRACTS.md).
