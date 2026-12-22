import AppKit
import SoulTrafficCore

/// 菜单栏里的速度：画成模板图像，系统会按菜单栏的明暗自动着色。
/// 不用按钮标题：NSStatusBarButton 的标题只保证单行，两行小字要自己画。
enum StatusImage {
    private static let font = NSFont.monospacedDigitSystemFont(ofSize: 9.5, weight: .medium)

    /// 按最宽的文案算一次固定宽度，数字变化时状态栏不抖动。
    private static let width: CGFloat = {
        let widest = "↑ 88.8 MB/s" as NSString
        return ceil(widest.size(withAttributes: [.font: font]).width) + 2
    }()

    static func twoLines(up: String, down: String) -> NSImage {
        let img = NSImage(size: NSSize(width: width, height: 22), flipped: false) { rect in
            let style = NSMutableParagraphStyle()
            style.alignment = .right
            let attrs: [NSAttributedString.Key: Any] = [.font: font, .foregroundColor: NSColor.black, .paragraphStyle: style]
            (up as NSString).draw(in: NSRect(x: 0, y: 11, width: rect.width, height: 11), withAttributes: attrs)
            (down as NSString).draw(in: NSRect(x: 0, y: 0, width: rect.width, height: 11), withAttributes: attrs)
            return true
        }
        img.isTemplate = true
        return img
    }

    static func oneLine(_ text: String) -> NSImage {
        let img = NSImage(size: NSSize(width: width, height: 22), flipped: false) { rect in
            let style = NSMutableParagraphStyle()
            style.alignment = .right
            let attrs: [NSAttributedString.Key: Any] = [.font: font, .foregroundColor: NSColor.black, .paragraphStyle: style]
            (text as NSString).draw(in: NSRect(x: 0, y: 5.5, width: rect.width, height: 11), withAttributes: attrs)
            return true
        }
        img.isTemplate = true
        return img
    }

    static func icon() -> NSImage {
        let img = NSImage(systemSymbolName: "arrow.up.arrow.down", accessibilityDescription: "灵魂流量") ?? NSImage()
        img.isTemplate = true
        return img
    }

    static func image(for style: StatusStyle, total: SpeedSample, unit: SpeedUnit) -> NSImage {
        switch style {
        case .icon:
            return icon()
        case .down:
            return oneLine("↓ " + Format.speed(total.down, unit: unit))
        case .both:
            return twoLines(up: "↑ " + Format.speed(total.up, unit: unit), down: "↓ " + Format.speed(total.down, unit: unit))
        }
    }
}
