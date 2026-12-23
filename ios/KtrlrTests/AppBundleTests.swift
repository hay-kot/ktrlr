import XCTest

/// What the App Store reads from the built app.
final class AppBundleTests: XCTestCase {
    private func info<T>(_ key: String, _ type: T.Type = T.self) throws -> T {
        try XCTUnwrap(Bundle.main.object(forInfoDictionaryKey: key) as? T, key)
    }

    func testItIsAnIphoneAppWithStatedOrientations() throws {
        XCTAssertEqual(try info("UIDeviceFamily", [Int].self), [1])
        XCTAssertEqual(
            Set(try info("UISupportedInterfaceOrientations", [String].self)),
            ["UIInterfaceOrientationPortrait", "UIInterfaceOrientationLandscapeLeft", "UIInterfaceOrientationLandscapeRight"])
    }

    func testTheVersionsComeFromTheBuildSettings() throws {
        let version = try info("CFBundleShortVersionString", String.self)
        XCTAssertEqual(version.split(separator: ".").compactMap { Int($0) }.count, 3, version)
        XCTAssertNotNil(Int(try info("CFBundleVersion", String.self)))
    }

    func testEachPermissionPromptSaysWhy() throws {
        for key in ["NSCameraUsageDescription", "NSFaceIDUsageDescription", "NSLocalNetworkUsageDescription"] {
            XCTAssertTrue(try info(key, String.self).hasPrefix("Ktrlr "), key)
        }
    }

    func testTheNotificationExtensionIsInsideAndMatchesTheApp() throws {
        let plugins = try XCTUnwrap(Bundle.main.builtInPlugInsURL)
        let appex = try XCTUnwrap(Bundle(url: plugins.appendingPathComponent("KtrlrPush.appex")))
        XCTAssertEqual(appex.bundleIdentifier, try XCTUnwrap(Bundle.main.bundleIdentifier) + ".push")
        for key in ["CFBundleShortVersionString", "CFBundleVersion", "KtrlrNoteKeyGroup"] {
            XCTAssertEqual(appex.object(forInfoDictionaryKey: key) as? String, try info(key, String.self), key)
        }
        let ext = try XCTUnwrap(appex.object(forInfoDictionaryKey: "NSExtension") as? [String: String])
        XCTAssertEqual(ext["NSExtensionPointIdentifier"], "com.apple.usernotifications.service")
        XCTAssertEqual(ext["NSExtensionPrincipalClass"], "KtrlrPush.NotificationService")
    }

    func testItDeclaresItsOwnEncryption() throws {
        XCTAssertTrue(try info("ITSAppUsesNonExemptEncryption", Bool.self))
    }

    /// `scripts/ios-privacy-check` compares these with the calls in the release binary.
    func testThePrivacyManifestTracksNothingAndGivesAReasonForEachApi() throws {
        let url = try XCTUnwrap(Bundle.main.url(forResource: "PrivacyInfo", withExtension: "xcprivacy"))
        let manifest = try XCTUnwrap(PropertyListSerialization.propertyList(from: Data(contentsOf: url), format: nil) as? [String: Any])
        XCTAssertEqual(manifest["NSPrivacyTracking"] as? Bool, false)
        let collected = try XCTUnwrap(manifest["NSPrivacyCollectedDataTypes"] as? [[String: Any]])
        XCTAssertEqual(collected.count, 1)
        XCTAssertEqual(collected[0]["NSPrivacyCollectedDataType"] as? String, "NSPrivacyCollectedDataTypeDeviceID", "the push address goes to our relay")
        XCTAssertEqual(collected[0]["NSPrivacyCollectedDataTypeLinked"] as? Bool, false)
        XCTAssertEqual(collected[0]["NSPrivacyCollectedDataTypeTracking"] as? Bool, false)
        XCTAssertEqual(collected[0]["NSPrivacyCollectedDataTypePurposes"] as? [String], ["NSPrivacyCollectedDataTypePurposeAppFunctionality"])
        let apis = try XCTUnwrap(manifest["NSPrivacyAccessedAPITypes"] as? [[String: Any]])
        XCTAssertEqual(apis.count, 2)
        for api in apis {
            XCTAssertFalse(try XCTUnwrap(api["NSPrivacyAccessedAPITypeReasons"] as? [String]).isEmpty, "\(api)")
        }
    }
}
