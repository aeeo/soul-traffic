import Foundation

/// 一个「应用」的身份：优先是最外层 .app，其次是可执行文件名。
public struct AppIdentity: Hashable, Sendable {
    public let id: String
    public let name: String
    public let bundlePath: String?

    public init(id: String, name: String, bundlePath: String?) {
        self.id = id
        self.name = name
        self.bundlePath = bundlePath
    }
}

/// 某个应用在一段时间内的平均速度，单位字节每秒。
public struct AppRate: Hashable, Sendable, Identifiable {
    public let id: String
    public let name: String
    public let bundlePath: String?
    public var down: Double
    public var up: Double

    public init(id: String, name: String, bundlePath: String?, down: Double, up: Double) {
        self.id = id
        self.name = name
        self.bundlePath = bundlePath
        self.down = down
        self.up = up
    }
}

/// 整机速度，单位字节每秒。
public struct SpeedSample: Equatable, Sendable {
    public var down: Double
    public var up: Double
    public var at: Date

    public init(down: Double, up: Double, at: Date) {
        self.down = down
        self.up = up
        self.at = at
    }
}

public struct LiveSnapshot: Sendable {
    public var total: SpeedSample
    /// 已按下载加上传降序；应用级采样尚未建好基线时为空。
    public var apps: [AppRate]
    public var appsAt: Date?
    /// 最近几次应用级采样是否成功；连续失败（例如 nettop 在沙箱里不可用）时为 false。
    public var appSamplingOK: Bool
    public var storeError: String?

    public init(total: SpeedSample, apps: [AppRate], appsAt: Date?, appSamplingOK: Bool, storeError: String?) {
        self.total = total
        self.apps = apps
        self.appsAt = appsAt
        self.appSamplingOK = appSamplingOK
        self.storeError = storeError
    }
}
