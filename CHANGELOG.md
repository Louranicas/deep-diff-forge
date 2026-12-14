# Changelog

All notable changes to Deep-Diff-Forge are documented here. The format is based
on [Keep a Changelog](https://keepachangelog.com/), and the project follows
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Changed behaviour (KI-468 and KI-461)

- **Changed behaviour (KI-468).** A Git command could finish in time but leave too little time for its required configuration listing. That could block an entire Stop during the submodule check. If less than one second remains when DDF prepares the listing, it now gives that listing up to one second from its own start. A listing that still completes before the ordinary deadline consumes no extension and work may continue. One listing per top-level acquisition look may complete at or after that deadline; after it does, the look starts no further Git command that can run a hook. A hook definition, a malformed listing or an incomplete listing still prevents an answer.
- **Changed behaviour (KI-461).** On macOS, DDF now refuses Apple Git for Git-backed operations, including direct file comparisons. DDF can still run `git version` to identify Git. With Apple Git selected, `agent check` exits 3, the standard Claude Stop hook blocks when it reaches this refusal, and `deploy doctor` warns on its Git row. Reading a patch with `--stdin-patch` still works. Put an audited non-Apple Git first on the controlled `PATH` used to launch DDF. Normal admission checks still apply.

### Changed behaviour (KI-432, advice from another admitted ranker)

- When policy admits a ranker other than this binary, `agent check` compares its labels with this binary's labels after judging the unit. The new checks affect advice only. The unit keeps its judged outcome. If the comparison cannot be made, `advice_only` is `null` and `advice_unread` gives the reason. An empty list means the comparison found no additional labels.
- Previously the comparison could use a ranking even if the patch write was incomplete or the document lacked a matching digest. A failed exit still takes precedence. After exit 0, if the pipe closed before the write completed, the reason begins “the admitted ranker closed its input before deep-diff-forge could write the whole patch”.
- After a complete write and exit 0, a parsed `deep-diff-forge.rank.v0` document must carry `input_sha256` as the lowercase hexadecimal SHA-256 of the exact unit patch bytes. A missing or unequal value gives “the admitted ranker's rank document is not for this patch”. Older or custom rankers that omit this field can no longer supply the comparison. A matching digest and a complete write do not prove the ranker read or used the patch. A small patch can fit in the pipe even if the ranker reads nothing.
- Only the unsuccessful-exit and incomplete-write reasons gain the suffix “; the admitted ranker also wrote standard error, which is not repeated because it may quote the patch”, and only when the finished run returned nonempty standard error. The check never repeats that stream.
- The API documentation for `deep_diff_forge_core::process::Finished::input_written` now explains the limits of a completed pipe write.

### Fixed (KI-434, the ledger's verdict digest)

- A commit’s ledger record now carries a verdict digest only for an accepted verdict. In 0.11.1 and the 0.11.2 candidate (`4c044fa1`), the stop could record the SHA-256 of the selected run’s collected stdout whenever it decoded as UTF-8, passed the duplicate-key check and parsed as JSON. This included `{}`, `[]`, an unknown schema, a missing summary, a wrong policy, patch or ranker seal, a verdict inconsistent with the exit, a malformed rule, complete output from a judge that then died by signal and, in bound mode, either a verdict naming another commit pair or a v2 verdict with no `seals.claims` member. The digest covers the exact collected output DDF accepted as the verdict for the run's exit and inputs and, in bound mode, whose claims name the commit and its parent. A new member `seals.verdict_sha256_status` says `accepted` (with the digest), `no_accepted_verdict` (with null) or `omitted_for_tree`. Records stay `v` 1. The stop's decisions are unchanged.

### Changed behaviour (lane LEDGER-V, KI-434)

- **Wholeness readers refuse inconsistent newly qualified pairs.** `agent verify-branch` refuses a ledger with a record whose `verdict_sha256_status` disagrees with its digest or its unit, or is not one this build writes, as it refuses any record that is not whole, and names the line. A record with no status, as every earlier build wrote, is read as before. Older binaries ignore the member and cannot detect that damage. The stop's frontier reads the recorded outcome as before.
### Changed (lane TUI-W4: kept answers for revisited views, KI-422)

- The cockpit retains stable completed look-alike decisions for a bounded number of views of the
  current immutable review. Returning to an exact width, layout, wrap and palette can therefore
  reuse prior decisions. Cache hits consume no frame comparison budget, so the current frame's
  “pairs given only the released reading” warning can be smaller or absent. A first visit, an
  evicted view, or a different review gets no decisions from these retained tables.
- The cockpit keeps at most four views of one review, with up to 524,288 results per view and
  1,048,576 in total. A fifth view displaces the least recently used view. Shared entry or
  allocation limits can displace views earlier. Switching reviews clears those tables. A visit with
  no retained table can still use the separate text cache. Because that separate cache has its own
  history and can share a key between distinct views, a first visit after returns need not complete
  the same pairs as the one-view build within the frame budget; every pair it does not complete is
  included in the warning. On a return, a previously skipped comparison can add a look-alike or
  uncertain-width note. The new note or a shorter warning can move rows on screen without changing
  the source or earlier completed notes.
- The retained tables cap their requested backing allocation at 63 MiB and keep the counted store
  objects below 1 MiB. This is an allocation-request bound, not a process-RSS bound: allocator
  metadata, page rounding, unrelated process pages and memory retained by the allocator can make the
  resident high-water rise larger. The release receipt records the isolated requested-byte peak and
  the allocator-specific RSS corroboration separately.

### Fixed (KI-424, collecting a judge's output after exit)

- Previously a delayed hook could discard a complete FAIL after the judge exited 7 and report UNJUDGED. DDF now checks once more for exit before stopping a judge at its runtime limit. When it observes exit, it starts a separate collection allowance of up to 250 ms. A complete, accepted FAIL can then block the stop even if the previous deadline has passed.
- A running judge that times out is reported as “the judge did not exit within the child-running time allotted to this run; it was stopped and no verdict was recorded”. A judge that exits early can now run out of collection time while the old deadline would still have allowed more waiting. On a collection timeout the stop uses no verdict document. Exit 7 counts as a failure with unknown rules. Other statuses give UNJUDGED with ledger class `time.judge_output_collection`. The stop can show compact commit reasons. The ranker helper now includes the subprocess cause when its command fails.

### Changed behaviour (lane DRAIN, KI-424)

- **Exit 7 without an accepted verdict.** In a check with incomplete JSON, the 0.11.2 candidate (`4c044fa1`) blocked the stop but said “No rule of the change failed” and presented DDF's explanation as the judge's own words. When this failure alone blocks the stop, DDF now says “The judge exited 7. DDF could not record a verdict document, so it cannot say which rules failed. Tell a person and run the check again.” DDF distinguishes output it could not collect in time from output it collected but could not accept as a verdict. Failed rules established by another run remain visible.
- **`agent check` explains the failure.** For the same incomplete JSON, the candidate reported FAIL with `reason` set to `null`, `judge_notes` set to 1 and `judge_note_codes` set to `["note"]`. This build reports FAIL with the cause beside it in text and in `reason` in JSON. In this check `judge_notes` is 0 and `judge_note_codes` is `[]`. An exit-7 collection timeout also gives a reason of its own.
- **Time shown for a retry.** After a judge refused bound mode, a timeout on the retry could show the first run's allocation. Both compact and full timeout messages now use the retry's allocation, including its output-collection reserve. The full message distinguishes the per-run cap, a share that leaves time for later work and the entire remaining allowance.

### Changed (API of `deep-diff-forge-core`)

- `process::Limits` adds `post_exit_drain`, charged from observation of the child's exit at up to 10 ms per collection poll. Update existing literals that specify every field. `Limits::within(outer, stdout_bytes, stderr_bytes)` reserves the smaller of `outer` and `process::POST_EXIT_DRAIN` (250 ms) for collection and assigns the remainder to `time`. Exhaustive matches on `process::Stopped` must handle `PostExitDrainTimedOut { grace, status }`. `process::Finished` adds `pub input_written: bool`. Update struct literals that supply every field and patterns that destructure every field without `..`. The field is true for empty input or a completed write and false when the write ended with `BrokenPipe`. A completed write does not establish how much the child read. `Limits::within` is a `const fn`. The display text for `Stopped::TimedOut` uses seconds for whole-second limits and whole milliseconds for other limits.

### Changed (`highlight` notes on stderr)

- **`highlight` now reports a parse timeout on stderr** (KI-425). Colour is on by default when
  stdout is a terminal. `--color` also enables it through a pipe. `--no-color` wins over either
  setting and skips parsing. When a progress check cancels the parse, stdout still contains
  terminal-safe uncoloured text and the command still exits 0. Previously stderr was empty. It now
  contains one line, `note: syntax highlighting was unavailable (parse time budget exceeded);
  showing terminal-safe uncoloured text`. The note contains no path or source text. Scripts that
  treat any stderr output as failure may now reject a successful fallback. Check the exit status for
  command failure and handle this note separately if colour is required. An unrecognised extension
  and a successful query with no spans still give uncoloured text without a note.
- **Scripts using `highlight` with colour enabled** (KI-436). Five previously silent fallbacks now
  write one note to stderr. The note identifies a source byte limit, syntax tree node or depth
  limit, grammar load failure or highlight query compilation failure. Stdout still contains
  terminal-safe uncoloured text and the command still exits 0. Scripts that reject any stderr
  output may now reject a successful fallback. Check the exit status for command failure. If you
  only need plain text, use `--no-color`. Empty stderr alone does not guarantee coloured output.

### Changed (API of `deep-diff-forge-syntax`)

- **New public items for highlighting** (KI-439). `highlight_checked(language, source)` returns a
  `HighlightOutcome`: `Highlighted(spans)`, whose spans may be empty, or the reason highlighting
  was unavailable: `UnsupportedLanguage`, `GrammarUnavailable`, `ByteBudgetExceeded`,
  `TimeBudgetExceeded`, `NodeBudgetExceeded`, `DepthLimitExceeded` or `QueryUnavailable`.
  `HighlightOutcome::into_spans` returns the spans of `Highlighted` and an empty vector for every
  other outcome, as `highlight` does.

### Changed (cockpit redraws on large patches)

- **Note rows and context pairs** (KI-428, KI-427). Within a frame the cockpit reuses wrapping
  for the same note or pair of notes at the same indent and width. It counts offscreen note rows
  and builds styled note lines only inside the window. Pairs with equal text take no cache
  entries. In the initial comparison with development build `079836dd`, all 5,790 probe outputs
  and all 160 styled tmux frames matched.
- **The comparison-budget warning can clear sooner on a redraw.** In a separate side-by-side
  check, 530,000 unchanged lines filled the document cache on `079836dd`. After unfolding the
  patch and resizing from 100×20 to 101×20, both builds warned that 2,389 pairs had received only
  the released reading. On each of the next three scrolls, `079836dd` repeated the warning. This
  build reused results for changed pairs and showed three more rows of the patch in place of the
  warning.
- In two tmux runs of TUI-W3 at 80×20 with 300,000 keycap pairs inline, each of the next five
  presses after the first in a `j` or Ctrl-d sequence used 6–8 CPU ticks, compared with 31–60 on
  `079836dd` and 1–2 on `d8acb3f7`. Side by side at 100×20 on a 986,435-line patch, context lines
  filled the cache on `079836dd` before the last 100,000 keycap pairs. A press used 10–12 ticks on
  TUI-W3, 154–261 on `079836dd` and 2–4 on `d8acb3f7`. TUI-W3 kept only one view. TUI-W4 can reuse
  completed comparisons when you return to a retained view. First visits, unfinished comparisons and
  returns after eviction can still be expensive (KI-422).

### Changed (lane TUI-W: the cockpit's one width and its look-alike judgement)

- **One width: the renderer's** (register KI-300). The cockpit measured its rows with
  unicode-width, whole strings at a time, and ratatui painted them grapheme by grapheme with one
  more cell for each U+FF9E or U+FF9F: side by side, a halfwidth kana with its sound mark (and an
  Arabic lam with alef, a Lisu tone pair, a Tifinagh joiner) moved the divider and the right side
  one or two columns right, and a row's last cell, or a wrapped row's, was cut where the cockpit
  counted it as shown. The cockpit now measures layout in the renderer's cells (tested on every
  scalar alone and after a letter); `review --probe` no longer prints a covered blank after such a
  character. A syntax-coloured span holds whole graphemes, so a mark after a token is drawn with
  it. The cockpit builds wrapped rows incrementally. For two 31 MiB lines wrapped side by side at
  40 columns, first-frame time fell from 9.46 s to 0.85 s and peak RSS from 1,252,624 to 131,016 KiB.
  First frames on other inputs took longer. Inline, the 267-file patch went from 18 to 45 ms and
  the CJK fixture from 7 to 56 ms.
- **The look-alike note has three results and three declared readings** (registers KI-299,
  KI-300). For changed pairs with different text, the cockpit warns if any completed reading finds
  the rows alike at this view's width and wrap setting. It uses unicode-width 0.2.3, its CJK
  reading and the renderer's CellWidth. The first two compare display-safe strings. The renderer
  compares drawn cells, including the cockpit's code-point tokens. A visible ASCII difference can
  settle all three readings at once. An unresolved pair gets a note or is counted in the frame
  warning. These models cover common terminal-width conventions, not every terminal and font. A
  terminal whose width table or glyph rendering matches none of them can still make rows look
  alike without this warning, so absence of the note is not proof that every terminal will
  distinguish the source. Across frames the cockpit can reuse three results for a matching view and
  pair: the lines look alike, the lines differ, or their terminal width is uncertain. It does not
  carry over an inconsistent-geometry result, a comparison-budget refusal or a skipped comparison
  counted in the frame warning. When the stored line texts are byte-for-byte equal, the cockpit
  gives no look-alike warning and stores no result for that pair. For pairs with different text it
  reuses the first result within the frame. For a fresh comparison it applies the released reading
  first and keeps every look-alike result from it. TUI-W budgets only
  the CJK and renderer-model comparisons it adds. Its bounded admission counter charges the
  display-safe, tab-expanded bytes and renderer cells it admits and stops once a pair or frame
  limit is known to be exceeded. If the admission counter finds that a pair exceeds its own limit,
  that pair gets a budget note. When the frame limit stops the added comparisons first, the frame
  warning counts that pair and later pairs that still need those comparisons. A quick proof, a cached result or a match on the released reading can still
  settle a later pair. Three undecided notes and one frame warning, with its compact form for a
  small pane, are new: see `docs/reference/commands.md`.
- **Stated: the released reading at a pane's last cell** (register KI-419). A reviewer measured
  with `review --probe` at 80 columns inline, on 36 `x` and `aﾞ` against 36 `x` and `bﾞ` (and with
  U+1F3FB after the letter): both rows are drawn identically and the base build gives no note,
  because the released reading's quick answer counts the rows as different at the differing
  letter, which the pane cuts together with the character after it. This build gives the note
  where its added readings run; a pair the frame budget leaves to the released reading alone still
  gets none. The released reading and the layout printers are not changed.
