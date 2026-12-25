import CryptoKit
import LocalAuthentication
import XCTest

@testable import Ktrlr

final class LockPolicyTests: XCTestCase {
    private let start = Date(timeIntervalSince1970: 1_000_000)

    private func locks(_ setting: LockAfter, away: TimeInterval?) -> Bool {
        LockPolicy.shouldLock(after: setting, backgroundedAt: away.map { _ in start }, now: start.addingTimeInterval(away ?? 0))
    }

    func testAColdLaunchAlwaysLocks() {
        for setting in LockAfter.allCases {
            XCTAssertTrue(locks(setting, away: nil), "\(setting)")
        }
    }

    func testImmediatelyLocksOnAnyReturn() {
        XCTAssertTrue(locks(.immediately, away: 0))
        XCTAssertTrue(locks(.immediately, away: 1))
    }

    func testATimedSettingLocksOnlyAfterItsTime() {
        XCTAssertFalse(locks(.oneMinute, away: 59))
        XCTAssertFalse(locks(.oneMinute, away: 60))
        XCTAssertTrue(locks(.oneMinute, away: 61))
        XCTAssertFalse(locks(.fiveMinutes, away: 299))
        XCTAssertTrue(locks(.fiveMinutes, away: 301))
        XCTAssertFalse(locks(.fifteenMinutes, away: 899))
        XCTAssertTrue(locks(.fifteenMinutes, away: 901))
    }

    func testNeverKeepsARunningAppUnlockedHoweverLongItWasAway() {
        XCTAssertFalse(locks(.never, away: 0))
        XCTAssertFalse(locks(.never, away: 86_400 * 30))
    }

    func testAClockThatMovedBackLocks() {
        XCTAssertTrue(LockPolicy.shouldLock(after: .fifteenMinutes, backgroundedAt: start, now: start.addingTimeInterval(-5)))
    }

    func testTheDefaultIsOneMinute() {
        XCTAssertEqual(LockAfter.standard, .oneMinute)
    }
}

@MainActor
private final class ScriptedAuthenticator: Authenticator {
    var promptsOnShow = false
    var results: [AuthResult]
    /// What the system does while the prompt is open.
    var whileAsking: (() -> Void)?
    var onAsk: (() -> Void)?
    private(set) var asked = 0

    init(_ results: [AuthResult]) { self.results = results }

    func authenticate(reason: String) async -> AuthResult {
        asked += 1
        onAsk?()
        whileAsking?()
        return results.isEmpty ? .cancelled : results.removeFirst()
    }
}

/// Answers only when the test says so, as the system does for an app that was suspended while the prompt was open.
@MainActor
private final class HeldAuthenticator: Authenticator {
    let promptsOnShow = true
    private(set) var asked = 0
    private var answers: [Int: AuthResult] = [:]
    private var open: [Int: CheckedContinuation<Void, Never>] = [:]

    func authenticate(reason: String) async -> AuthResult {
        let prompt = asked
        asked += 1
        await withCheckedContinuation { open[prompt] = $0 }
        return answers[prompt] ?? .cancelled
    }

    func answer(_ prompt: Int, _ result: AuthResult) {
        answers[prompt] = result
        open.removeValue(forKey: prompt)?.resume()
    }
}

@MainActor
final class AppLockTests: XCTestCase {
    private var defaults: UserDefaults!
    private let start = Date(timeIntervalSince1970: 2_000_000)

    override func setUp() async throws {
        defaults = UserDefaults(suiteName: "app.ktrlr.ios.tests.\(UUID().uuidString)")
    }

    private func lock(_ results: [AuthResult] = [.success(nil)], hasSavedHub: @escaping () -> Bool = { true }) -> (AppLock, ScriptedAuthenticator) {
        let authenticator = ScriptedAuthenticator(results)
        return (AppLock(hasSavedHub: hasSavedHub, authenticator: authenticator, defaults: defaults, now: start), authenticator)
    }

    func testItStartsLockedAndCovered() {
        let (lock, _) = lock()
        XCTAssertTrue(lock.isLocked)
        XCTAssertTrue(lock.isCovered)
    }

    func testWithNoSavedHubItNeverCoversOrAsks() async {
        let (lock, authenticator) = lock(hasSavedHub: { false })
        authenticator.promptsOnShow = true
        XCTAssertFalse(lock.isLocked)
        lock.didBecomeActive(now: start)
        lock.lockAfter = .immediately
        lock.willResignActive()
        XCTAssertFalse(lock.isCovered)
        lock.didEnterBackground(now: start)
        lock.didBecomeActive(now: start.addingTimeInterval(3600))
        await lock.unlock()
        XCTAssertFalse(lock.isCovered)
        XCTAssertEqual(authenticator.asked, 0)
    }

