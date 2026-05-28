import Foundation

struct SwitcherState {
    var accounts: [AccountRow]
    var usageRows: [UsageRow]
    var activeCliAccount: String?
    var desktopUsage: DesktopUsage?
    var desktopStatus: DesktopStatus?

    var accountDisplays: [AccountDisplay] {
        let usageByAccount = Dictionary(uniqueKeysWithValues: usageRows.map { ($0.account, $0) })
        let usageByLane = Dictionary(grouping: usageRows, by: { $0.laneKey })
        return accounts.map { account in
            AccountDisplay(
                account: account,
                usage: usageByAccount[account.account]
                    ?? fallbackUsage(for: account, usageByLane: usageByLane)
            )
        }
    }

    var durableUsableAccountCount: Int {
        accounts.filter { $0.state.trimmingCharacters(in: .whitespacesAndNewlines) == "usable" }.count
    }

    var usableAccounts: [AccountDisplay] {
        accountDisplays.sorted(by: AccountSortMode.recommended.compare)
    }

    var suggestedAccount: AccountDisplay? {
        accountDisplays
            .filter(\.isSwitchable)
            .max { left, right in
                left.usageScore < right.usageScore
            }
    }

    var exhaustedAccounts: [AccountDisplay] {
        accountDisplays.filter { display in
            guard display.isUsable else { return false }
            if display.usage?.error != nil { return true }
            return display.fiveHourRemaining <= 0 || display.sevenDayRemaining <= 0
        }
    }

    private func fallbackUsage(for account: AccountRow, usageByLane: [String: [UsageRow]]) -> UsageRow? {
        guard account.state.trimmingCharacters(in: .whitespacesAndNewlines) == "usable" else {
            return nil
        }
        return usageByLane[account.laneKey]?
            .filter { $0.error == nil }
            .sorted { left, right in
                left.account.count == right.account.count
                    ? left.account.localizedCaseInsensitiveCompare(right.account) == .orderedAscending
                    : left.account.count > right.account.count
            }
            .first
    }
}

enum AccountSortMode: String, CaseIterable, Identifiable {
    case recommended
    case fiveHourLow
    case fiveHourHigh
    case sevenDayLow
    case sevenDayHigh
    case name

    var id: String { rawValue }

    var title: String {
        switch self {
        case .recommended: "Recommended"
        case .fiveHourLow: "5h Low"
        case .fiveHourHigh: "5h High"
        case .sevenDayLow: "7d Low"
        case .sevenDayHigh: "7d High"
        case .name: "Name"
        }
    }

    func sorted(_ accounts: [AccountDisplay]) -> [AccountDisplay] {
        accounts.sorted(by: compare)
    }

    func compare(_ left: AccountDisplay, _ right: AccountDisplay) -> Bool {
        if left.isSwitchable != right.isSwitchable {
            return left.isSwitchable && !right.isSwitchable
        }
        if left.isUsable != right.isUsable {
            return left.isUsable && !right.isUsable
        }
        switch self {
        case .recommended:
            if left.usage?.error == nil, right.usage?.error != nil { return true }
            if left.usage?.error != nil, right.usage?.error == nil { return false }
            if left.usageScore != right.usageScore {
                return left.usageScore > right.usageScore
            }
        case .fiveHourLow:
            if left.fiveHourRemaining != right.fiveHourRemaining {
                return left.fiveHourRemaining < right.fiveHourRemaining
            }
        case .fiveHourHigh:
            if left.fiveHourRemaining != right.fiveHourRemaining {
                return left.fiveHourRemaining > right.fiveHourRemaining
            }
        case .sevenDayLow:
            if left.sevenDayRemaining != right.sevenDayRemaining {
                return left.sevenDayRemaining < right.sevenDayRemaining
            }
        case .sevenDayHigh:
            if left.sevenDayRemaining != right.sevenDayRemaining {
                return left.sevenDayRemaining > right.sevenDayRemaining
            }
        case .name:
            break
        }
        return left.account.account.localizedCaseInsensitiveCompare(right.account.account) == .orderedAscending
    }
}

struct AccountDisplay: Identifiable {
    var id: String { account.account }
    let account: AccountRow
    let usage: UsageRow?

