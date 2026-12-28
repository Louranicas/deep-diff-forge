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
# $gate_unrecorded names each step whose line could not be written, with its status, passed or not.
#
# gate_on: asks Git, before the first step, which commit the gate is of, and prints it (`gate on <id>`,
# and whether something is uncommitted). $gate_commit holds it until the receipt is written: nothing
# reads HEAD again to replace it.
#
# gate_receipt <file> <commit> [<evidence>]: writes the gate's receipt, JSON: the commit ($gate_commit),
# what Git said of the checkout when the gate began and says now (`at_start`, `at_end`: each lookup with
# its exit status; `uncommitted_changes` is true where either saw one, and null where one could not be
# asked), when the gate began, each recorded step (name, status, seconds, and `skipped` where it said
# so), the `failures`, their number (`failed`; `failed_steps` is $failed, the steps alone) and the
# `result`. Step records that were not written, cannot be read or do not have $failed failed steps are
# one failure beside the steps', which says what is missing. Of the directory in which the test step
# kept its evidence (scripts/test_step.sh) it says the path, the
# SHA-256 of its `evidence.json`, whether each file is there, whole, as `evidence.json` names it
# (`collected`), and whether it is this gate's evidence (`complete`): collected, and of a full commit id
# that is the same where the gate and the tests began, where the tests ended and now. These are looks at
# four moments: a change that was made and taken back between two of them is not seen. Evidence that is
# not complete is one failure beside the steps', with its reason in `why`. The receipt is kept with the
# evidence too, as `gate-receipt.json`; a receipt whose copy could not be written is of a failed gate.
# Prints one line on the evidence, before the receipt says that the gate passed: where that line cannot
# be written either, the receipt is of a failed gate and has no copy. Exit status: 0; where the receipt
# says so, 3 (the evidence is not complete), 4 (the step records are not whole) or 5 (both); where no
# receipt was written, 6 (nor are the step records whole) or another. Needs python3, as the gate does.
failed=0
gate_unrecorded=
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

# gate_record <name> <status> <seconds> <what it skipped>: the step's line in $gate_steps.
gate_record() {
  printf '%s\t%s\t%s\t%s\n' "$@" >>"$gate_steps" && return
  gate_unrecorded="$gate_unrecorded$2 $1
"
  echo "    its record could not be written to $gate_steps"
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
  gate_record "$name" "$status" "$seconds" "${skip#skipped: }"
}

# gate_looks: what Git says of the checkout: the commit (`unknown` where the lookup failed), that
# lookup's exit status, whether something is uncommitted (`unknown` where that could not be asked) and
# that one's.
gate_looks() {
  local id id_exit changes changes_exit
  id=$(git rev-parse --verify HEAD 2>/dev/null)
  id_exit=$?
  changes=$(git status --porcelain 2>/dev/null)
  changes_exit=$?
  if [ "$id_exit" -ne 0 ] || [ -z "$id" ]; then id=unknown; fi
  if [ "$changes_exit" -ne 0 ]; then changes=unknown; elif [ -n "$changes" ]; then changes=yes; else changes=no; fi
  echo "$id $id_exit $changes $changes_exit"
}

gate_on() {
  gate_began=$(gate_looks)
  gate_commit=${gate_began%% *}
  case $gate_began in
  *" yes "*) echo "gate on $gate_commit (uncommitted changes)" ;;
  *" no "*) echo "gate on $gate_commit" ;;
  *) echo "gate on $gate_commit (uncommitted changes: not known)" ;;
  esac
}

