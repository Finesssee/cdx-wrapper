import SwiftUI

struct SwitcherView: View {
    @ObservedObject var model: SwitcherModel

    var body: some View {
        VStack(spacing: 0) {
            header
            Divider()
            controls
            Divider()
            accountList
            Divider()
            footer
        }
        .frame(minWidth: 560, minHeight: 620)
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(alignment: .center, spacing: 12) {
                VStack(alignment: .leading, spacing: 3) {
                    Text("CDX")
                        .font(.system(size: 20, weight: .semibold))
                    Text(statusLine)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
                Spacer()
                Button {
                    Task { await model.refreshFull() }
                } label: {
                    if model.isLoading || model.isRefreshingUsage {
                        ProgressView()
                            .controlSize(.small)
                            .frame(width: 16, height: 16)
                    } else {
                        Image(systemName: "arrow.clockwise")
                    }
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .help("Refresh")
            }

            HStack(spacing: 8) {
                ActiveAccountPill(title: "CLI", value: model.state.activeCliAccount ?? "unknown")
                ActiveAccountPill(title: "Desktop", value: desktopDisplay)
            }

            if let suggestion = model.state.suggestedAccount {
                HStack(spacing: 8) {
                    Image(systemName: "sparkle.magnifyingglass")
                        .foregroundStyle(.green)
                    Text("Use next")
                        .foregroundStyle(.secondary)
                    Text(suggestion.account.account)
                        .fontWeight(.medium)
                        .lineLimit(1)
                        .truncationMode(.middle)
                    Spacer(minLength: 8)
                    UsagePair(
                        fiveHour: suggestion.usage?.fiveHourLeft,
                        sevenDay: suggestion.usage?.sevenDayLeft,
                        fiveHourReset: suggestion.usage?.fiveHourResetLocal,
                        sevenDayReset: suggestion.usage?.sevenDayResetLocal
                    )
                }
                .font(.caption)
                .padding(.vertical, 2)
            }
        }
        .padding(.horizontal, 16)
        .padding(.top, 14)
        .padding(.bottom, 12)
    }

    private var controls: some View {
        HStack(spacing: 10) {
            Picker("Sort", selection: $model.sortMode) {
                ForEach(AccountSortMode.allCases) { mode in
                    Text(mode.title).tag(mode)
                }
            }
            .pickerStyle(.menu)
            .frame(width: 150)
            .labelsHidden()

            Text(usageStatusText)
                .font(.caption)
                .foregroundStyle(.secondary)
                .lineLimit(1)
                .truncationMode(.middle)

            Spacer(minLength: 8)

            Toggle("Alerts", isOn: $model.notificationsEnabled)
                .toggleStyle(.checkbox)
                .font(.caption)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 8)
    }

    private var accountList: some View {
        ScrollView {
            LazyVStack(spacing: 0) {
                ForEach(model.sortedAccounts) { item in
                    AccountRowView(
                        item: item,
                        activeCliAccount: model.state.activeCliAccount,
                        desktopAccount: model.state.desktopUsage?.desktopAccount,
                        isLoading: model.isLoading,
                        useCli: {
                            Task { await model.useCli(item.account.account) }
                        },
                        useDesktop: {
                            Task { await model.useDesktop(item.account.account) }
                        },
                        reauth: {
                            model.reauth(item.account.account)
                        }
                    )
                    if item.id != model.sortedAccounts.last?.id {
                        Divider()
                            .padding(.leading, 16)
                    }
                }
            }
            .background(Color(nsColor: .textBackgroundColor))
            .clipShape(RoundedRectangle(cornerRadius: 8))
            .overlay(
                RoundedRectangle(cornerRadius: 8)
                    .stroke(Color(nsColor: .separatorColor), lineWidth: 0.5)
            )
            .padding(12)
        }
    }

    private var footer: some View {
        HStack(spacing: 10) {
            footerMessage
            Spacer(minLength: 10)

            Button {
                Task { await model.refreshUsage() }
            } label: {
                if model.isRefreshingUsage {
                    ProgressView()
                        .controlSize(.small)
                        .frame(width: 16, height: 16)
                } else {
                    Label("Usage", systemImage: "gauge.with.dots.needle.67percent")
                }
            }
            .buttonStyle(.bordered)
            .controlSize(.small)
            .help("Refresh usage")

            Menu {
                Button("Open Codex.app") {
                    model.openCodexApp()
                }
                Button("Restart Codex.app") {
                    model.restartCodexApp()
                }
                Divider()
                Button("Add Accounts") {
                    model.addAccounts()
                }
                Button("Test Alert") {
                    model.testNotification()
                }
                Divider()
                Button("Quit") {
                    NSApp.terminate(nil)
                }
            } label: {
                Image(systemName: "ellipsis.circle")
            }
            .menuStyle(.button)
            .controlSize(.small)
            .help("More actions")
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
    }

    @ViewBuilder
    private var footerMessage: some View {
        if let error = model.errorMessage {
            Text(error)
                .font(.caption)
                .foregroundStyle(error.contains("Usage refresh is busy") ? .orange : .red)
                .lineLimit(2)
        } else if let message = model.message {
            Text(message)
                .font(.caption)
                .foregroundStyle(.secondary)
                .lineLimit(2)
        } else {
            Text("Ready")
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }

    private var desktopDisplay: String {
        if let account = model.state.desktopUsage?.desktopAccount {
            return account
        }
        return model.state.desktopUsage?.accountIdentity?.email ?? "unknown"
    }

    private var statusLine: String {
        let usable = model.state.accountDisplays.filter(\.isUsable).count
        let total = model.state.accounts.count
        let desktop = model.state.desktopStatus?.desktopAppRunning == true ? "Desktop on" : "Desktop off"
        return "\(usable)/\(total) usable · \(desktop)"
    }

    private var usageStatusText: String {
        let errorCount = model.state.usageRows.filter { $0.error != nil }.count
        let updated = model.lastUsageUpdatedAt?.formatted(date: .omitted, time: .shortened)
        let prefix = updated.map { "Usage \($0)" } ?? "Usage"
        if model.isRefreshingUsage {
            return "Refreshing usage..."
        }
        if model.state.usageRows.isEmpty {
            return "Usage not loaded"
        }
        if errorCount == 0 {
            return "\(prefix) · \(model.state.usageRows.count) accounts"
        }
        return "\(prefix) · \(errorCount) re-login needed"
    }
}

private struct ActiveAccountPill: View {
    let title: String
    let value: String

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(title)
                .font(.caption2)
                .foregroundStyle(.secondary)
            Text(value)
                .font(.caption)
                .fontWeight(.medium)
                .lineLimit(1)
                .truncationMode(.middle)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(nsColor: .controlBackgroundColor))
        .clipShape(RoundedRectangle(cornerRadius: 7))
    }
}

private struct AccountRowView: View {
    let item: AccountDisplay
    let activeCliAccount: String?
    let desktopAccount: String?
    let isLoading: Bool
    let useCli: () -> Void
    let useDesktop: () -> Void
    let reauth: () -> Void

