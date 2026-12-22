import AppKit
import SwiftUI
import Combine
import SoulTrafficCore

// 所有状态只在主线程读写：采集器回调先 DispatchQueue.main.async 再碰 self。
final class AppDelegate: NSObject, NSApplicationDelegate, NSPopoverDelegate, @unchecked Sendable {
    private let options: LaunchOptions
    private let model = LiveModel()
    private let prefs = Preferences.shared
    private var statusItem: NSStatusItem?
    private let popover = NSPopover()
    private var collector: Collector?
    private var store: Store?
    private var demo: DemoSource?
    private var demoTimer: Timer?
    private var todayTimer: Timer?
    private var bag = Set<AnyCancellable>()

    init(options: LaunchOptions) {
        self.options = options
        super.init()
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        statusItem = item
        if let button = item.button {
            button.target = self
            button.action = #selector(statusClicked(_:))
            button.sendAction(on: [.leftMouseUp, .rightMouseUp])
            button.image = StatusImage.icon()
            button.imagePosition = .imageOnly
        }

        var actions = PopoverActions()
        actions.quit = { [weak self] in self?.quit() }
        actions.loginEnabled = { LaunchAtLogin.isEnabled }
        actions.toggleLogin = { on in LaunchAtLogin.set(on) }
        actions.onModeChange = { [weak self] mode in
            if mode == .today { self?.reloadToday() }
        }
        let hosting = NSHostingController(rootView: PopoverView(model: model, prefs: prefs, actions: actions))
        hosting.sizingOptions = [.preferredContentSize]
        popover.contentViewController = hosting
        popover.behavior = .transient
        popover.animates = true
        popover.delegate = self

        // 偏好变化后刷新状态栏（延后一拍，等 @Published 落值）。
        prefs.objectWillChange
            .sink { [weak self] _ in DispatchQueue.main.async { self?.refreshStatus() } }
            .store(in: &bag)

        startSource()
        if options.show {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.8) { [weak self] in self?.showPopover() }
        }
    }

    func applicationWillTerminate(_ notification: Notification) {
        collector?.stop()
    }

    // MARK: 数据源

    private func startSource() {
        if options.demo {
            model.isDemo = true
            let demo = DemoSource()
            self.demo = demo
            model.todayApps = DemoSource.today
            model.todayDown = DemoSource.today.reduce(0) { $0 + $1.down }
            model.todayUp = DemoSource.today.reduce(0) { $0 + $1.up }
            model.todayHours = DemoSource.todayHours()
            for _ in 0..<60 { model.apply(demo.next()) }
            model.refreshOrder(force: true)
            refreshStatus()
            demoTimer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in
                guard let self else { return }
                self.model.apply(demo.next())
                self.refreshStatus()
            }
            return
        }
        var openError: String?
        do { store = try Store() } catch { openError = "无法打开历史数据库：\(error)" }
        let collector = Collector(store: store, openError: openError)
        collector.onSnapshot = { [weak self] snap in
            DispatchQueue.main.async {
                self?.model.apply(snap)
                self?.refreshStatus()
            }
        }
        self.collector = collector
        collector.start()
    }

    private func refreshStatus() {
        guard let button = statusItem?.button else { return }
        button.image = StatusImage.image(for: prefs.statusStyle, total: model.total, unit: prefs.unit)
        button.imagePosition = .imageOnly
    }

    /// 「今日」：数据库里的历史，加上采集器内存里还没写库的增量；不强制落库，历史仍然每分钟写一次。每 5 秒刷新。
    private func reloadToday() {
        guard let store else {
            model.todayError = "历史未启用"
            return
        }
        let cal = Calendar.current
        let dayStart = cal.startOfDay(for: Date())
        let dayEnd = cal.date(byAdding: .day, value: 1, to: dayStart) ?? dayStart.addingTimeInterval(86_400)
        let from = Store.hourBucket(dayStart)
        let to = Store.hourBucket(dayEnd.addingTimeInterval(-1)) + 3600
        do {
            // 数据库与内存增量必须在采集器队列里一次读完：先读库、后读内存时，中间恰好落库的一批会两边都看不到。
            let readToday = { (pending: [UsageBatch]) throws -> TodayUsage.Merged in
                // 按下载与按上传各取前 200 再合并，切换排序列时不会漏掉只在某个方向靠前的应用。
                let byDown = try store.topApps(from: from, to: to, limit: 200, order: .down)
                let byUp = try store.topApps(from: from, to: to, limit: 200, order: .up)
                var seen = Set<String>()
                var rows: [UsageRow] = []
                for row in byDown + byUp where seen.insert(row.id).inserted { rows.append(row) }
                let machine = try store.machineTotal(from: from, to: to)
                let hours = try store.hours(from: from, to: to)
                return TodayUsage.merge(
                    dbApps: rows, dbMachine: machine, dbHours: hours,
                    pending: pending, from: from, to: to)
            }
            let merged: TodayUsage.Merged
            if let collector {
                merged = try collector.withConsistentPending(readToday)
            } else {
                merged = try readToday([])
            }
            model.todayApps = merged.apps
            model.todayDown = merged.machineDown
            model.todayUp = merged.machineUp
            // 一天的小时槽数按本地日历算：夏令时切换日是 23 或 25 个，不是固定 24 个。
            model.todayHours = stride(from: from, to: to, by: 3600).map { merged.hours[$0] ?? 0 }
            model.todayError = nil
        } catch {
            model.todayError = "无法读取历史"
        }
    }

    // MARK: 状态栏与弹窗

    @objc private func statusClicked(_ sender: Any?) {
        if NSApp.currentEvent?.type == .rightMouseUp {
            showMenu()
            return
        }
        if popover.isShown {
            popover.performClose(nil)
        } else {
            showPopover()
        }
    }

    private func showPopover() {
        guard let button = statusItem?.button else { return }
        collector?.setLive(true)
        if model.mode == .today { reloadToday() }
        todayTimer = Timer.scheduledTimer(withTimeInterval: 5, repeats: true) { [weak self] _ in
            if self?.model.mode == .today { self?.reloadToday() }
        }
        NSApp.activate(ignoringOtherApps: true)
        popover.show(relativeTo: button.bounds, of: button, preferredEdge: .minY)
    }

    func popoverDidClose(_ notification: Notification) {
        collector?.setLive(false)
        todayTimer?.invalidate()
        todayTimer = nil
    }

    private func showMenu() {
        let menu = NSMenu()
        let quitItem = NSMenuItem(title: "退出灵魂流量", action: #selector(quitFromMenu), keyEquivalent: "q")
        quitItem.target = self
        menu.addItem(quitItem)
        statusItem?.menu = menu
        statusItem?.button?.performClick(nil)
        statusItem?.menu = nil
    }

    @objc private func quitFromMenu() { quit() }

    private func quit() {
        collector?.stop()
        NSApp.terminate(nil)
    }
}
