param(
    [switch]$SelfTest,
    [switch]$SmokeUi
)

$ErrorActionPreference = 'Stop'

Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

$Script:Accounts = @()
$Script:UsageRows = @()
$Script:ActiveCliAccount = $null
$Script:DesktopUsage = $null
$Script:DesktopStatus = $null
$Script:LastUsageUpdatedAt = $null
$Script:NotificationsEnabled = $true
$Script:NotifiedKeys = New-Object 'System.Collections.Generic.HashSet[string]'
$Script:ExhaustedKeys = New-Object 'System.Collections.Generic.HashSet[string]'

function Resolve-CdxPath {
    if ($env:CDX_PATH -and (Test-Path $env:CDX_PATH)) {
        return $env:CDX_PATH
    }
    $candidates = @(
        (Join-Path $env:LOCALAPPDATA 'cdx-wrapper\bin\cdx.cmd'),
        (Join-Path $env:LOCALAPPDATA 'cdx-wrapper\bin\cdx.exe'),
        (Join-Path $env:USERPROFILE '.local\bin\cdx.cmd'),
        (Join-Path $env:USERPROFILE '.local\bin\cdx.exe')
    )
    foreach ($candidate in $candidates) {
        if ($candidate -and (Test-Path $candidate)) {
            return $candidate
        }
    }
    $command = Get-Command cdx.cmd -ErrorAction SilentlyContinue
    if ($command) {
        return $command.Source
    }
    $command = Get-Command cdx.exe -ErrorAction SilentlyContinue
    if ($command) {
        return $command.Source
    }
    $command = Get-Command cdx -ErrorAction SilentlyContinue
    if ($command) {
        return $command.Source
    }
    throw 'cdx was not found. Run scripts\install.ps1 first, or set CDX_PATH to cdx.cmd/cdx.exe.'
}

$Script:CdxPath = Resolve-CdxPath

function Quote-ProcessArgument {
    param([string]$Value)
    if ($null -eq $Value -or $Value.Length -eq 0) {
        return '""'
    }
    if ($Value -notmatch '[\s"]') {
        return $Value
    }
    return '"' + ($Value -replace '"', '\"') + '"'
}

function Invoke-CdxText {
    param([string[]]$Arguments)

    $psi = New-Object System.Diagnostics.ProcessStartInfo
    if ($Script:CdxPath -match '\.(cmd|bat)$') {
        $psi.FileName = $env:ComSpec
        $inner = @(Quote-ProcessArgument $Script:CdxPath)
        $inner += @($Arguments | ForEach-Object { Quote-ProcessArgument $_ })
        $psi.Arguments = '/d /s /c "' + ($inner -join ' ') + '"'
    } else {
        $psi.FileName = $Script:CdxPath
        $psi.Arguments = (@($Arguments | ForEach-Object { Quote-ProcessArgument $_ }) -join ' ')
    }
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.CreateNoWindow = $true
    $path = @(
        (Join-Path $env:LOCALAPPDATA 'cdx-wrapper\bin'),
        (Join-Path $env:USERPROFILE '.local\bin'),
        (Join-Path $env:USERPROFILE '.cargo\bin'),
        $env:PATH
    ) -join ';'
    $psi.Environment['PATH'] = $path

    $process = New-Object System.Diagnostics.Process
    $process.StartInfo = $psi
    [void]$process.Start()
    $stdout = $process.StandardOutput.ReadToEnd()
    $stderr = $process.StandardError.ReadToEnd()
    $process.WaitForExit()

    if ($process.ExitCode -ne 0) {
        $output = (($stdout + "`n" + $stderr).Trim())
        throw "cdx $($Arguments -join ' ') failed with status $($process.ExitCode): $output"
    }
    return $stdout
}

function Invoke-CdxJson {
    param([string[]]$Arguments)
    $text = Invoke-CdxText -Arguments $Arguments
    if (-not $text.Trim()) {
        return $null
    }
    $parsed = $text | ConvertFrom-Json
    if ($parsed -is [System.Array]) {
        foreach ($item in $parsed) {
            Write-Output $item
        }
        return
    }
    return $parsed
}

function Try-CdxJson {
    param([string[]]$Arguments)
    try {
        return Invoke-CdxJson -Arguments $Arguments
    } catch {
        return $null
    }
}

function Parse-Percent {
    param($Value)
    if ($null -eq $Value) { return 0.0 }
    $text = [string]$Value
    $number = $text.Trim().TrimEnd('%')
    $parsed = 0.0
    if ([double]::TryParse($number, [ref]$parsed)) {
        return $parsed
    }
    return 0.0
}

function Usage-ForAccount {
    param([string]$Account)
    foreach ($row in $Script:UsageRows) {
        if ($row.account -eq $Account) {
            return $row
        }
    }
    return $null
}

function Account-IsUsable {
    param($Account, $Usage)
    if ((Effective-State -Account $Account -Usage $Usage) -ne 'usable') { return $false }
    if ($Usage -and $Usage.error) { return $false }
    if ((Parse-Percent $Usage.five_hour_left) -le 0) { return $false }
    if ((Parse-Percent $Usage.seven_day_left) -le 0) { return $false }
    return $true
}

function Effective-State {
    param($Account, $Usage)
    $accountState = [string]$Account.state
    $usageState = if ($Usage -and $Usage.state) { [string]$Usage.state } else { '' }
    if ($usageState -eq 'free' -or $usageState -eq 'quarantined:free_plan' -or $usageState -eq 'quarantined:subscription_inactive') {
        return $usageState
    }
    if ((Normalize-Plan (Effective-Plan -Account $Account -Usage $Usage)) -eq 'free') {
        return 'quarantined:subscription_inactive'
    }
    if ($accountState -like 'quarantined:*' -or $accountState -eq 'free' -or $accountState -eq 'imported') {
        return $accountState
    }
    if ($usageState) {
        return $usageState
    }
    return $accountState
}

