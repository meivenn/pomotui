//! Pomotui's UI-independent timer engine, application operations, and versioned IPC protocol.
pub mod analytics;
pub mod application;
pub mod clock;
pub mod core;
pub mod icons;
pub mod integrations;
pub mod ipc;
pub mod notes;
pub mod storage;
pub mod themes;

pub use core::{AppCore, Command, CoreEvent, SessionKind, Status, TimerConfig};
