#!/usr/bin/python3 -I
"""Tests for inconclusive.py: python3 -I e2e-tests/tools/test_inconclusive.py"""

import contextlib
import importlib.util
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
SPEC = importlib.util.spec_from_file_location(
    "inconclusive", Path(__file__).with_name("inconclusive.py")
)
inc = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(inc)

LOSS = (
    "Dec 06 14:51:19.646977 vm myna.myna[2969]: [myna + 47.777s] ctrl: capture lost, "
    "finishing with what it has: some audio was lost: capture backend failed: "
    "42 ms of audio was lost: the capture thread could not keep up"
)
CPU = "14:51:19.238616 38 {steal} 24 1.33"


def suite(*lines):
    return [f"2026-12-06T14:51:{sec:02d}.1234567Z {text}" for sec, text in lines]


def run(
    fails=((29, "FAIL: recording"),),
    journal=(LOSS,),
    cpu=None,
    stalls=(),
    extra=(),
):
    cpu = cpu or (CPU.format(steal=2),)
    return inc.classify(
        suite(*fails, *extra, (59, "suite had failures")),
        list(journal),
        list(cpu),
        list(stalls),
        "read-aloud",
        "kde-resolute",
    )


class Classify(unittest.TestCase):
    def test_loss_with_a_probe_stall_is_inconclusive(self):
        ok, reason, record = run(stalls=["14:51:18.900 stall 120 ms"])
        self.assertTrue(ok, reason)
        self.assertEqual(record["evidence"][0]["loss"], "14:51:19.6")

    def test_loss_with_a_kernel_hrtimer_stall(self):
        hr = "Dec 06 14:51:18.000000 vm kernel: hrtimer: interrupt took 56287128 ns"
        self.assertTrue(run(journal=(LOSS, hr))[0])

    def test_loss_with_guest_steal(self):
        self.assertTrue(run(cpu=(CPU.format(steal=9),))[0])

    def test_loss_without_a_sign_of_the_host_stays_failed(self):
        ok, reason, _ = run()
        self.assertFalse(ok)
        self.assertIn("no sign the host stopped the guest", reason)

    def test_pressure_alone_is_not_a_sign(self):
        self.assertFalse(run(cpu=("14:51:19.238616 38 1 955 1.33",))[0])

    def test_short_stalls_and_distant_signs_are_not_signs(self):
        self.assertFalse(run(stalls=["14:51:19.000 stall 25 ms"])[0])
        self.assertFalse(run(stalls=["14:51:30.000 stall 500 ms"])[0])

    def test_a_fail_with_no_lost_audio_stays_failed(self):
        ok, reason, _ = run(journal=(), stalls=["14:51:19.000 stall 500 ms"])
        self.assertFalse(ok)
        self.assertIn("follows no lost audio", reason)

    def test_one_unrelated_fail_among_losses_stays_failed(self):
        # 400 s after the loss is no cascade of it
        lines = suite((29, "FAIL: recording")) + [
            "2026-12-06T14:58:30.0000000Z FAIL: the field has the text"
        ]
        ok, _, _ = inc.classify(lines, [LOSS], [], ["14:51:19.000 stall 500 ms"])
        self.assertFalse(ok)

    def test_a_failure_that_is_not_an_assertion_stays_failed(self):
        ok, reason, _ = run(
            extra=((40, "picking the file failed"),),
            stalls=["14:51:19.000 stall 500 ms"],
        )
        self.assertFalse(ok)
        self.assertIn("not an assertion", reason)

    def test_a_driver_step_that_names_a_failure_is_not_one(self):
        steps = (40, "shot-driver: gone:Changing to FunASR failed")
        self.assertTrue(run(extra=(steps,), stalls=["14:51:19.000 stall 500 ms"])[0])

    def test_journal_lines_in_the_output_are_not_failures(self):
        noise = (
            40,
            "first: Dec 06 14:51:40.1 vm systemd[1]: snap.myna.service: exited, status=1/FAILURE",
        )
        self.assertTrue(run(extra=(noise,), stalls=["14:51:19.000 stall 500 ms"])[0])

    def test_a_note_quoting_the_daemon_is_not_a_failure(self):
        note = (40, "note: daemon: ctrl: utterance FAILED: some audio was lost")
        self.assertTrue(run(extra=(note,), stalls=["14:51:19.000 stall 500 ms"])[0])

    def test_no_fail_line_stays_failed(self):
        ok, _, _ = inc.classify(
            suite((29, "PASS: x")), [LOSS], [], ["14:51:19.000 stall 500 ms"]
        )
        self.assertFalse(ok)

    def test_a_fail_just_before_its_loss_line_counts(self):
        self.assertTrue(
            run(fails=((18, "FAIL: recording"),), stalls=["14:51:19.000 stall 500 ms"])[
                0
            ]
        )

    def test_midnight(self):
        loss = LOSS.replace("14:51:19", "23:59:59")
        lines = ["2026-12-07T00:00:05.0000000Z FAIL: recording"]
        self.assertTrue(
            inc.classify(lines, [loss], [], ["23:59:58.500 stall 90 ms"])[0]
        )

    def test_only_the_last_attempt_of_a_job_log_counts(self):
        log = [
            "2026-12-06T14:50:00.0000000Z == read-aloud: from vm/rig",
            "2026-12-06T14:50:10.0000000Z FAIL: earlier attempt",
            "2026-12-06T14:50:20.0000000Z == read-aloud rc=1",
            "2026-12-06T14:51:00.0000000Z == read-aloud: from vm/rig",
            "2026-12-06T14:51:29.0000000Z FAIL: recording",
            "2026-12-06T14:51:59.0000000Z == read-aloud rc=1",
        ]
        self.assertTrue(
            inc.classify(log, [LOSS], [], ["14:51:19.000 stall 500 ms"], "read-aloud")[
                0
            ]
        )