function Normalize-Plan {
    param([string]$Plan)
    $normalized = ([string]$Plan).Trim().ToLowerInvariant()
    if ($normalized -eq 'pro') { return 'plus' }
    return $normalized
}

function Effective-Plan {
    param($Account, $Usage)
    if ($Usage -and $Usage.plan) {
        return [string]$Usage.plan
    }
    return [string]$Account.plan
}

function State-RecoveryText {
    param([string]$State)
    if ($State -eq 'quarantined:auth_expired') {
        return 're-login required: run cdx login'
    }
    if ($State -eq 'quarantined:subscription_inactive' -or $State -eq 'quarantined:free_plan' -or $State -eq 'free') {
        return 'subscription inactive'
    }
    return $State
}

function Usage-ErrorText {
    param([string]$ErrorText)
    if (-not $ErrorText) { return '' }
    if ($ErrorText -like '*token_expired*' -or $ErrorText -like '*token_invalidated*' -or $ErrorText -like '*401 Unauthorized*' -or $ErrorText -like '*authentication token*') {
        return 're-login required: run cdx login'
    }
    if ($ErrorText -like '*free*' -or $ErrorText -like '*subscription*' -or $ErrorText -like '*inactive*') {
        return 'subscription inactive'
    }
    return Short-Text -Value $ErrorText -Max 80
}

function Item-IsAuthExpired {
    param($Item)
    return [bool]($Item -and $Item.EffectiveState -eq 'quarantined:auth_expired')
}

function Usage-Score {
    param($Usage)
    if (-not $Usage) { return 0.0 }
    return [Math]::Min((Parse-Percent $Usage.five_hour_left), (Parse-Percent $Usage.seven_day_left))
}

function Sorted-Accounts {
    param([string]$Mode)
    $items = foreach ($account in $Script:Accounts) {
        $usage = Usage-ForAccount -Account $account.account
        [pscustomobject]@{
            Account = $account
            Usage = $usage
            EffectiveState = Effective-State -Account $account -Usage $usage
            EffectivePlan = Effective-Plan -Account $account -Usage $usage
            IsUsable = Account-IsUsable -Account $account -Usage $usage
            Score = Usage-Score -Usage $usage
            Five = Parse-Percent $usage.five_hour_left
            Seven = Parse-Percent $usage.seven_day_left
        }
    }

    switch ($Mode) {
        '5h Low' { return @($items | Sort-Object @{ Expression = 'IsUsable'; Descending = $true }, Five, @{ Expression = { $_.Account.account }; Ascending = $true }) }
        '5h High' { return @($items | Sort-Object @{ Expression = 'IsUsable'; Descending = $true }, @{ Expression = 'Five'; Descending = $true }, @{ Expression = { $_.Account.account }; Ascending = $true }) }
        '7d Low' { return @($items | Sort-Object @{ Expression = 'IsUsable'; Descending = $true }, Seven, @{ Expression = { $_.Account.account }; Ascending = $true }) }
        '7d High' { return @($items | Sort-Object @{ Expression = 'IsUsable'; Descending = $true }, @{ Expression = 'Seven'; Descending = $true }, @{ Expression = { $_.Account.account }; Ascending = $true }) }
        'Name' { return @($items | Sort-Object @{ Expression = 'IsUsable'; Descending = $true }, @{ Expression = { $_.Account.account }; Ascending = $true }) }
        default { return @($items | Sort-Object @{ Expression = 'IsUsable'; Descending = $true }, @{ Expression = 'Score'; Descending = $true }, @{ Expression = { $_.Account.account }; Ascending = $true }) }
    }
}

function Suggested-Account {
    $usable = @(Sorted-Accounts -Mode 'Recommended' | Where-Object { $_.IsUsable })
    if ($usable.Count -gt 0) {
        return $usable[0]
    }
    return $null
}

function Load-BaseState {
    $Script:Accounts = @(Invoke-CdxJson -Arguments @('list', '--all', '--json'))
    $active = Try-CdxJson -Arguments @('active', '--json')
    $Script:ActiveCliAccount = if ($active) { $active.account } else { $null }
    $Script:DesktopUsage = Try-CdxJson -Arguments @('app', 'active', '--json')
    $Script:DesktopStatus = Try-CdxJson -Arguments @('app', 'status', '--json')
}

function Load-CachedUsage {
    $report = Try-CdxJson -Arguments @('usage', '--all', '--cached', '--json')
    if ($report -and $report.rows) {
        $Script:UsageRows = @($report.rows)
    }
}

function Load-LiveUsage {
    $report = Invoke-CdxJson -Arguments @('usage', '--all', '--json')
    $Script:UsageRows = @($report.rows)
    $Script:LastUsageUpdatedAt = Get-Date
}

function Send-CdxNotification {
    param([string]$Title, [string]$Body, [string]$Kind = 'normal')
    if (-not $Script:NotificationsEnabled) { return }
    $Script:NotifyIcon.BalloonTipTitle = $Title
    $Script:NotifyIcon.BalloonTipText = $Body
    $Script:NotifyIcon.BalloonTipIcon = [System.Windows.Forms.ToolTipIcon]::Warning
    switch ($Kind) {
        'exhausted' { [System.Media.SystemSounds]::Hand.Play() }
        'recovered' { [System.Media.SystemSounds]::Asterisk.Play() }
        default { [System.Media.SystemSounds]::Exclamation.Play() }
    }
    $Script:NotifyIcon.ShowBalloonTip(7000)
}

