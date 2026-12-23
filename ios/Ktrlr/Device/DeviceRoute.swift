import Foundation
import KtrlrCore

/// When a route is used. The Rust core decides with these (`choose_route`); the phone only stores and shows them.
enum DeviceRouteRule: Codable, Equatable {
    /// On a Wi-Fi network with one of these names.
    case onWifi([String])
    /// On any network that no Wi-Fi rule of the device names.
    case anyOtherNetwork
    /// Never picked by the app.
    case never

    var core: RouteRule {
        switch self {
        case .onWifi(let names): .onWifi(ssids: names)
        case .anyOtherNetwork: .anyOtherNetwork
        case .never: .never
        }
    }

    /// One line for a list row.
    var summary: String {
        switch self {
        case .onWifi(let names): names.isEmpty ? "On Wi-Fi named (no name yet)" : "On Wi-Fi named \(names.joined(separator: ", "))"
        case .anyOtherNetwork: "Automatically"
        case .never: "Never automatically"
        }
    }
}

/// One address of a device. The device's order of routes is the order they are tried in.
struct DeviceRoute: Codable, Equatable, Identifiable {
    var id = UUID()
    /// What the person calls it ("Home Wi-Fi", "Tailscale"). Empty shows the host.
    var name = ""
    var host: String
    var port: UInt16 = 22
    /// The login on this address when it differs from the device's.
    var user: String?
    var rule = DeviceRouteRule.anyOtherNetwork

    var title: String { name.isEmpty ? host : name }

    func core() -> Route {
        Route(host: host, port: port, user: user, rule: rule.core)
    }

    func address(defaultUser: String) -> String {
        let login = user ?? defaultUser
        return port == 22 ? "\(login)@\(host)" : "\(login)@\(host):\(port)"
    }
}

/// A rule as the person edits it: a kind and the Wi-Fi names as one comma separated line.
struct RuleDraft: Equatable {
    enum Kind: String, CaseIterable, Identifiable {
        case wifi = "On Wi-Fi named"
        case anyOther = "Automatically"
        case never = "Never automatically"
        var id: String { rawValue }

        /// The rules the person can pick. The app cannot read the Wi-Fi name yet, so the Wi-Fi rule shows only on an address that
        /// already has it.
        static func offered(for current: Kind) -> [Kind] {
            allCases.filter { $0 != .wifi || current == .wifi }
        }
    }

    var kind = Kind.anyOther
    var namesText = ""

    init(kind: Kind = .anyOther, namesText: String = "") {
        self.kind = kind
        self.namesText = namesText
    }

    init(_ rule: DeviceRouteRule) {
        switch rule {
        case .onWifi(let names): self.init(kind: .wifi, namesText: names.joined(separator: ", "))
        case .anyOtherNetwork: self.init(kind: .anyOther)
        case .never: self.init(kind: .never)
        }
    }

    static let wifiNameNote = "Reading the Wi-Fi name needs a permission this build does not have yet. Until then every route that may fit is tried in order."

    /// When the app uses an address with this rule, for the footer of its section.
    var explanation: String {
        switch kind {
        case .wifi:
            let list = names.isEmpty ? "the names you enter" : names.joined(separator: " or ")
            return "Used on Wi-Fi named \(list). Separate names with commas. Names are case-sensitive."
        case .anyOther: return "Tried on its own, in the order of the list."
        case .never: return "Never picked automatically. The app keeps it but does not dial it on its own."
        }
    }

    var names: [String] {
        namesText.split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
    }

    /// A Wi-Fi rule needs at least one name.
    var rule: DeviceRouteRule? {
        switch kind {
        case .wifi: names.isEmpty ? nil : .onWifi(names)
        case .anyOther: .anyOtherNetwork
        case .never: .never
        }
    }
}

/// A route as the person edits it, with the port as text.
struct RouteDraft: Equatable {
    var name = ""
    var host = ""
    var portText = "22"
    var user = ""
    var rule = RuleDraft()

    init() {}

    init(_ route: DeviceRoute) {
        name = route.name
        host = route.host
        portText = String(route.port)
        user = route.user ?? ""
        rule = RuleDraft(route.rule)
    }

    var port: UInt16? {
        UInt16(portText.trimmingCharacters(in: .whitespaces)).flatMap { $0 > 0 ? $0 : nil }
    }

    /// The route, or nil while the host, the port or the rule is not usable. `id` keeps an edited route's identity.
    func route(id: UUID = UUID()) -> DeviceRoute? {
        let host = host.trimmingCharacters(in: .whitespacesAndNewlines)
        let login = user.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !host.isEmpty, let port, let rule = rule.rule else { return nil }
        return DeviceRoute(id: id, name: name.trimmingCharacters(in: .whitespacesAndNewlines), host: host, port: port, user: login.isEmpty ? nil : login, rule: rule)
    }
}
