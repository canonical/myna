SHELL := /bin/bash
.DEFAULT_GOAL := help

# Target naming. Component-scoped targets are `<verb>-<component>` (fmt, lint,
# test, cov, build, mutate over client / server / extension / snaps), with an
# optional third part for a sub-suite (test-client-gated). Cross-cutting steps
# that span every component keep a single word (check, test, coverage, corpus,
# exercise, deadcode). The five gates at the top are the CI jobs, one each:
# CI invokes them and nothing else, so a gate added here is a gate CI enforces
# and there is no second list in a workflow to keep in step.

# The one list to extend for a new inference backend. Everything per-snap
# below (fetch command, packaged name, snap-*/bench-* targets) is derived from
# it; only a backend that breaks the conventions needs an explicit line.
#
# TODO(charles): not the only list. dev/bench.yaml (sweep targets),
# dev/lint-packages.sh (SNAP_DIRS) and tests/spread/*/task.yaml each name the
# backends they cover; a new one has to be added there by hand, and nothing
# fails when it is forgotten. Derive them from here, or check them against it.
BACKENDS := whisper parakeet funasr nemotron indicconformer fake
# myna-text and myna-translation serve text models, and myna-piper voices, not
# speech recognition: no bench or sweep targets.
SNAPS := $(BACKENDS) text translation piper myna

# Conventions, with the exceptions stated once each:
#
# Packaged snap name is `myna-<backend>`. The directory and every target are
# keyed on the short name; the store name is what targets that talk to an
# *installed* snap (sockets, services, sweeps) need, so map it here rather
# than making the caller remember which spelling a given target wants.
SNAPNAME_fake := myna-fake-backend
SNAPNAME_myna := myna
$(foreach s,$(SNAPS),$(eval SNAPNAME_$(s) ?= myna-$(s)))

# Model fetch is the snap's own dev/download-models.sh when it has one, and
# nothing when it carries no weights (myna, fake).
$(foreach s,$(SNAPS),$(eval FETCH_$(s) ?= $(if $(wildcard $(s)-snap/dev/download-models.sh),cd $(s)-snap && ./dev/download-models.sh)))

BRANCH := $(shell git branch --show-current)

# Everything below `test`, `coverage` and `check` runs inside the canonical
# Workshop environment (.workshop/myna.yaml, .workshop/myna-shell.yaml): the
# same actions CI runs, so green here is green there.
# Each gate reports its wall time (dev/timed.sh), in CI on the job's page.
TIMED := "$(CURDIR)/dev/timed.sh"
# One at a time on this host: what fills the machine, snap builds and VMs. Not
# the suites, which run side by side and beside another checkout's.
HEAVY := python3 "$(CURDIR)/dev/checks/heavy.py" --
WS := $(TIMED) workshop run myna
WS_SHELL := $(TIMED) workshop run myna-shell
WS_NOBLE := $(TIMED) workshop run myna-noble

.PHONY: help
help: ## List targets, grouped as in this file
	@awk 'BEGIN {FS = ":.*## "} \
		/^##@ / {printf "\n\033[1m%s\033[0m\n", substr($$0, 5); next} \
		/^[a-zA-Z0-9_.%-]+:.*## / {printf "  \033[36m%-24s\033[0m %s\n", $$1, $$2}' \
		$(MAKEFILE_LIST)
	@echo
	@for s in $(SNAPS); do printf "  \033[36m%-24s\033[0m %s\n" "snap-$$s" "Build the $$s snap (fetch models, stage, snapcraft pack)"; done
	@for s in $(PUBLISHED); do printf "  \033[36m%-24s\033[0m %s\n" "publish-$$s" "Build the $$s snap, upload it with its components and release to CHANNEL"; done

##@ Gates (one per CI job; `preflight` is all of them)

.PHONY: preflight
preflight: check test-client-hermetic ## Everything CI blocks a merge on: check, then the suites, the patch gate among them
# coverage-gate runs the gated, GTK and Python suites, instrumented, so they
# are not run plain as well. The hermetic one is: `dev_lab` code and its tests
# are left out of coverage builds, and it fails in a minute. test-noble comes after it, not beside it:
# a narrow-window test there still fails on a busy machine.
	$(MAKE) -j2 coverage-gate test-extension
	$(MAKE) test-noble

.PHONY: flatpak
flatpak: ## Build the Flatpak (offline after the fetch; needs flatpak-builder); FLATPAK_ARGS=--install
	dev/flatpak-build.sh $(FLATPAK_ARGS)

.PHONY: flatpak-sources
flatpak-sources: ## Regenerate flatpak/*-sources.json from the lock files
	python3 flatpak/sources.py

.PHONY: check
CHECK_ARGS ?= --all
check: ## Static gates (CI `check` job); CHECK_ARGS='--changed|--staged|--only NAME'
	python3 dev/checks/check.py $(CHECK_ARGS)

.PHONY: test
test: test-client test-server test-extension test-noble ## Every blocking suite (CI runs test-client/test-server instrumented, in `coverage`)

# The measured suites are `test` under instrumentation, plus the use-case
# exercise and the reports built on the merged exports. The patch gate at the
# end is the only blocking part; the project-level numbers are informational.
.PHONY: coverage
coverage: cov-client cov-server cov-extension exercise deadcode cov-patch ## Coverage + dead-code report + patch gate

