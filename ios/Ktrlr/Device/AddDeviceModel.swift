import KtrlrCore
import SwiftUI

/// The part of a hub that Add a device drives: connect, trust a key, disconnect. The UniFFI `Hub` is one; tests use a fake.
protocol DeviceProbe: AnyObject, Sendable {
    func connect() async -> ConnectOutcome
    func pinHostKey(openssh: String)
    func disconnect() async
}

extension Hub: DeviceProbe {}

/// The Add a device flow: the form, one connect attempt at a time, and what became of it. Nothing is saved until the hub lets the
/// phone in, so a cancelled or failed flow leaves no device and no pin behind.
@MainActor @Observable
final class AddDeviceModel {
    struct TrustOffer: Equatable, Identifiable {
        let hostKey: HostKey
        let kex: String
        let postQuantum: Bool
        var id: String { hostKey.sha256 }
    }

    enum Phase: Equatable {
        case editing
        case connecting
        /// First use: the person decides whether this host key is the hub's.
        case trust(TrustOffer)
        /// Blocking: the hub offers another key than the one trusted.
        case changed(pinned: String, offered: HostKey)
        case failed(Failure)
        case added
    }

    enum Failure: Equatable {
        case keyRefused
        case message(String)
    }

    /// Where the person is while nothing is asked of them: the three ways in, the camera, the form, or a code that was read.
    enum Step: Equatable {
        case ways
        case scan
        case form
        case code
    }

    /// How a pairing code reached the app. Only the app's own camera proves that the person had a code in front of them: any web
    /// page or message can hold a link, and a code read by the Camera app arrives as one too.
    enum CodeSource {
        case scanned
        case pasted
        case link

        var keyNote: String {
            switch self {
            case .scanned: "Same key as in the code you scanned."
            case .pasted: "This key is from the link you pasted."
            case .link: "This key is from a link that opened Ktrlr. Go on only if the link or code came from your own hub."
            }
        }

        /// Whether the sheet asks the person to compare the fingerprint with the hub's own.
        var needsCheck: Bool { self != .scanned }
    }

    /// What a pairing code said about the hub, shown before the first connect.
    struct CodeOffer: Equatable {
        let source: CodeSource
        let name: String
        let host: String
        let fingerprint: String
        let algorithm: String
    }

    /// The one content the sheet shows.
    enum Screen: Equatable {
        case ways
        case scan
        case form
        case code(CodeOffer)
        case trust(TrustOffer)
        case key
        case changed(pinned: String, offered: HostKey)
    }

    var name = ""
    var host = ""
    var portText = "22"
    var user = ""
    /// The rule of the first address, asked only with a second one. Alone it is used on every network.
    var primaryRule = RuleDraft(kind: .anyOther)
    var primaryRouteName = ""
    /// A second address of the same hub (a Tailscale name next to a home LAN one), or nil for none.
    var second: RouteDraft?
    private(set) var phase = Phase.editing { didSet { settle() } }
    private(set) var step = Step.ways { didSet { settle() } }
    /// Stays as it is while a connect runs, so the button that started it shows the wait.
    private(set) var screen = Screen.ways
    private(set) var lastAdded: Device?
    /// Why the last scanned or pasted pairing code was not used.
    private(set) var codeError: String?

    let keys: KeyStore
    private let makeProbe: (DeviceConfig) -> DeviceProbe
    private let commit: (Device) throws -> Void
    private var probe: DeviceProbe?
    private var pinned: String?
    private var target = ""
    /// The host key a pairing code named, and the hosts it named it for.
    private var codeKey: String?
    private var codeHosts: Set<String> = []
    private var codeSource = CodeSource.link

    init(keys: KeyStore, makeProbe: @escaping (DeviceConfig) -> DeviceProbe, commit: @escaping (Device) throws -> Void) {
        self.keys = keys
        self.makeProbe = makeProbe
        self.commit = commit
    }

    var port: UInt16? {
        UInt16(portText.trimmingCharacters(in: .whitespaces)).flatMap { $0 > 0 ? $0 : nil }
    }

    var canConnect: Bool {
        !user.trimmed.isEmpty && routes != nil && phase != .connecting
    }

    /// Fills the form from a pairing code the desktop showed. The code's host key is pinned for the addresses it names, so
    /// connecting to them asks for no trust. A code that does not read leaves the form as it was. A code is not taken while a
    /// connect runs: that attempt would save its device under the new code's form.
    func apply(code: String, from source: CodeSource) {
        guard phase != .connecting else { return }
        do {
            let pairing = try decodePairing(code: code)
            // The form holds two addresses; a code with more keeps its LAN host and its first extra.
            let filled = routesFromPairing(pairing: pairing, homeWifi: nil).prefix(2)
            guard let first = filled.first else { return }
            name = pairing.name
            user = pairing.user
            host = first.route.host
            portText = String(first.route.port)
            primaryRouteName = first.name
            primaryRule = RuleDraft(kind: .anyOther)
            second = filled.dropFirst().first.map { extra in
                var draft = RouteDraft()
                draft.name = extra.name
                draft.host = extra.route.host
                draft.portText = String(extra.route.port)
                draft.rule = RuleDraft(kind: .anyOther)
                return draft
            }
            codeKey = pairing.hostKey
            codeHosts = Set(filled.map(\.route.host))
            codeSource = source
            codeError = nil
            probe = nil
            pinned = nil
            target = ""
            phase = .editing
            step = .code
        } catch {
            codeError = error.plainText
            if phase == .editing { step = .ways }
        }
    }

