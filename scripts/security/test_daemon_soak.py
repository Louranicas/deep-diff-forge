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
        self.assertEqual(daemon_soak.holder_answer(busy.replace(b'"id":null,', b""), 1), "busy")
        self.assertEqual(daemon_soak.holder_answer(b"", 1), "busy")
        for wrong in (
            b'{"id":9,"jsonrpc":"2.0","result":"method not found"}',
            nonesuch.replace(b'"id":9', b'"id":8'),
            b"not json",
        ):
            with self.assertRaisesRegex(RuntimeError, "holder 3: daemon.nonesuch was answered with neither"):
                daemon_soak.holder_answer(wrong, 3)


if __name__ == "__main__":
    unittest.main()
