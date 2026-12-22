import Foundation

public enum SpeedUnit: String, Sendable, CaseIterable {
    case bytes
    case bits
}

/// 数字与单位分开返回，界面可以把单位缩小。十进制（1000），和系统「活动监视器」一致。
public enum Format {
    public static func speedParts(_ bytesPerSecond: Double, unit: SpeedUnit = .bytes) -> (value: String, unit: String) {
        let v = max(bytesPerSecond, 0)
        switch unit {
        case .bytes:
            if v >= 1e6 { return (String(format: v >= 1e7 ? "%.0f" : "%.1f", v / 1e6), "MB/s") }
            if v >= 1e3 { return (String(format: "%.0f", v / 1e3), "KB/s") }
            return (String(format: "%.0f", v), "B/s")
        case .bits:
            let b = v * 8
            if b >= 1e6 { return (String(format: b >= 1e8 ? "%.0f" : "%.1f", b / 1e6), "Mbps") }
            if b >= 1e3 { return (String(format: "%.0f", b / 1e3), "Kbps") }
            return (String(format: "%.0f", b), "bps")
        }
    }

    public static func speed(_ bytesPerSecond: Double, unit: SpeedUnit = .bytes) -> String {
        let p = speedParts(bytesPerSecond, unit: unit)
        return "\(p.value) \(p.unit)"
    }

    public static func sizeParts(_ bytes: Double) -> (value: String, unit: String) {
        let v = max(bytes, 0)
        if v >= 1e9 { return (String(format: v >= 1e10 ? "%.1f" : "%.2f", v / 1e9), "GB") }
        if v >= 1e6 { return (String(format: v >= 1e8 ? "%.0f" : "%.1f", v / 1e6), "MB") }
        if v >= 1e3 { return (String(format: "%.0f", v / 1e3), "KB") }
        return (String(format: "%.0f", v), "B")
    }

    public static func size(_ bytes: Double) -> String {
        let p = sizeParts(bytes)
        return "\(p.value) \(p.unit)"
    }
}
