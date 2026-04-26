import Foundation

struct SwitcherState {
    var accounts: [AccountRow]
    var usageRows: [UsageRow]
    var activeCliAccount: String?
    var desktopUsage: DesktopUsage?
    var desktopStatus: DesktopStatus?

    var usableAccounts: [AccountDisplay] {
        let usageByAccount = Dictionary(uniqueKeysWithValues: usageRows.map { ($0.account, $0) })
        return accounts
            .map { AccountDisplay(account: $0, usage: usageByAccount[$0.account]) }
            .sorted { left, right in
                if left.isUsable != right.isUsable {
                    return left.isUsable && !right.isUsable
                }
                return left.account.account.localizedCaseInsensitiveCompare(right.account.account) == .orderedAscending
            }
    }

    var suggestedAccount: AccountDisplay? {
        usableAccounts
            .filter { $0.isUsable && $0.usage?.error == nil }
            .max { left, right in
                left.usageScore < right.usageScore
            }
    }

    var exhaustedAccounts: [AccountDisplay] {
        usableAccounts.filter { display in
            guard display.isUsable else { return false }
            if display.usage?.error != nil { return true }
            return display.fiveHourRemaining <= 0 || display.sevenDayRemaining <= 0
        }
    }
}

struct AccountDisplay: Identifiable {
    var id: String { account.account }
    let account: AccountRow
    let usage: UsageRow?

    var isUsable: Bool {
        account.state == "usable"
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
    let sevenDayLeft: String?
    let sevenDayResetLocal: String?
    let error: String?

    enum CodingKeys: String, CodingKey {
        case account
        case email
        case plan
        case state
        case source
        case fiveHourLeft = "five_hour_left"
        case fiveHourResetLocal = "five_hour_reset_local"
        case sevenDayLeft = "seven_day_left"
        case sevenDayResetLocal = "seven_day_reset_local"
        case error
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
