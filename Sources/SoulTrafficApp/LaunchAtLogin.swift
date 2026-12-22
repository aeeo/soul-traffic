import Foundation
import ServiceManagement

/// 登录时启动：只在打包后的 .app 里可用（SMAppService.mainApp）。
enum LaunchAtLogin {
    static var isAvailable: Bool { Bundle.main.bundleURL.pathExtension == "app" }

    static var isEnabled: Bool {
        isAvailable && SMAppService.mainApp.status == .enabled
    }

    @discardableResult
    static func set(_ on: Bool) -> String? {
        guard isAvailable else { return "只有打包成 .app 之后才能设置登录时启动。" }
        do {
            if on { try SMAppService.mainApp.register() } else { try SMAppService.mainApp.unregister() }
            return nil
        } catch {
            return "设置失败：\(error.localizedDescription)"
        }
    }
}
