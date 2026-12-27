# The step runner of scripts/ci_local.sh, sourced by it (P7, 0.11.1); the test that holds its
# output is crates/deep-diff-forge-cli/tests/repo_scripts.rs (`the_gate_says_...`).
#
# step <name> <command> [<argument>...]: runs the command with its output kept, and prints one
# line with the step's wall time in seconds (to the tenth, rounded down):
#   PASS <name> (12.3 s)
#   PASS <name> (95.0 s; real rows: 0 run, 12 skipped; skipped: <why>)
#   FAIL <name> (4.1 s)       then the last 15 lines of its output, indented
# A failed step's whole output is kept in a file that outlives the gate's scratch directory: in
# $DDF_GATE_KEEP, by default the directory the scratch directory is in (beside the receipt), as
# `<scratch's name>.failed-<step name, made safe>.log`; its path is printed on a line of its own
# (`    whole output: <path>`). Before the last 15 lines come the lines that carry the test
# runner's verdicts, at most 200 (a line says how many more were cut): each `test <name> ...
# FAILED`, each `---- <name> stdout ----` block up to its end or 40 lines, each line with
# `panicked at`, and cargo's `error: test failed, to rerun pass ...` (KI-152: the test step's
# last 15 lines are its last binaries' empty summaries, and a failure once went unnamed).
# What a step skipped is said in one form: a line `skipped: <why>` of its output (the first one
# is carried). The test runner's own summaries count too: `N ignored` in the `test result:` lines
# becomes `skipped: N tests ignored`. The contract matrix's line `real rows: N run, M skipped` is
# carried as it is. Every step is recorded in the file $gate_steps (one line each: name, status,
# seconds, what it skipped; tab-separated) for gate_receipt. $failed counts the failed steps.
#
# gate_receipt <file> <commit> [<evidence>]: writes the gate's receipt, JSON: the commit, whether the
# checkout had uncommitted changes, when the gate began, each step (name, status, seconds, and
# `skipped` where it said so) and the number failed; and, of the directory in which the test step kept
# its evidence (scripts/test_step.sh), the path, the SHA-256 of its `evidence.json`, whether it is
# `complete` (each file there is the one `evidence.json` names, of this commit) and if not, why. The
# receipt is then kept there too, as `gate-receipt.json`. Prints one line on the evidence, and fails
# where it is not complete or the receipt was not written. Needs python3, as the gate does.
failed=0
gate_started=$(date -u +%FT%TZ)

# The time in microseconds: bash 5's EPOCHREALTIME (its decimal mark taken out), else whole
# seconds from date(1).
gate_now() {
  local t="${EPOCHREALTIME:-}"
  if [ -n "$t" ]; then echo "${t/[.,]/}"; else echo "$(($(date +%s) * 1000000))"; fi
}

# gate_keep <name> <output>: writes a failed step's whole output to its kept file and prints
# the path (or why it could not be written).
gate_keep() {
  local dir="${DDF_GATE_KEEP:-}" id file
  if [ -z "$dir" ]; then
    if [ -n "${scratch:-}" ]; then dir="${scratch%/*}"; else dir="${TMPDIR:-/var/tmp}"; fi
  fi
  if [ -n "${scratch:-}" ]; then id="${scratch##*/}"; else id="ci-local.$$"; fi
  file="$dir/$id.failed-$(printf '%s' "$1" | tr -cs 'A-Za-z0-9._-' '-').log"
  if mkdir -p "$dir" 2>/dev/null && printf '%s\n' "$2" >"$file" 2>/dev/null; then
    echo "    whole output: $file"
  else
    echo "    whole output: not kept (could not write $file)"
  fi
}

# gate_verdicts: of a failed step's output on stdin, the lines that carry the test runner's
# verdicts (see the head of this file), indented, at most 200.
gate_verdicts() {
  awk -v max=200 '
    function emit(line) { n++; if (n <= max) print "    " line }
    {
      if ($0 ~ /^---- .* stdout ----$/) { block = 1; held = 0 }
      else if (block && ($0 ~ /^failures:$/ || $0 ~ /^test result:/)) block = 0
      if (block) { held++; if (held <= 40) emit($0); next }
      if ($0 ~ /^test .* \.\.\. FAILED$/ || $0 ~ /panicked at/ || $0 ~ /^error: test failed, to rerun pass/) emit($0)
    }
    END { if (n > max) print "    (" n - max " more lines of verdicts cut; the whole output is in the kept file)" }'
}

