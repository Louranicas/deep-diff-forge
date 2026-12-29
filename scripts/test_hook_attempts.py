#!/usr/bin/env python3
"""Tests of scripts/hook_attempts.py on records made here: a whole run, one with real retries, and
one damaged in each way the checker names; each is refused with the words it is refused for.
`test_hook_attempts.py sample FILE` writes the whole run's log (repo_scripts.rs hands it to
scripts/test_step.sh and scripts/diff_mutation.sh through a stand-in cargo)."""

import copy
import hashlib
import json
import os
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
with open(os.path.join(HERE, "hook_attempts.json"), encoding="utf-8") as plan_file:
    PLAN = json.load(plan_file)
BASE = "b" * 40
FIRST = "a_resumed_start_refused_anywhere_keeps_or_recovers_the_earlier_base_first_fifth"
OUT_OF_TIME = "the change could not be read from Git: `git read-tree` did not finish in the time a hook has and was stopped"
UNCOUNTED = "NOT TRIED AGAIN: cut-1: A START WITHOUT ITS MARK: 9 starts and 8 marks; the hook: Ok(None)"
# The facts of a plain end by its outcome.
PLAIN = {
    "completed": {"base": BASE, "took_us": 1200000},
    "out_of_time": {"base": BASE, "took_us": 4000321, "barrier": True, "why": OUT_OF_TIME},
    "unlisted": {"base": BASE, "took_us": 900000, "barrier": True, "unlisted": True},
    "refused": {"base": BASE, "took_us": 700000, "marks": 8, "why": UNCOUNTED},
}
VERIFY = [38, 39, 40]
# One record of each form that is written past the harness's capture beside the attempts' own.
OTHERS = [
    "PDOOR-RECORD clean-rerun test=eval::tests::a_tally_is_parts_per_million",
    'PDOOR-RECORD item=1 commit=not-in-ci arch=x86_64 kernel=7.3 rustc="rustc 1.99.1 (58 2026-10-13)" cargo="cargo 1.99.1 '
    '(5f 2026-08-27)" invocation="cargo test (this job\'s step; its own exit status is the step\'s)" test-arguments=',
    "PDOOR-RECORD item=2 proc-self-fd-readable=true metadata-complete=true",
    "PDOOR-RECORD item=3 above-2=41 inheritable=0 clean-rerun-of-this-member=yes (every clean re-run of the suite: lines "
    "PDOOR-RECORD clean-rerun)",
    "PDOOR-RECORD item=4 the ordinary run's counts and any refusal: cargo's own lines in this job",
    "PDOOR-RECORD item=5 kind=pipe entry complete=true inheritable=1 passed=true; body complete=true inheritable=0 passed=false",
    "PDOOR-RECORD item=6 kind=descriptor-free restarts=0 first-controller-started-git=true exit=Some(0)",
    "PDOOR-RECORD item=6,7 answers identical to the descriptor-free run: yes",
    "PDOOR-RECORD item=7 kind=pipe restarts=1 descriptor-in-git=false marker-in-descendants=false first-controller-started-git=false",
    "PDOOR-RECORD item=7 hooks: session-start document-same=true state-same=true",
    "PDOOR-RECORD item=8 hidden-procfs control not available: bwrap could not be started: entity not found",
    "PDOOR-RECORD item=8 hidden-procfs control ran: child-producing commands refused, child-free ones answered",
    "PDOOR-OBSERVED s1-hook: without a restart Left { by: Some(9), restarted_alive: false, git_alive: true }; with one "
    "Left { by: Some(9), restarted_alive: false, git_alive: true }",
    "PDOOR-OBSERVED hidden-procfs member NOT RUN: bwrap could not be started: entity not found",
    "PDOOR-OBSERVED stale-socket os=linux: one start of this test binary, helper 7 ran 1 test, bound the socket and ended "
    "(exit status: 0); the socket it left reads Stale",
    "L8A-MEASURE closed: round 1 of 10: BrokenPipe os 32; L8aRound { ended: Err((BrokenPipe, Some(32))), held: [0, 0, 0, 0] }",
    "L8A-MEASURE clone held: rounds 10; [Ok x10]",
    "L8A-MEASURE closed: PARTIAL rounds: planned 10, attempted 1, completed 0, failed 1, not run 9; []",
]
# (its end is free text, in which another record could be glued)
FREE = "PDOOR-OBSERVED hidden-procfs member NOT RUN: bwrap could not be started"
TIMED = [{"link": "commits", "command": "git for-each-ref", "timed_out": True, "limit_ms": 900,
          "limit_us": 900100, "left_at_call_us": 900090, "left_at_result_us": 0}]


def end(begin, outcome, **more):
    facts = dict(begin, kind="end", outcome=outcome, why="", barrier=False, refused=False, unlisted=False,
                 starts=9, marks=9, base=None, note=False, start_records=[], witness=None, took_us=None,
                 limit_us=None if begin["series"] == "sweep" else PLAN["plain_time"]["limit_us"])
    facts.update(more)
    return facts


def attempt(series, position, session, number, outcome, **more):
    begin = {"kind": "begin", "series": series, "position": position, "session": session,
             "attempt": number, "of": PLAN["attempts"]}
    return [begin, end(begin, outcome, **more)]


def position(at, tries=1):
    out = []
    for number in range(1, tries):
        out += attempt("sweep", at, f"sweep-{at}-{number}", number, "retry", base=BASE,
                       start_records=[BASE], witness=copy.deepcopy(TIMED))
    out += attempt("sweep", at, f"sweep-{at}-{tries}", tries, "exercised", barrier=at > 0, refused=True, note=True,
                   starts=at, marks=at)
    return out + [{"kind": "position", "position": at, "session": f"sweep-{at}-{tries}", "attempt": tries,
                   "recorded": at > VERIFY[2]}]


