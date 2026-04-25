# cdx-wrapper Agent Instructions

## Project Scope

- This repo is a local Codex CLI account wrapper for switching ChatGPT-backed Codex identities.
- Keep changes small and aligned with the existing Rust-first migration.
- Prefer the Rust implementation under `src/` for core behavior; legacy `bin/` scripts remain only for fallback paths documented in `README.md` and `docs/legacy.md`.
- Update the relevant docs in `docs/`, `README.md`, or `CHANGELOG.md` when user-facing behavior changes.

## MCP Lookup Defaults

- Use Morph MCP first for semantic codebase exploration when locating unfamiliar code paths, tracing behavior, or understanding a subsystem.
- Use normal local tools such as `rg`, `sed`, `git`, and build/test commands for exact matches, verification, and execution.
- Use Exa MCP for web research, current docs, examples, changelogs, API behavior, and public repository context when local context is insufficient.
- Do not guess external API signatures or framework behavior when Morph, Exa, official docs, or code-context tools can verify it.
- Skip MCP lookup for tiny self-contained edits where the relevant file and behavior are already known.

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
