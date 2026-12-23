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

    def test_a_mesa_warning_is_not_a_failure(self):
        for line in (
            "MESA-EGL: warning: egl: failed to create dri2 screen",
            "libEGL warning: DRI3 error: failed to open the device",
        ):
            self.assertTrue(run(extra=((40, line),), stalls=["14:51:19.000 stall 500 ms"])[0], line)

    def test_a_failed_line_that_only_mentions_mesa_stays_a_failure(self):
        ok, reason, _ = run(
            extra=((40, "MESA-EGL: error: egl: failed to create dri2 screen"),),
            stalls=["14:51:19.000 stall 500 ms"],
        )
        self.assertFalse(ok)
        self.assertIn("not an assertion", reason)

    def test_a_driver_step_that_names_a_failure_is_not_one(self):
        steps = (40, "shot-driver: gone:Changing to FunASR failed")
        self.assertTrue(run(extra=(steps,), stalls=["14:51:19.000 stall 500 ms"])[0])

    def test_a_section_heading_that_says_never_is_not_a_failure(self):
        heading = (40, "-- 5c. text that cannot be saved: a file output the daemon was never given")
        self.assertTrue(run(extra=(heading,), stalls=["14:51:19.000 stall 500 ms"])[0])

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
        ok, _, _ = inc.classify(suite((29, "PASS: x")), [LOSS], [], ["14:51:19.000 stall 500 ms"])
        self.assertFalse(ok)

    def test_a_fail_just_before_its_loss_line_counts(self):
        self.assertTrue(
            run(fails=((18, "FAIL: recording"),), stalls=["14:51:19.000 stall 500 ms"])[0]
        )

    def test_midnight(self):
        loss = LOSS.replace("14:51:19", "23:59:59")
        lines = ["2026-12-07T00:00:05.0000000Z FAIL: recording"]
        self.assertTrue(inc.classify(lines, [loss], [], ["23:59:58.500 stall 90 ms"])[0])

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
            inc.classify(log, [LOSS], [], ["14:51:19.000 stall 500 ms"], "read-aloud")[0]
        )