def sample(tries=None):
    """The records of a whole run as [(re-run or 0, test, part, record)], and the harness's lines.
    `tries`: how many attempts a position took, where not one."""
    tries, sweep, out, results = tries or {}, PLAN["sweep"], [], []
    out.append((0, None, None, {"kind": "run", "pid": 1, "began": "0.1", "os": "linux", "arch": "x86_64"}))
    child = 0
    members = [(m, p) for m, p in sweep["members"].items()] + [(m, None) for m in PLAN["plain"]]
    for member, parts in members + [("another_member", None)]:
        test = f"deep_diff_forge::{PLAN['module']}::{member}"
        out.append((0, test, None, {"kind": "member", "parts": parts}))
        each = list(range(*parts)) if parts else [None]
        for part in each:
            child += 1
            own = []
            if parts:
                at = list(range(part, sweep["positions"], sweep["parts"]))
                own += [{"kind": "calibrating"},
                        {"kind": "calibrated", "positions": sweep["positions"], "parts": sweep["parts"], "base": BASE,
                         "verify": VERIFY}]
                for one in at:
                    own += position(one, tries.get(one, 1))
                own.append({"kind": "summary", "positions": at})
            for series, ends in PLAN["plain"].get(member, {}).items():
                ends = ["completed"] if ends == "completed" else ends
                for number, outcome in enumerate(ends, 1):
                    own += attempt(series, None, f"{series}-{number}", number, outcome, **PLAIN[outcome])
            out.append((0, test, part, {"kind": "open", "child": child}))
            out += [(child, test, part, record) for record in own]
            for stream, pieces in (("stdout", 1), ("stderr", 2)):
                for piece in range(1, pieces + 1):
                    out.append((0, test, part, {"kind": "output", "child": child, "stream": stream, "chunk": piece,
                                                "of": pieces, "text": None}))
            out.append((0, test, part, {"kind": "child", "child": child, "code": 0, "records": len(own),
                                        "result": "ok. 1 passed; 0 failed; 0 ignored; 0 measured; 900 filtered out",
                                        "stdout_sha256": None, "stderr_sha256": None}))
        out.append((0, test, None, {"kind": "member-close", "children": len(each)}))
        results.append(f"test {PLAN['module']}::{member} ... ok")
    return out, results


def lines(records, run="r1"):
    """The records as lines, numbered; what a re-run printed, and its digests, are made here of its own
    lines where the record leaves them open (`None`): so a changed record is whole but for the change."""
    counts, out, own = {}, [], {}
    results = {r["child"]: r["result"] for *_, r in records if r["kind"] == "child"}

    def printed(child, stream):
        if stream == "stderr":
            return "".join(f"\n{line}\n" for line in own.get(child, [])) + "said: \u00e9 \"quoted\"\n"
        return f"running 1 test\ntest result: {results.get(child)}\n"

    for process, test, part, record in records:
        record = dict(record)
        if record["kind"] == "output" and record["text"] is None:
            text, at = printed(record["child"], record["stream"]), record["chunk"]
            half = len(text) // 2 if record["stream"] == "stderr" else 0  # (the sample's stderr is in two)
            record["text"] = text[half:] if at == 2 or not half else text[:half]
        for stream in ("stdout", "stderr"):
            if record.get(f"{stream}_sha256", "") is None:
                record[f"{stream}_sha256"] = hashlib.sha256(printed(record["child"], stream).encode()).hexdigest()
        counts[process] = counts.get(process, 0) + 1
        whole = {"v": 2, "id": run, "process": process, "seq": counts[process]}
        if test is not None:
            whole["test"] = test
            whole["part"] = part
        out.append("HOOK-ATTEMPT " + json.dumps(dict(whole, **record)))
        own.setdefault(process, []).append(out[-1])
    return out


def text(records, results, run="r1"):
    return "\n".join(["running 900 tests", *lines(records, run), *results, "test result: ok."]) + "\n"


def told(log, system="Linux"):
    with tempfile.TemporaryDirectory() as scratch:
        path = os.path.join(scratch, "log")
        with open(path, "w", encoding="utf-8") as f:
            f.write(log)
        done = subprocess.run([sys.executable, "-I", os.path.join(HERE, "hook_attempts.py"), "--system", system, path],
                              capture_output=True, text=True, check=False)
    return done.returncode, done.stdout