# What CI runs: the measured suites and the gate, none of the reports read
# only by a person, who runs `coverage` locally for those.
.PHONY: coverage-gate
#
# The Python suite runs beside the Rust one: it barely competes with the
# compile, and serially it added its whole run to CI's longest job. Its lines
# carry a [py-cov] prefix, as the two logs interleave.
coverage-gate: ## The patch gate alone over the measured suites (CI `coverage` job)
	@set -o pipefail; { $(WS) py-cov 2>&1 | sed -u 's/^/[py-cov] /'; } & py=$$!; \
	$(WS) cov --no-reports; rust=$$?; \
	wait $$py; python=$$?; \
	[ $$rust = 0 ] || echo "coverage-gate: the Rust run failed (exit $$rust): see its failures and the patch gate above" >&2; \
	[ $$python = 0 ] || echo "coverage-gate: the Python suite failed (exit $$python): its FAILED lines are the [py-cov] ones above" >&2; \
	[ $$rust = 0 ] && [ $$python = 0 ]
# One after the other even under -j: cov-patch reads what exercise exports.
	$(MAKE) exercise
	$(MAKE) cov-patch

.PHONY: spread
spread: spread-build ## Confined e2e suite in a local KVM VM (CI `spread` job; needs prebuilt snaps)
	$(HEAVY) $(TIMED) .cache/spread/spread $(SPREAD_FLAGS) qemu:ubuntu-24.04-64:tests/spread/

# Every snap in one go. Kept serial even under `make -j`: the per-snap builds
# each want the whole machine (snapcraft's build VM/container, multi-GB model
# fetches) and interleaving them thrashes rather than parallelises.
#
# Budget ~60 GiB in the LXD `default` pool for a full run, or expect to call
# `clean-build-containers` partway through - see that target for why.
.NOTPARALLEL: snaps
.PHONY: snaps
snaps: $(SNAPS:%=snap-%) ## Build every snap (all the snap-* targets), in order

##@ Format (writes) and lint (checks)

.PHONY: fmt-client
fmt-client: ## Format the Rust workspace in place (cargo fmt)
	$(WS) fmt

.PHONY: fmt-server
fmt-server: ## Format the Python tree in place (ruff format: server, dev/, tests/lib, tests/testflinger, e2e-tests/tools)
	$(WS) py-fmt

.PHONY: lint-suppressions
lint-suppressions: ## Test and audit guarded Rust/Python lint suppressions
	python3 -I -m unittest discover -s dev -p test_lint_suppressions.py
	python3 ./dev/lint_suppressions.py

.PHONY: lint-client
lint-client: ## Rust format check + clippy with warnings as errors
	@grep -qx 'RUST=$(shell sed -n 's/^channel = "\(.*\)"/\1/p' client/rust-toolchain.toml)' .workshop/rust/hooks/setup-base \
		|| { echo "client/rust-toolchain.toml and .workshop/rust/hooks/setup-base pin different toolchains" >&2; exit 1; }
	$(WS) fmt-check
	$(WS) lint

.PHONY: lint-server
lint-server: ## Python ruff check + format check + mypy strict over the package
	$(WS) py-lint
	$(WS) py-types

.PHONY: lint-client-deps
lint-client-deps: ## Unused Cargo dependencies (machete) + ban/licence policy (deny)
	$(WS) machete
	$(WS) deny

.PHONY: lint-boundary
lint-boundary: ## No snap knowledge (SNAP_*, /snap/, modelctl, snap run) in code outside the snap adapters
	python3 dev/checks/boundary.py

.PHONY: lint-clock
lint-clock: ## No timer taken straight from tokio::time in client code: myna_clock holds waits to real time
	python3 dev/checks/clock_timers.py

.PHONY: lint-default-context
lint-default-context: ## No daemon or settings-store loop on the process default main context: a keyfile backend is not thread-safe
	python3 dev/checks/default_context.py

.PHONY: lint-conflict-markers
lint-conflict-markers: ## No half-resolved merge conflict marker in a tracked text file
	python3 dev/checks/conflict_markers.py

.PHONY: lint-deb-crates
lint-deb-crates: ## The Settings deb's source package stages every crate its members depend on by path
	python3 dev/checks/deb_crates.py

.PHONY: api
api: ## Regenerate api/: the D-Bus interface, provider.env and IE115 descriptions
	python3 -I dev/gen_api.py --write
	$(WS) api

.PHONY: lint-api
lint-api: ## The committed api/ descriptions are what the code defines (`make api` fixes)
	python3 -I dev/gen_api.py
	$(WS) test --workspace --lib the_committed_interface

.PHONY: lint-kb-links
lint-kb-links: ## Every file path AGENTS.md and the .kb/ documents cite is in the tree
	python3 dev/checks/kb_links.py

.PHONY: lint-snaps
lint-snaps: ## Validate snap engine/runtime/model manifests with modelctl lint-package, and the text snaps' components
	./dev/lint-packages.sh
	./dev/gen-translation-models.py
	./dev/speech-models.py --check
	./dev/sync-components.py --check --labels client/myna-config/po/task-labels.rs --catalog client/myna-control/data/addons.json text-snap translation-snap

.PHONY: lint-shell
lint-shell: ## shellcheck every dev, snap and hook script
	$(WS) shell-lint

.PHONY: lint-workflows
lint-workflows: ## actionlint the GitHub workflows
	$(WS) workflow-lint

.PHONY: i18n
i18n: ## Regenerate the translation templates (po/*.pot for myna-desktop, myna-orchestrator, myna-config)
	$(WS) i18n

.PHONY: i18n-check
i18n-check: ## Fail if a committed .pot is stale, a source file is missing from POTFILES.in, or a .po catalog is invalid
	$(WS) i18n-check

##@ Test

