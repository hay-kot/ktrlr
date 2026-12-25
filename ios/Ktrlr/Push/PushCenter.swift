import CryptoKit
import Foundation
import KtrlrCore
import Observation
import UserNotifications
import os

/// What push follows of the rest of the app. The root view builds it and hands it over on every change.
struct PushScene: Equatable {
    var active = false
    /// The saved hub on screen. Nil in the demo and over the debug bridge, which get no notifications.
    var device: UUID?
    /// A devices file that may hold a hub.
    var hasHubs = false
    var demo = false
    var live = false
    /// How many snapshots the hub pushed. Zero means the data is the cached copy.
    var snapshots = 0
    /// How often the hub said that what is unread there may have changed.
    var unread = 0
    var locked = false
    /// The hub did not answer a connect or the link dropped, so what is cached may be all there is for a while.
    var unreachable = false
}

/// Whether the hub on screen can send notifications.
enum PushSupport: Equatable {
    case unknown
    case ready
    /// `push.relay` in its daemon.json is empty.
    case off
    case tooOld
}

/// The one owner of notifications: the registration with the hub, the permission, the badge, the delivered notes and where a
/// tap leads. Views only read it and call what a person asks for. It logs nothing, since its values include secrets.
@MainActor @Observable
final class PushCenter {
    /// What the hub was last given, to register only on a change. The token and the key are kept as hashes.
    private struct Registration: Codable, Equatable {
        let token: String
        let relay: String
        let name: String
        let showQuestion: Bool
        let key: String
    }

    private enum Tap: Equatable {
        case note(String)
        /// Nothing in it says where to go.
        case unknown
    }

    private enum Keys {
        static let enabled = "push.enabled"
        static let showQuestion = "push.showQuestion"
        static let offerDismissed = "push.offerDismissed"
        static let registrations = "push.registrations"
        static let askedForToken = "push.askedForToken"
    }

    static let unsupported = "unsupported"
    static let farewellDeadline: Duration = .seconds(5)
    /// A note that arrived this close to when the snapshot was read may be about a question the snapshot does not have yet.
    static let clearingMargin: TimeInterval = 2

    /// Nil when this build cannot get notifications.
    let environment: PushEnvironment?
    private(set) var permission = PushPermission.unknown
    private(set) var support = PushSupport.unknown
    /// The hub has this iPhone as it is now.
    private(set) var isRegistered = false
    private(set) var problem: String?
    private(set) var enabled: Bool
    private(set) var showQuestion: Bool
    private(set) var offerDismissed: Bool

    @ObservationIgnored private let store: HubStore
    @ObservationIgnored private let navigation: AppNavigation
    @ObservationIgnored private let system: any PushSystem
    @ObservationIgnored private let relay: any PushRelaying
    @ObservationIgnored private let keys: PushKeyStore
    @ObservationIgnored private let defaults: UserDefaults
    @ObservationIgnored private var scene = PushScene()
    @ObservationIgnored private var seenScene = false
    @ObservationIgnored private var token: Data?
    @ObservationIgnored private var pendingTap: Tap?
    @ObservationIgnored private var syncing: Task<Void, Never>?
    @ObservationIgnored private var syncAgain = false
    @ObservationIgnored private var reviewing = false
    @ObservationIgnored private var reviewAgain = false
    @ObservationIgnored private var laterReview: Task<Void, Never>?
    @ObservationIgnored var reviewAgainAfter: Duration = .seconds(clearingMargin)
    @ObservationIgnored private var work: [UUID: Task<Void, Never>] = [:]

    init(store: HubStore, navigation: AppNavigation, system: any PushSystem, relay: any PushRelaying, keys: PushKeyStore = PushKeyStore(), defaults: UserDefaults = .standard, environment: PushEnvironment?) {
        self.store = store
        self.navigation = navigation
        self.system = system
        self.relay = relay
        self.keys = keys
        self.defaults = defaults
        self.environment = environment
        enabled = defaults.bool(forKey: Keys.enabled)
        showQuestion = defaults.bool(forKey: Keys.showQuestion)
        offerDismissed = defaults.bool(forKey: Keys.offerDismissed)
    }