    func testItProtectsFromTheFirstSavedHubOn() {
        var saved = false
        let (lock, _) = lock(hasSavedHub: { saved })
        saved = true
        XCTAssertFalse(lock.isCovered, "adding a hub does not lock the person out of what they are doing")
        lock.willResignActive()
        XCTAssertTrue(lock.isCovered)
        lock.didEnterBackground(now: start)
        lock.didBecomeActive(now: start.addingTimeInterval(61))
        XCTAssertTrue(lock.isLocked)
    }

    func testSignaturesBeforeTheFirstUnlockShareOneAnswerUntilTheAppLocks() {
        let (lock, _) = lock(hasSavedHub: { false })
        let first = lock.keyAuthentication.forSigning()
        XCTAssertFalse(first.interactionNotAllowed, "the first pairing asks")
        XCTAssertTrue(lock.keyAuthentication.forSigning() === first)
        lock.didEnterBackground(now: start)
        lock.didBecomeActive(now: start.addingTimeInterval(61))
        XCTAssertFalse(lock.keyAuthentication.forSigning() === first, "the time away ends it, also with no hub saved")
    }

    func testAnUnlockedAppIsCoveredWhileInactiveAndNotAfter() async {
        let (lock, _) = lock()
        await lock.unlock()
        XCTAssertFalse(lock.isCovered)
        lock.willResignActive()
        XCTAssertTrue(lock.isCovered, "the app-switcher snapshot shows the cover")
        XCTAssertFalse(lock.isLocked, "an inactive moment is not a lock")
        lock.didBecomeActive(now: start)
        XCTAssertFalse(lock.isCovered)
    }

    func testItLocksAfterTheTimeAwayAndNotBefore() async {
        let (lock, _) = lock([.success(nil), .success(nil)])
        await lock.unlock()
        lock.willResignActive()
        lock.didEnterBackground(now: start)
        lock.didBecomeActive(now: start.addingTimeInterval(30))
        XCTAssertFalse(lock.isLocked, "30 s is inside the default minute")

        lock.willResignActive()
        lock.didEnterBackground(now: start.addingTimeInterval(100))
        lock.didBecomeActive(now: start.addingTimeInterval(161))
        XCTAssertTrue(lock.isLocked, "61 s is past it")
    }

    func testImmediatelyLocksWhileStillInTheBackground() async {
        let (lock, _) = lock()
        await lock.unlock()
        lock.lockAfter = .immediately
        lock.didEnterBackground(now: start)
        XCTAssertTrue(lock.isLocked, "locked before the person comes back")
        XCTAssertNil(lock.keyAuthentication.current)
    }

    func testAFailedUnlockStaysLockedAndSaysWhy() async {
        let (lock, _) = lock([.failed("Could not unlock."), .success(nil)])
        await lock.unlock()
        XCTAssertTrue(lock.isLocked)
        XCTAssertEqual(lock.failure, "Could not unlock.")
        await lock.unlock()
        XCTAssertFalse(lock.isLocked)
        XCTAssertNil(lock.failure)
    }

    func testACancelledUnlockStaysLockedWithoutAMessage() async {
        let (lock, authenticator) = lock([.cancelled])
        await lock.unlock()
        XCTAssertTrue(lock.isLocked)
        XCTAssertNil(lock.failure)
        XCTAssertEqual(authenticator.asked, 1)
    }

    /// iOS shows one prompt at a time. The app connects while it is locked, and a key that asks for Face ID to sign would close the
    /// unlock's prompt and take the person's Face ID for itself.
    func testASignatureWhileLockedNeverAsksThePerson() async {
        let unlocked = LAContext()
        let (lock, authenticator) = lock([.success(unlocked)])
        XCTAssertTrue(lock.keyAuthentication.forSigning().interactionNotAllowed, "before the first unlock")
        authenticator.whileAsking = { XCTAssertTrue(lock.keyAuthentication.forSigning().interactionNotAllowed, "while the unlock asks") }
        await lock.unlock()
        XCTAssertTrue(lock.keyAuthentication.forSigning() === unlocked, "one unlock covers the connect")
        XCTAssertFalse(unlocked.interactionNotAllowed)

        lock.willResignActive()
        lock.didEnterBackground(now: start)
        lock.didBecomeActive(now: start.addingTimeInterval(61))
        XCTAssertTrue(lock.isLocked)
        XCTAssertTrue(lock.keyAuthentication.forSigning().interactionNotAllowed, "after it locked again")
    }

