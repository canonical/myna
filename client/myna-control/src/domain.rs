use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use myna_core::language::ModelFamily;
use serde::Deserialize;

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

/// The models snapd lists and the ones `myna:backend` is connected to.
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

    /// With several connected, `preferred` (Myna's model, by snap) is the
    /// active one when it is among them; otherwise nothing changes.
    #[must_use]
    pub fn prefer(mut self, preferred: Option<&str>) -> Self {
        if let ActiveBackendState::MultiplyConnected(backends) = &self.active_state {
            if let Some(backend) = backends
                .iter()
                .find(|backend| Some(backend.provider()) == preferred)
            {
                self.active_state = ActiveBackendState::Connected(backend.clone());
            }
        }
        self
    }

    /// Every model `myna:backend` is connected to.
    pub fn connected(&self) -> &[BackendIdentity] {
        &self.connected
    }

    /// The same models listed and connected as `other`, whichever is
    /// Myna's: the preference is a setting, not snapd's state.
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

/// Content id of the slots Myna's `backend` plug can connect to.
pub const PROVIDER_CONTENT_ID: &str = "inference-provider";

/// The `task` slot attribute of a provider that transcribes speech. Other
/// inference snaps, LLMs such as gemma4, share [`PROVIDER_CONTENT_ID`].
pub const SPEECH_TO_TEXT_TASK: &str = "speech-to-text";

/// One content slot as `GET /v2/connections?select=all&interface=content`
/// lists it: its own attributes and the plugs connected to it.
#[derive(Clone, Debug, Deserialize)]
pub struct ContentSlot {
    pub(crate) snap: String,
    pub(crate) slot: String,
    #[serde(default)]
    attrs: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    connections: Vec<PlugReference>,
}

#[derive(Clone, Debug, Deserialize)]
struct PlugReference {
    snap: String,
    plug: String,
}

/// The `result` of that request. Its `established` and `plugs` lists say
/// nothing the slots do not.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct ContentConnections {
    #[serde(default)]
    pub(crate) slots: Vec<ContentSlot>,
}

impl ContentConnections {
    /// Whether `myna:backend` is connected to a slot of `snap`.
    pub fn feeds_myna(&self, snap: &str) -> bool {
        self.slots.iter().any(|s| s.snap == snap && s.feeds_myna())
    }

    /// Every snap `myna:backend` is connected to: models and providers.
    pub fn feeding_myna(&self) -> BTreeSet<String> {
        self.slots
            .iter()
            .filter(|s| s.feeds_myna())
            .map(|s| s.snap.clone())
            .collect()
    }

    /// The speech model snaps `myna:backend` is connected to.
    pub fn speech_models(&self) -> Vec<String> {
        let mut snaps: Vec<String> = self
            .slots
            .iter()
            .filter(|s| s.is_model() && s.feeds_myna())
            .map(|s| s.snap.clone())
            .collect();
        snaps.dedup();
        snaps
    }
}

impl ContentSlot {
    /// A [`PROVIDER_CONTENT_ID`] slot of a known Myna family's snap, or one
    /// whose `task` is [`SPEECH_TO_TEXT_TASK`]. The store rejects the
    /// attribute, so only the unpublished fake backend carries it.
    pub(crate) fn is_model(&self) -> bool {
        let attribute = |key: &str| self.attrs.get(key).and_then(serde_json::Value::as_str);
        attribute("content") == Some(PROVIDER_CONTENT_ID)
            && (attribute("task") == Some(SPEECH_TO_TEXT_TASK)
                || ModelFamily::from_id(&self.snap).is_some())
    }

    /// A text model or voice provider's slot, connected beside the speech
    /// model.
    pub(crate) fn is_helper_provider(&self) -> bool {
        crate::addons::is_addon(&self.snap)
    }

    pub(crate) fn feeds_myna(&self) -> bool {
        self.connections
            .iter()
            .any(|plug| plug.snap == "myna" && plug.plug == "backend")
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
}

impl BackendStatus {
    pub fn services(&self) -> &[ServiceHealth] {
        &self.services
    }
}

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
}

impl EngineOption {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn compatible(&self) -> bool {
        self.compatible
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BackendSurface {
    SnapInventory,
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

    pub fn set_modelctl_config(&mut self, configuration: BackendConfiguration) {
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