    /// Needs you offers the permission: a question waits on a real hub that can send, and iOS was never asked.
    var offersPermission: Bool {
        environment != nil && scene.device != nil && scene.live && support == .ready && permission == .notDetermined && !offerDismissed && !store.needsYou.isEmpty
    }

    // MARK: What the app tells it

    func update(_ next: PushScene) {
        let old = scene
        let first = !seenScene
        seenScene = true
        scene = next

        if next.device != old.device {
            support = .unknown
            isRegistered = false
            problem = nil
        }
        let becameActive = next.active && (first || !old.active)
        let connected = next.live && (!old.live || next.device != old.device)
        if becameActive {
            run { await self.activate() }
        } else if connected {
            requestSync()
        }
        if next.active, becameActive || next.snapshots != old.snapshots || next.unread != old.unread || next.live != old.live, next.device != nil, next.live, next.snapshots > 0 {
            requestReview()
        }
        if !next.hasHubs, first || old.hasHubs {
            system.setBadge(0)
            dropToken()
        }
        route()
    }

    private func activate() async {
        permission = await system.permission()
        if !wantsPush { dropToken() }
        requestSync()
        // The snapshot on screen may be from before the app slept, which says nothing about what arrived since.
        if scene.live { await store.refresh() }
    }

    // MARK: What the person asks for

    /// Turns the switch on, which brings up the system prompt the first time.
    func turnOn() async {
        setEnabledValue(true)
        if permission != .granted {
            await system.requestPermission()
            permission = await system.permission()
        }
        requestSync()
    }

    func turnOff() {
        setEnabledValue(false)
        problem = nil
        dropToken()
        requestSync()
    }

    func setShowQuestion(_ on: Bool) {
        showQuestion = on
        defaults.set(on, forKey: Keys.showQuestion)
        requestSync()
    }

    func dismissOffer() {
        offerDismissed = true
        defaults.set(true, forKey: Keys.offerDismissed)
    }

    func retry() {
        problem = nil
        requestSync()
    }

    // MARK: The token

    func tokenArrived(_ new: Data) {
        guard new != token else { return }
        token = new
        requestSync()
    }

    func tokenFailed() {
        problem = "iOS could not set up notifications on this iPhone."
    }

    private var wantsPush: Bool {
        enabled && permission != .denied && permission != .notDetermined && scene.hasHubs
    }

    /// Without a hub that wants notes, Apple tells the relay that the token is gone.
    private func dropToken() {
        guard defaults.bool(forKey: Keys.askedForToken), !wantsPush else { return }
        defaults.set(false, forKey: Keys.askedForToken)
        token = nil
        system.unregister()
    }

    // MARK: Registration

    private func requestSync() {
        if syncing != nil {
            syncAgain = true
            return
        }
        syncing = Task {
            repeat {
                syncAgain = false
                await sync()
            } while syncAgain
            syncing = nil
        }
    }

