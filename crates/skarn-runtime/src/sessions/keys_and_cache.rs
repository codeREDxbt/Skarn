//! Gateway and decision provider API key stores plus the tool-capability probe cache.

use super::*;

/// Where the gateway key comes from. Production reads the OS keyring at
/// send time (the key's only home, ARCHITECTURE.md §7.2); the hermetic
/// tests pin a fixed key (`None` = first-run, never connected) so no test
/// ever touches the real Credential Manager.
#[derive(Clone)]
pub enum ApiKeySource {
    Keyring,
    /// Keyring-free source returning `Ok(None)` without touching OS credential
    /// stores (used by headless integration tests for external CLI/ACP planes).
    NoKeyring,
    #[cfg(any(test, feature = "test-support"))]
    Fixed(Option<String>),
    #[cfg(any(test, feature = "test-support"))]
    Mutable(Arc<Mutex<Result<Option<String>, ProtocolErrorDto>>>),
}

impl ApiKeySource {
    pub(crate) fn get(&self) -> Result<Option<String>, ProtocolErrorDto> {
        match self {
            Self::Keyring => {
                match skarn_settings::keyring::api_key_get() {
                    Ok(Some(key)) => {
                        let trimmed = key.trim();
                        if !trimmed.is_empty() {
                            return Ok(Some(trimmed.to_string()));
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        return Err(ProtocolErrorDto {
                            code: "keyring_unavailable".into(),
                            message: format!("The OS keyring could not be read: {error}"),
                            retryable: true,
                            ..Default::default()
                        });
                    }
                }
                if let Some(key) = skarn_settings::env_var_with_legacy_fallback(
                    "SKARN_API_KEY",
                    "SELORA_API_KEY", // skarn-v1-migration-compat
                ) {
                    let trimmed = key.trim();
                    if !trimmed.is_empty() {
                        return Ok(Some(trimmed.to_string()));
                    }
                }
                if let Ok(key) = std::env::var("OPENAI_API_KEY") {
                    let trimmed = key.trim();
                    if !trimmed.is_empty() {
                        return Ok(Some(trimmed.to_string()));
                    }
                }
                Ok(None)
            }
            Self::NoKeyring => Ok(None),
            #[cfg(any(test, feature = "test-support"))]
            Self::Fixed(key) => Ok(key.clone()),
            #[cfg(any(test, feature = "test-support"))]
            Self::Mutable(key) => key.lock().unwrap().clone(),
        }
    }

    pub(crate) fn set(&self, value: &str) -> Result<(), ProtocolErrorDto> {
        match self {
            Self::Keyring => {
                skarn_settings::keyring::api_key_set(value).map_err(|err| ProtocolErrorDto {
                    code: "keyring_write_failed".into(),
                    message: format!("Could not save API key to secure credential manager: {err}"),
                    retryable: true,
                    ..Default::default()
                })
            }
            Self::NoKeyring => Err(ProtocolErrorDto {
                code: "keyring_write_failed".into(),
                message: "Cannot store API key on a keyring-free runtime.".into(),
                retryable: false,
                ..Default::default()
            }),
            #[cfg(any(test, feature = "test-support"))]
            Self::Fixed(_) => Err(ProtocolErrorDto {
                code: "keyring_write_failed".into(),
                message: "Cannot overwrite fixed test API key.".into(),
                retryable: false,
                ..Default::default()
            }),
            #[cfg(any(test, feature = "test-support"))]
            Self::Mutable(slot) => {
                *slot.lock().unwrap() = Ok(Some(value.to_owned()));
                Ok(())
            }
        }
    }

    pub(crate) fn delete(&self) -> Result<(), ProtocolErrorDto> {
        match self {
            Self::Keyring => {
                skarn_settings::keyring::api_key_delete().map_err(|err| ProtocolErrorDto {
                    code: "keyring_delete_failed".into(),
                    message: format!("Could not remove API key from keyring: {err}"),
                    retryable: true,
                    ..Default::default()
                })
            }
            Self::NoKeyring => Ok(()),
            #[cfg(any(test, feature = "test-support"))]
            Self::Fixed(_) => Ok(()),
            #[cfg(any(test, feature = "test-support"))]
            Self::Mutable(slot) => {
                *slot.lock().unwrap() = Ok(None);
                Ok(())
            }
        }
    }

    pub(crate) fn is_test_override(&self) -> bool {
        match self {
            Self::Keyring => false,
            Self::NoKeyring => true,
            #[cfg(any(test, feature = "test-support"))]
            Self::Fixed(_) | Self::Mutable(_) => true,
        }
    }
}

/// Strict OS-keyring storage for Stage 4 BYOK decision provider keys.
/// Zero plaintext settings fallback; test states use an isolated in-memory map
/// so unit tests never touch the OS Credential Manager.
#[derive(Clone)]
pub(crate) enum DecisionKeyStore {
    Keyring,
    #[cfg(any(test, feature = "test-support"))]
    InMemory(Arc<Mutex<BTreeMap<DecisionProviderKindDto, String>>>),
}

impl DecisionKeyStore {
    pub(super) fn from_api_source(source: &ApiKeySource) -> Self {
        if source.is_test_override() {
            #[cfg(any(test, feature = "test-support"))]
            {
                return Self::InMemory(Arc::new(Mutex::new(BTreeMap::new())));
            }
        }
        Self::Keyring
    }

