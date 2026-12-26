// swift-tools-version: 6.2

import PackageDescription

let package = Package(
    name: "KagiroiContainerizationController",
    platforms: [
        .macOS(.v15),
    ],
    products: [
        .executable(
            name: "kagiroi-containerization-boot-input-diagnostic",
            targets: ["KagiroiContainerizationBootInputDiagnostic"]
        ),
        .executable(
            name: "kagiroi-containerization-execution-binding-diagnostic",
            targets: ["KagiroiContainerizationExecutionBindingDiagnostic"]
        ),
    ],
    dependencies: [
        // The 0.42.0 tag is audited at this source revision.
        // c0185aea5c04fcd4d1cfe9359e0066a380835403
        .package(
            url: "https://github.com/apple/containerization.git",
            exact: "0.42.0"
        ),
        .package(url: "https://github.com/facebook/zstd.git", exact: "1.5.7"),
        .package(
            url: "https://github.com/swift-server/async-http-client.git",
            exact: "1.36.0"
        ),
        .package(url: "https://github.com/apple/swift-nio.git", exact: "2.101.3"),
    ],
    targets: [
        .target(
            name: "CKagiroiContainerizationArchiveBoundary",
            dependencies: [
                .product(name: "libzstd", package: "zstd"),
            ],
            path: "Sources/CKagiroiContainerizationArchiveBoundary",
            publicHeadersPath: "include"
        ),
        .target(
            name: "KagiroiContainerizationController",
            dependencies: [
                .product(name: "Containerization", package: "containerization"),
                .product(name: "ContainerizationOCI", package: "containerization"),
            ],
            path: "Sources/KagiroiContainerizationController"
        ),
        .executableTarget(
            name: "KagiroiContainerizationBootInputDiagnostic",
            dependencies: [
                .product(name: "AsyncHTTPClient", package: "async-http-client"),
                .product(name: "NIOCore", package: "swift-nio"),
                "CKagiroiContainerizationArchiveBoundary",
                .product(name: "Containerization", package: "containerization"),
                .product(name: "ContainerizationArchive", package: "containerization"),
                .product(name: "ContainerizationEXT4", package: "containerization"),
            ],
            path: "Sources/KagiroiContainerizationBootInputDiagnostic"
        ),
        .executableTarget(
            name: "KagiroiContainerizationExecutionBindingDiagnostic",
            dependencies: [
                "KagiroiContainerizationController",
            ],
            path: "Sources/KagiroiContainerizationExecutionBindingDiagnostic",
            linkerSettings: [
                .linkedLibrary("bsm"),
                .linkedFramework("Security"),
            ]
        ),
        .testTarget(
            name: "KagiroiContainerizationControllerTests",
            dependencies: [
                "KagiroiContainerizationController",
                "CKagiroiContainerizationArchiveBoundary",
                "KagiroiContainerizationBootInputDiagnostic",
                "KagiroiContainerizationExecutionBindingDiagnostic",
            ],
            path: "Tests/KagiroiContainerizationControllerTests"
        ),
    ]
)