    func show(_ step: Step) {
        // The person turned the code's key down, so a form opened by hand after it must not carry the code's pin.
        if case .code = screen, step == .ways { forgetCode() }
        if case .failed = phase { phase = .editing }
        self.step = step
    }

    /// The title bar's back: from this iPhone's key to the form, where a wrong user can be put right, else to the ways in.
    func back() {
        if case .key = screen { backToForm() } else { show(.ways) }
    }

    private func forgetCode() {
        name = ""
        user = ""
        host = ""
        portText = "22"
        primaryRouteName = ""
        primaryRule = RuleDraft(kind: .anyOther)
        second = nil
        codeKey = nil
        codeHosts = []
    }

    private var codeOffer: CodeOffer? {
        guard let codePin, let fingerprint = codeFingerprint else { return nil }
        return CodeOffer(source: codeSource, name: displayName, host: host.trimmed, fingerprint: fingerprint, algorithm: String(codePin.prefix { $0 != " " }))
    }

    private func settle() {
        switch phase {
        case .connecting, .added: return
        case .trust(let offer): screen = .trust(offer)
        case .changed(let pinned, let offered): screen = .changed(pinned: pinned, offered: offered)
        case .failed(.keyRefused): screen = .key
        case .failed(.message): screen = .form
        case .editing:
            switch step {
            case .ways: screen = .ways
            case .scan: screen = .scan
            case .form: screen = .form
            case .code: screen = codeOffer.map(Screen.code) ?? .form
            }
        }
    }

    /// The fingerprint of the code's host key while every address on the form is one the code named. An address typed over
    /// with another host gets no pin from the code: that host is trusted on first use like any typed one.
    var codeFingerprint: String? {
        codePin.flatMap { HostKeyFingerprint.sha256(openssh: $0) }
    }

    private var codePin: String? {
        guard let codeKey, let routes, routes.allSatisfy({ codeHosts.contains($0.host) }) else { return nil }
        return codeKey
    }

    func addSecondAddress() {
        var draft = RouteDraft()
        draft.rule = RuleDraft(kind: .anyOther)
        second = draft
    }

    func removeSecondAddress() {
        second = nil
    }

    /// The device's routes as the form describes them, or nil while one of them cannot be used.
    var routes: [DeviceRoute]? {
        guard !host.trimmed.isEmpty, let port else { return nil }
        guard let second else { return [DeviceRoute(host: host.trimmed, port: port)] }
        guard let rule = primaryRule.rule, let other = second.route() else { return nil }
        return [DeviceRoute(name: primaryRouteName.trimmed, host: host.trimmed, port: port, rule: rule), other]
    }

    /// Opens the ssh link once and acts on how it ended. A host or port or user the person changed since the last attempt starts over,
    /// because a trust given to one host says nothing about another.
    func connect() async {
        guard canConnect, let routes else { return }
        phase = .connecting
        let now = "\(user.trimmed)|" + routes.map { "\($0.host):\($0.port):\($0.user ?? ""):\($0.rule)" }.joined(separator: "|")
        if now != target {
            target = now
            probe = nil
            pinned = codePin
        }
        let probe = self.probe ?? makeProbe(DeviceConfig(routes: routes.map { $0.core() }, user: user.trimmed, name: displayName, pinnedHostKey: pinned))
        self.probe = probe
        let outcome = await probe.connect()
        switch outcome {
        case .connected(let kex, let postQuantum, let hostKey):
            await probe.disconnect()
            self.probe = nil
            let device = Device(name: displayName, user: user.trimmed, routes: routes, pinnedHostKey: pinned ?? hostKey.openssh, kex: kex, postQuantum: postQuantum)
            do {
                try commit(device)
                lastAdded = device
                phase = .added
            } catch {
                phase = .failed(.message(error.plainText))
            }
        case .hostKeyUnknown(let hostKey, let kex, let postQuantum):
            phase = .trust(TrustOffer(hostKey: hostKey, kex: kex, postQuantum: postQuantum))
        case .hostKeyChanged(let pinned, let offered):
            phase = .changed(pinned: pinned, offered: offered)
        case .keyRefused:
            phase = .failed(.keyRefused)
        case .incompatible, .unreachable:
            phase = .failed(.message(outcome.userMessage))
        }
    }

    /// The person trusts the offered key: pin it on the hub link and connect again.
    func trust(_ offer: TrustOffer) async {
        probe?.pinHostKey(openssh: offer.hostKey.openssh)
        pinned = offer.hostKey.openssh
        await connect()
    }

    /// The person declined the key, or closed the changed-key sheet: back to the form, nothing pinned.
    func backToForm() {
        if case .trust = phase { pinned = nil; probe = nil; target = "" }
        step = .form
        phase = .editing
    }

    var displayName: String {
        let typed = name.trimmed
        return typed.isEmpty ? host.trimmed : typed
    }
}

private extension String {
    var trimmed: String { trimmingCharacters(in: .whitespacesAndNewlines) }
}
