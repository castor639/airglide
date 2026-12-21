//! Model profile editor state (`ProfileSetupModel`). The UI owns the async tasks; this type
//! owns the rules: generation tokens reject stale discovery/probe results, discovery never
//! grants more screen/input consent than the user already gave, keys stay bound to their
//! destination and are migrated or removed with it.

use super::store::ConfigStore;
use super::{ModelLibrary, ProviderKind, ProviderProfile, Settings};
use crate::error::UserIssue;
use crate::presentation::permissions::{PermissionKind, PermissionReport};
use crate::providers::catalog::CatalogDiscoveryStatus;
use crate::providers::catalog::{
    ModelCatalog, ModelRecommendation, ModelSpec, ProbeResult, ProbeStatus,
};
use crate::providers::client::Client;
use crate::traits::desktop::SecretVault;

#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum DiscoveryState {
    Idle,
    Discovering,
    Loaded(ModelCatalog),
    Failed {
        message: String,
        retryable: bool,
        gaps: Vec<String>,
    },
    Cancelled,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ProbeRunState {
    Idle,
    Probing,
    Succeeded(ProbeResult),
    Failed {
        message: String,
        result: Option<ProbeResult>,
    },
    Cancelled,
}

/// A started discovery or probe: run it with these values, then hand the result back.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingRequest {
    pub token: u64,
    pub settings: Settings,
    pub secret: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProfileSetup {
    pub library: ModelLibrary,
    pub draft: ProviderProfile,
    pub key: String,
    pub remove: bool,
    pub error: String,
    pub discovery: DiscoveryState,
    pub probe: ProbeRunState,
    pub manual_entry_expanded: bool,
    discovery_generation: u64,
    probe_generation: u64,
}

impl ProfileSetup {
    pub fn new(library: ModelLibrary, launch_settings: Option<Settings>) -> Self {
        let draft = match launch_settings {
            Some(mut local) => {
                local.key_scope = Some(uuid::Uuid::new_v4());
                ProviderProfile::new(local)
            }
            None => library.active().cloned().unwrap_or_default(),
        };
        Self {
            library,
            draft,
            key: String::new(),
            remove: false,
            error: String::new(),
            discovery: DiscoveryState::Idle,
            probe: ProbeRunState::Idle,
            manual_entry_expanded: false,
            discovery_generation: 0,
            probe_generation: 0,
        }
    }

    pub fn original(&self) -> Option<&ProviderProfile> {
        self.library.profile(self.draft.id)
    }

    pub fn is_fresh_install(&self) -> bool {
        self.library.profiles.is_empty() && self.original().is_none()
    }

    pub fn keeps_account(&self) -> bool {
        match (
            self.original().and_then(|o| o.settings.account().ok()),
            self.draft.settings.account().ok(),
        ) {
            (Some(old), Some(new)) => old == new,
            _ => false,
        }
    }

    pub async fn has_stored_key(&self, vault: &dyn SecretVault) -> bool {
        let Some(account) = self.original().and_then(|o| o.settings.account().ok()) else {
            return false;
        };
        vault
            .read(&account)
            .await
            .map(|k| !k.is_empty())
            .unwrap_or(false)
    }

    fn trimmed_settings(&self) -> Settings {
        let mut settings = self.draft.settings.clone();
        settings.model = settings.model.trim().to_string();
        settings.endpoint = settings.endpoint.trim().to_string();
        settings
    }

    /// Only the model segment may vary when reusing a saved key.
    fn same_destination(&self) -> bool {
        let Some(prior) = self.original().map(|o| &o.settings) else {
            return false;
        };
        if prior.provider != self.draft.settings.provider
            || prior.key_scope != self.draft.settings.key_scope
            || prior.endpoint != self.trimmed_settings().endpoint
        {
            return false;
        }
        match (
            prior.validated_endpoint_url(),
            self.draft.settings.validated_endpoint_url(),
        ) {
            (Ok(old), Ok(new)) => {
                old.host_str() == new.host_str()
                    && old.port_or_known_default() == new.port_or_known_default()
                    && old.scheme() == new.scheme()
            }
            _ => false,
        }
    }

    pub async fn key_status_label(&self, vault: &dyn SecretVault) -> String {
        self.key_status_label_with(self.has_stored_key(vault).await)
    }

