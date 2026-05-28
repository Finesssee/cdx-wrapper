import XCTest
@testable import CDXSwitcher

final class ModelsTests: XCTestCase {
    func testAccountQuarantineWinsOverUsableUsageRowsAfterRefresh() {
        let state = SwitcherState(
            accounts: [
                account("expired-a", state: "quarantined:auth_expired"),
                account("expired-b", state: "quarantined:auth_expired"),
                account("free-a", plan: "free", state: "quarantined:free_plan"),
                account("usable-a", state: "usable")
            ],
            usageRows: [
                usage("expired-a", state: "usable"),
                usage("expired-b", state: "usable"),
                usage("free-a", plan: "team", state: "usable"),
                usage("usable-a", state: "usable")
            ],
            activeCliAccount: nil,
            desktopUsage: nil,
            desktopStatus: nil
        )

        let displays = Dictionary(uniqueKeysWithValues: state.accountDisplays.map { ($0.account.account, $0) })

        XCTAssertEqual(displays["expired-a"]?.effectiveState, "quarantined:auth_expired")
        XCTAssertEqual(displays["expired-b"]?.effectiveState, "quarantined:auth_expired")
        XCTAssertEqual(displays["free-a"]?.effectiveState, "quarantined:free_plan")
        XCTAssertEqual(displays["usable-a"]?.effectiveState, "usable")
        XCTAssertEqual(displays["expired-a"]?.isAuthExpired, true)
        XCTAssertEqual(displays["expired-b"]?.isAuthExpired, true)
        XCTAssertEqual(displays["expired-a"]?.isSwitchable, false)
        XCTAssertEqual(displays["expired-b"]?.isSwitchable, false)
        XCTAssertEqual(state.durableUsableAccountCount, 1)
    }

    func testUsageQuarantineAppliesWhenAccountListHasNotReloadedYet() {
        let display = AccountDisplay(
            account: account("expired-from-usage", state: "usable"),
            usage: usage("expired-from-usage", state: "quarantined:auth_expired")
        )

        XCTAssertEqual(display.effectiveState, "quarantined:auth_expired")
        XCTAssertEqual(display.isAuthExpired, true)
        XCTAssertEqual(display.isSwitchable, false)
    }

    func testLiveFreeUsageOverridesStaleAuthExpiredAccountState() {
        let display = AccountDisplay(
            account: account("expired-plus", plan: "plus", state: "quarantined:auth_expired"),
            usage: usage("expired-plus", plan: "free", state: "quarantined:subscription_inactive")
        )

        XCTAssertEqual(display.effectivePlan, "free")
        XCTAssertEqual(display.effectiveState, "quarantined:subscription_inactive")
        XCTAssertEqual(display.isAuthExpired, false)
        XCTAssertEqual(display.temporaryUnavailableReason, "subscription inactive")
    }

    func testOnlyAuthErrorsAskForReauth() {
        let authDisplay = AccountDisplay(
            account: account("bad-token", state: "usable"),
            usage: usage("bad-token", state: "usable", error: "401 Unauthorized token_expired")
        )
        let transientDisplay = AccountDisplay(
            account: account("network-bad", state: "usable"),
            usage: usage("network-bad", state: "usable", error: "request timed out")
        )

        XCTAssertEqual(authDisplay.temporaryUnavailableReason, "re-login required")
        XCTAssertEqual(transientDisplay.temporaryUnavailableReason, "usage unavailable")
    }

    func testDuplicateUsableLabelsShareCanonicalUsageRow() {
        let state = SwitcherState(
            accounts: [
                account("chatgpt-com-p2063", email: "chatgpt.com.p2063@southernwind.xyz", state: "usable"),
                account(
                    "chatgpt-com-p2063--team-personal-org-5edxe",
                    email: "chatgpt.com.p2063@southernwind.xyz",
                    state: "usable"
                )
            ],
            usageRows: [
                usage(
                    "chatgpt-com-p2063--team-personal-org-5edxe",
                    email: "chatgpt.com.p2063@southernwind.xyz",
                    state: "usable"
                )
            ],
            activeCliAccount: nil,
            desktopUsage: nil,
            desktopStatus: nil
        )

        let displays = Dictionary(uniqueKeysWithValues: state.accountDisplays.map { ($0.account.account, $0) })

        XCTAssertEqual(displays["chatgpt-com-p2063"]?.usage?.fiveHourLeft, "100%")
        XCTAssertEqual(
            displays["chatgpt-com-p2063"]?.usage?.account,
            "chatgpt-com-p2063--team-personal-org-5edxe"
        )
        XCTAssertEqual(
            displays["chatgpt-com-p2063--team-personal-org-5edxe"]?.usage?.account,
            "chatgpt-com-p2063--team-personal-org-5edxe"
        )
    }

    func testUsageAlertCopyDoesNotCallExhaustedAccountNext() {
        let display = AccountDisplay(
            account: account("spent-account", state: "usable"),
            usage: usage("spent-account", state: "usable")
        )
        let alert = UsageAlert(
            account: display,
            severity: .exhausted,
            window: "5h",
            remaining: "0%",
            reset: "May 21 05:48",
            resetUnix: 1_779_344_880,
            suggestedAccount: "fresh-account"
        )

        XCTAssertEqual(alert.body, "5h is exhausted until May 21 05:48. Switch to fresh-account.")
        XCTAssertFalse(alert.body.contains("Next:"))
    }

    func testRecoveredAlertCopyNamesBestAccount() {
        let display = AccountDisplay(
            account: account("reset-account", state: "usable"),
            usage: usage("reset-account", state: "usable")
        )
        let alert = UsageAlert(
            account: display,
            severity: .recovered,
            window: "7d",
            remaining: "100%",
            reset: "May 28 05:48",
            resetUnix: 1_779_949_680,
            suggestedAccount: "reset-account"
        )

        XCTAssertEqual(alert.body, "7d reset to 100%. Best now: reset-account. Next reset May 28 05:48.")
    }
}

private func account(
    _ name: String,
    email: String? = nil,
    plan: String = "team",
    state: String
) -> AccountRow {
    AccountRow(
        account: name,
        email: email ?? "\(name)@example.com",
        plan: plan,
        state: state,
        context: nil,
        markers: [],
        lastPlanSeenAt: nil
    )
}

private func usage(
    _ name: String,
    email: String? = nil,
    plan: String = "team",
    state: String,
    error: String? = nil
) -> UsageRow {
    UsageRow(
        account: name,
        email: email ?? "\(name)@example.com",
        plan: plan,
        state: state,
        source: "test",
        fiveHourLeft: "100%",
        fiveHourResetLocal: "May 06 20:00",
        fiveHourResetUnix: 1_778_092_400,
        sevenDayLeft: "100%",
        sevenDayResetLocal: "May 13 20:00",
        sevenDayResetUnix: 1_778_697_600,
        error: error
    )
}
