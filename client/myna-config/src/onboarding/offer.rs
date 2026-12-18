use myna_core::language::ModelFamily;

/// The model the wizard installs and what installing it downloads. Its
/// snap's install hook picks an engine and fetches that engine's model, so a
/// plain install is a working backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelOffer {
    pub family: ModelFamily,
    pub download_bytes: u64,
    /// The install hook may still pick the CPU engine, as it does for a GPU
    /// with no driver, and download less.
    pub upper_bound: bool,
    /// An additional component not fetched by the snap's install hook.
    pub component: Option<&'static str>,
}

impl ModelOffer {
    pub fn snap(&self) -> &'static str {
        self.family.snap_name()
    }

    /// `snap install`'s target, also accepted by the snapd adapter.
    pub fn install_target(&self) -> String {
        match self.component {
            Some(component) => format!("{}+{component}", self.snap()),
            None => self.snap().to_owned(),
        }
    }
}

/// A download's size, or the most it may be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadSize {
    Exact(u64),
    UpTo(u64),
}

/// What installing Myna downloads.
pub const MYNA_DOWNLOAD_BYTES: u64 = 10_133_504;

// What each family's store install downloads on latest/edge, snap and the
// components its install hook fetches, as the store listed them on
// 2026-09-30 (Whisper's base model on 2026-10-11).
const PARAKEET_SNAP_BYTES: u64 = 46_194_688;
const PARAKEET_INT8_BYTES: u64 = 729_399_296;
const PARAKEET_FP32_BYTES: u64 = 2_549_030_912;
const ONNXRUNTIME_CUDA_BYTES: u64 = 1_577_467_904;
const WHISPER_SNAP_BYTES: u64 = 121_798_656;
const WHISPER_BASE_BYTES: u64 = 145_858_560;
const WHISPER_SMALL_BYTES: u64 = 483_966_976;
const WHISPER_CUDA_BYTES: u64 = 795_668_480;
const FUNASR_SNAP_BYTES: u64 = 70_057_984;
const SENSEVOICE_BYTES: u64 = 239_083_520;
// IndicConformer as packed from main on 2026-11-17, before its first store
// release: re-read these from the store once edge carries it.
const INDICCONFORMER_SNAP_BYTES: u64 = 45_510_656;
const INDICCONFORMER_HI_BYTES: u64 = 172_711_936;
// myna-nemotron on latest/edge, revision 7 and its English component
// (store API, 2026-12-04).
const NEMOTRON_SNAP_BYTES: u64 = 45_514_752;
const NEMOTRON_EN_BYTES: u64 = 803_487_744;
// Multilingual component, revision 7 (store API, 2026-12-18).
const NEMOTRON_MULTILINGUAL_BYTES: u64 = 830_545_920;
pub(crate) const NEMOTRON_MULTILINGUAL_COMPONENT: &str = "model-nemotron-3-5";

/// The only extra speech-model component Settings installs explicitly.
pub(crate) fn is_model_component(snap: &str, component: &str) -> bool {
    snap == ModelFamily::Nemotron.snap_name() && component == NEMOTRON_MULTILINGUAL_COMPONENT
}

/// Size and install target for the spoken language. Nemotron's hook selects
/// the pre-installed multilingual component instead of fetching English.
/// Unknown or automatic language needs it too, since speech may not be English.
pub fn family_offer_for_language(
    family: ModelFamily,
    nvidia_gpu: bool,
    language: Option<&str>,
) -> ModelOffer {
    let mut offer = family_offer(family, nvidia_gpu);
    let english = language
        .and_then(|language| myna_core::language::user_language(&[language]))
        .is_some_and(|language| language == "en");
    if family == ModelFamily::Nemotron && !english {
        offer.component = Some(NEMOTRON_MULTILINGUAL_COMPONENT);
        offer.download_bytes = NEMOTRON_SNAP_BYTES + NEMOTRON_MULTILINGUAL_BYTES;
    }
    offer
}

/// The family recommended for `preferred` languages, most preferred first,
/// sized for the machine.
pub fn model_offer<S: AsRef<str>>(preferred: &[S], nvidia_gpu: bool) -> ModelOffer {
    family_offer(myna_core::language::recommend(preferred), nvidia_gpu)
}

/// The spoken language to set once `offer` is installed: the user's first
/// language, when the family decodes in a set language and covers it.
pub fn spoken_language<S: AsRef<str>>(offer: &ModelOffer, preferred: &[S]) -> Option<String> {
    let family = offer.family;
    let language = myna_core::language::user_language(preferred)?;
    (family.takes_spoken_language() && family.languages().contains(&language.as_str()))
        .then_some(language)
}

/// Set `language` as the spoken language unless the user chose one; whether
/// it was set.
pub fn seed_spoken_language(
    settings: &dyn crate::ports::ClientSettings,
    language: &str,
) -> Result<bool, crate::ports::ClientSettingsError> {
    use myna_settings::settings::KEY_LANGUAGE;
    if settings.has_user_value(KEY_LANGUAGE)? {
        return Ok(false);
    }
    settings.set(
        KEY_LANGUAGE,
        crate::domain::ClientSettingValue::Text(language.to_owned()),
    )?;
    Ok(true)
}

/// `family`, sized for the engine its install hook will pick: with an
/// NVIDIA GPU, Parakeet fetches the CUDA runtime and the fp32 model instead
/// of int8, and Whisper its CUDA runtime and the small model instead of base.
/// `FunASR`, `IndicConformer` and Nemotron have one CPU engine; Nemotron
/// installs its English model.
pub fn family_offer(family: ModelFamily, nvidia_gpu: bool) -> ModelOffer {
    let (snap, cpu, gpu) = match family {
        ModelFamily::Parakeet => (
            PARAKEET_SNAP_BYTES,
            PARAKEET_INT8_BYTES,
            Some(ONNXRUNTIME_CUDA_BYTES + PARAKEET_FP32_BYTES),
        ),
        ModelFamily::Whisper => (
            WHISPER_SNAP_BYTES,
            WHISPER_BASE_BYTES,
            Some(WHISPER_CUDA_BYTES + WHISPER_SMALL_BYTES),
        ),
        ModelFamily::FunAsr => (FUNASR_SNAP_BYTES, SENSEVOICE_BYTES, None),
        ModelFamily::IndicConformer => (INDICCONFORMER_SNAP_BYTES, INDICCONFORMER_HI_BYTES, None),
        ModelFamily::Nemotron => (NEMOTRON_SNAP_BYTES, NEMOTRON_EN_BYTES, None),
    };
    let gpu = gpu.filter(|_| nvidia_gpu);
    ModelOffer {
        family,
        download_bytes: snap + gpu.unwrap_or(cpu),
        upper_bound: gpu.is_some(),
        component: None,
    }
}
