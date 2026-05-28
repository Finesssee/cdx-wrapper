import AppKit
import Foundation

if CommandLine.arguments.contains("--test-notification") {
    _ = NSApplication.shared
    let exitCode = runNotificationTest(outputPath: testOutputPath())
    exit(exitCode)
}

if CommandLine.arguments.contains("--test-usage") {
    let exitCode = runUsageTest()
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

func testNotificationSound() -> LocalNotifier.AlertSound {
    let args = CommandLine.arguments
    guard let index = args.firstIndex(of: "--test-notification-sound"),
          args.indices.contains(index + 1)
    else {
        return .normal
    }
    return LocalNotifier.AlertSound(rawValue: args[index + 1]) ?? .normal
}

func writeTestResult(_ text: String, to outputPath: String?) {
    guard let outputPath else { return }
    try? "\(text)\n".write(toFile: outputPath, atomically: true, encoding: .utf8)
}

final class AsyncTestResult: @unchecked Sendable {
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
    let resultBox = AsyncTestResult()
    LocalNotifier.send(
        title: "CDX notification test",
        body: "Sound and macOS notification path are working.",
        sound: testNotificationSound()
    ) { notificationResult in
        resultBox.store(notificationResult)
        semaphore.signal()
    }
    let deadline = Date().addingTimeInterval(10)
    while Date() < deadline {
        if semaphore.wait(timeout: .now()) == .success {
            break
        }
        RunLoop.current.run(mode: .default, before: Date().addingTimeInterval(0.05))
    }
    switch resultBox.load() {
    case .success:
        let toastDeadline = Date().addingTimeInterval(2)
        while Date() < toastDeadline {
            RunLoop.current.run(mode: .default, before: Date().addingTimeInterval(0.05))
        }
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

func runUsageTest() -> Int32 {
    let semaphore = DispatchSemaphore(value: 0)
    let resultBox = AsyncTestResult()
    Task.detached {
        do {
            let rows = try await CdxClient().usageRows()
            let errors = rows.filter { $0.error != nil }.map(\.account)
            print("usage_rows=\(rows.count) error_rows=\(errors.joined(separator: ","))")
            resultBox.store(.success(()))
        } catch {
            fputs("usage_test_failed \(error.localizedDescription)\n", stderr)
            resultBox.store(.failure(error))
        }
        semaphore.signal()
    }
    _ = semaphore.wait(timeout: .now() + 30)
    switch resultBox.load() {
    case .success:
        return 0
    case .failure:
        return 1
    }
}

if CommandLine.arguments.contains("--once") {
    let semaphore = DispatchSemaphore(value: 0)
    Task.detached {
        do {
            let state = try await CdxClient().loadState()
            let cli = state.activeCliAccount ?? "unknown"
            let desktop = state.desktopUsage?.desktopAccount
                ?? state.desktopUsage?.accountIdentity?.email
                ?? "unknown"
            let usageErrors = state.usageRows.filter { $0.error != nil }.count
            print("cli=\(cli) desktop=\(desktop) accounts=\(state.accounts.count) usage_rows=\(state.usageRows.count) usage_errors=\(usageErrors)")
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