# Scope a test loop, e.g.:
#   make test-client-hermetic TEST='--workspace --test dbus_trigger'
#   make test-server TEST='tests/test_contract.py -k final'
TEST ?=

.PHONY: test-client
test-client: test-client-hermetic test-client-gated test-client-ui ## Every Rust suite: hermetic + gated hardware + renderer smoke

.PHONY: test-client-hermetic
test-client-hermetic: ## cargo test over every member, no services needed, scoped by TEST (workshop: test)
	$(WS) test $(TEST)

.PHONY: test-client-gated
test-client-gated: ## Env-gated PipeWire/IBus/D-Bus suites with private services stood up (workshop: test-gated)
	$(WS) test-gated

.PHONY: test-client-ui
test-client-ui: ## HUD indicators paint under xvfb (workshop: ui-check)
	$(WS) ui-check

.PHONY: test-server
test-server: ## Python offline suite, scoped by TEST (workshop: py-test)
	$(WS) py-test $(TEST)

.PHONY: test-dev
test-dev: ## Stdlib developer-tool and check-runner self-tests (also in make check)
	@mkdir -p .cache/check-tests
	TMPDIR=$(CURDIR)/.cache/check-tests python3 -I -m unittest discover -s dev -p 'test_*.py'
	TMPDIR=$(CURDIR)/.cache/check-tests python3 -I -m unittest discover -s dev/checks -p 'test_*.py'

.PHONY: test-e2e-tools
test-e2e-tools: ## The e2e harness and edge-PPA scripts' own unit tests (test_*.py; stdlib only, no workshop)
	python3 -I -m unittest discover -s e2e-tests/tools -p 'test_*.py'
	python3 -I -m unittest discover -s myna-config-deb -p 'test_*.py'

.PHONY: test-noble
test-noble: ## Myna Settings suites on Noble's GTK and libadwaita (workshop myna-noble: config-check)
	$(WS_NOBLE) config-check

# Its own workshop, not `myna`: the Shell version a test can reach comes from
# the workshop's base, and the extension targets a newer one than the core24
# snap does. See .workshop/myna-shell.yaml.
.PHONY: test-extension
test-extension: ## GNOME Shell extension GJS contract suites (workshop myna-shell: gjs-test)
	$(WS_SHELL) gjs-test

.PHONY: test-extension-next
test-extension-next: ## The same suites against the NEXT GNOME Shell, in a throwaway LXD container (CI: non-blocking)
	extensions/myna-shell/test/next-shell.sh

##@ Coverage and mutation

.PHONY: cov-client
cov-client: ## Rust coverage: hermetic + gated suites, HTML/lcov/Cobertura (workshop: cov)
	$(WS) cov

.PHONY: cov-server
cov-server: ## Python branch coverage with per-test contexts (workshop: py-cov)
	$(WS) py-cov

.PHONY: cov-extension
cov-extension: ## GJS extension coverage (workshop: gjs-cov)
	$(WS) gjs-cov

.PHONY: corpus
corpus: ## Provision the english-speech corpus tier the exercise dictates from (idempotent)
	$(WS) corpus

# Prerequisite: cov-client and cov-server raw data on disk. dev/exercise.sh
# runs the suites itself when it is missing, so `make exercise` alone is
# correct, just slower than running after the two cov targets.
.PHONY: exercise
exercise: corpus ## Real use-cases under instrumentation, merged with the suites into per-language exports
	$(WS) exercise

# Reads the exports the three targets above leave on disk and fails loud when
# one is missing; it does not rerun them. `make coverage` is the from-scratch
# path. Stale exports are called out in the report itself.
.PHONY: deadcode
deadcode: ## Populations (test-covered / use-case-only / never-executed) + dead-code digest from the last exports
	$(WS) deadcode

# The blocking gate: 80% of changed coverable lines against COV_BASE, 5-line
# floor. Reads the merged exports `exercise` writes. Exit 2 = below threshold.
COV_BASE ?= origin/main
.PHONY: cov-patch
cov-patch: ## Patch-coverage gate on the lines this branch changes (COV_BASE=origin/main)
	$(WS) patch-cov --base $(COV_BASE)

# Mutation testing is scoped on purpose: a whole-workspace run is hours, a
# crate or a module is minutes. Use it to grade a suite you have just written
# or that a bug slipped past, not as a routine gate.
#   make mutate-client MUTATE='-p myna-orchestrator -f src/session.rs'
#   make mutate-server MUTATE='myna.core.session*'
# mutate-client runs under the same services and gates as test-client-gated
# and test-client-ui, so a mutant covered only by a gated suite is graded
# rather than surviving unseen; see the `mutants` action for the cost.
MUTATE ?=
.PHONY: mutate-client
mutate-client: ## cargo-mutants over the Rust workspace, scoped by MUTATE (cargo-mutants args)
	$(WS) mutants $(MUTATE)

# A long soak of the text steps' property tests: no panic, no output over
# twice the input, idempotence. Scale it with CASES=<per property>.
CASES ?= 20000
.PHONY: fuzz-text
fuzz-text: ## Long property-test soak over the text steps (CASES=<per property>)
	$(WS) fuzz-text $(CASES)

.PHONY: mutate-server
mutate-server: ## mutmut over the Python package, scoped by MUTATE (mutant name globs)
	$(WS) py-mutants $(MUTATE)

##@ Build

.PHONY: build-client
build-client: ## Build the Rust client workspace (release, on the host)
	cd client && cargo build --release