    private var isCliActive: Bool {
        activeCliAccount == item.account.account
    }

    private var isDesktopActive: Bool {
        desktopAccount == item.account.account
    }

    var body: some View {
        HStack(alignment: .center, spacing: 12) {
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 6) {
                    Text(item.account.account)
                        .font(.system(size: 13, weight: .semibold))
                        .lineLimit(1)
                        .truncationMode(.middle)

                    Text(item.effectivePlan)
                        .font(.caption2)
                        .foregroundStyle(planColor)

                    if !item.isUsable {
                        Text(item.stateRecoveryText)
                            .font(.caption2)
                            .foregroundStyle(.orange)
                            .lineLimit(1)
                    } else if item.sevenDayExhausted {
                        Text("7d locked")
                            .font(.caption2)
                            .foregroundStyle(.red)
                            .lineLimit(1)
                    } else if item.fiveHourExhausted {
                        Text("5h waiting")
                            .font(.caption2)
                            .foregroundStyle(.orange)
                            .lineLimit(1)
                    }
                }

                Text(item.account.email.isEmpty ? "-" : item.account.email)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)

                if let error = item.usage?.error {
                    Text(shortError(error))
                        .font(.caption2)
                        .foregroundStyle(.red)
                        .lineLimit(1)
                        .truncationMode(.tail)
                } else if let reason = item.temporaryUnavailableReason, item.isUsable {
                    Text(reason)
                        .font(.caption2)
                        .foregroundStyle(item.sevenDayExhausted ? .red : .orange)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
            }

