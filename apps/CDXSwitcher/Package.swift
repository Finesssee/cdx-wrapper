// swift-tools-version: 6.0

import PackageDescription

let package = Package(
    name: "CDXSwitcher",
    platforms: [
        .macOS(.v14)
    ],
    products: [
        .executable(name: "CDXSwitcher", targets: ["CDXSwitcher"])
    ],
    targets: [
        .executableTarget(
            name: "CDXSwitcher",
            path: "Sources/CDXSwitcher"
        ),
        .testTarget(
            name: "CDXSwitcherTests",
            dependencies: ["CDXSwitcher"],
            path: "Tests/CDXSwitcherTests"
        )
    ]
)
