// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "KtrlrCore",
    platforms: [.iOS("26.0")],
    products: [.library(name: "KtrlrCore", targets: ["KtrlrCore"])],
    targets: [
        .binaryTarget(name: "KtrlrMobileCore", path: "KtrlrMobileCore.xcframework"),
        .target(name: "KtrlrCore", dependencies: ["KtrlrMobileCore"]),
    ]
)
