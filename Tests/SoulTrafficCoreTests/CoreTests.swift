import XCTest
@testable import SoulTrafficCore

final class NettopParserTests: XCTestCase {
    func testParsesRealShape() {
        let text = ",bytes_in,bytes_out,\nlaunchd.1,0,0,\nmDNSResponder.652,77586,50794,\nToDesk_Service.823,28736,51943,\n"
        let rows = NettopParser.parse(text)
        XCTAssertEqual(rows.count, 3)
        XCTAssertEqual(rows[1], NettopRow(name: "mDNSResponder", pid: 652, bytesIn: 77586, bytesOut: 50794))
        XCTAssertEqual(rows[2].name, "ToDesk_Service")
    }

    func testNameWithDotAndComma() {
        let rows = NettopParser.parse("Google Chrome H.helper.4242,10,20,\nweird,name.77,5,6,\n")
        XCTAssertEqual(rows[0].name, "Google Chrome H.helper")
        XCTAssertEqual(rows[0].pid, 4242)
        XCTAssertEqual(rows[1].name, "weird,name")
        XCTAssertEqual(rows[1].bytesOut, 6)
    }

    func testSkipsGarbage() {
        XCTAssertTrue(NettopParser.parse("nettop: NStatManagerCreate failed\n").isEmpty)
        XCTAssertTrue(NettopParser.parse("").isEmpty)
    }
}

final class DeltaTrackerTests: XCTestCase {
    func row(_ pid: Int32, _ i: UInt64, _ o: UInt64) -> NettopRow {
        NettopRow(name: "p", pid: pid, bytesIn: i, bytesOut: o)
    }

    func testFirstSightingOnlyBaselines() {
        let t = ProcessDeltaTracker()
        let t0 = Date()
        XCTAssertTrue(t.advance([row(1, 1000, 500)], now: t0).isEmpty)
        let d = t.advance([row(1, 1300, 520)], now: t0 + 1)
        XCTAssertEqual(d, [ProcessDelta(pid: 1, name: "p", down: 300, up: 20)])
    }

    func testRegressionNeitherNegativeNorWhole() {
        let t = ProcessDeltaTracker()
        let t0 = Date()
        _ = t.advance([row(1, 1000, 1000)], now: t0)
        XCTAssertTrue(t.advance([row(1, 10, 10)], now: t0 + 1).isEmpty)
        XCTAssertEqual(t.advance([row(1, 40, 10)], now: t0 + 2).first?.down, 30)
    }

    func testBaselineEviction() {
        let t = ProcessDeltaTracker(keepSeconds: 10)
        let t0 = Date()
        _ = t.advance([row(1, 100, 0)], now: t0)
        _ = t.advance([row(2, 1, 1)], now: t0 + 30)
        XCTAssertTrue(t.advance([row(1, 500, 0)], now: t0 + 31).isEmpty)
    }
}

final class ZeroBaselineTests: XCTestCase {
    func row(_ pid: Int32, _ i: UInt64, _ o: UInt64) -> NettopRow {
        NettopRow(name: "p", pid: pid, bytesIn: i, bytesOut: o)
    }

    func testNewProcessCountedFullyOnFirstSighting() {
        let t = ProcessDeltaTracker()
        let t0 = Date()
        let started: (Int32) -> Date? = { _ in t0 + 0.5 }
        let d = t.advance([row(7, 400, 40)], now: t0 + 1, startTime: started, since: t0)
        XCTAssertEqual(d, [ProcessDelta(pid: 7, name: "p", down: 400, up: 40)])
        XCTAssertTrue(t.advance([row(7, 400, 40)], now: t0 + 2, startTime: started, since: t0).isEmpty)
        XCTAssertEqual(t.advance([row(7, 500, 40)], now: t0 + 3, startTime: started, since: t0).first?.down, 100)
    }

    func testOldProcessStillOnlyBaselines() {
        let t = ProcessDeltaTracker()
        let t0 = Date()
        XCTAssertTrue(t.advance([row(9, 400, 40)], now: t0 + 1, startTime: { _ in t0 - 100 }, since: t0).isEmpty)
    }

    func testNotCountedTwiceAfterBaselineEviction() {
        let t = ProcessDeltaTracker(keepSeconds: 10)
        let t0 = Date()
        let started: (Int32) -> Date? = { _ in t0 + 0.5 }
        _ = t.advance([row(7, 400, 40)], now: t0 + 1, startTime: started, since: t0)
        _ = t.advance([row(8, 1, 1)], now: t0 + 30, startTime: started, since: t0)
        XCTAssertTrue(t.advance([row(7, 450, 40)], now: t0 + 31, startTime: started, since: t0).isEmpty)
    }

