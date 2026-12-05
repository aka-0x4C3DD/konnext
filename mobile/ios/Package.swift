// swift-tools-version: 5.10
import Foundation
import PackageDescription

let packageDir = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
let rustTargetDir = ProcessInfo.processInfo.environment["KONNEXT_RUST_LIB_DIR"]
    ?? packageDir.appendingPathComponent("../../target/debug").standardized.path

let package = Package(
    name: "KonnextIos",
    platforms: [
        .iOS(.v16),
        .macOS(.v13),
    ],
    products: [
        .library(
            name: "KonnextMobileBridge",
            targets: ["KonnextMobileBridge"]
        ),
        .library(
            name: "KonnextIos",
            targets: ["KonnextIos"]
        ),
    ],
    targets: [
        .target(
            name: "KonnextMobileBridgeFFI",
            path: "Sources/KonnextMobileBridgeFFI",
            publicHeadersPath: "include"
        ),
        .target(
            name: "KonnextMobileBridge",
            dependencies: ["KonnextMobileBridgeFFI"],
            path: "Sources/KonnextMobileBridge",
            exclude: ["README.md"],
            linkerSettings: [
                .unsafeFlags([
                    "-L\(rustTargetDir)",
                    "-lkonnext_mobile_bridge",
                    "-Xlinker", "-rpath",
                    "-Xlinker", rustTargetDir,
                ])
            ]
        ),
        .target(
            name: "KonnextIos",
            dependencies: ["KonnextMobileBridge"],
            path: "Sources/KonnextIos"
        ),
        .testTarget(
            name: "KonnextIosTests",
            dependencies: ["KonnextIos", "KonnextMobileBridge"],
            path: "Tests/KonnextIosTests"
        ),
    ]
)
