import AppKit
import Foundation
@preconcurrency import UserNotifications

final class NotificationDelegate: NSObject, UNUserNotificationCenterDelegate, @unchecked Sendable {
    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        willPresent notification: UNNotification,
        withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        completionHandler([.banner, .list, .sound])
    }
}

final class LegacyNotificationDelegate: NSObject, @unchecked Sendable {
    @objc(userNotificationCenter:shouldPresentNotification:)
    func userNotificationCenter(_ center: Any, shouldPresent notification: Any) -> Bool {
        true
    }
}

enum LocalNotifier {
    enum AlertSound: String {
        case normal
        case exhausted
        case recovered

        var nsSoundName: String? {
            switch self {
            case .normal:
                "Glass"
            case .exhausted:
                "Basso"
            case .recovered:
                "Ping"
            }
        }

        var soundFile: String? {
            nsSoundName.map { "/System/Library/Sounds/\($0).aiff" }
        }
    }

    enum NotificationError: Error, LocalizedError {
        case authorizationDenied
        case bannersDisabled

        var errorDescription: String? {
            switch self {
            case .authorizationDenied:
                "Notifications are disabled for CDX Switcher in macOS settings."
            case .bannersDisabled:
                "CDX Switcher notifications are enabled, but macOS banner style is off. Set CDX Switcher notifications to Banners or Alerts in System Settings."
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
        sound: AlertSound? = .normal,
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

            UNUserNotificationCenter.current().getNotificationSettings { settings in
                guard settings.alertSetting != .disabled else {
                    deliverLegacy(title: title, body: body, sound: sound)
                    completion?(.success(()))
                    return
                }
                let bannerDisabled = settings.alertStyle == .none
                deliverUserNotification(title: title, body: body, sound: sound) { result in
                    if bannerDisabled {
                        completion?(.failure(NotificationError.bannersDisabled))
                    } else {
                        completion?(result)
                    }
                }
            }
        }
    }

    private static func deliverUserNotification(
        title: String,
        body: String,
        sound: AlertSound?,
        completion: (@Sendable (Result<Void, Error>) -> Void)?
    ) {
        let content = UNMutableNotificationContent()
        content.title = title
        content.body = body
        content.sound = nil
        if #available(macOS 12.0, *) {
            content.interruptionLevel = .timeSensitive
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
                playSound(sound)
                completion?(.success(()))
            }
        }
    }

    private static func configureLegacyNotifier() {
        guard let center = legacyNotificationCenter() else { return }
        center.setValue(legacyDelegate, forKey: "delegate")
    }

    private static func deliverLegacy(title: String, body: String, sound: AlertSound?) {
        guard let notificationClass = NSClassFromString("NSUserNotification") as? NSObject.Type,
              let center = legacyNotificationCenter()
        else {
            playSound(sound)
            return
        }
        let notification = notificationClass.init()

        playSound(sound)
        notification.setValue(title, forKey: "title")
        notification.setValue(body, forKey: "informativeText")
        center.perform(NSSelectorFromString("deliverNotification:"), with: notification)
    }

    private static func playSound(_ sound: AlertSound?) {
        guard let soundName = sound?.nsSoundName else { return }
        if let soundFile = sound?.soundFile,
           FileManager.default.fileExists(atPath: soundFile)
        {
            let process = Process()
            process.executableURL = URL(fileURLWithPath: "/usr/bin/afplay")
            process.arguments = [soundFile]
            try? process.run()
            return
        }
        NSSound(named: NSSound.Name(soundName))?.play()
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
