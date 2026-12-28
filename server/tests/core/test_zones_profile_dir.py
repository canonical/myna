import os
import subprocess
import sys


def test_a_profile_dir_that_does_not_exist_yet_is_made_not_fatal(tmp_path):
    profile = tmp_path / "gone" / "profile"
    env = {**os.environ, "MYNA_PROFILE_DIR": str(profile), "MYNA_PROFILE_NAME": "server"}
    code = "from myna.core.zones import zone\nwith zone('a'):\n    pass\n"
    done = subprocess.run([sys.executable, "-c", code], env=env, capture_output=True, text=True)
    assert done.returncode == 0, done.stderr
    assert [p.name.startswith("server-") for p in profile.iterdir()] == [True]
