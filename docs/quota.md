# Quota, usage, and the picker

## Quota sources

`cdxquota`, `codex-account quota`, and the panel pull from either a live
refresh or a cached snapshot. Set `CODEX_QUOTA_TOOL` to point at the right
quota binary and `CODEX_USAGE_CACHE_FILE` if you want cached quota-aware
picker and panel state.

## Picker quota states

The picker renders four strict states:

- `OK` — live cached quota proves healthy headroom
- `WARN` — live cached quota proves borderline headroom
- `STOP` — live cached quota proves exhausted
- `FREE` — live cached quota proves a free lane
- `SAVED` — lane is preserved on disk without live quota proof yet

`SAVED` rows stay visible for manual choice, but smart-resume will not treat
them like healthy live capacity. Choosing a `STOP` account asks for
confirmation first.

## Cache evidence tiers

Every picker row carries a cache-evidence tag:

- `live_verified` — strong match from a real lane-aware cache row
- `fallback_verified` — legacy WHAM-backed live row
- `weak_cached` — weaker email-only cache match
- `saved_only` — no live quota proof

The compact picker UI surfaces only lightweight evidence tags: `fb` means
`fallback_verified` and `weak` means `weak_cached`. `cdxr` will not
auto-pick `weak` rows even though you can still choose them manually.

## Source-account aware matching

When a live quota row changes lane but still belongs to the same saved root,
the picker and cached summary prefer that `source_account` match over stale
metadata. So imported roots like `hp9wp` and `watts` can show `FREE` from
live cache truth instead of staying stuck on an older remembered `plus`
lane.

## `FREE` hiding rule

The quota-aware picker hides `FREE` rows when there are paid or team rows
available, so `cdx` / `cdxr` stay focused on accounts you can actually
spend. If every visible account is free, those rows still show up.

## Stale-cache awareness

`cdx` quota surfaces are stale-cache aware without blocking startup:

- If the Codex quota cache is old or missing, the picker and panel render
  immediately with stale or empty quota state instead of waiting on a live
  refresh.
- `cdx` / `cdxr` quietly kick off a background `quota --all --json` refresh
  so the next decision usually has fresh numbers.
- Use `G` in the panel or `codex-account quota --all --json` to force live
  quota truth right away.
- The background warm path is throttled by
  `CODEX_QUOTA_PREWARM_COOLDOWN_SECONDS`.

## Panel quota affordances

Inside `cdxpanel`:

- quota columns: `quota / 5h / 5h reset / 7d / 7d reset`
- `u` — selected account's cached full breakdown
- `g` — reload on-disk cache only
- `G` — force live quota refresh
- `S` — cycle sort mode
- `w` — open the live AI usage board without leaving the `cdx` flow

## Usage boards

Compact combined board: `cdxusage`, `cdxu`, `cdxlive`, `aiusage`, `aiu`, or
`codex-account usage [--live]`. The board shows:

- snapshot age
- per-account 5h / 7d deltas since the previous cache snapshot
- transition strip when an account flips to `STOP`, hits `LOW`, or clears

## App-server-first selection

Native `cdx` / `cdxr` selection is app-server-first. Fresh probe truth can
override stale saved lane metadata during discovery, bounded preselection
probe refreshes keep missing or stale app-server snapshots from lingering
too long, live app-server plan truth can reject `free` lanes before launch,
and runtime scoring treats app-server load as the dominant live pressure
signal instead of a late tiebreaker.

See [`docs/runtime.md`](runtime.md#app-server) for the app-server wrapping
details.
