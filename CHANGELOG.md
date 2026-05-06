# Changelog

All notable changes to `cdx-wrapper` are documented here. This project adheres to
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.4] - 2026-05-06

### Fixed

- CDX Switcher now reloads the base account list after live usage refreshes, so accounts quarantined during the refresh stay visible as Reauth/free-plan rows instead of snapping back to normal from stale in-memory account state.

## [0.1.3] - 2026-05-06

### Fixed

- CDX Switcher now keeps account-level quarantines such as `auth_expired` authoritative over stale cached usage rows, so rows keep showing Reauth until a successful login clears the quarantine.

## [0.1.2] - 2026-05-06

### Fixed

- macOS CDX Switcher app bundle now uses the crate release version for `CFBundleShortVersionString` and `CFBundleVersion` instead of a stale hard-coded value.

## [0.1.1] - 2026-05-06

### Added

- Windows app: add `apps/CDXSwitcher.Windows`, a WinForms CDX Switcher that
  mirrors the macOS account/usage/Desktop switching workflow through the
  `cdx` command surface, plus a `-SelfTest` mode for headless Windows
  validation.
- Windows app: align the WinForms UI more closely with the macOS switcher by
  adding active CLI/Desktop cards, a recommended-account strip, compact usage
  rows, row-level CLI/App switching buttons, active-state labels, and disabled
  actions for exhausted or quarantined accounts.
- Windows app: add a tiny `CDXSwitcher.exe` GUI launcher during install and
  create both Start Menu and Desktop shortcuts, falling back to
  `CDXSwitcher.cmd` only when the Windows C# compiler is unavailable.

### Changed

- Account filtering: live usage/health sweeps now immediately mark stale saved
  Plus/Pro accounts as `quarantined:subscription_inactive` when Codex
  app-server reports the plan has fallen back to free, and `cdx use` verifies
  the current paid plan before activating a saved account.
- Desktop switchers: macOS and Windows CDX Switcher rows now honor live usage
  row state/plan data, so accounts that become Free are disabled for both CLI
  and Desktop switching as soon as the live refresh catches them.
- Account filtering: expired or revoked saved auth detected through live usage,
  launch, `cdx use`, or `cdx app use` is now quarantined as `auth_expired`
  instead of remaining in the usable account pool.
- UX: `auth_expired` rows now explicitly say to re-login with `cdx login` in
  CLI health/list context and both desktop switchers instead of showing a vague
  token issue.
- Desktop switchers: `auth_expired` rows now expose a Reauth/Login action that
  opens `cdx login --account <account>` instead of leaving disabled CLI/Desktop
  buttons on the row.
- Login UX: `cdx login` now waits for an active `cdxusage` refresh lock before
  failing, and macOS/Windows switcher Login/Reauth actions wait for the same
  lock before opening the native login command.
- Usage refresh: all-account and explicit-account live usage now probe each
  saved account through an isolated temporary `CODEX_HOME`, so usage refresh no
  longer takes the global launch/login lock or mutates `~/.codex-cli/auth.json`.

## [0.1.0] - 2026-05-03

### Changed

- `cdx` / `cdxr`: switch the active launch path to the shared CLI-home,
  auth-file-only model. The launchers now select an account from
  `--account`, `CDX_ACCOUNT`, active/touched markers, single-account
  fallback, or picker; hold a global lock for the full child Codex
  process; activate only `~/.codex-cli/auth.json`; force
  `cli_auth_credentials_store="file"` on every Codex invocation; set normal
  launch `CODEX_HOME` to `~/.codex-cli` so desktop Codex.app keeps its own
  `~/.codex/auth.json`; reconcile refreshed auth before switching; and recover
  identity mismatches instead of overwriting account snapshots.
- `cdxlogin`: add a Rust login binary that holds the same global lock, runs
  native `codex login` in a private temporary `CODEX_HOME`, forces file auth,
  saves only the captured `auth.json` into the selected account, writes
  token-free metadata, activates shared `~/.codex-cli/auth.json`, and leaves the
  active shared auth untouched when login fails.
- `codex-account migrate`: add auth-only migration from legacy
  `~/.codex-cdx` layouts into `~/.codex-accounts`, reconcile the current shared
  `~/.codex-cli/auth.json`, and leave a deprecation marker without deleting legacy
  runtime data.
- `cdxusage`: route to a dedicated active-account usage probe that
  serializes on the global launch lock, forces file auth, runs a best-effort
  `/status` capture, and caches the result at
  `~/.codex-accounts/<account>/.codex-usage.json`.
- `cdxusage`: when a live `cdx` session holds the lock for the same active
  account, refresh app-server usage from the active shared auth instead of
  returning stale cache; human output now matches native `/status` more closely
  with percent-left values, Business plan wording, and local reset times.
