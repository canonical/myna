# Preface

The region profiler: per-stage timings of the daemon, the backend and the journey harness on one clock. Read this to run it, read its tables, or add a zone.

Read the top-level `.kb/agents.md` file before continuing below.

# Overview

A zone is a named region of code. `let _z = myna_core::zone::enter("name");` (Rust, `client/myna-core/src/zone.rs`) and `with zone("name"):` (Python, `server/src/myna/core/zones.py`) time the scope they live in; `zone::mark("name")` / `mark("name")` stamp a moment. Both stamp `CLOCK_MONOTONIC` (`time.monotonic_ns` in Python), so the daemon, the backend and the harness need no alignment: one timeline, one merge.

Rust zones are compiled to nothing without the `profile` cargo feature of `myna-desktop` (the zero-sized guard has no `Drop`; a unit test pins that), so shipped builds carry none. Python zones are one shared do-nothing context manager (what `nullcontext` cost before) unless `MYNA_PROFILE_DIR` names a directory. With the feature on, nothing is written either until that variable is set. Each process then appends JSON lines `{p, t, n, s, d}` (pid, tid, name, start ns, duration ns) to `<name>-<pid>.jsonl` there.

Tracy and Perfetto were weighed and not used: Tracy captures one process per connection with no shared clock, its Python bindings are unmaintained (pytracy 0.0.2, cp311), and its CUDA zones do not reach inside onnxruntime. The task `stage-profiler-bench` holds the evidence. `zone` is the one call to change if a Tracy sink is ever wanted.

# Important

- Run it on chug: `make profile JOURNEY=dictation-streaming` (any perf-gate journey: `streaming`, `batch`, `file`, `streaming-long`, `dictation-streaming`, `dictation-batch`, `transcribe`). It builds the daemon with the feature into `client/target-profile` (the gate's release binaries stay as shipped), runs the journey, saves the zone files, the table and the logs under `results/profile/<journey>-<time>/` and prints the tables. It never judges against the baseline.
- Tables, from `dev/profile_report.py <zones dir>`: the first is every zone's count, median, p95 and total in ms. The second is, for the dictation journeys, when each moment first occurred after the stop poke (median and p95 over the sessions; the warm-up session is dropped). The third is every moment of the last session in order, with the process, so the stop-to-text path reads top to bottom. A zone that repeats (draft decodes) shows its first occurrence in the second table; read the third for the later ones.
- Reading the stop-to-text path: `ctrl.release_edge` to `ctrl.stop_called` is the deliberate `STOP_TAIL`; `srv.commit_received` is the backend's receipt; everything between it and `ws.final_received` is the backend; from `ws.final_received` to `harness.field_final` is the daemon and the focused application.
- Add a zone: one line at the site, a literal `&'static str` name `area.what` (`ctrl.`, `ws.`, `inject.`, `capture.` in the client; `srv.`, `guard.`, or the bare ORT stage names in the backend). Keep hot loops out: a zone in a per-sample loop would measure itself. Do not add a zone for what the debug log already stamps and no table needs.
- The harness stamps `harness.stop_poke`, `harness.field_first` and `harness.field_final` itself (`dev/perf_session.py`, from the field's wall-clock log, converted to the monotonic clock).
- Hotspots inside a zone are for `perf record -g -p <pid>` or `py-spy` on chug while the journey runs; the zones say which stage to point them at.
- GPU (chug's RTX 3050, 8 GB, driver 580): `tests/testflinger/gpu_probe.py` runs the NVIDIA engine over FLEURS clips, batch and streaming, with the zones on and `MYNA_ORT_PROFILE=1` (ORT's trace, `ort-encoder_*.json`, written at exit; summarise with `tests/testflinger/ort_trace_summary.py`). The pip onnxruntime-gpu trace holds only CPU-side node events (`*_kernel_time` is the launch, with no CUPTI kernel events), so GPU kernel time comes from `nsys profile -t cuda ...` and `tests/testflinger/nsys_summary.py` on its sqlite export (`nsight-systems` from apt). Run nsys on a short batch session: a long streaming one lost its kernel records in the import. Findings, 2026-12-26: the GPU is 93% idle while streaming and nothing is copy-bound (D2H plus H2D are 3 ms of 273 ms of kernels); the time is in the CPU launching 2200 small nodes per encoder run and in cuDNN planning every convolution again for each new input length, which `CUDA_BUCKET_FRAMES` removes. The numbers are in the task `profile-gpu-on-lab`.
- Zero cost is proved by the perf gate's instruction counts with the feature off, recorded in the task.
