import Foundation
import UserNotifications

/// Shows notifications even while the app is in front.
final class NotificationDelegate: NSObject, UNUserNotificationCenterDelegate {
    static let shared = NotificationDelegate()

    func userNotificationCenter(_ c: UNUserNotificationCenter, willPresent n: UNNotification) async -> UNNotificationPresentationOptions {
        [.banner, .sound, .list]
    }
}

enum Notifier {
    static let fromPC = "kratos.pc"
    static let reminder = "kratos.reminder"

    /// What the lock screen says when the user hides previews.
    static func register() {
        UNUserNotificationCenter.current().setNotificationCategories([
            UNNotificationCategory(identifier: fromPC, actions: [], intentIdentifiers: [],
                                   hiddenPreviewsBodyPlaceholder: "Message from your PC", options: []),
            UNNotificationCategory(identifier: reminder, actions: [], intentIdentifiers: [],
                                   hiddenPreviewsBodyPlaceholder: "Reminder", options: []),
        ])
    }

    static func show(title: String, body: String) {
        let c = UNUserNotificationCenter.current()
        c.requestAuthorization(options: [.alert, .sound]) { ok, _ in
            guard ok else { return }
            let content = UNMutableNotificationContent()
            content.title = title
            content.body = body
            content.sound = .default
            content.categoryIdentifier = fromPC
            c.add(UNNotificationRequest(identifier: UUID().uuidString, content: content, trigger: nil))
        }
    }
}