- `cdx` / `cdxr`: clarify the active-session guard so a second full Codex TUI
  launch fails with instructions to use `cdx usage` for rate limits instead of
  risking shared `~/.codex-cli` runtime drift.
- `cdx doctor`: route to a v2-native shared-auth health check covering active
  account, shared auth match, lock state, usage cache identity, and live token
  validity.
- `cdx doctor --deep`: add an operator-grade check for Codex Desktop app
  discovery, Desktop auth presence, bundled `codex` discovery, Desktop usage
  through a temporary auth snapshot, and Desktop probe temp-home cleanup.
- `cdx usage`: refuse to print a cached usage snapshot when its account/email
  identity does not match the active account metadata.
- CLI surface: stop accepting `cdx account ...` / `cdx accounts` as public
  aliases; keep `codex-account` as an installed internal compatibility/admin
  helper until the remaining management paths are fully ported.
- Legacy pruning: remove the compiled v2 selector/cliproxy/process/activity
  stack, remove session-account pinning from `cdxr`, drop the old managed
  `CODEX_HOME` launch path, and stop building Rust binaries for `codex-auth`,
  `codex-session`, `cdx-panel`, and `droid-account`.
- Install layout: `codex-account install` now exposes only `cdx`, `cdxr`,
  `cdxlogin`, and `cdxusage`; shell init leaves native `codex` untouched and
  clears old in-memory helper aliases/functions.
- Install layout (portability): fallback resolution in the Rust front door
  no longer requires the installed binary to sit inside the repo tree.
  `legacy_wrapper_path()` searches, in order: `CDX_WRAPPER_LEGACY_BIN`,
  `CDX_WRAPPER_LEGACY_DIR/codex-account`, the share-dir candidates derived
  from `current_exe`, `~/.local/share/cdx-wrapper/legacy/codex-account`,
  and finally the repo-root `bin/codex-account`. `find_rust_binary` now
  checks siblings of the current executable first so installed sibling
  binaries (`codex-auth`, `codex-session`, `cdx-panel`) resolve even when
  the repo is moved or deleted. `fallback_to_legacy` exports
  `CODEX_SESSION_BIN`, `CODEX_AUTH_BIN`, and `CODEX_PANEL_BIN` from the
  Rust resolvers so the legacy script's own `SCRIPT_DIR`-relative lookups
  are bypassed when copies of those binaries aren't next to it.
  `codex-account uninstall` cleans the share/legacy directory.
- Docs (d1b): split the monolithic `README.md` Overview into seven focused
  topic pages under `docs/` — `install.md`, `commands.md`, `accounts.md`,
  `quota.md`, `sessions.md`, `runtime.md`, `droid.md`. `README.md` is now
  a slim Quickstart + design-goals + status summary + links index that
  points at the topic pages alongside the pre-existing
  `docs/architecture.md` and `docs/legacy.md`. Every bullet from the old
  Overview now lives in the relevant topic page; no content was dropped.

### Added

- `cdx_wrapper::errors`: new typed-error module. `AppError` enum with
  `Io { action, path, source }`, `Parse { what, path, source }`,
  `UnknownAccount`, `MissingBinary`, `InvalidConfig`, and a transparent
  `Other(anyhow::Error)` fallback so existing `anyhow`-based call sites
  keep compiling. Ships an `IoContextExt` trait that lets
  `std::io::Result<T>` acquire path-aware action labels via
  `.io_context("read config", path)`. Seven unit tests cover the public
  surface.
- Unit tests (b3): `launch.rs` grows 10 tests covering `value_as_i64`,
  `value_as_u64`, `value_to_compact_string`,
  `epoch_seconds_to_rfc3339` ↔ `parse_rfc3339_utc` round-trip,
  `is_full_session_id`, and `pick_best_smart_resume_candidate` ordering
  + tiebreaker behavior. `binaries.rs` grows 4 tests covering
  `binary_name` (platform-gated) and `default_bin_dir`'s
  `LOCALAPPDATA` / whitespace / unset branches. Test suite is now 279
  passing (up from 258).
- Documentation: add a release checklist and Windows validation guide covering
  native Windows CLI launchers, Microsoft Store Codex Desktop discovery,
  `cdx app status`, `cdx app usage`, `cdx app use`, and remote sandbox auth
  cleanup rules.

### Changed

- Replace `Regex::new(...).unwrap()` with
  `.expect("static ... regex must compile")` in `src/session.rs` (four
  sites: `ps` output parser, `.codex-accounts/<name>/` extractor,
  session-name sanitizer loop, and the full-UUID matcher). Static
  patterns can't fail at runtime, but the `expect` message names the
  regex so a future bad edit fails with an actionable panic instead of
  a bare `unwrap`.

### Changed

