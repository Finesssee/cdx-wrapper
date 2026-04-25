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

## Run

```bash
swift run CDXSwitcher
```

The app appears as `CDX` in the macOS menu bar.

Opening the menu refreshes account and active-state data only. Use the
`Refresh Usage` button when you want the slower all-account 5h/7d sweep.

Or open the bundle:

```bash
open .build/CDXSwitcher.app
```
