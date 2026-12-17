//! Voice logic: endpointing, channel state, cues, preferences, speech markers, interruptions
//! and human control.

pub mod channel;
pub mod cues;
pub mod endpoint;
pub mod human_control;
pub mod interruption;
pub mod marker;
pub mod preferences;

pub use channel::{
    HostPlaybackGate, HostPlaybackState, PlaybackDecision, PlaybackSource, SpeechErrorClass,
    SpeechErrorPolicy, TranscriptDecision, TranscriptDeduplicator, VoiceChannelState,
    VoiceInputChannel,
};
pub use endpoint::{EndpointOutcome, EndpointTiming, SoundFloor, TaskCompleteness, VoiceEndpoint};
pub use human_control::{
    ContentionReason, ControlDecision, ControlOwner, ControlReleaseIntent, HumanControlCoordinator,
    PrivacyPauseReason, StopSource,
};
pub use interruption::{
    EscapeContext, EscapeDecision, EscapeKeyHandler, HumanTakeoverTracker, Interruption,
    InterruptionEffect, InvalidationReason, OperationGuard, OperationToken, StaleResultError,
};
