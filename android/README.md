# Android

The Android app, for maintainers. The UI and the whole app logic are the Rust crate
`crates/app-android` (a thin shell around `crates/app`); this Gradle project wraps it into an APK.

- `app/src/main/kotlin/.../MainActivity.kt`: a `NativeActivity` subclass. Asks for the Bluetooth
  runtime permissions (Nearby devices on Android 12+, location before) and notifications, reports
  the result to Rust, keeps Back from closing the app during a run. `shareReport` opens the system
  share sheet for an exported treadmill check report.
- Reports are written to `files/reports/` in the app's own storage (the newest five are kept) and
  handed out through a `FileProvider` (authority `<application id>.reports`,
  `app/src/main/res/xml/report_paths.xml`). This is what `androidx.core` is for, the only AndroidX
  dependency; its startup and profile installer parts are excluded.
- `RunService.kt`: foreground service of type `connectedDevice` with a partial wake lock, started
  by the app while a run is active, so the link to the treadmill survives screen off.
- The Java side of the Bluetooth library is compiled from the library's crate sources (found with
  `cargo metadata`), so it always matches the Rust version in `Cargo.lock`.
- `app/proguard-rules.pro`: keeps the classes that Rust calls through JNI.
- Icons: `icons/generate.sh` renders the adaptive launcher foreground from
  `assets/logo/fennecpace-mark.svg` (needs `resvg` and python3). Commit the results.

| | |
|---|---|
| Application id | `io.fennecpace.app` (development builds: `.dev` suffix) |
| minSdk / targetSdk / compileSdk | 26 (the UI toolkit's minimum) / 36 / 36 |
| ABIs | `arm64-v8a` only |
| Android Gradle Plugin / Gradle | 9.5.3 / 9.9.4 (wrapper committed, checksum pinned) |
| NDK / cargo-ndk | 30.0.16248370 / 4.1.2 |
| JDK | 17 or newer (CI uses 21) |

The application id is permanent once published: changing it makes a new app that does not update
the old one.

## Building

Needs the Android SDK (`ANDROID_HOME`, or `sdk.dir` in `android/local.properties`) with
`platforms;android-36` and `ndk;30.0.16248370`, `rustup target add aarch64-linux-android` and
`cargo install cargo-ndk --version 4.1.2 --locked`. No clang is needed.

```sh
cd android
./gradlew assembleRelease -Pfennecpace.dev=true
# APK: android/app/build/outputs/apk/release/app-release.apk
```

The Gradle build runs `cargo ndk ... build --release --locked -p fennecpace-android` and packs the
library. Properties: `fennecpace.versionName`, `fennecpace.versionCode`, `fennecpace.dev`
(development build, installed next to the release as "FennecPace Dev"), `fennecpace.cargo`.

## Versions

`packaging/version.sh` prints `android_name` (the versionName, as the Windows installer version:
`0.1.0`, `0.1.0-rc.1`, `0.1.0-dev.<sha8>`) and `android_code` (the versionCode):

    versionCode = X * 1000000 + Y * 1000 + Z

It grows with every release, so a release always installs over an older one. Limits: Y and Z
below 1000, X below 2100 (Android allows up to 2100000000), not 0.0.0; `version.sh` fails
otherwise. All builds of one X.Y.Z (development, `-rc.N`, final) share the code. Android installs
an APK over one with an equal or lower code, never over a higher one, so the final release
replaces its release candidates.

## Signing

Branch builds are development builds signed with a debug key. CI keeps that key in its cache, so
a newer branch build installs over an older one; if the cache is lost (or on another branch that
has no cache entry yet) the key changes and the old development build must be uninstalled first.

Tag builds are signed with the release key from these repository secrets (Settings, Secrets and
variables, Actions):

| Secret | Content |
|---|---|
| `ANDROID_KEYSTORE_BASE64` | the keystore file, `base64 -w0 fennecpace-release.jks` |
| `ANDROID_KEYSTORE_PASSWORD` | keystore password |
| `ANDROID_KEY_ALIAS` | key alias, e.g. `fennecpace` |
| `ANDROID_KEY_PASSWORD` | key password (PKCS12 keystores: the same as the keystore password) |

Without `ANDROID_KEYSTORE_BASE64` a tag still builds, signed with the debug key, and the file is
named `fennecpace-<label>-android-arm64-debug-signed.apk`.

Create the key once, on a trusted machine, and keep the keystore and passwords in a backup outside
the repository:

```sh
keytool -genkeypair -v -keystore fennecpace-release.jks -storetype PKCS12 \
  -alias fennecpace -keyalg RSA -keysize 4096 -validity 10000 \
  -dname "CN=FennecPace"
```

**Never commit a keystore** (`*.jks` and `*.keystore` are ignored). Android only installs an
update signed with the same key as the installed app: an APK signed with a different key (another
release key, or a debug key) cannot update it, the app must be uninstalled first, which deletes its
settings. A lost release key means users have to reinstall.

Locally, the release key is used when `FENNECPACE_KEYSTORE` (path), `FENNECPACE_KEYSTORE_PASSWORD`,
`FENNECPACE_KEY_ALIAS` and `FENNECPACE_KEY_PASSWORD` are set; otherwise the release build is
signed with the debug key in `~/.android/debug.keystore`.
