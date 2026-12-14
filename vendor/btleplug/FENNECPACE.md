# FennecPace's copy of btleplug

This folder is the crate `btleplug` 0.13.5 as published on crates.io, with two changes on its
Android side. The workspace builds it instead of the published crate (`[patch.crates-io]` in
the root `Cargo.toml`), and the Android app compiles its Java sources from here
(`android/app/build.gradle.kts` takes their place from `cargo metadata`). Its licence is
upstream's, see `LICENSE.md`.

## Why

The first reports from a real treadmill (Android phone) showed a link that was gone about one
second after connect, before the first value was read. Two things upstream does at connect
are not needed by this app and are known to upset simple Bluetooth modules, and neither can
be chosen through btleplug's API:

- It asks for an MTU of 517 octets right after every connect. Nothing this app speaks needs
  more than the default.
- It leaves the choice of transport to the system, which may take the classic transport for a
  device that has both (a console with a loudspeaker). A GATT link to a fitness machine is
  Low Energy.

## What was changed

Both places are marked `FennecPace`.

- `src/droidplug/java/src/main/java/com/nonpolynomial/btleplug/android/impl/Peripheral.java`,
  `attemptConnect`: `connectGatt(null, false, callback, BluetoothDevice.TRANSPORT_LE)` instead
  of the three-argument call. Needs Android 6 (API 23); the app's floor is higher.
- `src/droidplug/peripheral.rs`, `connect`: the block that requested an MTU of 517 after the
  connect is gone. The link keeps the default MTU of 23 octets and `mtu()` reports that.
  Fitness Machine and Heart Rate values fit, or the device splits them (Treadmill Data,
  "More Data").

Nothing else differs: `diff -r` against the published crate shows exactly this (the published
crate's `Cargo.lock`, `Cargo.toml.orig` and cargo's own files are left out).

Linux and Windows are not touched: the changes are in `droidplug` only.

## A new btleplug version

The version here must be the one in `Cargo.lock` (the root `Cargo.toml` pins it with `=`);
otherwise cargo ignores the patch and the app silently gets upstream's behaviour back. Copy
the new published crate over this folder, make the two changes again, and build the Android
app. If upstream offers the transport and the MTU request as options, use those and drop this
folder and the patch.
