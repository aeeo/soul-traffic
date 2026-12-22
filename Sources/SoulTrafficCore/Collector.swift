import Foundation

/// 采集器：整机每秒、应用级按需，历史每分钟落库。
///
/// - 整机速度：每个 tick（默认 1 秒）读一次网卡计数，几乎没有开销，永远不被 nettop 拖慢。
/// - 应用级：nettop 在自己的队列上跑；`setLive(true)`（弹窗或实时页打开）时每个 tick 发起一次，
///   否则每 `idleAppInterval` 秒一次；上一次还没返回就不再发起新的；连续失败两次后弹窗打开也只每 15 秒一次。
/// - 落库：每 60 秒、或跨过整点时写一次；写库失败时整批保留，下一次连同新数据一起重试（最多留 240 批）。
/// - 「今日」不强制落库：界面用 `pendingUsage()` 把内存里还没写的增量并进数据库读数。
/// 状态都只在内部串行队列 `queue` 上访问；`onSnapshot` 也在这个队列上回调，界面层自己切回主线程。
public final class Collector: @unchecked Sendable {
    public var onSnapshot: (@Sendable (LiveSnapshot) -> Void)?
    public var retentionDays = 30

    private let queue = DispatchQueue(label: "io.github.aeeo.soul-traffic.collector", qos: .utility)
    private let appQueue = DispatchQueue(label: "io.github.aeeo.soul-traffic.nettop", qos: .utility)
    private var timer: DispatchSourceTimer?
    private let meter = InterfaceMeter()
    private let tracker = ProcessDeltaTracker()
    private let resolver = AppResolver()
    private let store: Store?
    private let openError: String?
    private let idleAppInterval: TimeInterval

    private var live = false
    private var lastTick = Date()
    private var lastAttempt: Date?
    private var lastSuccess: Date?
    private var appInFlight = false
    private var lastApps: [AppRate] = []
    private var appsAt: Date?
    private var appOK = true
    private var failStreak = 0
    /// 采集开始的时刻：在它之后才启动的进程，首次出现就整段计入。
    private var epoch: Date?
    private var storeError: String?

    private struct Pending {
        var name: String
        var down: UInt64
        var up: UInt64
    }

    private var pending: [String: Pending] = [:]
    private var pendingMachine: (down: UInt64, up: UInt64) = (0, 0)
    private var pendingHour = Store.hourBucket(Date())
    private var retry: [UsageBatch] = []
    private var lastFlush = Date()
    private var lastPurge = Date.distantPast

    public init(store: Store?, openError: String? = nil, idleAppInterval: TimeInterval = 60) {
        self.store = store
        self.openError = openError
        self.idleAppInterval = idleAppInterval
    }

    public func start(interval: TimeInterval = 1) {
        queue.async { [self] in
            guard timer == nil else { return }
            lastTick = Date()
            epoch = Date()
            _ = meter.sample()
            let t = DispatchSource.makeTimerSource(queue: queue)
            t.schedule(deadline: .now() + interval, repeating: interval, leeway: .milliseconds(100))
            t.setEventHandler { [weak self] in self?.tick() }
            t.resume()
            timer = t
        }
    }

    /// 弹窗或实时页是否打开：打开时应用级每秒采样。
    public func setLive(_ on: Bool) {
        queue.async { [self] in live = on }
    }

    /// 内存里还没写进数据库的增量（含写库失败待重试的批次），供「今日」并入读数。
    public func pendingUsage() -> [UsageBatch] {
        queue.sync {
            var out = retry
            out.append(currentBatch())
            return out
        }
    }

    /// 在采集器的串行队列里执行 `body`，并把当时内存里的增量一并交给它。
    /// `body` 里不要再调用本采集器的任何同步方法（会在同一队列上死锁）。
    /// 落库（flush）也在这个队列上，所以 `body` 里读到的数据库与 pending 不会各漏一次或重复一次。
    public func withConsistentPending<T>(_ body: ([UsageBatch]) throws -> T) rethrows -> T {
        try queue.sync {
            var out = retry
            out.append(currentBatch())
            return try body(out)
        }
    }

    public func stop() {
        queue.sync {
            timer?.cancel()
            timer = nil
            flush(now: Date())
        }
    }

    // MARK: tick