# One install for every packaging that is not a snap (install/install.sh holds
# the layout and the manifest `uninstall` reads). SKIP_BUILD=1 installs what
# client/target/release already holds, as a packaging that builds elsewhere
# does; FAMILIES="" leaves out the Python environments.
INSTALL_PACKAGES := -p myna-cli -p myna-desktop -p myna-hud -p myna-captions -p myna-config -p myna-text -p myna-piper -p myna-diarization

.PHONY: install-build
install-build: ## Build the release binaries `make install` installs
	cd client && cargo build --release --locked $(INSTALL_PACKAGES)

.PHONY: install
install: $(if $(SKIP_BUILD),,install-build) ## Install the whole stack under PREFIX (/usr/local) and DESTDIR; models come from myna-models
	install/install.sh install

.PHONY: uninstall
uninstall: ## Remove exactly what `make install` installed, from its manifest
	install/install.sh uninstall

# Myna Settings ships as a deb (myna-config-deb/README.md), not in the snap.
# The staged source and the built packages land in target/deb/<series>/, the
# series SERIES names or else debian/changelog's.
.PHONY: build-deb-source
build-deb-source: ## Stage the myna-config Debian source (orig tarball + tree) into target/deb/<series>
	./myna-config-deb/build-source.sh

.PHONY: build-deb
build-deb: ## Build the myna-config deb into target/deb/<series> in a clean chroot (sbuild; extra flags via SBUILD_ARGS)
	stage=$$(./myna-config-deb/build-source.sh) && cd "$$stage" && $(HEAVY) $(TIMED) sbuild --build-dir="$$(dirname "$$stage")" $(SBUILD_ARGS)

.PHONY: build-deb-native
build-deb-native: ## Build the native myna packages (myna-native-deb/) into target/deb-native/<series> in a clean chroot (sbuild; extra flags via SBUILD_ARGS)
	stage=$$(./myna-native-deb/build-source.sh | tail -1) && cd "$$stage" && $(HEAVY) $(TIMED) sbuild --build-dir="$$(dirname "$$stage")" $(SBUILD_ARGS)

# The host venv, for editors and the in-tree bench scripts. The workshop has
# its own (shadowing this one with a mount), so nothing under `test` or
# `coverage` needs this; and a snapcraft build container that mounts the tree
# does NOT shadow it, so a venv it creates breaks this one. If host `uv run`
# starts re-resolving the interpreter, `rm -rf server/.venv` and sync again.
.PHONY: venv-server
venv-server: ## Sync the host Python venv for the server (editor tooling, bench scripts)
	cd server && uv sync

# The extension is not in the snap: gnome-shell only loads extensions from the
# host's own search path, so the myna-config deb delivers it. This tarball is
# the development sideload. Its single top level directory is the UUID
# gnome-shell keys the extension on, read out of metadata.json by
# dev/stage-extension.sh, so a UUID change cannot produce a tarball that
# silently fails to load.
EXTENSION_DIR := extensions/myna-shell

.PHONY: build-extension
build-extension: ## Pack extensions/myna-shell into target/myna-shell-<version>.tar.gz for a dev sideload
	@version=$$(dev/version.sh $(EXTENSION_DIR)); \
	stage=target/extension-stage; \
	tarball=target/myna-shell-$$version.tar.gz; \
	rm -rf $$stage; \
	uuid=$$(basename $$(dev/stage-extension.sh $(EXTENSION_DIR) $$stage $$version)); \
	tar czf $$tarball -C $$stage \
		--sort=name --owner=0 --group=0 --numeric-owner \
		--mtime=@$$(git log -1 --format=%ct) $$uuid; \
	rm -rf $$stage; \
	echo; \
	echo "  $$tarball"; \
	echo; \
	echo "  sideload on the target machine over the deb's copy (the rm is what"; \
	echo "  makes it an upgrade rather than an overlay - unpacking alone leaves"; \
	echo "  files that a newer revision has deleted):"; \
	echo; \
	echo "    ext=~/.local/share/gnome-shell/extensions"; \
	echo "    rm -rf \$$ext/$$uuid"; \
	echo "    mkdir -p \$$ext && tar -xzf $$(basename $$tarball) -C \$$ext"; \
	echo "    gnome-extensions enable $$uuid"; \
	echo; \
	echo "  On Ubuntu 26.10 the Ubuntu session ignores a ~/.local copy of this"; \
	echo "  extension: use ext=/usr/share/ubuntu/gnome-shell/extensions (sudo),"; \
	echo "  and skip the enable. Then log out and back in - gnome-shell does not"; \
	echo "  hot-reload extension JS."

# The client settings store is GSettings (com.canonical.Myna.Dictation), so an
# *unpackaged* build needs the schema on the host to read or write anything -
# the snap carries its own copy and the myna-config deb installs the host's.
# Without the deb, this is that install.
.PHONY: install-schema
install-schema: ## Install the client GSettings schema on the host (needs sudo)
	sudo install -Dm644 client/data/glib-2.0/schemas/com.canonical.Myna.Dictation.gschema.xml \
		/usr/share/glib-2.0/schemas/com.canonical.Myna.Dictation.gschema.xml
	sudo glib-compile-schemas /usr/share/glib-2.0/schemas
	@echo "installed com.canonical.Myna.Dictation; read it with: GSETTINGS_BACKEND=keyfile myna-desktop --status"

