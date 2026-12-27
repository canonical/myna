"""hud-clients.py against a stand-in daemon on a private bus."""

import os
import shutil
import subprocess
import tempfile
import textwrap
import unittest
from pathlib import Path

HERE = os.path.dirname(os.path.abspath(__file__))


def missing_prerequisite():
    """Why the stand-in daemon cannot run here, or None. The scripts run under the
    system python3, which a venv-only runner (the workshop's) may not give PyGObject."""
    for tool in ("dbus-run-session", "gdbus", "python3"):
        if shutil.which(tool) is None:
            return f"{tool} is not installed"
    probe = subprocess.run(
        ["python3", "-I", "-c", "import gi"], capture_output=True, check=False
    )
    return None if probe.returncode == 0 else "python3 has no PyGObject (gi)"


SKIP = missing_prerequisite()

SERVER = textwrap.dedent(
    """
    import sys
    from gi.repository import Gio, GLib

    NAME = "com.canonical.Myna.Dictation"
    PATH = "/com/canonical/Myna/Dictation"
    XML = '''<node><interface name="com.canonical.Myna.Dictation">
      <method name="RegisterClient"><arg type="u" direction="out"/></method>
      <method name="UnregisterClient"><arg type="u" direction="out"/></method>
    </interface></node>'''
    clients = set(sys.argv[1:])

    def handle(conn, sender, path, iface, method, params, inv):
        if method == "RegisterClient":
            clients.add(sender)
        else:
            clients.discard(sender)
        inv.return_value(GLib.Variant("(u)", (len(clients),)))

    def acquired(conn, name):
        conn.register_object(
            PATH, Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0], handle, None, None
        )

    Gio.bus_own_name(Gio.BusType.SESSION, NAME, Gio.BusNameOwnerFlags.NONE, acquired, None, None)
    GLib.MainLoop().run()
    """
)


def run_with_daemon(already):
    tmp_path = Path(
        tempfile.mkdtemp(prefix="hud-clients-", dir=os.environ.get("TMPDIR"))
    )
    server = tmp_path / "daemon.py"
    server.write_text(SERVER)
    script = textwrap.dedent(
        f"""
        python3 -I {server} {" ".join(already)} &
        pid=$!
        for _ in $(seq 50); do
            gdbus call --session --dest com.canonical.Myna.Dictation \\
                --object-path /com/canonical/Myna/Dictation \\
                --method org.freedesktop.DBus.Peer.Ping >/dev/null 2>&1 && break
            sleep 0.1
        done
        python3 -I {HERE}/hud-clients.py
        python3 -I {HERE}/hud-clients.py
        kill $pid
        """
    )
    out = subprocess.run(
        ["dbus-run-session", "--", "bash", "-c", script],
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    shutil.rmtree(tmp_path)
    return out.stdout.split()


@unittest.skipIf(SKIP, SKIP)
class HudClients(unittest.TestCase):
    def test_counts_the_clients_other_than_itself_and_leaves_them_alone(self):
        self.assertEqual(run_with_daemon([":1.900"]), ["1", "1"])

    def test_none_registered_reads_zero_each_time(self):
        self.assertEqual(run_with_daemon([]), ["0", "0"])


if __name__ == "__main__":
    unittest.main()
