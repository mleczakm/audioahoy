#!/usr/bin/env bash
# Exercise the release path with a disposable CI identity. Never upload these builds.
set -euo pipefail
umask 077
temp="$(mktemp -d "$RUNNER_TEMP/test-android.XXXXXX")"
trap 'rm -rf "$temp"' EXIT
python3 - "$temp" <<'PY'
import sys
sys.path.insert(0, "packaging/android")
from setup import generate
from pathlib import Path
generate(Path(sys.argv[1]))
PY
export ANDROID_KEY_ALIAS=audioahoy
ANDROID_KEYSTORE_BASE64=$(base64 -w0 "$temp/release.jks")
ANDROID_KEYSTORE_PASSWORD=$(cat "$temp/store.pass")
ANDROID_KEY_PASSWORD=$(cat "$temp/key.pass")
EXPECTED_CERT=$(cat "$temp/certificate.sha256")
export ANDROID_KEYSTORE_BASE64 ANDROID_KEYSTORE_PASSWORD ANDROID_KEY_PASSWORD EXPECTED_CERT
bash packaging/android/build.sh
