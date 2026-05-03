param(
    [switch]$SelfTest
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
    return $text | ConvertFrom-Json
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
    if ($Account.state -ne 'usable') { return $false }
    if ($Usage -and $Usage.error) { return $false }
    if ((Parse-Percent $Usage.five_hour_left) -le 0) { return $false }
    if ((Parse-Percent $Usage.seven_day_left) -le 0) { return $false }
    return $true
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
    param([string]$Title, [string]$Body)
    if (-not $Script:NotificationsEnabled) { return }
    $Script:NotifyIcon.BalloonTipTitle = $Title
    $Script:NotifyIcon.BalloonTipText = $Body
    $Script:NotifyIcon.BalloonTipIcon = [System.Windows.Forms.ToolTipIcon]::Warning
    [System.Media.SystemSounds]::Exclamation.Play()
    $Script:NotifyIcon.ShowBalloonTip(7000)
}

function Check-UsageNotifications {
    if (-not $Script:NotificationsEnabled) { return }
    $suggested = Suggested-Account
    $suggestedName = if ($suggested) { $suggested.Account.account } else { 'none' }
    foreach ($item in (Sorted-Accounts -Mode 'Recommended')) {
        if ($item.Account.state -ne 'usable' -or -not $item.Usage -or $item.Usage.error) { continue }
        foreach ($window in @('5h', '7d')) {
            $remaining = if ($window -eq '5h') { Parse-Percent $item.Usage.five_hour_left } else { Parse-Percent $item.Usage.seven_day_left }
            $remainingText = if ($window -eq '5h') { $item.Usage.five_hour_left } else { $item.Usage.seven_day_left }
            $reset = if ($window -eq '5h') { $item.Usage.five_hour_reset_local } else { $item.Usage.seven_day_reset_local }
            $exhaustKey = "$($item.Account.account):$window"
            if ($remaining -le 0) {
                [void]$Script:ExhaustedKeys.Add($exhaustKey)
                $key = "${exhaustKey}:exhausted:$reset"
                if ($Script:NotifiedKeys.Add($key)) {
                    Send-CdxNotification -Title "CDX usage exhausted: $($item.Account.account)" -Body "$window has $remainingText left, resets $reset. Suggested next: $suggestedName."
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
                    Send-CdxNotification -Title "CDX usage reset: $($item.Account.account)" -Body "$window is back to $remainingText, next reset $reset. Suggested next: $suggestedName."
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

$form = New-Object System.Windows.Forms.Form
$form.Text = 'CDX Switcher'
$form.Size = New-Object System.Drawing.Size(980, 760)
$form.MinimumSize = New-Object System.Drawing.Size(860, 620)
$form.StartPosition = 'CenterScreen'
$form.BackColor = $dark
$form.ForeColor = $text
$form.Font = New-Object System.Drawing.Font('Segoe UI', 10)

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
$refreshButton.Location = New-Object System.Drawing.Point(830, 24)
$refreshButton.Size = New-Object System.Drawing.Size(110, 34)
$refreshButton.BackColor = $panel2
$refreshButton.ForeColor = $text
$refreshButton.FlatStyle = 'Flat'
$form.Controls.Add($refreshButton)

$cliBox = New-Object System.Windows.Forms.Label
$cliBox.Location = New-Object System.Drawing.Point(24, 96)
$cliBox.Size = New-Object System.Drawing.Size(440, 64)
$cliBox.BackColor = $panel
$cliBox.ForeColor = $text
$cliBox.Padding = New-Object System.Windows.Forms.Padding(14, 8, 8, 8)
$form.Controls.Add($cliBox)

$desktopBox = New-Object System.Windows.Forms.Label
$desktopBox.Location = New-Object System.Drawing.Point(496, 96)
$desktopBox.Size = New-Object System.Drawing.Size(444, 64)
$desktopBox.BackColor = $panel
$desktopBox.ForeColor = $text
$desktopBox.Padding = New-Object System.Windows.Forms.Padding(14, 8, 8, 8)
$form.Controls.Add($desktopBox)

$suggestionLabel = New-Object System.Windows.Forms.Label
$suggestionLabel.Location = New-Object System.Drawing.Point(28, 176)
$suggestionLabel.Size = New-Object System.Drawing.Size(912, 44)
$suggestionLabel.ForeColor = $text
$form.Controls.Add($suggestionLabel)

$sortCombo = New-Object System.Windows.Forms.ComboBox
$sortCombo.DropDownStyle = 'DropDownList'
$sortCombo.Items.AddRange(@('Recommended', '5h Low', '5h High', '7d Low', '7d High', 'Name'))
$sortCombo.SelectedIndex = 0
$sortCombo.Location = New-Object System.Drawing.Point(24, 236)
$sortCombo.Size = New-Object System.Drawing.Size(160, 30)
$form.Controls.Add($sortCombo)

$alertsCheck = New-Object System.Windows.Forms.CheckBox
$alertsCheck.Text = 'Alerts'
$alertsCheck.Checked = $true
$alertsCheck.Location = New-Object System.Drawing.Point(200, 238)
$alertsCheck.Size = New-Object System.Drawing.Size(80, 28)
$alertsCheck.ForeColor = $text
$form.Controls.Add($alertsCheck)

$usageStatus = New-Object System.Windows.Forms.Label
$usageStatus.Location = New-Object System.Drawing.Point(296, 240)
$usageStatus.Size = New-Object System.Drawing.Size(640, 24)
$usageStatus.ForeColor = $muted
$form.Controls.Add($usageStatus)

$grid = New-Object System.Windows.Forms.DataGridView
$grid.Location = New-Object System.Drawing.Point(24, 280)
$grid.Size = New-Object System.Drawing.Size(916, 330)
$grid.Anchor = 'Top,Bottom,Left,Right'
$grid.BackgroundColor = $panel
$grid.BorderStyle = 'None'
$grid.RowHeadersVisible = $false
$grid.AllowUserToAddRows = $false
$grid.AllowUserToDeleteRows = $false
$grid.ReadOnly = $true
$grid.SelectionMode = 'FullRowSelect'
$grid.MultiSelect = $false
$grid.AutoSizeColumnsMode = 'Fill'
$grid.EnableHeadersVisualStyles = $false
$grid.ColumnHeadersDefaultCellStyle.BackColor = $panel2
$grid.ColumnHeadersDefaultCellStyle.ForeColor = $text
$grid.DefaultCellStyle.BackColor = $panel
$grid.DefaultCellStyle.ForeColor = $text
$grid.DefaultCellStyle.SelectionBackColor = [System.Drawing.Color]::FromArgb(55, 88, 140)
$grid.DefaultCellStyle.SelectionForeColor = $text
$grid.GridColor = [System.Drawing.Color]::FromArgb(60, 60, 60)
foreach ($columnName in @('Account', 'Email', 'Plan', 'State', '5h', '5h reset', '7d', '7d reset')) {
    [void]$grid.Columns.Add($columnName, $columnName)
}
$form.Controls.Add($grid)

$messageLabel = New-Object System.Windows.Forms.Label
$messageLabel.Location = New-Object System.Drawing.Point(24, 628)
$messageLabel.Size = New-Object System.Drawing.Size(520, 48)
$messageLabel.Anchor = 'Bottom,Left,Right'
$messageLabel.ForeColor = $muted
$form.Controls.Add($messageLabel)

$useCliButton = New-Object System.Windows.Forms.Button
$useCliButton.Text = 'Use CLI'
$useCliButton.Location = New-Object System.Drawing.Point(560, 626)
$useCliButton.Size = New-Object System.Drawing.Size(92, 34)
$useCliButton.Anchor = 'Bottom,Right'
$useCliButton.BackColor = $panel2
$useCliButton.ForeColor = $text
$useCliButton.FlatStyle = 'Flat'
$form.Controls.Add($useCliButton)

$useDesktopButton = New-Object System.Windows.Forms.Button
$useDesktopButton.Text = 'Use Desktop'
$useDesktopButton.Location = New-Object System.Drawing.Point(664, 626)
$useDesktopButton.Size = New-Object System.Drawing.Size(118, 34)
$useDesktopButton.Anchor = 'Bottom,Right'
$useDesktopButton.BackColor = $accent
$useDesktopButton.ForeColor = [System.Drawing.Color]::White
$useDesktopButton.FlatStyle = 'Flat'
$form.Controls.Add($useDesktopButton)

$usageButton = New-Object System.Windows.Forms.Button
$usageButton.Text = 'Usage'
$usageButton.Location = New-Object System.Drawing.Point(794, 626)
$usageButton.Size = New-Object System.Drawing.Size(80, 34)
$usageButton.Anchor = 'Bottom,Right'
$usageButton.BackColor = $panel2
$usageButton.ForeColor = $text
$usageButton.FlatStyle = 'Flat'
$form.Controls.Add($usageButton)

$moreButton = New-Object System.Windows.Forms.Button
$moreButton.Text = 'More'
$moreButton.Location = New-Object System.Drawing.Point(886, 626)
$moreButton.Size = New-Object System.Drawing.Size(54, 34)
$moreButton.Anchor = 'Bottom,Right'
$moreButton.BackColor = $panel2
$moreButton.ForeColor = $text
$moreButton.FlatStyle = 'Flat'
$form.Controls.Add($moreButton)

$menu = New-Object System.Windows.Forms.ContextMenuStrip
[void]$menu.Items.Add('Open Codex Desktop', $null, { Open-CodexDesktop })
[void]$menu.Items.Add('Restart Codex Desktop', $null, { Restart-CodexDesktop })
[void]$menu.Items.Add('Add Accounts', $null, { Start-LoginBulk })
[void]$menu.Items.Add('Test Alert', $null, { Send-CdxNotification -Title 'CDX alert test' -Body 'Notifications are working.' })
[void]$menu.Items.Add('Quit', $null, { $form.Close() })
$moreButton.Add_Click({ $menu.Show($moreButton, 0, $moreButton.Height) })

function Selected-AccountName {
    if ($grid.SelectedRows.Count -eq 0) { return $null }
    return [string]$grid.SelectedRows[0].Cells[0].Value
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
    $usableCount = @($Script:Accounts | Where-Object { $_.state -eq 'usable' }).Count
    $desktopOn = if ($Script:DesktopStatus -and $Script:DesktopStatus.desktop_app_running) { 'Desktop on' } else { 'Desktop off' }
    $statusLine.Text = "$usableCount/$(@($Script:Accounts).Count) usable - $desktopOn"
    $cliText = if ($Script:ActiveCliAccount) { $Script:ActiveCliAccount } else { 'unknown' }
    $desktopText = 'unknown'
    if ($Script:DesktopUsage) {
        if ($Script:DesktopUsage.desktop_account) {
            $desktopText = $Script:DesktopUsage.desktop_account
        } elseif ($Script:DesktopUsage.account_identity -and $Script:DesktopUsage.account_identity.email) {
            $desktopText = $Script:DesktopUsage.account_identity.email
        }
    }
    $cliBox.Text = "CLI`r`n$cliText"
    $desktopBox.Text = "Desktop`r`n$desktopText"

    $suggested = Suggested-Account
    if ($suggested) {
        $usage = $suggested.Usage
        $suggestionLabel.Text = "Use next  $($suggested.Account.account)    5h $($usage.five_hour_left) reset $($usage.five_hour_reset_local)    7d $($usage.seven_day_left) reset $($usage.seven_day_reset_local)"
        $suggestionLabel.ForeColor = $green
    } else {
        $suggestionLabel.Text = 'No fully available account suggestion yet.'
        $suggestionLabel.ForeColor = $orange
    }

    $updated = if ($Script:LastUsageUpdatedAt) { $Script:LastUsageUpdatedAt.ToString('HH:mm') } else { 'cached' }
    $usageStatus.Text = "Usage $updated - $(@($Script:UsageRows).Count) accounts"

    $selected = Selected-AccountName
    $grid.Rows.Clear()
    foreach ($item in (Sorted-Accounts -Mode $sortCombo.SelectedItem)) {
        $usage = $item.Usage
        $rowIndex = $grid.Rows.Add(
            $item.Account.account,
            $item.Account.email,
            $item.Account.plan,
            $item.Account.state,
            $(if ($usage) { $usage.five_hour_left } else { '?' }),
            $(if ($usage) { $usage.five_hour_reset_local } else { '?' }),
            $(if ($usage) { $usage.seven_day_left } else { '?' }),
            $(if ($usage) { $usage.seven_day_reset_local } else { '?' })
        )
        $row = $grid.Rows[$rowIndex]
        if (-not $item.IsUsable) {
            $row.DefaultCellStyle.ForeColor = [System.Drawing.Color]::FromArgb(130, 130, 130)
        } elseif ($item.Seven -le 0) {
            $row.DefaultCellStyle.ForeColor = $red
        } elseif ($item.Five -le 0 -or $item.Five -le 10 -or $item.Seven -le 10) {
            $row.DefaultCellStyle.ForeColor = $orange
        }
        if ($selected -and $selected -eq $item.Account.account) {
            $row.Selected = $true
        }
    }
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

$refreshButton.Add_Click({ Refresh-Base; Refresh-LiveUsage })
$usageButton.Add_Click({ Refresh-LiveUsage })
$sortCombo.Add_SelectedIndexChanged({ Render-State })
$alertsCheck.Add_CheckedChanged({ $Script:NotificationsEnabled = $alertsCheck.Checked })

$useCliButton.Add_Click({
    $account = Selected-AccountName
    if (-not $account) { Set-Message 'Select an account first.' 'warn'; return }
    try {
        Invoke-CdxText -Arguments @('use', $account) | Out-Null
        Load-BaseState
        Render-State
        Set-Message "CLI account set to $account" 'ok'
    } catch {
        Set-Message $_.Exception.Message 'error'
    }
})

$useDesktopButton.Add_Click({
    $account = Selected-AccountName
    if (-not $account) { Set-Message 'Select an account first.' 'warn'; return }
    try {
        Invoke-CdxJson -Arguments @('app', 'use', $account, '--json') | Out-Null
        Load-BaseState
        Render-State
        Set-Message "Desktop auth set to $account. Restart Codex Desktop if the visible account does not change." 'ok'
        [System.Windows.Forms.MessageBox]::Show(
            "Desktop auth is set to $account.`r`n`r`nIf Codex Desktop still shows the previous account, quit and reopen Codex Desktop.",
            'CDX Switcher',
            [System.Windows.Forms.MessageBoxButtons]::OK,
            [System.Windows.Forms.MessageBoxIcon]::Information
        ) | Out-Null
    } catch {
        Set-Message $_.Exception.Message 'error'
    }
})

$timer = New-Object System.Windows.Forms.Timer
$timer.Interval = 300000
$timer.Add_Tick({ Refresh-LiveUsage })
$timer.Start()

$form.Add_Shown({ Refresh-Base; Refresh-LiveUsage })
[void][System.Windows.Forms.Application]::Run($form)
