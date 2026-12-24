// swift-tools-version:5.9
import PackageDescription

// Charms for iOS. The Rust core is in Charms.xcframework (built by build-rust.sh). The Swift API is generated
// from it by UniFFI into Sources/Charms.
let package = Package(
    name: "Charms",
    platforms: [.iOS(.v17), .macOS(.v14)],
    products: [
        .library(name: "Charms", targets: ["Charms"]),
    ],
    targets: [
        .binaryTarget(name: "charms_mobileFFI", path: "Charms.xcframework"),
        .target(
            name: "Charms",
            dependencies: ["charms_mobileFFI"],
            path: "Sources/Charms"
        ),
        .testTarget(
            name: "CharmsTests",
            dependencies: ["Charms"],
            path: "Tests/CharmsTests"
        ),
    ]
)