class Whole(unittest.TestCase):
    def passes(self, log, words):
        code, said = told(log)
        self.assertEqual(code, 0, said)
        self.assertIn("HOOK-ATTEMPTS PASS", said)
        self.assertIn(words, said)

    def test_a_run_with_no_retry(self):
        self.passes(text(*sample()), "0 of the sweep's tried again, 85 of 85 positions exercised")

    def test_a_run_with_real_retries(self):
        self.passes(text(*sample({63: 2, 40: 3})), "3 of the sweep's tried again, 85 of 85")

    def test_the_same_line_twice_is_one_record(self):
        records, results = sample()
        every = lines(records)
        log = "\n".join(every + every[40:60] + results)
        self.passes(log, "(20 copies)")

    def test_off_linux_there_are_none(self):
        code, said = told("test x ... ok\n", "Darwin")
        self.assertEqual(code, 0)
        self.assertIn("HOOK-ATTEMPTS NOT APPLICABLE", said)
        code, said = told(text(*sample()), "Darwin")
        self.assertEqual(code, 1)
        self.assertIn("records on Darwin", said)

    def test_a_system_that_is_neither_is_refused_with_records_and_without(self):
        for system in ("", "linux", "darwin", "LINUX", "Linux ", "FreeBSD", "unknown"):
            for log in ("test x ... ok\n", text(*sample())):
                code, said = told(log, system)
                self.assertEqual(code, 1, said)
                self.assertIn(f"the system {system!r} is neither Linux nor Darwin", said)

    def test_starts_after_the_held_one_and_a_listing_refused_too(self):
        """As in the kept logs of whole runs: the hold ends at the first refusal, so later starts are
        counted, and Git's configuration can be refused beside the launch."""
        for more, unlisted in ((0, True), (1, False), (1, True), (66, False), (66, True)):
            records, results = sample()
            for *_, record in records:
                if record["kind"] == "end" and record["outcome"] == "exercised" and record["position"] > 0:
                    record.update(starts=record["position"] + more, marks=record["position"] + more, unlisted=unlisted)
            with self.subTest(more=more, unlisted=unlisted):
                self.passes(text(records, results), "85 of 85 positions exercised")

    def test_a_log_that_cannot_be_read(self):
        with tempfile.TemporaryDirectory() as scratch:
            for log in (os.path.join(scratch, "none"), scratch):
                done = subprocess.run([sys.executable, "-I", os.path.join(HERE, "hook_attempts.py"), "--system", "Linux", log],
                                      capture_output=True, text=True, check=False)
                self.assertEqual((done.returncode, done.stderr), (1, ""), done.stdout)
                self.assertTrue(done.stdout.startswith("HOOK-ATTEMPTS FAIL: the log cannot be read: "), done.stdout)

    def test_the_held_start_s_base_is_recorded_after_the_third_that_verifies_it(self):
        recorded = {r["position"]: r["recorded"] for *_, r in sample()[0] if r["kind"] == "position"}
        self.assertEqual([recorded[at] for at in (39, 40, 41, 42)], [False, False, True, True])


def split(records, results, member, between, status="ok", run="r1"):
    """The log of a whole run in which the lines `between` fell into `member`'s result."""
    whole = f"test {PLAN['module']}::{member} ... "
    assert whole + "ok" in results
    return text(records, [whole + between + status if line == whole + "ok" else line for line in results], run)


def framed(*lines):
    return "".join(f"\n{line}\n" for line in lines)


