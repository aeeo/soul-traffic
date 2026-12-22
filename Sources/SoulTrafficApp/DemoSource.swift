import Foundation
import SoulTrafficCore

/// `--demo` 的假数据：不读系统，不写数据库。形状与真实采集一致，界面和截图自检用。
final class DemoSource {
    struct Profile {
        let name: String
        let path: String?
        let down: Double
        let up: Double
    }

    static let profiles: [Profile] = [
        Profile(name: "Safari", path: "/System/Volumes/Preboot/Cryptexes/App/System/Applications/Safari.app", down: 290_000, up: 20_000),
        Profile(name: "Docker", path: "/Applications/Docker.app", down: 1_200_000, up: 27_000),
        Profile(name: "Spotify", path: "/Applications/Spotify.app", down: 340_000, up: 4_000),
        Profile(name: "Zoom", path: "/Applications/zoom.us.app", down: 150_000, up: 100_000),
        Profile(name: "微信", path: "/Applications/WeChat.app", down: 43_000, up: 16_000),
        Profile(name: "Dropbox", path: "/Applications/Dropbox.app", down: 33_000, up: 950_000),
        Profile(name: "Steam", path: "/Applications/Steam.app", down: 40_000, up: 300),
        Profile(name: "Slack", path: "/Applications/Slack.app", down: 13_000, up: 4_000),
        Profile(name: "Google Chrome", path: "/Applications/Google Chrome.app", down: 90_000, up: 12_000),
        Profile(name: "VS Code", path: "/Applications/Visual Studio Code.app", down: 22_000, up: 6_000),
        Profile(name: "软件更新", path: nil, down: 1_100_000, up: 4_000),
        Profile(name: "mDNSResponder", path: nil, down: 2_000, up: 1_500),
    ]

    private var current: [Double]
    private var mood: [Double]
    private var left: [Int]
    private var rng = SystemRandomNumberGenerator()

    init() {
        current = Self.profiles.map { $0.down * 0.4 }
        mood = Array(repeating: 1, count: Self.profiles.count)
        left = Array(repeating: 1, count: Self.profiles.count)
    }

    func next() -> LiveSnapshot {
        var apps: [AppRate] = []
        for (i, p) in Self.profiles.enumerated() {
            left[i] -= 1
            if left[i] <= 0 {
                let r = Double.random(in: 0...1, using: &rng)
                mood[i] = r < 0.3 ? 0.03 : (r < 0.8 ? 1 : 2.4)
                left[i] = Int.random(in: 3...9, using: &rng)
            }
            let jitter = Double.random(in: 0.7...1.3, using: &rng)
            current[i] = current[i] * 0.55 + p.down * mood[i] * jitter * 0.45
            let up = p.up * mood[i] * Double.random(in: 0.7...1.3, using: &rng)
            apps.append(AppRate(id: p.path ?? "proc:" + p.name, name: p.name, bundlePath: p.path, down: current[i], up: up))
        }
        let total = SpeedSample(down: apps.reduce(0) { $0 + $1.down }, up: apps.reduce(0) { $0 + $1.up }, at: Date())
        return LiveSnapshot(
            total: total,
            apps: apps.sorted { ($0.down + $0.up) > ($1.down + $1.up) },
            appsAt: Date(),
            appSamplingOK: true,
            storeError: nil
        )
    }

    /// 今日各小时的演示字节数：到当前小时为止，之后为 0。
    static func todayHours() -> [Double] {
        let shape: [Double] = [0.2, 0.1, 0.05, 0.04, 0.04, 0.06, 0.12, 0.3, 0.7, 0.95, 1, 0.9, 0.7, 0.95, 1, 1, 0.95, 0.8, 0.6, 0.7, 0.8, 0.75, 0.5, 0.3]
        let now = Calendar.current.component(.hour, from: Date())
        return shape.enumerated().map { $0.offset <= now ? $0.element * 1.2e9 : 0 }
    }

    static let today: [UsageRow] = [
        UsageRow(id: "/Applications/Google Chrome.app", name: "Google Chrome", down: 2_610_000_000, up: 210_000_000),
        UsageRow(id: "/Applications/Steam.app", name: "Steam", down: 2_550_000_000, up: 52_000_000),
        UsageRow(id: "/Applications/Docker.app", name: "Docker", down: 2_040_000_000, up: 85_000_000),
        UsageRow(id: "/Applications/Dropbox.app", name: "Dropbox", down: 274_000_000, up: 1_960_000_000),
        UsageRow(id: "/Applications/Spotify.app", name: "Spotify", down: 780_000_000, up: 8_100_000),
        UsageRow(id: "/Applications/zoom.us.app", name: "Zoom", down: 414_000_000, up: 339_000_000),
        UsageRow(id: "/Applications/Slack.app", name: "Slack", down: 494_000_000, up: 123_000_000),
        UsageRow(id: "/Applications/WeChat.app", name: "微信", down: 608_000_000, up: 261_000_000),
    ]
}
