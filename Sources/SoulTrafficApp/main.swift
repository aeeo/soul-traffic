import AppKit
import SoulTrafficCore

// 灵魂流量（菜单栏 App）。
//   --demo              用假数据，不读系统、不写数据库
//   --show              启动后立刻展开弹窗（截图自检用）
//   --snapshot <png>    把弹窗渲染成 PNG 后退出；通常和 --demo 一起用，不需要屏幕录制权限

let options = LaunchOptions(CommandLine.arguments)

if let path = options.snapshot {
    _ = NSApplication.shared
    NSApplication.shared.setActivationPolicy(.prohibited)
    exit(SnapshotRenderer.render(to: path) ? 0 : 1)
}

let application = NSApplication.shared
let delegate = AppDelegate(options: options)
application.delegate = delegate
application.setActivationPolicy(.accessory)
application.run()
