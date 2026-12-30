//! Workouts: the stored model and everything that runs one.
//!
//! - [`model`]: the stored workout and its validation.
//! - [`plan`]: the step list a run follows (repeat groups expanded lazily).
//! - [`target`]: pace table, today offset, target to belt speed.
//! - [`engine`]: runs a plan on fed time and reported distance.
//! - [`quick`]: one-line shorthand, parse and print.
//! - [`route`]: a route on the ground and the inclines of its hills.
//! - [`templates`]: built-in workout generators.
//! - [`zones`]: pace zones, their default table and the table of threshold shares.

pub mod engine;
pub mod model;
pub mod plan;
pub mod quick;
pub mod route;
pub mod target;
pub mod templates;
pub mod zones;
