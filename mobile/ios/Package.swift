// swift-tools-version: 5.10
import PackageDescription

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
            name: "KonnextMobileBridge",
            path: "Sources/KonnextMobileBridge",
            exclude: ["README.md"]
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
