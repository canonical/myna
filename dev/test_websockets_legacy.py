# ruff: noqa: PT009 - stdlib unittest without pytest; approval in lint-suppressions.toml
"""dev/compat/sitecustomize.py gives a websockets before 13 the names the
server imports, and leaves a current one alone."""

import importlib.util
import pathlib
import sys
import types
import unittest

SHIM = pathlib.Path(__file__).parent / "compat" / "sitecustomize.py"


def load_shim():
    spec = importlib.util.spec_from_file_location("legacy_shim_under_test", SHIM)
    module = importlib.util.module_from_spec(spec)
    saved = {k: v for k, v in sys.modules.items() if k.startswith("websockets")}
    for name in saved:
        del sys.modules[name]
    return module, spec, saved


def legacy_websockets():
    """A websockets 10.4: client and server modules, no asyncio."""
    root = types.ModuleType("websockets")
    root.__path__ = []
    client = types.ModuleType("websockets.client")
    client.WebSocketClientProtocol = type("WebSocketClientProtocol", (), {})
    client.unix_connect = lambda *a, **k: "connect"
    server = types.ModuleType("websockets.server")
    server.WebSocketServer = type("WebSocketServer", (), {})
    server.WebSocketServerProtocol = type("WebSocketServerProtocol", (), {})
    server.unix_serve = lambda *a, **k: "serve"
    root.client, root.server = client, server
    return {"websockets": root, "websockets.client": client, "websockets.server": server}


class LegacyShim(unittest.TestCase):
    def setUp(self):
        self.module, self.spec, self.saved = load_shim()
        self.addCleanup(self.restore)

    def restore(self):
        for name in [k for k in sys.modules if k.startswith("websockets")]:
            del sys.modules[name]
        sys.modules.update(self.saved)

    def test_a_websockets_without_asyncio_gets_the_names_the_server_imports(self):
        sys.modules.update(legacy_websockets())
        self.spec.loader.exec_module(self.module)
        from websockets.asyncio.client import ClientConnection, unix_connect
        from websockets.asyncio.server import Server, ServerConnection, unix_serve

        self.assertEqual(ClientConnection.__name__, "WebSocketClientProtocol")
        self.assertEqual(Server.__name__, "WebSocketServer")
        self.assertEqual(ServerConnection.__name__, "WebSocketServerProtocol")
        self.assertEqual((unix_connect(), unix_serve()), ("connect", "serve"))

    def test_a_websockets_with_asyncio_is_left_alone(self):
        modern = legacy_websockets()
        asyncio_server = types.ModuleType("websockets.asyncio.server")
        modern["websockets.asyncio"] = types.ModuleType("websockets.asyncio")
        modern["websockets.asyncio"].__path__ = []
        modern["websockets.asyncio.server"] = asyncio_server
        sys.modules.update(modern)
        self.spec.loader.exec_module(self.module)
        self.assertIs(sys.modules["websockets.asyncio.server"], asyncio_server)
        self.assertFalse(hasattr(asyncio_server, "unix_serve"))

    def test_no_websockets_at_all_is_not_the_shims_business(self):
        class Absent:
            @staticmethod
            def find_spec(name, path=None, target=None):
                if name == "websockets":
                    raise ModuleNotFoundError("No module named 'websockets'", name="websockets")

        sys.meta_path.insert(0, Absent)
        self.addCleanup(sys.meta_path.remove, Absent)
        self.spec.loader.exec_module(self.module)
        self.assertNotIn("websockets.asyncio", sys.modules)


if __name__ == "__main__":
    unittest.main()
