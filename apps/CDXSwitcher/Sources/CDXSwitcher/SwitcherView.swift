import SwiftUI

struct SwitcherView: View {
    @ObservedObject var model: SwitcherModel

    var body: some View {
        VStack(spacing: 0) {
            header
            Divider()
            sortBar
            Divider()
            accountList
            Divider()
            footer
        }
        .frame(minWidth: 620, minHeight: 640)
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                VStack(alignment: .leading, spacing: 4) {
                    Text("CDX Switcher")
                        .font(.system(size: 18, weight: .semibold))
                    Text("One active CLI account, one active Codex.app account.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Button {
                    Task { await model.refreshFull() }
                } label: {
                    if model.isLoading || model.isRefreshingUsage {
                        ProgressView()
                            .controlSize(.small)
                    } else {
                        Image(systemName: "arrow.clockwise")
                    }
                }
                .buttonStyle(.bordered)
                .help("Refresh accounts, active state, and usage")
            }

            HStack(spacing: 12) {
                StatusPill(
                    title: "CLI",
                    value: model.state.activeCliAccount ?? "unknown",
                    systemImage: "terminal"
                )
                StatusPill(
                    title: "Desktop",
                    value: desktopDisplay,
                    systemImage: "macwindow"
                )
            }

            if let desktop = model.state.desktopUsage {
                HStack(spacing: 8) {
                    Label("Desktop usage", systemImage: "gauge.with.dots.needle.67percent")
                        .foregroundStyle(.blue)
                    Text("5h \(desktop.fiveHourLeft ?? "?") · 7d \(desktop.sevenDayLeft ?? "?")")
                        .fontWeight(.medium)
                    if let reset = desktop.fiveHourResetLocal {
                        Text("resets \(reset)")
                            .foregroundStyle(.secondary)
                    }
                    Spacer()
                }
                .font(.caption)
            }

            if let status = model.state.desktopStatus {
                HStack(spacing: 8) {
                    Label(
                        status.desktopAppRunning ? "Codex.app running" : "Codex.app not running",
                        systemImage: status.desktopAppRunning ? "checkmark.circle.fill" : "circle"
                    )
                    .foregroundStyle(status.desktopAppRunning ? .green : .secondary)
                    Label(
                        status.desktopControlSocketExists ? "control socket" : "stdio app-server",
                        systemImage: status.desktopControlSocketExists ? "link.circle.fill" : "lock.fill"
                    )
                    .foregroundStyle(status.desktopControlSocketExists ? .green : .orange)
                    Spacer()
                }
                .font(.caption)
            }

            if let suggestion = model.state.suggestedAccount {
                HStack(spacing: 8) {
                    Label("Suggested next", systemImage: "sparkle.magnifyingglass")
                        .foregroundStyle(.green)
                    Text("\(suggestion.account.account) · 5h \(suggestion.usage?.fiveHourLeft ?? "?") · 7d \(suggestion.usage?.sevenDayLeft ?? "?")")
                        .lineLimit(1)
                        .truncationMode(.middle)
                    Spacer()
                }
                .font(.caption)
            }

            if !model.state.exhaustedAccounts.isEmpty {
                HStack(spacing: 8) {
                    Label(
                        "\(model.state.exhaustedAccounts.count) account(s) out of usage",
                        systemImage: "bell.badge.fill"
                    )
                    .foregroundStyle(.orange)
                    if let last = model.lastNotificationSummary {
                        Text(last)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                    Spacer()
                }
                .font(.caption)
            }

            if !model.state.usageRows.isEmpty {
                HStack(spacing: 8) {
                    Label(usageStatusText, systemImage: "clock.arrow.circlepath")
                        .foregroundStyle(.secondary)
                    Spacer()
                }
                .font(.caption)
            }
        }
        .padding(16)
    }

    private var desktopDisplay: String {
        if let account = model.state.desktopUsage?.desktopAccount {
            return account
        }
        return model.state.desktopUsage?.accountIdentity?.email ?? "unknown"
    }

    private var usageStatusText: String {
        let errorCount = model.state.usageRows.filter { $0.error != nil }.count
        let base: String
        if let updated = model.lastUsageUpdatedAt {
            base = "Usage updated \(updated.formatted(date: .omitted, time: .shortened))"
        } else {
            base = "Usage loaded"
        }
        if errorCount == 0 {
            return "\(base) · \(model.state.usageRows.count) accounts"
        }
        return "\(base) · \(model.state.usageRows.count) accounts · \(errorCount) token issue"
    }