# GNOME resolves a window's icon through the desktop file whose name matches
# the application id, so a build-tree run shows the fallback icon until both
# the entry and the icons exist in a data dir. This installs them for the
# current user and points Exec at the debug binary; the deb installs the same
# two files under /usr, and `make install` installs the real entry.
.PHONY: dev-desktop-entry
dev-desktop-entry: ## For a build-tree run: Settings entry + icons for this user, Exec at the debug binary (`make install` installs the real entry)
	install -Dm644 client/data/icons/hicolor/scalable/apps/com.canonical.Myna.Config.svg \
		$(HOME)/.local/share/icons/hicolor/scalable/apps/com.canonical.Myna.Config.svg
	install -Dm644 client/data/icons/hicolor/scalable/apps/com.canonical.Myna.svg \
		$(HOME)/.local/share/icons/hicolor/scalable/apps/com.canonical.Myna.svg
	sed 's|^Exec=myna-config$$|Exec=$(CURDIR)/client/target/debug/myna-config|' \
		client/myna-config/data/com.canonical.Myna.Config.desktop \
		> $(HOME)/.local/share/applications/com.canonical.Myna.Config.desktop
	sed 's|^Exec=myna-config |Exec=$(CURDIR)/client/target/debug/myna-config |' \
		client/myna-config/data/com.canonical.Myna.Transcribe.desktop \
		> $(HOME)/.local/share/applications/com.canonical.Myna.Transcribe.desktop
	-gtk4-update-icon-cache -qtf $(HOME)/.local/share/icons/hicolor
	-update-desktop-database $(HOME)/.local/share/applications
	@echo "installed com.canonical.Myna.Config; a running app picks the icon up on its next start"

# The settings app, run from the workspace. Needs `make install-schema` first:
# unpackaged, it reads the host's schema copy, not the snap's.
.PHONY: run-config
run-config: ## Launch Myna Settings (myna-config) from the workspace
	cd client && cargo run -p myna-config

##@ Snaps

# What the store carries, and where publish-<snap> releases a fresh build and
# its components.
PUBLISHED := $(filter-out fake,$(SNAPS))
CHANNEL ?= latest/edge

define snap_rule
.PHONY: snap-$(1)
snap-$(1):
	$$(HEAVY) bash -ec '($$(if $$(FETCH_$(1)),$$(FETCH_$(1)),:)); cd $(1)-snap && ./dev/prepare.sh && snapcraft pack'
endef
$(foreach s,$(SNAPS),$(eval $(call snap_rule,$(s))))

define publish_rule
.PHONY: publish-$(1)
publish-$(1): snap-$(1)
	dev/publish-snap.sh $(1)-snap $(CHANNEL)
endef
$(foreach s,$(PUBLISHED),$(eval $(call publish_rule,$(s))))

# The draft notes for the next release, from the commits since the last tag;
# trim them to the highlights the tag message carries (.kb/releasing.md).
.PHONY: release-notes
release-notes: ## Draft release notes from the commits since the last tag
	dev/release-notes.sh

##@ Benchmark

.PHONY: build-bench
build-bench: ## Build the standalone myna-bench.pyz zipapp (what testers download; every bench-* runs it)
	./dev/build-bench.sh

# BENCH_LABEL_SUFFIX=<name> tags every label <snap>+<name> so two builds of
# one snap can share results/bench.jsonl (the summary dedups by label).
BENCH_LABEL_SUFFIX ?=
BENCH_LABEL_ARGS = $(if $(BENCH_LABEL_SUFFIX),--label-suffix $(BENCH_LABEL_SUFFIX))

# Every bench target below runs myna-bench.pyz, the artefact testers download,
# not a second path into the same package. Running it here is what keeps the two
# honest: a zipapp nobody uses until a tester does is a zipapp that breaks in
# front of a tester. dev/bench.yaml is the same shape as the bench.yaml they
# write; only the artefact paths differ (globs into this tree).
#
# It also takes the venv out of the sudo path. `sudo .venv/bin/python` left
# root-owned __pycache__ dirs behind that broke every later `uv run`; the zipapp
# is self-contained (websockets, psutil, pyyaml vendored) and writes nothing here.
# Its `summarize` intervals need the host's python3-numpy: bench-aggregate and
# bench-merge stop with that hint without it (BENCH_CI=--no-ci skips them).
BENCH_CI ?=
BENCH_PYZ = myna-bench.pyz
BENCH = python3 $(BENCH_PYZ)
BENCH_ROOT = sudo python3 $(BENCH_PYZ)
BENCH_CONFIG = dev/bench.yaml

.PHONY: bench-check
bench-check: build-bench ## Report whether this machine is fit to benchmark on (governor, load, competing servers)
	$(BENCH) check --sweep

.PHONY: bench-plan
bench-plan: build-bench ## Print the sweep matrix without installing anything (no root)
	$(BENCH) plan --config $(BENCH_CONFIG) $(BENCH_LABEL_ARGS)

# Installs and purges real snaps as root (snap remove --purge between
# targets): this modifies system state, run it yourself when ready.
.PHONY: bench-run
bench-run: build-bench bench-corpus ## Full snap matrix sweep (sudo: installs/removes snaps); writes results/bench.jsonl
	$(BENCH_ROOT) run --config $(BENCH_CONFIG) $(BENCH_LABEL_ARGS)

# --keep-results: unlike bench-run (a full sweep, meant to start clean),
# bench-run-<snap> exists to be called once per snap across separate
# invocations to build up one comparison. The runner resets results/bench.jsonl
# on every run by default, which would make each scoped run erase the last.
# Safe to re-run the same snap too: the summary dedups by (label, clip),
# newest wins.
bench-run-%: build-bench bench-corpus ## Sweep scoped to one snap (bench-run-<snap>, e.g. bench-run-whisper)
	$(BENCH_ROOT) run --config $(BENCH_CONFIG) --only $(SNAPNAME_$*) --keep-results $(BENCH_LABEL_ARGS)