    /// `key_status_label` with the saved-key check already done (`stored`).
    pub fn key_status_label_with(&self, stored: bool) -> String {
        if self.remove {
            return "Saved key will be removed on save.".into();
        }
        if !self.key.trim().is_empty() {
            return "New API key ready to save in the keyring.".into();
        }
        if self.keeps_account() && stored {
            return "Using saved keyring key.".into();
        }
        if self.same_destination() && stored {
            return "Using this profile’s saved key for the new model.".into();
        }
        if self.original().is_some() && !self.same_destination() {
            return "Destination changed. Enter a key for this endpoint if required.".into();
        }
        if self.draft.settings.is_local_endpoint() {
            return "Local endpoint — API key optional.".into();
        }
        "Enter an API key to discover models or run commands.".into()
    }

    pub fn loaded_catalog(&self) -> Option<&ModelCatalog> {
        match &self.discovery {
            DiscoveryState::Loaded(catalog) => Some(catalog),
            _ => None,
        }
    }

    pub fn selected_candidate(&self) -> Option<&ModelSpec> {
        self.loaded_catalog()?.candidate(&self.draft.settings.model)
    }

    /// The configured model when the listing does not contain it.
    pub fn unlisted_model_id(&self) -> Option<String> {
        let catalog = self.loaded_catalog()?;
        let listed = matches!(
            catalog.status,
            CatalogDiscoveryStatus::Listed | CatalogDiscoveryStatus::EmptyCatalog
        );
        (listed && !self.draft.settings.model.is_empty() && self.selected_candidate().is_none())
            .then(|| self.draft.settings.model.clone())
    }

    pub fn select_profile(&mut self, profile: ProviderProfile) {
        self.cancel_async_work();
        self.draft = profile;
        self.clear_key_and_status();
    }

    pub fn begin_new_profile(&mut self) {
        self.cancel_async_work();
        self.draft = ProviderProfile::default();
        self.clear_key_and_status();
    }

    pub fn select_provider(&mut self, provider: ProviderKind) {
        if provider == self.draft.settings.provider {
            return;
        }
        self.cancel_async_work();
        let scope = self.draft.settings.key_scope;
        self.draft.settings = Settings {
            key_scope: scope,
            ..Settings::new(provider, provider.default_endpoint(), "")
        };
        self.draft.discovery = None;
        self.clear_key_and_status();
    }

    pub fn endpoint_changed(&mut self) {
        self.key.clear();
        self.draft.discovery = None;
        self.draft.settings.screen_context = Some(false);
        self.draft.settings.allow_actions = false;
        self.credentials_changed();
    }

    pub fn credentials_changed(&mut self) {
        self.cancel_async_work();
        self.error.clear();
        self.discovery = DiscoveryState::Idle;
        self.probe = ProbeRunState::Idle;
        if !self.keeps_account() {
            self.remove = false;
        }
    }

    /// Picking a model never widens consent beyond what was already enabled.
    pub fn select_candidate(&mut self, candidate: &ModelSpec) {
        self.cancel_probe(false);
        let screen = self.draft.settings.uses_screen();
        let actions = self.draft.settings.allow_actions;
        let catalog = self.loaded_catalog().cloned();
        self.draft.apply_candidate(candidate, catalog.as_ref());
        self.draft.settings.screen_context = Some(screen && self.draft.settings.uses_screen());
        self.draft.settings.allow_actions = actions && self.draft.settings.allow_actions;
        self.error.clear();
        self.probe = ProbeRunState::Idle;
    }

    /// Applying a recommendation is the explicit opt-in to its capabilities.
    pub fn apply_recommendation(&mut self, recommendation: &ModelRecommendation) {
        self.cancel_probe(false);
        let catalog = self.loaded_catalog().cloned();
        self.draft
            .apply_recommendation(recommendation, catalog.as_ref());
        self.error.clear();
        self.probe = ProbeRunState::Idle;
    }

    pub fn clear_key_and_status(&mut self) {
        self.key.clear();
        self.remove = false;
        self.error.clear();
        self.discovery = DiscoveryState::Idle;
        self.probe = ProbeRunState::Idle;
        self.manual_entry_expanded = false;
    }

    pub fn cancel_async_work(&mut self) {
        self.cancel_discovery(false);
        self.cancel_probe(false);
    }

