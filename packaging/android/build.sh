#!/usr/bin/env bash
# Build in the source checkout. Never use Gradle's debug signing fallback for a release.
set -euo pipefail
umask 077
: "${ANDROID_KEYSTORE_BASE64:?Missing Android keystore}"
: "${ANDROID_KEYSTORE_PASSWORD:?Missing keystore password}"
: "${ANDROID_KEY_ALIAS:?Missing key alias}"
: "${ANDROID_KEY_PASSWORD:?Missing key password}"
temp="$(mktemp -d "$RUNNER_TEMP/android-sign.XXXXXX")"
trap 'rm -rf "$temp"' EXIT
export ANDROID_KEYSTORE="$temp/release.jks"
printf '%s' "$ANDROID_KEYSTORE_BASE64" | base64 --decode > "$ANDROID_KEYSTORE"
unset ANDROID_KEYSTORE_BASE64
certificate=$(keytool -exportcert -alias "$ANDROID_KEY_ALIAS" -keystore "$ANDROID_KEYSTORE" \
    -storepass:env ANDROID_KEYSTORE_PASSWORD | sha256sum | cut -d' ' -f1)
if [[ -n "${EXPECTED_CERT:-}" && "$certificate" != "$EXPECTED_CERT" ]]; then
    echo "::error::Stored certificate differs from the local signing key"
    exit 1
fi
(cd android && ./gradlew --no-daemon assembleRelease)
unset ANDROID_KEYSTORE_PASSWORD ANDROID_KEY_PASSWORD
signer="$ANDROID_HOME/build-tools/34.0.0/apksigner"
mkdir -p dist
for brand in audioahoy grajtam; do
    display=$(sed -n 's/^name=//p' "brands/$brand/brand.properties")
    apk="android/app/build/outputs/apk/$brand/release/app-$brand-release.apk"
    actual=$("$signer" verify --print-certs "$apk" | sed -n 's/^Signer #1 certificate SHA-256 digest: //p')
    [[ "$actual" == "$certificate" ]] || { echo "::error::Unexpected signer for $brand"; exit 1; }
    for abi in arm64-v8a armeabi-v7a x86_64; do
        unzip -tq "$apk" "lib/$abi/libsoundferry.so"
    done
    echo "Verified $display signing certificate SHA-256 $certificate"
    cp "$apk" "dist/$display-android.apk"
done
