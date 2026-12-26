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

## Parakeet GPU: fp32 parity, CUDA, and fp16 dropped

- **fp32 parity** - ONNX fp32 matches NeMo PyTorch at 0.00% WER diff (82 clips); `encoder-model.onnx.data` is byte-identical to istupakov's HF export; `nemo128.onnx` matches NeMo mel except edge frames.
- **CUDA shape cost** - Novel streaming window lengths pay ORT kernel-setup cost (~150x vs ~240x repeated lengths); unmitigated without shape bucketing. GPU packaging/arena/IOBinding rules live in `server/.kb/inference-packaging.md`.
- **fp16 dropped** - Naive `onnxruntime.transformers.float16` was slower than fp32 on novel shapes (5.6x vs 9.4x streaming due to Cast ops) and regressed 5-min WER (5.9% vs 0.9%); NeMo 3.0 autocast produced invalid mixed LayerNorm graphs; ORT conformer fusion mis-fused relative-position attention. Revisit only with true mixed-precision export (attention/Softmax/LayerNorm in fp32) or TensorRT EP.

## Parakeet drafts: decode the unsettled tail, not the window (2026-12-26)

A draft re-encoded the whole uncommitted window every 0.5 s: 94% of a dictation's decode CPU, 88% of a draft in the encoder, growing with the window. On the CPU engine `myna/testbed/streaming/drafts.py` freezes the words that ended 2 s before the window's end and decodes the next draft from the quietest point near 2 s before the frozen head; every 4th draft decodes the whole window and replaces the head. Display only: commits are untouched, so final WER cannot move (it did not). The GPU engine does not use it.

- **Method** - `run_streaming_loop` with `partial_budget=0` (a fixed 0.5 s schedule) fed flat out, the encoder on one thread so instruction counts do not depend on the machine's load; the 30 s dictation and 20 FLEURS clips (429 drafts), or 120 s of unbroken speech. "Draft error" is the word edit distance between what a draft showed and the committed text, over the words shown: the jump the user sees when a commit replaces a draft.
- **CPU, shipped (lag 2 s, context 2 s, refresh 4)** - 5.36 -> 4.12 G instructions per audio second (-23%), draft error 6.9% -> 8.2%, words retracted per draft 3.87 -> 2.16. Without the refresh: 3.68 G (-31%), 10.0% (9.4% with the quiet start). With a refresh every 2: 4.54 G (-15%), 7.8%. The 30 s dictation plus 4 clips: 6.20 -> 3.96 G without refresh; 120 s of speech 10.14 -> 4.74 G, retractions 12.1 -> 2.3.
- **There is no free point** - Draft error against main rises as the decode shortens and no setting kept it within 0.5 points while saving CPU: lag/context 3 s/3 s 8.4% at -19%, 4 s/4 s about +1.0 on the GPU for 3% saved. A word frozen on a short look cannot follow the full-window decode the commit later uses, and the words after it are read with less left context.
- **GPU (fp32, RTX 3050) is left whole** - 1.31 -> 1.03 G (-21%) but draft error 7.4% -> 11.5%; 3 s/3 s 8.9%, 4 s/4 s 8.4% (-3%). A GPU draft is mostly fixed cost, so there is little to save.
- **Window collapse** - A decode that starts mid-word is one the model often reads as nothing or garbage, and a stitched draft lost a clause that way ("website about Each year the website gets..."). Starting at the quietest 50 ms within a second before and half a second after the context edge helped a little (10.0% -> 9.4%); the refresh helps more.
- **Rejected: skipping drafts when the VAD heard nothing new** - Halves the draft count and cuts instructions 41%, but draft error doubles (5.9% -> 12%) and retractions rise 40%, also with 0.5 s and 1.0 s of settled silence required: the decoder keeps refining the last words through a pause, and the display loses that.
- **Rejected: freezing on agreement of two drafts** - Same CPU as the fixed lag, draft error 9-13%.
- **Trap** - A draft decoded from a point between words can place the last frozen word again, a frame late; `STITCH_SLACK_S` drops that repeat ("is is the romantic").

## Whisper mid-speech window loss

Two distinct causes when a window opens mid-speech (rare in dictation: only forced 60 s cuts or mid-word starts):

- **Silence gate (fixed)** - `faster-whisper` skips a 30 s window when `no_speech_prob > 0.6` and `avg_logprob <= _LOG_PROB_THRESHOLD` (-0.5); mid-word openings land inside both and silently drop text (pad ladders only jitter `no_speech_prob` across 0.6). Batch decode now sets `no_speech_threshold=None` whenever `has_speech` is true (quiet/empty audio keeps the gate).
- **Beam pruning (unfixed)** - Beam 5 occasionally prunes the valid head hypothesis (~1/160 mid-speech windows); no beam size eliminates all losses, beam 1 costs +0.50 pp WER, and greedy-seeding requires patching private `faster-whisper` internals for no net win. Unrecovered losses surface as a warning or `speech_not_transcribed`.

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
- Keep the candidate filter tight (<=1 edit under 6 letters, >=5-letter floor for `correct`, banded `_edits_within`); loosening to 4 letters or 2 edits on short words spikes false hits.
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

## Nemotron streaming ONNX adapter

`myna.testbed.nemotron` (`--adapter nemotron`) runs cache-aware `nvidia/nemotron-speech-streaming-en-0.6b` torch-free for low-latency live captions (~0.3-0.7 s commit latency, never rewrites committed words).

- **Export** - `dev/nemotron/export_nemotron_onnx.py MODEL.nemo OUT 6` (right context 6 = 0.56 s chunks; 13 = 1.12 s had same WER, +0.4 s latency; `pad_and_drop_preencoded` with batch-first dynamic caches recorded in `config.json`). Mel uses `dev/nemotron/raw_mel.py` (cuts `nemo128.onnx` before per-feature normalization, since Nemotron is `normalize: NA`). fp32 matches NeMo within 7e-6 and is token-identical over 5-6 min clips.
- **Quantisation** - Quantize encoder `MatMul` ops only (decoder_joint keeps all ops): int8 Conv kernels run slower than fp32, so MatMul-only is both faster (0.205 vs 0.24 CPU cores on 2 threads, 839 MB) and matches fp32 WER (3.8% nogaps / 11.9% alestro). Export/quantisation peaks at ~7 GB RAM.
- **Nemotron 3.5 multilingual (parked)** - Exports through the same script plus separate `prompt-model.onnx` (left context 56; adapter strips trailing language tags). Parked because WER is ~2x worse than Parakeet on shared languages (de 10.6 vs 5.2, es 5.3 vs 3.1, fr 11.4 vs 5.7 on 40-clip FLEURS), though it covers ar/ja/zh/hi/ko at ~0.20 CPU core.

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

`dev/tagger/` rebuilds `myna-disfluency-en` (sources, generator, training, export, scoring through a built `myna-text`). Two retrains on chug, scored at tau 0.9 on `self-repair-en.md` (on branch `auto/text-quality`) and the vendored tidy and FLEURS sets, all held out of training word for word:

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