    /// The hub notices on its own that its link died while the phone slept, and signs before the app is active and can tell that it must lock.
    func testASignatureBeforeTheReturnIsCompleteNeverAsksThePerson() async {
        let unlocked = LAContext()
        let (lock, _) = lock([.success(unlocked)])
        await lock.unlock()
        lock.willResignActive()
        lock.didEnterBackground(now: start)
        XCTAssertFalse(lock.keyAuthentication.forSigning() === unlocked, "nobody knows yet whether the answer still counts")
        XCTAssertTrue(lock.keyAuthentication.forSigning().interactionNotAllowed)
        var heard = 0
        lock.onKeyReady = {
            heard += 1
            XCTAssertTrue(lock.keyAuthentication.forSigning() === unlocked)
        }
        lock.didBecomeActive(now: start.addingTimeInterval(30))
        XCTAssertTrue(lock.keyAuthentication.forSigning() === unlocked)
        XCTAssertEqual(heard, 1, "a connect that was refused meanwhile is tried again")

        lock.willResignActive()
        lock.didBecomeActive(now: start.addingTimeInterval(40))
        XCTAssertEqual(heard, 1, "the app was not away")
        lock.didEnterBackground(now: start.addingTimeInterval(50))
        lock.didBecomeActive(now: start.addingTimeInterval(111))
        XCTAssertEqual(heard, 1, "it is locked now")
        XCTAssertTrue(lock.isLocked)
    }

    /// The phone can suspend the app before the system's reply to a closed prompt arrives.
    func testAReplyThatIsStillMissingOnTheReturnDoesNotHoldBackTheNextPrompt() async {
        let held = HeldAuthenticator()
        let lock = AppLock(hasSavedHub: { true }, authenticator: held, defaults: defaults, now: start)
        lock.didBecomeActive(now: start)
        await until { held.asked == 1 }
        lock.willResignActive()
        lock.didEnterBackground(now: start)
        lock.didBecomeActive(now: start.addingTimeInterval(90))
        await until { held.asked == 2 }
        XCTAssertEqual(held.asked, 2, "the return asks")

        held.answer(0, .success(nil))
        await flush()
        XCTAssertTrue(lock.isLocked, "an answer from before the time away opens nothing")
        XCTAssertFalse(lock.offersUnlock, "the second prompt is still open")
        held.answer(1, .success(nil))
        await until { !lock.isLocked }
        XCTAssertFalse(lock.isCovered)
    }

    func testAPromptThatIsGoneWithNoReplyLeavesTheButton() async {
        let held = HeldAuthenticator()
        let lock = AppLock(hasSavedHub: { true }, authenticator: held, defaults: defaults, now: start)
        lock.didBecomeActive(now: start)
        await until { held.asked == 1 }
        XCTAssertFalse(lock.offersUnlock, "the prompt is open")
        lock.willResignActive()
        lock.didBecomeActive(now: start)
        XCTAssertTrue(lock.offersUnlock)
        Task { await lock.unlock() }
        await until { held.asked == 2 }
        held.answer(0, .interrupted)
        held.answer(1, .success(nil))
        await until { !lock.isLocked }
        XCTAssertFalse(lock.isCovered)
    }

    func testAReplyAfterTheAppIsActiveAgainStillBringsThePromptBack() async {
        let held = HeldAuthenticator()
        let lock = AppLock(hasSavedHub: { true }, authenticator: held, defaults: defaults, now: start)
        lock.didBecomeActive(now: start)
        await until { held.asked == 1 }
        lock.willResignActive()
        lock.didBecomeActive(now: start)
        held.answer(0, .interrupted)
        await until { held.asked == 2 }
        XCTAssertEqual(held.asked, 2)
        held.answer(1, .cancelled)
        await until { !lock.isAuthenticating }
    }

    func testAPromptTheSystemClosesWhileTheAppStaysActiveComesBackOnce() async {
        let held = HeldAuthenticator()
        let lock = AppLock(hasSavedHub: { true }, authenticator: held, defaults: defaults, now: start)
        lock.didBecomeActive(now: start)
        await until { held.asked == 1 }
        held.answer(0, .interrupted)
        await until { held.asked == 2 }
        held.answer(1, .interrupted)
        await flush()
        XCTAssertEqual(held.asked, 2)
        XCTAssertTrue(lock.offersUnlock)
    }

