"""Tests for provider.env, the provider side of provider discovery."""

import stat

import pytest

from myna.server import provider_env

SNAP = {"SNAP_NAME": "myna-parakeet", "SNAP_INSTANCE_NAME": "myna-parakeet_dev"}


def test_render_is_the_three_neutral_lines():
    assert provider_env.render("myna-whisper", "myna.sock") == (
        "PROVIDER_ID=myna-whisper\nROLE=speech\nUNIX_SOCKET=myna.sock\n"
    )


@pytest.mark.parametrize(
    "args",
    [
        ("myna\nROLE=text", "myna.sock"),
        ("n", "my\nna.sock"),
        ("n\r", "myna.sock"),
    ],
)
def test_render_rejects_a_value_that_would_inject_a_line(args):
    with pytest.raises(ValueError, match="line break"):
        provider_env.render(*args)


def test_write_replaces_the_file_atomically(tmp_path):
    path = tmp_path / "provider.env"
    path.write_text("PROVIDER_ID=stale\nEXTRA=1\n")

    provider_env.write(path, "PROVIDER_ID=fresh\n")

    assert path.read_text() == "PROVIDER_ID=fresh\n"
    assert [p.name for p in tmp_path.iterdir()] == ["provider.env"]
    assert stat.S_IMODE(path.stat().st_mode) == 0o644


def test_share_succeeds_with_no_snap_variables_at_all(tmp_path):
    socket = tmp_path / "myna" / "providers" / "whisper" / "myna.sock"

    written = provider_env.share(socket, {}, provider_id="whisper")

    assert written == socket.parent / "provider.env"
    assert written.read_text() == "PROVIDER_ID=whisper\nROLE=speech\nUNIX_SOCKET=myna.sock\n"


def test_share_in_a_snap_adds_the_identity_released_daemons_read(tmp_path):
    socket = tmp_path / "share" / "provider" / "myna.sock"

    written = provider_env.share(socket, SNAP)

    assert written.read_text() == (
        "PROVIDER_ID=myna-parakeet\nROLE=speech\nUNIX_SOCKET=myna.sock\n"
        "SNAP_NAME=myna-parakeet\nSNAP_INSTANCE_NAME=myna-parakeet_dev\n"
    )


def test_an_explicit_id_wins_over_the_snap_name(tmp_path):
    written = provider_env.share(tmp_path / "myna.sock", SNAP, provider_id="chosen")

    assert written.read_text().startswith("PROVIDER_ID=chosen\n")


def test_the_instance_name_defaults_to_the_snap_name(tmp_path):
    written = provider_env.share(tmp_path / "myna.sock", {"SNAP_NAME": "myna-x"})

    assert "SNAP_INSTANCE_NAME=myna-x\n" in written.read_text()


def test_share_rewrites_into_an_existing_directory_on_restart(tmp_path):
    socket = tmp_path / "provider" / "myna.sock"
    socket.parent.mkdir()
    provider_env.share(socket, {}, provider_id="old")

    provider_env.share(socket, {}, provider_id="new")

    assert (socket.parent / "provider.env").read_text() == (
        "PROVIDER_ID=new\nROLE=speech\nUNIX_SOCKET=myna.sock\n"
    )


def test_share_refuses_to_guess_an_id(tmp_path):
    with pytest.raises(SystemExit, match="--provider-id"):
        provider_env.share(tmp_path / "myna.sock", {"SNAP_NAME": ""})

    assert list(tmp_path.iterdir()) == []
