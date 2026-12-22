import Foundation

public struct AppGroup: Equatable, Sendable {
    public let identity: AppIdentity
    public var down: UInt64
    public var up: UInt64

    public init(identity: AppIdentity, down: UInt64, up: UInt64) {
        self.identity = identity
        self.down = down
        self.up = up
    }
}

public enum AppAggregator {
    /// 进程增量 → 应用增量。
    public static func group(_ deltas: [ProcessDelta], resolver: AppResolver) -> [AppGroup] {
        var map: [String: AppGroup] = [:]
        for d in deltas {
            let id = resolver.resolve(pid: d.pid, fallbackName: d.name)
            var g = map[id.id] ?? AppGroup(identity: id, down: 0, up: 0)
            g.down += d.down
            g.up += d.up
            map[id.id] = g
        }
        return Array(map.values)
    }

    /// 应用增量 → 平均速度，按下载加上传降序。
    public static func rates(_ groups: [AppGroup], span: TimeInterval) -> [AppRate] {
        guard span > 0 else { return [] }
        return groups
            .map {
                AppRate(
                    id: $0.identity.id,
                    name: $0.identity.name,
                    bundlePath: $0.identity.bundlePath,
                    down: Double($0.down) / span,
                    up: Double($0.up) / span
                )
            }
            .sorted { ($0.down + $0.up) > ($1.down + $1.up) }
    }
}
