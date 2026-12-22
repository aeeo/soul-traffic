import Foundation
import Darwin

/// 整机速度：读各物理网卡（en*）的累计字节并做差。开销极小，可以每秒一次。
///
/// getifaddrs 给出的 `ifi_ibytes` / `ifi_obytes` 是 32 位计数器，约 4 GB 回绕一次。
/// 所以按网卡分别保存上次的值，用回绕减法求增量，再累加；不能先求和再相减。
public final class InterfaceMeter: @unchecked Sendable {
    private var last: [String: (inb: UInt32, outb: UInt32)] = [:]

    public init() {}

    /// 回绕减法：`cur` 比 `prev` 小时，要么计数器绕过了 2^32，要么网卡计数被重置。
    /// 两者无法直接区分，所以用合理性上限判断：回绕后的增量超过 `limit`（该时间窗口内的最大可能字节数）
    /// 就当作重置，记 0 并只更新基线；否则按回绕计入。默认不设上限。
    public static func delta(_ cur: UInt32, _ prev: UInt32, limit: UInt64 = UInt64(UInt32.max)) -> UInt64 {
        let d = UInt64(cur &- prev)
        return d > limit ? 0 : d
    }

    /// 合理速度上限：2.5 GB/s（约 20 Gbps），远高于笔记本网卡能到的速度。
    static let maxBytesPerSecond: Double = 2.5e9

    /// 距上次调用的增量；首次调用只建基线，返回 0。`elapsed` 是距上次调用的秒数，用来算合理性上限。
    /// 已知限制：休眠或很长的间隔里若真的传了 4 GiB 以上，会少算整 4 GiB 的倍数。
    public func sample(elapsed: TimeInterval = 1) -> (down: UInt64, up: UInt64) {
        let limit = UInt64(max(elapsed, 1) * Self.maxBytesPerSecond)
        var down: UInt64 = 0
        var up: UInt64 = 0
        var seen = Set<String>()
        for c in Self.readCounters() {
            seen.insert(c.name)
            if let prev = last[c.name] {
                down += Self.delta(c.inb, prev.inb, limit: limit)
                up += Self.delta(c.outb, prev.outb, limit: limit)
            }
            last[c.name] = (c.inb, c.outb)
        }
        last = last.filter { seen.contains($0.key) }
        return (down, up)
    }

    static func readCounters() -> [(name: String, inb: UInt32, outb: UInt32)] {
        var result: [(name: String, inb: UInt32, outb: UInt32)] = []
        var head: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&head) == 0, let first = head else { return [] }
        defer { freeifaddrs(head) }
        var cursor: UnsafeMutablePointer<ifaddrs>? = first
        while let node = cursor {
            let entry = node.pointee
            if let addr = entry.ifa_addr,
               Int32(addr.pointee.sa_family) == AF_LINK,
               let raw = entry.ifa_data {
                let name = String(cString: entry.ifa_name)
                let isUp = (entry.ifa_flags & UInt32(IFF_UP)) != 0
                let isLoopback = (entry.ifa_flags & UInt32(IFF_LOOPBACK)) != 0
                // 只算 en*：Wi-Fi、有线、USB 网卡与手机热点都在这里；
                // utun / awdl / llw / bridge 会和 en* 重复计数，不算。
                if isUp && !isLoopback && name.hasPrefix("en") {
                    let data = raw.assumingMemoryBound(to: if_data.self).pointee
                    result.append((name: name, inb: data.ifi_ibytes, outb: data.ifi_obytes))
                }
            }
            cursor = entry.ifa_next
        }
        return result
    }
}
