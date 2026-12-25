# Output formats, exit codes and the machine contract

## Output formats and schemas

Every machine document names its schema. `--json` prints one document and `--jsonl` one
event per line. Results go to **stdout**, diagnostics to **stderr**, and on error stdout is
empty.

**Hidden characters: one rule for every surface (since 0.11.2, register KI-028).** Every JSON the
product writes (the command line's JSON forms, `--acquisition-json`, `envelope`, `agent setup
--json`, the daemon's and `rpc`'s answers, MCP's lines and text copies) decodes to the input's
characters exactly, so a machine reader gets the true path and line; in its bytes each control
character (C0, DEL, C1), line or paragraph separator, bidi control and invisible character
(the set of the diagnostics [byte form](diagnostics.md#byte-form)) is JSON-escaped; the five standard short control escapes may occur; other covered characters use lowercase Unicode escapes, a surrogate pair above U+FFFF. So no character of a path can reorder, hide or split text where the
JSON is shown. Every text a person reads (stderr, the text forms, the cockpit) shows them as
visible escapes (`\x0d`, `\u{202e}`). Before 0.11.2 the command line's JSON forms,
`--acquisition-json`, `envelope` and the daemon's and `rpc`'s protocol-2 methods wrote bidi and
invisible characters raw, and `envelope` also DEL, C1 and the separators; the values were the
same. Escaped paths and lines decode to their original characters. The canonical rank string and a digest over its bytes can change for the same input and scorer. Retain the original rank bytes or the exact producing binary when verifying a previous digest. Not covered by this rule: hooks' answers to an agent's client (not measured), and the line the stop hook's internal helper (`agent hook seal-rankers`) writes to the hook that started it (no byte of it changes).

In the text forms that list files for a person (the summary of a change, `--rank` without
`--json`), each control character other than the horizontal tab, and each bidi and invisible
character, of a name is shown as an escape (`\x0d`, `\u{202e}`) and `\` is shown as it is, so a
name holding a carriage return and a name holding the four characters `\x0d` look alike there;
`--json` and `--jsonl` carry each accepted path exactly, and a quoted path (a hook's message, a
`--fail-on` line, the `--diagnostics` text) escapes `\` too, so there the two are shown apart.

| Command | Schema |
| --- | --- |
| `--stdin-patch --json`, `--git-* --json` | `deep-diff-forge.review.v0` |
| `--stdin-patch --jsonl` | line events `{"event":"diff.file",…}` |
| `--rank --json` · `--cluster --json` | `deep-diff-forge.rank.v0` · `deep-diff-forge.cluster.v0` |
| `--diagnostics --json` (`--stdin-patch`, `--git-*`, `<old> <new>`) | `deep-diff-forge.diagnostics.v0` ([Diagnostics](diagnostics.md#diagnostics); `schema diagnostics` prints its JSON Schema) |
| `--git-* --acquisition-json` | `deep-diff-forge.git-acquisition.v0` |
| `--outline` · `--hunks`, `review.outline` · `review.hunks` · `review.change`, MCP `review_outline` · `review_hunks` · `review_change` | `deep-diff-forge.review-outline.v0` · `deep-diff-forge.review-hunks.v0` |
| `semantic --json` · `structural --json` | `deep-diff-forge.semantic.v0` · `deep-diff-forge.structural.v0` |
| `analyze` | `deep-diff-forge.analysis.v1` |
| `learn status --json` | `deep-diff-forge.learning.v0` |
| `deploy status --json` · `deploy release --json` · `deploy doctor --json` | `deep-diff-forge.deployment-status.v0` · `deep-diff-forge.release.v0` · `deep-diff-forge.deploy-doctor.v0` |
| MCP `review_patch` / `rank_patch` over 256 KiB | `deep-diff-forge.review-summary.v0` · `deep-diff-forge.rank-summary.v0` |
| `envelope` | `ddf.result.v1` |
| `agent setup --json` · `agent doctor --json` · `agent check --json` · `agent verify-branch --json` | `deep-diff-forge.agent-setup.v0` · `deep-diff-forge.agent-doctor.v0` · `deep-diff-forge.agent-check.v0` · `deep-diff-forge.agent-verify-branch.v0` |
| `findings verify`, `findings.verify`, MCP `verify_findings` | `deep-diff-forge.findings.v0` (input: one `deep-diff-forge.finding.v0` object per finding) |
| `daemon metrics`, `daemon.metrics` | `deep-diff-forge.daemon-metrics.v0` (`--format prometheus`: Prometheus text 0.0.4) |
| `bench --json` · `eval --json` | `deep-diff-forge.bench.v0` · `deep-diff-forge.eval.v0` (corpus: `deep-diff-forge.eval-manifest.v0`) |
| `daemon`, `rpc` | JSON-RPC 2.0, protocol 3 |

**Input sealing.** `review.v0`, `rank.v0`, `cluster.v0`, `semantic.v0` and
`git-acquisition.v0` carry two members right after `schema`:
- `input_sha256`: lowercase hex SHA-256 of the exact bytes read, before any parsing.
  `sha256sum < input` reproduces it.
- `tool`: `{"name": "deep-diff-forge", "version": "<CARGO_PKG_VERSION>"}`. In `rank.v0` (since
  0.10.0) `tool` also carries `scorer_sha256`: the SHA-256, taken when the binary is built, of
  every source of the ranking crate but its `lib.rs` (the rule tables, the secret prefixes and
  their byte classes, the readers, the path rules and weights, the order and the vocabulary). It
  moves on any edit of those files, a comment included, so two scorers never share it, which
  `version` alone cannot promise: a build from a tree between releases keeps the last version.
  It does not identify the patch parser or the other crates.

The outline and hunk views carry the seal as well.

Output is deterministic: the same bytes give byte-identical stdout on every run.

**Hunk addresses.** Every hunk in `review.v0` and in the views carries these fields:
- `address`: SHA-256 over `ddf-hunk-v1`, the file path, the header's ranges and the body. It names
  that hunk's content and place in that patch: changing the path, the position or one byte of the
  body changes it. A patch that repeats a section of one path with a byte-identical hunk at the
  same ranges gives both copies one address; `--address` then selects every copy, and a finding
  anchored to it resolves to the first in review order.
- `body_sha256`: the body alone. It survives a move, so use it to recognise the same change
  across revisions, never as proof that two reviews saw the same patch.
- `section`: the `@@` heading Git wrote. It is display-only and never re-rendered into the patch.
- `old_lines` and `new_lines`: the header's counts.

The new fields are additive, so the schema stays `review.v0`.

**Hazards.** A file whose path traverses, names `.git` or hides characters, and a line that
carries a bidi control, an invisible character or a control character, gets a `hazards` list:
`path_traversal`, `git_internal`, `bidi_control`, `invisible` or `control`. `invisible` covers
zero-width and joiner characters, invisible operators, fillers, the soft hyphen, variation
selectors (the Mongolian free variation selectors included) and tag characters: with
`bidi_control`, every Unicode `Default_Ignorable_Code_Point`, plus the interlinear annotation
controls; `control` covers C0/C1 controls other than tab and the Unicode line and paragraph
separators. The carriage return of a CRLF body line does not count; one in a path does. A
`---`/`+++` path ends at a CR, as Git's does, so a CRLF patch names the paths Git writes and a
CR reaches such a path only quoted (`"x\r"`). The `diff --git` line keeps its CR: a section
named only by that line, such as a mode change, reports a path ending in CR with `control`,
although Git refuses that patch. Hazards are facts about the bytes, reported only where found.
An empty list never means the text is safe. They also raise the file's rank
(`hazardous_text`).

```json
{
  "schema": "deep-diff-forge.rank.v0",
  "input_sha256": "9317219840467a00fbb7bc3ff905b0ae26a999582c12c8d02f49d380b398bbb3",
  "tool": {"name": "deep-diff-forge", "version": "0.10.0", "scorer_sha256": "<64 hex>"},
  "ranked": [
    {"path": "src/lib.rs", "status": "modified", "score": 7, "signals": ["public_api_surface"]},
    {"path": "tests/it.rs", "status": "modified", "score": 1, "signals": ["test_only"]}
  ]
}
```

**One byte form for `rank.v0`.** The bytes `--rank --json` prints, schema first as above with
the final newline, are the document's canonical form on every surface: the daemon's `diff.rank`
(and so `rpc` and the Python SDK's `rank_patch`) answers with the document's value plus the member
`canonical_json`, a string holding exactly those bytes, and MCP's `rank_patch` gives them as its
text with one difference: each hidden character (a bidi control, an invisible character, a
control character other than line feed and tab, a line separator) is written there as a `\u`
escape ([MCP server](mcp-sdk-daemon.md#mcp-server), *Text*); since 0.11.2 the bytes hold those
escapes too (the rule above), so that text equals the bytes; the value is also given as
`structuredContent`. Escaped paths and lines decode to their original characters. The canonical rank string and a digest over its bytes can change for the same input and scorer. Retain the original rank bytes or the exact producing binary when verifying a previous digest. Seal or compare the bytes, not a re-serialisation of the value; on MCP,
compare the value, or the bytes after reading the escapes back. Before 0.10.0 the daemon, `rpc` and MCP gave only a compact form with sorted keys,
equal in value but not in bytes. `diff.plan` and `session.snapshot` still answer with the bare
`ranked` array, unsealed; `cluster.v0`'s `ranked` list uses the same entries without
`evidence`, `evidence_truncated` and `diff_suppressed`.

Strings are RFC 8259-escaped, and valid UTF-8 passes through. A hunk line decoded lossily is
marked `"lossy": true`; a header line that is not UTF-8 (a path, a mode, a hunk header) is
refused with exit 3, because the name it gives would be a substitute; from a Git selection such a
file name is the change's own input, refused with exit 4, and the daemon's `review.change` answers
it with code 4; a file pair given such a name as an argument exits 3 (an argument that is not UTF-8). If the byte budget or time limit cuts short a binary change's second reading and DDF returns a result, `rank.v0` and `git-acquisition.v0` show `"diff_suppressed": "attribute"` if that label was already established and `"diff_suppressed": "unread"` otherwise. The `review.v0` document returned by `--git-* --json` omits this field. Since 0.11.2, if Git cannot start for the second reading, DDF refuses the read. One-shot Git selections exit 3 and RPC and daemon requests return error 3. File statuses use one snake-case spelling everywhere: `added`, `modified`,
`deleted`, `renamed`, `copied`, `type_changed` (a file, a symlink or a submodule became
another), `mode_changed` (only the mode changed, such as the executable bit), `binary_changed`,
`unknown`.

## Exit codes

| Code | Meaning | Next |
| --- | --- | --- |
| 0 | Success. | `proceed` |
| 2 | CLI usage / argument error. | `fix_invocation` |
| 3 | I/O or encoding failure: reading input (stdin, a file, Git, the learning store), non-UTF-8 input, writing output, or a refused Linux descriptor check at engine startup. | `check_environment` |
| 4 | Invalid input: a patch or analysis input that fails to parse or validate, `--stdin-patch` input in which Git finds no patch (`no_patch_in_input`), input over the byte budget, an invalid receipt, a named path that is not a regular file, or a refused Git acquisition or file pair. | `change_input` |
| 6 | Daemon / interactive-terminal failure. | `check_environment` |
| 7 | Input contract refused. A contract the caller asked for, or the check the command exists to make, did not hold; stderr names the reason class in one line `refused: <text> (<tag>)` (see [Refusal reasons (exit 7)](#refusal-reasons-exit-7)). Gates should pass both `--require-files` and `--require-hunks`. | `change_input` |
| 101 | Internal error (a panic). Report it as a bug. | `report_bug` |

On Linux, a command that may start a child can restart once to close inheritable descriptors above 2. If the entry check refuses an engine command, including `rpc`, `mcp`, `daemon start` or `agent check`, the CLI exits 3 (`check_environment`). C1, C2, C4 and a C3 produced before a replacement process launches leave standard output empty. A C3 produced after DDF loses supervision of a launched replacement may follow output already written by that process. Council commands use their own diagnostics and exit 4. Agent hooks return an event document on standard output and exit 0. These rules apply at startup, before command dispatch consumes protocol or event input.

1. `deep-diff-forge: the restarted process found an inheritable descriptor outside standard input, output and error and refused the command`
2. `deep-diff-forge: inherited descriptors could not be checked completely; command dispatch refused`
3. `deep-diff-forge: the command could not complete restart or supervision`
4. `deep-diff-forge: DDF_RESTARTED_BY does not name this process's waiting controller; unset it; no program was started`

If DDF loses the result while waiting for a restarted process, the diagnostic alone cannot establish whether that process ran the command or wrote output. C3 includes failure to bind the replacement to the running DDF executable; see `SECURITY.md`, “Patch and agent child descriptors,” for the restart boundary and its explicit-loader and wrapper limit.

Exit 6 on the terminal's side is a terminal that fails once a command uses it: the cockpit
that could not take or run the terminal it was given (`error: review requires an interactive
terminal: …`), or `agent policy-accept` that could not read the typed digest. A command that
needs a terminal and is not given one is a usage error (exit 2): `review` with its standard
output redirected, before it reads the patch (`review --probe` draws one frame without a
terminal), and `agent policy-accept` with a standard input that is not a terminal, unless given
`--yes-from-pipe`.

On `--stdin-patch` the refusals come in this order: a parse error (4), then `--require-files` / `--require-hunks` (7), then input in which Git finds no patch (4, stderr `error: no_patch_in_input: …`, unless `--allow-empty`).

A reader that closes stdout ends a command with exit 0 (`… | head`), except while a
refusal is pending: every verdict refusal (`findings verify --require-findings` and
`--require-all` since 0.10.0, [DDF-2026-010](../advisories/DDF-2026-010.md); `eval` and
`agent doctor` since 0.11.0, [DDF-2026-011](../advisories/DDF-2026-011.md); `--rank --fail-on`, `agent check --require-pass` and `agent verify-branch` from their first release, 0.11.0) is decided before its document is written and exits 7 with its
reason lines on stderr even when the reader has gone or stdout cannot be written (`>/dev/full`).
A diagnostic that cannot be written (`2>/dev/full`) leaves the exit code as it is; before 0.10.0 it exited 101. A daemon socket path longer
than the system's `sun_path` holds with its NUL (107 bytes on Linux, 103 on macOS; until 0.11.1 Linux's 107 on
every system) is a usage error (exit 2) of `daemon path` and `daemon start` since 0.10.0, and fails `deploy
doctor`'s `socket` check (exit 6).