            Spacer(minLength: 8)

            UsagePair(
                fiveHour: item.usage?.fiveHourLeft,
                sevenDay: item.usage?.sevenDayLeft,
                fiveHourReset: item.usage?.fiveHourResetLocal,
                sevenDayReset: item.usage?.sevenDayResetLocal
            )
            .frame(width: 128, alignment: .trailing)

            actionButtons
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 10)
        .opacity(item.isSwitchable || item.isAuthExpired ? 1 : 0.55)
    }

    @ViewBuilder
    private var actionButtons: some View {
        if item.isAuthExpired {
            Button(action: reauth) {
                Label("Reauth", systemImage: "key")
                    .frame(width: 74, height: 22)
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.small)
            .disabled(isLoading)
            .help("Re-login this account with cdx login")
        } else {
            HStack(spacing: 6) {
                AccountActionButton(
                    title: "CLI",
                    systemImage: "terminal",
                    isActive: isCliActive,
                    isDisabled: isLoading || isCliActive || !item.isSwitchable,
                    disabledReason: item.temporaryUnavailableReason,
                    action: useCli
                )
                AccountActionButton(
                    title: "App",
                    systemImage: "macwindow",
                    isActive: isDesktopActive,
                    isDisabled: isLoading || isDesktopActive || !item.isSwitchable,
                    disabledReason: item.temporaryUnavailableReason,
                    action: useDesktop
                )
            }
        }
    }

    private var planColor: Color {
        switch item.effectivePlan.lowercased() {
        case "team", "business":
            return .blue
        case "plus":
            return .purple
        case "free":
            return .orange
        default:
            return .secondary
        }
    }

    private func shortError(_ error: String) -> String {
        if error.contains("token_expired")
            || error.contains("token_invalidated")
            || error.contains("401 Unauthorized")
            || error.contains("authentication token has been invalidated")
        {
            return "re-login required: run cdx login"
        }
        return error
    }
}

private struct UsagePair: View {
    let fiveHour: String?
    let sevenDay: String?
    let fiveHourReset: String?
    let sevenDayReset: String?

    var body: some View {
        VStack(alignment: .trailing, spacing: 2) {
            UsageValue(label: "5h", value: fiveHour)
            UsageValue(label: "7d", value: sevenDay)
            if let fiveHourReset {
                Text("5h reset \(fiveHourReset)")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .monospacedDigit()
            }
            if let sevenDayReset {
                Text("7d reset \(sevenDayReset)")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .monospacedDigit()
            }
        }
    }
}

private struct UsageValue: View {
    let label: String
    let value: String?

    var body: some View {
        HStack(spacing: 4) {
            Text(label)
                .foregroundStyle(.secondary)
            Text(value ?? "?")
                .fontWeight(.medium)
                .foregroundStyle(color)
                .monospacedDigit()
        }
        .font(.caption2)
    }

    private var color: Color {
        guard let parsed = UsagePercent.parse(value) else { return .secondary }
        if parsed <= 0 { return .red }
        if parsed <= 10 { return .orange }
        return .primary
    }
}

private struct AccountActionButton: View {
    let title: String
    let systemImage: String
    let isActive: Bool
    let isDisabled: Bool
    let disabledReason: String?
    let action: () -> Void

    var body: some View {
        Group {
            if isActive {
                button
                    .buttonStyle(.borderedProminent)
            } else {
                button
                    .buttonStyle(.bordered)
            }
        }
        .controlSize(.small)
        .disabled(isDisabled)
        .help(helpText)
    }

    private var button: some View {
        Button(action: action) {
            Label(isActive ? "On" : title, systemImage: isActive ? "checkmark" : systemImage)
                .labelStyle(.iconOnly)
                .frame(width: 24, height: 22)
        }
    }

    private var helpText: String {
        if isActive {
            return "\(title) active"
        }
        if let disabledReason {
            return disabledReason
        }
        return "Use \(title)"
    }
}
