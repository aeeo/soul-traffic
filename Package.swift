// swift-tools-version: 6.0
import PackageDescription

// 灵魂流量 / soul-traffic
//
// - soul-traffic：只读 CLI（status / live / today / hours / selftest），给脚本与验收用
// - SoulTraffic：菜单栏 App（AppKit 状态栏 + SwiftUI 弹窗）
// - SoulTrafficCore：采集、归并、落库、格式化，可单测
//
// 可执行文件名 SoulTraffic 与 soul-traffic 差一个连字符：APFS 大小写不敏感，
// 只靠大小写区分的产物会落到同一条路径（soul-notch 踩过这个坑）。
let package = Package(
    name: "SoulTraffic",
    platforms: [.macOS(.v14)],
    products: [
        .executable(name: "soul-traffic", targets: ["SoulTrafficCLI"]),
        .executable(name: "SoulTraffic", targets: ["SoulTrafficApp"]),
        .library(name: "SoulTrafficCore", targets: ["SoulTrafficCore"]),
    ],
    targets: [
        .target(
            name: "SoulTrafficCore",
            swiftSettings: [.swiftLanguageMode(.v5)],
            linkerSettings: [.linkedLibrary("sqlite3")]
        ),
        .executableTarget(
            name: "SoulTrafficCLI",
            dependencies: ["SoulTrafficCore"],
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
        .executableTarget(
            name: "SoulTrafficApp",
            dependencies: ["SoulTrafficCore"],
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
        .testTarget(
            name: "SoulTrafficCoreTests",
            dependencies: ["SoulTrafficCore"],
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
    ]
)