The `council` subcommands use their own family ([review council](../REVIEW_COUNCIL.md)):

| Council code | Meaning | Next |
| --- | --- | --- |
| 0 | The requested council operation completed under its contract; `status` exit 0 means ready for human review. | `proceed` |
| 3 | I/O failure after the decision was recorded: the journal holds it; run the same import again to complete it. | `check_environment` |
| 4 | Malformed input, stale admission, an existing artifact, an unsupported council platform, a refused Linux startup check, or a protocol or I/O failure. | `change_input` |
| 7 | HOLD: failed, missing or inconclusive evidence, or an import conflict. | `review_evidence` |

**Next** is what a caller, person or agent, should do. `schema exit-codes`, `explain --json`
and the MCP tools report it as `action`, with `may_be_transient`, which is true only for
`check_environment`:

- `proceed`: use the result.
- `fix_invocation`: correct the command line; the same arguments fail the same way.
- `check_environment`: check what the message names (a file or stream, the terminal, the daemon);
  the same command can succeed once that is fixed.
- `change_input`: change the input or the state the message names (a stale admission, an
  existing artifact); the same input is refused again.
- `review_evidence`: read the reason and the evidence the message or the council reported; a
  person decides what changes; rerunning does not change it.
- `report_bug`: report the command and its input; do not retry blindly.

