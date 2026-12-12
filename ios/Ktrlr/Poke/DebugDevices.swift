#if DEBUG
import Foundation

/// Debug launch hooks for the UI tests, so a run starts from a known set of devices and never touches the person's own.
/// KTRLR_RESET_DEVICES=1 starts with none, and KTRLR_SEED_DEVICES (a JSON array of devices) starts with those.
enum DebugDevices {
    /// A devices file the app uses instead of the standard one, or nil when no hook is set.
    static func prepare() -> URL? {
        let env = ProcessInfo.processInfo.environment
        guard env["KTRLR_RESET_DEVICES"] == "1" || env["KTRLR_SEED_DEVICES"] != nil else { return nil }
        let url = DeviceStore.standardURL.deletingLastPathComponent().appendingPathComponent("devices-debug.json")
        try? FileManager.default.removeItem(at: url)
        if let seed = env["KTRLR_SEED_DEVICES"] {
            try? FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            try? Data(seed.utf8).write(to: url)
        }
        return url
    }
}
#endif