- `codex-account`: finish A1 split — extract the remaining small
  dispatch runners (`run_pick`, `run_repick_resume`, `run_shell`,
  `run_sessions`, `run_panel`, `wrapper_binary_for_panel`,
  `find_panel_binary`, `fallback_to_legacy`) into a new
  `src/bin/codex_account/dispatch_runners.rs` sibling. Update the
  `commands` and `launch` siblings to reach `fallback_to_legacy` /
  `run_repick_resume` through `super::dispatch_runners::`. Main is
  now ~6,300 lines (down from ~15,800 at the start of A1). No
  behavior change.

### Changed

- `codex-account`: continue A1 split — launch/resume cluster. A new
  `src/bin/codex_account/launch.rs` sibling now owns
  `emit_runtime_cleanup_notice`, `run_cleanup`, `run_runtime_cleanup`,
  `run_codex_command`, `prepare_account_launch`, `finish_account_launch`,
  the `value_as_i64` / `value_as_u64` / `value_to_compact_string` /
  `epoch_seconds_to_rfc3339` / `parse_rfc3339_utc` helpers,
  `resolve_resume_target_id`, `is_full_session_id`,
  `resolve_pinned_resume`, `maybe_start_runtime_cleanup`(+`_with_binary`),
  `maybe_start_quota_prewarm`,
  `should_use_active_account_for_smart_resume`,
  `smart_resume_candidate_from_row`, `pick_best_smart_resume_candidate`,
  `best_sibling_lane_for_smart_resume`, `best_account_for_smart_resume`,
  `normalize_resume_args`, `run_resume`, and `run_smart_resume`. All
  existing siblings that used to call these through `super::` now go
  through `super::launch::` (`metadata.rs`, `prewarm_state.rs`,
  `probe.rs`, `app_server_rpc.rs`, `ws_bridge.rs`). No behavior change.

### Changed

- `codex-account`: continue A1 split — account-record assembly
  cluster. `cliproxy_auto_import_enabled`,
  `should_auto_import_cliproxy`, `maybe_auto_import_cliproxy`,
  `build_local_account_records`, `account_records_all`,
  `account_records`, and `print_account_list` move into a new
  `src/bin/codex_account/account_records.rs` sibling. Relax
  `ResolvedAccountMeta` path accessors on `Env` (`auth_file`,
  `metadata_file`, `codex_dir`) to `pub(crate)` so siblings can reach
  them. Update `picker_interactive` to call the relocated
  `build_local_account_records`. No behavior change.

### Changed

- `codex-account`: continue A1 split — cached-quota lookup cluster.
  `parse_remaining_percent`, `parse_reset_at`, `find_cached_quota_row`,
  `cached_quota_summary_from_row`, `cached_quota_summary`, and
  `account_cached_quota_state` move into
  `src/bin/codex_account/quota_cache.rs` alongside the existing
  cache-freshness helpers. No behavior change.

### Changed

- `codex-account`: continue A1 split — install/frontdoor/shell-init
  cluster. All 33 install/uninstall/shim/shell helpers
  (`install`, `uninstall`, `resolve_install_target`,
  `install_frontdoor_shims`, `render_posix_launcher`,
  `render_cmd_launcher`, `render_powershell_launcher`,
  `all_frontdoor_shim_names`, `frontdoor_binary_path`,
  `render_simple_{posix,cmd,powershell}_launcher`,
  `render_{posix,cmd,powershell}_static_args`, `write_text_file`,
  `frontdoor_launcher_paths`, `frontdoor_launcher_name`,
  `detect_shell_kind`, `render_shell_block`, `update_rc_block`,
  `remove_rc_block`, `replace_or_append_block`, `remove_block`,
  `link_or_copy`, `remove_path_if_exists`, `symlink_path`,
  `shell_{single,double}_quote`, `powershell_quote`, `shell_name`) move
  into `src/bin/codex_account/install.rs` next to the existing
  install types and shim table. No behavior change.

### Changed

- `codex-account`: continue A1 split — cli-proxy import/export cluster.
  All cli-proxy helpers (`decode_jwt_claims`, the `cliproxy_export_*`
  accessor family, `workspace_key_from_parts`, `account_name_fragment`,
  `short_workspace_suffix`, `derived_cliproxy_source_account`,
  `read_cliproxy_export_file`, `collect_cliproxy_export_paths`,
  `collect_cliproxy_lane_candidates`, `next_lane_shadow_account_name`,
  `prune_unscoped_visible_accounts`, `import_cliproxy_lane_shadow_root`,
  `materialize_cliproxy_lane_roots`, `cliproxy_matches_filters`,
  `cliproxy_account_label`, `cdx_auth_payload_from_cliproxy`,
  `existing_accounts_by_identity`, `cliproxy_export_record_key`,
  `classify_cliproxy_export`, `import_cliproxy_export`,
  `run_import_cliproxy`, `collect_cliproxy_import_rows`,
  `auto_import_cliproxy_new_accounts`) move into
  `src/bin/codex_account/cliproxy_import.rs`, alongside the existing
  `CliproxyCodexExport`, `CliproxyImportDisposition`, and
  `CliproxyImportRow` types. No behavior change.

