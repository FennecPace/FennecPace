//! Target control between the user (or the workout engine) and the FTMS session.
//!
//! - [`targets`]: clamp, snap, coalesce and ramp a requested speed or incline.
//! - [`follow`]: the machine's own changes replace the app's targets.
//! - [`belt`]: [`belt::BeltController`], the one type the app drives. It owns the FTMS session
//!   and applies the safety rules of [`crate::safety`] to everything that is written.

pub mod belt;
pub mod follow;
pub mod targets;
