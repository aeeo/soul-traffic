import Foundation
import SQLite3

public struct UsageRow: Equatable, Sendable {
    public let id: String
    public let name: String
    public let down: UInt64
    public let up: UInt64

    public init(id: String, name: String, down: UInt64, up: UInt64) {
        self.id = id
        self.name = name
        self.down = down
        self.up = up
    }
}

public struct HourRow: Equatable, Sendable {
    public let hour: Int
    public let down: UInt64
    public let up: UInt64

    public init(hour: Int, down: UInt64, up: UInt64) {
        self.hour = hour
        self.down = down
        self.up = up
    }
}

public enum StoreError: Error, CustomStringConvertible {
    case open(String)
    case sql(String)

    public var description: String {
        switch self {
        case .open(let m): return "无法打开数据库：\(m)"
        case .sql(let m): return "数据库错误：\(m)"
        }
    }
}

/// 本机历史：按「小时 × 应用」汇总的字节数。小时桶按 UTC 整点对齐（半小时时区的「今天」会差半小时，可接受）。
public final class Store: @unchecked Sendable {
    public let path: String
    private var db: OpaquePointer?
    private static let transient = unsafeBitCast(-1, to: sqlite3_destructor_type.self)

    private enum Bind {
        case int(Int64)
        case text(String)
    }

    public static func defaultPath() -> String {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        return base.appendingPathComponent("SoulTraffic/data.sqlite").path
    }

    public static func hourBucket(_ date: Date) -> Int {
        let t = Int(date.timeIntervalSince1970)
        return t - ((t % 3600) + 3600) % 3600
    }

    public init(path: String = Store.defaultPath()) throws {
        self.path = path
        if path != ":memory:" {
            let dir = (path as NSString).deletingLastPathComponent
            try FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
        }
        let flags = SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_FULLMUTEX
        guard sqlite3_open_v2(path, &db, flags, nil) == SQLITE_OK else {
            let m = message()
            sqlite3_close(db)
            throw StoreError.open(m)
        }
        sqlite3_busy_timeout(db, 3000)
        try exec("PRAGMA journal_mode=WAL")
        try exec("PRAGMA synchronous=NORMAL")
        try exec("""
            CREATE TABLE IF NOT EXISTS usage(
              hour INTEGER NOT NULL,
              app  TEXT    NOT NULL,
              name TEXT    NOT NULL,
              down INTEGER NOT NULL DEFAULT 0,
              up   INTEGER NOT NULL DEFAULT 0,
              PRIMARY KEY(hour, app)
            )
            """)
        try exec("""
            CREATE TABLE IF NOT EXISTS machine(
              hour INTEGER PRIMARY KEY,
              down INTEGER NOT NULL DEFAULT 0,
              up   INTEGER NOT NULL DEFAULT 0
            )
            """)
    }

    deinit {
        sqlite3_close(db)
    }

    // MARK: 写

    public func add(
        hour: Int,
        apps: [(id: String, name: String, down: UInt64, up: UInt64)],
        machine: (down: UInt64, up: UInt64)
    ) throws {
        try exec("BEGIN")
        do {
            for a in apps {
                try run(
                    """
                    INSERT INTO usage(hour, app, name, down, up) VALUES(?1, ?2, ?3, ?4, ?5)
                    ON CONFLICT(hour, app) DO UPDATE SET
                      down = down + excluded.down, up = up + excluded.up, name = excluded.name
                    """,
                    [.int(Int64(hour)), .text(a.id), .text(a.name), .int(Int64(clamping: a.down)), .int(Int64(clamping: a.up))]
                )
            }
            if machine.down > 0 || machine.up > 0 {
                try run(
                    """
                    INSERT INTO machine(hour, down, up) VALUES(?1, ?2, ?3)
                    ON CONFLICT(hour) DO UPDATE SET down = down + excluded.down, up = up + excluded.up
                    """,
                    [.int(Int64(hour)), .int(Int64(clamping: machine.down)), .int(Int64(clamping: machine.up))]
                )
            }
            try exec("COMMIT")
        } catch {
            _ = try? exec("ROLLBACK")
            throw error
        }
    }

    public func purge(before hour: Int) throws {
        try run("DELETE FROM usage WHERE hour < ?1", [.int(Int64(hour))])
        try run("DELETE FROM machine WHERE hour < ?1", [.int(Int64(hour))])
    }

    // MARK: 读

