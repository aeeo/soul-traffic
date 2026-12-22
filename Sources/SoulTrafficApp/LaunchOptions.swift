import Foundation

struct LaunchOptions {
    var demo = false
    var show = false
    var snapshot: String?

    init(_ arguments: [String]) {
        demo = arguments.contains("--demo")
        show = arguments.contains("--show")
        if let i = arguments.firstIndex(of: "--snapshot"), i + 1 < arguments.count {
            snapshot = arguments[i + 1]
        }
    }
}
