# Development

How to build FennecPace, how the code is laid out, and the command line tools for treadmills. To use
the app, read the [help page](help/README.md) instead.

## Building

You need a stable Rust toolchain. On Debian or Ubuntu, also:

```
sudo apt install build-essential pkg-config libdbus-1-dev libfontconfig-dev libxkbcommon-dev \
  libxkbcommon-x11-dev libx11-xcb-dev libxcursor-dev libwayland-dev libgl-dev libegl-dev \
  libasound2-dev
```

`libasound2-dev` is only needed for the cue sounds: `cargo run -p fennecpace --features sound`.
Without that feature the app shows its cues on screen only.

Then:

```
cargo test --workspace      # no treadmill needed, the tests use the simulator
cargo run -p fennecpace     # the app
FENNECPACE_FEATURES=simulated-treadmill cargo run -p fennecpace   # the app with a simulated treadmill
cargo run -p fennecpace-sim --example belt   # the simulator on its own
```

| Crate | Purpose |
|---|---|
| `crates/ftms` | FTMS data formats and the transport interface |
| `crates/core` | Units, workout model, feature flags, control and safety logic |
| `crates/sim` | Simulated treadmill for tests and development |
| `crates/ble` | Bluetooth transport |
| `crates/scan` | `fennecpace-scan`, reports what a treadmill supports |
| `crates/devtool` | `fennecpace-dev`, drives a treadmill by hand for development |
| `crates/app` | The app and its UI |
| `crates/app-android` | The Android app's native library, a thin shell around `crates/app` |
| `crates/fit` | Export of a run as a FIT or TCX file |
| `crates/replay` | Plays back the treadmill's side of a recorded session log, for tests |
| `crates/update` | Update checker: release versions, file checks and signatures |
| `crates/sync` | Sync between devices: the protocol, the merge rules and the link in the QR codes |
| `crates/server` | `fennecpace-server`, the sync server people can run themselves |

## Scanning your treadmill

`fennecpace-scan` connects to a treadmill and writes a JSON report of everything it exposes:
services, features, speed and incline ranges, and the data it sends. Attach that report to an issue
and we can tell what will work on your machine.

```
fennecpace-scan                 # read-only: sends nothing to the belt
fennecpace-scan --simulate      # try it without a treadmill
fennecpace-scan --control       # also tests whether the machine accepts speed and incline
```

`--control` moves the belt (up to 3 km/h and 1 % incline). It asks for a typed confirmation first.
Stand next to the treadmill, safety key in, nobody on the belt.

The app has the same check built in: "Check my treadmill" on the Devices page reads what the treadmill supports, shows a verdict and exports the report. On
Android it is the only way to run it. The exported file leaves out the Bluetooth address and the
serial number; the advertised name stays in.

## Developer control tool

`fennecpace-dev` is an interactive prompt for development sessions at the machine: set speed and
incline, run timing tests, and keep a JSON Lines log of everything sent and received.

```
fennecpace-dev --simulate                  # no treadmill needed
fennecpace-dev --max-speed 6 --max-incline 3
```

It moves the belt and asks for a typed confirmation first. Speed and incline stay under the limits
given at start. Quitting, Ctrl-C or a lost data stream stops the belt. `--raw` adds direct control
point commands and needs a second confirmation.

New features start switched off, as experimental. Turn one on with
`FENNECPACE_FEATURES=<key>`; the keys are in `crates/core/src/features.rs`.

## Help page pictures

The pictures in `help/images/` are the real app with the simulated treadmill. Take them again after a
change of the user interface (about three minutes):

```
FENNECPACE_RENDER_DIR=help/images cargo test -p fennecpace --test screenshots -- --ignored
```

## CI and releases

CI checks every push to `main` and every pull request; for a pull request from outside a maintainer
has to start the run first. Releases are built and published from tags.