- **The cockpit's look-alike note has new words.** It read `\ differs from its pair only in bytes
  shown alike`, as the layout printers' note does; it now reads `\ different bytes look alike
  under at least one width model for this view`, for every look-alike result, the released
  reading's included, because a reading can find two rows alike that the renderer shows
  different. The layout printers' note is unchanged.
- **A character painted in no cell is shown as its code point** (register KI-299). After display
  escaping, the cockpit shows zero-cell graphemes and leading Prepend characters joined to another
  character as code-point tokens such as `\u{0301}`. The interactive view reverses their style. A
  plain-text probe omits styling, so a literal spelling can look identical. 0.11.1 and 0.11.2
  showed `U+0301 X` and `U+0300 X` both as `X`, with no note.
- **The learning panel's advice** (register KI-332). A store over its record or size budget, or
  holding a line over the per-record budget, is named with what its user can do (the words `learn
  status` prints); the panel no longer advises `learn record`, which such a store refuses.
- **Stated:** The cockpit does not normalize source spellings and does not compare font glyphs.
  Byte-different source that is NFC-equivalent can therefore render alike without a
  canonical-equivalence warning. A font can also draw a one-cell character such as U+2800 BRAILLE
  PATTERN BLANK like whitespace without a warning; DDF still treats that character as source, not
  as a space. Which other characters look blank or alike depends on the terminal and font and has
  not been measured here. (Register KI-414.)
- Across 8,129 patches, the two layout modes, JSON, rank, diagnostics and outline matched the base
  in stdout, stderr and exit status in all 48,774 comparisons. The three tested learning-store
  refusals also matched in `learn status`.

### Changed (lane HOOKS-2: the silent stop, and commits that already have a verdict)

- **A later session's stop names a commit with a recorded FAIL, FAIL STANDS or HOLD that a ref
  which was absent or pointed elsewhere when the session began now leads to** (register KI-401), one this stop does not itself judge (the session's own work is judged and can block as before); 0.11.2
  said nothing of it when a later session reset to it, merged it, pushed it or made the same
  object again. The stop now says "Commit <full id> has a recorded FAIL in this project's
  ledger: …" (its id and class only),
  as words beside the decision: it holds no stop and writes nothing to the ledger. A ref that
  already led to the commit when the session began stays silent. The session's first hook
  records every ref's name digest and commit (at most 100,000) in a file beside the state, bound
  by its SHA-256, its count and an HMAC-SHA-256 under the hooks' key; the state's schema is v14
  (v13 states are read and say nothing, as before). A v14 record that is missing, changed or
  another session's gives an UNJUDGED unit with the cause. Anything else that keeps the line
  from being made (more refs, a listing past its budget or time, a Git that fails, the stop's 5
  seconds for it, after its decision) is said as "The standing line is not available: <cause>."
  and changes nothing else of the start or the stop. The HMAC does not cross a same-UID
  boundary (SECURITY.md, L7a).
- **The session's own working tree that cannot be looked at is UNJUDGED, never absent.** A
  failure to look at that tree's directory or `.git` made a stop pass over its `HEAD` reflog with
  no word; a commit only that reflog named was neither judged nor said. Now the stop says
  "not every commit of this session could be found …" with the system's words, judges what it
  found otherwise, and records no verdict for what it did not see. `agent check --session` says
  the same cause among the ways a stop can differ (it was dropped there and in the frontier's
  count), so `--require-pass` does not exit 0 with it.
- **Stated:** the ledger does not preserve which cause stopped a judge run that gave no exit code
  (register KI-397): all share `time.judge_stopped`; only the stop's message distinguishes them.
- **Tests:** a hook member that wants an answer from a stop and gets none now prints what every
  hook of the test did (register KI-398).

### Changed (lane C2.10b: an untracked directory Git cannot search; names too long to look at)

- **Answered again: a read with untracked files beside an untracked directory this account may not
  search** (register KI-327). 0.11.2 refused the whole read ("the untracked directories Git's listing
  would look into could not be looked at …") where 0.11.1 answered. Git cannot search such a directory
  either: for modes 000 and 0400 and another owner's closed directory, Git 2.56.1's untracked listing
  got EACCES at its `.git` and under it, and nothing outside the roots was opened (measured by the
  shim and the inotify watch of the lane; there is no `strace` on the measuring machine). The directory is now passed and not entered when the kernel refuses this process, by its effective credentials, a search of it (its parent opened as a directory without following its final component if that component is a link, `O_DIRECTORY | O_NOFOLLOW` (an earlier component replaced concurrently: L3b), and `faccessat` on the directory itself with `X_OK`, `AT_EACCESS` and `AT_SYMLINK_NOFOLLOW`, through `rustix`) and the look at its `.git` fails with EACCES, each decided on the raw error number, and a subsequent no-follow type
  check through the same parent descriptor still reports a directory. A directory the
  account may search but whose `.git` it may not look at (an ACL that denies reading `.git`'s
  attributes, possible on macOS), EPERM, or any other error still refuses the read. This relies on
  the Git the server starts running with the server's own credentials and security context
  (`SECURITY.md`, L2f). By reading the Linux raw backend of rustix 1.1.6; not measured: when the
  kernel returns ENOSYS for `faccessat2`, this flag combination has no fallback. The review is
  refused as in 0.11.2. A file Git
  lists in a directory it may read but not search is still
  refused, as is a `.git` file this account may not read.
- **Reports differently: a path or a component too long to look at.** Where a filesystem lookup
  a review needs fails because the path is too long for the system (4,096 bytes or more on
  Linux, 1,024 on macOS) or a component exceeds the filesystem's name limit, the read is refused
  as before, now with "A filesystem lookup needed for this review failed because the path or one
  of its components is too long. A shorter checkout can help when the full path is too long. A
  staged or range review may succeed if it avoids the failing lookup." Before, a working-tree
  read said a submodule's Git directory could not be verified, and other reads named bounds.
  Nothing answered or refused changes (register KI-328, a stated limit: `SECURITY.md`, L2g). An
  untracked entry's own name keeps its sentence, which names that cause.
- **Stated: a skip-worktree or assume-unchanged entry over an outside repository** (register
  KI-345). The refusal remains for both flags. In the measured sparse checkout, Git cleared the
  skip-worktree bit for a present path, and 0.11.1 returned the outside commit ID.
  (`SECURITY.md`, L2h.)
- **Reports differently: the working-tree refusal for paths Git may treat as repositories.** The
  refusal that said "this server could not verify a submodule's Git directory within the allowed
  roots and its verification rules, so it refuses the working-tree review." now says "This
  server could not establish that the working-tree paths Git may treat as repositories satisfy
  its allowed-root checks, so it refuses this working-tree review." (review of C2.10b, Astra M5:
  a tracked file replaced by a directory gave it with no submodule anywhere). The same reads are
  refused.

### Changed (lane LIST: a stop reads Git's index listings as streams)

- **A Git index listing over 64 MiB no longer by itself prevents judging the uncommitted change.**
  (register KI-344). A stop read Git's listings of the index whole, each under 64 MiB: the gitlinks
  (`git ls-files --stage`), the index's paths (`git ls-files -t`), the scratch index's paths, the
  untracked paths (twice), the staged change's entries, and a submodule's `git status`. On a
  repository of 70,000 files whose paths are about 930 bytes the gitlinks' listing is 68,460,118
  bytes. On the measured 70,000-file repository, 0.11.2 reported the uncommitted change as UNJUDGED
  because the listing exceeded 67,108,864 bytes. A failing commit in the same stop still blocked.
  Each listing is now read while Git writes it, one record at a time (a record of a listing of an
  index checked against the form Git writes), and only what the stop needs is kept: the gitlinks'
  paths (at most 64 MiB of them; every gitlink, checked out or not, as before: the 256 counts the
  checked-out ones), whether a path is marked skip-worktree, the nested repositories' paths (at
  most 64 MiB), whether a submodule's status lists anything. What a stop passes on whole (the
  index's paths, the paths an ignore rule left out, the untracked paths after a failed staging, the
  staged entries) is written to a file of the stop's scratch directory, at most 1 GiB a listing,
  and read back, or given to Git, through its descriptor: created exclusively with permissions no
  broader than 0600, then unlinked immediately after open; normal exits and kills after that unlink
  free it when the last descriptor closes. A kill before unlink can leave the owner-private name for
  stale-scratch cleanup; a same-user process is outside this boundary. The paths an ignore rule
  left out are found by merging two listings in Git's index order; a listing out of that order is
  an error, never a dropped path.
- **Reports differently.** On that 70,000-file repository a stop with an untracked, a staged or a
  committed new file is judged (a stand-in judge blocked each). With an untracked listing over
  64 MiB and an untracked file this account cannot read, a stop holds once naming the file, where
  0.11.2 was UNJUDGED with the budget's words (measured with 18,200 untracked files of 3,764-byte
  paths). Still UNJUDGED: a patch over 64 MiB, as before ("Git output exceeds the 67108864-byte
  budget"); a record over 64 MiB; an intent-to-add listing over 64 MiB (as before). When a required
  listing exceeds its spill or retained-path bound, the uncommitted change is UNJUDGED and the error
  names the listing. During the search for unreadable files after staging fails, an untracked
  listing that cannot be collected or spilled within its bounds contributes no paths and produces
  no separate listing-limit message. For a required listing that exceeds its spill or retained-path bound, the error begins "the repository is too large for
  the hooks' Git reading" (held by unit members; no repository that large was measured). A record
  not in Git's form still refuses, and a skip-worktree mark still answers first wherever each
  stands. An untracked listing that Git fails during the search for unreadable files is still read
  as none.
- **Cost.** On the 70,000-file fixture the hook process’s sampled VmHWM fell from 137,880 to 7,928 kB in the lane builds (7,876 kB on the frozen build). Across six stops per build, GNU time’s maximum RSS rose from 143,840–144,112 to 294,996–295,500 kB. This is the largest process peak seen across the command and its waited-for descendants. Combined simultaneous memory use was not measured. The new build reached scratch staging on this fixture.
  Across the six timed stops the base took 0.44–1.72 s and the build 5.00–6.40 s. A session start
  stages the whole tree too (its check of the chain makes the patch a stop would make): 4.6 to
  6.7 s of its 8 s there with the release binary, quiet, five runs (0.4 to 0.6 s on 0.11.2, which
  gave up at the listing); 4.2 to 4.6 s with 18,200 entries of 3,764-byte paths and 4.9 to 5.6 s
  with 82,000 entries of 823-byte paths. In three separate runs the hook used 0.28–0.33 s of CPU per start or stop and its waited-for children used 4.28–4.41 s.
  With 70,000 files and 61-byte paths, the elapsed ranges overlapped in five runs per build. Starts took 2.07–2.24 s on the build and 2.14–2.73 s on the base. Stops took 2.08–2.59 s and 2.20–2.55 s respectively. In three separate CPU runs, the hook itself used 0.05–0.07 s on the build and 0.12–0.15 s on the base.
  A stop writes at most 1 GiB a listing to the user's state directory while it runs.
### Changed (lane HOOKS: the hooks' time bounds, the seal of the rankers, and unread files)

- **One clock for the seal of the rankers** (register KI-387). The helper a stop starts to list and
  hash the rankers (`agent hook seal-rankers`) is given a moment by its parent on the machine's
  monotonic clock; the parent's own limit is unchanged (8 s, or the time the hook has left when that
  is less).
  When the shared monotonic clock can be read, the helper stops hashing up to half a second before
  the parent's kill (immediately when less than half a second remains); otherwise the parent's
  unchanged kill is the bound. The helper records each candidate it could not hash in time. The
  judge receives only hashed candidates. If the stop gets no verdict, its reason can name the last
  candidate refusal it reached. If the helper fails to return a usable list, the stop is UNJUDGED. A
  blocked filesystem read can outlast the requested hashing deadline. Before, the helper took its
  own 8 s from its own start, later than its parent's limit by the time it took to start, so a
  candidate that could not be hashed in time lost the whole list. Measured on the 0.11.2 candidate
  binary with seven files of 200 MiB in `--ranker-dir`: beside 64 busy loops the stop was UNJUDGED
  ("the rankers could not be listed and hashed in the time a hook has (the command ran past its 8 s
  time limit)") although this binary, offered first, had been hashed; on a quiet machine the same
  stop was judged.
- **Refuses or reports less than 0.11.2.** Such a stop is judged with the candidates that were
  hashed in time; where no other candidate gives a verdict, its reason can name the last candidate
  refusal it reached ("the ranker … could not be hashed in the time a hook has, so no verdict could
  be sealed to it"). Remedy, to have every candidate offered: fewer or smaller files in the
  ranker directory. Nothing else of the seal changes: the same candidates in
  the same order, the same digests, and the same rule by which a verdict is accepted.
- **Reports differently than 0.11.2:** `chain-contract`'s list of the commands that read stdin
  names the seal helper's read of the moment its stop gives it ("agent hook (the client's event;
  its seal-rankers helper, the moment its stop gives it)").
- **Debug builds carry line tables only** (`[profile.dev] debug = "line-tables-only"`; register
  KI-367). The tests' binary, which every stop of a hook test hashes as its ranker within the
  seal's 8 s, is 58,366,120 bytes instead of 132,034,456, and its seal took 0.58 s instead of
  1.26 s on a quiet desktop. Under the measured 64-loop load the old debug seal reached its 8 s
  limit; the new helper averaged 4.943 s. The test profile inherits line-tables-only debug
  information. The measured backtrace retained file and line for all seven displayed frames. Two
  crate function names lost their module path. Use full debug information to inspect crate locals
  and types. (How: `CONTRIBUTING.md`.) The profile change leaves release-profile settings
  unchanged.
- **Two sentences corrected** (register KI-388). The agent hooks reference said a step of a hook
  "gets the time that is left, never a limit of its own on top"; two steps have a shorter limit
  of their own inside that time (one run of the judge, 30 s; the seal of the rankers, 8 s), and it
  now says so with what a stop says when the seal's limit is met. A comment said a debug build is
  "under a hundred" MB; it was 132,034,456 bytes. `SECURITY.md` states the seal's bound for a
  debug build of this binary with the measured figures.
- **Reports differently than 0.11.2: a stop says why it asked nothing of the commits it left**
  (register KI-390). A stop whose judge cannot be had (forge-warden not found, the judge inside
  the repository it would judge, the policy file missing at the session's base, the rankers not
  listed and hashed in time, or a judge that stops answering), and whose only waiting commits
  were asked about before, named each with its reason from before alone: "2 commits of this
  session have no verdict: 0123456789ab (no verdict in 5 attempts; it is asked about again in
  its turn, one such commit at each stop; the last reason: …)". It now says that this stop did
  not ask and why: "0123456789ab (not asked at this stop (it keeps its turn): forge-warden was
  not found (install it, or name it with --judge PATH); before: no verdict in 5 attempts; …)".
  The answer is UNJUDGED as before; a commit not asked about keeps its attempts and its turn, and
  the ledger records it as before. Where a commit new to the stop is counted with the reason ("1
  commit of this session: UNJUDGED / not judged: …"), nothing changes.

- **A file whose content was not read is never a silent pass at a stop** (register KI-353). Which
  files of a unit's patch were not read is decided by the command line's own reading of a patch
  (the one function `--stdin-patch` reads a patch's bytes through, decoded file by file; then
  `--fail-on`'s `Unread`: a binary section no text of which was read, a submodule pointer); a pass of the
  judge's for such a patch is now a HOLD for a person, in deep-diff-forge's own words, never the
  judge's; a hold or a fail of the judge's stays as it was, with the files named beside the judge's
  words; no verdict stays no verdict; nothing new blocks. Measured on the 0.11.2 candidate with
  forge-warden 0.2.2's starter policy: a commit that modifies a binary, also with a credential
  appended, passed in silence, where `--stdin-patch --rank --fail-on security` refuses the same
  patch; an added binary and a submodule pointer were held by forge-warden already.
- **Refuses or reports less than 0.11.2** (here: a pass becomes a hold). A commit or an uncommitted
  change that modifies a binary is held for a person under the starter policy; under a policy that
  passes binaries on purpose, every change that adds or modifies a binary or a submodule pointer
  is held. It is said at every stop while the change or the session's commit is there (measured:
  a held commit of the session at each later stop, "1 held by deep-diff-forge for a file coverage
  check, for a person: Commit …"; the stop's heading "deep-diff-forge: HOLD. This change (…) needs a
  person to check file coverage."; an uncommitted change at each stop with its files named); a commit the
  session did not make (left or merged since the project was first recorded) is said once, as a
  hold of the judge's on such a commit is. A patch that reading refuses (measured: a file whose name
  is not UTF-8, which `--stdin-patch` refuses too) is held the same way, with no file named:
  deep-diff-forge says that which of its files were not read is not known. Remedy: none in the
  hooks (they have no `--accept-unread`); a person reads the file.
- **Reports differently than 0.11.2.** The ledger records a hold of deep-diff-forge's alone (the
  judge passed) with the new reason class `hold.unread`; a hold of the judge's keeps its class.
  A freshly judged unit with identified unread files records their count in the ledger’s optional
  integer `unread_files`. A later stop can repeat a held commit without repeating that count. Each
  `agent check --json` unit has an `unread_files` array of display lines. An empty array or an
  absent ledger count does not establish that the files were read.
  Where the patch could not be read again, `agent check --json` says why in `unread_unknown` and
  the ledger has no count. Each `agent check --json` unit has `unread_hold_alone`: `true` when its
  HOLD is deep-diff-forge's alone (the judge passed it), so whose hold it is can be told there as in
  the ledger; the text says "the judge named no rule and nothing beside its rules" for a hold or a
  fail of the judge's with no rule and no note, unread files or not. Its text says "deep-diff-forge itself, not the judge, names …". An older build reading a ledger with
  such a row (measured with the 0.11.2 candidate): its stop answers as before and names the held
  commit by the meaning it has for a hold with no rule ("the judge holds with no rule held, for its
  notes"); its `agent check` is unchanged; its `agent verify-branch` refuses the ledger ("line 3 of
  the ledger … is not a record of this build", UNVERIFIED, exit 7).

### Changed (lane UNI: a Rust identifier that goes on past ASCII is one name to the matcher of the keyword `unsafe`)

- **A Rust identifier that continues the keyword `unsafe` past ASCII is that identifier, not the
  keyword** (register KI-368; KI-369). One definition of what goes on a Rust name,
  `continues_rust_name` (an ASCII letter, digit or `_`, or past ASCII a character of `XID_Continue`
  by the table the lexer view already reads names with, Unicode 18.0.0; no new dependency), is read
  by the Rust rule of `unsafe_added`, in every reading: this version's, and those of releases 0.8.3
  and 0.8.4, as a third listed exception to "nothing is lower than 0.8.3"
  (docs/reference/risk-ranking.md, docs/ALGORITHMS_AND_HEURISTICS.md). As lane UNI first built it,
  every Rust rule that matches tokens read it; lane UNI-3 below put the other Rust rules back on the
  ASCII boundary of 0.11.2 (KI-400). Before the token, the name must be one a character able to
  start a name began: a run of characters that go on a name but cannot start one (combining marks,
  joiners, digits past ASCII, connectors) after a character that is no part of a name, or at the
  start of the line, begins no name, and the token after it stands (`x; \u{301}unsafe { }` is
  reported: the compiler refuses the mark there, and a generator that takes it away leaves real
  unsafe code). A non-ASCII character outside `XID_Continue` remains a boundary for this name check.
  The existing ASCII boundary rules are unchanged. The other Rust rules, each of whose tokens holds
  an identifier a program can import under a longer name, keep the ASCII boundary (register KI-400:
  lane UNI-3 below); a token that begins with punctuation (`#[allow(`) keeps the ASCII boundary;
  Python, JavaScript, TypeScript and Go keep the ASCII boundary (register KI-379, a stated limit:
  lane UNI-2 below).
