#!/usr/bin/env python3
"""Regressions for the soak's leak checks (scripts/security/daemon_soak.py): each check must
fail on the growth it names, pass on a flat run, and report a short run as unmeasured rather
than passed. And for the flood probe's decisions (lane GATE of 0.11.2): what a slot holder's
answer shows, and what an answer past every slot shows, judged by the silent pair whenever it
came."""

from __future__ import annotations

import pathlib
import sys
import unittest
from typing import Any
from unittest import mock

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import daemon_soak  # noqa: E402

N = daemon_soak.MIN_GROWTH_SAMPLES


def samples(rss: list[int], fds: list[int]) -> list[dict[str, object]]:
    hostile = [{"iteration": 0, "alive": True, "vm_rss": "999999 kB", "fd_count": 99}]
    return hostile + [
        {"iteration": i + 1, "alive": True, "vm_rss": f"{r} kB", "fd_count": f}
        for i, (r, f) in enumerate(zip(rss, fds))
    ]


def done(code: int, stdout: str, stderr: str = "") -> "daemon_soak.subprocess.CompletedProcess[str]":
    return daemon_soak.subprocess.CompletedProcess(["metrics"], code, stdout, stderr)


class Metrics(unittest.TestCase):
    """The receipt keeps the daemon's counters, or says why it could not read them."""

    def test_the_counters_are_kept(self) -> None:
        answer = '{"jsonrpc":"2.0","id":1,"result":{"engine":{"panics":0}}}'
        self.assertEqual(daemon_soak.metrics_record(done(0, answer)), {"engine": {"panics": 0}})

    def test_a_failed_read_is_an_error_not_empty_counters(self) -> None:
        self.assertIn("error", daemon_soak.metrics_record(done(6, "", "no answer")))
        self.assertIn("error", daemon_soak.metrics_record(done(0, "garbage")))
        self.assertIn("error", daemon_soak.metrics_record(done(0, '{"error":{"code":8}}')))


class Growth(unittest.TestCase):
    def test_a_flat_run_shows_no_growth(self) -> None:
        self.assertEqual(
            daemon_soak.growth(samples([5000] * N, [7] * N)),
            {"samples": N, "rss_growth_kib": 0, "fd_growth": 0},
        )

    def test_rss_that_climbs_is_measured_from_after_the_warm_up(self) -> None:
        # The warm-up window (the first GROWTH_WINDOW samples) is ignored, so a high start does
        # not hide a later climb, and the hostile samples (iteration 0) are never counted.
        rss = [90000] * daemon_soak.GROWTH_WINDOW + list(range(1000, 1000 + 100 * (N - daemon_soak.GROWTH_WINDOW), 100))
        measured = daemon_soak.growth(samples(rss, [7] * N))
        assert measured is not None
        self.assertEqual(measured["rss_growth_kib"], 100 * (N - 2 * daemon_soak.GROWTH_WINDOW))

    def test_leaked_fds_are_counted(self) -> None:
        fds = [7] * (N - daemon_soak.GROWTH_WINDOW) + [7 + 5] * daemon_soak.GROWTH_WINDOW
        measured = daemon_soak.growth(samples([5000] * N, fds))
        assert measured is not None
        self.assertEqual(measured["fd_growth"], 5)
        self.assertGreater(measured["fd_growth"], daemon_soak.MAX_FD_GROWTH)

    def test_a_short_run_is_unmeasured_not_passed(self) -> None:
        self.assertIsNone(daemon_soak.growth(samples([5000] * (N - 1), [7] * (N - 1))))

    def test_a_sample_without_rss_does_not_count(self) -> None:
        rows = samples([5000] * N, [7] * N)
        rows[-1]["vm_rss"] = "unknown"
        self.assertIsNone(daemon_soak.growth(rows))


class Clock:
    """A monotonic clock a test moves: sleep advances it."""

    def __init__(self, now: float) -> None:
        self.now = now
        self.slept: list[float] = []

    def __call__(self) -> float:
        return self.now

    def sleep(self, seconds: float) -> None:
        self.slept.append(seconds)
        self.now += seconds


