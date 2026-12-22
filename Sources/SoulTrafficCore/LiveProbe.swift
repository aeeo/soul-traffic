import Foundation

public struct ProbeResult: Sendable {
    public var total: SpeedSample
    public var apps: [AppRate]
    public var appSamplingOK: Bool
    /// 最后一次成功采样里 nettop 报出的进程数；为 0 说明没有真正读到数据。
    public var processesSeen: Int
    public var seconds: Double
}

/// 同步探测：连续采样 `seconds` 秒，返回这段时间的平均速度。CLI 的 `live` 与验收用。
///
/// nettop 连续失败（超时或没有数据）两次就不再调用：系统网络统计卡住时每次要等约 5 秒，
/// 不能让「采样 2 秒」的命令跑上十几秒。整机速度不依赖 nettop，照常给出。
public enum LiveProbe {
    public static func run(seconds: Int) -> ProbeResult {
        let meter = InterfaceMeter()
        let tracker = ProcessDeltaTracker()
        let resolver = AppResolver()
        _ = meter.sample()
        let start = Date()
        let epoch = start
        var ok = false
        var seen = 0
        var failures = 0
        var gaveUp = false
        var groups: [String: AppGroup] = [:]

        func sampleApps() {
            guard !gaveUp else { return }
            guard let rows = NettopRunner.sample(), !rows.isEmpty else {
                failures += 1
                if failures >= 2 { gaveUp = true }
                return
            }
            failures = 0
            ok = true
            seen = rows.count
            let deltas = tracker.advance(rows, now: Date(), startTime: { ProcessStart.date(of: $0) }, since: epoch)
            resolver.prune(keeping: Set(rows.map { $0.pid }))
            for g in AppAggregator.group(deltas, resolver: resolver) {
                var cur = groups[g.identity.id] ?? AppGroup(identity: g.identity, down: 0, up: 0)
                cur.down += g.down
                cur.up += g.up
                groups[g.identity.id] = cur
            }
        }

        sampleApps()
        var sumDown: UInt64 = 0
        var sumUp: UInt64 = 0
        var last = start
        for _ in 0..<max(seconds, 1) {
            Thread.sleep(forTimeInterval: 1)
            let now = Date()
            let m = meter.sample(elapsed: now.timeIntervalSince(last))
            last = now
            sumDown += m.down
            sumUp += m.up
            sampleApps()
        }
        let span = max(Date().timeIntervalSince(start), 0.001)
        return ProbeResult(
            total: SpeedSample(down: Double(sumDown) / span, up: Double(sumUp) / span, at: Date()),
            apps: AppAggregator.rates(Array(groups.values), span: span),
            appSamplingOK: ok,
            processesSeen: seen,
            seconds: span
        )
    }
}
