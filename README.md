<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo/fennecpace-logo-dark.png">
    <img alt="FennecPace" src="assets/logo/fennecpace-logo-light.png" width="420">
  </picture>
</p>

FennecPace controls a treadmill over Bluetooth using the standard Fitness Machine Service (FTMS).
If your treadmill supports FTMS, it should work.

**Status:** planning. There is no code yet.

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
- After a Bluetooth reconnect, nothing is sent to the belt until you confirm.
- If you change the speed on the treadmill itself, the app follows.

## Platforms

| Platform | Target |
|---|---|
| Android phone | yes |
| Linux desktop | yes |
| Windows | yes |
| iOS, macOS | not planned (yet), no hardware to test on |

The tech stack isn't decided. It depends on a first test against a real treadmill.

## Contributing

Nothing to build or run yet. Ideas and feedback are welcome as issues. See
[CONTRIBUTING.md](CONTRIBUTING.md) and the [AI guidelines](AI_GUIDELINES.md).

## License

GPL-3.0-or-later, see [LICENSE](LICENSE).

## Disclaimer

FennecPace is an independent project, not affiliated with any treadmill manufacturer. All product
names belong to their owners. Use it at your own risk and keep the treadmill's safety key within
reach.
