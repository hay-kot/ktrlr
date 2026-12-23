#if DEBUG
import Foundation
import UserNotifications

/// For `xcrun simctl push`: `KTRLR_PUSH_TEST_KEY` (base64) saves that note key, asks for quiet notifications, which iOS grants
/// with no prompt, and writes what was delivered so far to `push-delivered.json` in Documents.
enum DebugPush {
    static func start(environment: [String: String] = ProcessInfo.processInfo.environment) {
        guard let key = environment["KTRLR_PUSH_TEST_KEY"].flatMap({ Data(base64Encoded: $0) }) else { return }
        do {
            try PushKeyStore().save(key, for: UUID(uuidString: "00000000-0000-0000-0000-00000000D0D0")!)
        } catch {
            NSLog("ktrlr: cannot save the test note key: \(error)")
        }
        Task {
            let center = UNUserNotificationCenter.current()
            _ = try? await center.requestAuthorization(options: [.alert, .provisional])
            let delivered = await center.deliveredNotifications().map { notification in
                let content = notification.request.content
                return ["title": content.title, "body": content.body, "thread": content.threadIdentifier, "target": PushNoteTarget(userInfo: content.userInfo)?.userInfo.description ?? ""]
            }
            let file = URL.documentsDirectory.appendingPathComponent("push-delivered.json")
            try? JSONSerialization.data(withJSONObject: delivered).write(to: file, options: .atomic)
        }
    }
}
#endif