function Check-UsageNotifications {
    if (-not $Script:NotificationsEnabled) { return }
    $suggested = Suggested-Account
    $suggestedName = if ($suggested) { $suggested.Account.account } else { 'none' }
    foreach ($item in (Sorted-Accounts -Mode 'Recommended')) {
        if (-not $item.IsUsable -or -not $item.Usage -or $item.Usage.error) { continue }
        foreach ($window in @('5h', '7d')) {
            $remaining = if ($window -eq '5h') { Parse-Percent $item.Usage.five_hour_left } else { Parse-Percent $item.Usage.seven_day_left }
            $remainingText = if ($window -eq '5h') { $item.Usage.five_hour_left } else { $item.Usage.seven_day_left }
            $reset = if ($window -eq '5h') { $item.Usage.five_hour_reset_local } else { $item.Usage.seven_day_reset_local }
            $exhaustKey = "$($item.Account.account):$window"
            if ($remaining -le 0) {
                [void]$Script:ExhaustedKeys.Add($exhaustKey)
                $key = "${exhaustKey}:exhausted:$reset"
                if ($Script:NotifiedKeys.Add($key)) {
                    Send-CdxNotification -Kind 'exhausted' -Title "CDX usage exhausted: $($item.Account.account)" -Body "$window has $remainingText left, resets $reset. Suggested next: $suggestedName."
                }
            } elseif ($remaining -le 10) {
                $key = "${exhaustKey}:low:$reset"
                if ($Script:NotifiedKeys.Add($key)) {
                    Send-CdxNotification -Title "CDX usage low: $($item.Account.account)" -Body "$window has $remainingText left, resets $reset. Suggested next: $suggestedName."
                }
            } elseif ($remaining -ge 90 -and $Script:ExhaustedKeys.Contains($exhaustKey)) {
                [void]$Script:ExhaustedKeys.Remove($exhaustKey)
                $key = "${exhaustKey}:recovered:$reset"
                if ($Script:NotifiedKeys.Add($key)) {
                    Send-CdxNotification -Kind 'recovered' -Title "CDX usage reset: $($item.Account.account)" -Body "$window is back to $remainingText, next reset $reset. Suggested next: $suggestedName."
                }
            }
        }
    }
}

function Open-CodexDesktop {
    $app = Get-StartApps | Where-Object { $_.Name -like '*Codex*' } | Select-Object -First 1
    if ($app) {
        Start-Process explorer.exe "shell:AppsFolder\$($app.AppID)"
        return
    }
    Start-Process 'Codex.exe'
}

function Restart-CodexDesktop {
    Get-Process -Name Codex -ErrorAction SilentlyContinue | Stop-Process -ErrorAction SilentlyContinue
    Start-Sleep -Seconds 1
    Open-CodexDesktop
}

function Start-LoginBulk {
    Start-Process powershell.exe -ArgumentList '-NoExit', '-Command', 'cdx login --bulk'
}

function Start-ReauthAccount {
    param([string]$Account)
    if (-not $Account) { Set-Message 'Select an account first.' 'warn'; return }
    $quoted = "'" + ($Account -replace "'", "''") + "'"
    Start-Process powershell.exe -ArgumentList '-NoExit', '-Command', "cdx login --account $quoted"
    Set-Message "Reauth started for $Account. Refresh after login finishes." 'ok'
}

function Invoke-SelfTest {
    $accounts = @(Invoke-CdxJson -Arguments @('list', '--all', '--json'))
    $active = Try-CdxJson -Arguments @('active', '--json')
    $desktop = Try-CdxJson -Arguments @('app', 'status', '--json')
    $usage = Try-CdxJson -Arguments @('usage', '--all', '--cached', '--json')

    $Script:Accounts = $accounts
    $Script:ActiveCliAccount = if ($active) { $active.account } else { $null }
    $Script:DesktopStatus = $desktop
    if ($usage -and $usage.rows) {
        $Script:UsageRows = @($usage.rows)
    } else {
        $Script:UsageRows = @()
    }
    $suggested = Suggested-Account

    [pscustomobject]@{
        ok = $true
        cdx_path = $Script:CdxPath
        winforms_loaded = $null -ne ([System.Windows.Forms.Form])
        account_count = @($accounts).Count
        active_cli_account = $Script:ActiveCliAccount
        desktop_status_available = $null -ne $desktop
        desktop_app_installed = if ($desktop) { $desktop.desktop_app_installed } else { $null }
        desktop_auth_exists = if ($desktop) { $desktop.desktop_auth_exists } else { $null }
        usage_rows = @($Script:UsageRows).Count
        suggested_account = if ($suggested) { $suggested.Account.account } else { $null }
    } | ConvertTo-Json -Depth 6
}

if ($SelfTest) {
    Invoke-SelfTest
    return
}

$dark = [System.Drawing.Color]::FromArgb(18, 18, 18)
$panel = [System.Drawing.Color]::FromArgb(31, 31, 31)
$panel2 = [System.Drawing.Color]::FromArgb(42, 42, 42)
$text = [System.Drawing.Color]::FromArgb(238, 238, 238)
$muted = [System.Drawing.Color]::FromArgb(168, 168, 168)
$accent = [System.Drawing.Color]::FromArgb(0, 122, 255)
$green = [System.Drawing.Color]::FromArgb(34, 197, 94)
$orange = [System.Drawing.Color]::FromArgb(245, 158, 11)
$red = [System.Drawing.Color]::FromArgb(239, 68, 68)
$border = [System.Drawing.Color]::FromArgb(58, 58, 58)
$selection = [System.Drawing.Color]::FromArgb(42, 74, 112)

