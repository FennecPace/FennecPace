#!/usr/bin/env bash
# Checks a plain archive made by packaging/build-archive.sh: exactly the files it must hold, and
# the command line tools run from the unpacked folder. Run on the archive's own platform.
#
#   packaging/test-archive.sh ARCHIVE
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
archive="${1:?usage: test-archive.sh ARCHIVE}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
case "$archive" in
  *.tar.gz) platform=linux exe="" name="$(basename "$archive" .tar.gz)" ;;
  *.zip) platform=windows exe=".exe" name="$(basename "$archive" .zip)" ;;
  *) echo "not an archive of the app: $archive" >&2; exit 2 ;;
esac
if [[ "$platform" == linux ]]; then
  tar -xzf "$archive" -C "$work"
elif command -v 7z >/dev/null; then
  7z x -y -bso0 -bsp0 "-o$work" "$archive"
else
  unzip -q "$archive" -d "$work"
fi

wanted="$({
  printf '%s\n' "fennecpace$exe" "fennecpace-scan$exe" "fennecpace-dev$exe" README.md LICENSE \
    THIRD-PARTY-LICENSES.txt
  # Without the CR a checkout on Windows may put at the end of a line.
  awk -v p="$platform" '{ sub(/\r$/, "") } !/^#/ && NF && (NF == 1 || $2 == p) { print "voice/" $1 }' \
    "$here/voice/files.txt"
} | sed "s|^|$name/|" | LC_ALL=C sort)"
found="$(cd "$work" && find . -type f | sed 's|^\./||' | LC_ALL=C sort)"
if ! diff <(echo "$wanted") <(echo "$found"); then
  echo "$archive does not hold the files it must (< wanted, > found)" >&2
  exit 1
fi
bash "$here/test-tools.sh" "$work/$name/fennecpace-scan$exe" "$work/$name/fennecpace-dev$exe"
echo "$archive: ok"
