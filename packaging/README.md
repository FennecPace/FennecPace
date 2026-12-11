# Packaging

How FennecPace is packaged, for maintainers. CI (`.github/workflows/ci.yml`) builds every package
on each push and attaches them to the workflow run (14 days); a tag `vX.Y.Z` also publishes them
as a GitHub release with `SHA256SUMS`.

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
-p fennecpace-devtool`. Every script takes `[BINDIR] [OUTDIR]` (default `target/release` and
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

Voice cues link no speech library: the app runs a speech program it finds on `PATH` at start,
`spd-say` first, then `espeak-ng`, then `espeak` (the text as one argument after `--`, never
through a shell). Without one, Settings says to install speech-dispatcher or espeak-ng. They are
weak dependencies:

| Program | Debian / Ubuntu | Fedora / EL | Arch | Declared as |
|---|---|---|---|---|
| `spd-say` | speech-dispatcher | speech-dispatcher-utils | speech-dispatcher | deb `Recommends: speech-dispatcher \| espeak-ng`, rpm `Recommends: (speech-dispatcher-utils or espeak-ng)`, Arch optdepends |
| `espeak-ng` | espeak-ng | espeak-ng | espeak-ng | the alternative in the same lines, Arch optdepends |

Checked: Debian 13 package contents (`dpkg -c`), Fedora rawhide (mdapi file lists),
archlinux.org file lists. Windows speaks through SAPI, part of every desktop Windows; nothing to
install.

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
