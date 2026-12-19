#!/usr/bin/env bash
# Builds fennecpace-<label>-1.x86_64.rpm from already built release binaries, with rpmbuild.
# CI runs it in a Fedora container (see .github/workflows/ci.yml); any host with rpmbuild and
# desktop-file-utils works. No root needed.
#
#   packaging/rpm/build-rpm.sh [BINDIR] [OUTDIR]
#
# BINDIR defaults to target/release, OUTDIR to target/packages. LABEL and RPM_VERSION come from
# the environment; without them the script runs packaging/version.sh itself. The file name uses
# LABEL (no ~, which GitHub release asset names do not keep); the version inside is RPM_VERSION.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
bindir="$(cd "${1:-$root/target/release}" && pwd)"
outdir="${2:-$root/target/packages}"
mkdir -p "$outdir"
outdir="$(cd "$outdir" && pwd)"

# shellcheck disable=SC2154 # label, deb, rpm, arch are set by the eval of version.sh
if [[ -z "${LABEL:-}" || -z "${RPM_VERSION:-}" ]]; then
  eval "$(bash "$root/packaging/version.sh")"
  LABEL="$label"
  RPM_VERSION="$rpm"
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
src="$work/sources"
mkdir -p "$src"

cp "$bindir/fennecpace" "$bindir/fennecpace-scan" "$bindir/fennecpace-dev" "$src/"
cp "$root/packaging/linux/fennecpace.desktop" "$root/packaging/linux/fennecpace.xml" "$root/LICENSE" \
  "$root/packaging/licences/THIRD-PARTY-LICENSES.txt" "$src/"
tar -C "$root/packaging/icons" -cf "$src/icons.tar" hicolor
for file in voice.onnx voice.onnx.json libonnxruntime.so NOTICE.txt onnxruntime-ThirdPartyNotices.txt; do
  [[ -f "$bindir/voice/$file" ]] || { echo "missing $bindir/voice/$file: run packaging/voice/fetch.sh linux" >&2; exit 1; }
done
tar -C "$bindir" -cf "$src/voice.tar" voice/voice.onnx voice/voice.onnx.json \
  voice/libonnxruntime.so voice/NOTICE.txt voice/onnxruntime-ThirdPartyNotices.txt

epoch="${SOURCE_DATE_EPOCH:-$(git -C "$root" log -1 --format=%ct 2>/dev/null || date +%s)}"
export SOURCE_DATE_EPOCH="$epoch"
# _docdir_fmt: the licence directory is share/licenses/fennecpace, where the app looks for its
# licence list, also when rpmbuild runs outside Fedora (elsewhere the default adds the version).
rpmbuild -bb --quiet \
  --define "_topdir $work/rpmbuild" \
  --define "_sourcedir $src" \
  --define "_rpmdir $outdir" \
  --define "_build_name_fmt fennecpace-$LABEL-%%{RELEASE}.%%{ARCH}.rpm" \
  --define "pkg_version $RPM_VERSION" \
  --define "_docdir_fmt %%{NAME}" \
  --define "pkg_date $(LC_ALL=C date -u -d "@$epoch" '+%a %b %d %Y')" \
  "$here/fennecpace.spec" >&2
echo "$outdir/fennecpace-$LABEL-1.x86_64.rpm"
