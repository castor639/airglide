//! Freedesktop Secret Service vault via `oo7`. Keys live only there (PORTING rule 7).

use airglide_core::error::{BackendError, BackendResult};
use airglide_core::traits::{SECRET_SERVICE, SecretVault};
use async_trait::async_trait;
use tokio::sync::Mutex;

const NO_SECRET_SERVICE: &str = "No Secret Service is available. Start a keyring such as GNOME Keyring or KWallet to store keys.";

/// Linux secret vault on the Freedesktop Secret Service (`oo7`), the Keychain of the Mac app.
pub struct LinuxSecretVault {
    keyring_lock: Mutex<()>,
}

impl LinuxSecretVault {
    pub fn new() -> Self {
        Self {
            keyring_lock: Mutex::new(()),
        }
    }

    async fn open_keyring() -> Result<oo7::Keyring, oo7::Error> {
        let keyring = oo7::Keyring::new().await?;
        if keyring.is_locked().await.unwrap_or(false) {
            let _ = keyring.unlock().await;
        }
        Ok(keyring)
    }

    async fn read_keyring(&self, account: &str) -> Result<Option<String>, oo7::Error> {
        let keyring = Self::open_keyring().await?;
        let attrs = [("service", SECRET_SERVICE), ("account", account)];
        let items = keyring.search_items(&attrs).await?;
        for item in items {
            if item.is_locked().await.unwrap_or(false) {
                let _ = item.unlock().await;
            }
            let secret = item.secret().await?;
            if let Ok(text) = String::from_utf8(secret.as_bytes().to_vec()) {
                return Ok(Some(text));
            }
        }
        Ok(None)
    }

    async fn write_keyring(&self, account: &str, secret: &str) -> Result<(), oo7::Error> {
        let keyring = Self::open_keyring().await?;
        let attrs = [("service", SECRET_SERVICE), ("account", account)];
        if secret.is_empty() {
            keyring.delete(&attrs).await?;
        } else {
            let label = format!("Airglide ({account})");
            keyring
                .create_item(&label, &attrs, oo7::Secret::text(secret), true)
                .await?;
        }
        Ok(())
    }
}

impl Default for LinuxSecretVault {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl SecretVault for LinuxSecretVault {
    async fn read(&self, account: &str) -> BackendResult<String> {
        let _guard = self.keyring_lock.lock().await;
        self.read_keyring(account)
            .await
            .map(Option::unwrap_or_default)
            .map_err(|err| {
                tracing::warn!("Secret Service read failed: {err}");
                BackendError::System(NO_SECRET_SERVICE.into())
            })
    }

    async fn write(&self, account: &str, secret: &str) -> BackendResult<()> {
        let _guard = self.keyring_lock.lock().await;
        self.write_keyring(account, secret).await.map_err(|err| {
            tracing::warn!("Secret Service write failed: {err}");
            BackendError::System(NO_SECRET_SERVICE.into())
        })
    }
}
