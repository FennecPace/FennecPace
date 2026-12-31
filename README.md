<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo/fennecpace-fox-logo-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="assets/logo/fennecpace-fox-logo-light.png">
    <img alt="FennecPace" src="assets/logo/fennecpace-fox-logo-dark.png" width="520">
  </picture>
</p>

FennecPace controls your treadmill over Bluetooth: free runs, interval workouts and live stats, on
Android, Linux and Windows. It works with treadmills that support the standard Fitness Machine
Service (FTMS).

<p align="center">
  <img alt="A free run" src="help/images/free-run.png" width="170">
  <img alt="A workout during an interval" src="help/images/workout.png" width="170">
  <img alt="The workout templates" src="help/images/workouts.png" width="170">
  <img alt="The summary of a finished run" src="help/images/run-summary.png" width="170">
</p>

> [!WARNING]
> **Very early release.** The app has been tried on very few real treadmills so far, and yours may
> behave differently. Before you run with it, test it standing **beside** the treadmill:
> [first steps](help/README.md#before-your-first-run).

**[Download](https://github.com/FennecPace/FennecPace/releases/latest)** ·
**[Help with pictures](help/README.md)** ·
**[Report a problem](help/README.md#something-doesnt-work)** ·
**[Discord](https://discord.gg/kYWrNeAkaa)**

## What it does

- **Free run:** live speed, quick buttons for speed and incline, and fine adjustment.
- **Interval workouts:** warm-up, repeats, cool-down; steps by time or distance. Pause, skip and stop
  during a run.
- **Real running paces:** plan your workouts in min/km or min/mile, the way runners do, or in km/h or
  mph if you prefer. The app works out the belt speed for you.
- **Workout editor** with more than 20 templates: intervals, hills, tempo and easy runs.
- **Routes:** import a GPX file and run it on the treadmill: the incline follows the hills, and a map
  shows where you are.
- **Laps:** automatic every 1 km or 1 mile, plus a manual lap.
- **Cues:** beeps and optional voice prompts before a step changes.
- **Heart rate** from a Bluetooth sensor or the treadmill, with zones.
- **History** stored on your device, with FIT export for other running services.
- **Your data stays yours:** no account needed. Export everything to one file, or move settings and
  workouts to another device with QR codes. [Privacy policy](https://fennecpace.github.io/privacy/).
- **Sync, if you want it:** run a small server of your own, for example on a Raspberry Pi, and workouts,
  settings and runs stay the same on all your devices. The app works fully without it.
  [How to set it up](help/README.md#sync-with-your-own-server).

## Safety

A treadmill is a moving machine, so these rules come first:

- Stop is always on screen and needs a hold, so a stray touch can't stop the belt. On Android, Stop in
  the run notification and in the small window works with one tap, without a hold.
- Speed and incline stay inside the machine's range and your own limits.
- Speed changes ramp up and down, they never jump.
- After a lost connection during a run, the run goes on by itself only if the belt still runs as it
  did. If it stopped or was changed on the treadmill, nothing is sent until you confirm. A Stop you
  held while the connection was down is carried out as soon as it is back.
- Closing the app during a run asks first, then stops the belt before it closes. On Android, swiping the
  app away stops the belt without asking first.
- If you change the speed on the treadmill itself, the app follows.

## Installing

Packages are attached to each [release](https://github.com/FennecPace/FennecPace/releases):

| System | File | Install |
|---|---|---|
| Android (64-bit ARM) | `fennecpace-<version>-android-arm64.apk` | open it on the phone and allow installing from outside the Play Store |
| Arch Linux | `fennecpace-<version>-1-x86_64.pkg.tar.zst` | `sudo pacman -U <file>` |
| Arch Linux, from the AUR | [`fennecpace-bin`](https://aur.archlinux.org/packages/fennecpace-bin) (ready to run) or [`fennecpace`](https://aur.archlinux.org/packages/fennecpace) (compiled on your computer) | with `makepkg -si` or your AUR helper |
| Debian, Ubuntu | `fennecpace_<version>_amd64.deb` | `sudo apt install ./<file>` |
| Fedora | `fennecpace-<version>-1.x86_64.rpm` | `sudo dnf install ./<file>` |
| Other Linux | `fennecpace-<version>-x86_64.AppImage` | `chmod +x <file>`, then run it |
| Windows | `fennecpace-<version>-windows-x86_64-setup.exe` | run it: installs for the current user, no administrator rights (unsigned, Windows will warn) |

The Linux packages need glibc 2.39 or newer: Debian 13, Ubuntu 24.04, Fedora 40, Arch, or newer.
Plain `.tar.gz` and `.zip` archives are there too. iOS and macOS are not planned yet: there is no
hardware to test on.

Each release lists the SHA-256 sum of every file in `SHA256SUMS`, signed in `SHA256SUMS.asc`.
To check a download, with the key from
[`packaging/keys/`](packaging/keys/fennecpace-release-key.asc):

```sh
gpg --import fennecpace-release-key.asc
gpg --verify SHA256SUMS.asc SHA256SUMS
sha256sum --check --ignore-missing SHA256SUMS
```

The key's fingerprint is `748A B3F5 874E 910B 0AE0  CBB8 E592 434F 81BE 4316`.

## Development

Building, code layout and the command line tools are in [DEVELOPMENT.md](DEVELOPMENT.md).

## Contributing

Ideas, feedback and code are welcome, also on [Discord](https://discord.gg/kYWrNeAkaa). See
[CONTRIBUTING.md](CONTRIBUTING.md) and the [AI guidelines](AI_GUIDELINES.md).

## License

GPL-3.0-or-later, see [LICENSE](LICENSE), with an additional permission for distribution through
Apple's App Store, see [APP-STORE-EXCEPTION.md](APP-STORE-EXCEPTION.md).

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png)](https://slint.dev)

## Disclaimer

FennecPace is an independent project, not affiliated with any treadmill manufacturer. All product
names belong to their owners. Use it at your own risk and keep the treadmill's safety key within
reach.
