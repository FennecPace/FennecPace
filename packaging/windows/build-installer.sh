#!/usr/bin/env bash
# Builds fennecpace-<label>-windows-x86_64-setup.exe from already built Windows programs, with
# NSIS 3 (`makensis`). Runs on Windows (Git Bash, as in CI) and on Linux (cross-built programs).
#
#   packaging/windows/build-installer.sh [BINDIR] [OUTDIR]
#
# BINDIR defaults to target/release, OUTDIR to target/packages. LABEL, WIN_VERSION and
# WIN_VERSION_NUMERIC come from the environment; without them the script runs
# packaging/version.sh itself. MAKENSIS names the program if it is not on PATH.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=packaging/common.sh
source "$here/../common.sh"
package_dirs "$@"
need_versions LABEL WIN_VERSION WIN_VERSION_NUMERIC

need_voice windows
for file in fennecpace.exe fennecpace-scan.exe fennecpace-dev.exe; do
  [[ -f "$bindir/$file" ]] || { echo "missing $bindir/$file" >&2; exit 1; }
done

out="$outdir/fennecpace-$LABEL-windows-x86_64-setup.exe"
script="$here/fennecpace.nsi"
# On Windows makensis wants Windows paths.
if command -v cygpath >/dev/null 2>&1; then
  bindir="$(cygpath -w "$bindir")"
  out="$(cygpath -w "$out")"
  script="$(cygpath -w "$script")"
fi

"${MAKENSIS:-makensis}" -V2 -DAppVersion="$WIN_VERSION" -DAppVersionNumeric="$WIN_VERSION_NUMERIC" \
  -DBinDir="$bindir" -DOutFile="$out" "$script" >&2
echo "$out"
