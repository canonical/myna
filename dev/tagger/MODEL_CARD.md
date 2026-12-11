# myna-disfluency-en tagger

A word tagger for English dictation cleanup: it marks fillers, false
starts and spoken self-repairs for deletion, behind Myna's stutter rule.

- Tags per whitespace word: `KEEP`, `DELETE`, `KEEP_STRIP_COMMA`,
  `KEEP_CAPITALIZE`; a `DELETE` needs probability `tau` (the manifest's).
- Base model: `microsoft/MiniLM-L12-H384-uncased` (MIT). Fine-tuned
  weights, int8 ONNX (dynamic int8 MatMuls, fp16 word embeddings):
  Apache-2.0 (see `LICENSE`).
- Training data: synthetic, made by `dev/tagger/gen.py` in the Myna
  repository. Clean sentences come from `allenai/soda` (CC-BY-4.0, Kim et
  al. 2023) and `google/Synthetic-Persona-Chat` (CC-BY-4.0, Jandaghi et al.
  2023); fillers, repairs (with and without a cue word, within and across
  sentences, punctuated or not), restarts, explicit retractions and literal
  uses of the cue words are put in by the generator. Myna's eval sets are
  held out word for word. No non-commercial data, no dictated text.
- Not for: stutters and pauses (the rule does that), rewriting, other
  languages.

Attribution: contains text derived from SODA
(https://huggingface.co/datasets/allenai/soda, CC-BY-4.0) and
Synthetic-Persona-Chat
(https://huggingface.co/datasets/google/Synthetic-Persona-Chat, CC-BY-4.0);
changes made: sentence extraction and synthetic disfluency injection.
