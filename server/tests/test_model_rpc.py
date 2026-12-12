"""The provider's model-management RPC and its component state machine.

No store, no snapd, no polkit: a fake ``snapctl`` stands in for the download,
and a fake authorizer records the peer the real SO_PEERCRED path hands it.
The integration test drives a real WebSocket on a Unix socket, so the
framing, the greeting's ``rpc_versions`` and the peer credentials are the
production code.
"""

from __future__ import annotations

import asyncio
import json
import os
import socket as socket_module
import stat
from dataclasses import dataclass
from pathlib import Path
from types import SimpleNamespace

import pytest
from websockets.asyncio.client import unix_connect
from websockets.protocol import State

from myna.core import serve_unix
from myna.core.transport_ws import PeerCredentials, peer_connected
from myna.server.models import (
    ABSENT,
    DOWNLOADING,
    ERROR,
    READY,
    REMOVING,
    ModelComponent,
    ModelError,
    ModelManager,
    ModelRpc,
    load_catalog,
)
from myna.server.polkit import INSTALL_ACTION, REMOVE_ACTION, Authorization
from myna.testbed.fake import FakeAdapter

PEER = PeerCredentials(pid=os.getpid(), uid=os.getuid(), gid=os.getgid())

CATALOG = (
    ModelComponent(
        id="model-base",
        name="Base model",
        description="The base model.",
        model="base",
        size="1 MB",
        download_size="~1 MB",
    ),
    ModelComponent(
        id="model-other",
        name="Other model",
        description="Another model.",
        model="other",
        size="2 MB",
        download_size="~2 MB",
    ),
)

# A fake snapctl: logs the call, optionally sleeps or fails, and creates or
# removes the component directory the server checks. The error text is the
# one snapd gives a sideloaded snap.
SNAPCTL = """#!/bin/bash
set -u
printf '%s\\n' "$*" >>"$TEST_SNAPCTL_LOG"
verb="$1"
component="${2#+}"
case "$verb" in
  install)
    if [ -n "${TEST_SNAPCTL_DELAY:-}" ]; then sleep "$TEST_SNAPCTL_DELAY"; fi
    if [ -n "${TEST_SNAPCTL_ERROR:-}" ]; then
      printf 'error: %s\\n' "$TEST_SNAPCTL_ERROR" >&2
      exit 1
    fi
    if [ "${TEST_SNAPCTL_INVISIBLE:-0}" = "1" ]; then exit 0; fi
    mkdir -p "$TEST_COMPONENTS/$component"
    ;;
  remove)
    if [ -n "${TEST_SNAPCTL_REMOVE_ERROR:-}" ]; then
      printf 'error: %s\\n' "$TEST_SNAPCTL_REMOVE_ERROR" >&2
      exit 1
    fi
    if [ "${TEST_SNAPCTL_REMOVE_INVISIBLE:-0}" = "1" ]; then exit 0; fi
    rm -rf "$TEST_COMPONENTS/$component"
    ;;
  *)
    echo "unexpected snapctl call: $*" >&2
    exit 2
    ;;
esac
"""


class FakeAuthorizer:
    def __init__(self, result: Authorization | None = None) -> None:
        self.result = result if result is not None else Authorization(True)
        self.calls: list[tuple[PeerCredentials, str, dict[str, str] | None]] = []

    async def authorize(
        self,
        peer: PeerCredentials,
        action: str,
        details: dict[str, str] | None = None,
    ) -> Authorization:
        self.calls.append((peer, action, details))
        return self.result


class BlockingAuthorizer(FakeAuthorizer):
    """Holds authorization open so a test can disconnect the peer meanwhile."""

    def __init__(self) -> None:
        super().__init__()
        self.started = asyncio.Event()
        self.release = asyncio.Event()

    async def authorize(
        self,
        peer: PeerCredentials,
        action: str,
        details: dict[str, str] | None = None,
    ) -> Authorization:
        self.calls.append((peer, action, details))
        self.started.set()
        await self.release.wait()
        return Authorization(True)


@dataclass
class Sandbox:
    snapctl: Path
    components: Path
    log: Path
    state: Path

    def calls(self) -> list[str]:
        if not self.log.exists():
            return []
        return self.log.read_text(encoding="utf-8").splitlines()