Both tables come from one registry in the binary, and a test fails if this document drifts from it.

### Refusal reasons (exit 7)

Exit 7 of the engine family has one meaning, and every exit 7 names its reason class on stderr: for
each reason that holds, one line `refused: <text> (<tag>)`, in the order of this table; the first
is the primary reason. The text holds counts, flag names, label names and class names, never a
path or other text of the input; other stderr lines may come before or after it. A class's **Next**
refines exit 7's `change_input` for that class. `schema exit-codes` lists the classes as
`refusals` beside `codes`; `explain 7 [--json]` and the MCP tools `explain_exit_code` (code 7) and
`exit_code_registry` list the same. The list is new in 0.11.0 (0.10.0's `schema exit-codes` has
`codes` only); **Since** is the release in which the refusal itself first shipped, and its
reason line may be newer.

| Class | Tag | Commands | Stdout | Next | Since | Reason line |
| --- | --- | --- | --- | --- | --- | --- |
| `require_files` | `--require-files` | `--stdin-patch`, `--git-*`, `<old> <new>`, `findings verify`; daemon `require_files` | `empty` | `change_input` | 0.3.0 | `refused: 0 files in input (--require-files)` |
| `require_hunks` | `--require-hunks` | `--stdin-patch`, `--git-*`, `<old> <new>`, `findings verify`; daemon `require_hunks` | `empty` | `change_input` | 0.3.0 | `refused: 0 hunks in input (--require-hunks)` |
| `require_findings` | `--require-findings` | `findings verify` | `document` | `review_evidence` | 0.8.0 | `refused: 0 findings in the findings file (--require-findings)` |
| `require_all` | `--require-all` | `findings verify` | `document` | `review_evidence` | 0.5.0 | `refused: N of M findings were refused or over the limit (--require-all)` |
| `eval_failed` | `eval` | `eval` | `document` | `review_evidence` | 0.5.0 | `refused: N cases failed (eval)` |
| `chain_not_ready` | `agent doctor` | `agent doctor` | `document` | `check_environment` | 0.9.0 | `refused: N checks failed (agent doctor)` |
| `fail_on_label` | `--fail-on` | `--rank` and `--diagnostics` of `--stdin-patch`, `--git-*`, `<old> <new>` | `document` | `review_evidence` | 0.11.0 | `refused: N files carry a label of LIST (--fail-on)` |
| `fail_on_truncated` | `--fail-on evidence_truncated` | `--rank` and `--diagnostics` of `--stdin-patch`, `--git-*`, `<old> <new>` | `document` | `review_evidence` | 0.11.0 | `refused: the evidence of N files was cut at 32 rows (--fail-on evidence_truncated)` |
| `fail_on_unread` | `--fail-on unread` | `--rank` and `--diagnostics` of `--stdin-patch`, `--git-*`, `<old> <new>` | `document` | `review_evidence` | 0.11.2 | `refused: N files were not read, so LIST cannot say what they hold (--fail-on unread)` |
| `require_pass_no_unit` | `--require-pass no_unit` | `agent check` | `document` | `review_evidence` | 0.11.0 | `refused: there is no unit to judge (--require-pass no_unit)` |
| `require_pass_not_pass` | `--require-pass not_pass` | `agent check` | `document` | `review_evidence` | 0.11.0 | `refused: N of M units did not pass (--require-pass not_pass)`; from 0.11.2 also `refused: N of N units passed here, but the check could not establish that a stop of this session judges the same, for K reason(s), listed in stop.differences (--require-pass not_pass)` |
| `branch_unverified` | `verify-branch` | `agent verify-branch` | `document` | `review_evidence` | 0.11.0 | `refused: N of M commits are not verified by the ledger (verify-branch)` |
Input refusals (stdout `empty`) end the command before anything is written. Verdict refusals
(stdout `document`) print the judged document first, then the reason. `--require-hunks` refuses a
patch with 0 hunks or 0 added and removed lines (header-only, rename-only, context-only).
`--fail-on` follows each of its reason lines with one line per file it names (at most 32, then
`  and N more files`): two spaces, the path quoted as a hook message quotes it (`\`, `"`, every
control character, the tab included, and every bidi and invisible character escaped;
`SECURITY.md`, "The change is attacker-controlled") and a long path cut in the middle, `: `, what the reason found in that file
(the selected labels it carries, `evidence_truncated`, or, for `fail_on_unread`, its unread kind:
`binary: not read`, `submodule: not read`, `renamed whole: not read`); a `fail_on_unread`
reason ends with one more line of remedies. No such line can match the reason
grammar, because it starts with two spaces. `LIST` is the `--fail-on` value as given; every
token in it is a class or a label, checked before the input is read.

