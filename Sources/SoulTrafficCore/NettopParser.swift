import Foundation

public struct NettopRow: Equatable, Sendable {
    public let name: String
    public let pid: Int32
    public let bytesIn: UInt64
    public let bytesOut: UInt64

    public init(name: String, pid: Int32, bytesIn: UInt64, bytesOut: UInt64) {
        self.name = name
        self.pid = pid
        self.bytesIn = bytesIn
        self.bytesOut = bytesOut
    }
}

/// 解析 `nettop -P -L 1 -J bytes_in,bytes_out -x` 的输出。纯函数。
///
/// 实测形状（macOS 27，arm64）：
///
///     ,bytes_in,bytes_out,
///     launchd.1,0,0,
///     mDNSResponder.652,77586,50794,
///
/// 首列是「进程名.PID」，末尾多一个空字段。进程名里可以带点和逗号，所以从右往左切：
/// 最后的数字是上传，倒数第二个是下载，剩下的拼回去，再按最后一个点拆出 PID。
public enum NettopParser {
    public static func parse(_ text: String) -> [NettopRow] {
        var rows: [NettopRow] = []
        for lineSub in text.split(whereSeparator: { $0 == "\n" || $0 == "\r" }) {
            let line = String(lineSub)
            if line.hasPrefix(",bytes_in") || line.hasPrefix("time,") { continue }
            var fields = line.split(separator: ",", omittingEmptySubsequences: false).map(String.init)
            if fields.last == "" { fields.removeLast() }
            guard fields.count >= 3,
                  let out = UInt64(fields[fields.count - 1]),
                  let inn = UInt64(fields[fields.count - 2]) else { continue }
            let head = fields[0..<(fields.count - 2)].joined(separator: ",")
            guard let dot = head.lastIndex(of: "."),
                  let pid = Int32(head[head.index(after: dot)...]) else { continue }
            let name = String(head[..<dot])
            rows.append(NettopRow(name: name, pid: pid, bytesIn: inn, bytesOut: out))
        }
        return rows
    }
}
