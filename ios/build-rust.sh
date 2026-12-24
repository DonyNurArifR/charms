#!/usr/bin/env bash
# Builds the Rust core for iOS, generates the Swift bindings, and packages Charms.xcframework.
#
#   ios/build-rust.sh
#
# Output:
#   ios/Charms.xcframework                       iOS device (arm64), iOS simulator (arm64 + x86_64), and macOS (arm64 + x86_64) libraries
#   ios/Sources/Charms/charms_mobile.swift       the generated Swift bindings (not committed)
#
# Needs Xcode (xcodebuild, lipo) and the Rust targets: aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios.
# MIN_IOS is the minimum iOS version (17.0). The tests run on iOS 26, the most used version.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
IOS="$ROOT/ios"
MIN_IOS="${MIN_IOS:-17.0}"
MIN_MACOS="${MIN_MACOS:-14.0}"
export IPHONEOS_DEPLOYMENT_TARGET="$MIN_IOS"
export MACOSX_DEPLOYMENT_TARGET="$MIN_MACOS"
OUT="$ROOT/target/ios-xcframework"

cd "$ROOT"
for t in aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios aarch64-apple-darwin x86_64-apple-darwin; do
  echo "== $t"
  cargo build --locked -p charms-mobile --release --target "$t"
done

echo "== simulator library (arm64 + x86_64)"
mkdir -p "$OUT/sim"
lipo -create \
  "$ROOT/target/aarch64-apple-ios-sim/release/libcharms_mobile.a" \
  "$ROOT/target/x86_64-apple-ios/release/libcharms_mobile.a" \
  -output "$OUT/sim/libcharms_mobile.a"

echo "== macOS library (arm64 + x86_64)"
mkdir -p "$OUT/macos"
lipo -create \
  "$ROOT/target/aarch64-apple-darwin/release/libcharms_mobile.a" \
  "$ROOT/target/x86_64-apple-darwin/release/libcharms_mobile.a" \
  -output "$OUT/macos/libcharms_mobile.a"

echo "== strip debug information"
# -S removes debug symbols only. The exported UniFFI symbols stay, so the library still links.
mkdir -p "$OUT/device"
cp "$ROOT/target/aarch64-apple-ios/release/libcharms_mobile.a" "$OUT/device/libcharms_mobile.a"
xcrun strip -S "$OUT/device/libcharms_mobile.a"
xcrun strip -S "$OUT/sim/libcharms_mobile.a"
xcrun strip -S "$OUT/macos/libcharms_mobile.a"

echo "== Swift bindings"
rm -rf "$OUT/bindgen" "$IOS/Sources/Charms/charms_mobile.swift"
mkdir -p "$OUT/bindgen" "$IOS/Sources/Charms"
# Bindings come from the host build. The interface is the same on every target.
cargo build -q --locked -p charms-mobile
cargo run -q --locked -p charms-mobile --bin uniffi-bindgen -- generate \
  --library "$ROOT/target/debug/libcharms_mobile.dylib" \
  --language swift --out-dir "$OUT/bindgen" --no-format
cp "$OUT/bindgen/charms_mobile.swift" "$IOS/Sources/Charms/charms_mobile.swift"

echo "== headers"
# The XCFramework needs the C header and a module.modulemap that names the module charms_mobileFFI.
mkdir -p "$OUT/headers"
cp "$OUT/bindgen/charms_mobileFFI.h" "$OUT/headers/"
cp "$OUT/bindgen/charms_mobileFFI.modulemap" "$OUT/headers/module.modulemap"

echo "== Charms.xcframework"
rm -rf "$IOS/Charms.xcframework"
xcodebuild -create-xcframework \
  -library "$OUT/device/libcharms_mobile.a" -headers "$OUT/headers" \
  -library "$OUT/sim/libcharms_mobile.a" -headers "$OUT/headers" \
  -library "$OUT/macos/libcharms_mobile.a" -headers "$OUT/headers" \
  -output "$IOS/Charms.xcframework"
echo "done"
