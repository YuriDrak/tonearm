#!/usr/bin/env bash
# Builds the Android app: Rust core for each ABI, Kotlin bindings, then the APK.
#   scripts/build-android.sh [debug|release]
# Needs: Android SDK (ANDROID_HOME or ~/Android/Sdk) with NDK r30, cargo-ndk,
# the aarch64-linux-android and x86_64-linux-android Rust targets, JDK 17+.
set -euo pipefail
cd "$(dirname "$0")/.."
VARIANT="${1:-debug}"
SDK="${ANDROID_HOME:-$HOME/Android/Sdk}"
export ANDROID_NDK_HOME="${ANDROID_NDK_HOME:-$SDK/ndk/30.0.16248370}"

echo "==> Rust core for arm64-v8a and x86_64"
cargo ndk -t arm64-v8a -t x86_64 --platform 26 -o android/app/src/main/jniLibs build --release -p tonearm-ffi

echo "==> Kotlin bindings"
cargo build -q -p tonearm-ffi --lib
cargo run -q -p tonearm-ffi --features bindgen --bin uniffi-bindgen -- \
  generate --library target/debug/libtonearm_ffi.so --language kotlin \
  --out-dir android/app/src/main/java --no-format

echo "==> APK ($VARIANT)"
[ -f android/local.properties ] || echo "sdk.dir=$SDK" > android/local.properties
TASK="assemble${VARIANT^}"
(cd android && ./gradlew "$TASK" --console=plain)
find android/app/build/outputs/apk -name '*.apk' -newer android/app/build.gradle.kts -print