    pub fn cancel_discovery(&mut self, mark_cancelled: bool) {
        self.discovery_generation += 1;
        if mark_cancelled && self.discovery == DiscoveryState::Discovering {
            self.discovery = DiscoveryState::Cancelled;
        }
    }

    pub fn cancel_probe(&mut self, mark_cancelled: bool) {
        self.probe_generation += 1;
        if mark_cancelled && self.probe == ProbeRunState::Probing {
            self.probe = ProbeRunState::Cancelled;
        }
    }

    pub async fn resolve_effective_key(
        &self,
        vault: &dyn SecretVault,
    ) -> Result<String, UserIssue> {
        if self.remove {
            return Ok(String::new());
        }
        let entered = self.key.trim();
        if !entered.is_empty() {
            return Ok(entered.to_string());
        }
        if let Some(original) = self.original()
            && self.same_destination()
        {
            return vault
                .read(&original.settings.account()?)
                .await
                .map_err(UserIssue::from);
        }
        Ok(String::new())
    }

    /// Starts discovery; `None` when it failed synchronously (state already updated).
    pub async fn begin_discovery(&mut self, vault: &dyn SecretVault) -> Option<PendingRequest> {
        let secret = self.resolve_effective_key(vault).await;
        self.begin_discovery_with(secret)
    }

    /// `begin_discovery` with the effective key already resolved.
    pub fn begin_discovery_with(
        &mut self,
        secret: Result<String, UserIssue>,
    ) -> Option<PendingRequest> {
        self.cancel_discovery(false);
        self.error.clear();
        let settings = self.trimmed_settings();
        if settings.endpoint.is_empty() {
            self.discovery = DiscoveryState::Failed {
                message: "Enter an endpoint URL before discovering models.".into(),
                retryable: false,
                gaps: vec![],
            };
            return None;
        }
        let secret = match secret {
            Ok(secret) => secret,
            Err(issue) => {
                self.discovery = DiscoveryState::Failed {
                    message: issue.0,
                    retryable: false,
                    gaps: vec![],
                };
                return None;
            }
        };
        self.discovery_generation += 1;
        self.discovery = DiscoveryState::Discovering;
        Some(PendingRequest {
            token: self.discovery_generation,
            settings,
            secret,
        })
    }

    /// Applies a discovery result unless it is stale.
    pub fn finish_discovery(
        &mut self,
        pending: &PendingRequest,
        result: Result<ModelCatalog, UserIssue>,
    ) {
        if pending.token != self.discovery_generation {
            return;
        }
        let secret = &pending.secret;
        let catalog = match result {
            Err(issue) => {
                self.manual_entry_expanded = true;
                self.discovery = DiscoveryState::Failed {
                    message: Self::sanitize(&issue.0, secret),
                    retryable: true,
                    gaps: vec![],
                };
                return;
            }
            Ok(catalog) => catalog,
        };
        if let Some(issue) = catalog.error() {
            self.manual_entry_expanded = true;
            self.discovery = DiscoveryState::Failed {
                message: Self::sanitize(&issue.0, secret),
                retryable: catalog.retryable,
                gaps: catalog
                    .gaps
                    .iter()
                    .map(|g| Self::sanitize(g, secret))
                    .collect(),
            };
            return;
        }
        self.discovery = DiscoveryState::Loaded(catalog.clone());
        let screen_consent = self.draft.settings.uses_screen();
        let action_consent = self.draft.settings.allow_actions;
        let current = self.draft.settings.model.trim().to_string();
        if current.is_empty() {
            if let Some(recommendation) = &catalog.recommendation {
                self.draft
                    .apply_recommendation(recommendation, Some(&catalog));
            } else if let Some(first) = catalog.candidates.first() {
                self.draft.apply_candidate(first, Some(&catalog));
            } else {
                self.manual_entry_expanded = true;
            }
        } else if let Some(matching) = catalog.candidate(&current) {
            self.draft.settings.model = matching.id.clone();
            self.draft.discovery = Some(super::ProfileDiscoverySnapshot {
                status: catalog.status,
                capabilities: Some(matching.capabilities.clone()),
                provenance: matching.provenance,
                pace: matching.capabilities.pace.recommended,
                last_probe: catalog.probe.clone().or_else(|| {
                    self.draft
                        .discovery
                        .as_ref()
                        .and_then(|d| d.last_probe.clone())
                }),
                gaps: matching.notes.clone(),
                updated_at: catalog.fetched_at,
            });
        } else if self.unlisted_model_id().is_some() {
            self.manual_entry_expanded = true;
            self.draft.discovery = None;
            self.cancel_probe(false);
            self.probe = ProbeRunState::Idle;
        }
        self.draft.settings.screen_context =
            Some(screen_consent && self.draft.settings.uses_screen());
        self.draft.settings.allow_actions = action_consent && self.draft.settings.allow_actions;
    }

