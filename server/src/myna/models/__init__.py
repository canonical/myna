"""Pinned model artifacts and the fetcher that installs them.

``registry`` reads the sha256-pinned registry in ``data/``; ``fetch``
downloads, verifies and installs an artifact; ``cli`` is ``myna-models``.
This is the only Myna code that opens a network connection: the daemon and
every inference process stay offline, and read what it installed.
"""
