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
    state: String
) -> UsageRow {
    UsageRow(
        account: name,
        email: email ?? "\(name)@example.com",
        plan: plan,
        state: state,
        source: "test",
        fiveHourLeft: "100%",
        fiveHourResetLocal: "May 06 20:00",
        sevenDayLeft: "100%",
        sevenDayResetLocal: "May 13 20:00",
        error: nil
    )
}
