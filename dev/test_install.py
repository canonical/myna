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

    def test_the_qualcomm_npu_needs_its_laptop_or_to_be_asked_for(self) -> None:
        dropin = "lib/systemd/user/myna-server@parakeet.service.d/qualcomm-npu.conf"
        added = {dropin, "lib/udev/rules.d/60-myna-qualcomm-npu.rules"}
        added |= {"bin/myna-qualcomm-npu-setup"}
        names = {str(p.relative_to(self.root)) for p in self.files()}
        assert not added & names

        run([str(SCRIPT), "install", *PARTS], {**self.env, "QUALCOMM_NPU": "1"})
        assert {str(p.relative_to(self.root)) for p in self.files()} == names | added
        run([str(SCRIPT), "uninstall"], self.env)
        assert self.files() == set()

        env = {**self.env, "QUALCOMM_NPU": "1", "FAMILIES": "whisper"}
        run([str(SCRIPT), "install", *PARTS], env)
        assert {str(p.relative_to(self.root)) for p in self.files()} == names

    def test_the_qualcomm_service_is_never_retried_or_killed(self) -> None:
        run([str(SCRIPT), "install", *PARTS], {**self.env, "QUALCOMM_NPU": "1"})
        units = self.root / "lib/systemd/user"
        dropin = (units / "myna-server@parakeet.service.d/qualcomm-npu.conf").read_text()
        assert "\nRestart=no\n" in dropin
        assert "\nTimeoutStopSec=infinity\n" in dropin
        # Where FastRPC finds the shell when its own build names another place.
        assert "\nWorkingDirectory=-%h/.local/share/myna/qualcomm-npu/dsp\n" in dropin
        assert "\nEnvironment=PYTHONSAFEPATH=1\n" in dropin
        # The unit's own command but for what an idle server does.
        command = re.compile(r"^ExecStart=(.+)$", re.M)
        plain = command.findall((units / "myna-server@.service").read_text())
        assert command.findall(dropin) == [plain[0].replace("exit", "unload")]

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


TOOLS = [
    "bash",
    "mktemp",
    "rm",
    "dirname",
    "install",
    "sort",
    "wc",
    "grep",
    "mkdir",
    "sed",
]


class MachineChecksTest(unittest.TestCase):
    """What the install says when the machine lacks something the programs run."""

    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="myna-install-check-"))
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        built = self.tmp / "built"
        built.mkdir()
        for name in BINARIES:
            (built / name).write_text("#!/bin/sh\n")
            (built / name).chmod(0o755)
        self.bare = self.tmp / "bare"
        self.bare.mkdir()
        for tool in TOOLS:
            (self.bare / tool).symlink_to(shutil.which(tool) or "")
        self.ldd = self.tmp / "ldd"
        self.ldd.write_text(
            "#!/bin/sh\n"
            'case "$1" in *myna-hud) echo "\tlibgtk4-layer-shell.so.0 => not found";; esac\n'
        )
        self.ldd.chmod(0o755)
        self.env = {
            "PATH": str(self.bare),
            "PREFIX": "/usr/local",
            "DESTDIR": str(self.tmp / "root"),
            "BIN_DIR": str(built),
            "COMPILE_SCHEMAS": "0",
            "CHECK_RUNTIME": "1",
            "LDD": str(self.ldd),
        }

    def install(self, *parts: str, **env: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
            [str(SCRIPT), "install", *parts],
            capture_output=True,
            text=True,
            check=False,
            env={**self.env, **env},
        )

    def test_a_library_that_does_not_resolve_names_its_package(self) -> None:
        result = self.install("binaries")
        assert result.returncode == 0, result.stderr
        assert "myna-hud needs libgtk4-layer-shell.so.0" in result.stderr
        assert "install libgtk4-layer-shell0" in result.stderr

    def test_a_missing_runtime_program_names_its_package(self) -> None:
        stderr = self.install("binaries").stderr
        for package in (
            "gstreamer1.0-tools",
            "gstreamer1.0-plugins-base-apps",
            "espeak-ng",
        ):
            assert f"{package} is missing" in stderr, stderr

    def test_a_package_build_is_not_asked_about_the_machine(self) -> None:
        result = self.install("binaries", CHECK_RUNTIME="0")
        assert result.returncode == 0
        assert "warning" not in result.stderr

    def test_a_missing_install_tool_fails_before_anything_is_written(self) -> None:
        result = self.install("desktop")
        assert result.returncode == 1
        assert "msgfmt (gettext)" in result.stderr
        assert not (self.tmp / "root").exists()

    def test_the_python_environments_need_uv(self) -> None:
        result = self.install("venvs", FAMILIES="whisper", UV="uv-not-installed")
        assert result.returncode == 1
        assert "uv-not-installed (uv)" in result.stderr