def starved(steal=12, secs=range(10, 30), kswapd=True):
    """cpu-sample.sh lines for the minute before a FAIL at 14:51:29."""
    lines = [f"14:51:{s:02d}.100000 30 {steal} 50 1.33" for s in secs]
    if kswapd:
        lines.insert(len(lines) // 2, "  busiest: python3=73.8 kswapd0=13.8 kwin_wayland=9.2")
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
        self.assertIn("slowest first text 25.0 s, the others a median 5.0 s", self.note(record))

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
                    self.assertFalse(self.classify(starved(steal, kswapd=kswapd), fails=fails)[0])


def sample(time, steal):
    return f"{time} 30 {steal} 50 1.33"


def calm(secs=range(10, 30)):
    return [sample(f"14:51:{s:02d}.100000", 0) for s in secs]


class StarvedEdges(unittest.TestCase):
    """The limits of what makes a guest starved, and what the note cites."""

    FAIL = StarvedGuest.FAIL

    def note(self, cpu, fails=FAIL, journal=()):
        record = run(fails=fails, journal=journal, cpu=cpu)[2]
        return " ".join(record.get("notes", []))

    def test_steal_at_the_limit_counts_and_below_it_does_not(self):
        self.assertIn("note:", self.note(starved(steal=10, kswapd=False)))
        self.assertEqual(self.note(starved(steal=9, kswapd=False)), "")

    def test_two_seconds_over_the_limit_are_sustained_and_one_is_not(self):
        two = calm()[:-2] + [sample("14:51:28.100000", 12), sample("14:51:27.100000", 12)]
        one = calm()[:-1] + [sample("14:51:28.100000", 12)]
        self.assertIn("2 s of 20 over 10 %", self.note(two))
        self.assertEqual(self.note(one), "")

    def test_the_minute_before_the_failure_counts_to_its_last_second(self):
        # The FAIL is at 14:51:29.12.
        inside = [sample("14:50:29.600000", 40)] * 2
        outside = [sample("14:50:28.600000", 40)] * 2
        self.assertIn("note:", self.note(inside))
        self.assertEqual(self.note(outside), "")
        self.assertIn("note:", self.note([sample("14:50:50.100000", 40)] * 2))

    def test_a_sample_two_seconds_after_the_failure_counts_and_five_do_not(self):
        self.assertIn("note:", self.note([sample("14:51:30.500000", 40)] * 2))
        self.assertEqual(self.note([sample("14:51:35.100000", 40)] * 2), "")

    def test_kswapd_before_the_window_is_not_cited(self):
        cpu = [sample("14:49:50.100000", 0), "  busiest: kswapd0=9.0"]
        self.assertEqual(self.note(cpu), "")

    def test_kswapd_after_the_failure_is_not_cited(self):
        cpu = [sample("14:51:50.100000", 0), "  busiest: kswapd0=9.0"]
        self.assertEqual(self.note(cpu), "")

    def test_kswapd_busy_zero_is_no_sign(self):
        cpu = calm() + ["  busiest: python3=73.8 kswapd0=0.0"]
        self.assertEqual(self.note(cpu), "")

    def test_a_reclaim_of_no_pages_is_no_sign(self):
        self.assertEqual(self.note(calm() + ["  reclaim: pgscan-kswapd=0 mem-ms=0"]), "")

    def test_a_kswapd_line_before_any_sample_is_ignored(self):
        cpu = ["  busiest: kswapd0=13.8", "  reclaim: pgscan-kswapd=4096 mem-ms=3", *calm()]
        self.assertEqual(self.note(cpu), "")

    def test_a_line_with_a_clock_but_too_few_fields_is_ignored(self):
        self.assertEqual(self.note(["14:51:20.100000 30", *calm()]), "")

    def test_an_indented_line_is_never_a_sample(self):
        cpu = [f"  14:51:{s:02d}.100000 30 40 50 1.33" for s in range(10, 30)]
        self.assertEqual(self.note(cpu), "")

    def test_the_steal_column_is_the_third_field(self):
        cpu = [f"14:51:{s:02d}.100000 50 0 50 1.33" for s in range(10, 30)]
        self.assertEqual(self.note(cpu), "")

    def test_only_the_first_three_kswapd_signs_are_cited(self):
        cpu = [*calm()]
        for s in (12, 14, 16, 18):
            cpu += [sample(f"14:51:{s:02d}.100000", 0), f"  reclaim: pgscan-kswapd={s}00 mem-ms=1"]
        note = self.note(cpu)
        self.assertIn("1200 pages", note)
        self.assertIn("1600 pages", note)
        self.assertNotIn("1800 pages", note)

    def test_steal_alone_says_there_was_no_kswapd(self):
        self.assertIn("; no kswapd", self.note(starved(kswapd=False)))
        self.assertNotIn("no kswapd", self.note(starved(kswapd=True)))

    def test_the_steal_peak_is_the_highest_sample_of_the_minute(self):
        cpu = [sample(f"14:51:{s:02d}.100000", 40 if s == 15 else 12) for s in range(10, 30)]
        self.assertIn("steal 40 % at peak, 20 s of 20 over 10 %", self.note(cpu))

    def test_the_peak_is_zero_when_only_kswapd_was_seen(self):
        cpu = [sample("14:51:20.100000", 0), "  busiest: kswapd0=9.0"]
        self.assertIn("steal 0 % at peak, 0 s of 1 over 10 %", self.note(cpu))

    def test_every_word_of_a_dictation_failure_is_one(self):
        for word in (
            "recording",
            "typed",
            "states went",
            "field holds",
            "history entry",
            "LastError",
        ):
            fails = ((29, f"FAIL: the {word} is wrong"),)
            self.assertIn("note:", self.note(starved(), fails=fails), word)

    def test_a_word_inside_another_is_not_a_dictation_failure(self):
        fails = ((29, "FAIL: the prerecordings are mistyped"),)
        self.assertEqual(self.note(starved(), fails=fails), "")

    def test_the_first_failure_decides_not_the_last(self):
        blue = (29, "FAIL: the pill is blue")
        rec = (40, "FAIL: recording")
        self.assertIn("note:", self.note(starved(), fails=(rec, (50, blue[1]))))
        self.assertEqual(self.note(starved(), fails=(blue, rec)), "")

    def test_two_first_texts_are_too_few_for_a_median_and_three_are_enough(self):
        two = utterance(0, 4, 49) + utterance(10, 16, 49)
        three = two + utterance(20, 28, 49)
        self.assertNotIn("slowest", self.note(starved(kswapd=False), journal=two))
        self.assertIn("slowest first text 8.0 s", self.note(starved(kswapd=False), journal=three))

    def test_the_median_leaves_out_the_slowest_and_takes_the_middle(self):
        journal = [
            *utterance(0, 4, 49),
            *utterance(10, 16, 49),
            *utterance(20, 28, 49),
            *utterance(30, 55, 49),
        ]
        note = self.note(starved(kswapd=False), journal=journal)
        self.assertIn("slowest first text 25.0 s, the others a median 6.0 s", note)

    def test_a_final_or_a_commit_is_a_first_text_too(self):
        pre = "Dec 06 14:49:{:02d}.000000 vm myna.myna[7]: [myna + 1.0s] "
        journal = []
        for start, first, kind in ((0, 3, "inject: final"), (10, 17, "inject: committed")):
            journal += [
                pre.format(start) + "ctrl: press: starting utterance",
                pre.format(first) + kind,
            ]
        journal += utterance(20, 22, 49)
        self.assertIn("slowest first text 7.0 s", self.note(starved(kswapd=False), journal=journal))

    def test_only_the_first_text_of_an_utterance_counts(self):
        pre = "Dec 06 14:49:{:02d}.000000 vm myna.myna[7]: [myna + 1.0s] "
        journal = []
        for start in (0, 20, 40):
            journal += [
                pre.format(start) + "ctrl: press: starting utterance",
                pre.format(start + 2) + "inject: preedit(len=3)",
                pre.format(start + 15) + "inject: final(len=3)",
            ]
        self.assertIn("slowest first text 2.0 s", self.note(starved(kswapd=False), journal=journal))

    def test_lines_of_other_programs_are_not_the_daemons(self):
        other = [line.replace("myna.myna[", "gnome-shell[") for line in utterance(0, 40, 49)]
        fast = [line for s in (0, 10, 20) for line in utterance(s, s + 2, minute=49)]
        note = self.note(starved(kswapd=False), journal=fast + other)
        self.assertIn("slowest first text 2.0 s", note)

    def test_utterances_after_the_failure_are_not_cited(self):
        fast = [line for s in (0, 10, 20) for line in utterance(s, s + 2, minute=49)]
        late = utterance(10, 50, minute=52)
        note = self.note(starved(kswapd=False), journal=fast + late)
        self.assertIn("slowest first text 2.0 s", note)

    def test_a_first_text_a_second_after_the_failure_is_still_cited(self):
        pre = "Dec 06 14:51:{:02d}.000000 vm myna.myna[7]: [myna + 1.0s] "
        journal = [line for s in (0, 5, 10) for line in utterance(s, s + 2, minute=51)] + [
            pre.format(20) + "ctrl: press: starting utterance",
            pre.format(30) + "inject: preedit(len=1)",
        ]
        note = self.note(starved(kswapd=False), journal=journal)
        self.assertIn("slowest first text 10.0 s", note)


class Printed(unittest.TestCase):
    """What classify and result say about the evidence of a loss."""

    def test_classify_prints_each_loss_with_its_signs(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        files = {}
        for name, lines in {
            "suite": suite((29, "FAIL: recording"), (59, "suite had failures")),
            "journal": [LOSS],
            "cpu": [CPU.format(steal=9)],
            "stalls": [],
        }.items():
            files[name] = Path(tmp.name, name)
            files[name].write_text("\n".join(lines) + "\n")
        a = type(
            "A",
            (),
            {
                **{k: v for k, v in files.items()},
                "suite_log": files["suite"],
                "suite": None,
                "tag": "t",
                "json": None,
            },
        )
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            rc = inc.cmd_classify(a)
        self.assertEqual(rc, 0)
        self.assertRegex(out.getvalue(), r"(?m)^INCONCLUSIVE: ")
        self.assertRegex(out.getvalue(), r"(?m)^  loss 14:51:19\.6: 14:51:19\.2 ")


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
                    json.dumps({"tag": tag, "suite": suite_name, "reason": "r", "evidence": []})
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
        rc, out, summary = self.result(self.nights([("kde-resolute", "read-aloud")], [], []))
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
        self.assertEqual(self.result(self.nights([("a", "x")], [("a", "y")], [("a", "x")]))[0], 0)

    def test_none(self):
        rc, _, summary = self.result(self.nights([], [], []))
        self.assertEqual(rc, 0)
        self.assertIn("None.", summary)


if __name__ == "__main__":
    unittest.main()
