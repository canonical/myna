# Preface

Read before adding, moving or re-pinning a model, voice or translation pair, or before touching a `*-snap/dev/download-models.sh`, `dev/stage-models.py` or `myna-models`.

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

`server/src/myna/models/data/*.json` is the one registry of every speech, text, translation, voice and diarization artifact: the id (the snap component name), family, canonical model, licence, attribution, source, the files with sha256 and size, and where each comes from. Snaps and non-snap installs read it and restate no URL or checksum. `myna-models` (`myna.models.cli`) installs from it.


# Important

- **The fetcher is the only network code.** It is Python and standard library only, under `server/`, so `client/deny.toml` stays intact and the daemon and providers cannot download. `test_the_daemon_and_providers_import_no_network_client` guards `myna.core` and `myna.server`. A Rust fetcher would have needed its own deny exception for an HTTP and TLS stack.
- **Verify before exposing.** A download enters the content-addressed cache (`$XDG_CACHE_HOME/myna/models/blobs/<sha256>`) only when it matches; an install is built in a hidden sibling directory and renamed into place only when every file matches. A mismatch deletes what was fetched and exits 1. `myna-models verify` re-hashes what is installed.
- **Installs go to `$XDG_DATA_HOME/myna/models/<id>`**, or `--prefix P` for `P/share/myna/models`, or `--dest DIR`. Snap scripts use `--dest <snap>/components --link` (hardlinks from the cache), so a staged component is byte-identical to a non-snap install of the same id.
- **Kinds.** `download` has an https URL (a `base_url` plus file names, a per-file `url`, or a pinned zip `archive` whose members are pinned too). `local` has sha256 pins and no URL (the disfluency tagger; install with `--from DIR`). `export` ships no files: it pins the checkpoint and the stamp of the graphs a snap's exporter makes from it; the export tools keep their own copies of the checkpoint pin and `test_model_pins.py` holds them to the registry.
- **Moving a pin** is a registry commit, and that commit bumps the snap version. `stamp` is written as `UPSTREAM_REVISION` beside the weights, so provenance ships with them.
- Reuse a cache that predates the registry with `myna-models adopt DIR...`: it hashes, and hardlinks only files the registry pins. Never re-download what a cache holds (slow link).
- Component manifests (`myna-text-model.json`) carry no file list; the registry does.