GROUPS = ("Run time", "Install time")


def listed(text: str) -> dict[str, set[str]]:
    """The packages of .kb/install.md's "System packages", by group."""
    section = text.split("## System packages\n", 1)[1].split("\n## ", 1)[0]
    found: dict[str, set[str]] = {}
    group = ""
    for line in section.splitlines():
        if line.split(" (")[0].rstrip(":") in GROUPS:
            group = line.split(" (")[0].rstrip(":")
            found[group] = set()
        elif group and (match := re.match(r"- `([^`]+)` - ", line)):
            found[group].add(match.group(1))
    return found


class PackageListTest(unittest.TestCase):
    def setUp(self) -> None:
        self.packages = listed((ROOT / ".kb/install.md").read_text())

    def test_the_list_has_all_groups(self) -> None:
        assert set(self.packages) == set(GROUPS)
        assert all(self.packages.values())

    def test_the_snapless_lane_installs_exactly_the_list(self) -> None:
        script = (ROOT / "e2e-tests/native/guest-install.sh").read_text()
        (install,) = re.findall(r'"\$\{apt\[@\]\}" install -y((?:[^\n]*\\\n)*[^\n]*)', script)
        installed = set(install.replace("\\\n", " ").split())
        wanted = self.packages["Run time"] | (self.packages["Install time"] - {"uv"})
        assert installed == wanted

    def test_the_workshop_builds_with_nothing_the_control_file_lacks(self) -> None:
        """`make install-build` has one package list: the native deb's Build-Depends."""
        setup = (ROOT / ".workshop/desktop/hooks/setup-base").read_text()
        blocks = re.findall(r"--no-install-recommends((?:[^\n]*\\\n)*[^\n]*)", setup)
        workshop = {p for block in blocks for p in block.replace("\\\n", " ").split()}
        control = (ROOT / "myna-native-deb/debian/control").read_text()
        depends = control.split("Build-Depends:", 1)[1].split("Standards-Version", 1)[0]
        name = r"^\s*(?:Build-Depends:)?\s*([a-z0-9][a-z0-9+.-]+)"
        declared = set(re.findall(name, depends, re.M))
        tools = {"blueprint-compiler", "cmake", "pkg-config"}
        building = {p for p in workshop if p.endswith(("-dev", "-dev-bin")) or p in tools}
        # The fcitx5 addon is built by the myna-config deb, not by `make install-build`.
        addon = {"cmake", "fcitx5-modules-dev", "libfcitx5core-dev"}
        assert not building - addon - declared - {"pkg-config"}, sorted(building - addon - declared)

    def test_the_deb_depends_on_no_gstreamer_package_the_list_lacks(self) -> None:
        control = (ROOT / "myna-config-deb/debian/control").read_text()
        depends = control.split("Depends:", 1)[1].split("Recommends:", 1)[0]
        named = set(
            re.findall(r"\b(?:gstreamer1\.0-[a-z-]+|espeak-ng|libgtk4-layer-shell0)\b", depends)
        )
        assert named
        assert named <= self.packages["Run time"]


if __name__ == "__main__":
    unittest.main()
