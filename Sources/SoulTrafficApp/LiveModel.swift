import SwiftUI
import SoulTrafficCore

enum ListMode: String {
    case live, today
}

enum SortKey: String {
    case down, up
}

struct RowItem: Identifiable, Equatable {
    let id: String
    let name: String
    let bundlePath: String?
    let down: Double
    let up: Double
}

/// 界面模型。只在主线程读写：采集器的回调先切回主线程再调 apply。
///
/// 行顺序不是每秒重排：数值每秒更新，但前 10 行的顺序最多每 `reorderInterval` 秒重排一次，
/// 点击排序列、切换「实时 / 今日」时立即重排。原因：2026-11-30 实测，每秒重排并播放换位动画时，
/// 弹窗 CPU 约 33% 单核；关掉这一项动画降到约 2.5%，其他渲染项关掉都没有变化。
final class LiveModel: ObservableObject {
    @Published var total = SpeedSample(down: 0, up: 0, at: Date())
    @Published var downHistory = [Double](repeating: 0, count: 60)
    @Published var upHistory = [Double](repeating: 0, count: 60)
    @Published var liveApps: [AppRate] = []
    @Published var todayApps: [UsageRow] = [] { didSet { refreshOrder(force: true) } }
    @Published var todayDown: UInt64 = 0
    @Published var todayUp: UInt64 = 0
    /// 今日 0–23 点各小时的整机字节数（下载加上传）；未到的小时为 0。
    @Published var todayHours = [Double](repeating: 0, count: 24)
    @Published var mode: ListMode = .live { didSet { refreshOrder(force: true) } }
    @Published var sort: SortKey = .down { didSet { refreshOrder(force: true) } }
    @Published var appSamplingOK = true
    @Published var isDemo = false
    /// 采集器写库出错（或打不开数据库）时的原因；为 nil 表示正常。
    @Published var storeError: String?
    /// 「今日」读历史出错时的原因。
    @Published var todayError: String?

    /// 当前显示的行（最多 10 个 id，按重排时的顺序）。
    @Published private(set) var order: [String] = []
    private var known: [String: RowItem] = [:]
    private var orderAt = Date.distantPast
    private let reorderInterval: TimeInterval = 3

    func apply(_ snap: LiveSnapshot) {
        total = snap.total
        downHistory.append(snap.total.down)
        upHistory.append(snap.total.up)
        if downHistory.count > 60 { downHistory.removeFirst(downHistory.count - 60) }
        if upHistory.count > 60 { upHistory.removeFirst(upHistory.count - 60) }
        liveApps = snap.apps
        appSamplingOK = snap.appSamplingOK
        storeError = snap.storeError
        refreshOrder(force: false)
    }

    /// 前 10 行：顺序取自 `order`，数值取自最新一次采样；本轮没有流量的行速度记为零，等下一次重排再决定去留。
    var rows: [RowItem] { order.compactMap { known[$0] } }

    private func currentItems() -> [RowItem] {
        switch mode {
        case .live:
            return liveApps.map { RowItem(id: $0.id, name: $0.name, bundlePath: $0.bundlePath, down: $0.down, up: $0.up) }
        case .today:
            return todayApps.map {
                RowItem(id: $0.id, name: $0.name, bundlePath: AppResolver.iconPath(forID: $0.id), down: Double($0.down), up: Double($0.up))
            }
        }
    }

    func refreshOrder(force: Bool) {
        let items = currentItems()
        var next: [String: RowItem] = [:]
        for item in items { next[item.id] = item }
        for id in order where next[id] == nil {
            if let old = known[id] {
                next[id] = RowItem(id: id, name: old.name, bundlePath: old.bundlePath, down: 0, up: 0)
            }
        }
        known = next

        let now = Date()
        guard force || order.isEmpty || now.timeIntervalSince(orderAt) >= reorderInterval else { return }
        let key: (RowItem) -> Double = { self.sort == .down ? $0.down : $0.up }
        // 同值按名称排，避免相同数值时行来回跳。
        let sorted = items.sorted { a, b in
            let x = key(a), y = key(b)
            return x != y ? x > y : a.name < b.name
        }
        let ids = sorted.prefix(10).map { $0.id }
        if ids != order { order = ids }
        orderAt = now
    }
}

/// 应用图标缓存：每个路径只读一次磁盘、只栅格化一次。
/// 栅格化成 20pt（@2x）位图后，SwiftUI 每次重绘只做一次贴图，不再重复解码多尺寸图标与做色彩转换。
/// 找不到 .app 的路径也记下来（负缓存），重绘时不再访问磁盘；之后才装上的应用要重启才会出图标。
/// 只在主线程使用（SwiftUI 的 body 里调用）。
final class IconCache {
    static let shared = IconCache()
    private var cache: [String: NSImage] = [:]
    private var missing = Set<String>()

    func icon(for path: String) -> NSImage? {
        if let hit = cache[path] { return hit }
        if missing.contains(path) { return nil }
        guard FileManager.default.fileExists(atPath: path) else {
            missing.insert(path)
            return nil
        }
        let image = Self.raster(NSWorkspace.shared.icon(forFile: path))
        cache[path] = image
        return image
    }

    private static func raster(_ source: NSImage, points: CGFloat = 20, scale: CGFloat = 2) -> NSImage {
        let px = Int(points * scale)
        guard let rep = NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: px, pixelsHigh: px,
            bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
            colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0) else { return source }
        rep.size = NSSize(width: points, height: points)
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
        source.draw(in: NSRect(x: 0, y: 0, width: points, height: points), from: .zero, operation: .sourceOver, fraction: 1)
        NSGraphicsContext.restoreGraphicsState()
        let image = NSImage(size: rep.size)
        image.addRepresentation(rep)
        return image
    }
}
