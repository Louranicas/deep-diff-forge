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
# DDF_TEST_EVIDENCE names a directory, not there yet, that keeps what the step judged (register
# KI-498; scripts/ci_local.sh names one outside the scratch directory it removes): `pass-1.log`, the
# first pass's whole output with each attempt's record and all that each re-run of a hook test printed
# (written as it comes, and read there by the checker), `pass-2.log`, `checker.txt`, and at the end
# `evidence.json`: the commit, when, how each part ended, and each file's size and SHA-256. The step
# fails where one of them could not be written whole; a directory without `evidence.json` is of a run
# that did not come to its end. Without the variable the first pass's log is a temporary file.
# The commit is asked before the first pass and after the last (`at_start`, `at_end`: each lookup with
# its exit status). `commit` is the id that both found; where they differ, or there was none to find,
# it is `unknown` and `commit_why` says why. The repository of another tree around this one (`top_level`)
# does not say this one's commit or status: both are unknown then. The tests' result does not change for
# that: a gate does not take such evidence as its commit's (gate_receipt in scripts/gate_steps.sh).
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
# (not the tests' to see: some of them run this script)
evidence=${DDF_TEST_EVIDENCE:-}
unset DDF_TEST_EVIDENCE
started=$(date -u +%FT%TZ)
if [ -n "$evidence" ]; then
  { mkdir -p "$(dirname "$evidence")" && mkdir "$evidence" && evidence=$(cd "$evidence" && pwd -P) &&
    log=$evidence/pass-1.log && : >"$log"; } || {
    echo "test step: EVIDENCE NOT COLLECTED: no new directory could be made and written at $evidence"
    exit 1
  }
  echo "test step: its evidence is kept in $evidence"
else
  log=$(mktemp "${TMPDIR:-/var/tmp}/test-step.XXXXXX") || exit 1
  trap 'rm -f -- "$log"' EXIT
fi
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

# What Git says of the checkout: the commit (`unknown` where the lookup failed), that lookup's exit
# status, whether something is uncommitted (`unknown` where that could not be asked), that one's, whether
# the working tree Git found is this directory, and that lookup's exit status and answer (see gate_looks
# in scripts/gate_steps.sh).
looks() {
  local id id_exit changes changes_exit top top_exit own=unknown
  top=$(git rev-parse --show-toplevel 2>/dev/null)
  top_exit=$?
  id=$(git rev-parse --verify HEAD 2>/dev/null)
  id_exit=$?
  changes=$(git status --porcelain 2>/dev/null)
  changes_exit=$?
  if [ "$top_exit" -eq 0 ]; then if [ "$top" -ef . ]; then own=yes; else own=no; fi; fi
  if [ "$own" != yes ] || [ "$id_exit" -ne 0 ] || [ -z "$id" ]; then id=unknown; fi
  if [ "$own" != yes ] || [ "$changes_exit" -ne 0 ]; then changes=unknown; elif [ -n "$changes" ]; then changes=yes; else changes=no; fi
  echo "$id $id_exit $changes $changes_exit $own $top_exit $top"
}
began=$(looks)

echo "test step, pass 1: the workspace's tests less the ${#names[@]} listed in $list"
cargo test --workspace --locked --no-fail-fast -- --exact "${skips[@]}" 2>&1 | tee "$log"
ends=("${PIPESTATUS[@]}")
first=${ends[0]}
lost=
[ "${ends[1]}" -eq 0 ] || lost=" pass-1.log"

echo "test step, pass 2: the ${#names[@]} tests listed in $list, one at a time"
out=$(cargo test --workspace --locked --no-fail-fast --tests -- --exact --test-threads=1 "${names[@]}" 2>&1)
second=$?
printf '%s\n' "$out"
if [ -n "$evidence" ]; then printf '%s\n' "$out" >"$evidence/pass-2.log" || lost="$lost pass-2.log"; fi
missing=
for name in "${names[@]}"; do
  ran=$(printf '%s\n' "$out" | grep -c -E "^test $name \.\.\. (ok|FAILED)$")
  [ "$ran" -eq 1 ] || missing="$missing $name ($ran runs)"
done
if [ -n "$missing" ]; then
  echo "test step: pass 2 did not run each listed test once:$missing"
  second=1
fi
said=$(python3 -I "$(dirname "$0")/hook_attempts.py" --system "$(uname -s)" "$log" 2>&1)
attempts=$?
printf '%s\n' "$said"
echo "test step: pass 1 rc=$first, pass 2 rc=$second, attempt records rc=$attempts"
if [ -n "$evidence" ]; then
  printf '%s\n' "$said" >"$evidence/checker.txt" || lost="$lost checker.txt"
  python3 -I - "$evidence" "$started" "$first" "$second" "$attempts" "$lost" "$began" "$(looks)" <<'PY' || lost="$lost evidence.json"
import datetime, hashlib, json, os, platform, sys
where, started, first, second, attempts, lost, began, ended = sys.argv[1:]


def looks(text):
    commit, commit_exit, changes, changes_exit, own, top_exit, top = text.split(" ", 6)
    return {"commit": commit, "commit_lookup_exit": int(commit_exit),
            "uncommitted_changes": {"yes": True, "no": False}.get(changes), "status_exit": int(changes_exit),
            "top_level": top or None, "top_level_exit": int(top_exit),
            "top_level_is_this_tree": {"yes": True, "no": False}.get(own)}


files = {}
for name in ("pass-1.log", "pass-2.log", "checker.txt"):
    with open(os.path.join(where, name), "rb") as f:
        data = f.read()
    files[name] = {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}
at_start, at_end = looks(began), looks(ended)
commit, why = at_start["commit"], None
if commit != at_end["commit"]:
    commit, why = "unknown", f"HEAD was {commit} when the tests began and {at_end['commit']} when they had ended"
elif commit == "unknown":
    why = "no commit could be looked up"
elsewhere = sorted({at["top_level"] for at in (at_start, at_end) if at["top_level_is_this_tree"] is False})
if elsewhere:
    why += f"; the repository found is another tree's, {', '.join(elsewhere)}"
if why:
    print(f"test step: its evidence names no commit: {why}")
changes = (at_start["uncommitted_changes"], at_end["uncommitted_changes"])
said = {
    "run": os.path.basename(where),
    "commit": commit,
    "commit_why": why,
    "at_start": at_start,
    "at_end": at_end,
    "uncommitted_changes": True if True in changes else None if None in changes else False,
    "system": platform.system(),
    "started": started,
    "ended": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    "pass_1_exit": int(first),
    "pass_2_exit": int(second),
    "attempt_records_exit": int(attempts),
    "not_written_whole": lost.split(),
    "complete": not lost.split(),
    "files": files,
}
with open(os.path.join(where, "evidence.json"), "x", encoding="utf-8") as f:
    json.dump(said, f, indent=1)
    f.write("\n")
PY
fi
[ -z "$lost" ] || echo "test step: EVIDENCE NOT COMPLETE: not written whole:$lost"
if [ -n "$reduced" ]; then
  ignored=$({ cat "$log"; printf '%s\n' "$out"; } | sed -n 's/^test result: .* \([0-9][0-9]*\) ignored;.*/\1/p' |
    awk '{ n += $1 } END { print n + 0 }')
  if [ "$ignored" -gt 0 ]; then reduced="$ignored tests ignored; $reduced"; fi
  echo "skipped: $reduced"
fi
[ "$first" -eq 0 ] && [ "$second" -eq 0 ] && [ "$attempts" -eq 0 ] && [ -z "$lost" ]
