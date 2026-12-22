import Foundation

/// 产品身份的唯一定义。版本号只在这里改，Info.plist、CLI 与报告都从这里读。
public enum SoulTraffic {
    public static let identifier = "soul-traffic"
    public static let displayName = "灵魂流量"
    public static let englishName = "Soul Traffic"
    public static let bundleIdentifier = "io.github.aeeo.SoulTraffic"
    public static let version = "0.1.0"

    /// 机器可读报告的结构版本，`version` 字段的值。字段只增不改。
    public static let reportVersion = 1

    public static let license = "AGPL-3.0-only"

    /// `CFBundleVersion` 用的纯数字构建号。
    public static var buildNumber: String { "1" }
}