- **Reports less than 0.11.2.** Where a character of `XID_Continue` past ASCII stands straight before
  `unsafe` (in a name a character able to start one began), or straight after it, that occurrence no
  longer supplies the match; another occurrence on the same line can still supply the item:
  `unsafe_added` for `let éunsafe` and `let unsafeé` (also after a Greek, Cyrillic or CJK letter, a
  letter and a combining mark, U+00B7 or U+200D); and after `r#unsafe` with such a letter,
  `r#unsafeéunsafe`. On the measured Rust fixtures, 0.8.3, 0.10.0, 0.11.0, 0.11.1 and the 0.11.2
  candidate report the listed matches. 33 such lines no longer push a real item off the list of 32.
  Removing a false location can leave the file score unchanged; if the signal disappears entirely,
  its contribution drops out at the weight applicable to that path. (Lane UNI listed here also
  `process_spawn`, `network_fetch` and `error_swallowed` beside such a character; lane UNI-3 below
  withdrew them: they are reported as 0.11.2 reports them.)
- **Reports more than 0.11.2.** A second reading of the reader of tokens sees `r#unsafe` as the name
  `unsafe` (KI-369), as it sees `r#foo` as `foo`, and only adds to the first reading, where the name
  is blank: `#[cfg(r#unsafe)]` over a test module or a test (also inside `all(…)`) emits
  `test_skipped` (a custom predicate, unset under the ranker's default-build assumptions; rustc
  1.99.1 sets it with `--cfg 'r#unsafe'`), and `assert_eq!(r#unsafe, r#unsafe)` or
  `assert!(r#unsafe == r#unsafe)` emits `trivial_assert`; releases 0.11.0 to 0.11.2 report nothing
  there, 0.8.3 and 0.10.0 a false `unsafe_added`. No item of the first reading is lost: a generic
  `x.unwrap::<(r#unsafe, A, …)>()` with thirty `A` keeps its `panic_path_added`. `r#unsafeé` is the
  name `unsafeé` (only its `r#` is blanked), so `assert_eq!(r#unsafeé, unsafeé)` emits
  `trivial_assert`. At a recognized raw prefix, the unsafe rule suppresses the name in `r#unsafe`
  when the following character is absent or does not continue a Rust name. A byte-order mark that
  begins the line is handled by lane UNI-2 below (KI-383).
- **Stated, open (KI-368, narrowed):** the secret rows read the line as written, strings and
  comments included, and keep their ASCII boundary, since a credential written straight after a
  letter past ASCII in a string or a comment is plausibly real and a hunk can begin inside a string.
  A credential form inside a continued identifier can still raise `secret_like`. Only forms
  recognized by 0.8.3 receive its list priority. In the measured case, 33 false matches of a legacy
  form displace a later real unsafe location from the 32-item list. With the tested later form, that
  location remains listed. Both signals still contribute to the score.
- `tool.scorer_sha256` changes. Consumers that pin the scorer should verify and explicitly admit the
  new digest before accepting its output. To compare evidence across the upgrade, re-rank identical
  patch bytes with both scorers and record both digests. Check `signals`, score and
  `evidence_truncated` alongside the listed locations: a location can enter or leave a full list
  when another item changes.

### Changed (lane UNI-2: a byte-order mark before a raw prefix; the identifier boundary of Python, JavaScript and Go stated)

- **A byte-order mark (U+FEFF) that begins a line is no part of a Rust name** (register KI-383): a
  raw prefix right after it is recognized as at the line's start, so `<U+FEFF>r#unsafe!();` is the
  raw name `unsafe` (OD-E). A U+FEFF later in a line is read as before. rustc skips a BOM at the
  beginning of the source file; treating one at the beginning of later lines is this lexical
  policy, not compiler equivalence. A shell or YAML comment after a file-leading mark is unchanged
  (register KI-393).
- **Reports less than 0.11.2.** `unsafe_added` for `r#unsafe` right after a U+FEFF that begins the
  line: `<U+FEFF>r#unsafe!();` and `<U+FEFF>r#unsafe::f();` on an added line of a created or
  modified Rust file when the mark is the first character of that line; every release from 0.8.3
  to 0.11.2 reported them (measured on 0.8.3, 0.8.4, 0.10.0, 0.11.0, 0.11.1 and the 0.11.2
  candidate). The equality requires the BOM to be the complete prefix before `r#`; a BOM after
  whitespace or other text, two BOMs, and a mid-line BOM do not activate this clause. A real unsafe
  block on the same line is still reported. Removing a false location can leave the file score
  unchanged; if the signal disappears entirely, its contribution drops out at the weight applicable
  to that path.
- **Reports more than 0.11.2:** nothing. This lane adds no detection rule. Removing earlier matches
  can expose a previously unlisted location in the 32-item evidence list.
- **Stated, open (KI-379, a stated limit).** Python, JavaScript, TypeScript and Go retain their
  ASCII token-boundary checks. A non-ASCII letter beside a token does not by itself rule out a
  match. The rest of the pattern must still match. For example, the ranker reports
  `本self.skipTest(…)` and a call to `文eval(…)`. The spelling alone cannot tell whether the receiver
  or alias performs the flagged operation. In the measured ASCII twin, the preceding `x` in `xself`
  blocks the `self.skipTest(` match. None of the measured binaries
  recognized the tested Python and JavaScript eval spellings when the normalization or escape
  changed the literal token the rule looks for. Another recognizable part of a call can still
  supply evidence (register KI-394). The floor of these languages is now held against a reading of
  0.8.3's tokens of their own (a test's reference and the fuzz target `evidence_scan`), with no
  exception.
- **Stated, open (KI-368, narrowed): the twin in ASCII.** For the tested token-prefix forms, the
  start of the line or a preceding byte other than an ASCII letter or digit satisfies the left
  boundary. The private-key-header rule is separate. So a credential form after an ASCII `_` inside
  a name (`x_` and a form) is read as one after a letter past ASCII, since 0.8.3. With the tested
  legacy prefix, 33 such lines displace the later unsafe location for both joins. With the tested
  later prefix, the unsafe location remains listed. Both signals still contribute to the score.
  Measured on 0.8.3, 0.8.4, 0.10.0, 0.11.0, 0.11.1 and the 0.11.2 candidate. Unchanged.
- `tool.scorer_sha256` changes. Consumers that pin the scorer should verify and explicitly admit the
  new digest before accepting its output. To compare evidence across the upgrade, re-rank identical
  patch bytes with both scorers and record both digests. Check `signals`, score and
  `evidence_truncated` alongside the listed locations: a location can enter or leave a full list
  when another item changes.

### Changed (lane UNI-3: a Rust call through a name past ASCII is reported again, as 0.11.2 reports it)

