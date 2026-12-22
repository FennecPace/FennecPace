#!/usr/bin/env bash
# Runs the two command line tools of a package: a simulated scan that writes its report, and the
# developer console's version. Fails if one of them does not run.
#
#   packaging/test-tools.sh [SCAN] [DEV]
#
# SCAN and DEV are the programs, by default the ones on PATH.
set -euo pipefail

scan="${1:-fennecpace-scan}"
dev="${2:-fennecpace-dev}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
report="$work/scan.json"
# A Windows program wants a Windows path.
if command -v cygpath >/dev/null 2>&1; then report="$(cygpath -w "$report")"; fi
"$scan" --simulate --listen 1 --output "$report"
test -s "$work/scan.json"
"$dev" --version
