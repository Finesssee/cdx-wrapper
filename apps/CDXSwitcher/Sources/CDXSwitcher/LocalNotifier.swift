import AppKit
import Foundation
@preconcurrency import UserNotifications

final class NotificationDelegate: NSObject, UNUserNotificationCenterDelegate, @unchecked Sendable {
    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        willPresent notification: UNNotification,
        withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        completionHandler([.banner, .sound])
    }
}

final class LegacyNotificationDelegate: NSObject, @unchecked Sendable {
    @objc(userNotificationCenter:shouldPresentNotification:)
    func userNotificationCenter(_ center: Any, shouldPresent notification: Any) -> Bool {
        true
    }
}

enum LocalNotifier {
    enum NotificationError: Error, LocalizedError {
        case authorizationDenied

        var errorDescription: String? {
            switch self {
            case .authorizationDenied:
                "Notifications are disabled for CDX Switcher in macOS settings."
            }
        }
    }

    private static let delegate = NotificationDelegate()
    private static let legacyDelegate = LegacyNotificationDelegate()

    static func configure() {
        UNUserNotificationCenter.current().delegate = delegate
        configureLegacyNotifier()
    }

    static func send(
        title: String,
        body: String,
        sound: Bool = true,
        completion: (@Sendable (Result<Void, Error>) -> Void)? = nil
    ) {
        configure()
        UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound]) { granted, error in
            if error != nil {
                deliverLegacy(title: title, body: body, sound: sound)
                completion?(.success(()))
                return
            }
            guard granted else {
                completion?(.failure(NotificationError.authorizationDenied))
                return
            }

            let content = UNMutableNotificationContent()
            content.title = title
            content.body = body
            if sound {
                content.sound = .default
            }

            let request = UNNotificationRequest(
                identifier: "cdx-switcher-\(UUID().uuidString)",
                content: content,
                trigger: nil
            )
            UNUserNotificationCenter.current().add(request) { error in
                if error != nil {
                    deliverLegacy(title: title, body: body, sound: sound)
                    completion?(.success(()))
                } else {
                    completion?(.success(()))
                }
            }
        }
    }

    private static func configureLegacyNotifier() {
        guard let center = legacyNotificationCenter() else { return }
        center.setValue(legacyDelegate, forKey: "delegate")
    }

    private static func deliverLegacy(title: String, body: String, sound: Bool) {
        guard let notificationClass = NSClassFromString("NSUserNotification") as? NSObject.Type,
              let center = legacyNotificationCenter()
        else {
            return
        }
        let notification = notificationClass.init()

        if sound {
            NSSound(named: "Glass")?.play()
        }
        notification.setValue(title, forKey: "title")
        notification.setValue(body, forKey: "informativeText")
        if sound {
            notification.setValue("NSUserNotificationDefaultSoundName", forKey: "soundName")
        }
        center.perform(NSSelectorFromString("deliverNotification:"), with: notification)
    }

    private static func legacyNotificationCenter() -> NSObject? {
        guard let centerClass = NSClassFromString("NSUserNotificationCenter") as? NSObject.Type,
              let result = centerClass.perform(NSSelectorFromString("defaultUserNotificationCenter"))
        else {
            return nil
        }
        return result.takeUnretainedValue() as? NSObject
    }
}
