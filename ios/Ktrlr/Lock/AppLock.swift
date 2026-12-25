import LocalAuthentication
import SwiftUI

/// What asking the person to prove it is them came to.
enum AuthResult {
    /// `context` is the unlocked LAContext, which the device key signs with so one unlock also covers the connect.
    case success(LAContext?)
    /// The person closed the prompt.
    case cancelled
    /// The system closed the prompt or did not show it: the app went to the background, a call came in, or another prompt took its place.
    case interrupted
    case failed(String)
}

@MainActor
protocol Authenticator {
    /// Whether the cover asks on its own when it shows. A person-driven test authenticator waits for the Unlock button instead.
    var promptsOnShow: Bool { get }
    func authenticate(reason: String) async -> AuthResult
}

/// Face ID, Touch ID or the device passcode.
@MainActor
struct DeviceAuthenticator: Authenticator {
    let promptsOnShow = true

    func authenticate(reason: String) async -> AuthResult {
        let context = LAContext()
        var unavailable: NSError?
        guard context.canEvaluatePolicy(.deviceOwnerAuthentication, error: &unavailable) else {
            return .failed("Set a passcode on this iPhone to unlock Ktrlr.")
        }
        let (granted, error): (Bool, (any Error)?) = await withCheckedContinuation { continuation in
            context.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: reason) { granted, error in
                continuation.resume(returning: (granted, error))
            }
        }
        if granted { return .success(context) }
        switch (error as? LAError)?.code {
        case .userCancel: return .cancelled
        case .appCancel, .systemCancel, .notInteractive: return .interrupted
        default: return .failed(error?.localizedDescription ?? "Could not unlock.")
        }
    }
}

/// The unlocked LAContext, shared with the device key. The key signs on a background thread, so the box is locked.
final class KeyAuthentication: @unchecked Sendable {
    private let lock = NSLock()
    private var context: LAContext?
    private var isLocked = false
    private var isAway = false

    var current: LAContext? {
        lock.lock()
        defer { lock.unlock() }
        return context
    }

    /// The context to sign with. Before the first hub is saved there was no unlock, so the first signature asks the person. The new
    /// context stays here, so that one answer also covers the connects after it, until the app locks.
    ///
    /// The app also connects while it is locked. A key that needs the person must fail then and not ask: iOS shows one prompt at a time, so
    /// the signature's prompt would cancel the unlock's and take the person's Face ID, and the app would stay locked. A key with no
    /// access control still signs.
    func forSigning() -> LAContext {
        lock.lock()
        defer { lock.unlock() }
        if isLocked || isAway {
            let silent = LAContext()
            silent.interactionNotAllowed = true
            return silent
        }
        if let context { return context }
        let made = LAContext()
        context = made
        return made
    }

    func unlock(with next: LAContext?) { replace(with: next, isLocked: false) }

    /// Ends the answer the person gave. `isLocked` is false with no hub saved: there is no unlock to wait for, so a signature may ask.
    func forget(isLocked: Bool) { replace(with: nil, isLocked: isLocked) }

    /// While the app is away nothing signs with the answer the person gave: the hub connects again on a return before the app is active, and
    /// only then does the lock know whether that answer still counts.
    func setAway(_ away: Bool) {
        lock.lock()
        defer { lock.unlock() }
        isAway = away
    }

    private func replace(with next: LAContext?, isLocked: Bool) {
        lock.lock()
        let old = context
        context = next
        self.isLocked = isLocked
        lock.unlock()
        if old !== next { old?.invalidate() }
    }
}

/// Whether the app shows its data. With a saved hub it starts locked, locks again after the time away the setting allows, and
/// covers the window whenever the app is not active so the app switcher never snapshots data. Without one there is nothing to
/// protect, and a phone with no passcode must still be able to open the app and look around.
@MainActor @Observable
final class AppLock {
    static let defaultsKey = "lockAfter"

    private(set) var isLocked: Bool
    private(set) var isInactive = false
    private(set) var isAuthenticating = false
    private(set) var failure: String?
    var lockAfter: LockAfter {
        didSet { defaults.set(lockAfter.rawValue, forKey: Self.defaultsKey) }
    }

    /// The lock is off only in debug builds that did not ask for it (see `standard`).
    let enabled: Bool
    let keyAuthentication = KeyAuthentication()
    /// Runs when the key can sign again: at an unlock, right before the app shows, and at a return that does not lock.
    @ObservationIgnored var onKeyReady: (() -> Void)?
    private let hasSavedHub: () -> Bool
    private let authenticator: any Authenticator
    private let defaults: UserDefaults
    private var backgroundedAt: Date?
    private var promptedSinceLocked = false
    /// The number of the last prompt. A reply to an earlier one counts for nothing.
    private var prompt = 0
    /// The app is active again and the system has not said how the prompt ended.
    private var promptIsGone = false
    /// A prompt that the system closes comes back once and then waits for the person, so it can never flash up in a loop.
    private var promptCameBack = false
    @ObservationIgnored private var window: LockWindow?
    @ObservationIgnored private var observers: [any NSObjectProtocol] = []

    init(enabled: Bool = true, hasSavedHub: @escaping () -> Bool, authenticator: any Authenticator = DeviceAuthenticator(), defaults: UserDefaults = .standard, now: Date = Date()) {
        self.enabled = enabled
        self.hasSavedHub = hasSavedHub
        self.authenticator = authenticator
        self.defaults = defaults
        let saved = defaults.string(forKey: Self.defaultsKey).flatMap(LockAfter.init(rawValue:)) ?? .standard
        lockAfter = saved
        isLocked = enabled && hasSavedHub() && LockPolicy.shouldLock(after: saved, backgroundedAt: nil, now: now)
        keyAuthentication.forget(isLocked: isLocked)
    }