function Set-FlatButtonStyle {
    param(
        [System.Windows.Forms.Button]$Button,
        [System.Drawing.Color]$BackColor,
        [System.Drawing.Color]$ForeColor
    )
    $Button.BackColor = $BackColor
    $Button.ForeColor = $ForeColor
    $Button.FlatStyle = 'Flat'
    $Button.FlatAppearance.BorderColor = $border
    $Button.FlatAppearance.MouseOverBackColor = [System.Drawing.Color]::FromArgb(52, 52, 52)
    $Button.FlatAppearance.MouseDownBackColor = [System.Drawing.Color]::FromArgb(68, 68, 68)
}

function Set-ActionButtonState {
    param(
        [System.Windows.Forms.Button]$Button,
        [bool]$Enabled,
        [string]$Text,
        [System.Drawing.Color]$BackColor,
        [System.Drawing.Color]$ForeColor
    )
    $Button.Enabled = $Enabled
    $Button.Text = $Text
    Set-FlatButtonStyle -Button $Button -BackColor $BackColor -ForeColor $ForeColor
    if (-not $Enabled) {
        $Button.BackColor = [System.Drawing.Color]::FromArgb(38, 38, 38)
        $Button.ForeColor = [System.Drawing.Color]::FromArgb(125, 125, 125)
    }
}

function Desktop-AccountName {
    if ($Script:DesktopUsage) {
        if ($Script:DesktopUsage.desktop_account) {
            return [string]$Script:DesktopUsage.desktop_account
        }
        if ($Script:DesktopUsage.account_identity -and $Script:DesktopUsage.account_identity.email) {
            return [string]$Script:DesktopUsage.account_identity.email
        }
    }
    return $null
}

function Short-Text {
    param([string]$Value, [int]$Max = 64)
    if (-not $Value) { return '' }
    $singleLine = ($Value -replace '\s+', ' ').Trim()
    if ($singleLine.Length -le $Max) { return $singleLine }
    return $singleLine.Substring(0, $Max - 1) + '...'
}

function Item-StatusText {
    param($Item)
    $labels = @()
    if ($Script:ActiveCliAccount -and $Script:ActiveCliAccount -eq $Item.Account.account) {
        $labels += 'CLI'
    }
    $desktopAccount = Desktop-AccountName
    if ($desktopAccount -and $desktopAccount -eq $Item.Account.account) {
        $labels += 'Desktop'
    }
    if ($labels.Count -gt 0) {
        return ($labels -join ' + ')
    }
    if (-not $Item.IsUsable) {
        return State-RecoveryText -State $Item.EffectiveState
    }
    if ($Item.Usage -and $Item.Usage.error) {
        return 're-login needed'
    }
    if ($Item.Seven -le 0) {
        return '7d locked'
    }
    if ($Item.Five -le 0) {
        return '5h waiting'
    }
    if ($Item.Five -le 10) {
        return '5h low'
    }
    if ($Item.Seven -le 10) {
        return '7d low'
    }
    return 'usable'
}

function Item-BlockedReason {
    param($Item)
    if (-not $Item) { return 'Select an account first.' }
    if ($Item.EffectiveState -ne 'usable') {
        return State-RecoveryText -State $Item.EffectiveState
    }
    if ($Item.Usage -and $Item.Usage.error) {
        return Usage-ErrorText -ErrorText $Item.Usage.error
    }
    if ($Item.Seven -le 0) {
        $reset = if ($Item.Usage) { $Item.Usage.seven_day_reset_local } else { 'unknown' }
        return "7d exhausted until $reset."
    }
    if ($Item.Five -le 0) {
        $reset = if ($Item.Usage) { $Item.Usage.five_hour_reset_local } else { 'unknown' }
        return "5h exhausted until $reset."
    }
    return $null
}

function Item-IsSwitchable {
    param($Item)
    if (-not $Item) { return $false }
    return [bool]($Item.IsUsable -and $Item.Five -gt 0 -and $Item.Seven -gt 0)
}

$form = New-Object System.Windows.Forms.Form
$form.Text = 'CDX Switcher'
$form.Size = New-Object System.Drawing.Size(900, 780)
$form.MinimumSize = New-Object System.Drawing.Size(820, 640)
$form.StartPosition = 'CenterScreen'
$form.BackColor = $dark
$form.ForeColor = $text
$form.Font = New-Object System.Drawing.Font('Segoe UI', 10.5)

$Script:NotifyIcon = New-Object System.Windows.Forms.NotifyIcon
$Script:NotifyIcon.Icon = [System.Drawing.SystemIcons]::Application
$Script:NotifyIcon.Text = 'CDX Switcher'
$Script:NotifyIcon.Visible = $true
$form.Add_FormClosed({ $Script:NotifyIcon.Dispose() })

$title = New-Object System.Windows.Forms.Label
$title.Text = 'CDX'
$title.Font = New-Object System.Drawing.Font('Segoe UI', 22, [System.Drawing.FontStyle]::Bold)
$title.Location = New-Object System.Drawing.Point(24, 16)
$title.Size = New-Object System.Drawing.Size(180, 40)
$title.ForeColor = $text
$form.Controls.Add($title)

$statusLine = New-Object System.Windows.Forms.Label
$statusLine.Location = New-Object System.Drawing.Point(28, 58)
$statusLine.Size = New-Object System.Drawing.Size(600, 24)
$statusLine.ForeColor = $muted
$form.Controls.Add($statusLine)

