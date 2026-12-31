use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// One backend a provider offers: the provider it comes from, the slot it
/// connects through and, once read, the handle its settings are written by.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct BackendIdentity {
    provider: String,
    slot_name: String,
    config_handle: Option<String>,
}

impl BackendIdentity {
    pub fn new(provider: impl Into<String>, slot_name: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            slot_name: slot_name.into(),
            config_handle: None,
        }
    }

    #[must_use]
    pub fn with_config_handle(mut self, handle: impl Into<String>) -> Self {
        self.config_handle = Some(handle.into());
        self
    }

    pub fn provider(&self) -> &str {
        &self.provider
    }

    pub fn slot(&self) -> String {
        format!("{}:{}", self.provider, self.slot_name)
    }

    pub fn config_handle(&self) -> Option<&str> {
        self.config_handle.as_deref()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientSettingKey(String);

impl ClientSettingKey {
    pub fn new(key: impl Into<String>) -> Result<Self, ValidationError> {
        let key = key.into();
        if key.trim().is_empty() {
            return Err(ValidationError::new("key", "settings key is empty"));
        }
        Ok(Self(key))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientSettingValue {
    Choice(String),
    Text(String),
    /// An integer-typed key (any `GVariant` integer width); the schema range
    /// bounds it.
    Integer(i64),
    Boolean(bool),
    /// A string-list (`as`) key, in stored order.
    List(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientSetting {
    key: ClientSettingKey,
    value: ClientSettingValue,
}

impl ClientSetting {
    pub fn new(key: ClientSettingKey, value: ClientSettingValue) -> Result<Self, ValidationError> {
        Ok(Self { key, value })
    }

    pub fn key(&self) -> &ClientSettingKey {
        &self.key
    }

    pub fn value(&self) -> &ClientSettingValue {
        &self.value
    }
}

impl ClientSettingValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Choice(value) | Self::Text(value) => Some(value),
            Self::Integer(_) | Self::Boolean(_) | Self::List(_) => None,
        }
    }

    pub fn as_integer(&self) -> Option<i64> {
        match self {
            Self::Integer(value) => Some(*value),
            Self::Choice(_) | Self::Text(_) | Self::Boolean(_) | Self::List(_) => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Boolean(value) => Some(*value),
            Self::Choice(_) | Self::Text(_) | Self::Integer(_) | Self::List(_) => None,
        }
    }

    pub fn as_list(&self) -> Option<&[String]> {
        match self {
            Self::List(values) => Some(values),
            Self::Choice(_) | Self::Text(_) | Self::Integer(_) | Self::Boolean(_) => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingRange {
    Unrestricted,
    Choices(Vec<String>),
    Range {
        minimum: ClientSettingValue,
        maximum: ClientSettingValue,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientSettingMetadata {
    key: ClientSettingKey,
    summary: Option<String>,
    description: Option<String>,
    default_value: ClientSettingValue,
    range: SettingRange,
    current_value: ClientSettingValue,
    writable: bool,
}

impl ClientSettingMetadata {
    pub fn new(
        key: ClientSettingKey,
        summary: Option<String>,
        description: Option<String>,
        default_value: ClientSettingValue,
        range: SettingRange,
        current_value: ClientSettingValue,
        writable: bool,
    ) -> Self {
        Self {
            key,
            summary,
            description,
            default_value,
            range,
            current_value,
            writable,
        }
    }

    pub fn key(&self) -> &ClientSettingKey {
        &self.key
    }

    pub fn summary(&self) -> Option<&str> {
        self.summary.as_deref()
    }

    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    pub fn default_value(&self) -> &ClientSettingValue {
        &self.default_value
    }

    pub fn range(&self) -> &SettingRange {
        &self.range
    }

    pub fn current_value(&self) -> &ClientSettingValue {
        &self.current_value
    }

    pub fn writable(&self) -> bool {
        self.writable
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ConfigValue {
    Null,
    Boolean(bool),
    Integer(i64),
    Number(f64),
    Text(String),
}

/// The user layer of a backend's configuration, as `modelctl get` prints it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BackendConfiguration {
    pub(crate) values: BTreeMap<String, ConfigValue>,
}

impl BackendConfiguration {
    pub fn get(&self, key: &str) -> Option<&ConfigValue> {
        self.values.get(key)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &ConfigValue)> {
        self.values.iter().map(|(key, value)| (key.as_str(), value))
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActiveBackendState {
    Disconnected,
    Connected(BackendIdentity),
    MultiplyConnected(Vec<BackendIdentity>),
}

/// The models the runtime lists and the ones `myna:backend` is connected to.
/// Several may be connected at once: each setup runs on its own, and the
/// active one is Myna's model, the one a setup naming none runs on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionSnapshot {
    pub(crate) backends: Vec<BackendIdentity>,
    pub(crate) active_state: ActiveBackendState,
    pub(crate) connected: Vec<BackendIdentity>,
    pub(crate) strays: Vec<BackendIdentity>,
}

impl ConnectionSnapshot {
    pub fn new(backends: Vec<BackendIdentity>, active_state: ActiveBackendState) -> Self {
        let connected = match &active_state {
            ActiveBackendState::Disconnected => Vec::new(),
            ActiveBackendState::Connected(backend) => vec![backend.clone()],
            ActiveBackendState::MultiplyConnected(backends) => backends.clone(),
        };
        Self {
            backends,
            active_state,
            connected,
            strays: Vec::new(),
        }
    }

    /// The same snapshot with `strays` connected that are no model.
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn with_strays(mut self, strays: Vec<BackendIdentity>) -> Self {
        self.strays = strays;
        self
    }

    /// With several connected, `preferred` (Myna's model, by provider) is the
    /// active one when it is among them; otherwise nothing changes.
    #[must_use]
    pub fn prefer(mut self, preferred: Option<&str>) -> Self {
        if let ActiveBackendState::MultiplyConnected(backends) = &self.active_state
            && let Some(backend) = backends
                .iter()
                .find(|backend| Some(backend.provider()) == preferred)
        {
            self.active_state = ActiveBackendState::Connected(backend.clone());
        }
        self
    }

    /// Every model `myna:backend` is connected to.
    pub fn connected(&self) -> &[BackendIdentity] {
        &self.connected
    }

    /// The same models listed and connected as `other`, whichever is
    /// Myna's: the preference is a setting, not the runtime's state.
    pub fn same_wiring(&self, other: &Self) -> bool {
        (&self.backends, &self.connected, &self.strays)
            == (&other.backends, &other.connected, &other.strays)
    }

    /// Slots `myna:backend` is connected to that are no model: an LLM's
    /// provider, or a slot whose content id changed under the connection.
    pub fn strays(&self) -> &[BackendIdentity] {
        &self.strays
    }

    pub fn backends(&self) -> &[BackendIdentity] {
        &self.backends
    }

    pub fn active_state(&self) -> ActiveBackendState {
        self.active_state.clone()
    }
}

/// Which providers feed the daemon and which of them are speech models: the
/// standing of every provider on the machine, as the runtime reads it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProviderStanding {
    feeding: BTreeSet<String>,
    speech_models: Vec<String>,
    default_speech: Option<String>,
}

impl ProviderStanding {
    pub fn new(feeding: BTreeSet<String>, speech_models: Vec<String>) -> Self {
        Self {
            feeding,
            speech_models,
            default_speech: None,
        }
    }

    /// The model the daemon says it uses for a setup that names none.
    #[must_use]
    pub fn with_default_speech(mut self, default_speech: Option<String>) -> Self {
        self.default_speech = default_speech;
        self
    }

    pub fn default_speech(&self) -> Option<&str> {
        self.default_speech.as_deref()
    }

    /// Whether the daemon is fed by `provider`.
    pub fn feeds_myna(&self, provider: &str) -> bool {
        self.feeding.contains(provider)
    }

    /// Every provider feeding the daemon: models and helpers.
    pub fn feeding_myna(&self) -> BTreeSet<String> {
        self.feeding.clone()
    }

    /// The speech model providers feeding the daemon.
    pub fn speech_models(&self) -> Vec<String> {
        self.speech_models.clone()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServiceState {
    Active,
    Inactive,
    Failed,
    Unknown(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceHealth {
    pub(crate) name: String,
    pub(crate) state: ServiceState,
}

impl ServiceHealth {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn is_active(&self) -> bool {
        self.state == ServiceState::Active
    }

    pub fn state(&self) -> &ServiceState {
        &self.state
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BackendStatus {
    pub(crate) services: Vec<ServiceHealth>,
    pub(crate) notices: Vec<String>,
}

impl BackendStatus {
    /// What modelctl says needs attention, such as no model fitting the
    /// machine. Already worded, and naming the command to run.
    pub fn notices(&self) -> &[String] {
        &self.notices
    }

    /// Whether modelctl says no model fits the engine the backend sits on:
    /// the state `use-engine --auto` leaves.
    pub fn no_model_fits(&self) -> bool {
        self.notices
            .iter()
            .any(|notice| notice.starts_with(NO_MODEL_NOTICE))
    }

    pub fn services(&self) -> &[ServiceHealth] {
        &self.services
    }
}

const NO_MODEL_NOTICE: &str = "No model for ";

#[derive(Clone, Debug, PartialEq)]
pub struct ModelOption {
    pub(crate) name: String,
}

impl ModelOption {
    pub fn name(&self) -> &str {
        &self.name
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelOptions {
    pub(crate) active: Option<String>,
    pub(crate) options: Vec<ModelOption>,
}

impl ModelOptions {
    pub fn active(&self) -> Option<&str> {
        self.active.as_deref()
    }

    pub fn options(&self) -> &[ModelOption] {
        &self.options
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EngineOption {
    pub(crate) name: String,
    pub(crate) compatible: bool,
    /// The settings the engine declares; empty when its snap does not say.
    pub(crate) keys: Vec<String>,
}

impl EngineOption {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn compatible(&self) -> bool {
        self.compatible
    }

    fn declares(&self, key: &str) -> bool {
        self.keys.iter().any(|declared| {
            key == declared
                || key
                    .strip_prefix(declared.as_str())
                    .is_some_and(|rest| rest.starts_with('.'))
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EngineOptions {
    pub(crate) active: Option<String>,
    pub(crate) options: Vec<EngineOption>,
}

impl EngineOptions {
    pub fn active(&self) -> Option<&str> {
        self.active.as_deref()
    }

    pub fn options(&self) -> &[EngineOption] {
        &self.options
    }

    /// Whether the active engine takes `key`. One that no engine declares
    /// is the backend's own and stays; one that only some engines declare
    /// is hidden under the others, which ignore it.
    pub fn takes(&self, key: &str) -> bool {
        let Some(active) = self
            .active()
            .and_then(|name| self.options.iter().find(|engine| engine.name == name))
        else {
            return true;
        };
        active.declares(key) || !self.options.iter().any(|engine| engine.declares(key))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BackendSurface {
    Inventory,
    Connections,
    ModelctlApp,
    ModelctlConfig,
    Status,
    Models,
    Engines,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendSurfaceError {
    surface: BackendSurface,
    message: String,
    stderr: String,
}

impl BackendSurfaceError {
    pub fn new(
        surface: BackendSurface,
        message: impl Into<String>,
        stderr: impl Into<String>,
    ) -> Self {
        Self {
            surface,
            message: message.into(),
            stderr: stderr.into(),
        }
    }

    pub fn surface(&self) -> BackendSurface {
        self.surface
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn stderr(&self) -> &str {
        &self.stderr
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BackendSnapshot {
    identity: BackendIdentity,
    configuration: BackendConfiguration,
    status: Option<BackendStatus>,
    models: Option<ModelOptions>,
    engines: Option<EngineOptions>,
    device: Option<String>,
    errors: BTreeMap<BackendSurface, BackendSurfaceError>,
}

impl BackendSnapshot {
    pub fn empty(identity: BackendIdentity) -> Self {
        Self {
            identity,
            configuration: BackendConfiguration::default(),
            status: None,
            models: None,
            engines: None,
            device: None,
            errors: BTreeMap::new(),
        }
    }

    pub fn identity(&self) -> &BackendIdentity {
        &self.identity
    }

    pub fn configuration(&self) -> &BackendConfiguration {
        &self.configuration
    }

    pub fn status(&self) -> Option<&BackendStatus> {
        self.status.as_ref()
    }

    pub fn models(&self) -> Option<&ModelOptions> {
        self.models.as_ref()
    }

    pub fn engines(&self) -> Option<&EngineOptions> {
        self.engines.as_ref()
    }

    /// Where the backend says it runs now (`cpu`, `gpu`, `npu`), whatever it
    /// was asked for.
    pub fn device(&self) -> Option<&str> {
        self.device.as_deref()
    }

    pub fn errors(&self) -> &BTreeMap<BackendSurface, BackendSurfaceError> {
        &self.errors
    }

    pub fn error(&self, surface: BackendSurface) -> Option<&BackendSurfaceError> {
        self.errors.get(&surface)
    }

    /// The current value of a setting row, with the active model and engine
    /// standing in for the `model` and `engine` keys.
    pub fn value(&self, key: &str) -> Option<ConfigValue> {
        let selected = match key {
            "model" => self.models().and_then(ModelOptions::active),
            "engine" => self.engines().and_then(EngineOptions::active),
            _ => return self.configuration.get(key).cloned(),
        };
        selected.map(|value| ConfigValue::Text(value.to_owned()))
    }

    pub fn set_identity(&mut self, identity: BackendIdentity) {
        self.identity = identity;
    }

    pub fn set_backend_configuration(&mut self, configuration: BackendConfiguration) {
        self.configuration = configuration;
    }

    pub fn set_status(&mut self, status: BackendStatus) {
        self.status = Some(status);
    }

    pub fn set_models(&mut self, models: ModelOptions) {
        self.models = Some(models);
    }

    pub fn set_engines(&mut self, engines: EngineOptions) {
        self.engines = Some(engines);
    }

    pub fn set_device(&mut self, device: Option<String>) {
        self.device = device;
    }

    pub fn add_error(&mut self, error: BackendSurfaceError) {
        self.errors.insert(error.surface(), error);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StagedChange {
    key: String,
    proposed: ConfigValue,
}

impl StagedChange {
    #[expect(
        clippy::needless_pass_by_value,
        reason = "public constructor compares original and proposed ConfigValue by value"
    )]
    pub fn new(
        key: impl Into<String>,
        original: ConfigValue,
        proposed: ConfigValue,
    ) -> Result<Self, ValidationError> {
        let key = key.into();
        if key.trim().is_empty() {
            return Err(ValidationError::new("key", "configuration key is empty"));
        }
        if original == proposed {
            return Err(ValidationError::new(&key, "staged value is unchanged"));
        }
        Ok(Self { key, proposed })
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn proposed(&self) -> &ConfigValue {
        &self.proposed
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandResult {
    executable: String,
    arguments: Vec<String>,
    exit_status: Option<i32>,
    stdout: String,
    stderr: String,
}

impl CommandResult {
    pub fn new(
        executable: impl Into<String>,
        arguments: Vec<String>,
        exit_status: Option<i32>,
        stdout: impl Into<String>,
        stderr: impl Into<String>,
    ) -> Self {
        Self {
            executable: executable.into(),
            arguments,
            exit_status,
            stdout: stdout.into(),
            stderr: stderr.into(),
        }
    }

    pub fn executable(&self) -> &str {
        &self.executable
    }

    pub fn arguments(&self) -> &[String] {
        &self.arguments
    }

    pub fn exit_status(&self) -> Option<i32> {
        self.exit_status
    }

    pub fn stdout(&self) -> &str {
        &self.stdout
    }

    pub fn stderr(&self) -> &str {
        &self.stderr
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationError {
    field: String,
    message: String,
}

impl ValidationError {
    pub fn new(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for ValidationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.field, self.message)
    }
}

impl std::error::Error for ValidationError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    source: &'static str,
    message: String,
}

impl ParseError {
    pub(crate) fn new(source: &'static str, message: impl Into<String>) -> Self {
        Self {
            source,
            message: message.into(),
        }
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "used as serde_json::Error map_err adapter"
    )]
    pub(crate) fn json(source: &'static str, error: serde_json::Error) -> Self {
        Self::new(source, error.to_string())
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.source, self.message)
    }
}

impl std::error::Error for ParseError {}