    pub async fn begin_probe(&mut self, vault: &dyn SecretVault) -> Option<PendingRequest> {
        let secret = self.resolve_effective_key(vault).await;
        self.begin_probe_with(secret)
    }

    /// `begin_probe` with the effective key already resolved.
    pub fn begin_probe_with(
        &mut self,
        secret: Result<String, UserIssue>,
    ) -> Option<PendingRequest> {
        self.cancel_probe(false);
        self.error.clear();
        let settings = self.trimmed_settings();
        if let Err(issue) = Client::validate_settings(&settings) {
            self.probe = ProbeRunState::Failed {
                message: issue.0,
                result: None,
            };
            return None;
        }
        let secret = match secret {
            Ok(secret) => secret,
            Err(issue) => {
                self.probe = ProbeRunState::Failed {
                    message: issue.0,
                    result: None,
                };
                return None;
            }
        };
        self.probe_generation += 1;
        self.probe = ProbeRunState::Probing;
        Some(PendingRequest {
            token: self.probe_generation,
            settings,
            secret,
        })
    }

    pub fn finish_probe(
        &mut self,
        pending: &PendingRequest,
        result: Result<ProbeResult, UserIssue>,
    ) {
        if pending.token != self.probe_generation || self.trimmed_settings() != pending.settings {
            return;
        }
        match result {
            Err(issue) => {
                self.probe = ProbeRunState::Failed {
                    message: Self::sanitize(&issue.0, &pending.secret),
                    result: None,
                };
            }
            Ok(result) => {
                let sanitized = ProbeResult {
                    message: Self::sanitize(&result.message, &pending.secret),
                    ..result
                };
                if sanitized.status == ProbeStatus::Cancelled {
                    self.probe = ProbeRunState::Cancelled;
                    return;
                }
                self.draft.record_probe(&sanitized);
                self.probe = if sanitized.is_usable() {
                    ProbeRunState::Succeeded(sanitized)
                } else {
                    ProbeRunState::Failed {
                        message: sanitized.message.clone(),
                        result: Some(sanitized),
                    }
                };
            }
        }
    }

    /// Saves the draft; rolls the key back when the library cannot be written. Without a
    /// store (no config directory) the library lives in memory only.
    pub async fn save(
        &mut self,
        vault: &dyn SecretVault,
        store: Option<&ConfigStore>,
    ) -> Result<ModelLibrary, UserIssue> {
        self.cancel_async_work();
        self.draft.name = self.draft.name.trim().to_string();
        self.draft.settings = self.trimmed_settings();
        let settings = self.draft.settings.clone();
        Client::validate_settings(&settings)?;
        let account = settings.account()?;
        let entered = self.key.trim().to_string();
        let prior = match self.original() {
            Some(original) => Some(original.settings.account()?),
            None => None,
        };
        let changes_key =
            self.remove || !entered.is_empty() || prior.as_ref().is_some_and(|p| *p != account);
        let previous = if changes_key {
            vault.read(&account).await?
        } else {
            String::new()
        };
        if changes_key {
            let effective = self.resolve_effective_key(vault).await?;
            vault.write(&account, &effective).await?;
        }
        let mut updated = self.library.clone();
        updated.use_profile(Some(self.draft.clone()));
        if let Some(Err(issue)) = store.map(|s| s.save_library(&updated)) {
            if changes_key {
                let _ = vault.write(&account, &previous).await;
            }
            return Err(issue);
        }
        self.library = updated.clone();
        if let Some(prior) = prior
            && prior != account
        {
            vault.write(&prior, "").await?;
        }
        self.key.clear();
        self.remove = false;
        self.error.clear();
        Ok(updated)
    }

