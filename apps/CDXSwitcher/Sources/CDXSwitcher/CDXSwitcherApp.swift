import SwiftUI

@MainActor
final class CDXSwitcherApp: NSObject, NSApplicationDelegate {
    private var statusItem: NSStatusItem?
    private let popover = NSPopover()
    private let model = SwitcherModel()
    private var monitorTask: Task<Void, Never>?

    func applicationDidFinishLaunching(_ notification: Notification) {
        if CommandLine.arguments.contains("--once") {
            Task {
                await model.refreshFull()
                print(model.diagnosticSummary())
                NSApp.terminate(nil)
            }
            return
        }

        NSApp.setActivationPolicy(.accessory)
        LocalNotifier.configure()
        configurePopover()
        configureStatusItem()

        Task {
            await model.refreshForOpen()
        }
        monitorTask = Task {
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(300))
                await model.refreshUsage()
            }
        }
    }

    private func configurePopover() {
        popover.behavior = .transient
        popover.contentSize = NSSize(width: 620, height: 640)
        popover.contentViewController = NSHostingController(
            rootView: SwitcherView(model: model)
        )
    }

    private func configureStatusItem() {
        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        if let image = Bundle.main.image(forResource: "CDXSwitcherLogo") {
            image.size = NSSize(width: 18, height: 18)
            image.isTemplate = false
            item.button?.image = image
        } else {
            item.button?.title = "CDX"
        }
        item.button?.target = self
        item.button?.action = #selector(togglePopover(_:))
        statusItem = item
    }

    @objc private func togglePopover(_ sender: AnyObject?) {
        guard let button = statusItem?.button else { return }
        if popover.isShown {
            popover.performClose(sender)
        } else {
            popover.show(relativeTo: button.bounds, of: button, preferredEdge: .minY)
            popover.contentViewController?.view.window?.makeKey()
            Task {
                await model.refreshForOpen()
            }
        }
    }
}