- **The Rust patterns for `process_spawn`, `network_fetch` and `error_swallowed` use the ASCII token
  boundaries of 0.11.2 again** (register KI-400). Lane UNI (above) joined every Rust token to a
  character of `XID_Continue` past ASCII beside it. The patterns `Command::new`, `process::Command`,
  `reqwest::`, `ureq::`, `TcpStream::connect`, `UdpSocket::bind`, `Err(_) => {}` and `Err(_) => ()`
  each hold an identifier a program can import under a longer name (`use std::process::Command as
  本Command;`), and the join hid the lines that use such a name. rustc 1.99.1 accepts each of the
  eight fixtures (lane UNI-2's measurement). The published 0.11.1 and the 0.11.2 candidate reported
  the line using the longer name in all eight fixtures. The integration base missed that line in all
  eight. With the declaration included, six files lost the signal entirely. The Command import and
  re-export still matched on their declaration line. The fixtures include calls, a type annotation
  and a match arm. The rustc check used local stand-ins for reqwest and ureq. The join now applies
  to the keyword `unsafe` alone, in every reading; every other Rust rule reads with the ASCII
  boundary of 0.11.2, in every reading (this version's, 0.8.3's and 0.8.4's).
- **Withdrawn from lane UNI's "Reports less than 0.11.2"** (reported again, as by 0.11.2):
  `process_spawn` for `éCommand::new(x)`, `éprocess::Command`, `Command::newé(x)`,
  `process::Commandé`; `network_fetch` for `éreqwest::`, `éureq::`, `éTcpStream::connect`,
  `éUdpSocket::bind`, `TcpStream::connecté(`, `UdpSocket::bindé(`; `error_swallowed` for
  `éErr(_) => {}`; after `r#unsafe` and such a letter, `r#unsafeéreqwest::get` and
  `r#unsafeéCommand::new`. In the measured 33-line examples, the restored Command and reqwest
  matches displace the later unsafe location from the 32-item list. With either tested Err arm, the
  unsafe location remains listed. Both signals still contribute to the score. **What stays:** the
  joins of `unsafe` (`éunsafe`, `unsafeé`, a letter and a combining mark, `r#unsafeéunsafe`): KI-368
  stays closed for the keyword.
- **Compared with 0.11.2, for `process_spawn`, `network_fetch` and `error_swallowed` in Rust:
  nothing less and nothing more, on what was measured.** On the comparison corpus (7,715 patches) no
  item is lost or gained against the 0.11.2 candidate. On 1,500 generated patches of these tokens
  beside characters past ASCII the 4,694 items of these signals the candidate lists are the ones
  this build lists; the branch before this lane listed 1,546 of them.
- **Stated, open (KI-400, a stated limit; KI-368 for the keyword).** The Rust patterns for
  `process_spawn`, `network_fetch` and `error_swallowed` use the ASCII token boundaries used in
  0.11.2. For these checks, a non-ASCII letter beside a name does not by itself prevent a match. The
  ranker reports the use of `本Command::new` after importing `Command` as `本Command`. It also reports
  `éCommand::new(x)` when `éCommand` is an unrelated type. The spelling alone does not establish
  what the name refers to or whether a call took place. In the tested controls, `XCommand::new(x)`,
  `本Command::new_unchecked(x)` and `本Err(e) => {}` do not match their respective patterns. The
  `unsafe_added` keyword check still recognizes when `unsafe` is part of a longer Rust identifier.
- `tool.scorer_sha256` changes.

### Changed (lane UNI-4: a Python or JavaScript call whose name is spelled another way is read; four limits stated)

- **A Python or JavaScript call whose name is spelled another way is reported** (register KI-394).
  Python reads an identifier by its NFKC form, so `ｅval(y)`, `𝐞val(y)` and `ſubprocess.run(x)` call
  `eval` and use `subprocess` (Python 3.15.2's `ast` reads those names); JavaScript reads an escape
  in a name as its letter, so `\u0065val(y)` and `\u{65}val(y)` call `eval` (node v24.22.1 reaches
  it). No release from 0.8.3 to the 0.11.2 candidate reported these (measured on six binaries). A
  second reading of each Python line that holds a character past ASCII, and of each JavaScript or
  TypeScript line that holds `\u`, now reads the tokens of the rules that read code with their name
  parts in such a spelling: a Python character whose NFKC form is ASCII name text (a table of 944
  characters printed and checked by `scripts/nfkc_ascii_table.py` from the pinned Unicode 18.0.0
  files), a JavaScript escape (`\uXXXX` or `\u{…}`) that spells an ASCII letter, digit, `_` or `$`.
  Every other byte of a token (a keyword, `True`, `new`, `true`, punctuation) is read only as
  written: Python 3.15.2 refuses `ｒaise NotImplementedError` and `ｄef test_x`, node v24.22.1 refuses
  `\u006eew Function` and `c\u0061tch`, and none of these is reported. The plain reading is kept: an
  item either reading finds is one item, and an item only the second reading finds is new, never one
  release 0.8.3 listed, so it never takes the place of one of those in the list of 32.
- **Reports more than 0.11.2.** The second reading can add lexical evidence for differently spelled
  identifiers in Python, JavaScript and TypeScript. A match identifies a source location. A
  declaration or TypeScript method signature can also match, and a called name can refer to a local
  binding. The seven signal families include test and stub patterns as well as call patterns
  (`dynamic_eval`, `process_spawn`, `network_fetch`, `test_removed`, `test_skipped`,
  `trivial_assert`, `stub_added`). On the comparison corpus (7,715 patches) one item more and none
  less against the 0.11.2 candidate, the integration base and the published 0.11.1, plain and with
  every listed item compared: line 2 of the evaluation corpus's own `evidence/python-nfkc-eval`
  (`result = ｅval(expr)`), a true item, which the evaluation corpus now expects (154 declared
  exceptions: 126 missed evidence items, three missed ranking pairs and 25 evidence false
  positives). On 2,400 generated lines, 823 of them with a keyword spelled another way as a name in
  a statement before the call (and 154 with a longer name that holds one, `ｃlass_ = 1`), each beside
  what Python 3.15.2 and node v24.22.1 read, no call either reaches was missed. Other measured false
  matches include: a letter past ASCII, or an escape of one, beside a spelled token (`éｅval(y)`,
  `\u{e9}\u0065val(y)`), a `$` after a spelled `XMLHttpRequest` or `child_process` (`new
  \u0058MLHttpRequest$()`), a combining mark before a spelled token, and a fold to `_` at the start
  of a name (`＿_import__(`), which Python refuses there. Two measured Python inputs illustrate these
  limits. In the first, insert one U+0301 COMBINING ACUTE ACCENT immediately before the identifier
  in `r = subproceｓｓ.run(x)`; the ranker reports `process_spawn`. In the second, `m = ＿_import__(n)`
  begins the identifier with U+FF3F FULLWIDTH LOW LINE; the ranker reports `dynamic_eval`. CPython
  3.15.2 rejects both inputs at that character. With the whole-line keyword rule removed, the second
  reading can match source text that the interpreter rejects. The following fixtures contain a
  differently spelled keyword outside the matched token. The removed Python definition produces
  `test_removed`; the added expressions produce `dynamic_eval`. Measured on this lane's build,
  CPython 3.15.2 (`compile`) or node v24.22.1 (`vm.Script`) rejects each, and no release reports
  any: `ａsync def ｔest_x(): pass` (removed), `ｎot ｅval(y)`, `r = ｅval(y) ｉf c ｅlse d`, `ｒeturn
  ｅval(y)`, `ａwait ｅval(y)`, `ｒaise ｅval(y)`, `r = \u0065val(y) \u0069f c;` and `\u0072eturn
  \u0065val(y);`. (KI-394, stated: a false item on text that is not a program.)
- **Reports less than 0.11.2:** nothing (the corpus figures above). A new item can still change
  which later items of a full list of 32 are shown, as any new item can. The file's signals and
  score use the full evidence before truncation. Each distinct evidence signal contributes its
  weight once per file.
- **Stated: the table's Unicode version.** The table is Unicode 18.0.0's. Python 3.15.2 has Unicode
  17.0.0 and refuses a name holding U+209D, U+209E or U+209F (subscript w, y, z), which this reading
  reads as `w`, `y`, `z`: a false item at most. The table is not described as Python's own: a test
  holds it equal to Python 3.15.2's answer for every other character.
- **Stated, not built: a module named in a string with escapes.** `require("child\u005fprocess")`
  and `require("\x63hild_process")` are reported by no release; node requires `child_process` in
  each. A string is data, and a name assembled or escaped inside one is the documented limit of a
  call assembled at run time from strings.
- **Stated, open (KI-393), for the readers.** In the tested shell command and YAML mapping, the
  ranker treats the invisible character before the hash as part of the word. Bash 5.3.15 reads the
  command name through the hash. PyYAML 6.0.3 retains the hash in the tested plain mapping key. With
  U+FEFF at file start PyYAML treats the fixture line as a comment, while the ranker still matches
  it. GitHub's workflow parser was not measured. (KI-393)
- **Stated, open (KI-405), for the readers; by make's manual; make was not run.** A `Makefile` is
  read with the shell's comment rule, so `FOO = a# curl http://x/y` raises `network_fetch` on every
  release measured (0.8.3 to the 0.11.2 candidate), where make, by its manual, reads `#` and what
  follows as a comment outside a recipe.
- **Stated, open (KI-395), for the readers.** In JavaScript and TypeScript, `$` after
  `XMLHttpRequest` or `child_process`, and an identifier escape that spells a name character next to
  a token (`\u{61}eval(`, `XMLHttpRequest\u0041`), do not stop a match, though node reads one longer
  name; `\u{e9}eval(` is KI-379's case spelled with an escape (KI-395). Measured on the build of
  this lane, the second reading adds to this family where the token itself is spelled with an
  escape: `new \u0058MLHttpRequest$()`, `new \u0058MLHttpRequest\u{24}()`, `new
  \u0058MLHttpRequest\u0024()`, `\u0063hild_process$.exec(c)` and `x = \u{e9}\u0065val(y)` are
  reported by it and by no release; `new \u0058MLHttpRequest\u0041()` is not (the escape is read as
  `A`).
- **Stated, a design limit (KI-399), for Luke.** A flagged module, callable or receiver bound to
  another name is reported where a line holds the flagged token and nowhere else: measured on every
  release from 0.8.3 to the 0.11.2 candidate, each line added alone, `import subprocess as sp` and
  `sp.run(x)`, `xself.skipTest("fixture")`, `const e = eval; e(y);`, `window.fetch(u)`, `import
  osexec "os/exec"` and `osexec.Command(y)`, `use std::process::{Command as XCommand};` and
  `XCommand::new("sh")` raise nothing, while a JavaScript `require("child_process")` and a Rust `use
  std::process::Command as XCommand;` raise `process_spawn` on their own line. There is no parser in
  the evidence path; reading bindings would need one for each language, and the file around the
  hunk.

### Fixed

- **What lane GATE's cuts left open in its tests is closed** (lane GATE-2, register KI-371; tests
  and the gate's soak script only, no product change). `two_first_stops`: the two stops' processes
  have one owner from their start until they are reaped; every wait, kill and reap goes through the
  process's handle under one lock, so a reaped process is never signalled (before, on a timeout the
  parent signalled process ids it had copied while the threads reaped the processes). A stop
  registered after the stops were ended is cleaned up when it is registered and reports its own
  result; the parent's failure reports the observed cleanup result for each child registered at that
  point (a kill requested and the child reaped, with the status the reap returned; reaped by its
  thread before; or a failed kill or reap). Three members show these schedules on the owner itself.
  `a_stop_with_no_time_asks_nothing_and_one_with_seven_seconds_asks_both`: an attempt is credited
  only when the time its stop had left when it came to its commits (the return of the slow listing
  of commits) is measured from both sides on the monotonic clock, a lower bound greater than 7.00 s
  (from just before the hook was started to the moment the test saw the stop's next call of Git
  begin) and an upper bound at most 7.55 s (from the moment the test saw the stop's first call of
  Git to the instant before it released the slow listing; an attempt whose slow listing timed out on
  its own is not credited); before, the upper bound alone, read from two files' times on the wall
  clock, which a stop with 6.75 s left could meet. The attempts are four at most, and fewer once the
  third commit has had five attempts (after that a stop asks about one commit with no verdict, and
  none could ask about both). Measured, sampled: alone 0 red of 5 (lower bounds 7.441 to 7.487 s,
  upper bounds 7.500 s); at an earlier commit of the lane, with the wall-clock upper bound, beside
  12 busy loops 2 red of 2, every attempt inside the window and asking about one commit; it stays on
  `tests/LOAD_SENSITIVE`. A constructed schedule in which the stop's first call of Git begins 0.75 s
  late fails it (lower bounds 6.69 to 6.71 s, upper bounds 7.50 s); credited by the upper bound
  alone, the same schedule passed. The soak's flood probe: the failure to serve again after the
  flood, an error of a connection from the silent pairs on, retries exhausted and a holder that
  cannot be closed now carry the earlier inconclusive attempts (before, the recovery's failure said
  none, and retries exhausted named the first); the recovery is credited only by a parsed response
  to the health request (id 7, no error, `result.status` "ok"), where a byte search for "ok"
  credited an error. The probe registers each data-slot candidate and silent-pair socket for cleanup
  before setup. It attempts to close every socket still registered when that phase ends. If cleanup
  also fails, the diagnostic retains the original failure, the close errors and earlier inconclusive
  attempts. On interruption, those details are attached to the original interrupt when cleanup
  fails. Each has a regression test. A slot holder's busy answer is read only in the shape a control
  slot's refusal has (code 8, an integer, with an id that is there and null), in the soak and in the
  daemon test; the daemon test's failures after its silent pairs also print the earlier inconclusive
  attempts.
### Security (lane HOOKS-ENV: the hooks' own Git starts from a named environment)

- **The hooks' own Git calls start from a cleared environment with a named list** (lane HOOKS-ENV,
  register KI-365; ruling 0 of the lane). Every Git process a hook starts (a session's start, the
  advice after a tool call, a stop, `agent check`, `agent doctor --gate`, `agent verify-branch`,
  `agent policy-accept`) gets, as inherited, only `PATH`, `HOME`, `XDG_CONFIG_HOME`,
  `GIT_CONFIG_GLOBAL`, `GIT_CONFIG_SYSTEM`, `GIT_CONFIG_NOSYSTEM`, `GIT_DISCOVERY_ACROSS_FILESYSTEM`,
  `GIT_CEILING_DIRECTORIES`, `TMPDIR`, `GIT_EXEC_PATH`, every name beginning `LD_` or `DYLD_`, and the
  caller's `GIT_CONFIG_COUNT` with its pairs when that set is well formed
  (`deep_diff_forge_core::git::hooks_environment`); then what the product sets, `LC_ALL=C` on every
  call among it (before, only the repository's discovery set it). Before, the hooks' Git inherited
  the hook's whole environment less a list of names, and a variable outside the list could stop the
  hook before its judge (measured before 0.11.2's CFGHOOK closing: a malformed
  `GIT_CONFIG_PARAMETERS`, `GIT_GLOB_PATHSPECS=1` with `GIT_NOGLOB_PATHSPECS=1`, and
  `GIT_ALLOC_LIMIT=1`; released 0.11.2 already removed inherited `GIT_CONFIG_PARAMETERS`, while the
  latter two could still stop the hook before its judge) or make its Git write its
  arguments and the scratch's paths into a file the variable named (`GIT_TRACE`,
  `GIT_TRACE2_EVENT`). Now the judge receives the patch it receives without them, also with every
  `GIT_*` name of Git 2.56.1's `environment.h` the hooks' Git does not keep set at once, and those
  variables write no trace (a `trace2.eventTarget` in the user's own Git configuration still does)
  (`every_variable_outside_the_named_list_never_reaches_the_hooks_git`,
  `each_measured_form_alone_leaves_the_judge_its_patch`,
  `every_entry_point_starts_its_git_from_the_named_environment`). Measured without each kept name
  on the lane's fixtures: without `PATH`, `HOME`, `XDG_CONFIG_HOME`, `GIT_CONFIG_GLOBAL` or
  `GIT_CONFIG_SYSTEM` (where the user's filter was defined there) a stop named an untouched linked
  tree as having changes that are not committed, and without `HOME` and `XDG_CONFIG_HOME` the user's
  ignore file was not read and an ignored file entered the judge's patch. The judge's own
  environment is unchanged. `review_change`'s Git (the command line, `rpc`, MCP, the daemon) keeps
  its inheritance.
- **The hooks' scratch directory is held by one handle** (lane HOOKS-ENV, register KI-366). The
  scratch directory (`deep-diff-forge/scratch` in the user's state directory) and its parent
  `deep-diff-forge/` are each opened once, no link followed at either name, and checked from that
  handle: owned by the effective user, and writable by neither its group nor others (the parent
  where the hook did not just make it). The parent is opened and checked before the scratch
  directory is made, and the scratch directory is made through the parent's handle (a link at
  `deep-diff-forge/` gets nothing made at its target:
  `a_link_at_the_state_directory_gets_nothing_made_through_it`). The `.gitignore`, the clearing of
  stale entries and the
  making of the hook's own directory go through the scratch directory's handle, and the hook's
  own directory is removed through it at the end; where the scratch directory's name no longer
  names the directory checked once the hook's own is made, the hook removes what it made and
  refuses. Before, owner and mode were read by the name, the directory was then opened and
  written by the name again, and the parent was not checked
  (`a_scratch_directory_replaced_after_its_check_gets_nothing_and_is_refused`,
  `a_state_directory_another_account_could_write_is_refused`). The scratch directory's
  `.gitignore` names the scratch directory (it named the sessions' state); one that cannot be
  made is said (`a_scratch_gitignore_is_said_when_it_cannot_be_made_and_names_the_scratch`). The
  CLI crate enables `nix`'s `dir` feature (the same pinned version; `Cargo.lock` unchanged) to
  list and remove through a directory's handle; a stale entry is removed whatever its depth
  (`a_stale_scratch_entry_of_any_depth_is_removed_and_no_link_in_it_is_followed`). The hooks
  request 0700 when creating missing directories. An ordinary shared-group umask such as 002
  therefore creates a private 0700 parent. A umask that removes owner permissions can leave the
  directory unusable. (Under a umask of 002 the parent was made 0775, measured, which the parent's
  check would refuse at every later hook:
  `the_hooks_state_directory_is_made_the_users_alone_whatever_the_umask`.)
- **Refuses or reports less than 0.11.2:**
  - A `GIT_CONFIG_COUNT` set that is not well formed is refused by name before any Git starts. An
    absent or empty count means zero pairs. Otherwise use unsigned ASCII decimal digits that fit the
    platform count, with no sign or whitespace. Leading zeroes in the count are accepted. Use
    canonical indices in the variable names, starting at 0, and set exactly one key and value at
    every index below the count. A caller using `+1` on 0.11.2 must write `1`. Refused besides: a
    pair at or above the count, a number Git does not read such as `01`, and a pair with an absent
    or empty count, which Git ignored and the hooks ran with before. The hook says which variable
    and what is wrong ("GIT_CONFIG_COUNT must contain unsigned decimal digits and fit the platform
    count"; "… GIT_CONFIG_COUNT is absent or empty"). A refusal may report the numeric count and
    environment variable names. It does not echo the contents of a configuration key or its value
    (`a_config_count_set_is_kept_when_well_formed_and_refused_by_name_when_not`). Remedy: set
    `GIT_CONFIG_COUNT` with exactly the pairs below it, or unset them all.
  - Inherited `GIT_CONFIG_PARAMETERS` was already removed before the hooks' Git in 0.11.2; the named
    hook environment retains that boundary. Remedy: give such settings by `GIT_CONFIG_COUNT` with
    its pairs, or in the user's or the system's configuration file.
  - The hooks' Git no longer inherits trace variables such as `GIT_TRACE` and `GIT_TRACE2_EVENT`.
    To diagnose an individual Git command, run it separately with tracing enabled. To trace the
    hook's Git calls themselves, an operator can temporarily configure `trace2.eventTarget` in their
    own Git configuration. Other Git processes reading that configuration can also write there.
  - Every other inherited variable no longer reaches the hooks' Git: the locale (Git's own words are
    the English ones; no answer of a hook shows them), Git's test switches such as
    `GIT_TEST_ASSUME_DIFFERENT_OWNER`, transports' variables (the hooks' Git uses no transport), and
    every `GIT_*` name not kept. Remedy: configuration goes into the user's or the system's
    configuration file or `GIT_CONFIG_COUNT`; a Git that needs another variable to start is not
    supported for the hooks.
  - A hooks' state directory `deep-diff-forge/` that the hook did not just make and that its group
    or others can write, or that another account owns, or a symbolic link at that name, is refused
    by every hook command that makes a scratch directory, with words that name it; before, it was
    not checked and a link there was followed. Remedy: if this is a real directory you own and
    trust, remove group and other write access with `chmod go-w` on that directory. For a link, a
    different owner, or contents you cannot trust, use a fresh private absolute `XDG_STATE_HOME`
    outside the judged worktrees and Git directories, or have the owner replace the entry with a
    private directory owned by the hook user.
  - A scratch directory replaced at its name while a hook makes it ready, and a scratch
    `.gitignore` that cannot be made, are refused with words (before: the replaced directory was
    used; the failed `.gitignore` was silent). Remedy: retry; make the scratch directory writable.

### Security (lane GATE-MOUNTS: the review council judges each container's own mounts)

- **No file or directory of the host that a gate's record does not name reaches a gate container
  through an operator's Podman configuration; 0.11.3 repairs KI-307** (lane GATE-MOUNTS, register
  KI-307, KI-380, KI-381, KI-382). Every council container, the rootless probe and each gate
  container (the vendoring and exemption-oracle jobs included), is now created and initialised, and
  before anything of its image runs the controller reads its own mount table, cgroup and network
  namespace (through `podman unshare head` and `podman unshare readlink`, both found in absolute
  `PATH` entries) and its OCI configuration, and judges them: the probe before any job slot, each
  gate container after its slot exists and before its command starts; the judged container is then
  started by the id it was judged under. Podman's own files (`/etc/passwd`, `/etc/group`,
  `/etc/hostname`, `/run/.containerenv`, and `/etc/resolv.conf` in the vendoring container) are
  accepted only as this container's own file under the graph root or the run root `podman info`
  reports, by device and source root, with the id `podman create` printed; `/sys/fs/cgroup` only as
  this container's own cgroup, whose path must name it (`libpod-<id>`); the controller's volumes
  only at exactly the device and source root of the host path it passed; the network namespace
  must read `net:[<inode>]` and differ from the controller's. On Podman 6.2.1, 0.11.2 already
  refused the extra-point and host-instance controls. The measured gap concerned host sources at
  six accepted file points, another container's hostname and passwd at two points, and a gate whose
  configuration changed after the probe. The build refused these cases. The host-/run refusal now
  names /run. (Measured on Podman 6.2.1 with the 0.11.2 binary, the lane's matrix; held by
  `hostile_mount_probes` in the real-Podman suite and the unit member
  `podmans_own_files_are_bound_to_this_container`.) The containers are also created with
  `--no-hosts` (KI-382: an operator's `base_hosts_file` was copied into Podman's `/etc/hosts`, and
  Podman wrote the host's address there as `host.containers.internal`), with Podman's global flag
  `--default-mounts-file=/dev/null` last on every call (KI-381: a `mounts.conf` entry for
  `/run/secrets` copied host files into the gate, past every mount rule; measured on Podman 6.2.1
  with `--default-mounts-file`; the system's and the user's `mounts.conf` by reading), and the
  vendoring container with `--network=private` (KI-380: an operator's `netns = "host"` put it in
  the controller's network namespace with the host's sysfs, debugfs and tracefs mounted; measured
  on Podman 6.2.1). A container whose `config.json` declares a hook is refused before it starts;
  hooks of the create stages (`prestart`, `createRuntime`, `createContainer`) have already run at
  `podman init` by then.
- **Refuses or reports less than 0.11.2:**
  - All ten pre-slot refusals in the 6.2.1 comparison matrix remain refused. A runtime setting that
    the council now overrides can stop causing a setup failure. With a missing `base_hosts_file`,
    the 0.11.2 probe failed; the new antipatterns gate passed using the image's hosts configuration.
  - A configuration's mount at one of Podman's own file points that is not this container's own file
    (a host file or directory, another container's file) is refused before any slot, by the point
    (`/etc/hostname (tmpfs, not this container's own file in Podman's storage)`). Remedy: remove the
    `volumes`/`mounts` entry from `containers.conf` (`CONTAINERS_CONF*`, the user's, the system's).
  - Podman supplies no default mount at /run/secrets or /etc/hosts; a mount at either point is
    refused. Remedy: remove the entry. The council no longer imports Podman's generated hosts
    entries. For offline gates, provide required static names in the admitted image or configure
    the command to use the intended address. Verify resolution inside that image. Localhost resolved
    in the measured gate image.
  - `DDF_COUNCIL_PODMAN` holding `--default-mounts-file` is refused by name before any slot
    ("DDF_COUNCIL_PODMAN holds --default-mounts-file…: remove it"). Remedy: remove the flag; the
    council passes its own empty one, so no `mounts.conf` is read for a gate.
  - A job's container that its sandbox judge rejects after the job's slot exists is refused with:
    "The probe passed. This job's container failed its own sandbox check before its command started.
    Its slot is spent. Inspect the reason in jobs/<job>/sandbox-refusal.txt, correct the setup and
    prepare a new run." The offending point or cause follows on the next line; the job has no
    receipt, and the run cannot pass. The two-line diagnostic prefixes rejection by the job's
    sandbox judge. A failed create, init or read of the job's container is refused in its own words,
    written to the same `jobs/<job>/sandbox-refusal.txt`; its slot is spent too. When the container's removal is not proved, the refusal also says "gate
    container was not provably removed: <its name>" and keeps the first cause.
  - A container whose OCI configuration declares a hook (`hooks_dir` of `containers.conf`, the OCI
    hooks directories) is refused, naming the hook kinds. Remedy: no hooks for the user that runs
    the council.
  - A container in the controller's own network namespace, or whose namespace does not read
    `net:[<inode>]`, is refused by name. Remedy: none needed for `netns = "host"`, which the
    council's flags override; the refusal is a second line.
  - A container whose cgroup path does not name it (`libpod-<id>`) is refused; an operator's
    `cgroups = "disabled"` leaves a container in its caller's cgroup (measured on Podman 6.2.1) and
    is refused so. Remedy: remove `cgroups = "disabled"`; the council's memory, CPU and process
    bounds need the container's own cgroup.
  - A `PATH` without `head` or `readlink` in an absolute entry refuses every gate, naming the
    program. Remedy: an absolute `PATH` entry holding both.
  - A host `/run` volume: `podman init` fails, and the refusal now names `/run` from the container's
    OCI configuration (before: "the rootless probe container exited with status 127").
  - A Podman whose storage `podman info` cannot report (graph root, run root, driver), or whose
    roots do not exist on the controller, refuses every gate by name. Remedy: a local rootless
    Podman whose storage the controller's account can see.
  - Unchanged refusals of correct setups, now stated: the vfs storage driver (Podman's root is then
    a bind of a host directory) and a run root that is not a tmpfs (Podman's own files there are
    not on a tmpfs) refuse every gate, as in 0.11.2 (measured on Podman 6.2.1). Remedy: the overlay
    driver and a run root on a tmpfs, Podman's rootless defaults.
- **Reports differently:** each gate's `environment.json` gains `container` (its id, its judged
  mounts, the `graph_root`, `run_root` and `storage_driver` the binding used, its measured
  `network_namespace` beside the `controller_network_namespace`, the `hooks` read (a list), and for
  the vendoring job a `resolv_conf` note: Podman's own, generated from the host's resolver
  configuration), `hosts_file` ("the image's own") and `default_mounts_file` ("empty"); `network`
  is "private" for the vendoring job (was "default"); in this local configuration
  `rootless.probe_mounts` lists 38 mounts on Podman 6.2.1 (was 40: no `/etc/hosts`, no
  `/run/secrets`) and 35 on Podman 5.7.0 on CI's Ubuntu (no `/proc/asound`,
  `/sys/devices/virtual/powercap`, `/sys/fs/selinux` there). Neither count is an admission
  threshold: each entry is checked against the rules for that container's role; a refused probe
  prevents all jobs of that invocation, and an extra disallowed point specific to one job refuses
  that job at its own check. Read the job's `container.mounts` for accepted destination/type entries
  and `rootless.probe_mounts` for the earlier probe. Accept previous records without `container`,
  `hosts_file` or `default_mounts_file`. For vendoring, accept historical `default` and current
  `private`; offline jobs retain `none`. A refused pre-start slot may have only a refusal marker
  and no JSON record. The council's containers are no longer created with `--rm`: the controller
  explicitly removes the named container. After an interrupted controller, inspect the run's named
  container before removing that container. A controller killed before cleanup cannot perform that
  proof; a started gate can remain until its conmon deadline, set to the requested job timeout plus
  60 seconds, and an initialized container can remain for operator cleanup.
- **Stated, not judged:** what Podman writes into its own files; mount propagation after the
  check (a configuration's `devices` entry makes Podman's own device-node mounts slaves of the
  host's: measured on Podman 6.2.1); rootful Podman (refused), transient stores and additional image
  stores (not measured).

### Changed (lane CLI: messages and first-run steps that said something untrue)

These seven CLI changes preserve their integration base's decisions and exit statuses.

- **Reports differently than 0.11.2: a judge stopped by its output limit, never started, or ended
  by a signal says so** (register KI-391). A judge whose standard output passed the 4 MiB one run
  of the judge may write (4,194,304 bytes; exactly that much is read) was said to have been stopped
  by time, "the judge was stopped before it gave a verdict (this run had 30.0 seconds, the most one
  run of the judge has)", after about a second; it now says "the judge was stopped before it gave a
  verdict (it wrote more than the 4194304 bytes one run of the judge may write on its standard
  output)". A judge that could not be started (an interpreter that is not there) had the same words
  about time; it now says "the judge could not be started (…)" with the system's words. A judge
  ended by a signal (an out-of-memory kill, a crash) had them too; it now says "the judge was ended
  by signal 9 before it gave a verdict" with the signal's number. A run whose waiting or reading
  failed says "the judge run could not be completed (…)". A judge stopped by its time keeps its
  words, and so does a judge that exited in time while a process outside its process group held
  its output to the end of its time: the bounded run gives the two one answer. The unit is
  UNJUDGED in every case, as before, at a stop, in `agent check` and in `agent doctor --gate`'s
  `chain`, and the ledger's class stays `time.judge_stopped`; a later stop that names such a
  commit by its class still says "the judge was stopped before it gave a verdict", the class's
  meaning, which changes with the classes (register KI-397).
- **Reports differently than 0.11.2: `agent doctor --gate`'s `policy` where Git could not read
  it** (register KI-377). Where the hooks' Git cannot run (a `GIT_CONFIG_COUNT` with no key, which
  the hooks refuse), the link said `HEAD has no policy file "warden.toml"` although HEAD holds it;
  it says `not checked: it needs the repository`, as the other links that need the repository do.
  Where Git cannot read the commit's tree, it says `the policy file "warden.toml" at HEAD could not
  be read from Git: …` with Git's command and status, and where it cannot read HEAD's commit,
  ``… could not be read from Git: `HEAD` does not name a commit``; a repository with no commit yet
  still says `HEAD has no policy file "warden.toml"`. The link is not ready in every case and the
  exit status is 7, as before.
- **Reports differently than 0.11.2: `agent doctor --gate`'s `error:` line and a session's start
  say no more than the readiness checks show** (register KI-362, found in a real client session
  of 0.11.2; the words of each state are Astra's, ruling 1 of lane CLI). Under the starter policy
  of `forge-warden init` (one link not ready, `claims_verified`) the doctor ended "error: the chain
  is not ready: a stop here would not be judged, or the policy would not hold", while the start of
  a session said "Stops will be judged. One link is weak: claims_verified: …"; the next stop can be
  UNJUDGED all the same (measured by Astra: a file name with a byte that is not UTF-8, which the
  judge refused). Where the only links not ready are the weak ones (`policy_protects_itself`,
  `claims_verified`) the doctor now says "error: the chain is not ready: the judge answered the
  readiness probe. Weak checks: claims_verified." and the start "The judge answered the readiness
  probe. Weak checks: claims_verified: …"; where only `advice_hook_registered` is not ready, both
  "PostToolUse advice is not registered. The stop readiness checks passed."; otherwise the doctor
  "Readiness checks failed: {names}. See each check's detail." and the start "Readiness checks
  failed: {each with its detail}", where the start said "The chain is not ready, so stops may be
  UNJUDGED: …". Where every check is ready the start said "… checks it: stops will be judged." and
  says "… checks it: the judge answered the readiness probe.". Doctor still exits 7 when a readiness check fails and 0 when all pass.
- **Reports differently than 0.11.2: `agent setup` says beside the MCP registration that it reads
  no repository** (register KI-362). With no `--allow-repo` the printed `claude mcp add …` line and
  the `~/.codex/config.toml` block register a server whose `review_change` reads no repository,
  and only standard error said so. The printed form now has the comment line "# With no
  --allow-repo, review_change reads no repository (review_outline and review_hunks still work on a
  patch): print this again with --allow-repo PATH to name one." before it; standard error and the
  `--json` document are unchanged.
- **Reports differently than 0.11.2: what the hooks measure from is named as a commit** (register
  KI-362). The advice after a tool call and the stop's messages named their range "changes since
  this session began (commit 0123456; this includes commits pulled or made by others in that
  time)", and a session's start said the advice tells "what is new in that working tree since this
  session began": a file that was untracked before the session began was called new since then.
  The stop's messages say "changes measured from commit 0123456, where this session began (these
  may include earlier uncommitted changes and commits pulled or made by others since)", the advice
  "changes still present in the working tree relative to commit 0123456, where this session
  began", and the start "since the commit this session began from" (the words are Astra's, ruling 1
  of lane CLI: an edit undone since the start is in no range, and a change only staged is in no
  advice). What is measured is unchanged.
- **Reports differently than the 0.11.3 integration base: the council's size refusal at exactly
  its limit** (register KI-385; the check and its message came after 0.11.2, with lane
  GATE-MOUNTS). Compared with the 0.11.3 integration base after GATE-MOUNTS, a mount-table answer
  of exactly 65,536 bytes or more still refuses. The message now says it reached the controller's
  read limit. It said the answer "is larger than the controller reads (65536 bytes)"; it says the
  answer "reached the controller's read limit (65536 bytes)".
- **Documents** (register KI-376). The first-run block of the agent hooks reference writes the
  hooks block with one command (`agent setup --client claude --hooks --json`, then `jq '{hooks}'`,
  made in a directory of its own so that a failed step writes no settings file), where step 3 had a
  person cut a JSON block out of mixed output, and has a step for the client's own permissions,
  which first registers the MCP server (`agent setup --client claude --allow-repo "$PWD"`). In a
  headless Claude Code 2.1.333 session with the server configured, the server-wide rule
  `mcp__deep-diff-forge` allowed `review_change` from local settings or `--allowedTools`. Without a
  matching permission the call was refused. The client ignored the project-level allow entry
  because the scratch workspace was untrusted. Its introduction said `agent doctor --gate` names,
  without a judge, "the policy file `HEAD` does not have"; it reports the policy at HEAD under
  `policy` whether or not a judge is found.

### Changed (lane CLI-2: six more places that said something untrue or unhelpful)

These are words only: no exit status, decision, ledger record, or accepted or refused input
changes (register KI-362, its six items of 2026-12-06).

- **Reports differently than 0.11.2: the MCP server's instructions say what `review_change`
  needs.** They named only the patch tools ("To review cheaply, call review_outline first …"),
  also where the server was started with `--allow-repo` and `review_change` could read the
  repository. After their first sentence they now say, started with `--allow-repo`: "For a change
  in a Git repository at or under a root this server allows (--allow-repo), call review_change
  first (selection staged, working_tree or range; view outline, then hunks): it reads the change
  from Git, no patch to paste."; started without: "This server was started without --allow-repo:
  review_change reads no repository, so review a patch with the tools that follow." The patch
  tools' sentence begins "To review a patch cheaply", and where it said that the outline and the
  hunks "both fit max_bytes and page with a cursor" it says "both page with a cursor. If the
  smallest returnable item exceeds max_bytes, the page can exceed the budget and is marked
  over_budget." `initialize` and `server/discover` give the same text. 851 bytes before; 1180 with
  `--allow-repo`, 1077 without.
- **Reports differently than 0.11.2: a lone unrecognized word naming a directory entry gets the
  comparison usage.** `deep-diff-forge old.rs`, where `old.rs` exists, said "unknown command:
  old.rs". Such a word (a file, a directory, a dangling symbolic link) with nothing after it now
  says "error: a direct comparison needs two paths"; when the next argument begins with a dash
  (`old.rs --rank new.rs`, `old.rs -second`, `old.rs -- new.rs`) it says "error: put OLD and NEW before the output
  options. If NEW begins with a dash, use -- OLD NEW."; each is followed by "note: old.rs names an
  existing path, not a command" and the comparison's usage line. Exit 2, as before; recognized
  command names still run as commands, and a word that names nothing is still an unknown command.
- **Reports differently than 0.11.2: `agent doctor --gate`'s `hook_timeout` says a Stop hook was
  found where one was, and both settings checks say what they looked for.** With the block `agent
  setup --client claude --hooks` prints registered and no judge found, `hook_timeout` said "not
  checked: no stop hook is registered" beside `hooks_registered`'s "a Stop hook cannot be checked:
  no judge was found to check it against"; with a hook that names another judge than the one
  checked, it said the same beside "a Stop hook does not name, by its own absolute path, the judge
  checked here (--judge)". In both it now says "not checked: hooks_registered did not take the Stop
  hook it found as this chain's (its detail says why)"; where the repository could not be read it
  says "not checked: it needs the repository", as `hooks_registered` does. Where no Stop hook of
  type `command` is found in the settings the checks can read (none at all, a `prompt`-type hook,
  a settings file that cannot be parsed), `hooks_registered` says "No command-type Stop hook was
  found in the readable settings checked for this project" where it said "no Claude Code settings
  file registers a stop hook", and `hook_timeout` "not checked: no command-type Stop hook was found
  in the settings this check could read" where it said "not checked: no stop hook is registered".
  `start_hook_registered` and `advice_hook_registered` likewise say "No command-type SessionStart
  (PostToolUse) hook of this program was found in the readable settings checked for this project"
  where they said "no Claude Code settings file registers a … hook of this program" (also for a
  settings file of mode 000, which they cannot read). The places these details name are now
  "settings locations checked: the project's .claude/settings.local.json and .claude/settings.json
  and the user's ~/.claude/settings.json. This check excludes administrator-managed settings and
  plugin hooks", where they said those files "were read". The links are not ready in each case
  and the exit status stays 7. A session's start, which cuts each link's detail at 400
  characters, ends each such link at "found in the readable settings checked for this project"
  and says once after its list "Settings locations checked: the project's
  .claude/settings.local.json and .claude/settings.json and the user's ~/.claude/settings.json.
  This check excludes administrator-managed settings and plugin hooks." with the whole command
  that prints the hook block: with the longer words the cut fell inside that command.
- **Reports differently than 0.11.2: `agent check --judge X` and `agent setup --hooks --judge X`,
  where X is not a regular file, say so in the same words.** For a unit that reached judge
  selection, `agent check` previously said "forge-warden was not found (install it, or name it with
  --judge PATH)" even when the caller named the path. It now says "--judge X: could not resolve this
  path to a regular file". `agent setup
  --hooks` refused the same value with "--judge X: no such file", also where X is a directory or a
  dangling link; it now refuses it with the same words as the check, exit 2 as before. The check goes on as before. A unit that reaches judge selection is
  UNJUDGED if the named path cannot be resolved to a regular file. Its reason names that path. A
  unit refused earlier keeps its own reason. No ledger record is written, and the exit status is 0,
  and 7 with `--require-pass` (a refusal before the check was considered and not made: it would
  change an exit status). A word without a `/` is a path from
  the current directory, as before, and is not looked up on `PATH`. A stop whose hook names a judge
  that is no file keeps its words.
- **Reports differently than 0.11.2: a check that stops with no base explains why.** Where `agent
  check` stops before it judges (no judge configured, a session with no state or no base, a base or
  a range that is refused), its text form said "base: none (none)", also with `--session` and
  `--base`; it now says "base: not reported: the check stopped before it judged (the UNJUDGED line
  above says why)". The `--json` form keeps `base: null`. A judge named with `--judge` that cannot
  be used is not such a stop: the check can still have a resolved base and unjudged units.
- **Reports differently than 0.11.2: an eval that cannot read or validate its corpus names the
  selected path.** Outside a clone it said only "error: eval: MANIFEST.json: No such file or
  directory (os error 2)". Without `--corpus`, the error is now followed by "note: the default
  corpus is fixtures/eval under the current directory: run eval from a clone's root or give
  --corpus DIR" where the manifest could not be read, and by "note: the corpus read is
  fixtures/eval under the current directory" where the manifest was read (a corpus that is not
  valid, or a case file missing); with `--corpus`, by "note:
  corpus path supplied with --corpus: DIR". The error line and the exit status stay; a scored
  failure (exit 7) prints no note.
- **Reports differently than 0.11.2: `deploy status` says where its gates run.** It said "(not run
  by this command; run them with: just ci)" to a user of the binary, who has no justfile; it now
  says "(not run by this command; they run from a clone of the repository: scripts/ci_local.sh, or
  just ci)". The `--json` form, which has no such words, is unchanged.

### Security (lane PIDX C2, the hooks' held directories)

- The hooks now use deep_diff_forge_core::scratch. The module is hidden from generated documentation and unsupported for downstream use. Building core alone with its default features omits the module. The CLI, patch and daemon crates explicitly enable workspace-internal. Only the CLI uses the module in this change. Before a filesystem operation relative to a held directory, each caller-supplied child name must be one component. An empty name, a single or double dot, a slash or a NUL byte prevents the operation. Rename and link check both names. C2 adds no crate or version. Core now enables dir on the pinned nix 0.32.0 dependency even when built alone with default features. This also enables fs. C2 enables no other nix features. Cargo feature unification can therefore compile and expose it to a downstream that also depends directly on core. It remains unsupported workspace plumbing.
- **The stale `.gitignore.<hex>.partial` names in the hooks' state and scratch directories are now looked for in the directory held open, not at its name** (register KI-416). Previously the sweep listed the directory by pathname and removed matching partial files through the held directory. If another process of the same user replaced the directory at that path, the replacement listing could select a matching partial in the held directory. Removing that partial could cause another hook's pending publication to fail. Removal stayed in the held directory and was limited to .gitignore.<16 lowercase hex digits>.partial names. The sweep skips unreadable entries and stops after 4,096 names or 4,096 entry errors, whichever comes first. If listing cannot begin, the hook skips the sweep and keeps its result.
- **The hooks now check for extra data after reading a key or session state file.** As before, the hooks check the opened file's type and length before reading. They refuse a non-regular file at that check. The key must be 32 bytes and the state must fit its size limit. The hooks take at most the length reported by that check, then try to read one more byte. If they get one, they discard the result and report “cannot be read (it grew while it was read)”. Previously the key reader took the first 32 bytes and the state reader could continue up to its size limit. The other hook refusal templates are unchanged.

### Dependencies (lane DEPS-4: serde 1.0.229 was yanked)

- **`serde`, `serde_core` and `serde_derive` 1.0.229 to 1.0.230**: the three 1.0.229 releases
  were yanked on crates.io on 2026-12-08 at 22:55 UTC (the registry's record of each version), and
  `cargo audit --deny warnings` and `cargo deny --locked check` refuse a yanked crate. On
  `9dc1d28f`, both cargo-audit checks and both cargo-deny checks failed when run separately. The
  review crate's exact pin moves to `=1.0.230`; both lock files move by the three crates' version
  and checksum lines only. The regenerated SBOM updates the three package entries, the
  relationship references to their SPDX IDs, the creation timestamp and the document namespace.
  After it, both audits and both cargo-deny runs pass, and `cargo +1.88.0 check --workspace
  --all-targets --locked` passes. Compared with the build of `9dc1d28f`, this build produced
  identical standard output, standard error and exit status for all 7,715 corpus patches supplied
  via `--stdin-patch` in each of four forms (`--json`, `--rank --json`, `--diagnostics --json`,
  `--diagnostics`), giving 0 differences in 30,860 paired comparisons (lane DEPS-4)

## [0.11.2] - 2026-12-08

**A security release.** It repairs faults of the published 0.11.1 that let a read of a repository,
a hook or a gate reach or report what lies outside what it was given: a repository whose Git
directory links outside the allowed roots, a submodule whose Git directory does, a link on the way
to a compared path, an untracked link to a FIFO, an untracked repository outside the roots, a root
replaced while a server runs, filters a repository defines run by the hooks, the hooks' scratch
repository inside the Git directory, a judge that inherited the variables that redirect Git, a gate
that passed files it did not read, the review council's sandbox, and a quoted name that could close
its own quotes: [DDF-2026-013](docs/advisories/DDF-2026-013.md). Thirty-two packages landed, each
read by two or three reviewers.

Know before installing: many refusals are the security fix itself, each with its remedy in the
notes' Changed behaviour; `--fail-on` with a class or a security or integrity label refuses a file it
did not read until `--accept-unread` names its kind (a list of shape labels alone does not
trigger the unread-file refusal; a deletion does not count as unread; a matching selected label can
still cause exit 7 in either case); the hooks' scratch repository is in the user's state directory, and a state directory
inside the judged tree stops the hooks; a server refuses a root replaced since it started (restart
it); 0.11.1's view cursors are refused; the scorer fingerprint moves; the council's gates run on
Linux only. The hook state is still v13 and the ledger's form is unchanged. Known issues and stated
limits are under [Known issues and stated limits](docs/release-notes/0.11.2.md#known-issues-and-stated-limits).

The release binary is built on the owner's machine for Linux x86_64. The owner signs
`RELEASE-MANIFEST.json` and `SHA256SUMS`. The owner's release run signs and pushes tag `v0.11.2` to
GitLab, Gitea and Forgejo. Subsequent steps attach the release files on GitLab, mirror the tag and
release page on GitHub, and publish the crates from the tagged commit on crates.io.

### Security

- **The look at a repository's Git directory takes up to 1,000,000 entries**
- **A working-tree `review_change` reads the index as a stream**
- **Every index entry Git reads as a submodule is looked at before a working-tree read**
- **`review.change` (daemon, `rpc`, `mcp`): the initial `repo` refusal conceals the resolution cause, the repository-directory refusals omit the path Git resolved, and no answer repeats Git's words.**
- **MCP's unsupported-version error repeats the client's value within a bound**
- **An untracked link to a directory is refused before `git diff --no-index` is run on it, with words**
- **Stated: a working-tree read can have Git refresh the index's timestamp cache.**
- **`review_change` refuses a repository whose Git directory holds a symbolic link, a FIFO or a device**
- **`review_change` looks at each submodule's Git directory before a working-tree read**
- **`review_change` finds a repository once, no higher than its root**
- **A working-tree read answers a gitlink whose entry is a regular file, or lies under one**
- **A working-tree read answers a gitlink whose entry is a symbolic link**
- **A submodule's `.git` file and `commondir` have their prefix and line ends read as Git reads them**
- **A read whose compared paths pass through a symbolic link that leads outside the roots is refused**
- **An untracked link is never read through**
- **A read with untracked files looks at the untracked directories' `.git` before Git does**
- **An untracked path in an error's words is shown safe and bounded**
- **Stated: a FIFO at an in-repository `.gitattributes` or `.gitignore` holds a read**
- **Changed behaviour, refused where 0.11.1 answered**
- **Changed behaviour, refused where 0.11.1 returned a result or timed out**
- **Git no longer reads its implicit system attributes file**
- **Changed behaviour.**
- **A root removed, renamed or replaced while a server runs is no root**
- **Library.**
- **Changed behaviour.**
- **Changed behaviour: refuses where 0.11.1 passed.**
- **Reports differently: escaped paths and lines retain their characters.**
- **Reports differently: the canonical rank string.**
- **A session's retained size is the parsed patch payload it holds, every field of the model counted**
- **A data request line is parsed only when a linear scan's estimate of its parse is within the line's limit**
- **The control requests skip the data admission queue.**
- **Connections beyond every slot no longer hold the accept loop.**
- **A new `--socket` parent is secured through a handle.**
- **With `--log-format json` a panic is one JSON log line**
- **Security (lane DS: the daemon's memory bounds)**: 3 more items, in the notes
- **A filter the repository's own configuration defines no longer runs when `GIT_CONFIG` is inherited**
- **An inherited `GIT_REFERENCE_BACKEND` or `GIT_QUARANTINE_PATH` no longer changes an answer**
- **Reports differently (lane ENV-2)**: an operator's own setting of one of the three variables no longer applies to the product's reads
- **Configuration hooks (KI-429, DDF-2026-013 §20).** DDF refuses static configuration-hook definitions in repository reads, sets both switches for 28 audited events and discards answers when the post-command listing detects a definition. A change wholly between listings can escape detection. DDF removes inherited `GIT_CONFIG_PARAMETERS` before starting Git.
- **Changed behaviour.** An effective `hook.<name>.command` or `hook.<name>.event` alone suffices. One-shot Git selections exit 3, RPC and daemon requests return -32602 and MCP returns a tool error. Remove the definition or scope it away from DDF’s Git configuration. Direct file comparisons on audited Git take no repository listing.
- **Changed behaviour (KI-451).** In an earlier 0.11.2 candidate, a timed-out second reading of a binary file could skip the required configuration listing and still return a review. When a Git command that can run a hook times out during patch acquisition, DDF gives its required post-command configuration listing up to one second from the listing's own start. A clear listing that finishes at or after the ordinary deadline consumes the one extension shared by all helper reads in that top-level acquisition look. The look then starts no further Git command that can run a hook. A clear listing preserves the acquisition's existing timeout handling. For a binary second reading, the acquired file stays `binary_changed` with its attribute label if established, otherwise `unread`; a surface's outer deadline may still refuse the request before returning that review, as the daemon socket does with error 8 after its 30 s client deadline. A hook definition, a malformed listing or failure to complete the listing refuses the read.
- **Changed behaviour (KI-451), after a completed command.** When an event-capable Git command completes but its required post-command configuration listing fails to launch, times out, exceeds its 1 MiB cap or otherwise does not complete, DDF refuses the read. The command ran and may have run a hook; without a completed clear listing DDF has no evidence on which to return an answer. A malformed completed listing keeps its existing refusal.
- **Git admission.** Git 2.54.x, unsupported vendor builds, malformed, development and pre-release versions and, by default, minors newer than 2.56 are refused. One-shot selections and direct comparisons exit 3, RPC and daemon requests return error 3 and MCP returns a tool error. Put an admitted Git first on PATH. See SECURITY.md before opting into an unaudited newer minor.

### The agent hooks and `agent check`

- **Changed behaviour (lane CFGHOOK)**: A refused Git version or a configuration-hook definition found at the initial check puts the hook on HOLD before it runs a judge or records session or ledger state. Checking for a definition requires repository discovery and a configuration read. A hold first encountered during later work replaces the answer and leaves earlier work and records in place. Session start and post-tool report HOLD. For each Stop hook invocation that reaches DDF while the cause stands, DDF returns a blocking decision and records no pass. DDF does not control whether a client invokes another stop, caps retries or overrides repeated blocks. In the measured headless Claude Code 2.1.346 client, the client ended the turn after nine consecutive blocks; DDF recorded no pass and the configuration hook did not run. `agent check` exits 3 without a judgement document. The hooks have no override. Correct the configuration or select an admitted Git for the hook process and retry.
- **Changed behaviour, refused where 0.11.1 answered (lane CFGHOOK)**: `agent verify-branch`, `agent doctor --gate` and `agent policy-accept` make one initial listing of the effective Git configuration after finding the repository and before reading the range, the ledger, the policy or a commit; a hook definition, a refused Git or a listing that cannot be read exits 3 with no document
- **Changed (lane CFGHOOK)**: the direct comparison of two files takes `--allow-unaudited-git-minor MAJOR.MINOR` placed first, before `--` or the two paths; it admits exactly that newer minor and disables no other control
- **A hook whose session lock file was found removed or replaced writes nothing over another hook's state**
- **A `flock` refusal is no longer taken as a file system without locks whatever its errno.**
- **Changed from 0.11.1: a hook that cannot save its state now gives FAIL STANDS or no advice where 0.11.1 wrote.**
- **A hold let through at a stop that cannot save is said as a hold.**
- **A process that removes the session's lock file at every attempt no longer costs a stop its whole wait in CPU**
- **`agent doctor`'s link `policy_accepted` looks at the project lock.**
- **A hook no longer runs a filter the repository's configuration defines.**
- **`agent check --require-pass` refuses a pass the check cannot tie to a stop of the session**
- **`agent check` says how a cause a stop holds once blocks**
- **Changed from 0.11.1: a hook names a failing Git command with its exit status and a fixed sentence, and repeats none of Git's words.**
- **A hook's look at a working tree runs none of the repository's filters**
- **A hook's look at the submodules runs none of a submodule's filters**
- **A start that could not be recorded says what holds**
- **A quoted path cannot close its quotes**
- **`agent doctor --gate` and the session-start hook show every name in a check's detail quoted, and the doctor prints no control character**
- **This program's path stands in a code span only when no character of it can close one.**
- **Changed behaviour.**
- **Not changed here, in the register:**
- **The hooks' scratch repository is made in the user's state directory**
- **Changed behaviour, refused where 0.11.1 answered**
- **The repository's `info/exclude` is read only as a regular file**
- **Changed behaviour, refused where 0.11.1 answered:**
- **Six more inherited Git variables are removed from every Git call the product makes**
- **The judge is started without the Git variables that widen its arguments**
- **Stated (KI-434): a ledger record's `verdict_sha256` does not show that the judge's output was accepted.** In records written before KI-434, `seals.verdict_sha256` can be the digest of any duplicate-free JSON output from the judge; its presence does not establish that Deep-Diff Forge accepted the output as a verdict. Stop and branch-verification decisions use the recorded outcome and the accepted-policy rules, not this digest.

### The review council

- **The review council's gate containers get only the environment their record lists**
- **Rootless is judged, not assumed**
- **Programs are found in absolute `PATH` entries only**
- **Reviewers start with an allow-listed environment**
- **Model text reaches tuicr notes escaped**
- **The council's smaller refusals**
- **The antipatterns gate fails lint waivers above item level**
- **The local gate runs the council's planted-breach suite against real Podman**
- **The council's gates run on Linux only**
- **Changed behaviour (review council)**: 14 more items, in the notes

### Ranking

- **Six more token forms are `secret_like`**
- **The seven token forms 0.10.0 added no longer take the places kept for release 0.8.3's items**
- **Reports differently.**
- **A raw identifier that begins `r#unsafe` and goes on with an ASCII letter, digit or `_` reads as the plain name**
- **Reports less than 0.11.1.**
- **Reports more**
- **Tests**

