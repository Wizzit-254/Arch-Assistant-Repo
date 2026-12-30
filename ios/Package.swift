// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "ArchNueCore",
    platforms: [
        .iOS(.v17)
    ],
    products: [
        .library(
            name: "ArchNueCore",
            targets: ["ArchNueCore"]
        )
    ],
    targets: [
        .target(
            name: "ArchNueCore",
            path: "ArchNueCompanion/Sources/Core"
        )
    ]
)