$refreshButton = New-Object System.Windows.Forms.Button
$refreshButton.Text = 'Refresh'
$refreshButton.Location = New-Object System.Drawing.Point(756, 24)
$refreshButton.Size = New-Object System.Drawing.Size(104, 34)
Set-FlatButtonStyle -Button $refreshButton -BackColor $panel2 -ForeColor $text
$form.Controls.Add($refreshButton)

$cliBox = New-Object System.Windows.Forms.Label
$cliBox.Location = New-Object System.Drawing.Point(24, 96)
$cliBox.Size = New-Object System.Drawing.Size(410, 66)
$cliBox.BackColor = $panel
$cliBox.ForeColor = $text
$cliBox.Padding = New-Object System.Windows.Forms.Padding(14, 8, 8, 8)
$cliBox.Font = New-Object System.Drawing.Font('Segoe UI', 10.5, [System.Drawing.FontStyle]::Bold)
$form.Controls.Add($cliBox)

$desktopBox = New-Object System.Windows.Forms.Label
$desktopBox.Location = New-Object System.Drawing.Point(454, 96)
$desktopBox.Size = New-Object System.Drawing.Size(406, 66)
$desktopBox.BackColor = $panel
$desktopBox.ForeColor = $text
$desktopBox.Padding = New-Object System.Windows.Forms.Padding(14, 8, 8, 8)
$desktopBox.Font = New-Object System.Drawing.Font('Segoe UI', 10.5, [System.Drawing.FontStyle]::Bold)
$form.Controls.Add($desktopBox)

$suggestionLabel = New-Object System.Windows.Forms.Label
$suggestionLabel.Location = New-Object System.Drawing.Point(28, 180)
$suggestionLabel.Size = New-Object System.Drawing.Size(832, 44)
$suggestionLabel.ForeColor = $text
$suggestionLabel.Font = New-Object System.Drawing.Font('Segoe UI', 10, [System.Drawing.FontStyle]::Bold)
$form.Controls.Add($suggestionLabel)

$sortCombo = New-Object System.Windows.Forms.ComboBox
$sortCombo.DropDownStyle = 'DropDownList'
$sortCombo.Items.AddRange(@('Recommended', '5h Low', '5h High', '7d Low', '7d High', 'Name'))
$sortCombo.SelectedIndex = 0
$sortCombo.Location = New-Object System.Drawing.Point(24, 242)
$sortCombo.Size = New-Object System.Drawing.Size(174, 32)
$sortCombo.BackColor = $panel2
$sortCombo.ForeColor = $text
$form.Controls.Add($sortCombo)

$alertsCheck = New-Object System.Windows.Forms.CheckBox
$alertsCheck.Text = 'Alerts'
$alertsCheck.Checked = $true
$alertsCheck.Location = New-Object System.Drawing.Point(214, 244)
$alertsCheck.Size = New-Object System.Drawing.Size(80, 28)
$alertsCheck.ForeColor = $text
$form.Controls.Add($alertsCheck)

$usageStatus = New-Object System.Windows.Forms.Label
$usageStatus.Location = New-Object System.Drawing.Point(314, 246)
$usageStatus.Size = New-Object System.Drawing.Size(546, 24)
$usageStatus.ForeColor = $muted
$form.Controls.Add($usageStatus)

$grid = New-Object System.Windows.Forms.DataGridView
$grid.Location = New-Object System.Drawing.Point(24, 294)
$grid.Size = New-Object System.Drawing.Size(836, 348)
$grid.Anchor = 'Top,Bottom,Left,Right'
$grid.BackgroundColor = $panel
$grid.BorderStyle = 'None'
$grid.CellBorderStyle = 'SingleHorizontal'
$grid.ColumnHeadersBorderStyle = 'None'
$grid.RowHeadersVisible = $false
$grid.AllowUserToAddRows = $false
$grid.AllowUserToDeleteRows = $false
$grid.ReadOnly = $true
$grid.SelectionMode = 'FullRowSelect'
$grid.MultiSelect = $false
$grid.AutoSizeColumnsMode = 'None'
$grid.EnableHeadersVisualStyles = $false
$grid.ColumnHeadersHeight = 34
$grid.ColumnHeadersDefaultCellStyle.BackColor = $panel2
$grid.ColumnHeadersDefaultCellStyle.ForeColor = $text
$grid.ColumnHeadersDefaultCellStyle.Font = New-Object System.Drawing.Font('Segoe UI', 9, [System.Drawing.FontStyle]::Bold)
$grid.DefaultCellStyle.BackColor = $panel
$grid.DefaultCellStyle.ForeColor = $text
$grid.DefaultCellStyle.SelectionBackColor = $selection
$grid.DefaultCellStyle.SelectionForeColor = $text
$grid.DefaultCellStyle.WrapMode = 'True'
$grid.RowTemplate.Height = 62
$grid.GridColor = $border
foreach ($columnName in @('Account', 'Plan', 'Status', '5h', '5h reset', '7d', '7d reset')) {
    [void]$grid.Columns.Add($columnName, $columnName)
}
$cliColumn = New-Object System.Windows.Forms.DataGridViewButtonColumn
$cliColumn.Name = 'CLIAction'
$cliColumn.HeaderText = 'CLI'
$cliColumn.FlatStyle = 'Flat'
$cliColumn.UseColumnTextForButtonValue = $false
[void]$grid.Columns.Add($cliColumn)
$appColumn = New-Object System.Windows.Forms.DataGridViewButtonColumn
$appColumn.Name = 'AppAction'
$appColumn.HeaderText = 'App'
$appColumn.FlatStyle = 'Flat'
$appColumn.UseColumnTextForButtonValue = $false
[void]$grid.Columns.Add($appColumn)
$grid.Columns['Account'].Width = 230
$grid.Columns['Plan'].Width = 58
$grid.Columns['Status'].Width = 96
$grid.Columns['5h'].Width = 58
$grid.Columns['5h reset'].Width = 100
$grid.Columns['7d'].Width = 58
$grid.Columns['7d reset'].Width = 100
$grid.Columns['CLIAction'].Width = 50
$grid.Columns['AppAction'].Width = 50
$grid.Columns['Account'].DefaultCellStyle.Font = New-Object System.Drawing.Font('Segoe UI', 9.5, [System.Drawing.FontStyle]::Bold)
$grid.Columns['5h'].DefaultCellStyle.Alignment = 'MiddleRight'
$grid.Columns['7d'].DefaultCellStyle.Alignment = 'MiddleRight'
$grid.Columns['CLIAction'].DefaultCellStyle.Alignment = 'MiddleCenter'
$grid.Columns['AppAction'].DefaultCellStyle.Alignment = 'MiddleCenter'
$form.Controls.Add($grid)

