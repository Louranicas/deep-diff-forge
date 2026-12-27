#!/usr/bin/env python3
"""Check the attempt records of the hook tests in a test run's log (registers KI-498 and KI-501).

The members of `hook_run::descriptor_hold_tests` that try an event again write one line for each
attempt they begin and one for how it ended, past the test harness's capture:
`HOOK-ATTEMPT {json}`. This script holds the lines of one run's log against the plan in
`hook_attempts.json`, which the tests do not read. It fails where a record is cut, stands inside
another line, is missing, is there twice as two attempts or in two versions; where a member, a part
or a position of the plan is missing, a re-run or a member was not closed, or an event was tried
again without the reason that permits it; where a position was not exercised, a clean start did not
calibrate its part, or a re-run's exit and the harness's own result line disagree with the records.
The same line twice (a failing member's message repeats its re-run's output) is one record.

Usage: hook_attempts.py --system "$(uname -s)" LOG     (the members exist on Linux only)
Its last line is `HOOK-ATTEMPTS PASS: ...`, `HOOK-ATTEMPTS FAIL: ...` or, off Linux,
`HOOK-ATTEMPTS NOT APPLICABLE: ...`; exit 0, 1 and 0.
"""

import json
import os
import re
import sys

PREFIX = "HOOK-ATTEMPT "
FIELDS = {
    "run": ["pid", "began", "os", "arch"],
    "member": ["test", "parts"],
    "open": ["test", "part", "child"],
    "child": ["test", "part", "child", "code", "result", "records", "stdout_sha256", "stderr_sha256"],
    "member-close": ["test", "children"],
    "calibrating": ["test", "part"],
    "calibrated": ["test", "part", "positions", "parts", "base"],
    "begin": ["test", "part", "series", "position", "session", "attempt", "of"],
    "end": ["test", "part", "series", "position", "session", "attempt", "of", "outcome", "why",
            "barrier", "refused", "unlisted", "starts", "base", "note", "start_records", "witness"],
    "position": ["test", "part", "position", "session", "attempt", "recorded"],
    "summary": ["test", "part", "positions"],
}
OUTER = ("run", "member", "open", "child", "member-close")
PLAIN_RETRY = ("out_of_time", "unlisted")


def whole(value):
    return isinstance(value, int) and not isinstance(value, bool)


