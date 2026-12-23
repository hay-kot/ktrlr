import Foundation

/// Which of Apple's push services this build's device token belongs to.
enum PushEnvironment: String, Sendable {
    case sandbox, production

    /// Read from the provisioning profile that signed the build. Nil when that profile has no push entitlement, as with a free
    /// team, so the build cannot get notifications. The App Store strips the profile, and the Simulator never has one.
    static func of(profile: Data?, simulator: Bool) -> PushEnvironment? {
        guard let profile else { return simulator ? .sandbox : .production }
        // The profile is a signed envelope with the property list in the clear inside it.
        guard let start = profile.range(of: Data("<?xml".utf8)), let end = profile.range(of: Data("</plist>".utf8), in: start.lowerBound..<profile.endIndex),
              let plist = try? PropertyListSerialization.propertyList(from: profile[start.lowerBound..<end.upperBound], format: nil) as? [String: Any],
              let entitlements = plist["Entitlements"] as? [String: Any]
        else { return nil }
        switch entitlements["aps-environment"] as? String {
        case "development": return .sandbox
        case "production": return .production
        default: return nil
        }
    }

    static var current: PushEnvironment? {
        #if targetEnvironment(simulator)
        let simulator = true
        #else
        let simulator = false
        #endif
        let profile = Bundle.main.url(forResource: "embedded", withExtension: "mobileprovision").flatMap { try? Data(contentsOf: $0) }
        return of(profile: profile, simulator: simulator)
    }
}
