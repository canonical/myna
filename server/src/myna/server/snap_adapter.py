"""What a snap adds to provider.env: its name as the default provider id,
and the identity lines daemons of earlier releases read."""

from __future__ import annotations

from collections.abc import Mapping


def provider_id(environ: Mapping[str, str]) -> str | None:
    return environ.get("SNAP_NAME") or None


def version(environ: Mapping[str, str]) -> str | None:
    """The build snapd runs: it sets ``SNAP_VERSION`` for every app."""
    return environ.get("SNAP_VERSION") or None


def legacy_fields(environ: Mapping[str, str]) -> dict[str, str]:
    """``SNAP_NAME`` and ``SNAP_INSTANCE_NAME``; empty outside a snap."""
    name = provider_id(environ)
    if name is None:
        return {}
    return {
        "SNAP_NAME": name,
        "SNAP_INSTANCE_NAME": environ.get("SNAP_INSTANCE_NAME") or name,
    }
