"""What a snap adds to provider.env: its name as the default provider id,
and the identity lines daemons of earlier releases read."""

from __future__ import annotations

from collections.abc import Mapping
from pathlib import Path

# The variables snapd gives a snap's processes, the root it mounts snaps
# under and the tool that edits a snap's settings.
SNAP_ENV = "SNAP"
NAME_ENV = "SNAP_NAME"
INSTANCE_ENV = "SNAP_INSTANCE_NAME"
VERSION_ENV = "SNAP_VERSION"
COMPONENTS_ENV = "SNAP_COMPONENTS"
MOUNT_ROOT = "/snap"
MODEL_TOOL = "modelctl"

# snapd exposes the host GPU driver here through the opengl interface.
GL_LIB_DIR = "/var/lib/snapd/lib/gl"


def provider_id(environ: Mapping[str, str]) -> str | None:
    return environ.get(NAME_ENV) or None


def version(environ: Mapping[str, str]) -> str | None:
    """The build snapd runs: it sets ``SNAP_VERSION`` for every app."""
    return environ.get(VERSION_ENV) or None


def legacy_fields(environ: Mapping[str, str]) -> dict[str, str]:
    """``SNAP_NAME`` and ``SNAP_INSTANCE_NAME``; empty outside a snap."""
    name = provider_id(environ)
    if name is None:
        return {}
    return {
        NAME_ENV: name,
        INSTANCE_ENV: environ.get(INSTANCE_ENV) or name,
    }


def reads_user_config(environ: Mapping[str, str]) -> bool:
    """Whether the daemon may look for a config file in the home its
    environment names. A snap's takes its settings from modelctl, and
    AppArmor denies even a stat of that home."""
    return not environ.get(SNAP_ENV)


def component(environ: Mapping[str, str], name: str) -> str | None:
    """Where snapd mounts the installed component ``name``."""
    root = environ.get(COMPONENTS_ENV)
    return str(Path(root) / name) if root else None


def own_scope_only(environ: Mapping[str, str]) -> bool:
    """Whether the cgroup walk stops at the service scope: AppArmor denies
    the slices above it."""
    return bool(environ.get(SNAP_ENV))