    func testNotCountedTwiceTwoHoursAfterEviction() {
        let t = ProcessDeltaTracker(keepSeconds: 10)
        let t0 = Date()
        let started: (Int32) -> Date? = { _ in t0 + 0.5 }
        _ = t.advance([row(7, 400, 40)], now: t0 + 1, startTime: started, since: t0)
        // 其他进程一直在被采到，进程 7 缺席两个多小时；基线早被淘汰，「已计过」记录仍在。
        _ = t.advance([row(8, 1, 1)], now: t0 + 7300, startTime: started, since: t0)
        // 再次出现：基线已没有，但不能把累计值整段再计一次。
        XCTAssertTrue(t.advance([row(7, 450, 40)], now: t0 + 7301, startTime: started, since: t0).isEmpty)
    }

    func testNotCountedTwiceEvenAfterManyOtherProcesses() {
        let t = ProcessDeltaTracker(keepSeconds: 10)
        let t0 = Date()
        let started: (Int32) -> Date? = { _ in t0 + 0.5 }
        _ = t.advance([row(7, 400, 40)], now: t0 + 1, startTime: started, since: t0)
        // 之后出现远多于任何固定上限的其他新进程；进程 7 本身仍活着，只是暂时没被采到。
        let many = (1000..<7000).map { row(Int32($0), 5, 5) }
        _ = t.advance(many, now: t0 + 7300, startTime: started, since: t0)
        XCTAssertTrue(t.advance([row(7, 450, 40)], now: t0 + 7301, startTime: started, since: t0).isEmpty)
    }

    func testTransientNilStartTimeDoesNotCauseRecount() {
        let t = ProcessDeltaTracker(keepSeconds: 10)
        let t0 = Date()
        var readable = true
        let started: (Int32) -> Date? = { _ in readable ? t0 + 0.5 : nil }
        _ = t.advance([row(7, 400, 40)], now: t0 + 1, startTime: started, since: t0)
        // 基线过期之后，进程 7 一次采样里启动时间暂时读不到：这是另一个身份（start 为 0），不是「已退出」。
        readable = false
        _ = t.advance([row(7, 420, 40)], now: t0 + 7300, startTime: started, since: t0)
        // 随后又读到同一个启动时间：同一个进程，不能把累计值整段再计一次。
        readable = true
        XCTAssertTrue(t.advance([row(7, 450, 40)], now: t0 + 7301, startTime: started, since: t0).isEmpty)
    }

    func testNameChangeAndBackDoesNotRecount() {
        let t = ProcessDeltaTracker(keepSeconds: 1)
        let t0 = Date()
        let started: (Int32) -> Date? = { _ in t0 + 0.5 }
        func named(_ n: String, _ i: UInt64) -> NettopRow { NettopRow(name: n, pid: 7, bytesIn: i, bytesOut: 0) }
        // 同一个 PID、同一个启动时间：进程 exec 之后名称从 A 变成 B 再变回 A，只有第一次是整段计入。
        XCTAssertEqual(t.advance([named("A", 100)], now: t0 + 1, startTime: started, since: t0).first?.down, 100)
        XCTAssertTrue(t.advance([named("B", 200)], now: t0 + 3, startTime: started, since: t0).isEmpty)
        XCTAssertTrue(t.advance([named("A", 300)], now: t0 + 6, startTime: started, since: t0).isEmpty)
    }

    func testPidReuseWithSameNameIsANewProcess() {
        let t = ProcessDeltaTracker()
        let t0 = Date()
        var start = t0 + 0.5
        let started: (Int32) -> Date? = { _ in start }
        _ = t.advance([row(7, 1000, 100)], now: t0 + 1, startTime: started, since: t0)
        // 旧进程退出，同一个 PID 被同名新进程复用：新进程自己的 300 字节整段计入，不与旧基线做差。
        start = t0 + 5
        let d = t.advance([row(7, 300, 0)], now: t0 + 6, startTime: started, since: t0)
        XCTAssertEqual(d, [ProcessDelta(pid: 7, name: "p", down: 300, up: 0)])
    }
}

final class ResolverAndFormatTests: XCTestCase {
    func testOutermostApp() {
        let id = AppResolver.fromPath(
            "/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Framework.framework/Helpers/Google Chrome Helper.app/Contents/MacOS/Google Chrome Helper",
            fallbackName: "Google Chrome H"
        )
        XCTAssertEqual(id.id, "/Applications/Google Chrome.app")
        XCTAssertEqual(id.name, "Google Chrome")
    }

    func testPlainProcess() {
        let id = AppResolver.fromPath("/usr/sbin/mDNSResponder", fallbackName: "mDNSResponder")
        XCTAssertEqual(id.id, "proc:mDNSResponder")
        XCTAssertNil(id.bundlePath)
    }

    func testSpeedFormat() {
        XCTAssertEqual(Format.speed(2_310_000), "2.3 MB/s")
        XCTAssertEqual(Format.speed(186_000), "186 KB/s")
        XCTAssertEqual(Format.speed(12), "12 B/s")
        XCTAssertEqual(Format.speed(2_310_000, unit: .bits), "18.5 Mbps")
        XCTAssertEqual(Format.size(1_430_000_000), "1.43 GB")
    }

