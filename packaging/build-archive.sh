#!/usr/bin/env bash
# Builds the plain archive of a platform from already built release binaries:
# fennecpace-<label>-linux-x86_64.tar.gz or fennecpace-<label>-windows-x86_64.zip.
#
#   packaging/build-archive.sh linux|windows [BINDIR] [OUTDIR]
#
# BINDIR defaults to target/release, OUTDIR to target/packages. LABEL comes from the
# environment; without it the script runs packaging/version.sh itself. The built-in voice must be
# in BINDIR/voice (packaging/voice/fetch.sh). The zip needs 7z or python3.
#
# The app's updater takes its files from these archives by their exact path (`names` in
# crates/app/src/update/files.rs).
set -euo pipefail

# shellcheck source=packaging/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"
platform="${1:?usage: build-archive.sh linux|windows [BINDIR] [OUTDIR]}"
shift
case "$platform" in
  linux) exe="" ;;
  windows) exe=".exe" ;;
  *) echo "unknown platform $platform (linux or windows)" >&2; exit 2 ;;
esac
package_dirs "$@"
need_versions LABEL
need_voice "$platform"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
name="fennecpace-$LABEL-$platform-x86_64"
mkdir -p "$work/$name/voice"
cp "$bindir/fennecpace$exe" "$bindir/fennecpace-scan$exe" "$bindir/fennecpace-dev$exe" \
  "$root/README.md" "$root/LICENSE" "$root/packaging/licences/THIRD-PARTY-LICENSES.txt" "$work/$name/"
cp "${voice_files[@]/#/$bindir/voice/}" "$work/$name/voice/"

if [[ "$platform" == linux ]]; then
  out="$outdir/$name.tar.gz"
  tar -C "$work" -czf "$out" "$name"
else
  out="$outdir/$name.zip"
  # 7z adds to an archive that is there.
  rm -f "$out"
  if command -v 7z >/dev/null; then
    # On Windows 7z wants a Windows path.
    target="$out"
    if command -v cygpath >/dev/null 2>&1; then target="$(cygpath -w "$out")"; fi
    (cd "$work" && 7z a -bso0 -bsp0 "$target" "$name")
  else
    (cd "$work" && python3 -I -m zipfile -c "$out" "$name")
  fi
fi
echo "$out"
