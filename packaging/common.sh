# shellcheck shell=bash
# What the package scripts share. Sourced, not run:
#
#   source "$(dirname "${BASH_SOURCE[0]}")/../common.sh"
#   package_dirs "$@"
#
# Sets `root`, the top of the source tree.

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# package_dirs [BINDIR] [OUTDIR]: sets `bindir` (default target/release) and `outdir` (default
# target/packages, made if missing), both absolute.
package_dirs() {
  bindir="$(cd "${1:-$root/target/release}" && pwd)"
  outdir="${2:-$root/target/packages}"
  mkdir -p "$outdir"
  outdir="$(cd "$outdir" && pwd)"
}

# need_versions NAME...: the version variables a script uses (LABEL, DEB_VERSION, ...) come from
# the environment (CI passes the output of packaging/version.sh). If one of them is missing, all
# are taken from packaging/version.sh: a development build of the current commit.
need_versions() {
  local name versions
  for name in "$@"; do
    [[ -z "${!name:-}" ]] || continue
    versions="$(bash "$root/packaging/version.sh")"
    eval "$versions"
    # shellcheck disable=SC2034,SC2154 # used by the scripts; set by the eval
    LABEL="$label" DEB_VERSION="$deb" RPM_VERSION="$rpm" ARCH_VERSION="$arch" \
      WIN_VERSION="$win" WIN_VERSION_NUMERIC="$win_numeric"
    return
  done
}

# need_voice linux|windows: sets `voice_files`, the names in packaging/voice/files.txt for that
# platform, and fails if one is missing in BINDIR/voice.
need_voice() {
  local name only
  voice_files=()
  while read -r name only; do
    # A checkout on Windows may end the lines with CR LF; `read` keeps the CR.
    name="${name%$'\r'}" only="${only%$'\r'}"
    [[ -n "$name" && "$name" != "#"* ]] || continue
    [[ -z "$only" || "$only" == "$1" ]] || continue
    [[ -f "$bindir/voice/$name" ]] || {
      echo "missing $bindir/voice/$name: run packaging/voice/fetch.sh $1" >&2
      exit 1
    }
    voice_files+=("$name")
  done < "$root/packaging/voice/files.txt"
}

# commit_date: exports SOURCE_DATE_EPOCH, the date of the commit unless it is set, so the same
# commit gives the same package.
commit_date() {
  SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-$(git -C "$root" log -1 --format=%ct 2>/dev/null || date +%s)}"
  export SOURCE_DATE_EPOCH
}
