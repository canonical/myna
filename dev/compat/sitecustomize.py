"""Run the tree's Python server on a websockets before 13.

Ubuntu 24.04's python3-websockets is 10.4, which has no `websockets.asyncio`
that `myna.core.transport_ws` imports. dev-up puts this directory on
PYTHONPATH for a system interpreter that lacks it; the module names are
pointed at the older implementation's classes and functions, which the
transport calls the same way. Development tooling only: the shipped servers
run in their own environments, built from the lock file (websockets 16+).
"""

import importlib
import sys
import types


def alias_legacy_asyncio(modules=sys.modules):
    """Provide websockets.asyncio.{client,server} from the older modules.

    Returns True when it did, False when websockets is absent or has the new
    API already."""
    try:
        importlib.import_module("websockets.asyncio.server")
    except ImportError as e:
        if e.name == "websockets":
            return False
    else:
        return False
    import websockets
    import websockets.client
    import websockets.server

    package = types.ModuleType("websockets.asyncio")
    package.__path__ = []
    client = types.ModuleType("websockets.asyncio.client")
    client.ClientConnection = websockets.client.WebSocketClientProtocol
    client.unix_connect = websockets.client.unix_connect
    server = types.ModuleType("websockets.asyncio.server")
    server.Server = websockets.server.WebSocketServer
    server.ServerConnection = websockets.server.WebSocketServerProtocol
    server.unix_serve = websockets.server.unix_serve
    package.client, package.server = client, server
    modules["websockets.asyncio"] = package
    modules["websockets.asyncio.client"] = client
    modules["websockets.asyncio.server"] = server
    websockets.asyncio = package
    return True


alias_legacy_asyncio()