    pub(crate) fn get(
        &self,
        kind: DecisionProviderKindDto,
    ) -> Result<Option<String>, ProtocolErrorDto> {
        if kind == DecisionProviderKindDto::Laya {
            return Ok(None);
        }
        match self {
            Self::Keyring => {
                let res = match kind {
                    DecisionProviderKindDto::Jev => skarn_settings::keyring::jev_key_get(),
                    DecisionProviderKindDto::Gemini => {
                        skarn_settings::keyring::gemini_decisions_key_get()
                    }
                    DecisionProviderKindDto::Custom => {
                        skarn_settings::keyring::custom_decision_key_get()
                    }
                    DecisionProviderKindDto::Laya => Ok(None),
                };
                match res {
                    Ok(Some(v)) if !v.trim().is_empty() => Ok(Some(v.trim().to_owned())),
                    Ok(_) => Ok(None),
                    Err(err) => Err(ProtocolErrorDto {
                        code: "keyring_unavailable".into(),
                        message: format!(
                            "Could not read decision provider key from keyring: {err}"
                        ),
                        retryable: true,
                        ..Default::default()
                    }),
                }
            }
            #[cfg(any(test, feature = "test-support"))]
            Self::InMemory(map) => Ok(map
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get(&kind)
                .cloned()),
        }
    }

    pub(crate) fn has_key(&self, kind: DecisionProviderKindDto) -> bool {
        matches!(self.get(kind), Ok(Some(_)))
    }

    pub(crate) fn set(
        &self,
        kind: DecisionProviderKindDto,
        value: &str,
    ) -> Result<(), ProtocolErrorDto> {
        if kind == DecisionProviderKindDto::Laya {
            return Err(ProtocolErrorDto {
                code: "invalid_decision_provider".into(),
                message: "Laya is a local runtime and does not use an API key.".into(),
                retryable: false,
                ..Default::default()
            });
        }
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return Err(ProtocolErrorDto {
                code: "invalid_api_key".into(),
                message: "Decision provider API key cannot be empty.".into(),
                retryable: false,
                ..Default::default()
            });
        }
        match self {
            Self::Keyring => {
                let res = match kind {
                    DecisionProviderKindDto::Jev => skarn_settings::keyring::jev_key_set(trimmed),
                    DecisionProviderKindDto::Gemini => {
                        skarn_settings::keyring::gemini_decisions_key_set(trimmed)
                    }
                    DecisionProviderKindDto::Custom => {
                        skarn_settings::keyring::custom_decision_key_set(trimmed)
                    }
                    DecisionProviderKindDto::Laya => unreachable!(),
                };
                res.map_err(|err| ProtocolErrorDto {
                    code: "keyring_write_failed".into(),
                    message: format!("Could not store decision provider key in keyring: {err}"),
                    retryable: true,
                    ..Default::default()
                })
            }
            #[cfg(any(test, feature = "test-support"))]
            Self::InMemory(map) => {
                map.lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(kind, trimmed.to_owned());
                Ok(())
            }
        }
    }

