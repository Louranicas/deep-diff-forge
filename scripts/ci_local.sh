#!/usr/bin/env bash
# Anchor B-07: the local replica of the gate jobs of .github/workflows/ci.yml (secrets, msrv, gate,
# supply-chain). `just ci` runs it. Each step's label is the exact name of the CI step it
# replicates, with ` :: <part>` where one CI step runs several commands; the test
# crates/deep-diff-forge-cli/tests/ci_replica.rs fails when a CI step has no replica step or a
# label names no CI step. Prints PASS/FAIL per step with its time, and what it skipped
# (scripts/gate_steps.sh, which runs the steps), and writes a JSON receipt of the gate: the
# commit, each step's name, status, seconds and skip reason. Its path is printed (`receipt: `);
# DDF_GATE_RECEIPT names another; by default it is beside the gate's scratch directory. What the test
# step judged (its two passes' whole output with the hook tests' attempt records, and the checker's
# answer; scripts/test_step.sh) is kept too, of a gate that passes and of one that fails: in
# `<scratch's name>.test-evidence` in $DDF_GATE_KEEP, by default beside the scratch directory. The
# receipt names it with its digest, and a gate whose evidence is not whole, or not of the commit the
# gate began on, fails: that is one failure beside the steps', in the receipt and in the last lines.
# Step records that are not whole are another.
# Steps only this machine's gate runs (GitHub is a mirror; its workflow is not changed for them)
# are listed in LOCAL_ONLY in ci_replica.rs. A step that skips work says so in one form, a line
# `skipped: <why>` of its output, which its PASS line carries. check_glibc_floor.sh is not a step
# of its own: the test step runs it on the test binary (crate_edges.rs), the release-script
# self-test on the release binary.
# Two modes. Per commit (the default) the test step runs the generated differential's 8 fixed
# seeds (scripts/test_step.sh), and the release-script self-test runs only when a file it
# exercises differs from the last release tag (release_self_test_why, below); a step not run is a
# line `SKIP <name>`, recorded as SKIP in the receipt and counted apart from PASS and FAIL in the
# line `steps passed: …`. DDF_GATE_FULL=1, which the owner's release tool sets, runs every step
# in full (the differential's seeds 1 to 64), and there the council's real-Podman step does not
# skip: without Podman, the gate image or a credential file it fails, with the same reason a
# per-commit gate's SKIP line gives. The gate's second line says which mode ran.
# The test step runs under a temp directory as long and as indirect as macOS's (P3 of 0.11.1), made
# by scripts/long_tmpdir.sh in the gate's scratch directory: under /tmp the product's bounds met no
# long path, and tests that fail on macOS passed here. The other steps keep the gate's TMPDIR.
# Exit status: 0 only if no step failed (every step passed or was skipped as above), 1 if any
# failed, 2 if the toolchain is missing or the long temp directory cannot be made.
# Usage: scripts/ci_local.sh [--sbom-gate] [<checkout>]   (default: the current directory;
#   --sbom-gate runs the SBOM step alone, for test_release_local.sh)
sbom_only=
if [ "${1:-}" = --sbom-gate ]; then sbom_only=1; shift; fi
here=$(cd "$(dirname "$0")" && pwd) || exit 2
cd "${1:-.}" || exit 2
# The gate's own scratch directory: no step writes into the checkout.
scratch=$(mktemp -d "${TMPDIR:-/var/tmp}/ci-local.XXXXXX") || exit 2
trap 'rm -rf -- "$scratch"' EXIT
trap 'exit 143' INT TERM HUP
unset CARGO_TARGET_DIR
command -v cargo >/dev/null || { echo "ci_local.sh: no cargo on PATH" >&2; exit 2; }
# Every step runs on the toolchain ci.yml pins for these jobs, not the floating rustup default, so
# a `rustup update` cannot make PASS here differ from CI (ci_replica.rs checks the two agree); the
# MSRV step's `cargo +1.88.0` overrides it.
toolchain=1.99.1
for tool in cargo rustfmt cargo-clippy; do
  rustup which --toolchain "$toolchain" "$tool" >/dev/null 2>&1 || {
    echo "ci_local.sh: Rust $toolchain with rustfmt and clippy is missing" \
      "(rustup toolchain install $toolchain --component rustfmt,clippy)" >&2
    exit 2
  }