class SplitResult(unittest.TestCase):
    """The harness's result line of a planned member with records between its two pieces (Vesper's
    answer 58, section 1): only whole framed records of the known forms may stand there, then `ok`."""

    MEMBER = "an_event_with_a_start_that_was_not_counted_is_refused"

    def setUp(self):
        self.records, self.results = sample()
        self.name = f"test {PLAN['module']}::{self.MEMBER} ... "

    def log(self, between, status="ok"):
        return split(self.records, self.results, self.MEMBER, between, status)

    def passes(self, log):
        code, said = told(log)
        self.assertEqual(code, 0, said)
        self.assertIn("HOOK-ATTEMPTS PASS", said)

    def refused(self, log, *words):
        """Refused, and for the member's own result with `words` in that line."""
        code, said = told(log)
        self.assertEqual(code, 1, said)
        line = next((w for w in said.split("\n") if f"{self.MEMBER}: the harness's result lines are " in w), said)
        for word in words:
            self.assertIn(word, line)

    def moved(self, number=1):
        """The whole run's log with its last `number` records in the member's result."""
        every = lines(self.records)
        between = framed(*every[-number:])
        results = [self.name + between + "ok" if line == self.name + "ok" else line for line in self.results]
        return "\n".join(every[:-number] + results) + "\n"

    def test_one_record_of_each_form(self):
        for record in OTHERS:
            with self.subTest(record):
                self.passes(self.log(framed(record)))

    def test_one_of_the_attempts_own_records(self):
        self.passes(self.moved())

    def test_several_records_one_after_another(self):
        self.passes(self.moved(3))
        self.passes(self.log(framed(*OTHERS)))
        self.passes(self.log(framed(OTHERS[0], lines(self.records)[-1], OTHERS[1])))

    def test_records_outside_result_lines(self):
        for between in (framed(*OTHERS), framed(OTHERS[0])):
            self.passes(between + text(self.records, self.results))
            self.passes(text(self.records, [between + line for line in self.results]))
            # (after `ok` and before its line feed)
            self.passes(text(self.records, [line + between for line in self.results]))

    def test_another_status_after_records(self):
        for status in ("FAILED", "ignored", "okay", "ok ", " ok", "not ok", "OK", ""):
            with self.subTest(status):
                self.refused(self.log(framed(OTHERS[0]), status), f": {status!r}", "lines ")

    def test_no_status_at_all(self):
        cut = text(self.records, [line for line in self.results if line != self.name + "ok"])
        for end in ("", framed(OTHERS[0]), framed(OTHERS[0]).rstrip("\n"), "\n"):
            with self.subTest(end):
                self.refused(cut + self.name + end, ": ''")

    def test_a_result_twice(self):
        whole, parts = self.name + "ok", self.name + framed(OTHERS[0]) + "ok"
        rest = [line for line in self.results if line != whole]
        for pair in ((whole, whole), (whole, parts), (parts, whole), (parts, parts)):
            self.refused(text(self.records, rest + list(pair)), "['ok', 'ok']")

    def test_another_test_s_line_before_the_result(self):
        other = "test another::one ... "
        for between in (framed(OTHERS[0]) + other, "\n" + other, framed(OTHERS[0]) + other + "ok\n",
                        framed(OTHERS[0]) + other + framed(OTHERS[0])):
            with self.subTest(between):
                self.refused(self.log(between), "lines ")
        # (nor is the result of another planned member, whose line comes next, taken for this one's)
        rest = [line for line in self.results if line != self.name + "ok"]
        self.refused(text(self.records, [self.name + framed(OTHERS[0]) + rest[0], *rest[1:]]), "lines ", rest[0][:80])

    def test_an_ok_that_is_nobody_s(self):
        rest = [line for line in self.results if line != self.name + "ok"]
        self.refused(text(self.records, rest + ["ok"]), "lines are [],")
        self.refused(text(self.records, rest + ["ok", self.name]), ": ''")
        self.refused(self.log("\n"), ": ''")
        self.refused(self.log("\n\n"), ": ''")
        self.refused(self.log(framed(OTHERS[0]) + "\n"), ": ''")
        self.refused(self.log(framed(OTHERS[0]) + "\n\n"), ": ''")

    def test_other_text_before_the_result(self):
        for between, words in (("a word ", "'a word ok'"), ("\na line\n", ": ''"),
                               (framed(OTHERS[0], "a line"), ": ''"), (framed(OTHERS[0]) + "a line\n", ": 'a line'"),
                               (framed(OTHERS[0]) + "warning: ", ": 'warning: ok'")):
            with self.subTest(between):
                self.refused(self.log(between), words, "lines ")

    def test_a_record_that_is_no_whole_one(self):
        first, second = OTHERS[0], OTHERS[-1]
        attempt_line = lines(self.records)[-1]
        self.passes(self.log(framed(FREE)))
        for between in (
                first + "\n",  # the old form: no line feed before it, and its text runs into the result
                "PDOOR-RECORD clean-rerun test=…starter",
                "\n" + first,  # its last line feed is missing: glued to the result
                "\n" + first + second + "\n",  # two in one line
                "\n" + first + "\n" + second + "\n",  # the second without its first line feed
                framed(first[:20]), framed(first[:-1] + ":"), framed("PDOOR-RECORD item=9 x"),
                framed("PDOOR-RECORD item=2 proc-self"), framed("PDOOR-RECORD " + first), framed(" " + first),
                framed("PDOOR-L-RECORD case=all exit=not-run"), framed("GDOOR-RECORD: x"), framed("L8A-MEASURE closed: "),
                framed(OTHERS[-3][:-1]), framed(OTHERS[-2][:-1]), framed(OTHERS[-1] + "x"),
                framed("PDOOR-OBSERVED s1-hook: without a restart Left { by: Some(9) }"),
                framed(FREE + first), framed(FREE + " " + attempt_line), framed(FREE + OTHERS[-3]),
                framed(attempt_line[:-9]), framed(attempt_line + first), framed(first + attempt_line)):
            with self.subTest(between):
                self.refused(self.log(between), "lines ")

    def test_a_record_that_contradicts_another_is_still_wrong(self):
        every = lines(self.records)
        code, said = told(self.log(framed(every[-1].replace('"children": 1', '"children": 2'))))
        self.assertEqual(code, 1)
        self.assertIn("another version of record", said)
        self.assertNotIn("the harness's result lines", said)

    def test_the_other_refusals_stand_beside_a_result_put_together(self):
        between = framed(OTHERS[0])
        lost = [r for r in self.records if not (r[1] or "").endswith(FIRST)]
        gone = [line for line in self.results if FIRST not in line]
        gap = self.log(between).split("\n")
        del gap[50]
        retried, results = sample({63: 2})
        for _, _, _, record in retried:
            if record.get("session") == "sweep-63-1" and record["kind"] == "end":
                record["witness"] = None
        for log, words in (
                (split(lost, gone, self.MEMBER, between), f"{FIRST}: 0 records `member`"),
                ("\n".join(gap), "records are missing"),
                (split(retried, results, self.MEMBER, between), "tried again without the reason")):
            code, said = told(log)
            self.assertEqual(code, 1, said)
            self.assertIn(words, said)
            self.assertNotIn(f"{self.MEMBER}: the harness's result lines", said)


