# Charms on iOS

Charms runs on an iPhone or iPad. The Rust core is compiled into a static library, packaged as
`Charms.xcframework`, and a Swift API is generated on top of it. Everything runs on the device: no server, and no
network access is needed.

## Supported versions

| | iOS | Notes |
|---|---|---|
| Minimum | 17.0 | `platforms: [.iOS(.v17)]` |
| Tested | 18.5 and 26.3 | iOS 26 is the most used version on iPhones. Tests run on simulators. |

Devices run arm64 (all current iPhones and iPads). The simulator slice runs on Apple Silicon and Intel Macs.

## Install

Add the package to your app. The release ships `Charms-ios-<version>.xcframework.zip` with its checksum. Use it as a
binary target:

```swift
// Package.swift
.binaryTarget(
    name: "charms_mobileFFI",
    url: "https://github.com/DonyNurArifR/charms/releases/download/v<version>/Charms-ios-<version>.xcframework.zip",
    checksum: "<SHA-256 from the release>"
),
```

Or add the local `ios/` package from the repository.

## Use

```swift
import Charms

let db = try openDatabase(path: documentsURL.appendingPathComponent("charms").path, durable: true)
let notes = try db.createCollection(name: "notes", dimension: 384, bitWidth: 4)

try notes.add(id: 1, vector: embedding, text: "Buy oat milk",
              metadata: [MetaEntry(key: "list", value: .text(value: "groceries"))])

let hits = try notes.search(vector: queryEmbedding, topK: 5,
                            filter: .eq(field: "list", value: .text(value: "groceries")))

try db.closeDatabase()
```

Calls are synchronous. Call them off the main thread.

### What is exposed

The same API as Android (see `docs/ANDROID.md`): `openDatabase`, `repairCollection`, `readQuarantine`, and the
`Database` and `Collection` methods. Errors are `CharmsError`. A call on a closed database throws
`CharmsError.DatabaseClosed`. Integer ids and counts are `UInt64`.

## Build from source

Needs Xcode and the Rust iOS targets.

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios
bash ios/build-rust.sh     # builds the libraries, generates the Swift bindings, writes ios/Charms.xcframework
cd ios
xcodebuild -scheme Charms -destination 'platform=iOS Simulator,name=iPhone 17' test
```

`build-rust.sh` builds for `MIN_IOS` (default 17.0).
