// The body of Whisper::load_model and the NPU calls of Whisper::generate in
// FastFlowLM's src/common/whisper/modeling_whisper.cpp, without the front end,
// tokenizer and sampler.
#include "myna_npu_whisper.h"

#include <cstring>
#include <filesystem>
#include <memory>
#include <stdexcept>
#include <string>

#include "device_runtime.hpp"
#include "whisper/whisper_npu.hpp"

#ifndef MNW_FLM_VERSION
#define MNW_FLM_VERSION "unknown"
#endif

namespace {

std::string g_xclbin_root;

void set_err(char *err, size_t len, const char *msg) {
    if (err && len) {
        std::strncpy(err, msg, len - 1);
        err[len - 1] = '\0';
    }
}

template <typename F>
int guarded(char *err, size_t len, F &&f) {
    try {
        f();
        return 0;
    } catch (const std::exception &ex) {
        set_err(err, len, ex.what());
    } catch (...) {
        set_err(err, len, "unknown C++ exception");
    }
    return -1;
}

}  // namespace

// Declared in FLM's utils/utils.hpp and defined in flm-real, where it probes
// FLM_XCLBIN_PATH, the executable's directory and the CWD.
// Whisper_Config::from_pretrained calls it for exec_path; answer with the
// root mnw_create was given instead.
namespace utils {
std::string find_xclbin_path() { return g_xclbin_root; }
}  // namespace utils

struct mnw_engine {
    std::unique_ptr<flm_rt::device> device;
    std::unique_ptr<npu_xclbin_manager> npu;
    std::unique_ptr<Whisper_Config> config;
    std::unique_ptr<whisper_npu> model;
    buffer<bf16> mel{MNW_N_MELS * MNW_N_FRAMES};
    int vocab = 0;

    whisper_npu &loaded() {
        if (!model) throw std::logic_error("no model loaded");
        return *model;
    }
};

extern "C" {

int mnw_abi_version(void) { return MNW_ABI_VERSION; }

const char *mnw_flm_version(void) { return MNW_FLM_VERSION; }

int mnw_create(const char *xclbin_root, mnw_engine **out, char *err, size_t err_len) {
    *out = nullptr;
    return guarded(err, err_len, [&] {
        auto e = std::make_unique<mnw_engine>();
        g_xclbin_root = xclbin_root;
        // hrx::rt() logs a failed device init instead of throwing.
        e->device = std::make_unique<flm_rt::device>(0);
        if (!hrx::Runtime::get().ok) throw std::runtime_error("HRX device init failed");
        e->npu = std::make_unique<npu_xclbin_manager>(npu_device::device_npu2, e->device.get(),
                                                      false);
        *out = e.release();
    });
}

int mnw_load(mnw_engine *e, const char *model_dir, const char *xclbin_set, int max_ctx,
             char *err, size_t err_len) {
    return guarded(err, err_len, [&] {
        if (e->model) throw std::logic_error("model already loaded");
        // FLM calls exit(1) on a missing config.json.
        for (const char *name : {"config.json", "model.q4nx"}) {
            auto path = std::filesystem::path(model_dir) / name;
            if (!std::filesystem::is_regular_file(path))
                throw std::runtime_error("missing " + path.string());
        }
        auto config = std::make_unique<Whisper_Config>();
        config->from_pretrained(model_dir);
        // libwhisper_npu names the xclbin directory after the model's.
        config->model_name = xclbin_set;
        int vocab = config->get("vocab_size");
        auto model = std::make_unique<whisper_npu>(*config, e->npu.get(), max_ctx);
        {
            Q4NX q4nx(model_dir);
            model->load_weights(q4nx);
        }
        model->clear_context();
        e->config = std::move(config);
        e->model = std::move(model);
        e->vocab = vocab;
    });
}

int mnw_vocab_size(const mnw_engine *e) { return e->vocab; }

int mnw_encode(mnw_engine *e, const uint16_t *mel, size_t n, char *err, size_t err_len) {
    return guarded(err, err_len, [&] {
        if (n != e->mel.size()) throw std::invalid_argument("mel must be 128x3000");
        std::memcpy(static_cast<void *>(e->mel.data()), mel, n * sizeof(uint16_t));
        e->loaded().encode_audio(e->mel);
        e->loaded().clear_context();
    });
}

int mnw_decode_step(mnw_engine *e, int token, float *logits, size_t n, char *err,
                    size_t err_len) {
    return guarded(err, err_len, [&] {
        buffer<bf16> out = e->loaded().decode_audio(token);
        if (n < out.size()) throw std::invalid_argument("logits buffer smaller than vocab");
        for (size_t i = 0; i < out.size(); ++i) logits[i] = float(out[i]);
    });
}

int mnw_reset(mnw_engine *e, char *err, size_t err_len) {
    return guarded(err, err_len, [&] { e->loaded().clear_context(); });
}

void mnw_destroy(mnw_engine *e) { delete e; }

}  // extern "C"