class Silent:
    """A silent connection as the probe reads it without blocking: open (nothing to read),
    closed by the daemon (end of stream) or reset."""

    def __init__(self, state: str) -> None:
        self.state = state
        self.reads = 0

    def setblocking(self, flag: bool) -> None:
        pass

    def recv(self, size: int) -> bytes:
        self.reads += 1
        if self.state == "closed":
            return b""
        if self.state == "reset":
            raise ConnectionResetError
        raise BlockingIOError


ANSWER = b'{"id":7,"jsonrpc":"2.0","result":{"status":"ok"}}\n'


class FloodDecisions(unittest.TestCase):
    def test_an_early_answer_with_the_pair_open_is_against_the_daemon(self) -> None:
        clock, pair = Clock(100.0), [Silent("open"), Silent("open")]
        clock.now = 100.01
        with self.assertRaisesRegex(RuntimeError, "served past every slot, 0.01 s after"):
            daemon_soak.excess_verdict(ANSWER, pair, 100.0, clock=clock, sleep=clock.sleep)
        self.assertEqual([round(t, 2) for t in clock.slept], [3.99])
        self.assertEqual([s.reads for s in pair], [1, 1])

    def test_a_late_answer_with_the_pair_open_is_against_the_daemon(self) -> None:
        # (Astra's GATE-A-M1: seen 4.1 s after the pair was made, the answer was made again
        # with no look at the pair, and a later attempt passed)
        clock, pair = Clock(104.1), [Silent("open"), Silent("open")]
        with self.assertRaisesRegex(RuntimeError, "served past every slot, 4.10 s after"):
            daemon_soak.excess_verdict(ANSWER, pair, 100.0, clock=clock, sleep=clock.sleep)
        self.assertEqual([s.reads for s in pair], [1, 1])

    def test_a_pair_the_daemon_closed_makes_the_attempt_inconclusive(self) -> None:
        for state in ("closed", "reset"):
            clock = Clock(100.2)
            pair = [Silent("open"), Silent(state)]
            self.assertEqual(
                daemon_soak.excess_verdict(ANSWER, pair, 100.0, clock=clock, sleep=clock.sleep),
                "inconclusive",
                state,
            )

    def test_no_answer_is_only_no_answer(self) -> None:
        clock, pair = Clock(100.0), [Silent("open"), Silent("open")]
        self.assertEqual(daemon_soak.excess_verdict(b"", pair, 100.0, clock=clock, sleep=clock.sleep), "unanswered")
        self.assertEqual([s.reads for s in pair], [0, 0])

    def test_a_holder_answer_is_read_by_its_id_and_error_code(self) -> None:
        nonesuch = b'{"id":9,"jsonrpc":"2.0","error":{"code":-32601,"message":"method not found: daemon.nonesuch"}}'
        # (a control slot's refusal has a null id, as serve.rs's `refusal` writes it)
        busy = b'{"error":{"code":8,"message":"the daemon is at its connection limit"},"id":null,"jsonrpc":"2.0"}'
        self.assertEqual(daemon_soak.holder_answer(nonesuch, 1), "data")
        self.assertEqual(daemon_soak.holder_answer(busy, 1), "busy")
        self.assertEqual(daemon_soak.holder_answer(b"", 1), "busy")
        # (busy is the shape a control slot's refusal has, its id there and null: one with no id,
        # or with the request's id, is no answer a control slot gives; and a code is an integer:
        # 8.0 is not 8; lane GATE-2)
        for wrong in (
            b'{"id":9,"jsonrpc":"2.0","result":"method not found"}',
            nonesuch.replace(b'"id":9', b'"id":8'),
            b"not json",
            busy.replace(b'"id":null,', b""),
            busy.replace(b'"id":null', b'"id":9'),
            busy.replace(b'"code":8', b'"code":8.0'),
            nonesuch.replace(b'"code":-32601', b'"code":-32601.0'),
        ):
            with self.assertRaisesRegex(RuntimeError, "holder 3: daemon.nonesuch was answered with neither", msg=repr(wrong)):
                daemon_soak.holder_answer(wrong, 3)


