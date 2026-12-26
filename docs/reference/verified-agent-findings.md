# Verified agent findings

Agents report findings, and DDF checks each one against patch truth before anyone reads it. A
finding is one JSON object per line (`deep-diff-forge.finding.v0`):

```json
{"agent": "codex", "severity": "high", "title": "spawns curl", "body": "…", "address": "<hunk address>", "line": 2}
```

```bash
deep-diff-forge findings verify --findings found.jsonl < change.patch     # the sealed verdict
deep-diff-forge findings verify --findings found.jsonl --require-findings < change.patch  # exit 7 if 0 findings: refused: 0 findings in the findings file (--require-findings)
deep-diff-forge findings verify --findings found.jsonl --require-all < change.patch       # exit 7 if any is refused: refused: N of M findings were refused or over the limit (--require-all)
deep-diff-forge review --findings found.jsonl < change.patch              # the accepted ones as notes
```

- **Anchors.** A finding is anchored by a hunk `address` (from the outline or `rank.v0`
  evidence), or by a `path` with an optional `line` and `side` (`new` or `old`). A path and a
  line resolve to the hunk that holds the line, in any section with the path (a concatenated
  patch can name one file twice), so a finding survives an agent that never saw addresses.
- **Accepted findings** come back normalised from the review: the path, the address, and the
  line's own kind and text. The title and body are sanitised: no control characters but the
  newline and the tab (an accepted body keeps them; the cockpit shows a newline escaped), and no
  bidi or invisible characters.
- **Refused findings** carry one reason: `malformed`, `stale_review` (the finding's `review` is
  not this patch's `input_sha256`), `unknown_path`, `unknown_address`, `line_outside_hunk`,
  `duplicate` (same agent, title and anchor) or `too_long`.
- **Limits.** At most 10,000 findings and 8 MiB per call; the rest are counted as `over_limit`.
  `agent`, `model` and `id` are judged as they are kept, after hidden characters and control
  characters other than line feed and tab are removed and the ends trimmed: one that is then empty is `malformed`, and one longer than 200
  characters is `too_long` (never cut, so two agents are never one duplicate key); a title is at
  most 200 characters, a body 4,096, and at most 16 evidence strings of 500.
  Over the daemon, `rpc` and MCP, a request whose findings parse into more than 8 times their
  bytes plus 16 MiB (about 23,000 findings of one short member, more for longer findings: about 66,000 of 68 bytes each, measured) is refused with -32600 before
  it is read; within that, findings past 10,000 are counted as `over_limit`.
- **Claims are not checked.** DDF checks *where* a finding points, never *what* it says.
  `claim_verified` is always `false`, every accepted finding says `source: "agent"`, and
  findings never enter `review.v0`. In the cockpit they are agent notes, never grounded, and an
  agent cannot pass for the engine whatever it calls itself. **Grounded is decided by a note's
  recorded source: the engine's own note, made from the patch on screen with the names of its
  signals as evidence, is grounded; nothing an agent supplies is checked beyond its anchor**, so
  every finding is `ungrounded`, with at least one `evidence` string or none (before 0.11.2 a
  finding with evidence was `partially_grounded`, the word every engine note had). The command
  line admits a finding into the cockpit only through this check, which names it `agent:<name>`,
  so no findings file reaches the engine's label. Since 0.11.2 (register KI-253) the cockpit
  builds the engine's notes itself and shows every note a program passes it as an agent's (a
  claimed engine id is cleared, as `AnnotationStore::add_untrusted` and now `AnnotationStore::add`
  clear it), so no note a caller builds reads as the engine's there. Nothing in the note's type
  proves who wrote it: `grounding_of` called by a program on a value it built itself still reads
  that value's recorded source (closed by a change of the type, at its next change).
- **The same verdict everywhere.** The daemon's `findings.verify` (protocol 2), `rpc`, MCP
  `verify_findings` and the Python SDK's `verify_findings` take the findings as an array and give
  the same document as the CLI. `findings_sha256` covers the CLI's file bytes, or for an array
  its JSONL (one compact object per line, keys sorted).

See also: [`PLAN_AGENT_EVIDENCE_AND_OBSERVABILITY`](../PLAN_AGENT_EVIDENCE_AND_OBSERVABILITY.md).