    func testACancelAfterAnInterruptedPromptIsNotAskedAgain() async {
        let (lock, authenticator) = lock([.interrupted, .interrupted, .cancelled, .success(nil)])
        authenticator.promptsOnShow = true
        await ask(authenticator, lock) { lock.didBecomeActive(now: self.start) }
        await flush()
        XCTAssertEqual(authenticator.asked, 2)
        authenticator.whileAsking = { lock.willResignActive() }
        await lock.unlock()
        lock.didBecomeActive(now: start)
        await flush()
        XCTAssertEqual(authenticator.asked, 3)
        XCTAssertTrue(lock.offersUnlock)
    }

    func testAPromptTheSystemClosesAgainAndAgainEndsAtTheButton() async {
        let (lock, authenticator) = lock(Array(repeating: .interrupted, count: 20))
        authenticator.promptsOnShow = true
        for _ in 0..<10 {
            lock.didBecomeActive(now: start)
            await flush()
            lock.willResignActive()
        }
        lock.didBecomeActive(now: start)
        await flush()
        XCTAssertEqual(authenticator.asked, 2, "one more try, then the person decides")
        XCTAssertTrue(lock.offersUnlock)

        lock.didEnterBackground(now: start)
        lock.didBecomeActive(now: start.addingTimeInterval(1))
        await flush()
        XCTAssertGreaterThan(authenticator.asked, 2, "a return is a new start")
    }

    private func until(_ done: () -> Bool) async {
        let limit = Date().addingTimeInterval(10)
        while !done(), Date() < limit { await Task.yield() }
        XCTAssertTrue(done(), "waited 10 s")
    }

    private func flush() async {
        for _ in 0..<50 { await Task.yield() }
    }

    func testTheHubHearsOfAnUnlockWhenTheKeyCanSignAndTheAppIsStillCovered() async {
        let unlocked = LAContext()
        let (lock, _) = lock([.cancelled, .interrupted, .failed("no"), .success(unlocked)])
        var heard = 0
        lock.onKeyReady = {
            heard += 1
            XCTAssertTrue(lock.keyAuthentication.forSigning() === unlocked)
            XCTAssertTrue(lock.isCovered)
        }
        for _ in 0..<3 { await lock.unlock() }
        XCTAssertEqual(heard, 0)
        await lock.unlock()
        XCTAssertEqual(heard, 1)
    }

    func testOnlyASuccessOpensTheCover() async {
        for setting in LockAfter.allCases {
            for result in [AuthResult.cancelled, .interrupted, .failed("no")] {
                let (lock, _) = lock([result, result])
                lock.lockAfter = setting
                await lock.unlock()
                lock.didBecomeActive(now: start)
                XCTAssertTrue(lock.isLocked && lock.isCovered, "\(setting) \(result)")
                lock.willResignActive()
                lock.didEnterBackground(now: start)
                lock.didBecomeActive(now: start.addingTimeInterval(1))
                await lock.unlock()
                XCTAssertTrue(lock.isLocked && lock.isCovered, "\(setting) \(result), after a trip away")
                XCTAssertTrue(lock.keyAuthentication.forSigning().interactionNotAllowed)
            }
        }
    }