$messageLabel = New-Object System.Windows.Forms.Label
$messageLabel.Location = New-Object System.Drawing.Point(24, 662)
$messageLabel.Size = New-Object System.Drawing.Size(476, 46)
$messageLabel.Anchor = 'Bottom,Left,Right'
$messageLabel.ForeColor = $muted
$form.Controls.Add($messageLabel)

$useCliButton = New-Object System.Windows.Forms.Button
$useCliButton.Text = 'CLI'
$useCliButton.Location = New-Object System.Drawing.Point(512, 660)
$useCliButton.Size = New-Object System.Drawing.Size(78, 36)
$useCliButton.Anchor = 'Bottom,Right'
Set-FlatButtonStyle -Button $useCliButton -BackColor $panel2 -ForeColor $text
$form.Controls.Add($useCliButton)

$useDesktopButton = New-Object System.Windows.Forms.Button
$useDesktopButton.Text = 'Desktop'
$useDesktopButton.Location = New-Object System.Drawing.Point(600, 660)
$useDesktopButton.Size = New-Object System.Drawing.Size(100, 36)
$useDesktopButton.Anchor = 'Bottom,Right'
Set-FlatButtonStyle -Button $useDesktopButton -BackColor $accent -ForeColor ([System.Drawing.Color]::White)
$form.Controls.Add($useDesktopButton)

$usageButton = New-Object System.Windows.Forms.Button
$usageButton.Text = 'Usage'
$usageButton.Location = New-Object System.Drawing.Point(712, 660)
$usageButton.Size = New-Object System.Drawing.Size(78, 36)
$usageButton.Anchor = 'Bottom,Right'
Set-FlatButtonStyle -Button $usageButton -BackColor $panel2 -ForeColor $text
$form.Controls.Add($usageButton)

$moreButton = New-Object System.Windows.Forms.Button
$moreButton.Text = 'More'
$moreButton.Location = New-Object System.Drawing.Point(802, 660)
$moreButton.Size = New-Object System.Drawing.Size(58, 36)
$moreButton.Anchor = 'Bottom,Right'
Set-FlatButtonStyle -Button $moreButton -BackColor $panel2 -ForeColor $text
$form.Controls.Add($moreButton)

$tooltips = New-Object System.Windows.Forms.ToolTip
$tooltips.SetToolTip($refreshButton, 'Refresh accounts and usage')
$tooltips.SetToolTip($useCliButton, 'Use selected account for cdx CLI')
$tooltips.SetToolTip($useDesktopButton, 'Use selected account for Codex Desktop')
$tooltips.SetToolTip($usageButton, 'Refresh live 5h and 7d usage')

$menu = New-Object System.Windows.Forms.ContextMenuStrip
[void]$menu.Items.Add('Open Codex Desktop', $null, { Open-CodexDesktop })
[void]$menu.Items.Add('Restart Codex Desktop', $null, { Restart-CodexDesktop })
[void]$menu.Items.Add('Add Accounts', $null, { Start-LoginBulk })
[void]$menu.Items.Add('Test Alert', $null, { Send-CdxNotification -Title 'CDX alert test' -Body 'Notifications are working.' })
[void]$menu.Items.Add('Quit', $null, { $form.Close() })
$moreButton.Add_Click({ $menu.Show($moreButton, 0, $moreButton.Height) })

function Selected-AccountName {
    if ($grid.SelectedRows.Count -eq 0) { return $null }
    $item = $grid.SelectedRows[0].Tag
    if ($item -and $item.Account) {
        return [string]$item.Account.account
    }
    return $null
}

function Selected-AccountItem {
    if ($grid.SelectedRows.Count -eq 0) { return $null }
    return $grid.SelectedRows[0].Tag
}

function Update-ActionButtons {
    $item = Selected-AccountItem
    $account = if ($item -and $item.Account) { [string]$item.Account.account } else { $null }
    $switchable = Item-IsSwitchable -Item $item
    $cliActive = $account -and $Script:ActiveCliAccount -and $Script:ActiveCliAccount -eq $account
    $desktopAccount = Desktop-AccountName
    $desktopActive = $account -and $desktopAccount -and $desktopAccount -eq $account
    $reason = Item-BlockedReason -Item $item
    $authExpired = Item-IsAuthExpired -Item $item

    if ($authExpired) {
        Set-ActionButtonState -Button $useCliButton -Enabled $true -Text 'Reauth' -BackColor $accent -ForeColor ([System.Drawing.Color]::White)
        Set-ActionButtonState -Button $useDesktopButton -Enabled $true -Text 'Reauth' -BackColor $accent -ForeColor ([System.Drawing.Color]::White)
    } else {
        Set-ActionButtonState -Button $useCliButton -Enabled ($switchable -and (-not $cliActive)) -Text $(if ($cliActive) { 'CLI on' } else { 'CLI' }) -BackColor $panel2 -ForeColor $text
        Set-ActionButtonState -Button $useDesktopButton -Enabled ($switchable -and (-not $desktopActive)) -Text $(if ($desktopActive) { 'App on' } else { 'Desktop' }) -BackColor $accent -ForeColor ([System.Drawing.Color]::White)
    }

    if ($authExpired) {
        $tooltips.SetToolTip($useCliButton, 'Re-login this account with cdx login')
        $tooltips.SetToolTip($useDesktopButton, 'Re-login this account with cdx login')
    } elseif ($reason) {
        $tooltips.SetToolTip($useCliButton, $reason)
        $tooltips.SetToolTip($useDesktopButton, $reason)
    } else {
        $tooltips.SetToolTip($useCliButton, 'Use selected account for cdx CLI')
        $tooltips.SetToolTip($useDesktopButton, 'Use selected account for Codex Desktop')
    }
}

