# Packaging

How FennecPace is packaged, for maintainers. CI (`.github/workflows/ci.yml`) runs only on `main` and
on tags: a push to `main` is checked, with no packages; a tag `vX.Y.Z` is checked, packaged and
published as a GitHub release with `SHA256SUMS`. A run started by hand on any branch builds
every package and leaves them in a directory on the runner. Every package can also be built
on a Linux machine, see "Building a package locally".

Every job runs on the project's own runner, a Debian 13 machine (label `agent-box`), which
costs no runner minutes. All Linux packages are made from **one** release build there; the
Windows packages from one cross build (`cargo xwin`, target `x86_64-pc-windows-msvc`).
Nothing is compiled twice. The runner sets, in its own environment and not in the workflow:
`CARGO_TARGET_DIR`, `PKG_CONFIG_PATH` and `PKG_CONFIG_SYSROOT_DIR` (ALSA headers),
`LD_LIBRARY_PATH`, `PACKAGING_TOOLS_BIN` (makensis, rpmbuild, mksquashfs, bsdtar), `NSISDIR`,
`RPM_CONFIGDIR`, `DEB_SHLIBDEPS_ARGS`, `WINDOWS_CROSS_BIN` (the LLVM tools `cargo xwin`
needs), `ANDROID_HOME` and `JAVA_HOME`. It has no root and no containers: CI lists each
package and checks its contents, and installs none.

| File | Platform | Built by |
|---|---|---|
| `fennecpace-<label>-linux-x86_64.tar.gz` | Linux, plain archive | CI shell step |
| `fennecpace_<label>_amd64.deb` | Debian 13+, Ubuntu 25.04+ | `linux/build-deb.sh` |
| `fennecpace-<label>-x86_64.AppImage` | other Linux distributions | `linux/build-appimage.sh` |
| `fennecpace-<arch>-1-x86_64.pkg.tar.zst` | Arch Linux | `arch/build-package.sh` + `arch/PKGBUILD` |
| `fennecpace-<label>-1.x86_64.rpm` | Fedora 42+ | `rpm/build-rpm.sh` + `rpm/fennecpace.spec` |
| `fennecpace-<label>-windows-x86_64.zip` | Windows, plain archive | CI shell step |
| `fennecpace-<label>-windows-x86_64-setup.exe` | Windows 10/11 x64 installer | `windows/build-installer.sh` (NSIS 3) |
| `fennecpace-<label>-android-arm64.apk` | Android 8.0+ (API 26), arm64 phones | `android/` Gradle project, see `android/README.md` |

Every package contains the three programs: `fennecpace` (desktop app), `fennecpace-scan` and
`fennecpace-dev` (command line tools). The Linux packages add a desktop entry
(`linux/fennecpace.desktop`), the workout file type (`linux/fennecpace.xml`, see below), the
icon in the hicolor theme (PNG 16 to 512 px) and the license; the installer adds a Start menu
entry with the icon. It installs per user (`%LOCALAPPDATA%\Programs\FennecPace`) and never
asks for administrator rights.

### Workout files

A double click on a `*.fpworkouts` file starts the app with the file (`fennecpace <path>`),
or hands it to the app that is running, which offers the import.

- **Linux**: `linux/fennecpace.xml` (shared-mime-info: type
  `application/x-fennecpace-workouts`, glob `*.fpworkouts`, a sub-class of `application/json`)
  goes to `/usr/share/mime/packages/` in the deb, RPM, Arch package and AppImage; the
  distributions' shared-mime-info triggers and hooks update the MIME database. The desktop
  entry says `Exec=fennecpace %f` and `MimeType=application/x-fennecpace-workouts;`. The
  archive (`.tar.gz`) carries no file for it: the app writes its own desktop entry and the
  same file type into `~/.local/share/` when it starts and runs `update-mime-database` there
  if it is installed (`crates/app/src/desktop_entry.rs`), as for an AppImage.