class Check:
    def __init__(self, plan, text):
        self.plan, self.text, self.wrong = plan, text, []
        self.records, self.copies = {}, 0

    def bad(self, why):
        self.wrong.append(why)

    def read(self):
        """The records by (run, process, number); a line that is not one whole record is wrong."""
        for number, line in enumerate(self.text.split("\n"), 1):
            if PREFIX not in line:
                continue
            if not line.startswith(PREFIX):
                self.bad(f"line {number}: a record inside another line: {line[:120]!r}")
                continue
            try:
                record = json.loads(line[len(PREFIX):])
            except ValueError as error:
                self.bad(f"line {number}: a record that is cut or mixed: {error}")
                continue
            if not isinstance(record, dict):
                self.bad(f"line {number}: a record that is no object")
                continue
            kind = record.get("kind")
            need = ["v", "id", "process", "seq"] + FIELDS.get(kind, []) if isinstance(kind, str) else []
            missing = [name for name in need if name not in record]
            if not need or kind not in FIELDS or missing or record["v"] != 1:
                self.bad(f"line {number}: a record of an unknown form ({kind!r}, without {missing})")
                continue
            if not (whole(record["process"]) and whole(record["seq"])):
                self.bad(f"line {number}: a record without its number")
                continue
            key = (str(record["id"]), record["process"], record["seq"])
            if key not in self.records:
                self.records[key] = (line, record)
            elif self.records[key][0] == line:
                self.copies += 1
            else:
                self.bad(f"line {number}: another version of record {key}")

    def of(self, process):
        found = [(key[2], record) for key, (_, record) in self.records.items() if key[1] == process]
        found.sort(key=lambda pair: pair[0])
        numbers = [number for number, _ in found]
        if numbers != list(range(1, len(numbers) + 1)):
            self.bad(f"process {process}: records are missing: numbers {numbers[:40]}")
        return [record for _, record in found]

    def results(self, member):
        name = re.escape(f"{self.plan['module']}::{member}")
        return re.findall(rf"^test {name} \.\.\. (\S+)$", self.text, re.MULTILINE)

    def run(self):
        self.read()
        runs = {key[0] for key in self.records}
        if len(runs) != 1:
            self.bad(f"records of {len(runs)} runs, not of one")
            return
        outer = self.of(0)
        if [record["kind"] for record in outer[:1]] != ["run"] or sum(r["kind"] == "run" for r in outer) != 1:
            self.bad("the run did not begin with its own record, once")
        for record in outer:
            if record["kind"] not in OUTER:
                self.bad(f"a record of a re-run from the harness's process: {record['kind']}")
        children = {}
        for kind in ("open", "child"):
            children[kind] = {}
            for record in (r for r in outer if r["kind"] == kind):
                if record["child"] in children[kind]:
                    self.bad(f"re-run {record['child']}: two records `{kind}`")
                children[kind][record["child"]] = record
        for process in {key[1] for key in self.records} - {0} - set(children["open"]):
            self.bad(f"re-run {process}: records, and it was never opened")
        self.outer, self.children, self.seen = outer, children, {}
        for number, opened in sorted(children["open"].items()):
            self.child(number, opened)
        members = dict.fromkeys(self.plan["sweep"]["members"])
        members.update(dict.fromkeys(self.plan["plain"]))
        for member in members:
            self.member(member)
        for number, records in sorted(self.seen.items()):
            test = self.short(children["open"][number]["test"])
            if test not in members and any(record["kind"] == "begin" for record in records):
                self.bad(f"{test}: it tries again and is not in the plan")

    def short(self, test):
        return str(test).split("::")[-1]

    def of_member(self, member):
        return [n for n, r in sorted(self.children["open"].items()) if self.short(r["test"]) == member]

    def child(self, number, opened):
        """One re-run: it was closed, by its own end, and none of its records is lost."""
        records = self.of(number)
        self.seen[number] = records
        name = f"re-run {number} ({self.short(opened['test'])}, part {opened['part']})"
        closed = self.children["child"].get(number)
        if closed is None:
            self.bad(f"{name}: never closed")
            return
        if (closed["test"], closed["part"]) != (opened["test"], opened["part"]):
            self.bad(f"{name}: closed as another")
        if closed["records"] != len(records):
            self.bad(f"{name}: {closed['records']} records were passed on, {len(records)} are here")
        for record in records:
            if record["kind"] in OUTER or (record["test"], record["part"]) != (opened["test"], opened["part"]):
                self.bad(f"{name}: a record of another: {record['kind']} {record.get('test')}")

    def member(self, member):
        parts = self.plan["sweep"]["members"].get(member)
        want = list(range(*parts)) if parts else [None]
        opened = [r for r in self.outer if r["kind"] == "member" and self.short(r["test"]) == member]
        if len(opened) != 1:
            self.bad(f"{member}: {len(opened)} records `member`, not 1")
        elif opened[0]["parts"] != parts:
            self.bad(f"{member}: parts {opened[0]['parts']}, the plan has {parts}")
        numbers = self.of_member(member)
        have = [self.children["open"][n]["part"] for n in numbers]
        if have != want:
            self.bad(f"{member}: parts begun {have}, the plan has {want}")
        closes = [r for r in self.outer if r["kind"] == "member-close" and self.short(r["test"]) == member]
        if [r["children"] for r in closes] != [len(want)]:
            self.bad(f"{member}: not closed once with {len(want)} re-runs")
        results = self.results(member)
        if results != ["ok"]:
            self.bad(f"{member}: the harness's result lines are {results}, not one `ok`")
        for number in numbers:
            closed = self.children["child"].get(number)
            if closed and (closed["code"] != 0 or not str(closed["result"]).startswith("ok. 1 passed; 0 failed;")):
                self.bad(f"{member}: re-run {number} ended with {closed['code']}, {closed['result']!r}")
            if parts:
                self.sweep(member, self.children["open"][number]["part"], self.seen.get(number, []))
            else:
                self.plain(member, self.seen.get(number, []))

    def attempts(self, name, records):
        """The attempts among `records`, in order: [(begin, end)]; each began and ended once."""
        same = ("series", "position", "session", "attempt", "of")
        out, now, sessions = [], None, set()
        for record in records:
            if record["kind"] == "begin":
                if now is not None:
                    self.bad(f"{name}: attempt {now['session']} never ended")
                if record["session"] in sessions:
                    self.bad(f"{name}: attempt {record['session']} twice")
                sessions.add(record["session"])
                now = record
            elif record["kind"] == "end":
                if now is None or any(now[f] != record[f] for f in same):
                    self.bad(f"{name}: an end without its beginning: {record['session']}")
                else:
                    out.append((now, record))
                now = None
        if now is not None:
            self.bad(f"{name}: attempt {now['session']} never ended")
        for begin, _ in out:
            if begin["of"] != self.plan["attempts"]:
                self.bad(f"{name}: attempts of {begin['of']}, the plan has {self.plan['attempts']}")
        return out

    def numbered(self, name, tries):
        numbers = [begin["attempt"] for begin, _ in tries]
        if numbers != list(range(1, len(numbers) + 1)) or len(numbers) > self.plan["attempts"]:
            self.bad(f"{name}: attempts numbered {numbers}")

    def sweep(self, member, part, records):
        name = f"{member}, part {part}"
        plan = self.plan["sweep"]
        kinds = [r["kind"] for r in records]
        if kinds[:1] != ["calibrating"] or kinds.count("calibrating") != 1:
            self.bad(f"{name}: no beginning of its calibration")
        clean = [r for r in records if r["kind"] == "calibrated"]
        if len(clean) != 1 or kinds[1:2] != ["calibrated"]:
            self.bad(f"{name}: FAILED CALIBRATION: no clean start was completed first")
            return
        clean = clean[0]
        if (clean["positions"], clean["parts"]) != (plan["positions"], plan["parts"]):
            self.bad(f"{name}: calibrated {clean['positions']} positions in {clean['parts']} parts, "
                     f"the plan has {plan['positions']} in {plan['parts']}")
        want = list(range(part, plan["positions"], plan["parts"]))
        tried = {}
        for pair in self.attempts(name, records):
            if pair[0]["series"] != "sweep":
                self.bad(f"{name}: a series {pair[0]['series']!r}")
            tried.setdefault(pair[0]["position"], []).append(pair)
        if list(tried) != want:
            self.bad(f"{name}: positions tried {list(tried)}, the plan has {want}")
        done = [r for r in records if r["kind"] == "position"]
        for position, tries in tried.items():
            at = f"{name}, position {position}"
            self.numbered(at, tries)
            for _, end in tries[:-1]:
                self.retried(at, end, clean["base"])
            begin, last = tries[-1]
            exercised = last["outcome"] == "exercised" and last["refused"] is True
            if not exercised or not (last["barrier"] is True or position == 0):
                self.bad(f"{at}: NOT EXERCISED: {last['outcome']}: {last['why']}")
            held = [(r["session"], r["attempt"]) for r in done if r["position"] == position]
            if held != [(begin["session"], begin["attempt"])]:
                self.bad(f"{at}: its hold and recovery are not recorded once: {held}")
        if [r["position"] for r in done] != want:
            self.bad(f"{name}: positions done {[r['position'] for r in done]}, the plan has {want}")
        ends = [r["positions"] for r in records if r["kind"] == "summary"]
        if ends != [want] or kinds[-1] != "summary":
            self.bad(f"{name}: its last record is not one summary of {want}: {ends}")

    def retried(self, at, end, base):
        """An attempt after which there is another: it may be so only for the start's own time."""
        what = f"{at}, attempt {end['attempt']}: tried again without the reason that permits it"
        if end["outcome"] != "retry" or any(end[f] is not False for f in ("barrier", "refused", "unlisted")):
            self.bad(f"{what}: {end['outcome']}, barrier {end['barrier']}, refused {end['refused']}, "
                     f"unlisted {end['unlisted']}")
            return
        if (end["base"], end["note"], end["start_records"]) != (base, False, [base]):
            self.bad(f"{what}: base {end['base']}, note {end['note']}, start records {end['start_records']}")
        unread = end["witness"] if isinstance(end["witness"], list) else []
        for link in unread:
            facts = [link.get(f) for f in ("limit_us", "left_at_call_us", "left_at_result_us")]
            own = link.get("timed_out") is True and all(whole(f) for f in facts)
            if not own or facts[0] < facts[1] or facts[2] != 0 or link.get("link") not in ("patch", "commits"):
                self.bad(f"{what}: {link}")
        if not unread:
            self.bad(f"{what}: no witness")

    def plain(self, member, records):
        want = self.plan["plain"][member]
        series = {}
        for pair in self.attempts(member, records):
            series.setdefault(pair[0]["series"], []).append(pair)
        if list(series) != list(want):
            self.bad(f"{member}: series {list(series)}, the plan has {list(want)}")
        for name, tries in series.items():
            at = f"{member}, series {name}"
            self.numbered(at, tries)
            ends = [end["outcome"] for _, end in tries]
            plan = want.get(name)
            if any(end not in PLAIN_RETRY for end in ends[:-1]):
                self.bad(f"{at}: tried again without the reason that permits it: {ends}")
            if plan == "completed":
                if ends[-1] != "completed":
                    self.bad(f"{at}: NOT COMPLETED: {ends}")
            elif ends != plan:
                self.bad(f"{at}: ends {ends}, the plan has {plan}")


