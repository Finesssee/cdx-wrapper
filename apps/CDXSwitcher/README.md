# CDX Switcher

Small macOS menu-bar UI for `cdx-wrapper`.

The app does not read or write auth files directly. It shells out to the
installed `cdx` command:

- `cdx list --all --json`
- `cdx usage --all --json`
- `cdx active --json`
- `cdx app active --json`
- `cdx use <account>`
- `cdx app use <account>`
- `cdx health --all --json`

`Use Desktop` replaces `~/.codex/auth.json` through `cdx app use`. Current
Codex.app builds keep their app-server in stdio mode and may cache the previous
auth in already-open windows. If the Desktop header updates in CDX Switcher but
the visible Codex.app window still shows the old account, use `Restart
Codex.app`.

The Desktop header uses `cdx app active --json`'s `desktop_account` field when
available. That field matches `~/.codex/auth.json` back to an exact saved cdx
account key, so same-email workspaces do not get marked active by accident.

## Build

```bash
cd apps/CDXSwitcher
swift build
```

Build a local `.app` bundle:

```bash
./scripts/build-app.sh
```

The bundle is written to:

```text
apps/CDXSwitcher/.build/CDXSwitcher.app
```

## Smoke Test

```bash
swift run CDXSwitcher --once
```

Test the local notification and sound path:

```bash
open -n .build/CDXSwitcher.app --args --test-notification
```

## Run

```bash
swift run CDXSwitcher
```

The app appears as `CDX` in the macOS menu bar.
The bundled app icon and menu-bar mark are generated raster assets stored in
`Resources/CDXSwitcher.icns` and `Resources/CDXSwitcherLogo.png`.

Opening the menu refreshes account and active-state data, shows cached 5h/7d
usage when available, then loads the slower live all-account sweep in the
background. The live sweep probes isolated temporary auth homes, so it does not
block Login/Reauth or mutate the active CLI account. Use `Refresh Usage` to
retry the live sweep.
While running, the app refreshes usage about every five minutes. If a usable
account reaches an exhausted 5h or 7d window, it plays a notification sound and
sends a macOS notification with the reset time and the suggested next account.
After the app has seen an exhausted window, it also notifies when that 5h or 7d
window resets back to a healthy level.
The header also shows the current suggested account from the loaded usage rows.
Accounts at `7d 0%` are temporarily locked out for switching and recommendation
until their displayed 7d reset time.
If a saved paid account later reports a Free plan during live usage refresh, the
row is immediately treated as `quarantined:subscription_inactive`; both the CLI
and Desktop switch buttons stay disabled even before the next full account-list
refresh.
If a row is `auth_expired`, its normal CLI/Desktop actions become a Reauth
button that opens `cdx login --account <account>` in Terminal. After login
finishes, refresh the switcher and the normal CLI/Desktop buttons return.

Or open the bundle:

```bash
open .build/CDXSwitcher.app
```