@pytest.fixture
def sandbox(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Sandbox:
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    snapctl = bin_dir / "snapctl"
    snapctl.write_text(SNAPCTL, encoding="utf-8")
    snapctl.chmod(0o755)
    components = tmp_path / "components"
    components.mkdir()
    log = tmp_path / "snapctl.log"
    state = tmp_path / "model-state.json"
    monkeypatch.setenv("TEST_SNAPCTL_LOG", str(log))
    monkeypatch.setenv("TEST_COMPONENTS", str(components))
    return Sandbox(snapctl=snapctl, components=components, log=log, state=state)


def manager(
    sandbox: Sandbox,
    *,
    authorizer: FakeAuthorizer | None = None,
    state_path: Path | None = None,
    visible_timeout_s: float = 1.0,
    snapctl_timeout_s: float = 660.0,
    snapctl: str | None = None,
) -> ModelManager:
    return ModelManager(
        CATALOG,
        sandbox.components,
        active="model-base",
        snapctl=snapctl if snapctl is not None else str(sandbox.snapctl),
        authorizer=authorizer or FakeAuthorizer(),
        state_path=state_path or sandbox.state,
        visible_timeout_s=visible_timeout_s,
        poll_interval_s=0.01,
        snapctl_timeout_s=snapctl_timeout_s,
    )


def status_of(manager: ModelManager, model_id: str = "model-base"):
    return next(status for status in manager.status() if status.component.id == model_id)


def test_peer_connected_detects_eof_and_a_closed_websocket() -> None:
    left, right = socket_module.socketpair()
    try:
        transport = SimpleNamespace(get_extra_info=lambda name: left)
        ws = SimpleNamespace(state=State.OPEN, transport=transport)

        assert peer_connected(ws) is True  # nothing waiting
        right.send(b"x")
        assert peer_connected(ws) is True  # pending data is not a disconnect
        assert left.recv(1) == b"x"
        right.close()
        assert peer_connected(ws) is False  # EOF

        ws.state = State.CLOSED
        assert peer_connected(ws) is False  # the websocket state alone
    finally:
        left.close()
        right.close()


def write_manifest(path: Path, components: list[dict[str, object]]) -> Path:
    path.write_text(
        json.dumps({"version": 1, "components": components}),
        encoding="utf-8",
    )
    return path


def test_load_catalog_reads_the_manifest(tmp_path: Path) -> None:
    path = write_manifest(
        tmp_path / "models.json",
        [{"id": "model-base", "name": "Base", "description": "The base."}],
    )

    catalog = load_catalog(path)

    assert [component.id for component in catalog] == ["model-base"]
    assert catalog[0].name == "Base"


@pytest.mark.parametrize(
    "entry",
    [
        {"id": "model/base", "name": "Base", "description": "D"},
        {"id": "model+base", "name": "Base", "description": "D"},
        {"id": "Model-base", "name": "Base", "description": "D"},
        {"id": "model-base", "name": "", "description": "D"},
        {"id": "model-base", "name": "Base", "description": ""},
        {"id": "model-base", "name": "Base", "description": "D", "size": ""},
    ],
)
def test_load_catalog_rejects_an_invalid_entry(tmp_path: Path, entry: dict) -> None:
    path = write_manifest(tmp_path / "models.json", [entry])

    with pytest.raises(ValueError):
        load_catalog(path)


def test_load_catalog_rejects_duplicates(tmp_path: Path) -> None:
    path = write_manifest(
        tmp_path / "models.json",
        [
            {"id": "model-base", "name": "Base", "description": "D"},
            {"id": "model-base", "name": "Again", "description": "D"},
        ],
    )

    with pytest.raises(ValueError, match="duplicate"):
        load_catalog(path)


@pytest.mark.parametrize(
    "model_id",
    ["myna-parakeet", "model-base/../other", "+model-base", "gpu-nvidia", "model-unknown", ""],
)
async def test_install_rejects_anything_not_in_the_catalog(sandbox: Sandbox, model_id: str) -> None:
    mgr = manager(sandbox)

    with pytest.raises(ModelError) as exc:
        await mgr.install(model_id, PEER)

    assert exc.value.code in {"unknown_model", "invalid_request"}
    assert sandbox.calls() == []


async def test_install_downloads_then_becomes_ready(sandbox: Sandbox) -> None:
    authorizer = FakeAuthorizer()
    mgr = manager(sandbox, authorizer=authorizer)

    accepted = await mgr.install("model-base", PEER)

    assert accepted["state"] == DOWNLOADING
    assert status_of(mgr).state == DOWNLOADING
    await mgr.wait_idle()
    status = status_of(mgr)
    assert status.state == READY
    assert status.installed
    assert status.error is None
    assert status.error_code is None
    assert sandbox.calls() == ["install +model-base"]
    assert authorizer.calls[0][1] == INSTALL_ACTION
    assert authorizer.calls[0][2] == {"model": "model-base"}


async def test_a_slow_download_stays_pollable(
    sandbox: Sandbox, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("TEST_SNAPCTL_DELAY", "0.2")
    mgr = manager(sandbox)

    await mgr.install("model-base", PEER)
    assert status_of(mgr).state == DOWNLOADING
    await mgr.wait_idle()
    assert status_of(mgr).state == READY


async def test_a_failed_install_is_an_error_with_a_message(
    sandbox: Sandbox, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("TEST_SNAPCTL_ERROR", "network is unreachable")
    mgr = manager(sandbox)

    await mgr.install("model-base", PEER)
    await mgr.wait_idle()

    status = status_of(mgr)
    assert status.state == ERROR
    assert status.error_code == "install_failed"
    assert "network is unreachable" in (status.error or "")
    assert not status.installed
    # Polling again does not lose the error or start anything.
    assert status_of(mgr).state == ERROR
    assert sandbox.calls() == ["install +model-base"]


async def test_a_snapctl_timeout_is_an_install_error(
    sandbox: Sandbox, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("TEST_SNAPCTL_DELAY", "1")
    mgr = manager(sandbox, snapctl_timeout_s=0.05)

    await mgr.install("model-base", PEER)
    await mgr.wait_idle()

    status = status_of(mgr)
    assert status.state == ERROR
    assert status.error_code == "install_failed"
    assert "did not finish" in (status.error or "")


async def test_a_component_that_never_appears_is_not_visible(
    sandbox: Sandbox, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("TEST_SNAPCTL_INVISIBLE", "1")
    mgr = manager(sandbox, visible_timeout_s=0.05)

    await mgr.install("model-base", PEER)
    await mgr.wait_idle()

    status = status_of(mgr)
    assert status.state == ERROR
    assert status.error_code == "not_visible"
    assert not status.installed


async def test_a_component_that_never_disappears_is_not_visible(
    sandbox: Sandbox, monkeypatch: pytest.MonkeyPatch
) -> None:
    (sandbox.components / "model-base").mkdir()
    monkeypatch.setenv("TEST_SNAPCTL_REMOVE_INVISIBLE", "1")
    mgr = manager(sandbox, visible_timeout_s=0.05)

    await mgr.remove("model-base", PEER)
    await mgr.wait_idle()

    status = status_of(mgr)
    assert status.state == ERROR
    assert status.error_code == "not_visible"
    assert status.installed


async def test_a_missing_snapctl_is_an_internal_error(sandbox: Sandbox, tmp_path: Path) -> None:
    mgr = manager(sandbox, snapctl=str(tmp_path / "missing-snapctl"))

    await mgr.install("model-base", PEER)
    await mgr.wait_idle()

    status = status_of(mgr)
    assert status.state == ERROR
    assert status.error_code == "internal"


def test_duplicate_catalog_entries_are_rejected(sandbox: Sandbox) -> None:
    with pytest.raises(ValueError, match="duplicate"):
        ModelManager(
            (CATALOG[0], CATALOG[0]),
            sandbox.components,
            authorizer=FakeAuthorizer(),
        )


def test_load_catalog_rejects_a_non_list_and_a_non_object(tmp_path: Path) -> None:
    top = tmp_path / "top.json"
    top.write_text("[]", encoding="utf-8")
    with pytest.raises(ValueError):
        load_catalog(top)

    entry = tmp_path / "entry.json"
    entry.write_text(
        json.dumps({"version": 1, "components": ["model-base"]}),
        encoding="utf-8",
    )
    with pytest.raises(ValueError):
        load_catalog(entry)


def test_snapctl_error_falls_back_to_the_verb() -> None:
    from myna.server.models import _snapctl_error

    assert _snapctl_error("", "install") == "snapctl install failed"


def test_a_removing_state_is_reconciled_after_a_restart(sandbox: Sandbox) -> None:
    (sandbox.components / "model-base").mkdir()
    sandbox.state.write_text(
        json.dumps(
            {
                "version": 1,
                "models": {
                    "model-base": {
                        "state": REMOVING,
                        "error": None,
                        "error_code": None,
                        "op": "remove",
                    }
                },
            }
        ),
        encoding="utf-8",
    )

    restarted = manager(sandbox)

    status = status_of(restarted)
    assert status.state == ERROR
    assert status.error_code == "interrupted"


async def test_an_unasserted_snap_reports_a_typed_error(
    sandbox: Sandbox, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A sideloaded snap cannot fetch a store component; that is expected."""
    monkeypatch.setenv(
        "TEST_SNAPCTL_ERROR",
        "snapctl: internal error: cannot install components for a snap that is "
        "unknown to the store",
    )
    mgr = manager(sandbox)

    await mgr.install("model-base", PEER)
    await mgr.wait_idle()

    status = status_of(mgr)
    assert status.state == ERROR
    assert status.error_code == "unasserted_snap"
    assert "not from the store" in (status.error or "")
    assert not status.installed

    reply = await ModelRpc(mgr).handle_message(PEER, {"type": "models.status", "rpc_version": "1"})
    assert reply["data"]["models"][0]["error_code"] == "unasserted_snap"


async def test_an_out_of_band_install_turns_ready_without_a_restart(
    sandbox: Sandbox,
) -> None:
    mgr = manager(sandbox)
    assert status_of(mgr).state == ABSENT

    (sandbox.components / "model-base").mkdir()

    status = status_of(mgr)
    assert status.state == READY
    assert status.installed


async def test_an_out_of_band_install_clears_a_failed_state(
    sandbox: Sandbox, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv(
        "TEST_SNAPCTL_ERROR",
        "snapctl: internal error: cannot install components for a snap that is "
        "unknown to the store",
    )
    mgr = manager(sandbox)
    await mgr.install("model-base", PEER)
    await mgr.wait_idle()
    assert status_of(mgr).error_code == "unasserted_snap"

    (sandbox.components / "model-base").mkdir()

    status = status_of(mgr)
    assert status.state == READY
    assert status.error is None
    assert status.error_code is None


async def test_a_component_removed_out_of_band_turns_absent(sandbox: Sandbox) -> None:
    (sandbox.components / "model-base").mkdir()
    mgr = manager(sandbox)
    assert status_of(mgr).state == READY

    (sandbox.components / "model-base").rmdir()

    assert status_of(mgr).state == ABSENT


async def test_a_failed_removal_is_a_typed_error(
    sandbox: Sandbox, monkeypatch: pytest.MonkeyPatch
) -> None:
    (sandbox.components / "model-base").mkdir()
    monkeypatch.setenv("TEST_SNAPCTL_REMOVE_ERROR", "cannot remove component: snap is busy")
    mgr = manager(sandbox)

    await mgr.remove("model-base", PEER)
    await mgr.wait_idle()

    status = status_of(mgr)
    assert status.state == ERROR
    assert status.error_code == "remove_failed"
    assert "snap is busy" in (status.error or "")
    assert status.installed, "the failed removal leaves the model installed"
    # The failure stays visible: the component is still there, but the
    # operation did fail, so this is not silently rewritten to ready.
    assert status_of(mgr).state == ERROR


async def test_installing_an_already_installed_component_is_ready(
    sandbox: Sandbox,
) -> None:
    (sandbox.components / "model-base").mkdir()
    authorizer = FakeAuthorizer()
    mgr = manager(sandbox, authorizer=authorizer)

    accepted = await mgr.install("model-base", PEER)

    assert accepted == {"id": "model-base", "state": READY, "installed": True}
    assert sandbox.calls() == []
    assert authorizer.calls == []


async def test_a_second_model_is_busy_while_one_installs(
    sandbox: Sandbox, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("TEST_SNAPCTL_DELAY", "0.2")
    mgr = manager(sandbox)

    await mgr.install("model-base", PEER)
    with pytest.raises(ModelError) as exc:
        await mgr.install("model-other", PEER)
    assert exc.value.code == "busy"
    await mgr.wait_idle()
    assert sandbox.calls() == ["install +model-base"]


async def test_repeating_the_same_install_is_idempotent(
    sandbox: Sandbox, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("TEST_SNAPCTL_DELAY", "0.2")
    mgr = manager(sandbox)

    await mgr.install("model-base", PEER)
    accepted = await mgr.install("model-base", PEER)
    assert accepted["state"] == DOWNLOADING
    await mgr.wait_idle()

    assert sandbox.calls() == ["install +model-base"]


async def test_remove_deletes_an_installed_component(sandbox: Sandbox) -> None:
    (sandbox.components / "model-base").mkdir()
    authorizer = FakeAuthorizer()
    mgr = manager(sandbox, authorizer=authorizer)

    accepted = await mgr.remove("model-base", PEER)

    assert accepted["state"] == REMOVING
    await mgr.wait_idle()
    assert status_of(mgr).state == ABSENT
    assert not (sandbox.components / "model-base").exists()
    assert sandbox.calls() == ["remove +model-base"]
    assert authorizer.calls[0][1] == REMOVE_ACTION


async def test_removing_an_absent_component_is_idempotent(sandbox: Sandbox) -> None:
    mgr = manager(sandbox)

    accepted = await mgr.remove("model-base", PEER)

    assert accepted["state"] == ABSENT
    assert sandbox.calls() == []


async def test_an_absent_remove_does_not_write_through_a_symlinked_temporary(
    sandbox: Sandbox,
) -> None:
    """The absent fast path is unprivileged; its root state write must be safe."""
    target = sandbox.state.parent / "target"
    target.write_text("sentinel\n", encoding="utf-8")
    fixed_tmp = sandbox.state.with_name(sandbox.state.name + ".tmp")
    fixed_tmp.symlink_to(target)
    authorizer = FakeAuthorizer(Authorization(False, "unauthorized", "not allowed"))
    mgr = manager(sandbox, authorizer=authorizer)

    accepted = await mgr.remove("model-base", PEER)

    assert accepted["state"] == ABSENT
    assert authorizer.calls == [], "an absent model needs no authorization"
    assert target.read_text(encoding="utf-8") == "sentinel\n"
    assert fixed_tmp.is_symlink(), "the old fixed temporary is not used"
    state = json.loads(sandbox.state.read_text(encoding="utf-8"))
    assert state["models"]["model-base"]["state"] == ABSENT
    assert stat.S_IMODE(sandbox.state.stat().st_mode) == 0o600


async def test_remove_is_busy_while_an_install_runs(
    sandbox: Sandbox, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("TEST_SNAPCTL_DELAY", "0.2")
    mgr = manager(sandbox)

    await mgr.install("model-base", PEER)
    with pytest.raises(ModelError) as exc:
        await mgr.remove("model-base", PEER)
    assert exc.value.code == "busy"
    await mgr.wait_idle()


async def test_a_denied_install_starts_nothing(sandbox: Sandbox) -> None:
    authorizer = FakeAuthorizer(Authorization(False, "unauthorized", "not allowed"))
    mgr = manager(sandbox, authorizer=authorizer)

    with pytest.raises(ModelError) as exc:
        await mgr.install("model-base", PEER)

    assert exc.value.code == "unauthorized"
    assert status_of(mgr).state == ABSENT
    assert sandbox.calls() == []


async def test_install_without_peer_credentials_fails_closed(sandbox: Sandbox) -> None:
    mgr = manager(sandbox)

    with pytest.raises(ModelError) as exc:
        await mgr.install("model-base", None)

    assert exc.value.code == "authorization_unavailable"
    assert sandbox.calls() == []


async def test_an_install_does_not_start_if_the_peer_disconnects_while_authorizing(
    sandbox: Sandbox,
) -> None:
    authorizer = BlockingAuthorizer()
    mgr = manager(sandbox, authorizer=authorizer)
    rpc = ModelRpc(mgr)
    disconnected = False

    def connected() -> bool:
        return not disconnected

    task = asyncio.create_task(
        rpc.handle_message(
            PEER,
            {"type": "models.install", "rpc_version": "1", "id": "model-base"},
            connected=connected,
        )
    )
    await authorizer.started.wait()
    disconnected = True
    authorizer.release.set()
    reply = await task

    assert reply["type"] == "provider.error"
    assert reply["code"] == "cancelled"
    assert sandbox.calls() == []
    assert status_of(mgr).state == ABSENT


async def test_a_remove_does_not_start_if_the_peer_disconnects_while_authorizing(
    sandbox: Sandbox,
) -> None:
    (sandbox.components / "model-base").mkdir()
    authorizer = BlockingAuthorizer()
    mgr = manager(sandbox, authorizer=authorizer)
    rpc = ModelRpc(mgr)
    disconnected = False

    def connected() -> bool:
        return not disconnected

    task = asyncio.create_task(
        rpc.handle_message(
            PEER,
            {"type": "models.remove", "rpc_version": "1", "id": "model-base"},
            connected=connected,
        )
    )
    await authorizer.started.wait()
    disconnected = True
    authorizer.release.set()
    reply = await task

    assert reply["type"] == "provider.error"
    assert reply["code"] == "cancelled"
    assert sandbox.calls() == []
    assert status_of(mgr).state == READY


async def test_the_error_survives_a_restart(
    sandbox: Sandbox, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("TEST_SNAPCTL_ERROR", "network is unreachable")
    mgr = manager(sandbox)
    await mgr.install("model-base", PEER)
    await mgr.wait_idle()

    restarted = manager(sandbox)

    status = status_of(restarted)
    assert status.state == ERROR
    assert status.error_code == "install_failed"
    assert "network is unreachable" in (status.error or "")


def test_a_transient_state_is_interrupted_after_a_restart(sandbox: Sandbox) -> None:
    sandbox.state.write_text(
        json.dumps(
            {
                "version": 1,
                "models": {
                    "model-base": {
                        "state": DOWNLOADING,
                        "error": None,
                        "error_code": None,
                    }
                },
            }
        ),
        encoding="utf-8",
    )

    restarted = manager(sandbox)

    status = status_of(restarted)
    assert status.state == ERROR
    assert status.error_code == "interrupted"


def test_a_transient_state_with_the_component_present_is_ready(sandbox: Sandbox) -> None:
    (sandbox.components / "model-base").mkdir()
    sandbox.state.write_text(
        json.dumps(
            {
                "version": 1,
                "models": {
                    "model-base": {
                        "state": DOWNLOADING,
                        "error": None,
                        "error_code": None,
                    }
                },
            }
        ),
        encoding="utf-8",
    )

    restarted = manager(sandbox)

    assert status_of(restarted).state == READY


async def test_models_list_reports_the_catalog_and_state(sandbox: Sandbox) -> None:
    rpc = ModelRpc(manager(sandbox))

    reply = await rpc.handle_message(PEER, {"type": "models.list", "rpc_version": "1"})

    assert reply["type"] == "models"
    assert [model["id"] for model in reply["data"]["models"]] == [
        "model-base",
        "model-other",
    ]
    base = reply["data"]["models"][0]
    assert base["name"] == "Base model"
    assert base["active"] is True
    assert base["state"] == ABSENT
    assert base["error_code"] is None


async def test_models_status_reports_one_model(sandbox: Sandbox) -> None:
    rpc = ModelRpc(manager(sandbox))

    reply = await rpc.handle_message(
        PEER, {"type": "models.status", "rpc_version": "1", "id": "model-base"}
    )

    assert [model["id"] for model in reply["data"]["models"]] == ["model-base"]
    assert "description" not in reply["data"]["models"][0]


async def test_models_status_rejects_an_unknown_model(sandbox: Sandbox) -> None:
    rpc = ModelRpc(manager(sandbox))

    reply = await rpc.handle_message(
        PEER, {"type": "models.status", "rpc_version": "1", "id": "nope"}
    )

    assert reply["type"] == "provider.error"
    assert reply["code"] == "unknown_model"


@pytest.mark.parametrize("version", ["2", 1, None])
async def test_models_list_rejects_an_unsupported_version(
    sandbox: Sandbox, version: object
) -> None:
    rpc = ModelRpc(manager(sandbox))

    reply = await rpc.handle_message(PEER, {"type": "models.list", "rpc_version": version})

    assert reply["type"] == "provider.error"
    assert reply["code"] in {"invalid_request", "unsupported_rpc_version"}


async def test_an_unknown_request_is_an_error(sandbox: Sandbox) -> None:
    rpc = ModelRpc(manager(sandbox))

    reply = await rpc.handle_message(PEER, {"type": "models.explode", "rpc_version": "1"})

    assert reply["code"] == "unknown_request"


async def test_a_malformed_install_id_is_invalid(sandbox: Sandbox) -> None:
    rpc = ModelRpc(manager(sandbox))

    reply = await rpc.handle_message(
        PEER, {"type": "models.install", "rpc_version": "1", "id": ["model-base"]}
    )

    assert reply["code"] == "invalid_request"


async def test_models_install_returns_accepted(sandbox: Sandbox) -> None:
    mgr = manager(sandbox)
    rpc = ModelRpc(mgr)

    reply = await rpc.handle_message(
        PEER, {"type": "models.install", "rpc_version": "1", "id": "model-base"}
    )

    assert reply["type"] == "model.accepted"
    assert reply["data"]["state"] == DOWNLOADING
    await mgr.wait_idle()


async def test_models_install_denied_is_unauthorized(sandbox: Sandbox) -> None:
    authorizer = FakeAuthorizer(Authorization(False, "unauthorized", "not allowed"))
    mgr = manager(sandbox, authorizer=authorizer)
    rpc = ModelRpc(mgr)

    reply = await rpc.handle_message(
        PEER, {"type": "models.install", "rpc_version": "1", "id": "model-base"}
    )

    assert reply["type"] == "provider.error"
    assert reply["code"] == "unauthorized"


async def test_the_provider_socket_serves_the_model_rpc(sandbox: Sandbox, tmp_path: Path) -> None:
    authorizer = FakeAuthorizer()
    mgr = manager(sandbox, authorizer=authorizer)
    socket_path = tmp_path / "provider.sock"

    async with serve_unix(FakeAdapter(), socket_path, control=ModelRpc(mgr)):
        async with unix_connect(str(socket_path), ping_interval=None) as ws:
            greeting = json.loads(await ws.recv())
            assert greeting["type"] == "session.created"
            assert greeting["rpc_versions"] == ["1"]

            await ws.send(json.dumps({"type": "models.list", "rpc_version": "1"}))
            listing = json.loads(await ws.recv())
            assert listing["type"] == "models"
            assert listing["data"]["models"][0]["state"] == ABSENT

            await ws.send("not json")
            bad = json.loads(await ws.recv())
            assert bad["type"] == "provider.error"
            assert bad["code"] == "invalid_request"

            await ws.send(json.dumps({"type": "models.nope"}))
            unknown = json.loads(await ws.recv())
            assert unknown["type"] == "provider.error"
            assert unknown["code"] == "unknown_request"

            await ws.send(
                json.dumps({"type": "models.install", "rpc_version": "1", "id": "model-base"})
            )
            accepted = json.loads(await ws.recv())
            assert accepted["type"] == "model.accepted"
            assert accepted["data"]["state"] == DOWNLOADING

            for _ in range(200):
                await ws.send(json.dumps({"type": "models.status", "rpc_version": "1"}))
                status = json.loads(await ws.recv())
                if status["data"]["models"][0]["state"] == READY:
                    break
                await asyncio.sleep(0.01)
            else:
                pytest.fail("the model never became ready")

            # The peer credentials are the kernel's, not the request's.
            assert authorizer.calls[0][0].pid == os.getpid()
            assert authorizer.calls[0][0].uid == os.getuid()
            assert authorizer.calls[0][0].gid == os.getgid()

            # An out-of-band install while the server runs flips to ready.
            other = sandbox.components / "model-other"
            other.mkdir()
            await ws.send(json.dumps({"type": "models.status", "rpc_version": "1"}))
            status = json.loads(await ws.recv())
            by_id = {model["id"]: model for model in status["data"]["models"]}
            assert by_id["model-other"]["state"] == READY

    await mgr.wait_idle()
