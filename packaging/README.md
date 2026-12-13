# Packaging

How FennecPace is packaged, for maintainers. CI (`.github/workflows/ci.yml`) builds every package
on each push to `main` (and for a run started by hand on any branch) and attaches them to the
workflow run (14 days); a push to a `dev/**` branch is only checked. A tag `vX.Y.Z` also
publishes the packages as a GitHub release with `SHA256SUMS`.

All Linux packages are made from **one** release build on the `ubuntu-24.04` runner; the Windows
packages from one build on `windows-2025`. Nothing is compiled twice.

| File | Platform | Built by |
|---|---|---|
| `fennecpace-<label>-linux-x86_64.tar.gz` | Linux, plain archive | CI shell step |
| `fennecpace_<label>_amd64.deb` | Debian 13+, Ubuntu 24.04+ | `linux/build-deb.sh` |
| `fennecpace-<label>-x86_64.AppImage` | other Linux distributions | `linux/build-appimage.sh` |
| `fennecpace-<arch>-1-x86_64.pkg.tar.zst` | Arch Linux | `arch/build-package.sh` + `arch/PKGBUILD` |
| `fennecpace-<label>-1.x86_64.rpm` | Fedora, RHEL / Alma / Rocky 10 | `rpm/build-rpm.sh` + `rpm/fennecpace.spec` |
| `fennecpace-<label>-windows-x86_64.zip` | Windows, plain archive | CI shell step |
| `fennecpace-<label>-windows-x86_64-setup.exe` | Windows 10/11 x64 installer | `windows/fennecpace.iss` (Inno Setup 6) |
| `fennecpace-<label>-android-arm64.apk` | Android 8.0+ (API 26), arm64 phones | `android/` Gradle project, see `android/README.md` |

Every package contains the three programs: `fennecpace` (desktop app), `fennecpace-scan` and
`fennecpace-dev` (command line tools). The Linux packages add a desktop entry
(`linux/fennecpace.desktop`), the icon in the hicolor theme (PNG 16 to 512 px) and the
license; the installer adds a Start menu entry with the icon. It installs per user
(`%LOCALAPPDATA%\Programs\FennecPace`) and never asks for administrator rights.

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
| branch push | `dev-<sha8>` | `0.1.0~dev.<sha8>` | `0.1.0~dev.<sha8>` | `0.1.0dev.<sha8>` | `0.1.0-dev.<sha8>` |

- Pre-releases and development builds sort **before** the release in every package manager:
  `~` in Debian and RPM, a letter right after `X.Y.Z` in Arch (checked with `dpkg
  --compare-versions`, rpm's `rpm.vercmp` and Arch's `vercmp`). Note `0.1.0.dev...` (with a dot)
  would sort *after* `0.1.0` in Arch.
- Development builds of one version do not sort among themselves (the commit id is not ordered).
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
- **Windows installer**: on Windows with Inno Setup 6, see the header of
  `packaging/windows/fennecpace.iss` for the `ISCC.exe` command.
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

The Linux binaries come from the `ubuntu-24.04` runner (glibc 2.39). The app references
`GLIBC_2.39` (weak, from the Rust standard library) and `GLIBC_2.35`; the tools need 2.34. dpkg
and rpm turn the highest reference into a requirement (`libc6 (>= 2.39)`,
`libc.so.6(GLIBC_2.39)(64bit)`), so the package managers enforce the floor:

| Distribution | glibc | Installs |
|---|---|---|
| Debian 13 | 2.41 | yes |
| Ubuntu 24.04 | 2.39 | yes |
| Fedora 40 / 44 / 45 | 2.39 / 2.43 / 2.44 | yes |
| RHEL / Alma / Rocky 10 | 2.39 | yes |
| RHEL / Alma / Rocky 9 | 2.34 | **no** |
| Arch Linux | 2.44 | yes |

Supporting EL9 would need the Linux binaries built in an older-glibc container (for example
AlmaLinux 9) instead of on the Ubuntu runner. Not done.

## Not verified yet

- **The built-in voice on Windows**: cross-built and linked, never run on Windows; the DLL load
  and the SAPI fallback without the Visual C++ runtime are first checked by hand.

- **Windows installer**: never built; first checked by CI, which installs it silently, runs the
  tools, checks the Start menu entry and PATH, and uninstalls. Unsigned: SmartScreen warns
  ("Windows protected your PC", *More info* > *Run anyway*). Inno Setup's license allows
  distributing installers for any software, GPL included; the installer is a separate program
  and does not link FennecPace.
- **Arch and RPM packages in CI**: the containers, `pacman -U`, `dnf install`, `namcap` and
  `rpmlint` run only in CI. Locally both packages were built with makepkg 7.1.0 and rpm 4.20.1
  outside their distributions.
- **Unsigned RPM on Fedora 45**: Fedora 45 plans to make rpm enforce signatures. If `dnf install
  ./fennecpace-*.rpm` refuses, use `dnf install --nogpgcheck ./fennecpace-*.rpm` (CI tries both
  and logs which one worked) or sign the packages.
- **AppImage over FUSE**: only extraction was tested. Mounting needs `fusermount3` (Arch: package
  `fuse3`); without it run `./fennecpace-*.AppImage --appimage-extract-and-run`. The tools run
  with the tool name as first argument (`./fennecpace-*.AppImage fennecpace-scan --help`) or
  through a link named `fennecpace-scan` / `fennecpace-dev`.
- **The desktop app's window** was never opened from a package (no display on the build host).
  For docks and task bars to match the window to the desktop entry, the app should call
  `slint::set_xdg_app_id("fennecpace")` before creating its window (Wayland app id and X11
  window class; the desktop entry says `StartupWMClass=fennecpace`). It does not yet.
