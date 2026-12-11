#!/usr/bin/python3 -I
"""Tests for soak-report.py: python3 -I e2e-tests/tools/test_soak_report.py"""

import contextlib
import importlib.util
import io
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
SPEC = importlib.util.spec_from_file_location(
    "soak_report", Path(__file__).with_name("soak-report.py")
)
rep = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(rep)

HEAD = "t,proc,pids,rss_kb,pss_kb,cpu_s,fds,threads\n"
STATE = "t,state,audio_peak,plain_chars,matches\n"
DURATION = 1200


def run(
    rss=lambda t: 100000,
    fds=lambda t: 20,
    pids=lambda t: "7",
    state=lambda t: "recording",
    matches=lambda t: t // 15,
):
    with tempfile.TemporaryDirectory() as d:
        csv, st = Path(d, "soak.csv"), Path(d, "state.csv")
        csv.write_text(
            HEAD
            + "".join(
                f"{t},proc,{pids(t)},{rss(t)},{rss(t) // 2},{t / 10},{fds(t)},9\n"
                for t in range(0, DURATION + 1, 10)
            )
        )
        st.write_text(
            STATE
            + "".join(f"{t},{state(t)},0.1,{t},{matches(t)}\n" for t in range(0, DURATION + 1, 10))
        )
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            rc = rep.main([str(csv), str(st), "--svg", str(Path(d, "s.svg"))])
        return rc, out.getvalue()


class Soak(unittest.TestCase):
    def test_flat_passes(self):
        rc, out = run()
        self.assertEqual(rc, 0, out)

    def test_noise_passes(self):
        rc, out = run(rss=lambda t: 100000 + (t * 7919 % 2000))
        self.assertEqual(rc, 0, out)

    def test_leak_fails(self):
        rc, out = run(rss=lambda t: 100000 + t * 20)
        self.assertEqual(rc, 1, out)
        self.assertIn("RSS slope", out)

    def test_settling_growth_is_not_a_leak(self):
        rc, out = run(rss=lambda t: 100000 + int(700 * max(t - 300, 0) ** 0.5))
        self.assertEqual(rc, 0, out)

    def test_one_step_is_a_jump_not_a_slope(self):
        rc, out = run(rss=lambda t: 100000 if t < 700 else 220000)
        self.assertEqual(rc, 1, out)
        self.assertIn("jumped", out)

    def test_warmup_growth_is_free(self):
        rc, out = run(rss=lambda t: 100000 + min(t, 200) * 800)
        self.assertEqual(rc, 0, out)

    def test_fd_leak_fails(self):
        rc, out = run(fds=lambda t: 20 + t // 20)
        self.assertEqual(rc, 1, out)

    def test_restart_fails(self):
        rc, out = run(pids=lambda t: "7" if t < 600 else "9")
        self.assertEqual(rc, 1, out)
        self.assertIn("no restart", out)

    def test_early_end_fails(self):
        rc, out = run(state=lambda t: "recording" if t < 900 else "idle")
        self.assertEqual(rc, 1, out)

    def test_lost_tail_fails(self):
        rc, out = run(matches=lambda t: min(t, 1000) // 15)
        self.assertEqual(rc, 1, out)
        self.assertIn("last 75 s", out)


if __name__ == "__main__":
    unittest.main()
