import AppKit
import Foundation

if CommandLine.arguments.contains("--test-notification") {
    _ = NSApplication.shared
    let exitCode = runNotificationTest(outputPath: testOutputPath())
    exit(exitCode)
}

func testOutputPath() -> String? {
    let args = CommandLine.arguments
    guard let index = args.firstIndex(of: "--test-output"),
          args.indices.contains(index + 1)
    else {
        return nil
    }
    return args[index + 1]
}

func writeTestResult(_ text: String, to outputPath: String?) {
    guard let outputPath else { return }
    try? "\(text)\n".write(toFile: outputPath, atomically: true, encoding: .utf8)
}

final class NotificationTestResult: @unchecked Sendable {
    private let lock = NSLock()
    private var storedResult: Result<Void, Error> = .success(())

    func store(_ result: Result<Void, Error>) {
        lock.lock()
        storedResult = result
        lock.unlock()
    }

    func load() -> Result<Void, Error> {
        lock.lock()
        let result = storedResult
        lock.unlock()
        return result
    }
}

func runNotificationTest(outputPath: String?) -> Int32 {
    LocalNotifier.configure()
    let semaphore = DispatchSemaphore(value: 0)
    let resultBox = NotificationTestResult()
    LocalNotifier.send(
        title: "CDX notification test",
        body: "Sound and macOS notification path are working."
    ) { notificationResult in
        resultBox.store(notificationResult)
        semaphore.signal()
    }
    _ = semaphore.wait(timeout: .now() + 10)
    switch resultBox.load() {
    case .success:
        print("notification=sent")
        writeTestResult("notification=sent", to: outputPath)
        return 0
    case .failure(let error):
        let message = "notification=failed \(error.localizedDescription)"
        fputs("\(message)\n", stderr)
        writeTestResult(message, to: outputPath)
        return 1
    }
}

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