done
export RUSTUP_TOOLCHAIN="$toolchain"
gitleaks=$(command -v gitleaks || echo "$HOME/.local/bin/gitleaks")
gate_steps="$scratch/steps.tsv"
. "$here/gate_steps.sh" || exit 2
# The SBOM is generated into the scratch directory (the generator's OUTPUT redirected) and compared
# with the committed one: sbom.spdx.json in the checkout is never written, however the step ends.
sbom_gate() {
  python3 -P -E - "$scratch/sbom.spdx.json" <<'PY'
import importlib.util, pathlib, re, subprocess, sys
spec = importlib.util.spec_from_file_location("gen", "scripts/security/generate_spdx_sbom.py")
gen = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gen)
class Scratch(pathlib.Path):
    def relative_to(self, *other, **kw):  # the generator prints OUTPUT relative to the checkout
        return self
gen.OUTPUT = Scratch(sys.argv[1])
gen.main()
s = lambda t: re.sub(r'"created":\s*"[^"]*"', '"created": "<x>"', t)
committed = subprocess.check_output(["git", "show", "HEAD:sbom.spdx.json"], text=True)
sys.exit(0 if s(gen.OUTPUT.read_text()) == s(committed) else 1)
PY
}
if [ -n "$sbom_only" ]; then sbom_gate && echo "the SBOM matches HEAD's"; exit; fi
# The council's planted-breach suite against the real gate sandbox (KI-157). It needs Podman and the
# gate image built from review-policy/sandbox/Containerfile (the tag its build line names, or
# DDF_COUNCIL_GATE_IMAGE), and the two credential files whose refused reads it measures; where one
# is missing, council_sandbox_ready sets cs_skip and the step is a SKIP line saying why (the gate then
# proves nothing about the real sandbox), or, in full mode, a FAIL with that reason. Inside a toolbox Podman is the host's, reached through
# flatpak-spawn, which passes no environment of its own accord: the wrapper forwards the proxy
# variables and CONTAINERS_CONF_OVERRIDE, so the suite's caller environment reaches Podman as a host
# caller's would (its environment probes have positive controls).
council_sandbox_ready() {
  cs_skip= cs_rt= cs_img=${DDF_COUNCIL_GATE_IMAGE:-$(sed -n 's/.* -t \(localhost\/ddf-council-gate:[^ ]*\) .*/\1/p' review-policy/sandbox/Containerfile)}
  if [ -n "${DDF_COUNCIL_PODMAN:-}" ]; then cs_rt=$DDF_COUNCIL_PODMAN
  elif command -v podman >/dev/null; then cs_rt=podman
  elif command -v flatpak-spawn >/dev/null && flatpak-spawn --host podman --version >/dev/null 2>&1 </dev/null; then
    cs_rt="$scratch/podman-host"
    cat >"$cs_rt" <<'SH'
#!/bin/sh
set -- podman "$@"
for v in HTTP_PROXY HTTPS_PROXY NO_PROXY ALL_PROXY FTP_PROXY http_proxy https_proxy no_proxy all_proxy ftp_proxy CONTAINERS_CONF_OVERRIDE; do
  if printenv "$v" >/dev/null; then set -- "--env=$v=$(printenv "$v")" "$@"; fi
done
exec flatpak-spawn --host "$@"
SH
    chmod 700 "$cs_rt"
  else
    cs_skip="no podman here; the council's real-sandbox suite did not run"; return
  fi
  $cs_rt image exists "$cs_img" </dev/null || { cs_skip="gate image $cs_img is not present (podman build, review-policy/sandbox/Containerfile); the council's real-sandbox suite did not run"; return; }
  for f in "$HOME/.codex/auth.json" "$HOME/.claude/.credentials.json"; do
    [ -r "$f" ] || { cs_skip="$f is not readable, so the credential probes would be vacuous; the council's real-sandbox suite did not run"; return; }
  done
}
council_sandbox() {
  local out rc
  out=$(DDF_COUNCIL_SANDBOX_IT=1 DDF_COUNCIL_PODMAN="$cs_rt" DDF_COUNCIL_GATE_IMAGE="$cs_img" cargo test --locked \
    -p deep-diff-forge-cli --test council_sandbox -- --ignored --exact real_sandbox_refuses_planted_breaches 2>&1)
  rc=$?
  printf '%s\n' "$out" | grep -E '^(test |test result)'
  [ $rc -eq 0 ] && printf '%s\n' "$out" | grep -q '^test result: ok. 1 passed; 0 failed' || { printf '%s\n' "$out" | tail -40; return 1; }
  echo "council sandbox on $($cs_rt --version </dev/null), image $($cs_rt image inspect --format '{{.Id}}' "$cs_img" </dev/null | cut -c1-12)"
}
# The step: run the suite, or, where it cannot run, a SKIP line with the reason; in full mode
# (DDF_GATE_FULL=1, the owner's release run) that is a failure with the reason instead.
council_sandbox_step() {
  council_sandbox_ready
  if [ -z "$cs_skip" ]; then
    step "council sandbox planted breaches (real Podman)" council_sandbox
  elif [ "${DDF_GATE_FULL:-}" = 1 ]; then
    step "council sandbox planted breaches (real Podman)" council_sandbox_missing
  else
    skip_step "council sandbox planted breaches (real Podman)" "$cs_skip"
  fi
}
council_sandbox_missing() {
  echo "full mode (DDF_GATE_FULL=1) runs the council's real-Podman suite, and it cannot run: $cs_skip"
  return 1
}
# Whether the release-script self-test (scripts/test_release_local.sh: two release builds and
# their checks, about 170 s) runs in a gate per commit: it prints why, and exits 3 to skip it, 0
# (or anything else) to run it. It runs when a file the self-test exercises differs from the last
# release tag that `git describe` finds: the release tool and what it runs (release_local.sh,
# package_release.py, check_glibc_floor.sh, verify_release_tag.sh, the SBOM generator), the
# self-test, the part of this script that --sbom-gate runs (to its exit, less whole-line
# comments) and gate_steps.sh, which that part sources, the smoke's input
# fixtures/patch/basic.patch, the build's configuration (Cargo.toml, Cargo.lock and a crate's
# Cargo.toml beyond the workspace's version and the dev and test profiles; a crate's build.rs;
# .cargo/; rust-toolchain) and a crate's source given a line with env!. Other changes to the
# product's source are found at the release, where the release tool runs this gate with
# DDF_GATE_FULL=1 and itself refuses an unreproducible build or a manifest member with no value.
# No reachable tag (a clone without tags) or any failure to compare runs it. With an argument,
# the commit is compared instead of the working tree.
release_self_test_why() {
  python3 -P -E - "$@" <<'PY'
import os, re, subprocess, sys

SCRIPTS = {
    "scripts/test_release_local.sh", "scripts/release_local.sh", "scripts/package_release.py",
    "scripts/check_glibc_floor.sh", "scripts/verify_release_tag.sh",
    "scripts/security/generate_spdx_sbom.py", "scripts/gate_steps.sh", "fixtures/patch/basic.patch",
}
BUILD = re.compile(r"crates/[^/]+/build\.rs|\.cargo/.*|rust-toolchain(\.toml)?")
MANIFESTS = re.compile(r"Cargo\.toml|Cargo\.lock|crates/[^/]+/Cargo\.toml")
SOURCE = re.compile(r"crates/[^/]+/src/.*\.rs")


def run(why):
    print(why)
    sys.exit(0)


def git(*args):
    return subprocess.run(["git", *args], capture_output=True, check=True).stdout


def main():
    commit = sys.argv[1] if len(sys.argv) > 1 and sys.argv[1] else None
    try:
        tag = git("describe", "--tags", "--abbrev=0", "--match", "v[0-9]*", commit or "HEAD").decode().strip()
    except (OSError, subprocess.CalledProcessError):
        run("no release tag is reachable from HEAD (git describe failed)")
    if not tag:
        run("no release tag is reachable from HEAD")
    against = [commit] if commit else []
    names = [n for n in git("diff", "--name-only", "-z", "--no-renames", tag, *against, "--").decode().split("\0") if n]
    untracked = set()
    if not commit:
        untracked = {n for n in git("ls-files", "-z", "--others", "--exclude-standard").decode().split("\0") if n}

    def old(path):
        try:
            return git("show", f"{tag}:{path}").decode()
        except subprocess.CalledProcessError:
            return None

    def new(path):
        if commit:
            try:
                return git("show", f"{commit}:{path}").decode()
            except subprocess.CalledProcessError:
                return None
        try:
            with open(path, encoding="utf-8") as f:
                return f.read()
        except FileNotFoundError:
            return None

    def version(text):
        m = re.search(r'^\[workspace\.package\]\n(?:[^\[\n].*\n|\n)*?version = "([^"]+)"', text or "", re.M)
        return m.group(1) if m else None

    versions = (version(old("Cargo.toml")), version(new("Cargo.toml")))

    def manifest(text, v):
        # A manifest less its dev and test profiles, with the workspace's version as a placeholder:
        # neither changes the release binary or the release tool.
        if text is None or v is None:
            return None
        kept, drop = [], False
        for line in text.split("\n"):
            if line.startswith("["):
                drop = re.match(r"\[profile\.(dev|test)[.\]]", line) is not None
            if not drop:
                kept.append(line)
        return "\n".join(kept).replace(f'"{v}"', '"@V@"')

    def gate_part(text):
        # What `ci_local.sh --sbom-gate` runs (case 8): the lines up to its exit, less whole-line comments.
        if text is None:
            return None
        lines = text.split("\n")
        end = next((i for i, l in enumerate(lines) if l.startswith('if [ -n "$sbom_only" ]')), None)
        return None if end is None else [l for l in lines[: end + 1] if not l.lstrip().startswith("#")]

    hits = []
    for path in names + sorted(untracked):
        if path in SCRIPTS or BUILD.fullmatch(path):
            hits.append(path)
        elif path == "scripts/ci_local.sh":
            a, b = gate_part(old(path)), gate_part(new(path))
            if a is None or a != b:
                hits.append(path + " (the part --sbom-gate runs)")
        elif MANIFESTS.fullmatch(path):
            a, b = manifest(old(path), versions[0]), manifest(new(path), versions[1])
            if a is None or a != b:
                hits.append(path + " (beyond the version and the dev and test profiles)")
        elif SOURCE.fullmatch(path):
            if path in untracked:
                added = new(path) or ""
            else:
                added = "\n".join(l for l in git("diff", tag, *against, "--", path).decode().split("\n")
                                  if l.startswith("+") and not l.startswith("+++"))
            if "env!(" in added:
                hits.append(path + " (an added line with env!)")
    if hits:
        run(f"{', '.join(hits)} changed since {tag}")
    print(f"no file it exercises changed since {tag}; DDF_GATE_FULL=1 runs it")
    sys.exit(3)


try:
    main()
except SystemExit:
    raise
except BaseException as error:  # any other failure runs the self-test
    run(f"its inputs could not be compared ({type(error).__name__}: {error})")
PY
}
# A step not run: `SKIP <name> (0.0 s; skipped: <why>)`, and SKIP in the receipt. It is neither
# passed nor failed.
skip_step() {
  echo "SKIP $1 (0.0 s; skipped: $2)"
  gate_record "$1" SKIP 0.0 "$2"
}
gate_on
if [ "${DDF_GATE_FULL:-}" = 1 ]; then
  echo "gate mode: full (DDF_GATE_FULL=1): the generated differential's seeds 1 to 64 and the release-script self-test run"