.PHONY: bench-aggregate
bench-aggregate: build-bench ## Re-print the comparison table from the last sweep
	$(BENCH) summarize --by-category --in results/bench.jsonl $(BENCH_CI)

# Fold a submission back in. The leaderboard is one tracked file; re-running a
# machine replaces that machine's rows rather than doubling them.
.PHONY: bench-merge
bench-merge: build-bench ## Merge submissions into the leaderboard (make bench-merge SUBMISSIONS="a.jsonl b.jsonl")
	$(BENCH) merge $(SUBMISSIONS) --leaderboard results/leaderboard.jsonl
	$(BENCH) summarize --in results/leaderboard.jsonl $(BENCH_CI)

# A whole LibriSpeech chapter concatenated in reading order (real speech, not
# synthetic), category "long-form": the per-utterance tiers are all a few
# seconds each and never exercise rolling-window/buffer invariants a
# streaming adapter only hits minutes into a session.
#
# bench-corpus regenerates dev/bench.yaml's own manifest (manifest-balanced.json,
# same -n 80 --select balanced that produced the committed-shape tier) with the
# long-form clip folded in as one more entry, so `make bench-run` sweeps it
# automatically. bench-corpus-long is the standalone single-clip manifest for
# ad hoc bench-long-<snap> runs against one already-running snap.
.PHONY: bench-corpus
bench-corpus: build-bench ## Regenerate the sweep's corpus (manifest-balanced.json) with the long-form clip included
	$(BENCH) download-corpus --out corpus/english --cache .cache/librispeech \
		-n 80 --select balanced --manifest-name manifest-balanced.json --long-form-minutes 5

.PHONY: bench-corpus-long
bench-corpus-long: build-bench ## (Re)generate a standalone ~5min long-form clip (corpus/english/manifest-long.json)
	$(BENCH) download-corpus --out corpus/english --cache .cache/librispeech \
		-n 0 --manifest-name manifest-long.json --long-form-minutes 5

# e.g. `make bench-long-whisper`: assumes the snap is already installed and
# its server started (this only scores its socket, it does not install/purge
# like bench-run does). --realtime: a long clip fed flat out can outrun a
# backend's websocket keepalive, which reads as a 100% WER model failure.
bench-long-%: build-bench ## Run the long-form clip against an already-running <snap> (bench-long-<snap>)
	$(BENCH) bench --realtime \
		--socket /var/snap/$(SNAPNAME_$*)/common/share/provider/myna.sock \
		--manifest corpus/english/manifest-long.json \
		--out results/bench.jsonl --label $(SNAPNAME_$*)/long-form

# On the host, not the workshop: the weights live in ~/.cache/myna. Lift the
# shell's cgroup memory cap first (server/.kb/benchmarking.md).
KEYWORD_LABEL ?= parakeet
KEYWORD_SERVER_ARGS ?=
.PHONY: bench-keywords
bench-keywords: ## Keyword recall and false hits, sent vs not, against an in-tree parakeet server
	./dev/keyword-eval.sh $(KEYWORD_LABEL) -- $(KEYWORD_SERVER_ARGS)

# chug only: the tree's Parakeet server in its own cgroup, three journeys
# (streaming, batch, file) through myna-bench, latency plus CPU seconds,
# instructions and context switches per audio second, against
# dev/perf-baseline-chug.json (server/.kb/benchmarking.md). Governor
# performance first: `make bench-check` prints the command.
PERF_GATE_ARGS ?=
.PHONY: perf-gate
perf-gate: ## Performance gate on chug: backend and built-client journeys against dev/perf-baseline-chug.json
	@test -f corpus/perf-src/manifest.json || uv run --project server --isolated --no-dev --extra benchmarker \
		python -m myna.benchmarker download-corpus --preset fleurs-test:en_us --out corpus/perf-src
	uv run --project server --isolated --no-dev --extra parakeet --extra benchmarker python dev/perf_gate.py $(PERF_GATE_ARGS)

# A dictation soak on chug (dev/soak.py): a recorded clip every 20 s through the
# built daemon and one backend, every process sampled each minute, the drift
# judged at the end. Wrap it in the gate's lock so nothing else measures beside it:
#   flock -s ~/perf-gate.lock make soak SOAK_ARGS='--engine parakeet --hours 4 --out results/soak/parakeet'
# Run `make perf-gate` once first: it derives the clips from the FLEURS corpus.
SOAK_ARGS ?=
.PHONY: soak
soak: ## Hours of dictation through the daemon and one backend, sampling growth, on chug (SOAK_ARGS)
	uv run --project server --isolated --no-dev --extra parakeet --extra whisper --extra benchmarker python dev/soak.py $(SOAK_ARGS)