gate_receipt() {
  python3 -P -E - "$1" "$2" "${gate_began:-}" "$(gate_looks)" "$gate_started" "$gate_steps" "${3:-}" \
    "$failed" "$gate_unrecorded" <<'PY'
import hashlib, json, os, re, sys
path, commit, began, now, started, steps, evidence, failed, unrecorded = sys.argv[1:10]


def looks(text):
    if not text:
        return None
    commit, commit_exit, changes, changes_exit = text.split()
    return {"commit": commit, "commit_lookup_exit": int(commit_exit),
            "uncommitted_changes": {"yes": True, "no": False}.get(changes), "status_exit": int(changes_exit)}


def digest(name):
    with open(os.path.join(evidence, name), "rb") as f:
        return hashlib.sha256(f.read()).hexdigest()


def not_of_the_gate(own):
    """Why the evidence `own` is not of the one commit the gate began on; nothing where it is."""
    named = {
        "the gate began on": commit,
        "its tests began on": own["at_start"]["commit"],
        "its tests ended on": own["at_end"]["commit"],
        "evidence.json names": own["commit"],
        "the receipt is written on": at_end["commit"],
    }
    known = {what: re.fullmatch("[0-9a-f]{40}|[0-9a-f]{64}", str(named[what])) is not None for what in named}
    other = [f"{what} {named[what]}" for what in named if known[what] and named[what] != commit]
    if known["the gate began on"] and other:
        return f"of another commit: {', '.join(other)}; the gate began on {commit}"
    unknown = [f"{what} {named[what]!r}" for what in named if not known[what]]
    return f"of no known commit: {', '.join(unknown)}" if unknown else None


def kept():
    said = {"path": evidence, "sha256": None, "collected": False, "complete": False}
    try:
        said["sha256"] = digest("evidence.json")
        with open(os.path.join(evidence, "evidence.json"), encoding="utf-8") as f:
            own = json.load(f)
        other = [name for name, file in own["files"].items() if digest(name) != file["sha256"]]
        if own["complete"] is not True:
            said["why"] = f"not written whole: {own['not_written_whole']}"
        elif other or set(own["files"]) != {"pass-1.log", "pass-2.log", "checker.txt"}:
            said["why"] = f"files that are not as they were written: {other or sorted(own['files'])}"
        else:
            said["collected"] = True
            said.update({"commit": own["commit"], "at_start": own["at_start"], "at_end": own["at_end"]})
            why = not_of_the_gate(own)
            if why:
                said["why"] = why
            else:
                said["complete"] = True
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as error:
        said["why"] = f"{type(error).__name__}: {error}"
    return said


def write(name, mode, text):
    with open(name, mode, encoding="utf-8") as out:
        out.write(text)


def say(fd, line):
    """Writes `line` past Python's buffers, so that a failure is told here and not at the exit."""
    left = os.fsencode(line + "\n")
    while left:
        left = left[os.write(fd, left):]


def recorded():
    """The recorded steps, the names of the failed ones, and why the records are not whole, if they are not."""
    rows, wrong = [], []
    lost = [line.split(" ", 1) for line in unrecorded.splitlines()]
    if lost:
        wrong.append("not written: " + ", ".join(f"{status} {name}" for status, name in lost))
    try:
        with open(steps, encoding="utf-8", errors="replace") as lines:
            for line in lines:
                try:
                    name, status, seconds, skipped = line.rstrip("\n").split("\t", 3)
                    row = {"name": name, "status": status, "seconds": float(seconds)}
                    if not line.endswith("\n") or status not in ("PASS", "FAIL", "SKIP"):
                        raise ValueError
                except ValueError:
                    wrong.append(f"no step's record: {line[:200]!r}")
                    continue
                if skipped:
                    row["skipped"] = skipped
                rows.append(row)
    except OSError as error:
        wrong.append(f"not read: {error}")
    names = [row["name"] for row in rows if row["status"] == "FAIL"]
    if len(names) != failed:
        wrong.append(f"steps that failed: {failed}, recorded as failed: {len(names)}")
    names += [name for status, name in lost if status == "FAIL"]
    names = names[:failed] + ["(failed, and has no record)"] * (failed - len(names))
    return rows, names, "; ".join(wrong)


def receipt(said):
    """The receipt's text with `said` of the evidence."""
    failures = [f"step: {name}" for name in failed_names]
    if records_why:
        failures.append(f"step records: {records_why}")
    if said and not said["complete"]:
        failures.append(f"test evidence: {said['why']}")
    whole = {
        "commit": commit,
        "uncommitted_changes": True if True in changes else None if None in changes else False,
        "at_start": at_start,
        "at_end": at_end,
        "started": started,
        "steps": rows,
        "failed_steps": failed,
        "failures": failures,
        "failed": len(failures),
        "result": "fail" if failures else "pass",
    }
    if said:
        whole["test_evidence"] = said
    return json.dumps(whole, indent=1) + "\n"


at_start, at_end = looks(began), looks(now)
changes = [seen["uncommitted_changes"] for seen in (at_start, at_end) if seen]
failed = int(failed)
rows, failed_names, records_why = recorded()
said = kept() if evidence else None
copy = os.path.join(evidence, "gate-receipt.json")
made = False
try:
    if said and said["complete"]:
        # (until its copy is there and the evidence's line is out, the receipt is of a gate that failed,
        # whatever stops this)
        text = receipt(said)
        said = dict(said, complete=False, why="the receipt's copy was not written yet")
        write(path, "w", receipt(said))
        part = "copy"
        try:
            with open(copy, "xb") as out:
                made = True
                out.write(text.encode())
            part = "closing output"
            say(1, f"test evidence: {evidence} (evidence.json {said['sha256']}); the receipt is prepared")
            said = dict(said, complete=True)
            del said["why"]
        except OSError as error:
            said["why"] = f"the receipt's {part}: {error}"
            if made:
                made = False
                os.unlink(copy)
    write(path, "w", receipt(said))
except OSError as error:
    if made:
        os.unlink(copy)
    ends = 6 if records_why else 1
    lines = [f"receipt: {type(error).__name__}: {error}; a file at {path} is not this gate's receipt"]
else:
    lost = bool(said) and not said["complete"]
    ends = {(False, False): 0, (True, False): 3, (False, True): 4, (True, True): 5}[lost, bool(records_why)]
    lines = [f"test evidence: NOT COMPLETE in {evidence}: {said['why']}"] if lost else []
if records_why:
    lines.append(f"step records: NOT WHOLE: {records_why}")
try:
    for line in lines:
        say(2, line)
except OSError:
    pass  # (the exit status says it too)
sys.exit(ends)
PY
}