    private func sync() async {
        guard environment != nil, let device = scene.device, scene.live, permission != .unknown else { return }
        let id = device.uuidString
        let phones: PushPhones
        do {
            phones = try await store.pushList()
        } catch HubError.Failed(let kind, _) where kind == Self.unsupported {
            if scene.device == device { support = .tooOld }
            return
        } catch {
            if scene.device == device { problem = "Couldn't ask the hub about notifications." }
            return
        }
        guard scene.device == device else { return }
        support = phones.relay.isEmpty ? .off : .ready
        let listed = phones.phones.first { $0.device == id }

        guard enabled, permission == .granted else {
            isRegistered = false
            guard listed != nil || registrations[id] != nil else { return }
            do {
                try await store.pushUnregister(device: id)
                registrations[id] = nil
                problem = nil
            } catch {
                problem = "Couldn't turn notifications off on the hub. It tries again on the next connect."
            }
            return
        }
        guard support == .ready, let environment else {
            isRegistered = false
            return
        }
        guard let token else {
            defaults.set(true, forKey: Keys.askedForToken)
            system.registerForToken()
            return
        }
        guard let key = try? keys.makeKey(for: device) else {
            problem = "Couldn't save the key that opens notifications."
            return
        }
        let wanted = Registration(token: Self.hash(Data(environment.rawValue.utf8) + token), relay: phones.relay, name: system.phoneName, showQuestion: showQuestion, key: Self.hash(key))
        if wanted == registrations[id], let listed, !listed.stale {
            isRegistered = true
            problem = nil
            return
        }
        isRegistered = false
        do {
            let handle = try await relay.register(relay: phones.relay, token: token, environment: environment)
            guard scene.device == device else { return }
            try await store.pushRegister(device: id, name: wanted.name, handle: handle, relay: phones.relay, key: key, showQuestion: wanted.showQuestion)
            guard scene.device == device else { return }
            registrations[id] = wanted
            isRegistered = true
            problem = nil
        } catch let error as PushRelayError {
            problem = error.words
        } catch {
            problem = "Couldn't register this iPhone with the hub."
        }
    }

    /// Forgets a device that is being removed, and answers what to tell its hub over the link that is about to close.
    func forget(_ device: UUID) -> (@Sendable (any HubClient) async -> Void)? {
        let id = device.uuidString
        registrations[id] = nil
        isRegistered = false
        problem = nil
        guard environment != nil else { return nil }
        return { client in
            await Self.within(Self.farewellDeadline) { try? await client.pushUnregister(device: id) }
        }
    }

