//! FennecPace app core: target control, safety rules, workout model and engine.
//!
//! Layering: the UI and app state sit above this crate; the FTMS session in
//! `fennecpace-ftms` sits below it. Policy lives here, not in the UI: the safety rules ([`safety`])
//! are enforced in this crate so no screen can bypass them.
//!
//! - [`units`]: integer newtypes for speed, incline, pace and distance.
//! - [`control`]: what target to send ([`control::targets`]) and how to follow the machine
//!   ([`control::follow`]).
//! - [`safety`]: link loss and reconnect ([`safety::link`]), user caps ([`safety::caps`]).
//! - [`workout`]: the workout model ([`workout::model`]) and the engine that runs it
//!   ([`workout::engine`]).
//! - [`session`]: recording of a run: samples and laps.
//! - [`cues`]: countdown, step and speed cues for sound and screen, from engine events.
//! - [`features`]: runtime feature flags; new features ship switched off until they are stable.
//!
//! The `fennecpace-ftms` dependency is added back when `control` or `safety` first calls the FTMS
//! session; nothing in this crate uses it yet.

pub mod control;
pub mod cues;
pub mod features;
pub mod safety;
pub mod session;
pub mod units;
pub mod workout;
