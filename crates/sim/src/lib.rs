//! Simulated FTMS treadmills that implement the FTMS transport interface.
//!
//! The simulator lets the UI, the control layer and the workout engine be built and
//! tested without the machine. It sits at the bottom of the stack next to the real BLE transport.
//!
//! - [`SimulatedTreadmill`] behaves like an FTMS treadmill server: a belt that ramps towards its
//!   target, distance integrated from belt speed, Treadmill Data at 1 Hz of virtual time, the
//!   control point with its result codes, status notifications for console actions, and fault
//!   injection (console override, safety key, link drop) for testing the safety rules. Its
//!   client end is a [`SimLink`]. [`SimConfig`] has one profile per probe outcome (full control,
//!   incline only, data only), and [`Quirks`] for machines that do not keep to the
//!   specification.
//! - [`SimulatedHeartRateSensor`] is a Bluetooth heart-rate sensor (Heart Rate Service) whose
//!   runner follows the effort the host passes in, with contact-lost and out-of-range faults.
//!   Its client end is a [`SimHeartRateLink`].
//! - [`FakeTreadmill`] is a scripted link: preset values, logged writes, queued notifications.
//!
//! Time is virtual and moves only in [`SimulatedTreadmill::advance`]. Nothing here needs an async
//! runtime: every future completes on its first poll unless it waits for a notification.

mod config;
mod fake;
mod heart_rate;
mod physics;
mod treadmill;

pub use config::{ControlAccess, Quirks, Silence, SimConfig, Support};
pub use fake::FakeTreadmill;
pub use heart_rate::{Effort, SensorState, SimHeartRateLink, SimulatedHeartRateSensor};
pub use treadmill::{
    BeltState, HR_LAG, HR_REST, QUEUE_CAPACITY, SimLink, SimState, SimulatedTreadmill,
};
