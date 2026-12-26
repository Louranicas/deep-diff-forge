# deep-diff-forge-cli

The command-line front door to **Deep-Diff-Forge**, a deterministic code-review
engine for diffs. It parses a unified or Git patch into a reviewable model,
ranks the files by review risk, and never changes the patch it shows you.

This crate builds the `deep-diff-forge` binary (version 0.11.2). It is a local,
single-user tool for Linux and macOS
([supported platforms](https://github.com/Louranicas/deep-diff-forge#supported-platforms)).

## Install

- **From crates.io** (0.9.0 since 2026-11-23; 0.10.0, 0.11.0 and 0.11.1 from their tags; 0.11.2 when the owner publishes it from its tag):
  `cargo install deep-diff-forge-cli --locked`.
- **Release binaries:** the [GitLab releases](https://gitlab.com/lukeomahoney/deep-diff-forge/-/releases),
  the place of release from 0.8.4, ship `deep-diff-forge-<tag>-<target>.tar.gz` archives with
  `.sha256` files; from 0.8.4 only for `x86_64-unknown-linux-gnu`, built on the owner's machine,
  with a signed `SHA256SUMS`. The [GitHub releases](https://github.com/Louranicas/deep-diff-forge/releases)
  mirror them from 0.8.4 and, up to v0.8.3 (2026-11-11 UTC), were built by `release.yml` for
  `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin` and `x86_64-apple-darwin`, and
  `aarch64-unknown-linux-gnu` since v0.6.0.
- **From source** (Rust 1.88 or newer):

  ```bash
  git clone https://github.com/Louranicas/deep-diff-forge.git
  cd deep-diff-forge
  CARGO_TARGET_DIR=target cargo build --release --locked -p deep-diff-forge-cli
  target/release/deep-diff-forge --version
  ```

## Quick start

```bash
git diff | deep-diff-forge --stdin-patch                 # human review summary
git diff | deep-diff-forge --stdin-patch --json          # deep-diff-forge.review.v0
git diff | deep-diff-forge --stdin-patch --rank --json   # deep-diff-forge.rank.v0: what to look at first
git diff | deep-diff-forge --stdin-patch --diagnostics --json  # deep-diff-forge.diagnostics.v0: located labels & repairs
git diff | deep-diff-forge --stdin-patch --layout side-by-side
git diff | deep-diff-forge review                        # interactive review cockpit (needs a terminal)
git diff | deep-diff-forge review --probe                # one cockpit frame, headless
deep-diff-forge semantic src/lib.rs --json               # tree-sitter symbols
deep-diff-forge structural old.rs new.rs --json          # real change or reformat only?
deep-diff-forge old.rs new.rs --rank --json              # two regular files (since 0.6.0)
deep-diff-forge --help
```

Structured Git input runs Git itself (fixed argv, no shell) and takes paths,
statuses, modes and blob IDs from `git diff --raw -z` records. Unlike
`git diff |`, it sees untracked files and C-quoted paths, and it stages nothing
(Git can refresh cached stat data in the index for a working-tree read):

```bash
deep-diff-forge --git-working-tree --include-untracked --json  # staged + unstaged + untracked vs HEAD
deep-diff-forge --git-staged --rank                            # index vs HEAD
deep-diff-forge --git-range "$(git -C ../other merge-base main HEAD)..HEAD" --repo ../other --json  # commit range, from the merge base
deep-diff-forge --git-working-tree --acquisition-json          # deep-diff-forge.git-acquisition.v0
```

For a CI or agent gate, refuse an empty, hunkless, or high-risk change instead of passing it:

```bash
deep-diff-forge --git-range "$(git merge-base main HEAD)..HEAD" --rank --json --require-files --require-hunks   # exit 7 on refusal
deep-diff-forge --git-range "$(git merge-base main HEAD)..HEAD" --diagnostics --fail-on security,integrity      # exit 7 on selected labels
```

## Surfaces

| Surface | Command | What it is |
| --- | --- | --- |
| CLI | `deep-diff-forge …` | Review, rank, diagnostics (`--diagnostics`), gates (`--fail-on`), views (`--outline`, `--hunks`), cluster, Git selections, file pairs, `semantic`, `structural`, `highlight`, `analyze`, `findings verify`, `bench`, `eval`, `learn`, `council`, `agent {setup\|doctor\|check\|verify-branch\|policy-accept\|hook}`. |
| Machine contract | `envelope -- <command…>`, `schema [result\|exit-codes\|signals\|diagnostics]`, `explain <code>`, `explain signal <label> [--audience agent\|person]` | Any command's result as one `ddf.result.v1` object; the exit-code registry; the signal vocabulary, `diagnostics.v0` JSON Schema, and per-signal repairs/substitutes. |
| MCP server | `deep-diff-forge mcp [--allow-repo PATH]...` | Nine read-only MCP tools over stdio: `review_outline`, `review_hunks`, `diagnose_patch`, `review_change`, `review_patch`, `rank_patch`, `verify_findings`, `explain_exit_code`, `exit_code_registry`. |
| JSON-RPC over stdio | `deep-diff-forge rpc [--allow-repo PATH]...` | The daemon's protocol (JSON-RPC 2.0, protocol 3) with no daemon. |
| Optional daemon | `deep-diff-forge daemon {path\|start\|health\|status\|metrics\|stop}` | The same protocol on an owner-private Unix socket; `metrics --format prometheus` writes a node_exporter textfile (since 0.6.0). |
| Rust SDK | crate `deep-diff-forge-sdk` | `review`, `rank`, `diagnostics`, the exit registry, and a Unix-socket `Client`. |
| Python SDK | `sdk/python` in the repository (`python3 -m pip install ./sdk/python`; not on PyPI) | Standard library only; `StdioClient` (over `rpc`) and `SocketClient`, speaking protocol 3 (including `diagnostics_patch`). |

Every surface that emits a `review.v0` document (`--json`, the daemon's
`diff.compute`, `rpc`, MCP `review_patch`, the SDK's `review`) uses the same
parse, guard and seal path, so one patch gets the same document from each.

`deep-diff-forge <old> <new>` reviews two regular files through the same parse, guard and seal
path, over the exact bytes `git diff --no-index` writes. The `chain`, `cluster` and `loom`
subcommands were withdrawn; each is refused with exit 2 and names its replacement.

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | Success. |
| 2 | Usage or argument error. |
| 3 | I/O or encoding failure. |
| 4 | Invalid input (for example a patch that does not parse, `--stdin-patch` input with no patch unless `--allow-empty`, input over the 64 MiB budget, or a refused Git acquisition or file pair). |
| 6 | Daemon or interactive-terminal failure. |
| 7 | Input contract refused (12 registered reason classes: `--require-files`, `--require-hunks`, `--fail-on`, `--require-findings`, `--require-all`, `eval`, `agent doctor`, `agent check --require-pass`, `agent verify-branch`; stderr names `refused: <text> (<tag>)`). |
| 101 | Internal error (a panic). |

`council` subcommands use their own family (0, 3, 4, 7; exit 3 is `recorded_incomplete`).
`deep-diff-forge schema exit-codes` prints the full registry, including all exit-7 refusal classes.

## More

- [Reference documents](https://gitlab.com/lukeomahoney/deep-diff-forge/-/tree/main/docs/reference): command
  reference, output schemas, diagnostics, agent hooks, MCP server, SDKs and the daemon.
- [API and IPC](https://github.com/Louranicas/deep-diff-forge/blob/main/docs/API_AND_IPC.md):
  JSON-RPC methods, MCP tools and socket rules.
- [Algorithms and heuristics](https://github.com/Louranicas/deep-diff-forge/blob/main/docs/ALGORITHMS_AND_HEURISTICS.md):
  parser conformance, dual-reader risk scoring, diagnostics paging, hooks and learning.
- [Security](https://github.com/Louranicas/deep-diff-forge/blob/main/SECURITY.md):
  threat model and residual risks.

This crate is the binary over the workspace's engine crates (`-core`, `-patch`,
`-projection`, `-pipeline`, `-syntax`, `-graph`, `-agent`, `-tui`, `-cluster`,
`-learning`, `-daemon`, `-review`). The workspace forbids `unsafe` code and runs
supply-chain checks in CI.

## License

Licensed under either of **MIT** or **Apache-2.0** at your option.