# One perf-gate journey with the region profiler on (.kb/profiling.md): the
# daemon is built with its `profile` feature into a target dir of its own, so
# the gate's release binaries stay as shipped. Zone files and the per-stage
# tables land in results/profile/<journey>-<time>/.
JOURNEY ?= dictation-streaming
.PHONY: profile
profile: ## Per-stage timings of one perf-gate journey on chug: make profile JOURNEY=dictation-streaming
	@test -f corpus/perf-src/manifest.json || uv run --project server --isolated --no-dev --extra benchmarker \
		python -m myna.benchmarker download-corpus --preset fleurs-test:en_us --out corpus/perf-src
	cd client && export CARGO_TARGET_DIR=$(CURDIR)/client/target-profile && cargo build --release -q -p myna-cli \
		&& cargo build --release -q -p myna-desktop --features profile
	@dir=results/profile/$(JOURNEY)-$$(date +%Y%m%d-%H%M%S); mkdir -p $$dir/zones && \
	MYNA_PROFILE_DIR=$(CURDIR)/$$dir/zones uv run --project server --isolated --no-dev --extra parakeet --extra benchmarker \
		python dev/perf_gate.py --journeys $(JOURNEY) --bin-dir client/target-profile/release \
		--history $$dir/history.jsonl --keep-logs $$dir/logs --no-baseline-check $(PERF_GATE_ARGS); \
	python3 dev/profile_report.py $$dir/zones | tee $$dir/table.txt; echo "captures: $$dir"

# FLEURS clips of each installed backend's recommended languages, over its own
# socket, gated per snap, model and language by dev/accuracy-ceilings.yaml. A few
# minutes, no root; a backend that is not installed is skipped.
.PHONY: accuracy
accuracy: build-bench ## WER/CER gate on the installed speech backends (dev/accuracy-ceilings.yaml)
	python3 dev/accuracy.py --bench "$(BENCH)"

# Charles' own voice: each case of the private charlie-evals corpus
# ($MYNA_CHARLIE_EVALS, default ~/myna-charlie-evals) on every speech backend
# installed here. SKIPPED, not passed, without the corpus.
.PHONY: charlie-evals
charlie-evals: ## Golden cases of Charles' voice on the installed backends (server/.kb/charlie-evals.md)
	python3 dev/charlie_evals.py run

##@ Desktop e2e and lab hardware (CI `e2e` and `testflinger` workflows)

# Myna Settings driven through AT-SPI on a fresh GNOME or Xubuntu desktop LXD VM. The
# first run provisions the VM (cloud image, desktop, edge snaps, snapshots);
# later runs restore a snapshot per suite. See e2e-tests/AGENTS.md. The
# dictation suite also needs the fake backend snap: `make snap-fake` first.
# E2E_VM_MEMORY (default 6GiB, what CI gives the guest) sizes the VM, e.g.
# `make e2e E2E_VM_MEMORY=4GiB` on a laptop; E2E_MYNA_SNAP=PATH tests the
# snap `make snap-myna` built instead of the store's edge one.
E2E_RELEASE ?= noble
E2E_DESKTOP ?= gnome
SUITES ?=
E2E_ARGS ?=

.PHONY: e2e
e2e: ## Settings and dictation suites in an LXD desktop VM (E2E_RELEASE=noble, E2E_DESKTOP=gnome|xubuntu, SUITES=all, E2E_VM_MEMORY=6GiB, E2E_PROVISION=0 when the image is imported)
	$(HEAVY) bash -ec '[ "$$4" = 0 ] || "$$1" e2e-tests/vm/provision.sh --release "$$2" --desktop "$$3"; e2e-tests/run-suite.sh --release "$$2" --desktop "$$3" "$${@:5}"' -- $(TIMED) "$(E2E_RELEASE)" "$(E2E_DESKTOP)" "$(E2E_PROVISION)" $(E2E_ARGS) $(SUITES)

.PHONY: e2e-refresh e2e-matrix
e2e-refresh: ## Update every provisioned e2e VM (apt, snaps, stages replayed beside, swapped last), leave them stopped (E2E_JOBS=5)
	$(HEAVY) e2e-tests/vm/refresh.sh --jobs $(or $(E2E_JOBS),5)

e2e-matrix: ## Suites across every provisioned e2e VM, VMs stopped after (SUITES=all, E2E_JOBS=5)
	$(HEAVY) e2e-tests/run-matrix.sh --jobs $(or $(E2E_JOBS),5) $(SUITES)

# A copy of the e2e VM running this tree's snap and deb, to try by hand; the
# e2e VMs are untouched. See dev/try-desktop.sh --help and e2e-tests/README.md.
DESKTOP ?= xubuntu
RELEASE ?= noble
ACTION ?= up

.PHONY: try-desktop
try-desktop: ## A desktop VM running HEAD (DESKTOP=xubuntu|gnome|kde RELEASE=noble|resolute|stonking ACTION=up|update|console|reset|down|delete|status|onboard, TRY_ARGS="--ppa --snap FILE --onboard")
	dev/try-desktop.sh --desktop $(DESKTOP) --release $(RELEASE) $(TRY_ARGS) $(ACTION)

# A desktop VM with no Myna in it (on chug, like onboard): install by hand, then
# reset to blank or keep the state. See dev/try-desktop.sh --help.
VM_TRY = dev/try-desktop.sh --desktop $(DESKTOP) --release $(RELEASE) --blank

.PHONY: vm vm-reset vm-keep vm-list vm-console vm-delete
vm: ## A blank desktop VM (no Myna) on your screen (DESKTOP=xubuntu|gnome|kde RELEASE=noble|resolute|stonking)
	$(VM_TRY) blank
	$(VM_TRY) console
vm-reset: ## Take the blank VM back to blank, or to a kept state (NAME=x)
	$(VM_TRY) reset $(NAME)
	$(VM_TRY) console
vm-keep: ## Save the blank VM's current state (NAME=x required); vm-reset NAME=x returns to it
	$(VM_TRY) keep $(or $(NAME),$(error NAME=<state> is required))
vm-list: ## The blank VM and its kept states
	$(VM_TRY) list
vm-console: ## Open the blank VM's desktop
	$(VM_TRY) console
