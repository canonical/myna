// The body of Whisper::load_model and the NPU calls of Whisper::generate in
// FastFlowLM's src/common/whisper/modeling_whisper.cpp, without the front end,
// tokenizer and sampler. Built against flm-dev-kit/FLM_DLL/include, the
// headers the engine libraries are built from.
#include "myna_npu_whisper.h"

#include <cstring>
#include <filesystem>
#include <fstream>
#include <memory>
#include <stdexcept>
#include <string>

#include "models/whisper/whisper_npu.hpp"
#include "npu_utils/flm_runtime.hpp"

#ifndef MNW_FLM_VERSION
#define MNW_FLM_VERSION "unknown"
#endif

namespace {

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

// What FastFlowLM's Whisper_Config::from_pretrained does (src/include/lm_config.hpp),
// which lives in the flm application, not in the engine: Whisper's dimensions
// under the canonical keys, the vocabulary rounded up to the model file's
// multiple of 32.
static std::unique_ptr<Whisper_Config> whisper_config(const std::string &model_dir,
                                                      const std::string &xclbin_root,
                                                      const std::string &xclbin_set) {
    auto config = std::make_unique<Whisper_Config>();
    config->model_path = model_dir;
    // libwhisper_npu reads <exec_path>/xclbins/<model_name>/.
    config->model_name = xclbin_set;
    config->exec_path = xclbin_root;
    std::ifstream file(std::filesystem::path(model_dir) / "config.json");
    config->_json_config = nlohmann::json::parse(file);
    nlohmann::json &json = config->_json_config;
    json["hidden_size"] = json.value("d_model", 0);
    json["intermediate_size"] = json.value("decoder_ffn_dim", 0);
    json["vocab_size"] = (json.value("vocab_size", 0) + 31) / 32 * 32;
    json["is_vlm"] = false;
    json["is_audio"] = false;
    config->flm_version = json.value("flm_version", std::string("0.0.0"));
    return config;
}

struct mnw_engine {
    std::string xclbin_root;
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
        e->xclbin_root = xclbin_root;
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
        for (const char *name : {"config.json", "model.q4nx"}) {
            auto path = std::filesystem::path(model_dir) / name;
            if (!std::filesystem::is_regular_file(path))
                throw std::runtime_error("missing " + path.string());
        }
        auto config = whisper_config(model_dir, e->xclbin_root, xclbin_set);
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
