#!/usr/bin/env bash
# Puts the built-in voice of the voice cues into BINDIR/voice, for the packages to take.
#
#   packaging/voice/fetch.sh linux|windows [BINDIR]
#
# BINDIR defaults to target/release (a release build then finds the voice beside the program,
# as an unpacked .tar.gz or .zip does). The files are downloaded from pinned URLs and checked
# against pinned SHA-256 sums; VOICE_CACHE (default ~/.cache/fennecpace-voice) keeps the
# downloads, so a second run needs no network. Needs bash, curl, sha256sum, tar (Linux) or
# unzip, 7z or python3 (Windows).
#
# The folder holds exactly the files the app looks for and the in-app updater takes
# (crates/app/src/speech/files.rs, crates/app/src/update/files.rs), listed for the packages in
# files.txt:
#   voice.onnx, voice.onnx.json       the voice (Piper, en_US-kathleen-medium)
#   libonnxruntime.so | onnxruntime.dll  the inference runtime (ONNX Runtime, CPU build)
#   NOTICE.txt                        licences of the voice and the runtime
#   onnxruntime-ThirdPartyNotices.txt the runtime's third-party notices
set -euo pipefail

# --- pins -----------------------------------------------------------------------------------
# The voice: rhasspy/piper-voices on Hugging Face at a fixed revision.
voice_rev="5e5cbfd83ff2692b1220d72e3effc4a4a62c6dd7"
voice_base="https://huggingface.co/rhasspy/piper-voices/resolve/$voice_rev/en/en_US/kathleen/medium"
voice_model_sha256="173115e17ff8efb7aa895a4957fb0bccf7c6d9048d82f8c5821902a68f959cc3"
voice_config_sha256="9cb87b28715abfe6d73a70df52283fe29849950ecce74d2c36556db91d93c124"
# ONNX Runtime 1.32.0, Microsoft's CPU builds (MIT).
ort_version="1.32.0"
ort_base="https://github.com/microsoft/onnxruntime/releases/download/v$ort_version"
ort_linux_sha256="bb169b7e374731730d2ae406fb39de7be4b315f413a9132efe896261c31bb503"
ort_windows_sha256="aaa1d04fcf86bd31e84b90bc0cbde80e632bd0720dcc5d8ba05c4fe45c09d127"
# ---------------------------------------------------------------------------------------------

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
platform="${1:?usage: fetch.sh linux|windows [BINDIR]}"
bindir="${2:-$root/target/release}"
cache="${VOICE_CACHE:-$HOME/.cache/fennecpace-voice}"
mkdir -p "$cache" "$bindir/voice"
out="$(cd "$bindir/voice" && pwd)"

# fetch URL SHA256 NAME: the checked file in the cache, downloaded only when missing or wrong.
fetch() {
  local url="$1" sum="$2" file="$cache/$3"
  if ! echo "$sum  $file" | sha256sum --check --quiet --status 2>/dev/null; then
    curl -fsSL --retry 3 -o "$file.part" "$url"
    echo "$sum  $file.part" | sha256sum --check --quiet
    mv -f "$file.part" "$file"
  fi
  echo "$file"
}

model="$(fetch "$voice_base/en_US-kathleen-medium.onnx" "$voice_model_sha256" \
  "en_US-kathleen-medium-$voice_rev.onnx")"
config="$(fetch "$voice_base/en_US-kathleen-medium.onnx.json" "$voice_config_sha256" \
  "en_US-kathleen-medium-$voice_rev.onnx.json")"
cp -f "$model" "$out/voice.onnx"
cp -f "$config" "$out/voice.onnx.json"

work="$cache/unpack-$platform"
mkdir -p "$work"
case "$platform" in
  linux)
    name="onnxruntime-linux-x64-$ort_version"
    archive="$(fetch "$ort_base/$name.tgz" "$ort_linux_sha256" "$name.tgz")"
    tar -xzf "$archive" -C "$work" "$name/lib/libonnxruntime.so.$ort_version" \
      "$name/LICENSE" "$name/ThirdPartyNotices.txt"
    cp -f "$work/$name/lib/libonnxruntime.so.$ort_version" "$out/libonnxruntime.so"
    chmod 0644 "$out/libonnxruntime.so"
    ;;
  windows)
    name="onnxruntime-win-x64-$ort_version"
    archive="$(fetch "$ort_base/$name.zip" "$ort_windows_sha256" "$name.zip")"
    wanted=("$name/lib/onnxruntime.dll" "$name/LICENSE" "$name/ThirdPartyNotices.txt")
    if command -v unzip >/dev/null; then
      unzip -o -q "$archive" "${wanted[@]}" -d "$work"
    elif command -v 7z >/dev/null; then
      7z x -y -bso0 -bsp0 "-o$work" "$archive" "${wanted[@]}"
    else
      python3 -I -c 'import sys, zipfile
z = zipfile.ZipFile(sys.argv[1])
for member in sys.argv[3:]:
    z.extract(member, sys.argv[2])' "$archive" "$work" "${wanted[@]}"
    fi
    cp -f "$work/$name/lib/onnxruntime.dll" "$out/onnxruntime.dll"
    ;;
  *)
    echo "unknown platform $platform (linux or windows)" >&2
    exit 2
    ;;
esac
cp -f "$work/$name/ThirdPartyNotices.txt" "$out/onnxruntime-ThirdPartyNotices.txt"
{
  cat "$here/NOTICE.txt"
  echo
  echo "------------------------------------------------------------------------------"
  echo "ONNX Runtime $ort_version: LICENSE"
  echo "------------------------------------------------------------------------------"
  cat "$work/$name/LICENSE"
} > "$out/NOTICE.txt"
echo "$out"
