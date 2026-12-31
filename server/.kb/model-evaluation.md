# Preface

Read before evaluating a model or numerics change, investigating Parakeet window collapse or Whisper mid-speech loss, tuning ONNX CUDA execution, changing keyword biasing/correction, or working on the Nemotron or IndicConformer adapters.

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

Distilled evaluation methodology and durable model findings across Parakeet v3, Whisper, FunASR SenseVoice-Small, Nemotron streaming, and IndicConformer Hindi. Unless noted, numbers come from `myna.benchmarker` on the balanced English corpus (82 clips + 5-min long-form) or FLEURS test splits.


# Important

## Evaluating a change

Every number must come from `myna.benchmarker` passing `make bench-check` (`server/.kb/benchmarking.md`).

- **Same model, different numerics** (quantisation, export, kernel, ORT version, EP):
  1. Run identical/perturbed controls first to establish the churn floor.
  2. Run `myna-bench compare` on the balanced corpus: WER delta must stay within CI, and per-clip diffs must be symmetric noise rather than directional regressions on clean clips.
  3. Check known pathologies for symmetric churn (never gate knife-edge metrics like collapse on zero regressions: ulp-scale differences flip ~10/557 windows both ways; bisect damaging ops with per-clip sentinel WER).
  4. Compare speed/resource distributions over repeats and keep runtime safety nets (`_transcribe_guarded`).
- **New model or backend**:
  1. Validate pipeline parity against a full publication preset (must land within CI of published numbers before trusting our adapter/frontend).
  2. Measure per-language WER/CER, `--by-category`, `pace: realtime` finalize latency, cold load, RAM/VRAM, and J/audio-s on target hardware tiers (`USABILITY_FAIL` is a real result).
  3. Probe model-specific pathologies (window collapse, truncation, hallucination on speech-free clips).

## Parakeet v3 window collapse

A window collapses when it yields <0.5 tokens/s (`_COLLAPSE_WORDS_PER_SECOND`). This is inherent to Parakeet v3, not our ONNX port: over 557 sliding windows (3-16 s), NeMo PyTorch collapsed 58/557 (10.4%) and ONNX fp32 60/557 (10.8%), with 51 in common (int8/fp32/thread count/ORT opt level all behave identically).

Edge speech triggers it: random windows starting or ending mid-speech collapse ~27% of the time vs 0% when both edges are quiet; the encoder falls into a flat norm state (0.4-0.5 vs 0.9+). Simple padding only reshuffles failing windows. What recovers it (`_transcribe_guarded` in `myna/testbed/parakeet.py`): padded re-decode ladder -> split at quietest point and decode halves -> trim 0.2 s from both ends (0/200 random windows lost vs 8/200 with pads alone). `_gap` flags >=1 s of loud untokened audio; unrecovered loss emits a warning.

## Parakeet GPU: fp32 parity, CUDA, fp16 and graphs