    private var accountList: some View {
        ScrollView {
            LazyVStack(spacing: 8) {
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
                        }
                    )
                }
            }
            .padding(12)
        }
    }

    private var sortBar: some View {
        HStack(spacing: 8) {
            Label("Sort", systemImage: "arrow.up.arrow.down")
                .font(.caption)
                .foregroundStyle(.secondary)
            Picker("Sort", selection: $model.sortMode) {
                ForEach(AccountSortMode.allCases) { mode in
                    Text(mode.title).tag(mode)
                }
            }
            .pickerStyle(.segmented)
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
    }

    private var footer: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let error = model.errorMessage {
                Text(error)
                    .font(.caption)
                    .foregroundStyle(error.contains("Usage refresh is busy") ? .orange : .red)
                    .lineLimit(4)
            } else if let message = model.message {
                Text(message)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            } else if model.isRefreshingUsage {
                Text("Loading usage in the background...")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            } else if model.state.usageRows.isEmpty {
                Text("Usage loads automatically when the lock is free. Refresh Usage retries it.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            HStack {
                Button("Open Codex.app") {
                    model.openCodexApp()
                }
                Button("Restart Codex.app") {
                    model.restartCodexApp()
                }
                Button("Add Accounts") {
                    model.addAccounts()
                }
                Toggle("Alerts", isOn: $model.notificationsEnabled)
                    .toggleStyle(.checkbox)
                Button("Test Alert") {
                    model.testNotification()
                }
                Button {
                    Task { await model.refreshUsage() }
                } label: {
                    if model.isRefreshingUsage {
                        ProgressView()
                            .controlSize(.small)
                    } else {
                        Text("Refresh Usage")
                    }
                }
                Spacer()
                Button("Quit") {
                    NSApp.terminate(nil)
                }
            }
        }
        .padding(16)
    }
}

private struct StatusPill: View {
    let title: String
    let value: String
    let systemImage: String

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: systemImage)
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                Text(value)
                    .font(.caption)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            Spacer(minLength: 0)
        }
        .padding(10)
        .frame(maxWidth: .infinity)
        .background(Color(nsColor: .controlBackgroundColor))
        .clipShape(RoundedRectangle(cornerRadius: 8))
    }
}

private struct AccountRowView: View {
    let item: AccountDisplay
    let activeCliAccount: String?
    let desktopAccount: String?
    let isLoading: Bool
    let useCli: () -> Void
    let useDesktop: () -> Void

    private var isCliActive: Bool {
        activeCliAccount == item.account.account
    }

    private var isDesktopActive: Bool {
        desktopAccount == item.account.account
    }

    var body: some View {
        HStack(alignment: .center, spacing: 12) {
            VStack(alignment: .leading, spacing: 5) {
                HStack(spacing: 6) {
                    Text(item.account.account)
                        .font(.system(size: 13, weight: .semibold))
                    Text(item.account.plan)
                        .font(.caption2)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(planColor.opacity(0.16))
                        .foregroundStyle(planColor)
                        .clipShape(Capsule())
                    if !item.isUsable {
                        Text(item.account.state)
                            .font(.caption2)
                            .foregroundStyle(.orange)
                    }
                }
                Text(item.account.email.isEmpty ? "-" : item.account.email)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                HStack(spacing: 10) {
                    Text("5h \(item.usage?.fiveHourLeft ?? "?")")
                    Text("7d \(item.usage?.sevenDayLeft ?? "?")")
                    if let reset = item.usage?.fiveHourResetLocal {
                        Text("reset \(reset)")
                    }
                }
                .font(.caption2)
                .foregroundStyle(.secondary)
                if let error = item.usage?.error {
                    Text(shortError(error))
                        .font(.caption2)
                        .foregroundStyle(.red)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
            }
            Spacer()
            VStack(alignment: .trailing, spacing: 6) {
                Button(isCliActive ? "CLI Active" : "Use CLI") {
                    useCli()
                }
                .disabled(isLoading || isCliActive || !item.isUsable)
                .buttonStyle(.bordered)
                Button(isDesktopActive ? "Desktop Active" : "Use Desktop") {
                    useDesktop()
                }
                .disabled(isLoading || isDesktopActive || !item.isUsable)
                .buttonStyle(.borderedProminent)
            }
            .frame(width: 116)
        }
        .padding(12)
        .background(Color(nsColor: .textBackgroundColor))
        .clipShape(RoundedRectangle(cornerRadius: 8))
        .overlay(
            RoundedRectangle(cornerRadius: 8)
                .stroke(Color(nsColor: .separatorColor), lineWidth: 0.5)
        )
    }

    private var planColor: Color {
        switch item.account.plan.lowercased() {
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
        if error.contains("token_invalidated") || error.contains("authentication token has been invalidated") {
            return "token invalidated, re-login needed"
        }
        return error
    }
}
