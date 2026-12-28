# Security Policy

Deep-Diff-Forge is a diff and code-review engine designed to process hostile
patches and source files. Untrusted input is a normal operating condition, not
an exceptional one. This policy documents the maintained security boundary,
the controls enforced by the repository, and the limits operators must account
for.

## Status of 0.11.2 and the releases before it

- 0.11.2 is a security release: it repairs faults of 0.11.1, and of earlier releases where they were
  measured there, that let a read of a repository, a hook or a gate reach or report what lay outside
  what it was given, with an advisory: [DDF-2026-013](docs/advisories/DDF-2026-013.md) (twenty-one sections, each
  with the releases it was measured in, what 0.11.2 does and what stays). The advisory is in
  `docs/advisories/` of the release tree. The owner's release run signs and pushes tag `v0.11.2` to
  GitLab, Gitea and Forgejo. Subsequent steps attach the Linux x86_64 release files, including the
  signed manifest and checksums, on GitLab, mirror the release on GitHub, and publish the crates on
  crates.io. Its changed behaviour, each change with its remedy, and its
  known issues and stated limits are in its [release notes](docs/release-notes/0.11.2.md).
- 0.11.1 fixes one miss of 0.11.0 and 0.10.0, with an advisory:
  [DDF-2026-012](docs/advisories/DDF-2026-012.md) (a commit that a session left without its stop could
  loosen the policy for itself and for the next fresh session's own work). A stop now judges
  each unit under the policy at the session's base and under the project's accepted policy,
  which changes only by `agent policy-accept`; the limits of that convention are under
  [Residual risks](#residual-risks-and-non-goals). The advisory is published with the release:
  as a file in `docs/advisories/` of the signed tag `v0.11.1`, which is published on GitLab
  (the place of release), Gitea and Forgejo with a binary built locally for Linux x86_64 and its
  `RELEASE-MANIFEST.json` signed beside `SHA256SUMS`, mirrored on GitHub with its release page,
  and with its crates on crates.io. Its known issues are in its
  [release notes](docs/release-notes/0.11.1.md).
- 0.11.0 fixes one miss of 0.10.0 and earlier, with an advisory:
  [DDF-2026-011](docs/advisories/DDF-2026-011.md) (`eval` and `agent doctor --gate` exited 0
  when the reader of their output had gone); and it closes the miss
  [DDF-2026-006](docs/advisories/DDF-2026-006.md) declared (a source file that a stray byte
  makes binary is read). The advisory is published with the release: as a file in
  `docs/advisories/` of the signed tag `v0.11.0`, which is published on GitLab (the place of
  release), Gitea and Forgejo with a binary built locally for Linux x86_64 and its
  `RELEASE-MANIFEST.json` signed beside `SHA256SUMS`, mirrored on GitHub with its release page,
  and with its crates on crates.io. Its known issues, its contract changes and the order of the
  cutover with forge-warden are in its [release notes](docs/release-notes/0.11.0.md).
- 0.10.0 reads a `diff --git` section only if its headers are a shape Git's own diff writes, and
  fixes six misses of 0.9.0 and earlier, each with an advisory:
  [DDF-2026-004](docs/advisories/DDF-2026-004.md) (one fault during `council import-tuicr
  --execute` could block a run's decision journal for good),
  [DDF-2026-005](docs/advisories/DDF-2026-005.md) (a CI privilege grant written with quotes),
  [DDF-2026-006](docs/advisories/DDF-2026-006.md) (one attribute line made a reviewed source
  change unreadable), [DDF-2026-007](docs/advisories/DDF-2026-007.md) (GitLab tokens and
  fine-grained GitHub tokens), [DDF-2026-008](docs/advisories/DDF-2026-008.md) (a judge's
  leftover process stretched an agent's stop) and
  [DDF-2026-010](docs/advisories/DDF-2026-010.md) (a findings gate passed when the reader of its
  output had gone); the number DDF-2026-009 was not used. The advisories are published with the
  release: as files in `docs/advisories/` of the signed tag `v0.10.0`, which is published on
  GitLab (the place of release), Gitea and Forgejo with a binary built locally for Linux x86_64,
  mirrored on GitHub with its release page, and with its crates on crates.io. Its known issues,
  its contract changes and the order of the cutover with forge-warden are in its
  [release notes](docs/release-notes/0.10.0.md).
- 0.9.0 adds five integrity signals and the agent hooks, and fixes two defects of 0.8.4 and
  earlier ([DDF-2026-003](docs/advisories/DDF-2026-003.md)): a process spawn cut across two
  sections of one path that Git applies in order was not found, and one long JavaScript word or
  run of secret prefixes cost ranking time quadratic in its length. 0.9.0 was released as the
  signed tag `v0.9.0` (2026-11-18), published on GitLab, Gitea and Forgejo with a binary built
  locally for Linux x86_64; GitHub mirrors its release page (since 2026-11-22), and its crates
  are on crates.io (since 2026-11-23). A forge-warden that does not know the five new signals reads each as an
  unknown signal and holds.
- 0.8.4 (the signed tag `v0.8.4`, 2026-11-17; published on GitLab, Gitea and Forgejo on
  2026-11-18), the release before 0.9.0, is a security release: v0.8.3 and earlier can review a patch otherwise than `git apply`
  writes it, for a `Files … differ` line (Git reads it as a binary marker and writes a blob from
  its object store) and for one path in several sections (Git applies them as a set): G1 and G2
  of the v0.8.3 rescore. They also hide Rust code after a nested block comment, a character
  literal with a long escape, or a comment an earlier hunk of a created file opened from the
  Rust rules. It is published on GitLab
  (`https://gitlab.com/lukeomahoney/deep-diff-forge`), with mirrors on Gitea and Forgejo, as the
  signed tag and a Linux x86_64 binary built on the owner's machine; GitHub mirrors its release
  page since 2026-11-22
  ([local release](docs/RELEASE_AND_PUBLICATION.md#local-release-from-084)). Advisories:
  [DDF-2026-001](docs/advisories/DDF-2026-001.md) (G1, G2) and
  [DDF-2026-002](docs/advisories/DDF-2026-002.md) (the Rust code view).
- `v0.8.3` (2026-11-11 UTC, signed), the release before 0.8.4, is a security release: v0.8.2 and earlier can review a change on a
  different file, or with a different mode or type, than `git apply` writes (F3 and F2 of the
  v0.8.2 rescore and a case found in the fix's review, [GHSA-rq5r-p3g9-phff](https://github.com/Louranicas/deep-diff-forge/security/advisories/GHSA-rq5r-p3g9-phff)).
  It also updates three dependencies, rustix among them (RUSTSEC-2026-0486; DDF calls none of
  the affected functions). Upgrade to 0.8.3.
- `v0.8.2` (2026-11-10, signed) was a security release: v0.8.1 and earlier
  can review a different file or mode than `git apply` writes (N1-N3 of the v0.8.1 rescore and F1-F2 of the rescore before the v0.8.2 tag,
  [GHSA-gp5v-m67f-gmgp](https://github.com/Louranicas/deep-diff-forge/security/advisories/GHSA-gp5v-m67f-gmgp), published 2026-11-10); upgrade to 0.8.2 or later. Cutting any later `v*` tag is
  the owner's decision. The published releases are in the table under
  [Supported versions](#supported-versions).
- The controls below describe the code on `main`. The `v0.2.0` binaries were
  built on 2026-06-24 and predate the SOL-1 hardening (2026-09-04), the review
  council work and the 2026-10-28 fixes listed under
  [Fixed on 2026-10-28](#fixed-on-2026-10-28).
- Declared scope: a local, single-user review tool (CLI, daemon, `rpc`, `mcp`,
  SDKs). Platform scope: four targets ([supported platforms](README.md#supported-platforms)):
  `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `aarch64-apple-darwin` and
  `x86_64-apple-darwin`. Shipped since 0.8.4: one `x86_64-unknown-linux-gnu` binary per signed
  tag, built and smoke-tested on the owner's machine (Fedora 44 toolbox) by
  `scripts/release_local.sh`, and since 0.9.0 the crates on crates.io, as source that whoever
  installs them builds. Up to v0.8.3 the four targets were shipped as GitHub release binaries
  (x86_64 Linux built on Ubuntu 24.04, arm64 on Ubuntu 22.04 since v0.6.0; glibc 2.34 or newer,
  enforced by `scripts/check_glibc_floor.sh`), each run in the release smoke test, the x86_64
  macOS one under Rosetta 2. Not claimed: musl,
  Windows, other architectures, or a daemon shared between users on one host
  ([supported platforms](README.md#supported-platforms)).
- Known limits are listed under [Residual risks](#residual-risks-and-non-goals).

## Reporting a vulnerability

Do not open a public issue for an unfixed vulnerability or include sensitive
repository content in a report.

- Preferred: open a **confidential issue** on GitLab,
  `https://gitlab.com/lukeomahoney/deep-diff-forge/-/issues/new` (tick *This issue is
  confidential*).
- Include the affected version or commit, impact, prerequisites, and the
  smallest safe reproduction available.
- State whether the report concerns the CLI, daemon, parser, local learning
  store, release pipeline, or an official artifact.
- Remove credentials, proprietary source, and personal data from reproductions.

We target an acknowledgement within five business days. Confirmed
High/Critical issues are prioritized for a fix or documented mitigation. We
coordinate publication with the reporter and publish an advisory and patched
release when the fix is ready; these targets are not a service-level agreement.

## Supported versions

Before 1.0, only the newest released minor line receives security fixes.
Fixes land on `main` first and reach users in the next tagged release.

| Version | State | Security fixes |
| --- | --- | --- |
| `main` | Unreleased work after the newest tag | Land here first. |
| `v0.11.2` (2026-12-08) | Published by the steps that follow the owner's release run, as 0.11.1 was | While it is the newest released minor line. |
| `v0.11.1` (2026-11-30) | Published, superseded | No. Reads, hooks and gates that reached or reported what lay outside what they were given ([DDF-2026-013](docs/advisories/DDF-2026-013.md)); 0.11.2 repairs the findings identified as fixed in that advisory; its stated limits remain, including the architectural limits in section 18 and KI-465 in section 21 under the owner's compatibility exception of 2026-12-25. |
| `v0.11.0` (2026-11-25) | Published, superseded | No. A commit left without its stop could loosen the policy for itself and for the next session's own work ([DDF-2026-012](docs/advisories/DDF-2026-012.md)); 0.11.1 fixes it. Sections 1, 2, 7 and 17 of [DDF-2026-013](docs/advisories/DDF-2026-013.md) were measured on it too; 0.11.2 repairs the findings identified as fixed in those sections; their stated limits remain, including KI-368 in section 17. |
| `v0.10.0` (2026-11-23) | Published, superseded | No. `eval` and `agent doctor --gate` with the reader of their output gone ([DDF-2026-011](docs/advisories/DDF-2026-011.md)), and a source file a stray byte makes binary ([DDF-2026-006](docs/advisories/DDF-2026-006.md), the miss it declared); 0.11.0 fixes them. The next session's own work judged under a left commit's edit of the policy ([DDF-2026-012](docs/advisories/DDF-2026-012.md)); 0.11.1 fixes it. Sections 1, 2, 7 and 17 of [DDF-2026-013](docs/advisories/DDF-2026-013.md) were measured on it too; 0.11.2 repairs the findings identified as fixed in those sections; their stated limits remain, including KI-368 in section 17. |
| `v0.9.0` (2026-11-18) | Published, superseded | No. A journal one fault could block ([DDF-2026-004](docs/advisories/DDF-2026-004.md)), a quoted CI privilege grant ([DDF-2026-005](docs/advisories/DDF-2026-005.md)), a source change an attribute made unreadable ([DDF-2026-006](docs/advisories/DDF-2026-006.md)), GitLab and fine-grained GitHub tokens ([DDF-2026-007](docs/advisories/DDF-2026-007.md)), a judge's leftover process ([DDF-2026-008](docs/advisories/DDF-2026-008.md)) and a findings gate with its reader gone ([DDF-2026-010](docs/advisories/DDF-2026-010.md)); 0.10.0 fixes them. Sections 1, 2 and 7 of [DDF-2026-013](docs/advisories/DDF-2026-013.md) were measured on it too; 0.11.2 repairs the findings identified as fixed in those sections; their stated limits remain. |
| `v0.8.4` (2026-11-17) | Published, superseded | No. A process spawn cut across two sections of one path, and the cost of one long word or run of secret prefixes ([DDF-2026-003](docs/advisories/DDF-2026-003.md)); 0.9.0 fixes them. |
| `v0.8.3` (2026-11-11 UTC) | Published, superseded | No. G1/G2 ([DDF-2026-001](docs/advisories/DDF-2026-001.md)) and the Rust code view ([DDF-2026-002](docs/advisories/DDF-2026-002.md)); 0.8.4 fixes them. |
| `v0.8.2` (2026-11-10) | Published, superseded | No. It can show a change on a different file, or with a different mode or type, than `git apply` writes: a name left by a bare `diff --git` line before a binary line, a new file's mode overridden by `new mode`, or content under a mode Git reads as a submodule ([GHSA-rq5r-p3g9-phff](https://github.com/Louranicas/deep-diff-forge/security/advisories/GHSA-rq5r-p3g9-phff)); 0.8.3 fixes them. |
| `v0.8.1` (2026-11-08) | Published, superseded | No. It can review a different file or mode than `git apply` writes: a copy, a `---`/`+++` name with nothing after its first component, repeated mode headers, a header after a binary line, or a carriage return in a move name (N1-N3 of the v0.8.1 rescore and F1-F2 of the rescore before the v0.8.2 tag, [GHSA-gp5v-m67f-gmgp](https://github.com/Louranicas/deep-diff-forge/security/advisories/GHSA-gp5v-m67f-gmgp)); 0.8.2 fixes them. |
| `v0.8.0` (2026-11-07) | Published, superseded | No. It reviews a rename to a different destination than `git apply` writes when a non-header line comes between two `rename to` lines (F1 of the v0.8.0 rescore, high); 0.8.1 fixes it. |
| `v0.7.0` (2026-11-03) | Published, superseded | No. It lacks the 0.8.0 hunk-header fix (a header without its space hid a file that `git apply` wrote), the refusal of non-UTF-8 file names, the daemon's response deadline for slow readers and the bounds on child processes. |
| `v0.6.0` (2026-11-02) | Published, superseded | No. It lacks the 0.7.0 daemon read budget and request deadlines, the release workflow's tag-signature check and the DDF-FUZZ-PATCH-8 fix (a doubled slash in a `diff --git` name broke render stability). |
| `v0.5.0` (2026-10-31) | Published, superseded | No. It lacks the 0.6.0 Git-filter fixes (a `config.worktree` or checked-out submodule filter no longer runs during acquisition) and the escaping of every default-ignorable code point. |
| `v0.4.0` (2026-10-30) | Published, superseded | No. It lacks the 0.5.0 code-evidence fix (DDF-EVID-001) and the bidi/invisible-character sanitising of agent text. |
| `v0.3.0` (2026-10-29) | Published, superseded | No. It lacks the 0.4.0 daemon fixes (peer credentials, start lock). |
| `v0.2.0` (2026-06-24) | Published, superseded | No. It does not contain the fixes made since 2026-06-24. |
| `v0.1.0` (2026-06-22) | Published, superseded | No. |
| `0.2.1` | Never tagged or published | Not applicable. |

Use a tagged release for production automation. Reports against `main` are
welcome, but `main` can contain unreleased behavior.

## Scope and trust boundaries

The security scope includes first-party Rust crates, the optional Unix-domain
socket daemon, local learning receipts, command-line and terminal output,
repository automation, and artifacts published by this repository.

The following data is always treated as attacker-controlled:

- unified diffs, file names, paths, hunk headers, and line bodies;
- source bytes passed to syntax or semantic analysis;
- JSON/JSONL and JSON-RPC requests, identifiers, and parameters;
- agent annotations, labels, evidence, and claimed provenance;
- learning metadata supplied at the receipt boundary.

The operating-system kernel, effective user identity, process environment,
installed trust roots, and GitHub release infrastructure (to v0.8.3; from 0.8.4 the owner's
build machine and the GitLab, Gitea and Forgejo hosts instead) are trusted. The local
OS account is the daemon's isolation boundary: another process running as the
same effective user is not considered isolated from the daemon or its learning
store.

The daemon is local IPC, not a multi-tenant network service. It must not be
exposed through TCP forwarding, a shared container mount, or a socket directory
writable by another account. Windows named-pipe support and TCP listeners are
not implemented security boundaries.

The stdio servers (`mcp`, `rpc`) serve the process that started them. With `--allow-repo ROOT`
they read every repository under the roots, for any of their clients' requests; without a root
they read none. There is no deadline per request over stdio (the daemon socket has one); each
Git call of a `review_change` is limited to 30 s. A patch's text, and a repository's, is data
that reaches the client and its model; `structuredContent` decoded from the wire keeps its raw
control characters (row 12 below). The user's own Git filters run, unless the repository's configuration names the same driver (row 9). The server's nine
tools are read-only (`readOnlyHint`; `tools/list` of `mcp` names them).

### Deployments and adversaries

Each row is one deployment and the adversary it faces. *May read*, *may execute* and *may
write* say what that adversary can make DDF, or Git started by DDF, do; *words returned* says
what reaches the adversary or its client; *authority* says what decides. Three things are kept
apart: **Git read it** (Git opened the file), **its bytes were in an answer** (they reached a
client), and **it influenced the answer** (it changed what was reported, its bytes absent). A
*static* adversary wrote its files before a call; a *concurrent* one writes while a call runs.
Measured with Git 2.56.1 on Linux; other Git versions are not measured. Each stated limit
below the table names its row; the cell marked **Decision 7** is the owner's decision whether an
agent confined to its workspace is in scope (with a yes, its stated limits are defects, closed
by confining Git on Linux). The test `the_threat_table_is_held_word_for_word`
(`crates/deep-diff-forge-cli/tests/contract.rs`) holds the rows and the limits word for word.

| Row | Deployment and adversary | Static or concurrent | May read | May execute | May write | Words returned | Authority | Ways out |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | A patch's author; the tools that take a patch (the CLI's patch input, `review_patch`, `rank_patch`, `review_outline`, `review_hunks`, `diagnose_patch`, `verify_findings`, and the socket's and `rpc`'s patch methods) | static | the patch only; no repository and no file it names | nothing | nothing | its paths and lines, escaped for a terminal and in JSON; the text reaches a model as data | the gate flags (`--require-*`) and the judge decide; a review is evidence | defects |
| 2 | A repository's author, its files written before the call; `review_change` under `--allow-repo` | static | what Git reads under the root for the selection; outside the root, Git read it: files the repository's configuration names (L2a), and before the look, files its first Git process reads through a link (L2b); a hard link under the root (L2c). The look covers the repository's own Git directories in every selection (it opens and lists the directories under them, an absorbed submodule's among them) and, before a working-tree read, the Git directory of each submodule with a `.git` entry (since C2.8). Only a working-tree read reads a submodule's HEAD, and a working-tree answer can carry the changed submodule's HEAD (0.9.0 to 0.11.1 put an outside HEAD's commit id in one, measured). A submodule Git directory this server cannot verify (outside the allowed roots, reached through a symbolic link above the gitlink's entry, named by a `.git` entry in a form it does not read as Git reads it, holding a symbolic link, a FIFO or a device, or not looked through within its bounds) refuses the working-tree read. A gitlink is told by its mode's type bits, whatever its other bits, as Git decides it (since lane STREAM); a regular file or a symbolic link of the index whose working-tree entry has become a directory, with no symbolic link on the way to it, is looked at as a submodule too; an index entry of any other type refuses the working-tree read (0.11.1 and the earlier commits of 0.11.2 put an outside HEAD's commit id in a working-tree answer through a gitlink of mode 160755 and through a tracked file replaced by such a directory, measured). An index entry marked assume-unchanged or skip-worktree is looked at too, although Git's working-tree comparison does not examine it: where such an entry's working-tree path is a directory whose `.git` leads outside the roots or cannot be verified, the read is refused (0.11.1 answered). A gitlink whose working-tree entry is a regular file or a symbolic link, or lies under a regular file, is not looked at (since C2.8b). Git can open a regular file that replaced the entry and include its contents in the diff; it does not descend into that file as a submodule. For a symbolic link at the entry Git reads the link's text and nothing through the link. Where a regular file stands above the entry, a read with untracked files can read that file as an untracked file. Measured with Git 2.56.1. These entry-type decisions describe the tree as it stood when it was looked at (L3b). A working-tree review is refused when a submodule Git directory that requires a separate walk contains a reftable/tables.list entry. An absorbed submodule under an already walked directory can be answered. Staged and range skip the submodule-specific check. Their initial repository walk can enumerate an absorbed submodule's Git directory and can refuse the request. In the measured cases these selections did not open the submodule's HEAD. A working-tree read lists the whole index (`git ls-files --stage`) as a stream (since lane STREAM; before, a listing over 64 MiB was refused, "Git output exceeds the 67108864-byte budget"); a record over 64 MiB or not in the form Git writes, or more kept than a cap below, refuses the read. The reader holds one record of at most 64 MiB at a time. The front-coded paths selected for the submodule look are separately capped at 64 MiB, and the tracked-directory tree is capped at 64 MiB by its names/nodes/slots accounting. Transient buffers, allocator capacity and the directory-type cache are additional bounded memory. The selected paths include gitlinks and regular-file or symlink index entries whose working-tree entries Git will examine as directories, and such entries marked assume-unchanged or skip-worktree, which Git does not examine. Before any Git command that compares content, the directories on the way to every path the read compares are looked at by `lstat` (since C2.10): a symbolic link among them that resolves outside the roots, or does not resolve, refuses the read; Git opens `<directory>/.gitattributes` through such a link in every selection (0.11.1 read it, measured). A directory on the way that cannot be looked at (a path of 4,096 bytes or more by its absolute name among them) refuses the read as not looked at. With untracked files, a listed untracked symbolic link that resolves to a FIFO refuses the read; a listed path that is found to be a FIFO when its type is looked at also refuses: `git diff --no-index` reads either as a pipe (0.11.1 put the bytes a writer sent into an outside FIFO in an answer, measured). A FIFO already present in the work tree is not listed by Git and is absent from the answer; it is not opened. A link to anything else is shown as its own text, except a link to a directory, which is refused as before (since C2.10). A listed untracked entry whose type cannot be read refuses the read as not looked at. With untracked files, the directories Git's untracked listing probes, and the tracked directories on the way, are looked at for a `.git` first, and one that leads outside the roots (it, the Git directory it names, that directory's `commondir`, `objects`, `refs`) or does not resolve refuses the read, as does a nested Git directory whose `HEAD` is neither a regular file nor a link or whose `commondir` is not a regular file: Git's listing reads a nested repository's `HEAD` there (since C2.10; 0.11.1 read an outside one, measured). An unignored untracked directory whose metadata cannot be inspected can refuse the whole read. Ignore that directory, review tracked changes only, or restore the intended search permissions. | no program the repository's configuration defines; the user's protected filters run where its attributes choose them (row 9) | the index's cached stat data, and a shared split-index file's modification time (L2d) | the review; a refusal names the path as sent and a kind of directory; Git's own words are not repeated | the operator's roots | stated limits L2a, L2b, L2c, L2d, L2e |
| 3 | A repository's author and a process writing under the root while a `review_change` call runs | concurrent | as row 2, and a checked path replaced by a link is read, its bytes in the answer (L3b) | a filter written into the configuration after the listing runs (L3a) | as row 2 | as row 2 | none beyond row 2: every check is followed by a use | stated limits L3a, L3b |
| 4 | A client of `mcp`, `rpc` or the daemon socket of a server given `--allow-repo ROOT` | static | every repository under the roots, its untracked files that are not ignored, and every commit a revision names; no list per repository | as row 2 | as row 2 | as row 2 | the operator who starts the server and names the roots; a stdio client is the process that started the server, and a socket client must be the same user | stated limits L4a, L4b |
| 5 | An agent confined to its workspace (the root) while the server is not | static and concurrent | rows 2 and 3, the agent in both roles: the server reads for it what it cannot | rows 2 and 3 | rows 2 and 3 | as row 2 | the agent's confinement, which does not reach Git started by the server | **Decision 7:** stated limits L2a, L2b, L3a, L3b, L5a |
| 6 | The hooks, outside an agent's sandbox, with the agent confined to its workspace | static and concurrent | the project's Git directory and object store (L6a), and its `info/exclude`, which the hooks copy only when a regular file stands at that name; a checked-out submodule's Git directory wherever its `.git` names it (L6a); files outside the workspace that the repository's configuration names (`include.path`, `core.attributesFile`, `diff.orderFile`): read by Git, not repeated in a hook's words (L6g) | the hooks' Git calls that compare a working tree run with the repository's and each submodule's own filters switched off; a filter written into the configuration while a hook runs (L6f); a filter written into the hooks' scratch configuration by a process that can write the user's state directory (row 8) | the hooks' records under the Git common directory; the state directory, the hooks' scratch repositories in it included; the index's cached stat data; through an `index` that is a link, the file it points at, also outside the workspace, and through an `objects` link, the modification times of existing objects there (L6a) | the hooks' messages to the agent, with the ids of commits read through links inside the Git directory (L6a); a failing Git command is named with its exit status and a fixed sentence, as `review_change` names it | the judge on the pull request; the hooks are advice | the decision of row 5: stated limits L6a, L6f, L6g |
| 7 | An agent or shell running as the user, unconfined, and the hooks | static and concurrent | everything the user can | everything the user can | the settings, Git's records, the hooks' state, key, ledger, scratch and judge | the hooks' messages | the judge on the pull request; the hooks are advice, not a boundary | stated limit L7a |
| 8 | Another process of the same user | concurrent | everything the user can, between any check and its use | everything the user can | everything the user can | none of DDF's | the OS account is the boundary: owner-only modes, socket credentials and private directories do not keep it out | stated limit L8a |
| 9 | The user's protected Git configuration (global, system, command) and the filters it installs | static | (trusted) | its filters, on the files a repository's attributes choose, unless the repository's configuration names the same driver ("Repository reads are opt-in", below) | what its filters write | their output, which is what the repository stores (a Git LFS pointer) | the user, as Git's own model has it | trusted (decided 2026-10-31) |
| 10 | Another user or an unrelated tenant on the host | static and concurrent | nothing of the daemon: it serves only its own user | nothing | nothing | nothing | not supported: use an OS account of its own | out of scope |
| 11 | The administrator or the kernel | static and concurrent | everything | everything | everything | everything | trusted | out of scope |
| 12 | A program that shows MCP or JSON answers to a person | static | the answers | nothing | nothing | the wire text is escaped; strings decoded from it carry their raw control characters | the program that renders them | stated limit L12a |

Stated limits by row:

- **L2a** (row 2): files the repository's configuration names outside the root (`include.path`,
  `core.attributesFile`, `core.excludesFile`, `diff.orderFile`) are read by Git; their words are
  not in an answer, and they can influence it. Open until Git is confined.
- **L2b** (row 2): the static look refuses a symbolic link, a FIFO or a device under the Git
  directory and the common directory, a `.git` that is a link, and a Git directory that contains a `reftable/tables.list` entry (the enumerated layouts; "Repository reads are opt-in", below). A socket is let through: it cannot be opened as
  a file, and Git's file-system monitor is switched off; a socket at an unused path did not affect the measured answers; at a path Git reads, the Git operation can fail. The look covers the repository's own Git directories in every selection (it opens and lists
  the directories under them, an absorbed submodule's among them) and, before a working-tree
  read, the Git directory of each submodule with a `.git` entry (since C2.8). Only a
  working-tree read reads a submodule's HEAD, and a working-tree answer can carry the changed
  submodule's HEAD (0.9.0 to 0.11.1 put an outside HEAD's commit id in one, measured). A submodule Git directory this server cannot verify (outside the allowed roots, reached through a symbolic link above the gitlink's entry, named by a `.git` entry in a form it does not read as Git reads it, holding a symbolic link, a FIFO or a device, or not looked through within its bounds) refuses the working-tree read. A gitlink is told by its mode's type bits, whatever its other bits, as Git decides it (since lane STREAM); a regular file or a symbolic link of the index whose working-tree entry has become a directory, with no symbolic link on the way to it, is looked at as a submodule too; an index entry of any other type refuses the working-tree read (0.11.1 and the earlier commits of 0.11.2 put an outside HEAD's commit id in a working-tree answer through a gitlink of mode 160755 and through a tracked file replaced by such a directory, measured). An index entry marked assume-unchanged or skip-worktree is looked at too, although Git's working-tree comparison does not examine it: where such an entry's working-tree path is a directory whose `.git` leads outside the roots or cannot be verified, the read is refused (0.11.1 answered). A gitlink whose working-tree entry is a regular file or a symbolic link, or lies under a regular file, is not looked at (since C2.8b). Git can open a regular file that replaced the entry and include its contents in the diff; it does not descend into that file as a submodule. For a symbolic link at the entry Git reads the link's text and nothing through the link. Where a regular file stands above the entry, a read with untracked files can read that file as an untracked file. Measured with Git 2.56.1. These entry-type decisions describe the tree as it stood when it was looked at (L3b). A working-tree review is refused when a submodule Git directory that requires a separate walk contains a reftable/tables.list entry. An absorbed submodule under an already walked directory can be answered. Staged and range skip the submodule-specific check. Their initial repository walk can enumerate an absorbed submodule's Git directory and can refuse the request. In the measured cases these selections did not open the submodule's HEAD. A working-tree read lists the whole index (`git ls-files --stage`) as a stream (since lane STREAM; before, a listing over 64 MiB was refused, "Git output exceeds the 67108864-byte budget"); a record over 64 MiB or not in the form Git writes, or more kept than a cap below, refuses the read. The reader holds one record of at most 64 MiB at a time. The front-coded paths selected for the submodule look are separately capped at 64 MiB, and the tracked-directory tree is capped at 64 MiB by its names/nodes/slots accounting. Transient buffers, allocator capacity and the directory-type cache are additional bounded memory. The selected paths include gitlinks and regular-file or symlink index entries whose working-tree entries Git will examine as directories, and such entries marked assume-unchanged or skip-worktree, which Git does not examine. Before the look, the server's first Git process reads the
  repository's control files (`.git`, `HEAD`, `commondir`, `config` with its includes,
  `config.worktree`) through such a link; its answer is three directories, each checked. Layouts
  the look does not enumerate stay open until Git is confined. On 0.11.1, `objects` and `refs`
  as links to a repository outside the root put its history in a range and a working-tree answer,
  and an `index` that is a link had a working-tree read refresh the file outside (measured).
  On macOS, which resolves no path of 1,024 bytes or more, a submodule whose `.git` file or
  `commondir` names its directory by a joined spelling that long is refused (already observed
  before C2.8m on the macOS CI image: C2.8b's own check, by the system's path limit). Git can
  resolve a long `commondir` spelling when the resolved path it builds stays within the system's
  limit, and does not resolve the target of such a `.git` file (it checks the spelling with
  `/HEAD` appended): the refusals measured on the macOS CI job, Git's reading from its source.
- **L2c** (row 2): a file under a root is in scope by its name there: an untracked hard link to a
  file that also has a name outside the roots is read (measured).
- **L2d** (row 2): a working-tree read can have Git refresh the cached stat data of the
  repository's index, as a plain `git diff` does ("Repository reads are opt-in", below). A
  staged read can update the modification time of a shared split-index file (contents
  unchanged; measured on 0.11.1, the lane's base and this build).
  With a sparse index, a `working_tree` review over RPC, MCP or the daemon socket can update
  existing tree objects' modification times and write a new tree object into the repository's
  object store. The new object was observed in the changed fixture with Git 2.56.1 on Linux at the
  lane base and on the 0.11.2 candidate. This sparse-index effect was not measured on 0.11.1, on
  macOS or with another Git version (KI-412).
- **L2e** (row 2): a FIFO (or another file that blocks on open) at a `.gitattributes` or
  `.gitignore` inside the repository can hold a read until the 30-second Git limit when its
  input does not arrive, and the read then ends in the time-out error; nothing outside the roots
  is read.
- **L3a** (row 3): a filter written into the repository's configuration after the server listed
  its filters runs (measured).
- **L3b** (row 3): a checked path replaced by a link during a call is read, the answer naming the
  path under the root (measured). A change of a gitlink entry's type in either direction between the look and Git's read (a regular file or a symbolic link that becomes a directory, or a directory that becomes either) is the same stated limit (since C2.8b). A directory on the way to a compared path that is replaced by a link, or a link there retargeted, between the look and Git's open is read the same way (since C2.10). An untracked link retargeted to a FIFO between the look and Git's read is read the same way (since C2.10). An untracked `.git`, or what it names, changed between the look and Git's listing is read the same way (since C2.10).
- **L4a** (row 4): the roots are the only grant: any client of the server reads every change
  under them.
- **L4b** (row 4): over stdio a request has no deadline of its own; each Git call of a
  `review_change` has 30 s.
- **L5a** (row 5): a confined agent that can write under a root can use rows 2 and 3 to have the
  server read or run what the agent itself cannot.
- **L6a** (row 6): links inside the project's Git directory are followed by the hooks' Git,
  for reads and for the index's refresh, which rewrites the file an `index` link points at
  (measured: a stop and `agent check`, 0.11.1 and this build;
  `an_index_link_outside_the_workspace_is_rewritten_by_a_stop_as_stated`). With `objects` and
  `refs` linked to a repository outside the workspace, that repository's history is the
  project's to the hooks: a session's start and its stops name its commits by their ids, the
  project's records under the Git common directory (`ledger.jsonl`, `policy.jsonl`) keep those
  ids, the judge is given that repository's content in the patch and the policy at that
  repository's commit, and staging refreshes the modification times of existing objects in the
  object store the `objects` link names. A checked-out submodule whose `.git` names a Git
  directory outside the workspace puts that directory's `HEAD` into the patch given to the judge,
  not into a hook's message: the hooks do not run the look `review_change` runs. The patch lies in
  the stop's scratch directory while the stop runs: in the user's state directory since 0.11.2
  (`deep-diff-forge/scratch`), under the Git common directory before. At normal exit the hook
  attempts to remove its scratch directory. Interruption or cleanup failure can leave the patch
  there. A later scratch allocation examines up to 4,096 entries in each applicable directory
  and attempts to remove eligible stale scratch. ("Hook work budgets"
  in [the agent hooks reference](docs/reference/agent-hooks.md); measured on 0.11.1 and
  this build; `links_inside_the_git_directory_are_followed_by_the_hooks_as_stated`.)
- **L6f** (row 6): a process that rewrites the repository's configuration while a hook runs can
  have its filter run by the hook's Git.
- **L6g** (row 6): files the repository's configuration names outside the workspace
  (`include.path`, `core.attributesFile`, `diff.orderFile`) are read by the hooks' Git; their
  words are not in a hook's message, and they can influence it (measured for each key with a
  FIFO there, which held the hooks' Git until a hook's time ran out, on 0.11.1 and this build;
  `core.excludesFile` named there was not read by a hook). Open until Git is confined.
- **L7a** (row 7): an agent that runs as the user can edit everything the hooks read and keep;
  the hooks guard against honest mistakes ("Not a boundary", under Agent hooks).
- **L8a** (row 8): another process of the same user is not isolated from the daemon, the hooks,
  their state or the repository.
- **L12a** (row 12): a program that decodes the JSON strings must make them safe to show.

### Git settings that change what `git apply` writes

DDF's promise about a patch is made for a plain `git apply` in Git's default configuration
([`CONFORMANCE.md`](crates/deep-diff-forge-patch/CONFORMANCE.md#what-is-promised)): Git
either refuses the whole patch and writes nothing, or writes what the review shows. A patch
does not carry the configuration or the options of the `git apply` that will apply it, so DDF
cannot read them. Each setting below is either `tested` (a test shows Git still writes the
reviewed tree or nothing with it) or `declared` (Git writes otherwise, and DDF does not model
it). The test `a_setting_that_changes_the_write_is_declared`
(`crates/deep-diff-forge-patch/tests/conformance.rs`) reads this table and runs a real
`git apply` with each measured value: a value that writes another tree than the default needs a
`declared` row, a value a row says keeps the promise must keep it, and every test a row names
must exist. Measured with Git 2.56 on Linux, 2026-11-23.

| Setting | State | What DDF does not model |
| --- | --- | --- |
| `apply.whitespace` (`--whitespace`) | declared; measured by `a_setting_that_changes_the_write_is_declared` | With `fix` or `strip`, Git removes the trailing whitespace of the lines it adds, so it writes other bytes than the review shows. `nowarn` and `warn` (the default) write the reviewed lines; `error` and `error-all` refuse a patch with a whitespace error and write nothing. |
| `core.autocrlf` | declared; measured by `a_setting_that_changes_the_write_is_declared` | With `true`, Git writes the lines of a text file with CRLF where the review shows LF; `input` writes the reviewed bytes. Attributes in the target tree (`eol`, `ident`, `working-tree-encoding`) change the bytes written as well (`CONFORMANCE.md`, "Attributes in the target tree"). |
| `-p<n>` | declared; measured by `a_setting_that_changes_the_write_is_declared` | DDF strips one leading component from each name, as Git's default `-p1` does. With another `-p`, Git applies the hunks to other paths (`-p2` writes `x` for `a/d/x`) or refuses. |
| `--directory=<root>` | declared; measured by `a_setting_that_changes_the_write_is_declared` | Git writes every path under `<root>`; the review shows the paths without it. |
| `--3way` | declared; measured by `a_setting_that_changes_the_write_is_declared` | Where plain `git apply` refuses a hunk, Git merges with the blob the `index` line names and writes the result, with conflict markers when the merge conflicts, while it exits non-zero. DDF promises only the outcomes of a plain apply. |
| `core.fileMode` | declared; measured by `a_setting_that_changes_the_write_is_declared` | With `false`, Git does not trust the executable bit: an edit of an executable file that names no mode is written as `100644`, and the mode an `index` line names is the one written (`CONFORMANCE.md`, "A non-default configuration"). |
| A case-insensitive file system (`core.ignorecase`) | declared; not measured (it needs a file system that folds case) | DDF compares paths byte for byte. Where the file system folds case, two paths that differ only in case name one file, so what Git writes for one can land on the other. |
| The platform: macOS, whose `symlink(2)` takes an empty target | declared; not measured here (Linux), held on each system by `shapes_git_fails_to_write_are_refused` | A new symlink with an empty target: Git on Linux cannot write it (its `symlink(2)` refuses one) and fails after removing what the patch deletes; Git on macOS writes the link (the macOS CI run of 0.11.0). DDF refuses such a patch on every system (`GitCannotWrite`), and its message says what each system does. |

## Enforced controls

### First-party memory safety

`unsafe_code = "forbid"` is compiler-enforced for every first-party workspace
crate and the separate fuzz package. This does not assert that the complete
third-party dependency graph contains no `unsafe`; native and low-level
dependencies are controlled through pinning, review, audit, and minimal feature
selection.

### Untrusted input and output

- Stdin, source files, daemon lines, responses, learning records, and patch
  structure are bounded before unbounded allocation or retention.
- Patch parsing rejects more than one million physical lines and more than
  64 MiB of input (`DEFAULT_LINE_BUDGET`, `DEFAULT_BYTE_BUDGET` in
  `crates/deep-diff-forge-patch/src/lib.rs`), preventing tiny lines from
  amplifying into an unbounded object graph.
- After a `GIT binary patch` header, the parser admits only lines of git's
  binary-body grammar until the next `diff --git`: `literal N`, `delta N`, the
  empty line that ends a hunk, or a data line whose length letter matches its
  base85 payload. Any other line is refused as `UnsupportedFormat` (exit 4).
  Before 2026-10-28 every later line went into the binary body, so a text change
  placed after a binary section was hidden from the review while `git apply`
  still applied it (`is_binary_body_line` and the regression test
  `a_text_change_after_a_binary_body_is_never_hidden_in_it` in
  `crates/deep-diff-forge-patch/src/parser.rs`).
- Since 0.10.0 the body is also held to the hunk structure of Git's
  `parse_binary` (S3.6): a `literal`/`delta` hunk needs at least one data line
  and the empty line that ends it, a second (reverse) hunk is optional and held
  to the same rules, and every base85 group must decode to at most 0xffffffff
  (Git's `decode_85`). A body Git calls corrupt is refused with exit 4, where
  0.9.0 reviewed it as a binary change. Lines after the two hunks, which Git
  skips, are admitted as before. Deflate corruption is not detected: DDF does not
  inflate the data, so a body whose structure is sound but whose data does not
  inflate, or inflates to another size than its `literal N`/`delta N` says, is
  reviewed as a binary change while `git apply` refuses it (after other sections,
  Git stops there and applies only those: see the residual risk "A corrupt binary
  body"). That is a stated
  limit (the patch crate depends on the core crate alone and adds no inflate
  code); the review shows such a section as binary and never shows text from it.
- Human-facing terminal output passes through `core::display_safe`, which
  exposes ANSI/CSI/OSC controls, C0/C1 controls, carriage returns, DEL, bidi
  overrides/isolates, directional marks, zero-width characters, BOM and every
  other Unicode `Default_Ignorable_Code_Point` rather than executing, hiding or
  visually reordering them. Before 2026-11-01 the Mongolian free variation
  selectors (`U+180B`-`U+180D`, `U+180F`, which rustc accepts inside an
  identifier), the Khmer inherent vowels, the musical and shorthand format
  controls, the reserved default-ignorables and the interlinear annotation controls passed
  through raw and unflagged.
- Hand-built JSON/JSONL output uses the canonical `core::json_escape` path,
  including DEL and C1 escaping. Serde-built JSON (the `--outline` and `--hunks`
  views, `rpc`, MCP, the daemon socket, the review CLI, and the pretty-printed
  `findings verify`, `deploy doctor --json`, `eval --json` and `bench --json`
  documents) goes out through `core::json_line_safe`, which applies the same DEL,
  C1 and `U+2028`/`U+2029` escaping, and view pages are budgeted on that escaped
  text. Before 2026-11-01 `json_line_safe` escaped only the separators, so those
  views printed raw 8-bit CSI (`U+009B`) and OSC (`U+009D`) from patch paths,
  headings and lines, and the pretty-printed documents skipped it, so `findings
  verify` printed a finding's patch path with the raw CSI. A
  downstream program that decodes those JSON strings must apply its own
  terminal-safe rendering before displaying them.
- A gate flag's refusal does not depend on who reads stdout. Every `--require-*` refusal
  (`--require-files`, `--require-hunks`, `--require-findings`, `--require-all`) is decided
  before the output is written, and exits 7 with its reason when the reader of stdout has gone;
  a diagnostic that cannot be written (`2>/dev/full`) leaves the exit code as it was. Before
  0.10.0 `findings verify --require-findings` and `--require-all` exited 0 when the reader had
  gone ([DDF-2026-010](docs/advisories/DDF-2026-010.md)), and an unwritable stderr turned any
  exit into 101. From 0.11.0 every verdict refusal (`eval` and `agent doctor` as well) goes
  through one door and keeps its exit 7 and its reason when stdout's reader has gone or stdout
  cannot be written; 0.8.3 to 0.10.0 exited 0 for `eval` and `agent doctor --gate` when the
  reader had gone ([DDF-2026-011](docs/advisories/DDF-2026-011.md)).
- Annotation provenance is fail-closed: a claimed `source` is not trusted until
  evidence grounds it.

### Local daemon

The trust boundary is the OS account. Code: `crates/deep-diff-forge-daemon/src/`
(`serve.rs`, `security.rs`, `handler.rs`).

```mermaid
flowchart LR
    subgraph account[Same OS account: trusted]
        CLI[deep-diff-forge CLI / SDK client]
    end
    subgraph boundary[Filesystem checks]
        Dir["runtime dir: owned by euid, mode 0700, not a symlink"]
        Sock["socket: mode 0600"]
    end
    subgraph daemon[deep-diff-forge daemon start]
        Accept["accept loop: 8 data connection workers and 2 control slots; beyond them one overflow thread"]
        Read["read one line: 80 MiB cap, 30 s absolute deadline; data lines screened before full parsing"]
        Engine["one shared Engine: requests run in parallel, 128 MiB of request weight in flight (line or parsed form), FIFO among data requests"]
        Cap["response over 80 MiB becomes RESOURCE_EXHAUSTED (8)"]
    end
    CLI --> Dir --> Sock --> Accept --> Read --> Engine --> Cap
```

- The daemon is Unix-only and listens on a filesystem Unix-domain socket.
- Its managed runtime directory (`$XDG_RUNTIME_DIR/deep-diff-forge/`) is owned
  by the effective user with mode `0700`; its socket is mode `0600`
  (`SECURE_DIR_MODE`, `SECURE_SOCKET_MODE` in `security.rs`). There is no `/tmp`
  fallback when `$XDG_RUNTIME_DIR` is unset: the CLI exits 2.
- A socket path longer than the system's `sun_path` holds with its NUL (107 bytes on Linux, 103
  on macOS) is refused by `daemon path` and `daemon start` with exit 2 before anything is created
  (since 0.10.0; until 0.11.1 the limit was Linux's 107 on every system), and fails `deploy
  doctor`'s `socket` check.
- Explicit `--socket PATH` locations require an owner-private parent. A missing
  parent is created at `0700` and secured through a handle opened without following a link (the
  handle check establishes the opened directory's owner and mode), never chmodded by path; a umask that takes the owner's read permission away leaves a directory that cannot be opened, and the start is refused, exit 6 (since 0.11.2; 0.11.1 chmodded the new parent by path). If the new leaf cannot be opened for owner read, startup reports how to supply a private parent. Cleanup attempts to remove empty directories at the paths created during this start. Failure while creating an ancestor can instead report the operating-system error. An existing parent is validated and never
  chmodded, so a `0755` parent is refused. Symlinks, wrong-owner directories,
  permissive directories and inode swaps fail closed. Shutdown removes only the
  socket inode that server created (`cleanup_owned_socket`).
- Before binding, `remove_stale_socket` (`serve.rs`) handles whatever is at the
  socket path. A non-socket file is never deleted; the start fails. A socket
  that accepts a connection belongs to a live daemon; the start fails with
  `AddrInUse` (exit 6) and the running daemon keeps its socket. Only a socket
  whose connect is refused (`ConnectionRefused`, a leftover from a daemon that
  is gone) is removed. Before 2026-10-28 a second `daemon start` deleted a live
  daemon's socket and orphaned it. Measured 2026-10-28 with the 0.3.0 debug
  build: second start exit 6; restart over a socket left by `kill -9` succeeds;
  regular file at the path refused, exit 6.
- JSON-RPC envelopes are shape-checked, including protocol version, method,
  identifier, and parameter types.
- Request and response lines are capped at 80 MiB (`MAX_REQUEST_BYTES`,
  `MAX_RESPONSE_BYTES`), the newline counted (the answer bound counts it since 0.10.0). An oversized request gets one `INVALID_REQUEST` error
  and the connection closes. A response over the cap is replaced by a
  `RESOURCE_EXHAUSTED` (8) error naming its size (`bounded_response`); before
  2026-10-28 the server sent it and the client failed. Since 2026-11-01 an error
  answer is held to the same cap, measured after `json_line_safe`, and an error
  message is cut at 4 KiB (`MAX_ERROR_MESSAGE_BYTES`) where it is built, so request
  text an error repeats cannot push it past the cap; the MCP server's tool and
  protocol errors are cut the same way, and so is the `requested` value of its
  unsupported-version error (up to 1,024 rendered bytes of the string, plus an omission notice
  when it is cut; hidden characters as escapes; a value that is not a string named by its JSON
  type; 0.11.1 repeated it whole). `deep-diff-forge rpc`
  uses the same `process_line` and caps over stdio.
- Each line read has a 30-second absolute deadline (`READ_TIMEOUT`), applied as
  the remaining time before every read, so slow byte-drip traffic cannot renew
  it. On the client's side (the CLI's `daemon` commands and the Rust SDK, both through
  `request` in `serve.rs`): Writes have a 30-second timeout (`WRITE_TIMEOUT`). That is the
  client socket's write timeout, not the server's bound. The server attempts to write the whole
  serialized line and its newline within 30 s from the start of its write
  (`RESPONSE_WRITE_LIMIT`, written without blocking); a failed or timed-out write ends the
  connection.
- At most eight data connections are served at once (`MAX_CONNECTIONS`). Beyond them, two
  control slots (`CONTROL_CONNECTIONS`) take one request each, of at most 4 KiB read within
  5 s, and answer only `daemon.health`, `daemon.status`, `daemon.metrics` and
  `daemon.shutdown` (anything else is refused `RESOURCE_EXHAUSTED`). A connection beyond those
  goes to one overflow thread, which reads every such connection without blocking (`FULL_READ_TIMEOUT` is its 250 ms) and answers a `daemon.shutdown` it has read (since 0.11.2; before, the
  accept loop read each in turn, so a stop behind 12 silent connections took 3.07 s and arrivals
  could hold it off without end; before 0.10.0 the stop was closed unanswered until a control
  slot's client timed out after 5 s). Beyond the reserved slots, only shutdown is eligible for a reply. The worker sets a 250 ms read deadline when it takes a connection from the handoff queue. Either full stage may discard its own oldest connection without a reply. In the 12- and 64-silent-connection tests, the stop received a reply within one second. At most 16 connections wait in each stage. If an overflow stage fills, it can discard its own oldest connection, including a partly sent stop. The client must retry that stop. Anything else beyond the slots is closed with no response; the CLI reports
  that as no answer (exit 6), not as no daemon. A client of the daemon's own account can hold
  every data slot for as long as it keeps sending requests; the control slots still answer
  daemon.health, daemon.status, daemon.metrics and daemon.shutdown, and beyond them a stop is eligible for a reply. The account is the boundary (L8a). The slot counts are constants of the build
  (`MAX_CONNECTIONS`, `CONTROL_CONNECTIONS`); no flag or variable sets them (measured: eight
  connections asking `daemon.health` every 10 s kept a ninth connection's `diff.compute` refused
  at its connection limit for 40 s; held by
  `stated_limit_l8a_a_client_that_keeps_sending_holds_every_data_slot`). SIGTERM and SIGINT stop the daemon as `daemon stop` does. Workers share one
  engine and their requests run in parallel. Only the session table is locked, and
  only for bookkeeping; parsing, ranking and Git run outside it. Data requests are screened before full parsing. Reserved and overflow connections first classify a frame of at most 4,096 bytes, including its newline. A data request line is parsed only when a linear scan (`json_bound.rs`) estimates what its parse allocates (the value storage and
  the parser's escape buffer, for a parse that succeeds) at most 8 times its length plus 16 MiB
  and at most 256 MiB; a denser line is refused unparsed with `INVALID_REQUEST` (-32600), with
  the request's top-level `id` when a linear read finds it, and its connection stays open (since
  0.11.2; before, every line was parsed whole and its `params` copied, outside every bound: a
  79 MiB line of `[0,0,…]` reached 2.67 GB, and a 20 MiB line of numbers 659 MiB with the
  in-flight count at 20 MiB). Computed from those limits, not measured: before admission a
  request holds its line and at most 256 MiB of parsed form (336 MiB with an 80 MiB line). A patch in JSON (its newlines escaped) counts three times its length in the estimate, so beside a patch of P bytes the other members of a request get at most 256 MiB − 3 × P of parsed form (16 MiB when the patch fills the 80 MiB line). All members and the estimated escape scratch share the whole-line parse budget. The measured 83,533,757-byte findings request had an estimated cost of 270,251,246 bytes and exceeded the 268,435,456-byte limit.
  The request weights in flight are capped at 128 MiB (`MAX_IN_FLIGHT_BYTES`, `admission.rs`),
  first come, first served among data requests: a request weighs the larger of its line and its
  parsed form, a `review.change` at least the 64 MiB patch budget, and a request heavier than the
  cap runs alone; requests waiting for admission hold their line and parsed form. A request that
  waits 30 s for its turn is answered `RESOURCE_EXHAUSTED` and gives up its place. The four
  control requests skip the data admission queue (a line of at most 4 KiB, measured without its
  newline); they still need a connection: a data slot, one of the two control slots (whose
  reader takes a frame of at most 4,096 bytes with its newline and classifies it by a parse
  before the scan), or beyond them the overflow thread, which answers only a stop (since 0.11.2;
  before, they waited behind the data requests: `daemon.health` 2.8 s behind two 67 MB `diff.compute` requests on 0.11.1, a single run).
- Request lines being read and answered are capped across connections at 160 MiB
  (`MAX_READ_BYTES`, `admission.rs`, since 2026-11-03). Before, eight connections
  could each hold an 80 MiB line, and parse it, outside the in-flight budget. With the parse
  limit, the lines being read (160 MiB) and their parsed forms hold at most about 1.55 GiB across
  connections before admission (computed; 1.30 GiB measured with eight 19 MiB lines). A
  line over the shared budget is answered `RESOURCE_EXHAUSTED` and its connection
  closed. Disconnecting does not cancel dispatch (a stated limit, L8a, held by
  `stated_limit_l8a_a_disconnect_does_not_cancel_work`). On a data connection the daemon sets a
  30-second execution deadline before processing the request. Dispatch checks it between stages,
  so a stage already running can finish later. The admission permit is released when dispatch
  returns. The connection worker still has to finish handling the response. Control-slot
  requests have no execution deadline. (Measured: a 16 MB `diff.compute` whose client closed
  right after sending took 1.5 to 2.1 s of the daemon's CPU after the close, in two runs.)
- Sessions are LRU-bounded to 64 (`MAX_SESSIONS`) and their aggregate retained
  payload is capped at 128 MiB (`MAX_RETAINED_SESSION_BYTES`, `handler.rs`). The retained size
  is the parsed patch payload a session holds, as `retained.rs` estimates it, every field of the
  model counted (since 0.11.2; before, a binary body and a hunk's heading were left out, and 64
  sessions of a 66.9 MB binary patch held 6.3 GB). Not counted: a session's id and table entry
  (at most 64), the allocator's overhead, and a reader still holding a session the table has
  evicted; an empty patch's session reports 0. For 64 successive opens of this 66,932,430-byte fixture, VmRSS after the last reply was 190,192 KiB on `be05fa5f` and 226,860 KiB on `8838f448`. The maximum post-reply sample across the runs was 473,004 KiB. Process VmHWM reached 668,008 and 574,044 KiB, respectively. These measurements do not bound other runs. Sessions belong to the daemon's account, not to a connection: any client of the account
  can read or close a session by its id (s1, s2, …), and one client's 64 opens or 128 MiB of
  sessions evict the least recently used sessions of every client (L8a; held by
  `stated_limit_l8a_sessions_are_the_accounts_not_a_connections`). These bounds are constants of
  the build (`MAX_SESSIONS`, `MAX_RETAINED_SESSION_BYTES`); no flag or variable sets them.
- A dispatch panic is caught per request. A panic while the session table was
  held empties the table and clears its poison on the next use; any other panic
  leaves every session in place. Later requests are served as before. With `--log-format json`
  a panic is logged as one JSON line (event `panic`), since 0.11.2; before, Rust's text panic
  message went to the JSON log.

### Review council gate sandbox

Council quality gates run candidate code only inside a rootless Podman
container (`crates/deep-diff-forge-review/src/sandbox.rs`; design and threat
model: [`docs/REVIEW_COUNCIL.md`](docs/REVIEW_COUNCIL.md#gate-sandbox)), and on
Linux only: on macOS, where Podman runs in a virtual machine, the controller
cannot measure the machine its containers run on, and every gate is refused
before a container is started (KI-342). 0.11.1 allowed gate execution on
macOS without verifying rootlessness or the container host’s mounts. The
earlier macOS tests used a stand-in runtime. Gate execution on a real Podman
machine was not established. Rootless
is judged before every gate command, before any job slot: a controller whose
effective uid is 0, a Podman that reports `rootless=false`, Podman id mappings
that are missing, unparseable or do not put container id 0 on the controller's
uid and gid, or a probe container whose own `uid_map` and `gid_map` do not lead
its ids through Podman's mappings to the controller's is refused ("gate sandbox
refused"), and each gate-container job's `environment.json` records the judged
values under `rootless`. The
container is started with `--rm --pull=never --read-only --cap-drop=all
--security-opt=no-new-privileges --userns=keep-id --log-driver=none
--http-proxy=false --env-host=false --unsetenv-all --init --pids-limit=8192
--memory=32g --memory-swap=32g --hostname=ddf-council-gate`, all host CPUs but
one, `--network=none` unless the job is dependency vendoring, and a conmon
`--timeout` of the job's deadline plus 60 seconds. Its environment is exactly
the `environment` list of `environment.json`: Podman adds none of the host's
(its default would pass the host's proxy variables, credentials included), and
the controller passes every variable, the image's declared ones included, with
`--env`. The candidate source, the
vendored dependencies and the Cargo home are mounted read-only; only the job's
scratch directory is writable. The rootless probe and every gate are started
from one argument builder. Except for the explicitly named Podman
`/etc/resolv.conf` mount of the networked dependency-vendoring container, the
no-network probe judges the Podman and configuration mounts shared with the
gates; it does not inspect each gate's live mount table. Before any job slot
the probe's `/proc/self/mountinfo` is judged by two rules: every mount is one
Podman itself makes (by point, filesystem type and source root; the set is
measured on Podman 6.2.1 on Fedora and Podman 5.7.0 on CI's Ubuntu, and on any
other release a mount outside it refuses every gate), and no mount on a device
of the controller's own mount table except at the nineteen points where Podman
itself binds from the host. An entry at a point Podman does not mount, or a
host instance of `/dev/shm`, `/tmp` or `/sys` where Podman mounts its own, is
refused (measured: such an entry reached the gate container, and code there
read a host file); an entry at one of Podman's own file points whose source
path ends as Podman's own does is not (KI-307, open). The init program (`--init`)
is the trusted runtime's configuration: recorded, not verified. The
configuration can change in the seconds between the probe and the gate. Four
more ways of this class were measured on Podman 6.2.1 after this release's
review and are not refused (KI-307 and KI-380 to KI-382, open): a `volumes`
entry whose source is another container's own Podman file passes like the
entry above; an operator's `containers.conf` `netns = "host"` applies to the
networked dependency-vendoring container, which is started without a
`--network` flag, so it runs in the controller's own network namespace and
holds the host's `/sys` tree, while the no-network probe passes; host files
that a default-mounts file names for `/run/secrets` (measured with
`--default-mounts-file` given through `DDF_COUNCIL_PODMAN`; a `mounts.conf` by
reading) are copied into the container's own `/run/secrets`, with no mount of
their own, and a gate read them; a `base_hosts_file` copies a host file's
lines into a gate's `/etc/hosts`.
In that Podman 6.2.1 measurement, the networked vendoring container's
`/etc/resolv.conf` was generated from the host resolver configuration, and
every container's `/etc/hosts` named the host LAN address as
`host.containers.internal`.
Until a later release closes these limits, run council gates only with a
trusted Podman configuration that supplies none of those `volumes`, `netns =
"host"`, default-mounts or `base_hosts_file` settings; include user and system
`mounts.conf` and runtime words in `DDF_COUNCIL_PODMAN` in that check.
0.11.2 also refuses a rootless Podman setup that uses the `vfs` storage driver
or a RunRoot not backed by tmpfs; use the overlay driver and a tmpfs RunRoot
for council gates.
The controller removes the container by name and proves it gone before reading
anything it wrote.

The container runs as the controller's own `uid:gid`, taken from
`geteuid()`/`getegid()` (`operator()` in `sandbox.rs`). Before 2026-10-28 it was
read from `/proc/self` and fell back to `0:0`, so on a host without `/proc`
every gate ran as root inside the container. Gates refuse to run unless
`DDF_COUNCIL_GATE_IMAGE` names a local image, and the runtime is found only as
an absolute path or in an absolute `PATH` entry. Every gate of one run uses one
image ID. Reviewers (`codex`, `claude`) are not sandboxed: they run on the host
with an allow-listed environment (details in
[`docs/REVIEW_COUNCIL.md`](docs/REVIEW_COUNCIL.md#gate-sandbox)).

**Council child programs.** In 0.11.2, every council operation that may start Git, a reviewer, a provider probe, Podman or tuicr refuses on systems other than Linux before starting any program; council help and `example` remain available. On Linux the seven council commands that may start programs use the same startup check as other child-producing commands. There is no second council restart. A refusal at council startup leaves standard output empty and exits 4. On Linux, a descriptor-closing restart executes the same file that backs DDF's live code through a held, identity-checked descriptor; it does not re-execute a loader, use `argv[0]` as an executable path or search a program name. The restart proof compares at most 64 MiB of non-writable ELF load bytes and checks a five-second elapsed-time bound after each comparison chunk; excess or an incomplete comparison refuses the restart. With an explicit dynamic loader (including invocations with `--library-path`, `--preload` or `--argv0`), an emulator or an instrumentation wrapper, `/proc/thread-self/exe` may identify a different file from the one backing DDF's live code. If `/proc/thread-self/exe` is not the same file-backed object as the mapping that contains DDF's live code, or that identity cannot be proved, a required restart fails closed before a replacement process starts. Direct review-library calls check descriptors before each child-program operation. Another thread can change the descriptor table between the check and the launch, so a multithreaded embedder must serialize descriptor changes with child creation or invoke the council CLI, which checks before dispatch and checks again if it restarts. Do not pass secret- or authority-bearing descriptors to a council controller or direct library call.

**Patch and agent child descriptors.** On Linux, before dispatching a command that may start a child, DDF lists `/proc/thread-self/fd` and checks the `flags` field of each listed descriptor above 2 in `/proc/thread-self/fdinfo`. This interface requires Linux 3.17 or later; an older, hidden, non-procfs or incompatible procfs fails closed for child-producing commands. A descriptor with close-on-exec clear is inheritable. If the first check finds any, DDF binds the replacement to the file that backs its live DDF code and restarts once through a held, identity-checked descriptor with a close action for each inherited descriptor. Failure to prove or launch that executable refuses the command; DDF does not re-execute `/proc/self/exe` or search a program name. The restarted process checks its parent marker and must complete the descriptor check again with no inheritable descriptor above 2. An incomplete, malformed or over-budget startup reading refuses the command. Engine commands exit 3, council commands exit 4 and agent hooks return a did-not-run or UNJUDGED document with exit 0. Commands classified as child-free skip this check. RPC and MCP retain standard input and output. The daemon creates its listener and lock after the check. Direct library calls do not restart the host process. At a checked child launch, a detected inheritable descriptor above 2 or an uncertain reading prevents that launch. At a direct library child boundary, DDF takes one bounded descriptor snapshot while an embedding process may have other threads. A descriptor number listed by that snapshot and then lost with `ENOENT` while its metadata is opened or read is treated as closed; every other incomplete or malformed record refuses. Another thread can close, reuse or create a descriptor after it was observed and before the program starts, so embedders that require an atomic boundary must serialize descriptor mutation with child creation. On Linux, a restart required by the startup descriptor door uses the executable-binding and fail-closed identity proof stated under “Council child programs,” including its 64 MiB/five-second comparison ceiling and its explicit-loader, emulator and instrumentation-wrapper limit. Patch and agent child paths do not define or perform a second restart.

The import lock (`decisions.lock`) is new in 0.10.0: an import by 0.9.0 or earlier takes
none and can append beside a running 0.10.0 import of the same run, guarded only by the
journal's length check. Do not run imports of one run with different versions at once. A host
path to mount that is not UTF-8 or holds `:` or `,` is refused before the sandbox starts.

### Local learning store

- Store directories and files must be owned by the effective user and remain
  owner-private (`0700` directories and `0600` files).
- Directory/file symlinks and inode replacement are rejected. New receipt files
  use exclusive creation.
  These checks read each path's last component: a swapped parent directory is not
  caught (a process of the same user that can replace a parent directory can replace
  the store itself).
- The store is capped at 64 MiB, individual JSONL records at 1 MiB, and retained
  records at 100,000. Since 0.11.2, `learn record` holds an exclusive `flock` of the
  store, checks that the store's path still names the file it locked, counts the
  store's lines as its readers count them (each line's length, the size, UTF-8 and the
  number of records; only the report's loader parses the receipts) and only then
  appends. A receipt that would pass the record budget, the size budget, or take an
  unterminated last line past the per-record budget is refused (exit 3) and nothing is
  written, one call at a time or several together on a filesystem that enforces their
  locks (0.11.1 wrote past the record budget, two writers at once could pass the size
  budget, and a last line of exactly 1 MiB with no newline was made unreadable;
  `an_append_at_the_record_budget_is_refused_and_writes_nothing`,
  `writers_at_once_at_the_record_budget_never_pass_it`,
  `writers_at_once_near_the_size_budget_never_pass_it`,
  `an_unterminated_last_line_at_the_per_record_budget_takes_no_append`). Budget
  refusals leave the file unchanged. After a write error the writer tries to restore the
  original length while holding the lock. If restoration succeeds, nothing was recorded.
  If it fails, the CLI reports both errors and part of the append may remain. If a
  writer stops before it restores the file, check the store before
  retrying. A partial JSON receipt can make it unreadable. A complete receipt missing
  only its newline already counts, and retrying can duplicate it. A store
  replaced while a writer waits for the lock takes no record (the writer refuses;
  `learn_record_refuses_a_store_replaced_while_it_waits`). The lock is advisory: a
  program that writes the file without it, a writer of 0.11.1 or earlier, and a
  replacement between the writer's check and its append are not held by it; on a
  filesystem that refuses file locks `learn record` refuses. A store already over a
  budget is refused by every reader and by `learn record`, whose sentence names the
  file, the budget and what to do; nothing trims or rotates it
  (`every_budget_refusal_names_the_file_the_cause_and_the_remedy`). A store that was
  already unreadable for its content (a line that is not a receipt) takes an append and
  stays as unreadable as it was.
- Since 0.11.2, `learn` shows the words of an error that quotes a refused receipt or a
  stored line through `display_safe_bounded_ends`: up to 1,024 rendered bytes of the
  quoted error text (about its first and its last 512), with the count of bytes left out
  between them when it is cut, never parting an escape. The human `store:` line of
  `learn status` passes through `display_safe`, without that cap (0.11.1 printed them
  raw and whole;
  `a_refused_receipt_reaches_the_terminal_safe_and_cut_between_whole_escapes`,
  `a_stored_line_reaches_the_terminal_safe_and_cut`).
- File identifiers must be redacted lowercase hexadecimal values; language and
  parser-version fields accept bounded token characters rather than paths.
- The stable FNV identifier is pseudonymous and dictionary-guessable, not a
  confidentiality primitive. Confidentiality comes from local access controls.
  Learning data is not uploaded by the project.

### Agent hooks

The hooks guard against an agent's honest mistakes and shortcuts: a credential it commits, a
check it silences, a policy it loosens. They are **not** a boundary against an agent that sets
out to evade them: it has a shell, so it can edit the settings, the session's state, or work
in a copy. That boundary is the judge on the pull request (forge-warden on the server). The
rule for every case below: an ordinary workflow must never end in a silent stop with unjudged
work; a deliberate evasion is made visible where that is cheap, and is otherwise a stated
limit.

`agent hook` runs inside an agent's session, on the agent's own change. **A stop prints nothing
only when every unit it judges has a pass and nothing it names is true. What a stop neither
judges nor names is listed under "What the hooks do not judge, and what they name" and under
"Not a boundary".** What it holds to:

- **The change is attacker-controlled, and so is everything read from it.** A hook message
  never repeats the text of a changed line. A path is shown quoted, and no path can close its
  quotes: `\` is shown `\\`, `"` is shown `\"`, `…` is shown `\u{2026}`, a tab is shown `\x09`,
  and every other control, bidi and invisible character is shown as an escape (`\x0d`,
  `\u{202e}`), so a carriage return and the text `\x0d` are shown apart. Two names shown whole
  are never shown alike, where both are valid UTF-8 (a name that is not is shown with `�` for
  what is not, so two such names can be shown alike:
  `stated_limit_ki303_names_that_are_not_utf8_can_be_shown_alike`); a long name is cut and two
  long names can share their cut form. A path whose escaped form is longer than 120 characters
  is cut (60, the cut mark, 60: up to 123 characters with its quotes), at a bare `…` and never
  inside an escape (`a_shown_path_is_read_back_by_its_escapes_and_no_cut_parts_an_escape`,
  `a_name_holding_a_backslash_and_a_quote_stays_inside_its_quotes`). The session-start message
  and the advice after a tool call say that paths are data; a notice that no advice was given
  does not, and a stop's message says it only where it shows rule text. Rule text comes from the policy a change was judged under (at the session's base,
  or the project's accepted policy), with its control characters other than the horizontal tab,
  and its bidi and invisible characters, escaped.
- **The session cannot move what is judged.** The project and the commit its changes are
  measured from are fixed when a hook first records the session baseline and kept in its state: the directory
  the client names (`CLAUDE_PROJECT_DIR`), else the one recorded, else the hook input's
  `cwd`; and the commit `HEAD` named there. Before, both were read at every stop from things
  the session itself moves. A `cd` into a nested repository, another repository or a
  directory that was gone let the stop pass with no output, and so did committing the work;
  a committed policy change was the policy for the rest of the session. A stop now judges
  the project wherever the session's directory is, by the policy of the recorded commit and,
  from 0.11.1, by the project's accepted policy too where its file differs, the stricter
  answer standing: where the project's ledger first recorded a commit that has the policy file, a
  policy edit that is merely committed does not judge anything, in the session that makes it or
  after it. A
  linked working tree the session's directory is in is judged as well.
- **The unit that is judged is a commit, by its own change.** The hook that first records the session baseline
  records, with the base, the id of every commit that something names then: every ref, the
  `HEAD` of every working tree, and the reflogs of those `HEAD`s and of the stash. A commit
  is the session's when a branch, a tag, the stash, a `HEAD` or one of those reflogs leads
  to it now and none of the recorded commits does. A stop has judged the uncommitted change
  of the working tree (against that tree's `HEAD`) and each commit of the session that no
  earlier stop judged, as the patch from its first parent to itself, the oldest first, as
  many as its time allows; the rest are counted as UNJUDGED and judged at later stops.
  Before, a stop judged for each ref the net patch from the base to its tip, over bounded
  lists of refs. A credential that was committed and then reverted left an empty net patch
  and a silent stop while the branch kept the commit; the untracked files of `git stash -u`
  and the older entries of the stash were in no net patch; four patches of sixteen tips in
  name order could leave out the session's own; a list of 4,096 refs dropped the stash of a
  repository with more. None of these has a bound or an order by name now: the recorded
  ids are a file of their own with no such limit, and no name of a ref is read or shown, so
  a name that is not UTF-8 or that somebody else chose cannot matter. A commit that only a
  remote-tracking ref names was fetched and is not the session's. A commit that is gone
  from every ref and every reflog read is not found; that is a stated limit.
- **What is staged is judged.** A stop judged the working tree and the commits; the index
  was in neither. A credential that was staged and then repaired or deleted in the working
  tree without `git add` was in no patch, the stop was silent, and the next plain
  `git commit` recorded it. The change the index holds against the tree's `HEAD` is a unit
  now ("Staged changes in" the path), judged when it is another change than the working
  tree's. Its entries are read with `git ls-files --stage` and written into an index of the
  scratch repository; no command of DDF's writes the repository's own index (Git's refresh of
  its timestamp cache: "Nothing in the repository is written by the hooks' Git work", below).
- **Which commits of others are judged.** A commit that was in the repository when the
  session began, named by any ref (remote-tracking ones included) or reflog, is not the
  session's, also when the session pulls it, merges it by fast-forward, rebases onto it or
  resets to it. One fetched during the session and brought onto a local branch is. The
  documents said that a pull or a merge always makes commits the session's; every message
  that names the range says the rule now, the advice after a tool call included.
- **A stop's message never loses what blocks.** It holds, in this order: every unit that
  blocks now, with its rules while there is room, then with the names of its rules (twenty
  more), then counted; every unit that got no verdict, named, and the
  count of commits that wait; new holds; what stands from before, as a count with three
  names once there are more than three. Twelve units used to be listed, the oldest first:
  with twelve failures standing, a commit that failed blocked the stop without being named,
  and one that got no verdict was not said. The last two parts give way first when the
  message is full, and it says how many it left out.
- **No verdict is never "done".** A commit that got no verdict was written down as not
  judgeable, said once, and then neither asked about nor named again: one transient failure
  of the judge on a commit with a credential made every later stop silent. Now only a
  verdict is an answer. A commit without one is named at every stop and asked about again,
  at every stop for its first five attempts that count, then one such commit at each stop
  in turn. It is never given up while the session lives: the cap of five used to end the
  asking, so a judge that failed on one patch five times while it answered for others left
  a commit with a credential UNJUDGED for good, and its failing verdict was never
  obtained. And its turn is kept for it: every stop first asks about the commit that has
  waited longest among those past five attempts, then about the one asked about least
  recently among those with fewer, and only then about anything else. Every commit
  without a verdict is so submitted at least once in as many stops as there are such
  commits, whatever the judge answers for the others. The commit whose turn it was used
  to be asked last: three commits in front of it that the judge gave no verdict for, with
  no verdict on its probe either, ended the asking of every stop before it was reached,
  for the rest of the session. Only
  what the hook proves from the commit itself is final at once (a patch over the builder's
  size), and is named at every stop too. A shallow clone's edge is not such a thing: the
  clone can get the parent, so it is looked at again at every stop, and the commit is
  judged once the history is there (it was written down as final and stayed unjudged after
  `git fetch --unshallow`). What the judge holds and what stands are a line of every stop
  as well, each with the names of its rules: a hold first seen at a stop that blocked for
  something else was never shown again, and a rule the judge held for beside a rule that
  failed was shown at no stop. A verdict that fails keeps the rules it holds for, and a
  commit's answer keeps the names of its rules for the rest of the session.
- **A message is bounded and what blocks keeps its rule.** At most 9,000 characters. The
  lines of every stop (the commits with no verdict, what is held, what stands) are never
  cut: each is a count and at most three names of a bounded length, their room is taken
  first, and what is above them, with its own count of the commits that block, is made
  inside what is left. Every unit of a stop is so named or counted. A text that is still
  over the bound where it is finished is cut and ends with a line that says it was. (The
  parts once added up to 9,005 characters; then the lines of every stop had 1,700 and
  could need 1,787, and the cut that made room took the count of 43 commits that
  blocked.) What
  blocks is shown the staged change first, then the uncommitted one, then the commits the
  newest first; a unit that does not fit whole is shown with each rule's name and first
  path, then with its rules' names alone, then counted. Before, a unit whose rules were
  longer than the room was shown with no rule, and 150 failing commits put the session's
  own past where the client cuts the message.
- **A failure is its lines, and what is left of one does not block again.** What is
  remembered of an uncommitted or staged change is each rule, signal and path that failed,
  with its number of items. A stop blocks for a line that has not blocked and for a
  number that has grown, and says which lines are new and which stand; the lines that
  have blocked stand when others beside them are repaired. The identity used to be one
  digest over all the lines of a unit, so the part of a failure that was left untouched,
  and had been told to a person, blocked again whenever another part was repaired.
- **A staged failure is its own where the working tree does not have it.** What is staged
  blocks for itself after the working tree was repaired, in the lines the working tree's
  failure does not have; a staged line that the working tree's failure has too is that
  failure. As a second identity it made a failure that stood block again after
  `git add -A` and one more edit of any file, every other turn. A staged line that has
  blocked stands for as long as the index holds it: it was forgotten while the working
  tree's failure had the line again, and blocked a second time when the tree was repaired
  again, with the index untouched.
- **A commit with no verdict never stops the judging of others.** When the chain gives
  verdicts and one patch is refused (a name that is not UTF-8, a size, a shallow clone's
  edge), that commit is said once by its id, remembered as not judgeable, and the next is
  asked about. Only a chain that gives no verdict ends the asking, for that stop, with
  nothing remembered. Before, such a commit was asked about first at every stop, and three
  of them ended the judging of every later commit for the session.
- **A hook that cannot keep its state does not block for good.** A failing commit cannot
  be repaired, and with a state that cannot be written it was judged, and blocked, at every
  stop. When, and only when, the state could not be kept, the client's `stop_hook_active`
  is honoured: the stop that follows a block is allowed, says FAIL STANDS and says why.
  The next turn blocks again, which is said each time.
- **A failing commit blocks once and stands; a failing uncommitted change blocks again when
  it comes back.** A failing commit always blocks at the stop that first judges it: the
  exception for one "committed as it is" after its failure had blocked is gone, because its
  match (rule, signal, path, count) let another credential in the same file stand without
  ever blocking. A commit is known by its id, so a branch switch or a new ref does not
  make its failure block again, and a later commit cannot make it pass. The failure of an
  uncommitted change is known by its rules, signals, paths and numbers of items, and is
  remembered with the working tree it is in. It is forgotten only by a stop that looked at
  that tree and found the change without it. Once it was remembered for the whole session,
  so a failure that was repaired and then brought back never blocked; then it was
  forgotten whenever its unit was absent from a stop, also when nothing had looked, so a
  failure in a linked working tree blocked again each time the session's directory left
  the tree and came back. A stop that does not look at a tree names it and says, at every
  such stop, that a failure stands there.
- **A working tree is what it is, not where it is.** A failure is remembered with the
  working tree it is in, and a linked tree is known by its administrative directory under
  the repository: its inode and its birth time, which no program can set. The file
  `commondir` in it (its inode and modification time) stood there too, so a `touch` of
  that file made an unchanged tree a new one whose failure blocked again; it is used now
  only where the file system keeps no birth time, and there that limit remains. Nothing is
  written to mark a tree, and nothing of a tree's identity is taken from a path, as a
  message shows it or as Git records it: which trees a repository has is read from the
  directories under `worktrees`, a listed tree is left out as judged by which tree it is
  and not by its path (two listed entries with one path are two trees), and a path from
  Git's files is read as bytes and from
  the directory Git reads it from (a tree recorded by relative paths had another identity
  from outside than from inside, and what had blocked in it was forgotten by every stop
  made from the project).
  That stays over `git worktree move`, over `mv` with `git worktree repair`, over
  `git gc` and over a change of every time that can be set, and is
  new for a tree made at the path of a removed one. A tree was known by its path: moved,
  an unchanged failing tree blocked a second time; removed and made again at the same
  path, a new tree inherited "has already blocked" and its failure never blocked; and two
  trees whose long paths were cut to the same words shared one identity. What is
  remembered of a tree that has no administrative directory any more is forgotten. Where
  there is no birth time, modification times are whole seconds and inode numbers are
  reused, a tree removed and made again within one second can be taken for the old one.
- **What "the same failure" is, and what it is not.** For a change that is not committed
  it is the judge's lines: a rule, a signal, a path and a number of items. That is all a
  verdict gives that stays the same from one stop to the next (its evidence is a hunk's
  address and a line number, which change when the file is edited above). So a finding
  that is removed and replaced by another under the same rule in the same file between
  two stops is not told apart: the stop says that the failure stands, and says in a line
  of that message what "stands" means, whatever heads the message. The limit reaches one turn: a line that was gone at any stop that
  looked is forgotten. The post-tool advice, which is keyed by the text of a line, does
  show the new finding.
- **The memory of failures is bounded, and nothing leaves it in silence.** A session keeps
  2,048 failing lines of uncommitted and staged changes. The list was cut from its front
  with no word, so nine working trees with large failures made the first one's unchanged
  failure block again. Now a change whose lines do not fit is kept as one digest of all
  of them (the largest changes that the stop is not looking at first): it stands
  unchanged and blocks as a whole on any change, and the block says that it is not all
  new. Only with more than 2,048 failing changes is any memory given up, and the stop at
  which that happens says for how many. What a failure is remembered by is not what two
  verdicts of one stop are compared by: which of the staged lines the working tree's
  failure has too, and which lines of a failure that has grown are new, is asked line by
  line whatever their number. It was asked of the digest, which covers no single line: past
  256 lines every partial `git add` of an unchanged failure blocked again. The lines kept
  for a staged change (they have blocked as its own, and the tree's failure has them too
  now) are shortened into a digest of everything that has blocked for it, and kept while
  that can be checked against what the index holds; they were let go with no word. Where
  such a digest cannot be kept, the stop says so. A digest that is exactly what the index
  holds says that every staged line has blocked: then nothing staged is new, whatever
  part of it the working tree's failure has too (it was asked only whether the staged
  change's own failure is exactly it, and a large staged failure blocked again when the
  tree was repaired in part with the index untouched). The rule: with the index untouched
  and the state writable, what is staged does not block twice unless a stop said that its
  memory of it could not be kept; and each such sentence says what happened at that stop.
- **"Could not be read" is not "nothing there".** Whatever a stop reads of a working tree
  (its uncommitted change, its index, whether another tree has changes, whether the clone
  is shallow, which trees there are) has three answers: read and nothing there, read and
  this, not read and why. Only the first forgets anything. A tree that could not be read
  came with "no staged change", so one stop at which Git failed, or a file could not be
  opened, forgot what had blocked of the staged change, and it blocked a second time.
  A preliminary look is not the reader that makes the judge's patch. DDF runs `git status` with
  repository-defined filters off and dirty submodules ignored, then walks submodules after a
  clean status. The preliminary check can miss work in assume-unchanged files or work hidden by
  filters, line-ending conversion or Git's index/stat-cache behavior; it can also expose work
  that plain `git status` hides. Before the remembered-tree repair, a clean preliminary result
  could make a stop elsewhere forget a failure and print nothing, so the unchanged failure
  blocked again on return. Now, when a failure is remembered and the preliminary check reports
  no change, only the reader that makes the judge's patch may establish that nothing remains;
  an incomplete read leaves the failure standing. Two limits follow. With no remembered
  failure, DDF relies on the preliminary status/submodule check and can leave hidden work
  unnamed; a tree with only a working-tree edit in an assume-unchanged file and no staged or
  submodule change is one such case. A clean `git status` alone is not the whole decision,
  because the clean-status path walks submodules. Where a failure is remembered and the
  preliminary check reports no change, the extra patch-reader look uses the time left in that
  tree's share, subject to the work-budget exceptions stated below. If an attempted
  patch-reader look cannot complete, the tree is named “could not be looked at” and the failure
  remains standing. A tree whose turn is skipped, or whose preliminary identity, status or
  submodule check ends with a timeout, is counted as not reached without forgetting its
  remembered failure. Repeated reader looks at later
  stops from elsewhere can add work even after a repair; the recorded warm-cache example read
  10,000 files, 314 MB in 0.9 seconds.
- **The tree a stop is in is the one Git says.** A directory under the Git common
  directory was taken for one of Git's own files, and Git was not asked: in a bare
  repository with its working trees inside it, a stop made from a linked tree did not
  judge that tree's uncommitted work at all. Git is asked first; and a directory Git
  cannot place is never taken for one of Git's own files. That was concluded from any
  failure of Git for the tree the session is in, so a tree pruned while its directory was
  away, with credentials in it, was a silent stop; then from no `.git` entry above the
  directory, and then from where it lies, under one of seventeen names Git uses in its
  directory (`hooks`, `logs`, `svn` …), and each time a tree whose `.git` file and
  administrative directory had both been removed, its files left in place, was a silent
  stop that forgot the failure that had blocked in it: `git worktree add` makes a tree
  under any name in the Git directory. Such a stop is UNJUDGED with the failing Git command first,
  wherever its directory lies, also from inside a Git directory (`.git/hooks`, a bare
  repository's own directory), where the reason says so; it forgets nothing because a tree
  is no longer listed (a tree the judge's own reading finds clean is forgotten, as at
  every stop), and the tree the directory is under is never named as one the session is
  not in (also when the session's directory cannot be resolved, under a directory that
  cannot be searched: a relative path is taken from the hook's own directory and a `..`
  after a link from where the link leads; where that cannot be done, every tree may be the
  one). A session directory that was removed is asked about at the nearest directory above
  it that is there, a relative one after it is taken from the hook's own directory: where
  the session is, is found one way for every use of it. What Git answers is believed only
  as a pair that names one tree of the repository's records: the top level it names must
  be the one the Git directory it names records (a linked tree's `gitdir` file; for the
  main Git directory, its parent when it is named `.git`, and where it was made apart under
  another name and records no top, the project's top when the session began in the main
  tree), and must contain the session's directory. A main Git directory named `.git` that
  does not lie at the tree's top (`--separate-git-dir=…/.git`, or a `.git` link to it)
  therefore makes every stop from the main tree UNJUDGED, said and never silent. A
  `core.worktree` that points Git at the project, at an outer tree, or at a subdirectory
  of the tree, and a copy of a linked tree made with `cp -a`, make the stop UNJUDGED;
  nothing of either tree is forgotten and neither directory is judged as that tree. What
  is read of every other tree counts as that tree's only when Git names that tree there,
  at every stop. And a tree does not move while the directory it is remembered at stands:
  where Git and the records pair a tree something has blocked in with another top than
  the one the state records for it, and the tree stands at that directory (its `.git` file
  names the tree's own administrative directory, or is a file that is not a `gitdir: ` line
  naming a path, such as an empty one) or it cannot be looked at,
  neither directory is read as that tree (UNJUDGED from it, named from elsewhere, both
  paths said, nothing forgotten) until `git worktree repair` is run in the directory that
  stands or it is removed; where it is gone or holds something else (a tree, a clone or a
  build directory made at the old path of a tree moved with `git worktree move`), the tree
  was moved and is read where it is. Two cases Git's own commands make are stated limits:
  `git worktree repair` run in a copy of a linked tree before anything blocked there makes
  the copy the tree, and the directory copied is then no tree of the project (nothing in it
  is judged; a stop from inside it is UNJUDGED); and a tree moved with `mv` whose entry Git
  then ends (`git worktree prune`, or `git worktree add -f` at its old path) is forgotten,
  with what blocked there (a stop from the moved directory is UNJUDGED). Where a failure
  stands in a gone tree, its note advises `git worktree repair`, not prune; the remedy for
  `mv` is said only where the directory moved from is gone. A stop made from a submodule's Git directory (`.git/modules/<name>`) is
  UNJUDGED: Git names the submodule's working tree there, which does not contain the
  session's directory, and the reason says so. The caller's `GIT_CEILING_DIRECTORIES` is
  kept without the entries at or under one of the project's trees, each compared with its
  `..` and its links resolved: a ceiling hides nothing of the project, and a repository
  the user hides above it stays hidden, also when its entry is written through the
  project's path. Where Git stops at a file-system boundary
  (`GIT_DISCOVERY_ACROSS_FILESYSTEM` unset) that a linked tree of the project lies across,
  the stop is UNJUDGED with the failing Git command, never "no repository".
- **A hook names a failing Git command with its exit status and a fixed sentence**, not with
  Git's own words (since 0.11.2; threat table, row 6): its last `fatal:` or `error:` line can
  quote a value of a file the repository's configuration includes from outside the workspace
  (measured on 0.11.1: the start and the stop repeated it). Run the command in the repository to
  see Git's words. The test `a_hook_repeats_none_of_gits_words` holds the start and the stop.
- **What blocked in a tree is not forgotten while its directory stands.** A linked tree
  the repository no longer lists (both records removed, or its `.git` file removed and
  `git worktree prune`) was forgotten at the next stop, and Git places its directory in no
  repository: the stop from inside it was silent with credentials there. The state records the top level of each linked tree it
  remembers a failure of; while that
  directory stands the tree is named at every stop and a stop from inside it is UNJUDGED.
  It is forgotten when the directory is gone, or when it is a tree again and the judge's
  own reading finds it clean, a reading of that tree that Git names there.
- **A repository the hooks cannot list the commits of is still judged for what is not
  committed.** With more than 256 working trees (or a million named commits) the commits
  that were there when a session begins cannot be listed. The start recorded nothing
  then, and every stop was wholly UNJUDGED. It records the project and the commit the
  session began from, and that there is no list: the session's commits are UNJUDGED at
  every stop, and the working tree's own changes are judged. The list is never taken
  later in the session: a commit made before then would pass as one that was there.
  At the cap the start reads two Git processes' worth of each usable tree's history within
  its 8 s: 2.6 to 2.7 s for 256 trees on Linux, but on GitHub's macos-26 runner such a start
  ran past 8 s, recorded nothing (`git rev-list` did not finish in the time a hook has), and
  that session's stops say so (a known issue of 0.11.1: on a slow file system a repository
  with about 256 linked working trees gets no start record).
- **No run of the judge can take the time of what the stop owes after it.** A stop owes
  three asks about commits at most (the one whose turn it is, the one with fewer attempts
  asked about longest ago, the oldest never asked about); each leaves five seconds for
  each one after it, and a run on a working tree's change leaves them what they need. The last
  owed ask had all that was left, and a run that would have had under three seconds too:
  a judge that hangs on two commits took every stop between them, and a commit with a
  credential that had never been asked about was never submitted.
- **A session's state is changed by one hook at a time.** Every stop holds a lock
  (`flock`) on a file beside the session's state, named from the session's id, from before
  it reads the state until it has written it; so does the stop that is the session's
  first hook, which took none while there was no state yet (two such stops both judged,
  both blocked for one failure and both wrote). A second stop of the same session waits
  three seconds, then says UNJUDGED and that another hook is running. A session-start
  hook holds the lock for its reading and recording. An advice hook takes it for its
  write alone, re-reads the state under it and adds only what it has said: it wrote back
  its whole older copy, and with it a failure that a stop had meanwhile seen repaired and
  forgotten, which then did not block when it came back. The lock ends with its process:
  a hook that is killed holds nothing. A hook that leaves its session with no state (no
  repository) takes its lock file away again, only where, at its look, the name still names the
  file it holds (best effort: the removal is by the name, after the look).
- **The project is a repository at a path.** It is recorded with the inode of its Git common
  directory and its top level. What stands at that path with another inode is not the
  project (a clean clone put there used to be judged in its place, in silence), and neither
  is the project once it was moved: the stop is UNJUDGED, says which, and names the remedy,
  a new session. The device number stood in the identity before and is left out: it is
  given at mount time, and a session resumed after a reboot was refused for good, with a
  reason that was not true.
- **The first stop of a session whose start was not recorded says so.** When no
  session-start hook recorded the project and the base, they were recorded by the first stop
  or by an advice hook before it (the hook after the tool call that commits always runs
  first), and nothing is known of what the session did before. That stop says that
  the session's start was not recorded and that work committed before was not judged,
  whatever the judge says of what is left (a pass or an empty change is allowed with that
  message; a fail, a hold and UNJUDGED carry it too), and every later stop of the session
  says it again, in one line: it stays true. A stop stays
  silent only where no project can be found at all: Git says there is no repository around
  the session's directory, the client names none, and none is recorded.
- **What the hooks do not judge, and what they name.** They judge the uncommitted and the
  staged change of the project's working tree and of a linked working tree the session's
  directory is in, and the session's commits. Another working tree of the project that has changes which are not committed is named as not judged, and so is one that was removed by hand. After judging, the stop looks at up to sixteen other working trees, starting with those where a failure stands. They share a six-second budget with the submodules. The stop checks the project's own submodules first. If there is only one other tree, its share is all the time left. The stop skips the turn if that share is under 200 milliseconds. Even a single tree can be too large for the patch reader to finish in the time left in its share when the stop checks a remembered failure. The stop reports how many trees it did not look at and in how many of those a failure stands. Named the same way: another repository the
  session's directory is in at a stop, a submodule with changes that are not committed in
  it, a nested repository in the project's tree, which is left out of the patch (Git cannot
  even stage one that has no commit), a directory there that Git places in this repository
  with a Git directory whose records name another directory (a copy of a linked tree made
  inside the project: named as no working tree by the records), and another working tree
  of the project that lies inside its tree (named as that). Each of these is said at every stop while it is true:
  in full the first time, afterwards in one line that counts such things and names the
  first three (five are said in full at one stop and a session remembers 32 as said in
  full; the others are in that line). Before, each was said once in a session, and a stop
  where every unit passed was then silent beside something known and not judged. None of
  them blocks. Not judged and not named, for the judge on
  the pull request: a commit that only a remote-tracking ref names; a commit that is gone
  from every ref and from the reflogs that are read (those of each working tree's `HEAD`
  and of the stash); a commit that was in the repository when the session began;
  and work in a copy. An agent can make a stop UNJUDGED by breaking what the judge needs (an
  unreadable file; a path marked skip-worktree): never a pass and always visible. From
  0.11.0 those two causes, which the hook finds in the working tree, hold the first stop of a
  turn once ("If this session made it so, undo it; if not, tell a person") and are UNJUDGED
  after it; the other causes (a Git that fails or is slow, a judge or policy that is missing)
  never block. Advice after a tool call covers the project's tree only. "No repository" is read
  from Git's English message under `LC_ALL=C`; any other wording is a failure and is said.
  Only cleanup of legacy `tmp-<pid>` directories relies on `/proc` to establish that the process is gone. For a `tmp-r…` directory, cleanup tries to lock the directory without waiting and skips it if it cannot obtain the lock. The state file and the
  list of commits beside it are the agent's to edit, as below: whoever edits them can move
  the base or make a commit count as there before the session.
- **Stated: the hooks' Git work in the repository is checked once too.** The filters of the
  repository's configuration are listed once and switched off for what is read from the
  repository, the hooks' `git status` of a working tree included (since 0.11.2: it ran the
  repository's clean filter over a stat-dirty file at a stop from a linked tree, for a repository
  with no commit and for another tree; `the_uncommitted_look_runs_no_filter_of_the_repository`).
  Each submodule is asked by itself, with its own configuration's filters switched off, and a
  submodule of it the same way (since 0.11.2: one `git status --ignore-submodules=none` of the
  project had Git run a status inside each submodule with that submodule's filters on;
  `the_submodule_look_runs_no_filter_of_a_submodule`). The look at a working tree and the
  listing of intent-to-add entries pass `--ignore-submodules=dirty`, so Git does not enter a
  submodule for them; the staging of the tree for the judge (`git add --all`, which enters each
  submodule whatever option or setting is given) runs with every filter the checked-out
  submodules' own configuration defines switched off, which the `git status` Git runs inside a
  submodule inherits; a tree's submodules are asked as above
  (`the_other_looks_at_a_tree_run_no_filter_of_a_submodule`); a process left running that rewrites that configuration during a stop can have
  its filter run by the stop's Git (threat table, L6f).
- **Neither the repository's configuration nor the user's shapes the patch.** The working
  tree is staged, and the patch diffed, in a new, empty Git directory that only borrows the
  object store: the repository's own configuration and its `info/attributes` are never read,
  so no filter it defines exists and making the patch runs no program the repository chose.
  Staging and the diff both run with system and user configuration off, no configuration
  passed down by a parent Git and no attributes file of the user or the system; the diff
  takes its attributes from the empty tree, with fixed options. A filter in the user's
  configuration used to run on every staged file, and the judge was given its output. One
  value of the user's is passed on by hand: `core.excludesFile`, the user's own ignore file,
  when it is an absolute path. What is read from under the Git directory is the object
  store, the list of paths in the index (a file added with `git add -f` is staged whatever
  an ignore rule says, as a commit would hold it) and `info/exclude` (which files are left
  out, copied up to 1 MiB, and only as a regular file: `lstat` first, no link followed at that
  name, no wait on a FIFO; a link, a FIFO, a device or a directory there makes the change not
  judged, with words, since 0.11.2, where a FIFO held a stop until a writer came and a link was
  followed, to a file outside the repository too;
  `the_repositorys_info_exclude_is_read_only_as_a_regular_file`). A `.gitattributes` in the working tree converts content as Git's
  built-in rules say, and is in the patch the judge reads. Tests plant a hostile
  configuration, an attribute that hides source as binary, a filter of the repository and
  one of the user, an `info/attributes` line and `core.autocrlf`, and require the same bytes
  and no run.
- **The hooks' Git work stages nothing in the repository.** The index that is filled and
  the objects that are written are in a scratch directory in the user's state directory
  (`deep-diff-forge/scratch`, mode 0700 requested on creation, beside the sessions' state; since 0.11.2, lane C2.4:
  under the Git common directory before, where whatever could write the Git directory could add
  a filter to the scratch repository's configuration between its `git init` and the staging,
  and a filter the tree's `.gitattributes` names then ran: measured in 13 to 20 of 20 tries per
  command on 0.11.1, and in 12 to 19 on the base of 0.11.2). At normal exit the hook attempts to remove its own `tmp-r…` directory. The scratch base must lie outside every working tree the hook
  judges (the project's, and for a stop the tree of the repository its directory is in), the Git
  directory and the common directory, as it resolves, as it reads with `..` taken out and as the
  system takes `..` out (a part before a `..` that does not exist yet is refused) (another
  tree of the repository that the hook does not judge, or a tree of another repository, may hold
  it: neither the judged tree nor the common directory leads there); a state directory set inside one, or reached
  through a link into one, makes the hook UNJUDGED and `agent check` refuse (exit 3), with the
  remedy, and no scratch is made in the repository instead
  (`a_state_directory_inside_the_repository_makes_no_scratch_there`,
  `a_check_whose_state_directory_lies_inside_the_project_refuses`). The containment check
  compares resolved paths; a case-folding directory or a bind mount that names an inside
  directory another way was not measured. A process of the same user
  can still write it (threat table, row 8), and the scratch repository still borrows the
  repository's object store through its alternates file. The repository's configuration is only
  read, and no command of DDF's stages content in its index. When the hooks stage content in their
  scratch repository, Git can update the modification time of existing objects in the project's
  object store through the scratch repository's alternates file (L6a). With a sparse index, the
  combined run of the session-start, post-tool and stop hooks also recorded a separate write by
  `git ls-files` in the project repository. It updated existing tree objects' modification times in
  all three sparse cases and wrote a new tree object under `.git/objects` in the case with a
  modified tracked file, a staged new file and an untracked file. The same sparse object writes
  were observed during server working-tree reviews (L2d). These sparse-index measurements used Git
  2.56.1 on Linux at the lane base (`ce91a2b4`) and on the 0.11.2 candidate (`w112DEPS3-1`);
  0.11.1, macOS and other Git versions were not measured (KI-412). Stated: the
  listing of intent-to-add entries (`git diff --name-only`, the index against the working
  tree), run by the session-start hook, a stop, `agent check` with a judge and `agent doctor --gate`, can have Git refresh the timestamp cache in
  the repository's index when a tracked file's time changed and its content did not, as a
  plain `git diff` does (no content, nothing staged, no ref; it takes `index.lock` for that
  moment, so a Git command of the user's at the same instant can fail on the lock; threat table,
  row 6). Keep the hooks' state in a location whose path untrusted users and processes cannot change. DDF checks containment before creating the scratch directory under the user's state location or any of its parents. By then DDF may already have created the separate `deep-diff-forge/` directory under the Git common directory and cleaned up older scratch directories there. It opens `deep-diff-forge/scratch` for reading without following a final symbolic link, checks that the effective user owns the open directory and that neither its group nor others can write it, and verifies its location and pathname identity before publishing `.gitignore` or clearing stale entries there. When allocating scratch space for a hook, DDF refuses to proceed if it cannot open the scratch directory for reading or verify its location and identity. DDF uses the open scratch directory to publish `.gitignore`, list and open stale candidates without following their final links, and request a new `tmp-r…` directory with mode 0700. It opens that entry in a separate step. Before returning its path, DDF verifies that the directory it opened is empty, belongs to the effective user and grants no permissions to its group or others. It also checks that the scratch path and the entry's path still name the two open directories. Where locking works, DDF holds the child's lock through these checks and until it accepts the directory. The same checks apply where locking is unavailable.

  **Locking a new scratch directory (KI-507).** If `flock` returns `EBADF` when DDF tries to lock the newly opened `tmp-r…` directory, DDF refuses the allocation and leaves the entry in place. This error does not establish that the file system lacks locking support. DDF skips a stale `tmp-r…` entry if it cannot lock it. The state directory has a separate rule. If locking that directory returns `EBADF`, there is no write turn and two saves can overlap. The 0.11.1 source also refuses scratch allocation on `EBADF`. This scratch failure was not measured on NFS or any other real file system. Set `XDG_STATE_HOME` to the absolute path of a private, writable directory you own on a local file system that supports exclusive directory locks. Choose a path you can keep under your control outside all judged working trees and Git directories. Changing permissions or choosing another directory on the same file system may leave the error unchanged.

  **KI-493 retained limit — scratch child creation/open substitution.** Creation and opening are separate operations. DDF validates the directory it opened but cannot prove it created that directory. A writer able to change the entry or an ancestor can put an empty directory with the same owner and no group or other permissions in its place before the open. Such a directory can pass the checks. A lock cannot prevent a writer with that authority from changing a name after a check.

  A scratch allocation examines up to 4,096 entries in each applicable directory. A hook holds a lock on its `tmp-r…` directory while it works where the file system supports locks. Cleanup skips a current-format entry if it cannot acquire the lock without waiting (`a_check_of_another_repository_leaves_a_live_stop_s_scratch`). For pre-0.11.0 names (`tmp-<pid>`), cleanup relies on `/proc` to report that the process is gone. Hooks in different process ID namespaces can mistake a live process for a dead one. Cleanup can then remove a legacy `tmp-<pid>` directory that a hook in another process ID namespace is still using.

  When cleaning up under `deep-diff-forge/scratch` in the user's state directory, DDF opens each candidate as a directory without following a final symbolic link. Before recursive removal, DDF checks that the scratch path still names the open scratch directory and that the candidate's path, checked without following a final link, has the same device and inode numbers as the open candidate. If only the candidate check fails, DDF skips that entry. If the scratch path is missing, no longer names the open scratch directory or cannot be checked, DDF stops clearing entries and refuses the allocation. It checks the scratch path again after cleanup, before attempting to create the hook's directory. If either check of the scratch path fails, DDF creates no new hook directory in that attempt, even if the name later matches again. For a `tmp-r…` entry, DDF holds the directory lock through removal. The lock cannot prevent a name change. Removal uses the path in a separate step. Anyone able to replace the entry, the base or an ancestor after the check can redirect it.

  DDF also uses paths to find and create parents, without checking each parent's owner and mode. Git, the judge, later reads and writes of commit lists, policies and patches, and cleanup at normal exit still use paths that can be redirected. Mode 0700 on the final directory alone cannot prevent this. DDF separately checks for scratch directories left by pre-0.11.2 builds under `deep-diff-forge/` in the Git common directory before opening the scratch directory in the user's state directory.

  Cleanup of older scratch directories under the Git common directory still uses paths without the new scratch/candidate identity comparisons. Apple's Git capability probe also remains outside this binding: it checks ownership, mode and location by path, including the allowed-root and current-directory checks, then creates and uses `git-probe-…`, checks its size and removes it by path (KI-496).

  If DDF refuses the allocation because the newly opened candidate fails validation or cannot be checked, DDF leaves that candidate in place. A later allocation can remove the `tmp-r…` directory and its contents as stale scratch if DDF locks it without waiting and verifies both paths, but cleanup skips it if locking is unavailable. A refusal can leave a published `.gitignore` or an unused directory. DDF does not undo removals already completed.
- **Four files per session, and two shared by the account, in the user's state directory.**
  `deep-diff-forge/hooks` under an absolute `$XDG_STATE_HOME`, else under `~/.local/state`: a
  session's state, the list of commits named when it began, the list of judged commits and its
  lock file; the HMAC key (`key`) and a `.gitignore` (`state_and_lock_names_are_the_documented_ones`).
  Files of sessions that have ended are not removed: the directory grows with sessions, up to
  4 MiB of state and 67 MiB of commit list each. They are there, and not in
  the repository, so that they are found by the session's id alone: before the repository
  is found, and when Git cannot find it. The session id is hashed and never chooses a file
  name. The state file holds the project's top level and the inode of its Git directory,
  the commit the session began from (a full commit id, or that there was none), the keys of
  findings already said, the reasons already given for not running and the things a stop
  named (hashed), the failures of uncommitted changes that have blocked a stop (each as a
  SHA-256 and a count), and the SHA-256 and the length of each of the other two files. Every list is bounded when it is
  written, so the largest state is far under the 4 MiB a hook reads back. The second file
  is the list of commit ids that were named when the session began, one a line (up to a
  million; a repository that names more cannot be recorded, which is said). The third is
  the list of the session's commits that have their answer, one `id:outcome` a line in the
  order they got it, with no bound that makes one be forgotten (the state kept the last
  4,096, and what a forgotten one led to counted as judged, an unjudged ancestor included);
  the state names its first lines by digest and count, and what stands after them is not
  read. The reflogs are read with `git rev-list --walk-reflogs`, which prints ids alone: a
  user's `log.showSignature` made every session one that could not be recorded. A state file
  that is there and is not a state the hooks can read (a link, another kind of file, too
  large, a schema the build does not read, a project that is not whole) is
  never read as "no state", and a
  list that is missing, is a link, or is not the text the state names by its SHA-256 and
  length is never read as another list: the stop is UNJUDGED with the reason and nothing is
  recorded over either. Before, a block with thousands of violations wrote a state the next
  hook would not read, and the session forgot its base. A state directory inside the
  project's working tree is refused the same way. The state directory also holds a
  `.gitignore` that ignores everything in it, made by any hook that keeps a state there while
  none is there: written whole under a name of its own and then linked as `.gitignore`, so it
  is never written over, never written through a link, and never seen part-written. Where the
  directory lies inside a working tree of any repository (a home directory that is a dotfiles
  repository, or another working tree of the session's own project), Git leaves the hooks'
  files out of `git status` and `git add --all`, and a stop that judges that tree does not
  judge them as the agent's change (since 0.11.2 a stop whose scratch directory, beside the state,
  would lie in the working tree of the session's own project that it judges, the one it is in,
  judges nothing there and says so; from another tree of the project it judges as before: "The hooks' Git work stages nothing in the repository", above). None is made where the state directory is itself the top
  of a working tree (a `.git` stands in it): there the `*` would hide every untracked file of
  that tree. An agent that removes or replaces the file, or puts a `.git` entry in the
  directory before the first state is kept, gets the hooks' files judged as before 0.11.1
  (the key reaches the judge and its own stops block spuriously): it can read the key and
  `git add -f` it, and staged files are judged, so this is no new capability. Before 0.11.1 such a stop judged the hooks' key, states and lists as the agent's
  change (with no change of the agent's, the first stop of 0.11.0 blocked in 37 of 40
  measured runs and held in the other 3) and gave the key to the judge, and a dotfiles
  repository's `git add --all` staged the key for the next commit beside the states it keys.
  Where the file cannot be made (no room, no permission), the state is kept as before and the
  hooks' files are judged as before 0.11.1. Files a repository already tracks are not
  ignored: untrack them (`git rm -r --cached` of the directory).
  Before KI-494, DDF listed the state or scratch directory by path but removed only matching `.gitignore.<hex>.partial` entries through the directory it already held open. By replacing the directory at that path, a process running under the same account could cause DDF to remove a matching partial file in the open directory and interrupt publication. It could neither redirect removal into the replacement directory nor select a name outside that pattern. In 0.11.2 DDF lists `.gitignore.<hex>.partial` names in the state or scratch directory it holds open and removes matching entries through that same open directory. A matching name does not establish that the publisher has stopped. Cleanup can still remove a partial file another hook is publishing and cause that publication to fail.
  Every hook that writes a session's state
  holds that session's lock, the first hook of an account too, whatever repository stands
  above the state directory (before 0.11.1 a hook that found no state directory under a `.git`
  took no lock while it made one). It writes through the directory it took the lock in, held
  open: a process that moves the state directory away and puts another at its name while a
  hook holds the lock gets nothing written into the other, and the hook says that its state
  could not be saved. Where the lock cannot be taken in the state directory (its lock file
  cannot be opened, or `flock` refuses it for a cause that is neither another holder nor a file
  system without locks: the errno is said), no state is written and a stop says that cause
  first. The lock may be taken
  through a symbolic link at the state directory's name, as in 0.11.0; the state is never
  written through one. A process of the same user that unlinks or replaces a held session-lock
  file, or a cleanup that removes it, lets a second hook of that session take a lock on a new
  file at the name and run while the first runs (no lock that lives in a name can keep it out;
  so in 0.11.0 and 0.11.1, measured with the same probe). Their writes no longer cross where
  both the session's lock file and the state directory can be locked: a hook writes the state
  only in the state directory's write turn (a `flock` on the directory itself, held for its
  last look and its writes), only if at that look the lock file's name names the lock it holds,
  and only over the state it read. So, under the write turn, two hooks' writes do not
  interleave and no hook writes over a state it did not read: the state at its name is a whole
  state that one hook wrote over the state it read. A hook that finds at that look that the
  name no longer names its lock writes nothing and says so ("its state could not be saved: the
  session's lock file in … was removed or replaced while this hook held it"); in 0.11.1 and
  earlier the first hook wrote over the second's state. The look is one moment: a removal
  undone before it (the same file put back at the name) or a change of the name after it is not
  seen. (Measured in one case, a hard link of the first hook's old lock file put back at the
  name: that hook wrote, the other wrote nothing, and the state was a whole state.) A hook that leaves no state removes its lock file by a look and then a removal
  by the name, best effort: a process that changes the name between the two can have a new lock
  file removed, and the next pending save of the hook that holds that lock is refused, with
  words, if it still finds the mismatch.
  Where the session's lock file can be locked and the state directory cannot (a directory lock
  refused with EBADF, as over NFS, or with an answer of a file system without locks) there is no
  write turn: the look and the comparison narrow the race and do not close it, and two saves can
  overlap (not measured on a real NFS). Where the state's file alone has disappeared while a
  hook holds the lock (no hook removes a state), a pending save can recreate it, as 0.11.1 did;
  a hook with nothing to save does not look. The limits that remain: the two hooks can judge at
  the same time (one more run of the judge; their writes are serialized where both locks can be taken); a pending save that
  finds the lock file's name no longer names its lock is refused and says why, and what it did
  not record may be judged again; a hostile
  same-user process can still edit the state, the key and the lists, or hold the session's lock
  or the directory's write turn (a holder that outlasts a hook's wait prevents its pending
  saves, and advice that needs such a save is withheld); nothing it does
  passes a commit. A `flock` refusal is taken as a file system without locks only for the
  answers of one (ENOLCK, EOPNOTSUPP, ENOSYS; ENOTSUP on macOS), where the hook writes without
  the lock as before and neither lock keeps two hooks apart: the reads before a write narrow
  that race and do not close it. Any other answer when locking the session's lock file is a lock that cannot be taken: the stop
  judges with the state it read and writes none (in 0.11.1 and earlier every refusal let the
  hook write without the lock). A
  `git clean -xfd` in a repository whose working tree holds the state directory removes the
  hooks' untracked files, the session's lock file among them: the whole directory with the key
  when none of its files is tracked (the default, as its `.gitignore` holds `*`), the session's
  state with the lock when only the key is tracked, and the lock alone only when every other
  file of the directory is tracked. A second stop of the session can then judge at the same time
  as the first instead of waiting for its lock (measured: both block a change the judge fails,
  except a stop that already follows a block, which says FAIL STANDS; in that measurement the
  first wrote nothing after the second and said why: a pending save that observes the mismatch
  writes nothing). Nothing passes by it, inside the limit above.
  Where a same-user process removes the lock file at every attempt, a stop looks again every
  25 ms of its 3 s wait (in 0.11.1 and earlier it spent the 3 s of CPU). A hook killed between
  the lists it writes beside the state and the state itself leaves lists newer than the state,
  as in 0.11.0. When the state cannot be kept, a stop
  says so every time and the advice hook once in the session for that cause where it can make
  its marker (an empty file beside the scratch directory; an advice hook that cannot have the
  session's lock in three tenths of a second (0.3 s) says nothing); the advice hook then gives no advice
  while it cannot record its session state. A later save of a stop that writes the session's
  state clears an earlier one's error; a new key the earlier one could not put in place stays
  pending, and the later save puts it in place before the state or fails with that cause; a
  save whose key lost to another hook's (two first hooks at once) writes nothing and says so. A
  stop that already follows a block, would otherwise block, and whose last save failed says
  FAIL STANDS instead of blocking again (HOLD where it would have blocked only for a commit's
  hold for a label the judge does not know), whatever the cause; since P5e that includes the
  refusals above and the errnos that are now a lock that cannot be taken, where 0.11.1 wrote and
  blocked. A holder of the state directory's lock (a same-user act) that outlasts a hook's wait
  prevents the pending saves of every session that keeps its state there, and the advice that
  needs such a save.
- **Each directory of the hooks is a directory of its own.** `deep-diff-forge/` under the Git
  common directory, and `deep-diff-forge/hooks` and `deep-diff-forge/scratch` in the state
  directory, are made with mode 0700; when a symbolic link or a file stands at one the hook
  does not run and says so. A
  state file is opened without following a link, must be a regular file of at most 4 MiB
  (the list of commits beside it: 67 MiB), and is written to a new file of mode 0600 that
  is moved into place. When allocating scratch space for a hook, DDF checks the location and looks for a file or symbolic link by path before opening the scratch directory. It checks ownership and permissions on the open directory. Anyone who can replace a name or a parent directory can still redirect later operations that use the path.
- **The policy is never read from the working tree**, and only when it is a regular file in a
  commit. A stop judges under the policy at the session's base and under the project's accepted
  policy (the ledger's first commit, or the commit an acceptance names); a stop whose state
  cannot be used judges under the policy at `HEAD` as well. The stricter answer stands.
- **A failure is never "nothing to judge".** Only two things are: no commit when the session
  began (and none since: nothing is judged then, and while the repository holds files
  every stop says that they are not judged), and no change. One more is silent because there is nothing to
  look at: Git ran and found no repository around a session that has no project recorded.
  Everything else is said. Git missing from `PATH`, Git refusing the repository for its
  owner, a session directory inside `.git` or gone with nothing recorded, a base commit that
  can no longer be read, an orphan branch in a repository that has commits, a first commit
  made after the session began, and a patch that cannot be made (Git fails, a file cannot be
  prepared, paths marked skip-worktree as in a sparse checkout) each make a stop UNJUDGED
  with the reason, make the start of a session say that stops will not be judged, and are
  told once per session by the advice hook. Before, each of these let a stop pass in
  silence. "No repository" is read from Git's own words in the `C` locale; any other failure
  of Git is a failure.
- **A hook never exits 2** (the code Claude Code reads from a `Stop` hook as a block with the
  hook's error stream as the reason). A command line the hook cannot read (an unknown, doubled
  or valueless option, no event, another client) used to end with exit 2, so a mistyped
  settings entry held every stop. It is said in the client's JSON now, with exit 0: the hook
  did not run, and for a stop UNJUDGED. A failed write of its answer exits 3 (measured with
  standard output on `/dev/full`) and a panic exits 101; the client reads both as an error that
  does not block.
- **A stop's work budget.** Git, the helper that hashes the rankers and every judge run across all working trees share an ordinary 45-second budget. Before it starts, DDF can check up to two directories. In each directory, Git discovery and the configuration listing start separate 20-second budgets. If discovery runs `git version`, the first call gets up to 10 seconds or the time left for discovery, whichever is shorter. When Apple Git needs a capability probe, each Git command in the probe gets its own 10-second limit, as does the second `git version` after a successful probe. The discovery deadline does not limit those additional commands. Most later steps draw on the time left. In a check for uncommitted work, a clean `git status` can be followed by a submodule walk with a fresh deadline for the full time originally given to the status. During patch acquisition, a Git command that can run a hook requires a configuration listing afterwards. If the command times out or less than one second remains when DDF prepares the listing, the listing gets up to one second from its own start. All helper reads in a top-level acquisition look, including the status and the walk, share one extension. A listing that finishes before its phase's ordinary deadline leaves the extension available. One that finishes at or after that deadline uses it, and that look starts no further Git command that can run a hook. The walk and the listing can leave less time for other trees and use up the stop's reserve.
  The client is configured to wait 60 seconds. `agent doctor --gate` rejects a registered stop timeout below 50 seconds. Startup checks, a restart, process overhead, cleanup and scheduling can add elapsed time, so the client can still time out and drop the response. A wait for the state-directory write turn has a minimum even after the ordinary work deadline has passed. See the detailed acquisition-listing rule under “Residual risks and non-goals” below.
  Before, the steps' own limits added up to several minutes, and a client that ended the
  hook dropped its answer, which reads as a pass.
- **Every child DDF's process runner waits for runs in a process group of its own.** Git in a
  review's acquisition (`--git-*`, `review_change`, `review.change`) is not run by it: that
  runner kills Git alone at the time limit and returns, and a process Git started runs on
  (see "Git subprocesses have a time limit" below). The judge, the helper that hashes the
  rankers, and the council's Git and tuicr calls are started as leaders of their own process
  groups. The process runner attempts to kill the group when a supervised call reaches its
  normal return or error/timeout cleanup. That depends on the DDF controller remaining alive to
  execute that cleanup. It is not whole-tree custody: ending DDF by a signal can leave children
  running, and a process that leaves the group can survive. See KI-465 below. The Claude Code
  observation that follows is a dated client measurement, not a general DDF cleanup guarantee.
  Under Claude Code
  2.1.330 the client ends a timed-out hook's descendants, including those in their own group
  or session (measured 2026-11-22); a process that detaches from them is ended by no one.
  A judge that exits while a process it detached from its group still holds its output is not
  read: the stop is UNJUDGED when the limit passes, whatever the judge's exit code was;
  forge-warden starts no such process.
- **Text from the judge is data.** When a verdict fails or holds for something that is not a
  rule (an expired waiver, a note), the message repeats the judge's own words for it: at
  most twelve, each cut at 400 characters, escaped like every other text the hook did not
  write, and marked as the judge's words and not instructions. A note's path is shown as
  every path is.
- **What the judged agent is told names the accepted repair only.** Advice after a tool call
  and the rules of a stop's message say, for each label, the change that answers it, never a
  substitute that does not count (0.9.0 named the first of them, and some no label raises: a
  list of what the tool will not catch), and the agent is not pointed at `explain signal`.
  Every command a hook names is this binary's own absolute path, quoted for the shell, in a
  code span only when no character of the path can close it; otherwise the command holds the
  plain program name and the path is named beside it as every path is (the set of characters:
  `docs/reference/agent-hooks.md`).
- **The gate reads the notes of the judge's verdict on its probe.** A note `claims_unverified`
  (a policy that requires verified claims) fails the link `claims_verified` of `agent doctor
  --gate`. With a judge that takes bound mode (0.11.0, S3.25.b) a commit with one parent is
  judged with `--repo`, `--base` and `--head` and can pass; an uncommitted or staged change, a
  root commit and a merge commit still hold, and with a judge that does not take bound mode
  every stop holds. What is not committed can never be verified.
- **The patch given to the judge has forge-warden's patch-maker options** (full index lines,
  `--submodule=short`, `--ignore-submodules=none`, the store's commit-graph and multi-pack
  index not read), held byte for byte by a test that runs a recorded copy of `make_patch.sh`.
- **Not a boundary: work hidden with Git's own rules.** A judged agent can hide work from the
  hooks with a directory of mode 000, an untracked `.gitignore` that ignores itself, a
  directory named `.git` below the top, or a plain directory at a path the base records as a
  submodule, whose content Git never lists (the stop is then silent), or make staging run
  out of time with a very large sparse file (UNJUDGED, with no run of the judge). These are
  stated limits, measured again on the 0.11.0 candidate, where each still holds: the working
  tree and the merge request still show the work. Since 0.11.1 the agent can also put a file
  into the hooks' state directory where that lies inside a working tree: the hooks'
  `.gitignore` there ignores it, and it is not judged while it is not staged (staged, it is
  judged). Measured on the 0.11.1 candidate, it is hidden exactly as a file under a
  self-ignoring `.gitignore` is (the cases H1 and H1c of P5d's design). Since 0.11.2 a stop from
  such a tree of the session's own project judges nothing at all (UNJUDGED with the remedy: the
  hooks' scratch directory would lie in that tree), staged or not
  (`a_file_put_into_the_hooks_directory_is_judged_once_staged`).
- **A Git directory inside one of the project's working trees is not supported** (known issue
  of 0.11.1). Where it lies there (`git init --separate-git-dir` into the tree), Git lists its
  own files as untracked, and every stop judges them, with the hooks' records and scratch, as
  the agent's change, and blocks at every stop. Keep the Git directory outside the working
  trees.
- **`agent doctor --gate` reads a registered stop hook only in the form `agent setup --hooks`
  prints.** One program and its arguments, written with plain characters and single quotes:
  no comment, second command, pipe, redirection or substitution. The program word must be
  this binary's own absolute path, the word itself and not what it leads to: a shell runs
  `A=ddf agent …` as the program `agent`, and a link can be pointed elsewhere later. The
  judge must be named, by the absolute path the gate checked; the policy and the rankers
  must be the gate's. The entry is read whole: its type must be `command`, a timeout it sets
  must leave a stop its time, and `disableAllHooks` in the settings file that wins (the
  project's local file, the project's shared file, then the user's) fails the gate. The gate
  also makes the patch a stop would make, so a tree a stop cannot judge is found by it; it
  checks that the session-start hook and the hook after a tool call are registered for this
  program with no matcher that narrows them; and that the state directory can be used.
  Settings an administrator manages are not read.
- **The judge decides, by its exit code and its document together.** DDF starts
  `forge-warden` under a deadline and output caps. Exit 0, 7 or 8 is a verdict only with a
  whole `forge-warden.verdict.v2` or `forge-warden.verdict.v3` document, checked member by
  member against the schema forge-warden ships for that version (`cli/src/verdict_v2.rs`;
  v3's bound claims and `builtin:` rules in their schema's form only): every required member and nested member, its
  pattern or closed set of values, lists the schema says are never empty, the `exit` triple
  that belongs to the `verdict`, a `summary` that counts the `rules`; no key given twice at
  any depth. It must agree with the process exit, hold no rule stricter than the verdict,
  carry the SHA-256 of the policy, of the patch and of the ranker this hook gave, be on a
  ranking the judge produced, and be on a Git whose admission is `approved`. Open on purpose:
  members a later forge-warden adds, and a rule `kind` or note `code` this version does not
  know. A member the schema makes optional is checked when it is present. Not checked: the
  date the judge evaluated on (a verdict for the same policy, patch and ranker is the same
  verdict tomorrow). Exit 7 with a document that is no verdict holds the stop once all the
  same, saying that the verdict could not be read and why: a fail is never taken for silence.
- **A ranker is hashed under bounds.** To seal a verdict to the ranker it gave, the hook
  hashes each candidate in pieces: a regular file of at most 256 MiB. Listing the ranker
  directory and hashing are done by a helper the hook starts as a child (`agent hook
  seal-rankers`, not an event of a client) and kills when 8 seconds have passed, since a
  stalled file system can hold one read for as long as it likes. A candidate that is larger
  or not a regular file is not offered and is named with its reason; a helper that does not
  come back makes the stop UNJUDGED. A read the kernel will not interrupt even for a kill
  (a hard-mounted network file system that has gone away) is beyond this bound. A code
  without that, a code that is not a verdict, a missing judge or policy, or a ranker the
  policy does not admit is UNJUDGED: never a pass, and never a block. The seals bind an
  answer to its inputs; they do not authenticate the program.
- **Which program is the judge is decided at setup.** `agent setup --hooks` prints the judge
  it finds as an absolute `--judge PATH`. Without `--judge`, only directories of `PATH` named
  by an absolute path are searched. A judge inside the repository it would judge is refused.
  A directory outside the repository that a change can also write to is not detected: keep
  the judge where the session's tools cannot write.
- **What the state can and cannot do.** The state file holds the session's project and base,
  which findings were said and which failures have blocked. A removed file makes the next
  hook the session's first: the base becomes the commit `HEAD` names then, the first stop
  says that the start was not recorded, a finding can be said twice and a failure can block
  once more. A failing commit blocks once in a session; a failing uncommitted or staged change
  blocks again only for a new line, a grown count, or after a stop that looked saw it gone. A
  verdict is always fresh, so no
  state turns a judged fail into a pass; but whoever edits the file can move the base, and
  with it what is judged. A base in the file is believed only as a full commit id. "The same
  failure" is the rule, the signal, the path and the number of items the judge cites: a new
  item blocks again. A state that cannot be kept is said with the stop's decision. A state
  of a newer schema than a build reads (a newer build of the hooks wrote it) is refused by
  its name and never written over, and its refusal advises no removal; where file locks do
  not keep two hooks of a session apart, a newer build that writes between a hook's last
  read of the file and its write is not seen, and is written over: the read narrows that
  race and does not close it (`docs/reference/agent-hooks.md`, "The state's schema"). The
  state is of schema v13, and a build reads v10 to v13 and refuses an older or a newer one by
  its name (`STATE_OWN`, `STATE_FLOOR` in `hook_run.rs`; `every_schema_since_the_last_release_is_read`).
  Since 0.11.0 no file of the state directory holds a changed line, a finding's path or Git's
  or the judge's messages: findings and failures are kept as HMAC digests under the user's key,
  the file of judged commits names commit ids with rule ids and class codes, and the state names
  the project's and its linked trees' top-level paths. A copy of a state file, a ledger or a
  log without the key does not confirm a guessed line or path; whoever
  can read the key file (the same user, the agent included) can still compute the digest of
  a guess. The key is not a boundary against the judged agent: it bounds what a copied file
  gives away.
- **Not a boundary:** the agent runs as the user. It can edit the settings that install the
  hooks, the state file, or the judge on `PATH`. An agent that edits Git's own
  administrative files (`gitdir`, `commondir`, `core.worktree`, a tree's `.git` file) can make one tree be read
  as another; the hooks make this visible where a remembered directory still stands (the
  stop is UNJUDGED and both directories are named), and otherwise it is a stated limit, as
  editing the state file is. The hooks guard against honest mistakes; CI running the judge
  in authority mode is the authority.

### Supply chain and releases

- Root and fuzz lockfiles are checked by strict `cargo audit --deny warnings`
  and `cargo deny` advisory, ban, license, and source policies. There are no
  advisory waivers.
- Tree-sitter crates, which execute native build scripts, are pinned exactly.
  The TUI's `ratatui` dependency takes only the reviewed features (default features off;
  `the_tui_takes_only_the_reviewed_ratatui_features`); `crossterm` keeps its default features.
- GitHub Actions are pinned to full commit SHAs (a test,
  `cli/tests/workflow_pins.rs`, fails on any other `uses:`), use least-privilege job
  permissions (in `release.yml` the compiling `build` matrix is read-only; only the tag-only
  `release` job, which runs no project code, holds write and OIDC grants; checked by
  `cli/tests/release_workflow.rs`), do not persist checkout credentials, and have bounded run times.
- `release.yml` runs on `v*` tags and on manual `workflow_dispatch`. A tag must
  exactly match the workspace version. Both runs repeat the full `ci.yml`
  quality workflow and a supply-chain gate, build four targets, run every
  binary (the x86_64 macOS one under Rosetta 2), hold the Linux ones to the
  glibc floor, and verify every archive's SHA-256. A ruleset makes `v*` tags immutable: once pushed, a release tag
  cannot be moved or deleted. Only a
  pushed `v*` tag attests, uploads and (when the owner opens it) publishes to
  crates.io; a dispatched run, from any ref including a tag, is a dry run that
  publishes nothing.
  See [`docs/RELEASE_AND_PUBLICATION.md`](docs/RELEASE_AND_PUBLICATION.md).
- Release archives, checksums, and the generated SPDX SBOM receive GitHub build
  provenance attestations on tag runs. Dependabot monitors both Cargo graphs, the Python
  client's build requirement and Actions. CodeQL (`codeql.yml`, security-extended queries) analyses the Rust code
  and the workflows on pull requests, on `main` and weekly; since 2026-11-02 both analyses,
  `codeql (rust)` and `codeql (actions)`, are required checks.
- **From 0.8.4, releases are built without GitHub.** `release.yml` is not used: the owner
  builds on his own machine with `scripts/release_local.sh build`, which builds the commit twice
  from fresh exports with `release.yml`'s cargo command and stops unless both binaries have one
  SHA-256, then runs the same smoke and glibc check, writes the SBOM, archive, receipt and
  `SHA256SUMS`, and signs nothing. The owner signs `SHA256SUMS` with the release key in the
  namespace `deep-diff-forge-release-sha256sums` and publishes the signed tag and the files on
  GitLab, Gitea and Forgejo. There is no build-provenance attestation and no CI run on the
  release commit; `scripts/ci_local.sh` passes on it instead. Only `x86_64-unknown-linux-gnu`
  is built ([local release](docs/RELEASE_AND_PUBLICATION.md#local-release-from-084)).
- crates.io: the owner lifted the hold, and 0.9.0's fourteen crates were published on
  2026-11-23 from the tag's commit on the owner's machine (`cargo publish --workspace --exclude
  deep-diff-forge-testkit --locked`, after a dry run, with the token `cargo login` stored there);
  the twelve names published at 0.2.0 keep that version as yanked. From 0.10.0 publishing is a
  step of the local release. `release.yml`'s `publish` job is not used for it. That job runs
  only on a tag and only when the repository variable `DDF_CRATES_IO` is `open`; a configured
  `CARGO_REGISTRY_TOKEN` alone does not open it. It runs in the `release`
  environment, which only `v*` tags can deploy to, and an open gate without a
  token fails the job instead of passing without publishing. It would publish
  with that token; crates.io trusted publishing remains an account-level
  hardening step outside this repository. Since 2026-11-01 (owner decision) the
  `release` environment also has the owner as its required reviewer, so the job
  waits for the owner's approval, and its deployment policy admits only `v*`
  tags (measured with `gh api .../environments`). Only the `publish` job uses
  that environment; the build, attestation and GitHub Release upload do not
  wait for it.
- **Secret scanning (owner decision, 2026-11-01).** GitHub secret scanning is on
  with push protection and the provider patterns. Non-provider patterns and
  validity checks are not available for this user-owned repository: the API
  accepts the change, but their status stays `disabled` (measured with
  `gh api repos/Louranicas/deep-diff-forge`, `security_and_analysis`), and GitHub
  documents validity checks for organisation repositories with Secret Protection.
  The compensating control is gitleaks: the required `secrets` CI job
  (`secret scan (gitleaks)`, full history) and the versioned pre-push hook
  `scripts/hooks/pre-push` (`just install-hooks`), which refuses a push when
  gitleaks finds a secret or is missing.
- CI and release toolchains are pinned (stable 1.99.1, `nightly-2026-10-25`),
  so a toolchain release cannot change a gate's result. The committed SBOM is
  reproducible: its namespace is content-addressed and `created` comes from the
  last `Cargo.lock` commit.

## Secure operation

1. Run the latest supported release as an unprivileged, dedicated OS account
   when processing mutually untrusted users' content.
2. Keep `$XDG_RUNTIME_DIR` owned by that account and inaccessible to group and
   others. For `--socket PATH`, pre-create an owner-private parent directory.
3. Start one daemon per socket path, from one supervisor. A second start exits 6
   and leaves the running daemon reachable, even when the two starts race: the
   start lock (`<socket>.lock`) is held from before the stale-socket probe until
   the daemon exits.
4. Do not publish, proxy, or bind-mount the daemon socket into a less-trusted
   environment.
5. Treat exported JSON and annotations as untrusted when another tool renders
   them. Never interpolate paths or labels into a shell command.
6. Protect learning-store backups and logs with the same access policy as the
   source repositories they describe.
7. Install from a tagged release or use `cargo install --locked`; retain the
   lockfile in reproducible deployments.

For a downloaded release up to v0.8.3, check its SHA-256 sidecar and verify its GitHub
attestation against `Louranicas/deep-diff-forge`. For 0.8.4 and later, run
`scripts/release_local.sh verify` from a clone: it checks the tag's signature, every file
against `SHA256SUMS`, the owner's signature of `SHA256SUMS`, and a fresh build against the
archive's binary. A checksum obtained from the
same untrusted location as an artifact detects corruption but is not, alone, an
independent authenticity proof.

## Reproducing the security gates

The authoritative gate is [`.github/workflows/ci.yml`](.github/workflows/ci.yml).
`just ci` runs [`scripts/ci_local.sh`](scripts/ci_local.sh), a step-for-step
replica of its `secrets`, `msrv`, `gate` and `supply-chain` jobs (checked by
`crates/deep-diff-forge-cli/tests/ci_replica.rs`, which also checks it runs on the
toolchains ci.yml pins; it needs gitleaks, Rust 1.99.1 with rustfmt and clippy, Rust 1.88.0,
cargo-deny and cargo-audit installed). It runs the council's planted-breach
suite against real Podman where Podman and the gate image are present (a SKIP line
saying why otherwise), but not the rest of the review controller evidence job or
the diff-mutation job; run
`scripts/diff_mutation.sh origin/main` for the latter. The principal local
checks are:

```bash
cargo fmt --all --check
cargo check --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --workspace --all-targets --locked -- -D warnings -W clippy::pedantic
cargo test --workspace --locked
cargo check --locked --manifest-path fuzz/Cargo.toml --bins
cargo deny check
cargo deny --manifest-path fuzz/Cargo.toml --locked check
cargo audit --deny warnings
cargo audit --deny warnings --file fuzz/Cargo.lock
DDF_SOAK_SECONDS=10 python3 scripts/security/daemon_soak.py
python3 scripts/security/privacy_probe.py
```

CI verifies the committed SBOM against a fresh dependency-graph regeneration.
The release workflow repeats the supply-chain gate, regenerates the release
SBOM, and attests it before irreversible publication.

### Readers of hostile bytes and their fuzz targets

Twenty-one fuzz targets cover the readers of bytes a patch, a peer or a judge controls; release
0.10.0 added three for readers it added or changed: `verdict_reader` (forge-warden verdict
documents v2 and v3 as the stop hook judges them), `journal_recover` (the decision journal's
reading and torn-record repair) and `git_raw_stream` (Git's `--raw -z --patch` stream). Release
0.11.1 added three missing hostile-input boundaries: `learning_receipt` (the JSON receipt parser
used by `learn record --stdin`), `council_request` (typed council request parsing and admission)
and `council_analysis` (the full council prepare path through analysis verification and sealing).
Two readers have no target of their own, on purpose:

- The tuicr session reader (`review tuicr import`, `open_session` in
  `crates/deep-diff-forge-review/src/tuicr.rs`): the session is a file the reviewer's own tuicr
  writes on the reviewer's machine and is read only from a path the reviewer names, so it is the
  reviewer's input, not a patch's; the file names a reviewed repository can put in it are refused
  when they leave the repository, the file is read through a 32 MiB cap, and the target
  `journal_recover` runs the whole import, session reading included, on a fixed session.
- The learning store reader (`load_receipts` in `crates/deep-diff-forge-learning/src/store.rs`):
  it reads parseable receipts from this program's owner-private state file (a regular file of
  mode 0600, refused when it is a link); the normal writer is `learn record`, but another same-user
  process or a hand edit can supply records. It reads no bytes from a patch or a peer; whoever can
  write that file already runs as the user, and the reader still caps the file at 64 MiB, a record at 1 MiB
  and the count at 100,000, and refuses a corrupt line instead of skipping it.

## Residual risks and non-goals

Known limits, first listed at 0.3.0 (production-readiness review, 2026-10-28); each closed item
says when it closed:

- **A program DDF started can outlive DDF (KI-465, OPEN, not repaired in 0.11.2).** If a signal ends the DDF process that started an external program, that program and its descendants can keep running after DDF is gone, retaining the invoking account's authority. Linux probes on the published 0.11.1 and on the measured 0.11.2 candidates exercised five stop paths with hung stand-ins for core Git, patch Git, the hook judge, the council's storage Git, provider and Podman, the envelope's product child and the daemon's Git. The probes recorded surviving children and grandchildren after the stop, including at the code's timeout bound plus 5 s where the path had such a bound. There were two qualifications. The patch crate's Git ended under a group SIGINT because it shared the controller's process group. Where the controller survived the stop, it killed its Git at the deadline, but grandchildren survived. Neither result proves termination of the whole process tree. The envelope's wait has no termination bound. The probes did not reach tuicr, and there is no proved macOS custody mechanism. The behaviour was measured on 0.11.1 and is inherited by the measured 0.11.2 candidates. The security review's class-A finding remains open. On 2026-12-25 the owner accepted this inherited limit for 0.11.2 as an explicit compatibility exception. The measured custody prototype requires Linux user and PID namespaces and refused before starting a program on the measured Ubuntu 26.04.1 x86-64 host. That prototype is not a whole-product repair, and the Podman gate, daemon and public-library callers need further integration or separate designs. Package CUSTODY is the first release-blocking package of the next release. Do not treat a DDF process ending, or a direct child's timeout, as proof that all programs it started have ended.
- **Closed in 0.4.0: one engine serialized daemon requests.** Every
  connection shared one `Mutex<Engine>`, so one slow request delayed all other
  clients. Requests now run in parallel under the 128 MiB in-flight cap above
  (EVIDENCE.md).
- **Closed in 0.4.0: the socket checks peer credentials.** The daemon reads
  each client's effective uid from the kernel (`SO_PEERCRED` on Linux,
  `getpeereid` on macOS and the BSDs; other platforms refuse every client) and
  drops a client that is not its own user, so a socket whose mode was loosened is
  still single-user. The CLI and both SDKs check the daemon's uid the same way
  before sending a request. Measured with a client and a daemon of a different
  uid (a user-namespace subordinate uid) in both directions (EVIDENCE.md).
- **Closed in 0.3.0: Git subprocesses have a time limit.** One deadline
  bounds every Git call of an acquisition: 120 s for the CLI's Git selections and
  30 s for `review.change`. A Git still running at the deadline is killed, and the
  acquisition fails with `TimedOut` (CLI exit 3). Before, `child.wait()` waited
  forever on a stalled filesystem or hook. Git's output readers are joined against the
  acquisition's deadline, so a helper Git leaves running cannot hold the review past the
  limit; the helper itself is not killed by the acquisition (process groups are the general
  runner's).
- **Hidden text is flagged, not filtered.** Lines and paths carrying bidi controls, invisible
  or control characters, and paths that traverse or name `.git`, get `hazards` in `review.v0`
  and the views, and the `hazardous_text` risk signal. The patch text itself is never rewritten.
  The flags are objective: no list of "instruction-like" words, so an unflagged line is not
  thereby safe.
- **A repository's own filters are switched off as listed.** The Git call disables
  repository-defined driver names (`clean`, `smudge`, `process`) found during its listing. A
  driver not covered by the listing may run if subsequently selected (threat table, L3a; at the
  hooks, L6f). "Own" is every
  scope Git does not call protected: `local` (`.git/config`), `worktree` (`config.worktree`,
  read once `extensions.worktreeConfig` is set) and whatever they include. Before 2026-10-31 only
  `.git/config` was listed, so a filter in `config.worktree` still ran and its output was reviewed
  in place of the file (`a_repository_worktree_config_filter_never_runs`). A repository filter
  whose name is not UTF-8 refuses the acquisition (`InvalidSelection`) on every platform:
  decoding it lossily named another filter, and on macOS `git config --get-regexp` never listed
  it, so it ran. The listing now reads every key and picks the `filter.` ones itself
  (`a_repository_filter_with_a_non_utf8_name_never_runs`, measured on the macOS CI job). A
  checked-out submodule is part of the repository too: until 2026-11-01 the working-tree diff
  (`--ignore-submodules=none`) ran `git status` inside each submodule to see whether it was
  dirty, which read the submodule's own configuration (`.git/modules/<name>/config`) and
  `.gitattributes` and ran its clean filter. Acquisition now passes `--ignore-submodules=dirty`,
  which compares only the commit each submodule records and never runs Git inside it
  (`a_submodule_filter_never_runs_and_its_commit_change_is_captured`); a submodule's uncommitted
  changes are therefore not captured.
- **The user's own Git configuration is trusted for filters only (decided 2026-10-31).** Filters
  from Git's protected scopes (global `~/.gitconfig` or `$XDG_CONFIG_HOME/git/config`, system
  `/etc/gitconfig`, `-c` and the caller's `GIT_CONFIG_COUNT`/`KEY`/`VALUE`, which DDF's own
  entries are numbered after rather than replacing; `a_caller_git_config_env_filter_still_runs`)
  stay on. A filter the owner's configuration defines runs, unless the repository's configuration (or a
  file it includes) carries any key of the same driver name: then that driver is switched off
  whole for these calls (measured: a repository's `filter.NAME.description` alone switches off the
  owner's `filter.NAME.clean`; so since lane C1).
  (`an_owner_filter_runs_unless_the_repository_names_its_driver`) The listing of the repository's
  filters reads what every other Git call reads: since 0.11.2 (lane ENV-2) `GIT_CONFIG`, which Git
  reads only in `git config` and which pointed that listing at another file while a filter of the
  repository's own `.git/config` ran (0.11.1 too), is removed from every Git call the product makes
  (`git_config_never_hides_a_filter_the_repository_defines`). Whoever can write the files of those protected scopes already runs code as the user without Git (the
  same-account boundary above, and Git's own model in git-config(1), "Protected
  configuration"); the same holds for `GIT_EXEC_PATH`, where the user's Git finds its own programs,
  as `PATH` finds Git itself: it is inherited and trusted (measured in lane C2.4 of 0.11.2: set to a
  directory of logging wrappers of every program of `git --exec-path`, in a repository without
  submodules no program of it ran; with a checked-out submodule Git starts `git` from it, as it
  would from PATH); and a filter there such as Git LFS defines what the repository stores:
  turning it off would show an LFS file's raw bytes against its committed pointer, a change
  `git add` would never record. A hostile repository can still choose, through
  `.gitattributes`, which of the user's filters reads which file, as any `git status` in it
  would. Fsmonitor, an external diff, a diff driver's `textconv` or `command`, and transports are
  overridden on the command line or by flag, which no configuration file outranks; hooks, which
  configuration can also define, are the next item. Measured with planted global and system files, set
  directly and through `include.path` and `includeIf`
  (`protected_config_keeps_its_filters_and_runs_nothing_else`): only the user's filter ran and the
  capture was byte for byte the one taken without the planted programs. The review of an LFS file
  is a review of its pointer, not of the object it names. Since 0.11.2
  every Git process the product starts sets `GIT_ATTR_NOSYSTEM=1`, over any inherited value, so
  Git does not read its implicit system attributes file (`$(prefix)/etc/gitattributes`, the file
  `git var GIT_ATTR_SYSTEM` names); before, only the file-pair comparison and the hooks' scratch
  repository set it (`every_git_call_runs_with_the_system_attributes_file_off`,
  `cli/tests/git_system_attributes.rs`). An attributes file that configuration names with
  `core.attributesFile` (the system's, the user's or the repository's) is still read, that file
  too (limit L2a states it for the repository's configuration; the same holds for the user's and the
  system's; `an_attributes_file_configuration_names_is_still_read`). The
  product's own call sites set the variable; a library caller can set it otherwise through
  `GitAcquireOptions::env`.
  More generally, `GitAcquireOptions::env` is library-caller authority: it is applied after the shared removal set and can restore any removed variable except `GIT_CONFIG_PARAMETERS`, which the runner removes again last. DDF's product call sites use that authority only for product-computed repository pins and fixed isolation; the product's environment-removal claim does not constrain an arbitrary caller of the published patch library.
- **Hooks Git configuration defines (since 0.11.2, lane CFGHOOK, register KI-429, advisory
  DDF-2026-013 section 20).** Since Git 2.54 a hook can be defined in Git configuration
  (`hook.<name>.command` with `hook.<name>.event`); `core.hooksPath=/dev/null` turns off filesystem
  hooks only, and 0.11.1 ran a repository's `post-index-change` command on a working-tree read.
  On admitted Git 2.55 and 2.56, every answer-producing repository door takes a bounded effective-configuration listing after its audited, non-event-capable repository discovery and before it consumes later repository data or returns an answer. DDF refuses any effective `hook.<name>.command` or `hook.<name>.event` definition found there. It also sets `core.hooksPath=/dev/null` and sets both `hook.<event>.enabled=false` and `hook.<event>.parallel=false` for each of the 28 audited events. Each later Git command classified as able to fire a configuration-hook event is listed immediately before and after; if the post-command listing finds a hook definition, DDF discards the answer and reports that a hook may already have run. A Git command refused before launch gets no post-command listing. If a hook-capable command ran and the descriptor check refuses its required following listing, acquisition returns the descriptor refusal and the hook retains the late configuration hold. Commands in the admitted version's audited non-event-capable set do not receive redundant per-command listings. These checks prevent static definitions and the measured event-name `parallel` route. They cannot prevent or reliably detect a same-account writer that inserts an event-named `.command` after a pre-command listing and removes it before the corresponding post-command listing. The controls cover Git DDF starts, not Git started by an external judge or a replacement executable supplied by the operator.
  For the three agent commands `verify-branch`, `doctor --gate` and `policy-accept`, the answer-producing repository door invokes the admitted Git's bounded repository discovery once under the door's fixed arguments and environment. The one door discovery selects either a listed `Repository` arm, `NoRepositoryAccepted`, or a refusal. Its `RepositoryDirs` supplies the identity for the door-wide effective-configuration listing and the starting top-level path for later repository work. `NoRepositoryAccepted` and refused discovery results reach no repository-dependent library operation. DDF classifies `NoRepositoryAccepted` only when discovery exits 128, writes no standard output and, under `LC_ALL=C`, writes exactly one of the complete no-repository messages read in upstream Git's source for versions 2.26 through 2.56. Those bytes were observed on upstream Git 2.56.1 only; the Apple admission probe does not test them, and a different message refuses. Git older than 2.26 and a minor admitted only at process start are not classified as `NoRepositoryAccepted`. This classification says that Git accepted no repository; it does not say that no `.git` entry exists, and an empty or damaged `.git` can produce it. That arm takes no configuration listing and reads, answers from and writes no repository data. Every other fatal, changed or malformed message, unsafe filesystem-boundary text, timeout, hold, identity or ownership refusal, permission error, and every failed configuration listing fails closed. `agent doctor --gate` may report such a place as not ready without running repository-dependent checks; `agent verify-branch` and `agent policy-accept` refuse, and policy acceptance writes nothing. A descriptor refusal during discovery makes `agent doctor --gate` exit 3 without a readiness report.
  In the `Repository` arm, shared review-acquisition and judge-patch code can ask Git to resolve the top-level or common directory again from the top-level path the door found. Those operations remain inside their own effective-configuration listing brackets, so a persistent refused configuration-hook definition is found, but this release does not bind the re-resolved repository identity to the door's original `RepositoryDirs`. A same-account writer or a mount/link replacement between the checks can therefore make a review or `agent doctor --gate` inspect another repository at the same path without a refused hook definition. The answer describes the repository identities reached during that run; it is not a seal that the first identity stayed in place (L3b).
  DDF removes inherited `GIT_CONFIG_PARAMETERS` before starting Git rather than parsing it or treating its presence as a refusal. Malformed contents that stopped a read in 0.11.1 therefore no longer stop the read, and no setting supplied only through that variable reaches Git started by DDF. Configuration supplied through scopes Git otherwise reads remains subject to the configuration-hook refusal.
  Server and one-shot acquisition do not list a checked-out submodule's own Git configuration. Their fixed 0.11.2 listing, patch and binary-file second-reading commands use `--ignore-submodules=dirty`; on the admitted Git 2.55 and 2.56 command paths this starts no Git inside the submodule, so those commands neither read its configuration nor run one of its hooks or filters. `--no-optional-locks` is not what prevents that child. On the hooks' path, the scratch-staging `git add --all` can start `git status --porcelain=2` inside a checked-out submodule; the later judge diff is tree-to-tree and starts no such child. Before staging, DDF recursively lists each checked-out submodule's effective configuration, refuses a configuration-hook definition or unreadable listing, and adds command-scope empty `clean`, `smudge` and `process` values plus `required=false` for every unprotected filter-driver name found. The child status inherits those entries. For the audited child-status path, inherited `GIT_OPTIONAL_LOCKS=0` prevents the optional index write and its `post-index-change` event; inherited `core.fsmonitor=false`, `GIT_NO_LAZY_FETCH=1` and `protocol.allow=never` hold the other fixed effects identified in the Git 2.55/2.56 source table. Scratch staging also disables system, global and inherited parent command configuration. Elsewhere, DDF retains C2's stated trust in protected-scope filters: where such a scope remains enabled, its filter can run unless an unprotected definition of the same driver causes that driver to be neutralized. The submodule listing and the filter-name set retain the stated same-account scan/use race. A future command or admitted Git that can start a child with another hook-capable or command-starting effect must add a corresponding control or refuse the read before release.
  The listing reads every scope
  Git reads (system, global, local, worktree, their `include.path` and `includeIf`, and a
  `GIT_CONFIG_COUNT` set), and its refusal names no key, value, scope or file
  (`a_hook_in_every_scope_is_refused_before_it_can_run`); the 28 events are held against an
  inventory read from Git's sources at v2.55.0 to v2.56.1
  (`crates/deep-diff-forge-core/src/git_hook_events.inventory`); the commands classed as able to
  fire an event, and the listing before and after each, are in `deep_diff_forge_core::git`
  (`able_to_run_a_hook`). The insert-and-remove race is held as a stated limit by
  `the_stated_limit_a_hook_present_only_between_the_listings_runs_undetected`, not as a passing
  property.
  Every acquisition command that can run a hook requires a configuration listing after it starts, including when the command times out (KI-451, KI-468). The listing follows the command and uses the same admitted Git, environment, directory and 1 MiB output cap. If the command timed out, DDF gives the listing a separate one-second deadline (`POST_TIMEOUT_LISTING_ALLOWANCE`). If the command ended in time, DDF uses the ordinary read deadline when at least one second remains. With less time left, including when that deadline has just passed, DDF gives that listing up to one second from its own start. Completing before the ordinary deadline consumes no extension. Completing at or after it consumes the top-level acquisition look's one extension, after which that look starts no later Git command that can run a hook. A clear listing preserves the command's result, including a timeout. If a binary file's second reading times out, the file stays `binary_changed` with the established `attribute` label if present, otherwise `unread`. A hook definition (`ConfigurationHook`), a malformed listing (`ConfigurationUnreadable`) or a listing that cannot start or complete within its time and output limits, be read or be waited for (`ConfigurationUnchecked`) refuses the read without an answer. When an ordinary launch failure prevents Git from starting for a binary file's second reading, tracked or untracked, or for its required version check or pre-command configuration listing, DDF refuses the read with no answer and one fixed message that names no command, path or system error (`RequiredStartFailed`, KI-479). An ordinary failure to start `git check-attr` retains the attribute fallback and still requires the second reading, subject to the read's existing limits. A recognized descriptor or configuration refusal keeps its own refusal treatment. For `git version`, this fixed message applies to an ordinary launch failure when admission is being checked for the second reading itself. During initial repository discovery, a failed version start keeps discovery's own diagnostic. If another request clears the shared admission decision before `git check-attr`, an ordinary failed version start there can take the attribute fallback without a separate diagnostic. Any second reading that follows must still pass admission and its required configuration checks. If the second reading cannot start, DDF reports the failed start and schedules no listing after it. The refusal does not say that the configuration is free of hooks. If the required version check or pre-command configuration listing exits with an error, or if DDF encounters an I/O error while reading its output, DDF refuses the read with that check's own error. The same applies if the version check exceeds its 4 KiB output limit. If either prerequisite times out or the pre-command listing exceeds its output cap, DDF keeps the file's label as before. For commands other than the binary second reading, a pre-command listing that cannot start keeps its own error. A Git command refused before launch gets no post-command listing. If a hook-capable command ran and the descriptor check refuses its required following listing, acquisition returns the descriptor refusal and the hook retains the late configuration hold (`ConfigurationUnchecked`). Members: `a_timed_out_second_reading_with_a_persistent_definition_returns_the_refusal`, `a_timed_out_second_reading_with_a_clear_listing_keeps_unread_within_the_allowance`, `an_allowance_listing_that_is_not_clear_gives_no_answer`, `the_first_command_that_can_run_a_hook_has_the_same_allowance`, `a_no_index_second_reading_that_times_out_has_no_listing`, `a_completed_command_whose_listing_does_not_complete_gives_no_answer`, at the surfaces `a_timed_out_second_reading_with_a_persistent_definition_gives_no_answer_at_any_surface` and `a_completed_second_reading_whose_listing_does_not_complete_gives_no_answer_at_any_surface`, for a second reading that cannot be started the patch crate's `failed_start_tests` and at the surfaces `a_second_reading_that_cannot_be_started_gives_no_answer_at_any_surface` and `a_second_reading_whose_own_start_fails_gives_no_answer_at_any_surface`, for a listing or version check that ran and failed `a_listing_that_fails_before_the_second_reading_is_returned_and_no_answer`, `a_version_check_that_ran_and_failed_before_a_second_reading_is_returned_and_no_answer` and at the surfaces `a_listing_that_fails_before_the_second_reading_gives_no_answer_at_any_surface`, and for the hooks `an_unchecked_listing_holds_late_with_its_own_words` and `the_looks_pass_their_deadline_once_by_at_most_the_listing_allowance`. KI-468 is covered by `an_in_time_listing_cut_by_the_reads_deadline_has_the_allowance_once`, `a_definition_at_the_allowance_listing_is_the_answer`, `an_allowance_listing_that_does_not_complete_refuses_with_no_answer`, `an_allowance_listing_not_in_gits_form_is_unreadable`, `a_status_with_more_than_a_second_left_takes_no_allowance`, `a_listing_that_completes_before_the_deadline_consumes_no_extension`, `a_listing_that_completes_past_the_deadline_consumes_the_extension`, `the_second_keyed_read_of_a_look_whose_extension_is_consumed_starts_nothing`, `a_timed_out_command_s_clear_listing_consumes_the_look_s_extension`, `one_look_s_status_and_submodule_walk_share_one_extension` and `a_slow_listing_after_a_submodule_status_keeps_the_256_answer_and_a_hook_or_an_overlong_one_holds`. The control is `out_of_ordinary_time_leaves_commands_that_cannot_run_a_hook`. The Linux surface check is `an_in_time_second_reading_whose_allowance_listing_does_not_complete_gives_no_answer_at_any_surface`.
  When an acquisition Git command reaches its deadline, DDF kills and reaps that Git process, not a separate process group. A descendant it started can outlive it, retain the old command's pipes and run while or after the one-second post-timeout configuration listing. Such a same-account descendant can also change the configuration before or during that listing. The listing is one observation: a definition added and removed outside that observation remains inside the stated scan/use race. DDF does not claim to contain or terminate Git's descendants.
  Each top-level acquisition look can consume at most one separate one-second listing extension, whether the command timed out or finished in time. Selecting the one-second deadline does not consume the extension when the listing completes before the ordinary deadline; work may continue and a later listing may select it again. A listing that completes at or after the ordinary deadline consumes it. No later Git command that can run a hook starts in that look, including from another helper read; commands that cannot run a hook remain subject to the ordinary deadline. Related helper reads share an explicit private allowance scope. In a Stop that looks at several trees, elapsed time in that listing is charged against the same absolute look deadline when DDF decides whether another tree may start: the remaining time is recomputed before every tree, and no new look starts with less than `LOOK_SHARE`. Only the final started look can therefore run beyond the look deadline. Process termination, listing launch and wait work, and scheduler delay are outside the nominal one-second listing deadline; the stop's four-second reserve is operational slack, not an enforced wall-clock bound. A later tree with no look time is counted as not reached and starts no Git or allowance.
  DDF refuses a Git minor newer than its audited configuration-hook event table before repository access. An operator may explicitly admit one exact newer minor. The admission does not disable any other control: DDF still refuses effective configuration-hook definitions and disables every event in its audited table.
  An operator-admitted newer Git minor is unaudited. It may add a hook-defining key, change the meaning of an event-disable setting, or add an event that can be inserted after DDF's configuration scan and before Git starts. DDF may then run a configuration hook despite the known-event controls. Do not use this admission where a repository writer is not trusted with the DDF process's account. Upgrade to a DDF release that audits the Git minor to restore the hook-free claim.
  The admission, asked of `git version` from `/` before the first repository-dependent Git
  command of each request (`deep_diff_forge_core::git_admission`): an exact stable upstream
  release below 2.54 is admitted (Git has no configuration hooks there); every 2.54.x is refused,
  with no override (configuration hooks with no event-wide switch); 2.55.x and 2.56.x are
  admitted; a newer minor is refused unless the process was started with
  `--allow-unaudited-git-minor MAJOR.MINOR` naming exactly it (one-shot `--git-*` reads, `rpc`,
  `mcp`, `daemon start`, `council` and, placed first, the direct comparison of two files take it;
  the hooks and `agent check` do not, and nothing
  from a repository, a request, an environment variable or a configuration file can set it): it
  is then admitted but unaudited; a pre-release, development, malformed, overflowed or
  control-bearing line is refused, and a version shown in words is sanitized and bounded. Apple's
  build (`git version X.Y.Z (Apple Git-N)` with a base below 2.54) is admitted only after a
  capability probe, once per process for its absolute executable and exact line: in two new
  scratch repositories outside every root, a filesystem `post-index-change` hook must run and the
  same canary defined as a configuration hook must not. It is a behaviorally checked legacy
  family, not source-audited Git: a vendor could implement a different configuration-hook path
  the probe does not exercise; the refusal of every static `hook.*.command` or `.event`
  definition still applies to it. Every other vendor build is refused. The selected Git
  executable and its truthful version are operator-trusted.
  A direct file-pair comparison also requires an admitted Git because DDF starts `git diff --no-index`. On the audited Git rows that command is non-event-capable and takes no repository configuration listing. An operator may place `--allow-unaudited-git-minor MAJOR.MINOR` before `--` or the two paths to admit exactly one newer minor with the stated unaudited-minor residual; the admission does not disable any other control.
  `agent verify-branch`, `agent doctor --gate` and `agent policy-accept` take that door listing
  after `git version` and the discovery (`git rev-parse`) and before the range, the ledger, the
  policy or a commit is read: a hook definition, a refused version, or a listing that is not in
  Git's form, is over its budget or cannot be had refuses with exit 3 and no document (lane
  CFGHOOK; members `verify_branch_lists_the_configuration_once_before_the_range_and_refuses_a_hook`,
  `verify_branch_refuses_a_listing_it_cannot_read`,
  `doctor_gate_and_policy_accept_list_the_configuration_before_the_policy`). The one discovery and
  its three results are held by `only_an_audited_whole_no_repository_message_is_no_repository_accepted`,
  `a_place_git_accepts_as_no_repository_reads_nothing_at_any_door`,
  `a_door_never_asks_again_after_its_discovery_found_no_repository`,
  `a_refused_discovery_reads_nothing_and_never_reads_as_no_repository` and
  `a_late_discovery_or_a_failed_listing_refuses_at_every_door`. DDF classifies `NoRepositoryAccepted` only when discovery exits 128, writes no standard output and, under `LC_ALL=C`, writes exactly one of the complete no-repository messages read in upstream Git's source for versions 2.26 through 2.56. Those bytes were observed on upstream Git 2.56.1 only; the Apple admission probe does not test them, and a different message refuses. Git older than 2.26 and a minor admitted only at process start are not classified as `NoRepositoryAccepted`.
  `doctor_gate_library_work_runs_only_in_the_repository_arm_inside_its_listings` checks that library work starts only in the Repository arm, from the top level the door found. Each library entry first resolves the top level, then lists the configuration before further non-layout work. The member checks refusal of a persistent definition there. It does not test detection of a repository replaced at the same path.
  A refused Git version or a configuration-hook definition found at the initial check puts the hook on HOLD before it runs a judge or records a session base or ledger state. Checking for a definition requires repository discovery and a configuration read. A hold first encountered during later work replaces the answer and leaves earlier work and records in place. For each Stop hook invocation that reaches DDF while the cause stands, DDF returns a blocking decision and records no pass. DDF does not control whether a client invokes another stop, caps retries or overrides repeated blocks. In the measured headless Claude Code 2.1.346 client, the client ended the turn after nine consecutive blocks; DDF recorded no pass and the configuration hook did not run. No shipped client halt response is enabled in 0.11.2. A non-shipping build was measured with Claude Code 2.1.346 headless: `continue:false` ended the turn with `stop_hook_prevented`, but the stop reason was observed only in the hook event and its display to an interactive operator was not verified. Therefore 0.11.2 continues to return a block on every Stop invocation that reaches DDF while the cause stands, subject to the client's own retry or override policy. Before the initial Git check, a resumed start without a recorded base can save a pending-resumption note even if the check then holds the hook (BASE-1). If DDF cannot verify the earlier base, it holds the resumption (KI-487).
  A hook definition first met during a hook's reading (one in a
  submodule's configuration, or one that appears after the hook's first look) holds that hook's
  answer the same way, with words that say a hook may already have run; what the hook recorded
  before it met it is not undone (by reading `hook_run.rs`: the hold replaces the hook's answer
  after the event).
  A `SessionStart` held at the initial Git check writes no session base or ledger record. For `resume`, `compact` or `clear` without a recorded base, DDF first tries to save a pending-resumption note in the user's state directory (`session-<hash>.resuming`). This requires no Git command. The note can survive an initial Git hold. The hook reports a failure to save it. In that case, make the state directory usable and retry the resumed start. A later hook cannot infer a resumption from evidence that was never saved.

  Until the session has a base, a hook that finds the note must resolve the resumption before relying on a new base. Where the note identifies the repository, working tree and original ledger history, DDF checks that history and restricts the lookup to starts eligible at the time. Later appends cannot move the selection forward. An unreadable or unrecognized note, a note without a usable history boundary, or a mismatch in the required history keeps the resumption held. Damage that could hide the applicable start cannot be ignored. If the note records a failed lookup, finding no earlier start does not release the hold. A Stop that reaches this check and cannot resolve it blocks and records no pass. A readable, intact history showing no earlier start for this working tree allows a session with a `begun` note to use the current `HEAD`. A `held` note requires the earlier start to be verified.

  This protection requires a note saved in the same supported state directory and a compatible build. It cannot cover a start that never ran, a failed publication, a different state directory, an older build that ignores the note or removal of the note by the same account. Failure to inspect the directory does not establish that the note is absent. If DDF cannot inspect the state directory to determine whether a pending-resumption note exists, it cannot safely establish the base to use. `PostToolUse` reports an initialization-state hold and `Stop` blocks and records no pass. This can also affect a new session. Restore access to the state directory and retry.

  When the initial hold leaves neither a recorded base nor a pending-resumption note, DDF can lose the distinction between that start and a missing start hook (BASE-1). Without other evidence of the start, a later unheld hook can record the project and the then-current base with `by_start` false. Work already present then lies outside this session's range. The hook reports the gap. The project ledger may independently identify commits still due for judgement. A repository writer who can introduce a hold, make commits and remove the hold can therefore move the unprotected session's base forward. Resolve the hold before starting a fresh session. That session does not recover the earlier range.
- **A file pair is compared through Git, outside any repository (since 0.6.0).**
  `deep-diff-forge <old> <new>` refuses a path that is itself a symbolic link, a directory or a
  special file, and two files over the 64 MiB budget, then runs `git diff --no-index` with the
  acquisition's fixed argv and environment, from `/`, with `core.attributesFile=/dev/null`,
  `GIT_ATTR_NOSYSTEM=1`, `core.autocrlf=false`, `--no-ext-diff` and `--no-textconv`
  (`deep_diff_forge_patch::diff_files`), so neither a repository around the files nor the user's
  attributes chooses a filter or changes the bytes (`cli/tests/file_pair.rs`). The check and
  Git's read are separate steps: a writer racing them can change what is compared, so compare
  files you control. A file that vanishes in between is an error, never "unchanged".
- **Tags before v0.6.0 are not signed.** v0.6.0 and later are SSH-signed and verify with
  `git -c gpg.ssh.allowedSignersFile=.github/allowed_signers tag -v vX.Y.Z`
  ([release](docs/RELEASE_AND_PUBLICATION.md#signed-tags)). `v0.2.0` to `v0.5.0` are unsigned
  annotated tags and `v0.1.0` a lightweight tag. A tag ruleset makes every tag immutable, and
  the checksums and build provenance identify the artifacts.
- **Repository reads are opt-in (`review.change`).** The daemon, `rpc` and `mcp`
  read Git only for a repository whose canonical path and Git top level are both
  under a root the operator named with `--allow-repo`, and so must its Git directory and common
  directory (a `.git` file cannot point outside); a repository whose object store borrows
  another's (`objects/info/alternates`) is refused. Without a root they read none.
  Since 0.11.2, before the first Git command that reads content, the server looks at the
  repository's directories by `lstat`, following no link: the working tree's `.git` must be a
  directory or a file, and every entry under the Git directory and the common directory a
  directory, a regular file or a socket; nothing is passed by name. A symbolic link, a
  FIFO or a device there (as `git-new-workdir` makes, also when every link leads under the
  root), and a `reftable/tables.list` entry (refused with "the repository's Git directory contains a reftable/tables.list entry, which this server does not inspect"; a regular file or an empty directory named `reftable` is an entry like any other), refuse the repository with one sentence that names only the path as sent, and the look comes before the
  alternates test, so which sentence a client gets does not depend on a file outside the roots.
  A socket is let through: it cannot be opened as a file, and Git's file-system monitor is switched off; a socket at an unused path did not affect the measured answers; at a path Git reads, the Git operation can fail. A look past 1,000,000 entries (250,000 before lane STREAM) or 24 levels refuses too ("the repository's Git directory could not be looked through within this server's bounds (its entries, their depth, the time limit, or an entry that cannot be read)"). Every entry under the Git directory counts, a Git LFS object store under `.git/lfs` among them (measured with git-lfs 3.8.1: one entry per object and at most 65,792 fan-out directories): about 934,000 LFS objects in a packed repository (935,000 were 1,000,839 entries), about 467,000 while a large commit's objects are still loose (computed from those counts). After adding and committing 190,000 LFS files with automatic GC disabled, the loose Git objects tree contained 190,457 entries. `git gc` (a 5,000-file `git add` at the bound: 1,001,255 entries refused, 995,999 after it, answered) and, for LFS, `git lfs prune` (LFS objects of a commit ten days old replaced in a newer one: 1,001,009 entries refused, 997,019 after it, answered) can bring a repository back under the entry limit if enough loose Git objects can be packed or enough old local LFS objects are eligible for pruning. Every remaining entry still counts. In three warm-cache staged reads at exactly 1,000,000 entries, the full requests took 0.88–0.91 s and the server process peaked at 7,260–7,384 KiB. A look also refuses past the Git time limit: the deadline is checked on entry, every 1,024 entries and before
  the answer, so the look refuses at a checkpoint, and one file-system call can itself outlast
  the deadline (`look_inside`, tests
  `links_inside_the_git_directory_to_another_repository_are_refused`,
  `each_link_fifo_or_device_git_reads_is_refused`,
  `what_the_look_passes_and_which_sentence_comes_first`). The look covers the repository's own Git directories in every selection (it opens and lists
  the directories under them, an absorbed submodule's among them) and, before a working-tree
  read, the Git directory of each submodule with a `.git` entry (since C2.8). Only a
  working-tree read reads a submodule's HEAD, and a working-tree answer can carry the changed
  submodule's HEAD (0.9.0 to 0.11.1 put an outside HEAD's commit id in one, measured). A submodule Git directory this server cannot verify (outside the allowed roots, reached through a symbolic link above the gitlink's entry, named by a `.git` entry in a form it does not read as Git reads it, holding a symbolic link, a FIFO or a device, or not looked through within its bounds) refuses the working-tree read. A gitlink is told by its mode's type bits, whatever its other bits, as Git decides it (since lane STREAM); a regular file or a symbolic link of the index whose working-tree entry has become a directory, with no symbolic link on the way to it, is looked at as a submodule too; an index entry of any other type refuses the working-tree read (0.11.1 and the earlier commits of 0.11.2 put an outside HEAD's commit id in a working-tree answer through a gitlink of mode 160755 and through a tracked file replaced by such a directory, measured). An index entry marked assume-unchanged or skip-worktree is looked at too, although Git's working-tree comparison does not examine it: where such an entry's working-tree path is a directory whose `.git` leads outside the roots or cannot be verified, the read is refused (0.11.1 answered). A gitlink whose working-tree entry is a regular file or a symbolic link, or lies under a regular file, is not looked at (since C2.8b). Git can open a regular file that replaced the entry and include its contents in the diff; it does not descend into that file as a submodule. For a symbolic link at the entry Git reads the link's text and nothing through the link. Where a regular file stands above the entry, a read with untracked files can read that file as an untracked file. Measured with Git 2.56.1 (a dynamically linked build; file accesses observed through its C library and a kernel watch on the outside directories). These entry-type decisions describe the tree as it stood when it was looked at (L3b). A working-tree review is refused when a submodule Git directory that requires a separate walk contains a reftable/tables.list entry. An absorbed submodule under an already walked directory can be answered. Staged and range skip the submodule-specific check. Their initial repository walk can enumerate an absorbed submodule's Git directory and can refuse the request. In the measured cases these selections did not open the submodule's HEAD. A working-tree read lists the whole index (`git ls-files --stage`) as a stream (since lane STREAM; before, a listing over 64 MiB was refused, "Git output exceeds the 67108864-byte budget"); a record over 64 MiB or not in the form Git writes, or more kept than a cap below, refuses the read. The reader holds one record of at most 64 MiB at a time. The front-coded paths selected for the submodule look are separately capped at 64 MiB, and the tracked-directory tree is capped at 64 MiB by its names/nodes/slots accounting. Transient buffers, allocator capacity and the directory-type cache are additional bounded memory. The selected paths include gitlinks and regular-file or symlink index entries whose working-tree entries Git will examine as directories, and such entries marked assume-unchanged or skip-worktree, which Git does not examine. These are the layouts enumerated (threat
  table, L2b): a hard link (L2c), a path replaced after the look (L3b), files the configuration
  names outside the root (L2a) and layouts not enumerated stay open until Git is confined.
  A `repo` that does not resolve to a path under a root gets one answer whatever the cause,
  naming only the path as sent, and a repository refused for a directory Git resolved outside the
  roots is named by that path and the kind of directory, not by the path Git resolved (0.11.1
  gave the errno and the resolved path); a `repo` with a `..` component gets the one answer
  before anything is resolved. Since 0.11.2 a root is the directory its path named when the
  server started: a request under a root that was removed and made again, renamed or replaced
  by a link since is refused (register KI-027; 0.11.1 compared roots by path at every call, and
  its `mcp` resolved them again at every call, so a root replaced by a link to a directory
  outside every root read that directory, measured); a root replaced while a call runs is not
  seen (L3b). Since 0.11.2 Git looks for the repository no higher than the
  widest root that holds the path asked for (`GIT_CEILING_DIRECTORIES` set to the directory
  above that root, the server's own ceiling kept after it), and it is found once: every Git
  command of the acquisition is given the Git directory and the top level that were checked
  (`GIT_DIR`, `GIT_WORK_TREE`), and none finds the repository again from the path asked for
  (`a_repository_is_found_once_and_no_higher_than_its_root`). A repository above the root was
  found and refused with words that told a client the directory above the root is one; it is not
  found now. A root whose parent directory's path holds a `:` is refused with words: Git's
  ceiling list reads `:` as a separator, and such an entry stops nothing (measured with Git
  2.56.1). The checked directories are paths: what stands at them when Git opens them is read
  (threat table, L3b). No answer repeats Git's words: a failing Git command is named with
  its exit status, and a repository whose directories Git cannot name gets one sentence. An
  untracked link to a directory is refused before `git diff --no-index` is run on that entry (DDF queries the target's file type).
  Before any Git command that compares content, a listing of the selection with no patch and no
  rename or copy detection names every path the read compares (measured with Git 2.56.1: it
  opens no `.gitattributes` behind a link, where the diff and a listing that detects renames
  do), and every directory on the way to each, from the working tree's top, is looked at by
  `lstat`: a symbolic link that resolves outside the roots, or does not resolve, refuses the read
  with one sentence naming the path as sent; a directory that cannot be looked at (a path of
  4,096 bytes or more by its absolute name, where Git names it relative to the top, among them),
  or the time limit, refuses it as not looked at. With untracked files each untracked path is looked at the
  same way. Git opens `<directory>/.gitattributes` through a link on the way to a path it
  compares, in every selection, also where the link is the working tree's and the path history's;
  0.11.1 read an outside file there (it changed labels, hunk sections and order) and a FIFO there
  held the read (lane C2.10, `a_link_on_the_way_to_a_compared_path_refuses_every_selection`).
  With untracked files, a listed untracked symbolic link that resolves to a FIFO refuses the
  read; a listed path that is found to be a FIFO when its type is looked at also refuses: Git
  2.56.1 reads such a path as a pipe (`diff-no-index.c`), and 0.11.1 put what a writer sent into
  a FIFO outside the roots in an answer, as an added file (measured). A FIFO already present in
  the work tree is not listed by Git and is absent from the answer; it is not opened. A link to
  anything else (a regular file, a device, a socket, nothing) is read by `readlink` and shown as
  its own text, except a link to a directory, which is refused as before
  (`an_untracked_link_is_never_read_through`). A listed entry whose type cannot be read (its
  `lstat`, or a link's `stat`, fails otherwise than by finding nothing there, as for a name of
  4,096 bytes or more by its absolute path) refuses the read as not looked at
  (`an_untracked_entry_whose_type_cannot_be_read_is_refused_not_given_to_git`). On macOS the
  system's bound on a path is 1,024 bytes, so there each of these looks (a directory on the way,
  an untracked entry and its link's target, and the walk's directories and `.git` entries below)
  refuses a name of 1,024 bytes or more by its absolute path as not looked at, where Linux
  answers up to 4,095 bytes and Git can still read the entry by its shorter relative name (lane
  MAC2; the members of `a_name_past_the_bound_by_its_absolute_path_is_not_looked_at_and_refuses`
  run there at that bound).
  With untracked files, `git ls-files --others` looks at the `.git` of every untracked directory
  it does not ignore as a nested repository, through a `.git` file or a link that leads outside
  the roots too (Git 2.56.1 `dir.c` `treat_directory`; no option turns it off): 0.11.1 read an
  outside `HEAD` that way, a FIFO there held the read, and the answer told whether the outside
  directory was a repository (measured). Before that listing, this server walks the directories
  Git's untracked listing probes, and the tracked directories on the way, never through a link: a
  directory of a tracked path is entered, a gitlink is not, and any other directory is asked of
  one `git check-ignore --no-index --stdin` (each path written as `./<path>`, so a name beginning
  with `:` is not read as pathspec magic): an ignored untracked directory is skipped, as the
  listing neither probes nor enters it (the walk still enters a directory on the way to a tracked
  path); any other has its `.git` looked at and refuses the read
  where it, the Git directory it names, that directory's `commondir`, `objects` or `refs` lead
  outside the roots or do not resolve, where its `HEAD` is neither a regular file nor a link, or
  where its `commondir` is not a regular file (a link to a file inside the same Git directory
  among them, which Git reads and this server does not read through: "make it a regular file,
  ignore that directory, or review without untracked files"). A nested `HEAD` is read as Git
  2.56.1's `validate_headref` reads it, and whenever the server cannot establish that Git takes a
  directory for a repository it enters it (entering is the safe direction: a directory entered is
  looked at, one skipped is trusted to be skipped by Git too). Three measurements, each on its own
  fixture: the directories looked at were those Git's listing probes on an ordinary tree, on one
  with a 300,000-file ignored tree (which costs one question), and on one with a directory named
  `:n`. A directory the walk cannot open passes only where Git, opening it by its relative name
  as the same user, cannot either (it is gone, or its own permission denies the reading); any
  other error, a walk that enters more than 250,000 directories (ignored untracked ones are not
  entered and are bounded by the time limit only), the time limit, or a `check-ignore` that fails
  or reports a matching pattern longer than 64 KiB refuses the
  read as not looked at (`an_untracked_nested_git_directory_that_leads_outside_is_refused`,
  `what_the_look_at_nested_git_directories_lets_through_is_answered_as_before`,
  `a_directory_the_walk_cannot_open_is_refused_unless_git_cannot_open_it_either`,
  `a_nested_head_is_read_as_git_reads_it_and_a_doubt_enters_the_directory`). An unignored
  untracked directory whose metadata cannot be inspected can refuse the whole read. Ignore that
  directory, review tracked changes only, or restore the intended search permissions.
  The roots are an operator decision: any client of that daemon or MCP server can
  read every change under them. DDF does not stage content or update refs during acquisition.
  Stated: Git can refresh cached stat data for a working-tree read (the index, when a tracked
  file's time changed and its content did not, as a plain `git diff` does; it takes
  `index.lock` for that moment, so a Git command of the user's at the same instant can fail on
  the lock). With a split index, staged reads and untracked listings can also update the shared
  index file's modification time, and a refresh then also writes `sharedindex.*` files
  (measured with Git 2.56.1; threat table, L2d).
  With a sparse index, a `working_tree` read of `review_change` over RPC, MCP or the daemon socket
  runs `git ls-files --stage`. In the measured cases, with and without untracked files requested,
  that listing updated existing tree objects' modification times in all three sparse states and
  wrote a new tree object under `.git/objects` in the state with a modified tracked file, a staged
  new file and an untracked file. The CLI's `--git-working-tree` made no such stage listing or
  object-store write in those cases. These measurements used Git 2.56.1 on Linux at the lane base
  (`ce91a2b4`) and on the 0.11.2 candidate (`w112DEPS3-1`); 0.11.1, macOS and other Git versions
  were not measured (L2d, KI-412).
  Stated: the server checks a repository once, before Git reads it: where it lies, and which
  filters its configuration defines. A process that can write under an allowed root while a
  call runs can change what Git then reads: a filter written into the repository's
  configuration after that listing runs (measured), and a checked path replaced by a link is
  read, the answer naming the path under the root (measured: a repository outside the roots was
  returned). For one user's own processes that is nothing new; for a client or an agent
  confined to the root while the server is not, it is a way out of that confinement: do not
  allow a root that a process you trust less than the server can write (threat table, L3a, L3b,
  L5a). A file under a root is
  in scope by its name there, whatever other names it has: an untracked hard link to a file
  that also has a name outside the roots is read (measured; threat table, L2c;
  `an_untracked_hard_link_to_a_file_outside_the_roots_is_read_as_stated`).
- **Closed in 0.4.0: two `daemon start`s cannot race.** Before, between
  `remove_stale_socket`'s probe and the bind, a second start could remove the
  first's fresh socket and bind its own, leaving the first running but
  unreachable. Each start now takes a non-blocking exclusive `flock` on
  `<socket>.lock` (opened without following symlinks, a regular file owned by
  the effective user) before the probe and holds it until the daemon has exited
  and removed its socket. A start that finds the lock held exits 6.
- **Closed in 0.4.0: macOS tests did not run on pull requests.** The `macos`
  CI job now runs on every event, each pull request included, and `macOS tests`
  is a required check.
- **Closed on Linux 2026-10-31, open on macOS: the TUI's live terminal path was untested.**
  The event loop and terminal restore are driven by scripted input (keys, bursts, resizes,
  mouse, failing or ending input, a panic) in `crates/deep-diff-forge-tui/src/run.rs`, and
  `cli/tests/review_tty.rs` runs bare `review` in a pseudo-terminal (Python's `pty`): alternate
  screen and mouse capture on, the cockpit drawn, `q` exits 0, both restored. Measured on
  Linux. On macOS, crossterm's default key reader cannot wait on `/dev/tty` (kqueue refuses
  it, crossterm-rs/crossterm#500), and `review` reads keys there because its patch is on
  stdin, so the tui crate turns on crossterm's `use-dev-tty` reader for macOS only. Measured:
  crossterm 0.29.0 with that feature type-checks for `aarch64-apple-darwin` (the whole
  workspace cannot be cross-checked here: tree-sitter's C build needs the macOS SDK), and the
  same reader passes the pty test on Linux with the feature turned on for that run.
  Interactive `review` on macOS stays open until the `macOS tests` job is seen passing it.
- **A binary section that deletes, creates or renames a file is shown as `binary_changed`
  (G3 of the v0.8.3 rescore, medium; open in 0.8.4).** A deletion, creation or rename with a
  binary line has status `binary_changed` in every view. From 0.8.4 the ranking gives a binary
  section with a `new file mode` or `deleted file mode` header the `new_file` or `deleted_file`
  signal with its weight (the names on the binary line are not read for it); elsewhere the
  deletion or creation is visible only as the raw `deleted file mode` or `new file mode` line in
  the full JSON's metadata.
- **Two hunks can share an address.** A section that creates a file followed by a change in
  place with an identical hunk gives two hunks one address, in v0.8.3 and in 0.8.4.
- **A corrupt binary body (F1 of the v0.8.2 rescore, medium; still open in v0.8.3 and 0.8.4).**
  Git stops at a `GIT binary patch` body that does not inflate and exits 0, applying only the
  sections before it, while DDF, which checks the body's line grammar only, shows every section
  as changed: nothing unreviewed is written, but reviewed changes do not land.
  Since 0.10.0 a body Git calls corrupt for its hunk structure or its base85 is refused (exit
  4, S3.6); one whose data does not inflate is still read, the stated deflate limit.
- **The review council trial is undesigned.** The council is used on this
  repository; no controlled trial of its review quality exists.

- Resource caps limit individual operations and retained state; they are not a
  CPU or process sandbox. The hooks' files of ended sessions are not removed: the state
  directory grows with sessions. A permitted local client can hold all eight data slots of
  the daemon for as long as it keeps sending requests, and hostile syntax input still consumes
  bounded compute.
- Owner-only permissions do not protect against another compromised process
  running as the same OS user, including one that replaces an existing socket
  path; nor do they protect against a compromised kernel or administrator.
- Tree-sitter parsers and transitive dependencies can contain native or `unsafe`
  implementation code even though first-party crates forbid it.
- Pseudonymous file identifiers can be guessed from a small candidate set.
- The project does not claim isolation suitable for hosting unrelated tenants,
  cryptographic secrecy for review content, or safe display by downstream tools
  that bypass its rendering APIs.
- The project's ledger (`.git/deep-diff-forge/ledger.jsonl`) is written with the user's
  permissions, the agent's included: a record is evidence of a stop, not proof, and
  `agent verify-branch` run where the agent can write is advice; the pull request's judge is
  the boundary.
- The hooks' frontier of judged commits (0.11.0) is that ledger's `baseline`, `start` and
  stop records: evidence kept where the agent can write. An agent that removes or edits the
  ledger is judged at its stops as before 0.11.0 (its own session's commits only), and a
  stop whose session state cannot be used then judges the tree under the policy at `HEAD`,
  which a commit of the session can have loosened. Neither is a boundary; the pull request's
  judge reads the policy at the base.
- From 0.11.1 the hooks judge every unit under the project's accepted policy too: the policy
  file at the commit the ledger first recorded, where it differs from the one at the session's
  base. After this, where the project's ledger first recorded a commit that has the policy file, a
  policy edit that is merely committed does not judge anything, in the session that makes it or
  after it. A deliberate act by a process of the same user can still
  change what the hooks judge by: a rewritten or removed ledger, or a changed settings file
  together with a removed ledger. The criteria of the 0.11.1 security review read as follows:
  U2 is **not met** against its named attacker; with the ledger intact and no act on it, a
  policy edit that is committed cannot make a stop judge less, and a required run of the judge
  that is missing is UNJUDGED. U3 is **not met**: `agent verify-branch` reads evidence the same
  user can write. The pull request's judge, under the target branch's policy, is the boundary.
- From 0.11.1 the accepted policy changes only by an acceptance record of the project's policy
  record (`deep-diff-forge/policy.jsonl` beside the ledger), which `agent policy-accept` appends
  after the new digest is given on standard input (a terminal, or a pipe with
  `--yes-from-pipe`), and which the hooks apply as a compare-and-swap; the same
  file binds the policy name the hooks are given on first use. It is a local convention, not
  authentication: any process running as this user can run the command or write the file. The
  file joins the list of deliberate same-user acts, as does the project's lock file
  (`project.lock`: made a directory, a FIFO or a link, every stop that the policy would pass says
  UNJUDGED with the cause, never a pass, and so on a file system without file locks; `agent
  doctor`'s link `policy_accepted` says not ready and why, where 0.11.1 said "ready"; it looks at
  what stands at that name, and a lock file that is not there yet is not tested for whether a stop
  could make it): writing the policy record (an acceptance record written by
  hand that applies takes effect as one the command appended), removing it (the policy of
  the ledger's first record is accepted again, which is never below 0.11.0, since the policy at
  the session's base is still judged by), or truncating it inside a record (the cut line is
  passed over and the doctor names it; the accepted policy goes back to the one before that
  record, and an acceptance chained on it no longer applies). A ledger grown past the 64 MiB its
  readers read (a session's own commits and stops can do it) leaves the accepted policy unknown:
  no change passes in the project until a person deals with the file, a way to deny the hooks'
  service but never a way to pass. A record that cannot be read whole, a binding the
  ledger disagrees with, and a hook given another policy name than the bound one pass nothing;
  a stop whose accepted policy changed while it judged records no `pass`. The pull request's
  judge, under the target branch's policy, is the authority.

## Hardening provenance

The current posture follows these review cycles:

- **S1008412** — eight-dimension STRIDE audit and Trojan-Source/bidi defence.
- **S1008443** — patch-truth, daemon fail-closed behavior, bounded sessions, and
  CI/release supply-chain review.
- **S1008452** — unified JSON/JSONL escaping and C1/DEL coverage.
- **SOL-1 (2026-09-04)** — removed advisory waivers; bounded daemon concurrency,
  deadlines, and aggregate memory; added inode-safe local storage and receipt
  privacy; and closed non-tag release publication. Full tests, strict lint/docs,
  fuzz compilation, RustSec/cargo-deny, privacy probing, and hostile daemon soak
  passed at completion.
- **Review council r4–r18 (2026-10-25 to 2026-10-26)** — council evidence
  gates run on a sealed snapshot in a Podman sandbox (image by ID,
  no network except dependency vendoring, read-only root and source, no
  capabilities, `no-new-privileges`, the operator's own uid); a 12-probe
  planted-breach suite runs in CI on GitHub-hosted runners; the diff-scoped
  mutation gate ignores the candidate's cargo-mutants config, and an exemption
  oracle refuses code hidden from mutation by anything but `#[cfg(test)]`.
  Threat model, controls and residual risks:
  [`docs/REVIEW_COUNCIL.md`](docs/REVIEW_COUNCIL.md#gate-sandbox). Evidence:
  [`EVIDENCE.md`](EVIDENCE.md#review-council-and-ci-2026-10-26).

### Fixed on 2026-10-28

PRs #21 to #23, released in `v0.3.0` (2026-10-29):

- text change hidden after a `GIT binary patch` body (strict base85 grammar, else
  exit 4);
- gate containers ran as `0:0` on hosts without `/proc` (now `geteuid`/`getegid`);
- quadratic patch-metadata parsing (1M lines: 139 s before, 0.20 s after,
  measured);
- a second `daemon start` orphaned the first (now refused with `AddrInUse`);
- the server sent responses over the 80 MiB cap (now `RESOURCE_EXHAUSTED`);
- macOS `SO_RCVTIMEO` EINVAL after a peer disconnect.

Status of the 2026-10-26 open items, as of 2026-10-28 (history; the server's tools now are
under [Scope and trust boundaries](#scope-and-trust-boundaries)): the MCP server shipped
read-only (tools `review_patch`, `rank_patch`, `explain_exit_code`,
`exit_code_registry`; no write tool); CI is pinned to `ubuntu-26.04` and the
rootless-Podman step was re-measured there on 2026-10-27; the pinned actions
are Node 24 builds.

Open security-relevant work (2026-10-26, kept as written): council r18 triage; an MCP server
(slice D) must stay read-only by default with each write tool opt-in; the
`ubuntu-latest` move to Ubuntu 26 needs the rootless-Podman CI step
re-measured; and Node 20 actions are deprecated.
