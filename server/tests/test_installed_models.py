"""A provider finds the models `myna-models` installed, with no --model flag."""

from __future__ import annotations

import socket
from pathlib import Path

import pytest

from myna.server.cli import (
    EXIT_CONFIG,
    REFUSED_FILE,
    build_adapter,
    build_parser,
    main,
    note_refusal,
    resolve_args,
    turn_away_pending,
)


def resolved(*argv: str, environ: dict[str, str]):
    args = build_parser().parse_args(["--socket", "/x.sock", *argv])
    resolve_args(args, environ)
    return args


def install(root: Path, artifact: str) -> Path:
    directory = root / "myna" / "models" / artifact
    directory.mkdir(parents=True)
    return directory


def test_the_default_whisper_model_is_the_installed_tiny(tmp_path: Path) -> None:
    tiny = install(tmp_path / "data", "model-tiny-ct2")

    args = resolved(environ={"XDG_DATA_HOME": str(tmp_path / "data")})

    assert args.model == str(tiny)
    assert args.compute_type == "int8"


def test_a_bare_model_id_names_the_installed_directory(tmp_path: Path) -> None:
    base = install(tmp_path / "data", "model-base-ct2")

    args = resolved("--model", "base", environ={"XDG_DATA_HOME": str(tmp_path / "data")})

    assert args.model == str(base)


def test_the_config_file_may_name_an_id_too(tmp_path: Path) -> None:
    small = install(tmp_path / "data", "model-small-ct2")
    config = tmp_path / "myna.toml"
    config.write_text('model = "small"\n')

    args = resolved("--config", str(config), environ={"XDG_DATA_HOME": str(tmp_path / "data")})

    assert args.model == str(small)


def test_another_family_defaults_to_its_installed_model(tmp_path: Path) -> None:
    parakeet = install(tmp_path / "data", "model-parakeet-int8")

    args = resolved("--adapter", "parakeet", environ={"XDG_DATA_HOME": str(tmp_path / "data")})

    assert args.model == str(parakeet)


def test_the_system_data_directories_are_searched_after_the_users(tmp_path: Path) -> None:
    system = install(tmp_path / "usr", "model-tiny-ct2")

    args = resolved(
        environ={"XDG_DATA_HOME": str(tmp_path / "none"), "XDG_DATA_DIRS": str(tmp_path / "usr")}
    )

    assert args.model == str(system)


def test_a_users_install_shadows_the_system_one(tmp_path: Path) -> None:
    install(tmp_path / "usr", "model-tiny-ct2")
    mine = install(tmp_path / "data", "model-tiny-ct2")

    args = resolved(
        environ={"XDG_DATA_HOME": str(tmp_path / "data"), "XDG_DATA_DIRS": str(tmp_path / "usr")}
    )

    assert args.model == str(mine)


def test_myna_models_overrides_the_search_path(tmp_path: Path) -> None:
    install(tmp_path / "data", "model-tiny-ct2")
    elsewhere = tmp_path / "elsewhere"
    (elsewhere / "model-tiny-ct2").mkdir(parents=True)

    args = resolved(
        environ={"XDG_DATA_HOME": str(tmp_path / "data"), "MYNA_MODELS": f"/nope:{elsewhere}"}
    )

    assert args.model == str(elsewhere / "model-tiny-ct2")


def test_a_path_is_never_rewritten(tmp_path: Path) -> None:
    install(tmp_path / "data", "model-tiny-ct2")
    chosen = tmp_path / "mine"
    chosen.mkdir()

    args = resolved("--model", str(chosen), environ={"XDG_DATA_HOME": str(tmp_path / "data")})

    assert args.model == str(chosen)


@pytest.mark.parametrize("adapter", ["fake", "whisper"])
def test_nothing_installed_leaves_the_model_open(tmp_path: Path, adapter: str) -> None:
    args = resolved(
        "--adapter",
        adapter,
        environ={"XDG_DATA_HOME": str(tmp_path / "empty"), "XDG_DATA_DIRS": str(tmp_path / "e2")},
    )

    assert args.model is None


def test_a_whisper_server_with_no_model_installed_does_not_fall_back_to_a_download(
    tmp_path: Path,
) -> None:
    args = resolved(environ={"XDG_DATA_HOME": str(tmp_path / "empty"), "XDG_DATA_DIRS": ""})

    with pytest.raises(ValueError, match="myna-models install model-tiny-ct2"):
        build_adapter(args)


def test_a_server_with_no_model_exits_so_systemd_does_not_restart_it(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, caplog: pytest.LogCaptureFixture
) -> None:
    monkeypatch.delenv("MYNA_MODELS", raising=False)
    monkeypatch.setenv("XDG_DATA_HOME", str(tmp_path / "empty"))
    monkeypatch.setenv("XDG_DATA_DIRS", "")

    with pytest.raises(SystemExit) as stopped:
        main(["--socket", str(tmp_path / "s.sock"), "--adapter", "whisper"])

    assert stopped.value.code == EXIT_CONFIG == 78
    assert "myna-models install model-tiny-ct2" in caplog.text


def test_a_refused_start_says_why_beside_the_socket(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.delenv("MYNA_MODELS", raising=False)
    monkeypatch.setenv("XDG_DATA_HOME", str(tmp_path / "empty"))
    monkeypatch.setenv("XDG_DATA_DIRS", "")

    with pytest.raises(SystemExit):
        main(["--socket", str(tmp_path / "s.sock"), "--adapter", "whisper"])

    note = tmp_path / REFUSED_FILE
    assert "myna-models install model-tiny-ct2" in note.read_text()
    note_refusal(tmp_path / "s.sock", None)
    assert not note.exists()


def test_connections_queued_on_an_inherited_socket_are_closed_before_exiting(
    tmp_path: Path,
) -> None:
    path = str(tmp_path / "s")
    listener = socket.socket(socket.AF_UNIX)
    listener.bind(path)
    listener.listen()
    client = socket.socket(socket.AF_UNIX)
    client.connect(path)

    turn_away_pending(listener)

    assert client.recv(1) == b""
    client.close()
    listener.close()
