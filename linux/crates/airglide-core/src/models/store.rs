//! JSON persistence under `$XDG_CONFIG_HOME/airglide/` (replaces UserDefaults).
//!
//! Writes are atomic (temp file + rename, mode 0600). A file that fails to decode is moved
//! aside instead of being silently overwritten on the next save (the Swift `ModelLibrary`
//! lost profiles that way).

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::ModelLibrary;
use crate::actions::ActionPace;
use crate::error::{BackendResult, UserIssue};
use crate::presentation::mark::PanelDock;
use crate::traits::SecretVault;
use crate::voice::preferences::VoiceSettings;

/// Keys read from the Secret Service, kept in memory for this run so a request does not wait on
/// D-Bus each time (`KeyMemory`). A key is kept by its account and read again after that account's
/// key is saved or removed. Keys are never written anywhere else, and `Debug` leaves them out.
pub struct KeyMemory {
    store: std::sync::Arc<dyn SecretVault>,
    /// The kept keys, and a count of every change so a read that a save overtook is not kept.
    keys: std::sync::Mutex<(HashMap<String, String>, u64)>,
}

impl KeyMemory {
    pub fn new(store: std::sync::Arc<dyn SecretVault>) -> Self {
        Self {
            store,
            keys: Default::default(),
        }
    }

    /// Whether a read for the account is answered from memory.
    pub fn holds(&self, account: &str) -> bool {
        self.keys.lock().unwrap().0.contains_key(account)
    }

    pub fn forget(&self, account: &str) {
        let mut keys = self.keys.lock().unwrap();
        keys.0.remove(account);
        keys.1 += 1;
    }

    pub fn forget_all(&self) {
        let mut keys = self.keys.lock().unwrap();
        keys.0.clear();
        keys.1 += 1;
    }
}

impl std::fmt::Debug for KeyMemory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KeyMemory(keys: redacted)")
    }
}

#[async_trait::async_trait]
impl SecretVault for KeyMemory {
    /// The account's key: from memory after the first read that succeeded, or empty when none is saved.
    async fn read(&self, account: &str) -> BackendResult<String> {
        let started = {
            let keys = self.keys.lock().unwrap();
            if let Some(kept) = keys.0.get(account) {
                return Ok(kept.clone());
            }
            keys.1
        };
        let key = self.store.read(account).await?;
        let mut keys = self.keys.lock().unwrap();
        if keys.1 == started {
            keys.0.insert(account.to_string(), key.clone());
        }
        Ok(key)
    }

    /// Read again after any change, whether or not it succeeds.
    async fn write(&self, account: &str, secret: &str) -> BackendResult<()> {
        let written = self.store.write(account, secret).await;
        self.forget(account);
        written
    }
}

pub const MODELS_FILE: &str = "models.json";
pub const RULES_FILE: &str = "rules.json";
pub const PREFS_FILE: &str = "prefs.json";

/// App-wide preferences (`UserDefaults` keys of the Swift app).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Preferences {
    pub finished_access_setup: bool,
    /// Run non-consequential desktop actions without asking (`automaticDesktopActions`).
    pub automatic_desktop_actions: bool,
    pub requested_screen: bool,
    pub requested_control: bool,
    pub action_pace: ActionPace,
    pub spoken_replies: VoiceSettings,
    pub panel_dock: PanelDock,
    /// `--whisper` model path remembered from Voice settings.
    pub whisper_model: Option<PathBuf>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            finished_access_setup: false,
            automatic_desktop_actions: false,
            requested_screen: false,
            requested_control: false,
            action_pace: ActionPace::Normal,
            spoken_replies: VoiceSettings::default(),
            panel_dock: PanelDock::TopCenter,
            whisper_model: None,
        }
    }
}

/// A directory of JSON documents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigStore {
    root: PathBuf,
}

