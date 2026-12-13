# FennecPace's copy of Slint's Android backend

This folder is the crate `i-slint-backend-android-activity` 1.19.1 as published on crates.io,
with one addition. The workspace builds it instead of the published crate
(`[patch.crates-io]` in the root `Cargo.toml`). Its licence is upstream's, see `LICENSES/`.

## Why

Stop must work with several fingers on the screen (safety rule: Stop is always on screen and
acts after a 1 s hold). Slint follows one finger: a second finger makes it release the first,
and a finger that comes down while another is on the screen presses nothing
(`i-slint-core`, `input.rs`, `TouchState::process_started`). The backend hands every touch
point straight to that code and offers no way to see or change one before. So a hold of Stop
ended when the palm touched the phone, and Stop did nothing while a thumb rested on the screen.

## What was added

- `lib.rs`: `TouchPoint`, `TouchFilter`, `set_touch_filter` and the thread-local that holds the
  filter (one block, marked `FennecPace`).
- `androidwindowadapter.rs`: `AndroidWindowAdapter::dispatch_touch`, and the six places in
  `process_inputs` that dispatched a touch point now call it. Without a filter it does what
  upstream did. `process_inputs` carries `#[rustfmt::skip]` so that its lines stay upstream's.
- `rustfmt.toml`: upstream's formatting, so that `cargo fmt --all --check` passes here.

Nothing else differs: `diff -r` against the published crate shows exactly this (the published
crate's `Cargo.lock`, `Cargo.toml.orig` and cargo's own files are left out).

The filter itself is the app's: `crates/app/src/stop_touch.rs`, installed in
`crates/app-android/src/android.rs`.

## A new Slint version

The version here must be the one in `Cargo.lock`; otherwise cargo ignores the patch, and
`crates/app-android` no longer builds, because it calls `set_touch_filter`. Copy the new
published crate over this folder, add the two pieces again and build the Android app. If
upstream has learnt to keep a press through a second finger, or offers such a filter itself,
drop this folder and the patch.