- **Windows**: the installer writes `HKCU\Software\Classes\.fpworkouts` (ProgID
  `FennecPace.WorkoutFile`, its icon and `"<install dir>\fennecpace.exe" "%1"`) and tells
  Explorer (`SHChangeNotify`); the uninstaller removes the ProgID, and the extension while it
  still names it. The `.zip` registers nothing.

Run files (`*.fprun`, a run for another FennecPace to open) go the same way: type
`application/x-fennecpace-run` in the same `linux/fennecpace.xml` and in the desktop entry's
`MimeType`, ProgID `FennecPace.RunFile` on Windows. The app takes one only while "Run files"
is switched on.

## Signature of a release

The release job writes `SHA256SUMS` and signs it: `SHA256SUMS.asc`, a detached OpenPGP
signature made by `packaging/sign-sums.sh`. The script then checks its own signature against
the public key in `packaging/keys/fennecpace-release-key.asc` and fails the release if that
does not verify, or if the key is missing.

- Primary key (certify only): `748A B3F5 874E 910B 0AE0  CBB8 E592 434F 81BE 4316`, expires
  2028-12-12. Held by the owner, off line. It is never in CI or in this repository.
- Signing subkey: `B9F2 F057 9692 6FFA C4F6  845D 47A0 38FA AA7C AB73`, expires 2027-12-13.
  CI holds it in the repository secrets `GPG_SIGNING_SUBKEY` (armoured, from
  `gpg --export-secret-subkeys`) and `GPG_PASSPHRASE`.
- Before the subkey expires: extend it or add a new one with the primary key
  (`gpg --quick-set-expire <fingerprint> 1y '*'` or `gpg --quick-add-key <fingerprint> ed25519
  sign 1y`), export the public key again into `packaging/keys/`, export the subkey again
  into the secret.
