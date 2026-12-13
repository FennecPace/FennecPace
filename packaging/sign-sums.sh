#!/usr/bin/env bash
# Signs SHA256SUMS of a release: writes SHA256SUMS.asc (detached, armoured) beside it and checks
# the result against the project's public key, so a wrong or expired signing key fails the
# release instead of publishing a signature nobody can verify.
#
#   GPG_SIGNING_SUBKEY=<armoured secret subkey> GPG_PASSPHRASE=<passphrase> \
#     packaging/sign-sums.sh DIST_DIR [PUBLIC_KEY]
#
# The primary key is never here: CI holds only the signing subkey (packaging/README.md).
set -euo pipefail

dist=${1:?usage: sign-sums.sh DIST_DIR [PUBLIC_KEY]}
public=${2:-"$(dirname "$0")/keys/fennecpace-release-key.asc"}
: "${GPG_SIGNING_SUBKEY:?no signing key: set GPG_SIGNING_SUBKEY}"
: "${GPG_PASSPHRASE?set GPG_PASSPHRASE (may be empty)}"
[[ -f "$dist/SHA256SUMS" ]] || { echo "no $dist/SHA256SUMS" >&2; exit 1; }

# A keyring of its own, gone afterwards: nothing of the key stays on the machine.
home=$(mktemp -d)
trap 'gpgconf --homedir "$home" --kill gpg-agent 2>/dev/null || true; rm -rf "$home"' EXIT
chmod 700 "$home"

gpg --homedir "$home" --batch --quiet --import <<< "$GPG_SIGNING_SUBKEY"
gpg --homedir "$home" --batch --yes --pinentry-mode loopback --passphrase-fd 3 \
  --digest-algo SHA512 --armor --detach-sign --output "$dist/SHA256SUMS.asc" \
  "$dist/SHA256SUMS" 3<<< "$GPG_PASSPHRASE"

# Verify with the committed public key only, not with what was just imported.
gpg --homedir "$home" --batch --yes --dearmor --output "$home/public.gpg" "$public"
gpgv --homedir "$home" --keyring "$home/public.gpg" "$dist/SHA256SUMS.asc" "$dist/SHA256SUMS"