- **fp32 parity** - ONNX fp32 matches NeMo PyTorch at 0.00% WER diff (82 clips); `encoder-model.onnx.data` is byte-identical to istupakov's HF export; `nemo128.onnx` matches NeMo mel except edge frames.
- **CUDA shape cost** - Novel streaming window lengths pay ORT kernel-setup cost (~150x vs ~240x repeated lengths); unmitigated without shape bucketing. GPU packaging/arena/IOBinding rules live in `server/.kb/inference-packaging.md`.
- **fp16 dropped, revisited 2026-12-27, still not shipped** - The first attempts (`onnxruntime.transformers.float16`, NeMo autocast, ORT conformer fusion) were slower and lost accuracy. Converting only the conformer layers (`dev/parakeet/convert_encoder_fp16.py`: convolution front, mask arithmetic and graph I/O stay fp32) runs the dynamic encoder 36-42% faster on the RTX 3050 (2 / 5 / 10 / 15 s windows 19.1 / 23.4 / 36.8 / 58.3 ms to 11.8 / 15.0 / 22.0 / 33.6 ms) and halves the file to 1.2 GB; peak VRAM over a 302 s stream 2986 MiB against 4014 MiB (`tests/testflinger/vram_peak.py`). Accuracy (`tests/testflinger/fp16_gate.py`: 25 FLEURS languages plus LibriSpeech, clean and 5 dB babble, 104 sets, a paired bootstrap per set over clips with Holm correction): no set is significantly worse in batch (50 clips) or streaming (20 clips, the 19 flagged sets at 50), and the totals stay within an fp32 control with a different pad (errors 9059 to 9063 streaming, the control also 9063). A 0.2 point per-language bar is below what a language's sample resolves (a re-padded fp32 run moves babble sets by 0.4). Latency through the real server on the GPU (`dev/perf_gate.py --device cuda --serve streaming`, one streaming server, ABBA, exclusive lock, performance governor, 1.4-1.7 busy cores): streaming finals 0.078 to 0.062 s, but the end-of-utterance paths users hit are slower: dictation-batch stop-to-text 0.125 to 0.1395 s (+11.6%), batch final 0.305 to 0.3235 s (+6.1%); file (308 s) 3.4 to 3.2 s and `myna transcribe` 4.6 to 4.1 s are faster. The engine's encode stage on 4-15 s clips is 57 ms in fp32 and 77 ms in fp16 although the standalone encoder at those lengths is 37 and 22 ms. Ruled out: fresh-shape planning (a second pass is equal), arena shrinkage, the idle-GPU clock (an 80 ms gap costs 0-2 ms), the decode stages. Per-session encoders would keep both resident, so nothing ships until the cause is found (task parakeet-gpu-fp16-batch).
- **CUDA graphs dropped** - ORT graph capture needs every node on CUDA, which the dynamic encoder is not (622 of 2,207 are shape arithmetic on the CPU), so it takes a static-shape model and a session of 2.4 GB weights per bucket. With the shape fixed the encoder is GPU-bound, not launch-bound (the 93% idle of a streaming session is real-time pacing): fixed shape plus a graph gains 4-23% (13% at 15 s). A graph on the one-frame joint saves about 40 us of 410 us per call.

## Whisper mid-speech window loss

Two distinct causes when a window opens mid-speech (rare in dictation: only forced 60 s cuts or mid-word starts):

- **Silence gate (fixed)** - `faster-whisper` skips a 30 s window when `no_speech_prob > 0.6` and `avg_logprob <= _LOG_PROB_THRESHOLD` (-0.5); mid-word openings land inside both and silently drop text (pad ladders only jitter `no_speech_prob` across 0.6). Batch decode now sets `no_speech_threshold=None` whenever `has_speech` is true (quiet/empty audio keeps the gate).
- **Beam pruning (unfixed, cannot be fixed cheaply)** - Beam 5 occasionally prunes the valid head hypothesis; no beam size eliminates all losses, beam 1 costs +0.50 pp WER, and greedy-seeding requires patching private `faster-whisper` internals for no net win. Unrecovered losses surface as a warning or `speech_not_transcribed`. Why it happens: a window that opens mid-word has two near-equal continuations, one that reads the clipped head ("go to the devil.") and one that skips to the first full sentence; their total log-likelihoods differ by 0.01 (-12.58 against -12.59), so beam search picks by noise and any perturbation reshuffles which windows lose (2026-12-26, small, one window opened at 26.6 s of the fixture, GPU fp16: beam 5 loses it, beam 6 keeps it for 6 s and 8 s windows and loses it for 12.4 s, `without_timestamps` keeps the 12.4 s windows and loses the others; `length_penalty`, `patience`, `max_initial_timestamp`, `best_of`, `temperature`, `suppress_blank` and `condition_on_previous_text` move nothing or reshuffle). How often: 3 head losses in 1410 fixture windows (GPU, 282 offsets x 5 lengths, all one 0.1 s slot of offsets, one phrase), 0 in 260 LibriSpeech windows and 0 in 439 fixture windows on the CPU; the "0.6%" of 2026-12-05 was one session in 160, whose 95% interval is 0.02 to 3.4%, so the 160-session rig cannot show an improvement (one discordant pair gives McNemar p = 1.0, and p < 0.05 needs six). Product windows open mid-speech only on a forced 60 s cut or a session started mid-word, so the product rate is far below the rig's. What was tried to catch it: a 3 s pre-decode still pays the 30 s padded encode (56% of a CPU decode on small int8), so it costs 40% of a decode; a greedy probe of 16 tokens over the cached encoder output costs 18% (CPU) to 27% (GPU) of a decode, flags 0.7% to 4.8% of windows by whether its first two words appear in the beam-5 text, and a re-decode with the probe's words as `prefix` recovered 2 of 3 losses and turned the third into a 14-word loss; keeping the longer of the two outputs gives 3 true losses to 1, 0 new, at +32% mean decode time against a +5% budget. Not shipped.

