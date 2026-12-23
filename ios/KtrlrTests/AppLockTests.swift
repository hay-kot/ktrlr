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
    private(set) var asked = 0

    init(_ results: [AuthResult]) { self.results = results }

    func authenticate(reason: String) async -> AuthResult {
        asked += 1
        return results.isEmpty ? .cancelled : results.removeFirst()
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
