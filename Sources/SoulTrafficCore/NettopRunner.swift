import Foundation
import Darwin

/// 跑一次 nettop，取各进程的累计收发字节。
///
/// 已实测：用户权限（不用 sudo）可用；在受限沙箱里会报 `NStatManagerCreate failed`，
/// 此时返回 nil，由调用方记为「应用级采样不可用」，不要当成零流量。
///
/// 2026-12-01 与 12-02 在作者的机器上还观察到：nettop 连一个字节都不输出、也不退出（全部进程、仅 TCP、
/// 仅 UDP、不加 -P、两个采样点，十几秒内都是这样）。此时超时后先终止，再过 1 秒还不退出就 SIGKILL，
/// 保证读管道这一步一定能返回；返回 nil，由调用方退化。
public enum NettopRunner {
    public static let path = "/usr/bin/nettop"

    public static var isAvailable: Bool {
        FileManager.default.isExecutableFile(atPath: path)
    }

    public static func sample(timeout: TimeInterval = 4) -> [NettopRow]? {
        guard isAvailable else { return nil }
        let process = Process()
        process.executableURL = URL(fileURLWithPath: path)
        process.arguments = ["-P", "-L", "1", "-J", "bytes_in,bytes_out", "-x"]
        let out = Pipe()
        process.standardOutput = out
        process.standardError = FileHandle.nullDevice
        process.standardInput = FileHandle.nullDevice
        do {
            try process.run()
        } catch {
            return nil
        }
        let pid = process.processIdentifier
        let soft = DispatchWorkItem { if process.isRunning { process.terminate() } }
        let hard = DispatchWorkItem { if process.isRunning { kill(pid, SIGKILL) } }
        let queue = DispatchQueue.global(qos: .utility)
        queue.asyncAfter(deadline: .now() + timeout, execute: soft)
        queue.asyncAfter(deadline: .now() + timeout + 1, execute: hard)
        let data = out.fileHandleForReading.readDataToEndOfFile()
        process.waitUntilExit()
        soft.cancel()
        hard.cancel()
        guard process.terminationStatus == 0 else { return nil }
        return NettopParser.parse(String(decoding: data, as: UTF8.self))
    }
}