## Keyword biasing and post-decode correction

All three primary families advertise `keywords=True` and improve recall without risking decode loops or audio skips:

- **Parakeet** - Decode-time token boost (`myna/testbed/keyword_bias.py`, `BOOST_PER_CHAR = 3.0` on non-blank argmax) with mandatory rewind on broken/incomplete matches (including model-started matches via `rerank(rival=True)`), followed by TDT acoustic scoring (`_toward_keywords`, 2.0 nats/letter) and `KeywordCorrector` (accent/case fix, split-word joining of 2-3 words, and edit-distance replacement gated below `CORRECT_BELOW_CONFIDENCE = 0.8`, >=5 letters). Rewind is what keeps 100-word lists safe on ordinary speech.
- **Whisper** - **Keywords go in the prompt only a few at a time** (`prompt_with_keywords`, first 8; 2026-12-22, large-v3-turbo int8 CPU, batch, full 284-clip dev-clean keyword tier: recall 229 -> 291 of 322, false hits 1 -> 0, WER 3.87 -> 2.82%; 6 min long-form 1.85% both, no loops; silence and room tone empty. The keyword's own 's must be left alone by the near-miss and corrector rules, or the prompt makes Whisper write "Newsome" for "Newsome's"; "Myna" on Charles' 3839 clip Minor -> Myna, 3850 still Minya). Streaming live passes never get it (and since 2026-12-22 skip a window `has_speech` calls silence or room tone, which otherwise gave "Thank you." and loops: 4 clips of 60 s, zero text, speech WER 0, finalize mean 8.6 -> 9.0 s): on silence and room tone the prompt words come back as text (turbo, 60 s of noise: the whole list, repeated). Long lists in `initial_prompt` or `hotwords` cause severe skips (54+ words lost via elevated `no_speech_prob`) and infinite loops (tiny 3.87 -> 177% WER, turbo 1.43 -> 20.5%). Instead, Whisper leaves decode untouched and runs post-decode teacher-forced scoring (`_audio_spans`, 1.0 nat/letter via CTranslate2 `align`, reusing each window's cached encoder output from `_drain` so it never re-encodes) + `KeywordCorrector`.
- **Whisper on the AMD NPU** - Same rules through `scored_near_misses`: the NPU decoder teacher-forces each candidate's whole text over the window it still holds (`Decoder.score`), then `KeywordCorrector`. Scoring only up to where a candidate rejoins the decoded ending was faster but let doubled words through ("a stewpan pan"). Results in "Whisper on the AMD NPU" below.
- **FunASR (SenseVoice)** - Post-decode CTC acoustic scoring (`keyword_acoustic`, 3 nats/letter for CJK/Hangul with exact cumulative-sum pruning rejecting >99.9% of windows and 1-jamo fallback for OOV Hangul; 4 nats/letter for Latin) + `KeywordCorrector`. Replaced pinyin matching (too many heteronym false hits and per-language dictionaries).

Shipped server results (`myna-bench`, off -> on; Parakeet compares bias+correct -> +acoustic):