### The clients: the cockpit, views, the daemon's clients, the SDKs and the learning store

- **A daemon's early answer is read when the client's write breaks as "not connected"**
- **`deep-diff-forge-agent`, `grounding_of`: A note is classified as grounded when its recorded source is the reserved engine ID and its evidence list is nonempty.**
- **The cockpit shows `\` notes**
- **`review` reads a patch that is not UTF-8**
- **`review` with its standard output redirected refuses**
- **One frame grows linearly in files and directories**
- **A signal gives the terminal back.**
- **`review` says which flag had no effect**
- **Smaller corrections in the cockpit**
- **The cockpit builds the engine's notes itself, and every note a caller passes is an agent's**
- **Changed behaviour (library).**
- **A cursor of `review.outline`, `review.hunks` and `review.change` (and `--outline`, `--hunks`, `review_outline`, `review_hunks`, `review_change`) continues a listing only on an engine whose listing gives every position the same unit**
- **Parameters are read as their schema says**
- **`findings.verify` judges an agent's identity as it keeps it**
- **MCP's summaries are bounded in bytes, as written, and no line the server writes is over its line cap**
- **A view page over its budget says so**
- **The Python client raises what it promises**
- **What the paging check refuses is held by tests in both clients**
- **"A parse failure's message is cut before the text of the line it quotes" is cut from both clients' documentation**
- **The evidence says what it holds**
- **What the reference says of the clients is what they do**
- **`learn record` no longer writes the record that makes the store unreadable**
- **A store replaced while `learn record` waits takes no record.**
- **`learn` shows a refused receipt's and a stored line's error safely**
- **Changed behaviour.**

### Documents

- **`chain-contract` names every command that reads stdin and every exception to its exit on a failed write.**
- **`claude-code-contract` no longer promises "future JSON/JSONL modes" or a `--human`.**
- **Documents:**
- **`SECURITY.md` has one table of deployments and adversaries**
- **Sentences of `SECURITY.md` corrected to the code**
- **`review_change`'s refusal of a link in the Git directory says what it refuses**
- **`SECURITY.md`'s daemon sentences say what holds**
- **The council's sandbox is not said to be rootless unchecked**
- **"A repository's own filters never run" is narrowed**
- **Threat table, row 6 and L6a, say what the hooks do with links inside the Git directory**
- **The daemon's reference and operations documents say the same**
- **The reference says that the views of a Git change differ by surface**
- **`agent-hooks.md` says what `agent check` establishes**
- **`agent-hooks.md` states what a filter driver does to a stop's patch**
- **Smaller texts made true**
- **Copies that contradicted the corrected texts**
- **A start whose session state cannot be used says where its stops are judged**

### Tests, the gate and CI

- **The daemon crate's tests wait with a bound**
- **The local gate runs per commit what each commit can break, and the release runs it all**
- **Tests and a gate step that went red beside another build wait for the state they assert about, or say that they did not get it**
- **The no-leak canary**
- **The 64 MiB index-listing member's paths fit macOS's limit**

### Dependencies

- **`nix` 0.31.3 to 0.32.0**
- **CodeQL action 4.39.1 to 4.39.4**
- **`softprops/action-gh-release` 3.0.3 to 3.0.4**
- **`cargo-deny-action` pinned to the commit of its v2.1.1 release**
- **CodeQL action 4.39.4 to 4.39.5**
- **`ra-ap-rustc_lexer` 0.185.0 to 0.186.0**
- **`serde_json` 1.0.154 to 1.0.157 (RUSTSEC-2026-0649, RUSTSEC-2026-0650)**: both advisories need
  serde_json's `raw_value` feature, which 0.11.1 and 0.11.2 do not build; the advisory's payload was
  answered or refused (sent alone to the MCP server, which answers no message without an id, it got
  no answer), never a crash, by the published 0.11.1 at every door run (lane DEPS-3)
- **`serde`, `serde_core` and `serde_derive` 1.0.229 to 1.0.230 (1.0.229 yanked)**: the three
  1.0.229 releases were yanked on crates.io on 2026-12-08 at 22:55 UTC (the registry's record of each
  version), after the release tree was prepared. On that tree, both cargo-audit checks and both
  cargo-deny checks failed when run separately. The review crate's exact pin moves to
  `=1.0.230`; both lock files move by the three crates' version and checksum lines only. Compared
  with the build of `4c044fa1`, this build produced identical standard output, standard error and
  exit status for all 7,715 corpus patches supplied via `--stdin-patch` in each of four forms
  (`--json`, `--rank --json`, `--diagnostics --json`, `--diagnostics`), giving 0 differences in
  30,860 paired comparisons (lane DEPS-4)

Full notes: [docs/release-notes/0.11.2.md](docs/release-notes/0.11.2.md)

## [0.11.1] - 2026-11-30

**The release that closes the hole 0.11.0 stated too narrowly.** In 0.11.0 a commit that a
session left without its stop could delete the rule against secrets and the policy's protection
of its own file and then pass, with the next fresh session's own work, under that edit of the
policy (0.10.0 judged the next session's work the same way): [DDF-2026-012](docs/advisories/DDF-2026-012.md).
A stop now judges every unit under the policy at the session's base and under the project's
accepted policy, the stricter answer standing, and the accepted policy changes only by
`agent policy-accept`, which a person confirms at a terminal. The hooks take a session's lock
wherever they keep its state, their state directory ignores itself inside a working tree, and
messages keep their meaning under long paths. The test suite passed on GitHub's macOS runner for
the first time; the criterion that every `SECURITY.md` sentence is held by a test that a plant
turns red is not met (the notes' Tests and evidence).

Know before installing: the first hook of a session binds the project's policy name and its
accepted policy; commits 0.11.0 passed under a policy that was never the accepted one are judged
again, so a branch that verified can stop verifying; a committed edit of the policy (a new ranker
pin among them) judges nothing until a person accepts it with `agent policy-accept`. The hook
state is still v13 and the ledger's form is unchanged. Known issues are under
[Known issues](docs/release-notes/0.11.1.md#known-issues).

Published as the signed tag `v0.11.1` on GitLab, the place of release, with mirrors on Gitea and
Forgejo and a Linux x86_64 binary built on the owner's machine, with its `RELEASE-MANIFEST.json`
signed beside `SHA256SUMS`; GitHub mirrors the release page and crates.io carries the crates from
the tag, as for 0.11.0.

### Security

- **The stop judges under the project's accepted policy too ([DDF-2026-012](docs/advisories/DDF-2026-012.md))**
- **`agent policy-accept`: the one way the accepted policy changes**
- **`agent doctor --gate`'s link `policy_protects_itself` needs a rule**
- **The session's lock wherever its state is kept**
- **The hooks' state directory ignores itself inside a working tree**
- **Three fuzz targets for readers that had none**
- **`SECURITY.md` follows the code in two places**

### Changed

- **Messages keep their meaning under long paths**

### Tests and the gate

- **The gate's test step runs every test binary, and the load-sensitive tests alone**
- **The local gate's receipt**
- **Linear-time tests bound how the cost grows, not seconds**
- **Scan-cost tests bound the growth over sizes 16 times apart**
- **The suite no longer assumes Linux or a short temp directory**
- **The parser's refusal of a symlink Git cannot write, held at its bound**
- **Security sentences with a test that turns red: the learning store, a council mount, the daemon's request limits (lane T2)**
- **Security sentences with a test that turns red: the learning store's owners and budgets, the patch reader's budget (lane T3c)**
- **Security sentences with a test that turns red: the agent hooks (lane T3a)**
- **Security sentences with a test that turns red: the agent hooks that cited none (lane T3d)**
- **Security sentences with a test that turns red: the daemon (lane T3b)**
- **Security sentences with a test that turns red: the supply chain (lane T3e)**
- **The many-trees hook test no longer walks 256 trees at its first start**
- **Hook and contract tests do not find the host's installed judge**

### CI

- **The macOS job runs the gate's test step; the diff-mutation timeout comes from its baseline**
- **The required review-controller mutation check is scoped to the review crate**

Full notes: [docs/release-notes/0.11.1.md](docs/release-notes/0.11.1.md)

## [0.11.0] - 2026-11-25

**The agent-loop release.** 0.11.0 is built for an agent that works under Deep-Diff-Forge's
hooks. While it works it is told what its change carries, as items of a new document,
`deep-diff-forge.diagnostics.v0`: one diagnostic for each place a label stands, with the
repairs that answer it, printed by `--diagnostics`, served in pages by the daemon's engine
protocol 3 and by MCP, and read and checked by both SDKs. When it stops, forge-warden's verdict
decides, and the stop judges more than before: the commits an ended session left and the
commits merged between sessions (the project's frontier, kept in a ledger of stops under the
repository's Git directory), the working tree even when the session's state cannot be used, and
each commit with one parent in the judge's bound mode, so that such a commit can pass under a
policy that requires verified claims. Every exit 7 has one meaning and names its reason class;
`agent check` judges on demand what a stop judges, and `agent verify-branch` reads the ledger.
It fixes one miss of released versions with an advisory: `eval` and `agent doctor --gate`
exited 0 when the reader of their output had gone (DDF-2026-011). It closes the miss
DDF-2026-006 declared: a source file that a stray byte makes binary by content is read.

Know four things before installing. The hooks' state is schema v13: the published 0.9.0 and
0.10.0 refuse a session this build has written (UNJUDGED, its files kept), so do not run both
on one session. The Rust readers of four integrity labels and of `check_suppressed` and
`build_hook` read more, and a listed exception to the floor removes two readings (`#[allow(` in
a Rust comment or string, and `r#unsafe`), so a forge-warden policy that forbids these labels
holds more changes and a few others no longer. Under a policy that requires verified claims
only a commit with one parent can pass, and `agent doctor --gate` exits 7 there. The Rust
library API changes where a type gains a variant or a public field. And one limit the review of
this release left stated, under [Known issues](docs/release-notes/0.11.0.md#known-issues): a
commit that a session leaves without a stop can pass the next session's stop under its own edit
of the policy, so the judge on the pull request stays the boundary. Each change on purpose is
under [Changed on purpose from 0.10.0](docs/release-notes/0.11.0.md#changed-on-purpose-from-0100); install it in the order
under [Cutover with forge-warden](docs/release-notes/0.11.0.md#cutover-with-forge-warden), and keep the published 0.10.0
binary as a ranker until every policy admits 0.11.0.

Published as the signed tag `v0.11.0` on GitLab, the place of release, with mirrors on Gitea and
Forgejo and a Linux x86_64 binary built on the owner's machine, with its `RELEASE-MANIFEST.json`
signed beside `SHA256SUMS`; GitHub mirrors the release page and crates.io carries the crates from
the tag, as for 0.10.0.

### Security

- **`eval` and `agent doctor` name their refusal on stderr and exit 7 when the reader of stdout has gone**
- **A source file that a stray byte makes binary is read**
- **MCP writes hidden characters as escapes**
- **A patch that does not parse is refused without its text**
- **Nothing the hooks keep holds text from the patch, the judge or Git**
- **The marks an advice hook leaves under `.git/deep-diff-forge/`**

### Added

- **`deep-diff-forge.diagnostics.v0`**
- **`--diagnostics`**
- **`--rank --fail-on LIST`**
- **The vocabulary as data with ids**
- **`agent check`**
- **The project's ledger**
- **`agent verify-branch BASE..HEAD`**
- **The judged frontier belongs to the project**
- and 11 more, in the full notes

### Changed

- **Exit 7 has one meaning, with a registry of reason classes**
- **Stop hook, changed on purpose (owner decision OD-J): a stop the agent itself can make unjudgeable no longer goes through at no cost**
- **Stop hook, changed on purpose: a stop whose session state cannot be used**
- **Stop hook, changed on purpose: a commit can pass under a policy that requires verified claims**
- **Hook state**
- **The advice after a tool call is an excerpt of the diagnostics document**
- **`check_suppressed` and `build_hook` read more**
- **Changed, by owner decision OD-E**
- and 4 more, in the full notes

### Fixed

- **A hook's scratch directory is owned by a lock**
- **`agent doctor --gate` and `agent check` compare `--ranker-dir`**
- **A session's start says its last sentence**
- **`--help` and the reference**

Full notes: [docs/release-notes/0.11.0.md](docs/release-notes/0.11.0.md)

## [0.10.0] - 2026-11-23

**Security and contract release.** 0.10.0 reads a `diff --git` section only if its headers are
one of the 42 shapes Git's own diff writes and refuses every other shape with a named reason,
which replaces the case-by-case header fixes of 0.8.0 to 0.8.4; `CONFORMANCE.md` in the patch
crate is the table of what Git reads. It fixes six misses of released versions, each with an
advisory: a decision journal that one fault could block for good (DDF-2026-004), a CI privilege
grant written with quotes (DDF-2026-005), a source change that one attribute line made
unreadable, now read as text and labelled with the new signal `diff_suppressed`
(DDF-2026-006), GitLab tokens and fine-grained GitHub tokens (DDF-2026-007), a judge's leftover
process that stretched an agent's stop (DDF-2026-008), and a findings gate that passed when the
reader of its output had gone (DDF-2026-010). The stop hook reads forge-warden's verdict version
3 as well as version 2, and a fail whose document it cannot read now holds the stop once
instead of being allowed as UNJUDGED. Contracts change on purpose, each listed under
[Contract changes](docs/release-notes/0.10.0.md#contract-changes) with its test: empty or prose input on `--stdin-patch`
exits 4, `-U0` hunks without context are refused, `rank.v0` has one canonical byte form with
`tool.scorer_sha256`, a Git file name that is not UTF-8 exits 4, `trivial_assert` is narrowed
for Python, and the Rust library gains a `RiskSignal` variant and public fields. Install it
before forge-warden 0.3.0, in the order under [Cutover with forge-warden](docs/release-notes/0.10.0.md#cutover-with-forge-warden),
and keep the 0.9.0 binary as a ranker until every policy admits 0.10.0.

Published as the signed tag `v0.10.0` on GitLab, the place of release, with mirrors on Gitea and
Forgejo and a Linux x86_64 binary built on the owner's machine; GitHub mirrors the release page
and crates.io carries the fourteen crates from the tag, as for 0.9.0.

### Security

- **A `diff --git` section is read only if its headers are a shape Git's own diff writes**
- **`CONFORMANCE.md`**

### Changed

- **New signal `diff_suppressed`**
- **New council exit code 3, `recorded_incomplete`**
- **`--stdin-patch` refuses input in which Git finds no patch**
- **`rank.v0` has one byte form on every surface**
- **The judge's patch is the bytes forge-warden's `make_patch.sh` writes**
- **Binary creations, deletions and renames carry Git's status**
- and 10 more, in the full notes

### Fixed

- **A text file Git was told to show as binary is read as text**
- **`ci_privilege` reads a key or a value in quotes as the key or value**
- **The stop hook reads forge-warden's verdict version 3, and a fail it cannot read holds the stop**
- **A judge that left a process holding its output could stretch an agent's stop past its limit**
- **`secret_like` finds GitLab tokens and fine-grained GitHub tokens**
- **A gate flag failed open when its output was closed**
- **A fault during `council import-tuicr --execute` no longer blocks a run's journal for good, reports a recorded decision as refused, or leaves a cut back undetected**
- and 7 more, in the full notes

Full notes: [docs/release-notes/0.10.0.md](docs/release-notes/0.10.0.md)

## [0.9.0] - 2026-11-18

**Feature release with fixes for released versions.** 0.9.0 adds five integrity signals for a
change that weakens its own checks (`test_skipped`, `trivial_assert`, `stub_added`,
`error_swallowed`, `panic_path_added`; Rust hunks are read token by token across their lines,
`test_removed` included), the signal vocabulary as data (`schema signals`, `explain signal`)
and the agent hooks (`agent hook`: a session start, each tool call and a judged stop). Three
fixes were found while the lines were integrated: the sections of one path that Git applies in
order are read as one file; a long word or a run of secret prefixes costs its length, not its
square; and one rule bounds the cost of one long line. Of these, 0.8.4 and earlier missed a
process spawn cut across two sections of one path, and took time quadratic in the length of one
JavaScript word (26 s of CPU for 200,000 letters on 0.8.3 and on 0.8.4) or of a run of secret
prefixes ([DDF-2026-003](docs/advisories/DDF-2026-003.md)). The one breaking change is in the
Rust API of `deep-diff-forge-graph`: `EvidenceSignal`, which is not `#[non_exhaustive]`, has
five more variants; `Evidence` has two more public fields (`basis`, `test_likely`); and
`hunk_signals` takes the hunk's place in its file and returns an `Option`. The JSON documents
and exit codes are not broken: `rank.v0` gains values (five signal labels, the basis `hunk`,
which an item 0.8.4 marked `lexical` can now carry, and `test_likely`), and `schema result` and
`schema exit-codes` print what 0.8.4 prints. **Upgrade note:** a forge-warden that does not know
the five new labels reads each as an unknown signal and holds. This release has no GitHub
release: it is published as a signed tag on GitLab, Gitea and Forgejo; binaries built locally
for Linux x86_64.

### Integration (2026-11-18)

- **A long word costs its length, not its square (FINDING-5; in every release up to 0.8.4).**
- **One rule for the cost of one long line, and a test that holds it.**
- and 4 more, in the full notes

### Added

- **Three evidence signals for a change that weakens its own checks**
- **`error_swallowed`, and evidence that says how it was found**
- **The signal vocabulary as data: `deep-diff-forge schema signals`.**
- **`deep-diff-forge explain signal <label> [--json]`**
- **The agent loop: `deep-diff-forge agent hook session-start|post-tool|stop --client claude`.**
- **`deep-diff-forge agent doctor --gate`**
- and 27 more, in the full notes

### Testing

Tests, corpora and the review record are in the full notes.

### Changed

- **`basis` in `rank.v0` evidence is no longer always `lexical`.** (details superseded before release; see the full notes)
- **A hunk's evidence can depend on the hunks Git must put beside it.**
- **Every Rust hunk is also read as release 0.8.3 read it**
- **Existing Rust signals can be found where they were not before.** (details superseded before release; see the full notes)
- and 1 more, in the full notes

### Security

- **A construct cut in two by a hunk boundary, or a comment carried over one, is read as Git applies it**
- **Rust code after a nested block comment, or after a character literal with a long escape, was hidden from every Rust rule**

Full notes: [docs/release-notes/0.9.0.md](docs/release-notes/0.9.0.md)

## [0.8.4] - 2026-11-16

**Security release.** v0.8.3 and earlier could review a patch otherwise than `git apply`
writes it: a `Files … differ` line, which Git reads as a binary marker and answers with a
blob from its object store, and one path in several sections, which Git applies as a set
(independent rescore of v0.8.3, G1 and G2, high; L1, low). They also hid Rust code after a
nested block comment, after a character literal with a long escape, or after a comment or
a string that an earlier hunk of a created file opened, from every rule that reads Rust
code (found 2026-11-14). Upgrade from 0.8.3; the one breaking change is a new
`PatchParseError` variant (the enum is `#[non_exhaustive]`). G3 of the same rescore
(medium) and the known limits listed under 0.8.3 are not fixed here. This release has no
GitHub release: it is published as a signed tag on GitLab, Gitea and Forgejo; binaries built locally for Linux x86_64.

### Security

- **`Files … differ` is the binary marker `Binary files … differ` is**
- **A Git section with no hunk and no change in its headers is refused**
- **One path in several sections is refused, except in two section shapes that Git can apply in order when their hunks apply**
- **A traditional diff with `/dev/null` on both sides is refused**
- **Rust code after a nested block comment, or after a character literal with a long escape, was hidden from every rule that reads Rust code**
- **In a file the patch creates, code after a block comment or a string that an earlier hunk had opened was hidden**

### Changed

- **`deploy release` and `--help` no longer claim GitHub**
- **Built and published without GitHub.**
- and 1 more, in the full notes

### Fixed

- **The Git differential applies patches for real.**

Full notes: [docs/release-notes/0.8.4.md](docs/release-notes/0.8.4.md)

## [0.8.3] - 2026-11-11

Tagged `v0.8.3` at `a74bf91` (2026-11-11 UTC), signed.

**Security release** ([GHSA-rq5r-p3g9-phff](https://github.com/Louranicas/deep-diff-forge/security/advisories/GHSA-rq5r-p3g9-phff)). v0.8.2 and earlier could review a
change on a different file, or with a different mode or type, than `git apply` writes: a
name left behind by a `diff --git` line that a binary line follows directly, a new file's
mode overridden by a `new mode` line (independent rescore of v0.8.2, F3 high, F2 medium),
and content under a mode Git reads as a submodule (found while the fix was reviewed, high).
Upgrade from 0.8.2; the changes are fixes and three dependency updates, and no interface
changes. Three findings of the same rescore are not fixed here and are listed under Known
limits.

### Security

- **No name carries over from a `diff --git` line Git reads no patch from**
- **A created or deleted file's mode is not overridden by `old mode` or `new mode`**
- **A mode Git reads as a submodule cannot carry content**

### Fixed

- **The Git differential puts one section's leftovers in front of another.**
- and 1 more, in the full notes

### Dependencies

- **unicode-width 0.2.3, rustix 1.1.6 and signal-hook 0.4.6**

### Known limits (from the same rescore; not fixed here)

- **A binary body Git finds corrupt (F1, medium).**
- and 1 more, in the full notes

Full notes: [docs/release-notes/0.8.3.md](docs/release-notes/0.8.3.md)

## [0.8.2] - 2026-11-09

Tagged `v0.8.2` at `fb5ffe1` (2026-11-10), signed.

**Security release** ([GHSA-gp5v-m67f-gmgp](https://github.com/Louranicas/deep-diff-forge/security/advisories/GHSA-gp5v-m67f-gmgp)). v0.8.1 and earlier could
review a different file or mode than `git apply` writes: a copy under a name other than its
`copy to`, a Git section whose `---`/`+++` name `-p1` leaves nothing of, repeated mode
headers (independent rescore of v0.8.1, N1 and N2 high, N3 medium), a copy, rename or mode
line after a binary line, and a move name with a carriage return in it (rescore of the
untagged 0.8.2, F1 high, F2 medium). Upgrade from 0.8.1; every change below is a fix, and no
interface changes.

### Security

- **A copy's reviewed destination is the one Git writes**
- **A Git section's `---`/`+++` name that `-p1` leaves nothing of is refused**
- **A binary line ends a Git section's header**
- **A move name with a carriage return in it is refused**
- **A repeated mode header, or an `index` mode beside a mode header, is refused**
- **What Git refuses as inconsistent is refused**
- and 2 more, in the full notes

Full notes: [docs/release-notes/0.8.2.md](docs/release-notes/0.8.2.md)

## [0.8.1] - 2026-11-07

Tagged `v0.8.1` at `d290379` (2026-11-08), signed.

**Security release.** v0.8.0 reviewed a rename to a different destination than `git apply`
writes when a line Git does not read as a header (a blank line, any text) came between two
`rename to` lines (independent rescore of v0.8.0, F1, high). Upgrade from 0.8.0; every change
below is a fix or an addition, and no interface changes.

### Added

- **Every council result names its schema**

### Fixed

- **A signal stops the daemon even when its socket path is gone, and a second signal ends the drain**

### Security

- **A rename's reviewed destination is the one Git writes**
- **A Git section's `---`/`+++` after its header ended is refused**
- **`+++ /dev/null` in a Git section needs `deleted file mode`**
- **A traditional new or deleted file must only add or only remove lines**
- **A release is built only from a tag on `main`**
- and 1 more, in the full notes

Full notes: [docs/release-notes/0.8.1.md](docs/release-notes/0.8.1.md)

## [0.8.0] - 2026-11-06

Tagged `v0.8.0` at `dd1aa89` (2026-11-07 local time; 2026-11-06 UTC), signed.

**Breaking.** 0.8.0 is a minor release because it changes contracts 0.7.0 callers rely on:
`PatchParseError` gains four variants (`MisplacedHunk`, `LossyHeader`, `HunkWithoutChange`,
`SectionWithoutPatch`) and is now `#[non_exhaustive]`; patches Git refuses or reads differently
are refused (exit 4) instead of reviewed; and non-UTF-8 input exits 3 where some commands
exited 4. Each is listed below.

### Security

- **A client that reads slowly can no longer hold the daemon's read budget**
- **Every child process DDF waits for has a deadline and capped output.**

### Added

- **`findings verify --require-findings`**

### Changed

- **Release binaries are built from one codegen unit**
- **Non-UTF-8 input exits 3 (`io`) everywhere**
- **`review.change` checks its deadline between its two Git stages**
- **A malformed hunk header can no longer hide a file from the review**
- **A hunk is accepted only where Git reads one**
- **A header line that is not UTF-8 is refused**
- **Patches Git refuses or reads no patch from are refused:**
- **`PatchParseError` is `#[non_exhaustive]`**
- **One place decides a parse refusal's exit code**

### Testing

Tests, corpora and the review record are in the full notes.

### Fixed

- **A daemon at its connection limit is no longer reported absent on macOS.**
- **Two daemon tests no longer race the server on macOS**
- **Three daemon paging tests are bounded**

Full notes: [docs/release-notes/0.8.0.md](docs/release-notes/0.8.0.md)

## [0.7.0] - 2026-11-03

PRs #95 and #96 merged before the tag, so their entries below ship in v0.7.0 (`3823fcf`).

### Security

- **Release archives are reproducible**
- **The release workflow refuses a tag that is not signed by an allowed key**
- **SBOM checksums identify the package source**
- **Release tags are signed.**

### Changed

- **The macOS runners are pinned to `macos-26`**
- **"Not a regular file" exits 4 in every command**
- **The same input can now report `renamed` where it reported `modified`**
- **New `old_path` member**

### Fixed

- **A client whose request the daemon refuses early still gets the refusal.**
- **The daemon caps the request bytes it reads across connections**
- **Daemon work stops at its client's read deadline**
- **A move header with no partner is refused, as Git refuses it**
- **A Git section naming two different files is reviewed as the rename `git apply` makes**
- **SIGTERM and SIGINT stop the daemon cleanly**
- and 9 more, in the full notes

Full notes: [docs/release-notes/0.7.0.md](docs/release-notes/0.7.0.md)

## [0.6.0] - 2026-11-02

### Dependencies

- **Dependabot's first version updates, applied together**
- **Dependabot groups each ecosystem's updates into one pull request**

### Added

- **An exact platform matrix.**
- **Daemon metrics for Prometheus, without a listener.**
- **`deep-diff-forge [--] <old> <new>` reviews two regular files.**
- and 1 more, in the full notes

### Changed

- **`chain`, `cluster` and `loom` are withdrawn, not planned.**
- **Dependabot watches the Python client.**
- **Whole-crate mutation of `core`, `patch`, `daemon` and `syntax`**
- **The Python client is a package.**
- **The daemon drains on stop.**
- **`daemon stop` returns once the daemon has exited**
- **Service units:**
- **The live review loop is tested.**
- **The evaluation corpus has 34 cases, and declared misses count.**

### Fixed

- **The arm64 Linux release build smokes its binary**
- **`review` on macOS reads keys through a reader that can wait on `/dev/tty`.**
- **Go raw strings no longer hide the code after them from evidence.**
- **Every Unicode default-ignorable code point is an `invisible` hazard and is escaped**
- **A checked-out submodule's own filter no longer runs during working-tree acquisition.**
- **CRLF patch headers name the paths Git applies.**
- and 46 more, in the full notes

### Security

- **CodeQL is a required check**
- **A filter in a repository's `config.worktree` no longer runs during Git acquisition.**
- **A repository filter whose name is not UTF-8 refuses the acquisition.**
- **The caller's `GIT_CONFIG_COUNT`/`KEY`/`VALUE` configuration is kept.**
- **Every release binary is run before it ships.**
- **The crates.io job fails closed.**
- **Release tags are immutable.**
- **Code scanning.**
- **Pinned actions are enforced.**

### Tests

Tests, corpora and the review record are in the full notes.

### Documentation

- **Production readiness rescored at `main` `1eaba47`**
- **The docs match `main` and say what is shipped, planned, withdrawn or on hold**

Full notes: [docs/release-notes/0.6.0.md](docs/release-notes/0.6.0.md)

## [0.5.0] - 2026-10-31

### Added

- **`deep-diff-forge bench [--quick] [--workload NAME]... [--json]`**
- **`deep-diff-forge eval [--corpus DIR] [--json]`**
- **Daemon metrics.**
- **`daemon start --log-format json`:**
- **Verified agent findings.**
- **Code evidence in risk ranking.**
- and 4 more, in the full notes

### Changed

- **Daemon protocol 2.**
- **Breaking (graph crate):**
- and 3 more, in the full notes

### Fixed

- 1 entry, in the full notes

### Security

- **Quoting code no longer hides it from code evidence**
- **The scanner errs toward code.**
- **A JS `child_process` import is `process_spawn` evidence.**
- and 1 more, in the full notes

Full notes: [docs/release-notes/0.5.0.md](docs/release-notes/0.5.0.md)

## [0.4.0] - 2026-10-30

### Added

- **`deploy doctor [--json] [--socket PATH]`**
- and 2 more, in the full notes

### Security

- **The daemon serves its own user only**

### Fixed

- **The daemon runs requests in parallel**
- **Two `daemon start`s can no longer race**
- and 1 more, in the full notes

### Changed

- **Breaking (daemon crate):**
- **macOS tests run on every pull request**
- **A weekly campaign**
- and 4 more, in the full notes

Full notes: [docs/release-notes/0.4.0.md](docs/release-notes/0.4.0.md)

## [0.3.0] - 2026-10-29

Tagged `v0.3.0` on 2026-10-29 by owner decision. 0.3.0 is minor rather than patch because the
library APIs changed incompatibly since 0.2.1 (see *Changed*). 0.2.1 was never tagged, so this
release follows v0.2.0. The workspace reached 0.3.0 on 2026-10-28; the expert-circle, bug-hunt
and owner-decision entries below landed before the tag. crates.io publication stays on hold.

### Changed (owner decisions on the bug hunt, 2026-10-29)

- **A rename or copy that Git refuses is refused**
- **Copies are `copied`**
- **A mode-only change is `mode_changed`**
- **Symlinks and new executables are risk signals**
- **The hostile daemon soak sends oversize and flood traffic**
- and 1 more, in the full notes

### Fixed (expert circle, 2026-10-28)

- **A rewritten comment is never "formatting only".**
- **A path can lower a file's risk but never zero it.**
- **`highlight` prints line breaks.**
- **Parse errors quote at most 120 bytes of the offending line**
- **Every command answers `--help`**

### Security (bug hunt, 2026-10-28)

- **Patch truth: lines Git ignores are refused, not read as headers**
- **Input Git refuses as corrupt is refused**
- **Repository filters never run.**
- **`review.change` refuses foreign Git directories.**
- **`git format-patch` output is read.**
- **Hazards cover the invisible-payload classes.**
- and 19 more, in the full notes

### Added (agent batteries)

- **`agent setup --client claude|codex [--allow-repo PATH]...`**
- **`agent doctor [--json]`**
- **Hazards**
- **`rpc` and the daemon name the framing**

### Added (agent-first core)

- **Hunk addresses in `review.v0`**
- **Budgeted, sealed views.**
- **`review.change` and MCP `review_change`: review straight from Git.**
- **Git subprocesses have a time limit**

### Added

- **`diff.rank`**
- **MCP tools declare an `outputSchema`,**

### Changed

- **MCP `rank_patch` returns the sealed `rank.v0` object**

### Added (documentation and community)

- **The README is rewritten from the code.**
- **An open call for contributors:**
- **Every document under `docs/`, plus `SECURITY.md`, `EVIDENCE.md` and `NOTES.md`,**

### Fixed (found while checking the docs against the code)

- **`review --cmd` refuses an unknown command name**
- **`--parallel` refuses anything but `serial`, `auto` or a count from 1**
- **`analyze` with the wrong number of paths, or an option, exits 2**
- **`deploy release` no longer claims a GitHub release for an untagged version.**
- **A tag release runs the macOS tests.**
- **`just release-tag` pushes the tag to `origin`.**
- and 1 more, in the full notes

### Added

- **Every exit code names what to do next.**
- **A release dry run.**
- **macOS tests.**
- **Deployment resource requirements**
- **The review JSON marks the line that was decoded lossily**

### Added (slice C: SDKs)

- **Rust: the `deep-diff-forge-sdk` crate.**
- **`deep-diff-forge rpc`:**
- **Python client**

### Added (slice D: MCP server)

- 1 entry, in the full notes

### Added (slice B: daemon parity, protocol 1)

- **Daemon `diff.compute`**
- **`engine.methods`**

### Added (slice A: CLI contract v1)

- 5 entries, in the full notes

### Changed

- **The crates.io hold is a condition, not a missing secret.**
- **`rank_patch` is bounded like `review_patch`.**
- **GitHub and GitLab `main` share one history again**
- **One parse → guard → seal path**
- **The council grades only a verified manifest**
- **A learning receipt cannot carry a path**
- and 15 more, in the full notes

### Fixed

- **Patch parsing is linear in metadata lines.**
- **A second `daemon start` never replaces a live daemon's socket.**
- **MCP `review_patch` returns a bounded summary for large reviews**
- **Input sealing**
- **`--require-files`**
- **`--require-hunks`**
- and 43 more, in the full notes

### Security

- **No text change can hide behind a binary patch body.**
- **Ids become paths only as checked segments**
- **MCP marks patch text as untrusted for the consuming model**
- **One hardened Git door**
- and 2 more, in the full notes

Full notes: [docs/release-notes/0.3.0.md](docs/release-notes/0.3.0.md)

## [0.2.1] - 2026-09-04

### Security

- 4 entries, in the full notes

Full notes: [docs/release-notes/0.2.1.md](docs/release-notes/0.2.1.md)

## [0.2.0] - 2026-06-23

The **L9 (Learning)** layer plus the first crates.io-publishable cut, a
supply-chain & fuzz hardening pass, and the interactive **review cockpit** (ranked
tree, multi-file diff, inline agent notes, command palette, colour themes, mouse)
— 12 crates, 927 tests, zero `unsafe`, supply-chain-gated. `cargo publish
--dry-run` is clean across the workspace; the crates.io upload itself remains
token-gated.

### Added

- **Interactive review cockpit**
- **Command palette**
- **`deploy release`**
- **Syntax highlighting**
- **Structural diff**
- **Learning (L9)**

### Changed

- **Daemon socket handling**
- **Publishable-workspace manifests**

### Fixed

- **Patch truth: malformed/truncated hunks are now rejected**
- **Broken-pipe handling**

### Security

- **Trojan Source defence (CVE-2021-42574)**
- **Terminal/ANSI-escape injection**
- **Memory-exhaustion DoS**
- **Fail-closed trust**
- **Supply chain**
- **GitHub Actions pinned to commit SHAs**
- and 11 more, in the full notes

Full notes: [docs/release-notes/0.2.0.md](docs/release-notes/0.2.0.md)

## [0.1.0] - 2026-06-22

First tagged release. The complete diff/review engine (layers L1–L7,
Patch→Daemon) at deployment maturity **L8 (Release)** — 11 crates, 568 tests,
zero `unsafe`, supply-chain-gated.

### Added

- **Patch (L1)**
- **Projection (L2)**
- **Pipeline (L3)**
- **Semantic (L4)**
- **Review (L5)**
- **Cluster (L6)**
- **Daemon (L7)**
- **Deployment surface**

### Engineering

- 4 entries, in the full notes

### Not yet released

- **crates.io publication**

Full notes: [docs/release-notes/0.1.0.md](docs/release-notes/0.1.0.md)

[Unreleased]: https://gitlab.com/lukeomahoney/deep-diff-forge/-/compare/v0.9.0...main
[0.9.0]: https://gitlab.com/lukeomahoney/deep-diff-forge/-/tags/v0.9.0
[0.8.4]: https://gitlab.com/lukeomahoney/deep-diff-forge/-/tags/v0.8.4
[0.8.3]: https://github.com/Louranicas/deep-diff-forge/releases/tag/v0.8.3
[0.8.2]: https://github.com/Louranicas/deep-diff-forge/releases/tag/v0.8.2
[0.8.1]: https://github.com/Louranicas/deep-diff-forge/releases/tag/v0.8.1
[0.8.0]: https://github.com/Louranicas/deep-diff-forge/releases/tag/v0.8.0
[0.7.0]: https://github.com/Louranicas/deep-diff-forge/releases/tag/v0.7.0
[0.6.0]: https://github.com/Louranicas/deep-diff-forge/releases/tag/v0.6.0
[0.5.0]: https://github.com/Louranicas/deep-diff-forge/releases/tag/v0.5.0
[0.4.0]: https://github.com/Louranicas/deep-diff-forge/releases/tag/v0.4.0
[0.3.0]: https://github.com/Louranicas/deep-diff-forge/releases/tag/v0.3.0
[0.2.1]: https://github.com/Louranicas/deep-diff-forge/releases/tag/v0.2.1
[0.2.0]: https://github.com/Louranicas/deep-diff-forge/releases/tag/v0.2.0
[0.1.0]: https://github.com/Louranicas/deep-diff-forge/releases/tag/v0.1.0
