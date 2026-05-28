import Foundation
import AppKit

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
    @Published var sortMode: AccountSortMode = .recommended
    @Published var notificationsEnabled: Bool {
        didSet {
            UserDefaults.standard.set(notificationsEnabled, forKey: Self.notificationsEnabledKey)
        }
    }
    @Published private(set) var lastNotificationSummary: String?
    @Published private(set) var lastUsageUpdatedAt: Date?

    private let client = CdxClient()
    private var notifiedUsageKeys: Set<String>
    private var exhaustedUsageKeys: Set<String>
    private var lastSuppressedUsageReminderAt: Date?
    private static let notificationsEnabledKey = "cdx.notifications.enabled"
    private static let notifiedUsageKeysKey = "cdx.notifications.sentKeys"
    private static let exhaustedUsageKeysKey = "cdx.notifications.exhaustedKeys"
    private static let lowUsageThreshold = 10.0
    private static let recoveredUsageThreshold = 90.0
    private static let suppressedReminderCooldown: TimeInterval = 300

    init() {
        notificationsEnabled = UserDefaults.standard.object(forKey: Self.notificationsEnabledKey) as? Bool ?? true
        let storedKeys = UserDefaults.standard.stringArray(forKey: Self.notifiedUsageKeysKey) ?? []
        notifiedUsageKeys = Set(storedKeys)
        let storedExhaustedKeys = UserDefaults.standard.stringArray(forKey: Self.exhaustedUsageKeysKey) ?? []
        exhaustedUsageKeys = Set(storedExhaustedKeys)
        LocalNotifier.configure()
    }

    var sortedAccounts: [AccountDisplay] {
        sortMode.sorted(state.accountDisplays)
    }

    func refreshForOpen() async {
        await refreshFull()
    }

    func refresh() async {
        isLoading = true
        errorMessage = nil
        do {
            let base = try await client.loadBaseState()
            let cachedRows = (try? await client.usageRows(cached: true)) ?? state.usageRows
            state = SwitcherState(
                accounts: base.accounts,
                usageRows: cachedRows,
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
        errorMessage = nil
        do {
            let base = try await client.loadBaseState()
            let cachedRows = (try? await client.usageRows(cached: true)) ?? state.usageRows
            state = SwitcherState(
                accounts: base.accounts,
                usageRows: cachedRows,
                activeCliAccount: base.activeCliAccount,
                desktopUsage: base.desktopUsage,
                desktopStatus: base.desktopStatus
            )
            message = "Updated \(Date().formatted(date: .omitted, time: .shortened))"
        } catch {
            show(error)
        }
        isLoading = false
        if errorMessage == nil {
            Task { await refreshUsage(showLockErrors: false) }
        }
    }

    func refreshUsage(showLockErrors: Bool = true, updateMessage: Bool = true) async {
        guard !isRefreshingUsage else { return }
        isRefreshingUsage = true
        if showLockErrors || isUsageLockError(errorMessage) {
            errorMessage = nil
        }
        do {
            let rows = try await client.usageRows()
            let base = try await client.loadBaseState()
            state = SwitcherState(
                accounts: base.accounts,
                usageRows: rows,
                activeCliAccount: base.activeCliAccount,
                desktopUsage: base.desktopUsage,
                desktopStatus: base.desktopStatus
            )
            lastUsageUpdatedAt = Date()
            if updateMessage {
                message = "Usage updated \(Date().formatted(date: .omitted, time: .shortened))"
            }
            notifyUsageChanges(forceReminder: showLockErrors)
        } catch {
            if isUsageLockError(error.localizedDescription) {
                if showLockErrors {
                    show(error)
                } else {
                    if updateMessage {
                        message = "Usage busy; keeping last snapshot"
                    }
                    errorMessage = nil
                }
            } else {
                show(error)
            }
        }
        isRefreshingUsage = false
    }

    func useCli(_ account: String) async {
        await perform("CLI account set to \(account)") {
            try await self.client.useCliAccount(account)
        }
    }

    func useDesktop(_ account: String) async {
        await perform("Desktop auth set to \(account). Quit and reopen Codex.app if the visible account does not change.") {
            try await self.client.useDesktopAccount(account)
        }
    }

    func reauth(_ account: String) {
        client.reauthAccount(account)
        message = "Reauth started for \(account). Refresh after login finishes."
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
        let usageErrors = state.usageRows.filter { $0.error != nil }.count
        return "cli=\(cli) desktop=\(desktop) accounts=\(state.accounts.count) usage_rows=\(state.usageRows.count) usage_errors=\(usageErrors)"
    }

    func testNotification() {
        LocalNotifier.send(
            title: "CDX alert test",
            body: "Notifications and sound are working. Suggested account alerts will use this path."
        ) { result in
            Task { @MainActor in
                switch result {
                case .success:
                    self.lastNotificationSummary = "Sent test alert \(Date().formatted(date: .omitted, time: .shortened))"
                    self.message = "Sent native macOS test alert"
                case .failure(let error):
                    self.lastNotificationSummary = error.localizedDescription
                    self.message = error.localizedDescription
                }
            }
        }
    }

    private func notifyUsageChanges(forceReminder: Bool) {
        guard notificationsEnabled else { return }
        let alerts = recoveryAlerts() + usageAlerts()
        guard !alerts.isEmpty else { return }
        var sentAlert = false
        var suppressedAlerts = [UsageAlert]()
        for alert in alerts {
            guard !notifiedUsageKeys.contains(alert.id) else {
                suppressedAlerts.append(alert)
                continue
            }
            notifiedUsageKeys.insert(alert.id)
            if alert.severity == .exhausted {
                exhaustedUsageKeys.insert(exhaustionKey(account: alert.account.account.account, window: alert.window))
            }
            LocalNotifier.send(title: alert.title, body: alert.body, sound: alert.severity.notificationSound)
            lastNotificationSummary = "\(alert.account.account.account): \(alert.window) \(alert.remaining), reset \(alert.reset)"
            sentAlert = true
        }
        if forceReminder, !sentAlert {
            remindAboutSuppressedUsageAlerts(suppressedAlerts)
        }
        persistNotifiedKeys()
        persistExhaustedUsageKeys()
    }

    private func remindAboutSuppressedUsageAlerts(_ alerts: [UsageAlert]) {
        let activeAlerts = alerts.filter { $0.severity != .recovered }
        guard !activeAlerts.isEmpty else { return }
        if let lastSuppressedUsageReminderAt,
           Date().timeIntervalSince(lastSuppressedUsageReminderAt) < Self.suppressedReminderCooldown
        {
            return
        }
        lastSuppressedUsageReminderAt = Date()
        let exhaustedCount = activeAlerts.filter { $0.severity == .exhausted }.count
        let lowCount = activeAlerts.filter { $0.severity == .low }.count
        let lead = activeAlerts.sorted { lhs, rhs in
            if lhs.severity == rhs.severity {
                if resetSortKey(lhs) != resetSortKey(rhs) {
                    return resetSortKey(lhs) < resetSortKey(rhs)
                }
                return lhs.account.account.account < rhs.account.account.account
            }
            return lhs.severity == .exhausted
        }[0]
        let suggested = state.suggestedAccount?.account.account ?? "no fresh account available"
        let title = exhaustedCount > 0 ? "CDX usage still exhausted" : "CDX usage still low"
        let body = "\(exhaustedCount) exhausted, \(lowCount) low. Earliest reset: \(lead.account.account.account) \(lead.window) at \(lead.reset). Use: \(suggested)."
        LocalNotifier.send(title: title, body: body, sound: lead.severity.notificationSound)
        lastNotificationSummary = body
    }

    private func resetSortKey(_ alert: UsageAlert) -> Date {
        alert.resetUnix.map { Date(timeIntervalSince1970: TimeInterval($0)) } ?? .distantFuture
    }

    private func usageAlerts() -> [UsageAlert] {
        let suggested = state.suggestedAccount?.account.account ?? "no fresh account available"
        return state.accountDisplays
            .filter { $0.isUsable && $0.usage?.error == nil }
            .flatMap { item in
                usageAlerts(for: item, suggested: suggested)
            }
    }

    private func usageAlerts(for item: AccountDisplay, suggested: String) -> [UsageAlert] {
        var alerts = [UsageAlert]()
        if let alert = usageAlert(
            item: item,
            window: "5h",
            remainingValue: item.fiveHourRemaining,
            remainingLabel: item.usage?.fiveHourLeft,
            reset: item.usage?.fiveHourResetLocal,
            resetUnix: item.usage?.fiveHourResetUnix,
            suggested: suggested
        ) {
            alerts.append(alert)
        }
        if let alert = usageAlert(
            item: item,
            window: "7d",
            remainingValue: item.sevenDayRemaining,
            remainingLabel: item.usage?.sevenDayLeft,
            reset: item.usage?.sevenDayResetLocal,
            resetUnix: item.usage?.sevenDayResetUnix,
            suggested: suggested
        ) {
            alerts.append(alert)
        }
        return alerts
    }

    private func recoveryAlerts() -> [UsageAlert] {
        let suggested = state.suggestedAccount?.account.account ?? "no fresh account available"
        return state.accountDisplays
            .filter { $0.isUsable && $0.usage?.error == nil }
            .flatMap { item in
                recoveryAlerts(for: item, suggested: suggested)
            }
    }

    private func recoveryAlerts(for item: AccountDisplay, suggested: String) -> [UsageAlert] {
        [
            recoveryAlert(
                item: item,
                window: "5h",
                remainingValue: item.fiveHourRemaining,
                remainingLabel: item.usage?.fiveHourLeft,
                reset: item.usage?.fiveHourResetLocal,
                resetUnix: item.usage?.fiveHourResetUnix,
                suggested: suggested
            ),
            recoveryAlert(
                item: item,
                window: "7d",
                remainingValue: item.sevenDayRemaining,
                remainingLabel: item.usage?.sevenDayLeft,
                reset: item.usage?.sevenDayResetLocal,
                resetUnix: item.usage?.sevenDayResetUnix,
                suggested: suggested
            )
        ]
        .compactMap(\.self)
    }

    private func recoveryAlert(
        item: AccountDisplay,
        window: String,
        remainingValue: Double,
        remainingLabel: String?,
        reset: String?,
        resetUnix: Int64?,
        suggested: String
    ) -> UsageAlert? {
        let key = exhaustionKey(account: item.account.account, window: window)
        guard exhaustedUsageKeys.contains(key) else { return nil }
        guard let remainingLabel, remainingValue >= Self.recoveredUsageThreshold else { return nil }
        exhaustedUsageKeys.remove(key)
        return UsageAlert(
            account: item,
            severity: .recovered,
            window: window,
            remaining: remainingLabel,
            reset: reset ?? "unknown",
            resetUnix: resetUnix,
            suggestedAccount: suggested
        )
    }

    private func usageAlert(
        item: AccountDisplay,
        window: String,
        remainingValue: Double,
        remainingLabel: String?,
        reset: String?,
        resetUnix: Int64?,
        suggested: String
    ) -> UsageAlert? {
        guard let remainingLabel else { return nil }
        let severity: UsageAlertSeverity
        if remainingValue <= 0 {
            severity = .exhausted
        } else if remainingValue <= Self.lowUsageThreshold {
            severity = .low
        } else {
            return nil
        }
        return UsageAlert(
            account: item,
            severity: severity,
            window: window,
            remaining: remainingLabel,
            reset: reset ?? "unknown",
            resetUnix: resetUnix,
            suggestedAccount: suggested
        )
    }

    private func exhaustionKey(account: String, window: String) -> String {
        "\(account):\(window)"
    }

    private func persistNotifiedKeys() {
        let keys = Array(notifiedUsageKeys).suffix(200)
        UserDefaults.standard.set(Array(keys), forKey: Self.notifiedUsageKeysKey)
    }

    private func persistExhaustedUsageKeys() {
        UserDefaults.standard.set(Array(exhaustedUsageKeys), forKey: Self.exhaustedUsageKeysKey)
    }

    private func perform(_ success: String, operation: @escaping () async throws -> Void) async {
        isLoading = true
        errorMessage = nil
        do {
            try await operation()
            message = success
            let base = try await client.loadBaseState()
            state = SwitcherState(
                accounts: base.accounts,
                usageRows: state.usageRows,
                activeCliAccount: base.activeCliAccount,
                desktopUsage: base.desktopUsage,
                desktopStatus: base.desktopStatus
            )
        } catch {
            show(error)
        }
        isLoading = false
        if errorMessage == nil {
            Task { await refreshUsage(showLockErrors: false, updateMessage: false) }
        }
    }

    private func show(_ error: Error) {
        let description = error.localizedDescription
        if isUsageLockError(description) {
            errorMessage = "Usage refresh is busy because another cdx session holds the lock. Switching still works; close or wait for that session, then refresh usage."
        } else {
            errorMessage = description
        }
    }

    private func isUsageLockError(_ description: String?) -> Bool {
        description?.contains("another cdx-managed Codex session is running") == true
    }
}