### Changed

- `codex-account`: continue A1 split — app-server probe cluster. The
  `run_app_server_{usage,probe,discover}_command` commands,
  `build_app_server_usage_report`, `app_server_probe_targets`,
  `load_or_refresh_app_server_probe`, `refresh_app_server_probe`,
  `probe_is_fresh`, `run_live_app_server_probe`,
  `update_metadata_from_probe`, `error_probe_record`,
  `base_probe_record`, `rate_window_has_expired_reset`,
  `probe_should_refresh_after_reset`,
  `cached_or_missing_app_server_probe`, `app_server_probe_plan_type`,
  `app_server_quota_summary_from_probe`, `best_app_server_rate_limits`,
  `app_server_rate_limits_rank`, the account-list probe-refresh test
  override helpers, the `AppServerRpcSession` JSON-RPC handle, and the
  `AppServerUsage*` report structs move into a new
  `src/bin/codex_account/probe.rs` sibling module. No behavior change.

### Changed

- `codex-account`: continue A1 split — app-server JSON-RPC parsers and
  ledger primitives. `initial_instance_ledger`,
  `persist_instance_ledger`, `app_server_transport`,
  `app_server_listen_url`, `current_app_server_processes`,
  `discover_app_server_instances`,
  `discover_app_server_instances_with_processes`,
  `parse_listen_from_cmdline`, `parse_account_snapshot`,
  `parse_rate_limits_snapshot`, `parse_rate_limits_map`,
  `parse_rate_window`, `parse_thread_list`, `parse_thread_summary`,
  and `update_ledger_from_server_message` move into a new
  `src/bin/codex_account/app_server_rpc.rs` sibling module. No
  behavior change.

### Changed

- `codex-account`: continue A1 split — app-server WS bridge / JSON-RPC
  plumbing. `run_app_server_command`, `run_websocket_app_server`,
  `run_stdio_app_server`, `run_passthrough_app_server`,
  `handle_websocket_connection`, `send_sideband_request`,
  `app_server_ws_bridge_config`, `rewrite_app_server_args_for_stdio`,
  `authorize_websocket_request`, `register_pending_request`,
  `request_id_key`, `update_ledger_from_server_response`, plus the
  `AppServerWsAuth` / `AppServerWsBridgeConfig` types move into a new
  `src/bin/codex_account/ws_bridge.rs` sibling module. No behavior
  change.

### Changed

- `codex-account`: continue A1 split — account-state helpers.
  `active_account`, `touched_account`, `session_summary`,
  `visit_jsonl_files`, `join_args`, `ensure_home`, `run_capture_json`,
  `auth_summary_rows`, `mcp_report`, `janitor_status`,
  `runtime_health_report`, `latest_marker`, and `queue_post_run` move
  into a new `src/bin/codex_account/state.rs` sibling module. No
  behavior change.

### Changed

- `codex-account`: continue A1 split — pressure / app-server summary
  helpers (`render_app_server_summary`,
  `apply_*_to_account_records`, `combined_pressure_score`,
  `render_combined_pressure_summary`,
  `render_session_pressure_summary`, `render_process_pressure_summary`,
  `render_recent_activity_summary`, `app_server_instance_is_live`,
  `app_server_instance_is_connection`) move into a new
  `src/bin/codex_account/pressure.rs` sibling module. No behavior
  change.

### Changed

- `codex-account`: continue A1 split — `codex_env_command` moves into
  a new `src/bin/codex_account/env_command.rs` sibling module. No
  behavior change.

### Changed

- `codex-account`: continue A1 split — doctor / audit reporting.
  `run_doctor_text`, `doctor_json`, `link_check`, `run_audit`,
  `command_ok`, `command_logged_in`, and `yes_no` move into a new
  `src/bin/codex_account/doctor.rs` sibling module. No behavior
  change.

### Changed

- `codex-account`: continue A1 split — command handlers cluster.
  `run_quota`, `run_usage`, `run_status`, `run_session_passthrough`,
  `set_favorite`, `set_label`, and `set_note` move into a new
  `src/bin/codex_account/commands.rs` sibling module. No behavior
  change.

### Changed

- `codex-account`: continue A1 split — binary path helpers
  (`current_binary`, `detect_repo_root`, `legacy_wrapper_path`,
  `find_rust_binary`, `build_release_binaries`, `detect_bin_dir`,
  `default_bin_dir`, `binary_name`, `codex_session_binary`,
  `codex_auth_binary`) move into a new
  `src/bin/codex_account/binaries.rs` sibling module. No behavior
  change.

