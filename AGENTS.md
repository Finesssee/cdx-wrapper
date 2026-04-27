# cdx-wrapper Agent Instructions

## Project Scope

- This repo is a local Codex CLI account wrapper for switching ChatGPT-backed Codex identities.
- Keep changes small and aligned with the existing Rust-first migration.
- Prefer the Rust implementation under `src/` for core behavior; legacy `bin/` scripts remain only for fallback paths documented in `README.md` and `docs/legacy.md`.
- Update the relevant docs in `docs/`, `README.md`, or `CHANGELOG.md` when user-facing behavior changes.
- Do not apply the full CLI config guard from `cdx app use` or the CDX Switcher Desktop account button. Codex Desktop rejects Desktop-readable `service_tier = "flex"` with `Unsupported service_tier: flex`.
- Preserve the Desktop switch warning that tells the user to restart or quit Codex.app if the visible account does not change after switching.

## MCP Lookup Defaults

- Use Morph MCP first for semantic codebase exploration when locating unfamiliar code paths, tracing behavior, or understanding a subsystem.
- Use normal local tools such as `rg`, `sed`, `git`, and build/test commands for exact matches, verification, and execution.
- Use Exa MCP for web research, current docs, examples, changelogs, API behavior, and public repository context when local context is insufficient.
- Do not guess external API signatures or framework behavior when Morph, Exa, official docs, or code-context tools can verify it.
- Skip MCP lookup for tiny self-contained edits where the relevant file and behavior are already known.

## Desktop Plugin Diagnostics

- `@browser-use` is not a standalone MCP namespace. In Codex Desktop it runs through `mcp__node_repl__js` by importing `/Users/sw/.codex/plugins/cache/openai-bundled/browser-use/0.1.0-alpha1/scripts/browser-client.mjs` and calling `setupAtlasRuntime({ globals: globalThis, backend: "iab" })`.
- If a session has plugin context but no `mcp__node_repl__js`, start a fresh local Codex Desktop thread; the active tool schema was created without Browser Use.
- `@Computer Use` exposes `mcp__computer_use__*` tools when available. `Computer Use is not allowed to use the app 'com.openai.codex'` is expected and does not mean the plugin is broken.
- If bundled tools disappear after account or network changes, check `/Users/sw/.codex/.codex-global-state.json` for stale `selected-remote-host-id` before reinstalling plugins.

## Quality Checks

- Inspect project config before choosing checks.
- For Rust code changes, run the smallest relevant subset first, then broaden when risk warrants it:
  - `cargo fmt --check`
  - `cargo test`
  - `cargo clippy --all-targets --all-features -- -D warnings`
- For documentation-only changes, checks may be skipped unless the user asks for them.

## Source Control

- Use conventional commits.
- Keep commits atomic and avoid bundling unrelated cleanup.
- Never use `git reset --hard` or force-push without explicit user permission.
