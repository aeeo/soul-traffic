import Foundation
import SoulTrafficCore

enum StatusStyle: String, CaseIterable, Identifiable {
    case both, down, icon
    var id: String { rawValue }
    var title: String {
        switch self {
        case .both: return "上行与下行"
        case .down: return "仅下载"
        case .icon: return "仅图标"
        }
    }
}

extension SpeedUnit {
    var title: String { self == .bytes ? "MB/s" : "Mbps" }
}

/// 偏好只写 UserDefaults.standard，不写系统设置。
final class Preferences: ObservableObject {
    static let shared = Preferences()

    @Published var statusStyle: StatusStyle {
        didSet { UserDefaults.standard.set(statusStyle.rawValue, forKey: "statusStyle") }
    }

    @Published var unit: SpeedUnit {
        didSet { UserDefaults.standard.set(unit.rawValue, forKey: "speedUnit") }
    }

    init() {
        statusStyle = StatusStyle(rawValue: UserDefaults.standard.string(forKey: "statusStyle") ?? "") ?? .both
        unit = SpeedUnit(rawValue: UserDefaults.standard.string(forKey: "speedUnit") ?? "") ?? .bytes
    }
}