| Server | Keyword recall | Keyword WER/CER | Ordinary + 100-list WER/CER, FH | Finalize delta (100/10 list) |
|---|---|---|---|---|
| Parakeet streaming (snap) | 78.0 -> 85.0% | 3.19 -> 2.87 | 1.34 = 1.34, 2/8294 | +0.07 s / +0.0 s |
| Whisper base | 14.7 -> 65.1% | 9.57 -> 7.10 | 4.72 = 4.72, 1/8294 | +0.14 s / +0.06 s |
| Whisper small | 22.3 -> 74.0% | 7.88 -> 5.29 | 3.22 -> 3.11, 1/8294 | +0.44 s / +0.16 s |
| Whisper turbo (int8 CPU) | 41.3 -> 71.3% | 5.22 -> 3.90 | 2.15 -> 2.22, 0 | +0.14 s / - |
| FunASR English | 17.4 -> 67.3% | 8.45 -> 6.15 | 4.18 -> 3.99, 2/8294 | - |
| FunASR `cmn` / `ja` / `ko` | ~28 -> 78-86% | -1.1 to -1.8 pp CER | flat (within SenseVoice nondeterminism), 0-1 FH | - |

Words that sound like a keyword (2026-12-11, "Myna"):

- A name pronounced like an ordinary word is decoded as that word: /ˈmaɪnə/ is "miner", "minor" or "mina" to a non-rhotic speaker, 2-3 edits or too short for the spelling filter, so no backend ever scored it. `sounds_like` admits them (one word, y as i, a doubled letter once, closing -er/-or/-ar/-ah as -a; only for keywords of 4+ letters of that shape).
- Parakeet gives a sound-alike 4 nats/letter instead of 2. Whisper and FunASR keep their margins: their spoken and real "minor"s overlap at every threshold, so widening only buys false hits.
- A split run ("mine a") is never a sound-alike, but Parakeet often decodes "mine a" as one word, "minor", which then is one. Parakeet false hits on the first set went 3 -> 6 of 120: 1 of 70 real miner/minor ("minor key") and 2 more of 10 "Is that mine a or b?"; on the second set 0 -> 0 of 120.
- Only "Myna" in Piper voices backs the 4 nats. The rule is language-blind and also pairs ordinary words with other `-a` names and brands, all unmeasured on audio: dinner/Dina, never/Neva, silver/Silva, mayor/Maya, mirror/Mira, letter/Leta, career/Cara, terror/Terra, visor/Visa, wander/Wanda, and Spanish -ar infinitives (tomar/Toma). Measure such a pair before widening the rule or the margin.
- 10 Piper voices saying "Mynah" in 8 sentences (`Clip.keywords = ["Myna"]`) plus 12 miner/minor/mine sentences each, before -> after recall: Parakeet 25 -> 60% (a second set of voices and sentences 40 -> 69%), Whisper NPU 33 -> 36% (33 -> 38%), SenseVoice 10 -> 11%. espeak and Piper read "Myna" as "meena": synthesise it as "Mynah".
- The dev-clean keyword tier holds no sound-alike of its keywords or distractors, so its numbers above are unchanged by this.

Streaming/latency rules and rejected ideas:

