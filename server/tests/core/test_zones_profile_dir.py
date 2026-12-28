import importlib

from myna.core import zones


def test_a_profile_dir_that_does_not_exist_yet_is_made_not_fatal(tmp_path, monkeypatch):
    profile = tmp_path / "gone" / "profile"
    monkeypatch.setenv("MYNA_PROFILE_DIR", str(profile))
    monkeypatch.setenv("MYNA_PROFILE_NAME", "server")
    try:
        importlib.reload(zones)
        assert [p.name.startswith("server-") for p in profile.iterdir()] == [True]
    finally:
        monkeypatch.undo()
        importlib.reload(zones)
