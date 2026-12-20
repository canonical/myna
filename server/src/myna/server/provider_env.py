"""provider.env: the descriptor a provider publishes beside its socket.

Consumers find a backend by reading this file in each provider directory, so
it names the provider and the socket beside it. The socket appearing is the
readiness signal; this file is static identity and outlives the server process.
Neutral keys: ``PROVIDER_ID``, ``ROLE``, ``UNIX_SOCKET``.
"""

from __future__ import annotations

import os
from collections.abc import Mapping
from pathlib import Path

from myna.server import snap_adapter

FILENAME = "provider.env"
ROLE = "speech"


def render(
    provider_id: str,
    socket_name: str,
    extra: Mapping[str, str] | None = None,
    role: str = ROLE,
) -> str:
    fields = {
        "PROVIDER_ID": provider_id,
        "ROLE": role,
        "UNIX_SOCKET": socket_name,
        **(extra or {}),
    }
    for key, value in fields.items():
        if "\n" in value or "\r" in value:
            raise ValueError(f"{key} contains a line break: {value!r}")
    return "".join(f"{key}={value}\n" for key, value in fields.items())


def write(path: Path, content: str) -> None:
    """Replace ``path`` atomically, so a consumer never reads a partial file."""
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_text(content)
    os.chmod(tmp, 0o644)
    os.replace(tmp, path)


def share(socket: Path, environ: Mapping[str, str], provider_id: str | None = None) -> Path:
    """Write provider.env beside ``socket``.

    The id is ``provider_id``, else the snap's name; a snap's run also writes
    the identity lines earlier releases read.
    """
    provider_id = provider_id or snap_adapter.provider_id(environ)
    if not provider_id:
        raise SystemExit("--share-provider needs --provider-id")
    path = socket.parent / FILENAME
    content = render(provider_id, socket.name, snap_adapter.legacy_fields(environ))
    path.parent.mkdir(parents=True, exist_ok=True)
    write(path, content)
    return path