    var isUsable: Bool {
        effectiveState == "usable"
    }

    var isSwitchable: Bool {
        isUsable && temporaryUnavailableReason == nil
    }

    var effectivePlan: String {
        let plan = usage?.plan.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return plan.isEmpty ? account.plan : plan
    }

    var effectiveState: String {
        let accountState = account.state.trimmingCharacters(in: .whitespacesAndNewlines)
        let usageState = usage?.state.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if AccountDisplay.isUnavailableState(usageState) {
            return usageState
        }
        if AccountDisplay.isUnavailableState(accountState) {
            return accountState
        }
        return usageState.isEmpty ? accountState : usageState
    }

    private static func isUnavailableState(_ state: String) -> Bool {
        !state.isEmpty && state != "usable"
    }

    var isAuthExpired: Bool {
        effectiveState == "quarantined:auth_expired"
    }

    var temporaryUnavailableReason: String? {
        if !isUsable {
            return stateRecoveryText
        }
        if usage?.error != nil {
            return usageErrorRecoveryText
        }
        if sevenDayExhausted {
            return "7d exhausted until \(usage?.sevenDayResetLocal ?? "reset")"
        }
        if fiveHourExhausted {
            return "5h exhausted until \(usage?.fiveHourResetLocal ?? "reset")"
        }
        return nil
    }

    var stateRecoveryText: String {
        if effectiveState == "quarantined:auth_expired" {
            return "re-login required: run cdx login"
        }
        if effectiveState == "quarantined:subscription_inactive" || effectiveState == "quarantined:free_plan" || effectiveState == "free" {
            return "subscription inactive"
        }
        return effectiveState
    }

    var usageErrorRecoveryText: String {
        guard let error = usage?.error?.lowercased() else {
            return "usage unavailable"
        }
        if error.contains("token_expired")
            || error.contains("token_invalidated")
            || error.contains("401 unauthorized")
            || error.contains("unauthorized")
            || error.contains("authentication token")
        {
            return "re-login required"
        }
        if error.contains("free")
            || error.contains("subscription")
            || error.contains("inactive")
        {
            return "subscription inactive"
        }
        return "usage unavailable"
    }

    var fiveHourExhausted: Bool {
        UsagePercent.parse(usage?.fiveHourLeft).map { $0 <= 0 } ?? false
    }

    var sevenDayExhausted: Bool {
        UsagePercent.parse(usage?.sevenDayLeft).map { $0 <= 0 } ?? false
    }

    var fiveHourRemaining: Double {
        UsagePercent.parse(usage?.fiveHourLeft) ?? 0
    }

    var sevenDayRemaining: Double {
        UsagePercent.parse(usage?.sevenDayLeft) ?? 0
    }

    var usageScore: Double {
        min(fiveHourRemaining, sevenDayRemaining)
    }
}

enum UsageAlertSeverity: String {
    case exhausted
    case low
    case recovered

    var title: String {
        switch self {
        case .exhausted: "usage exhausted"
        case .low: "usage low"
        case .recovered: "usage reset"
        }
    }

    var notificationSound: LocalNotifier.AlertSound {
        switch self {
        case .exhausted:
            .exhausted
        case .recovered:
            .recovered
        case .low:
            .normal
        }
    }
}

struct UsageAlert: Identifiable {
    let account: AccountDisplay
    let severity: UsageAlertSeverity
    let window: String
    let remaining: String
    let reset: String
    let resetUnix: Int64?
    let suggestedAccount: String

    var id: String {
        "\(account.account.account):\(severity.rawValue):\(window):\(resetUnix.map(String.init) ?? reset)"
    }

    var title: String {
        "CDX \(severity.title): \(account.account.account)"
    }

    var body: String {
        switch severity {
        case .recovered:
            "\(window) reset to \(remaining). Best now: \(suggestedAccount). Next reset \(reset)."
        case .exhausted:
            "\(window) is exhausted until \(reset). Switch to \(suggestedAccount)."
        case .low:
            "\(window) has \(remaining) left until \(reset). Switch soon: \(suggestedAccount)."
        }
    }
}

enum UsagePercent {
    static func parse(_ value: String?) -> Double? {
        guard let value else { return nil }
        return Double(value.trimmingCharacters(in: CharacterSet(charactersIn: "% ")))
    }
}