else
  echo "gate mode: per commit (DDF_GATE_FULL=1 runs the release set): the generated differential's 8 fixed seeds; the release-script self-test only when a file it exercises changed since the last release tag"
fi
step "gitleaks (pinned release, checksum-verified)" "$gitleaks" git --no-banner --redact --exit-code 1 .
step "check on Rust 1.88" cargo +1.88.0 check --workspace --all-targets --locked
step "parsed antipattern policy and planted refusal controls :: selftest" python3 scripts/security/review_policy_check.py --selftest
step "parsed antipattern policy and planted refusal controls :: check" python3 scripts/security/review_policy_check.py
step "exemption oracle unit tests" python3 -I crates/deep-diff-forge-review/policy/test_exemption_oracle.py
step "format" cargo fmt --all --check
step "compile" cargo check --workspace --locked
step "lint" cargo clippy --workspace --all-targets --locked -- -D warnings
step "pedantic" cargo clippy --workspace --all-targets --locked -- -D warnings -W clippy::pedantic
step "pedantic (feature and fuzz coverage) :: patch" cargo clippy -p deep-diff-forge-patch --no-default-features --all-targets --locked -- -D warnings -W clippy::pedantic
step "pedantic (feature and fuzz coverage) :: fuzz" cargo clippy --manifest-path fuzz/Cargo.toml --all-targets --locked -- -D warnings -W clippy::pedantic
step "Git admission (audited Git for the hook-security members; runner-native sentinel) :: audited" scripts/git_admission_check.sh audited
step "Git admission (audited Git for the hook-security members; runner-native sentinel) :: sentinel" scripts/git_admission_check.sh sentinel
# The test step's temp directory: a link of 49 characters to a directory of 57, as macOS's is (longer
# by as much as the scratch directory's own path needs, when that is long already); removed with the
# scratch directory. The gate's own TMPDIR comes back after the step.
base=$(cd "$scratch" && pwd -P) || exit 2
long_tmp=$(LONG_TMPDIR_LINK=$((${#base} + 3 > 49 ? ${#base} + 3 : 49)) \
  LONG_TMPDIR_REAL=$((${#base} + 11 > 57 ? ${#base} + 11 : 57)) "$here/long_tmpdir.sh" "$scratch") || {
  echo "ci_local.sh: no long temp directory could be made in $scratch" >&2
  exit 2
}
echo "the test step's TMPDIR: $long_tmp -> $(cd "$long_tmp" && pwd -P)"
# Lane PDOOR (ruling 5, A3.2): a hosted runner hands every step inheritable descriptors above 2,
# and a test binary that inherits one meets the libraries' refusal. The gate hands the test step
# one too (descriptor 7, open across `exec`, on /dev/null), so a test step without its clean start
# (scripts/clean_child_boundary.sh) is red here as it is red hosted. Closed again after the step.
keep=${DDF_GATE_KEEP:-${scratch%/*}}
evidence="$keep/${scratch##*/}.test-evidence"
case $evidence in /*) ;; *) evidence="$PWD/$evidence" ;; esac
echo "the test step's evidence: $evidence"
export DDF_TEST_EVIDENCE="$evidence"
exec 7</dev/null
if [ "${TMPDIR+set}" = set ]; then gate_tmpdir=$TMPDIR; else gate_tmpdir=; fi
export TMPDIR="$long_tmp"
step "test" scripts/test_step.sh
if [ -n "$gate_tmpdir" ]; then export TMPDIR="$gate_tmpdir"; else unset TMPDIR; fi
exec 7<&-
unset DDF_TEST_EVIDENCE
council_sandbox_step
step "docs" env RUSTDOCFLAGS="-D warnings -D rustdoc::broken_intra_doc_links" cargo doc --workspace --no-deps --locked
for c in --self-test doctor claude-code-contract chain-contract cluster-contract loom-contract; do
  step "contracts :: $c" cargo run -q --locked -p deep-diff-forge-cli -- "$c"
done
step "deploy status" cargo run -q --locked -p deep-diff-forge-cli -- deploy status --json
step "fuzz harness compile gate" cargo check --locked --manifest-path fuzz/Cargo.toml --bins
step "daemon soak leak-check regressions" python3 -I scripts/security/test_daemon_soak.py
step "bench comparison regressions" python3 -I scripts/test_bench_compare.py
step "hook attempt record regressions" python3 -I scripts/test_hook_attempts.py
step "hostile daemon soak smoke" env DDF_SOAK_SECONDS=10 python3 scripts/security/daemon_soak.py
step "privacy probe failure regressions" python3 scripts/security/test_privacy_probe.py
step "learning privacy probe" python3 scripts/security/privacy_probe.py
step "python SDK against the built binary" bash -c "cargo build -q --locked -p deep-diff-forge-cli && python3 -I sdk/python/test_deep_diff_forge.py"
step "cargo-deny (bans, licenses, sources, advisories)" cargo deny --locked check
step "cargo-deny fuzz harness" cargo deny --manifest-path fuzz/Cargo.toml --locked check
step "cargo audit (strict advisory gate)" cargo audit --deny warnings
step "cargo audit fuzz lockfile" cargo audit --deny warnings --file fuzz/Cargo.lock
step "SPDX SBOM gate (regenerate + verify against committed baseline)" sbom_gate
why="DDF_GATE_FULL=1" status=0
[ "${DDF_GATE_FULL:-}" = 1 ] || { why=$(release_self_test_why); status=$?; }
why=${why//[$'\t\n']/ }
if [ "$status" -eq 3 ]; then
  skip_step "release-script self-test" "$why"
else
  echo "the release-script self-test runs: $why"
  step "release-script self-test" scripts/test_release_local.sh
fi
# The comparison corpus lives outside the repository; where it is absent the step says so.
step "comparison corpus manifest" bash -c 'c=${DDF_COMPARE_CORPUS:-$HOME/.local/state/habitat-claude/ddf-corpus/compare-v1}
[ -d "$c" ] || { echo "skipped: no corpus here ($c)"; exit 0; }
cd "$c" && sha256sum -c --quiet MANIFEST.sha256 && echo "manifest digest $(sha256sum MANIFEST.sha256 | cut -c1-64)"'
# The diagnostics contract (F8.c), a step of its own so that the gate's PASS line names it: the
# built binary's `agent doctor` must list diagnostics_parity and find it true (the command line's
# diagnostics document, the daemon's and MCP's are the same bytes), and two tests are asked for by
# their exact names: the one in which every doctor check fails its condition, and the canary (a
# marker in every patch-derived place stays in the escaped path). Each must be the one test that
# ran: a test that is renamed or removed fails the step instead of passing with none.
step "diagnostics contract" bash -c 'set -e
cargo build -q --locked -p deep-diff-forge-cli
h=$(mktemp -d "$0/doctor.XXXXXX"); mkdir -m 700 "$h/run"
env -i PATH="$PATH" HOME="$h" XDG_RUNTIME_DIR="$h/run" target/debug/deep-diff-forge agent doctor --json >"$h/doctor.json"
python3 -P -E -c "import json, sys
d = json.load(open(sys.argv[1])); c = {x[\"name\"]: x[\"ok\"] for x in d[\"checks\"]}
sys.exit(None if d[\"ok\"] is True and c.get(\"diagnostics_parity\") is True else \"agent doctor: diagnostics_parity is not listed and true: %s\" % c)" "$h/doctor.json"
one() { local out; out=$(cargo test -q --locked -p deep-diff-forge-cli "$@" 2>&1) && printf "%s\n" "$out" | grep -q "^test result: ok. 1 passed; 0 failed" || { printf "%s\n" "$out" | tail -8; echo "not exactly one passing test: $*"; exit 1; }; }
one --bin deep-diff-forge -- --exact agent::tests::every_check_condition_can_fail_its_check
one --test daemon_parity -- --exact a_marker_in_every_patch_derived_place_stays_in_the_escaped_path
echo "agent doctor: diagnostics_parity true; 2 tests by name"' "$scratch"
# The contract with forge-warden (F4): stand-in rows always. When FW_BIN names a forge-warden
# (the gate's judge), the real rows run for it and for each of FW_BIN_OLDER (colon-separated),
# with the published binaries DDF_RANKER_090 and DDF_RANKER_0100, and every forge-warden that
# scripts/contract-matrix/binaries.tsv records, and both published binaries, must be given
# (--require-real: a missing one is red).
step "contract matrix" bash -c 'cargo build -q --locked -p deep-diff-forge-cli && scripts/contract_matrix.sh ${FW_BIN:+--require-real} target/debug/deep-diff-forge'
receipt="${DDF_GATE_RECEIPT:-$scratch.receipt.json}"
gate_receipt "$receipt" "$gate_commit" "$evidence" 2>&1
case $? in
0) records=0 beside=0; echo "receipt: $receipt" ;;
3) records=0 beside=1; echo "receipt: $receipt (of a gate that failed: its test evidence is not complete)" ;;
4) records=1 beside=0; echo "receipt: $receipt (of a gate that failed: its step records are not whole)" ;;
5) records=1 beside=1; echo "receipt: $receipt (of a gate that failed: its step records and its test evidence are not whole)" ;;
6) records=1 beside=1; echo "receipt: NOT WRITTEN ($receipt)" ;;
*) records=0 beside=1; echo "receipt: NOT WRITTEN ($receipt)" ;;
esac
# ($failed counts the failed steps until here; step records that are not whole are one failure more, and
# so is evidence or a receipt that failed. The passed and skipped steps are the recorded ones.)
others=
[ "$records" -eq 0 ] || others="; step records: 1"
[ "$beside" -eq 0 ] || others="$others; test evidence or receipt: 1"
[ -z "$others" ] || others=" (failed steps: $failed$others)"
failed=$((failed + records + beside))
# (a comparison among printf's arguments is in parentheses: macOS's awk, version 20200816, refuses it
# without them, as POSIX's grammar does)
cat "$gate_steps" 2>/dev/null | awk -F'\t' -v failed="$failed" -v others="$others" '
  { n[$2]++; if ($2 == "SKIP") s = s (s == "" ? "" : ", ") $1 }
  END { printf "steps passed: %d, skipped: %d%s, failed: %d%s\n", n["PASS"], n["SKIP"], (s == "" ? "" : " (" s ")"), failed, others }'
echo "steps failed: $failed"
[ "$failed" -eq 0 ]
