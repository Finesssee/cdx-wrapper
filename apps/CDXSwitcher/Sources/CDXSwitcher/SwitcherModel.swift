import Foundation
import AppKit
import UserNotifications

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
    private var notifiedUsageKeys = Set<String>()

    init() {
        UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound]) { _, _ in }
    }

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
            notifyUsageChanges()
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
            notifyUsageChanges()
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

    private func notifyUsageChanges() {
        let exhausted = state.exhaustedAccounts
        guard !exhausted.isEmpty else { return }
        let suggested = state.suggestedAccount?.account.account ?? "none"
        for item in exhausted {
            let reset = exhaustedResetText(for: item)
            let key = "\(item.account.account):\(item.usage?.fiveHourLeft ?? "?"):\(item.usage?.sevenDayLeft ?? "?")"
            guard !notifiedUsageKeys.contains(key) else { continue }
            notifiedUsageKeys.insert(key)
            sendNotification(
                title: "CDX usage exhausted: \(item.account.account)",
                body: "5h \(item.usage?.fiveHourLeft ?? "?"), 7d \(item.usage?.sevenDayLeft ?? "?"). Reset \(reset). Suggested next: \(suggested)."
            )
        }
    }

    private func sendNotification(title: String, body: String) {
        NSSound(named: "Glass")?.play()
        let content = UNMutableNotificationContent()
        content.title = title
        content.body = body
        content.sound = .default
        let request = UNNotificationRequest(
            identifier: "cdx-usage-\(UUID().uuidString)",
            content: content,
            trigger: nil
        )
        UNUserNotificationCenter.current().add(request)
    }

    private func exhaustedResetText(for item: AccountDisplay) -> String {
        if item.fiveHourRemaining <= 0 {
            return item.usage?.fiveHourResetLocal ?? "unknown"
        }
        if item.sevenDayRemaining <= 0 {
            return item.usage?.sevenDayResetLocal ?? "unknown"
        }
        return item.usage?.fiveHourResetLocal
            ?? item.usage?.sevenDayResetLocal
            ?? "unknown"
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
