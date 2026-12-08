# Roadmap

## Status 2026-11-25 (v0.11.0)

This section is current at tag `v0.11.0` (`main`). The phase lists below are the original plan
and are kept unchanged; the [2026-10-26 status](#status-2026-10-26) is kept as a dated record.
Items on hold for lack of hardware are under
[open items for maintainers](#open-items-for-maintainers).

| Phase | State | What exists at `v0.11.0` / what remains |
| --- | --- | --- |
| 0. Vocabulary and contracts | Done | Core model, exit-code registry with unified exit 7 (12 reason classes on stderr `refused: <text> (<tag>)`, closed-stdout verdict-refusal preservation), `envelope` (`ddf.result.v1`), `schema [result\|exit-codes\|signals\|diagnostics]`, `explain`, `--self-test`, `doctor`, `claude-code-contract`, `chain-contract`, `cluster-contract`, `loom-contract`. |
| 1. Patch baseline | Mostly done | Strict 42-shape Git header conformance parser (`CONFORMANCE.md`), `judge_patch`, `git_raw.rs`, `-U0` unanchored hunk refusal (`HunkPlacedElsewhere`), empty/prose `--stdin-patch` refusal without `--allow-empty` (exit 4 `no_patch_in_input`), renderer, side-by-side and inline projections, `--stdin-patch` with `--json`, `--jsonl`, `--rank [--fail-on]`, `--diagnostics [--fail-on]`, `--cluster`, `--layout`, `--outline`, `--hunks`. Remaining: `--plain` and `--exit-code` do not exist (refused as unknown options); the pipeline has ingest and render stages only. |
| 2. Pager and terminal review | Partial | Done: stdin patch, Git selections (`--git-working-tree`, `--git-staged`, `--git-range`) with `--text` binary re-read and stray-byte lossy code-evidence reading ([DDF-2026-006](advisories/DDF-2026-006.md)), file-pair diff (`deep-diff-forge [--] <old> <new>`, two regular files), Rust syntax highlighting, keyboard and mouse TUI. Remaining: directory-pair diff, Git external-diff/difftool mode, automatic width-based layout and a stacked layout. |
| 3. Structural diff | Partial | Done: tree-sitter with the Rust grammar only, byte (`2 MiB`) and node (`200,000`) budgets and a cooperative time budget, token-level structural diff with reformat-only and best-effort moved-block detection (`structural <old> <new>`). Remaining: more languages, structural spans tied to hunks. |
| 4. Review intelligence graph | Partial | Done: deterministic file-level risk ranking with generated/vendored suppression and **27 signals** (13 `RiskSignal` including `diff_suppressed` + 14 `EvidenceSignal` including the 5 integrity signals `test_skipped`, `trivial_assert`, `stub_added`, `error_swallowed`, `panic_path_added`); dual-reader Rust hunk scanning (`rust_tokens` + 0.8.3 lexical floor), multi-section same-path merging, linear-time long-word and secret-prefix guards ([DDF-2026-003](advisories/DDF-2026-003.md)), quoted CI privilege parsing ([DDF-2026-005](advisories/DDF-2026-005.md)), GitLab and fine-grained GitHub tokens ([DDF-2026-007](advisories/DDF-2026-007.md)), canonical `rank.v0` byte form with `tool.scorer_sha256`, and `deep-diff-forge.diagnostics.v0` (`--diagnostics [--fail-on LIST]`) with structured repair ids. Remaining: hunk-level ranking, symbols, tests, owners, commands in the graph. |
| 5. Agent collaboration | Partial | Done: grounding and source classification, sanitizing, anchor validation (`deep-diff-forge-agent`); verified agent findings (`findings verify`, daemon `findings.verify`, MCP `verify_findings`, Python/Rust SDKs, `review --findings`, `claim_verified: false`); **9 read-only MCP tools** with unified `\u` hidden-character escaping; full agent hook loop (`agent {setup,doctor,check,verify-branch,policy-accept,hook}`) with state schema `deep-diff-forge.hook-state.v14`, RFC 2104 HMAC-SHA-256 keyed history, post-tool advice from `diagnostics.v0`, stateless fallback stop judging, single-parent commit bound-mode judging with forge-warden (verdict v2/v3), and `.git/deep-diff-forge/` project frontier ledger. Remaining: a persistent findings store; agent review requests. |
| 6. App surfaces | Partial | Done: TUI cockpit tested through key sequences (`tui/src/ui.rs`, `TestBackend`), its live loop (`tui/src/run.rs`), bare `review` in a pseudo-terminal (`cli/tests/review_tty.rs`), and macOS `/dev/tty` key reading (`crossterm` `use-dev-tty`). Remaining: desktop, web, IDE and forge adapters. |
| 7. Daemon | Partial | Done: Unix-socket JSON-RPC 2.0, **protocol 3** with **17 methods** (adding paged `diff.diagnostics` with `document_sha256`, `daemon.metrics` JSON/Prometheus textfile export + systemd/launchd service units, `findings.verify`), sessions, `engine.methods`, `0700`/`0600` permissions, `SO_PEERCRED`/`getpeereid` on both ends, `<socket>.lock`, parallel admission under 128 MiB in-flight cap, 80 MiB line cap, `--allow-repo`, graceful drain on `daemon stop`/signals, and `--log-format json`. Remaining: AST and line-index cache, subscriptions. |
| 8. Cluster and loom | Cluster partial, loom withdrawn | Done: `deep-diff-forge-cluster` with contiguous shards, join policies and a receipt, run by `--cluster`. Two dimensions run: patch and risk (`cluster-contract`). Withdrawn 2026-10-31: the `cluster` and `chain` subcommands (served by `--cluster` and shell composition), the semantic, agent, runtime, storage, history and presentation lanes, and the loom (`loom` refused with exit 2). |
| 9. Deployment spine | Done | CI (`ci.yml` + `codeql.yml`, 13 required checks up to 0.8.3; weekly `campaign.yml`); local 37-step replica gate (`scripts/ci_local.sh`, including `diagnostics contract`, `scripts/contract_matrix.sh`, `release-script self-test`); reproducible local Linux x86_64 release builds since 0.8.4 (`scripts/release_local.sh`, glibc 2.34 floor, signed `SHA256SUMS` and from 0.11.0 signed `RELEASE-MANIFEST.json`); signed tags on GitLab (place of release), Gitea and Forgejo; GitHub release-page mirror; 14 workspace crates published on crates.io (hold lifted 2026-11-23; release step from 0.10.0); `deploy status\|release\|doctor`; hostile daemon soak; PR `bench (base vs head)` comparison; council exit code 3 (`recorded_incomplete`) and [DDF-2026-004](advisories/DDF-2026-004.md) decision-journal recovery. |
| 10. Learning loop | Partial | Done: local-only strategy receipts (`learn record --stdin`), scoring and trust (`learn status`), library-only learners (`PlannerLearner`, `RankingWeights`, `AnnotationTrust`, `PromotionPolicy`); labelled evaluation corpus (`fixtures/eval/MANIFEST.json`, **73 cases** with **155 declared items** [130 `known_miss` + 25 `known_false_positive`], `eval`, `deep-diff-forge.eval.v0`); and 9-workload benchmarks (`bench`, `deep-diff-forge.bench.v0`, `scripts/bench_compare.py`). Remaining: nothing emits receipts automatically; `learn record` does not take `bench.v0` or `eval.v0`; no wiring of learned weights into ranking. See [LEARNING_LOOP.md](LEARNING_LOOP.md). |

Release and publication:

- **0.11.2** (2026-12-08) is a security release covering the fixes in [DDF-2026-013](advisories/DDF-2026-013.md).
  See the [release notes](release-notes/0.11.2.md) for repository reads, the hooks' scratch and
  environment, server roots, unread files at the gate and the council's sandbox. The owner's release
  run signs and verifies tag `v0.11.2` and pushes it to GitLab, Gitea and Forgejo.
- **0.11.1 is released** (the signed tag `v0.11.1`, 2026-11-30): two policies a stop and
  `agent policy-accept`, the fix of [DDF-2026-012](advisories/DDF-2026-012.md); the session's lock wherever
  its state is kept; the state directory that ignores itself; messages under long paths; the
  first green macOS run of the test suite. In its [release notes](release-notes/0.11.1.md),
  published as 0.11.0 was.
- **0.11.0 is released** (the signed tag `v0.11.0`, 2026-11-25): the agent loop (the document
  `deep-diff-forge.diagnostics.v0`, engine protocol 3, a stop that judges the project's frontier
  and one-parent commits in the judge's bound mode, one meaning for exit 7) and the fix of
  [DDF-2026-011](advisories/DDF-2026-011.md), in its [release notes](release-notes/0.11.0.md);
  published on GitLab, Gitea and Forgejo with a binary built locally for Linux x86_64 and its
  `RELEASE-MANIFEST.json` signed beside `SHA256SUMS`, its release page mirrored on GitHub and
  its crates on crates.io.
- **0.10.0 is released** (the signed tag `v0.10.0`): Git's header shapes as a list, six fixes
  for released versions and the cutover with forge-warden, in its
  [release notes](release-notes/0.10.0.md); published on GitLab, Gitea and Forgejo with a
  binary built locally for Linux x86_64, its release page mirrored on GitHub and its crates on
  crates.io.
- **0.9.0 is released** (the signed tag `v0.9.0`, 2026-11-18; the five integrity signals, the
  agent hooks, and the fixes of [DDF-2026-003](advisories/DDF-2026-003.md)), published on
  GitLab, Gitea and Forgejo with a binary built locally for Linux x86_64; its release page is
  mirrored on GitHub (2026-11-22) and its crates are on crates.io (2026-11-23).
- **0.8.4 is released** (the signed tag `v0.8.4`, 2026-11-17; the v0.8.3 rescore's G1 and G2 fix
  and the fix for Rust code the code view hid), published on GitLab, Gitea and Forgejo;
  binaries built locally for Linux x86_64; its release page is mirrored on GitHub since
  2026-11-22.
- **0.8.3 is tagged** (`v0.8.3`, 2026-11-11 UTC, signed, owner decision; the v0.8.2 rescore's F3 and F2
  fix, the submodule-mode fix and three dependency updates); 0.8.2 is `v0.8.2` (2026-11-10).
  Any later `v*` tag is the owner's decision. Published GitHub releases are v0.1.0, v0.2.0, v0.3.0, v0.4.0, v0.5.0, v0.6.0, v0.7.0, v0.8.0, v0.8.1, v0.8.2 and v0.8.3; v0.2.1 was never tagged.
- **crates.io:** the owner lifted the hold on 2026-11-23: 0.9.0's crates were published on 2026-11-23, and from 0.10.0 publishing is a step of the release.
  `release.yml`'s publish job, which runs only when the repository variable `DDF_CRATES_IO` is
  `open` (a configured token does not open it), is not used.

Production readiness: the last verdict (2026-11-18) found 0.9.0 not production-ready yet; none of
0.8.4 to 0.11.1 has had an independent rescore, and 0.11.1's mapping of every `SECURITY.md`
sentence to a test a plant turns red is not met ([evidence](../EVIDENCE.md)). The earlier dated
verdicts are in the [project history](release-notes/README.md#project-history) and
[PRODUCTION_READINESS.md](PRODUCTION_READINESS.md).

Residual risks (open):

1. ~~One engine mutex serializes daemon requests~~: closed. Requests run in parallel under a 128 MiB cap on the request bytes in flight, first come, first served.
2. ~~No peer-credential check on the socket~~: closed. The daemon drops a client of another user (`SO_PEERCRED`/`getpeereid`), and the CLI and SDKs refuse a daemon of another user.
3. ~~Git subprocesses have no time limit~~: closed. One deadline bounds every Git call of an acquisition, 120 s for the CLI and 30 s for `review.change` (`GitAcquireOptions::time_limit`).
4. ~~macOS tests run on schedule and dispatch only, not on pull requests~~: closed. They run on every pull request and are a required check.
5. ~~Two `daemon start`s can race in the window between probing and binding~~: closed. A start holds an exclusive lock on `<socket>.lock` from before the probe until the daemon exits.
6. ~~No TUI test harness beyond the headless probe~~: closed 2026-10-31 on Linux (the live loop and a pseudo-terminal run, phase 6). On macOS interactive `review` is unobserved (see below).
7. The council trial is not designed yet.

Fixed on 2026-10-28 (PRs #21 to #23): a text change hidden after a `GIT binary patch` body (now a
strict base85 grammar, else exit 4); gate containers run as the caller's uid and gid instead of
`--user=0:0`; quadratic metadata parsing (1M lines: 139 s to 0.20 s, measured); macOS
`SO_RCVTIMEO` `EINVAL`; a second `daemon start` orphaning the first (now `AddrInUse` when a live
daemon answers); responses over the 80 MiB line cap; an invalid learning receipt exiting 3 (now
4); `daemon --socket PATH health` misparsing; `--foreground` accepted outside `daemon start`.

## Open items for maintainers

Open for anyone who picks them up.

- **On hold (owner decision 2026-11-01): the launchd agent on a physical Mac.** No real Mac is
  available. CI covers a hosted macOS runner: the `macOS launchd agent` job loads
  `contrib/launchd/dev.deep-diff-forge.daemon.plist` with `scripts/launchd_smoke.sh`, and
  `macOS tests` runs the suite, including the pseudo-terminal `review` test. Still unobserved on
  real hardware: the agent across login, logout and sleep, and interactive `review` at a real
  macOS terminal. A maintainer with a Mac can close it by running both and recording the result
  in [`EVIDENCE.md`](../EVIDENCE.md).
- **Directory pairs and more languages** ([CONTRIBUTING](../CONTRIBUTING.md#open-problems-worth-owning)).

## Phase 0: Vocabulary and Contracts

- Define patch truth model.
- Define semantic twin model.
- Define review graph primitives.
- Define planner strategy and fallback reasons.
- Define CLI shape.
- Define API and IPC contracts.
- Define socket locations and daemon lifecycle.
- Define performance budgets and fallback taxonomy.
- Define Claude Code, Bash, JSON, JSONL, and exit-code contracts.
- Define chain, cluster, dimensional execution, and loom assimilation contracts.
- Ship bootstrap smoke commands: `--self-test`, `doctor`, `claude-code-contract`, `chain-contract`, `cluster-contract`, and `loom-contract`.

## Phase 1: Patch Baseline

- Parse unified patches.
- Render unified patches.
- Build side-by-side row projection.
- Preserve metadata: modes, renames, binary markers, no-newline lines.
- Add JSON output.
- Add Bash-safe `--stdin-patch`, `--json`, `--jsonl`, `--plain`, and `--exit-code`.
- Add `deep-diff-forge-pipeline` with ingest, plan, rank, and render stage contracts.

## Phase 2: Pager and Terminal Review

- Add CLI input modes for file pair, directory pair, stdin patch, and Git external diff.
- Add syntax highlighting.
- Add keyboard and mouse TUI navigation.
- Add responsive side-by-side/stacked/inline projections.

## Phase 3: Structural Diff

- Add tree-sitter registry.
- Add syntax fallback budget: bytes, parse errors, node count, elapsed time.
- Add structural spans synchronized to patch hunks.
- Add moved-block and reformat-aware matching.

## Phase 4: Review Intelligence Graph

- Rank files/hunks by risk.
- Attach symbols, tests, owners, comments, commands, and agent notes.
- Add generated/vendor detection.
- Add review state and decision export.

## Phase 5: Agent Collaboration

- Add annotation API.
- Add provenance model.
- Add agent review requests.
- Add grounded/ungrounded claim display.
- Add command/test evidence linking.

## Phase 6: App Surfaces

- TUI production hardening.
- Desktop/web renderer model.
- IDE integration adapters.
- Forge integration.

## Phase 7: Shared Cache Daemon

- Add optional Unix domain socket daemon.
- Add JSON-RPC session API.
- Add AST and line-index cache.
- Add multi-client subscriptions.
- Add secure socket ownership checks.

## Phase 8: Cluster And Loom

- Add `deep-diff-forge-cluster`.
- Add dimensional sharding and join policies.
- Add local parallel execution receipts.
- Add `deep-diff-forge-loom`.
- Add loom plan, fixture, gate, and receipt commands.
- Add loom-assisted feature assimilation workflow.

## Phase 9: Deployment Spine

- Add CI workflows.
- Add release packaging.
- Add deployment receipt generation.
- Add daemon smoke tests.
- Add GitHub release automation.
- Add GitLab mirror documentation and push gate.

## Phase 10: Learning Loop

- Add corpus manifest format.
- Add regression snapshot runner.
- Add benchmark receipts.
- Add planner outcome receipts.
- Add review graph ranking evaluation.
- Add annotation grounding evaluation.

## Status (2026-10-26)

The phases above are the original plan; this section records where the review
council stack stands. Measured evidence is in
[`EVIDENCE.md`](../EVIDENCE.md#review-council-and-ci-2026-10-26).

Done:

- **Staged merges:** stage A (PR #3, `88e1cc0`) and stage B (PR #4,
  `b50b3f0`) are merged into `main`.
- **Green CI:** `main` passes all five jobs at run 40274253094, including the
  real-Podman sandbox suite on a GitHub-hosted runner (Phase 9's CI workflow).
- **Gate sandbox:** the eight council gates run only in a rootless Podman
  container, as the operator's own uid
  ([gate sandbox](REVIEW_COUNCIL.md#gate-sandbox)).
- **Exemption oracle (v11, stage C, PR #5, `39005c5`):** only `#[cfg(test)]`
  may hide code from the diff-scoped mutation gate. Allow-listed code is checked
  by MIR, a direct build-script report and a fail-closed dep-info allow-list,
  under a stop rule ([r18–r22](REVIEW_COUNCIL.md#cfg-test-only-r18)).
- **CI platform:** every job runs on `ubuntu-24.04`, the image the Podman step
  was measured on, and the Node 20 actions moved to their Node 24 releases
  (stage D). Since 2026-10-27, CI runs on `ubuntu-26.04` (item 3 below).
- **Review interop:** Git acquisition (P1a), tuicr export (P1b) and the
  decision journal (P1c).

Remaining, in order:

1. **CLI contract, daemon parity, SDK and MCP**, as four slices, each gated like
   a council round:
   - **A. CLI contract v1 (implemented):** `envelope -- <command…>` gives every
     command one `ddf.result.v1` envelope without changing its own output.
     Also `schema`, `explain`, and one exit-code registry by family, guarded
     against README drift.
   - **B. Daemon parity (implemented: protocol 1):** `diff.compute` matches
     the CLI's review document, with a parity test; there is method discovery
     (`engine.methods`) and protocol negotiation. The remaining planned methods
     (subscriptions, projection, annotations, cache) stay planned.
   - **C. SDK (implemented):** the `deep-diff-forge-sdk` Rust facade, with
     signatures pinned by a compile-checked test (`cargo-semver-checks` waits for
     a published baseline); a stdlib Python client over the socket and over
     `deep-diff-forge rpc`; and `rpc` itself.
   - **D. MCP server (implemented):** `deep-diff-forge mcp` over stdio, dual-era
     (2026-07-28 and the legacy handshake). It has four read-only tools, with
     `review_patch` tested for parity with the CLI. No write tool exists; any
     future one must be opt-in.

   A comes first, then B and D together, then C. All four are implemented.
2. **GitLab `main` divergence:** done 2026-10-27. It was reconciled by merge
   (PR #18, merge commit `85a0e5d`); GitLab fast-forwarded `e689f9c..85a0e5d`.
   The 2026-06-23 logs are under `docs/history/2026-06-23-review-cockpit/`.
   The rule now: GitLab `main` is pushed only as a fast-forward of GitHub
   `main`, after a PR merges.
3. **Ubuntu 26:** done 2026-10-27. CI moved to `ubuntu-26.04` after a measured
   trial: rootless Podman 5.7.0 needed the same AppArmor user-namespace step as
   24.04, and all 12 sandbox probes were refused. The Linux release binary is
   still built on `ubuntu-24.04` for glibc compatibility.
4. **crates.io:** on hold until the codebase is production-ready and the
   repository documentation is current. (Lifted 2026-11-23: 0.9.0's crates were published on 2026-11-23, and from 0.10.0 publishing is a step of the release.)


## Deployment Link

- Framework: [Codebase Deployment Framework](DEPLOYMENT_FRAMEWORK.md)


## Review integration route

[Implementation status and delivery gates](RECOMMENDATION_INTEGRATION.md#remaining-module-routes). This route records planned and evaluation-dependent work without claiming it is implemented.