    pub(crate) fn delete(&self, kind: DecisionProviderKindDto) -> Result<(), ProtocolErrorDto> {
        if kind == DecisionProviderKindDto::Laya {
            return Err(ProtocolErrorDto {
                code: "invalid_decision_provider".into(),
                message: "Laya is a local runtime and does not use an API key.".into(),
                retryable: false,
                ..Default::default()
            });
        }
        match self {
            Self::Keyring => {
                let res = match kind {
                    DecisionProviderKindDto::Jev => skarn_settings::keyring::jev_key_delete(),
                    DecisionProviderKindDto::Gemini => {
                        skarn_settings::keyring::gemini_decisions_key_delete()
                    }
                    DecisionProviderKindDto::Custom => {
                        skarn_settings::keyring::custom_decision_key_delete()
                    }
                    DecisionProviderKindDto::Laya => unreachable!(),
                };
                res.map_err(|err| ProtocolErrorDto {
                    code: "keyring_delete_failed".into(),
                    message: format!("Could not delete decision provider key from keyring: {err}"),
                    retryable: true,
                    ..Default::default()
                })
            }
            #[cfg(any(test, feature = "test-support"))]
            Self::InMemory(map) => {
                map.lock().unwrap_or_else(|p| p.into_inner()).remove(&kind);
                Ok(())
            }
        }
    }
}