### Changed

- `codex-account`: continue A1 split — shared-auth login identity.
  `SharedAuthLoginIdentity`, `shared_auth_login_identity` (the JWT
  claims decoder), and `reconcile_login_account` (the marker
  reconciler) move into a new `src/bin/codex_account/shared_auth.rs`
  sibling. No behavior change.

### Changed

- `codex-account`: continue A1 split — interactive picker cluster
  (`build_picker_state`, `pick_account_interactive`,
  `resolve_picker_row_account`) moves into a new
  `src/bin/codex_account/picker_interactive.rs` sibling module.
  The existing `picker.rs` stays focused on routing-memory and
  label helpers. No behavior change.

### Changed

- `codex-account`: continue A1 split — picker prompt primitives
  (`prompt_line`, `confirm_prompt`) move into a new
  `src/bin/codex_account/prompt.rs` sibling module. No behavior
  change.

### Changed

- `codex-account`: continue A1 split — account-listing truth path
  (`list_accounts`, `physical_account_metas`, `resolved_account_metas`,
  `visible_account_names`, `rendered_display_name`,
  `resolve_saved_account`, `resolve_account_via_cliproxy`,
  `resolve_account`, `display_name`) moves into a new
  `src/bin/codex_account/accounts.rs` sibling module. No behavior
  change.

### Changed

- `codex-account`: continue A1 split — lane-coordinator cluster
  (`should_inherit_sibling_scope`, `canonical_lane_sibling`,
  `inherit_canonical_lane_metadata`, `choose_visible_account_meta`,
  `dedupe_visible_account_metas`, `update_metadata_map`,
  `set_metadata_value`, `mark_account_used`,
  `mark_account_fresh_login`) moves into a new
  `src/bin/codex_account/lane_coord.rs` sibling module. Promotes
  `ResolvedAccountMeta` and its fields to `pub(crate)` so the sibling
  can work with the shared type. No behavior change.

### Changed

- `codex-account`: continue A1 split — usage-summary rendering
  (`UsageSummary` struct, `usage_summary_from_rows`,
  `render_usage_summary_text`) moves into a new
  `src/bin/codex_account/usage_summary.rs` sibling module. Existing
  unit tests still drive the fns from the main bin; behavior
  unchanged.

### Changed

- `codex-account`: continue A1 split — small tool-path resolvers
  (`find_command`, `quota_tool`, `usage_tool`) move into a new
  `src/bin/codex_account/tool_paths.rs` sibling module. Adds 2 unit
  tests covering `find_command` error path and `quota_tool` env
  override precedence. No behavior change.

### Changed

- `codex-account`: continue A1 split — account-home provisioning
  (`ensure_shared_config`, `ensure_shared_runtime_home`,
  `preferred_interactive_shell`, `ensure_account_shell_zdotdir`,
  `ensure_account_shell_bashrc`) moves into a new
  `src/bin/codex_account/account_home.rs` sibling module. `Env` and
  its path fields are promoted to `pub(crate)` so sibling modules can
  read them. No behavior change.

### Changed

- `codex-account`: continue A1 split — shared-symlink helpers
  (`read_link_target`, `ensure_shared_file_link`,
  `ensure_optional_shared_dir_link`, `ensure_optional_shared_file_link`,
  `ensure_shared_dir_link`) move into a new
  `src/bin/codex_account/symlinks.rs` sibling module. Adds 3 unit
  tests covering initial link creation, optional no-op when the shared
  source is missing, and idempotent re-linking. No behavior change.

### Changed

- `codex-account`: continue A1 split — metadata helper cluster
  (`read_metadata`, `write_metadata`, `read_metadata_entitlements`,
  `upsert_metadata_string`, `upsert_metadata_entitlement`,
  `normalize_lane_key`, `normalized_metadata_entitlements`,
  `metadata_workspace_key`, `metadata_workspace_title`,
  `metadata_is_imported`, `metadata_identity_strength`,
  `metadata_auth_source_rank`, `metadata_identity_key`,
  `metadata_lane_key`, `metadata_entitlement_rank`, `lane_is_paid`,
  `lane_source_is_authoritative_paid`,
  `metadata_has_newer_paid_authority`, `metadata_record_key`,
  `account_is_lane_shadow`, `metadata_lane_authority_rank`) moves into
  `src/bin/codex_account/metadata.rs` alongside `Metadata` /
  `MetadataEntitlement`. Adds 4 unit tests covering
  `lane_is_paid`, `normalize_lane_key`, `metadata_record_key`, and
  `metadata_lane_authority_rank`. No behavior change.

### Changed

