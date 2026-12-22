import Foundation
import Darwin

/// 进程的启动时间。用来判断「这个进程是不是在采集开始之后才启动的」：
/// 是的话，它累计的每个字节都发生在采集期间，首次出现就该整段计入，而不是只当基线。
public enum ProcessStart {
    public static func date(of pid: Int32) -> Date? {
        var info = proc_bsdinfo()
        let size = Int32(MemoryLayout<proc_bsdinfo>.size)
        guard proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &info, size) == size else { return nil }
        return Date(timeIntervalSince1970: TimeInterval(info.pbi_start_tvsec) + TimeInterval(info.pbi_start_tvusec) / 1_000_000)
    }
}

/// 把「进程」归并成「应用」：辅助进程归到最外层 .app（例如 Chrome 的几十个 Helper 合成一行）。
///
/// 写进历史与 CLI 报告的应用标识（`id`）不含用户名：`/Users/<name>/…` 一律写成 `~/…`；
/// 完整路径（`bundlePath`）只留在内存里用来取图标，不落库、不进报告。
public final class AppResolver: @unchecked Sendable {
    private struct Entry {
        let start: Date?
        let identity: AppIdentity
    }

    private var cache: [Int32: Entry] = [:]

    public init() {}

    /// 缓存按 PID 命中，但必须启动时间一致：PID 被系统复用给另一个进程时，不沿用旧身份。
    public func resolve(pid: Int32, fallbackName: String) -> AppIdentity {
        let start = ProcessStart.date(of: pid)
        if let hit = cache[pid], hit.start == start { return hit.identity }
        let identity = Self.identity(pid: pid, fallbackName: fallbackName)
        cache[pid] = Entry(start: start, identity: identity)
        return identity
    }

    public func prune(keeping live: Set<Int32>) {
        cache = cache.filter { live.contains($0.key) }
    }

    static func identity(pid: Int32, fallbackName: String) -> AppIdentity {
        var buffer = [CChar](repeating: 0, count: 4096)
        let n = proc_pidpath(pid, &buffer, UInt32(buffer.count))
        guard n > 0 else {
            return AppIdentity(id: "proc:" + fallbackName, name: fallbackName, bundlePath: nil)
        }
        return fromPath(String(cString: buffer), fallbackName: fallbackName)
    }

    /// 纯函数，便于单测：取路径里最外层的 `.app`。
    public static func fromPath(_ path: String, fallbackName: String) -> AppIdentity {
        let parts = path.split(separator: "/", omittingEmptySubsequences: true)
        if let idx = parts.firstIndex(where: { $0.hasSuffix(".app") }) {
            let bundle = "/" + parts[0...idx].joined(separator: "/")
            let name = String(parts[idx].dropLast(4))
            return AppIdentity(id: portableID(bundle), name: name, bundlePath: bundle)
        }
        let base = parts.last.map(String.init) ?? fallbackName
        let name = base.isEmpty ? fallbackName : base
        return AppIdentity(id: "proc:" + name, name: name, bundlePath: nil)
    }

    /// `/Users/<name>/Applications/Foo.app` → `~/Applications/Foo.app`；其它路径原样。
    public static func portableID(_ path: String) -> String {
        let comps = path.split(separator: "/", omittingEmptySubsequences: true)
        if comps.count >= 3, comps[0] == "Users" {
            return "~/" + comps[2...].joined(separator: "/")
        }
        return path
    }

    /// 从历史里读出的 id 还原成能取图标的路径；不是路径（`proc:…`）返回 nil。
    public static func iconPath(forID id: String) -> String? {
        if id.hasPrefix("/") { return id }
        if id.hasPrefix("~/") { return (id as NSString).expandingTildeInPath }
        return nil
    }
}
