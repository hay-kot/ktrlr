import UIKit
import UserNotifications

enum PushPermission: Equatable, Sendable {
    /// Not read yet.
    case unknown
    case notDetermined
    case denied
    case granted
}

/// A notification that sits in Notification Center.
struct DeliveredNote: Equatable, Sendable {
    let id: String
    /// The daemon's sealed text. Nil for a notification that is not one of its notes.
    let sealed: String?
    let date: Date
}

/// What push needs of iOS: the notification center and the APNs registration.
@MainActor
protocol PushSystem {
    /// What the hub calls this iPhone.
    var phoneName: String { get }
    func permission() async -> PushPermission
    /// Shows the system prompt the first time.
    func requestPermission() async
    /// The token arrives at the app delegate.
    func registerForToken()
    func unregister()
    func setBadge(_ count: Int)
    func delivered() async -> [DeliveredNote]
    func removeDelivered(_ ids: [String])
}

struct SystemPush: PushSystem {
    var phoneName: String { UIDevice.current.name }

    func permission() async -> PushPermission {
        switch await UNUserNotificationCenter.current().notificationSettings().authorizationStatus {
        case .notDetermined: .notDetermined
        case .denied: .denied
        default: .granted
        }
    }

    func requestPermission() async {
        _ = try? await UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound, .badge])
    }

    func registerForToken() {
        UIApplication.shared.registerForRemoteNotifications()
    }

    func unregister() {
        UIApplication.shared.unregisterForRemoteNotifications()
    }

    func setBadge(_ count: Int) {
        UNUserNotificationCenter.current().setBadgeCount(count)
    }

    func delivered() async -> [DeliveredNote] {
        await withCheckedContinuation { continuation in
            UNUserNotificationCenter.current().getDeliveredNotifications { notifications in
                continuation.resume(returning: notifications.map {
                    DeliveredNote(id: $0.request.identifier, sealed: $0.request.content.userInfo["note"] as? String, date: $0.date)
                })
            }
        }
    }

    func removeDelivered(_ ids: [String]) {
        UNUserNotificationCenter.current().removeDeliveredNotifications(withIdentifiers: ids)
    }
}
