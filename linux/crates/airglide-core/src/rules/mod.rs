//! Rules: standing instructions, phrase/app/sound triggers, conflict resolution, the directive
//! grammar, persistence (`rules.json`) and event triggers.

pub mod engine;
pub mod rule;
pub mod triggers;

pub use engine::{
    RuleConflict, RuleConflictKind, RuleDirective, RuleDirectiveResult, RuleResolver, RuleStore,
};
pub use rule::{
    NativeRuleAction, Rule, RuleCommand, RuleScope, RuleTrigger, SoundCue, capitalized, normalized,
};
pub use triggers::{
    EventCondition, EventTrigger, EventTriggerEngine, TriggerDispatchDecision, TriggerSignal,
    TriggerTargetContext,
};
