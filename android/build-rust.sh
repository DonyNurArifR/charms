#!/usr/bin/env bash
# Builds the Rust core for Android and generates the Kotlin bindings.
#
#   android/build-rust.sh
#
# Output:
#   android/charms/src/main/jniLibs/<abi>/libcharms_mobile.so   for arm64-v8a and x86_64
#   android/charms/src/main/kotlin/uniffi/charms_mobile/        the generated Kotlin bindings
#
# Needs: the Rust Android targets (rustup target add aarch64-linux-android x86_64-linux-android) and the Android NDK.
# NDK_HOME defaults to the NDK under the Android SDK. MIN_API is the minimum Android API level (33 = Android 13).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SDK="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
NDK_HOME="${NDK_HOME:-$(ls -d "$SDK"/ndk/* | sort -V | tail -1)}"
MIN_API="${MIN_API:-33}"
HOST_TAG="$(ls "$NDK_HOME/toolchains/llvm/prebuilt" | head -1)"
BIN="$NDK_HOME/toolchains/llvm/prebuilt/$HOST_TAG/bin"
JNI="$ROOT/android/charms/src/main/jniLibs"
KOTLIN="$ROOT/android/charms/src/main/kotlin"

build_target() {
  local triple="$1" abi="$2" env_triple="$3"
  local clang="$BIN/${triple}${MIN_API}-clang"
  echo "== $triple ($abi), API $MIN_API"
  env \
    "CARGO_TARGET_${env_triple}_LINKER=$clang" \
    "CC_${triple//-/_}=$clang" \
    "AR_${triple//-/_}=$BIN/llvm-ar" \
    cargo build --locked -p charms-mobile --release --target "$triple"
  mkdir -p "$JNI/$abi"
  cp "$ROOT/target/$triple/release/libcharms_mobile.so" "$JNI/$abi/"
  # Drop the symbol table. The exported UniFFI symbols stay, so the JNI bridge still links.
  "$BIN/llvm-strip" --strip-unneeded "$JNI/$abi/libcharms_mobile.so"
}

cd "$ROOT"
build_target aarch64-linux-android arm64-v8a AARCH64_LINUX_ANDROID
build_target x86_64-linux-android x86_64 X86_64_LINUX_ANDROID

echo "== Kotlin bindings"
rm -rf "$KOTLIN/uniffi"
cargo run -q --locked -p charms-mobile --bin uniffi-bindgen -- generate \
  --library "$ROOT/target/x86_64-linux-android/release/libcharms_mobile.so" \
  --language kotlin --out-dir "$KOTLIN" --no-format
echo "done"