step() {
  local name="$1" start out status us seconds skip rows ignored
  shift
  start=$(gate_now)
  if out=$("$@" 2>&1); then status=PASS; else status=FAIL; fi
  us=$(($(gate_now) - start))
  seconds="$((us / 1000000)).$((us / 100000 % 10))"
  skip=$(printf '%s\n' "$out" | grep -m1 '^skipped: ' || true)
  ignored=$(printf '%s\n' "$out" | sed -n 's/^test result: .* \([0-9][0-9]*\) ignored;.*/\1/p' |
    awk '{ n += $1 } END { print n + 0 }')
  if [ -z "$skip" ] && [ "$ignored" -gt 0 ]; then skip="skipped: $ignored tests ignored"; fi
  rows=$(printf '%s\n' "$out" | grep -m1 '^real rows: ' || true)
  echo "$status $name ($seconds s${rows:+; $rows}${skip:+; $skip})"
  if [ "$status" = FAIL ]; then
    failed=$((failed + 1))
    gate_keep "$name" "$out"
    printf '%s\n' "$out" | gate_verdicts
    printf '%s\n' "$out" | tail -15 | sed 's/^/    /'
  fi
  printf '%s\t%s\t%s\t%s\n' "$name" "$status" "$seconds" "${skip#skipped: }" >>"$gate_steps"
}

gate_receipt() {
  local dirty=no
  [ -n "$(git status --porcelain 2>/dev/null)" ] && dirty=yes
  python3 -P -E - "$1" "$2" "$dirty" "$gate_started" "$gate_steps" "${3:-}" <<'PY'
import hashlib, json, os, sys
path, commit, dirty, started, steps, evidence = sys.argv[1:7]


def digest(name):
    with open(os.path.join(evidence, name), "rb") as f:
        return hashlib.sha256(f.read()).hexdigest()


def kept():
    said = {"path": evidence, "sha256": None, "complete": False}
    try:
        said["sha256"] = digest("evidence.json")
        with open(os.path.join(evidence, "evidence.json"), encoding="utf-8") as f:
            own = json.load(f)
        other = [name for name, file in own["files"].items() if digest(name) != file["sha256"]]
        if own["complete"] is not True:
            said["why"] = f"not written whole: {own['not_written_whole']}"
        elif own["commit"] != commit:
            said["why"] = f"of another commit: {own['commit']}"
        elif other or set(own["files"]) != {"pass-1.log", "pass-2.log", "checker.txt"}:
            said["why"] = f"files that are not as they were written: {other or sorted(own['files'])}"
        else:
            said["complete"] = True
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as error:
        said["why"] = f"{type(error).__name__}: {error}"
    return said


rows = []
with open(steps, encoding="utf-8", errors="replace") as lines:
    for line in lines:
        name, status, seconds, skipped = line.rstrip("\n").split("\t", 3)
        row = {"name": name, "status": status, "seconds": float(seconds)}
        if skipped:
            row["skipped"] = skipped
        rows.append(row)
receipt = {
    "commit": commit,
    "uncommitted_changes": dirty == "yes",
    "started": started,
    "steps": rows,
    "failed": sum(row["status"] == "FAIL" for row in rows),
}
if evidence:
    receipt["test_evidence"] = kept()
with open(path, "w", encoding="utf-8") as out:
    json.dump(receipt, out, indent=1)
    out.write("\n")
if evidence:
    said = receipt["test_evidence"]
    if said["complete"]:
        try:
            with open(path, "rb") as own, open(os.path.join(evidence, "gate-receipt.json"), "xb") as copy:
                copy.write(own.read())
        except OSError as error:
            sys.exit(f"test evidence: NOT COMPLETE in {evidence}: the receipt's copy: {error}")
        print(f"test evidence: {evidence} (evidence.json {said['sha256']})")
    else:
        sys.exit(f"test evidence: NOT COMPLETE in {evidence}: {said['why']}")
PY
}
