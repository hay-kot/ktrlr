import UIKit
import UserNotifications

/// What iOS hands the app about notifications: the device token and the taps.
final class PushDelegate: NSObject, UIApplicationDelegate {
    /// Set by the app before launch finishes, so a tap that started the app is not lost.
    static weak var push: PushCenter?

    func application(_ application: UIApplication, willFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil) -> Bool {
        UNUserNotificationCenter.current().delegate = self
        return true
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken deviceToken: Data) {
        Self.push?.tokenArrived(deviceToken)
    }

    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: any Error) {
        Self.push?.tokenFailed()
    }
}

extension PushDelegate: @preconcurrency UNUserNotificationCenterDelegate {
    func userNotificationCenter(_ center: UNUserNotificationCenter, willPresent notification: UNNotification, withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void) {
        let shows = Self.push?.shows(arriving: notification.request.content.userInfo["note"] as? String) == true
        completionHandler(shows ? [.banner, .list, .sound] : [])
    }

    func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse, withCompletionHandler completionHandler: @escaping () -> Void) {
        if response.actionIdentifier == UNNotificationDefaultActionIdentifier {
            Self.push?.tapped(sealed: response.notification.request.content.userInfo["note"] as? String)
        }
        completionHandler()
    }
}
