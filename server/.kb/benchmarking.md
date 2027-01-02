# Preface

Read when running, extending, or interpreting Myna benchmarks. Benchmark runs install and purge snaps; never run them on a machine whose Myna installation must be preserved.

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

`myna.benchmarker` is the single benchmark implementation. `make bench-*` runs the same standalone `myna-bench.pyz` distributed to external test machines so local and remote semantics match.


# Important

- Run `make bench-check` and `make bench-plan` before any sweep. `bench-check` (`myna.benchmarker.guard`) refuses capped cgroup memory limits, wrong CPU governor, mixed core types, competing snap services, or CPU-busy external `myna.server` processes (never kill another session's servers; wait or mark provisional).
- `make bench-run` uses `sudo`, installs snap artifacts, and purges them afterwards.
- Use real corpora for accuracy; synthetic fixtures test plumbing and latency only. Compare rows only with matching `corpus_id` and normalizer versions.
- Treat `USABILITY_FAIL` as a product result, not a transient failure. Explicit engine requests must fail rather than fall back.
- **Normalization** - Primary `myna.testbed.metrics.normalize` (v2): NFKC + casefold, fold typographic apostrophes (U+2019/2018/02BC) to ASCII `'`, keep intra-word apostrophes and combining marks (required for Indic scripts), strip punctuation (matching NVIDIA FLEURS cards). Secondary `wer_whisper_norm`/`cer_whisper_norm` (`WERw%`/`CERw%`, vendored from `openai/whisper` v20250625) enables Open ASR Leaderboard comparison for English (meaningless for Indic scripts because Whisper's `BasicTextNormalizer` drops combining marks). Both versions are stamped per row and mixed versions are refused.
- **Statistics** - `summarize` computes 95% percentile-bootstrap CIs (10,000 resamples, seed 0, clustered by clip so repeats draw together; needs `python3-numpy`, skip with `--no-ci`). Bundled 40-clip FLEURS subsets have ~2-4 pp WER CI half-width; use full splits for published comparisons. `p95` requires >=60 timed clips and `p99` >=300 (else `n too small`). `RTFx` is total audio / total processing time (batch size 1); `speed` is `1 / median(RTF)`; realtime-paced rows are excluded from both. `rep CV%` measures within-clip finalize latency variance across repeats.
- **Comparison** - Always use `compare A B` (paired bootstrap over shared clips, same corpus and normalizer version) rather than eyeballing overlapping CIs.


# Architecture

The snap sweep is separated by responsibility: `_sweep_config` validates YAML and config points, `_snap_artifacts` reads packed artifacts and probes tools, `_snap_target` owns the install/configure/purge lifecycle, `_sweep` records individual cells and telemetry, `_plan` predicts the read-only matrix, and `_run` orchestrates execution and failure isolation. Tests patch the module owning a dependency, not a former import through `_run`.

## Workflows

Local sweep:

```shell
make bench-check && make bench-plan && make bench-corpus
make bench-run-whisper && make bench-aggregate
```

Installed-backend accuracy gate (~2 min on chug, no root, nothing downloaded that the FLEURS cache holds):

```shell
make accuracy
```

`dev/accuracy.py` sends the first ten FLEURS clips of each recommended language to every installed backend's own socket, in the mode its daemon runs, and gates the error rate by `dev/accuracy-ceilings.yaml` (baseline plus the larger of 1.5 points and 10%, per snap, model and language). A breach names the row, the language and the worst clips. A backend that is not installed is skipped and a model without a baseline is reported, not gated. After a model or engine change, re-measure on chug (five runs) and edit the baseline in the same commit.

Performance gate (chug only, about 45 minutes, no root beyond the governor):

```shell
for g in /sys/devices/system/cpu/cpu*/cpufreq/scaling_governor; do echo performance | sudo tee $g; done
make perf-gate                      # judge this tree against dev/perf-baseline-chug.json
make perf-gate PERF_GATE_ARGS=--update-baseline    # on a build known good, then commit the file
make perf-gate PERF_GATE_ARGS='--tree ../other-checkout'   # measure another checkout's server
```

`dev/perf_gate.py` starts the tree's Parakeet server (the shipped adapter and language guard) in its own systemd scope and sweeps 20 fixed FLEURS en_us clips through `myna-bench bench`, three repeats: streaming (realtime pace), `streaming-long` (one 30 s utterance at realtime pace: the final decode of a long open window, which the 9 s clips hide), batch (flat out) and file transcription (one 5 minute clip flat out). Beside latency it records what does not wobble: CPU seconds per audio second (the scope's cpu.stat), instructions (`perf stat`) and voluntary context switches per audio second (the blocking waits, read from `/proc`; the total, which preemption by other load moves by up to 2x between identical runs, is recorded but not judged) and anonymous memory (`anon_peak_mb`: the server scope's anon, polled every 0.1 s, as each journey's peak on a server that has run the journeys before it: the peak restarts at the start of each journey, but the heap an earlier journey left behind counts, as it does for a user's long-lived server, so a row reads only in its place in the sequence and never against a solo run on a fresh server). A metric above its baseline by more than its threshold (instructions and CPU +10%, latency +20%, p95 +30%, memory +15%, voluntary switches +15%) is red and named with journey and numbers. Instructions repeat within about 1%, CPU seconds within 3%; latency is the noisy one, so read a latency-only red with the proxies. The preflight is `make bench-check`: on a busy or powersave machine the gate refuses (exit 3) instead of judging. Every run is appended to `results/perf-history.jsonl` and `results/perf-trend.html`. The baseline is the machine's own: re-measure it, in the same commit, after a change that is meant to move these numbers. Three more journeys run the built client (release `myna` and `myna-desktop`, built when absent, or `--bin-dir`): `dictation-streaming` and `dictation-batch` start the tree's daemon in a scope of its own inside `dev/gated-tests.sh`'s private bus, PipeWire graph with a virtual microphone and IBus (`dev/perf_session.py`), play a 30 s clip into the microphone in real time between two `myna-desktop --toggle`, and take the latency from the stop toggle to the last change of a focused GTK field; `transcribe` runs `myna transcribe` on the 5 minute clip. The daemon's or CLI's CPU, instructions (`perf stat`) and peak memory are judged as `client_*` beside the backend's, and the dictation journeys also judge the daemon's voluntary switches per audio second (+15%; the baseline has it for `dictation-streaming` only until the batch journey is re-measured). Sessions run on the backend's own server mode, so the daemon's latency is the backend's plus what the client adds. The baseline and every history row record the language guard they were measured with (directory name and a hash of its files): a run whose guard differs from the baseline's is refused (exit 3, "not code drift"), so re-exporting the detector means re-measuring the baseline. On a host with two L3 domains (chug's 7950X3D) `main()` pins the whole gate tree to the smaller one and the baseline records the pin; a run on another pin is refused. History before 2026-12-31 was unpinned, with server rows 9-32% dearer (batch CPU 0.142 against 0.097 seconds per audio second), so never compare across the pin. A red names the first bad range, the last green revision of the same host in the history up to the red one, and `--result FILE` writes the verdict as JSON. `dev/perf-nightly/` runs the gate every night at 04:14 on chug, after the hourly backup's window and before the 05:00 one (`install.sh` sets up the systemd user timer): it fetches main over https into `~/myna-perf-nightly/tree`, builds the release client under the shared `~/perf-gate.lock`, measures under the exclusive lock with the governor on performance (restored after, retried while the preflight finds the machine busy), samples for any process outside its own tree over 10% CPU, or any myna process that is not an installed snap, while it runs and throws away and redoes a run that saw one (three tries; a nightly is never red from load, it is refused as not judged), and leaves `~/myna-perf-nightly/results/latest.json`, which the coordinator's nightly.py report reads over ssh as one more row: red for a breach (journey, metric, first bad range), a refused or broken run, or a result older than 36 hours. The policy is to run it before landing any batch that touches `server/`, the client's audio or orchestrator, or the backend snaps, and after the nightly.

Bisecting a client regression (`client_cpu_s_per_audio_s` or `client_voluntary_switches_per_audio_s` up): first bisect with the `dictation-streaming` journey alone (`--journeys dictation-streaming`, the same guard, the exclusive lock, a redo when another process took over 40% CPU), then break the culprit's and its parent's switches down per thread. In `dev/perf_session.py`'s `session()`, read `/proc/<daemon pid>/task/*/comm` and `status` (`voluntary_ctxt_switches`, `nonvoluntary_ctxt_switches`) right before the start toggle and right after `dperf.stop()`, subtract, sum by thread name and divide by the sessions' audio seconds; leave the warm-up session out. The thread names say who woke: `tokio-rt-worker` is the runtime, `myna-clock` the leap-proof backstop thread, `myna-sound` and `myna-pw-nodes` capture. This is how the +21% of a47381571 (a `spawn_blocking` sleep per 50 ms) and then 17 wakeups a second of the clock thread (it was woken for every backstop registered) were found. A total that rises with no one thread rising is preemption, not a regression. A crate that owns a thread proves its wakeups with a test in a process of its own that reads that thread's `voluntary_ctxt_switches` (`client/myna-clock/tests/wakes.rs`), since the counter is per thread and the other tests of a shared binary move it.

Soak (chug only, hours): `flock -s ~/perf-gate.lock make soak SOAK_ARGS='--engine parakeet --hours 4 --out results/soak/parakeet'` (`--engine whisper` needs `--model` a CTranslate2 directory). `dev/soak.py` runs the dictation journey's rig (`dev/perf_session.py --soak-seconds`) with one recorded clip every 20 s instead of a fixed repeat count, rotating the perf corpus's clips that are under 11 s and above the streaming decoders' -48 dBFS speech floor, and `dev/soak_sample.py` records memory, descriptors, threads and sockets of every process of the private session once a minute to `samples.jsonl` (`sessions.jsonl` has each dictation's stop-to-text latency and text length). `dev/soak_report.py` compares each process's median over the last 30 minutes with the 30 minutes after a 30 minute warm-up and flags drift over 5%. Run `make perf-gate` once first: the soak reads the clips it derives under `~/.cache/myna/perf-gate/`.

Keyword biasing loop (~2 min on CPU against in-tree server, host-staged because workshop lacks cached weights):

```shell
CG=/sys/fs/cgroup$(awk -F: '{print $3}' /proc/self/cgroup); echo max > $CG/memory.high
make bench-keywords KEYWORD_LABEL=<change> [KEYWORD_SERVER_ARGS=--streaming]
```

`dev/keyword-eval.sh` sweeps the frozen `keywords-dev-clean.json` tier (284 dev-clean clips, 196 missed keywords / 327 occurrences, 3 distractors/clip = 852 total) off and on, reporting `KW rec%` (recall), `KW Aa%` (as-written case), and `KW FH%` (distractor false hits). Use `bench --keyword-list` to send one fixed stress list to every clip.

Remote machine: build `myna-bench.pyz` (`make build-bench`), copy with `.snap`/`.comp` artifacts and a config from `dev/bench.yaml.example`, then run `download-corpus`, `check --sweep`, `plan`, `sudo ... run`, and `summarize --by-category`. Merge submissions with `make bench-merge SUBMISSIONS="..."`.

## Corpora

- **Publication presets (`--preset`)** - Full splits (`librispeech-test-clean`, `librispeech-test-other`, `fleurs-test:<locale>`) with no noise/long-form variants; cached under `~/.cache/myna/corpus-src` with sha256 verification. Sweep one corpus per `--out` using `dev/bench-publication.yaml`. AMI/Earnings-22/VoxPopuli await licence review; TED-LIUM 3 is excluded (CC-BY-NC-ND).
- **Smoke preset (`--preset fleurs-smoke` / `fleurs-smoke:<locale>`)** - First 10 test clips each of en, de, fr, es, it, ru, zh, ja, ko, hi. Feeds the nightly Testflinger gate (`tests/testflinger/accuracy.sh`, pinned `fleurs-smoke-v1` asset) with `summarize --gate <yaml>` enforcing per-snap/language WER/CER ceilings and per-hostname finalize latency ceilings (streaming rows must be `@realtime`). Single-locale `fleurs-smoke:hi_in` smokes `myna-indicconformer`.
- **Lab queues** - `tests/testflinger/submit.sh` takes a comma separated queue list (arm64: papat, then kopter) and checks each queue's agents before submitting: all reserved or offline skips it at once, busy waits `BUSY_WAIT_SECS` (10 min), the whole search is capped at `TOTAL_LIMIT_SECS` (15 min) and fails naming each machine's state. A single queue keeps `WAIT_LIMIT_SECS` (90 min) because a sibling suite of ours can hold it. A job that fails provisioning moves to the next queue; `poll` is stopped once `status` says complete or cancelled. Each machine needs its own hostname block in `ceilings.yaml`. `server/tests/test_testflinger_submit.py` drives it with a stub `testflinger-cli`.
- **NPU gate** - `tests/testflinger/npu.sh` runs the same tier through `myna-whisper`'s `amd-npu` engine on lab XDNA2 machines, gated by `npu-ceilings.yaml` (error rates only). `npu-prepare.sh` takes NPU firmware from `noble-proposed` and reboots (LP: #2170403).

## Provenance, events, telemetry, and pacing

- **Provenance** - Rows are keyed by `(machine, label)` and carry `schema_version`, artifacts (sha3-384, snap version/revision, components), harness version/sha256, OS/CPU/GPU state, effective settings, and `served_runtime` (re-read after clips so imported library versions populate).
- **Event log (`<out>-events.jsonl.gz`)** - Always-on per-clip stream of server events and audio-feed timestamps (~195 KB per 83-clip cell) so new latency metrics can be computed offline without rerunning.
- **Resource telemetry (`<out>-resources.jsonl`, `--no-resources` to disable)** - 1 Hz niced sampler (`_telemetry`) recording CPU freq/temp/RAPL energy, server RSS/VRAM, and per-GPU clocks/temp/power/enforced limit/thermal margin/utilisation/throttle mask via `nvidia-smi -lms`. Unknown energy stays `null` (never 0 J). GPU throttling counts `sw_power_cap`/`sw_thermal` only on busy samples corroborated by >=90% enforced power limit or <=5 C thermal margin (laptop GPUs assert both bits at idle); `hw_*` bits count as reported.
- **Repeats and pacing** - `warmup_clips` runs unmeasured, then `repeats` full passes shuffled deterministically by `random.Random(f"{seed}/{repeat}")`. `pace: [max, realtime]` adds `@realtime` cells for streaming (chunks paced monotonically via `testbed.sources.paced`; starved rows keep WER but drop finalize latency).

## Parquet export

`export --parquet <dir> --in results.jsonl` writes each cell as three ai-inference-benchmark (AIB) Parquet files (`<unit>.parquet` summary, `<unit>.samples.parquet` per-clip runs, `<unit>.load.parquet` telemetry trace). `unit_id` is the 16-hex sha256 of sorted-key JSON over label, artifacts, engine, models, mode, pace, settings, `corpus_id`, normalizer versions, schedule, and environment digest (unlike AIB, machine/harness changes mint a new unit); `campaign_id` hashes sorted unit ids. Carries `_parquet.EXPORT_SCHEMA_VERSION` (1) alongside `results_schema_version`. Requires optional `pyarrow` (`python3-pyarrow` on 26.04+ or venv). Preserves AIB column names for shared fields (`unit_id`, `campaign_id`, `env_*`, `requests_*`, `ram_*`, `vram_*`, `gpu_load_mean_pct`, `energy_joules`, `status` mapped from `myna_status`, `request_class` = `category`), omits LLM-only columns, and appends Myna's ASR metrics and provenance.

## Metric definitions and published anchors

WER and CER are micro-averaged. Finalize latency measures end-of-audio to committed text; cold load measures session open to ready. Incomplete rows sort last.

Scoring anchors (rerun after any normalizer or scoring change):

- **LibriSpeech test-clean (2620 clips)** - `myna-parakeet` int8 CPU batch: `WERw` 2.08% [1.92, 2.25] vs NVIDIA's published 1.93% (fp32 NeMo); primary WER 2.29% [2.12, 2.46].
- **FLEURS full test (de 862 / es 908 / fr 676)** - Parakeet v3 fp32 CUDA: de 5.14% (pub 5.04), es 3.62% (pub 3.45), fr 5.46% (pub 5.15; apostrophe fold moved fr from 7.78%).
