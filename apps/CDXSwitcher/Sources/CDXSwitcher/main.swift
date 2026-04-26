import AppKit
import Foundation

if CommandLine.arguments.contains("--once") {
    let semaphore = DispatchSemaphore(value: 0)
    Task.detached {
        do {
            let state = try await CdxClient().loadBaseState()
            let cli = state.activeCliAccount ?? "unknown"
            let desktop = state.desktopUsage?.desktopAccount
                ?? state.desktopUsage?.accountIdentity?.email
                ?? "unknown"
            print("cli=\(cli) desktop=\(desktop) accounts=\(state.accounts.count)")
        } catch {
            fputs("\(error.localizedDescription)\n", stderr)
            exit(1)
        }
        semaphore.signal()
    }
    semaphore.wait()
    exit(0)
}

let app = NSApplication.shared
let delegate = CDXSwitcherApp()
app.delegate = delegate
app.run()