    /// Release builds always have the lock. A debug build locks only with `KTRLR_LOCK` set, so the poke bridge and the other UI tests are not
    /// stopped by a cover: `real` uses the device authenticator, `stub` an authenticator that succeeds when Unlock is tapped, and
    /// `stub-fail` one that refuses.
    static func standard(hasSavedHub: @escaping () -> Bool) -> AppLock {
        #if DEBUG
        switch ProcessInfo.processInfo.environment["KTRLR_LOCK"] {
        case "real": return AppLock(hasSavedHub: hasSavedHub)
        case "stub": return AppLock(hasSavedHub: hasSavedHub, authenticator: StubAuthenticator(grants: true))
        case "stub-fail": return AppLock(hasSavedHub: hasSavedHub, authenticator: StubAuthenticator(grants: false))
        default: return AppLock(enabled: false, hasSavedHub: hasSavedHub)
        }
        #else
        return AppLock(hasSavedHub: hasSavedHub)
        #endif
    }

    var isCovered: Bool { enabled && hasSavedHub() && (isLocked || isInactive) }
    var offersUnlock: Bool { isLocked && (!isAuthenticating || promptIsGone) }

    // MARK: Scene events

    func willResignActive() {
        isInactive = true
        showCover()
    }

    func didEnterBackground(now: Date = Date()) {
        backgroundedAt = now
        keyAuthentication.setAway(true)
        // The system closes a prompt that is open now, and a return is a new try.
        promptedSinceLocked = false
        promptCameBack = false
        if lockAfter == .immediately { lock() }
    }

    func didBecomeActive(now: Date = Date()) {
        isInactive = false
        promptIsGone = isAuthenticating
        if let away = backgroundedAt {
            backgroundedAt = nil
            if enabled, !isLocked, LockPolicy.shouldLock(after: lockAfter, backgroundedAt: away, now: now) { lock() }
            keyAuthentication.setAway(false)
            if !isLocked { onKeyReady?() }
            // The system closed the prompt when the app left. Its reply can still be on the way.
            isAuthenticating = false
            prompt += 1
        }
        showCover()
        askIfNeeded()
    }

    private func askIfNeeded() {
        guard isLocked, !isInactive, !isAuthenticating, !promptedSinceLocked, authenticator.promptsOnShow else { return }
        promptedSinceLocked = true
        Task { await unlock() }
    }

    func unlock() async {
        guard offersUnlock else { return }
        prompt += 1
        let mine = prompt
        isAuthenticating = true
        promptIsGone = false
        promptedSinceLocked = true
        failure = nil
        let result = await authenticator.authenticate(reason: "Unlock Ktrlr")
        guard mine == prompt else { return }
        isAuthenticating = false
        promptIsGone = false
        switch result {
        case .success(let context):
            keyAuthentication.unlock(with: context)
            onKeyReady?()
            isLocked = false
        case .cancelled: break
        case .interrupted:
            guard backgroundedAt == nil, !promptCameBack else { break }
            promptCameBack = true
            promptedSinceLocked = false
        case .failed(let message): failure = message
        }
        showCover()
        askIfNeeded()
    }

    private func lock() {
        guard enabled else { return }
        // Also with no hub: a key that signed for a hub that was never saved must ask again after the time away.
        let locks = hasSavedHub()
        keyAuthentication.forget(isLocked: locks)
        guard locks else { return }
        isLocked = true
        promptedSinceLocked = false
        failure = nil
    }

    // MARK: The cover window

    /// Watches the app's own lifecycle and installs the cover window. The cover is a window of its own, above sheets and alerts, so
    /// nothing the app shows stays visible under it.
    func attachToSystem() {
        guard enabled, observers.isEmpty else { return }
        let center = NotificationCenter.default
        func watch(_ name: Notification.Name, _ handle: @escaping @MainActor (AppLock) -> Void) {
            observers.append(center.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { if let self { handle(self) } }
            })
        }
        watch(UIApplication.willResignActiveNotification) { $0.willResignActive() }
        watch(UIApplication.didEnterBackgroundNotification) { $0.didEnterBackground() }
        watch(UIApplication.didBecomeActiveNotification) { $0.didBecomeActive() }
        watch(UIScene.willConnectNotification) { $0.showCover() }
        showCover()
    }

    /// Called again from a view once a scene exists, in case the first call came before it.
    func showCover() {
        guard enabled else { return }
        if window == nil { window = LockWindow(lock: self) }
        window?.setCovered(isCovered)
    }
}

/// A window above everything else that holds the cover. It is not the key window, so showing it does not take the keyboard away.
@MainActor
final class LockWindow {
    private var window: UIWindow?
    private let lock: AppLock

    init(lock: AppLock) { self.lock = lock }

    func setCovered(_ covered: Bool) {
        if window == nil, covered { window = makeWindow() }
        window?.isHidden = !covered
    }

    private func makeWindow() -> UIWindow? {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        guard let scene = scenes.first(where: { $0.activationState != .unattached }) ?? scenes.first else { return nil }
        let window = UIWindow(windowScene: scene)
        window.windowLevel = .alert + 1
        let host = UIHostingController(rootView: LockCover(lock: lock).appearanceRoot())
        host.view.backgroundColor = .clear
        window.rootViewController = host
        return window
    }
}

#if DEBUG
/// For UI tests: the simulator cannot be driven through Face ID, so this answers at once instead.
@MainActor
struct StubAuthenticator: Authenticator {
    let grants: Bool
    let promptsOnShow = false

    func authenticate(reason: String) async -> AuthResult {
        grants ? .success(nil) : .failed("Could not unlock.")
    }
}
#endif
