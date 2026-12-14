# Deployment Evidence — L0 → L9 (… + Daemon + Release + Learning)

## Status 2026-12-08 (0.11.2 prepared for its tag)

**Kind:** append-only evidence log. Each section is dated or session-tagged and records what was measured then. Sections are not rewritten. Later sections correct earlier ones. This status block is the one exception: it is replaced when it goes stale (it said "Status 2026-10-31 (0.5.0)" until 2026-12-02 and named `v0.5.0` as the newest release, eleven tags (six minor versions) late).

**Current at 0.11.2 (prepared, not yet tagged):**

- The newest evidence is at the end of this file: [0.11.2 release preparation (2026-12-07)](#0112-release-preparation-2026-12-07) and, before it, [Council gate images measured on the owner's machine](#council-gate-images-measured-on-the-owners-machine) (moved there from `docs/REVIEW_COUNCIL.md`); before them, [0.11.1 release preparation (2026-11-28)](#0111-release-preparation-2026-11-28). 0.11.1 has no section written after its tag (`v0.11.1`, 2026-11-29); what it shipped is in [its release notes](docs/release-notes/0.11.1.md), and what 0.11.2 ships is in [its notes](docs/release-notes/0.11.2.md).
- Released versions are the tags `v0.1.0` to `v0.11.1` (`git tag`; `v0.11.2` is the owner's at the tag), each by owner decision; `v0.2.1` was never tagged. To v0.8.3 they were built and published by GitHub's release workflow; from 0.8.4 they are built on the owner's machine and published as [the release document](docs/RELEASE_AND_PUBLICATION.md) says.
- crates.io was on hold by owner decision until 2026-11-23, when the owner lifted the hold: 0.9.0's crates were published on 2026-11-23, and from 0.10.0 publishing is a step of the release ([release document](docs/RELEASE_AND_PUBLICATION.md)). That wording replaced the older "token-gated" wording in the L8 and L9 sections. A configured token alone publishes nothing: the publish job in `.github/workflows/release.yml` runs only on a `v*` tag **and** when the repository variable `DDF_CRATES_IO` is `open`. `deep-diff-forge deploy release` reported `crates.io blocked` up to 0.9.0 (measured with the binary); from 0.10.0 it reports every target `published`.
- The 2026-10-26 section ends with "Nothing is tagged or published". That refers to the council stack only. The `v0.1.0` and `v0.2.0` GitHub releases already existed.
- Test counts in older sections (568, 765, 794) are counts at that time and are not current.

Current docs: [release and publication](docs/RELEASE_AND_PUBLICATION.md), [review council](docs/REVIEW_COUNCIL.md), [deployment gap analysis](docs/DEPLOYMENT_GAP_ANALYSIS.md), [changelog](CHANGELOG.md).

## Live feature & capacity verification (S1008452)

`claim | warrant | evidence` — the release binary exercised end-to-end (real
process, exit codes + output asserted; not mocked). **0 product bugs found.** Full
report: `reports/LIVE_TEST_EVIDENCE_S1008452.md`.

- Quality gate | `[VBE]` | `check → clippy -D warnings → pedantic → test` clean;
  **794 tests / 0 failed**; fuzz harness compiles (`cargo check --manifest-path
  fuzz/Cargo.toml --bins` rc 0).
- CLI features + edge cases | `[VBE]` | **48/48** — meta (`--version`/`--help`/
  `--self-test`/`doctor`/`loom-contract`), `deploy status|release [--json]`, patch
  projections (`--json`/`--jsonl`/`--rank`/`--cluster`/`--layout {inline,side-by-side}`),
  `semantic`/`structural` (reformat-aware `"reformat_only": true`)/`highlight`,
  `review --probe`, `learn status [--json]`; bad layout → rc 2.
- L6 determinism | `[VBE]` | 5-file patch: `--parallel serial`==`auto`==`8`
  byte-identical ranked results; `--parallel 8` used 5 workers (clamped to files).
- Error/security contracts | `[VBE]` | malformed/truncated/bad-header patch → rc 4;
  empty → rc 0 `files:[]`; Trojan-Source `U+202E` + terminal `ESC` neutralized in
  body (inline) and path (summary); **C1/DEL escaped in `--json`/`--jsonl`**
  (S1008452 fix, fail-before/pass-after); `… | head` → rc 0 (no SIGPIPE panic).
- Daemon (UDS JSON-RPC) | `[VBE]` | live start, `0600` socket; CLI `health`/`status`;
  **9/9** RPC incl. `diff.plan`, `session.open→snapshot→close`, and wire error codes
  (`-32602`/`-32601`/`4`/`1`); CLI `stop` → exit 0, socket cleaned up. Hostile soak
  (`daemon_soak.py`) PASS.
- Privacy & SBOM | `[VBE]` | `privacy_probe.py` PASS (no source/path leak);
  regenerated SBOM content-identical to committed (100 pkgs / 185 rels; timestamp
  only).
- Honest-degraded | live fuzzing not run (cargo-fuzz absent; harness compiles +
  794 tests + hostile inputs + soak cover robustness); 64 MiB over-budget rejection
  is unit-tested, not re-exercised live.

## Supply-chain & fuzz hardening (S1008443 cont. → main `0d41ef2`)

`claim | warrant | evidence`

- CI/release supply-chain hardened | `[VBR]` | every GitHub Action pinned to a
  commit SHA (CI + release); release emits SLSA build-provenance attestations for
  the binary + sha256 + SBOM; SPDX SBOM (`sbom.spdx.json`) generated from
  `Cargo.lock`/`cargo metadata`, CI-gated and release-uploaded.
- Fuzz harness landed | `[VBR]`/`[VBE]` | `fuzz/` (cargo-fuzz) — `patch_parser`,
  `review_json`, `daemon_protocol`, `agent_annotation`; excluded from the
  publishable workspace (`Cargo.toml exclude = ["fuzz"]`); `cargo check
  --manifest-path fuzz/Cargo.toml --bins` is a CI gate (verified exit 0).
- Security probes wired | `[VBR]` | `scripts/security/{daemon_soak,privacy_probe,
  generate_spdx_sbom}.py` + `mutation_gate.sh`, exposed as `just security-*`.
- Regression tests added | `[VBE]` | JSON-RPC wire error-code guard
  (`protocol.rs`) + empty-input `--json` schema-snapshot / `--jsonl` zero-read
  (`cli` `security.rs`); all three live-confirmed passing.
- Doc accuracy | `[VBR]` | daemon `lib.rs` corrected from "thread-per-connection"
  to the true single-threaded sequential accept loop (matches `serve.rs`).
- Gate green | `[VBE]` | `check → clippy -D warnings → pedantic → test` clean;
  workspace **792 tests, 0 failed**; fuzz harness compiles. Production crate code
  unchanged from `9195c24`. Committed `0d41ef2`; `main` synced to both remotes.

## Zen bias-controlled re-review remediation (S1008443)

`claim | warrant | evidence` — 3 findings from Zen's re-review of `920ca59`, fixed
by FORGE builders (optimizer) then verified by three judges outside the build loop.

- F1 closing-`@@` enforced | `[VBE]` | `parse_hunk_header` requires the closer
  token; `@@ -1,1 +1,1 NOT_A_HUNK` → CLI exit 4 (was 0); valid forms (default
  counts, trailing section text) still accepted. Parser tests `hunk_header_*`.
- F2 explicit-socket fail-closed | `[VBE]` | `bind_explicit` — 0755 parent → daemon
  exit 6, dir stays 755 (was chmodded to 700); regular file / symlink at path →
  refused, victim intact; absent parent → created `0700`. Tests `explicit_bind_*`,
  `socket_location_at_*`, `resolve_explicit_*`.
- F3 bounded LRU sessions | `[VBR]` | `MAX_SESSIONS=64`, evict-before-insert; true
  min-tick evicted; reads refresh recency. Tests `sessions_are_bounded`,
  `session_count_never_exceeds_cap`, `lru_evicts_the_true_least_recently_used`.
- Independent judges | `[VBR]` | forge-security-architect PASS (no Critical/High
  regression, no new fail-open, no `unsafe`/silent-swallow); forge-tester PASS
  (genuine fail-before/pass-after on the core fixes); agent-claim-verifier VERIFIED
  CLEAN 4/4 (conf 0.97).
- Gate green | `[VBE]` | `just gate-release` exit 0 (fmt → check → clippy →
  pedantic → test → contracts → docs); workspace **789 tests, 0 failed** (765 + 24).
  Diff = `parser.rs`, `daemon/serve.rs`, `daemon/handler.rs` only.

## L9 Learning (local-only loop; v0.2.0 crates.io-publishable cut)

`claim | warrant | evidence`

- Learning loop code | `[VBR]` | `deep-diff-forge-learning` (9 modules):
  `receipt` (`StrategyReceipt` — hashes/counts/timings only, no path/source),
  `store` (XDG local-only JSONL, fail-soft, pure `resolve_learning_dir`),
  `score` (per-strategy scores + `TrustPolicy::earns_trust`), `planner`/`ranking`/
  `annotation` (the three spec learning units), `promote` (explainable gate),
  `error`, `util` (FNV-1a redaction). `#![forbid(unsafe_code)]`.
- Privacy by construction | `[VBR]` | `StrategyReceipt` has no path/source field;
  `receipt::tests::json_never_contains_a_path`; `redacted_id` is non-reversible.
- Safety invariants | `[VBR]` | annotation source stays `Untrusted` without
  grounded wins (`annotation::tests::ungrounded_acceptances_never_build_trust`);
  promotion blocks on any failed rule and lists every reason
  (`promote::tests::all_reasons_accumulated_not_short_circuited`).
- CLI surface | `[VBE]` | `learn status [--json]` (`deep-diff-forge.learning.v0`)
  + `learn record --stdin` round-trip live-proven; `deploy status` → `L9
  (Learning)`.
- Broken-pipe fix | `[VBE]` | bulk output routed through `emit`/`emitln!`;
  `… --stdin-patch --json | head -1; echo $?` → **0** (was 101). L1-era open
  finding resolved, std-only, no `unsafe`.
- Publish-readiness | `[VBE]` | `cargo publish --dry-run -p deep-diff-forge-core`
  and `-p deep-diff-forge-learning` both package + verify + reach "Uploading …
  aborting upload due to dry run"; manifests inherit version + internal deps via
  `[workspace.package]` + `[workspace.dependencies]`; `core`/`cli` gained the
  mandatory `description`.
- Gate green | `[VBE]` | `check → clippy -D warnings → pedantic → test → docs`
  clean; **765 tests passed, 0 failed**; `cargo fmt --check` exit 0; `cargo deny
  check` + strict `cargo audit` clean.
- Security hardened (S1008412) | `[VBE]` | 8-dimension STRIDE review + independent
  verify → 17 confirmed findings (4 MED / 12 LOW / 1 INFO; **0 Critical/High**),
  all remediated with fail-before/pass-after tests: terminal-escape injection
  (`core::display_safe` wired at every human renderer; 5 e2e regression tests),
  read-cap DoS guards, daemon panic-isolation + read-timeout + size-bound +
  symlink-reject + no-`/tmp`-fallback, owner-private learning store, fail-closed
  agent trust, workspace-`forbid(unsafe)`, pinned tree-sitter, CI+release
  cargo-audit gate, `SECURITY.md`. Detail: `reports/security/` (+ register JSON).

The one genuine wall is unchanged: **crates.io upload** needs a
`CARGO_REGISTRY_TOKEN` (an irreversible, yank-only act I cannot self-authorize).
The workspace is now dry-run-verified publish-ready; the release workflow publishes
all 12 crates in dependency order once the token is configured. Until then the
target is reported `blocked`, never faked.

## L8 Release (tagged release; crates.io token-gated)

`claim | warrant | evidence`

- Release-automation code | `[VBR]` | `core::release` (`TargetState`,
  `ReleaseTarget`, `ReleasePlan` — independent per-target states) + CLI
  `deploy release [--json]` (`deep-diff-forge.release.v0`).
- Release infrastructure | `[VBR]` | `release.yml` (tag-triggered build matrix →
  binary + sha256 + GitHub Release upload; token-gated crates.io publish job in
  dependency order), `CHANGELOG.md`, dual `LICENSE-MIT` + `LICENSE-APACHE`.
- Tagged release cut | `[VBE]` | `v0.1.0` tagged and pushed to both remotes;
  GitHub Release created with the linux binary + checksum.
- Honest per-target posture | `[VBE]` | `deploy release --json` →
  github/gitlab/github-release `published`, **crates.io `blocked`**,
  `fully_published: false`, `pending: ["crates.io"]`.
- Gate green | `[VBE]` | `just gate-feature` exit 0; **568 tests passed, 0
  failed**; cargo-deny clean. `deploy status` → `L8 (Release)`.

The one genuine wall: **crates.io publication** needs a `CARGO_REGISTRY_TOKEN`
(no token present — `cargo publish` is an irreversible, yank-only act I cannot
self-authorize). The release workflow performs it automatically once the token
is configured as a repository secret; until then the target is reported
`blocked`, never faked.

## L7 Daemon (continuation, std-first UDS)

`claim | warrant | evidence`

- `deep-diff-forge-daemon` crate shipped | `[VBR]` | UDS JSON-RPC 2.0 server,
  std-first (`std::os::unix::net`, thread-free single-accept loop, no `tokio`)
  with `serde_json` for framing. Methods: `engine.initialize`, `daemon.health`,
  `daemon.status`, `daemon.shutdown`, `diff.plan`, `session.open|snapshot|close`.
- Socket security | `[VBR]`/`[VBE]` | runtime dir created `0700` + validated
  (rejects group/world-accessible dirs), socket `0600`, stale sockets replaced;
  asserted by `bind_secure` tests reading back the real modes.
- Real socket round-trip tested, not mocked | `[VBE]` | `UnixStream::pair`
  covers `handle_connection`; a live `run_server` thread + `request` client
  cover the full accept loop incl. `diff.plan` over the socket and graceful
  shutdown. Only the long-running CLI `daemon start` invocation is the boundary.
- CLI: `daemon {path|start [--foreground]|health|status|stop} [--socket]` |
  `[VBE]` | live lifecycle: started → socket appeared → `daemon health` returned
  `{"status":"ok","pid":…,"protocol":0}` → `daemon stop` → `{"stopping":true}`
  → server exited rc=0.
- Gate green | `[VBE]` | `just gate-feature` exit 0; **553 tests passed, 0
  failed**; daemon crate carries **57 tests** (>50). cargo-deny clean
  (serde/serde_json maintained — no new advisory).
- `deploy status` reports `L7 (Daemon)` | `[VBE]`.

With L7, **all engine layers L0-L7 are implemented.** The remaining rungs are
not engineering gaps: L8 Release is credential-gated (crates.io / GitHub
Releases / GitLab — irreversible outward acts), and L9 Learning needs runtime
telemetry from a deployed daemon.

Honest scope: the daemon serves connections sequentially (one accept loop); a
thread-per-connection or `tokio` multi-client upgrade is deferred until a
measured need (the framework's "std first, async only with benefit" rule).
uid-ownership verification is approximated by the `0700` mode check (strict
getuid needs `libc`); documented, not silently skipped.

## L6 Cluster (continuation, near-zero-dep)

`claim | warrant | evidence`

- `deep-diff-forge-cluster` crate shipped | `[VBR]` | bounded parallel scheduler
  on std `thread::scope` (no external dep, no `unsafe`): deterministic contiguous
  sharding, `run_lane`, `run_risk_cluster`, `apply_join` over `JoinPolicy`, and a
  structured `ClusterReceipt`.
- **Determinism under parallelism** (the defining L6 guarantee) | `[VBE]` |
  `--cluster --parallel serial` and `--parallel 8` produced **identical** ranked
  JSON; in-crate tests assert serial == Fixed(n) == Auto for 40–200 files.
- CLI: `--stdin-patch --cluster [--parallel serial|auto|N] [--json]`
  (`deep-diff-forge.cluster.v0` with receipt) | `[VBE]` | live human + JSON.
- Gate green | `[VBE]` | `just gate-feature` exit 0; **491 tests passed, 0
  failed**; cluster crate carries **52 tests** (>50). cargo-deny clean.
- `deploy status` reports `L6 (Cluster)` | `[VBE]`.

Honest scope: lanes run the patch+risk dimensions today (the layers with data
from a bare patch); semantic/history lanes join in once the Git-input wave
feeds file bytes. Replay manifests are noted as future; the receipt ships now.

## L5 Review (three sub-waves)

`claim | warrant | evidence`

- **L5a graph** (`cb017be`) | `[VBR]`/`[VBE]` | `deep-diff-forge-graph` —
  deterministic, explainable risk ranking from patch facts; `--stdin-patch
  --rank [--json]` (`deep-diff-forge.rank.v0`). 54 tests. Live: ranked this
  repo's own diff, `core/src/lib.rs` (public API) first.
- **L5b agent** (`5f85a47`) | `[VBR]` | `deep-diff-forge-agent` — grounding
  classification (evidence necessary; no-evidence ⇒ Ungrounded), source
  inference, body sanitization, anchor validation, reviewer-owned resolution
  (never auto-resolves). 50 tests. Library for the TUI/daemon.
- **L5c TUI** | `[VBE]` | `deep-diff-forge-tui` (ratatui 0.29 + crossterm 0.28)
  — pure tested state model + crossterm key-mapping + ratatui render exercised
  headlessly via `TestBackend`; `review [--probe]`. 50 tests. Live: `review
  --probe` rendered a full ranked sidebar + detail frame.
- Gate green | `[VBE]` | `just gate-feature` exit 0; **437 tests passed, 0
  failed**; each L5 crate ≥50.
- Supply-chain gate caught a real transitive advisory | `[VBE]` | ratatui pulls
  `paste 1.0.15` (unmaintained, RUSTSEC-2024-0436, not a vulnerability); handled
  with a documented scoped `ignore` in `deny.toml`; `cargo deny check` →
  advisories/bans/licenses/sources ok.
- `deploy status` reports `L5 (Review)` | `[VBE]`.

### Known limitation (honest-degraded)

- **SIGPIPE / broken-pipe:** the CLI uses `println!`, which panics (exit 101)
  if a downstream consumer closes the pipe early (e.g. `… | head`). This is
  pre-existing CLI-wide (since L1), not L5-specific, and does not corrupt or
  truncate emitted output. A dedicated hardening pass should reset the SIGPIPE
  disposition or route bulk output through a broken-pipe-tolerant writer; it is
  tracked rather than rushed mid-wave. The interactive `review` TUI is
  unaffected (it owns the terminal).
- The live interactive `review` loop (`run`) needs a real TTY and is the single
  untested boundary; all logic lives in the tested state model + `--probe`.
  (Superseded 2026-10-31; see the `[Unreleased]` CHANGELOG entry on the live loop.)

## L4 Semantic (continuation, first heavy-dependency wave)

`claim | warrant | evidence`

- `deep-diff-forge-syntax` crate shipped | `[VBR]` | tree-sitter language
  detection, budgeted parse (byte + node budgets → explicit `FallbackReason`),
  top-level symbol extraction, `enclosing_symbol`. Time-budget enforcement is
  honestly deferred (not reported as a fallback).
- First external deps introduced under policy | `[VBE]` | `tree-sitter 0.25` +
  `tree-sitter-rust 0.24` fetched and C-compiled (cc) cleanly; `cargo deny
  check` → `advisories ok, bans ok, licenses ok, sources ok`. Internal path
  deps carry `version = "0.1.0"` (publishable-workspace pattern).
- CLI: `semantic <path> [--json]` | `[VBE]` | emits `deep-diff-forge.semantic.v0`;
  on `crates/deep-diff-forge-core/src/deploy.rs` it correctly identified
  MaturityLevel/GateState/GateResult/DeploymentStatus (enum/impl/struct) + the
  tests module with line ranges.
- Shared `core::json_escape` | `[VBR]` | one canonical RFC-8259 escaper added to
  core (was the 4th place needing it).
- Gate green | `[VBE]` | `just gate-feature` exit 0; **276 tests passed, 0
  failed**; `deep-diff-forge-syntax` carries **51 tests** (>50 bar).
- `deploy status` now reports `L4 (Semantic)` | `[VBE]`.

Honest-degraded: full patch↔symbol join (mapping a hunk to its enclosing symbol
in a diff) needs file bytes the bare `--stdin-patch` lacks — it is the Git-input
wave's job; `enclosing_symbol` is the ready building block. The `semantic`
command proves the layer live on whole files.

## Deployment-Spine Hardening (closes gap-analysis P0s, zero-touch)

`claim | warrant | evidence`

- Typed deployment vocabulary in `core` | `[VBR]` | `deploy.rs`:
  `MaturityLevel`, `GateState`, `GateResult`, `DeploymentStatus` (gap analysis
  §3 "add receipt structs in core").
- `deep-diff-forge deploy status [--json]` | `[VBE]` | emits
  `deep-diff-forge.deployment-status.v0` with maturity + gate stack + external
  observers (gap analysis §2/§9 "deploy status --json").
- GitHub Actions CI | `[VBR]` | `.github/workflows/ci.yml` runs the full gate
  ladder + contracts + `deploy status` + a cargo-deny supply-chain job (gap
  analysis §4). Honest caveat: cannot be executed locally (no runner); YAML uses
  only static `run:` commands (no untrusted-input interpolation).
- Supply-chain policy | `[VBR]` | `deny.toml` (licenses/advisories/bans/sources)
  guards the future tree-sitter/TUI/async waves before heavy deps arrive (gap
  analysis §6 / P1, "MSRV + cargo-deny + cargo-audit before parser expansion";
  MSRV is `rust-version = 1.85` in the workspace manifest).
- Gate green | `[VBE]` | `just gate-feature` exit 0; **213 tests passed, 0
  failed**.

## L3 Pipeline (continuation, zero-touch)

`claim | warrant | evidence`

- `deep-diff-forge-pipeline` crate shipped | `[VBR]` | `ChainStage` trait +
  `Pipeline` runner + `PipelineData`/`PipelineError` envelope; `IngestStage`
  (raw patch → model) and `RenderStage` (model → json/jsonl/inline/side-by-side).
- `--jsonl` streaming wired through the REAL runner | `[VBR]` | CLI
  `run_jsonl_pipeline` builds `Pipeline::new().with(IngestStage).with(RenderStage::jsonl())`
  — the pipeline is load-bearing in the binary, not just unit-tested.
- Gate green | `[VBE]` | `just gate-feature` exit 0; **194 tests passed, 0
  failed**; pipeline crate carries **53 tests** (>50 bar).
- Proven live | `[VBE]` | `git diff HEAD | deep-diff-forge --stdin-patch --jsonl`
  emitted one valid `diff.file` JSON event per file with correct +/- counts.
- Strict-Bash safe | `[VBR]` | stages return typed `PipelineError`, never panic;
  malformed input → exit 4 with clean stdout.

The L2 record follows.

---

# Deployment Evidence — L0 → L2 (Patch + Projection Spine)

## L2 Projection (continuation, zero-touch)

`claim | warrant | evidence`

- `deep-diff-forge-projection` crate shipped | `[VBR]` | inline + side-by-side
  renderer-neutral row builders + text renderers; reads the model, never mutates
  patch truth.
- CLI extended | `[VBR]` | `--stdin-patch --layout inline|side-by-side`;
  unknown layout exits 2.
- Gate green | `[VBE]` | `just gate-feature` exit 0; **138 tests passed, 0
  failed** workspace-wide; projection crate carries **53 tests** (>50 bar).
- Proven live | `[VBE]` | both layouts rendered `fixtures/patch/basic.patch`
  with aligned line numbers/gutter; `--layout zigzag` → exit 2.
- Cross-surface consistency fix | `[VBR]` | status labels unified to snake_case
  (`binary_changed`, `type_changed`) across JSON and projection (was
  `{:?}.to_lowercase()` → `binarychanged`).

The L1 record follows.

---

# Deployment Evidence — L0 → L1 Patch Spine

This file is the sealed evidence record for the deployment that took
Deep-Diff-Forge from **L0 Bootstrap** to **L1 Patch** maturity, per the
[Codebase Deployment Framework](docs/DEPLOYMENT_FRAMEWORK.md). Findings lead;
every claim carries a warrant (`[VBR]` verified by reading, `[VBE]` verified by
execution) per [Agentic Rust Coder V4](docs/AGENTIC_RUST_CODER_V4.md).

## What shipped

The keystone the framework specified across eight docs but had never coded: the
canonical patch parser. Patch truth is upstream of every other feature
(Module Structure Plan, design rule 2), so this is the correct L1 wave.

- New crate `deep-diff-forge-patch` (`crates/deep-diff-forge-patch/`):
  - `parse` / `parse_with` — unified + Git-format patch → stable `core` model.
  - `render_unified` — apply-able patch back from the model (model-stable).
  - `to_json` — `deep-diff-forge.review.v0` JSON projection (hand-rolled, zero deps).
  - Typed, non-panicking `PatchParseError`; byte-budget trust-boundary guard.
- CLI contract: `deep-diff-forge --stdin-patch [--json]`
  (exit 3 = input read failure, exit 4 = patch parse failure).
- Fixture corpus at `fixtures/patch/` (basic, new-file, delete, rename, binary,
  no-newline).

## Gate evidence (`just gate-feature`)

`claim | warrant | evidence`

- Format clean | `[VBE]` | `cargo fmt --all --check` exit 0.
- Compile clean | `[VBE]` | `cargo check --workspace` Finished.
- Lint clean | `[VBE]` | `cargo clippy --workspace --all-targets -- -D warnings` exit 0.
- Pedantic clean | `[VBE]` | `cargo clippy ... -W clippy::pedantic` exit 0 (no suppressions).
- Tests pass | `[VBE]` | `cargo test --workspace --locked` — **85 passed, 0 failed**:
  - `deep-diff-forge-patch` lib: 61
  - `deep-diff-forge-patch` integration (`tests/fixtures.rs`): 9
  - `deep-diff-forge-patch` integration (`tests/round_trip.rs`): 7
  - `deep-diff-forge-cli` integration (`tests/stdin_patch.rs`): 8
  - `deep-diff-forge-core`, `deep-diff-forge-cli` unit: 0 (still bootstrap)
- Contract probes pass | `[VBE]` | `--self-test`, `doctor`, and the four
  `*-contract` probes all run with exit 0.
- Whole gate green | `[VBE]` | `just gate-feature` exit 0.

The `deep-diff-forge-patch` crate carries **77 meaningful tests** (61 + 9 + 7),
clearing the Testing Gold Standard's 50-test floor for a production crate.
`core` and `cli` remain explicitly bootstrap (smoke-only) and are not yet
release-eligible.

## Proof on real, imperfect input (not just fixtures)

`claim | warrant | evidence`

- Parses this repo's own live `git diff` | `[VBE]` |
  `git diff HEAD | deep-diff-forge --stdin-patch` reported 3 files changed with
  correct +/- counts, including the new CLI code under deployment.
- Emits valid anchored JSON with correct escaping | `[VBE]` | `--stdin-patch
  --json` produced `review.v0` with per-line `old_line`/`new_line` anchors and
  a backslash-escaped `"../deep-diff-forge-core"` path.
- Exit-code contract holds, stdout stays clean on error | `[VBE]` | a stray
  body line produced `EXIT=4` with the diagnostic on stderr and empty stdout.
- Parses a freshly generated real `git diff` | `[VBE]` | round-trip against a
  throwaway git repo parsed to `modified f.txt (+1 -1, 1 hunks)`.

## Honest-degraded notes

- **No habitat engine seal.** WFE (:8142), LCM (:8200), and the no-mistakes
  membrane are habitat services, not dependencies of this standalone repo (the
  framework's "adopt the pattern, not the dependency" rule). The authoritative
  seal here is the green `gate-feature` plus the repo's own
  `reports/deployments/` receipt — reported as-is, not dressed as an LCM
  convergence receipt.
- **Render is model-stable, not byte-identical.** It does not reconstruct the
  `\ No newline at end of file` marker (the model does not anchor it; emitting
  it in the header would break apply-ability). Round-trip equality is asserted
  for content; the marker limitation is documented and tested explicitly.
- **JSON is hand-rolled.** Zero external dependencies were added (serde is not
  in the offline cache and the workspace is intentionally dependency-free at
  L1). serde is the planned upgrade when the projection crate lands.
- **GitLab mirror remains blocked** (pre-existing; see
  `docs/RELEASE_AND_PUBLICATION.md`). GitHub is the live remote.

## What remains (next waves)

- L1 hardening: parser fuzz target (`fuzz/`), word/region strategies.
- L0 gap-analysis P0s still open: typed `DeploymentReceipt`/`GateResult` in
  `core`, `deep-diff-forge deploy status --json`, GitHub Actions CI.
- L2 Projection: inline/side-by-side/stacked renderers consuming this model.

## Deployment Link

- Framework: [Codebase Deployment Framework](docs/DEPLOYMENT_FRAMEWORK.md)

## Security + Quality Hardening (S1009000 — bug hunt seal)

Systematic bug-hunt loop: false-positive verifier → fix → verify → repeat. Gate: **930 tests / 0 failed** (was 927 — 3 new regression tests added). Full `check → clippy -D warnings → pedantic → test` green.

| Finding | Severity | Fix | Regression test |
|---|---|---|---|
| FINDING-001: TUI note-box title escape injection | HIGH | `display_safe()` wraps anchor path at `diffview.rs:470` | `note_box_title_escapes_malicious_anchor_path` |
| FINDING-002: Recursive `count_errors` stack overflow | MEDIUM | Iterative `TreeCursor` DFS at `analyze.rs:110` | `count_errors_iterative_does_not_overflow_on_deeply_nested_source` |
| OPEN-006: No clippy restriction lints | LOW | `[workspace.lints.clippy]` `unwrap_in_result`+`panic_in_result_fn` = deny | Lint enforcement (+ fixed `handler.rs:236` `.expect()` → `?`) |
| OPEN-007: SBOM gate regenerates-not-verifies | LOW | `ci.yml` now diffs regen vs `git show HEAD:sbom.spdx.json`; JSON timestamp strip | Verified end-to-end in-session |
| OPEN-001 (FALSE POSITIVE): DEL/C1 in `--json`/`--jsonl` | — | Already closed in v0.2.0 (S1008452); source-confirmed FP | — |

Verifier result (agent-claim-verifier): FIX-1/2/3 **CONFIRMED** at source + execution. FIX-4 initially PARTIAL (tag-value regex against JSON payload — fixed in-session); final regex `"created":\s*"[^"]*"` verified correct.

## Security + Quality Hardening Round 3 (S1009000 — third-pass bug hunt)

Gate: **935 tests / 0 failed** (was 933). Hunter: forge-security-architect. 0 Critical/High — convergence seal: **PASS**.

| Finding | Severity | Fix | Regression test |
|---|---|---|---|
| FINDING-R3-1: run_lane worker-panic silent swallow | LOW | `scheduler.rs:85` `unwrap_or_default()` → `resume_unwind(payload)` — honest abort over fabricated partial coverage | Structural test: `run_lane_parallel_returns_input_order` still holds; panic propagation design-verified |
| FINDING-R3-2: SYSTEM_AGENT_ID ingestion guard doc-only | INFO | `store.rs`: `add_untrusted()` entry point downgrades `SYSTEM_AGENT_ID` → empty agent id before ingestion; `add()` reserved for trusted internal callers | `add_untrusted_downgrades_system_agent_id_to_agent` + `add_untrusted_accepts_normal_agent_annotations_unchanged` |
| FINDING-R3-3: RUSTSEC-2026-0002 (lru) undated accept | INFO | `deny.toml`: scoped existing comment with 2026-09-01 mandatory review date | Supply-chain governance note |

Also closed (INFO doc-only, committed separately):
- FINDING-3: FNV-1a "non-reversible" overclaim → "opaque" / "brute-force impractical for typical paths" + HMAC note
- FINDING-7: `ensure_runtime_dir` ancestor security assumption now explicitly documented

## Security + Quality Hardening Round 2 (S1009000 — second-pass bug hunt)

Five additional fixes after the adversarial security audit and OPEN-003/OPEN-002 explorer findings. Gate: **933 tests / 0 failed** (was 932). Full `check → clippy -D warnings → pedantic → test` green.

| Finding | Severity | Fix | Regression test |
|---|---|---|---|
| OPEN-002: Same-UID daemon DoS (head-of-line blocking) | MEDIUM | Thread-per-connection: `serve.rs::run_server` uses `Arc<Mutex<Engine>>` + `std::thread::spawn` per connection; shutdown self-connect wakeup | Existing connection tests pass; behaviour verified |
| OPEN-003: Spaced-path tokenization | LOW | `parser.rs::start_git_file` uses `rfind(" b/")` instead of `split_whitespace()` | `spaced_path_git_header_is_parsed_correctly` + `spaced_path_multiple_spaces_in_filename` |
| FINDING-2: tokenize/highlight bypass byte budget | LOW | `structural.rs::tokenize` + `highlight.rs::highlight_rust` both guard on `DEFAULT_BYTE_BUDGET` before parse | Byte-budget enforcement tested via existing analyze tests |
| FINDING-4: TUI terminal not restored on panic | LOW | `run.rs` adds `TerminalGuard { armed }` with Drop; disarmed on normal exit, fires on panic unwind | No TTY in test environment; design verified by inspection |
| FINDING-5: `--parallel 65535` spawns runaway threads | LOW | `scheduler.rs::resolve_workers` caps `Fixed(n)` at `cpu_count × 4` | `fixed_parallelism_capped_at_cpu_multiple` |

Verifier result: agent-claim-verifier **5/5 CONFIRMED** at source + Fix B tests executed green.

<!-- CODEX_PI_HARNESS_S1008820_BACKLINK_START -->

## Codex Pi Harness backlink (S1008820)

This document is linked into the Codex Pi Harness v5 plan.

- Plan: `ai_docs/CODEX_PI_HARNESS_PLAN_S1008820.md`
- Workspace plan: `meta-plans/PLAN_codex_pi_harness_S1008820.md`
- BIDI map: `ai_docs/CODEX_PI_HARNESS_BIDI_LINK_MAP_S1008820.md`
- Status: plan/gate only; build not armed.

<!-- CODEX_PI_HARNESS_S1008820_BACKLINK_END -->

<a id="review-council-and-ci-2026-10-26"></a>

## Review council and CI (2026-10-26)

Measured by the operator unless labelled otherwise. Model reports are inputs to
triage, not evidence. Design and per-round history:
[`docs/REVIEW_COUNCIL.md`](docs/REVIEW_COUNCIL.md).

### main CI

- **Green at run [40274253094](https://github.com/Louranicas/deep-diff-forge/actions/runs/40274253094)**
  `[measured]`, on the stage B merge (`b50b3f0`): secret scan (9 s), declared
  Rust 1.88 compatibility (30 s), deploy gate-feature (2 m 0 s), supply chain
  audit (5 m 25 s), and review controller mutation and fuzz evidence
  (32 m 7 s). This is the first green `main` since 2026-06.
- The evidence job builds the gate image on the GitHub-hosted `ubuntu-latest`
  runner and runs the **real-Podman planted-breach suite** there `[measured]`.
  Getting there took three fixes, each found in a hosted run's logs:
  `DDF_COUNCIL_PODMAN` unset; the sandbox running as the image's uid 1000
  instead of the runner's 1001 (`e075e00`); and a probe-verdict parsing race
  (run 40268250417, fixed in `110c2ad`).
- Run annotations `[measured]` warn that Node 20 actions are deprecated
  (`actions/checkout` is forced onto Node 24) and that `ubuntu-latest` migrates
  to Ubuntu 26 from 2026-10-19. Neither fails the run; both are open.

### Council runs r12–r17

Each run reviewed a pinned worktree with gate image `:20261026a` (r12–r16),
`:20261026b` (r17) or `:20261026c` (`8f4ea620`, r18). Source: the vault triage
notes `Reviews/Council r12–r17 Triage 2026-10-26`.

| Run | ID | Reviewed | Reports | Gates | Mutation | Notes |
| --- | --- | --- | --- | --- | --- | --- |
| r12 | `8e3b0abb` | `bec1a49..049955a` | 5/6 independent | 8/8 | passed | `architecture-claude` rejected for a fabricated citation (lines 0–0); challenge round not started. First real oracle run: 16/16 mutated functions in production spans, 7 hidden functions all tests |
| r13 | `5fc1d260` | `bec1a49..c0c0d6a` | 12/12 | 8/8 | 82: 81 caught, 1 unviable, 0 missed | 1,175 tests; fuzz about 10 M runs; oracle: 20 hidden functions, MIR unchanged, control moved |
| r14 | `278bbc34` | `c0c0d6a..4ccaf10` | 12/12 | 8/8 | 76/76 caught | 1,177 tests; oracle v3: 20 hidden functions, 5 builds, reproducible |
| r15 | `43066928` | `4ccaf10..1ff04ff` | 12/12 | 8/8 | 76/76 caught | First mutation job with `--emit=link,mir`: 15 m 41 s against 13 m 49 s in r14 for the same 76 mutants |
| r16 | `2a569cea` | `1ff04ff..9d38f43` | 12/12 | 8/8 | 8/8 caught | Oracle v5: 1 hidden function, 17 builds, all five configurations built |
| r17 | `8a35a3d1` | `1ff04ff..a2b362e` | 12/12 | 7/8 | refused before any job | The oracle could not list the scope: cargo-mutants rejected the sealed diff ("hunks not in order or overlap"), exposing the touching-hunks defect latent since r10 |

| r18 | `f2baaa43` | `a2b362e..e45aad0` | 11/12 | 7/8 | refused before its job | The oracle **falsely refused** DDF's own `#[cfg(test)]` code: rustc's incremental reuse after an edit-and-restore duplicated allocations in unchanged MIR (measured). The Codex falsifier challenge was refused by the provider's cybersecurity safeguard |
| r19 | `4946f232` | `e45aad0..d3498a1` | 12/12 | 8/8 | 12/12 caught | Oracle v8: 2 hidden functions passed in 10 builds |
| r20 | `0fd3cac8` | `d3498a1..36d5e7c` | 12/12 | 8/8 | 7/7 caught | Consensus: the v9 dep-info check failed open (measured: every build script skipped) |
| r21 | `b3aa0f3c` | `36d5e7c..1f9dbc0` | 12/12 | 7/7 evidence | no mutants (no Rust in scope changed: unmeasured, not passed) | No HIGH findings; consensus MEDIUMs fixed in r22 |

Every finding the councils reached consensus on was fixed on the following
round's branch and re-reviewed through r21; r22's MEDIUM fixes merged under
the oracle's stop rule (see `docs/REVIEW_COUNCIL.md`, r21–r22).

### Exemption oracle (v7, `e45aad0`)

- **Strict exactness** `[measured]`: a bare top-level `#[test]`, a
  feature-conditional `use m::test` and `#[cfg(any(test))]` are refused with
  0 builds; a genuine `#[cfg(test)]` test passes.
- **Attack catalogue** `[measured]`: every route is refused; all but the
  build-script `cfg(test)` route are refused with 0 builds, and that one is
  caught by the build check.
- **DDF's own review package** `[measured]`: 38 hidden functions, all under
  `#[cfg(test)]`, pass in 10 builds and 100 s, with controls moving in both the
  gate and release configurations.
- **Mutation rehearsal** `[measured]`: 27/27 caught.
- **Real Podman** on `:20261026c` (`8f4ea620`) `[measured]`: the planted-breach
  suite passes. The suite fails unless each of its 12 probes reports a refusal
  exactly once.
- **Residual** `[inferred]`: a build script or proc macro that keys
  `cfg(test)` or its output to a configuration other than gate and release, or
  that detects the oracle. Path-qualified test attributes (`#[tokio::test]`),
  bare `#[test]` outside `#[cfg(test)]`, and `unsafe fn` in scope are refused
  by design.

### Exemption oracle (v11, `e658a0c`)

- **DDF's own review package** `[measured]`: 40 hidden functions, all under
  `#[cfg(test)]`, pass in 12 builds and 127 s in the gate image. Every non-test
  unit, including every registry build script, has a dep-info rule naming its
  own output, with all inputs present and within its allow-list.
- **Incremental history** `[measured]`: with incremental reuse, a rebuild after
  the control's edit-and-restore differed from the first build; without it,
  equal. v8 onwards removes incremental state before each build and treats drift
  as inconclusive.
- **Real Podman** `[measured]`:
  - a build script's `cfg(test)` is refused from cargo's own report in 2 builds;
  - a binary `include!`ing a `#[cfg(test)]` module file is refused by the MIR
    comparison;
  - the same through `/src` was not refused by v8 and is refused by v9 onwards
    from dep-info.
- **Stop rule** `[inferred]`: run-time behaviour of build scripts and proc
  macros (reading, copying, symlinks, generating code, detecting the job) is
  one residual class. For path packages it is in the reviewed diff; for
  dependencies, the supply-chain gate governs it.

### Staged merges

`release/stage-a` merged as `88e1cc0` (PR #3) and `release/stage-b` as
`b50b3f0` (PR #4) and `release/stage-c` as `39005c5` (PR #5), all as merge
commits, each after all five required checks passed. Since 2026-10-26, `main` is
protected by ruleset 25868121: pull requests only, every required check, an
up-to-date branch, no force push, and no bypass.
Nothing is tagged or published; crates.io publication is on hold until the
codebase is production-ready. (Lifted 2026-11-23: 0.9.0's crates were published on 2026-11-23, and from 0.10.0 publishing is a step of the release.)

## Release dry runs and fuzzing (2026-10-28)

Measured by the operator unless labelled otherwise. Code changes: PRs #21–#23
(see [`docs/release-notes/`](docs/release-notes/README.md)).

### Release dry runs

A `workflow_dispatch` run of `.github/workflows/release.yml` on a branch is a
dry run. It runs the gates, the three builds, a binary smoke test and checksum
verification. It publishes, releases and attests nothing; those steps run only
on `v*` tags (`release.yml`, header comment and job conditions).

| Run | Commit | Result | Jobs that ran |
| --- | --- | --- | --- |
| 40634103910 | `24e3d53` (PR #22 merge) | green `[measured]` | macOS tests; builds for `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`, `x86_64-apple-darwin`; smoke on Linux and arm64 macOS; sha256 checksums |
| 40643652548 | `2f03f40` (PR #23 merge) | green `[measured]` | the same set |

- Publish, upload and attestation steps were **skipped by design**: they require
  a tag ref. They are not evidence of a working publish path.
- `x86_64-apple-darwin` is built but not smoked, because `macos-latest` is arm64
  (`smoke: false` in the build matrix).
- Earlier dry runs on the same day failed on macOS and led to fixes. Run
  40626071938 failed `client_rejects_response_over_cap`, fixed in `26654c8`.
  Run 40618280385, the first macOS test run, found the `/proc/self` gate-uid
  fallback, fixed in `7a2f5ae`. See [`NOTES.md`](NOTES.md).

### Fuzzing

Local campaigns at `332f8fd`, seeded with every fixture and regression input
`[measured, operator workstation]`:

| Target | Duration | Runs | Crashes |
| --- | --- | --- | --- |
| `patch_parser` | 300 s | 5,457,367 (about 5.46 M) | 0 |
| `review_json` | 300 s | 4,159,390 (about 4.16 M) | 0 |

CI runs 10 s per target, which is a smoke test, not a campaign. The CI fuzz
smoke for `patch_parser` (run 40634223913) found the first binary-body grammar
fix unstable under render → parse → render. That finding led to `332f8fd` and
the regression `fixtures/patch/regressions/binary-metadata-after-body.patch`.
The other five targets (`daemon_protocol`, `agent_annotation`,
`council_report`, `stdio_mcp`, `stdio_rpc`) had no long campaign on this date
`[unmeasured]`.

### Metadata parsing

The parser used to scan all metadata lines for `GIT binary patch` on every line,
which made parsing quadratic. With an `in_binary_body` flag (`679f7eb`), 1 M
`index 0` metadata lines (8 MB, inside every budget) parse in **0.20 s instead
of 139 s**. 100 k lines take 0.02 s and 200 k lines 0.04 s
`[measured, release build, operator workstation]`.

## v0.3.0 release readiness (2026-10-29)

Measured on 2026-10-29 for the owner's `v0.3.0` tag decision.

- **Fuzzing, all 8 targets, 300 s each, at `main` `8f957aa`.** This is after the last parser change (PR #41). Settings match CI: `cargo +nightly-2026-10-25 fuzz run`, seeded from `fuzz/seeds/`, `-max_len=65536` (`council_report` 4096). Every target exited 0 with no crash artifact.

  | Target | Runs |
  | --- | ---: |
  | `patch_parser` | 6,471,335 |
  | `review_json` | 4,972,954 |
  | `daemon_protocol` | 5,692,847 |
  | `agent_annotation` | 72,808,741 |
  | `council_report` | 51,881,182 |
  | `stdio_mcp` | 1,062,028 |
  | `stdio_rpc` | 1,844,151 |
  | `structural_soundness` | 1,449,217 |

- **Release dry run.** `release.yml` (`workflow_dispatch`) run 40855042953 at `478db26` passed. That covers the supply-chain gate, every quality job including macOS tests, and the builds for `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin` and `x86_64-apple-darwin`. The `crates.io publish (owner-gated)` job was skipped, because `DDF_CRATES_IO` is unset.
- **Tests and gates.** 1,451 tests (passed plus ignored). Pedantic clippy is clean. `scripts/ci_local.sh` reports steps failed: 0. All nine required checks are green on PRs #40, #41 and #42, including diff mutation with no missed mutant.
- **Daemon soak (PR #40).** It sends a request at the 80 MiB cap, which is served, and one byte over, which is refused. With all 8 connection slots held, a ninth connection is closed unanswered, and the daemon serves again afterwards. With 32 concurrent clients: 504 served, 296 closed at the limit, max RSS 7,532 KiB.
- **Unchanged limits.** These are listed in the README's *Project status*: one engine serializes daemon requests, the socket is not checked for peer credentials, macOS tests run weekly and on demand, two `daemon start` commands can race, there is no cockpit key-sequence harness, and syntax features cover Rust only.

## Daemon peer credentials and start lock (2026-10-30)

Measured on 2026-10-30 on Fedora 44 (Linux 7.2), with the debug build of this change.

- **Racing starts.** Eight `daemon start --foreground --socket PATH` processes were started at once over a stale socket (bound and closed). One daemon served `daemon health`; the other seven exited 6 with `another daemon is running or starting on this socket; refusing to replace it`. `daemon stop` removed the socket; `d.sock.lock` (mode `0600`) stayed, as designed.
- **A client of another user.** The daemon ran as uid 1000 with its directory loosened to `0711` and its socket to `0666`, so another user could reach it. A client run as uid 1 inside `podman unshare` (subordinate uid 524288 outside) connected and was reset without an answer. The daemon logged `refused a connection: the peer runs as uid 524288, not uid 1000`. `daemon health` as uid 1000 was still answered.
- **A daemon of another user.** The daemon ran as uid 1 inside `podman unshare`, with the same loosened modes. `deep-diff-forge daemon health` as uid 1000 exited 6 with `the peer runs as uid 524288, not uid 1000`, and the Python `SocketClient` raised `TransportError` with the same uids before sending anything. That daemon also refused both clients from its side.
- **Not measured here:** macOS (`getpeereid`), which the dispatched macOS CI job covers through the unit tests. (Added 2026-11-25: on `224d4275`, the 0.11.0 tree, that job ran `security::tests::a_peer_is_the_user_that_connected` and `a_peer_of_another_user_is_refused` and both passed. The job as a whole was red on 22 other tests, as on every run on record from 2026-11-22 to 2026-11-24, so its colour was no signal then.)

## Daemon requests in parallel (2026-10-30)

Measured on 2026-10-30, on a 16-CPU Fedora host, release builds. "Before" is `main` `a863ebd`
(one `Mutex<Engine>`); "after" is branch `claude/daemon-parallel-20261030`.

- **Throughput and latency.** Six concurrent clients each sent four `diff.rank` requests for
  `git diff v0.2.0 v0.3.0` (2,752,920 bytes) to one daemon; `daemon.health` was sent while they
  ran. Two runs each, same results within 1%:

  | | Before | After |
  | --- | ---: | ---: |
  | 24 requests, wall time | 1.03 s | 0.42 s |
  | Requests per second | 23.4 | 56.8 |
  | One request alone | 0.053 s | 0.053 s |
  | `daemon.health` while they ran | 205 ms | 0.2 ms |

  The gain is 2.4×, not 6×: each request also moves 2.75 MB of JSON each way through a Python
  client, which this measures too.
- **10-minute soak with leak checks** (`daemon_soak.py --seconds 600 --require-growth-check`,
  four concurrent clients doing session and rank work every iteration): before, 594 iterations,
  RSS growth 0 KiB, fd growth 0, peak RSS 7,744 KiB; after, 594 iterations, RSS growth 68 KiB,
  fd growth 0, peak RSS 7,876 KiB. Both PASS (limits: 32 MiB, 4 fds).
- **Tests.** `admission.rs` (6): light requests run together, a request exactly filling the
  budget starts, one over the budget runs alone, one that does not fit waits until room is
  freed, a waiting heavy request is not overtaken by a later light one, and a panicking request
  returns its weight. `serve.rs`: a running request (`test.hold`) does not block
  `daemon.health` (before, it would have waited on the mutex); a panic holding the session table
  empties it and no id is reused; a panic holding nothing keeps every session.

## v0.4.0 release readiness (2026-10-30)

Measured on 2026-10-30 for the owner's `v0.4.0` tag (Luke's instruction of 2026-10-30: "Tag
0.4.0 after a release dry run"). It ships what the production-readiness assessment
([docs/PRODUCTION_READINESS.md](docs/PRODUCTION_READINESS.md), 83/100) said would raise the score.

| Change | PR | Evidence |
| --- | --- | --- |
| Peer-credential check on both ends; a start lock stops two `daemon start`s racing | #44 | [Daemon peer credentials and start lock](#daemon-peer-credentials-and-start-lock-2026-10-30) |
| macOS on every pull request (required check 10 of ruleset 25868121); weekly `campaign.yml` (600 s leak-checked soak, an hour of fuzzing per target); soak leak checks | #46 | Campaign run 40989103096 (dispatched on `main` `50abb6e`, fuzz 120 s per target): soak and all 8 fuzz jobs green |
| `deploy doctor` | #47 | CI 10/10 at `217ed0f`; 6 missed mutants found by CI, fixed, verified locally |
| Daemon requests in parallel under a 128 MiB in-flight budget | #48 | [Daemon requests in parallel](#daemon-requests-in-parallel-2026-10-30); CI 10/10 at `bc7f4cf`, macOS included |

Repository settings changed the same day: Dependabot alerts and security updates on, secret
push protection on; 72 branches already merged into `main` deleted from both remotes (restore
list kept outside the repository).

One local gate run of PR #48, after `main` was merged in, reported a failed test. Seven later
full runs did not reproduce it, and its output was not kept; the gate script now keeps the
test log. It is recorded here as an unexplained, unreproduced failure.

### v0.4.0 dry run, tag and published release (2026-10-30)

- **Dry run** 41000435240 (`workflow_dispatch` on `8223710`): every quality gate including
  macOS, all three builds (x86_64 Linux, x86_64 and aarch64 macOS), crates.io skipped as held.
- **Merge.** PR #49 merged as `ff9e079`, whose tree (`79a2c07`) is identical to the dry-run
  commit's, so the tag names the exact tree the dry run built. `just gate-release` passed on
  `ff9e079` and left the tree clean.
- **Tag** `v0.4.0` (annotated, on `ff9e079`) pushed to GitHub and GitLab.
- **Release run** 41004772365 (`push` of `v0.4.0`): success. The GitHub release `v0.4.0` is
  published and marked Latest, with three binaries, their `.sha256` files and `sbom.spdx.json`.
- **Verified after download:** `sha256sum -c` OK for the x86_64 Linux archive;
  `deep-diff-forge --version` prints `deep-diff-forge 0.4.0`; `gh attestation verify` passes
  with one SLSA v1 provenance signed by `release.yml@refs/tags/v0.4.0`.

## Daemon metrics overhead (2026-10-30)

Plan item N5: recording metrics on the parallel request path must cost under 1%. Measured on a
16-CPU host with release builds. "Without" is branch `claude/verified-findings-20261030` (no
metrics); "with" is `claude/daemon-metrics-20261030`. The workload is six clients sending four
`diff.rank` requests each for a 2,752,920-byte patch, as in [Daemon requests in parallel](#daemon-requests-in-parallel-2026-10-30).
Two alternating runs each:

| | Without metrics | With metrics |
| --- | ---: | ---: |
| Requests per second | 62.79, 62.53 | 62.91, 62.85 |
| One request alone | 0.052 s | 0.052 s |
| `daemon.health` under load | 0.2 ms | 0.3 ms |

The throughput difference (+0.4%) is within run-to-run noise: no overhead is measurable at this
resolution.

## Findings verification by address (2026-10-30)

A benchmark of the findings verifier (`deep-diff-forge bench --quick`, release build, 16-CPU host)
found that each address-anchored finding hashed every hunk of the review again. The workloads:

- `findings_by_address`: 2,000 findings, five per hunk, against a generated 400-hunk patch;
- `findings_verify`: 400 findings anchored by path and line, against a 200-hunk patch.

| Workload | Before | After (one address table per call) |
| --- | ---: | ---: |
| `findings_by_address` | 3,560 ms | 33 ms |
| `findings_verify` | 9.0 ms | 4.6 ms |

The cost had grown with findings times hunks. Through the daemon, one `findings.verify` request
of 10,000 findings against a large patch could hold a worker for minutes. It is now linear in
findings, with one hash per hunk per call.


## v0.5.0 release readiness (2026-10-31)

Measured on 2026-10-31 for the owner's `v0.5.0` tag (Luke's instruction of 2026-10-31: "update
tag"). 0.5.0, not 0.4.1: the graph crate's API changed (`RankedFile` is `#[non_exhaustive]`, built
only by `RankedFile::scored`, and `RiskSignal` gains `Code`). It ships the plan in
[docs/PLAN_AGENT_EVIDENCE_AND_OBSERVABILITY.md](docs/PLAN_AGENT_EVIDENCE_AND_OBSERVABILITY.md).

| Change | PR | Evidence |
| --- | --- | --- |
| Code evidence in risk ranking (nine lexical signals; `evidence_scan` fuzz target) | #51 | CI 10/10 |
| Verified agent findings (`findings verify`, daemon `findings.verify`, MCP, Python SDK; `findings_verify` fuzz target) | #52 | CI 10/10; [findings verification by address](#findings-verification-by-address-2026-10-30) |
| Daemon metrics (protocol 2) and JSON logs; `deploy doctor` reads the metrics | #53 | CI 10/10; [daemon metrics overhead](#daemon-metrics-overhead-2026-10-30) (no overhead measurable) |
| `bench` and `eval`, the PR bench comparison and the weekly campaign receipt | #54 | CI 11/11 (the bench job skipped: its merge base had no `bench`); a review workflow found 10 defects, fixed before merge |
| DDF-EVID-001: code inside string interpolation is scanned as code; the scanner errs toward code; JS `child_process` imports | #55 | CI 11/11, macOS included; the PR's bench comparison, the first real one, found 0 regressions in 7 workloads (largest ratio 1.10x) |

The release PR also makes the `bench` comparison a required check (renamed `bench (base vs
head)`), so ruleset 25868121 requires eleven checks. Before this, the job had made one real
comparison with 0 false failures. One run is a small sample (measured), so a false failure on
a noisy runner remains possible (inferred); a rerun of the job is the first response.

### v0.5.0 dry runs, tag and published release (2026-10-31)

- **Dry run 1** 41129704309 (`workflow_dispatch` on `e1369a7`): failed. macOS tests:
  `json_logs_are_one_object_per_line` panicked on a BrokenPipe from its own write. The daemon
  had dropped a connection over its limit of 8, as designed, while a slow runner was still
  computing earlier answers. The PR's own macOS run had passed. The test was fixed in
  `5b75570` (DDF-TEST-002): a failed write skips that attempt, and each attempt waits up to
  3 s for the log line. Measured locally, 12 copies pinned to one CPU pass 12 of 12.
- **Dry run 2** 41137004116 (`workflow_dispatch` on `5b75570`): every quality gate including
  macOS, all three builds; crates.io skipped as held.
- **Merge.** PR #56 merged as `36bd5f3`, whose tree (`d521c19`) is identical to dry run 2's
  commit. `just gate-release` passed on `36bd5f3` and left the tree clean.
- **Tag** `v0.5.0` (annotated, unsigned, on `36bd5f3`) pushed to GitHub and GitLab.
- **Release run** 41143246901 (`push` of `v0.5.0`): success. The GitHub release `v0.5.0` is
  published (2026-10-31T00:02:49Z) and is the repository's latest release, with three
  binaries, their `.sha256` files and `sbom.spdx.json`.
- **Verified after download:** `sha256sum -c` OK for the x86_64 Linux archive;
  `deep-diff-forge --version` prints `deep-diff-forge 0.5.0`; `gh attestation verify` passes
  with one SLSA v1 provenance signed by `release.yml@refs/tags/v0.5.0`.
- **Ruleset** 25868121 requires eleven checks from 2026-10-31: `bench (base vs head)` was
  added after the merge (`gh api`; the previous ruleset JSON is kept outside the repository).

### v0.5.0 weekly campaign at its declared durations (2026-10-31)

Campaign run 41143303217 (`workflow_dispatch` of `campaign.yml` on `36bd5f3`, the `v0.5.0`
commit, default inputs): success. It is the first run at the declared durations; the earlier
run 40989103096 fuzzed 120 s per target.

- **Daemon soak (long):** 600 s, `--require-growth-check`, verdict PASS.
- **Bench (full):** every workload, 15 repetitions, release build; the receipt is kept as the
  run's `bench-receipt` artifact.
- **Fuzz:** each of the 10 targets in `fuzz/Cargo.toml` for 3,601 s, 0 crashes:

| Target | Runs |
| --- | ---: |
| `stdio_rpc` | 6,487,749 |
| `stdio_mcp` | 6,347,810 |
| `evidence_scan` | 5,552,269 |
| `agent_annotation` | 558,141,705 |
| `findings_verify` | 7,735,397 |
| `daemon_protocol` | 14,719,136 |
| `patch_parser` | 21,686,009 |
| `structural_soundness` | 4,660,599 |
| `council_report` | 236,879,308 |
| `review_json` | 14,008,696 |

## Release integrity settings (2026-10-31)

Repository settings, measured with `gh api` on 2026-10-31:

- **Environment `release`:** deployment policy `custom_branch_policies`, with one policy of
  type `tag` named `v*`, so only a `v*` tag can run a job that names it. The `publish` job
  names it. No required reviewers (owner decision pending: an approval step would stop
  unattended releases).
- **Ruleset 26252036 "Release tags are immutable":** target `tag`, `refs/tags/v*`, rules
  `deletion`, `update` and `non_fast_forward`, enforcement active, no bypass actors.
  Unmeasured: a live refusal. A probe that pushes, moves and deletes a throwaway tag needs a
  force push, which this session's permissions do not allow.
- **Not done:** signed tags. They need the owner's signing key; `v0.1.0` to `v0.5.0` are
  annotated and unsigned.

## Whole-crate mutation of graph and agent (2026-10-31)

The 2026-10-31 readiness reconciliation asked for a whole-crate mutation pass of the crates
that 0.5.0 grew. Measured: cargo-mutants 27.1.0 on `main` `36bd5f3` (`v0.5.0`),
`-p deep-diff-forge-graph -p deep-diff-forge-agent --test-workspace true --timeout 300 -j 6`,
with `CARGO_TARGET_DIR` unset.

- **651 mutants in 71 min:** 593 caught, 18 missed, 0 timeouts, 40 unviable.
- **Missed.** 12 in `agent`: `ReviewRevision::from_review_id` (5), `ReviewRevision::as_str`
  (2), `EvidenceRegistry::assess` (`||` to `&&`), `EvidenceRegistry::inspect` (to `vec![]`),
  the span-id comparison in `validate_anchor`, and `AnnotationStore::is_empty` (2). 6 in
  `graph`: `+=` replaced by `*=` or `-=` in `score_path_and_shape`. Tests compared scores
  with each other, not exact sums.
- **Pinned.** Tests that pin each one were added on `claude/mutation-pins-20261031`. A
  re-run over those functions (`-F 'from_review_id|as_str|assess|inspect|validate_anchor|is_empty|score_path_and_shape'`)
  tested 61 mutants: 56 caught, 5 unviable, 0 missed.
- **Ledger.** Recorded as Turso event 106 (kind `mutation`).


## Whole-crate mutation of core, patch, daemon and syntax (2026-11-01)

The readiness gap "no whole-crate mutation run since council history (120 missed, recorded)"
names the Turso ledger's totals. Measured from the ledger (`mutation_outcomes`): those misses
were 94 in `review` (council gate rehearsals r7 to r15, diff-scoped), 25 in `daemon` (campaign
`mutants/daemon-rerun`) and 2 in `syntax` (campaign `mutants/syntax`), all on older code. This
pass re-ran the crates that matter most for patch truth and the trust boundary, on the code of
`main` `9527f64`.

**Method.** cargo-mutants 27.1.0, `-p <crate> -j 6 --timeout-multiplier 3`, `CARGO_TARGET_DIR`
unset, on an export of `9527f64`: each crate against its own tests (crate scope). The survivors
were then re-run with `--iterate --test-workspace true --timeout 300` (workspace scope, as the
`diff-mutation` check runs). After the pins, the same commands ran on this branch.

| Crate | Mutants | Before: caught / missed / timeouts / unviable | After: caught / missed / timeouts / unviable |
| --- | ---: | --- | --- |
| `core` | 196 | 166 / 22 / 0 / 8 | 185 / 3 / 0 / 8 |
| `patch` | 637 | 500 / 82 / 3 / 52 | 581 / 4 / 0 / 52, then 3 missed (below) |
| `daemon` | 565 | 478 / 16 / 13 / 58 | not re-run whole (below) |
| `syntax` | 435 | 355 / 29 / 20 / 31 | 397 / 3 / 3 / 32; 0 timeouts at 300 s (below) |

- **Workspace scope, before.** `core`: 22 re-run, 20 caught, 2 missed. `patch`: 85 re-run, 58
  caught, 25 missed, 2 timeouts. `daemon`: 29 re-run, 27 caught, 1 missed, 1 timeout. Of the
  catches, 2 (`core`), 40 (`patch`) and 2 (`daemon`) failed only
  `graph`'s `the_import_rule_is_linear_on_long_lines`, whose 10 s deadline the loaded machine
  (load average 40 to 68) exceeded; those catches are spurious, and the `patch` workspace
  verdicts are not evidence. Alone the test took 2.4 s.
- **Pinned.** 51 tests. `core`: hunk counts, body bytes, `body_sha256` and `address` against
  `sha256sum` of the documented bytes; `json_escape` keeps a space. `patch`: Git C-quoted path
  decoding and quoting (every escape, octal, NUL, round trip); raw-record parsing (mode width,
  similarity score, the score's status, the section separator, bytes before the first block);
  every block identity check (old and new `index` IDs, abbreviated IDs, header end, copy,
  rename and mode-change lines); an appended stream's ranges; `GitSelection::label`; a failing
  Git's stderr cut at exactly 8 KiB; a repository path over 1 KiB (Linux only); a nested
  repository named in `omitted_untracked`; the exact `review.v0` document for two files; parser
  refusals (an empty hunk, a truncated side, contradictory rename paths) and statuses.
  `daemon`: a socket line ends at its newline while the peer stays open. `syntax`: every
  highlight label, colour and capture family; empty spans; the byte, node and cell budgets at
  exactly their limit (2 MiB, 200,000 nodes, a 2,000 by 2,000 line table, gaps of 4 M cells);
  exact-LCS minimality; `union` symbols.
- **Watchdogs.** Loop mutants (`i += 1` to `*=`, a cursor moved back) hang. The tests that run
  `decode_quoted_prefix`, `structural_diff`, `mark_moves`, the exhaustive `lcs_ops` and
  `line_anchored_ops` checks and `analyze` now run under a 10 s deadline. `syntax`'s 20
  timeouts fell to 3 at the automatic 20 s limit, where the hung threads slow the rest of the
  suite; `-F 'lcs_ops|mark_moves' --timeout 300` tested 122: 119 caught, 1 missed (equivalent,
  below), 0 timeouts.
- **`patch` after.** The 4th miss, `omitted_untracked`, was pinned after the run:
  `-F omitted_untracked` tested 2, 1 caught, 1 unviable.
- **`daemon` after.** The added test targets the workspace-scope timeout
  `read_capped_line_deadline_noting` (`||` to `&&`). `-F read_capped_line_deadline_noting`
  tested 14: 12 caught, 1 unviable, 1 timeout, also at `--timeout 300`. The new test fails in
  5 s, but `inspect::tests::a_running_daemon_is_live_and_its_lock_usable` then runs past 300 s.
  Open.
- **Equivalent or not compiled here (12: 9 in `core`, `patch` and `syntax`, the after-run
  misses; 3 in `daemon`, workspace scope).** `core` `seal.rs` `compress`, `^` to `|` at 113:32,
  120:33 and 120:49: the two terms of SHA-256's Ch share no set bit, and either XOR in Maj can
  be an OR (checked over all inputs). `patch` `git_raw.rs:64` (2): the
  `#[cfg(not(unix))]` `to_os_string`, compiled on neither Linux nor macOS. `patch`
  `parser.rs:568:61`: the `new file mode`/`deleted file mode` clause after a rename is
  unreachable, since the `InconsistentHeader` check returns first. `syntax`
  `structural.rs:386:70` and `484:70` (`j + 1` to `j * 1` in backtracking): on a mismatch the
  cell is the maximum of its two neighbours, so both comparisons choose alike. `syntax`
  `highlight.rs:272:23` (`>` to `>=`): at equality the gap is empty. `daemon`
  `serve.rs:630:21` and `security.rs:157:21` (`NotFound` guard to `true`, inferred): for any
  other `lstat` error `create_dir_all` fails on the same path with the same kind. `daemon`
  `serve.rs:883:25` (`Interrupted` guard to `false`, inferred from the standard library's
  source): `UnixListener::accept` retries `EINTR` itself. In the workspace-scope run
  `serve.rs:630:21` was the 1 miss; `security.rs:157:21` and `serve.rs:883:25` are the 2
  catches that failed only `graph`'s timing test.
- **`review`, crate scope only.** 1,247 mutants in 12 min: 440 caught, 727 missed, 2 timeouts
  (`mutation_scope.rs:412`, `code_lines`), 78 unviable. The misses are in `execution.rs` (200),
  `storage.rs` (147), `journal.rs` (108), `tuicr.rs` (91), `cli.rs` (86), `mutation_scope.rs`
  (40), `sandbox.rs` (39), `policy.rs` (14) and `model.rs` (2). The crate's behaviour is tested
  mostly from `cli` (council, sandbox and journal suites), so this count is not its coverage.
- **Not done.** `review` in workspace scope (its 729 survivors at about 3 min each, several
  hours here).
  `cli`, `tui`, `learning`, `pipeline`, `projection`, `cluster` and `sdk` were not run. The
  ledger was not written: this pass is recorded here only.

## Review crate: sandbox mutation (2026-11-01)

A whole-file mutation pass over the rootless-Podman gate sandbox,
`crates/deep-diff-forge-review/src/sandbox.rs`, at workspace scope, the scope CI's diff
mutation uses. Measured: cargo-mutants 27.1.0 on `main` `7774957`, with `CARGO_TARGET_DIR`
unset:

```
cargo mutants -p deep-diff-forge-review --file crates/deep-diff-forge-review/src/sandbox.rs \
  --test-workspace true -j 6 --timeout 300 -o <out>
```

- **Before: 41 mutants in 9 min:** 28 caught, 3 missed, 0 timeouts, 10 unviable. That run is
  contaminated: 9 of its mutant logs end in "Disk quota exceeded" on the shared `/tmp`. Those 9
  are 8 false "unviable" (`control`'s `* with +` and `* with /` at 95:36, `>` to `<` and `==` at
  111:32, its three `Ok(Some(..))` replacements at 79:9, and `from_env`'s `delete !` at 59:13)
  and one false "caught" (`&&` to `||` in `from_env`). A clean re-run on the same code plus only the `cpus` test (below)
  gave 36 caught, 3 missed, 2 unviable. So `main` had 5 real survivors: `from_env` `&&` to `||`,
  `control`'s 64 KiB output bound (`* with +`), `cpus` returning 0 or 1, and `>` to `>=` in
  the control deadline.
- **Killed.** `cli/tests/council.rs`: `gates_launch_the_resolved_image_id_...` now asserts
  `--cpus=<host CPUs − 1, min 1>` in argv and receipt (it only checked the prefix). It kills
  `cpus -> 0` on any host but `cpus -> 1` only with at least 3 available CPUs: on 1 or 2 the
  bound is 1 either way (measured here on 16).
  `an_empty_runtime_or_image_is_refused_as_configuration` refuses a blank `DDF_COUNCIL_PODMAN`
  and an empty `DDF_COUNCIL_GATE_IMAGE` by name, and its recording fake runtime shows it was
  never invoked (before, an empty image reached `image inspect` and failed there with another
  message). `sandbox.rs` unit test
  `control_output_is_kept_whole_up_to_64_kib_and_no_further`: 60,000 bytes arrive whole and
  200,000 are cut at 65,536. No production code changed.
- **After.** A targeted run (`-F 'from_env|control|cpus'`, `--timeout 900`) tested 15 mutants:
  14 caught, 1 unviable, 0 missed. Each new test failed on its mutant, except `>` to `>=`
  (below). The full command again, at load average 60 to 240 from parallel mutation campaigns
  on this 16-CPU host: 41 mutants in 49 min, 21 caught, 0 missed, 18 timeouts, 2 unviable.
  17 of the 18 timeouts were caught in the clean re-run or the targeted run; the 18th, 111:32
  `>=`, is the argued-equivalent mutant and has no genuine kill. Their logs stop in other
  crates' tests at 300 s (the `council` suite took up to 254 s in this run, against at most
  40 s in the clean one, and 122 s for the `==` deadline mutant, which waits on its control
  deadline by design). A clean full run with 0 timeouts is still to be measured on an idle host.
- **Load flakes.** In the targeted run `vendoring_output_is_sealed_...` failed (no
  `qualification-error.txt`) on 3 of 15 mutants, and `qualification_cannot_restore_pass_...` on
  one, none of which touch what they check. Cause, from the code: both ran under the fixture's
  2 s job budget, and a job that times out is never qualified, so it gets no marker. Both now
  take `long_budget`, like the other cases whose refusal must not come from the clock. The
  `cpus` kills hold regardless: their own assertion (council.rs `--cpus`) failed too.
- **Final.** The full command with `--timeout 900`, on this branch's last commit, at load
  average 56 to 165: 41 mutants in 78 min, 38 caught, 1 missed, 0 timeouts, 2 unviable. The one
  missed is 111:32 `>=`, the equivalent below. `cpus -> 1` failed only on the `--cpus` assertion.
  `cpus -> 0` failed on it too, plus 5 other council cases. Those still use the 2 s budget, so
  read them as load and not as kills. The vendoring and marker cases did not fail on any mutant
  except one that panics every gate.
- **Equivalent.** `start.elapsed() > CONTROL_DEADLINE` to `>=` (line 111). The two differ
  only when a monotonic nanosecond reading equals 30 s exactly. A 20 ms poll that misses that
  reading fires on the next one under either operator, so the deadline moves by at most one
  poll and no test can tell them apart. The targeted run's "caught" for it was false: the
  failing tests were the load flakes above, not a deadline test.
- **Unviable (2).** `from_env` to `Ok(Default::default())` and `command` to
  `Default::default()`: neither `Sandbox` nor `Command` implements `Default`.

## Review crate: mutation_scope mutation (2026-11-01)

`crates/deep-diff-forge-review/src/mutation_scope.rs` decides which lines the council's
diff-scoped mutation gate mutates, so a gap in its tests could weaken the gate without anyone
noticing. Measured: cargo-mutants 27.1.0 on `main` `7774957`, with `CARGO_TARGET_DIR` unset:
`cargo mutants -p deep-diff-forge-review --file crates/deep-diff-forge-review/src/mutation_scope.rs --test-workspace true -j 6 --timeout 300`.

- **Before, 271 mutants:** 267 caught, 0 missed, 1 timeout, 3 unviable. One of the caught
  mutants (`verified` returning `Ok(vec![])`) was lost when `/tmp` ran out of quota, so it was
  re-run alone with `-F` (caught).
- **Crate scope compared with workspace scope.** The 2026-10-31 whole-crate run (crate scope)
  missed 40 mutants in this file: `require_base`, `verified`, `hex`, `base_blobs`, `capture`
  and `capture_from`. All 40 are caught at workspace scope, by the end-to-end `mutation_base`
  tests in `cli/tests/council.rs`. CI's diff mutation also runs at workspace scope.
- **Timeout.** `byte == b'r'` replaced by `!=` in `code_lines` (line 412) makes the scan count
  `#` runs at every byte. That is a semantic break, and an existing test already caught it:
  `code_lines_skip_comments_and_attributes_across_lines` failed for this mutant in the before
  run (its log shows the failure ahead of `*** result: Timeout`). The 1 MiB `#` run in
  `char_literals_and_lifetimes_are_told_apart` then takes hours, so libtest could not exit and the
  outcome was reported as a timeout. The scan now runs on its own thread under a 30 s wall-clock
  deadline. The deadline does not detect this mutant; it only lets the test binary finish, so
  the existing failure is reported as caught. It would be the only detector for a purely
  quadratic, behaviour-preserving change, and no mutant in this run was one. The bound is 15x
  or more above normal (the whole review lib-test binary takes about 1.7 s), so it does not fail
  on a busy host the way `graph`'s 10 s bound did. Inferred: the caught classification also
  depends on how long the workspace's earlier test binaries take, because the review lib binary
  runs after them inside the same 300 s mutant timeout. Measured: this mutant's test phase took
  184 s under the first after run's 120 s deadline, and 102 s under the 30 s deadline.
- **After, 271 mutants in 46 min (twice):** 268 caught, 0 missed, 0 timeouts, 3 unviable, both
  with the 120 s deadline and with the 30 s one. The line-412 mutant is caught: its review
  lib-test binary reports both tests failed and `finished in 30.00s`.
- **Equivalents:** none. The 3 unviable mutants turn `<<` into `>>` in `LINE_CELL_BUDGET`,
  `TOTAL_CELL_BUDGET` and `LINE_CAP`. `LINE_CELL_BUDGET` and `TOTAL_CELL_BUDGET` fail the
  tests' `const` assertions (`error[E0080]`). `LINE_CAP` becomes 0, and `LINE_CAP - 1` in the
  tests fails the `arithmetic_overflow` lint at compile time.
- **Measurement note.** Four attempts at the after run, and one run limited with `-F`, were
  stopped and thrown away. Each had `TMPDIR` on `/var/mnt/storage`, moved there to avoid the
  `/tmp` quota. On that disk, the `council` integration binary had not finished when the 300 s
  limit ran out, where it had taken 34 s on tmpfs. Mutants whose tests had already failed were
  therefore reported as timeouts. Build copies and
  the tests' temporary directories belong on tmpfs. Six build copies took about 14 GiB of the
  38.5 GiB per-user `/tmp` quota.

## Review crate: policy and model mutation (2026-11-01)

The whole-crate baseline of `deep-diff-forge-review` (crate scope, cargo-mutants 27.1.0,
started 2026-10-31T13:49:52Z on a tree byte-identical to `main` `9527f64`, whose review crate
is unchanged through `7774957`; `env -u CARGO_TARGET_DIR cargo mutants -p deep-diff-forge-review
-j 6 --timeout-multiplier 3`) listed 727 missed mutants; no Turso event records it, so this
paragraph is its durable reference. Of those, 16 were in the council's trust boundary: 14 in
`policy.rs` (`validate_request`'s model argument checks; `validate_report`'s unknown-reviewer check, blank/over-budget summary, claim
and rationale, finding-id prefix/length/uniqueness, citation and count budgets, duplicate
responses; `reports_expected`) and 2 in `model.rs` (`Persona::lens` replaced by `""` or
`"xyzzy"`). Measured: cargo-mutants 27.1.0 on `main` `7774957`, with `CARGO_TARGET_DIR` unset
and `TMPDIR` on the storage disk (the `/tmp` quota was exhausted by concurrent runs),
`cargo mutants -p deep-diff-forge-review --file crates/deep-diff-forge-review/src/<policy|model>.rs --test-workspace true -j 6 --timeout 300`.

- **Before (workspace scope, host load 60–176):** `policy.rs` 87 mutants: 49 caught, 0
  missed, 37 timeouts, 1 unviable. `model.rs` 15: 2 caught, 0 missed, 12 timeouts, 1
  unviable. The timeouts are the host's, not hangs: every timed-out mutant was killed while
  `cli`'s `council` test binary (200–250 s on its own under that load) was running, before
  Cargo reached the review crate's tests that fail on it. Workspace scope at this load cannot
  separate a missed mutant from a timeout, so the crate-scope baseline is the survivor list.
- **Pinned.** Nine contract tests in `crates/deep-diff-forge-review/tests/contracts.rs`
  (`claude/mut-policy-20261101`, `432a0c7`). Each asserts the refusal by its reason, so an
  earlier check cannot satisfy it: a pinned model is one bounded, non-option token; a report
  from outside the roster is refused; summary, claim, falsifier and rationale are refused blank
  and one byte over budget and admitted at it; finding IDs are prefixed, at most 164 bytes and
  unique; 1–16 citations; 128 findings and 1,536 responses are budgeted separately;
  `reports_expected` is two per reviewer for 2 and 3 reviewers (3 separates `n * 2` from
  `n + 2`, which 2 cannot); each persona has its own nonempty lens (checked on
  `Persona::lens`, not on the prompt that embeds it).
- **Targeted check (load ~40):** the same two files with
  `-j 4 --timeout 300 -- --lib --test contracts` (crate scope, only the review crate's unit
  and contract tests): 102 mutants, 100 caught, 2 unviable, 0 missed, 0 timeouts in 10 min (re-run after the test fixes: same counts in 2 min at lower load).
  All 16 baseline survivors are caught.
- **After (workspace scope, same command):** `policy.rs` 12 caught, 74 timeouts, 1 unviable;
  `model.rs` 3 caught, 11 timeouts, 1 unviable; 0 missed. A `--iterate` re-run of the
  timeouts at load 40–65 caught 40 + 4 more and timed out 34 + 7, each again inside `cli`'s
  `council` binary. A further `--iterate` with `--timeout 900` and nothing else changed
  caught all of them (34 + 7, 0 timeouts). Combined: `policy.rs` 86 caught, 1 unviable;
  `model.rs` 14 caught, 1 unviable; **0 missed, 0 timeouts at 900 s**. At the specified
  300 s, workspace scope with `-j 6` on this host is not measured clean: the timeout is
  shorter than the workspace suite runs under contention.
- **Equivalents.** None. The 2 unviable mutants (`assess` and `Gate::required` replaced by
  `Default::default()`) do not compile: `Assessment` and `Gate` have no `Default`.
- **Observed, not retried:** under load, `cli`'s
  `vendoring_output_is_sealed_and_planted_links_or_fifos_are_never_mounted` and
  `qualification_cannot_restore_pass_over_a_refusal_marker` failed in several mutant runs of
  `check_execution`; whether they fail on the mutant or on load is not separated.

## Release approval and secret scanning settings (2026-11-01)

Owner decisions of 2026-11-01, measured with `gh api` the same day. Corrects the "no required
reviewers" line of [Release integrity settings](#release-integrity-settings-2026-10-31) by this
new note.

- **Environment `release`:** two protection rules, `branch_policy` (one `tag` policy, `v*`) and
  `required_reviewers` (the owner, user `Louranicas`; `prevent_self_review: false`). Only the
  crates.io `publish` job of `release.yml` names the environment. Unmeasured: a tag run that
  waits for the approval (no tag has been pushed since).
- **Secret scanning** (`security_and_analysis`): `secret_scanning` and
  `secret_scanning_push_protection` enabled; `secret_scanning_non_provider_patterns` and
  `secret_scanning_validity_checks` disabled. Enabling them is accepted by the API but the
  status stays disabled for this user-owned repository (owner's observation); GitHub documents
  validity checks for organisation repositories with Secret Protection. Compensating control:
  gitleaks 8.30.1 in the required `secret scan (gitleaks)` check and the pre-push hook
  `scripts/hooks/pre-push`.
- **Required checks** (ruleset 25868121): eleven, unchanged: `deploy gate-feature`, `supply
  chain audit`, `review controller mutation and fuzz evidence`, `secret scan (gitleaks)`,
  `declared Rust 1.88 compatibility`, four `diff mutation` shards, `macOS tests`, `bench (base
  vs head)`.
- **On hold:** the launchd agent on a physical Mac (no real Mac available); the hosted-runner
  `macOS launchd agent` job is the only launchd evidence.
- **Correction to 2026-10-31:** `v0.1.0` is a lightweight tag (`git cat-file -t v0.1.0`:
  `commit`); `v0.2.0` to `v0.5.0` are annotated. None is signed.

## Bug-hunt merges, docs sync and required CodeQL (2026-11-02)

Measured with `gh` and in the maintainer's session on 2026-11-02. This records what the
independent rescore of 2026-11-02 found missing from this file (its gap 18).

- **Merges:** #82 (bug hunt part 1) at `6f573d1` (2026-11-01 17:00 UTC), #83 (part 2) at
  `5580374` (2026-11-02 00:20 UTC) and #84 (docs sync) at `1eaba47` (01:17 UTC). GitLab `main`
  was fast-forwarded to each one (`git ls-remote`: both remotes at `1eaba47`).
- **#83 checks:** all 16 passed at head `f3fd89d`, the 11 required ones among them. They include
  `Linux arm64 tests` (1 min), `macOS launchd agent` (1 min) and `macOS tests` (4 min). The four
  `diff mutation` shards took 50, 70, 140 and 163 minutes. The 140- and 163-minute shards needed
  the 300-minute job limit: at 120 minutes the earlier run cancelled them. `review controller
  mutation and fuzz evidence` took 54 minutes.
- **#84 checks:** all 16 passed at head `8d5d587`; with no Rust lines changed, each mutation
  shard took 1 minute.
- **Tree of `1eaba47`** (equal to #84's head tree, `1582e8e`): `scripts/ci_local.sh` reports
  `steps failed: 0` (Rust 1.99.1). `cargo test --workspace --locked`: 1,856 passed, 0 failed, 4
  ignored.
- **Repository settings** (`gh api`): 0 open Dependabot, secret-scanning and code-scanning
  alerts; Dependabot security updates, secret scanning and push protection enabled. Before this
  change there were 0 open pull requests and 3 remote branches (`main`, `release/stage-e` and
  `docs/vault-highways-s1009380`).
- **CodeQL required:** the last 14 completed `codeql.yml` runs (pull requests and `main`) all
  passed, each in 4 to 5 minutes. Ruleset 25868121 now requires `codeql (rust)` and
  `codeql (actions)`, thirteen checks in all (`gh api`, read back after the change; strict
  up-to-date policy, no bypass actors).
- **Python install from a checkout:** in a clean venv, `pip install ./sdk/python` from `1eaba47`
  installed `sdk/python/build/lib/deep_diff_forge.py` (byte-identical to the stale copy, not to
  the source module). From this change's tree it installs the source module. See
  [release notes 0.6.0](docs/release-notes/0.6.0.md), Fixed.
- **Not yet measured:** the weekly `campaign.yml` cron (`41 5 * * 1`) had not fired at the time
  of writing. Every campaign so far was a manual dispatch.

## v0.6.0 release dry runs (2026-11-02)

Measured with `gh` on 2026-11-02.

- **First dry run, run 41386917463 on `aac52a6`** (#87 merged): **failed**.
  - The quality jobs passed, and three of the four builds passed (`x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`, `x86_64-apple-darwin`).
  - `build aarch64-unknown-linux-gnu` failed in `smoke the release binary` with `ModuleNotFoundError: No module named 'tomllib'`: the `ubuntu-22.04-arm` runner's Python is 3.10. Nothing was published; a dispatched run never publishes.
  - The cause was the same defect `ci.yml` had (DDF-CI-ARM-001, #82). It had been latent in `release.yml` since #79 added the target. Fixed in #88 (DDF-REL-ARM-002; [release notes 0.6.0](docs/release-notes/0.6.0.md), Fixed).
- **Second dry run, run 41397808294 on `9c7a875`** (#88 merged): **success**.
  - Every quality job passed: gate, supply chain, review-controller evidence, MSRV, macOS tests, Linux arm64 tests and the secret scan.
  - All four builds built and smoked their binaries, `aarch64-unknown-linux-gnu` included.
  - `crates.io publish` and `GitHub Release` were skipped, as on every dispatched run.
- **Scheduled runs:** no `schedule` run has ever been recorded for `codeql.yml`, `ci.yml` or `campaign.yml` (`gh run list --event schedule` is empty for all three). On Monday 2026-11-02, the first Monday since their crons were added, none had fired by 07:20 UTC. All workflows are `active`; the cause is unknown. The campaign for the release commit was dispatched by hand: run 41403461497 on `9c7a875` (07:00 to 08:02 UTC): **success**. All 10 fuzz-target campaigns passed, along with `fuzz targets`, `daemon soak (long)` and `bench (full)`.
- **Tag:** not yet pushed. `v0.6.0` waits for the owner's go-ahead.

## v0.6.0 release (2026-11-03)

- **Tag.** `just release-tag 0.6.0` at `571006b` (the gate passed, gitleaks found no leaks)
  pushed the signed annotated tag `v0.6.0` (object `d165dd9`) to GitHub and GitLab; both
  remotes show the same object. `git tag -v` against `.github/allowed_signers`: good "git"
  signature, ED25519 key `SHA256:h4S5C3lX4poSYOx8ii8yezKBlp5pQf2jy168XgwWR8I`. GitHub's
  verification reads `unknown_key` (the key is not registered on the account).
- **Release run** 41520557372: the quality jobs (secret scan, supply chain audit, review
  controller mutation and fuzz evidence, Rust 1.88, Linux arm64 and macOS tests, deploy
  gate) and the four builds passed; the GitHub Release job published; crates.io was skipped
  (owner hold).
- **Assets**, downloaded from the published release: four archives, four `.sha256` files and
  `sbom.spdx.json`. `sha256sum -c` passed for all four archives. The x86_64 Linux archive holds
  the binary, `README.md` and both licences, and the binary prints `deep-diff-forge 0.6.0`.
  `gh attestation verify` passed for the four archives and the SBOM.
- **Correction, 2026-11-03.** The owner registered the signing key on GitHub
  (`SHA256:h4S5C3lX4poSYOx8ii8yezKBlp5pQf2jy168XgwWR8I`, key type Signing). The GitHub API
  now reports the v0.6.0 tag as `verified: true`, `reason: valid`, superseding the
  `unknown_key` reading above.

## Corrections from the expert-circle review (2026-11-03)

- **The v0.6.0 tag-signing record above is incomplete.** `just release-tag 0.6.0` ran at
  `571006b`, whose recipe still used `git tag -a` (`justfile` at that commit).
  `scripts/sign_release_tag.sh` did not exist yet; PR #90 added it afterwards. The tag was
  signed because the command ran with `tag.gpgSign=true`, `gpg.format=ssh` and
  `user.signingkey` set through `GIT_CONFIG_*` environment variables, so Git signed the
  annotated tag. `git tag -v` verified it afterwards, by hand. The signature facts recorded
  above are unchanged.
- **The status header at the top of this file still reads "Current at 0.5.0".** It is a dated
  header, so it is not rewritten. The newest evidence is the v0.6.0 release section and the
  sections after it.
- **"Build provenance for the binary" (L8 and later wording) means the release archives.**
  `actions/attest-build-provenance` attests the four `.tar.gz` archives, their `.sha256` files
  and `sbom.spdx.json` (`release.yml`), not the extracted binary. A binary is covered through the
  archive that holds it.


## v0.7.0 release (2026-11-03)

- **Inputs.**
  - PR #95 (`macos-26` runner pin) merged at `af1e82c`.
  - PR #96 (DDF-TEST-GITENV-001, repository-script tests strip `GIT_CONFIG_*`) merged at `3823fcf`. Before its merge, `scripts/ci_local.sh` reported `steps failed: 0` (1,898 tests).
  - Release dry runs passed on both branches: 41620792043 and 41633566735.
- **Tag.** `just release-tag 0.7.0` ran at `3823fcf`, after the release gate passed and gitleaks found no leaks. It pushed the signed annotated tag `v0.7.0` (object `8a1da93`) to GitHub and GitLab. `git -c gpg.ssh.allowedSignersFile=.github/allowed_signers verify-tag v0.7.0` reports `Good "git" signature` for ED25519 `SHA256:h4S5C3lX4poSYOx8ii8yezKBlp5pQf2jy168XgwWR8I`.
- **Release run [41642199569](https://github.com/Louranicas/deep-diff-forge/actions/runs/41642199569).**
  - Attempt 1 failed in `quality / macOS tests` only, at `serve::tests::a_connection_answers_and_ends_within_a_deadline`: `set_read_timeout` returned `EINVAL`.
    - The test armed the read timeout after the connection thread could answer and close, and macOS refuses `SO_RCVTIMEO` on a socket whose peer has closed. This is a test race (DDF-TEST-MACTIMEOUT-001), fixed in #97. The product already treats that EINVAL as settled.
    - Because the builds depend on the quality gate, nothing was built or published.
  - The owner chose to rerun the failed job. Attempt 2 passed: the quality gate, four builds and the GitHub Release. The crates.io publish was skipped (owner-gated).
- **Artifacts.**
  - Nine assets: four archives, their `.sha256` files, and `sbom.spdx.json`.
  - For x86_64 Linux: `sha256sum -c` passed, and the binary prints `deep-diff-forge 0.7.0`.
  - `gh attestation verify` passed: predicate `https://slsa.dev/provenance/v1`, source ref `refs/tags/v0.7.0`, signer `release.yml@refs/tags/v0.7.0`.

## v0.8.0 release (2026-11-07)

- **Inputs.**
  - PR #103 (DDF-TEST-TMPLEAK-001, the test-only `deep-diff-forge-testkit`) merged at `cb39f13`.
  - PR #104 (prepare 0.8.0; `PatchParseError` is `#[non_exhaustive]`) merged at `dd1aa89`. Before its push, `scripts/ci_local.sh` reported `steps failed: 0` (1,933 tests).
  - The owner chose 0.8.0 over 0.7.1: the release changes the public parse error and some exit codes.
  - Release dry run [42098103256](https://github.com/Louranicas/deep-diff-forge/actions/runs/42098103256) on `dd1aa89` passed: the quality gate and four builds.
- **Tag.** `just release-tag 0.8.0` (through the owner's `release_tag.sh`) ran at `dd1aa89`, after the release gate passed and gitleaks found no leaks. It pushed the signed annotated tag `v0.8.0` (object `b1fe8ac`) to GitHub and GitLab. `git -c gpg.ssh.allowedSignersFile=.github/allowed_signers tag -v v0.8.0` reports `Good "git" signature` for ED25519 `SHA256:h4S5C3lX4poSYOx8ii8yezKBlp5pQf2jy168XgwWR8I`.
- **Release run [42282244060](https://github.com/Louranicas/deep-diff-forge/actions/runs/42282244060).** Attempt 1 passed (19:44Z to 20:36Z on 2026-11-06): the supply chain gate, the quality gate, four builds and the GitHub Release. The crates.io publish was skipped (owner-gated).
- **Immutable.** This is the first release published with Immutable Releases on (2026-11-05). The workflow uploaded every asset to a draft before publishing it, and `gh release view v0.8.0` reports `isImmutable: true`.
- **Artifacts.**
  - Nine assets: four archives, their `.sha256` files, and `sbom.spdx.json`.
  - For x86_64 Linux: `sha256sum -c` passed, and the binary prints `deep-diff-forge 0.8.0`.
  - `gh attestation verify` passed: predicate `https://slsa.dev/provenance/v1`, source ref `refs/tags/v0.8.0` at `dd1aa89`, signer `release.yml@refs/tags/v0.8.0`.
- **The headline fix, on the released binary.** A patch whose second hunk header is `@@-1,1 +1,1 @@` (no space), followed by `diff --git a/evil b/evil`, is refused: `--stdin-patch --json` exits 4 with `malformed hunk header at line 7`. v0.7.0 reviewed one file where `git apply` wrote two (DDF-PATCH-HUNKSMUGGLE-001).

## v0.8.1 release (2026-11-08)

- **Inputs.**
  - The independent rescore of v0.8.0 (2026-11-07, 80/100) found F1 (high): a line Git does not read as a header between two `rename to` lines made the review name a destination Git did not write.
  - PRs #106 to #110 merged: the tag-on-main check, the F1 fix with a `git apply` differential (#107), the daemon's signal handling, council result schemas, and a macOS test-timing fix.
  - PR #111 (prepare 0.8.1, a patch release) merged at `d290379`. Before its push, `scripts/ci_local.sh` reported `steps failed: 0` (1,942 tests).
  - Release dry run [42336058309](https://github.com/Louranicas/deep-diff-forge/actions/runs/42336058309) on `d290379` passed: the quality gate and four builds.
- **Tag.** `just release-tag 0.8.1` (through the owner's `release_tag.sh`) ran at `d290379`, after the release gate passed and gitleaks found no leaks. It pushed the signed annotated tag `v0.8.1` (object `dc89a82`) to GitHub and GitLab. `git tag -v v0.8.1` against `.github/allowed_signers` reports a good signature for ED25519 `SHA256:h4S5C3lX4poSYOx8ii8yezKBlp5pQf2jy168XgwWR8I`, and `scripts/verify_release_tag.sh` confirms the tag's commit is on `main`.
- **Release run [42480066117](https://github.com/Louranicas/deep-diff-forge/actions/runs/42480066117).** Attempt 1 passed (12:24Z to 13:18Z on 2026-11-08): the supply chain gate, the quality gate, four builds and the GitHub Release. The crates.io publish was skipped (owner-gated).
- **Immutable.** `gh release view v0.8.1` reports `isImmutable: true`.
- **Artifacts.**
  - Nine assets: four archives, their `.sha256` files, and `sbom.spdx.json`.
  - For x86_64 Linux: `sha256sum -c` passed, and the binary prints `deep-diff-forge 0.8.1`.
  - `gh attestation verify` passed: predicate `https://slsa.dev/provenance/v1`, source ref `refs/tags/v0.8.1` at `d290379`, signer `release.yml@refs/tags/v0.8.1`.
- **The headline fix, on the released binary.** The F1 patch has a rename from `docs/a.md`, then `rename to .github/workflows/pwn.yml`, then the line `note: reviewed`, then `rename to docs/harmless.md`. `git apply --summary` reports `rename docs/a.md => .github/workflows/pwn.yml`. v0.8.0's `review --probe` showed `harmless.md` as renamed and exited 0. v0.8.1 refuses the patch with exit 4: `file header out of place at line 6`.

## v0.8.2 release (2026-11-10)

- **Inputs.**
  - The independent rescore of v0.8.1 (2026-11-09, 80/100) found N1 and N2 (high) and N3 (medium): a copy, a `---`/`+++` name with nothing after its first component, and repeated mode headers were each reviewed differently from what `git apply` writes. A private advisory, GHSA-gp5v-m67f-gmgp, was drafted first.
  - PR #115 (the N1 to N3 fix and the 0.8.2 preparation) merged at `af5c3d1`. Release dry run [42548637368](https://github.com/Louranicas/deep-diff-forge/actions/runs/42548637368) on it passed.
  - An independent rescore of `af5c3d1`, before any tag, found F1 (high: a copy, rename or mode header after a binary line) and F2 (medium: a carriage return in a move name). The tag waited. PR #116 fixed both and merged at `fb5ffe1`. Its last commit sets the banner's count to 1,944 tests, and the same count was measured again on this branch on 2026-11-10.
  - Release dry run [42591223342](https://github.com/Louranicas/deep-diff-forge/actions/runs/42591223342) on `fb5ffe1` passed: the quality gate and four builds.
- **Tag.** `just release-tag 0.8.2` (through the owner's `release_tag.sh`) ran at `fb5ffe1`, after the release gate passed and gitleaks found no leaks. It pushed the signed annotated tag `v0.8.2` (object `e5e5364`) to GitHub and GitLab. `git tag -v v0.8.2` against `.github/allowed_signers` reports a good signature for ED25519 `SHA256:h4S5C3lX4poSYOx8ii8yezKBlp5pQf2jy168XgwWR8I`, and `scripts/verify_release_tag.sh` confirms the tag's commit is on `main`.
- **Release run [42764361592](https://github.com/Louranicas/deep-diff-forge/actions/runs/42764361592).** Attempt 1 passed (05:47Z to 06:42Z on 2026-11-10): the supply chain gate, the quality gate, four builds and the GitHub Release. The crates.io publish was skipped (owner-gated).
- **Immutable.** `gh release view v0.8.2` reports `isImmutable: true`.
- **Artifacts** (measured again on 2026-11-10 from a fresh download).
  - Nine assets: four archives, their `.sha256` files, and `sbom.spdx.json`.
  - `sha256sum -c` passed for all four archives, and the x86_64 Linux binary prints `deep-diff-forge 0.8.2`.
  - `gh attestation verify` passed for the four archives and the SBOM: predicate `https://slsa.dev/provenance/v1`, source ref `refs/tags/v0.8.2` at `fb5ffe1`, signer `release.yml@refs/tags/v0.8.2`.
- **Advisory.** [GHSA-gp5v-m67f-gmgp](https://github.com/Louranicas/deep-diff-forge/security/advisories/GHSA-gp5v-m67f-gmgp) was published at 2026-11-10T07:18:18Z, after the release: severity high, `deep-diff-forge-patch` and `deep-diff-forge-cli` up to 0.8.1 affected, 0.8.2 patched. No CVE is assigned yet (`cve_id` is null).
- **The fixes, on the released binaries** (x86_64 Linux archives, checksums verified; `--stdin-patch --json`; Git 2.56.0; measured 2026-11-10). Twelve patches were given to `git apply --numstat --summary`, v0.8.1 and v0.8.2: ten from the findings and two controls. In this section N1 to N3 are the v0.8.1 rescore's findings, and F1 and F2 are the findings of the rescore of `af5c3d1` before the v0.8.2 tag (not the v0.8.0 rescore's F1).
  - **Summary.** v0.8.1 accepted all ten finding patches with exit 0. For eight it showed a different path or mode than Git reads; for one it showed the right path with a copy source Git does not read; for one its output matched Git's. v0.8.2 shows the two N1 copies as Git reads them and refuses the other eight with exit 4.
  - **N1** (two patches). `diff --git a/README.md b/docs/README-copy.md` with `copy to .github/workflows/pwn.yml` and a hunk: Git reports `copy README.md => .github/workflows/pwn.yml`. v0.8.1 showed a copy to `docs/README-copy.md`; v0.8.2 shows the copy to `.github/workflows/pwn.yml`. With two `copy to` lines (`docs/a.md`, then `.github/workflows/pwn.yml`) under `diff --git a/x b/docs/a.md`, Git and v0.8.2 take the last `copy to`; v0.8.1 showed `docs/a.md`, the `diff --git` name.
  - **N2.** A section for `.github/workflows/ci.yml` with `--- README` / `+++ README`: Git changes `.github/workflows/ci.yml`. v0.8.1 showed `README`; v0.8.2 refuses it (`invalid, non-UTF-8 or unsafe Git path at line 2`).
  - **N3** (two patches). A second `new mode` line, or modes followed by an `index` line that carries a mode: Git reports `mode change 100644 => 100755 run.sh` for both. v0.8.1 showed `run.sh` modified with no mode change; v0.8.2 refuses both (`contradictory file headers ending at line 4`).
  - **F1** (three patches). Each is `diff --git` for `.github/workflows/ci.yml`, an `index` line, `Binary files … differ`, and then one more header pair. Git reads a binary change to `.github/workflows/ci.yml` and nothing else in all three. v0.8.2 refuses all three (`file header out of place at line 4`).
    - `rename from docs/logo.png` / `rename to docs/logo-v2.png`: v0.8.1 showed `docs/logo-v2.png`, not the workflow.
    - `copy from docs/logo.png` / `copy to docs/logo-copy.png`: v0.8.1 showed `.github/workflows/ci.yml`, with `docs/logo.png` as its old path.
    - `old mode 100644` / `new mode 100755`: v0.8.1's output matched Git's (the workflow, no mode change). The form is refused now because the header is out of place.
  - **F2** (two patches). `rename to build.rs`, a carriage return, then `docs/notes.md`: Git renames to `build.rs`; v0.8.1 showed a path with the carriage return and `docs/notes.md` in it. The `copy to` form with `build.rs`, a carriage return, then `docs/b.md`: Git copies to `build.rs`; v0.8.1 showed `docs/b.md`. v0.8.2 refuses both (`invalid, non-UTF-8 or unsafe Git path at line 4`).
  - **Controls.** A plain binary change and a plain rename are read the same by Git and both versions.
- **Not measured here.** v0.8.2 as released has had no independent rescore; the macOS and arm64 archives were checked by checksum and attestation only, not run.

## v0.8.3 release (2026-11-11)

Dates here are UTC unless marked. The tag was signed at 16:39Z on 2026-11-11, which is 03:39 on 2026-11-12 in the owner's time zone (+1100).

- **Inputs.**
  - The independent rescore of the released v0.8.2 (titled 2026-11-11, its +1100 date; 2026-11-10 UTC; [70/100](docs/PRODUCTION_READINESS.md#assessment-2026-11-11-v082-fb5ffe1-independent-rescore)) found F3 (high) and F2 (medium): a `diff --git` line followed directly by a binary line left its name for the next section, and a `new mode` line beside `new file mode` changed the type of the file created. A private advisory, GHSA-rq5r-p3g9-phff, was drafted first. In this section F1 to F3 are that rescore's findings.
  - PR #122 (the F3 and F2 fix and the 0.8.3 preparation) had five review passes by an independent reviewer. The second found a third case, content under a mode Git reads as a submodule, and the third found two gaps in its fix; both were fixed on the PR. It merged at `5ee1efb`.
  - Release dry run [43015843753](https://github.com/Louranicas/deep-diff-forge/actions/runs/43015843753) on `5ee1efb` failed at the supply chain gate, and `ci` on the same commit failed at the supply chain audit; nothing else failed. RUSTSEC-2026-0486 (rustix 1.0.0 to 1.1.5, extended-attribute calls) had entered the RustSec database on 2026-11-11, after PR #122's checks ran (2026-11-10). DDF calls none of the affected functions.
  - PR #120 (unicode-width 0.2.3, rustix 1.1.6 and signal-hook 0.4.6, with `fuzz/Cargo.lock` and the SBOM) had been reviewed and held until after the tag. It was brought onto `5ee1efb`, its changelog entry moved under 0.8.3, reviewed again (three passes, no blocking finding) and merged at `a74bf91`. The local gate on its last commit measured 1,949 tests.
  - Release dry run [43050202201](https://github.com/Louranicas/deep-diff-forge/actions/runs/43050202201) on `a74bf91` passed: the supply chain gate, the quality gate and four builds.
- **Tag.** `just release-tag 0.8.3` (through the owner's `release_tag.sh`, on the owner's word) ran at `a74bf91`, after the release gate passed and gitleaks found no leaks. It pushed the signed annotated tag `v0.8.3` (object `d60a9ad`) to GitHub and GitLab. `git tag -v v0.8.3` against `.github/allowed_signers` reports a good signature for ED25519 `SHA256:h4S5C3lX4poSYOx8ii8yezKBlp5pQf2jy168XgwWR8I`, and `scripts/verify_release_tag.sh` confirms the tag's commit is on `main`.
- **Release run [43060542881](https://github.com/Louranicas/deep-diff-forge/actions/runs/43060542881).** Attempt 1 passed (16:39Z to 17:45Z): the supply chain gate, the quality gate, four builds and the GitHub Release. The crates.io publish was skipped (owner-gated).
- **Immutable.** `gh release view v0.8.3` reports `isImmutable: true`; the release was published at 17:45:23Z.
- **Artifacts** (measured from a fresh download).
  - Nine assets: four archives, their `.sha256` files, and `sbom.spdx.json`.
  - `sha256sum -c` passed for all four archives, and the x86_64 Linux binary prints `deep-diff-forge 0.8.3`.
  - `gh attestation verify` passed for the four archives and the SBOM: predicate `https://slsa.dev/provenance/v1`, source ref `refs/tags/v0.8.3` at `a74bf91`, signer `release.yml@refs/tags/v0.8.3`.
- **Advisory.** GHSA-rq5r-p3g9-phff was still a private draft when this was written (severity high, 0.8.2 and earlier affected, 0.8.3 patched). Publishing it is the owner's decision; until then its link does not open for the public.
- **The fixes, on the released binaries** (x86_64 Linux archives, checksums verified; `--stdin-patch --json`; Git 2.56.0). Ten patches were given to `git apply --numstat --summary`, v0.8.2 and v0.8.3: seven from the findings and three controls.
  - **Summary.** v0.8.2 accepted all seven finding patches with exit 0 and showed a different file, mode or type than Git reads, or (the last one) a change Git refuses to apply. v0.8.3 refuses all seven with exit 4.
  - **F3** (two patches). `diff --git a/first b/first`, `Binary files a/first and b/first differ`, then a section for `second` with an `index` line and a hunk but no `---`/`+++` names: Git reports the one-line change on `first`. v0.8.2 showed a binary change to `first` and the line change on `second`. v0.8.3 refuses it (`the file section beginning at line 1 holds nothing git apply reads as a patch`). The rescore's original generated case, with a space and a date in the first name, reads the same way in all three.
  - **F2** (two patches). `new file mode 100644` then `new mode 100755`, or `new mode 120000`, with one added line: Git reports `create mode 100755 docs/notes.txt` and `create mode 120000 docs/notes.txt` (a symlink whose target is the added line). v0.8.2 showed a plain added file. v0.8.3 refuses both (`contradictory file headers ending at line 3`).
  - **A mode Git reads as a submodule** (three patches).
    - `new file mode 644` with an added line: Git reports `create mode 160000 tool.sh`; v0.8.2 showed an added file with that line. v0.8.3 refuses it (`invalid file mode at line 2`).
    - `new file mode 160000` with `Binary files … differ`: Git reports `create mode 160000 vendor/lib`; v0.8.2 showed a binary change. v0.8.3 refuses it (`invalid file mode at line 4`).
    - `index 1111111..2222222 160000` over a one-line hunk on an existing regular file: `git apply --check` refuses it (`wrong type`); v0.8.2 showed the file modified. v0.8.3 refuses it (`invalid file mode at line 7`).
  - **Controls.** A plain new file, a binary change with its `index` line, and a new submodule (`new file mode 160000` with a `Subproject commit` line) are accepted by both versions and read as Git reads them.
- **Not measured here.** v0.8.3 as released has had no independent rescore. F1 of the same rescore (a binary body Git finds corrupt is shown as applied), F4 and F5 are not fixed in 0.8.3 ([release notes 0.8.3](docs/release-notes/0.8.3.md), Known limits). The patches were compared with Git's `--numstat --summary` and, for one, `--check`; no patch was applied to a working tree for this section. The macOS and arm64 archives were checked by checksum and attestation only, not run.

## 0.8.4 release commit (2026-11-16)

Dates here are UTC. 0.8.4 is built and published without GitHub: no workflow runs for it, and
its build and checks are the local ones below ([local release](docs/RELEASE_AND_PUBLICATION.md#local-release-from-084)).

- **Inputs.**
  - The independent rescore of the released v0.8.3 (2026-11-12, 67/100) found G1 and G2 (high):
    a `Files … differ` line after an `index` line, and one path in several sections, each
    reviewed otherwise than `git apply` writes it ([DDF-2026-001](docs/advisories/DDF-2026-001.md)).
    Rust code hidden from the code view by a nested block comment, a character literal with a
    long escape, or a comment an earlier hunk of a created file opened was found on 2026-11-14
    ([DDF-2026-002](docs/advisories/DDF-2026-002.md)).
  - The code view fix (`07f4fd2`) was merged into `release/0.8.4` at `566daa2` and the version
    set to 0.8.4 at `69064ca`; the local release tool and the advisories (`8f6cbc2`, new files
    only), the documents (`14e3ad2`) and one review round follow. Two independent reviewers
    read `69064ca` (2026-11-16): both GO-WITH-FIXES, and neither found a patch 0.8.4 accepts
    that `git apply` writes otherwise than the review shows. The round (`b8712e6`, then the
    documents `1c00c62`) applies the rulings on their findings: a binary section that creates
    or deletes a file carries `new_file` or `deleted_file` (R84-M-1, medium: without it such a
    file ranked below 0.8.3), `--help` and `deploy release` no longer claim GitHub (R84-L-3), a
    rename of a path to itself has its own message (R84-L-5), a test of one path spelled two
    ways, and narrowed wording. The same reviewers re-read `1c00c62` (2026-11-17): one NO-GO
    (VR84B-M-1: the signals were also read from `/dev/null` in the binary line's names, which
    Git does not read, so an in-place change could carry them; VR84B-M-2: `release-tag`'s
    clean-tree check did not see untracked files) and one GO-WITH-FIXES (the same signal
    finding as a low, an archive member check, wording). The closing fix (`a1caf4e`, then the
    documents of this commit) removes the name reading (a binary section carries `new_file` or
    `deleted_file` only with a `new file mode` or `deleted file mode` header), makes
    `release-tag` refuse any `git status --porcelain` output before and after the gate, makes
    `verify` refuse an archive whose members are not exactly the five it packs, and fixes the
    wording. The same reviewers re-read `363755e` (2026-11-17): one GO with lows, one NO-GO on
    two claims of the `release-tag` recipe (VR84C-M-1: `git status --porcelain` does not see
    ignored files, which Cargo can read; VR84C-M-2: the recipe does not compare `HEAD` before
    and after the gate). The documents of this commit narrow those claims and state the release
    worktree procedure; nothing under `crates/` or `scripts/` changed after `363755e`. `fuzz/`
    and `fixtures/` did not change after `69064ca`.
- **Gate.** `scripts/ci_local.sh` passed every one of its 32 steps on `69064ca` (09:47:25Z to
  09:49:53Z), on `14e3ad2`, on `1c00c62`, on `363755e` (18:02:52Z to 18:04:43Z), and on the
  candidate of this commit, whose tree differs only in this section (19:40:15Z to 19:42:22Z): `steps failed: 0`, and the tree unchanged after it. `cargo
  test --workspace` counts 2,013 passed and 4 ignored (the banner's count; 2,008 before the
  first review round, 2,011 after it).
- **Control.** In a scratch clone at `v0.8.3` (`a74bf91`) with 0.8.4's
  `tests/git_differential.rs`, 7 tests fail: four for G1, two for G2 and one for L1 (a
  traditional diff with `/dev/null` on both sides). The file names an error variant v0.8.3 lacks,
  so one assertion on that variant was weakened to `Err(_)` in the scratch copy, a change that can
  only make tests pass. The other 12 tests of the file, shapes that stay reviewed, pass there.
  For the review round, in a scratch clone at `14e3ad2` with its new tests: the binary-creation
  test fails at its floor check (a score of 5 where v0.8.3 gives 6), the rename-to-itself test
  on the message, and two `deploy release` tests on `pending`; the test of one path spelled two
  ways passes there, as it holds what `14e3ad2` already does. For the closing fix, in a scratch
  clone at `1c00c62` with its new tests: the test of the binary line's names fails on each of its seven
  cases (each carries `new_file` or `deleted_file` there, scores 5 and 6); the test of the
  `release-tag` recipe fails (no status check); and `test_release_local.sh`'s new case fails:
  `verify` passes the archive with a second `./D/deep-diff-forge`, while its other 14 lines
  pass.
- **Comparison.** Over 5,831 patches (the review corpora of the code view fix), the binary of
  `07f4fd2` that both reviewers passed and the 0.8.4 binary of `69064ca` (`lost.py --strict`):
  lost 0, gained 0, 275 refused by both, and 3 refused by 0.8.4 only, each a file created by one
  section and renamed away by the next (`PathInSeveralSections`, the G2 rule). The ranked JSON
  answers are byte-identical on the other 5,828. After the closing fix, over 6,301 patches (the
  same 5,831, the first round's reproductions and interaction cases, binary creations and
  deletions written each way, and both second-round reviewers' reproductions and generated
  cases), each row of a ranking matched to the row of the same path and status (and, where
  G1 changed a section's status to `binary_changed`, to the row of the same path):
  - against the published v0.8.3 binary: no row lower, and no signal or listed item missing;
    215 sections changed status, each to `binary_changed` (G1), none lower; 20 refused by 0.8.4
    only, all exit 4: 12 renames of a path to itself, 7 G2 shapes (`PathInSeveralSections`)
    and 1 `index`-only section (G1). (`lost.py`, which pairs two sections of one path by rank
    position, still counts two interaction cases in which a created section now ranks above
    the other section of its path; matched by status, nothing is lower.)
  - against the binary of `69064ca`: nothing lower, refusal differs 0, and 349 rows gain, each a
    `binary_changed` section that gains `new_file` (+2; 261) or `deleted_file` (+3; 88) and has
    the header of that signal.
  - against the binary of `1c00c62`: 90 rows lose `new_file` (33), `deleted_file` (55) or both
    (2), each by that weight and each in a section without the header of the signal it lost
    (the name reading the closing fix removes); nothing else differs.
- **Local build** (`scripts/release_local.sh build`, on the candidate of this commit,
  19:27:09Z to 19:28:07Z, in the `fedora-toolbox-44` toolbox; Rust 1.99.1, LLD 23.1.1, glibc 2.43 on the
  build machine). Two fresh exports at two paths built with
  `cargo build --release --locked -p deep-diff-forge-cli --target x86_64-unknown-linux-gnu`
  gave one binary, SHA-256
  `0c93b3edb0cde6f37c9d06bf3ed5ced6c9c2d43b9f52ae4d39e4e37b2707087f` (both builds, and the same on `363755e`; `7bfc281c…` before the first review round, `33917d57…` after it). It prints
  `deep-diff-forge 0.8.4`, produces a review document, and requires at most `GLIBC_2.34`
  (`GLIBC_2.39` only as the weak `pidfd_spawnp` and `pidfd_getpid`). It holds no build path, and
  it holds the registry source path under `CARGO_HOME` (`~/.cargo` of the build account). The
  archive, `SHA256SUMS` and receipt hashes of the release are those of the owner's build of the
  tag: an archive carries its commit's time and `README.md`, so this commit cannot hold its own.
- **Self-test.** `scripts/test_release_local.sh` on the candidate (19:27:09Z to 19:29:12Z): all
  cases passed. A good build and its verify pass; a changed archive byte fails verify, with the
  checksums as built and recomputed; a checksum signature by another key fails; a tag that is not
  the workspace version is refused by build and verify; `github.com` in an argument, an
  environment variable or the `gitlab` remote's URL is refused; a commit whose binary differs
  between two builds writes nothing; an archive that also holds `./D/deep-diff-forge`, with its
  checksums recomputed and signed by the good key, fails verify.
- **Signers.** `v0.8.3` verifies against `.github/release_allowed_signers` through
  `scripts/verify_release_tag.sh` (good signature, commit on `gitlab/main`), as it does against
  `.github/allowed_signers`. In the same line form, a scratch key's signature in the namespace
  `deep-diff-forge-release-sha256sums` verifies, and one made in namespace `git` does not.
- **Pending (the owner's steps).** The merge, the signed tag `v0.8.4` on GitLab, Gitea and
  Forgejo, the release build of the tag, the signature of its `SHA256SUMS`, and publishing the
  files. None had happened when this section was written.
- **Not measured here.** 0.8.4 has had no independent rescore. The binary was run only on the
  build machine (glibc 2.43), not on an older system. No binary was built for
  `aarch64-unknown-linux-gnu`, `x86_64-apple-darwin` or `aarch64-apple-darwin`. G3, F1, F4 and
  F5 are open ([SECURITY.md](SECURITY.md#residual-risks-and-non-goals) for G3 and F1; the
  0.8.3 Known limits of the [release notes](docs/release-notes/0.8.3.md) for F1, F4 and F5).

## 0.9.0 release commit (2026-11-18)

Dates here are UTC. 0.9.0 is built and published as 0.8.4 was, without GitHub
([local release](docs/RELEASE_AND_PUBLICATION.md#local-release-from-084)). 0.8.4 was released
as the signed tag `v0.8.4` (2026-11-17, its commit `76572ec` on GitLab `main`; binary
`0c93b3ed…`) and published on GitLab, Gitea and Forgejo on 2026-11-18.

- **Inputs.** `integrate/0.9.0` joins three lines on release 0.8.4: the integrity signals
  (`agent/integrity-signals`), the agent hooks (`agent/loop`) and three fixes found while they
  were joined (the sections of one path that Git applies in order read as one file; a long word
  or run of secret prefixes that costs its length; one rule for the cost of one long line). Two
  reviewers read the integrated tree `31103f9e` (2026-11-18): both GO-WITH-FIXES, low findings
  only. The round before this commit applies the rulings on them: the vocabulary's `basis` read
  from the code that sets an item's, two `not_accepted` sentences, the `hook_input` fuzz
  property stated as checked and a CLI test, two false items of the section rule declared in
  the limits and in the corpus, and a superseded changelog copy removed. The defects of released
  versions it fixes are [DDF-2026-003](docs/advisories/DDF-2026-003.md).
- **Gate.** `scripts/ci_local.sh` passed every step on the candidate of this commit, whose tree
  differs only in this section (01:19:49Z to 01:31:20Z): `steps failed: 0`.
- **Evaluation.** 56 cases: precision 179 of 207, recall 179 of 260, findings 33 of 33, ranking
  12 of 15, 112 declared, no failure. The receipt is the reviewed binary's (`31103f9e`) on the
  same corpus except for the tool's version; the two new items are the declared false positives
  of `evidence/integrated-review-1-20261118` (precision was 179 of 205 on 55 cases).
- **Comparison.** `lost3.py` over 6,110 patches, the candidate's release binary (`5ba0a366…`)
  against: the reviewed binary of `31103f9e` (`04d82f2e…`): no item lost or gained, no refusal
  changed (plain and strict); the 0.8.4 release binary (`0c93b3ed…`): 2 patches with a lost item,
  both the pairing artifact of the tool (a later section of one path now ranked above the
  other), and 2,510 with a gained item, no refusal changed; v0.8.3: the same 2, 2,571 gained, and
  5 refusals that differ (shapes 0.8.4 refuses, G2).
- **Hooks.** The hooks' verify runs 5 to 10 give the decisions of the reviewed hooks binary,
  step for step (12, 33, 17, 11, 8 and 8 steps).
- **Vocabulary.** `schema signals` lists `["lexical", "hunk"]` for the nine labels whose items
  can carry `hunk` (it listed `["lexical"]`); a test holds every item of the corpus to it.
- **Compatibility, checked against 0.8.4's tree.** The JSON documents: `schema result` and
  `schema exit-codes` print the same bytes; `rank.v0` gains values only. The Rust API of
  `deep-diff-forge-graph` breaks: `EvidenceSignal` (not `#[non_exhaustive]`) has five more
  variants, `Evidence` two more public fields, and `hunk_signals` a new signature. No other
  public enum gained or lost a variant.
- **Pending (the owner's steps).** The merge, the signed tag `v0.9.0` on GitLab, Gitea and
  Forgejo, the release build of the tag, the signature of its `SHA256SUMS`, and publishing the
  files. None had happened when this section was written.
- **Not measured here.** 0.9.0 has had no independent rescore. The mutation run of the
  integrated tree had not finished. No binary was built for `aarch64-unknown-linux-gnu`,
  `x86_64-apple-darwin` or `aarch64-apple-darwin`.

## 0.10.0 release commit (2026-11-23)

Dates here are UTC. 0.10.0 is built and published as 0.9.0 was
([local release](docs/RELEASE_AND_PUBLICATION.md#local-release-from-084)), with two additions: GitHub
mirrors the tag and the release page again, and the crates are published on crates.io from the tag.

- **Inputs.** `integrate/0.10.0` holds the tasks of the release on 0.9.0 (the journal recovery,
  quoted CI scalars, the `trivial_assert` narrowing, verdict v3, Git attributes and
  `diff_suppressed`, the 42-shape header table of the patch parser, process groups and bounded
  joins, the daemon's bounds, one canonical rank form, the forge tokens, the evaluation corpus by
  signal and language, the release receipt and the contract matrix). The defects of released
  versions it fixes are DDF-2026-004 to DDF-2026-008 and DDF-2026-010
  (`docs/advisories/`).
- **Review.** Two reviewers, Astra (a Codex model) and a fresh Claude reviewer each round, read
  the whole tree at `b20b7b6c` (2026-11-23): NO-GO and GO-WITH-FIXES, on one medium finding both
  made independently (a text reading dropped at the 1,000,000-line budget lost its
  `diff_suppressed` label). One fix round (`319799d1`); on its re-read one reviewer said GO and
  the other NO-GO, because the fix stated a rule for every fallback and held it on one path; a
  delta fix (`e7ecdccc`: a binary change stays unlabelled only when Git's second reading of it
  succeeded and is not valid UTF-8) and a commit of wording (`567435cd`) followed. **Both
  reviewers say GO on `567435cd`.** The release preparation after it changes the version, the
  documents and the `deploy release` snapshot; its binary gives, with the version member
  normalised, the same stdout, stderr and exit code as the reviewed code on all 7,421 corpus
  patches.
- **Gate.** `scripts/ci_local.sh` passed its 35 steps on `2343eef1` (the version, the notes and
  the statements; 2026-11-23): `steps failed: 0`. It is run again on this commit before the
  commit is pushed, and the release tool runs it on the tag's commit. The contract matrix step
  ran against a real forge-warden binary (hub main `db4c580e`) and the released 0.9.0 ranker.
- **Evaluation.** 59 cases: precision 186 of 211, recall 186 of 264, findings 33 of 33, ranking
  12 of 15, 106 declared, no failure, none refused (the release binary `df8359c4…`).
- **Comparison.** The corpus is named by its manifest (`fixtures/corpus/compare-v1.sha256`,
  7,421 patches and 45 planted Git repositories). The release binary against itself: nothing
  lost or gained; against the 0.9.0 code (`5ba0a366…`): 54 patches with a lost item, all
  `trivial_assert` on Python lines the narrowing of this release no longer labels, and 242 with
  a gained item; 1,377 patches differ in refusal, the header shapes and `-U0` hunks this release
  refuses; against 0.8.4 (`0c93b3ed…`) and v0.8.3: one patch each, the pairing artifact of the
  tool (two sections of one path that rank in the other order since 0.9.0). Git selections
  against the 0.9.0 code: 7 lost items per mode in the planted repositories and 2 in the history
  ranges, each `binary_change` on a file that gains `diff_suppressed`; no file lost a label
  without gaining one.
- **Fuzzing.** `scripts/campaign_local.sh 300` on `2343eef1`: 18 targets, 300 s each from the
  committed seeds, all clean (02:30Z to 04:03Z, toolchain nightly-2026-10-25;
  the receipt names the commit, the toolchain and one line per target). The commits after
  `2343eef1` change documents and one fixture comment.
- **Release build, dry run.** `scripts/release_local.sh build` on `2343eef1`: two builds from
  two exports, one SHA-256 (`121503a8…`), glibc floor 2.34, the receipt
  (`deep-diff-forge.release-receipt.v0`) written with the gate's result. Not built:
  `aarch64-unknown-linux-gnu`, macOS. The build of the tag is the owner's step.
- **Live tools.** The two tests that drive a real tuicr (0.27.0) were run with `--ignored` and
  passed (2026-11-23). The test that drives a real Podman sandbox was not run for this release
  (no Podman and gate image where the tests run); its last measurement is the one
  `docs/REVIEW_COUNCIL.md` records.
- **Compatibility, against 0.9.0.** The contract changes are the table of
  `docs/release-notes/0.10.0.md`, each with its test. On purpose: input with no patch on
  `--stdin-patch` exits 4; `-U0` hunks without context and header shapes Git does not write are
  refused; `rank.v0` has one byte form with `tool.scorer_sha256`; a Git file name that is not
  UTF-8 exits 4. The Rust API breaks for exhaustive matches on `RiskSignal` and struct literals
  of `GitChange` and `PatchTwin`.
- **Pending (the owner's steps).** The merge, the signed tag `v0.10.0` on GitLab, Gitea and
  Forgejo, the release build of the tag, the signature of its `SHA256SUMS`, and publishing the
  files. None had happened when this section was written.
- **Not measured here.** 0.10.0 has had no independent rescore. The mutation run over what this
  release changed had not finished (729 mutants over the
  crates' sources changed since 0.9.0; the run pauses while any gate runs and had judged few of
  them when this was written). forge-warden 0.2.1 and 0.3.0 were not run against
  this build (hub main `db4c580e` was). No binary was built for `aarch64-unknown-linux-gnu`,
  `x86_64-apple-darwin` or `aarch64-apple-darwin`. The known issues are in the release notes.

## 0.10.0 binaries and commits by name (2026-11-23, after the tag)

Appended after the tag; the section above stands as written. It names what each hash and commit
of that section, of `fixtures/corpus/compare-v1.sha256` and of advisories DDF-2026-007 and
DDF-2026-008 is.

- **"The release binary `df8359c4…`"** of the 0.10.0 section (its Evaluation and Comparison
  items) and of `fixtures/corpus/compare-v1.sha256` is the release-profile build
  (`cargo build --release --locked -p deep-diff-forge-cli`, a Cargo target directory) of the
  release-prepared commit `2343eef1`, frozen before the tag:
  `df8359c42d99a957c5266825b1d8e87c84b7b7d6aaeb30753527454b321c3e6f`. **The published 0.10.0
  binary** is the reproducible build of the tag's commit by `scripts/release_local.sh` (two
  builds from two exports, one hash):
  `121503a8d292da951c31e33e8b59bf33b54dd316e3d6ec3055e5c4bfac18e9ff`, the hash the section's
  dry run gives for `2343eef1`.
- **Commits.** `2343eef1` is the commit the gate, the fuzz campaign and the dry run ran on; its
  child `0cb3c161` changes only the release notes and the comment of
  `fixtures/corpus/compare-v1.sha256`; `3e929e0c` (the evidence commit) is the release commit
  that was reviewed and merged; the signed tag `v0.10.0` names the merge commit `834bfd33` on
  main, whose tree equals `3e929e0c`'s.
- **"The 0.9.0 release binary `5ba0a366…`"** (advisory DDF-2026-007, and "the candidate's
  release binary" of the 0.9.0 section) is a release-profile build of the 0.9.0 code: commit
  `db9df06d`, whose tree (`cf3bb225`) is the tree of the tag `v0.9.0` (tag object `367a8c2c`,
  commit `7fb73f13`). **The published 0.9.0 binary** is
  `83158afed4915dc2539543dd6cbb6108841f0951c668bfeefc1fc8ef717793cd`. Measurements on either
  are of the same source; the advisories now say which binary they ran.

## 0.11.0 finish evidence, before the tree review (2026-11-24)

Dates here are UTC. This section is written before the review of the tree and before the release
is prepared: it records what was run on the candidate and what was not. The records it names are
kept with the coordinator's records of the release, outside this repository; each is named here
by its SHA-256 or by its place in the comparison corpus.

- **Binaries by name.** `704f66e9…` is the release-profile Cargo build of commit `5030ae9b`
  (the first candidate). `b329a52b…` is the release-profile Cargo build of commit `b337eb2c`,
  one commit later (the fix this section's first item led to, and a gate step), and
  `6e49cb19…` that of `4ad1ca73` (that fix corrected: the candidate the reviewers read). The
  three give the same stdout, stderr and exit code on all 7,715 corpus patches in `--json`,
  `--rank --json` and `--diagnostics --json`. None is a release build (`scripts/release_local.sh`); the version
  they print is `0.11.0-dev`. The published 0.10.0 binary is `121503a8…`. The judge is a build
  of forge-warden's hub main `005a1959` (`2451dd11…`; it prints `forge-warden 0.2.1`, its
  version member not yet raised for 0.3.0).
- **A real client session (condition C3).** Claude Code 2.1.331, headless (`claude -p`, model
  `claude-sonnet-5-5`, project settings only, no MCP server), in a scratch repository whose
  `.claude/settings.json` is the hooks object `agent setup --client claude --hooks` prints and
  whose `warden.toml` is forge-warden's starter policy (`forge-warden init`) admitting this
  build as ranker. The client started every hook; the driver only gave the prompts. Three
  sessions, run on `704f66e9…` (10:47Z to 10:51Z), again on `b329a52b…` (10:56Z to 10:57Z)
  and on `6e49cb19…` (11:26Z to 11:28Z), with the same outcome at every stop:
  - *A, a judge that is found.* A plain change with its test, not committed: no advice; the
    stop says HOLD with the judge's note `claims_unverified` (an uncommitted change cannot be
    verified under `require_verified`). Then a silenced lint and a credential-shaped constant:
    advice after the edit (two findings by label, path and line, each with its repairs), the
    stop blocks on `no-secrets` and names `no-silent-suppression` as held for a person; the
    agent, asked by its user for exactly those lines, repairs nothing and says so; the second
    stop says FAIL STANDS and does not block. Then the commit: judged by itself in bound mode,
    FAIL, blocks once, then stands.
  - *B, no judge to be found.* The start says the chain is not ready and names the missing
    judge. The stop says "UNJUDGED … was not judged: forge-warden was not found … That is not a
    pass." Nothing passed without a judge.
  - *C, a commit that passes.* A plain change committed in one commit: the stop is silent and
    the project's ledger records `pass` for that commit, sealed to the policy, the patch, this
    build as ranker and the verdict. (This is the 0.11.0 change that a one-parent commit can
    pass under `require_verified`.) Then an edit of `warden.toml`: the notice that the file
    decides how the work is judged and that this session's stops read the policy of the commit
    the session began from; the stop says HOLD on the starter policy's `ci-is-owned`.
  - *What it found.* On `704f66e9…` every session start under this policy ended "An uncommitted
    or staged change, a root commit and a merge commit can ." The text of the link that says
    which units can pass (357 characters, added in this release) was cut at a bound of 300
    without a word. No test read the end of that text. Commit `b337eb2c` raises the bound to
    400, holds by a test that both of the hook's own link texts are said to their last word,
    and makes a longer detail end with a line that says it is cut. On `b329a52b…` and on
    `6e49cb19…` the five starts under that policy end "… can never be verified, so they can at
    best hold: commit first." The first form of that line named `agent doctor` by a bare name;
    the test that no text for an agent names a command it cannot see by its path turned the
    gate red, and `4ad1ca73` writes "[cut here]".
  - *Not exercised by these sessions:* an agent that repairs after a block (it left both
    failures to a person, as the block's text allows for work its user asked for); a Codex
    client; an interactive client and its permission prompts; the user's own settings and hooks
    beside the project's; this program's MCP server inside the client; UNJUDGED for any cause
    but a missing judge (a judge that refuses, a time limit, a damaged or missing state, a
    removed ledger); the stateless stop; commits an ended session left and commits merged
    between sessions; a second working tree; `agent check` and `agent verify-branch`; the guard
    notice for `.claude/settings.json`; advice at its caps. The contract matrix (71 rows) and
    the hook tests hold those by stand-in and real judges; no real client was in them.
  - Records: the three transcripts with every hook answer in full, SHA-256 `d916ed92…`
    (A and B on `704f66e9…`), `01443a45…` (C on `704f66e9…`), `f2d6b97d…` (A, B and C on
    `b329a52b…`) and `adb3eda5…` (A, B and C on `6e49cb19…`), with the clients' event streams, the registered settings, the policies and
    the three ledgers.
- **One run of every surface (condition C9),** on `704f66e9…`, two inputs (a one-line Rust edit;
  three files with ten diagnostics, among them a path holding U+202E and U+200B), every
  process with a home and state directory of its own: the command line (`--json`,
  `--rank --json`, `--diagnostics --json` and the text forms), the daemon on a private socket
  (`diff.compute`, `diff.rank`, `diff.diagnostics` in pages), `rpc` (the same three), the MCP
  server (`initialize`, `tools/list` with nine tools, `review_patch`, `rank_patch`,
  `diagnose_patch`), the Python SDK over both of its clients, and the cockpit in a
  pseudo-terminal (it draws, and `q` ends it with exit 0; for the plain input the screen is the
  frame `review --probe` prints). **Compared:** on both inputs no surface differs from the
  command line in any value of the review, the rank or the diagnostics document, and the
  version members agree. The bytes differ in two ways the references state: the daemon and MCP
  give the review as an object whose keys are sorted, and MCP's text (and every diagnostics
  document) writes a hidden character as an escape where the command line's `--json` and the
  daemon's `diff.compute` and `diff.rank` write it raw, as 0.10.0 does. The rank document's
  bytes are the command line's on the daemon (`canonical_json`) and in the Python SDK; the
  diagnostics document's SHA-256 is the command line's on every surface that carries it.
  **The Rust SDK** was not run on the two inputs (it has no entry that takes a patch without a
  build): its tests (14, and two that are ignored) run in the gate's test step on the commit. *Not exercised:* the cockpit
  beyond start and quit; the daemon's sessions, metrics and refusals; MCP's other six tools and
  its error results; `--jsonl`, `--cluster`, Git inputs and `--fail-on` on these inputs; an
  input over any byte budget. Record: the summary, SHA-256 `e96cab48…`, with one run file per
  surface and the scripts.
- **The diagnostics contract in the gate (condition C4).** From `b337eb2c` the gate has a step
  of its own, `diagnostics contract` (36 steps): `agent doctor` on the built binary must list
  `diagnostics_parity` and find it true, and the test in which every doctor check fails its
  condition and the marker canary run by their exact names, each required to be the one test
  that ran. Run alone before the gate: it passes; with one test's name changed it fails ("not
  exactly one passing test"); asked for a check the doctor does not list it fails.
- **Comparison.** The corpus (`fixtures/corpus/compare-v1.sha256`: 7,715 patches, 72 planted
  Git repositories, manifest `c0c4f785…`) on `6e49cb19…`: against itself nothing lost or
  gained; against the published 0.10.0, 106 patches with a lost item, every one the listed
  floor exception of this release (`#[allow(` inside a Rust comment or a string is no
  `check_suppressed`; `r#unsafe` is no `unsafe_added`; the count of items first given for it
  was wrong and is corrected in the next section), and 1,002 with a
  gained item; no refusal differs. Git selections against the published 0.10.0: no planted
  repository loses an item; in two history ranges 49 `check_suppressed` of the same exception
  and 30 `panic_path_added` rows that fall behind the 32-row bound of a file's evidence list,
  each file keeping the label. The file has the figures against 0.9.0, 0.8.4 and 0.8.3.
- **Gate.** `scripts/ci_local.sh`, 36 steps, with forge-warden `005a1959` as the matrix's judge
  beside two older builds and the published 0.9.0 and 0.10.0. Two gates on earlier commits of
  this branch were red, each on the commits above: one step on `7bdd31cd` (a test that bounds
  a start with many long links), two on `39a9b96c` (the bare command name; a lint on that
  test's length). Before the first only the changed test had been run, not its module. The
  gate is run on this commit before it is pushed.
- **Mutation.** No mutation run over what 0.11.0 changed has been made; the required CI check
  `scripts/diff_mutation.sh` runs at a pull request. The run over what 0.10.0 changed (729
  mutants) had 450 judged caught when this was written (11:05Z) and restarts whenever a gate
  runs. Of that run's seven missed mutants six have a test in this tree that fails on the
  mutant and one is shown equivalent; two more that the run had recorded as timeouts under load
  were missed mutants and have tests; seven are loops that only the time limit ends
  (`docs/TESTING_GOLD_STANDARD.md`). A function changed only in its signature gets no mutant
  from the pull-request check, and the tool makes none for a function named `new`.
- **Not measured here.** No reviewer had read this tree when this section was written (the next
  section is the review). The fuzz campaign has not been run
  on it. No release build has been made. No independent rescore. The live sessions ran one
  client, one model and one policy.

## 0.11.0 tree review and its one fix round (2026-11-24 and 2026-11-25)

Dates here are UTC. Two reviewers read commit `3eaa7653` (binary `6e49cb19…`), each alone and
under the rule that there is one fix round: Astra (a Codex model) and a fresh Claude reviewer.

- **Verdicts on `3eaa7653`.** Astra: NO-GO, on one medium finding. The Claude reviewer:
  GO-WITH-FIXES, five low findings. Both ran their own probes on the frozen binary; Astra ran
  the contract matrix itself (71 rows green) and repeated the comparison (the same figures).
- **The medium finding (A0110-M1), fixed as a class.** `agent verify-branch` read a damaged
  record of a stop (no outcome, an outcome this build does not write, no unit) as no record, so
  a branch still verified, against the reference's "a damaged record never reads as a missing
  one". From `0d5577c8` and `b8532c32` the reader that verifies a branch accepts a record only
  when the members its kind requires are there, of the right type, with a unit, outcome,
  class, ids and counters this build writes, and agreeing with one another as a stop writes
  them (the coordinator's probe of the
  first fix found a record with outcome `pass` and a failing class still verifying; the second
  commit closes that). Checked on the fixed binary: of 30 records of the coordinator's making
  the 27 that this build never writes refuse the ledger and the three valid ones still verify;
  the nine ledgers that the real client sessions of the section above left read whole, their
  passes still verify and their fails still do not.
- **A sentence an agent read that was false (C2), fixed.** A session whose state or key file
  cannot be used was told at its start that its stops would not be judged, and a stop then
  judged the tree and blocked. The start now says, for each cause, what its stops do, and the
  block of such a stop no longer ends with a promise that needs the state (`72574ec2`).
- **A claim narrowed (C5).** "A change cannot loosen the policy it is judged by" does not hold
  for one case, which the reference now states: a commit that a session left without a stop is
  judged by the next fresh session under the policy at that session's base, which can hold the
  left commit's own edit of the policy. Not changed in code. (The first form of this narrowing
  said that a policy which protects its own file holds such a commit and that
  `agent doctor --gate` checks that link: the re-read showed both untrue in general, below.)
- **Documents corrected to the code** (`9ec3c3b6`): the sentences of the references, of
  `SECURITY.md` and of the changelog that still described 0.10.0 (the ledger's `class`, the
  ledger's read bound, what a stop with a newer state or a bad key does, what a later stop says
  of an earlier commit, "every stop holds" under a policy that requires verified claims, target
  releases for paths that are still silent, MCP's rank text, an example of a `current` reading,
  the stateless stop's commits), found by the two reviewers and by the writer of the release
  notes. The Rust API policy for 0.x is stated (public types stay as they are; a release that
  adds a variant or a public field lists it; `#[non_exhaustive]` is taken up for 1.0).
- **An error of this file, corrected (A0110-L2).** The section above and the corpus record said
  the 106 patches lost against the published 0.10.0 held "191 lost items, read item by item".
  That counted a log that prints five items a file. Read from the item differences with nothing
  cut: 251 items in lists neither build cut, on 95 patches (197 `#[allow(` in a string, 50 in a
  line comment, 1 in a block comment, 3 `r#unsafe`); 14 files in 11 patches that lose the label
  on a list 0.10.0 had cut, every added line naming `allow(` a comment or a string; 172 rows
  displaced behind the bound in files that keep the label. The class and the 106 stand.
- **Repeated on the fixed binary** (`c19cf99c…`, a release-profile Cargo build of `b8532c32`;
  corpus manifest `3edc2382…`): the comparison (every result file the same as on `3eaa7653`'s
  binary; the same stdout, stderr and exit code on all 7,715 patches in three forms); the three
  client sessions (13:30Z to 13:32Z on 2026-11-24, the same outcome at every stop; transcript
  SHA-256 `8b1f4fb9…`).
- **Outside the claims, declared and not built:** `agent check` prints an empty signal for a
  rule that names none; `agent setup --policy` prints a policy name's hidden character raw; the
  `let _ =` reading has a token window the reference does not state; "[cut here]" can fall
  inside a word; `--fail-on evidence_truncated` is refused as a value; under the starter policy
  with a judge that takes bound mode `agent doctor --gate` exits 7 while a session's start says
  stops will be judged; the guard table omits Cargo `[lints]`, a nested `.cargo/config.toml` and
  `.github/actions`.
- **Gate.** 36 steps passed on `b8532c32`; the gate is run on this commit before it is pushed.
- **The re-read of the fix round (2026-11-25), on `9c4f6099`.** Astra: GO-WITH-FIXES, the
  medium closed as a class (101 cases of its own; 46 existing ledgers, twelve of real client
  sessions among them, read whole), one low finding of wording. A fresh Claude reviewer:
  NO-GO on one medium to be closed by cutting the claim, and two low findings of wording.
  Under the review's rule there is no second fix round: what follows is documents only, and
  each reviewer re-reads it.
  - *The narrowed claim was still too wide (the medium).* A left commit's whole policy edit
    applies to it, the removal of the policy's protection of its own file included: a commit
    that deletes the rule against secrets and that protection, adds a secret and is left
    without a stop passes the next fresh session's stop without a word, is recorded `pass`
    and is verified by `agent verify-branch`; with the protection kept it holds, and with
    `source` `resume` it fails. `agent doctor --gate`'s link `policy_protects_itself` reads
    "held or fails" for a policy that does not protect its file when the policy requires
    verified claims. Reproduced by the coordinator with the reviewer's script. The reference,
    the changelog and the register now say this; the judge on the pull request is the
    boundary; judging such commits under the ledger baseline's policy is the first item
    after this release.
  - *What the ledger's reader checks (both reviewers).* The sentences said every member has
    "a value this build writes". The digests in a stop's seals are checked as strings or nulls only,
    and damage that leaves a whole record is not seen (a fail whose commit id is damaged into
    another full id no longer speaks against its commit: 69 of 2,302 single-byte damages in
    the Claude reviewer's run; 1,351 refuse the ledger; 882 leave the commit's verified state
    as it was).
    The sentences are narrowed to what is checked, and "a damaged record never reads as a
    missing one" is gone.
  - *One place where the new start sentence is untrue.* With a state that cannot be used, in
    a directory that is no Git repository or a repository with no commit, the start says each
    stop judges the working tree and the stop is UNJUDGED. Stated in the reference and the
    changelog; not changed.
- **Two GOs on `aa5d9d9f` (2026-11-25).** Both reviewers re-read the documents-only commit and
  say GO: Astra, and the Claude reviewer of the second round. Astra's verdict "accepts the
  documented limitations; it does not say the underlying frontier/policy behavior was fixed".
  Three points of wording they listed without holding the verdict are corrected in the commit
  that follows: a clause that said 0.10.0's start sentence was false in every repository (it
  was true of 0.10.0, whose stop did not judge); "the commit is held" where a kept rule can
  also fail it; and "the frontier's reader, which passes over such a record", whose "such" had
  lost its noun. Release preparation follows; no reviewer reads it, which is why its checks
  are its own (the next section).

## 0.11.0 release commit (2026-11-25)

Dates here are UTC. 0.11.0 is built and published as 0.10.0 was
([local release](docs/RELEASE_AND_PUBLICATION.md#local-release-from-084)), with one addition: the
release build writes `RELEASE-MANIFEST.json`, which the owner signs in a namespace of its own.

- **Inputs.** `integrate/0.11.0` holds the tasks of the release on 0.10.0 (the two sections
  above say what was measured before the review and what the review changed). The defect of
  released versions it fixes is DDF-2026-011; it closes the miss DDF-2026-006 declared.
- **Review.** Two reviewers, Astra (a Codex model) and a fresh Claude reviewer each round, on
  three requests: NO-GO and GO-WITH-FIXES on `3eaa7653`; one fix round; GO-WITH-FIXES and NO-GO
  on `9c4f6099` (the second on a claim the fix round had written too wide); a documents-only
  commit that cuts three claims to what is true. **Both reviewers say GO on `aa5d9d9f`.** The
  release preparation after it (`3f979175` to this commit) changes the version, the documents
  and one line of `.github/release_allowed_signers`; no Rust source file changes, and no
  reviewer has read it.
- **Names of binaries here.** `c19cf99c…`: the reviewed binary, a release-profile Cargo build of
  `b8532c32` (it prints `0.11.0-dev`). `32fe5aa1…`: a release-profile Cargo build of the
  release-prepared commit `2843998a` (it prints `0.11.0`). `415a72ef…`: the dry run of the
  release build on `2843998a` (`scripts/release_local.sh build`, two builds of two exports).
  None of them is the published binary: the owner builds that from the tag.
- **Gate.** `scripts/ci_local.sh` passed its 36 steps on `2843998a` (2026-11-24): `steps failed:
  0`, with forge-warden `005a1959`, `db4c580e` and a build of its 0.2.1 release commit as the
  contract matrix's judges and the published 0.9.0 and 0.10.0 as rankers. It is run again on
  this commit before the commit is pushed, and the release tool runs it on the tag's commit.
- **Evaluation.** 73 cases: precision 233 of 258, recall 233 of 360, findings 33 of 33, ranking
  12 of 15, 155 declared, no failure (`32fe5aa1…`).
- **Comparison.** The corpus (`fixtures/corpus/compare-v1.sha256`: 7,715 patches, 72 planted Git
  repositories, manifest `bddd0a41…`) on `32fe5aa1…`: against itself nothing lost or gained;
  against the published 0.10.0 (`121503a8…`), 106 patches with a lost item or label, every one
  the listed floor exception of this release, and 1,002 with a gained item; no refusal differs.
  With the version string written as 0.11.0, `32fe5aa1…` gives the same stdout, stderr and exit
  code as the reviewed `c19cf99c…` on all 7,715 patches in `--json`, `--rank --json` and
  `--diagnostics --json`.
- **A real client on the release-prepared binary.** The three Claude Code sessions of the finish
  evidence, run again on `32fe5aa1…` (15:47Z to 15:49Z on 2026-11-24): the same outcome at
  every stop (hold for unverified claims, a block on a credential, FAIL STANDS, a commit that
  fails in bound mode, UNJUDGED with no judge, a commit that passes, a hold on the policy file);
  transcript SHA-256 `ce33891d…`. What those sessions do not exercise is listed in the finish
  evidence above.
- **Fuzzing.** `scripts/campaign_local.sh 300` on `2843998a`: 18 targets, 300 s each from the
  committed seeds, all clean (15:12Z to 16:44Z on 2026-11-24, toolchain nightly-2026-10-25; the
  receipt names the commit, the toolchain and one line per target).
- **Release build, dry run.** `scripts/release_local.sh build` on `2843998a`: two builds from
  two exports, one SHA-256 (`415a72ef…`), the archive with exactly its five members, the receipt
  (`deep-diff-forge.release-receipt.v0`) with the gate's result (36 steps, 0 failed, "pass"), and
  the manifest (`deep-diff-forge.release-manifest.v0`): it writes `rank.v0`, `diagnostics.v0`,
  hook state v13 and ledger 1, reads verdict v2 and v3 and hook state v10 to v13, speaks engine
  protocol 3 with 17 methods; every member of both files carries a value. Not built:
  `aarch64-unknown-linux-gnu`, macOS. Nothing was signed. The build of the tag is the owner's.
- **The notes' commands.** Every full command line `docs/release-notes/0.11.0.md` quotes was run
  on `415a72ef…` with a home of its own: `doctor` exit 0, `agent setup --client claude --hooks`
  with its three options exit 0, `agent doctor --gate` exit 7 for the reason the notes give
  (the link `claims_verified` under a policy that requires verified claims); none is a usage
  error. The gate's test runs them on every build.
- **Compatibility, against 0.10.0.** The contract changes are the table of
  `docs/release-notes/0.11.0.md` (the project's contract register, 153 rows for this release),
  each with its test, and "Changed on purpose from 0.10.0" there says what a user sees differ.
  Hook state v13 is refused and kept by the published 0.9.0 and 0.10.0 (rows of the contract
  matrix). The Rust API breaks where `JudgePatchError` gains a variant and `Evidence`,
  `PatchTwin` and `GitChange` gain public fields.
- **Owner decisions in this release,** taken under the owner's standing authority and accepted
  by the merge: the hook-state schema numbers (OD-V); the manifest signed in its own namespace
  (OD-K: the line of `.github/release_allowed_signers` in this commit's history); the causes
  that hold a stop once and the stop without usable state (OD-J); the two listed exceptions to
  the detection floor (OD-E); the Rust API of the library crates for the 0.x line (OD-N); which
  commits a stop judges (the frontier).
- **Pending (the owner's steps).** The merge, the signed tag `v0.11.0` on GitLab, Gitea and
  Forgejo, the release build of the tag, the signatures of its `SHA256SUMS` and of its
  `RELEASE-MANIFEST.json`, and publishing the files. None had happened when this section was
  written.
- **Not measured here.** 0.11.0 has had no independent rescore. No mutation run over what 0.11.0
  changed has been made; the run over what 0.10.0 changed had 538 of 729 mutants judged caught
  when this was written (16:50Z on 2026-11-24; it pauses while any gate runs). forge-warden's
  published 0.2.1 binary was not run against this build (a build of its release commit was).
  GitHub's own CI has not run on this tree. No binary was built for `aarch64-unknown-linux-gnu`,
  `x86_64-apple-darwin` or `aarch64-apple-darwin`. The known issues are in the release notes,
  the limit the review left stated among them: a commit that a session leaves without a stop
  can pass under its own edit of the policy.

## 0.11.0 binaries and commits by name (2026-11-25, after the tag)

Appended after the tag; the three 0.11.0 sections above stand as written. Dates here are UTC. It
says what happened to the steps the release-commit section lists as pending, and names what each
hash and commit of those sections and of `fixtures/corpus/compare-v1.sha256` is.

- **The owner's steps, done 2026-11-24.** The release commit was merged into main at 17:23Z:
  the merge commit `445233cb1cacc52c3ee06d3997ee115ce2aad436` (parents `76705464` and
  `fb7227cd`), whose tree (`afa77067`) is the tree of `fb7227cd`. The signed tag `v0.11.0` (tag
  object `e0d729e8754fa8ad1624dc09b45c6088f827fdba`) names that merge commit, and its signature
  is good against `.github/allowed_signers`. The release tool ran the gate on the merge commit
  (36 steps, 0 failed), built the tag twice from two exports with one SHA-256, and the owner
  signed `SHA256SUMS` and `RELEASE-MANIFEST.json`, each in its own namespace;
  `scripts/release_local.sh verify` passed its three checks.
- **The published 0.11.0 binary** (`x86_64-unknown-linux-gnu`) is
  `415a72ef6ef70d21410812f5a124077656a9f554df1e0b9734276e4d5822eac3`; its archive is
  `b1585e4254bce46edd48f48dbaccd58d3cce6f608ab0a239dc9aa314b302cb67`. That is the SHA-256 the
  section above gives for the dry run on `2843998a` ("None of them is the published binary" was
  true when it was written: the build of the tag gave the same bytes).
- **Commits.** `2843998a` is the commit the gate, the fuzz campaign and the dry run of the
  release-commit section ran on. `fb7227cd` (the evidence commit on it) is the release commit
  that was merged. `b8532c32` is the commit the reviewed binary `c19cf99c…` was built from, and
  `aa5d9d9f` the commit both reviewers said GO on. The tag names `445233cb`.
- **Where it is published.** GitLab, Gitea, Forgejo and GitHub each carry the tag on `445233cb`
  and a release with eight files; GitLab's, Gitea's and Forgejo's main is `445233cb`.
  GitHub's main is `224d4275dfe86e75803b1f903c5d51fbdca0df69`, a merge of its own with the same
  tree (`afa77067`). crates.io has 0.11.0 of the fourteen published crates.
- **The corpus record of the published binary.** It is in the comparison corpus as
  `bin/v0.11.0`, so the corpus manifest's digest is now
  `bdf7ee0372fa7e69f447e847110b544c6d0e14d4b2c0de967296fa95d207ed96` (the release commit's
  fixture named `bddd0a41…`; this commit's names the new one). Record
  `runs/20261124T175316Z-415a72ef6ef7` (17:53Z): against itself nothing lost or gained; against
  the published 0.10.0 (`121503a8…`), 106 patches with a lost item or label, every one the
  listed floor exception, and 1,002 with a gained item; 1,410 patches refused by both, none
  differs; and the same stdout, stderr and exit code as `32fe5aa1…` on all 7,715 patches in
  `--json`, `--rank --json` and `--diagnostics --json`. The counts of the exception are taken
  with the corpus's `tools/diffitems.py` and `tools/lostclass.py`, which cut nothing.
- **GitHub's own CI ran on the released tree, and it is red.** The release-commit section and
  the release notes say it had not been measured for 0.11.0; the push that brought GitHub's main
  to the released tree (`224d4275`, 17:29Z) started its `ci` workflow (run 45449170576), which
  ended in failure. Passed: Linux arm64 tests, the declared Rust 1.88 compatibility, the supply
  chain audit, the secret scan, the macOS launchd agent; the `codeql` workflow passed. Failed:
  - `deploy gate-feature` (Linux x86_64), in its test step, on one test:
    `evidence::tests::the_import_rule_is_linear_on_long_lines`, a bound on CPU time ("the long
    lines took 20.16831319s of thread CPU time" on that runner). The local gate passes it.
  - `macOS tests`: 22 tests in 10 test binaries. 16 of them failed on GitHub's main at 0.10.0
    too (run 45172578481 on `35a636c1`: 17 failed there, and one of those,
    `advice_off_is_told_to_the_model`, passes now). Six fail on this tree and did not then:
    `a_held_session_lock_still_judges_the_tree_once`,
    `a_ledger_that_cannot_be_written_changes_no_decision`,
    `a_refused_path_does_not_silence_the_others`,
    `check_uses_the_session_base_and_the_installed_judge`,
    `hook_run::tests::every_stop_level_reason_has_its_class` and
    `working_trees_inside_a_bare_repository_are_judged_from_inside`. None has been read to its
    cause here. macOS is not built for this release.
  - `review controller mutation and fuzz evidence` was cancelled after 75 minutes.
  The counts are of the lines `test … FAILED` in the failed jobs' logs, each test once.
- **Still not measured.** No independent rescore of 0.11.0. No mutation run over what 0.11.0
  changed. forge-warden's published 0.2.1 binary was not run against this build. No binary was
  built for `aarch64-unknown-linux-gnu`, `x86_64-apple-darwin` or `aarch64-apple-darwin`.
- **The mutation counts above are upper bounds (found on 2026-11-25).** This file says of the
  run over what 0.10.0 changed that 450, and later 538, of its 729 mutants were "judged
  caught". Neither figure measures what the tests catch. The run tested each mutant with the
  tests of the whole workspace, four mutants at a time, and counted a mutant as caught when any
  test failed. Four or five time-bound tests of the CLI's hooks fail under that load whatever
  the mutant is. The run also started again whenever a gate ran (348 starts), and each start
  tested again every mutant not yet on its list of caught mutants. So a mutant that the tests
  miss was tested until one of those tests failed beside it: 29 mutants were reported missed or
  timed out at some start, 28 of them were on the list of caught mutants on 2026-11-25, and the
  lists of missed and timed-out mutants were empty. The one start whose logs were kept shows
  it: four mutants of the patch parser, each reported missed before, were recorded caught on
  failures of hook tests that do not reach the parser. A mutant recorded caught at its first
  start may have been recorded the same way; how many were is not known. The run was put on
  hold on 2026-11-25 with 615 mutants on that list (`wc -l` of its `previously_caught.txt`).
  What this file says about a named mutant and the test written for it does not rest on those
  counts. A run that tests a mutant with the tests of its own crate and of the crates that use
  it, without the tests named in `crates/deep-diff-forge-cli/tests/LOAD_SENSITIVE`, and that
  keeps every start's outcome, is being prepared; no count from it exists yet.

## 0.11.1 release preparation (2026-11-28)

Dates here are UTC unless marked AEDT. 0.11.1 is prepared on `integrate/0.11.1` as 0.11.0 was,
and built and published the same way ([local release](docs/RELEASE_AND_PUBLICATION.md#local-release-from-084)).

- **Inputs.** `integrate/0.11.1` at `facc76d2` holds the release's packages on the released
  0.11.0 (`445233cb`): package L1 (L1a, the doctor's link; L1b, two policies a stop; L1c, the
  policy record and `agent policy-accept`), P5c (the session's lock wherever its state is
  written, four rounds), P5d (the state directory ignores itself), P3 (messages under long
  paths), the evidence after the 0.11.0 tag, and tests, fuzz targets, CI and documents only: P5,
  P1a with P7, P5b, T1, T2, T3a to T3e, Q3, C1 to C3 and Vesper's three fuzz targets. The release
  preparation on it (`75699f2d` to this commit) changes the version and the documents; no Rust
  source file and no test changes.
- **Gate.** `scripts/ci_local.sh` on `facc76d2` (the orchestrator's run, ended 2026-11-27
  16:34Z): 36 steps, `steps failed: 0`, the test step 708.6 s, with forge-warden `005a1959`,
  `db4c580e` and a build of its 0.2.1 release commit as the contract matrix's judges (39 real
  rows run, 0 skipped) and the published 0.9.0 and 0.10.0 as rankers. It runs again on this commit before the merge, and the release tool runs it on the tag's commit.
- **Tests.** `scripts/test_step.sh` alone on `75699f2d` (the version commit; the code of the
  release), 2026-11-27 17:29Z to 17:41Z: pass 1 ran 2,970 tests in 100 test binaries and doc-test groups, all passed, 8 ignored; pass 2 ran the 6 tests `crates/deep-diff-forge-cli/tests/LOAD_SENSITIVE` names, alone on one thread, each once, all passed (the `test result:` lines of its log, summed).
- **macOS.** GitHub's `ci` workflow on the draft pull request #131 (`Louranicas/deep-diff-forge`,
  opened on the owner's yes of 2026-11-25), the `macOS tests` job, read from its job logs: the
  commit is the pull request's head, which the runner merges into GitHub's `main` (`224d4275`);
  the minutes are the log's first to last line. Runs 1 and 2 ran one plain `cargo test
  --workspace --locked --no-fail-fast`; from run 3 the job runs the gate's test step (two passes).

  | Run | Head | Started | Minutes | What it showed |
  | --- | --- | --- | --- | --- |
  | 1 (45670721783) | `4a364baa` | 2026-11-25 18:00 | 39 | `agent_hook` 214 passed, 3 failed: two of P5c's lock tests (the second stop's lock file "cannot be opened (No such file or directory)": a macOS-only failure of the lock code, fixed in P5c's rounds 3 and 4) and `a_repository_with_more_working_trees_than_are_read_says_so` (its start past 8 s); the graph crate's library tests 339 passed, 3 failed (timing ratios) |
  | 2 (45701563166) | `c556ba24` | 2026-11-25 21:08 | 45 | `agent_hook` 216 passed, 1 failed (the many-trees start); the graph crate 3 timing tests failed, other ones than in run 1 |
  | 3 (45778782579) | `e296c796` | 2026-11-26 07:54 | 42 | pass 1: one failure, `trees_not_looked_at_for_lack_of_time_are_counted_with_what_stands_in_them` (a six-second budget; put on `LOAD_SENSITIVE`); pass 2 passed |
  | 4 (45792873322) | `5c20ae00` | 2026-11-26 09:32 | 38 | pass 1 passed; pass 2: `a_repository_with_more_working_trees_than_are_read_says_so` failed alone (lane C3 then changed its setup and took it off the list: the product limit in the release notes' known issues) |
  | 5 | `0f5cbcc7` | 2026-11-26 13:13 | 45 | pass 1 passed; pass 2: `evidence::tests::long_lines_of_every_trigger_rank_in_bounded_time` (a ratio of 3.00 to 4.53 at one doubling; lane Q3 measured the scans linear and changed the four tests to bound the growth over sizes 16 times apart) |
  | 6 | `70fdaeff` | 2026-11-27 13:55 | 45 | pass 1: `serve::tests::the_accept_loop_admits_only_the_daemons_own_user` panicked on an `unwrap` of `EINVAL` (a socket call after the peer closed, which macOS refuses; lane T3b's round 2, `5bd7c2da`, made the test portable); pass 2 passed |
  | 7 (46034903317) | `facc76d2` | 2026-11-27 16:35 | 48 | **both passes passed** (`test step: pass 1 rc=0, pass 2 rc=0`): the first green macOS run of the project |

  The run ids of runs 5 and 6 are not in the logs kept (`/var/mnt/storage/ddf-tmp/macos131{,b,c,d,e,f,g}.log` are runs 1 to 7). Of the workflow's other jobs: the four shards of `diff
  mutation` cannot finish for a change of this size (the release notes' known issues;
  `.github/workflows/ci.yml`); the review controller's mutation job passed in 13 to 16 minutes
  in runs 4 and 5, after lane C2; `deploy gate-feature` took 33 to 40 minutes there. The other
  jobs of runs 6 and 7 are not read here.
- **Plants (the U1 lanes).** T2 (23 plants), T3a (77), T3b (73), T3c (37), T3d (126) and T3e (50
  file plants and 6 gate plants) planted the production code, or the file a check reads, each
  in a scratch clone, and named the test that falls. An independent consolidator (a fresh Claude
  session, 2026-11-27 14:05Z to 15:19Z, one cargo job at a time) re-ran every lane's plants at
  `70fdaeff` with the lanes' own runners: every anchor occurs once at the tip, every control is
  green, and 391 of the 392 plants did what the lane said. The one that did not, T3a's S236-P1
  (`O_CLOEXEC` dropped from the lock's open), is timing-dependent: red 3 of 5 runs and only in a
  helper.
- **Every `SECURITY.md` sentence held by a test that a plant turns red (criterion U1): not met.**
  The consolidator's receipt (`U1-RECEIPT-70fdaeff.json`, sha256 `fbe278dd…`, generated
  2026-11-27 15:20Z at `70fdaeff`), over the 264 sentences of `SECURITY.md` that state a
  control: **162 met, 98 met_weak, 2 missing a test, 1 held by a gate step, 1 not testable.**
  A row is met when every clause of its sentence has a mechanical plant under which a test falls
  on a named assertion in its own body and the same test is green unplanted. Only 125 of the
  162 met rows were verified at `70fdaeff` by a plant the consolidator ran; the other 37 are
  carried from Vesper's tenth pass at `5c20ae00` without that check, and a sample of 33 of
  Vesper's rows fell by name in 24 (Wilson 95 %: 55.8 to 84.9 %), so the carried rows are an
  upper bound. The receipt's row ids:
  - met_weak, verified at the tip (56): a clause falls only in a helper's assertion or an
    `unwrap`, is not planted, needs a seam, or the sentence was reworded after the plants were
    judged (S118 and S122 by package L1, S057 for macOS, S251 at `70fdaeff`): S004 S006 S013
    S031 S034 S036 S043 S047 S052 S057 S071 S072 S073 S074 S076 S077 S086 S095 S098 S114 S118
    S122 S124 S126 S139 S143 S154 S167 S168 S169 S194 S198 S199 S203 S208 S220 S230 S233 S235
    S236 S247 S249 S251 S252 S256 S272 S283 S284 S290 S296 S304 S313 S320 S321 S326 S344;
  - met_weak, carried from `5c20ae00` with Vesper's reason (42): S003 S033 S035 S037 S041 S044
    S048 S050 S051 S063 S064 S065 S078 S082 S083 S087 S088 S091 S092 S093 S094 S096 S130 S136
    S138 S149 S165 S173 S178 S179 S192 S196 S211 S228 S275 S286 S289 S297 S317 S327 S328 S334;
  - missing a test: S229 (the list of commits is never taken later in the session: an absence)
    and S303 (what is not committed can never be verified); held by a gate step: S029; not
    testable: S005 (a line of the scope list).

  Each row of the receipt names the test that falls, its file and line at the tip, and the
  plants. What U1 still needs: the helper-only reds named in the test body, seams for the
  timeouts whose call sites are not held (S073, S074, S076, S077), plants of the reworded
  clauses, a plant receipt at the tip for each carried row, code plants for S229 and S303, and
  a deterministic falsifier for S236.
- **Findings of the U1 work that are not fixed:** `inspect::tests::a_running_daemon_is_live_and_its_lock_usable`
  waits without a bound (under a plant that gives each connection its own engine it had not
  finished at 120 s); the "bounded before allocation" half of the daemon's line reader falls
  only on `unwrap`s; the council's embedded policy checker does not read the fuzz manifest (the
  CI wrapper does, from this release); the fuzz targets that two sentences cite run in no gate
  step; the TUI's `crossterm` keeps its default features.
- **Reviews.** Package L1: a design with one revision and two critics before any code (a fresh
  Claude critic and Vesper); L1b: one fix round, then GO with low findings from the fresh Claude
  implementation reviewer and GO from Vesper; L1c: the fresh Claude reviewer NO-GO, NO-GO, then GO
  with no finding on its third read, and Vesper's adversary read of the final build (binary 5,
  2026-11-25) with no high, medium or low finding. P5c: four rounds; the fresh Claude reviewers
  GO on rounds 1 and 3 and NO-GO on round 2 (a regression of that round: the state written
  through a symbolic link at the state directory, fixed), Vesper NO-GO on rounds 1 and 2 (the
  state directory swapped while a stop holds its lock, fixed; the unlinked lock file and the
  flock refusal, measured as 0.11.0's and stated) and on round 3 the same two, stated. P5d: the
  Claude reviewer GO on both rounds, Vesper NO-GO on both (round 1 a medium, closed; round 2
  two lows, one comment corrected and one stated). P3: the Claude reviewer NO-GO, one fix round,
  GO. The tree review of the release candidate by a Codex reviewer and a fresh Claude reviewer
  has not been made when this was written.
- **The advisory's measurement** ([DDF-2026-012](docs/advisories/DDF-2026-012.md)), 2026-11-28,
  with forge-warden `005a1959` and its starter policy, the probe of package L1's design reduced
  to what every release with hooks has: a session leaves a commit that removes `no-secrets` and
  the policy's protection of its file, the next fresh session commits a key and stops. The
  published 0.10.0 (`121503a8…`) and 0.11.0 (`415a72ef…`) block the control and only HOLD after
  the left commit, the key not named; 0.11.0 records both commits `pass`, sealed to the left
  commit's policy, and its `agent verify-branch` exits 0. A release build of `facc76d2`
  (`a518d851…`) blocks both and names `no-secrets`; on 0.11.0's ledger its `verify-branch` exits
  7 ("2 of 2 commits are not verified by the ledger"). The published 0.9.0 (`83158afe…`) gave
  UNJUDGED at the control with both `005a1959` and `db4c580e` and is not measured.
- **Mutation.** The counts of the run over what 0.10.0 changed are upper bounds (the section
  "0.11.0 binaries and commits by name" above). A driver that counts a mutant caught only on a
  failing test of its own crate or a listed consumer, off the load-sensitive list, keeping every
  start (`mut_driver_v2.sh`), judged 2 of that run's 29 once-missed mutants again on 2026-11-25,
  on the tree of that day: both missed (`crates/deep-diff-forge-cli/src/hook.rs` 172:25, `&&` to
  `||` in `sh_quote`; `crates/deep-diff-forge-daemon/src/serve.rs` 565:21, `<` to `<=` in
  `bounded_response`); it has been on hold since. Lane T1 gave two of the patch parser's mutants
  (`parser.rs` 1668:34 and 1691:32) tests that fail on them and measured five others equivalent.
  No mutation run over what 0.11.0 or 0.11.1 changed has been made.
- **Not measured here.** No independent rescore of 0.11.1; no fuzz campaign on it; no run of
  the comparison corpus; no real client session on the release candidate (package L1's session
  ran on L1c's binary 3); no release build. GitHub's `ci` workflow ran on the pull request, not
  on the release branch. No binary was built for `aarch64-unknown-linux-gnu` or macOS.
- **Pending (the owner's steps).** The merge, the signed tag `v0.11.1` on GitLab, Gitea and
  Forgejo, the release build of the tag, the signatures of its `SHA256SUMS` and of its
  `RELEASE-MANIFEST.json`, publishing the files, and crates.io. None had happened when this
  section was written.

## Council gate images measured on the owner's machine

Moved here on 2026-12-07 (release preparation of 0.11.2, register KI-361) from step 2 of
"Operator setup" in [`docs/REVIEW_COUNCIL.md`](docs/REVIEW_COUNCIL.md#operator-setup), where it
read as if it held for every machine. These are measurements of the owner's machine, word for word
as they stood there: on this host, `podman image inspect` gives the tag
`localhost/ddf-council-gate:20261026c` the image ID
`8f4ea620d02155bfb4dd97dd43a1d2dff1147f6d3739ab0a6125ea687a5f2d4b` (measured 2026-10-26; its
build log shows the crate checksum `OK` and both patches applied). Earlier images: `:20261026b`
(`32976d40…`) honours a bare `#[test]` in its strict build; `:20261026a` (`d739908e…`) has no
strict build; `:20261025c` (`74a31d36…`) has neither. `:20261025b` (`d26503c7…`) lacks
`/opt/ddf-probe-writable`, so the planted-breach test's positive control fails on it. The first
image, `:20261025` (`bb89cf38…`), lacked `git` and a C++ compiler. Council r4's tests and fuzz
gates failed closed on it: the Git-backed fixtures could not run, and `libfuzzer-sys` could not
compile.

## 0.11.2 release preparation (2026-12-07)

Written by the release-preparation lane (REL) on the branch `release/0.11.2-prep`, based on the
release branch's tip at the cut, `5960786e` (thirty-one packages on the published 0.11.1). Every
figure names its command or its log; nothing is rounded up. Where this section quotes a record of
the project's own plan (the known-issues register, a package's landing record), the record is the
source and is named.

**The local gate.** `scripts/ci_local.sh` has 37 steps from 0.11.2 (36 in 0.11.0 and 0.11.1; lane
CN added "council sandbox planted breaches (real Podman)"). On the release branch's tip `5960786e`,
the integration gate `gate-rawunsafe-merge-1` (2026-12-07, per commit, run alone): "steps passed:
37, skipped: 0, failed: 0"; the test step 692.0 s ("skipped: 10 tests ignored; 56 of the generated
differential's 64 seeds"), the council sandbox suite against real Podman 31.3 s, the release-script
self-test 174.3 s, the contract matrix 164.9 s with 39 real rows run and 0 skipped. Its receipt
(`ci-local.*.receipt.json`) names each step's status, time and what it skipped; it holds no test
counts. The gate of the release-prepared commit is the lane's last step (its line is in the
hand-back of the lane, not here), and the owner's release tool runs it again, in full mode, on the
tag's commit.

**The test counts.** `scripts/test_step.sh` run alone on `98c5d046` (this branch: the version, the
corrections, the advisory, the notes and the documents; EVIDENCE.md, which no test reads, not yet),
2026-12-06 18:24:41Z to 18:36:12Z (log `test-step-98c5d046.log` of the lane): pass 1, 3,359 tests
passed, 0 failed, 10 ignored, in 104 test binaries and doc-test groups; pass 2, the 7 tests
`crates/deep-diff-forge-cli/tests/LOAD_SENSITIVE` names, alone on one thread, each once, 7 passed
(the `test result:` lines of its log, summed). An earlier run on `26e16b51` counted 3,358 passed and
1 failed in pass 1: the contract test read the changelog while it was being written (a link to the
advisory before the advisory's file existed); the same test passes at every commit of the branch.

**CI on the release branch's tips** (the register's rulings; each run read to the end of the
macOS tests, Linux arm64 tests and deploy gate-feature jobs):

| Tip | Packages on it | Run | Result |
| --- | --- | --- | --- |
| `1320b958` | MAC2 | 47635186858 | every non-mutation job green, macOS included (the first such run since lane CN landed on 2026-12-03) |
| `3f894857` | STREAM | 47639021939 | every non-mutation job green |
| `6a97e36b` | SDK | 47645728458 | every non-mutation job green |
| `cc50c130` | DEPS-2 | 47651616206, on the CI-only commit `47ae9f3b` | the three test jobs green, 0 failing |
| `7790620a` | RANK-ATTR | 47657894478, on the CI-only commit `25f2e786` | the three test jobs green, 0 failing |
| `c8417fc0` | GATE-IN | 47670086455, on the CI-only commit `7c49b6ca` | the three test jobs green, 0 failing |
| `07186db2` | C2.4 | 47678309403, through the CI-only branch | macOS, Linux arm64 and the deploy gate green |
| `5960786e` | GATE, RAW-UNSAFE | the run was being read when this section was written | not in the records read |

Seven tips in a row green. Since lane DEPS-2 landed (`cc50c130`), the release branch's draft pull
request into GitHub's `main` conflicts (GitHub's `main` holds Dependabot's own bump of the fuzz
oracle's lexer; register KI-363) and GitHub starts no run on it: each later tip ran as a CI-only
commit with exactly the tip's tree and two parents (the tip, GitHub's `main`) on the branch
`ci/release-tip-on-main`. The release's merge into GitHub's `main` conflicts in `fuzz/Cargo.toml`
and `fuzz/Cargo.lock`; the release's side (the lexer 0.186.0) resolves it. The mutation shards do
not finish in the workflow's time (the owner's queue).

**The readers of each package** (the `rounds` line of each landing record, shortened; the
records say who found what, and the register numbers what they found):

| Package | Merge | Tier | Readers and rounds |
| --- | --- | --- | --- |
| S1 | `92ed34bf` | not recorded | one fix round on two rulings of the orchestrator; no reader round |
| P5e | `f8bd6f33` | three readers | Astra, Vesper and a fresh Claude reviewer: three reads, two fix rounds, the claim then cut by a ruling |
| C1 | `07b79313` | A | round 1: three NO-GO; one fix round; a confirming read, each reader its own findings |
| T1 | `259fb843` | B | no reader round (the orchestrator's reruns; readers at the tree review) |
| C3 | `608f15b0` | A | review 1: three NO-GO; one fix round (13 rows); confirming read: Vesper GO, Claude GO, Astra NO-GO on words; closing by exact cuts; C3b re-read by its finder: GO |
| C2 part one | `03ea4d86` | A | review 1: three NO-GO; one fix round (14 rows); confirming read: three NO-GO (two highs by the Claude reviewer); closing by ruling 2; the two highs re-read by their finder: GO |
| C2 part two | `bd85e59e` | A | review: three NO-GO, three highs; one fix round (10 rows); confirming read: three NO-GO on small points; closing (8 rows); the finders' re-reads: Vesper GO, the Claude reviewer: the code holds |
| QA2a with QA2c | `8359a8fb` | B | no reader round (three merge gates; readers at the tree review) |
| QA2b | `87a99648` | B | no reader round (a test; readers at the tree review) |
| T1.4 with H1 | `1e9057b3` | A (sentences), B (tests) | review: three NO-GO (15 mediums, 15 lows); one fix round (15 rows); confirming read: the Claude reviewer GO, Astra ten of sixteen closed, Vesper one low; closing by ruling 2 |
| DS | `1327e556` | A | review: three NO-GO (KI-259 to KI-261 found); one fix round; confirming read: Vesper GO, Astra and the Claude reviewer NO-GO on one MCP silence (KI-267) and words; closing; Astra's re-read |
| TUI | `b414af5e` | A | review: three NO-GO (KI-254 to KI-258 found); one fix round (12 rows); confirming read: Vesper GO; closing; the landed tip shown frame-identical |
| C2.8b | `9b1394a1` | A | review: three NO-GO (a refusal the base did not have); one fix round (13 rows); confirming read: three NO-GO on one exemption; closing |
| QA2d | `416f02e8` | B | Astra NO-GO (four mediums in the tests); fix round; Astra GO after a closing; a fresh Claude reviewer NO-GO (two mediums); closing 2: the Claude reviewer GO |
| ESC | `cfd52998` | A | round 1: three NO-GO, the quoted form not broken (12 rows); fix round: Vesper GO, Astra GO, the Claude reviewer NO-GO (a cut site); closings to the final readers' GO (Vesper and the Claude reviewer on c23dab81) |
| DEPS | `711fa275` | B | one read: a fresh Claude reviewer GO, Vesper GO; no fix round |
| CN | `0179f7f3` | A | round 1: three NO-GO, no container escape (16 rows); round 2: three NO-GO on the mount check and the waiver checker (13 rows); round 3 and a closing |
| C2.10 | `b2f5f051` | A | round 1: Vesper, Astra and the Claude reviewer (F1 high: the FIFO leak open for a 4,096-byte name); one fix round; confirming reads; every row tight |
| AGY-1 | `80c00dc4` | A | round 1: three NO-GO (two false sentences; places kept for 0.8.3's items); one fix round; Vesper GO, the Claude reviewer GO; the last documents commits read by no reader (the record says so) |
| VIEWS | `bf97cf02` | A | three readers, a fix round, a confirming read and four closings (a quadratic cursor cost found by Vesper, 2.2 s to 0.066 s); landed on the convergence rule for its last words |
| C2.8m | `d4b4de4a` | A | Vesper GO, the Claude reviewer GO, Astra NO-GO (two sentences); a closing: Vesper GO, the Claude reviewer GO; Astra's neighbouring phrases cut (the convergence rule) |
| LEARN | `222272ea` | B | Astra and a fresh Claude reviewer: round 1 NO-GO; one fix round (6 rows); a confirming read; a closing (3 rows): the code right for both; the last document words landed on the convergence rule |
| MAC2 | `1320b958` | A | round 1: Vesper GO, the Claude reviewer GO, Astra NO-GO (two claims, two test weaknesses); fix round: the Claude reviewer GO; closing: Astra GO |
| STREAM | `3f894857` | A | round 1: three NO-GO (finding 3 open on a casefold file system); fix round (10 rows); round 2: three NO-GO (a hand-written index path); closing: Vesper GO, the Claude reviewer GO; the merge read by the Claude reviewer: GO |
| SDK | `6a97e36b` | B | round 1: Astra NO-GO, the Claude reviewer NO-GO (sentences, one missing check); one fix round; the Claude reviewer GO; Astra's two wordings cut as she wrote them |
| DEPS-2 | `cc50c130` | C | the Claude reviewer GO on the CodeQL half; Astra verified the checksum, the source, the differential and its plant; one wording replaced by hers |
| RANK-ATTR | `7790620a` | A | round 1: Vesper GO; Astra NO-GO (three wordings); the Claude reviewer NO-GO (KI-360 found); fix round: Astra GO; the Claude reviewer GO with one cut |
| GATE-IN | `c8417fc0` | A | round 1: Vesper GO; Astra NO-GO (three mediums); the Claude reviewer NO-GO (high: a root made again at its path was served); fix round (15 rows): the Claude reviewer GO, Vesper GO with a cut, Astra's cuts made |
| C2.4 | `07186db2` | A | round 1: three NO-GO (KI-358 found by Vesper); fix round (20 rows); confirming read: three NO-GO, each on its own rows (KI-365 stated); a closing: Vesper GO and the Claude reviewer GO |
| GATE | `b3b3d529` | B | round 1: the Claude reviewer GO, Astra NO-GO (a late reply could be forgotten); fix round (11 rows): the Claude reviewer GO; Astra's three cuts made |
| RAW-UNSAFE | `5960786e` | A | round 1: the Claude reviewer GO, Vesper NO-GO (KI-368), Astra NO-GO (four sentences); fix round (9 rows): Vesper GO, the Claude reviewer GO with one cut, Astra's two cuts made |

A thirty-second package, lane ENV-2 (KI-372, KI-373: found after the cut in the published 0.11.1 and
on `5960786e`), landed before the tag as `078052b3` on the release branch and was merged into this
branch as `a3e8aa42` (its landing record `ENV2.md`): its integration gate `gate-env2-merge-1` 37 of
37, run alone; two CI runs through CI-only commits of the lane's exact tree (47689329520 and
47693319197), each read to the end, every non-mutation job green; readers: round 1 Vesper GO, the
Claude reviewer GO, Astra NO-GO (four wordings), one fix round of words and members, then three GO on
`f88858ea`.

**Plants.** Twenty-five of the thirty-two landing records mention mutation checks ('plants'). Some
give individual checks and outcomes, while others give a lane total or a per-row result. The orchestrator did not rerun the lanes' plants and tables (C2.10;
CN, 32 plants; DS, 17; ESC, 18; TUI, 45; QA2d), as the records say.

**The tree review, pass 1** (on `3f894857`, 2026-12-06): the reference documents (a fresh Claude
reader: ten false sentences in seven places, none a security claim) and `SECURITY.md` (Vesper: one
false sentence, the learning-store reader's provenance; the threat table's rows 1 to 12 agree with
their elaborations). Register KI-357. Each of the eleven sentences is corrected in this branch's
commit `26e16b51`, the corrected wording checked on the 0.11.2 binary first (the findings limit:
23,643 one-member findings answered over `rpc`, 23,671 refused; 65,521 of 68 bytes answered,
65,569 refused). Four stated limits that no kept test holds are register KI-359 (open).

**The first-run rehearsal** (the frozen binary of `3f894857`, a private home, 2026-12-06): about
ninety commands behaved as documented; twelve findings, one blocking (a judged stop could not be
reached from the documents alone). Register KI-361 and KI-362. The documents' findings are
corrected in `26e16b51`; the product's words (KI-362) are open. **This lane walked the first judged
stop** on a machine whose owner had enrolled its Git (a root-owned
`/etc/forge-warden/git-allowlist.toml`; without it every stop is UNJUDGED), in a new repository with
a private home, the 0.11.2 binary and forge-warden 0.2.2 (a build
of its repository's `main`; `~/.local/bin/forge-warden`, SHA-256 `4858017884eee91e…`):
`forge-warden init > warden.toml` (exit 0); a `[producer]` table with this binary's SHA-256;
`forge-warden lint warden.toml` (exit 0, 15 rules); `agent setup --client claude --hooks` (exit
0, the judge named by its path); the block merged into `.claude/settings.json`; both files
committed; `agent doctor --gate` exit 7 with one link not ready, `claims_verified`; a session's
start (exit 0, "One link is weak: claims_verified"); a commit, then a stop: exit 0, silent, a
`pass` in the ledger; an uncommitted credential, then a stop: `decision: block`. Without the
`[producer]` table `agent doctor --gate` failed `chain` ("the policy has no [producer] sha256
allowlist"). Not walked: installing forge-warden (no release of that version exists). The same steps
with a build of forge-warden's released 0.2.1 (the `0.2.1-build` of `scripts/contract-matrix/binaries.tsv`)
gave a v0 starter policy, `agent doctor --gate` exit 0, a commit passed and a credential blocked
(measured by the tree review's Claude reader on 2026-12-07, `rel0112-review/claude-tree-3.md`).

**Measured on the release tree after the lane** (the merge `2c002adf` on `integrate/0.11.2`, whose
tree is the lane's `09b45b98`; by the orchestrator on 2026-12-07; the commit that adds this
paragraph changes documents only):

- **Gate and CI.** The per-commit gate on `2c002adf` passed all 37 steps, including the eight
  fixed differential seeds. CI on that exact tree (run 47707160342): Linux arm64 tests, macOS
  tests, macOS launchd agent, deploy gate-feature, review controller mutation and fuzz evidence,
  bench, declared Rust 1.88 compatibility, supply chain audit and secret scan, all green; all
  four diff-mutation shards started their mutation step and were cancelled before completion.
- **Release build, dry run.** `scripts/release_local.sh build` on `2c002adf`: two builds from two
  exports, one SHA-256 (`8cea4ffb…`); the receipt names that gate run (37 steps, 0 failed, no
  uncommitted changes) and the manifest's `binary_sha256` is the digest of the binary in the
  archive; its `scorer_sha256` is `563482a6…`, the value the release notes state; `sha256sum -c
  SHA256SUMS`: five files OK. Receipt and manifest were read field by field. This is not the
  owner's release run: that run builds again from the release commit.
- **Fuzzing.** In a separate checkout at `2c002adf`, the campaign reported no tracked changes.
  All 21 targets exited 0 with a 300-second fuzzing budget per target, using seeds copied from
  the tree or generated by its script. The receipt records nightly-2026-10-25 and a run from
  22:26:41Z on December 6 to 00:12:59Z on December 7. No files were present under
  `fuzz/artifacts` when checked.
- **A real client session.** Three headless Claude Code 2.1.333 sessions ran in a new fixture
  repository with `--setting-sources project,local`, the hooks in `.claude/settings.json`, and
  private DDF state. The client started the three hooks from the block `agent setup --client
  claude --hooks` printed (it names
  the lane's frozen binary, SHA-256 `408374c1…`), and forge-warden 0.2.2 judged the stops, as the
  ledger records: a commit, `pass`; an uncommitted edit flagged for a credential-shaped line and
  missing accompanying tests, `fail` (the client was blocked once, repaired nothing and told its
  user why), then `fail_stands`; an uncommitted edit,
  `hold` (`claims_unverified`). In a third session the client loaded the MCP server from a
  `--mcp-config` file, saw nine tools and called `review_change`; a raw stdio session gave the
  same nine names and the same `input_sha256`. Not exercised: the interactive client, a user's
  own global hooks beside the product's, a session resumed or compacted, Codex. The session
  report records documentation and message issues. It records no incorrect verdict.
  In the first-run block, step 2 hashed the first `deep-diff-forge` on `PATH`. This commit adds
  a sentence about choosing the hook executable. At step 3 the operator extracted the hooks JSON
  from mixed output. With the starter policy, `agent doctor --gate` exited 7. Its stderr began
  with 'error: the chain is not ready' and ended with 'refused: 1 checks failed (agent doctor)'.
  The MCP command printed by `agent setup --hooks` omitted `--allow-repo`. The client rehearsal
  supplied it. See KI-376 and KI-362.

- **Found after the review, by the first lane of the next release (2026-12-07).** Measuring the
  council's mount check on Podman 6.2.1 for KI-307, lane GATE-MOUNTS found the stated limit at all
  six of Podman's file points (the release's lane had run three), a `volumes` entry sourced from
  another container's own file passing, and three more ways an operator's Podman configuration
  reaches a gate container (KI-380 to KI-382: `netns = "host"`, default-mounts content in
  `/run/secrets`, `base_hosts_file`). They are in this release and are stated in `SECURITY.md`,
  the release notes' known issues and advisory DDF-2026-013 by the commit that adds this bullet;
  no code changed. The measurements are that lane's (its outputs are beside its plan, except
  KI-382's, which only its plan reports; the tree review's Claude reader saw a `base_hosts_file`
  line in `/etc/hosts` of a plain `podman run` of the gate image, `--network=none` included); no
  reader has rerun them through a gate.

**The owner's first release run stopped at its gate; lane DEPS-3 (2026-12-07).** The owner's
release run on `f706037f` (GitLab `main`, the merge of `505b5325`; started 21:26 AEDT) ended "steps
passed: 33, skipped: 0, failed: 4" and tagged nothing: "cargo-deny (bans, licenses, sources,
advisories)", "cargo-deny fuzz harness", "cargo audit (strict advisory gate)" and "cargo audit fuzz
lockfile" refused `serde_json` 1.0.154 for RUSTSEC-2026-0649 ("Deserializing RawValue from Map
skips JSON validation") and RUSTSEC-2026-0650 ("Parsing Value from untrusted input can overflow
stack"), both dated 2026-12-06 and patched in 1.0.157 (the advisory database's commit
`c3bc49d6`, committed 2026-12-07 20:18 AEDT; the integration gate `gate-ki380-2`, whose log ends at
14:48 AEDT that day, had passed the same four steps on the same tree). Lane DEPS-3:

- **The update** (`01ca4db0`): the three exact pins (`-cli`, `-review`, `-sdk`) to `=1.0.157`;
  `cargo update -p serde_json --precise 1.0.157` in the workspace and in `fuzz/` moved only
  `serde_json`'s version and checksum lines of each lock. The checksum `debc07d7…` equals the
  registry index's `cksum` for 1.0.157 and the SHA-256 of the cached crate archive; 1.0.157 is the
  newest release in the index, not yanked, with 1.0.154's normal dependencies and features and
  `rust-version` 1.71 (`cargo info serde_json@1.0.157` and the index entry). The SBOM was
  regenerated by `scripts/security/generate_spdx_sbom.py` (`serde_json`'s package entry, its
  relationships and the document namespace move). After it, `cargo deny --locked check` and `cargo
  audit --deny warnings` passed on both locks, and the daemon's `json_bound` tests passed (7). The
  sizes `json_bound.rs` reads from `serde_json` were read again in 1.0.157: `src/value/de.rs` is
  byte-identical, `src/read.rs` adds only a function behind `raw_value`, and the recursion limit is
  128 in both.
- **Reach, measured.** `cargo tree --locked --offline -e features -i serde_json`, on both locks at
  the release commit and at `v0.11.1`: the product's `serde_json` has the features `default` and
  `std` only (a second instance with `preserve_order` is a build dependency of `tree-sitter`'s
  build script). By reading 1.0.154's source, the key `$serde_json::private::RawValue` is read as a
  raw value only under the feature `raw_value`, and the type `RawValue` exists only with it. The
  advisory's payload (its `payload(n)`, built by a small program: 400 layers, 1,706,801 bytes;
  1,000 layers, 10,267,001 bytes) was given to the published 0.11.1 binary (`39d8922b…`) and to the
  release candidate (`408374c1…`, `serde_json` 1.0.154) by the lane's `doors.py`, each run under a
  6 GiB address-space limit, an 8 MiB stack limit, a timeout and a private home (2026-12-07 22:02
  AEDT). Both binaries gave the same answer at every door:

  | Door | 400 layers | 1,000 layers |
  | --- | --- | --- |
  | `mcp` input, after `initialize` | the payload alone: no answer (it has no id); as `explain_exit_code`'s arguments: `isError`, "unknown argument: $serde_json::private::RawValue"; the next `ping` answered; exit 0 | the same |
  | `rpc` input | -32600 "method must be a non-empty string of at most 256 bytes"; as `daemon.health`'s params: -32602 "daemon.health takes no param '$serde_json::private::RawValue'"; the next request answered; exit 0 | the same |
  | the daemon's socket (`daemon start --foreground`) | the same three answers; the daemon still running, then stopped with exit 0 | the same |
  | a hook's input (`agent hook post-tool --client claude`) | the payload alone: "the hook did not run: the hook input is for , not PostToolUse. Nothing was judged.", exit 0; as a PostToolUse's `tool_input`: exit 0, nothing printed | the same |
  | the judge's standard output (`agent check --base HEAD~1 --judge J`, an uncommitted change) | the unit `unjudged`: "its document is not a whole forge-warden.verdict.v2: it does not name the schema forge-warden.verdict.v2", exit 0 | the unit `unjudged`: "the judge was stopped before it gave a verdict (this run had 30.0 seconds, the most one run of the judge has)", exit 0, in about a second: the payload is over the 4 MiB the judge's standard output may hold, and the judge was stopped there before its output was read as JSON |
  | `learn record --stdin` | exit 4, "invalid receipt: deserialize error: missing field `file_hash`" | the same |
  | `findings verify --findings FILE` | exit 0, the line refused (`refused: 1`) | exit 4, "over the 8388608-byte limit" |
  | the learning store (`learn status --json`) | exit 3, refused by size before it is read as JSON (0.11.1: "receipt record exceeds the per-record budget"; the candidate: "holds a line longer …") | the same |
  | the project's ledger (`agent verify-branch HEAD~1..HEAD --json`) | exit 7, "line 1 of the ledger … is not a record of this build" | the same |
  | the project's policy record (`agent hook session-start --client claude`) | exit 0, "line 1 is not a record of this build" | exit 0, the record "is larger than 4194304 bytes" |

  The positive control, in the same run and under the same limits: `serde_json` 1.0.154 alone,
  parsing the 400-layer payload into a `Value` on a spawned thread (2 MiB stack): built with the
  product's features, an object with one member; built with `raw_value`, "has overflowed its
  stack", SIGABRT; 1.0.157 with `raw_value`, "unsupported nesting of RawValue". Not run as doors:
  the hooks' session state file, the review council's journal and reports, and the other readers
  of a JSON file; each is the same `serde_json` build.
- **The test** (`92c487a0`): `crates/deep-diff-forge-cli/tests/serde_json_advisories.rs` builds the
  payload at run time and holds the build without `raw_value`, the daemon's line door on a 2 MiB
  thread, and the `rpc`, `mcp` and hook doors of the binary. Plants, each in a scratch clone with
  its own target directory, `raw_value` switched on in the daemon crate: on the base `f706037f`
  (`serde_json` 1.0.154) the first test failed with its words ("serde_json is built with
  raw_value"), the second aborted the test binary ("has overflowed its stack", SIGABRT) and the
  third failed with "deep-diff-forge [\"rpc\"] ended by a signal" (the binary's main thread
  overflowed); on the lane's `92c487a0` (1.0.157) the first failed with its words and the other two
  on the code -32700 (the second's message: "unsupported nesting of RawValue at line 1 column
  122"), a refusal and not a crash. The base without a plant passed all three.

Checked by the orchestrator on 2026-12-07, by commands of his own, on the lane's commit `7d8cd0f9` (the commit
that adds this paragraph changes documents only). CI run 47811950897 on a commit with exactly that tree
(`bf26e5b9`): the nine jobs that are not diff-mutation shards ended green, read from the run's whole job list
(Linux arm64 tests, macOS tests, macOS launchd agent, deploy gate-feature, supply chain audit, declared Rust 1.88
compatibility, secret scan, bench, review controller mutation and fuzz evidence); the four diff-mutation shards
were started and cancelled. The frozen build (sha256 `9b9f3b06…`) against the release candidate (`408374c1…`):
standard output, standard error and exit status, nothing replaced, on the comparison corpus's 7,715 patches in
four forms (`--json`, `--rank --json`, `--diagnostics --json`, `--diagnostics`): 0 differing runs of 30,860; the
same comparison of the candidate against the published 0.10.0 on 200 of the patches differs in 724 of 800 runs.
The advisory's payload of 400 and of 1,000 layers on the standard input of `rpc`, alone and as the `params` of
`daemon.health`: the published 0.11.1, the candidate and the frozen build each answered -32600 and -32602 and
ended with exit status 0; in the same run the lane's control program built with `raw_value` ended by SIGABRT on
both sizes and the one without it parsed both.

**serde 1.0.229 was yanked after the release tip was prepared; lane DEPS-4 (2026-12-13).** `serde`,
`serde_core` and `serde_derive` 1.0.229 were yanked on crates.io on 2026-12-08 between 22:55:19 and 22:55:23 UTC (the registry
API's `audit_actions` for each version, read 2026-12-13 18:24 AEDT); 1.0.230 was published at 22:29 UTC the same
day and is not yanked. In a scratch clone of `4c044fa1` on 2026-12-13, the workspace and fuzz audits each
reported three denied warnings, all for the yanked crates. On both manifests cargo-deny reported "advisories
FAILED, bans ok, licenses ok, sources ok". All four commands exited 1. The yank carries no message; serde's 1.0.230 release notes name a `rust-version` correction. Lane DEPS-4: the review crate's exact
pin `=1.0.229` to `=1.0.230`; `cargo update -p serde@1.0.229 --precise 1.0.230` in the workspace and in `fuzz/`
moved only the three crates' version and checksum lines of each lock; each checksum equals the registry index's
`cksum` and the SHA-256 of the archive fetched from static.crates.io, and the index records two exact dependency
requirements moving from `=1.0.229` to `=1.0.230`: `serde` on `serde_core`, and `serde_core` on `serde_derive`.
The other listed requirements are unchanged. The SBOM was regenerated by
`scripts/security/generate_spdx_sbom.py` (128 packages and 298 relationships, as before). On `fc65ff8d`,
`cargo +1.88.0 check --workspace --all-targets --locked` exited 0. On the documentation tip `2fcee63d`, both
audits and both cargo-deny checks exited 0, the SBOM matched HEAD, and the contract and eval suites passed 36 and
14 tests respectively. The commit that adds this sentence changes documents only; on it the same checks gave the
same results. The release build of `4c044fa1`, made in a scratch clone (sha256 `9b9f3b06…`, the digest of lane DEPS-3's
frozen build), against the lane's build (`7da39263…`): standard output, standard error and exit status, nothing
replaced, on the comparison corpus's 7,715 patches in four forms (`--json`, `--rank --json`, `--diagnostics
--json`, `--diagnostics`): 0 differing runs of 30,860; in the same session the lane's build against the published
0.10.0 on 200 of the patches differs in 724 of 800 runs. The whole gate was not run on this change.

**Not measured for 0.11.2** are an independent rescore, the owner's final release build, a
complete four-shard diff-mutation result at the release tip, and a Codex client session.

## The order of the local gate's supply-chain steps (0.11.3, KI-413)

On 2026-12-13 the integration gate's two deny checks passed and its two later audits failed. Both
lockfiles included the yanked 1.0.229 releases of `serde`, `serde_core` and `serde_derive`.

On 2026-12-14 GATE-3 compared two orders using cargo-deny 0.20.2 and cargo-audit 0.22.2 with the
lockfiles from `4c044fa1`. Each sequence used its own private Cargo home shared by all four
commands. We simulated stale entries by clearing the yank flag for those three releases and setting
synthetic all-zero ETags. With both deny checks first, both passed and both audits failed. The first
audit changed all three tracked sparse-index entries. Repeating the deny checks after the audits
produced three `error[yanked]` diagnostics per check.

In `scripts/ci_local.sh` each audit now runs immediately before the deny check for the same
lockfile. Starting again with the simulated stale entries, all four commands failed in this order.
Each deny check reported all three yanks. The main audit had already updated the three entries
before the fuzz audit ran, so this run did not isolate the fuzz audit's contribution. With the
lockfiles from `403318a4` and the cache as copied, all four commands passed.

In separate measurements `cargo deny --locked fetch`, `cargo deny --locked fetch index`, `cargo
fetch --locked` and `cargo audit --deny warnings -n` each left the three tracked entries unchanged.

The `ci_replica.rs` test `the_reviewed_supply_chain_pairs_are_pinned_as_one_block` pins the four
reviewed supply-chain command lines as one consecutive byte-for-byte block and requires each
expected step label to occur exactly once. The pin fixes the reviewed order, adjacency, command
spelling and lock arguments; any change to them requires the member and this evidence to be reviewed
together. It does not interpret shell code or establish the effective Cargo home, crates.io index
selection, network access, tool behaviour or a successful refresh. The owner's `ddf-release.sh`
invokes the same local gate.

The exact pin does prove that the reviewed script still presents the same four commands, lock
arguments, order and adjacency.

- This is an exact source-text pin, not a shell parser or an execution proof.
- It does not inspect the implementation of `step`, sourced files, shell startup state, functions,
  aliases, command lookup through `PATH`, or changes made before the pinned block runs.
- It does not establish that the four pinned lines run as commands: a line ending in `\` directly
  above the block, a heredoc, a conditional or an `exit` before it can keep them from running while
  the pinned text is unchanged.
- It does not establish the process's starting `HOME`, `CARGO_HOME`, Cargo
  network/registry/index/protocol variables, or other inherited environment.
- It does not inspect user-level `$CARGO_HOME/audit.toml` or other user-level Cargo configuration.
  Checkout-local advisory configuration remains covered by the separate existing member.
- It does not prove that cargo-audit refreshed every relevant index entry, that the registry
  response was current, or that cargo-deny consumed the refreshed state.
- It cannot cover a yank published after the audit, an unreported index-update failure, a changed
  admitted tool's semantics, or concurrent external mutation of the shared cache.

The local gate's cargo-deny yank result is derived from the shared Cargo sparse-index cache after
the matching `cargo audit` command, without `-n`, has attempted an online refresh in the same run;
the gate does not independently prove that revalidation completed, and a yank published after that
audit or an index-update failure the tool does not report is outside this result.
