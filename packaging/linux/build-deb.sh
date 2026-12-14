#!/usr/bin/env bash
# Builds fennecpace_<label>_amd64.deb from already built release binaries.
#
#   packaging/linux/build-deb.sh [BINDIR] [OUTDIR]
#
# BINDIR defaults to target/release, OUTDIR to target/packages. LABEL and DEB_VERSION come from
# the environment (CI passes the output of packaging/version.sh); without them the script runs
# packaging/version.sh itself (development build). Needs dpkg-deb and dpkg-shlibdeps (package
# dpkg-dev) and the shared libraries the binaries link against; no root. The built-in voice must
# be in BINDIR/voice (packaging/voice/fetch.sh linux); it goes to /usr/lib/fennecpace/voice.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
bindir="$(cd "${1:-$root/target/release}" && pwd)"
outdir="${2:-$root/target/packages}"
mkdir -p "$outdir"
outdir="$(cd "$outdir" && pwd)"

# shellcheck disable=SC2154 # label, deb, rpm, arch are set by the eval of version.sh
if [[ -z "${LABEL:-}" || -z "${DEB_VERSION:-}" ]]; then
  eval "$(bash "$root/packaging/version.sh")"
  LABEL="$label"
  DEB_VERSION="$deb"
fi

maintainer="Dardrai <26252703+Dardrai@users.noreply.github.com>"
bins=(fennecpace fennecpace-scan fennecpace-dev)

# Loaded with dlopen at run time by the UI toolkit, so dpkg-shlibdeps cannot see them:
# Wayland, X11, keyboard handling (xkbcommon) and OpenGL / EGL.
runtime_libs="libwayland-client0, libwayland-egl1, libxkbcommon0, libxkbcommon-x11-0, \
libx11-6, libx11-xcb1, libxcursor1, libxi6, libxrender1, libegl1, libgl1"

voice="$bindir/voice"
for file in voice.onnx voice.onnx.json libonnxruntime.so NOTICE.txt onnxruntime-ThirdPartyNotices.txt; do
  [[ -f "$voice/$file" ]] || { echo "missing $voice/$file: run packaging/voice/fetch.sh linux" >&2; exit 1; }
done

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
pkg="$work/pkg"

install -d -m 0755 "$pkg/DEBIAN" "$pkg/usr/bin" "$pkg/usr/share/applications" \
  "$pkg/usr/share/mime/packages" "$pkg/usr/share/doc/fennecpace"
for bin in "${bins[@]}"; do
  install -m 0755 "$bindir/$bin" "$pkg/usr/bin/$bin"
  # The release profile keeps symbol names; Debian packages ship fully stripped binaries.
  strip --strip-unneeded --remove-section=.comment --remove-section=.note "$pkg/usr/bin/$bin"
done
install -m 0644 "$here/fennecpace.desktop" "$pkg/usr/share/applications/fennecpace.desktop"
# The workout file type (*.fpworkouts); shared-mime-info's trigger updates the database.
install -m 0644 "$here/fennecpace.xml" "$pkg/usr/share/mime/packages/fennecpace.xml"
for dir in "$root"/packaging/icons/hicolor/*x*; do
  size="$(basename "$dir")"
  install -d -m 0755 "$pkg/usr/share/icons/hicolor/$size/apps"
  install -m 0644 "$dir/fennecpace.png" "$pkg/usr/share/icons/hicolor/$size/apps/fennecpace.png"
done
install -m 0644 "$here/debian/copyright" "$pkg/usr/share/doc/fennecpace/copyright"
# The third-party software in the programs and its licence texts (packaging/licences). Not
# compressed: the app opens it from Settings, About, "Licences".
install -m 0644 "$root/packaging/licences/THIRD-PARTY-LICENSES.txt" \
  "$pkg/usr/share/doc/fennecpace/THIRD-PARTY-LICENSES.txt"
# The built-in voice: data and the runtime library the app loads from there (not linked).
install -d -m 0755 "$pkg/usr/lib/fennecpace/voice"
install -m 0644 "$voice"/voice.onnx "$voice"/voice.onnx.json "$voice"/libonnxruntime.so \
  "$voice"/NOTICE.txt "$voice"/onnxruntime-ThirdPartyNotices.txt "$pkg/usr/lib/fennecpace/voice/"

# Dates come from the commit (or SOURCE_DATE_EPOCH), so the same commit gives the same package.
epoch="${SOURCE_DATE_EPOCH:-$(git -C "$root" log -1 --format=%ct 2>/dev/null || date +%s)}"
export SOURCE_DATE_EPOCH="$epoch"
{
  echo "fennecpace ($DEB_VERSION) unstable; urgency=medium"
  echo
  echo "  * Package of FennecPace $LABEL, built from the upstream sources."
  echo "    Release notes: https://github.com/FennecPace/FennecPace/releases"
  echo
  echo " -- $maintainer  $(date -u -R -d "@$epoch")"
} | gzip -9n > "$pkg/usr/share/doc/fennecpace/changelog.gz"
chmod 0644 "$pkg/usr/share/doc/fennecpace/changelog.gz"

# Libraries the binaries link against, with minimum versions, from the installed packages.
mkdir -p "$work/src/debian"
printf 'Source: fennecpace\n\nPackage: fennecpace\nArchitecture: amd64\n' > "$work/src/debian/control"
# The voice's runtime library counts too (libstdc++): the app loads it.
# DEB_SHLIBDEPS_ARGS: more arguments, for a host where a linked library is only unpacked and not
# installed (`-S<unpacked package with its DEBIAN directory>`).
read -r -a more_args <<< "${DEB_SHLIBDEPS_ARGS:-}"
shlibs="$(cd "$work/src" && dpkg-shlibdeps -O "${more_args[@]}" "${bins[@]/#/-e$pkg/usr/bin/}" \
  "-e$pkg/usr/lib/fennecpace/voice/libonnxruntime.so")"
shlibs="${shlibs#shlibs:Depends=}"

installed_size="$(du -sk --exclude=DEBIAN "$pkg" | cut -f1)"
cat > "$pkg/DEBIAN/control" <<EOF
Package: fennecpace
Version: $DEB_VERSION
Architecture: amd64
Maintainer: $maintainer
Installed-Size: $installed_size
Depends: $shlibs, $runtime_libs
Suggests: speech-dispatcher | espeak-ng
Recommends: bluez
Section: utils
Priority: optional
Homepage: https://github.com/FennecPace/FennecPace
Description: control FTMS treadmills over Bluetooth
 FennecPace controls treadmills that implement the Bluetooth Fitness Machine
 Service (FTMS). It is in early development.
 .
 The package contains the desktop app (fennecpace), a tool that inspects a
 fitness machine and writes a JSON report (fennecpace-scan) and a developer
 console (fennecpace-dev). All three include a simulated treadmill, so they
 can be tried without a machine. Bluetooth needs BlueZ. The voice cues use a
 built-in voice (ONNX Runtime and a Piper voice, see
 /usr/lib/fennecpace/voice/NOTICE.txt).
EOF

find "$pkg" -exec touch -h -d "@$epoch" {} +
out="$outdir/fennecpace_${LABEL}_amd64.deb"
dpkg-deb --root-owner-group -Zxz --build "$pkg" "$out" >/dev/null
echo "$out"
