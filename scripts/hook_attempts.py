#!/usr/bin/env python3
"""Check the attempt records of the hook tests in a test run's log (registers KI-498 and KI-501).

The members of `hook_run::descriptor_hold_tests` that try an event again write one line for each
attempt they begin and one for how it ended, past the test harness's capture:
`HOOK-ATTEMPT {json}`. This script holds the lines of one run's log against the plan in
`hook_attempts.json`, which the tests do not read. It fails where a record is cut, stands inside
another line, is missing, is there twice as two attempts or in two versions; where a member, a part
or a position of the plan is missing, a re-run or a member was not closed, or an event was tried
again without the reason that permits it; where a position was not exercised, a clean start did not
calibrate its part, or a re-run's exit and the harness's own result line disagree with the records;
where what a re-run printed is not here whole, with the digests its record has; and where the facts
beside an outcome contradict it, or one of them could not be read. The same line twice (a failing
member's message repeats its re-run's output) is one record.

The harness writes a member's result line in pieces (`test NAME ... `, `ok`), and a record can fall
between them: each is one write, a line feed before it and one after it. Such a result is put
together again: after its first piece only whole records of the known forms may stand, each with its
two line feeds, and then `ok`. Anything else there leaves the member without its result.

Usage: hook_attempts.py --system "$(uname -s)" LOG     (`Linux`, where the members exist, or `Darwin`)
Its last line is `HOOK-ATTEMPTS PASS: ...`, `HOOK-ATTEMPTS FAIL: ...` or, off Linux,
`HOOK-ATTEMPTS NOT APPLICABLE: ...`; exit 0, 1 and 0.
"""

import hashlib
import json
import os
import re
import sys

PREFIX = "HOOK-ATTEMPT "
FIELDS = {
    "run": ["pid", "began", "os", "arch"],
    "member": ["test", "parts"],
    "open": ["test", "part", "child"],
    "output": ["test", "part", "child", "stream", "chunk", "of", "text"],
    "child": ["test", "part", "child", "code", "result", "records", "stdout_sha256", "stderr_sha256"],
    "member-close": ["test", "children"],
    "calibrating": ["test", "part"],
    "calibrated": ["test", "part", "positions", "parts", "base", "verify"],
    "begin": ["test", "part", "series", "position", "session", "attempt", "of"],
    "end": ["test", "part", "series", "position", "session", "attempt", "of", "outcome", "why",
            "barrier", "refused", "unlisted", "starts", "marks", "base", "note", "start_records", "witness",
            "took_us", "limit_us"],
    "position": ["test", "part", "position", "session", "attempt", "recorded"],
    "summary": ["test", "part", "positions"],
}
VERSION = 2  # (1 had no `marks`, `took_us`, `limit_us` and no `output`)
OUTER = ("run", "member", "open", "output", "child", "member-close")
PLAIN_RETRY = ("out_of_time", "unlisted")
# Of a plain tool's end by its outcome: whether a launch was refused, and a listing.
PLAIN_FACTS = {"completed": (False, False), "out_of_time": (False, False), "unlisted": (False, True)}
# The facts that a test's helper may have been unable to read: then each is an object that says why.
READ = ("barrier", "starts", "marks", "base", "note", "start_records")
# The other records that are written past the harness's capture (the testkit's `rerun::record`), each
# in the forms it has. A line of no form, and one with another record's name in it, is none.
NAME = r"[A-Za-z_]\w*(?:::[A-Za-z_]\w*)*"
TEXT = r"(?:(?!(?:RECORD|OBSERVED|MEASURE|ATTEMPT) ).)+"
FLAG = "(?:true|false)"
FOUND = rf"complete={FLAG} inheritable=\d+ passed={FLAG}"
OTHERS = [re.compile(form) for form in (
    rf"PDOOR-RECORD clean-rerun test={NAME}",
    rf"PDOOR-RECORD item=1 commit=\S+ arch=\S+ {TEXT} test-arguments=(?:{TEXT})?",
    rf"PDOOR-RECORD item=2 proc-self-fd-readable={FLAG} metadata-complete={FLAG}",
    r"PDOOR-RECORD item=3 above-2=\d+ inheritable=\d+ clean-rerun-of-this-member=yes "
    r"\(every clean re-run of the suite: lines PDOOR-RECORD clean-rerun\)",
    r"PDOOR-RECORD item=4 the ordinary run's counts and any refusal: cargo's own lines in this job",
    rf"PDOOR-RECORD item=5 kind=\S+ entry {FOUND}; body {FOUND}",
    rf"PDOOR-RECORD item=6 kind=\S+ restarts=\d+ first-controller-started-git={FLAG} exit=\w+(?:\(-?\d+\))?",
    r"PDOOR-RECORD item=6,7 answers identical to the descriptor-free run: yes",
    rf"PDOOR-RECORD item=7 kind=\S+ restarts=\d+ descriptor-in-git={FLAG} marker-in-descendants={FLAG} "
    rf"first-controller-started-git={FLAG}",
    rf"PDOOR-RECORD item=7 hooks: session-start document-same={FLAG} state-same={FLAG}",
    rf"PDOOR-RECORD item=8 hidden-procfs control (?:not available: {TEXT}|ran: {TEXT} answered)",
    rf"PDOOR-OBSERVED \S+: without a restart {TEXT} }}; with one {TEXT} }}",
    rf"PDOOR-OBSERVED hidden-procfs member NOT RUN: {TEXT}",
    rf"PDOOR-OBSERVED stale-socket os=\S+: {TEXT} the socket it left reads Stale",
    rf"L8A-MEASURE (?:closed|clone held): round \d+ of \d+: {TEXT} }}",
    rf"L8A-MEASURE (?:closed|clone held): (?:PARTIAL )?rounds{TEXT}\]",
)]


