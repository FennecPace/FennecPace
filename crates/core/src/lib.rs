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
//! - [`features`]: runtime feature flags.
//!
//! [`control`] and [`safety`] use the codec and session types of `fennecpace-ftms`: what the
//! machine reports comes in as its events, and what the app sends goes out as its requests. No
//! transport is used here.

pub mod control;
pub mod cues;
pub mod features;
pub mod safety;
pub mod session;
pub mod units;
pub mod workout;