    /// 区间 [from, to) 内的前 N 名应用，`order` 决定按总量、下载还是上传降序；同值按名称。
    /// `limit` 限制在 1…1000，避免调用方传入 0 或负数时变成「不限行数」。
    public func topApps(from: Int, to: Int, limit: Int, order: UsageOrder = .total) throws -> [UsageRow] {
        let n = max(1, min(limit, 1000))
        return try rows(
            """
            SELECT app, MAX(name), SUM(down), SUM(up) FROM usage
            WHERE hour >= ?1 AND hour < ?2
            GROUP BY app ORDER BY \(order.sql) DESC, MAX(name) ASC LIMIT ?3
            """,
            [.int(Int64(from)), .int(Int64(to)), .int(Int64(n))]
        ) { s in
            UsageRow(
                id: Self.text(s, 0),
                name: Self.text(s, 1),
                down: Self.unsigned(s, 2),
                up: Self.unsigned(s, 3)
            )
        }
    }

    public func machineTotal(from: Int, to: Int) throws -> (down: UInt64, up: UInt64) {
        let r = try rows(
            "SELECT COALESCE(SUM(down), 0), COALESCE(SUM(up), 0) FROM machine WHERE hour >= ?1 AND hour < ?2",
            [.int(Int64(from)), .int(Int64(to))]
        ) { s in (Self.unsigned(s, 0), Self.unsigned(s, 1)) }
        return r.first ?? (0, 0)
    }

    public func hours(from: Int, to: Int) throws -> [HourRow] {
        try rows(
            "SELECT hour, down, up FROM machine WHERE hour >= ?1 AND hour < ?2 ORDER BY hour",
            [.int(Int64(from)), .int(Int64(to))]
        ) { s in HourRow(hour: Int(sqlite3_column_int64(s, 0)), down: Self.unsigned(s, 1), up: Self.unsigned(s, 2)) }
    }

    /// 已记录的小时数与最早的小时；没有记录时 (0, nil)。
    public func coverage() throws -> (hours: Int, first: Int?) {
        let r = try rows("SELECT COUNT(*), MIN(hour) FROM machine", []) { s in
            (Int(sqlite3_column_int64(s, 0)), sqlite3_column_type(s, 1) == SQLITE_NULL ? nil : Int(sqlite3_column_int64(s, 1)))
        }
        return r.first ?? (0, nil)
    }

    // MARK: SQLite 薄封装

    private func message() -> String {
        guard let db, let c = sqlite3_errmsg(db) else { return "未知错误" }
        return String(cString: c)
    }

    private func exec(_ sql: String) throws {
        var err: UnsafeMutablePointer<CChar>?
        guard sqlite3_exec(db, sql, nil, nil, &err) == SQLITE_OK else {
            let m = err.map { String(cString: $0) } ?? message()
            sqlite3_free(err)
            throw StoreError.sql(m)
        }
    }

    private func prepare(_ sql: String, _ binds: [Bind]) throws -> OpaquePointer {
        var stmt: OpaquePointer?
        guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK, let s = stmt else {
            throw StoreError.sql(message())
        }
        for (i, b) in binds.enumerated() {
            let idx = Int32(i + 1)
            switch b {
            case .int(let v): sqlite3_bind_int64(s, idx, v)
            case .text(let t): sqlite3_bind_text(s, idx, t, -1, Store.transient)
            }
        }
        return s
    }

    private func run(_ sql: String, _ binds: [Bind] = []) throws {
        let s = try prepare(sql, binds)
        defer { sqlite3_finalize(s) }
        guard sqlite3_step(s) == SQLITE_DONE else { throw StoreError.sql(message()) }
    }

    private func rows<T>(_ sql: String, _ binds: [Bind], _ map: (OpaquePointer) -> T) throws -> [T] {
        let s = try prepare(sql, binds)
        defer { sqlite3_finalize(s) }
        var out: [T] = []
        while true {
            let rc = sqlite3_step(s)
            if rc == SQLITE_ROW {
                out.append(map(s))
            } else if rc == SQLITE_DONE {
                break
            } else {
                throw StoreError.sql(message())
            }
        }
        return out
    }

    private static func text(_ s: OpaquePointer, _ col: Int32) -> String {
        guard let c = sqlite3_column_text(s, col) else { return "" }
        return String(cString: c)
    }

    private static func unsigned(_ s: OpaquePointer, _ col: Int32) -> UInt64 {
        UInt64(max(0, sqlite3_column_int64(s, col)))
    }
}