impl ConfigStore {
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// `$XDG_CONFIG_HOME/airglide` (usually `~/.config/airglide`).
    pub fn xdg() -> Result<Self, UserIssue> {
        let base = directories::BaseDirs::new()
            .ok_or_else(|| UserIssue::new("No home directory found."))?;
        Ok(Self::at(base.config_dir().join("airglide")))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    /// Missing → `Default`; corrupt → moved to `<name>.corrupt` and `Default`.
    pub fn load<T: DeserializeOwned + Default>(&self, name: &str) -> T {
        let path = self.path(name);
        let Ok(bytes) = fs::read(&path) else {
            return T::default();
        };
        match serde_json::from_slice(&bytes) {
            Ok(value) => value,
            Err(error) => {
                tracing::warn!(file = %path.display(), %error, "unreadable config moved aside");
                let _ = fs::rename(&path, path.with_extension("json.corrupt"));
                T::default()
            }
        }
    }

    pub fn save<T: Serialize>(&self, name: &str, value: &T) -> Result<(), UserIssue> {
        let fail = |e: std::io::Error| UserIssue::new(format!("Could not save {name}: {e}"));
        fs::create_dir_all(&self.root).map_err(fail)?;
        let path = self.path(name);
        let tmp = path.with_extension("json.tmp");
        let json = serde_json::to_vec_pretty(value).map_err(|e| UserIssue::new(e.to_string()))?;
        {
            let mut options = fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut file = options.open(&tmp).map_err(fail)?;
            file.write_all(&json).map_err(fail)?;
            file.sync_all().map_err(fail)?;
        }
        fs::rename(&tmp, &path).map_err(fail)
    }

    pub fn load_library(&self) -> ModelLibrary {
        self.load(MODELS_FILE)
    }

    pub fn save_library(&self, library: &ModelLibrary) -> Result<(), UserIssue> {
        self.save(MODELS_FILE, library)
    }

    pub fn load_preferences(&self) -> Preferences {
        self.load(PREFS_FILE)
    }

    pub fn save_preferences(&self, preferences: &Preferences) -> Result<(), UserIssue> {
        self.save(PREFS_FILE, preferences)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ProviderProfile;

    fn temp_store() -> ConfigStore {
        let dir = std::env::temp_dir().join(format!("airglide-store-{}", uuid::Uuid::new_v4()));
        ConfigStore::at(dir)
    }

    #[test]
    fn round_trip_and_corrupt_files_are_kept() {
        let store = temp_store();
        let mut library = ModelLibrary::default();
        library.use_profile(Some(ProviderProfile::default()));
        store.save_library(&library).unwrap();
        assert_eq!(store.load_library(), library);

        fs::write(store.path(MODELS_FILE), b"{not json").unwrap();
        assert_eq!(store.load_library(), ModelLibrary::default());
        assert!(store.path("models.json.corrupt").exists());

        let prefs = Preferences {
            automatic_desktop_actions: true,
            action_pace: ActionPace::Guided,
            ..Default::default()
        };
        store.save_preferences(&prefs).unwrap();
        assert_eq!(store.load_preferences(), prefs);
        let partial: Preferences = serde_json::from_str(r#"{"actionPace":"Responsive"}"#).unwrap();
        assert_eq!(partial.action_pace, ActionPace::Responsive);
        let _ = fs::remove_dir_all(store.root());
    }

    /// A key store that counts how often it is asked, the way the Secret Service would be.
    #[derive(Default)]
    struct CountingVault {
        inner: crate::traits::MemoryVault,
        reads: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl SecretVault for CountingVault {
        async fn read(&self, account: &str) -> BackendResult<String> {
            self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.inner.read(account).await
        }
        async fn write(&self, account: &str, secret: &str) -> BackendResult<()> {
            self.inner.write(account, secret).await
        }
    }

    impl CountingVault {
        fn reads(&self) -> usize {
            self.reads.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    // RequestPreparationTests.testAModelKeyIsReadFromTheStoreOnceAcrossRequests
    #[tokio::test]
    async fn a_model_key_is_read_from_the_store_once_across_requests() {
        let store = std::sync::Arc::new(CountingVault::default());
        store.write("remote", "fixture-key-one").await.unwrap();
        let memory = KeyMemory::new(store.clone());
        for _ in 0..3 {
            assert_eq!(memory.read("remote").await.unwrap(), "fixture-key-one");
        }
        assert_eq!(store.reads(), 1);
        // A model with no saved key is not asked about again either.
        for _ in 0..3 {
            assert_eq!(memory.read("local").await.unwrap(), "");
        }
        assert_eq!(store.reads(), 2);
    }

    // RequestPreparationTests.testSavingOrRemovingAKeyReadsItAgain
    #[tokio::test]
    async fn saving_or_removing_a_key_reads_it_again() {
        let store = std::sync::Arc::new(CountingVault::default());
        store.write("remote", "fixture-key-one").await.unwrap();
        let memory = KeyMemory::new(store.clone());
        assert_eq!(memory.read("remote").await.unwrap(), "fixture-key-one");
        memory.write("remote", "fixture-key-two").await.unwrap();
        assert_eq!(memory.read("remote").await.unwrap(), "fixture-key-two");
        memory.write("remote", "").await.unwrap();
        assert_eq!(memory.read("remote").await.unwrap(), "");
        assert_eq!(store.reads(), 3);
        store.write("remote", "fixture-key-one").await.unwrap();
        memory.forget("remote");
        assert_eq!(memory.read("remote").await.unwrap(), "fixture-key-one");
        store.write("remote", "fixture-key-two").await.unwrap();
        memory.forget_all();
        assert_eq!(memory.read("remote").await.unwrap(), "fixture-key-two");
        assert_eq!(store.reads(), 5);
    }

    // RequestPreparationTests.testKeysInMemoryNeverShowInDescriptions
    #[tokio::test]
    async fn keys_in_memory_never_show_in_descriptions() {
        let store = std::sync::Arc::new(CountingVault::default());
        store.write("remote", "fixture-key-one").await.unwrap();
        let memory = KeyMemory::new(store);
        memory.read("remote").await.unwrap();
        assert!(memory.holds("remote"));
        let shown = format!("{memory:?}");
        assert!(!shown.contains("fixture-key-one"), "{shown}");
        assert_eq!(shown, "KeyMemory(keys: redacted)");
    }
}