class Damaged(unittest.TestCase):
    def refused(self, log, words):
        code, said = told(log)
        self.assertEqual(code, 1, said)
        self.assertIn("HOOK-ATTEMPTS FAIL", said)
        self.assertIn(words, said)

    def changed(self, change, words, tries=None):
        """The whole run with `change` made to its records before they are numbered."""
        records, results = sample(tries)
        records = change(records) or records
        self.refused(text(records, results), words)

    def at(self, records, kind, **facts):
        for number, (_, _, _, record) in enumerate(records):
            if record["kind"] == kind and all(record.get(f) == v for f, v in facts.items()):
                return number
        raise AssertionError((kind, facts))

    def recount(self, records):
        """The re-runs' own counts made right again, so that only the change itself is wrong."""
        for _, _, _, record in records:
            if record["kind"] == "child":
                record["records"] = sum(1 for process, *_ in records if process == record["child"])
        return records

    def without(self, kind, words, **facts):
        def change(records):
            del records[self.at(records, kind, **facts)]
            return self.recount(records)
        self.changed(change, words)

    def test_no_record_at_all(self):
        self.refused("test result: ok.\n", "records of 0 runs")

    def test_a_cut_record(self):
        every = lines(sample()[0])
        every[50] = every[50][:-20]
        self.refused("\n".join(every), "a record that is cut or mixed")

    def test_a_record_inside_another_line(self):
        every = lines(sample()[0])
        every[50] = "test another ... " + every[50]
        self.refused("\n".join(every), "a record inside another line")

    def test_two_records_in_one_line(self):
        every = lines(sample()[0])
        every[50:52] = [every[50] + every[51]]
        self.refused("\n".join(every), "a record that is cut or mixed")

    def test_a_missing_line(self):
        every = lines(sample()[0])
        del every[50]
        self.refused("\n".join(every), "records are missing")

    def test_a_missing_last_line_of_a_re_run(self):
        records, results = sample()
        every = lines(records)
        del every[self.at(records, "summary")]
        self.refused("\n".join(every + results), "records were passed on")

    def test_another_version_of_a_record(self):
        records, results = sample()
        every = lines(records)
        at = self.at(records, "end", outcome="exercised")
        self.refused("\n".join(every + [every[at].replace("exercised", "retry")] + results), "another version of record")

    def test_records_of_two_runs(self):
        records, results = sample()
        self.refused(text(records, results) + text(records, results, "r2"), "records of 2 runs")

    def test_a_field_that_is_not_there(self):
        def change(records):
            del records[self.at(records, "end")][3]["witness"]
        self.changed(change, "a record of an unknown form")

    def test_an_attempt_twice(self):
        def change(records):
            at = self.at(records, "begin", series="sweep")
            records[at + 2:at + 2] = copy.deepcopy(records[at:at + 2])
            return self.recount(records)
        self.changed(change, "sweep-0-1 twice")

    def test_an_attempt_with_no_end(self):
        self.without("end", "sweep-7-1 never ended", session="sweep-7-1")

    def test_an_end_with_no_beginning(self):
        self.without("begin", "an end without its beginning", session="sweep-7-1")

    def test_a_missing_part(self):
        def change(records):
            child = records[self.at(records, "open", child=3)][3]["child"]
            return [r for r in records if r[0] != child and r[3].get("child") != child]
        self.changed(change, "parts begun [0, 1, 3, 4, 5, 6, 7, 8]")

    def test_a_missing_member(self):
        def change(records):
            return [r for r in records if not (r[1] or "").endswith(FIRST)]
        self.changed(change, f"{FIRST}: 0 records `member`")

    def test_a_missing_position(self):
        def change(records):
            left = [r for r in records if r[3].get("position") != 45]
            left[self.at(left, "summary")][3]["positions"] = [0]
            return self.recount(left)
        self.changed(change, "positions tried [0], the plan has [0, 45]")

    def test_a_shorter_sweep(self):
        def change(records):
            left = [r for r in records if r[3].get("position") != 84]
            for _, _, _, record in left:
                if record["kind"] == "calibrated":
                    record["positions"] = 84
                if record["kind"] == "summary" and 84 in record["positions"]:
                    record["positions"].remove(84)
            return self.recount(left)
        self.changed(change, "calibrated 84 positions")

    def test_no_clean_start(self):
        def change(records):
            child = records[self.at(records, "calibrated")][0]
            left = [r for r in records if r[0] != child or r[3]["kind"] == "calibrating"]
            return self.recount(left)
        self.changed(change, "FAILED CALIBRATION")

    def test_a_missing_close_of_a_re_run(self):
        self.without("child", "never closed", child=4)

    def test_a_missing_close_of_a_member(self):
        self.without("member-close", "not closed once")

    def test_no_summary(self):
        self.without("summary", "its last record is not one summary")

    def test_a_record_after_the_summary(self):
        """The part's last position, whole and once, but told after the summary that counts it."""
        def change(records):
            at = self.at(records, "summary")
            self.assertEqual(records[at - 1][3]["kind"], "position")
            records[at - 1], records[at] = records[at], records[at - 1]
        self.changed(change, "part 0: its last record is not one summary of [0, 45]: [[0, 45]]")
        self.changed(change, "85 of 85 positions exercised; 1 wrong")

    def test_no_hold_recorded(self):
        self.without("position", "its hold and recovery are not recorded once", position=45)

    def test_a_position_not_exercised(self):
        for facts in ({"outcome": "red", "refused": False}, {"refused": False}, {"barrier": False}):
            with self.subTest(facts):
                self.changed(lambda records, f=facts: records[self.at(records, "end", position=50)][3].update(f),
                             "position 50: NOT EXERCISED")

    def test_a_position_with_facts_that_are_no_observation(self):
        """Position 0 is held before the first launch, every other one at a barrier it reached."""
        lost = {"unavailable": "the state: Permission denied"}
        for barrier in (True, None, 0, 7, "false", lost):
            self.ended("sweep-0-1", "position 0: NOT EXERCISED: exercised", barrier=barrier)
        for barrier in (False, None, 1, 7, "true", lost):
            self.ended("sweep-50-1", "position 50: NOT EXERCISED: exercised", barrier=barrier)
        for session in ("sweep-0-1", "sweep-50-1"):
            for unlisted in (None, 0, 7, "false", lost):
                self.ended(session, f"position {session[6:-2]}: NOT EXERCISED: exercised", unlisted=unlisted)

    def test_a_position_that_its_starts_do_not_reach(self):
        for position, counts in ((0, (1, 9)), (50, (0, 3, 49)), (84, (83,))):
            for count in counts:
                self.ended(f"sweep-{position}-1", f"position {position}: exercised, and {count} starts do not reach it",
                           starts=count, marks=count)

    def test_a_retry_that_nothing_permits(self):
        short = dict(TIMED[0], limit_us=200000)
        early = dict(TIMED[0], left_at_result_us=1)
        other = dict(TIMED[0], timed_out=False)
        for facts in ({"witness": None}, {"witness": "another event's"}, {"witness": []}, {"witness": [short]},
                      {"witness": [early]}, {"witness": [TIMED[0], other]}, {"barrier": True}, {"refused": True},
                      {"unlisted": True}, {"base": "c" * 40}, {"note": True}, {"start_records": []},
                      {"outcome": "red"}):
            with self.subTest(facts):
                self.changed(lambda records, f=facts: records[self.at(records, "end", session="sweep-63-1")][3].update(f),
                             "position 63, attempt 1: tried again without the reason", {63: 2})

    def test_a_retry_for_a_link_that_is_not_the_start_s(self):
        """The witness is whole and its own time ran out: only the link is another."""
        for link in ("policy", "", None):
            other = [dict(TIMED[0], link=link)]
            self.ended("sweep-63-1", f"position 63, attempt 1: tried again without the reason that permits it: {other[0]}",
                       {63: 2}, witness=other)
            self.ended("sweep-63-1", "85 of 85 positions exercised; 1 wrong", {63: 2}, witness=other)

    def test_more_attempts_than_permitted(self):
        self.changed(lambda records: None, "attempts numbered [1, 2, 3, 4]", {63: 4})

    def test_a_plain_end_tried_again_for_another_reason(self):
        self.changed(lambda records: records[self.at(records, "end", session="mixed-1")][3].update(outcome="refused"),
                     "series mixed: tried again without the reason")

    def test_a_plain_end_never_completed(self):
        self.changed(lambda records: records[self.at(records, "end", session="plain-1")][3].update(outcome="out_of_time"),
                     "series plain: NOT COMPLETED")

    def test_a_planted_series_with_other_ends(self):
        self.changed(lambda records: records[self.at(records, "end", session="never-3")][3].update(outcome="completed"),
                     "series never: ends")

    def test_a_re_run_that_failed(self):
        self.changed(lambda records: records[self.at(records, "child", child=5)][3].update(code=101),
                     "re-run 5 ended with 101")
        self.changed(lambda records: records[self.at(records, "child", child=5)][3].update(result="FAILED. 0 passed; 1 failed;"),
                     "re-run 5 ended with 0, 'FAILED")

    def test_the_harness_says_otherwise(self):
        records, results = sample()
        for new, found in (("... FAILED", "['FAILED']"), ("... ignored", "['ignored']")):
            told_so = [r.replace("... ok", new) if FIRST in r else r for r in results]
            self.refused(text(records, told_so), f"the harness's result lines are {found}")
        self.refused(text(records, [r for r in results if FIRST not in r]), "the harness's result lines are []")

    def test_a_member_outside_the_plan_that_tries_again(self):
        def change(records):
            at = self.at(records, "open", child=max(r[0] for r in records) + 1)
            process, test, part, record = records[at]
            own = [(record["child"], test, part, r) for r in attempt("other", None, "other-1", 1, "completed")]
            records[at + 1:at + 1] = own
            return self.recount(records)
        self.changed(change, "another_member: it tries again and is not in the plan")

    # --- Vesper's answer 58, section 4: each refusal of the checker by an input of its own

    def test_a_record_that_is_no_object(self):
        for record in ("[1]", "7", '"kind"', "null"):
            self.refused(text(*sample()) + f"HOOK-ATTEMPT {record}\n", "a record that is no object")

    def test_a_record_whose_number_is_none(self):
        for field, value in (("process", "0"), ("process", True), ("process", None), ("seq", 1.0), ("seq", True), ("seq", "2")):
            with self.subTest(f"{field} {value!r}"):
                every = lines(sample()[0])
                every[7] = "HOOK-ATTEMPT " + json.dumps(dict(json.loads(every[7][13:]), **{field: value}))
                self.refused("\n".join(every), "line 8: a record without its number")

    def test_a_record_of_the_schema_before(self):
        self.refused(text(*sample()).replace('"v": 2', '"v": 1'), "a record of an unknown form")

    def test_the_run_s_own_record(self):
        words = "the run did not begin with its own record, once"
        self.changed(lambda records: records[1:], words)
        self.changed(lambda records: records + records[:1], words)
        self.changed(lambda records: [records[1], records[0], *records[2:]], words)

    def test_a_re_run_s_record_from_the_harness_s_process(self):
        def change(records):
            records.append((0, records[-1][1], None, {"kind": "summary", "positions": []}))
        self.changed(change, "a record of a re-run from the harness's process: summary")

    def test_a_re_run_opened_or_closed_twice(self):
        for kind in ("open", "child"):
            def change(records, kind=kind):
                at = self.at(records, kind, child=3)
                records.insert(at, copy.deepcopy(records[at]))
            self.changed(change, f"re-run 3: two records `{kind}`")

    def test_a_re_run_that_was_never_opened(self):
        words = "re-run 999: records, and it was never opened"
        self.changed(lambda records: records.append((999, "a::b", None, {"kind": "calibrating"})), words)
        output = {"kind": "output", "child": 999, "stream": "stdout", "chunk": 1, "of": 1, "text": ""}
        self.changed(lambda records: records.append((0, "a::b", None, output)), words)

    def relabelled(self, kind, test=None, part=None, **facts):
        def change(records):
            at = self.at(records, kind, **facts)
            process, old_test, old_part, record = records[at]
            records[at] = (process, test or old_test, old_part if part is None else part, record)
        return change

    def test_a_re_run_closed_as_another(self):
        self.changed(self.relabelled("child", test="a::b", child=3), "part 2): closed as another")
        self.changed(self.relabelled("child", part=1, child=3), "part 2): closed as another")

    def test_a_re_run_s_record_of_another(self):
        for other in ({"test": "a::b"}, {"part": 1}):
            self.changed(self.relabelled("end", session="sweep-7-1", **other), "part 7): a record of another: end")

    def test_a_member_that_announces_other_parts(self):
        self.changed(lambda records: records[self.at(records, "member")][3].update(parts=[0, 10]),
                     f"{FIRST}: parts [0, 10], the plan has [0, 9]")

    def test_a_last_attempt_with_no_end(self):
        self.without("end", "attempt cut-1 never ended", session="cut-1")

    def test_another_bound_of_the_attempts(self):
        def change(records):
            for _, _, _, record in records:
                if record.get("session", "").startswith("sweep-7-"):
                    record["of"] = 4 if "of" in record else None
        self.changed(change, "attempts of 4, the plan has 3")

    def test_no_beginning_of_a_calibration_or_two(self):
        words = "part 0: no beginning of its calibration"
        self.without("calibrating", words)

        def twice(records):
            at = self.at(records, "calibrated")
            records.insert(at + 1, copy.deepcopy(records[at - 1]))
            return self.recount(records)
        self.changed(twice, words)

    def test_another_series_in_the_sweep(self):
        def change(records):
            for _, _, _, record in records:
                if record.get("session") == "sweep-7-1" and "series" in record:
                    record["series"] = "other"
        self.changed(change, "part 7: a series 'other'")

    def test_other_positions_done(self):
        def more(records, position):
            at = self.at(records, "position", position=45)
            records.insert(at + 1, copy.deepcopy(records[at]))
            records[at + 1][3]["position"] = position
            return self.recount(records)
        self.changed(lambda records: more(records, 45), "positions done [0, 45, 45], the plan has [0, 45]")
        self.changed(lambda records: more(records, 3), "positions done [0, 45, 3], the plan has [0, 45]")

        def turned(records):
            one, two = (self.at(records, "position", position=at) for at in (0, 45))
            records[one], records[two] = records[two], records[one]
        self.changed(turned, "positions done [45, 0], the plan has [0, 45]")

    def test_other_plain_series(self):
        self.changed(lambda records: self.recount([r for r in records if r[3].get("series") != "mixed"]),
                     "series ['clean'], the plan has ['clean', 'mixed']")

        def more(records):
            at = self.at(records, "end", session="cut-1")
            process, test, part, _ = records[at]
            records[at + 1:at + 1] = [(process, test, part, r)
                                      for r in attempt("extra", None, "extra-1", 1, "completed", **PLAIN["completed"])]
            return self.recount(records)
        self.changed(more, "series ['cut', 'extra'], the plan has ['cut']")

    def test_an_exercised_end_that_belongs_to_no_attempt(self):
        """In the re-run of a member outside the plan, whole but for its beginning: every other rule
        takes it, and one end more is exercised than there are positions."""
        def change(records):
            at = self.at(records, "open", child=max(r[0] for r in records) + 1)
            _, test, part, record = records[at]
            orphan = attempt("sweep", 7, "sweep-7-1", 1, "exercised", barrier=True, refused=True)[1]
            records.insert(at + 1, (record["child"], test, part, orphan))
            return self.recount(records)
        self.changed(change, "the positions exercised are not the plan's number")
        self.changed(change, "86 of 85 positions exercised; 1 wrong")

    # --- the facts beside an outcome (answer 58, sections 2 and 3)

    def ended(self, session, words, tries=None, **facts):
        with self.subTest(session=session, **facts):
            self.changed(lambda records: records[self.at(records, "end", session=session)][3].update(facts), words, tries)

    def test_a_plain_end_whose_facts_are_another_outcome_s(self):
        for session, outcome, other in (
                ("mixed-3", "completed", ({"refused": True}, {"unlisted": True}, {"refused": 0}, {"unlisted": None}, {"barrier": 1})),
                ("mixed-1", "out_of_time", ({"refused": True}, {"unlisted": True}, {"refused": 0}, {"unlisted": 0}, {"barrier": None})),
                ("mixed-2", "unlisted", ({"unlisted": False}, {"refused": True}, {"unlisted": 1}, {"refused": 0}, {"barrier": "yes"}))):
            for facts in other:
                self.ended(session, f"{outcome}, and its facts say otherwise", **facts)

    def test_a_completed_plain_end_with_no_base(self):
        for base in (None, "", "Unanchored", BASE[1:]):
            self.ended("mixed-3", "completed, and it kept no base", base=base)

    def test_a_plain_end_s_time(self):
        for session in ("mixed-1", "never-3"):
            for took in (0, 1, 3999999):
                self.ended(session, f"out of time after {took} us of 4000000", took_us=took)
        for session, outcome in (("mixed-1", "out_of_time"), ("mixed-2", "unlisted"), ("mixed-3", "completed"), ("cut-1", "refused")):
            for facts in ({"took_us": None}, {"took_us": "4000000"}, {"took_us": 4000000.5}, {"took_us": True},
                          {"limit_us": None}, {"limit_us": 0}, {"limit_us": 3999999}, {"limit_us": "4000000"}, {"limit_us": 4000000.0}):
                self.ended(session, f"{outcome}, took ", **facts)
        for field in ("took_us", "limit_us"):
            def change(records, field=field):
                del records[self.at(records, "end", session="mixed-1")][3][field]
            self.changed(change, "a record of an unknown form")

    def test_the_least_time_that_ran_out(self):
        records, results = sample()
        records[self.at(records, "end", session="mixed-1")][3]["took_us"] = 4000000
        self.assertEqual(told(text(records, results))[0], 0)

    def test_the_reasons_of_a_time_that_ran_out(self):
        records, results = sample()
        end_of = records[self.at(records, "end", session="mixed-1")][3]
        end_of["why"] = "advice cut short: the change was not ranked within the advice hook's time, so it was not read for findings"
        self.assertEqual(told(text(records, results))[0], 0)
        for why in ("", "the change could not be read from Git: `git diff` exited with status 128", OUT_OF_TIME + "."):
            self.ended("mixed-1", "out of time for another reason", why=why)

    def test_a_refused_plain_end_is_one_that_was_not_counted(self):
        for facts in ({"why": "NOT TRIED AGAIN: cut-1: the hook did not run"}, {"why": ""}, {"starts": 10}, {"marks": 9},
                      {"marks": 9, "why": UNCOUNTED.replace("8 marks", "9 marks")}):
            self.ended("cut-1", "refused, and no start was uncounted", **facts)

    def test_an_outcome_with_a_fact_that_was_not_read(self):
        lost = {"unavailable": "the state: Permission denied"}
        for fact in ("barrier", "starts", "marks", "base", "note", "start_records"):
            words = f"and facts were not read: ['{fact}']"
            self.ended("sweep-0-1", f"exercised, {words}", **{fact: lost})
            self.ended("sweep-63-1", f"retry, {words}", {63: 2}, **{fact: lost})
            for session, outcome in (("mixed-1", "out_of_time"), ("mixed-2", "unlisted"), ("mixed-3", "completed")):
                self.ended(session, f"{outcome}, {words}", **{fact: lost})

    def test_an_outcome_with_a_start_that_was_not_counted(self):
        for facts in ({"marks": 8}, {"starts": 8}, {"marks": None}, {"starts": "9", "marks": "9"}, {"starts": True, "marks": True}):
            self.ended("sweep-50-1", "position 50: exercised, with ", **facts)
            self.ended("sweep-63-1", "position 63: retry, with ", {63: 2}, **facts)
            self.ended("mixed-1", "out_of_time, with ", **facts)

    def test_a_failed_attempt_is_told_by_its_cause(self):
        why = "A START WITHOUT ITS MARK: 9 starts and 8 marks; the hook: Ok(None)"
        self.ended("sweep-50-1", f"position 50: NOT EXERCISED: red: {why}", outcome="red", why=why, marks=8)

    def test_a_calibration_that_does_not_say_what_verifies_the_base(self):
        for verify in (None, 40, [], [39, 40], [38, 39, 40, 41], [38, 40, 39], [39, 39, 40], [-1, 39, 40], [83, 84, 85],
                       [38, 39, "40"], [False, True, 40], [38.0, 39, 40]):
            with self.subTest(verify):
                self.changed(lambda records, v=verify: records[self.at(records, "calibrated")][3].update(verify=v),
                             f"part 0: calibrated without the three starts, in order, that verify the base: {verify}")

        def without(records):
            del records[self.at(records, "calibrated")][3]["verify"]
        self.changed(without, "a record of an unknown form")

    def test_a_held_start_s_own_record_of_the_base(self):
        for position, right in ((0, False), (39, False), (40, False), (41, True), (84, True)):
            for wrong in (not right, int(right), None, str(right)):
                with self.subTest(position=position, recorded=wrong):
                    self.changed(lambda records, p=position, w=wrong:
                                 records[self.at(records, "position", position=p)][3].update(recorded=w),
                                 f"position {position}: the held start's own record of the base is not as after start 40")

        def verify(records):
            records[self.at(records, "calibrated")][3]["verify"] = [43, 44, 45]
        self.changed(verify, "position 45: the held start's own record of the base is not as after start 45")

    # --- what a re-run printed (Vesper's report 1, R3)

    def test_what_a_re_run_printed_is_whole(self):
        for stream, chunk in (("stdout", 1), ("stderr", 1), ("stderr", 2)):
            self.without("output", f"part 2): its raw {stream} is not whole", child=3, stream=stream, chunk=chunk)
        for facts in ({"chunk": 2}, {"of": 3}, {"of": None}):
            self.changed(lambda records, f=facts: records[self.at(records, "output", child=3, stream="stderr")][3].update(f),
                         "part 2): its raw stderr is not whole")

    def test_what_a_re_run_printed_has_its_digest(self):
        for stream in ("stdout", "stderr"):
            words = f"part 2): its raw {stream} has another digest than its record says"
            self.changed(lambda records, s=stream: records[self.at(records, "output", child=3, stream=s)][3].update(text="x"), words)
            self.changed(lambda records, s=stream: records[self.at(records, "child", child=3)][3].update({f"{s}_sha256": "0" * 64}), words)

    def test_what_a_re_run_printed_is_its_own(self):
        for other in ({"test": "a::b"}, {"part": 1}):
            for stream in ("stdout", "stderr"):
                self.changed(self.relabelled("output", child=3, stream=stream, **other), f"part 2): raw {stream} of another")

    def reprinted(self, records, stream, printed):
        at = self.at(records, "output", child=3, stream=stream)
        records[at][3].update(text=printed, of=1)
        if stream == "stderr":
            del records[at + 1]
        records[self.at(records, "child", child=3)][3][f"{stream}_sha256"] = hashlib.sha256(printed.encode()).hexdigest()

    def test_what_a_re_run_printed_has_its_result_and_its_records(self):
        for printed in ("", "test result: FAILED. 0 passed; 1 failed;\n"):
            self.changed(lambda records, p=printed: self.reprinted(records, "stdout", p),
                         "part 2): its raw stdout has another result than its record says")
        self.changed(lambda records: self.reprinted(records, "stderr", "said: nothing\n"),
                     "part 2): its raw stderr has other records than were passed on")

    def test_a_re_run_that_ended_with_no_result(self):
        """A command's: its process ends in the command, with its own code and no result line."""
        records, results = sample()
        last = max(r["child"] for *_, r in records if r["kind"] == "child")
        records[self.at(records, "child", child=last)][3].update(code=3, result=None, stdout_sha256=None)
        printed = "running 1 test\n== the command ==\n"
        records[self.at(records, "output", child=last, stream="stdout")][3]["text"] = printed
        records[self.at(records, "child", child=last)][3]["stdout_sha256"] = hashlib.sha256(printed.encode()).hexdigest()
        code, said = told(text(records, results))
        self.assertEqual(code, 0, said)


if __name__ == "__main__":
    if sys.argv[1:2] == ["sample"]:
        with open(sys.argv[2], "w", encoding="utf-8") as sample_file:
            sample_file.write(text(*sample()))
    else:
        unittest.main()
