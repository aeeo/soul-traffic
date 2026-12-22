import Foundation

public struct ProcessDelta: Equatable, Sendable {
    public let pid: Int32
    public let name: String
    public let down: UInt64
    public let up: UInt64

    public init(pid: Int32, name: String, down: UInt64, up: UInt64) {
        self.pid = pid
        self.name = name
        self.down = down
        self.up = up
    }
}

/// 把 nettop 的累计值变成增量。
///
/// - 进程身份是（PID、名称、启动时间）：PID 被系统复用给另一个进程时，不会拿旧进程的基线去做差。
/// - 第一次见到的进程只建基线，不计增量（否则进程启动以来的全部字节会被算进这一秒）。
///   例外：调用方给了 `since`（采集开始的时刻），且这个进程的启动时间晚于它，那么它累计的字节全部发生在采集期间，
///   首次出现就整段计入；同一个进程只算一次：每个 PID 只记「最近一次整段计过的启动时间」（不含名称：进程 exec 之后名称会变，
///   身份没变），不按时间、不按数量清理，
///   也不拿「查不到启动时间」当进程已退出的证据（那可能只是一次暂时的读取失败）；只有同一个 PID 出现了不同的启动时间
///   （PID 被另一个进程复用），旧身份才被替换——旧进程此时已经不存在，不会再出现。
/// - 计数回退（进程重启、或系统回收了已关闭的连接）时，只更新基线，不记负数，也不把整段当增量。
/// - 基线保留 `keepSeconds` 秒：进程短暂没有连接再回来，不会丢掉基线。
///
/// 已知限制：已关闭连接的字节若被系统从累计值里扣掉，会漏记；进程在两次采样之间退出，它最后一段也看不到。
public final class ProcessDeltaTracker: @unchecked Sendable {
    private struct Key: Hashable {
        let pid: Int32
        let name: String
        /// 启动时间的毫秒数；取不到时为 0。
        let start: Int64
    }

    private struct Base {
        var down: UInt64
        var up: UInt64
        var seen: Date
    }

    private var bases: [Key: Base] = [:]
    /// 每个 PID 最近一次按零基线整段计过的启动时间（毫秒）。名称不参与判断。条目数以 PID 空间为上限，不需要清理。
    private var counted: [Int32: Int64] = [:]
    private let keepSeconds: TimeInterval

    public init(keepSeconds: TimeInterval = 300) {
        self.keepSeconds = keepSeconds
    }

    public func advance(
        _ rows: [NettopRow],
        now: Date,
        startTime: ((Int32) -> Date?)? = nil,
        since: Date? = nil
    ) -> [ProcessDelta] {
        var out: [ProcessDelta] = []
        for row in rows {
            let started = startTime?(row.pid)
            let key = Key(pid: row.pid, name: row.name, start: Int64((started?.timeIntervalSince1970 ?? 0) * 1000))
            if let base = bases[key] {
                let d = row.bytesIn >= base.down ? row.bytesIn - base.down : 0
                let u = row.bytesOut >= base.up ? row.bytesOut - base.up : 0
                if d > 0 || u > 0 {
                    out.append(ProcessDelta(pid: row.pid, name: row.name, down: d, up: u))
                }
            } else if counted[row.pid] != key.start, let since, let started, started > since {
                if row.bytesIn > 0 || row.bytesOut > 0 {
                    out.append(ProcessDelta(pid: row.pid, name: row.name, down: row.bytesIn, up: row.bytesOut))
                }
                counted[row.pid] = key.start
            }
            bases[key] = Base(down: row.bytesIn, up: row.bytesOut, seen: now)
        }
        bases = bases.filter { now.timeIntervalSince($0.value.seen) <= keepSeconds }
        return out
    }
}
