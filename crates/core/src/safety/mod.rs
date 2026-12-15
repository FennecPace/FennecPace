//! The safety rules, and the ones that need state of their own.
//!
//! Other modules cite these as "safety rule N". They outrank any other consideration:
//!
//! 1. **Stop is always on screen** during a run, on every platform, and is hold-to-stop (1 s).
//!    Closing the app during a run asks first, then runs the same stop sequence before the window
//!    closes. With the link down it needs a second confirmation.
//! 2. **Never write a target above the user's caps or outside the machine range.** Clamp in the
//!    core, not in the UI.
//! 3. **No target writes after a reconnect** until it is clear that the run goes on: the belt
//!    still runs at about the speed and incline it had, or the user confirms. The confirmation
//!    shows what will be sent. One exception: a Stop held while the link was down or while the confirmation is pending is
//!    latched and carried out as soon as writes are possible, without confirmation. Only the
//!    machine's Stop or a speed at or below the measured speed may pass; never incline, never
//!    Start.
//! 4. **The machine wins.** Console changes and Fitness Machine Status events update the app; the
//!    app does not fight. The machine's echo of the app's own target is no console change.
//! 5. **Confirm before a plan first changes the belt.** After that, step changes are announced
//!    (countdown and sound) but not confirmed.
//! 6. **Ramp, never jump.** Large speed deltas go in steps; the ramp rate is a setting with a safe
//!    default.
//! 7. **Every write is acknowledged, seen on the belt, or surfaced.** A command that failed for
//!    good shows on screen; the UI never shows a target the machine did not accept or the belt
//!    was not seen to follow. Attempts before that are bounded and logged.
//! 8. **What Stop and Pause mean depends on the machine.** If it supports Stop and Pause: Stop is
//!    `08 01`, Pause is `08 02`. If not: Stop ramps to the machine minimum and tells the user to
//!    stop on the console; Pause holds the plan timer only.
//!
//! Rule 2 is
//! enforced by the types in [`caps`], rule 3 by the gate in [`link`], and rules 4, 6, 7 and 8 in
//! [`crate::control`]; rule 1 (Stop is always on screen, hold to stop) is a UI duty that the app
//! crate must meet, and rule 5 (confirm before a plan first moves the belt) belongs to the
//! workout engine and its start sheet.

pub mod caps;
pub mod link;
