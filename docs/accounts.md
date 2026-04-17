# Accounts, identity, and auth lineage

`cdx-wrapper` treats an "account" as a saved Codex identity, not a shell
persona. The wrapper switches auth and account state; it does not invent
per-lane shell identities.

## Identity resolution

A saved Codex auth is keyed by real account identity, with this precedence:

1. stable Codex `user_id` from token claims
2. explicit saved identity
3. email
4. `account_id` (only as last resort)

This avoids collapsing distinct team seats that happen to reuse one shared
backend `account_id`.

## Login semantics

A fresh `cdxlogin` refreshes the same saved auth for that identity rather
than inventing a new zombie copy just because the currently visible lane
changed. Same-lane refresh replaces stale auth; different visible lanes are
preserved together in metadata instead of flattening one over the other.

## Lane deduplication

Visible wrapper account surfaces (picker, `cdxaccount list`, panel rows,
smart-resume) are deduped by `(identity, workspace, lane)`:

- Stale filesystem roots for the same identity + lane collapse down to one
  representative row.
- Multi-workspace, multi-tier identities stay separate and render with
  workspace-aware labels like `name [team @ Personal]`.
- Multi-lane identities render as explicit rows like `swp2063 [plus]` and
  `swp2063 [team]` instead of duplicate-email aliases.

## cli-proxy-plus imports

`codex-account import-cliproxy` reconciles Codex auth exports from both
`~/cli-proxy-plus/auths` and `~/.cli-proxy-api`. Rows are classified:

- `new` — unknown to the wrapper, eligible for safe import
- `managed` — already owned by `cdx`, no action
- `conflict` — overlaps an existing identity in a suspicious way; not merged
- `stale` — old export that does not reflect current truth

Only `new` rows are imported. Normal `cdx` / `cdxr` startup also reconciles
same-identity alternate lane tokens from `cli-proxy-plus` exports and
`auths/codex-snapshots`. When a managed account already exists and a foreign
token proves a different paid lane for the same identity, `cdx-wrapper`
materializes a sibling saved root so the lane becomes directly pickable and
smart-resume can target it.

The same safe `new`-only import runs automatically before normal
account-facing `cdx` commands, so fresh Codex exports dropped into
`~/cli-proxy-plus/auths` become available without a manual import step. Set
`CODEX_AUTO_IMPORT_CLIPROXY=0` to disable this.

## Auth health probing

`cdxauth probe` (a.k.a. `codex-auth summary`) runs a real lightweight
`codex exec` probe and classifies each account:

- `healthy`
- `refresh_token_reused`
- `usage_limited`
- `expired_or_unauthorized`
- `stale_unknown`

This is a truer signal than `login status` alone. Flags: `--active`,
`--all`, `--hot`, `--json`.

## Lineage: owner + hot set

Account metadata tracks:

- `owner_machine` — which machine this account was originally logged in on
- whether auth was created by a fresh local login or a bootstrap import
- last local use timestamp
- token lineage fingerprints

Tools on top of that:

- `cdxowner [account]` — current machine vs. owner view
- `cdxhot [--json]` — inferred hot set (last 7 days of local use)
- `cdxbootstrap <archive>` — explicit copied-auth path. Imported accounts
  are marked `bootstrap_import` rather than "fresh here". Use `cdxlogin` on
  a machine to make an account truly fresh there.
- `cdxmirror [account]` — mirrors one chosen account's auth into
  `~/.codex/auth.json` so raw `/usr/bin/codex` can follow the same identity.
  Convenience path only; mirror warns when copying shared-lineage or
  non-fresh auth. Per-account wrapper auth remains the primary source of
  truth.

## Visible entitlements

`aiu` and VMC fan preserved entitlements back out into separate tracking
rows like `name [plus]` and `name [team]`. The wrapper still only switches
auth/accounts — no fake per-lane shell identities.
