#!/usr/bin/env bash
# Derives every package version from the release tags and the workspace version in the root
# Cargo.toml.
#
#   packaging/version.sh [TAG]
#
# With a tag (vX.Y.Z or vX.Y.Z-SUFFIX) the tag must match the workspace version X.Y.Z, or the
# script fails. Without a tag the version comes from the history: the commit of a release tag
# is that release; N commits after the last release tag vA.B.C it is a pre-release of the next
# version, X.Y.Z-pre.N.g<sha7>. The next version is A.B.(C+1), or the workspace version once
# that was raised above the tag. So builds between two releases sort after the old release,
# before the new one, and among themselves by N. Without any release tag in reach (a shallow
# clone) it is a pre-release of the workspace version with the count of all commits.
# Output is `key=value` lines, ready for $GITHUB_OUTPUT (PRE stands for pre.N.g<sha7>):
#
#   workspace  X.Y.Z                       from Cargo.toml
#   label      X.Y.Z | X.Y.Z-SUFFIX | X.Y.Z-PRE     used in every file name
#   deb        X.Y.Z | X.Y.Z~SUFFIX | X.Y.Z~PRE     Debian version (~ sorts before the release)
#   rpm        X.Y.Z | X.Y.Z~SUFFIX | X.Y.Z~PRE     RPM Version (~ sorts before the release)
#   arch       X.Y.Z | X.Y.ZSUFFIX  | X.Y.ZPRE      Arch pkgver (no hyphen; a letter right
#                                                   after X.Y.Z sorts before the release)
#   win        X.Y.Z | X.Y.Z-SUFFIX | X.Y.Z-PRE     version shown by the Windows installer
#   win_numeric X.Y.Z.0                    numeric file version of the Windows installer
#   android_name X.Y.Z | X.Y.Z-SUFFIX | X.Y.Z-PRE   Android versionName (shown only)
#   android_code X*1000000 + Y*1000 + Z    Android versionCode: grows with every new X.Y.Z and is
#                                          equal for all builds of one X.Y.Z (Android installs an
#                                          equal code over an installed app, never a lower one)
#   prerelease true | false                true for a tag with a suffix
#
# X.Y.Z in a line is the version the build belongs to: the tag's, or the next one for a
# pre-release. Package release numbers are not part of these: the Debian version has no
# revision, RPM Release and Arch pkgrel are 1.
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
  version="$workspace"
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
  sha7="$(git -C "$root" rev-parse --short=7 HEAD)"
  # The last release tag in reach: vA.B.C without a suffix. `--long` gives <tag>-<N>-g<sha>.
  if described="$(git -C "$root" describe --tags --long --abbrev=7 \
      --match 'v[0-9]*.[0-9]*.[0-9]*' --exclude '*-*' HEAD 2>/dev/null)" &&
     [[ "$described" =~ ^v([0-9]+)\.([0-9]+)\.([0-9]+)-([0-9]+)-g[0-9a-f]+$ ]]; then
    released="${BASH_REMATCH[1]}.${BASH_REMATCH[2]}.${BASH_REMATCH[3]}"
    distance="${BASH_REMATCH[4]}"
    next="${BASH_REMATCH[1]}.${BASH_REMATCH[2]}.$(( 10#${BASH_REMATCH[3]} + 1 ))"
    # A workspace version raised above the tag names the next release itself.
    if [[ "$workspace" != "$released" &&
          "$(printf '%s\n%s\n' "$released" "$workspace" | sort -V | tail -n 1)" == "$workspace" ]]; then
      next="$workspace"
    fi
  else
    echo "warning: no release tag in reach; versioned as a pre-release of $workspace" >&2
    released=""
    distance="$(git -C "$root" rev-list --count HEAD)"
    next="$workspace"
  fi
  prerelease=false
  if [[ -n "$released" && "$distance" == 0 ]]; then
    # The commit of a release tag.
    version="$released"
    label="$version"
    deb="$version"
    rpm="$version"
    arch="$version"
    win="$version"
  else
    version="$next"
    pre="pre.$distance.g$sha7"
    label="$version-$pre"
    deb="$version~$pre"
    rpm="$version~$pre"
    arch="$version$pre"
    win="$version-$pre"
  fi
fi

# Android versionCode: a positive integer up to 2100000000, so Y and Z stay below 1000, X below
# 2100, and 0.0.0 is out.
IFS=. read -r major minor patch <<< "$version"
android_code=$(( 10#$major * 1000000 + 10#$minor * 1000 + 10#$patch ))
if (( 10#$minor > 999 || 10#$patch > 999 || 10#$major > 2099 || android_code == 0 )); then
  echo "error: version $version does not fit an Android versionCode (X.Y.Z with" \
    "X < 2100, Y and Z < 1000, not 0.0.0)" >&2
  exit 1
fi

echo "workspace=$workspace"
echo "label=$label"
echo "deb=$deb"
echo "rpm=$rpm"
echo "arch=$arch"
echo "win=$win"
echo "win_numeric=$version.0"
echo "android_name=$win"
echo "android_code=$android_code"
echo "prerelease=$prerelease"