/// Process-wide cache of runtime tool-capability probe outcomes, keyed by
/// `(normalized_base_url, lowercase_model_id)` in memory and persisted across
/// restarts by `(normalized_provider_id, lowercase_model_id)` under
/// `<app_data_dir>/tool-capability-cache.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CachedCapabilityEntry {
    Supported,
    Unsupported(String),
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum PersistedProbeStatus {
    Verified,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct PersistedProbeRecord {
    provider_id: String,
    model_id: String,
    status: PersistedProbeStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct PersistedToolProbeCacheFile {
    #[serde(default)]
    entries: Vec<PersistedProbeRecord>,
}

#[derive(Default)]
pub struct ToolCapabilityCache {
    entries: Mutex<HashMap<(String, String), CachedCapabilityEntry>>,
    provider_entries: Mutex<HashMap<(String, String), CachedCapabilityEntry>>,
    cache_path: Mutex<Option<PathBuf>>,
}

impl ToolCapabilityCache {
    fn key(base_url: &str, model_id: &str) -> (String, String) {
        (
            base_url.trim().trim_end_matches('/').to_ascii_lowercase(),
            model_id.trim().to_ascii_lowercase(),
        )
    }

    fn provider_key(provider_id: &str, model_id: &str) -> (String, String) {
        (
            provider_id.trim().to_ascii_lowercase(),
            model_id.trim().to_ascii_lowercase(),
        )
    }

    pub(crate) fn configure_cache_path(&self, path: Option<PathBuf>) {
        *self.cache_path.lock().unwrap_or_else(|p| p.into_inner()) = path.clone();
        let Some(path) = path else {
            return;
        };
        let Ok(bytes) = std::fs::read(&path) else {
            return;
        };
        let Ok(parsed) = serde_json::from_slice::<PersistedToolProbeCacheFile>(&bytes) else {
            return;
        };
        let mut map = self
            .provider_entries
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        for record in parsed.entries {
            let pid = record.provider_id.trim().to_ascii_lowercase();
            let mid = record.model_id.trim().to_ascii_lowercase();
            if pid.is_empty() || mid.is_empty() {
                continue;
            }
            let entry = match record.status {
                PersistedProbeStatus::Verified => CachedCapabilityEntry::Supported,
                PersistedProbeStatus::Unsupported => {
                    CachedCapabilityEntry::Unsupported(record.detail.unwrap_or_else(|| {
                        format!("Model '{}' does not support tool calling.", record.model_id)
                    }))
                }
            };
            map.insert((pid, mid), entry);
        }
    }

    pub(crate) fn get(&self, base_url: &str, model_id: &str) -> Option<CachedCapabilityEntry> {
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&Self::key(base_url, model_id))
            .cloned()
    }

    pub(crate) fn get_for_provider(
        &self,
        provider_id: &str,
        model_id: &str,
    ) -> Option<CachedCapabilityEntry> {
        self.provider_entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&Self::provider_key(provider_id, model_id))
            .cloned()
    }

    pub(crate) fn get_any(
        &self,
        provider_id: &str,
        base_url: &str,
        model_id: &str,
    ) -> Option<CachedCapabilityEntry> {
        self.get_for_provider(provider_id, model_id)
            .or_else(|| self.get(base_url, model_id))
    }

    pub(crate) fn insert(&self, base_url: &str, model_id: &str, entry: CachedCapabilityEntry) {
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(Self::key(base_url, model_id), entry);
    }

    pub(crate) fn record_provider_probe(
        &self,
        provider_id: &str,
        base_url: &str,
        model_id: &str,
        entry: CachedCapabilityEntry,
    ) {
        self.insert(base_url, model_id, entry.clone());
        self.provider_entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(Self::provider_key(provider_id, model_id), entry);
        let path_opt = self
            .cache_path
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if let Some(path) = path_opt {
            let mut records: Vec<PersistedProbeRecord> = {
                let guard = self
                    .provider_entries
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                guard
                    .iter()
                    .map(|((pid, mid), cached)| match cached {
                        CachedCapabilityEntry::Supported => PersistedProbeRecord {
                            provider_id: pid.clone(),
                            model_id: mid.clone(),
                            status: PersistedProbeStatus::Verified,
                            detail: None,
                        },
                        CachedCapabilityEntry::Unsupported(reason) => PersistedProbeRecord {
                            provider_id: pid.clone(),
                            model_id: mid.clone(),
                            status: PersistedProbeStatus::Unsupported,
                            detail: Some(reason.clone()),
                        },
                    })
                    .collect()
            };
            records.sort_by(|a, b| {
                a.provider_id
                    .cmp(&b.provider_id)
                    .then_with(|| a.model_id.cmp(&b.model_id))
            });
            let file = PersistedToolProbeCacheFile { entries: records };
            if let Ok(bytes) = serde_json::to_vec_pretty(&file) {
                let _ = skarn_settings::write_atomic(&path, &bytes);
            }
        }
    }

    pub(crate) fn apply_to_model(&self, provider_id: &str, base_url: &str, model: &mut Model) {
        if model.model_category != ModelCategory::Chat {
            model.tool_capability = ToolCapability::Unsupported;
            model.tool_support_status = ToolSupportStatus::Unsupported;
            return;
        }
        if let Some(cached) = self.get_any(provider_id, base_url, &model.id) {
            match cached {
                CachedCapabilityEntry::Supported => {
                    model.tool_capability = ToolCapability::Supported;
                    model.tool_support_status = ToolSupportStatus::Verified;
                }
                CachedCapabilityEntry::Unsupported(_) => {
                    model.tool_capability = ToolCapability::Unsupported;
                    model.tool_support_status = ToolSupportStatus::Unsupported;
                }
            }
        }
    }

    pub(crate) fn clear_base_url(&self, base_url: &str) {
        let normalized = base_url.trim().trim_end_matches('/').to_ascii_lowercase();
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|(url, _), _| url != &normalized);
    }
}
