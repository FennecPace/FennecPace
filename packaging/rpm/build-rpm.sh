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
# shellcheck source=packaging/common.sh
source "$here/../common.sh"
package_dirs "$@"
need_versions LABEL RPM_VERSION
need_voice linux
commit_date

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
src="$work/sources"
mkdir -p "$src"

cp "$bindir/fennecpace" "$bindir/fennecpace-scan" "$bindir/fennecpace-dev" "$src/"
cp "$root/packaging/linux/fennecpace.desktop" "$root/packaging/linux/fennecpace.xml" "$root/LICENSE" \
  "$root/packaging/licences/THIRD-PARTY-LICENSES.txt" "$src/"
tar -C "$root/packaging/icons" -cf "$src/icons.tar" hicolor
tar -C "$bindir" -cf "$src/voice.tar" "${voice_files[@]/#/voice/}"

# _docdir_fmt: the licence directory is share/licenses/fennecpace, where the app looks for its
# licence list, also when rpmbuild runs outside Fedora (elsewhere the default adds the version).
rpmbuild -bb --quiet \
  --define "_topdir $work/rpmbuild" \
  --define "_sourcedir $src" \
  --define "_rpmdir $outdir" \
  --define "_build_name_fmt fennecpace-$LABEL-%%{RELEASE}.%%{ARCH}.rpm" \
  --define "pkg_version $RPM_VERSION" \
  --define "_docdir_fmt %%{NAME}" \
  --define "pkg_date $(LC_ALL=C date -u -d "@$SOURCE_DATE_EPOCH" '+%a %b %d %Y')" \
  "$here/fennecpace.spec" >&2
echo "$outdir/fennecpace-$LABEL-1.x86_64.rpm"
