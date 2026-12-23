import Foundation
import os
import UserNotifications

/// Replaces the fixed text of a note with what the daemon sealed for this phone.
final class NotificationService: UNNotificationServiceExtension {
    private typealias Delivery = (handler: (UNNotificationContent) -> Void, arrived: UNNotificationContent)

    /// iOS may call the expiry while `didReceive` still runs, and the handler takes one call.
    private let pending = OSAllocatedUnfairLock<Delivery?>(uncheckedState: nil)

    override func didReceive(_ request: UNNotificationRequest, withContentHandler contentHandler: @escaping (UNNotificationContent) -> Void) {
        pending.withLockUnchecked { $0 = (contentHandler, request.content) }
        deliver(PushNote.content(for: request.content, keys: PushKeyStore().keys()))
    }

    override func serviceExtensionTimeWillExpire() {
        deliver(nil)
    }

    private func deliver(_ content: UNNotificationContent?) {
        let delivery = pending.withLockUnchecked { pending in
            defer { pending = nil }
            return pending
        }
        guard let delivery else { return }
        delivery.handler(content ?? delivery.arrived)
    }
}
