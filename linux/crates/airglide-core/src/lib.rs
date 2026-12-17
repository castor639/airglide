//! # airglide-core
//!
//! Platform-neutral engine of the Airglide Linux port: model protocol, LLM providers,
//! planning and safety policies, rules, workers, voice logic, presentation state and the
//! `Session` orchestrator. Backends (`airglide-platform`, `-audio`, `-tools`, `-ui`) plug in
//! through the traits in [`traits`] and [`tools::ToolExecutor`].

pub mod actions;
pub mod error;
pub mod models;
pub mod planning;
pub mod presentation;
pub mod providers;
pub mod request_report;
pub mod rules;
pub mod session;
pub mod spoken_numbers;
pub mod text;
pub mod timings;
pub mod tools;
pub mod traits;
pub mod voice;
pub mod workers;

pub use error::{BackendError, BackendResult, UserIssue};
