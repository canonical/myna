/* C API over FastFlowLM's prebuilt libwhisper_npu.so (HRX build).
 *
 * The NPU runs Whisper's encoder and one decoder step per call. The log-mel
 * front end, tokenizer, prompt, suppression, sampling and the decode loop
 * live in Python (myna.testbed.amd_npu).
 *
 * Not thread-safe: one engine per process, calls serialised by the caller.
 * Functions returning int give 0 on success and -1 on failure, with a message
 * in err; no C++ exception crosses this boundary.
 */
#ifndef MYNA_NPU_WHISPER_H
#define MYNA_NPU_WHISPER_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define MNW_API __attribute__((visibility("default")))

/* Bumped on any change to these signatures or their semantics. */
#define MNW_ABI_VERSION 1
#define MNW_N_MELS 128
#define MNW_N_FRAMES 3000

typedef struct mnw_engine mnw_engine;

MNW_API int mnw_abi_version(void);

/* The FastFlowLM release the shim was compiled against, e.g. "v1.0.8". */
MNW_API const char *mnw_flm_version(void);

/* Opens NPU device 0. */
MNW_API int mnw_create(const char *xclbin_root, mnw_engine **out, char *err, size_t err_len);

/* model_dir holds config.json and model.q4nx. libwhisper_npu reads its five
 * xclbins from xclbin_root/xclbins/<xclbin_set>/ (xclbin_root as given to
 * mnw_create). max_ctx is the decoder context (448 for large-v3-turbo). Once
 * per engine. */
MNW_API int mnw_load(mnw_engine *e, const char *model_dir, const char *xclbin_set, int max_ctx,
                     char *err, size_t err_len);

/* config.json's vocab_size rounded up to 32 (51866 -> 51872): the length of
 * the logits mnw_decode_step writes. 0 before mnw_load. */
MNW_API int mnw_vocab_size(const mnw_engine *e);

/* mel: MNW_N_MELS x MNW_N_FRAMES bfloat16 bit patterns, row-major. Runs the
 * encoder and resets the decoder context. */
MNW_API int mnw_encode(mnw_engine *e, const uint16_t *mel, size_t n, char *err, size_t err_len);

/* Feeds one token and writes mnw_vocab_size() float32 logits. */
MNW_API int mnw_decode_step(mnw_engine *e, int token, float *logits, size_t n, char *err,
                            size_t err_len);

/* Resets the decoder context. The encoder output (cross-attention) stays, so
 * the same window can be decoded again without mnw_encode. */
MNW_API int mnw_reset(mnw_engine *e, char *err, size_t err_len);

/* Frees the model and its NPU buffers. NULL is a no-op. */
MNW_API void mnw_destroy(mnw_engine *e);

#ifdef __cplusplus
}
#endif

#endif
