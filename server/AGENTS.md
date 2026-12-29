# Preface

Read this file before changing the Python server, inference adapters, testbed, benchmarker, or inference snap packaging.

Read the top-level `.kb/agents.md` file before continuing below.

# Overview

The server project exposes model adapters through one session contract and also provides the offline evaluation and benchmark tooling. Production deployments package the same server code and model-specific extras into inference snaps.

# Important

- Verify with `make lint-server test-server` (add `make mutate-server MUTATE='<module glob>*'` for a suite whose strength is in doubt); the repository-wide rules are in the root `.kb/verification.md`. Tests that read the repository outside `server/` carry the `repo_tree` marker.

# Directory

- `src/myna/core/` - Session, event, audio, capability, and transport contract.
- `src/myna/server/` - Server process and adapter loading.
- `src/myna/models/` - The sha256-pinned model registry (`data/*.json`) and `myna-models`, the fetcher that installs it. The only Myna code that uses the network.
- `src/myna/testbed/` - Candidate adapters, corpus handling, metrics, and harnesses.
- `src/myna/benchmarker/` - Reproducible benchmark planning, execution, and reporting.
- `tests/` - Contract, adapter, packaging, and benchmark tests. Shared test-only helpers live in `tests/_*.py`, importable by bare name from any subdirectory; code without a production caller belongs there, not in `src/`.
- `fixtures/` - Generated synthetic fixtures for plumbing tests, not accuracy claims.

# Documents

- `.kb/model-registry.md` - The model registry, `myna-models`, and how snaps and non-snap installs share one set of verified weights.
- `.kb/backend-configuration.md` - Provisioning, persistent configuration, and session-parameter boundaries.
- `.kb/inference-packaging.md` - Shared inference snap structure and packaging invariants.
- `.kb/inference-snap-architecture.md` - Common inference snap control and serving paths.
- `.kb/benchmarking.md` - Safe benchmark workflow and result interpretation.
- `.kb/charlie-evals.md` - Charles' private voice regression cases: adding, running, known failures, privacy.
- `.kb/backend-facts.md` - One table per backend: model, streaming, language reporting, idle unload, known losses.
- `.kb/model-evaluation.md` - Change-evaluation rules and durable model findings (Parakeet, Whisper, FunASR, Nemotron, IndicConformer, keyword biasing/correction).
- `.kb/language-guard.md` - Parakeet's language guard: the Whisper detector, the rest schedule, the encoder-frame probe that spares it, and the evidence order.
