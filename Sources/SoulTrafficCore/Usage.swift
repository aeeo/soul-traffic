import Foundation

/// 按哪一列取前 N 名。
public enum UsageOrder: Sendable {
    case total, down, up

    /// 只来自这个固定枚举，不拼接任何外部输入。
    var sql: String {
        switch self {
        case .total: return "SUM(down) + SUM(up)"
        case .down: return "SUM(down)"
        case .up: return "SUM(up)"
        }
    }
}

/// 一次落库的批次：某个整点桶里累计的应用与整机增量。写库失败时整批保留，下次重试。
public struct UsageBatch: Sendable {
    public var hour: Int
    public var apps: [UsageRow]
    public var machineDown: UInt64
    public var machineUp: UInt64

    public init(hour: Int, apps: [UsageRow], machineDown: UInt64, machineUp: UInt64) {
        self.hour = hour
        self.apps = apps
        self.machineDown = machineDown
        self.machineUp = machineUp
    }

    var isEmpty: Bool { apps.isEmpty && machineDown == 0 && machineUp == 0 }
}

/// 「今日」= 数据库里的历史 + 采集器内存里还没写库的增量。纯函数，便于单测。
public enum TodayUsage {
    public struct Merged: Sendable {
        public var apps: [UsageRow]
        public var machineDown: UInt64
        public var machineUp: UInt64
        /// 小时桶起点（秒）→ 下载加上传的字节数。
        public var hours: [Int: Double]
    }

    public static func merge(
        dbApps: [UsageRow],
        dbMachine: (down: UInt64, up: UInt64),
        dbHours: [HourRow],
        pending: [UsageBatch],
        from: Int,
        to: Int
    ) -> Merged {
        var apps: [String: UsageRow] = [:]
        for row in dbApps { apps[row.id] = row }
        var down = dbMachine.down
        var up = dbMachine.up
        var hours: [Int: Double] = [:]
        for h in dbHours { hours[h.hour, default: 0] += Double(h.down) + Double(h.up) }
        for batch in pending where batch.hour >= from && batch.hour < to {
            for row in batch.apps {
                if let cur = apps[row.id] {
                    apps[row.id] = UsageRow(id: row.id, name: row.name, down: cur.down + row.down, up: cur.up + row.up)
                } else {
                    apps[row.id] = row
                }
            }
            down += batch.machineDown
            up += batch.machineUp
            hours[batch.hour, default: 0] += Double(batch.machineDown) + Double(batch.machineUp)
        }
        let sorted = apps.values.sorted { a, b in
            let x = a.down + a.up
            let y = b.down + b.up
            return x != y ? x > y : a.name < b.name
        }
        return Merged(apps: sorted, machineDown: down, machineUp: up, hours: hours)
    }
}