def whole(value):
    return isinstance(value, int) and not isinstance(value, bool)


class Check:
    def __init__(self, plan, text):
        self.plan, self.text, self.wrong = plan, text, []
        self.records, self.copies = {}, 0
        self.lines, self.whole = text.split("\n"), set()

    def bad(self, why):
        self.wrong.append(why)

    def read(self):
        """The records by (run, process, number); a line that is not one whole record is wrong."""
        for number, line in enumerate(self.lines, 1):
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
            if not need or kind not in FIELDS or missing or record["v"] != VERSION:
                self.bad(f"line {number}: a record of an unknown form ({kind!r}, without {missing})")
                continue
            if not (whole(record["process"]) and whole(record["seq"])):
                self.bad(f"line {number}: a record without its number")
                continue
            self.whole.add(number - 1)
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

    def record_at(self, at):
        """Whether line `at` (from 0) is one whole record: an attempt's, or of `OTHERS`."""
        line = self.lines[at] if at < len(self.lines) else ""
        return at in self.whole or any(form.fullmatch(line) for form in OTHERS)

    def results(self, member):
        """What the harness says of `member`, once for each line that begins its result: the rest of
        that line, or, where nothing is left on it, what follows it after whole framed records only."""
        begins, said = f"test {self.plan['module']}::{member} ... ", []
        for at, line in enumerate(self.lines):
            if not line.startswith(begins):
                continue
            rest, end = line[len(begins):], at
            if not rest and self.record_at(at + 1):
                # The record's first line feed ended the line. Its last one ends its own, and the next
                # record's first one is then an empty line.
                end = at + 1
                while self.lines[end + 1:end + 2] == [""] and self.record_at(end + 2):
                    end += 2
                end += 1
                rest = self.lines[end] if end < len(self.lines) else ""
            plain = re.fullmatch(r"\S+", rest) if end == at else rest == "ok"
            said.append(rest if plain else f"lines {at + 1} to {end + 1}: {rest[:120]!r}")
        return said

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
        printed = {record["child"] for record in outer if record["kind"] == "output"}
        for process in ({key[1] for key in self.records} | printed) - {0} - set(children["open"]):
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
        self.printed(name, number, opened, closed, records)

    def printed(self, name, number, opened, closed, records):
        """All that the re-run printed is here, and is what its own record says of it."""
        text = {}
        for stream in ("stdout", "stderr"):
            chunks = [r for r in self.outer if r["kind"] == "output" and (r["child"], r["stream"]) == (number, stream)]
            if any((r["test"], r["part"]) != (opened["test"], opened["part"]) for r in chunks):
                self.bad(f"{name}: raw {stream} of another")
            count = [(r["chunk"], r["of"]) for r in chunks]
            if not chunks or count != [(n, len(chunks)) for n in range(1, len(chunks) + 1)]:
                self.bad(f"{name}: its raw {stream} is not whole: {count[:20]}")
                return
            text[stream] = "".join(str(r["text"]) for r in chunks)
            if hashlib.sha256(text[stream].encode("utf-8", "replace")).hexdigest() != closed[f"{stream}_sha256"]:
                self.bad(f"{name}: its raw {stream} has another digest than its record says")
        results = [line for line in text["stdout"].split("\n") if line.startswith("test result: ")]
        if results[:1] != ([] if closed["result"] is None else [f"test result: {closed['result']}"]):
            self.bad(f"{name}: its raw stdout has another result than its record says: {results}")
        own = [line for line in text["stderr"].split("\n") if line.startswith(PREFIX)]
        if own != [self.records[(str(r["id"]), r["process"], r["seq"])][0] for r in records]:
            self.bad(f"{name}: its raw stderr has other records than were passed on")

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

    def counted(self, name, end):
        """An outcome that is credited, or permits another attempt, has all its facts, and each start it
        counted was marked."""
        lost = [fact for fact in READ if isinstance(end[fact], dict)]
        if lost:
            self.bad(f"{name}: {end['outcome']}, and facts were not read: {lost}")
        elif not whole(end["starts"]) or not whole(end["marks"]) or end["starts"] != end["marks"]:
            self.bad(f"{name}: {end['outcome']}, with {end['starts']} starts and {end['marks']} marks")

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
        verify = clean["verify"]
        ordered = isinstance(verify, list) and len(verify) == 3 and all(whole(n) for n in verify)
        if not ordered or not 0 <= verify[0] < verify[1] < verify[2] < plan["positions"]:
            self.bad(f"{name}: calibrated without the three starts, in order, that verify the base: {verify}")
            return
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
                self.counted(at, end)
                self.retried(at, end, clean["base"])
            begin, last = tries[-1]
            exercised = last["outcome"] == "exercised" and last["refused"] is True
            # (position 0 is held before the first launch: its barrier is not reached and nothing starts)
            if not exercised or last["barrier"] is not (position > 0) or not isinstance(last["unlisted"], bool):
                self.bad(f"{at}: NOT EXERCISED: {last['outcome']}: {last['why']}: refused {last['refused']}, "
                         f"barrier {last['barrier']}, unlisted {last['unlisted']}")
            if exercised:
                self.counted(at, last)
                # (more than the position is right: the hold ends at the first refusal, and starts go on)
                starts = last["starts"]
                if whole(starts) and (starts < position or position == 0 and starts != 0):
                    self.bad(f"{at}: exercised, and {starts} starts do not reach it")
            held = [(r["session"], r["attempt"]) for r in done if r["position"] == position]
            if held != [(begin["session"], begin["attempt"])]:
                self.bad(f"{at}: its hold and recovery are not recorded once: {held}")
            # (the held start itself recorded the base only where all three starts that verify it are done)
            if any(r["recorded"] is not (position > verify[2]) for r in done if r["position"] == position):
                self.bad(f"{at}: the held start's own record of the base is not as after start {verify[2]}")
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
            for _, end in tries:
                self.plain_end(f"{at}, attempt {end['attempt']}", end)

    def plain_end(self, at, end):
        """The facts beside a plain end's outcome are that outcome's. A barrier that was reached is no
        contradiction here: these ends stand still at theirs on purpose."""
        outcome, time = end["outcome"], self.plan["plain_time"]
        if not whole(end["took_us"]) or not whole(end["limit_us"]) or end["limit_us"] != time["limit_us"]:
            self.bad(f"{at}: {outcome}, took {end['took_us']} us of {end['limit_us']}, the plan has {time['limit_us']}")
            return
        if outcome not in PLAIN_FACTS:
            # (the one that is planned: its event is refused for a start that was not counted)
            why, noted = str(end["why"]), f"{self.plan['uncounted']}: {end['starts']} starts and {end['marks']} marks; "
            if noted not in why or end["starts"] == end["marks"]:
                self.bad(f"{at}: {outcome}, and no start was uncounted: {why[:200]}")
            return
        self.counted(at, end)
        refused, unlisted = PLAIN_FACTS[outcome]
        if end["refused"] is not refused or end["unlisted"] is not unlisted or not isinstance(end["barrier"], bool):
            self.bad(f"{at}: {outcome}, and its facts say otherwise: refused {end['refused']}, "
                     f"unlisted {end['unlisted']}, barrier {end['barrier']}")
        if outcome == "completed" and not re.fullmatch("[0-9a-f]{40,64}", str(end["base"])):
            self.bad(f"{at}: completed, and it kept no base: {end['base']}")
        if outcome == "out_of_time":
            if end["took_us"] < time["limit_us"]:
                self.bad(f"{at}: out of time after {end['took_us']} us of {time['limit_us']}")
            if not any(re.fullmatch(reason, str(end["why"])) for reason in time["reasons"]):
                self.bad(f"{at}: out of time for another reason: {end['why']}")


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
    if system not in ("Linux", "Darwin"):
        print(f"HOOK-ATTEMPTS FAIL: the system {system!r} is neither Linux nor Darwin")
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
