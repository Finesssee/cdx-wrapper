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

Visible wrapper account list surfaces are deduped by `(identity, workspace,
lane)`:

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

Only `new` rows are imported. The command is a hidden compatibility path for
older cliproxy exports, not part of the normal wrapper launch path.

Cliproxy import is now explicit. Run `codex-account import-cliproxy --apply`
for legacy exports, or set `CODEX_AUTO_IMPORT_CLIPROXY=1` if you intentionally
want the old automatic import behavior while using legacy account commands.
Normal `cdx`, `cdxr`, `cdxlogin`, `cdxusage`, and `codex-account migrate`
do not import cliproxy state.

## Lineage metadata

Account metadata tracks:

- `owner_machine` — which machine this account was originally logged in on
- last local use timestamp
- token lineage fingerprints

This metadata is informational. The active wrapper flow switches identity by
copying only the selected account's `auth.json` into shared `~/.codex/auth.json`.

## Visible entitlements

`aiu` and VMC fan preserved entitlements back out into separate tracking
rows like `name [plus]` and `name [team]`. The wrapper still only switches
auth/accounts — no fake per-lane shell identities.
