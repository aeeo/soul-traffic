import Foundation
import SoulTrafficCore

// soul-traffic：只读 CLI。退出码：0 成功；1 没有数据；2 应用级采样不可用；64 用法错误。

let args = Array(CommandLine.arguments.dropFirst())
let wantJSON = args.contains("--json")

func option(_ name: String) -> String? {
    guard let i = args.firstIndex(of: name), i + 1 < args.count else { return nil }
    return args[i + 1]
}

func emit(_ object: [String: Any]) {
    var o = object
    o["version"] = SoulTraffic.reportVersion
    guard let data = try? JSONSerialization.data(withJSONObject: o, options: [.prettyPrinted, .sortedKeys]) else { return }
    FileHandle.standardOutput.write(data)
    FileHandle.standardOutput.write(Data("\n".utf8))
}

func iso(_ hour: Int?) -> String? {
    guard let hour else { return nil }
    return ISO8601DateFormatter().string(from: Date(timeIntervalSince1970: TimeInterval(hour)))
}

func startOfTodayHour() -> Int {
    Store.hourBucket(Calendar.current.startOfDay(for: Date()))
}

func fail(_ message: String, code: Int32) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(code)
}

func usage() -> Never {
    print("""
    soul-traffic \(SoulTraffic.version)
    用法：
      soul-traffic status [--json]                 版本、数据库与采集能力
      soul-traffic live [--seconds N] [--top N] [--json]   连续采样 N 秒（默认 3），列出前 N 个应用的平均速度
      soul-traffic today [--top N] [--json]        今天的整机与应用累计（来自 App 写入的历史）
      soul-traffic hours [--json]                  最近 24 小时的整机累计
      soul-traffic selftest [--json]               用临时数据库自检读写
    """)
    exit(0)
}

func openStore() -> Store {
    do { return try Store() } catch { fail("\(error)", code: 1) }
}

