#!/usr/bin/env bash
# Tests packaging/version.sh in scratch repositories: release tags, commits after a tag, a
# raised workspace version, no tag at all. Run from anywhere; needs git.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
failed=0

repo="$scratch/repo"
mkdir -p "$repo/packaging"
cp "$here/version.sh" "$repo/packaging/version.sh"
git -C "$repo" init -q
git -C "$repo" config user.name test
git -C "$repo" config user.email test@example.invalid

workspace() {
  printf '[workspace.package]\nversion = "%s"\n' "$1" > "$repo/Cargo.toml"
}

commit() {
  git -C "$repo" add -A
  git -C "$repo" commit -q --allow-empty -m "$1"
}

# value KEY [TAG]: one value of the script's output.
value() {
  bash "$repo/packaging/version.sh" "${2:-}" 2>/dev/null | sed -n "s/^$1=//p"
}

expect() {
  local what="$1" want="$2" got="$3"
  if [[ "$got" != "$want" ]]; then
    echo "FAILED $what: wanted '$want', got '$got'" >&2
    failed=1
  fi
}

sha() {
  git -C "$repo" rev-parse --short=7 HEAD
}

# No tag in reach: a pre-release of the workspace version, counted from the first commit.
workspace 0.2.0
commit one
expect "no tag: label" "0.2.0-pre.1.g$(sha)" "$(value label)"
expect "no tag: code" "2000" "$(value android_code)"

# The commit of a release tag is that release, with and without the tag as argument.
git -C "$repo" tag v0.2.0
expect "on the tag: label" "0.2.0" "$(value label)"
expect "on the tag: deb" "0.2.0" "$(value deb)"
expect "tag given: label" "0.2.0" "$(value label v0.2.0)"
expect "tag given: code" "2000" "$(value android_code v0.2.0)"

# After the tag: a pre-release of the next patch version, in every format.
commit two
commit three
pre="pre.2.g$(sha)"
expect "after the tag: label" "0.2.1-$pre" "$(value label)"
expect "after the tag: deb" "0.2.1~$pre" "$(value deb)"
expect "after the tag: rpm" "0.2.1~$pre" "$(value rpm)"
expect "after the tag: arch" "0.2.1$pre" "$(value arch)"
expect "after the tag: win" "0.2.1-$pre" "$(value win)"
expect "after the tag: win_numeric" "0.2.1.0" "$(value win_numeric)"
expect "after the tag: android_name" "0.2.1-$pre" "$(value android_name)"
expect "after the tag: code" "2001" "$(value android_code)"
expect "after the tag: workspace" "0.2.0" "$(value workspace)"
expect "after the tag: prerelease" "false" "$(value prerelease)"

# A workspace version raised above the tag names the next release.
workspace 0.3.0
commit four
expect "raised workspace: label" "0.3.0-pre.3.g$(sha)" "$(value label)"
expect "raised workspace: code" "3000" "$(value android_code)"

# A tag with a suffix is no release tag: the count goes on from the last release.
git -C "$repo" tag v0.3.0-rc.1
expect "suffix tag given: label" "0.3.0-rc.1" "$(value label v0.3.0-rc.1)"
expect "suffix tag given: prerelease" "true" "$(value prerelease v0.3.0-rc.1)"
expect "suffix tag in the history: label" "0.3.0-pre.3.g$(sha)" "$(value label)"

# A workspace version below the tag does not lower the version.
workspace 0.1.0
commit five
expect "lower workspace: label" "0.2.1-pre.4.g$(sha)" "$(value label)"

# A tag that does not match the workspace version is refused.
if bash "$repo/packaging/version.sh" v0.9.0 > /dev/null 2>&1; then
  echo "FAILED: a tag other than the workspace version was accepted" >&2
  failed=1
fi

# Debian's own comparison: after the old release, before the new one, and by the count.
if command -v dpkg > /dev/null; then
  dpkg --compare-versions "0.2.1~pre.2.gabcdef0" gt "0.2.0" || { echo "FAILED: deb pre <= old" >&2; failed=1; }
  dpkg --compare-versions "0.2.1~pre.2.gabcdef0" lt "0.2.1" || { echo "FAILED: deb pre >= new" >&2; failed=1; }
  dpkg --compare-versions "0.2.1~pre.10.g0000000" gt "0.2.1~pre.9.gfffffff" || { echo "FAILED: deb count" >&2; failed=1; }
fi

if (( failed )); then
  exit 1
fi
echo "version.sh: all cases passed"