NONESUCH = b'{"id":9,"jsonrpc":"2.0","error":{"code":-32601,"message":"method not found: daemon.nonesuch"}}\n'
BUSY = b'{"error":{"code":8,"message":"the daemon is at its connection limit"},"id":null,"jsonrpc":"2.0"}\n'


class Connection:
    """A connection the flood probe makes, as a test double, by the order it was made (holders
    0 to 7, then the silent pairs): what it sent last decides what read_line gives it; a silent
    one is read without blocking as open, or closed when `closed` says so of its number; its
    connect is refused when its number is in `refused`; its close fails when its number is in
    `close_fails`."""

    made: list["Connection"] = []
    closed: Any = staticmethod(lambda number: False)
    refused: set[int] = set()
    close_fails: set[int] = set()
    close_fails_once: set[int] = set()
    closes: list[int] = []

    def __init__(self, *args: object) -> None:
        self.number = len(Connection.made)
        Connection.made.append(self)
        self.sent = b""

    def settimeout(self, seconds: float) -> None:
        pass

    def setblocking(self, flag: bool) -> None:
        pass

    def connect(self, path: str) -> None:
        if self.number in Connection.refused:
            raise ConnectionRefusedError(111, "Connection refused")

    def sendall(self, payload: bytes) -> None:
        self.sent = payload

    def recv(self, size: int) -> bytes:
        if Connection.closed(self.number):
            return b""
        raise BlockingIOError

    def close(self) -> None:
        Connection.closes.append(self.number)
        if self.number in Connection.close_fails_once:
            Connection.close_fails_once.discard(self.number)
            raise OSError(5, "fixture-first-close")
        if self.number in Connection.close_fails:
            raise OSError(5, "fixture-close")