- `codex-account`: continue A1 split — quota-prewarm / runtime-cleanup
  cooldown + state loaders move into a new
  `src/bin/codex_account/prewarm_state.rs` sibling module:
  `quota_prewarm_cooldown_seconds`, `runtime_cleanup_cooldown_seconds`,
  `quota_prewarm_state_path`, `runtime_cleanup_state_path`,
  `load_quota_prewarm_state`, `load_runtime_cleanup_state`,
  `quota_prewarm_recent`, and `runtime_cleanup_recent`. Adds 1 unit
  test covering the missing-path branch of the `_recent` helpers. No
  behavior change.

### Changed

- `codex-account`: continue A1 split — cli-proxy-plus path discovery
  helpers (`cliproxy_repo_home`, `cliproxy_state_home`,
  `cliproxy_auth_home`, `cliproxy_auth_dir`, `cli_proxy_api_auth_dir`,
  `cliproxy_snapshot_dir`) move into a new
  `src/bin/codex_account/cliproxy_paths.rs` sibling module. No
  behavior change.

### Changed

- `codex-account`: continue A1 split — quota-cache file/freshness
  helpers (`quota_cache_candidate_score`, `autodetect_quota_cache_file`,
  `quota_cache_file`, `quota_cache_max_age_seconds`,
  `quota_cache_is_fresh`) move into a new
  `src/bin/codex_account/quota_cache.rs` sibling module. The
  submodule reaches `normalize_lane_key`, `cliproxy_state_home`, and
  `cliproxy_repo_home` through `super::`. Adds 2 unit tests. No
  behavior change.

### Changed

- `codex-account`: continue A1 split — cached-quota evidence types
  and helpers (`CachedQuotaSummary`, `CachedQuotaMatchKind`,
  `evidence_rank`, `evidence_tag`, `match_kind_is_verified`) move into
  a new `src/bin/codex_account/quota_evidence.rs` sibling module.
  Adds 3 unit tests covering `evidence_rank` ordering, `evidence_tag`
  fallback/weak marking, and `match_kind_is_verified`'s exclusion
  rules. No behavior change.

### Changed

- `codex-account`: continue A1 split — 8 AccountRecord helper
  functions move from the monolith into `src/bin/codex_account/dto.rs`
  next to the `AccountRecord` type they operate on: `row_is_route_blocked`,
  `filter_active_account_records`, `rendered_remaining_percent`,
  `account_record_state_rank`, `account_record_quota_rank`,
  `account_record_auth_source_rank`, `choose_preferred_account_record`,
  and `collapse_duplicate_account_records`. No behavior change.

### Changed

- `codex-account`: continue A1 split — 15 cliproxy-usage helper
  functions move from the monolith into
  `src/bin/codex_account/cliproxy_usage.rs` next to the snapshot DTOs:
  `cliproxy_usage_snapshot_candidates`, `cliproxy_usage_snapshot_path`,
  `cliproxy_usage_account_has_live_quota`,
  `cliproxy_usage_account_overlay_rank`, `load_cliproxy_usage_snapshot`,
  `load_all_cliproxy_usage_snapshots`, `cliproxy_plan_type`,
  `cliproxy_lane_key`, `cliproxy_window_remaining`,
  `render_remaining_percent`, `cliproxy_state`, `cliproxy_quota_summary`,
  `cliproxy_usage_account_match_rank`, `cliproxy_picker_acct`, and
  `find_cliproxy_usage_account`. The submodule calls back up to
  `super::` for helpers still resident in the main file
  (`quota_cache_candidate_score`, `normalize_lane_key`,
  `metadata_lane_key`, `CachedQuotaSummary`). No behavior change.

### Changed

- `codex-account`: continue A1 split — 11 picker + routing-memory
  helper functions move into `src/bin/codex_account/picker.rs` next to
  the types they operate on: `shorten_picker_text`,
  `compact_picker_label`, `routing_memory_path`, `load_routing_memory`,
  `save_routing_memory`, `routing_memory_score`,
  `render_routing_score_summary`, `touch_routing_memory_on_launch`,
  `update_routing_memory_for_exit_code`, `duplicate_picker_alias`, and
  `picker_state_rank`. No behavior change.

### Changed

- `codex-account`: continue A1 split — misc wire DTOs move to
  `src/bin/codex_account/dto.rs`: `AuthSummaryPayload`, `AuthSummaryRow`,
  `WorkspaceHint`, `QuotaPrewarmState`, `RuntimeCleanupState`,
  `SmartResumeCandidate`, `McpReportPayload`, `McpSummary`, and
  `AccountRecord` (46 fields — the main JSON wire format for
  `codex-account list/status`). Drops the now-unused top-level
  `Deserialize` import (only `Serialize` remains used by
  `AppServerWsBridgeConfig`). Adds 6 unit tests. No behavior change.

### Changed