    private nonisolated static func within(_ deadline: Duration, _ call: @escaping @Sendable () async -> Void) async {
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            let waiting = OSAllocatedUnfairLock(initialState: true)
            let finish: @Sendable () -> Void = {
                if waiting.withLock({ first in defer { first = false }; return first }) { continuation.resume() }
            }
            Task {
                await call()
                finish()
            }
            Task {
                try? await Task.sleep(for: deadline)
                finish()
            }
        }
    }

    // MARK: The badge and the delivered notes

    /// Snapshots can come faster than the hub answers, so one review runs at a time and the last snapshot gets one.
    private func requestReview() {
        if reviewing {
            reviewAgain = true
            return
        }
        reviewing = true
        run {
            repeat {
                self.reviewAgain = false
                await self.review()
            } while self.reviewAgain
            self.reviewing = false
        }
    }

    private func review() async {
        let device = scene.device
        // Taken before the hub answers: a note that arrives meanwhile is not in the answer, and must not look read.
        guard let asOf = store.asOf else { return }
        let unread = try? await store.unreadNeeds()
        let delivered = await system.delivered()
        guard scene.active, scene.live, scene.device == device else { return }
        system.setBadge(store.needsYouCount + Int(unread?.withoutItem ?? 0))
        let done = delivered.filter { note in
            guard let found = note.sealed.flatMap(opened), found.isOfThisHub else { return false }
            return isSettled(found.target, unread: unread)
        }
        let settled = done.filter { $0.date < asOf.addingTimeInterval(-Self.clearingMargin) }
        if !settled.isEmpty { system.removeDelivered(settled.map(\.id)) }
        if settled.count < done.count { requestLaterReview() }
    }

    /// A note that arrived too close to the time of the state to be sure of. Nothing else may change that would start another review.
    private func requestLaterReview() {
        laterReview?.cancel()
        laterReview = Task { [weak self, reviewAgainAfter] in
            try? await Task.sleep(for: reviewAgainAfter)
            guard !Task.isCancelled, let self, scene.active, scene.live else { return }
            requestReview()
        }
    }

    /// Whether a note is done: its own row was read, or the hub says that its agent no longer waits. What Needs you lists says
    /// nothing about it, since not every row is listed there.
    private func isSettled(_ target: PushNoteTarget, unread: UnreadNeeds?) -> Bool {
        // Only the note of `ktrl push test` has no row, and nothing waits for it.
        guard let row = target.notification else { return target.session == nil && target.terminal == nil }
        guard let unread else { return false }
        return !unread.ids.contains(row)
    }

    /// How a note that arrives while the app is open shows. The in-app banner announces what Needs you lists, on the hub on screen
    /// and while its link is up. Such a note still goes to Notification Center: the banner does not tell what already waited when
    /// the app opened. The review takes it away once it is done.
    func presentation(arriving sealed: String?) -> UNNotificationPresentationOptions {
        guard !scene.demo, let found = sealed.flatMap(opened) else { return [] }
        let hasBanner = found.isOfThisHub && scene.live && found.target.listed == true
        return hasBanner ? [.list] : [.banner, .list, .sound]
    }

    /// A note's target, and whether the hub on screen sent it. Rows and terminals have small numbers that every hub uses, so
    /// another hub's note says nothing about what this one has. The key tells, since each hub has its own.
    private func opened(_ sealed: String) -> (target: PushNoteTarget, isOfThisHub: Bool)? {
        let own = scene.device.flatMap { try? keys.key(for: $0) }
        if let own, let note = PushNote.open(sealed, keys: [own]) { return (note.target, true) }
        return PushNote.open(sealed, keys: keys.keys()).map { ($0.target, false) }
    }

    // MARK: Taps

    func tapped(sealed: String?) {
        pendingTap = sealed.map(Tap.note) ?? .unknown
        route()
    }

    /// Opens what a tapped note is about, once the app is unlocked and the hub has answered or cannot.
    private func route() {
        guard let tap = pendingTap, seenScene, !scene.locked else { return }
        if scene.demo {
            pendingTap = nil
            return
        }
        var target: PushNoteTarget?
        if case .note(let sealed) = tap, let found = opened(sealed), found.isOfThisHub { target = found.target }
        guard let target, scene.hasHubs else {
            pendingTap = nil
            navigation.showNeedsYou()
            return
        }
        let live = scene.live && scene.snapshots > 0
        guard live || scene.unreachable else { return }
        pendingTap = nil
        guard live else {
            open(target.core, in: store.snapshot)
            return
        }
        run {
            // A tap can resume the app with a snapshot from before the question, which would miss the part that asks.
            let fresh = try? await self.store.readAgain()
            self.open(target.core, in: fresh ?? self.store.snapshot)
            self.store.markSeen(target.core)
        }
    }

    private func open(_ target: PushTarget, in snapshot: Snapshot) {
        let place = pushPlace(target: target, items: snapshot.needsYou)
        if let item = place.item, let question = QuestionPlace(item) {
            navigation.open(question)
        } else if let id = place.session, snapshot.sessions.contains(where: { $0.id == id }) {
            navigation.open(session: id)
        } else if let address = place.terminal, let terminal = snapshot.looseTerminals.first(where: { $0.address == address }) {
            navigation.open(terminal: LooseTerminalRef(address: address, name: terminal.name, machine: terminal.machine))
        } else {
            navigation.showNeedsYou()
        }
    }

    // MARK: Plumbing

    private func run(_ task: @escaping @MainActor () async -> Void) {
        let id = UUID()
        work[id] = Task {
            await task()
            work[id] = nil
        }
    }

    /// Waits until what the last calls started has ended.
    func settle() async {
        while !work.isEmpty || syncing != nil {
            for task in work.values { await task.value }
            await syncing?.value
        }
    }

    private func setEnabledValue(_ on: Bool) {
        enabled = on
        defaults.set(on, forKey: Keys.enabled)
    }

    private var registrations: [String: Registration] {
        get { defaults.data(forKey: Keys.registrations).flatMap { try? JSONDecoder().decode([String: Registration].self, from: $0) } ?? [:] }
        set { defaults.set(try? JSONEncoder().encode(newValue), forKey: Keys.registrations) }
    }

    private static func hash(_ data: Data) -> String {
        Data(SHA256.hash(data: data)).base64EncodedString()
    }
}

extension PushNoteTarget {
    var core: PushTarget { PushTarget(machine: machine, session: session, agent: agent, terminal: terminal, notification: notification) }
}
