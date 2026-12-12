import Foundation
import KtrlrCore
import NetworkExtension

/// Reads the name of the Wi-Fi network the phone is on. Nil when it cannot be read.
protocol WifiNameProvider: Sendable {
    func currentName() async -> String?
}

/// The name through `NEHotspotNetwork.fetchCurrent`. iOS answers it only to an app with the Access Wi-Fi Information entitlement and
/// location permission. The app has neither yet (they need the developer account), so today this returns nil and the core tries
/// the routes that may fit in order with a short timeout instead.
struct HotspotWifiName: WifiNameProvider {
    func currentName() async -> String? {
        await NEHotspotNetwork.fetchCurrent()?.ssid
    }
}

/// A network the person set for testing, since the simulator has no Wi-Fi.
enum DebugNetwork: Equatable {
    case wifi(ssid: String?)
    case cellular
    case wired
    case offline

    /// KTRLR_DEBUG_SSID names the Wi-Fi. KTRLR_DEBUG_NETWORK is one of wifi (name unknown), cellular, wired, offline.
    static func environment(_ env: [String: String] = ProcessInfo.processInfo.environment) -> DebugNetwork? {
        if let ssid = env["KTRLR_DEBUG_SSID"], !ssid.isEmpty { return .wifi(ssid: ssid) }
        switch env["KTRLR_DEBUG_NETWORK"] {
        case "wifi": return .wifi(ssid: nil)
        case "cellular": return .cellular
        case "wired": return .wired
        case "offline": return .offline
        default: return nil
        }
    }
}

/// What the routes are chosen against: the path kind from the monitor, the Wi-Fi name from the provider, or a debug override.
@MainActor @Observable
final class NetworkContext {
    private let wifiName: WifiNameProvider
    /// Wins over the real network. Debug builds only ever set it.
    var override: DebugNetwork?

    init(wifiName: WifiNameProvider = HotspotWifiName(), override: DebugNetwork? = nil) {
        self.wifiName = wifiName
        self.override = override
    }

    /// The debug launch hooks, or nothing in a release build.
    static func standard() -> NetworkContext {
        #if DEBUG
        NetworkContext(override: DebugNetwork.environment())
        #else
        NetworkContext()
        #endif
    }

    /// The network for the core. Before the monitor has reported, the phone is assumed to be on a Wi-Fi of unknown name, which makes
    /// the core try every route that may fit.
    func network(for kind: PathKind?) async -> NetworkKind {
        if let override {
            switch override {
            case .wifi(let ssid): return .wifi(ssid: ssid)
            case .cellular: return .cellular
            case .wired: return .wired
            case .offline: return .offline
            }
        }
        switch kind ?? .wifi {
        case .wifi: return .wifi(ssid: await wifiName.currentName())
        case .cellular: return .cellular
        case .wired: return .wired
        case .offline: return .offline
        }
    }
}
