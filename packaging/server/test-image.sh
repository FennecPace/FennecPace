#!/usr/bin/env bash
# Starts the server's image as compose.yaml does and tries it: it gets healthy, serves its page,
# makes a backup, and still knows its data after a restart.
#
#   packaging/server/test-image.sh IMAGE
#
# DOCKER=podman uses Podman.
set -euo pipefail

image="${1:?usage: test-image.sh IMAGE}"
docker="${DOCKER:-docker}"
name="fennecpace-test-$$"
work="$(mktemp -d)"

finish() {
  local code=$?
  if [[ $code -ne 0 ]]; then "$docker" logs "$name" || true; fi
  "$docker" rm -f -v "$name" >/dev/null 2>&1 || true
  exit "$code"
}
trap finish EXIT

echo "a passphrase for the test" > "$work/passphrase"
chmod 755 "$work"
chmod 644 "$work/passphrase"
"$docker" run -d --name "$name" --read-only --cap-drop ALL --security-opt no-new-privileges \
  --memory 256m -p 127.0.0.1::8443 -v "$work/passphrase:/passphrase:ro" \
  -e FENNECPACE_BACKUP_PASSPHRASE_FILE=/passphrase \
  -e FENNECPACE_ADDRESS=https://nas.local:8443 "$image" >/dev/null

# The server's own check, and one answer from outside; `-k`: it made its certificate itself.
try() {
  local base
  for _ in $(seq 30); do
    if "$docker" exec "$name" /fennecpace-server health >/dev/null 2>&1; then
      base="https://$("$docker" port "$name" 8443/tcp | head -n 1)"
      curl -fsSk "$base/" | grep -q "<title>FennecPace server</title>"
      curl -fsSk -H 'content-type: application/json' -d '{}' "$base/v1/web/start" | grep -q '"new":true'
      return
    fi
    sleep 1
  done
  echo "the server does not get healthy" >&2
  return 1
}
certificate() { "$docker" logs "$name" 2>&1 | grep -o -m 1 '"certificate":"[^"]*"'; }

try
before="$(certificate)"
"$docker" exec "$name" /fennecpace-server backup
"$docker" stop "$name" >/dev/null
sleep 1 # Podman may still hold the port
"$docker" start "$name" >/dev/null
try
[[ -n "$before" && "$("$docker" logs "$name" 2>&1 | grep -o '"certificate":"[^"]*"' | sort -u | wc -l)" == 1 ]] || {
  echo "another certificate after a restart: /data was not kept" >&2
  exit 1
}
echo "$image: ok"
