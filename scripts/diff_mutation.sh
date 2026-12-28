#!/usr/bin/env bash
# Anchor B-01: diff-scoped mutation for a pull request. Mutates only the Rust lines the change adds
# or edits since its merge base, and fails on any missed mutant or timeout (cargo-mutants exits 2
# and 3). A change with no Rust lines under crates/ has no mutants and passes, saying so.
# Design/status: docs/TESTING_GOLD_STANDARD.md#coverage-oracle-mutation-not-counts
# Usage: scripts/diff_mutation.sh <base-ref> [<shard k/n>]
set -euo pipefail
base_ref="${1:?usage: scripts/diff_mutation.sh <base-ref> [<shard k/n>]}"
shard="${2:-0/1}"
out="${DDF_MUTATION_OUT:-${TMPDIR:-/tmp}/ddf-diff-mutation}"
mkdir -p "$out"
out="$(cd "$out" && pwd)"
# Pathspecs resolve against the current directory: from a subdirectory `crates/` matches nothing
# and the gate would pass with no mutants tested. Run at the root, where cargo mutants runs too.
scripts_dir=$(cd "$(dirname "$0")" && pwd -P)
cd "$(git rev-parse --show-toplevel)"
# Lane PDOOR (ruling 5, A3.1): a runner's inheritable descriptors above 2 would reach every test
# binary of the baseline and of each mutant, and the product's libraries refuse a child start
# while they are held: scripts/clean_child_boundary.sh closes them first.
# shellcheck source=scripts/clean_child_boundary.sh
. "$scripts_dir/clean_child_boundary.sh"
clean_child_boundary diff_mutation.sh "cargo mutants" || exit 2
base="$(git merge-base "$base_ref" HEAD)"
# Pin the diff format: a local diff.noprefix, diff.mnemonicPrefix, external diff or colour would
# change the `+++ b/` lines cargo mutants reads. core.quotePath=false writes a non-ASCII path as
# itself; quoted (`+++ "b/..."`), cargo mutants refuses the whole diff.
git -c core.quotePath=false diff --no-ext-diff --no-color --src-prefix=a/ --dst-prefix=b/ \
  "$base" HEAD -- crates/ > "$out/pr.diff"
# Whether any Rust changed comes from the NUL-separated names, not from the `+++` header text: git
# appends a TAB to a header path holding a space, and quotes one holding a quote, backslash or
# control byte, so a header match would miss those files and pass with no mutants tested.
git diff --no-ext-diff --name-only -z --diff-filter=d "$base" HEAD -- crates/ > "$out/changed"
rust_changed=false
while IFS= read -r -d '' path; do
  case "$path" in *.rs) rust_changed=true ;; esac
done < "$out/changed"
if [ "$rust_changed" = false ]; then
  echo "diff mutation: no Rust changes under crates/ since ${base}; no mutants to test"
  exit 0
fi
# The timeout comes from the baseline: twice the unmutated suite's time, at least 2400 s. A fixed
# `--timeout` also bounds the baseline (measured, cargo-mutants 27.1.0), and the whole workspace's
# tests take about 35 minutes on CI's ubuntu-26.04 runner (the gate job's first pass took 2,043 s
# and 2,106 s in runs 45701563166 and 45670721783), so `--timeout 300` failed every shard on its
# baseline. The floor of 2400 s is above both and binds only on a baseline measured shorter.
# `--jobserver false` (lane PDOOR, ruling 6): cargo mutants 27.1.0's own jobserver is a pipe it
# hands to each cargo it starts as two inheritable descriptors (CARGO_MAKEFLAGS names them), and
# cargo passes the pipe on to every test binary, which the libraries then refuse to let start a
# child: every shard's unmutated baseline failed in run 49355013795. Measured locally with the same
# version: with its jobserver a test binary held four inheritable descriptors on that pipe; without
# it, none. The clean start above cannot close them: cargo mutants makes them after it.
# An earlier run's results are put aside, as cargo mutants does itself where it writes new ones: it
# writes none at all where the diff has no mutant, and the earlier ones would be read as this run's.
results="$out/mutants.out"
if [ -e "$results" ]; then
  rm -rf -- "$results.old"
  mv -- "$results" "$results.old"
fi
mutants=0
cargo mutants --no-config --in-diff "$out/pr.diff" --test-workspace true --jobserver false \
  --timeout-multiplier 2 --minimum-test-timeout 2400 \
  --shard "$shard" --output "$out" || mutants=$?
# The unmutated baseline runs the tests of the packages the shard's mutants are in, not the whole
# workspace's as each mutant does (measured, cargo-mutants 27.1.0). Where they are the CLI's too, its
# log is held against the plan of the hook tests' attempts (scripts/hook_attempts.py; registers
# KI-498, KI-501), whatever cargo mutants answered; the job keeps it (ci.yml). Where they are not, the
# log names the packages it ran, and may hold no record. Where there is no mutant no baseline runs (measured,
# cargo-mutants 27.1.0): it exits 0 and leaves no results where the diff has none, and an empty list
# where the shard has none. A run that has mutants and left no log of its baseline fails, and so does
# a log that does not say what it ran.
records=0
if [ -f "$results/log/baseline.log" ]; then
  ran=$(grep -a '^\*\*\* .*cargo test ' "$results/log/baseline.log" | grep -v -e ' --no-run ' | head -n 1 || true)
  case "$ran " in
  *" --workspace "* | *" --package=deep-diff-forge-cli@"*)
    python3 -I "$scripts_dir/hook_attempts.py" --system "$(uname -s)" "$results/log/baseline.log" || records=1
    ;;
  *" --package="*)
    echo "diff mutation: the baseline did not run the hook tests, so there are no attempt records: $ran"
    if grep -aq 'HOOK-ATTEMPT ' "$results/log/baseline.log"; then
      echo "diff mutation: and yet its log holds some"
      records=1
    fi
    ;;
  *)
    echo "diff mutation: the baseline's log does not say which tests it ran: $results/log/baseline.log"
    records=1
    ;;
  esac
elif [ "$mutants" -eq 0 ] && { [ ! -e "$results" ] ||
  [ "$(tr -d '[:space:]' < "$results/mutants.json" 2>/dev/null)" = "[]" ]; }; then
  echo "diff mutation: no mutant in shard $shard, so no baseline ran and there are no attempt records"
else
  echo "diff mutation: no log of the baseline at $results/log/baseline.log: its attempt records are missing"
  records=1
fi
echo "diff mutation: cargo mutants rc=$mutants, attempt records rc=$records"
[ "$mutants" -eq 0 ] || exit "$mutants"
exit "$records"
