import Foundation

@MainActor
final class SwitcherModel: ObservableObject {
    @Published private(set) var state = SwitcherState(
        accounts: [],
        usageRows: [],
        activeCliAccount: nil,
        desktopUsage: nil,
        desktopStatus: nil
    )
    @Published private(set) var isLoading = false
    @Published private(set) var isRefreshingUsage = false
    @Published var message: String?
    @Published var errorMessage: String?

    private let client = CdxClient()

    func refreshForOpen() async {
        await refresh()
        guard state.usageRows.isEmpty else { return }
        await refreshUsage()
    }

    func refresh() async {
        isLoading = true
        errorMessage = nil
        do {
            let base = try await client.loadBaseState()
            state = SwitcherState(
                accounts: base.accounts,
                usageRows: state.usageRows,
                activeCliAccount: base.activeCliAccount,
                desktopUsage: base.desktopUsage,
                desktopStatus: base.desktopStatus
            )
            message = "Updated \(Date().formatted(date: .omitted, time: .shortened))"
        } catch {
            show(error)
        }
        isLoading = false
    }

    func refreshFull() async {
        isLoading = true
        isRefreshingUsage = true
        errorMessage = nil
        do {
            state = try await client.loadState()
            message = "Updated \(Date().formatted(date: .omitted, time: .shortened))"
        } catch {
            show(error)
        }
        isRefreshingUsage = false
        isLoading = false
    }

    func refreshUsage() async {
        guard !isRefreshingUsage else { return }
        isRefreshingUsage = true
        errorMessage = nil
        do {
            let rows = try await client.usageRows()
            state = SwitcherState(
                accounts: state.accounts,
                usageRows: rows,
                activeCliAccount: state.activeCliAccount,
                desktopUsage: state.desktopUsage,
                desktopStatus: state.desktopStatus
            )
            message = "Usage updated \(Date().formatted(date: .omitted, time: .shortened))"
        } catch {
            show(error)
        }
        isRefreshingUsage = false
    }

    func useCli(_ account: String) async {
        await perform("CLI account set to \(account)") {
            try await self.client.useCliAccount(account)
        }
    }

    func useDesktop(_ account: String) async {
        await perform("Desktop auth set to \(account). Restart Codex.app if the open window still shows the old account.") {
            try await self.client.useDesktopAccount(account)
        }
    }

    func openCodexApp() {
        client.openCodexApp()
    }

    func restartCodexApp() {
        client.restartCodexApp()
    }

    func addAccounts() {
        client.addAccounts()
    }

    func diagnosticSummary() -> String {
        let cli = state.activeCliAccount ?? "unknown"
        let desktop = state.desktopUsage?.desktopAccount
            ?? state.desktopUsage?.accountIdentity?.email
            ?? "unknown"
        return "cli=\(cli) desktop=\(desktop) accounts=\(state.accounts.count)"
    }

    private func perform(_ success: String, operation: @escaping () async throws -> Void) async {
        isLoading = true
        errorMessage = nil
        do {
            try await operation()
            message = success
            state = try await client.loadBaseState()
        } catch {
            show(error)
        }
        isLoading = false
    }

    private func show(_ error: Error) {
        let description = error.localizedDescription
        if description.contains("another cdx-managed Codex session is running") {
            errorMessage = "Usage refresh is busy because another cdx session holds the lock. Switching still works; close or wait for that session, then refresh usage."
        } else {
            errorMessage = description
        }
    }
}
