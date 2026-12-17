//! API keys saved in Settings (Secret Service) for ElevenLabs and cloud speech-to-text.

use std::sync::Arc;

use airglide_audio::KeyLookup;
use airglide_core::traits::SecretVault;
use async_trait::async_trait;

pub struct VaultKeyLookup(pub Arc<dyn SecretVault>);

#[async_trait]
impl KeyLookup for VaultKeyLookup {
    /// Missing, blank or unreadable entries are `None`, so airglide-audio falls back to the
    /// environment variables it allows for that endpoint (never the other way round).
    async fn key(&self, account: &str) -> Option<String> {
        match self.0.read(account).await {
            Ok(key) => Some(key.trim().to_string()).filter(|key| !key.is_empty()),
            Err(error) => {
                tracing::debug!(%error, account, "keyring read failed, using the environment");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use airglide_core::traits::MemoryVault;
    use airglide_core::voice::preferences::ELEVENLABS_ACCOUNT;
    use airglide_core::{BackendError, BackendResult};

    use super::*;

    struct LockedVault;

    #[async_trait]
    impl SecretVault for LockedVault {
        async fn read(&self, _account: &str) -> BackendResult<String> {
            Err(BackendError::PermissionRequired("keyring locked".into()))
        }
        async fn write(&self, _account: &str, _secret: &str) -> BackendResult<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn saved_keys_win_and_gaps_fall_back_to_the_environment() {
        let vault = Arc::new(MemoryVault::new());
        vault
            .write(ELEVENLABS_ACCOUNT, "  sk-eleven \n")
            .await
            .unwrap();
        vault
            .write(airglide_audio::OPENAI_ACCOUNT, "   ")
            .await
            .unwrap();
        let keys = VaultKeyLookup(vault);
        assert_eq!(
            keys.key(ELEVENLABS_ACCOUNT).await.as_deref(),
            Some("sk-eleven")
        );
        assert_eq!(
            keys.key(airglide_audio::OPENAI_ACCOUNT).await,
            None,
            "blank → environment"
        );
        assert_eq!(keys.key("never saved").await, None, "missing → environment");
        assert_eq!(
            VaultKeyLookup(Arc::new(LockedVault))
                .key(ELEVENLABS_ACCOUNT)
                .await,
            None,
            "locked → environment"
        );
    }
}