- The app's updater installs a release only if its `SHA256SUMS` is signed by a key it has
  built in (`crates/update/src/signature.rs`, `RELEASE_KEYS`: the signing subkey's 32 bytes).
  It does not read expiry dates or revocations. A new subkey must be added there at least
  one release before the release job signs with it, or installed apps refuse the update.
- The packages themselves are not signed (no signed `.deb`, `.rpm` or Arch package, no
  Authenticode on Windows); the APK is signed with the Android release key.

## Versions

Everything derives from `version` in `[workspace.package]` of the root `Cargo.toml`, through
`packaging/version.sh [TAG]`. On a tag build CI runs it first and fails if the tag is not
`vX.Y.Z` or `vX.Y.Z-SUFFIX` with `X.Y.Z` equal to the workspace version. A suffix starts with a
letter and uses letters, digits and dots (`rc.1`, `beta.2`); it makes a GitHub pre-release.

| Build | label (file names) | Debian | RPM Version | Arch pkgver | Installer, Android versionName |
|---|---|---|---|---|---|
| tag `v0.1.0` | `0.1.0` | `0.1.0` | `0.1.0` | `0.1.0` | `0.1.0` |
| tag `v0.1.0-rc.1` | `0.1.0-rc.1` | `0.1.0~rc.1` | `0.1.0~rc.1` | `0.1.0rc.1` | `0.1.0-rc.1` |
| 5 commits after `v0.1.0` | `0.1.1-pre.5.g<sha7>` | `0.1.1~pre.5.g<sha7>` | `0.1.1~pre.5.g<sha7>` | `0.1.1pre.5.g<sha7>` | `0.1.1-pre.5.g<sha7>` |

- Pre-releases and development builds sort **before** the release in every package manager:
  `~` in Debian and RPM, a letter right after `X.Y.Z` in Arch (checked with `dpkg
  --compare-versions`, rpm's `rpm.vercmp` and Arch's `vercmp`). Note `0.1.0.dev...` (with a dot)
  would sort *after* `0.1.0` in Arch.
- A build that is no tag is versioned from the history: a pre-release of the next version,
  numbered by the commits since the last release tag. The next version is the patch after
  that tag, or the workspace version once it was raised above the tag. Such builds sort after
  the old release, before the new one and among themselves by the count
  (`packaging/test-version.sh` checks the rules).
- RPM Release and Arch pkgrel are always `1`; the Debian version has no revision.
- The installer's numeric file version is `X.Y.Z.0`; the suffix only appears in the displayed
  version.
- File names use the label, never `~` (GitHub release asset names do not keep it).
- Android versionCode (`android_code`) is `X * 1000000 + Y * 1000 + Z`, the same for every build
  of one `X.Y.Z` (details and limits in `android/README.md`).

## Building locally

Build the binaries first: `cargo build --release --locked -p fennecpace -p fennecpace-scan
-p fennecpace-devtool --features fennecpace/voice`, then `packaging/voice/fetch.sh linux` (or
`windows`) for the voice folder. Every script takes `[BINDIR] [OUTDIR]` (default `target/release` and
`target/packages`, so nothing lands in the source tree) and, without `LABEL` etc. in the
environment, versions the package as a development build of the current commit.

- **deb**: `packaging/linux/build-deb.sh`. Needs `dpkg-deb`, `dpkg-shlibdeps` (dpkg-dev),
  `strip`. No root (`dpkg-deb --root-owner-group`). Reproducible for a given commit.
- **AppImage**: `packaging/linux/build-appimage.sh`. Needs `mksquashfs` 4.6+ and `curl`; no root,
  no FUSE. Downloads the AppImage runtime release `20251108` and checks its SHA-256
  (`APPIMAGE_RUNTIME=<file>` uses a local copy).
- **Arch**: `packaging/arch/build-package.sh` on Arch (needs `base-devel`), as a normal user.
- **RPM**: `packaging/rpm/build-rpm.sh` on Fedora (needs `rpm-build`, `desktop-file-utils`,
  `binutils`).
- **Windows installer**: `packaging/windows/build-installer.sh`. Needs `makensis` (NSIS 3),
  which runs on Linux too, so the installer is made from cross-built programs without Windows.
  Silent install: `setup.exe /S [/PATH] [/D=<directory>]`.
- **Icons**: `packaging/icons/generate.sh` regenerates the PNG sizes and `fennecpace.ico` from
  `assets/logo/fennecpace-fox-icon-neon.png`, the 32 and 48 px sizes from `fennecpace-fox-mark.svg`
  and 16 and 24 px from `fennecpace-fox-head.svg` (needs `resvg` and python3). Commit the results.

## Runtime dependencies (Linux)

The binaries link glibc, libgcc_s, libdbus-1, libfontconfig and (the app, for its cue sounds)
libasound.so.2 (Debian / Ubuntu libasound2t64, Fedora / EL and Arch alsa-lib); dpkg-shlibdeps and rpm find these
on their own. The UI toolkit loads the rest with `dlopen`, so they are declared by hand:

| Library | Debian / Ubuntu | Fedora / EL | Arch |
|---|---|---|---|
| libwayland-client.so.0, libwayland-egl.so.1 | libwayland-client0, libwayland-egl1 | libwayland-client, libwayland-egl | wayland |
| libxkbcommon.so.0, libxkbcommon-x11.so.0 | libxkbcommon0, libxkbcommon-x11-0 | libxkbcommon, libxkbcommon-x11 | libxkbcommon, libxkbcommon-x11 |
| libX11.so.6, libX11-xcb.so.1 | libx11-6, libx11-xcb1 | libX11, libX11-xcb | libx11 |
| libXcursor.so.1, libXi.so.6, libXrender.so.1 | libxcursor1, libxi6, libxrender1 | libXcursor, libXi, libXrender | libxcursor, libxi, libxrender |
| libEGL.so.1, libGL.so.1 | libegl1, libgl1 | libglvnd-egl, libglvnd-glx | libglvnd |

Names checked against Debian 13 (`apt-cache`, `dpkg -S`), packages.ubuntu.com (noble),
Fedora 45 (mdapi file lists) and archlinux.org. BlueZ (`bluez`) is Recommends / optdepends only:
the simulator needs no Bluetooth. The foot pod ("Send speed to a watch", `fennecpace-dev
foot-pod`) registers a GATT application and an LE advertisement with a running `bluetoothd`
over the system bus (the libdbus-1 already linked); it needs no further library.

### The built-in voice

The Linux and Windows packages ship one voice for the voice cues, run in the app: a neural
voice model (`voice.onnx`, its settings `voice.onnx.json`) and the ONNX Runtime CPU library it
runs on (`libonnxruntime.so` / `onnxruntime.dll`, loaded by path, not linked), with
`NOTICE.txt` (licences and attribution) and `onnxruntime-ThirdPartyNotices.txt`. About 99 MB
on Linux, 85 MB on Windows.

- **Getting the files**: `packaging/voice/fetch.sh linux|windows [BINDIR]` downloads them from
  pinned URLs, checks pinned SHA-256 sums and writes `BINDIR/voice/` (default
  `target/release`). Downloads are cached in `$VOICE_CACHE` (default
  `~/.cache/fennecpace-voice`; CI caches that folder). Needs `curl`, `sha256sum`, `tar`, and
  `unzip`, `7z` or `python3` for the Windows zip. Build the app with `--features
  fennecpace/voice` (takes `sound` with it); every packaging script then expects
  `BINDIR/voice/`.
- **Where it goes**: `<install dir>\voice\` on Windows and in the archives,
  `/usr/lib/fennecpace/voice/` in deb, rpm, Arch and the AppImage. The app looks in this order:
  `$FENNECPACE_VOICE_DIR`, `voice/` beside the program, `<prefix>/lib/fennecpace/voice`,
  `<prefix>/share/fennecpace/voice` (prefix: the folder above the program's), then
  `/usr/lib/fennecpace/voice` and `/usr/local/lib/fennecpace/voice`. The updater replaces the
  `voice/` folder of an archive installation with the rest.
- **More voices**: Settings, "Voice", offers two more, downloaded only when the user asks (pinned
  URLs and SHA-256 sums in `crates/app/src/voices.rs`) into `voices/` beside the settings file.
  "System voice" is the speech below.
- **Android**: the APK holds the runtime only (see `android/README.md`); all three voices,
  Kathleen too, are downloaded on demand, and "System voice" (the phone's text to speech) is the
  default.
- **Windows**: `onnxruntime.dll` needs the Visual C++ runtime (`MSVCP140.dll`,
  `VCRUNTIME140_1.dll`), present on nearly every Windows 10/11. Without it the voice does not
  load and SAPI speaks.
- When the voice files are missing or cannot be loaded, or the model cannot say a sentence, the
  speech below speaks instead.

Below the built-in voice, voice cues link no speech library: the app runs a speech program it
finds on `PATH` at start, `spd-say` first, then `espeak-ng`, then `espeak` (the text as one
argument after `--`, never through a shell). Without one, Settings says to install
speech-dispatcher or espeak-ng. They are weak dependencies:

| Program | Debian / Ubuntu | Fedora / EL | Arch | Declared as |
|---|---|---|---|---|
| `spd-say` | speech-dispatcher | speech-dispatcher-utils | speech-dispatcher | deb `Recommends: speech-dispatcher \| espeak-ng`, rpm `Recommends: (speech-dispatcher-utils or espeak-ng)`, Arch optdepends |
| `espeak-ng` | espeak-ng | espeak-ng | espeak-ng | the alternative in the same lines, Arch optdepends |

Checked: Debian 13 package contents (`dpkg -c`), Fedora rawhide (mdapi file lists),
archlinux.org file lists. Windows speaks through SAPI, part of every desktop Windows; nothing to
install.

### Third-party licences

`packaging/licences/` holds the list of the third-party software in the programs and its
licences. `generate.py` builds it from `Cargo.lock` (`cargo tree` per platform, normal
dependencies only, with the packages and features of the release builds: dev-dependencies,
build scripts and procedural macros are not in a program) and from `components.tsv` (what does
not come through Cargo: the renderer's prebuilt binaries, ONNX Runtime, the Android libraries
from Gradle, and the Linux system libraries the programs link but we do not ship). Every
licence must be on `allowed.txt` (each with a reason); `overrides.tsv` gives a crate a licence
by hand where its Cargo.toml has none. Outputs, both committed:

- `libraries.tsv`: the list the app embeds (Settings, About, "Licences", part "Libraries").
- `THIRD-PARTY-LICENSES.txt`: the list with every licence text once (from the crates' own
  licence and NOTICE files), the voice notice, and the system libraries. Every package ships
  it: beside the programs in the `.tar.gz` and `.zip` and in the Windows install folder,
  `/usr/share/doc/fennecpace/` in the `.deb` and the AppImage, `/usr/share/licenses/fennecpace/`
  in the Arch and RPM packages, `assets/licenses/` in the APK.

After a change of `Cargo.lock`, `components.tsv` or `packaging/voice/NOTICE.txt`, run
`python3 packaging/licences/generate.py` and commit both files. CI runs `generate.py check`
(fails when they are out of date or a licence is not allowed) and the script's tests
(`python3 -m unittest discover -s packaging/licences`); the Android job compares the Gradle
rows of `components.tsv` with what Gradle resolves (`generate.py check-gradle`).

### glibc floor

The Linux binaries come from the project's runner, Debian 13 (glibc 2.41). dpkg and rpm turn
the highest glibc reference of the binaries into a requirement, so the package managers
enforce the floor. A distribution with an older glibc cannot install or run them:

| Distribution | glibc | Installs |
|---|---|---|
| Debian 13 | 2.41 | yes |
| Ubuntu 25.04 and newer | 2.41 and newer | yes |
| Ubuntu 24.04 | 2.39 | **no** |
| Fedora 42 and newer | 2.41 and newer | yes |
| RHEL / Alma / Rocky 10 | 2.39 | **no** |
| Arch Linux | 2.44 | yes |

Up to 0.1.0 the binaries came from an Ubuntu 24.04 machine (glibc 2.39). Supporting older
distributions again would need the binaries built against an older glibc. Not done.

## Not verified yet

- **The built-in voice on Windows**: cross-built and linked, never run on Windows; the DLL load
  and the SAPI fallback without the Visual C++ runtime are first checked by hand.

- **Windows installer**: built with NSIS on Linux and its contents listed, never run on
  Windows: CI cross-builds it and cannot run it. Unsigned: SmartScreen
  warns ("Windows protected your PC", *More info* > *Run anyway*). NSIS (zlib licence) allows
  distributing installers for any software, GPL included; the installer is a separate program
  and does not link FennecPace.
- **Installing the Linux packages**: CI builds the deb, RPM and Arch package with dpkg, rpm
  4.20.1 and makepkg 7.1.0 on Debian and checks their contents; it installs none. `apt install`,
  `dnf install` and `pacman -U` are first checked by hand.
- **Unsigned RPM on Fedora 45**: Fedora 45 plans to make rpm enforce signatures. If `dnf install
  ./fennecpace-*.rpm` refuses, use `dnf install --nogpgcheck ./fennecpace-*.rpm` or sign the
  packages.
- **AppImage over FUSE**: only extraction was tested. Mounting needs `fusermount3` (Arch: package
  `fuse3`); without it run `./fennecpace-*.AppImage --appimage-extract-and-run`. The tools run
  with the tool name as first argument (`./fennecpace-*.AppImage fennecpace-scan --help`) or
  through a link named `fennecpace-scan` / `fennecpace-dev`.
- **The desktop app's window** was never opened from a package (no display on the build host).
  For docks and task bars to match the window to the desktop entry, the app should call
  `slint::set_xdg_app_id("fennecpace")` before creating its window (Wayland app id and X11
  window class; the desktop entry says `StartupWMClass=fennecpace`). It does not yet.