- Score only committed text (live-pass correction stalls Whisper local agreement and doubles Parakeet finalize latency).
- Keep the candidate filter tight (<=1 edit under 6 letters, >=5-letter floor for `correct` except one vowel swapped for another at exactly four letters, "Evan" for "Evyn" (#131), banded `_edits_within`); any edit at 4 letters or 2 edits on short words spikes false hits. Text-level exposure on the 7,029-token dev-clean tier text with the tier's ten 4-letter keywords as vocabulary: any one edit puts 48 tokens in reach (like, life, well, eyes...), one vowel swap 2 (done for Dene); audio false hits not re-run.
- Word alignment for keyword confidences must not alter Whisper's coverage check.
- Rejected on Parakeet: top-K boost gate, list-size boost scaling (both hurt recall because rewind already prevents runaways), logit-deficit cap, phonetic keys as a general filter (`sounds_like` is the one narrow exception).

## Whisper on the AMD NPU

`amd-npu` engine (myna-whisper): large-v3-turbo through FastFlowLM's engine built from flm-dev-kit at bbc81315, confined snap, Krackan Ryzen AI 7 350, NPU fw 1.1.2.64, 2026-12-09. English goldens are 82 `manifest-balanced` clips; the keyword tier is 284 dev-clean clips with 327 keyword occurrences and 852 distractors.

| Set | WER | Keyword recall | False hits | Finalize median / p95 |
|---|---|---|---|---|
| 82 goldens | 2.57% | - | - | 1.36 / 2.15 s |
| Keyword tier, keywords off | 5.63% | 37.6% | 1/852 | 1.38 / 2.02 s |
| Keyword tier, keywords on | 4.04% | 71.6% | 2/852 | 2.36 / 5.42 s |

- For scale: CPU large-v3-turbo is 2.41% on the same goldens; the October FastFlowLM build (de065c96) was 3.14% at 2.35 s median.
- NPU memory while loaded 722 MiB (system RAM on these APUs), RSS 341 MiB; idle unload leaves 66 MiB and 120 MiB RSS. The encoder's dequantised-weight cache is off: on, it is 2.0 GiB for 0.17 s off the median, same WER.
- Keywords cost latency, not accuracy: each scored candidate is one 17 ms NPU step per token of its whole text.

## Parakeet on a Snapdragon X NPU

`qualcomm-npu`, one laptop (Lenovo 83HL, X1P42100, Hexagon v73, 2026-12-28), 25 English clips of 0.7 to 7.8 s. Only English has been measured.

- LibriSpeech test-clean, all of it (2620 recordings, 40 speakers, 5.4 h, 53027 words) through a running server with each engine's default settings, Whisper's English normaliser: 1.98% WER on the NPU, 2.10% on the int8 CPU engine. NPU minus CPU: -0.12 pp, 95% interval -0.18 to -0.06 (paired bootstrap over speakers). By length: up to 10 s 2.13 against 2.33%, 10 to 18 s 1.61 against 1.70%, over 18 s, where only the NPU's shorter cuts apply, 2.27 against 2.13% (125 recordings). All 120137 profiled model runs were on `QNNExecutionProvider`.
- The same run, both engines at once: 957 s on the NPU, 592 s on the CPU, but 255 s of processor time against 2196 s. The NPU pays for its full 20 s window at every decode, drafts included.
- Text: 23 of 25 the same as the int8 CPU engine's ("example. org", "Newline" for "New Line"). The clips joined into 103 s: 5.1% WER between the two engines' texts, which includes "17" against "seventeen".
- One speaker reading 263 English words into the laptop's microphone (8 recordings, 168 s, Whisper's English normaliser): 13 word errors on the NPU (4.9%), 11 on the int8 CPU engine (4.2%), 8 of them the same. The CPU engine with the NPU's 10 s / 18 s cuts makes 14, so nothing here points to fp16; the shorter cuts cost a few words and some punctuation at the joins.
- The encoder takes 138 ms for its 20 s window whatever the clip's length (70 ms with a 10 s window, same texts), a decoder step 0.6 ms. The int8 CPU encoder takes 94 ms at the median of these clips and 178 ms at the longest, for 12 times the processor time per clip. One window, not two, because a second costs another 1.2 GB of memory.
- 40 s sent at speaking speed: first draft after 1.6 s, a new one every 0.5 s, done 0.23 s after the last audio.
- Whole laptop on battery, four encoder runs a second (10 s window): about 5 W against 12 W on the CPU.
- fp16, not int8: the int8 graph with QDQ nodes runs on the NPU too, but at 584 ms for 10 s of audio, mostly in rescaling.
- Lost speech (a window that decodes to too little text): of 100 random 6 to 18 s pieces of the same recordings, 5 on the NPU and 6 on the int8 CPU engine at the first decode, none on either after the re-decodes.
- Memory: 279 decodes of 18 s in one process, resident and mapped memory and open files the same from the 9th to the last, and the same text at every repeat.
- The keyword paths score one frame and one token a call; whether keywords help as much as on the CPU is not measured.

## Nemotron streaming ONNX adapter

`myna.testbed.nemotron` (`--adapter nemotron`) runs cache-aware `nvidia/nemotron-speech-streaming-en-0.6b` torch-free for low-latency live captions (~0.3-0.7 s commit latency, never rewrites committed words).

- **Export** - `dev/nemotron/export_nemotron_onnx.py en` (`--right-context` defaults to 6 = 0.56 s chunks; 13 = 1.12 s had same WER, +0.4 s latency; `pad_and_drop_preencoded` with batch-first dynamic caches recorded in `config.json`). Mel uses `dev/nemotron/raw_mel.py` (cuts `nemo128.onnx` before per-feature normalization, since Nemotron is `normalize: NA`). fp32 matches NeMo within 7e-6 and is token-identical over 5-6 min clips.
- **Quantisation** - Quantize encoder `MatMul` ops only (decoder_joint keeps all ops): int8 Conv kernels run slower than fp32, so MatMul-only is both faster (0.205 vs 0.24 CPU cores on 2 threads, 839 MB) and matches fp32 WER (3.8% nogaps / 11.9% alestro). Export/quantisation peaks at ~7 GB RAM.
- **Nemotron 3.5 multilingual (parked)** - Exports through the same script plus separate `prompt-model.onnx` (left context 56; adapter strips trailing language tags). Parked because WER is ~2x worse than Parakeet on shared languages (de 10.6 vs 5.2, es 5.3 vs 3.1, fr 11.4 vs 5.7 on 40-clip FLEURS), though it covers ar/ja/zh/hi/ko at ~0.20 CPU core.

- **Stop tail (2026-12-26)** - The daemon's capture tail after the release is adaptive: stop at once when the input has been quiet for 100 ms, else capture until it has, at most 250 ms (`MYNA_STOP_TAIL_MS` is the cap, `MYNA_STOP_QUIET_MS=0` the old fixed tail). Quiet is `AudioStats.last_sound`: the last 20 ms frame within 36 dB of the loudest and twice the quietest, so 100 ms of quiet means a recogniser is missing nothing. A fixed 100 ms was built first and dropped: 14% of Charles' 77 real releases (2026-12) came while he was still speaking, 27% under 100 ms after speech ended. Method: each clip is cut at `e + m`, `e` being the last 10 ms frame within 30 dB of the clip's p95 level, and sent as one session with a commit; a word lost is the final word of the full decode missing from the cut one. Nemotron (streaming, int8 CPU, the engine the tail was kept for), 23 of Charles' 2026-12-22 clips, his 2 charlie-evals clips and 30 FLEURS: m = -250 / -200 / -175 / -150 / -125 / -100 / -50 / 0 ms lost 8 / 4 / 2 / 1 / 1 / 0 / 0 / 0 of 26, and 0 of 38 for every m from -100 to +400 in the coarse run; nothing but the last word changed. Parakeet (batch, 143 clips): 3 to 7 lose the last word at every m including +400 (zero padding past a clip's end), no trend from -100 up. Replay of the rule through the real level tracker on 145 clips, releases every 10 ms from e-340 to e+500: the capture ended before e-100 ms only where the input had been quiet for 100 ms before speech resumed (a pause, or a trailing click setting `e`); those 404 cuts, on 37 clips, all kept the last word on Nemotron, as did the fixed 250 ms control for the same release. A release 100, 200 and 300 ms after the speech ends waits 159, 55 and 15 ms on average (250 fixed). On Charles' 77 recordings, read at their end as the release, 48% stop at once and the rest would wait 69 ms on average, 189 ms at p95, to the 100 ms quiet (estimated: the audio after the release is not there). A level read is up to one 100 ms chunk old, since stats publish per chunk.

## IndicConformer Hindi

`myna.testbed.indicconformer` (`--adapter indicconformer`) serves one language cut from AI4Bharat's 22-language hybrid RNN-T/CTC NeMo checkpoint via `dev/indicconformer/export_indicconformer_onnx.py` (prediction net requires language-local ids; output is unpunctuated/uncased; fp32 matches NeMo identically on all 418 FLEURS `hi_in` clips).

- **Mel** - Framing/FFT in numpy + filterbank/log in `mel-model.onnx` (a numpy matmul wakes OpenBLAS spinning threads, tripling CPU-s/audio-s).
- **Shipped choice** - Large (129M) int8 **CTC** head on 4 threads (185 MB, RTF 0.016): CTC matches RNN-T WER within noise at 2x speed, and 600M (840 MB) scores worse on Hindi.
- **FLEURS `hi_in` full test (418 clips, chug, `myna-bench run`)**:

| Row | WER | CER | RTFx | Finalize p50 / p95 |
|---|---|---|---|---|
| IndicConformer `hi` CPU batch | 12.02% | 4.84% | 66.4 | 0.15 / 0.34 s |
| IndicConformer `hi` CPU streaming | 12.41% | 5.16% | 16.5 | 0.56 / 1.70 s |
| Whisper `large-v3-turbo` GPU batch | 31.47% | 11.89% | 15.5 | 0.70 / 1.01 s |
| Whisper `large-v3-turbo` GPU streaming | 33.48% | 12.80% | 1.8 | 5.88 / 13.75 s |
| Whisper `small` GPU batch | 57.35% | 25.70% | 17.6 | 0.53 / 1.76 s |


## Spoken self-repairs (2026-12-11)

`text-snap/evals/self-repair/self-repair-en.md` (61 repairs, 72 literal uses of the same words), `dev/repair_eval.py`, words deleted:

| system | precision | recall | repairs exact | literal damaged |
|---|---|---|---|---|
| "scratch that" rule | 1.00 | 0.13 | 4/61 | 0/72 |
| cue rule, only when Y restarts a word of X | 0.94 | 0.26 | 14/61 | 1/72 |
| cue rule "X, no, Y" | 0.75 | 0.53 | 21/61 | 9/72 |
| shipped cleanup step (rule + `myna-disfluency-en`) | 0.86 | 0.66 | 35/61 | 9/72 |

- Rules are enough only for explicit commands. A cue word does not say how far back the repair reaches: the anchored rule comes closest (0.94, 1/72) but recalls a quarter, and the open rule damages 9/72.
- Implicit repairs need a span model. The bar to ship one: word precision at least 0.95 and at most 1 literal case in 72 damaged, per language; recall comes second.
- The shipped step is below that bar. Some damage is the stutter rule on deliberate repeats ("a long, long way", "thank you, thank you"), the rest the tagger ("No wait times", "Please wait,", "a coffee, actually, and"). It misses nearly every repair that spans two sentences.
- The hand-written set is small and English only; es and fr drafts await speakers. No dictated or corpus text is in it.

## Disfluency tagger retrain (2026-12-11)

**Verdict: retrain v1 replaces the shipped tagger** (Charles, 2026-12-11). On the same set it beats it on precision (0.95 against 0.89), recall (0.81 against 0.66) and literal damage (4 against 6 of 72); the table after the stutter-rule fix, below, is the one to read. The 0.95 precision and at-most-1-damaged "bar" was a target we set ourselves, not a requirement: v1 meets its precision half and misses the damage half, and still ships because it is better than what ships. It reaches users once the component is uploaded to the store and the pin lands (`archive/tagger-ship`).

First scoring, before the stutter rule stopped collapsing repeats set off by a comma. Read it as history:

`dev/tagger/` rebuilds `myna-disfluency-en` (sources, generator, training, export, scoring through a built `myna-text`). Two retrains on chug, scored at tau 0.9 on `self-repair-en.md` and the vendored tidy and FLEURS sets, all held out of training word for word:

| system | repair P | P excl. rule | repair R | repairs exact | literal damaged | excl. rule | tidy exact | tidy negatives damaged | clean changed |
|---|---|---|---|---|---|---|---|---|---|
| shipped tagger | 0.86 | 0.89 | 0.66 | 35/61 | 9/72 | 6/72 | 238/253 | 3/75 | 1/200 |
| stutter rule alone | 0.87 | 1.00 | 0.15 | 4/61 | 3/72 | 0/72 | 200/253 | 1/75 | 1/200 |
| retrain v1 | 0.93 | 0.95 | 0.81 | 42/61 | 7/72 | 4/72 | 246/253 | 3/75 | 1/200 |
| retrain v2 | 0.88 | 0.90 | 0.80 | 43/61 | 10/72 | 7/72 | 244/253 | 4/75 | 1/200 |

- Neither cleared the self-set bar (precision 0.95, at most 1 of 72 literal cases damaged), and the step could not while the stutter rule alone damaged 3 literal cases ("a long, long way", "come on, come on", "thank you, thank you").
- New repair shapes (no marks, across sentences, restarts, explicit commands) lift recall from 0.66 to 0.80; precision does not follow. What the model still deletes is the ambiguous middle: "or rather", "X or, I mean, Y", "Please wait,", "No wait times", "a coffee, actually, and".
- v2 differs from v1 by two generator changes ("I mean" no longer a hedge; stricter names) and one seed of training; its drop is within what one 133-case set can tell apart, so neither change is shown to help or hurt.
- Raising tau does not buy precision: the wrong deletions are confident (v1 at 0.99: 0.91, same 7 literal cases).
- Synthetic dev precision is 0.997 at tau 0.9 for both: the generator's examples are far easier than the eval's, so dev numbers do not predict the bar.

After the stutter rule stopped collapsing repeats set off by a comma (0/72 literal damage alone), the same set on main:

| system | repair P | repair R | repairs exact | literal damaged | tidy exact | tidy negatives damaged | clean changed |
|---|---|---|---|---|---|---|---|
| shipped tagger | 0.89 | 0.66 | 35/61 | 6/72 | 238/253 | 3/75 | 1/200 |
| stutter rule alone | 1.00 | 0.15 | 4/61 | 0/72 | 200/253 | 1/75 | 1/200 |
| retrain v1 | 0.95 | 0.81 | 42/61 | 4/72 | 246/253 | 3/75 | 1/200 |

- v1 beats the shipped tagger on all three and is the pinned model (Charles, 2026-12-11), though 4/72 literal damage still misses the 1/72 bar: "or rather" twice, "card or, I mean, cash", "a coffee, actually, and" (loses "actually").
- The rule change moved no tidy output: stutter and filler recall are unchanged.

## Self-repair bar, second attempt (2026-12-26)

Question: can rules, the pinned tagger plus a guard, or a retrain reach precision 0.95 with at most 1 of 72 literal cases damaged? `self-repair-en.md` has since grown to 67 repairs and 87 literals (the 72 are the ones that are neither `fluent` nor `lookalike`). Because that set tuned every earlier change, `self-repair-en-heldout.md` (29 repairs, 44 literals, written first and blind to every candidate) reads the numbers on text nobody tuned on. Words deleted, chug, tau 0.9:

| system | tuned set P / R, literal damaged | held-out P / R, literal damaged |
|---|---|---|
| "scratch that" rule | 1.00 / 0.12, 0/87 | 1.00 / 0.00, 0/44 |
| anchored cue rule | 0.94 / 0.25, 1/87 | 1.00 / 0.33, 0/44 |
| cue rule "X, no, Y" | 0.75 / 0.52, 9/87 | 0.73 / 0.73, 3/44 |
| pinned tagger v1 | 0.94 / 0.78, 5/87 (4/72) | 0.88 / 0.88, 3/44 |
| v1 plus a guard that restores cue-only deletions | 0.95 / 0.76, 3/87 (2/72) | 0.88 / 0.88, 3/44 |
| retrain v3 (aside negatives added to `gen.py`) | 0.95 / 0.73, 3/87 (2/72) | 0.84 / 0.81, 4/44 |

- **No candidate meets the bar.** The best on the tuned set is precision 0.95 with 2/72 damaged; on unseen text the pinned tagger is 0.88 with 3/44. The tuned-set precision overstates by about 6 points.
- The guard (a deletion of only "actually", "I mean", "wait", "no", "sorry" or "or rather" is put back) repairs "card or, I mean, cash" and "a coffee, actually, and" and nothing on unseen text. Retraining with comma-bracketed asides as negatives fixes the shapes it imitates and moves the held-out set the wrong way (4/44).
- Raising tau to 0.97 (precision 0.93 tuned, 0.86 held-out) and keeping a deletion only when both v1 and v2 make it (0.93 and 0.85) buy no precision; the damaged cases are the same.
- What stays damaged is "or rather", "wait" and "actually" used as asides ("He is, or rather was, a teacher", "Just a moment, wait, I can hear something"). "forty, or rather, fourteen" replaces and "a doctor, or rather a surgeon" refines; the words are the same and the difference is meaning, which a 46 MB word tagger and a rule on form do not have. Two of the five damaged literals in the tuned set are such refinements, and the labels there are a judgement call.
- Ship bar for a model stays as set. Reaching it needs a larger, double-labelled set and a model that reads meaning; neither this tagger family nor a guard on its output gets there.
