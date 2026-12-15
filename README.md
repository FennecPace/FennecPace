<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo/fennecpace-fox-logo-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="assets/logo/fennecpace-fox-logo-light.png">
    <img alt="FennecPace" src="assets/logo/fennecpace-fox-logo-dark.png" width="520">
  </picture>
</p>

FennecPace controls a treadmill over Bluetooth using the standard Fitness Machine Service (FTMS).
If your treadmill supports FTMS, it should work.

**Status:** early development. The app runs free runs and interval workouts against a built-in
simulated treadmill. It has not been tested on a real treadmill yet.

## What it will do

- Free run with live speed, quick buttons for speed and incline, and fine adjustment.
- Interval workouts: warm-up, repeats, cool-down. Steps by time or distance, pace in min/km or
  min/mi. Pause, skip and stop during a run.
- Auto lap every 1 km or 1 mi, plus a manual lap. The lap time shows on screen when a lap ends.
- Beeps and optional voice prompts before a step changes.
- Workout builder with templates (pyramids, ladders, distance repeats), named paces, and import of
  `.zwo` and FIT workouts.
- Run history stored locally, with FIT export for Strava and Garmin.
- Import and export of all your data. Sync between devices later.

## Safety

A treadmill is a moving machine, so these rules come first:

- Stop is always on screen and needs a hold, so a stray touch can't stop the belt.
- Speed and incline stay inside the machine's range and your own limits.
- Speed changes ramp up and down, they never jump.
- After a lost connection during a run, the run goes on by itself only if the belt still runs as it
  did. If it stopped or was changed on the treadmill, nothing is sent until you confirm. A Stop you
  held while the connection was down is carried out as soon as it is back.
- Closing the app during a run asks first, then stops the belt before it closes.
- If you change the speed on the treadmill itself, the app follows.

## Platforms

| Platform | Target |
|---|---|
| Android phone | yes |
| Linux desktop | yes |
| Windows | yes |
| iOS, macOS | not planned (yet), no hardware to test on |

Built with Rust and [Slint](https://slint.dev), Bluetooth through `btleplug`.

## Installing

Packages are attached to each [release](https://github.com/FennecPace/FennecPace/releases):

| System | File | Install |
|---|---|---|
| Arch Linux | `fennecpace-<version>-1-x86_64.pkg.tar.zst` | `sudo pacman -U <file>` |
| Debian, Ubuntu | `fennecpace_<version>_amd64.deb` | `sudo apt install ./<file>` |
| Fedora | `fennecpace-<version>-1.x86_64.rpm` | `sudo dnf install ./<file>` |
| Other Linux | `fennecpace-<version>-x86_64.AppImage` | `chmod +x <file>`, then run it |
| Windows | `fennecpace-<version>-windows-x86_64-setup.exe` | run it: installs for the current user, no administrator rights (unsigned, Windows will warn) |

The Linux packages need glibc 2.41 or newer: Debian 13, Ubuntu 25.04, Fedora 42, Arch, or newer.
Plain `.tar.gz` and `.zip` archives are there too.

Each release lists the SHA-256 sum of every file in `SHA256SUMS`, signed in `SHA256SUMS.asc`
(releases after 0.1.0). To check a download, with the key from
[`packaging/keys/`](packaging/keys/fennecpace-release-key.asc):

```sh
gpg --import fennecpace-release-key.asc
gpg --verify SHA256SUMS.asc SHA256SUMS
sha256sum --check --ignore-missing SHA256SUMS
```

The key's fingerprint is `748A B3F5 874E 910B 0AE0  CBB8 E592 434F 81BE 4316`.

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

The app has the same check built in as an experimental feature (`machine-check`): "Check" on the
Devices screen reads what the treadmill supports, shows a verdict and exports the report. On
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

CI checks every push to `main`. Releases are built and published from tags.

## Contributing

Ideas, feedback and code are welcome. See
[CONTRIBUTING.md](CONTRIBUTING.md) and the [AI guidelines](AI_GUIDELINES.md).

## License

GPL-3.0-or-later, see [LICENSE](LICENSE).

## Disclaimer

FennecPace is an independent project, not affiliated with any treadmill manufacturer. All product
names belong to their owners. Use it at your own risk and keep the treadmill's safety key within
reach.
