import Foundation

enum CdxClientError: LocalizedError {
    case commandFailed(command: String, status: Int32, output: String)
    case missingData(command: String)

    var errorDescription: String? {
        switch self {
        case let .commandFailed(command, status, output):
            return "\(command) failed with status \(status): \(output)"
        case let .missingData(command):
            return "\(command) returned no output"
        }
    }
}

struct CdxClient {
    var cdxPath: String = "\(NSHomeDirectory())/.local/bin/cdx"

    func loadState() async throws -> SwitcherState {
        let base = try await loadBaseState()
        let usage = try await usageAll()
        return SwitcherState(
            accounts: base.accounts,
            usageRows: usage.rows,
            activeCliAccount: base.activeCliAccount,
            desktopUsage: base.desktopUsage,
            desktopStatus: base.desktopStatus
        )
    }

    func loadBaseState() async throws -> SwitcherState {
        async let accounts = listAccounts()
        async let cli = activeCliAccount()
        let loadedAccounts = try await accounts
        let loadedCli = try await cli
        let desktop = try await desktopUsage()
        let status = try await desktopStatus()

        return SwitcherState(
            accounts: loadedAccounts,
            usageRows: [],
            activeCliAccount: loadedCli?.account,
            desktopUsage: desktop,
            desktopStatus: status
        )
    }

    func listAccounts() async throws -> [AccountRow] {
        try await decode([AccountRow].self, args: ["list", "--all", "--json"])
    }

    func usageAll(cached: Bool = false) async throws -> UsageAllReport {
        var args = ["usage", "--all", "--json"]
        if cached {
            args.insert("--cached", at: 2)
        }
        return try await decode(UsageAllReport.self, args: args)
    }

    func usageRows(cached: Bool = false) async throws -> [UsageRow] {
        try await usageAll(cached: cached).rows
    }

    func activeCliAccount() async throws -> AccountRow? {
        do {
            return try await decode(AccountRow.self, args: ["active", "--json"])
        } catch {
            return nil
        }
    }

    func desktopUsage() async throws -> DesktopUsage? {
        do {
            return try await decode(DesktopUsage.self, args: ["app", "active", "--json"])
        } catch {
            return nil
        }
    }

    func desktopStatus() async throws -> DesktopStatus? {
        do {
            return try await decode(DesktopStatus.self, args: ["app", "status", "--json"])
        } catch {
            return nil
        }
    }

    func useCliAccount(_ account: String) async throws {
        _ = try await run(args: ["use", account])
    }

    func useDesktopAccount(_ account: String) async throws {
        _ = try await run(args: ["app", "use", account, "--json"])
    }

    func openCodexApp() {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/open")
        process.arguments = ["-a", "Codex"]
        try? process.run()
    }

    func restartCodexApp() {
        let script = """
        tell application "Codex" to quit
        delay 1
        tell application "Codex" to activate
        """
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/osascript")
        process.arguments = ["-e", script]
        try? process.run()
    }

    func reauthAccount(_ account: String) {
        openTerminal(command: "\(waitForCdxLockCommand())cdx login --account \(shellQuoted(account))")
    }

    func addAccounts() {
        openTerminal(command: "\(waitForCdxLockCommand())cdx login --bulk")
    }

    private func waitForCdxLockCommand() -> String {
        #"while [ -f "$HOME/.codex-accounts/.lock" ]; do command=$(sed -n 's/.*"command"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$HOME/.codex-accounts/.lock" | head -1); pid=$(sed -n 's/.*"pid"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$HOME/.codex-accounts/.lock" | head -1); if [ "$command" != "cdxusage" ] || [ -z "$pid" ] || ! kill -0 "$pid" 2>/dev/null; then break; fi; echo "Waiting for cdx usage refresh to finish..."; sleep 1; done; "#
    }

    private func openTerminal(command: String) {
        let escaped = command
            .replacingOccurrences(of: "\\", with: "\\\\")
            .replacingOccurrences(of: "\"", with: "\\\"")
        let script = """
        tell application "Terminal"
          activate
          do script "\(escaped)"
        end tell
        """
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/osascript")
        process.arguments = ["-e", script]
        try? process.run()
    }

    private func shellQuoted(_ value: String) -> String {
        "'\(value.replacingOccurrences(of: "'", with: "'\\''"))'"
    }

    private func decode<T: Decodable>(_ type: T.Type, args: [String]) async throws -> T {
        let data = try await run(args: args, allowJsonOnFailure: args.contains("--json"))
        return try JSONDecoder().decode(T.self, from: data)
    }

    @discardableResult
    private func run(args: [String], allowJsonOnFailure: Bool = false) async throws -> Data {
        try await Task.detached(priority: .userInitiated) {
            let process = Process()
            process.executableURL = URL(fileURLWithPath: "/usr/bin/env")
            process.arguments = [cdxPath] + args
            process.environment = commandEnvironment()

            let pipe = Pipe()
            process.standardOutput = pipe
            process.standardError = pipe

            try process.run()
            process.waitUntilExit()

            let data = pipe.fileHandleForReading.readDataToEndOfFile()
            let output = String(data: data, encoding: .utf8) ?? ""
            let trimmedOutput = output.trimmingCharacters(in: .whitespacesAndNewlines)
            if process.terminationStatus != 0,
               allowJsonOnFailure,
               trimmedOutput.first == "{" || trimmedOutput.first == "["
            {
                return data
            }
            guard process.terminationStatus == 0 else {
                throw CdxClientError.commandFailed(
                    command: ([cdxPath] + args).joined(separator: " "),
                    status: process.terminationStatus,
                    output: output.trimmingCharacters(in: .whitespacesAndNewlines)
                )
            }
            guard !data.isEmpty else {
                throw CdxClientError.missingData(command: ([cdxPath] + args).joined(separator: " "))
            }
            return data
        }.value
    }

    private func commandEnvironment() -> [String: String] {
        var environment = ProcessInfo.processInfo.environment
        let extraPath = [
            "\(NSHomeDirectory())/.local/bin",
            "\(NSHomeDirectory())/.cargo/bin",
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/usr/bin",
            "/bin",
            "/usr/sbin",
            "/sbin",
        ].joined(separator: ":")
        let currentPath = environment["PATH"] ?? ""
        environment["PATH"] = currentPath.isEmpty ? extraPath : "\(extraPath):\(currentPath)"
        return environment
    }
}
