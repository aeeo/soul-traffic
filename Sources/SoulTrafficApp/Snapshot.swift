import AppKit
import SwiftUI
import SoulTrafficCore

/// `--demo --snapshot out.png`：把弹窗渲染成 PNG。不依赖屏幕录制权限，Codex 与验收脚本都能用。
enum SnapshotRenderer {
    /// 把状态栏的三种样式画在浅色与深色背景上，排成一张图。模板图像要染成对应的前景色才看得见。
    static func renderStatusBar(to path: String, model: LiveModel) -> Bool {
        let sample = SpeedSample(down: 2_310_000, up: 186_000, at: Date())
        let styles: [StatusStyle] = [.both, .down, .icon]
        let scale: CGFloat = 2
        let cellW: CGFloat = 130, rowH: CGFloat = 34
        let size = NSSize(width: cellW * CGFloat(styles.count), height: rowH * 2)
        let rep = NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: Int(size.width * scale), pixelsHigh: Int(size.height * scale),
            bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
            colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
        rep.size = size
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
        for (row, dark) in [false, true].enumerated() {
            let y = size.height - rowH * CGFloat(row + 1)
            (dark ? NSColor(white: 0.12, alpha: 1) : NSColor(white: 0.93, alpha: 1)).setFill()
            NSRect(x: 0, y: y, width: size.width, height: rowH).fill()
            for (i, style) in styles.enumerated() {
                let img = StatusImage.image(for: style, total: sample, unit: .bytes)
                let tint = dark ? NSColor.white : NSColor.black
                let tinted = NSImage(size: img.size, flipped: false) { r in
                    img.draw(in: r)
                    tint.set()
                    r.fill(using: .sourceIn)
                    return true
                }
                let w = img.size.width, h = img.size.height
                tinted.draw(in: NSRect(x: CGFloat(i) * cellW + (cellW - w) / 2, y: y + (rowH - h) / 2, width: w, height: h))
            }
        }
        NSGraphicsContext.restoreGraphicsState()
        guard let png = rep.representation(using: .png, properties: [:]) else { return false }
        do {
            try png.write(to: URL(fileURLWithPath: path))
            print("snapshot \(path) statusbar")
            return true
        } catch {
            return false
        }
    }

    static func render(to path: String) -> Bool {
        let model = LiveModel()
        model.isDemo = true
        let demo = DemoSource()
        for _ in 0..<60 { model.apply(demo.next()) }
        model.refreshOrder(force: true)
        model.todayApps = DemoSource.today
        model.todayDown = DemoSource.today.reduce(0) { $0 + $1.down }
        model.todayUp = DemoSource.today.reduce(0) { $0 + $1.up }
        model.todayHours = DemoSource.todayHours()
        if CommandLine.arguments.contains("--today") { model.mode = .today }

        if CommandLine.arguments.contains("--statusbar") { return renderStatusBar(to: path, model: model) }
        let view = PopoverView(model: model, prefs: Preferences.shared, actions: PopoverActions(), solidBackground: true)
        let hosting = NSHostingView(rootView: view)
        let size = hosting.fittingSize
        hosting.frame = NSRect(origin: .zero, size: size)
        let window = NSWindow(contentRect: hosting.frame, styleMask: [.borderless], backing: .buffered, defer: false)
        window.contentView = hosting
        window.appearance = NSAppearance(named: CommandLine.arguments.contains("--dark") ? .darkAqua : .aqua)
        hosting.layoutSubtreeIfNeeded()
        window.displayIfNeeded()
        // 让进入动画与首帧布局落定。
        RunLoop.current.run(until: Date().addingTimeInterval(0.6))
        hosting.layoutSubtreeIfNeeded()

        guard let rep = hosting.bitmapImageRepForCachingDisplay(in: hosting.bounds) else { return false }
        hosting.cacheDisplay(in: hosting.bounds, to: rep)
        guard let png = rep.representation(using: .png, properties: [:]) else { return false }
        do {
            try png.write(to: URL(fileURLWithPath: path))
            print("snapshot \(path) \(Int(size.width))x\(Int(size.height))")
            return true
        } catch {
            FileHandle.standardError.write(Data("写入失败：\(error)\n".utf8))
            return false
        }
    }
}
