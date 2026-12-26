// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "Freeside",
    platforms: [.macOS(.v14)],
    products: [
        .library(name: "FreesideCore", targets: ["FreesideCore"]),
        .executable(name: "Freeside", targets: ["Freeside"]),
    ],
    targets: [
        .target(name: "FreesideCore"),
        .executableTarget(name: "Freeside", dependencies: ["FreesideCore"]),
        .testTarget(name: "FreesideCoreTests", dependencies: ["FreesideCore"]),
    ]
)
