#!/usr/bin/env python3
"""ci-wait.sh against a local server that plays the artifact list's answers."""

import http.server
import json
import os
import pathlib
import subprocess
import threading
import time
import unittest

SCRIPT = pathlib.Path(__file__).resolve().parent.parent / "ci-wait.sh"


class Server:
    def __init__(self, answers):
        self.answers = list(answers)
        self.seen = []
        self.paths = []
        outer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                outer.seen.append(self.headers.get("If-None-Match"))
                outer.paths.append(self.path)
                code, headers, body = (
                    outer.answers.pop(0) if outer.answers else outer.last
                )
                outer.last = (code, headers, body)
                self.send_response(code)
                for k, v in headers.items():
                    self.send_header(k, v)
                self.end_headers()
                self.wfile.write(json.dumps(body).encode())

            def log_message(self, *args):
                pass

        self.httpd = http.server.HTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.httpd.server_port}"
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def close(self):
        self.httpd.shutdown()


def wait(answers, **env):
    server = Server(answers)
    output = (
        pathlib.Path(os.environ.get("TMPDIR", "/var/tmp"))
        / f"ci-wait-out-{os.getpid()}-{id(server)}"
    )
    output.unlink(missing_ok=True)
    try:
        run = subprocess.run(
            ["bash", str(SCRIPT)],
            env={
                **os.environ,
                "GITHUB_TOKEN": "x",
                "GITHUB_REPOSITORY": "o/r",
                "GITHUB_RUN_ID": "1",
                "LATE_API_URL": server.url,
                "LATE_POLL": "0",
                "GITHUB_OUTPUT": str(output),
                **env,
            },
            capture_output=True,
            text=True,
            timeout=60,
        )
        run.output = output.read_text() if output.exists() else ""
        return run, server
    finally:
        output.unlink(missing_ok=True)
        server.close()


EMPTY = {"total_count": 0, "artifacts": []}
READY = {"total_count": 1, "artifacts": [{"expired": False}]}


class CiWaitTest(unittest.TestCase):
    def test_another_marker_is_asked_for_by_name(self):
        run, server = wait([(200, {}, READY)], LATE_ARTIFACT="native-ready")
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertIn("name=native-ready&", server.paths[0])
        self.assertIn("native-ready after", run.stdout)

    def test_a_conditional_poll_ends_when_the_artifact_appears(self):
        run, server = wait(
            [
                (200, {"ETag": '"a"'}, EMPTY),
                (304, {}, {}),
                (304, {}, {}),
                (200, {"ETag": '"b"'}, READY),
            ]
        )
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertEqual(server.seen, [None, '"a"', '"a"', '"a"'])
        self.assertIn("4 requests (2 unchanged)", run.stdout)

    def test_an_expired_artifact_does_not_count(self):
        gone = {"total_count": 1, "artifacts": [{"expired": True}]}
        run, _ = wait([(200, {"ETag": '"a"'}, gone)], LATE_WAIT_MAX="1")
        self.assertEqual(run.returncode, 1)
        self.assertIn("did not finish", run.stderr)

    def test_a_rate_limit_waits_for_the_reset_not_a_retry_loop(self):
        reset = str(int(time.time()) + 2)
        started = time.time()
        run, server = wait(
            [
                (403, {"X-RateLimit-Reset": reset}, {"message": "rate limit"}),
                (200, {"ETag": '"a"'}, READY),
            ]
        )
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertGreaterEqual(time.time() - started, 1.5)
        self.assertEqual(len(server.seen), 2)
        self.assertIn("rate limited (403)", run.stdout)

    def test_a_dead_api_is_given_up_on(self):
        run, _ = wait([(500, {}, {})])
        self.assertEqual(run.returncode, 1)
        self.assertIn("failed for 20 requests", run.stderr)

    def asked(self, server):
        return [p.split("name=")[1].split("&")[0] for p in server.paths]

    def test_a_reruns_shard_does_not_take_the_failure_of_the_attempt_before(self):
        # Attempt 2: attempt 1's `failed` marker is never asked for, and a
        # marker of this attempt ends the wait.
        run, server = wait(
            [(200, {}, EMPTY), (200, {}, EMPTY), (200, {}, EMPTY), (200, {}, READY)],
            LATE_ATTEMPT="2",
        )
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertEqual(
            self.asked(server),
            [
                "late-ready-ok-2",
                "late-ready-failed-2",
                "late-ready-ok-1",
                "late-ready-ok-2",
            ],
        )
        self.assertNotIn("late-ready-failed-1", self.asked(server))
        self.assertIn("artifact=late-ready-ok-2", run.output)

    def test_an_ok_marker_of_an_earlier_attempt_serves_a_rerun_of_one_shard(self):
        run, _ = wait(
            [(200, {}, EMPTY), (200, {}, EMPTY), (200, {}, READY)], LATE_ATTEMPT="2"
        )
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertIn("artifact=late-ready-ok-1", run.output)

    def test_this_attempts_failure_ends_the_wait_so_the_shard_fails_at_once(self):
        run, _ = wait([(200, {}, EMPTY), (200, {}, READY)], LATE_ATTEMPT="1")
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertIn("artifact=late-ready-failed-1", run.output)

    def test_without_an_attempt_the_old_single_name_is_asked_for(self):
        _run, server = wait([(200, {}, READY)])
        self.assertEqual(self.asked(server), ["late-ready"])


if __name__ == "__main__":
    unittest.main()