switch args.first ?? "help" {
case "status":
    var info: [String: Any] = [
        "name": SoulTraffic.identifier,
        "appVersion": SoulTraffic.version,
        "platform": "macos",
        "nettop": NettopRunner.isAvailable,
        "database": Store.defaultPath(),
        "databaseExists": FileManager.default.fileExists(atPath: Store.defaultPath()),
    ]
    if let store = try? Store(), let cov = try? store.coverage() {
        info["recordedHours"] = cov.hours
        if let first = iso(cov.first) { info["firstHour"] = first }
    }
    if wantJSON {
        emit(info)
    } else {
        print("soul-traffic \(SoulTraffic.version)")
        print("nettop：\(NettopRunner.isAvailable ? "可用" : "不可用")")
        print("数据库：\(Store.defaultPath())（\((info["databaseExists"] as? Bool) == true ? "已存在" : "尚未创建")）")
        if let h = info["recordedHours"] as? Int { print("已记录：\(h) 小时") }
    }

case "live":
    let seconds = min(max(Int(option("--seconds") ?? "") ?? 3, 1), 3600)
    let top = min(max(Int(option("--top") ?? "") ?? 10, 1), 200)
    let r = LiveProbe.run(seconds: seconds)
    if wantJSON {
        emit([
            "seconds": r.seconds,
            "appSamplingOK": r.appSamplingOK,
            "processesSeen": r.processesSeen,
            "total": ["down": r.total.down, "up": r.total.up],
            "apps": r.apps.prefix(top).map { ["id": $0.id, "name": $0.name, "down": $0.down, "up": $0.up] },
        ])
    } else {
        print("整机  ↓ \(Format.speed(r.total.down))   ↑ \(Format.speed(r.total.up))   （\(String(format: "%.1f", r.seconds)) 秒平均）")
        if !r.appSamplingOK { print("应用级采样不可用（nettop 失败）") }
        for a in r.apps.prefix(top) {
            print("  \(a.name)\t↓ \(Format.speed(a.down))\t↑ \(Format.speed(a.up))")
        }
    }
    if !r.appSamplingOK { exit(2) }

case "today":
    let top = min(max(Int(option("--top") ?? "") ?? 10, 1), 200)
    let store = openStore()
    let from = startOfTodayHour()
    let to = Store.hourBucket(Date()) + 3600
    do {
        let rows = try store.topApps(from: from, to: to, limit: top)
        let m = try store.machineTotal(from: from, to: to)
        if wantJSON {
            emit([
                "from": iso(from) ?? "",
                "machine": ["down": m.down, "up": m.up],
                "apps": rows.map { ["id": $0.id, "name": $0.name, "down": $0.down, "up": $0.up] },
            ])
        } else {
            print("今日整机  ↓ \(Format.size(Double(m.down)))   ↑ \(Format.size(Double(m.up)))")
            for r in rows { print("  \(r.name)\t↓ \(Format.size(Double(r.down)))\t↑ \(Format.size(Double(r.up)))") }
        }
        if rows.isEmpty && m.down == 0 && m.up == 0 { exit(1) }
    } catch {
        fail("\(error)", code: 1)
    }

case "hours":
    let store = openStore()
    let to = Store.hourBucket(Date()) + 3600
    do {
        let rows = try store.hours(from: to - 24 * 3600, to: to)
        if wantJSON {
            emit(["hours": rows.map { ["hour": iso($0.hour) ?? "", "down": $0.down, "up": $0.up] }])
        } else {
            for r in rows { print("\(iso(r.hour) ?? "")  ↓ \(Format.size(Double(r.down)))  ↑ \(Format.size(Double(r.up)))") }
        }
        if rows.isEmpty { exit(1) }
    } catch {
        fail("\(error)", code: 1)
    }

case "selftest":
    let tmp = NSTemporaryDirectory() + "soul-traffic-selftest-\(getpid()).sqlite"
    defer { try? FileManager.default.removeItem(atPath: tmp) }
    var checks: [[String: Any]] = []
    func check(_ id: String, _ ok: Bool, _ detail: String = "") { checks.append(["id": id, "ok": ok, "detail": detail]) }
    do {
        let s = try Store(path: tmp)
        let h = Store.hourBucket(Date())
        try s.add(hour: h, apps: [("/Applications/A.app", "A", 100, 10), ("proc:b", "b", 5, 1)], machine: (105, 11))
        try s.add(hour: h, apps: [("/Applications/A.app", "A", 50, 5)], machine: (50, 5))
        let top = try s.topApps(from: h, to: h + 3600, limit: 5)
        check("store-upsert-sums", top.first?.down == 150 && top.first?.up == 15, "\(top)")
        check("store-order", top.map { $0.name } == ["A", "b"])
        let m = try s.machineTotal(from: h, to: h + 3600)
        check("machine-total", m.down == 155 && m.up == 16)
        try s.purge(before: h + 3600)
        check("purge", try s.topApps(from: h, to: h + 3600, limit: 5).isEmpty)
    } catch {
        check("store", false, "\(error)")
    }
    let parsed = NettopParser.parse(",bytes_in,bytes_out,\nlaunchd.1,0,0,\nmDNSResponder.652,77586,50794,\n")
    check("nettop-parse", parsed.count == 2 && parsed[1].pid == 652 && parsed[1].bytesIn == 77586)
    check("wrap-delta", InterfaceMeter.delta(5, UInt32.max - 4) == 10)
    let ok = checks.allSatisfy { ($0["ok"] as? Bool) == true }
    if wantJSON {
        emit(["ok": ok, "checks": checks])
    } else {
        for c in checks { print("\((c["ok"] as? Bool) == true ? "ok  " : "FAIL") \(c["id"] ?? "") \(c["detail"] ?? "")") }
    }
    exit(ok ? 0 : 1)

case "--version", "version":
    print(SoulTraffic.version)

default:
    usage()
}
