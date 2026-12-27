#!/usr/bin/env bash
# The gate's test step: the step `test` of ci.yml's job `gate` and of scripts/ci_local.sh, which
# both run this script (crates/deep-diff-forge-cli/tests/ci_replica.rs holds the two to it, and
# repo_scripts.rs holds what it runs).
#
# Two passes, each with --no-fail-fast, so that one failing test binary does not hide the
# binaries after it:
#   1. the workspace's tests, less the tests crates/deep-diff-forge-cli/tests/LOAD_SENSITIVE
#      names (`--exact --skip <name>` for each);
#   2. those tests alone, one at a time (`--test-threads=1`), in every test target (no doc tests:
#      the list names test functions).
# The list is read here and nowhere else: one name a line, `#` starts a comment, blank lines are
# skipped (as `the_load_sensitive_list_names_tests_that_exist` reads it). Every listed test runs
# in every gate: the step fails when the list is empty or names a test twice, and when the second
# pass did not run each listed test exactly once. Exit status: 0 only when both passes passed.
# The first pass's log is then held against the plan of the hook tests' attempts
# (scripts/hook_attempts.py; registers KI-498, KI-501): on Linux the step fails too where a record of
# an attempt is missing or cut, or an event was tried again without the reason that permits it.
# The generated differential (crates/deep-diff-forge-patch/tests/generated_differential.rs) runs
# its 8 fixed seeds; with DDF_GATE_FULL=1 (the release, scripts/ci_local.sh) it runs seeds 1 to 64,
# and a DDF_DIFFERENTIAL_SEEDS the caller set is kept. A set smaller than 64 is said in the step's
# last line, `skipped: …` (with the count of ignored tests, which that line would otherwise carry).
# Lane PDOOR (ruling 5, A3.1): the product's libraries refuse a child-producing call while their
# process holds an inheritable descriptor above 2, and a hosted runner hands its steps such
# descriptors (scripts/ci_local.sh hands one to this step too, so the gate meets the same case):
# before any cargo run, scripts/clean_child_boundary.sh closes every one this shell holds, so no
# test binary inherits one; the members that need a descriptor make their own.
# Usage: scripts/test_step.sh   (in the checkout; runs on bash 3.2)
set -u
# shellcheck source=scripts/clean_child_boundary.sh
. "$(dirname "$0")/clean_child_boundary.sh"
clean_child_boundary test_step.sh "the test run" || exit 2
reduced=
if [ -n "${DDF_DIFFERENTIAL_SEEDS:-}" ]; then
  echo "test step: the generated differential runs seeds 1 to $DDF_DIFFERENTIAL_SEEDS (DDF_DIFFERENTIAL_SEEDS)"
  case $DDF_DIFFERENTIAL_SEEDS in
  *[!0-9]*) ;;
  *) [ "$DDF_DIFFERENTIAL_SEEDS" -ge 64 ] ||
    reduced="$((64 - DDF_DIFFERENTIAL_SEEDS)) of the generated differential's 64 seeds (DDF_DIFFERENTIAL_SEEDS=$DDF_DIFFERENTIAL_SEEDS)" ;;
  esac
elif [ "${DDF_GATE_FULL:-}" = 1 ]; then
  export DDF_DIFFERENTIAL_SEEDS=64
  echo "test step: the generated differential runs seeds 1 to 64 (DDF_GATE_FULL=1)"
else
  echo "test step: the generated differential runs its 8 fixed seeds (DDF_GATE_FULL=1 runs seeds 1 to 64)"
  reduced="56 of the generated differential's 64 seeds (its 8 fixed seeds ran; DDF_GATE_FULL=1 runs all 64)"
fi
log=$(mktemp "${TMPDIR:-/var/tmp}/test-step.XXXXXX") || exit 1
trap 'rm -f -- "$log"' EXIT
list=crates/deep-diff-forge-cli/tests/LOAD_SENSITIVE
[ -f "$list" ] || { echo "test_step.sh: no $list here"; exit 1; }
names=()
while IFS= read -r line || [ -n "$line" ]; do
  name=$(printf '%s' "${line%%#*}" | sed 's/^[[:space:]]*//; s/[[:space:]]*$//')
  [ -n "$name" ] || continue
  for seen in ${names[@]+"${names[@]}"}; do
    [ "$seen" = "$name" ] && { echo "test_step.sh: $list names $name twice"; exit 1; }
  done
  names+=("$name")
done <"$list"
[ "${#names[@]}" -gt 0 ] || { echo "test_step.sh: $list names no test"; exit 1; }
skips=()
for name in "${names[@]}"; do skips+=(--skip "$name"); done

echo "test step, pass 1: the workspace's tests less the ${#names[@]} listed in $list"
cargo test --workspace --locked --no-fail-fast -- --exact "${skips[@]}" 2>&1 | tee "$log"
first=${PIPESTATUS[0]}

echo "test step, pass 2: the ${#names[@]} tests listed in $list, one at a time"
out=$(cargo test --workspace --locked --no-fail-fast --tests -- --exact --test-threads=1 "${names[@]}" 2>&1)
second=$?
printf '%s\n' "$out"
missing=
for name in "${names[@]}"; do
  ran=$(printf '%s\n' "$out" | grep -c -E "^test $name \.\.\. (ok|FAILED)$")
  [ "$ran" -eq 1 ] || missing="$missing $name ($ran runs)"
done
if [ -n "$missing" ]; then
  echo "test step: pass 2 did not run each listed test once:$missing"
  second=1
fi
python3 -I "$(dirname "$0")/hook_attempts.py" --system "$(uname -s)" "$log"
attempts=$?
echo "test step: pass 1 rc=$first, pass 2 rc=$second, attempt records rc=$attempts"
if [ -n "$reduced" ]; then
  ignored=$({ cat "$log"; printf '%s\n' "$out"; } | sed -n 's/^test result: .* \([0-9][0-9]*\) ignored;.*/\1/p' |
    awk '{ n += $1 } END { print n + 0 }')
  if [ "$ignored" -gt 0 ]; then reduced="$ignored tests ignored; $reduced"; fi
  echo "skipped: $reduced"
fi
[ "$first" -eq 0 ] && [ "$second" -eq 0 ] && [ "$attempts" -eq 0 ]