function Set-Message {
    param([string]$Text, [string]$Kind = 'info')
    $messageLabel.Text = $Text
    switch ($Kind) {
        'error' { $messageLabel.ForeColor = $red }
        'warn' { $messageLabel.ForeColor = $orange }
        'ok' { $messageLabel.ForeColor = $green }
        default { $messageLabel.ForeColor = $muted }
    }
}

function Render-State {
    $sortedItems = @(Sorted-Accounts -Mode $sortCombo.SelectedItem)
    $usableCount = @($sortedItems | Where-Object { $_.IsUsable }).Count
    $desktopOn = if ($Script:DesktopStatus -and $Script:DesktopStatus.desktop_app_running) { 'Desktop on' } else { 'Desktop off' }
    $statusLine.Text = "$usableCount/$(@($Script:Accounts).Count) usable - $desktopOn"
    $cliText = if ($Script:ActiveCliAccount) { $Script:ActiveCliAccount } else { 'unknown' }
    $desktopText = Desktop-AccountName
    if (-not $desktopText) { $desktopText = 'unknown' }
    $cliBox.Text = "CLI`r`n$cliText"
    $desktopBox.Text = "Desktop`r`n$desktopText"

    $suggested = Suggested-Account
    if ($suggested) {
        $usage = $suggested.Usage
        $suggestionLabel.Text = "Use next  $($suggested.Account.account)    5h $($usage.five_hour_left) -> $($usage.five_hour_reset_local)    7d $($usage.seven_day_left) -> $($usage.seven_day_reset_local)"
        $suggestionLabel.ForeColor = $green
    } else {
        $suggestionLabel.Text = 'No fully available account suggestion yet.'
        $suggestionLabel.ForeColor = $orange
    }

    $updated = if ($Script:LastUsageUpdatedAt) { $Script:LastUsageUpdatedAt.ToString('HH:mm') } else { 'cached' }
    $usageStatus.Text = "Usage $updated - $(@($Script:UsageRows).Count) accounts"

    $selected = Selected-AccountName
    $grid.Rows.Clear()
    foreach ($item in $sortedItems) {
        $usage = $item.Usage
        $email = if ($item.Account.email) { [string]$item.Account.email } else { '-' }
        $status = Item-StatusText -Item $item
        $desktopAccount = Desktop-AccountName
        $cliActive = $Script:ActiveCliAccount -and $Script:ActiveCliAccount -eq $item.Account.account
        $desktopActive = $desktopAccount -and $desktopAccount -eq $item.Account.account
        $authExpired = Item-IsAuthExpired -Item $item
        $rowIndex = $grid.Rows.Add(
            "$($item.Account.account)`r`n$email",
            $item.EffectivePlan,
            $status,
            $(if ($usage) { $usage.five_hour_left } else { '?' }),
            $(if ($usage) { $usage.five_hour_reset_local } else { '?' }),
            $(if ($usage) { $usage.seven_day_left } else { '?' }),
            $(if ($usage) { $usage.seven_day_reset_local } else { '?' }),
            $(if ($authExpired) { 'Login' } elseif ($cliActive) { 'On' } else { 'CLI' }),
            $(if ($authExpired) { 'Login' } elseif ($desktopActive) { 'On' } else { 'App' })
        )
        $row = $grid.Rows[$rowIndex]
        $row.Tag = $item
        $row.Height = 64
        if (-not $item.IsUsable) {
            $row.DefaultCellStyle.ForeColor = [System.Drawing.Color]::FromArgb(130, 130, 130)
        } elseif ($item.Seven -le 0) {
            $row.DefaultCellStyle.ForeColor = $red
        } elseif ($item.Five -le 0 -or $item.Five -le 10 -or $item.Seven -le 10) {
            $row.DefaultCellStyle.ForeColor = $orange
        }
        if ($status -eq 'CLI' -or $status -eq 'Desktop' -or $status -eq 'CLI + Desktop') {
            $row.Cells['Status'].Style.ForeColor = $green
        } elseif ($status -eq 'usable') {
            $row.Cells['Status'].Style.ForeColor = $muted
        } elseif ($status -like '*locked*' -or $status -like '*error*') {
            $row.Cells['Status'].Style.ForeColor = $red
        } else {
            $row.Cells['Status'].Style.ForeColor = $orange
        }
        $row.Cells['CLIAction'].Style.BackColor = $(if ($cliActive) { $accent } else { $panel2 })
        $row.Cells['AppAction'].Style.BackColor = $(if ($desktopActive) { $accent } else { $panel2 })
        $row.Cells['CLIAction'].Style.ForeColor = $text
        $row.Cells['AppAction'].Style.ForeColor = $text
        if ($selected -and $selected -eq $item.Account.account) {
            $row.Selected = $true
        }
    }
    Update-ActionButtons
}