### Machine contract (`ddf.result.v1`)

```bash
deep-diff-forge envelope -- --stdin-patch --json < change.patch   # one ddf.result.v1 object
deep-diff-forge schema result        # JSON Schema (2020-12) of the envelope
deep-diff-forge schema exit-codes    # the registry: family, code, name, meaning, action
deep-diff-forge schema diagnostics   # JSON Schema (2020-12) of deep-diff-forge.diagnostics.v0
deep-diff-forge explain 7 --family council
```

`envelope` runs the command as a child of the same binary, with stdin passed through. It reports:

- `exit_code`, and `outcome`, the registry name for that code (`undocumented` for an unlisted code, `signal` and the `signal` number if the command was killed);
- `ok`, which is true only for exit 0 with nothing truncated;
- `stdout`, parsed when it is exactly one JSON value (otherwise text, so `--jsonl` stays text);
- `stderr`.

The command's own output is unchanged, and `envelope` exits with the command's code; a command ended by signal N gives 128 + N, the status a shell reports for it (not a registry code). Everything after `--` is the command's, `--help` included: `envelope -- council --help` wraps council's help. Captured stdout is capped at 16 MiB and stderr at 1 MiB; anything cut is listed in `truncated` and never parsed.

## See also

See also: [`BASH_API_CONTRACTS`](../BASH_API_CONTRACTS.md) · [`CLAUDE_CODE_BASH_CLI`](../CLAUDE_CODE_BASH_CLI.md).
