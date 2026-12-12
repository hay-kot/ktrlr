#if DEBUG
import KtrlrCore
import Foundation

/// The poke build's hub: the TCP bridge of scripts/ios-poke, in debug builds only. The app enters it when it is launched with
/// KTRLR_POKE_DAEMON and KTRLR_POKE_CORE (host:port). The ssh hub replaces it.
enum Poke {
    struct Endpoints {
        let daemon: String
        let core: String
    }

    static var endpoints: Endpoints? {
        let env = ProcessInfo.processInfo.environment
        guard let daemon = env["KTRLR_POKE_DAEMON"], let core = env["KTRLR_POKE_CORE"] else { return nil }
        return Endpoints(daemon: daemon, core: core)
    }

    static var factory: HubStore.Factory? {
        guard let endpoints else { return nil }
        return { listener in
            Hub.overTcp(daemonAddr: endpoints.daemon, coreAddr: endpoints.core, cachePath: cachePath(for: endpoints.daemon), listener: listener)
        }
    }

    /// One cache file per bridge, in the caches folder with complete file protection.
    private static func cachePath(for daemon: String) -> String? {
        guard let caches = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first else { return nil }
        let folder = caches.appendingPathComponent("hub", isDirectory: true)
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true, attributes: [.protectionKey: FileProtectionType.complete])
        let name = daemon.map { $0.isLetter || $0.isNumber ? String($0) : "-" }.joined()
        return folder.appendingPathComponent("snapshot-\(name).json").path
    }
}
#endif