- `codex-account`: continue A1 split — the core `Metadata` struct (21
  fields) and `MetadataEntitlement` (7 fields) move to
  `src/bin/codex_account/metadata.rs`. All helpers (read/write, accessors,
  rank/normalize) continue to live in the main file; only the data
  definitions relocated. Adds 3 unit tests (defaults, entitlement embed).
  No behavior change.

### Changed

- `codex-account`: continue A1 split — cliproxy export/import DTOs
  (`CliproxyCodexExport`, `CliproxyImportDisposition`, `CliproxyImportRow`)
  moved to `src/bin/codex_account/cliproxy_import.rs`. Adds 3 unit tests
  covering snake_case serialization, empty-object deserialization, and
  field round-trip. No behavior change.

### Changed

- `codex-account`: continue A1 split — `PickerRow`, `PickerState`,
  `RoutingMemory`, and `RoutingAccountMemory` moved to
  `src/bin/codex_account/picker.rs`. Adds 3 unit tests covering routing
  memory defaults, JSON round-trip, and tolerance to missing fields.
  No behavior change.

### Changed

- `codex-account`: continue A1 split by lifting the install shim surface —
  `InstallArgs`, `InstallTarget`, `FrontdoorBinary`, `SimpleFrontdoorShim`,
  the `SIMPLE_FRONTDOOR_SHIMS` const table (29 entries), plus
  `simple_frontdoor_shim` and `frontdoor_binary_env_var` — into
  `src/bin/codex_account/install.rs`. Adds 3 unit tests covering shim
  uniqueness, lookup round-trip, and env-var mapping. No behavior change.

### Added

- `launch::should_track_session_activity` helper and wiring in `cdx` /
  `cdxr` / `run_codex` so session-pin bookkeeping is skipped for non-TUI
  invocations (e.g. `codex exec`, `--help`, flag-only args). Prevents noise
  in the session index for batch or introspection calls.

### Changed

- `v2::selector`: drop the app-server preselection refresh path and related
  constants (`APP_SERVER_PROBE_MAX_AGE_SECS`, `APP_SERVER_ERROR_PROBE_MAX_AGE_SECS`,
  `APP_SERVER_PRESELECTION_REFRESH_LIMIT`) now that live scoring happens
  entirely inside `build_candidates`. ~170 lines removed.
- `run_codex`: only attempt session pinning when
  `should_track_session_activity(args)` is true, and check child exit before
  re-polling for a marker (tightens the exit race).

### Changed

- `codex-account`: continue A1 split by lifting `CliproxyUsage{Snapshot,Account,
  Quota,Window}` plus the `deserialize_string_or_default` and
  `deserialize_cliproxy_quota_or_default` helpers into
  `src/bin/codex_account/cliproxy_usage.rs`. Adds 4 unit tests covering null
  tolerance and full-snapshot deserialization. No behavior change.

### Changed

- `codex-account`: begin A1 monolith split by extracting marker/machine helpers
  (`read_marker`, `set_marker`, `current_machine`) into
  `src/bin/codex_account/markers.rs`. Adds 3 unit tests covering trim/empty
  handling and parent-dir creation. No behavior change.

### Changed

- `cdx-panel`: split the 1643-line monolithic binary into sibling modules
  under `src/bin/cdx_panel/` (`types`, `quota_cache`, `render`, `terminal`)
  so the main file retains only CLI wiring, event loop, and `App` logic.
  No behavior change; +6 unit tests for the new modules.

### Added
- New `cdx_wrapper::atomic_write` module exposing `atomic_write_bytes`
  (tempfile + `rename(2)` so readers never observe a torn file) and
  `with_exclusive_lock` (create-new lock file with bounded retry).
  Every v2 state writer — routing memory, round-robin state, activity
  ledger, process ledger, session pins, launch markers — plus the
  `app_server` probe/instance writers now go through it. Includes a
  concurrent RMW stress test proving the lock serializes writers.

### Fixed
- Account discovery no longer drops accounts with an empty or "unknown"
  `lane_key` (typically brand-new `fresh_login` / `native_login` rows
  before their first app-server probe completes). Only accounts that
  are confirmed to be on the free plan are excluded; downstream
  selection still filters free accounts once a probe confirms them.
  Fixes the Medium code-review finding that freshly-added accounts
  could vanish from the `cdx` roster for a full probe cycle.
- `canonical_lane_record_key` now scopes the probe-reported
  `record_key` with the account's `workspace_key`, so two accounts
  that share an identity/plan but live in different workspaces are no
  longer silently merged into a single canonical lane. Without the
  scope, one of the two workspaces would disappear from the roster.
- `build_candidates_with_runtime_usage` now freshness-gates the
  free-plan rejection signal. A stale `cliproxy` `snapshot_at`
  (>6h old) or an old `metadata.lane_last_confirmed_at` (>24h old)
  is no longer enough on its own to hide an account from selection
  — an upgrade since the last refresh would previously have been
  invisible until the next probe cycle.
