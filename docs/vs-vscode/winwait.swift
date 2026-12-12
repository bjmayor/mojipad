// winwait <pid-regex-file> : prints the CGWindowID and elapsed ms when a window of any pid in argv appears.
import Foundation
import CoreGraphics
let pids = Set(CommandLine.arguments.dropFirst().compactMap { Int32($0) })
let t0 = Date()
while Date().timeIntervalSince(t0) < 120 {
    if let list = CGWindowListCopyWindowInfo([.optionAll], kCGNullWindowID) as? [[String: Any]] {
        for w in list {
            if let pid = w[kCGWindowOwnerPID as String] as? Int32, pids.contains(pid),
               let layer = w[kCGWindowLayer as String] as? Int, layer == 0,
               let b = w[kCGWindowBounds as String] as? [String: Any], let h = b["Height"] as? Double, h > 200 {
                print(w[kCGWindowNumber as String] as? Int ?? 0)
                exit(0)
            }
        }
    }
    usleep(5000)
}
print("timeout"); exit(1)
