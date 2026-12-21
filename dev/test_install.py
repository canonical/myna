"""install/install.sh: the layout, the manifest, uninstall, and the units."""

from __future__ import annotations

import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "install" / "install.sh"
BINARIES = [
    "myna",
    "myna-desktop",
    "myna-hud",
    "myna-captions",
    "myna-config",
    "myna-text",
    "myna-piper",
    "myna-diarization",
    "myna-hud-host",
]
PARTS = ["binaries", "units", "schemas"]


def run(args: list[str], env: dict[str, str]) -> None:
    subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        args,
        check=True,
        capture_output=True,
        text=True,
        env={**os.environ, **env},
    )


class InstallTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="myna-install-test-"))
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        built = self.tmp / "built"
        built.mkdir()
        for name in BINARIES:
            (built / name).write_text("#!/bin/sh\n")
            (built / name).chmod(0o755)
        self.dest = self.tmp / "root"
        self.prefix = "/usr/local"
        self.env = {
            "PREFIX": self.prefix,
            "DESTDIR": str(self.dest),
            "BIN_DIR": str(built),
            "COMPILE_SCHEMAS": "0",
        }
        run([str(SCRIPT), "install", *PARTS], self.env)
        self.root = self.dest / self.prefix.lstrip("/")

    def files(self) -> set[Path]:
        return {p for p in self.dest.rglob("*") if p.is_file() or p.is_symlink()}

    def test_the_manifest_names_exactly_the_installed_files(self) -> None:
        manifest = self.root / "share/myna/install-manifest"
        listed = {
            self.dest / line.split(" ", 1)[1].lstrip("/")
            for line in manifest.read_text().splitlines()
        }
        assert listed == self.files()

    def test_uninstall_removes_everything_it_installed(self) -> None:
        run([str(SCRIPT), "uninstall"], self.env)
        assert self.files() == set()
        assert list(self.root.rglob("*")) == []

    def test_nothing_installed_names_snapd(self) -> None:
        for path in self.files():
            if "glib-2.0" in path.parts:
                continue
            text = path.read_bytes().decode("utf-8", "replace")
            assert not re.search(r"/snap\b|SNAP_|snapd", text), path

    def test_units_are_filled_in_and_point_at_installed_files(self) -> None:
        units = sorted((self.root / "lib/systemd/user").iterdir())
        assert len(units) >= 9
        for unit in units:
            text = unit.read_text()
            assert not re.search(r"@[A-Z]+@", text), unit.name
            for line in text.splitlines():
                key, _, value = line.partition("=")
                if key not in ("ExecStart", "ExecStartPost", "ExecStopPost"):
                    continue
                program = value.split()[0]
                assert program.startswith(self.prefix), f"{unit.name}: {program}"
                if "%i" not in program:
                    assert (self.dest / program.lstrip("/")).exists(), f"{unit.name}: {program}"

    def test_each_service_serves_the_socket_its_unit_listens_on(self) -> None:
        d = self.root / "lib/systemd/user"
        sockets = sorted(d.glob("*.socket"))
        assert len(sockets) == 4
        for socket in sockets:
            service = socket.with_suffix(".service")
            listen = re.search(r"^ListenStream=(.+)$", socket.read_text(), re.M)
            assert listen
            assert f"--socket {listen[1]}" in service.read_text(), service.name
            wanted = socket.name.replace("@.", "@%i.")
            assert f"Requires={wanted}" in service.read_text()

    def test_the_socket_unit_publishes_a_descriptor_the_daemon_reads(self) -> None:
        helper = self.root / "libexec/myna/myna-provider-env"
        directory = self.tmp / "providers/myna-text"
        run([str(helper), "announce", str(directory), "myna-text", "text", "text.sock"], {})
        assert (directory / "provider.env").read_text() == (
            "PROVIDER_ID=myna-text\nROLE=text\nUNIX_SOCKET=text.sock\n"
        )
        run([str(helper), "withdraw", str(directory)], {})
        assert not (directory / "provider.env").exists()
        text = (self.root / "lib/systemd/user/myna-text.socket").read_text()
        assert "announce %t/myna/providers/myna-text myna-text text text.sock" in text

    def test_the_installed_launcher_runs_the_installed_fetcher(self) -> None:
        prefix = self.tmp / "prefix"
        run([str(SCRIPT), "install", "models"], {**self.env, "PREFIX": str(prefix), "DESTDIR": ""})
        listed = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
            [str(prefix / "bin/myna-models"), "list", "--ids"],
            capture_output=True,
            text=True,
            check=True,
            cwd=self.tmp,
            env={"PATH": os.environ["PATH"]},
        )
        assert "model-tiny-ct2" in listed.stdout.split()
        assert not list(prefix.rglob("__pycache__"))

    @unittest.skipUnless(shutil.which("systemd-analyze"), "needs systemd-analyze")
    def test_systemd_accepts_the_units(self) -> None:
        prefix = self.tmp / "prefix"
        env = {**self.env, "PREFIX": str(prefix), "DESTDIR": ""}
        run([str(SCRIPT), "install", *PARTS], env)
        units = sorted((prefix / "lib/systemd/user").glob("myna-*"))
        result = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
            [
                shutil.which("systemd-analyze") or "",
                "--user",
                "verify",
                *(str(u) for u in units if "@" not in u.name),
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        assert result.returncode == 0, result.stderr


if __name__ == "__main__":
    unittest.main()
