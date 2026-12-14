#!/usr/bin/env bash
# Builds fennecpace-<label>-x86_64.AppImage from already built release binaries.
#
#   packaging/linux/build-appimage.sh [BINDIR] [OUTDIR]
#
# BINDIR defaults to target/release, OUTDIR to target/packages. LABEL comes from the environment
# (CI passes the output of packaging/version.sh); without it the script runs packaging/version.sh
# itself. Needs mksquashfs (squashfs-tools 4.6 or later) and curl; no root, no FUSE.
#
# An AppImage is the AppImage runtime (a static ELF file) followed by a SquashFS image of the
# application directory. The runtime is a pinned release, checked against its SHA-256. Set
# APPIMAGE_RUNTIME=/path/to/runtime-x86_64 to use a local copy (it is checked the same way).
# No libraries are bundled: the binaries need glibc (as new as on the build host), D-Bus,
# fontconfig and ALSA (libasound, for the cue sounds), and load the graphics libraries (Wayland or X11, xkbcommon, EGL / OpenGL) of the
# host, as every desktop has them. The built-in voice must be in BINDIR/voice
# (packaging/voice/fetch.sh linux); it goes to usr/lib/fennecpace/voice in the image.
set -euo pipefail

runtime_url="https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64"
runtime_sha256="2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d"

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
bindir="$(cd "${1:-$root/target/release}" && pwd)"
outdir="${2:-$root/target/packages}"
mkdir -p "$outdir"
outdir="$(cd "$outdir" && pwd)"

# shellcheck disable=SC2154 # label, deb, rpm, arch are set by the eval of version.sh
if [[ -z "${LABEL:-}" ]]; then
  eval "$(bash "$root/packaging/version.sh")"
  LABEL="$label"
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
app="$work/AppDir"

install -d -m 0755 "$app/usr/bin" "$app/usr/share/applications" "$app/usr/share/mime/packages"
for bin in fennecpace fennecpace-scan fennecpace-dev; do
  install -m 0755 "$bindir/$bin" "$app/usr/bin/$bin"
done
install -m 0755 "$here/AppRun" "$app/AppRun"
install -m 0644 "$here/fennecpace.desktop" "$app/fennecpace.desktop"
install -m 0644 "$here/fennecpace.desktop" "$app/usr/share/applications/fennecpace.desktop"
# The workout file type (*.fpworkouts), for desktop integration tools; the app also writes it
# into the user's own data directory when it starts.
install -m 0644 "$here/fennecpace.xml" "$app/usr/share/mime/packages/fennecpace.xml"
for dir in "$root"/packaging/icons/hicolor/*x*; do
  size="$(basename "$dir")"
  install -d -m 0755 "$app/usr/share/icons/hicolor/$size/apps"
  install -m 0644 "$dir/fennecpace.png" "$app/usr/share/icons/hicolor/$size/apps/fennecpace.png"
done
install -m 0644 "$root/packaging/icons/hicolor/256x256/fennecpace.png" "$app/fennecpace.png"
ln -s fennecpace.png "$app/.DirIcon"
install -m 0644 "$root/LICENSE" "$app/LICENSE"
# The third-party software in the programs and its licence texts, where the app finds it.
install -d -m 0755 "$app/usr/share/doc/fennecpace"
install -m 0644 "$root/packaging/licences/THIRD-PARTY-LICENSES.txt" \
  "$app/usr/share/doc/fennecpace/THIRD-PARTY-LICENSES.txt"
install -d -m 0755 "$app/usr/lib/fennecpace/voice"
for file in voice.onnx voice.onnx.json libonnxruntime.so NOTICE.txt onnxruntime-ThirdPartyNotices.txt; do
  [[ -f "$bindir/voice/$file" ]] || { echo "missing $bindir/voice/$file: run packaging/voice/fetch.sh linux" >&2; exit 1; }
  install -m 0644 "$bindir/voice/$file" "$app/usr/lib/fennecpace/voice/$file"
done

runtime="$work/runtime-x86_64"
if [[ -n "${APPIMAGE_RUNTIME:-}" ]]; then
  cp "$APPIMAGE_RUNTIME" "$runtime"
else
  curl -fsSL --retry 3 -o "$runtime" "$runtime_url"
fi
echo "$runtime_sha256  $runtime" | sha256sum --check --quiet

epoch="${SOURCE_DATE_EPOCH:-$(git -C "$root" log -1 --format=%ct 2>/dev/null || date +%s)}"
# mksquashfs refuses its time options while SOURCE_DATE_EPOCH is set.
env -u SOURCE_DATE_EPOCH mksquashfs "$app" "$work/app.squashfs" -root-owned -noappend -no-progress -quiet \
  -comp zstd -all-time "$epoch" -mkfs-time "$epoch" >/dev/null

out="$outdir/fennecpace-${LABEL}-x86_64.AppImage"
cat "$runtime" "$work/app.squashfs" > "$out"
chmod 0755 "$out"
echo "$out"
