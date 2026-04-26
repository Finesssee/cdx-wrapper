import AppKit

final class NotificationDelegate: NSObject, NSUserNotificationCenterDelegate, @unchecked Sendable {
    func userNotificationCenter(
        _ center: NSUserNotificationCenter,
        shouldPresent notification: NSUserNotification
    ) -> Bool {
        true
    }
}

enum LocalNotifier {
    private static let delegate = NotificationDelegate()

    static func configure() {
        NSUserNotificationCenter.default.delegate = delegate
    }

    static func send(title: String, body: String, sound: Bool = true) {
        configure()
        if sound {
            NSSound(named: "Glass")?.play()
        }
        let notification = NSUserNotification()
        notification.title = title
        notification.informativeText = body
        if sound {
            notification.soundName = NSUserNotificationDefaultSoundName
        }
        NSUserNotificationCenter.default.deliver(notification)
    }
}
