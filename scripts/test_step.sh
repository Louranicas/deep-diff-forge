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
# The list: one name a line, `#` starts a comment, blank lines are skipped (as
# `the_load_sensitive_list_names_tests_that_exist` reads it). Pass one skips all listed names. On
# a successful gate, pass two runs each unmarked name once. A Linux-only name runs once on Linux
# and stays ignored elsewhere. The step fails when the list is empty or names a test twice, and
# when the second pass did not run each listed test as just said. A line `linux: <name>` lists a
# test that runs on Linux only (its own `cfg_attr` ignores it elsewhere; rulings 1 and 4 of lane
# LIST, 0.11.3): an integration test by its name or a unit test by its path
# (`module::tests::name`); on another system (`uname -s`) it is skipped in the first pass and
# named in the second, which must run it 0 times. Any other line with a `:` that is not a `::` of
# a module path, or with a space, fails the step before anything runs.
# The compiled test targets are asked which tests they hold and which of them they ignore here
# (`cargo test --tests -- --list --format terse`, then with `--ignored`; lane TESTS-1, KI-396); a
# listing that fails fails the step. Before either execution pass, the script requires each name
# to occur exactly once in the all-tests listing. A Linux-only name must occur zero times in the
# ignored listing on Linux and once elsewhere. Preflight accepts unit-test paths. These listings
# are the only check of a marked name's attribute: the source check that agent_hook.rs ran
# beside them is removed (lane TESTS-2, KI-396's last part).
# Neither job reads the attribute itself. For a test listed once and marked Linux-only,
# preflight checks that it is not ignored on Linux and is ignored on macOS. A test that
# runs on both systems passes this check on Linux and fails it on macOS before either pass.
# Exit status: 0 only when both passes passed.
# The generated differential (crates/deep-diff-forge-patch/tests/generated_differential.rs) runs
# its 8 fixed seeds; with DDF_GATE_FULL=1 (the release, scripts/ci_local.sh) it runs seeds 1 to 64,
# and a DDF_DIFFERENTIAL_SEEDS the caller set is kept. A set smaller than 64 is said in the step's
# last line, `skipped: …` (with the count of ignored tests, which that line would otherwise carry).
# Usage: scripts/test_step.sh   (in the checkout; runs on bash 3.2)
set -u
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
linux_only=()
# a test's name: identifiers joined by `::` (each segment checked: no empty one before, between or
# after them; Astra's M5 of lane LIST)
grammar='^[A-Za-z_][A-Za-z0-9_]*(::[A-Za-z_][A-Za-z0-9_]*)*$'
while IFS= read -r line || [ -n "$line" ]; do
  name=$(printf '%s' "${line%%#*}" | sed 's/^[[:space:]]*//; s/[[:space:]]*$//')
  [ -n "$name" ] || continue
  marked=
  case $name in "linux: "*) name=${name#linux: } marked=1 ;; esac
  if ! [[ $name =~ $grammar ]]; then
    echo "test_step.sh: $list: cannot read the line \"${line%%#*}\": a test's name, or \`linux: \` and a test's name"
    exit 1
  fi
  for seen in ${names[@]+"${names[@]}"}; do
    [ "$seen" = "$name" ] && { echo "test_step.sh: $list names $name twice"; exit 1; }
  done
  names+=("$name")
  [ -n "$marked" ] && linux_only+=("$name")
done <"$list"
[ "${#names[@]}" -gt 0 ] || { echo "test_step.sh: $list names no test"; exit 1; }
# Which system this is, asked only when the list marks a test for Linux: a `uname -s` that fails or
# says nothing is no evidence that a marked test may run 0 times here (Astra's M4 of lane LIST)
system=
if [ "${#linux_only[@]}" -gt 0 ]; then
  system=$(uname -s) && [ -n "$system" ] || {
    echo "test_step.sh: \`uname -s\` failed or said nothing, so whether the tests $list lists for Linux only may run here cannot be told"
    exit 1
  }
fi
# The compiled test targets' own lists (the targets of the second pass): every test, then the tests
# ignored on this system. A listing that fails is shown and fails the step.
echo "test step: the test targets' lists of their tests, and of those ignored here"
all=$(cargo test --workspace --locked --no-fail-fast --tests -- --list --format terse 2>"$log") || {
  cat "$log"
  echo "test_step.sh: the test targets could not be listed"
  exit 1
}
ignored_here=$(cargo test --workspace --locked --no-fail-fast --tests -- --list --format terse --ignored 2>"$log") || {
  cat "$log"
  echo "test_step.sh: the test targets' ignored tests could not be listed"
  exit 1
}
refused=
for name in "${names[@]}"; do
  held=$(printf '%s\n' "$all" | grep -c -F -x -e "$name: test")
  if [ "$held" -ne 1 ]; then
    refused="$refused
  $list names $name, which the test targets list $held times: a name must be one test"
    continue
  fi
  only=
  for marked in ${linux_only[@]+"${linux_only[@]}"}; do [ "$marked" = "$name" ] && only=1; done
  [ -n "$only" ] || continue
  ignored=$(printf '%s\n' "$ignored_here" | grep -c -F -x -e "$name: test")
  if [ "$system" = Linux ] && [ "$ignored" -ne 0 ]; then
    refused="$refused
  $list marks $name for Linux only, and on Linux its test target lists it as ignored"
  elif [ "$system" != Linux ] && [ "$ignored" -ne 1 ]; then
    refused="$refused
  $list marks $name for Linux only, and on $system its test target does not list it as ignored, so it would run here"
  fi
done
if [ -n "$refused" ]; then
  echo "test_step.sh: no pass runs:$refused"
  exit 1
fi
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
elsewhere=
for name in "${names[@]}"; do
  ran=$(printf '%s\n' "$out" | grep -c -E "^test $name \.\.\. (ok|FAILED)$")
  only=
  for marked in ${linux_only[@]+"${linux_only[@]}"}; do [ "$marked" = "$name" ] && only=1; done
  if [ -n "$only" ] && [ "$system" != Linux ]; then
    [ "$ran" -eq 0 ] || elsewhere="$elsewhere $name ($ran runs)"
  else
    [ "$ran" -eq 1 ] || missing="$missing $name ($ran runs)"
  fi
done
if [ -n "$missing" ]; then
  echo "test step: pass 2 did not run each listed test once:$missing"
  second=1
fi
if [ -n "$elsewhere" ]; then
  echo "test step: pass 2 ran on $system a test listed for Linux only:$elsewhere"
  second=1
fi
echo "test step: pass 1 rc=$first, pass 2 rc=$second"
if [ -n "$reduced" ]; then
  ignored=$({ cat "$log"; printf '%s\n' "$out"; } | sed -n 's/^test result: .* \([0-9][0-9]*\) ignored;.*/\1/p' |
    awk '{ n += $1 } END { print n + 0 }')
  if [ "$ignored" -gt 0 ]; then reduced="$ignored tests ignored; $reduced"; fi
  echo "skipped: $reduced"
fi
[ "$first" -eq 0 ] && [ "$second" -eq 0 ]