function Refresh-Base {
    try {
        Set-Message 'Refreshing...'
        Load-BaseState
        Load-CachedUsage
        Render-State
        Set-Message "Updated $(Get-Date -Format 'HH:mm')" 'ok'
    } catch {
        Set-Message $_.Exception.Message 'error'
    }
}

function Refresh-LiveUsage {
    try {
        Set-Message 'Refreshing live usage...'
        Load-LiveUsage
        Load-BaseState
        Render-State
        Check-UsageNotifications
        Set-Message "Usage updated $(Get-Date -Format 'HH:mm')" 'ok'
    } catch {
        $message = $_.Exception.Message
        if ($message -like '*another cdx-managed Codex session is running*') {
            Set-Message 'Usage refresh is busy because another cdx session holds the lock. Switching still works; refresh later.' 'warn'
        } else {
            Set-Message $message 'error'
        }
    }
}

function Use-CliAccount {
    param([string]$Account)
    if (-not $Account) { Set-Message 'Select an account first.' 'warn'; return }
    try {
        Invoke-CdxText -Arguments @('use', $Account) | Out-Null
        Load-BaseState
        Render-State
        Set-Message "CLI account set to $Account" 'ok'
    } catch {
        Set-Message $_.Exception.Message 'error'
    }
}

function Use-DesktopAccount {
    param([string]$Account)
    if (-not $Account) { Set-Message 'Select an account first.' 'warn'; return }
    try {
        Invoke-CdxJson -Arguments @('app', 'use', $Account, '--json') | Out-Null
        Load-BaseState
        Render-State
        Set-Message "Desktop auth set to $Account. Restart Codex Desktop if the visible account does not change." 'ok'
        [System.Windows.Forms.MessageBox]::Show(
            "Desktop auth is set to $Account.`r`n`r`nIf Codex Desktop still shows the previous account, quit and reopen Codex Desktop.",
            'CDX Switcher',
            [System.Windows.Forms.MessageBoxButtons]::OK,
            [System.Windows.Forms.MessageBoxIcon]::Information
        ) | Out-Null
    } catch {
        Set-Message $_.Exception.Message 'error'
    }
}

function Invoke-RowAction {
    param($Item, [string]$Target)
    if (-not $Item) { Set-Message 'Select an account first.' 'warn'; return }
    if (Item-IsAuthExpired -Item $Item) {
        Start-ReauthAccount -Account $Item.Account.account
        return
    }
    $reason = Item-BlockedReason -Item $Item
    if (-not (Item-IsSwitchable -Item $Item)) {
        if (-not $reason) { $reason = 'This account is not currently switchable.' }
        Set-Message $reason 'warn'
        return
    }
    if ($Target -eq 'cli') {
        if ($Script:ActiveCliAccount -eq $Item.Account.account) {
            Set-Message "$($Item.Account.account) is already active for CLI." 'ok'
            return
        }
        Use-CliAccount -Account $Item.Account.account
        return
    }
    $desktopAccount = Desktop-AccountName
    if ($desktopAccount -eq $Item.Account.account) {
        Set-Message "$($Item.Account.account) is already active for Desktop." 'ok'
        return
    }
    Use-DesktopAccount -Account $Item.Account.account
}

$refreshButton.Add_Click({ Refresh-Base; Refresh-LiveUsage })
$usageButton.Add_Click({ Refresh-LiveUsage })
$sortCombo.Add_SelectedIndexChanged({ Render-State })
$alertsCheck.Add_CheckedChanged({ $Script:NotificationsEnabled = $alertsCheck.Checked })
$grid.Add_SelectionChanged({ Update-ActionButtons })
$grid.Add_CellContentClick({
    param($sender, $event)
    if ($event.RowIndex -lt 0 -or $event.ColumnIndex -lt 0) { return }
    $columnName = $grid.Columns[$event.ColumnIndex].Name
    if ($columnName -ne 'CLIAction' -and $columnName -ne 'AppAction') { return }
    $item = $grid.Rows[$event.RowIndex].Tag
    if ($columnName -eq 'CLIAction') {
        Invoke-RowAction -Item $item -Target 'cli'
    } else {
        Invoke-RowAction -Item $item -Target 'desktop'
    }
})

$useCliButton.Add_Click({
    Invoke-RowAction -Item (Selected-AccountItem) -Target 'cli'
})

$useDesktopButton.Add_Click({
    Invoke-RowAction -Item (Selected-AccountItem) -Target 'desktop'
})

$timer = New-Object System.Windows.Forms.Timer
$timer.Interval = 300000
$timer.Add_Tick({ Refresh-LiveUsage })
$timer.Start()

$form.Add_Shown({ Refresh-Base; Refresh-LiveUsage })

if ($SmokeUi) {
    Load-BaseState
    Load-CachedUsage
    Render-State
    [pscustomobject]@{
        ok = $true
        cdx_path = $Script:CdxPath
        account_count = @($Script:Accounts).Count
        usage_rows = @($Script:UsageRows).Count
        grid_rows = $grid.Rows.Count
        grid_columns = $grid.Columns.Count
        suggested_account = $(if ((Suggested-Account)) { (Suggested-Account).Account.account } else { $null })
        active_cli_account = $Script:ActiveCliAccount
        desktop_account = Desktop-AccountName
        selected_account = Selected-AccountName
        footer_cli_enabled = $useCliButton.Enabled
        footer_desktop_enabled = $useDesktopButton.Enabled
    } | ConvertTo-Json -Depth 6
    return
}

[void][System.Windows.Forms.Application]::Run($form)