vm-delete: ## Remove the blank VM (NAME=x removes one kept state instead)
	$(VM_TRY) delete $(NAME)

.PHONY: dev-up dev-down dev-up-smoke
dev-up: ## The tree's daemon + Settings on this session in place of the snap daemon (ARGS="--backend fake"); see dev/dev-up.sh
	dev/dev-up.sh up $(ARGS)

dev-up-smoke: ## Dictate a clip through dev-up's tree daemon and backend into a private GTK field
	dev/gated-tests.sh dev/dev-up-smoke.sh

dev-down: ## Stop what dev-up started; restore the snap daemon and the IBus engine
	dev/dev-up.sh down

TESTFLINGER_SUITE ?= accuracy

.PHONY: testflinger
testflinger: ## latest/edge/main snaps on a lab machine at pushed HEAD (TESTFLINGER_QUEUE=<queue>, TESTFLINGER_SUITE=accuracy|continuity|npu)
	tests/testflinger/submit.sh $(TESTFLINGER_QUEUE) $(TESTFLINGER_SUITE)

##@ Spread (local, confined e2e; needs /dev/kvm)

# Prebuilt snaps must exist first: `make snap-myna snap-fake snap-whisper`.
# The first run primes the qemu image (~1 GB) and builds spread at the commit
# pinned in .github/workflows/spread.yml, same as CI. SPREAD_FLAGS=-debug
# keeps the VM around after a failure.
SPREAD_FLAGS ?=

.PHONY: spread-image
spread-image: ## Prime the qemu image for local spread runs (one-time, ~1 GB)
	$(HEAVY) ./dev/spread-image.sh

.PHONY: spread-build
spread-build: spread-image ## Build spread at the pinned commit (input to every spread run)
	$(HEAVY) ./dev/spread-build.sh

# One suite by its directory name under tests/spread/: adapter-smoke (real
# whisper snap, batch + streaming), confined-e2e (fake backend), control-socket
# (client snap, network-bind seccomp bind(2)), nss-only-user (client snap, IBus
# for an account outside /etc/passwd), user-daemon-session (real snaps, the
# user daemon's session).
spread-%: spread-build ## Run one suite: spread-<dir under tests/spread>, e.g. spread-confined-e2e
	$(HEAVY) $(TIMED) .cache/spread/spread $(SPREAD_FLAGS) qemu:ubuntu-24.04-64:tests/spread/$*

##@ Remote CI (GitHub Actions, current branch)

.PHONY: ci
ci: ## Trigger the CI workflow on GitHub for the current branch
	gh workflow run ci.yml --ref $(BRANCH)

ci-%: ## Trigger another workflow: ci-spread, ci-e2e, ci-audit (.github/workflows/<name>.yml)
	gh workflow run $*.yml --ref $(BRANCH)

.PHONY: ci-watch
ci-watch: ## Watch the most recent GitHub Actions run on the current branch
	gh run watch $$(gh run list --branch $(BRANCH) --limit 1 --json databaseId --jq '.[0].databaseId')

.PHONY: audit
audit: ## Advisory audits, cargo audit + pip-audit (CI `audit` workflow, weekly)
	$(WS) audit

##@ Escape hatch

# Any workshop action not wrapped above, e.g. `make workshop-shell-version-probe`.
# See .workshop/myna.yaml. Anything CI calls gets a named target instead.
workshop-%: ## Run any workshop action directly (workshop-<action>)
	$(WS) $*

##@ Clean

.PHONY: clean-snaps
clean-snaps: ## Remove built snap/component artifacts and staged wheels/models
	rm -rf */wheels
	rm -f */*.snap */*.comp
	rm -rf */components/model-*

# snapcraft keeps one LXD build container per *project directory*, forever, and
# never reclaims them. Nine snaps is nine containers; two checkouts is
# eighteen. They live in the `default` storage pool, which is a fixed-size ZFS
# image shared with any long-lived dev containers, so a full `make snaps` can
# fill it - after which every build fails in about three seconds with
# `No space left on device` or `saving config file for the container failed`,
# neither of which names the real cause.
#
# The containers are caches: snapcraft recreates one on demand, paying only the
# copy from the base instance (which this deliberately keeps). Reclaim ours by
# the project-directory inode snapcraft names them after, so a parallel
# checkout's containers - and every non-snapcraft container - are left alone.
.PHONY: clean-build-containers
clean-build-containers: ## Delete this checkout's snapcraft LXD build containers (they are caches)
	@for d in $(SNAPS); do \
		inode=$$(stat -c '%i' "$$d-snap" 2>/dev/null) || continue; \
		name=$$(lxc list --project snapcraft -c n --format csv 2>/dev/null | grep -- "-$$inode$$") || continue; \
		echo "reclaiming $$name"; \
		lxc stop --project snapcraft -f "$$name" >/dev/null 2>&1 || true; \
		lxc delete --project snapcraft -f "$$name" || true; \
	done
	@lxc storage info default 2>/dev/null | grep -E 'space used|total space' || true

.PHONY: clean-coverage
clean-coverage: ## Remove every coverage, exercise and mutation output
	rm -rf client/target/coverage .coverage-work
	rm -rf server/htmlcov server/coverage-*.xml server/.coverage server/.coverage.* server/mutants
	rm -rf extensions/myna-shell/target/coverage client/mutants.out

.PHONY: clean
clean: clean-snaps clean-coverage ## clean-snaps + clean-coverage + Rust build, bench zipapp and extension tarball
	rm -rf client/target
	rm -f $(BENCH_PYZ)
	rm -rf target/extension-stage target/myna-shell-*.tar.gz