    private func tick() {
        let now = Date()
        let dt = max(now.timeIntervalSince(lastTick), 0.2)
        lastTick = now

        let bucket = Store.hourBucket(now)
        if bucket != pendingHour {
            flush(now: now)
            pendingHour = bucket
        }

        let m = meter.sample(elapsed: dt)
        pendingMachine.down += m.down
        pendingMachine.up += m.up
        let total = SpeedSample(down: Double(m.down) / dt, up: Double(m.up) / dt, at: now)

        // 连续失败（例如 nettop 卡在系统网络统计上）时，弹窗打开也只每 15 秒重试一次，
        // 不再每秒起一个会卡 5 秒的子进程；空闲时本来就是每分钟一次。
        let gap: TimeInterval = live ? (failStreak >= 2 ? 15 : 0) : idleAppInterval
        let due = lastAttempt.map { now.timeIntervalSince($0) >= gap } ?? true
        if due && !appInFlight { startAppSample(now: now) }
        if now.timeIntervalSince(lastFlush) >= 60 { flush(now: now) }

        onSnapshot?(LiveSnapshot(
            total: total, apps: lastApps, appsAt: appsAt,
            appSamplingOK: appOK, storeError: storeError ?? openError))
    }

    private func startAppSample(now: Date) {
        appInFlight = true
        lastAttempt = now
        appQueue.async { [weak self] in
            let rows = NettopRunner.sample()
            self?.queue.async { self?.finishAppSample(rows) }
        }
    }

    private func finishAppSample(_ rows: [NettopRow]?) {
        appInFlight = false
        let now = Date()
        guard let rows, !rows.isEmpty else {
            failStreak += 1
            // 弹窗打开时每秒一次，连续两次失败就认定不可用；空闲时每分钟一次，一次失败就认定。
            // 认定不可用时清掉旧排行，不再把过期的速度当成现在的。
            if failStreak >= (live ? 2 : 1) {
                appOK = false
                lastApps = []
                appsAt = nil
            }
            return
        }
        failStreak = 0
        appOK = true
        let deltas = tracker.advance(rows, now: now, startTime: { ProcessStart.date(of: $0) }, since: epoch)
        resolver.prune(keeping: Set(rows.map { $0.pid }))
        let groups = AppAggregator.group(deltas, resolver: resolver)
        for g in groups {
            var p = pending[g.identity.id] ?? Pending(name: g.identity.name, down: 0, up: 0)
            p.name = g.identity.name
            p.down += g.down
            p.up += g.up
            pending[g.identity.id] = p
        }
        // 第一次成功只建基线；之后的速度按「距上次成功采样的秒数」平均。
        if let prev = lastSuccess {
            lastApps = AppAggregator.rates(groups, span: max(now.timeIntervalSince(prev), 0.2))
            appsAt = now
        }
        lastSuccess = now
    }

    // MARK: 落库

    private func currentBatch() -> UsageBatch {
        UsageBatch(
            hour: pendingHour,
            apps: pending.map { UsageRow(id: $0.key, name: $0.value.name, down: $0.value.down, up: $0.value.up) },
            machineDown: pendingMachine.down,
            machineUp: pendingMachine.up)
    }

    private func flush(now: Date) {
        lastFlush = now
        let batch = currentBatch()
        pending.removeAll()
        pendingMachine = (0, 0)
        if !batch.isEmpty { retry.append(batch) }
        guard let store else {
            // 没有数据库：丢弃，避免无限增长；原因由 openError 报告。
            retry.removeAll()
            return
        }
        var failed = false
        var remaining: [UsageBatch] = []
        for b in retry {
            if failed {
                remaining.append(b)
                continue
            }
            do {
                try store.add(
                    hour: b.hour,
                    apps: b.apps.map { (id: $0.id, name: $0.name, down: $0.down, up: $0.up) },
                    machine: (down: b.machineDown, up: b.machineUp))
            } catch {
                failed = true
                storeError = "\(error)"
                remaining.append(b)
            }
        }
        retry = Array(remaining.suffix(240))
        guard !failed else { return }
        storeError = nil
        if now.timeIntervalSince(lastPurge) > 86_400 {
            do {
                try store.purge(before: Store.hourBucket(now) - retentionDays * 86_400)
                lastPurge = now
            } catch {
                storeError = "\(error)"
            }
        }
    }
}