class FloodProbe(unittest.TestCase):
    """The flood probe end to end on test doubles (its connections, its clock): what it says
    after an inconclusive attempt (lane GATE-2, register KI-371, from Astra's confirming read of
    lane GATE, row 1)."""

    def flood(
        self,
        extras: list[bytes],
        recovery: object,
        *,
        closed: Any = None,
        refused: frozenset[int] = frozenset(),
        close_fails: frozenset[int] = frozenset(),
        close_fails_once: frozenset[int] = frozenset(),
        control: bytes = ANSWER,
    ) -> dict[str, object]:
        """Run flood_probe: every holder on a data slot; the control slot answers health and
        refuses work; the connection past each silent pair answered by `extras` in turn (by
        default the first pair's second connection closed by the daemon, `closed` otherwise);
        then `recovery` (a function) for each health after the flood. `refused` and
        `close_fails` as Connection's; `control` the control slot's answer to health; an extra
        that is an exception is raised where that answer would be read."""
        clock = Clock(100.0)
        answers: list[Any] = [control, BUSY] + extras

        def answer_or_closed(path: object, payload: bytes) -> bytes:
            if not answers:
                return recovery()  # type: ignore[operator,no-any-return]
            answer = answers.pop(0)
            if isinstance(answer, BaseException):
                raise answer
            return answer  # type: ignore[no-any-return]

        def read_line(connection: Connection) -> bytes:
            return ANSWER if b"daemon.health" in connection.sent else NONESUCH

        Connection.made, Connection.closes = [], []
        Connection.closed = staticmethod(closed or (lambda number: number == daemon_soak.MAX_CONNECTIONS + 1))
        Connection.refused, Connection.close_fails = set(refused), set(close_fails)
        Connection.close_fails_once = set(close_fails_once)
        with (
            mock.patch.object(daemon_soak.socket, "socket", Connection),
            mock.patch.object(daemon_soak, "answer_or_closed", answer_or_closed),
            mock.patch.object(daemon_soak, "read_line", read_line),
        ):
            return daemon_soak.flood_probe(pathlib.Path("unused"), clock=clock, sleep=clock.sleep)

    def test_a_recovery_that_never_comes_keeps_the_inconclusive_attempt(self) -> None:
        # attempt 1: answered, and one of its pair closed by the daemon: inconclusive; attempt 2:
        # unanswered; then health is never answered ok again (before, the failure said only "the
        # daemon did not serve again after the flood ended")
        with self.assertRaises(Exception) as failed:
            self.flood([ANSWER, b""], lambda: b"")
        said = str(failed.exception)
        self.assertIn("the daemon did not serve again after the flood ended", said)
        self.assertIn("earlier inconclusive attempts: [{'attempt': 1, ", said)
        self.assertIn('"status":"ok"', said)

    def test_a_recovery_that_cannot_connect_keeps_the_inconclusive_attempt(self) -> None:
        def refused() -> bytes:
            raise ConnectionRefusedError(111, "Connection refused")

        with self.assertRaises(Exception) as failed:
            self.flood([ANSWER, b""], refused)
        said = str(failed.exception)
        self.assertIn("the daemon did not serve again after the flood ended: ConnectionRefusedError", said)
        self.assertIn("earlier inconclusive attempts: [{'attempt': 1, ", said)

    def test_a_recovery_keeps_the_inconclusive_attempt_in_the_receipt(self) -> None:
        receipt = self.flood([ANSWER, b""], lambda: ANSWER)
        self.assertEqual(receipt["recovered"], True)
        attempts = receipt["inconclusive_attempts"]
        assert isinstance(attempts, list)
        self.assertEqual([attempt["attempt"] for attempt in attempts], [1])

    def test_an_error_or_another_reply_after_the_flood_is_not_health(self) -> None:
        # (Astra's finding 1 of lane GATE-2: a byte search for "ok" credited both)
        for reply in (
            b'{"id":7,"jsonrpc":"2.0","error":{"code":-32603,"message":"ok"}}\n',
            b'{"id":8,"jsonrpc":"2.0","result":{"status":"ok"}}\n',
        ):
            with self.assertRaises(Exception, msg=repr(reply)) as failed:
                self.flood([ANSWER, b""], lambda reply=reply: reply)
            said = str(failed.exception)
            self.assertIn("the daemon did not serve again after the flood ended", said)
            self.assertIn("earlier inconclusive attempts: [{'attempt': 1, ", said)

    def test_a_silent_pair_that_cannot_connect_keeps_the_inconclusive_attempt(self) -> None:
        # the second pair's first connection is refused (the reviewer's plant r1 of lane GATE-2)
        second_pair = frozenset({daemon_soak.MAX_CONNECTIONS + 2})
        with self.assertRaises(Exception) as failed:
            self.flood([ANSWER, b""], lambda: ANSWER, refused=second_pair)
        said = str(failed.exception)
        self.assertIn("the silent pair or the connection past it failed: ConnectionRefusedError", said)
        self.assertIn("earlier inconclusive attempts: [{'attempt': 1, ", said)

    def test_retries_exhausted_lists_every_attempt(self) -> None:
        # every pair has its second connection closed by the daemon, so every attempt is
        # inconclusive, 4 s each, until SETTLE (the reviewer's plant r2 of lane GATE-2)
        with self.assertRaises(Exception) as failed:
            self.flood([ANSWER] * 10, lambda: ANSWER, closed=lambda number: number > daemon_soak.MAX_CONNECTIONS and number % 2 == 1)
        said = str(failed.exception)
        self.assertIn("inconclusive: no pair of silent connections held both control slots", said)
        self.assertIn("in 5 attempts: [{'attempt': 1, ", said)
        self.assertIn("{'attempt': 5, ", said)

    def test_a_holder_that_cannot_be_closed_is_said_with_the_attempts(self) -> None:
        # (Astra's finding 3 of lane GATE-2: the close's bare OSError was the only failure)
        with self.assertRaises(Exception) as failed:
            self.flood([ANSWER, b""], lambda: ANSWER, close_fails=frozenset({0}))
        said = str(failed.exception)
        self.assertIn("closing the holders failed: [\"OSError(5, 'fixture-close')\"]", said)
        self.assertIn("earlier inconclusive attempts: [{'attempt': 1, ", said)
        # every holder was still closed after the first close failed
        self.assertTrue(set(range(daemon_soak.MAX_CONNECTIONS)) <= set(Connection.closes), Connection.closes)
        # a failure under way stays the failure (and the cause), with the close said beside it
        second_pair = frozenset({daemon_soak.MAX_CONNECTIONS + 2})
        with self.assertRaises(Exception) as failed:
            self.flood([ANSWER, b""], lambda: ANSWER, refused=second_pair, close_fails=frozenset({0}))
        said = str(failed.exception)
        self.assertIn("the silent pair or the connection past it failed: ConnectionRefusedError", said)
        self.assertIn("closing the holders also failed: [\"OSError(5, 'fixture-close')\"]", said)
        self.assertIn("earlier inconclusive attempts: [{'attempt': 1, ", said)
        cause = failed.exception.__cause__
        self.assertIsInstance(cause, RuntimeError)
        self.assertIn("the silent pair or the connection past it failed", str(cause))

    def test_a_connection_whose_partner_cannot_connect_is_closed_and_said(self) -> None:
        # (Astra's confirming read of lane GATE-2, row 3: the second pair's first connection is
        # made, the second is refused, and the first cannot be closed: before, neither got a close
        # attempt and the close error was not said)
        first, second = daemon_soak.MAX_CONNECTIONS + 2, daemon_soak.MAX_CONNECTIONS + 3
        with self.assertRaises(Exception) as failed:
            self.flood([ANSWER, b""], lambda: ANSWER, refused=frozenset({second}), close_fails=frozenset({first}))
        self.assertIn(first, Connection.closes)
        self.assertIn(second, Connection.closes)
        said = str(failed.exception)
        self.assertIn("the silent pair or the connection past it failed: ConnectionRefusedError", said)
        self.assertIn("closing the holders also failed: [\"OSError(5, 'fixture-close')\"]", said)
        self.assertIn("earlier inconclusive attempts: [{'attempt': 1, ", said)

    def test_an_interrupt_is_kept_with_the_close_errors_and_the_attempts(self) -> None:
        # an interrupt while the second attempt is answered, and a holder that cannot be closed
        with self.assertRaises(KeyboardInterrupt) as failed:
            self.flood([ANSWER, KeyboardInterrupt()], lambda: ANSWER, close_fails=frozenset({0}))
        notes = " ".join(getattr(failed.exception, "__notes__", []))
        self.assertIn("closing the holders also failed: [\"OSError(5, 'fixture-close')\"]", notes)
        self.assertIn("earlier inconclusive attempts: [{'attempt': 1, ", notes)
        self.assertTrue(set(range(daemon_soak.MAX_CONNECTIONS)) <= set(Connection.closes), Connection.closes)

    def test_an_early_close_that_fails_once_is_a_failure(self) -> None:
        # (Astra's closing read of lane GATE-2: the first silent connection's early close after
        # attempt 1 raises once and its final close succeeds; the early close consumed the error
        # and the soak returned a recovered receipt)
        first = daemon_soak.MAX_CONNECTIONS
        with self.assertRaises(Exception) as failed:
            self.flood([ANSWER, b""], lambda: ANSWER, close_fails_once=frozenset({first}))
        said = str(failed.exception)
        self.assertIn("OSError(5, 'fixture-first-close')", said)
        self.assertIn("earlier inconclusive attempts: [{'attempt': 1, ", said)
        self.assertEqual(Connection.closes.count(first), 2, Connection.closes)

    def test_an_error_from_the_control_slot_is_not_health(self) -> None:
        # (Astra's register item of lane GATE-2: the control slot's health was read by a byte
        # search, and an error whose message was "ok" passed, with a genuine recovery after)
        error = b'{"id":7,"jsonrpc":"2.0","error":{"code":-32603,"message":"ok"}}\n'
        with self.assertRaises(Exception) as failed:
            self.flood([ANSWER, b""], lambda: ANSWER, control=error)
        self.assertIn("health was not answered on a control slot at the limit", str(failed.exception))


if __name__ == "__main__":
    unittest.main()
