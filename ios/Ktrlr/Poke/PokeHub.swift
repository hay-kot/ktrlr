#if DEBUG
import KtrlrCore
import Foundation

/// The poke build's hub: the TCP bridge of scripts/ios-poke, in debug builds only. The app enters it when it is launched with
/// KTRLR_POKE_DAEMON and KTRLR_POKE_CORE (host:port). When it is set it wins over a saved device.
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
            Hub.overTcp(daemonAddr: endpoints.daemon, coreAddr: endpoints.core, cachePath: HubCache.path(for: endpoints.daemon), listener: listener)
        }
    }
}
#endif