    func testCounterWrap() {
        XCTAssertEqual(InterfaceMeter.delta(5, UInt32.max - 4), 10)
        XCTAssertEqual(InterfaceMeter.delta(100, 40), 60)
    }
}

final class StoreTests: XCTestCase {
    func testUpsertAndRank() throws {
        let s = try Store(path: ":memory:")
        let h = 1_800_000_000 - 1_800_000_000 % 3600
        try s.add(hour: h, apps: [("a", "A", 100, 10), ("b", "B", 5, 1)], machine: (105, 11))
        try s.add(hour: h, apps: [("a", "A", 50, 5)], machine: (50, 5))
        let top = try s.topApps(from: h, to: h + 3600, limit: 5)
        XCTAssertEqual(top.map { $0.id }, ["a", "b"])
        XCTAssertEqual(top[0].down, 150)
        let m = try s.machineTotal(from: h, to: h + 3600)
        XCTAssertEqual(m.down, 155)
        XCTAssertEqual(try s.hours(from: h, to: h + 3600).count, 1)
    }

    func testPurgeAndCoverage() throws {
        let s = try Store(path: ":memory:")
        try s.add(hour: 3600, apps: [("a", "A", 1, 1)], machine: (1, 1))
        try s.add(hour: 7200, apps: [("a", "A", 1, 1)], machine: (1, 1))
        try s.purge(before: 7200)
        let cov = try s.coverage()
        XCTAssertEqual(cov.hours, 1)
        XCTAssertEqual(cov.first, 7200)
    }
}

final class ReviewFixTests: XCTestCase {
    func testResetCounterIsNotInflated() {
        let limit: UInt64 = 2_500_000_000
        XCTAssertEqual(InterfaceMeter.delta(0, 1000, limit: limit), 0)
        XCTAssertEqual(InterfaceMeter.delta(5, UInt32.max - 4, limit: limit), 10)
        XCTAssertEqual(InterfaceMeter.delta(100, 40, limit: limit), 60)
    }

    func testPortableIDHidesUserName() {
        let id = AppResolver.fromPath("/Users/tester/Applications/Foo.app/Contents/MacOS/Foo", fallbackName: "Foo")
        XCTAssertEqual(id.id, "~/Applications/Foo.app")
        XCTAssertEqual(id.bundlePath, "/Users/tester/Applications/Foo.app")
        let sys = AppResolver.fromPath("/Applications/Safari.app/Contents/MacOS/Safari", fallbackName: "Safari")
        XCTAssertEqual(sys.id, "/Applications/Safari.app")
        let icon = AppResolver.iconPath(forID: "~/Applications/Foo.app")
        XCTAssertNotNil(icon)
        XCTAssertFalse(icon?.hasPrefix("~") ?? true)
        XCTAssertNil(AppResolver.iconPath(forID: "proc:mDNSResponder"))
    }

    func testTopAppsOrdersByRequestedColumn() throws {
        let s = try Store(path: ":memory:")
        let h = 3600
        var apps: [(id: String, name: String, down: UInt64, up: UInt64)] = []
        for i in 0..<20 { apps.append((id: "d\(i)", name: "D\(i)", down: 100, up: 0)) }
        apps.append((id: "u", name: "U", down: 0, up: 99))
        try s.add(hour: h, apps: apps, machine: (down: 2000, up: 99))
        XCTAssertEqual(try s.topApps(from: h, to: h + 3600, limit: 1, order: .up).first?.id, "u")
        XCTAssertNotEqual(try s.topApps(from: h, to: h + 3600, limit: 1, order: .total).first?.id, "u")
        XCTAssertEqual(try s.topApps(from: h, to: h + 3600, limit: 0, order: .down).count, 1)
        XCTAssertEqual(try s.topApps(from: h, to: h + 3600, limit: -5, order: .down).count, 1)
    }

    func testTodayMergeAddsPendingAndIgnoresOtherDays() {
        let db = [UsageRow(id: "a", name: "A", down: 100, up: 10)]
        let pend = [
            UsageBatch(hour: 7200, apps: [UsageRow(id: "a", name: "A", down: 5, up: 1), UsageRow(id: "b", name: "B", down: 1, up: 50)], machineDown: 6, machineUp: 51),
            UsageBatch(hour: 999_999_999, apps: [UsageRow(id: "z", name: "Z", down: 1, up: 1)], machineDown: 1, machineUp: 1),
        ]
        let m = TodayUsage.merge(
            dbApps: db, dbMachine: (down: 100, up: 10), dbHours: [HourRow(hour: 3600, down: 100, up: 10)],
            pending: pend, from: 3600, to: 10800)
        XCTAssertEqual(m.apps.first(where: { $0.id == "a" })?.down, 105)
        XCTAssertNotNil(m.apps.first(where: { $0.id == "b" }))
        XCTAssertNil(m.apps.first(where: { $0.id == "z" }))
        XCTAssertEqual(m.machineDown, 106)
        XCTAssertEqual(m.machineUp, 61)
        XCTAssertEqual(m.hours[3600], 110)
        XCTAssertEqual(m.hours[7200], 57)
    }
}