- `record_routing_exit_code` now applies a mild penalty (-45) to
  common clean user-driven non-zero exits (codes 1/2) and a reduced
  hard-failure penalty (-120, down from -180) to other codes; SIGINT
  (130) and SIGTERM (143) leave trust unchanged. The old
  unconditional -180 could erase more than a full successful run's
  worth of trust on a single user quit and cause `cdx` to flap away
  from healthy accounts.
- v2 state files are now written atomically (tempfile + rename) and
  read-modify-write cycles on the process, activity, and routing-memory
  ledgers are guarded by a best-effort exclusive lock so concurrent
  `cdx` launches can no longer clobber each other's updates or observe
  torn files. Addresses the Medium-severity code-review findings on
  non-atomic state writes and the `process_usage` RMW race.
- `session::sync_global_session_names_if_needed_for_base_home` now also
  rebuilds the global session index when the newest rollout file's id
  no longer matches the first row of the index, not just on mtime/count
  drift. A renamed-in-place rollout could previously leave the index
  pointing at a stale id.
- `cdx` / `cdxr` launch path (`v2::launch::codex_command`) now scrubs host
  `OPENAI_*` / `OPENAI_API_KEY` / `ANTHROPIC_API_KEY` env vars via the shared
  `provider_env::scrub_provider_env` helper, matching the behavior already in
  place for `codex-account run`. Prevents ambient API keys from leaking into
  the account-scoped Codex launch.
- `app_server::load_instances` now skips corrupt or unreadable instance
  ledgers with a warning instead of propagating the error and blanking the
  entire usage view. One bad sidecar no longer hides every account's quota.
- `session::format_label` truncates labels by character count instead of
  byte count, avoiding a panic on non-ASCII session labels (emoji,
  Vietnamese, etc.). `Env::load` gained a `for_base_home` constructor so
  the new unicode-recovery path is unit-testable without mutating the host
  environment.

### Changed
- Extracted shell-init templates (`codex_shell_init`, `droid_shell_init`,
  and their four private POSIX/PowerShell renderers) out of `src/lib.rs`
  into a dedicated `src/shell_init.rs` module. `lib.rs` re-exports the
  two public entry points so existing call sites keep working unchanged.
  This is the first of the planned Track A extractions.

### Added
- `LICENSE` (MIT) and `license = "MIT"` in `Cargo.toml`.
- `rust-toolchain.toml` pinning the toolchain to stable with `clippy` + `rustfmt`.
- `rustfmt.toml` (edition 2024 defaults) and a `cargo fmt --check` CI job.
- `rust-version = "1.87"` MSRV declaration in `Cargo.toml`.
- `deny.toml` and a `cargo-deny check` CI job (licenses, advisories, bans).
- Weekly `cargo audit` via `.github/workflows/audit.yml`.
- Dependabot configuration for Cargo and GitHub Actions updates.
- Tag-triggered release workflow (`.github/workflows/release.yml`) building
  linux-x86_64 / linux-aarch64 / macos-x86_64 / macos-aarch64 / windows-x86_64
  archives with SHA256 checksums.
- Informational coverage job (`.github/workflows/coverage.yml`) via
  `cargo-llvm-cov`.
- Integration test crate under `tests/`:
  - `tests/shell_init.rs` — locks the shape of `codex_shell_init` /
    `droid_shell_init` output for all supported shells.
  - `tests/install.rs` — end-to-end install/uninstall into a temp HOME.
  - `tests/cli_surface.rs` — `--help`, `shell-init`, and error-path checks
    via `assert_cmd`.
  - `tests/lib_unit.rs` — unit tests for stable public library surface
    (`ShellKind::parse`, `default_base_home` env-var precedence,
    `ensure_owner_only_file`, `app_server::probe_path` layout, probe JSON
    round-trip).
- CI `shell-tests` job runs the four existing `tests/*.sh` integration scripts
  against the Bash `codex-account` fixture on every push.
- `CONTRIBUTING.md`, `CHANGELOG.md`, `docs/architecture.md`, `docs/legacy.md`.
- Top-level quickstart section in `README.md`.

### Changed
- CI split into separate `fmt`, `clippy`, `deny`, and per-OS `test` jobs with
  `Swatinem/rust-cache@v2`.
- CI `test` job now runs the Rust `tests/install.rs` integration test; the
  remaining bash/pwsh step is reduced to a thin PATH probe of
  `scripts/install.{sh,ps1}`.

### Fixed
- `codex-account uninstall` now removes the `cdx` and `cdxr` launchers from
  `--bin-dir`; they were previously copied in by `install` but left behind on
  uninstall.

## Prior history

See the `README.md` bullet list and git log for changes predating this file.
