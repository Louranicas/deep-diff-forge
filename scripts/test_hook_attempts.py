#!/usr/bin/env python3
"""Tests of scripts/hook_attempts.py on records made here: a whole run, one with real retries, and
one damaged in each way the checker names; each is refused with the words it is refused for.
`test_hook_attempts.py sample FILE` writes the whole run's log (repo_scripts.rs hands it to
scripts/test_step.sh and scripts/diff_mutation.sh through a stand-in cargo)."""

import copy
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
TIMED = [{"link": "commits", "command": "git for-each-ref", "timed_out": True, "limit_ms": 900,
          "limit_us": 900100, "left_at_call_us": 900090, "left_at_result_us": 0}]


def end(begin, outcome, **more):
    facts = dict(begin, kind="end", outcome=outcome, why="", barrier=False, refused=False, unlisted=False,
                 starts=9, base=None, note=False, start_records=[], witness=None)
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
    out += attempt("sweep", at, f"sweep-{at}-{tries}", tries, "exercised", barrier=at > 0, refused=True, note=True)
    return out + [{"kind": "position", "position": at, "session": f"sweep-{at}-{tries}", "attempt": tries,
                   "recorded": at > 40}]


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
                        {"kind": "calibrated", "positions": sweep["positions"], "parts": sweep["parts"], "base": BASE}]
                for one in at:
                    own += position(one, tries.get(one, 1))
                own.append({"kind": "summary", "positions": at})
            for series, ends in PLAN["plain"].get(member, {}).items():
                ends = ["completed"] if ends == "completed" else ends
                for number, outcome in enumerate(ends, 1):
                    own += attempt(series, None, f"{series}-{number}", number, outcome)
            out.append((0, test, part, {"kind": "open", "child": child}))
            out += [(child, test, part, record) for record in own]
            out.append((0, test, part, {"kind": "child", "child": child, "code": 0, "records": len(own),
                                        "result": "ok. 1 passed; 0 failed; 0 ignored; 0 measured; 900 filtered out",
                                        "stdout_sha256": "0" * 64, "stderr_sha256": "0" * 64}))
        out.append((0, test, None, {"kind": "member-close", "children": len(each)}))
        results.append(f"test {PLAN['module']}::{member} ... ok")
    return out, results


def lines(records, run="r1"):
    counts, out = {}, []
    for process, test, part, record in records:
        counts[process] = counts.get(process, 0) + 1
        whole = {"v": 1, "id": run, "process": process, "seq": counts[process]}
        if test is not None:
            whole["test"] = test
            whole["part"] = part
        out.append("HOOK-ATTEMPT " + json.dumps(dict(whole, **record)))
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
        self.assertEqual(told("test x ... ok\n", "Darwin")[0], 0)
        code, said = told(text(*sample()), "Darwin")
        self.assertEqual(code, 1)
        self.assertIn("records on Darwin", said)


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

    def test_no_hold_recorded(self):
        self.without("position", "its hold and recovery are not recorded once", position=45)

    def test_a_position_not_exercised(self):
        for facts in ({"outcome": "red", "refused": False}, {"refused": False}, {"barrier": False}):
            with self.subTest(facts):
                self.changed(lambda records, f=facts: records[self.at(records, "end", position=50)][3].update(f),
                             "position 50: NOT EXERCISED")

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


if __name__ == "__main__":
    if sys.argv[1:2] == ["sample"]:
        with open(sys.argv[2], "w", encoding="utf-8") as sample_file:
            sample_file.write(text(*sample()))
    else:
        unittest.main()