def starved(steal=12, secs=range(10, 30), kswapd=True):
    """cpu-sample.sh lines for the minute before a FAIL at 14:51:29."""
    lines = [f"14:51:{s:02d}.100000 30 {steal} 50 1.33" for s in secs]
    if kswapd:
        lines.insert(
            len(lines) // 2, "  busiest: python3=73.8 kswapd0=13.8 kwin_wayland=9.2"
        )
    return lines


def utterance(start, first, minute=50):
    """Daemon journal lines of one utterance: the press and its first text."""
    pre = f"Dec 06 14:{minute}:{{:02d}}.000000 vm myna.myna[7]: [myna + 1.0s] "
    return [
        pre.format(start) + "ctrl: press: starting utterance",
        pre.format(first) + "inject: preedit(len=18)",
        pre.format(first) + "ctrl: utterance completed",
    ]


class StarvedGuest(unittest.TestCase):
    """A dictation FAIL after starvation stays a FAIL and carries a note."""

    FAIL = ((29, "FAIL: Parakeet: something is typed"),)

    def classify(self, cpu, fails=FAIL, journal=(), extra=()):
        return run(fails=fails, journal=journal, cpu=cpu, extra=extra)

    def note(self, record):
        return " ".join(record.get("notes", []))

    def test_a_starved_empty_transcript_stays_failed_with_the_numbers(self):
        ok, _, record = self.classify(starved(steal=14))
        self.assertFalse(ok)
        note = self.note(record)
        self.assertTrue(note.startswith("note: guest starved before 14:51:29.0"))
        self.assertIn("steal 14 % at peak, 20 s of 20 over 10 %", note)
        self.assertIn("kswapd0 busy 13.8 %", note)

    def test_the_note_is_printed_by_classify(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        files = {}
        for name, lines in {
            "suite": suite(*self.FAIL, (59, "suite had failures")),
            "journal": [],
            "cpu": starved(),
            "stalls": [],
        }.items():
            files[name] = Path(tmp.name, name)
            files[name].write_text("\n".join(lines) + "\n")
        a = type(
            "A",
            (),
            {
                "suite_log": files["suite"],
                "journal": files["journal"],
                "cpu": files["cpu"],
                "stalls": files["stalls"],
                "suite": None,
                "tag": "t",
                "json": str(Path(tmp.name, "r.json")),
            },
        )
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            rc = inc.cmd_classify(a)
        self.assertEqual(rc, 1)
        self.assertIn("\nnote: guest starved", out.getvalue())
        self.assertIn("notes", json.loads(Path(tmp.name, "r.json").read_text()))

    def test_first_text_latency_is_cited_against_the_median(self):
        fast = [line for s in (0, 10, 20) for line in utterance(s, s + 5, minute=49)]
        slow = utterance(30, 55, minute=49)
        _, _, record = self.classify(starved(kswapd=False), journal=fast + slow)
        self.assertIn(
            "slowest first text 25.0 s, the others a median 5.0 s", self.note(record)
        )

    def test_the_reclaim_line_is_cited(self):
        _, _, record = self.classify(
            starved(kswapd=False) + ["  reclaim: pgscan-kswapd=4096 mem-ms=3"]
        )
        self.assertIn("4096 pages", self.note(record))

    def test_an_unloaded_guest_has_no_note(self):
        ok, _, record = self.classify(starved(steal=0, kswapd=False))
        self.assertFalse(ok)
        self.assertEqual(self.note(record), "")

    def test_no_samples_have_no_note(self):
        self.assertEqual(self.note(self.classify(())[2]), "")

    def test_starvation_older_than_the_window_has_no_note(self):
        cpu = [line.replace("14:51:", "14:49:") for line in starved()]
        self.assertEqual(self.note(self.classify(cpu)[2]), "")

    def test_a_failure_that_is_not_a_dictation_has_no_note(self):
        _, _, record = self.classify(starved(), fails=((29, "FAIL: the pill is blue"),))
        self.assertEqual(self.note(record), "")

    def test_extra_columns_are_ignored(self):
        cpu = [line + " 512 40" if line[0] != " " else line for line in starved()]
        self.assertIn("steal 12 %", self.note(self.classify(cpu)[2]))

    def test_no_starvation_makes_a_failure_inconclusive(self):
        for steal in (0, 12, 40):
            for kswapd in (False, True):
                for fails in (
                    self.FAIL,
                    ((29, "FAIL: recording"), (59, "FAIL: no LastError")),
                ):
                    self.assertFalse(
                        self.classify(starved(steal, kswapd=kswapd), fails=fails)[0]
                    )


class Result(unittest.TestCase):
    def nights(self, *flags):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        dirs = []
        for i, flagged in enumerate(flags):
            d = Path(tmp.name, str(i))
            d.mkdir()
            for tag, suite_name in flagged:
                (d / f"{tag}-{suite_name}.json").write_text(
                    json.dumps(
                        {"tag": tag, "suite": suite_name, "reason": "r", "evidence": []}
                    )
                )
            dirs.append(str(d))
        return dirs

    def result(self, dirs, nights=3):
        out = io.StringIO()
        summary = Path(dirs[0]).parent / "summary.md"
        args = type(
            "A",
            (),
            {
                "current": dirs[0],
                "previous": dirs[1:],
                "nights": nights,
                "summary": str(summary),
            },
        )
        with contextlib.redirect_stdout(out):
            rc = inc.cmd_result(args)
        return rc, out.getvalue(), summary.read_text()

    def test_listed_with_an_annotation_and_not_failed(self):
        rc, out, summary = self.result(
            self.nights([("kde-resolute", "read-aloud")], [], [])
        )
        self.assertEqual(rc, 0)
        self.assertIn("::warning title=INCONCLUSIVE e2e kde-resolute read-aloud::", out)
        self.assertIn("kde-resolute `read-aloud`: INCONCLUSIVE", summary)

    def test_three_nights_running_fails(self):
        both = [("kde-resolute", "read-aloud")]
        rc, out, summary = self.result(self.nights(both, both, both))
        self.assertEqual(rc, 1)
        self.assertIn("::error", out)
        self.assertIn("3 nights running", summary)

    def test_a_gap_resets_the_count(self):
        both = [("kde-resolute", "read-aloud")]
        self.assertEqual(self.result(self.nights(both, [], both))[0], 0)
        self.assertEqual(self.result(self.nights(both, both))[0], 0)

    def test_another_suite_does_not_count(self):
        self.assertEqual(
            self.result(self.nights([("a", "x")], [("a", "y")], [("a", "x")]))[0], 0
        )

    def test_none(self):
        rc, _, summary = self.result(self.nights([], [], []))
        self.assertEqual(rc, 0)
        self.assertIn("None.", summary)


if __name__ == "__main__":
    unittest.main()