def check(plan, text):
    """What is wrong with the records of `text`, and what to say of them where nothing is."""
    done = Check(plan, text)
    done.run()
    ends = [r for _, r in done.records.values() if r["kind"] == "end"]
    said = (f"{len(done.records)} records ({done.copies} copies), {len(ends)} attempts, "
            f"{sum(r['outcome'] == 'retry' for r in ends)} of the sweep's tried again, "
            f"{sum(r['outcome'] == 'exercised' for r in ends)} of {plan['sweep']['positions']} positions exercised")
    if not done.wrong and sum(r["outcome"] == "exercised" for r in ends) != plan["sweep"]["positions"]:
        done.bad("the positions exercised are not the plan's number")
    return done.wrong, said


def main(args):
    if len(args) != 3 or args[0] != "--system":
        print(__doc__)
        return 2
    system, log = args[1:]
    with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "hook_attempts.json"), encoding="utf-8") as f:
        plan = json.load(f)
    try:
        with open(log, encoding="utf-8", errors="replace", newline="") as f:
            text = f.read()
    except OSError as error:
        print(f"HOOK-ATTEMPTS FAIL: the log cannot be read: {error}")
        return 1
    if system != "Linux":
        if PREFIX in text:
            print(f"HOOK-ATTEMPTS FAIL: records on {system}, where the members do not exist")
            return 1
        print(f"HOOK-ATTEMPTS NOT APPLICABLE: the members are Linux's, this is {system}")
        return 0
    wrong, said = check(plan, text)
    for why in wrong[:200]:
        print(f"hook attempts: {why}")
    print(f"HOOK-ATTEMPTS {'FAIL' if wrong else 'PASS'}: {said}" + (f"; {len(wrong)} wrong" if wrong else ""))
    return 1 if wrong else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
