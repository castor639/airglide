//! LLM providers: discovery, limits and the HTTP client.

pub mod catalog;
pub mod client;
pub mod limits;
pub mod model_reply;

#[cfg(test)]
mod tests;

pub use catalog::{
    CapabilityProvenance, CapabilityValue, CatalogDiscoveryStatus, DiscoveredTool,
    DiscoveryOptions, ModelAvailability, ModelCapabilities, ModelCatalog, ModelPace,
    ModelRecommendation, ModelSpec, ProbeResult, ProbeStatus, ProviderCatalog,
};
pub use client::{Client, NextStep, UsageObserver};
pub use limits::{
    AllowanceBucket, CreditState, ProviderLimitMetadata, ProviderLimitState, UsageAllowanceTracker,
    UsageRecoveryAction, UsageRecoveryOutcome,
};
pub use model_reply::{DesktopRequest, ModelReply, ModelReplyIssue, ModelReplyKind};

use crate::error::UserIssue;
use crate::models::{ProviderKind, Settings};
use crate::traits::desktop::SecretVault;

/// The key stored in the Secret Service for a profile (`Vault.read(account: settings.account())`).
pub async fn resolve_api_key(
    settings: &Settings,
    vault: &dyn SecretVault,
) -> Result<String, UserIssue> {
    if settings.provider == ProviderKind::Demo {
        return Ok(String::new());
    }
    vault
        .read(&settings.account()?)
        .await
        .map_err(|_| UserIssue::new("Keyring access denied."))
}
