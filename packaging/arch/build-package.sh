#!/usr/bin/env bash
# Builds the Arch Linux package fennecpace-<pkgver>-1-x86_64.pkg.tar.zst from already built
# release binaries, with makepkg. Run as a normal user (makepkg refuses root) on Arch Linux or in
# an archlinux:base-devel container (CI does the latter, see .github/workflows/ci.yml).
#
#   packaging/arch/build-package.sh [BINDIR] [OUTDIR]
#
# BINDIR defaults to target/release, OUTDIR to target/packages. ARCH_VERSION (pkgver) comes from
# the environment; without it the script runs packaging/version.sh itself.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
bindir="$(cd "${1:-$root/target/release}" && pwd)"
outdir="${2:-$root/target/packages}"
mkdir -p "$outdir"
outdir="$(cd "$outdir" && pwd)"

# shellcheck disable=SC2154 # label, deb, rpm, arch are set by the eval of version.sh
if [[ -z "${ARCH_VERSION:-}" ]]; then
  eval "$(bash "$root/packaging/version.sh")"
  ARCH_VERSION="$arch"
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

sed "s/^pkgver=.*/pkgver=$ARCH_VERSION/" "$here/PKGBUILD" > "$work/PKGBUILD"
cp "$bindir/fennecpace" "$bindir/fennecpace-scan" "$bindir/fennecpace-dev" "$work/"
cp "$root/packaging/linux/fennecpace.desktop" "$root/packaging/linux/fennecpace.xml" "$root/LICENSE" \
  "$root/packaging/licences/THIRD-PARTY-LICENSES.txt" "$work/"
# The built-in voice (packaging/voice/fetch.sh linux).
for file in voice.onnx voice.onnx.json libonnxruntime.so NOTICE.txt onnxruntime-ThirdPartyNotices.txt; do
  [[ -f "$bindir/voice/$file" ]] || { echo "missing $bindir/voice/$file: run packaging/voice/fetch.sh linux" >&2; exit 1; }
  cp "$bindir/voice/$file" "$work/"
done
for size in 16 24 32 48 64 128 256 512; do
  cp "$root/packaging/icons/hicolor/${size}x${size}/fennecpace.png" "$work/icon-$size.png"
done

export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-$(git -C "$root" log -1 --format=%ct 2>/dev/null || date +%s)}"
# --nodeps: the runtime dependencies need not be installed to package prebuilt binaries.
# PKGEXT: makepkg outside Arch may be set up for another compression.
(cd "$work" && PKGDEST="$outdir" PKGEXT=.pkg.tar.zst PACKAGER="Dardrai <26252703+Dardrai@users.noreply.github.com>" makepkg --nodeps --noconfirm --noprogressbar >&2)
ls "$outdir"/fennecpace-"$ARCH_VERSION"-*-x86_64.pkg.tar.zst