    /// A key made before the lock has no access control. The simulator refuses to make one with it, so only a phone shows the other kind.
    func testAnOlderKeySignsAlsoWhileTheAppIsLocked() throws {
        try XCTSkipUnless(SecureEnclave.isAvailable)
        let (lock, _) = lock()
        let made = try SecureEnclave.P256.Signing.PrivateKey()
        let key = try SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: made.dataRepresentation, authenticationContext: lock.keyAuthentication.forSigning())
        XCTAssertTrue(made.publicKey.isValidSignature(try key.signature(for: Data("x".utf8)), for: Data("x".utf8)))
    }

    func testAnUnlockWithNoContextLetsTheKeyAsk() async {
        let (lock, _) = lock()
        await lock.unlock()
        XCTAssertFalse(lock.keyAuthentication.forSigning().interactionNotAllowed)
    }

    /// The order the system sends: the answer comes while the app is still inactive, and it gets active after it.
    func testASuccessOpensTheAppWhenItGetsActiveAgain() async {
        for setting in LockAfter.allCases {
            let (lock, authenticator) = lock()
            lock.lockAfter = setting
            authenticator.whileAsking = { lock.willResignActive() }
            await lock.unlock()
            lock.didBecomeActive(now: start)
            XCTAssertFalse(lock.isCovered, "\(setting)")
            XCTAssertEqual(authenticator.asked, 1, "\(setting)")
        }
    }

    func testLeavingDuringThePromptAsksAgainOnTheReturn() async {
        let held = HeldAuthenticator()
        let lock = AppLock(hasSavedHub: { true }, authenticator: held, defaults: defaults, now: start)
        lock.didBecomeActive(now: start)
        await until { held.asked == 1 }
        lock.willResignActive()
        lock.didEnterBackground(now: start)
        held.answer(0, .interrupted)
        await flush()
        XCTAssertEqual(held.asked, 1, "nothing asks in the background")
        lock.didBecomeActive(now: start.addingTimeInterval(2))
        await until { held.asked == 2 }
        held.answer(1, .success(nil))
        await until { !lock.isLocked }
    }

    func testAPromptTheSystemClosesAfterATripAwayStillComesBackOnce() async {
        let held = HeldAuthenticator()
        let lock = AppLock(hasSavedHub: { true }, authenticator: held, defaults: defaults, now: start)
        lock.didBecomeActive(now: start)
        await until { held.asked == 1 }
        lock.willResignActive()
        lock.didEnterBackground(now: start)
        held.answer(0, .interrupted)
        await flush()
        lock.didBecomeActive(now: start.addingTimeInterval(2))
        await until { held.asked == 2 }
        lock.willResignActive()
        held.answer(1, .interrupted)
        await flush()
        lock.didBecomeActive(now: start.addingTimeInterval(3))
        await until { held.asked == 3 }
    }

    func testACancelledPromptComesBackAfterATripAway() async {
        let (lock, authenticator) = lock([.cancelled, .success(nil)])
        authenticator.promptsOnShow = true
        await ask(authenticator, lock) { lock.didBecomeActive(now: self.start) }
        lock.willResignActive()
        lock.didEnterBackground(now: start)
        await ask(authenticator, lock) { lock.didBecomeActive(now: self.start.addingTimeInterval(2)) }
        XCTAssertFalse(lock.isLocked)
    }

    /// The reply can arrive when the person has just left. Nothing signs with it before the return, and "Immediately" asks again then.
    func testASuccessThatArrivesWhileAwayCountsOnTheReturn() async {
        for setting in LockAfter.allCases {
            let unlocked = LAContext()
            let (lock, authenticator) = lock([.success(unlocked)])
            lock.lockAfter = setting
            authenticator.whileAsking = {
                lock.willResignActive()
                lock.didEnterBackground(now: self.start)
            }
            await lock.unlock()
            XCTAssertTrue(lock.isCovered, "\(setting)")
            XCTAssertTrue(lock.keyAuthentication.forSigning().interactionNotAllowed, "\(setting)")
            lock.didBecomeActive(now: start.addingTimeInterval(1))
            XCTAssertEqual(lock.isLocked, setting == .immediately, "\(setting)")
            XCTAssertEqual(lock.offersUnlock, setting == .immediately, "\(setting)")
        }
    }

    func testAPromptTheSystemClosedComesBackWhenTheAppIsActive() async {
        let (lock, authenticator) = lock([.interrupted, .success(nil)])
        authenticator.promptsOnShow = true
        authenticator.whileAsking = { lock.willResignActive() }
        await ask(authenticator, lock) { lock.didBecomeActive(now: self.start) }
        await ask(authenticator, lock) { lock.didBecomeActive(now: self.start) }
        XCTAssertEqual(authenticator.asked, 2)
    }

    func testAPromptThePersonClosedWaitsForTheButton() async {
        let (lock, authenticator) = lock([.cancelled, .success(nil)])
        authenticator.promptsOnShow = true
        await ask(authenticator, lock) { lock.didBecomeActive(now: self.start) }
        lock.willResignActive()
        let notAsked = expectation(description: "asked again")
        notAsked.isInverted = true
        authenticator.onAsk = { notAsked.fulfill() }
        lock.didBecomeActive(now: start)
        await fulfillment(of: [notAsked], timeout: 0.5) // timing: nothing happens in a window
        XCTAssertTrue(lock.offersUnlock)
    }

    /// Runs `event` and waits for the prompt it opens and its answer.
    private func ask(_ authenticator: ScriptedAuthenticator, _ lock: AppLock, _ event: () -> Void) async {
        let before = authenticator.asked
        event()
        await until { authenticator.asked > before && !lock.isAuthenticating }
    }

    func testTheLockAfterSettingIsKept() {
        let (first, _) = lock()
        XCTAssertEqual(first.lockAfter, .oneMinute)
        first.lockAfter = .fifteenMinutes
        let (second, _) = lock()
        XCTAssertEqual(second.lockAfter, .fifteenMinutes)
    }

    func testADisabledLockNeverCovers() {
        let off = AppLock(enabled: false, hasSavedHub: { true }, defaults: defaults)
        XCTAssertFalse(off.isCovered)
        off.willResignActive()
        XCTAssertFalse(off.isCovered)
    }
}
