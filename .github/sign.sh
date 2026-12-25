#!/usr/bin/env bash
set -euo pipefail
: "${ANDROID_KEYSTORE_BASE64:?}" "${ANDROID_KEYSTORE_PASSWORD:?}" "${ANDROID_KEY_ALIAS:?}" "${ANDROID_KEY_PASSWORD:?}"
: "${ANDROID_SIGNING_CERT_SHA256:?}" "${ANDROID_HOME:?}" "${GITHUB_RUN_NUMBER:?}" "${CHARON_VERSION:?}"
tools="$ANDROID_HOME/build-tools/36.0.0"
export PATH="$tools:$PATH"
apksigner() { java -jar "$tools/lib/apksigner.jar" "$@"; }
expected=${ANDROID_SIGNING_CERT_SHA256//:/}
[[ $expected =~ ^[[:xdigit:]]{64}$ ]]
umask 077
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
printf '%s' "$ANDROID_KEYSTORE_BASE64" | base64 -d > "$tmp/release.keystore"
input=unsigned/app-universal-release-unsigned.apk
output=signed/charon-android.apk
info=$(aapt dump badging "$input")
[[ $info == "package: name='dev.opliko.charon' versionCode='$GITHUB_RUN_NUMBER' versionName='$CHARON_VERSION'"* ]] || { echo 'Unexpected package or version' >&2; exit 1; }
[[ $info != *application-debuggable* ]] || { echo 'Refusing to sign a debuggable APK' >&2; exit 1; }
zipalign -P 16 -f 4 "$input" "$tmp/aligned.apk"
apksigner sign --ks "$tmp/release.keystore" --ks-key-alias "$ANDROID_KEY_ALIAS" \
  --ks-pass env:ANDROID_KEYSTORE_PASSWORD --key-pass env:ANDROID_KEY_PASSWORD \
  --v4-signing-enabled false --out "$output" "$tmp/aligned.apk"
cert=$(apksigner verify --print-certs "$output" | sed -n 's/^.* certificate SHA-256 digest: //p' | sort -u)
[[ $cert == "${expected,,}" ]] || { echo 'Unexpected signing identity' >&2; exit 1; }
zipalign -c -P 16 4 "$output"
cd signed
chmod 644 charon-android.apk
sha256sum charon-android.apk charon-firmware.bin > SHA256SUMS
