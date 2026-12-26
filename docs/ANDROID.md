# Charms on Android

Charms runs on an Android device. The Rust core is compiled into a native library, and a Kotlin
API sits on top of it. Everything runs locally: no server, and no network permission is needed.

## Supported versions

| | Android | API level | Notes |
|---|---|---|---|
| Minimum | 13 | 33 | `minSdk = 33` |
| Tested | 16 | 36 | The most used version on Google Play data (October 2026). Device tests run here. |

Devices run arm64-v8a (all current phones). The x86_64 build is for the emulator.

## Install

Download `charms-android-<version>.aar` from the GitHub release. Put it in your app's `libs/` folder,
then add it and its one dependency to `app/build.gradle.kts`:

```kotlin
dependencies {
    implementation(files("libs/charms-android-1.7.1.aar"))
    // Charms calls its native library through JNA. A .aar does not bring its dependencies,
    // so add JNA yourself, as an .aar:
    implementation("net.java.dev.jna:jna:5.16.0@aar")
}
```

Check the download against `SHA256SUMS.txt` from the same release.

## Use

```kotlin
import uniffi.charms_mobile.Filter
import uniffi.charms_mobile.MetaEntry
import uniffi.charms_mobile.MetaValue
import uniffi.charms_mobile.openDatabase

val db = openDatabase(context.filesDir.resolve("charms").absolutePath, durable = true)
val notes = db.createCollection("notes", dimension = 384uL, bitWidth = 4uL)

notes.add(
    id = 1uL,
    vector = embedding,                       // List<Float> of length 384
    text = "Buy oat milk",
    metadata = listOf(MetaEntry("list", MetaValue.Text("groceries"))),
)

val hits = notes.search(
    vector = queryEmbedding,
    topK = 5uL,
    filter = Filter.Eq("list", MetaValue.Text("groceries")),
)

db.closeDatabase()
```

Calls are synchronous. Call them off the main thread (for example in a coroutine on `Dispatchers.IO`).

### What is exposed

- `openDatabase(path, durable)`, `repairCollection(path, name)`, `readQuarantine(dir)`
- `Database`: `createCollection`, `createCollectionKeepingVectors` (exact reranking, see API.md), `getCollection`, `listCollections`, `dropCollection`, `rebuild`,
  `recoveryReport`, `flush`, `closeDatabase`, `path`
- `Collection`: `add`, `addMany`, `get`, `getMany`, `delete`, `deleteMany`, `count`, `stats`,
  `calibrate`, `search`, and the agent tools `describe`, `findValues`, `retrieve`, `toolSpec`,
  `fieldsPrompt` (these take and return JSON text)
- Typed metadata (`MetaValue`: Text, Integer, Float, Boolean, Timestamp in epoch microseconds) and a
  typed `Filter` tree (Eq, Ne, Gt, Gte, Lt, Lte, In, Nin, And, Or, Not)

Errors are `CharmsException`, a sealed class with one subclass per core error kind. A call on a closed database
throws `CharmsException.DatabaseClosed`. Integer ids and counts are `ULong` in Kotlin.

## Storage

The database is a folder under the path you pass in, using the same on-disk format as the Python
and Rust builds (see `docs/STORAGE.md`). `durable = true` syncs each write before it returns.

## Build from source

Needs JDK 17, the Android SDK and NDK, and the Rust Android targets.

```sh
rustup target add aarch64-linux-android x86_64-linux-android
bash android/build-rust.sh          # builds the .so files and generates the Kotlin bindings
cd android
./gradlew :charms:assembleRelease  # charms/build/outputs/aar/charms-release.aar
```

`build-rust.sh` uses the newest NDK under `$ANDROID_HOME/ndk` and builds for API 33 (`MIN_API`).

### Run the device tests

With an emulator or device running (API 33 or newer):

```sh
cd android
./gradlew :charms:connectedDebugAndroidTest
```
