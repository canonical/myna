#!/usr/bin/python3 -I
"""ci-backends.sh waits for the commit's snaps run to appear, then for its builds.

A fake `gh` plays the run list and the run's jobs; the script stops at the store request, which
these tests have no network for, so they read what it said before.
"""

import json
import os
import pathlib
import subprocess
import tempfile

SCRIPT = pathlib.Path(__file__).resolve().parent.parent / "ci-backends.sh"
BACKENDS = "parakeet whisper funasr nemotron indicconformer text translation piper".split()

GH = r"""#!/usr/bin/env bash
state=$FAKE/state
n=$(cat "$state" 2>/dev/null || echo 0)
case "$1 $2" in
"run list")
    echo $((n + 1)) > "$state"
    [ "$n" -ge "$APPEARS_AFTER" ] && echo 4242
    exit 0 ;;
"run view")
    for a in "$@"; do [ "$prev" != --jq ] || prog=$a; prev=$a; done
    jq -nc --argjson ok "$BUILDS_OK" '{status: "completed", jobs: [env.NAMES | fromjson[]
        | {name: ., status: "completed",
          conclusion: (if $ok then "success" else "failure" end)}]}' |
        jq -r "$prog" ;;
"run download")
    while [ $# -gt 0 ]; do [ "$1" != -D ] || mkdir -p "$2"; shift; done ;;
esac
"""


def run(appears_after, tries, builds_ok="true"):
    with tempfile.TemporaryDirectory() as d:
        fake = pathlib.Path(d)
        (fake / "gh").write_text(GH)
        (fake / "gh").chmod(0o755)
        summary = fake / "summary"
        env = {
            "PATH": f"{fake}:{os.environ['PATH']}",
            "FAKE": d,
            "APPEARS_AFTER": str(appears_after),
            "BUILDS_OK": builds_ok,
            "GITHUB_STEP_SUMMARY": str(summary),
            "GITHUB_OUTPUT": str(fake / "output"),
            "GITHUB_REPOSITORY": "o/r",
            "SHA": "abc",
            "BRANCH": "some-branch",
            "REF_TYPE": "branch",
            "UPGRADE": "",
            "FORK": "false",
            "PUBLISH": "true",
            "MODE": "build",
            "NAMES": json.dumps([f"build ({b}, amd64)" for b in BACKENDS]),
            "BRANCH_DIR": str(fake / "branch"),
            "APPEAR_TRIES": str(tries),
            "POLL_SECS": "0",
        }
        p = subprocess.run(
            ["bash", str(SCRIPT)], env=env, capture_output=True, text=True, timeout=60
        )
        said = summary.read_text() if summary.exists() else ""
        return p.returncode, said + p.stdout + p.stderr


def test_waits_for_a_run_that_appears_late():
    code, out = run(appears_after=7, tries=20)
    assert "snaps run 4242 build the backends of abc" in out, out


def test_a_run_that_never_appears_fails_naming_the_wait():
    code, out = run(appears_after=10**6, tries=5)
    assert code == 1
    assert "no snaps run for abc after" in out, out


def test_a_run_that_appears_after_the_tries_is_too_late():
    code, out = run(appears_after=5, tries=5)
    assert code == 1
    assert "no snaps run for abc" in out, out


def test_a_failed_build_is_still_a_failure():
    code, out = run(appears_after=0, tries=5, builds_ok="false")
    assert code == 1
    assert "did not build (failure:" in out, out


def main():
    for name, test in sorted(globals().items()):
        if name.startswith("test_"):
            test()
            print(f"ok   {name}")


if __name__ == "__main__":
    main()
