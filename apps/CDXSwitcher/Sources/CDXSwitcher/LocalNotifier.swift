import AppKit

enum LocalNotifier {
    static func send(title: String, body: String) {
        NSSound(named: "Glass")?.play()
        let notification = NSUserNotification()
        notification.title = title
        notification.informativeText = body
        notification.soundName = NSUserNotificationDefaultSoundName
        NSUserNotificationCenter.default.deliver(notification)
    }
}