struct AccountRow: Codable, Identifiable {
    var id: String { account }
    let account: String
    let email: String
    let plan: String
    let state: String
    let context: String?
    let markers: [String]
    let lastPlanSeenAt: String?

    enum CodingKeys: String, CodingKey {
        case account
        case email
        case plan
        case state
        case context
        case markers
        case lastPlanSeenAt = "last_plan_seen_at"
    }

    var laneKey: String {
        [
            email.trimmingCharacters(in: .whitespacesAndNewlines).lowercased(),
            plan.trimmingCharacters(in: .whitespacesAndNewlines).lowercased(),
            state.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        ].joined(separator: "|")
    }
}

struct UsageAllReport: Codable {
    let activeRestoredTo: String?
    let totalAccountsAll: Int
    let usableAccounts: Int
    let quarantinedOrNonusable: Int
    let rows: [UsageRow]

    enum CodingKeys: String, CodingKey {
        case activeRestoredTo = "active_restored_to"
        case totalAccountsAll = "total_accounts_all"
        case usableAccounts = "usable_accounts"
        case quarantinedOrNonusable = "quarantined_or_nonusable"
        case rows
    }
}

struct UsageRow: Codable {
    let account: String
    let email: String
    let plan: String
    let state: String
    let source: String?
    let fiveHourLeft: String?
    let fiveHourResetLocal: String?
    let fiveHourResetUnix: Int64?
    let sevenDayLeft: String?
    let sevenDayResetLocal: String?
    let sevenDayResetUnix: Int64?
    let error: String?

    enum CodingKeys: String, CodingKey {
        case account
        case email
        case plan
        case state
        case source
        case fiveHourLeft = "five_hour_left"
        case fiveHourResetLocal = "five_hour_reset_local"
        case fiveHourResetUnix = "five_hour_reset_unix"
        case sevenDayLeft = "seven_day_left"
        case sevenDayResetLocal = "seven_day_reset_local"
        case sevenDayResetUnix = "seven_day_reset_unix"
        case error
    }

    var laneKey: String {
        [
            email.trimmingCharacters(in: .whitespacesAndNewlines).lowercased(),
            plan.trimmingCharacters(in: .whitespacesAndNewlines).lowercased(),
            state.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        ].joined(separator: "|")
    }
}

struct DesktopUsage: Codable {
    let source: String
    let desktopHome: String
    let desktopAccount: String?
    let desktopAccountMatch: String?
    let accountIdentity: UsageAccountIdentity?
    let plan: String?
    let fiveHourLeft: String?
    let fiveHourResetLocal: String?
    let sevenDayLeft: String?
    let sevenDayResetLocal: String?

    enum CodingKeys: String, CodingKey {
        case source
        case desktopHome = "desktop_home"
        case desktopAccount = "desktop_account"
        case desktopAccountMatch = "desktop_account_match"
        case accountIdentity = "account_identity"
        case plan
        case fiveHourLeft = "five_hour_left"
        case fiveHourResetLocal = "five_hour_reset_local"
        case sevenDayLeft = "seven_day_left"
        case sevenDayResetLocal = "seven_day_reset_local"
    }
}

struct UsageAccountIdentity: Codable {
    let authMode: String?
    let email: String?
    let planType: String?

    enum CodingKeys: String, CodingKey {
        case authMode = "auth_mode"
        case email
        case planType = "plan_type"
    }
}

struct DesktopStatus: Codable {
    let desktopAppInstalled: Bool
    let desktopAppRunning: Bool
    let desktopAppServerRunning: Bool
    let desktopAuthExists: Bool
    let desktopControlSocketExists: Bool
    let liveProxyAvailable: Bool
    let note: String

    enum CodingKeys: String, CodingKey {
        case desktopAppInstalled = "desktop_app_installed"
        case desktopAppRunning = "desktop_app_running"
        case desktopAppServerRunning = "desktop_app_server_running"
        case desktopAuthExists = "desktop_auth_exists"
        case desktopControlSocketExists = "desktop_control_socket_exists"
        case liveProxyAvailable = "live_proxy_available"
        case note
    }
}
