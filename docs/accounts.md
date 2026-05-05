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

Interactive `cdx login` lets you choose native browser login, native device-code
login, or the manual callback fallback. Noninteractive login defaults to native
Codex in a temporary `CODEX_HOME` and forces file-backed auth. When the browser
redirect gets stuck, use
`cdx login --manual-callback` to print the OAuth URL and paste the final
callback URL back into the terminal. By default, login derives the saved account
label from the logged-in Codex identity, usually the email local-part. Pass
`--account <name>` only when you want to override that label. The fallback still
writes only a temporary `auth.json`, then runs the same identity validation,
save, and activation path as native login.

Use `cdx login --bulk` when adding several accounts. Bulk mode uses the same
login method for each pass, auto-derives every account label from the logged-in
Codex identity, saves/updates that account, then asks whether to login another
account. It cannot be combined with `--account` because each pass may be a
different identity.

Before activating a fresh login, `cdx` runs Codex's structured app-server
account/rate-limit probe against the temporary login home. The probe must return
a concrete plan. Paid plans such as Plus/Pro, Team, or Business are saved and
activated. Free-tier and unknown-plan probe results are rejected before the auth
is copied into `~/.codex-accounts` or activated in `~/.codex-cli`.

When two logins derive the same base label, for example the same email across
multiple Codex workspaces, automatic login keeps the existing row only if the
auth identity still matches. A different Codex account id is treated as a
separate auth context even when the email and ChatGPT user id are the same. In
that case `cdx login` derives a scoped label from the plan and workspace/account
identity, such as `name-team-personal-org-abc123`, instead of overwriting the
existing row or requiring `--replace`. Free-plan collisions are rejected before
writeback, so a free workspace cannot overwrite a paid workspace saved under the
same base label. Explicit `--account <name>` stays strict and still errors on
different-identity collisions unless `--replace` is passed.

## Subscription quarantine

Every `cdx`, `cdxr`, `cdx use`, `cdx app use`, and live usage/health sweep uses
structured Codex app-server plan data to catch subscription drift. If a saved
Plus/Pro/Team account now reports `free`, the wrapper writes quarantine metadata
to that account:

```json
{
  "lane_key": "free",
  "quarantine_reason": "subscription_inactive",
  "route_blocked_reason": "subscription_inactive"
}
```

Quarantined accounts remain on disk for recovery/audit, but normal `cdx`,
`cdxr`, `cdx use`, CDX Switcher, and recommended-account selection ignore them.
`cdx usage --all` and `cdx health --all` can downgrade stale saved Plus rows
during the same refresh that discovers the free plan, so the just-expired
account is shown as `quarantined:subscription_inactive` instead of being
suggested as usable. Probe failures or unknown-plan results block direct
activation/launch without quarantining, because quarantine requires Codex to
confirm the account is actually free-tier.

Auth expiry is also treated as a quarantine condition. If the app-server usage
probe returns `401 Unauthorized`, `token_expired`, or another invalidated-auth
shape, the account is marked:

```json
{
  "quarantine_reason": "auth_expired",
  "route_blocked_reason": "auth_expired"
}
```

Re-login the affected account with `cdx login`; a successful paid-plan login
clears the quarantine metadata.
Human-facing CLI and CDX Switcher surfaces should render this as
`re-login required: run cdx login`, not as a vague token issue.

`cdx list --all` shows quarantined, free-tier, and imported saved rows. `cdx use
<account>` only activates usable native paid accounts; it refuses quarantined,
free-tier, and legacy-import rows instead of changing the active CLI auth.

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

The old cli-proxy import path is legacy-only. Historical imports may still be
described in old account metadata, but normal `cdx`, `cdxr`, `cdx login`,
`cdx usage`, and `cdx migrate` do not auto-import cliproxy state. Hidden
compatibility import commands are not part of the supported `cdx` surface.

When legacy cli-proxy auth exports are inspected manually, rows are classified:

- `new` — unknown to the wrapper, eligible for safe import
- `managed` — already owned by `cdx`, no action
- `conflict` — overlaps an existing identity in a suspicious way; not merged
- `stale` — old export that does not reflect current truth

Only `new` rows should be imported during a deliberate migration. Do not bring
back automatic cliproxy imports on the normal launch path.

## Lineage metadata

Account metadata tracks:

- `owner_machine` — which machine this account was originally logged in on
- last local use timestamp
- token lineage fingerprints

This metadata is informational. The active wrapper flow switches identity by
copying only the selected account's `auth.json` into shared
`~/.codex-cli/auth.json`.

## Visible entitlements

`aiu` and VMC fan preserved entitlements back out into separate tracking
rows like `name [plus]` and `name [team]`. The wrapper still only switches
auth/accounts — no fake per-lane shell identities.
