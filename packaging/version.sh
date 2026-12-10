#!/usr/bin/env bash
# Derives every package version from the workspace version in the root Cargo.toml.
#
#   packaging/version.sh [TAG]
#
# With a tag (vX.Y.Z or vX.Y.Z-SUFFIX) the tag must match the workspace version X.Y.Z, or the
# script fails. Without a tag the build is a development build named after the commit
# ($GITHUB_SHA, else `git rev-parse HEAD`). Output is `key=value` lines, ready for $GITHUB_OUTPUT:
#
#   workspace  X.Y.Z                       from Cargo.toml
#   label      X.Y.Z | X.Y.Z-SUFFIX | dev-<sha8>     used in every file name
#   deb        X.Y.Z | X.Y.Z~SUFFIX | X.Y.Z~dev.<sha8>   Debian version (~ sorts before the release)
#   rpm        X.Y.Z | X.Y.Z~SUFFIX | X.Y.Z~dev.<sha8>   RPM Version (~ sorts before the release)
#   arch       X.Y.Z | X.Y.ZSUFFIX  | X.Y.Zdev.<sha8>    Arch pkgver (no hyphen; a letter right
#                                                        after X.Y.Z sorts before the release)
#   win        X.Y.Z | X.Y.Z-SUFFIX | X.Y.Z-dev.<sha8>   version shown by the Windows installer
#   win_numeric X.Y.Z.0                    numeric file version of the Windows installer
#   android_name X.Y.Z | X.Y.Z-SUFFIX | X.Y.Z-dev.<sha8>   Android versionName (shown only)
#   android_code X*1000000 + Y*1000 + Z    Android versionCode: grows with every new X.Y.Z and is
#                                          equal for all builds of one X.Y.Z (Android installs an
#                                          equal code over an installed app, never a lower one)
#   prerelease true | false                true for a tag with a suffix
#
# Package release numbers are not part of these: the Debian version has no revision, RPM Release
# and Arch pkgrel are 1. Development builds of one version do not sort among themselves (the
# commit id is not ordered); install them by file, not by version.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# First `version = "..."` inside [workspace.package].
workspace="$(awk '
  /^\[/ { in_pkg = ($0 == "[workspace.package]") }
  in_pkg && /^version[[:space:]]*=/ { gsub(/.*=[[:space:]]*"|".*/, ""); print; exit }
' "$root/Cargo.toml")"

if [[ ! "$workspace" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "error: workspace version '$workspace' in Cargo.toml is not X.Y.Z" >&2
  exit 1
fi

# Android versionCode: a positive integer up to 2100000000, so Y and Z stay below 1000, X below
# 2100, and 0.0.0 is out.
IFS=. read -r major minor patch <<< "$workspace"
android_code=$(( 10#$major * 1000000 + 10#$minor * 1000 + 10#$patch ))
if (( 10#$minor > 999 || 10#$patch > 999 || 10#$major > 2099 || android_code == 0 )); then
  echo "error: workspace version $workspace does not fit an Android versionCode (X.Y.Z with" \
    "X < 2100, Y and Z < 1000, not 0.0.0)" >&2
  exit 1
fi

tag="${1:-}"
if [[ -n "$tag" ]]; then
  # A suffix starts with a letter and uses letters, digits and dots only (rc.1, beta.2): it has
  # to be valid in Debian, RPM and Arch versions, file names and GitHub release asset names,
  # and the leading letter makes it sort before the release in Arch's vercmp.
  if [[ ! "$tag" =~ ^v([0-9]+\.[0-9]+\.[0-9]+)(-([A-Za-z][0-9A-Za-z.]*))?$ ]]; then
    echo "error: tag '$tag' is not vX.Y.Z or vX.Y.Z-SUFFIX (suffix: a letter, then letters, digits, dots)" >&2
    exit 1
  fi
  base="${BASH_REMATCH[1]}"
  suffix="${BASH_REMATCH[3]}"
  if [[ "$base" != "$workspace" ]]; then
    echo "error: tag '$tag' does not match the workspace version $workspace in Cargo.toml" >&2
    exit 1
  fi
  if [[ -n "$suffix" ]]; then
    label="$workspace-$suffix"
    deb="$workspace~$suffix"
    rpm="$workspace~$suffix"
    arch="$workspace$suffix"
    win="$workspace-$suffix"
    prerelease=true
  else
    label="$workspace"
    deb="$workspace"
    rpm="$workspace"
    arch="$workspace"
    win="$workspace"
    prerelease=false
  fi
else
  sha="${GITHUB_SHA:-$(git -C "$root" rev-parse HEAD)}"
  sha8="${sha:0:8}"
  label="dev-$sha8"
  deb="$workspace~dev.$sha8"
  rpm="$workspace~dev.$sha8"
  arch="${workspace}dev.$sha8"
  win="$workspace-dev.$sha8"
  prerelease=false
fi

echo "workspace=$workspace"
echo "label=$label"
echo "deb=$deb"
echo "rpm=$rpm"
echo "arch=$arch"
echo "win=$win"
echo "win_numeric=$workspace.0"
echo "android_name=$win"
echo "android_code=$android_code"
echo "prerelease=$prerelease"
