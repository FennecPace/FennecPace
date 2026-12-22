#!/usr/bin/env bash
# Builds the Arch Linux package fennecpace-<pkgver>-1-x86_64.pkg.tar.zst from already built
# release binaries, with makepkg. Run as a normal user (makepkg refuses root) on Arch Linux or any
# host with makepkg (CI runs it in an Arch container, see .github/workflows/ci.yml).
#
#   packaging/arch/build-package.sh [BINDIR] [OUTDIR]
#
# BINDIR defaults to target/release, OUTDIR to target/packages. ARCH_VERSION (pkgver) comes from
# the environment; without it the script runs packaging/version.sh itself.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=packaging/common.sh
source "$here/../common.sh"
package_dirs "$@"
need_versions ARCH_VERSION
need_voice linux
commit_date

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

sed "s/^pkgver=.*/pkgver=$ARCH_VERSION/" "$here/PKGBUILD" > "$work/PKGBUILD"
cp "$bindir/fennecpace" "$bindir/fennecpace-scan" "$bindir/fennecpace-dev" "$work/"
cp "$root/packaging/linux/fennecpace.desktop" "$root/packaging/linux/fennecpace.xml" "$root/LICENSE" \
  "$root/packaging/licences/THIRD-PARTY-LICENSES.txt" "$work/"
# The built-in voice (packaging/voice/fetch.sh linux).
tar -C "$bindir" -cf "$work/voice.tar" "${voice_files[@]/#/voice/}"
for size in 16 24 32 48 64 128 256 512; do
  cp "$root/packaging/icons/hicolor/${size}x${size}/fennecpace.png" "$work/icon-$size.png"
done

# --nodeps: the runtime dependencies need not be installed to package prebuilt binaries.
# PKGEXT: makepkg outside Arch may be set up for another compression.
(cd "$work" && PKGDEST="$outdir" PKGEXT=.pkg.tar.zst PACKAGER="Dardrai <26252703+Dardrai@users.noreply.github.com>" makepkg --nodeps --noconfirm --noprogressbar >&2)
ls "$outdir"/fennecpace-"$ARCH_VERSION"-*-x86_64.pkg.tar.zst