    pub async fn delete(
        &mut self,
        vault: &dyn SecretVault,
        store: Option<&ConfigStore>,
    ) -> Result<Option<ModelLibrary>, UserIssue> {
        let Some(original) = self.original().cloned() else {
            return Ok(None);
        };
        self.cancel_async_work();
        let mut updated = self.library.clone();
        updated.remove(original.id);
        vault.write(&original.settings.account()?, "").await?;
        if let Some(store) = store {
            store.save_library(&updated)?;
        }
        self.library = updated.clone();
        self.error.clear();
        Ok(Some(updated))
    }

    /// The line under the actions switch: what it does, or why requests to act will stop.
    pub fn actions_note(allow_actions: bool) -> &'static str {
        if allow_actions {
            "Airglide can press keys, type and press listed controls in the front app, even without screen context. It needs Desktop Control."
        } else {
            "Actions are off for this model, so it can only answer. Requests to act will say so."
        }
    }

    pub fn permission_warnings(&self, report: &PermissionReport) -> Vec<String> {
        if self.draft.settings.provider == ProviderKind::LocalProcess {
            return vec![];
        }
        let mut warnings = vec![];
        if self.draft.settings.uses_screen()
            && !report.status(PermissionKind::ScreenRecording).is_granted()
        {
            warnings.push(
                "Screen Capture is off — Airglide will send text-only requests until enabled in Permissions.".into(),
            );
        }
        if self.draft.settings.allow_actions && !report.can_control_desktop() {
            warnings.push("Desktop Control is off — desktop clicks and typing are paused until enabled in Permissions.".into());
        }
        warnings
    }

    /// Redacts a secret of at least 6 characters from a message.
    pub fn sanitize(message: &str, secret: &str) -> String {
        let trimmed = secret.trim();
        if trimmed.chars().count() < 6 {
            return message.to_string();
        }
        message.replace(trimmed, "[redacted]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presentation::permissions::PermissionStatus;
    use crate::providers::catalog::*;
    use crate::traits::desktop::MemoryVault;

    fn temp_store() -> ConfigStore {
        ConfigStore::at(
            std::env::temp_dir().join(format!("airglide-setup-{}", uuid::Uuid::new_v4())),
        )
    }

    fn catalog(
        candidates: Vec<ModelSpec>,
        recommendation: Option<ModelRecommendation>,
    ) -> ModelCatalog {
        ModelCatalog {
            request_token: uuid::Uuid::new_v4(),
            provider: ProviderKind::OpenAICompatible,
            endpoint: ProviderKind::OpenAICompatible.default_endpoint().into(),
            catalog_endpoint: Some("https://api.openai.com/v1/models".into()),
            status: CatalogDiscoveryStatus::Listed,
            candidates,
            tools: vec![],
            recommendation,
            probe: None,
            summary: "Found".into(),
            gaps: vec![],
            fetched_at: chrono::Utc::now(),
            retryable: false,
        }
    }

    fn candidate(id: &str) -> ModelSpec {
        let yes = CapabilityValue::new(Some(true), CapabilityProvenance::ApiMetadata, None);
        ModelSpec {
            id: id.into(),
            display_name: id.into(),
            provider: ProviderKind::OpenAICompatible,
            availability: ModelAvailability::Available,
            capabilities: ModelCapabilities {
                text: yes.clone(),
                vision: yes.clone(),
                structured_json: yes.clone(),
                tools: yes.clone(),
                desktop_actions: yes,
                pace: PaceCapability::unavailable("n/a"),
            },
            provenance: CapabilityProvenance::ApiMetadata,
            context_window: None,
            notes: vec![],
            rank_score: 100,
        }
    }

    #[tokio::test]
    async fn fresh_install_discover_probe_save_and_relaunch_with_n01_catalog() {
        let vault = MemoryVault::new();
        let store = temp_store();
        let rec = ModelRecommendation {
            model_id: "gpt-4.1".into(),
            provider: ProviderKind::OpenAICompatible,
            screen_context: true,
            allow_actions: true,
            reason: "vision".into(),
            gaps: vec![],
            provenance: CapabilityProvenance::ApiMetadata,
            effort: None,
        };
        let mut setup = ProfileSetup::new(ModelLibrary::default(), None);
        assert!(setup.is_fresh_install());
        setup.key = "sk-test-fixture-123456".into();
        let pending = setup.begin_discovery(&vault).await.unwrap();
        assert_eq!(pending.secret, "sk-test-fixture-123456");
        setup.finish_discovery(
            &pending,
            Ok(catalog(
                vec![candidate("gpt-4.1-mini"), candidate("gpt-4.1")],
                Some(rec.clone()),
            )),
        );
        assert_eq!(setup.draft.settings.model, "gpt-4.1");
        assert!(
            !setup.draft.settings.uses_screen(),
            "discovery must not grant consent"
        );
        setup.apply_recommendation(&rec);
        assert!(setup.draft.settings.uses_screen() && setup.draft.settings.allow_actions);

        let probe = setup.begin_probe(&vault).await.unwrap();
        setup.finish_probe(
            &probe,
            Ok(ProbeResult {
                status: ProbeStatus::Verified,
                provider: ProviderKind::OpenAICompatible,
                endpoint: String::new(),
                model: "gpt-4.1".into(),
                http_status: Some(200),
                latency_ms: Some(142),
                message: "Verified with sk-test-fixture-123456".into(),
                verified_structured_action: true,
                provenance: CapabilityProvenance::VerifiedProbe,
            }),
        );
        assert!(
            matches!(setup.probe, ProbeRunState::Succeeded(ref r) if r.message == "Verified with [redacted]")
        );
        assert_eq!(
            setup.draft.discovery.as_ref().unwrap().provenance,
            CapabilityProvenance::VerifiedProbe
        );

        let saved = setup.save(&vault, Some(&store)).await.unwrap();
        assert!(!saved.needs_model_setup());
        let reloaded = store.load_library();
        let active = reloaded.active().unwrap().clone();
        assert_eq!(
            vault
                .read(&active.settings.account().unwrap())
                .await
                .unwrap(),
            "sk-test-fixture-123456"
        );

        let mut relaunched = ProfileSetup::new(reloaded, None);
        assert!(relaunched.has_stored_key(&vault).await);
        assert_eq!(
            relaunched.resolve_effective_key(&vault).await.unwrap(),
            "sk-test-fixture-123456"
        );
        let pending = relaunched.begin_discovery(&vault).await.unwrap();
        relaunched.finish_discovery(&pending, Ok(catalog(vec![candidate("gpt-4.1-mini")], None)));
        assert_eq!(relaunched.unlisted_model_id().as_deref(), Some("gpt-4.1"));
        assert!(relaunched.draft.discovery.is_none() && relaunched.manual_entry_expanded);
        let mini = candidate("gpt-4.1-mini");
        relaunched.select_candidate(&mini);
        assert!(relaunched.unlisted_model_id().is_none());
        let _ = std::fs::remove_dir_all(store.root());
    }

    #[tokio::test]
    async fn provider_key_stays_bound_to_original_destination() {
        let vault = MemoryVault::new();
        let store = temp_store();
        let profile = ProviderProfile::new(Settings {
            key_scope: Some(uuid::Uuid::new_v4()),
            ..Settings::new(
                ProviderKind::OpenAICompatible,
                ProviderKind::OpenAICompatible.default_endpoint(),
                "chat",
            )
        });
        let mut library = ModelLibrary::default();
        library.use_profile(Some(profile.clone()));
        vault
            .write(&profile.settings.account().unwrap(), "fixture")
            .await
            .unwrap();
        let mut setup = ProfileSetup::new(library.clone(), None);
        setup.key = "unsaved".into();
        setup.draft.settings.endpoint = "https://different.example/v1/chat/completions".into();
        setup.endpoint_changed();
        assert_eq!(setup.resolve_effective_key(&vault).await.unwrap(), "");
        let saved = setup.save(&vault, Some(&store)).await.unwrap();
        assert_eq!(
            vault
                .read(&saved.active().unwrap().settings.account().unwrap())
                .await
                .unwrap(),
            ""
        );
        let _ = std::fs::remove_dir_all(store.root());
    }

    #[tokio::test]
    async fn existing_profile_edit_and_changed_target_migrates_key() {
        let vault = MemoryVault::new();
        let store = temp_store();
        let gemini = ProviderProfile::new(Settings {
            key_scope: Some(uuid::Uuid::new_v4()),
            ..Settings::new(
                ProviderKind::Gemini,
                ProviderKind::Gemini.default_endpoint(),
                "gemini-2.5-flash",
            )
        });
        let mut library = ModelLibrary::default();
        library.use_profile(Some(gemini.clone()));
        let old_account = gemini.settings.account().unwrap();
        vault
            .write(&old_account, "gm-secret-fixture-9876")
            .await
            .unwrap();
        let mut setup = ProfileSetup::new(library, None);
        setup.draft.name = "Gemini Pro".into();
        setup.draft.settings.model = "gemini-2.5-pro".into();
        let updated = setup.save(&vault, Some(&store)).await.unwrap();
        let active = updated.active().unwrap();
        let new_account = active.settings.account().unwrap();
        assert_ne!(old_account, new_account);
        assert_eq!(vault.read(&old_account).await.unwrap(), "");
        assert_eq!(
            vault.read(&new_account).await.unwrap(),
            "gm-secret-fixture-9876"
        );
        assert_eq!(active.title(), "Gemini Pro");
        let after = setup.delete(&vault, Some(&store)).await.unwrap().unwrap();
        assert!(after.active().is_none());
        assert_eq!(vault.read(&new_account).await.unwrap(), "");
        let _ = std::fs::remove_dir_all(store.root());
    }

    #[tokio::test]
    async fn discovery_failure_retry_cancellation_and_secret_sanitization() {
        let vault = MemoryVault::new();
        let secret = "sk-super-secret-value-9999";
        let mut setup = ProfileSetup::new(ModelLibrary::default(), None);
        setup.key = secret.into();

        // 1. A failed catalog hides the key and opens manual entry.
        let pending = setup.begin_discovery(&vault).await.unwrap();
        let mut failed = catalog(vec![], None);
        failed.status = CatalogDiscoveryStatus::AccessDenied;
        failed.summary = format!("Unauthorized for key {secret}");
        failed.gaps = vec![format!("Check key {secret} in provider dashboard.")];
        failed.retryable = true;
        setup.finish_discovery(&pending, Ok(failed));
        match &setup.discovery {
            DiscoveryState::Failed {
                message,
                retryable,
                gaps,
            } => {
                assert!(*retryable);
                assert_eq!(message, "Unauthorized for key [redacted]");
                assert!(gaps.iter().all(|g| !g.contains(secret)));
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(setup.manual_entry_expanded);

        // 2. A cancelled discovery ignores its late answer.
        let stale = setup.begin_discovery(&vault).await.unwrap();
        setup.cancel_discovery(true);
        assert_eq!(setup.discovery, DiscoveryState::Cancelled);
        setup.finish_discovery(&stale, Ok(catalog(vec![candidate("old")], None)));
        assert_eq!(setup.discovery, DiscoveryState::Cancelled);

        // 3. Retrying after switching provider succeeds cleanly.
        setup.select_provider(ProviderKind::Anthropic);
        setup.key = secret.into();
        let pending = setup.begin_discovery(&vault).await.unwrap();
        let claude = ModelSpec {
            provider: ProviderKind::Anthropic,
            ..candidate("claude-sonnet-4")
        };
        setup.finish_discovery(&pending, Ok(catalog(vec![claude], None)));
        assert_eq!(setup.draft.settings.model, "claude-sonnet-4");

        // 4. A failed probe hides the key too.
        let probe = setup.begin_probe(&vault).await.unwrap();
        setup.finish_probe(
            &probe,
            Ok(ProbeResult {
                status: ProbeStatus::AccessDenied,
                provider: ProviderKind::Anthropic,
                endpoint: String::new(),
                model: "claude-sonnet-4".into(),
                http_status: Some(401),
                latency_ms: Some(55),
                message: format!("Rejected key {secret}"),
                verified_structured_action: false,
                provenance: CapabilityProvenance::VerifiedProbe,
            }),
        );
        match &setup.probe {
            ProbeRunState::Failed { message, result } => {
                assert_eq!(result.as_ref().unwrap().status, ProbeStatus::AccessDenied);
                assert_eq!(message, "Rejected key [redacted]");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test]
    async fn changing_provider_during_slow_request_ignores_stale_result() {
        let vault = MemoryVault::new();
        let mut setup = ProfileSetup::new(ModelLibrary::default(), None);
        setup.key = "openai-key".into();
        let slow = setup.begin_discovery(&vault).await.unwrap();
        // The person switches provider while the OpenAI listing is still in flight.
        setup.select_provider(ProviderKind::Anthropic);
        setup.key = "anthropic-key".into();
        let fast = setup.begin_discovery(&vault).await.unwrap();
        assert_eq!(fast.settings.provider, ProviderKind::Anthropic);
        let claude = ModelSpec {
            provider: ProviderKind::Anthropic,
            ..candidate("claude-sonnet-4-20250514")
        };
        let mut anthropic = catalog(vec![claude], None);
        anthropic.provider = ProviderKind::Anthropic;
        setup.finish_discovery(&fast, Ok(anthropic));
        setup.finish_discovery(&slow, Ok(catalog(vec![candidate("gpt-4o")], None)));
        assert_eq!(
            setup.loaded_catalog().map(|c| c.provider),
            Some(ProviderKind::Anthropic)
        );
        assert_eq!(setup.draft.settings.model, "claude-sonnet-4-20250514");
    }

    #[tokio::test]
    async fn profile_persistence_with_discovery_snapshot_across_relaunch() {
        let store = temp_store();
        let rec = ModelRecommendation {
            model_id: "gpt-4.1".into(),
            provider: ProviderKind::OpenAICompatible,
            screen_context: true,
            allow_actions: true,
            reason: "vision".into(),
            gaps: vec![],
            provenance: CapabilityProvenance::ApiMetadata,
            effort: None,
        };
        let listed = catalog(vec![candidate("gpt-4.1")], Some(rec.clone()));
        let mut profile = ProviderProfile::new(Settings {
            key_scope: Some(uuid::Uuid::new_v4()),
            ..Settings::for_provider(ProviderKind::OpenAICompatible)
        });
        profile.apply_recommendation(&rec, Some(&listed));
        profile.record_probe(&ProbeResult {
            status: ProbeStatus::Verified,
            provider: ProviderKind::OpenAICompatible,
            endpoint: String::new(),
            model: "gpt-4.1".into(),
            http_status: Some(200),
            latency_ms: Some(42),
            message: "Verified".into(),
            verified_structured_action: true,
            provenance: CapabilityProvenance::VerifiedProbe,
        });
        let mut library = ModelLibrary::default();
        library.use_profile(Some(profile));
        store.save_library(&library).unwrap();

        let reloaded = store.load_library();
        let restored = reloaded.active().unwrap();
        assert_eq!(restored.settings.model, "gpt-4.1");
        assert!(restored.settings.uses_screen() && restored.settings.allow_actions);
        let snapshot = restored.discovery.as_ref().unwrap();
        assert_eq!(snapshot.status, CatalogDiscoveryStatus::Listed);
        assert_eq!(snapshot.provenance, CapabilityProvenance::VerifiedProbe);
        assert_eq!(
            snapshot.last_probe.as_ref().map(|p| p.status),
            Some(ProbeStatus::Verified)
        );
        let _ = std::fs::remove_dir_all(store.root());
    }

    /// A keyring that refuses every write, like a locked or missing Secret Service.
    struct RefusingVault;

    #[async_trait::async_trait]
    impl SecretVault for RefusingVault {
        async fn read(&self, _: &str) -> crate::error::BackendResult<String> {
            Ok(String::new())
        }
        async fn write(&self, _: &str, _: &str) -> crate::error::BackendResult<()> {
            Err(crate::error::BackendError::System(
                "Unable to save API key in the keyring.".into(),
            ))
        }
    }

    #[tokio::test]
    async fn denied_keychain_does_not_corrupt_library_and_permission_warnings_match_state() {
        let store = temp_store();
        let mut setup = ProfileSetup::new(ModelLibrary::default(), None);
        setup.draft.settings.model = "gpt-4.1".into();
        setup.key = "sk-fixture-key".into();
        assert!(setup.save(&RefusingVault, Some(&store)).await.is_err());
        assert!(setup.library.profiles.is_empty());
        assert!(store.load_library().profiles.is_empty());

        // Warnings follow the gap between the profile and what the desktop grants.
        setup.draft.settings.screen_context = Some(true);
        setup.draft.settings.allow_actions = true;
        let mut report = PermissionReport::default();
        assert_eq!(setup.permission_warnings(&report).len(), 2);
        report.set(PermissionKind::ScreenRecording, PermissionStatus::Granted);
        assert_eq!(setup.permission_warnings(&report).len(), 1);
        report.set(PermissionKind::InputControl, PermissionStatus::Granted);
        assert!(setup.permission_warnings(&report).is_empty());
        let _ = std::fs::remove_dir_all(store.root());
    }
}
