use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tracing::warn;

use super::{Env, ensure_parent};
use crate::app_server::{AppServerProbeRecord, load_probe, probe_path};

const APP_SERVER_DISCOVERY_PROBE_MAX_AGE_SECS: u64 = 300;

/// Validate that an account key is safe for use in path construction.
/// Rejects empty keys, path traversal sequences, and shell metacharacters.
/// Allows only `[a-zA-Z0-9._@-]`.
pub fn validate_account_key(key: &str) -> Result<()> {
    if key.is_empty() {
        anyhow::bail!("account key cannot be empty");
    }
    if key.contains("..") || key.contains('/') || key.contains('\0') {
        anyhow::bail!("account key contains invalid characters: {key}");
    }
    if !key
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '@' | '-'))
    {
        anyhow::bail!("account key contains disallowed characters: {key}");
    }
    Ok(())
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct AccountMetadata {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub identity_key: String,
    #[serde(default)]
    pub lane_key: String,
    #[serde(default)]
    pub source_account: String,
    #[serde(default)]
    pub workspace_key: String,
    #[serde(default)]
    pub workspace_title: String,
    #[serde(default)]
    pub favorite: String,
    #[serde(default)]
    pub auth_source: String,
    #[serde(default)]
    pub imported_from: String,
    #[serde(default)]
    pub lane_last_confirmed_at: String,
    #[serde(default)]
    pub last_plan_seen_at: String,
    #[serde(default)]
    pub last_used_at: String,
    #[serde(default)]
    pub last_login_at: String,
    #[serde(default)]
    pub quarantine_reason: String,
    #[serde(default)]
    pub quarantined_at: String,
}

#[derive(Clone, Debug)]
pub struct Account {
    pub key: String,
    pub root: PathBuf,
    pub auth_file: PathBuf,
    pub metadata: AccountMetadata,
}

pub fn discover(env: &Env) -> Result<Vec<Account>> {
    discover_native(env)
}

pub fn discover_native(env: &Env) -> Result<Vec<Account>> {
    let all_accounts = discover_all(env)?;
    let overlaid_native = all_accounts
        .iter()
        .filter(|account| account_is_native(&account.metadata))
        .cloned()
        .map(|account| overlay_account_with_probe(env, account))
        .collect::<Vec<_>>();
    let fresh_probes = load_fresh_probe_map(env, &overlaid_native);

    let canonical_native = canonicalize_native_accounts(&overlaid_native, &fresh_probes)
        .into_iter()
        .map(|account| canonicalize_native_account(account, &overlaid_native))
        .filter(|account| account_is_usable(&account.metadata))
        .collect::<Vec<_>>();
    Ok(dedupe_accounts(canonical_native))
}

pub fn discover_all(env: &Env) -> Result<Vec<Account>> {
    let mut accounts = Vec::new();
    if !env.accounts_root.exists() {
        return Ok(accounts);
    }
    for entry in fs::read_dir(&env.accounts_root)? {
        let entry = entry?;
        let root = entry.path();
        if !root.is_dir() {
            continue;
        }
        let key = entry.file_name().to_string_lossy().to_string();
        if let Err(e) = validate_account_key(&key) {
            warn!("skipping account directory with invalid key: {e}");
            continue;
        }
        let auth_file = root.join(".codex").join("auth.json");
        if !auth_file.exists() {
            continue;
        }
        let metadata = read_metadata(&root.join(".codex-account.json"));
        accounts.push(Account {
            key,
            root,
            auth_file,
            metadata,
        });
    }
    Ok(accounts)
}

fn read_metadata(path: &PathBuf) -> AccountMetadata {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<AccountMetadata>(&text).ok())
        .unwrap_or_default()
}

fn dedupe_accounts(accounts: Vec<Account>) -> Vec<Account> {
    let mut grouped = std::collections::BTreeMap::<String, Vec<Account>>::new();
    let mut visible = Vec::new();

    for account in accounts {
        let key = account_record_key(&account);
        if key.is_empty() {
            visible.push(account);
        } else {
            grouped.entry(key).or_default().push(account);
        }
    }

    visible.extend(grouped.into_values().map(choose_account));
    visible.sort_by(|a, b| a.key.cmp(&b.key));
    prune_unscoped_accounts(visible)
}

fn canonicalize_native_accounts(
    accounts: &[Account],
    fresh_probes: &BTreeMap<String, AppServerProbeRecord>,
) -> Vec<Account> {
    let mut grouped = BTreeMap::<String, Vec<Account>>::new();
    let mut passthrough = Vec::new();

    for account in accounts.iter().cloned() {
        if !account_is_usable(&account.metadata) {
            continue;
        }
        let key = canonical_lane_record_key(&account, fresh_probes);
        if key.is_empty() {
            passthrough.push(account);
        } else {
            grouped.entry(key).or_default().push(account);
        }
    }

    let mut visible = passthrough;
    visible.extend(
        grouped
            .into_values()
            .map(|group| choose_canonical_lane_account(group, fresh_probes)),
    );
    visible.sort_by(|a, b| a.key.cmp(&b.key));
    visible
}

fn choose_canonical_lane_account(
    group: Vec<Account>,
    fresh_probes: &BTreeMap<String, AppServerProbeRecord>,
) -> Account {
    group
        .into_iter()
        .max_by(|left, right| {
            canonical_lane_rank(left, fresh_probes).cmp(&canonical_lane_rank(right, fresh_probes))
        })
        .expect("canonical lane group should not be empty")
}

#[allow(clippy::type_complexity)]
fn canonical_lane_rank<'a>(
    account: &'a Account,
    fresh_probes: &BTreeMap<String, AppServerProbeRecord>,
) -> (
    bool,
    i32,
    i32,
    bool,
    bool,
    &'a str,
    &'a str,
    std::cmp::Reverse<usize>,
    std::cmp::Reverse<&'a str>,
) {
    (
        fresh_probes.contains_key(&account.key),
        metadata_auth_source_rank(&account.metadata),
        metadata_lane_authority_rank(&account.metadata),
        !account_is_lane_shadow(&account.key),
        !account.metadata.last_used_at().is_empty(),
        account.metadata.lane_last_confirmed_at(),
        account.metadata.last_plan_seen_at(),
        std::cmp::Reverse(account.key.len()),
        std::cmp::Reverse(account.key.as_str()),
    )
}

fn canonical_lane_record_key(
    account: &Account,
    fresh_probes: &BTreeMap<String, AppServerProbeRecord>,
) -> String {
    if let Some(probe) = fresh_probes.get(&account.key)
        && !probe.record_key.trim().is_empty()
    {
        // Scope the probe's record_key with the account's workspace_key
        // so two accounts that share an identity/plan (and therefore a
        // probe record_key) but live in different workspaces are not
        // silently merged into one canonical lane. Without the suffix,
        // `canonicalize_native_accounts` would pick a single winner and
        // the other workspace would disappear from the roster.
        let record_key = probe.record_key.trim();
        let workspace_key = account.metadata.workspace_key.trim();
        if workspace_key.is_empty() {
            return record_key.to_string();
        }
        return format!("{record_key}::{workspace_key}");
    }
    account_record_key(account)
}

fn choose_account(group: Vec<Account>) -> Account {
    group
        .into_iter()
        .max_by(|left, right| account_rank(left).cmp(&account_rank(right)))
        .expect("account group should not be empty")
}

fn account_rank(
    account: &Account,
) -> (
    i32,
    i32,
    bool,
    bool,
    &str,
    &str,
    std::cmp::Reverse<usize>,
    std::cmp::Reverse<&str>,
) {
    (
        metadata_auth_source_rank(&account.metadata),
        metadata_lane_authority_rank(&account.metadata),
        !account_is_lane_shadow(&account.key),
        !account.metadata.last_used_at().is_empty(),
        account.metadata.lane_last_confirmed_at(),
        account.metadata.last_plan_seen_at(),
        std::cmp::Reverse(account.key.len()),
        std::cmp::Reverse(account.key.as_str()),
    )
}

fn prune_unscoped_accounts(accounts: Vec<Account>) -> Vec<Account> {
    let mut scoped_identity_groups = std::collections::BTreeMap::<(String, String), bool>::new();
    let mut scoped_email_groups = std::collections::BTreeMap::<(String, String), bool>::new();
    for account in &accounts {
        let identity_key = metadata_identity_key(&account.metadata);
        let lane_key = metadata_lane_key(&account.metadata);
        let email = account.metadata.email.trim().to_ascii_lowercase();
        if identity_key.is_empty() || lane_key.is_empty() {
            continue;
        }
        let has_scope = !account.metadata.workspace_key.trim().is_empty();
        scoped_identity_groups
            .entry((identity_key, lane_key.clone()))
            .and_modify(|value| *value |= has_scope)
            .or_insert(has_scope);
        if !email.is_empty() {
            scoped_email_groups
                .entry((email, lane_key))
                .and_modify(|value| *value |= has_scope)
                .or_insert(has_scope);
        }
    }

    accounts
        .into_iter()
        .filter(|account| {
            let identity_key = metadata_identity_key(&account.metadata);
            let lane_key = metadata_lane_key(&account.metadata);
            let email = account.metadata.email.trim().to_ascii_lowercase();
            if identity_key.is_empty() || lane_key.is_empty() {
                return true;
            }
            let keep_only_scoped = scoped_identity_groups
                .get(&(identity_key, lane_key.clone()))
                .copied()
                .unwrap_or(false)
                || scoped_email_groups
                    .get(&(email, lane_key))
                    .copied()
                    .unwrap_or(false);
            !keep_only_scoped || !account.metadata.workspace_key.trim().is_empty()
        })
        .collect()
}

fn canonicalize_native_account(account: Account, all_accounts: &[Account]) -> Account {
    let Some(sibling) = canonical_lane_sibling(&account, all_accounts) else {
        return account;
    };

    let mut metadata = account.metadata.clone();
    if (metadata.identity_key.trim().is_empty()
        || metadata.identity_key.trim().starts_with("email:"))
        && !sibling.metadata.identity_key.trim().is_empty()
    {
        metadata.identity_key = sibling.metadata.identity_key.trim().to_string();
    }
    if metadata.workspace_key.trim().is_empty() && !sibling.metadata.workspace_key.trim().is_empty()
    {
        metadata.workspace_key = sibling.metadata.workspace_key.trim().to_string();
        metadata.workspace_title = sibling.metadata.workspace_title.trim().to_string();
    }

    Account {
        metadata,
        ..account
    }
}

fn overlay_account_with_probe(env: &Env, account: Account) -> Account {
    let Some(probe) = load_fresh_probe(env, &account.key) else {
        return account;
    };

    let mut metadata = account.metadata.clone();
    if let Some(account_snapshot) = probe.account.as_ref() {
        if let Some(email) = account_snapshot
            .email
            .as_ref()
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
        {
            metadata.email = email.to_ascii_lowercase();
        }
        if let Some(plan_type) = account_snapshot
            .plan_type
            .as_ref()
            .map(|value| normalize_lane_key(value))
            .filter(|value| !value.is_empty() && value != "unknown")
        {
            metadata.lane_key = plan_type;
        }
    }
    if let Some(rate_limits) = probe.rate_limits.as_ref()
        && let Some(plan_type) = rate_limits
            .plan_type
            .as_ref()
            .map(|value| normalize_lane_key(value))
            .filter(|value| !value.is_empty() && value != "unknown")
    {
        metadata.lane_key = plan_type;
    }
    if !probe.identity_key.trim().is_empty() {
        metadata.identity_key = probe.identity_key.trim().to_string();
    }

    Account {
        metadata,
        ..account
    }
}

fn load_fresh_probe(env: &Env, account: &str) -> Option<AppServerProbeRecord> {
    let path = probe_path(&env.base_home, account);
    load_probe(&path)
        .ok()
        .flatten()
        .filter(probe_is_fresh_for_discovery)
}

fn load_fresh_probe_map(env: &Env, accounts: &[Account]) -> BTreeMap<String, AppServerProbeRecord> {
    accounts
        .iter()
        .filter_map(|account| {
            load_fresh_probe(env, &account.key).map(|probe| (account.key.clone(), probe))
        })
        .collect()
}

fn probe_is_fresh_for_discovery(probe: &crate::app_server::AppServerProbeRecord) -> bool {
    let Ok(fetched_at) = DateTime::parse_from_rfc3339(&probe.fetched_at) else {
        return false;
    };
    let age = Utc::now()
        .signed_duration_since(fetched_at.with_timezone(&Utc))
        .num_seconds()
        .max(0) as u64;
    age <= APP_SERVER_DISCOVERY_PROBE_MAX_AGE_SECS && probe.error.is_none()
}

fn canonical_lane_sibling(account: &Account, all_accounts: &[Account]) -> Option<Account> {
    let email = account.metadata.email.trim().to_ascii_lowercase();
    let lane_key = metadata_lane_key(&account.metadata);
    if email.is_empty() || lane_key.is_empty() || lane_key == "unknown" {
        return None;
    }

    let mut siblings = all_accounts
        .iter()
        .filter(|candidate| candidate.key != account.key)
        .filter(|candidate| candidate.metadata.email.trim().eq_ignore_ascii_case(&email))
        .filter(|candidate| metadata_lane_key(&candidate.metadata) == lane_key)
        .cloned()
        .collect::<Vec<_>>();
    if siblings.is_empty() {
        return None;
    }

    let scoped_sibling_count = siblings
        .iter()
        .filter(|candidate| !candidate.metadata.workspace_key.trim().is_empty())
        .count();
    if !(lane_key == "plus" || scoped_sibling_count == 1) {
        return None;
    }

    siblings.sort_by(|left, right| {
        (
            !left.metadata.workspace_key.trim().is_empty(),
            metadata_identity_strength(&left.metadata),
            metadata_is_imported(&left.metadata),
            metadata_auth_source_rank(&left.metadata),
            left.metadata.last_plan_seen_at(),
            left.metadata.lane_last_confirmed_at(),
            left.metadata.last_used_at(),
        )
            .cmp(&(
                !right.metadata.workspace_key.trim().is_empty(),
                metadata_identity_strength(&right.metadata),
                metadata_is_imported(&right.metadata),
                metadata_auth_source_rank(&right.metadata),
                right.metadata.last_plan_seen_at(),
                right.metadata.lane_last_confirmed_at(),
                right.metadata.last_used_at(),
            ))
    });
    siblings.pop()
}

fn metadata_identity_key(meta: &AccountMetadata) -> String {
    if !meta.identity_key.trim().is_empty() {
        meta.identity_key.trim().to_string()
    } else if !meta.email.trim().is_empty() {
        format!("email:{}", meta.email.trim().to_ascii_lowercase())
    } else {
        String::new()
    }
}

fn metadata_lane_key(meta: &AccountMetadata) -> String {
    normalize_lane_key(&meta.lane_key)
}

fn account_record_key(account: &Account) -> String {
    let identity_key = metadata_identity_key(&account.metadata);
    let lane_key = metadata_lane_key(&account.metadata);
    let workspace_key = account.metadata.workspace_key.trim();
    if identity_key.is_empty() || lane_key.is_empty() {
        String::new()
    } else if workspace_key.is_empty() {
        format!("{identity_key}::{lane_key}")
    } else {
        format!("{identity_key}::{workspace_key}::{lane_key}")
    }
}

#[allow(clippy::if_same_then_else)]
pub fn normalize_lane_key(value: &str) -> String {
    let raw = value.trim().to_ascii_lowercase();
    if raw.contains("business") {
        "business".to_string()
    } else if raw.contains("team") {
        "team".to_string()
    } else if raw == "pro"
        || raw.contains(" pro")
        || raw.starts_with("pro-")
        || raw.ends_with("-pro")
    {
        "plus".to_string()
    } else if raw.contains("plus") {
        "plus".to_string()
    } else if raw.contains("free") {
        "free".to_string()
    } else {
        raw
    }
}

fn account_is_lane_shadow(account: &str) -> bool {
    account.contains("--")
}

fn metadata_is_imported(meta: &AccountMetadata) -> bool {
    !meta.imported_from.trim().is_empty()
        || matches!(
            meta.auth_source.trim().to_ascii_lowercase().as_str(),
            "cliproxy_import" | "bootstrap_import"
        )
}

fn metadata_identity_strength(meta: &AccountMetadata) -> i32 {
    let identity = meta.identity_key.trim();
    if identity.is_empty() {
        0
    } else if identity.starts_with("email:") {
        1
    } else {
        2
    }
}

fn metadata_auth_source_rank(meta: &AccountMetadata) -> i32 {
    match meta.auth_source.trim().to_ascii_lowercase().as_str() {
        "fresh_login" | "native_login" => 4,
        "cliproxy_import" | "bootstrap_import" => 0,
        _ => 2,
    }
}

fn metadata_lane_authority_rank(meta: &AccountMetadata) -> i32 {
    let lane_key = metadata_lane_key(meta);
    if !lane_key.is_empty() && lane_key != "unknown" {
        if !meta.workspace_key.trim().is_empty() {
            3
        } else {
            2
        }
    } else {
        0
    }
}

fn account_is_native(meta: &AccountMetadata) -> bool {
    let auth_source = meta.auth_source.trim().to_ascii_lowercase();
    let imported_from = meta.imported_from.trim();
    imported_from.is_empty()
        && !matches!(auth_source.as_str(), "cliproxy_import" | "bootstrap_import")
}

fn account_is_paid_lane(meta: &AccountMetadata) -> bool {
    // Only exclude accounts that are *known* to be on the free plan.
    // An empty or "unknown" `lane_key` means the account hasn't been
    // probed/classified yet (e.g. a brand-new fresh_login before its
    // first app-server probe completes) — excluding those would hide
    // just-added accounts from selection until their next probe run.
    // Downstream `build_candidates_with_runtime_usage` rejects them if
    // the probe later confirms they're free.
    metadata_lane_key(meta).as_str() != "free"
}

fn account_is_quarantined(meta: &AccountMetadata) -> bool {
    !meta.quarantine_reason.trim().is_empty()
}

fn account_is_usable(meta: &AccountMetadata) -> bool {
    !account_is_quarantined(meta) && account_is_paid_lane(meta)
}

pub fn quarantine_account(
    env: &Env,
    account: &str,
    reason: &str,
    plan_type: Option<&str>,
) -> Result<()> {
    let path = env.accounts_root.join(account).join(".codex-account.json");
    let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let mut object = read_metadata_value(&path);
    object.insert("quarantine_reason".to_string(), json!(reason));
    object.insert("quarantined_at".to_string(), json!(now));
    object.insert("route_blocked_reason".to_string(), json!(reason));
    if let Some(plan_type) = plan_type.map(str::trim).filter(|value| !value.is_empty()) {
        let lane_key = normalize_lane_key(plan_type);
        object.insert("plan_type".to_string(), json!(plan_type));
        object.insert("last_known_plan_type".to_string(), json!(plan_type));
        object.insert("lane_key".to_string(), json!(lane_key));
        object.insert("lane_last_confirmed_at".to_string(), json!(now));
        object.insert("last_plan_seen_at".to_string(), json!(now));
    }
    write_metadata_value(&path, object)
}

pub fn update_account_plan(
    env: &Env,
    account: &str,
    plan_type: &str,
    lane_key: &str,
) -> Result<()> {
    let path = env.accounts_root.join(account).join(".codex-account.json");
    let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let mut object = read_metadata_value(&path);
    object.insert("plan_type".to_string(), json!(plan_type));
    object.insert("last_known_plan_type".to_string(), json!(plan_type));
    object.insert("lane_key".to_string(), json!(lane_key));
    object.insert("lane_last_confirmed_at".to_string(), json!(now));
    object.insert("last_plan_seen_at".to_string(), json!(now));
    object.remove("quarantine_reason");
    object.remove("quarantined_at");
    if object
        .get("route_blocked_reason")
        .and_then(Value::as_str)
        .is_some_and(|value| value == "subscription_inactive" || value == "free_plan")
    {
        object.remove("route_blocked_reason");
    }
    write_metadata_value(&path, object)
}

fn read_metadata_value(path: &PathBuf) -> Map<String, Value> {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default()
}

fn write_metadata_value(path: &Path, object: Map<String, Value>) -> Result<()> {
    ensure_parent(path)?;
    crate::atomic_write::atomic_write_bytes(
        path,
        format!(
            "{}\n",
            serde_json::to_string_pretty(&Value::Object(object))?
        )
        .as_bytes(),
    )
}

impl AccountMetadata {
    fn lane_last_confirmed_at(&self) -> &str {
        self.lane_last_confirmed_at.as_str()
    }

    fn last_plan_seen_at(&self) -> &str {
        self.last_plan_seen_at.as_str()
    }

    fn last_used_at(&self) -> &str {
        self.last_used_at.as_str()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn account(key: &str, metadata: AccountMetadata) -> Account {
        Account {
            key: key.to_string(),
            root: PathBuf::from(format!("/tmp/{key}")),
            auth_file: PathBuf::from(format!("/tmp/{key}/auth.json")),
            metadata,
        }
    }

    #[test]
    fn dedupe_accounts_prefers_non_shadow_for_same_lane() {
        let base_meta = AccountMetadata {
            email: "demo@example.com".to_string(),
            identity_key: "user:demo".to_string(),
            lane_key: "team".to_string(),
            workspace_key: "org:personal".to_string(),
            workspace_title: "Personal".to_string(),
            ..AccountMetadata::default()
        };
        let kept = dedupe_accounts(vec![
            account("demo--team", base_meta.clone()),
            account("demo", base_meta),
        ]);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].key, "demo");
    }

    #[test]
    fn dedupe_accounts_hides_unscoped_when_scoped_lane_exists() {
        let accounts = dedupe_accounts(vec![
            account(
                "demo-generic",
                AccountMetadata {
                    email: "demo@example.com".to_string(),
                    identity_key: "user:demo".to_string(),
                    lane_key: "team".to_string(),
                    ..AccountMetadata::default()
                },
            ),
            account(
                "demo-personal",
                AccountMetadata {
                    email: "demo@example.com".to_string(),
                    identity_key: "user:demo".to_string(),
                    lane_key: "team".to_string(),
                    workspace_key: "org:personal".to_string(),
                    workspace_title: "Personal".to_string(),
                    ..AccountMetadata::default()
                },
            ),
        ]);
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].key, "demo-personal");
    }

    #[test]
    fn discover_native_filters_out_imported_accounts() {
        let accounts = dedupe_accounts(
            vec![
                account(
                    "native",
                    AccountMetadata {
                        email: "native@example.com".to_string(),
                        identity_key: "user:native".to_string(),
                        lane_key: "team".to_string(),
                        workspace_key: "org:native".to_string(),
                        auth_source: "fresh_login".to_string(),
                        ..AccountMetadata::default()
                    },
                ),
                account(
                    "imported",
                    AccountMetadata {
                        email: "imported@example.com".to_string(),
                        identity_key: "user:imported".to_string(),
                        lane_key: "team".to_string(),
                        workspace_key: "org:imported".to_string(),
                        auth_source: "cliproxy_import".to_string(),
                        imported_from: "cli-proxy-plus".to_string(),
                        ..AccountMetadata::default()
                    },
                ),
            ]
            .into_iter()
            .filter(|account| account_is_native(&account.metadata))
            .collect(),
        );

        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].key, "native");
    }

    #[test]
    fn canonicalize_native_plus_inherits_scoped_identity_from_imported_sibling() {
        let native = account(
            "vikione88-at-gmail-dot-com-2",
            AccountMetadata {
                email: "vikione88@gmail.com".to_string(),
                identity_key: "email:vikione88@gmail.com".to_string(),
                lane_key: "plus".to_string(),
                auth_source: "fresh_login".to_string(),
                ..AccountMetadata::default()
            },
        );
        let imported = account(
            "vikione88-at-gmail-dot-com",
            AccountMetadata {
                email: "vikione88@gmail.com".to_string(),
                identity_key: "user:user-Z3ZY".to_string(),
                lane_key: "plus".to_string(),
                workspace_key: "org:org-HliE".to_string(),
                workspace_title: "Personal".to_string(),
                auth_source: "cliproxy_import".to_string(),
                imported_from: "cli-proxy-plus".to_string(),
                ..AccountMetadata::default()
            },
        );

        let canonical = canonicalize_native_account(native, &[imported]);
        assert_eq!(canonical.metadata.identity_key, "user:user-Z3ZY");
        assert_eq!(canonical.metadata.workspace_key, "org:org-HliE");
        assert_eq!(canonical.metadata.workspace_title, "Personal");
    }

    #[test]
    fn canonicalize_native_team_skips_ambiguous_multiple_workspaces() {
        let native = account(
            "demo-team-native",
            AccountMetadata {
                email: "demo@example.com".to_string(),
                identity_key: "email:demo@example.com".to_string(),
                lane_key: "team".to_string(),
                auth_source: "fresh_login".to_string(),
                ..AccountMetadata::default()
            },
        );
        let imported_a = account(
            "demo-team-a",
            AccountMetadata {
                email: "demo@example.com".to_string(),
                identity_key: "user:demo".to_string(),
                lane_key: "team".to_string(),
                workspace_key: "org:a".to_string(),
                workspace_title: "A".to_string(),
                auth_source: "cliproxy_import".to_string(),
                imported_from: "cli-proxy-plus".to_string(),
                ..AccountMetadata::default()
            },
        );
        let imported_b = account(
            "demo-team-b",
            AccountMetadata {
                email: "demo@example.com".to_string(),
                identity_key: "user:demo".to_string(),
                lane_key: "team".to_string(),
                workspace_key: "org:b".to_string(),
                workspace_title: "B".to_string(),
                auth_source: "cliproxy_import".to_string(),
                imported_from: "cli-proxy-plus".to_string(),
                ..AccountMetadata::default()
            },
        );

        let canonical = canonicalize_native_account(native, &[imported_a, imported_b]);
        assert_eq!(canonical.metadata.identity_key, "email:demo@example.com");
        assert!(canonical.metadata.workspace_key.is_empty());
    }

    #[test]
    fn normalize_lane_key_treats_pro_as_plus() {
        assert_eq!(normalize_lane_key("pro"), "plus");
        assert_eq!(normalize_lane_key("chatgpt pro"), "plus");
        assert_eq!(normalize_lane_key("plus"), "plus");
    }

    #[test]
    fn discover_native_excludes_free_lane_accounts() {
        let env = Env {
            base_home: PathBuf::from("/tmp/cdx-v2-accounts-free"),
            accounts_root: PathBuf::from("/tmp/cdx-v2-accounts-free/.codex-accounts"),
            shared_codex_dir: PathBuf::from("/tmp/cdx-v2-accounts-free/.codex"),
            shared_auth_file: PathBuf::from("/tmp/cdx-v2-accounts-free/.codex/auth.json"),
            session_index_file: PathBuf::from(
                "/tmp/cdx-v2-accounts-free/.codex/session_index.jsonl",
            ),
        };

        fs::create_dir_all(env.accounts_root.join("paid/.codex")).unwrap();
        fs::create_dir_all(env.accounts_root.join("free/.codex")).unwrap();
        fs::write(env.accounts_root.join("paid/.codex/auth.json"), "{}").unwrap();
        fs::write(env.accounts_root.join("free/.codex/auth.json"), "{}").unwrap();
        fs::write(
            env.accounts_root.join("paid/.codex-account.json"),
            r#"{"email":"paid@example.com","identity_key":"user:paid","lane_key":"team","auth_source":"fresh_login"}"#,
        )
        .unwrap();
        fs::write(
            env.accounts_root.join("free/.codex-account.json"),
            r#"{"email":"free@example.com","identity_key":"user:free","lane_key":"free","auth_source":"fresh_login"}"#,
        )
        .unwrap();

        let accounts = discover_native(&env).unwrap();
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].key, "paid");

        let _ = fs::remove_dir_all(&env.base_home);
    }

    #[test]
    fn discover_native_excludes_quarantined_accounts() {
        let env = Env {
            base_home: PathBuf::from("/tmp/cdx-v2-accounts-quarantine"),
            accounts_root: PathBuf::from("/tmp/cdx-v2-accounts-quarantine/.codex-accounts"),
            shared_codex_dir: PathBuf::from("/tmp/cdx-v2-accounts-quarantine/.codex"),
            shared_auth_file: PathBuf::from("/tmp/cdx-v2-accounts-quarantine/.codex/auth.json"),
            session_index_file: PathBuf::from(
                "/tmp/cdx-v2-accounts-quarantine/.codex/session_index.jsonl",
            ),
        };

        fs::create_dir_all(env.accounts_root.join("paid/.codex")).unwrap();
        fs::create_dir_all(env.accounts_root.join("quarantined/.codex")).unwrap();
        fs::write(env.accounts_root.join("paid/.codex/auth.json"), "{}").unwrap();
        fs::write(env.accounts_root.join("quarantined/.codex/auth.json"), "{}").unwrap();
        fs::write(
            env.accounts_root.join("paid/.codex-account.json"),
            r#"{"email":"paid@example.com","identity_key":"user:paid","lane_key":"team","auth_source":"fresh_login"}"#,
        )
        .unwrap();
        fs::write(
            env.accounts_root.join("quarantined/.codex-account.json"),
            r#"{"email":"old@example.com","identity_key":"user:old","lane_key":"team","auth_source":"fresh_login","quarantine_reason":"subscription_inactive"}"#,
        )
        .unwrap();

        let accounts = discover_native(&env).unwrap();
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].key, "paid");

        let _ = fs::remove_dir_all(&env.base_home);
    }

    #[test]
    fn discover_native_uses_fresh_probe_lane_over_stale_metadata() {
        let env = Env {
            base_home: PathBuf::from("/tmp/cdx-v2-accounts-probe-override"),
            accounts_root: PathBuf::from("/tmp/cdx-v2-accounts-probe-override/.codex-accounts"),
            shared_codex_dir: PathBuf::from("/tmp/cdx-v2-accounts-probe-override/.codex"),
            shared_auth_file: PathBuf::from("/tmp/cdx-v2-accounts-probe-override/.codex/auth.json"),
            session_index_file: PathBuf::from(
                "/tmp/cdx-v2-accounts-probe-override/.codex/session_index.jsonl",
            ),
        };

        fs::create_dir_all(env.accounts_root.join("demo/.codex")).unwrap();
        fs::write(env.accounts_root.join("demo/.codex/auth.json"), "{}").unwrap();
        fs::write(
            env.accounts_root.join("demo/.codex-account.json"),
            r#"{"email":"demo@example.com","identity_key":"user:demo","lane_key":"plus","auth_source":"fresh_login"}"#,
        )
        .unwrap();
        fs::create_dir_all(crate::app_server::probes_dir(&env.base_home)).unwrap();
        crate::app_server::write_probe(
            &crate::app_server::probe_path(&env.base_home, "demo"),
            &crate::app_server::AppServerProbeRecord {
                fetched_at: chrono::Utc::now().to_rfc3339(),
                source_account: "demo".to_string(),
                identity_key: "user:demo".to_string(),
                account: Some(crate::app_server::AppServerAccountSnapshot {
                    email: Some("demo@example.com".to_string()),
                    plan_type: Some("free".to_string()),
                    auth_mode: Some("chatgpt".to_string()),
                }),
                ..crate::app_server::AppServerProbeRecord::default()
            },
        )
        .unwrap();

        let accounts = discover_native(&env).unwrap();
        assert!(accounts.is_empty());

        let _ = fs::remove_dir_all(&env.base_home);
    }

    #[test]
    fn validate_account_key_accepts_valid_names() {
        assert!(validate_account_key("alice").is_ok());
        assert!(validate_account_key("user-at-example-dot-com").is_ok());
        assert!(validate_account_key("demo.test").is_ok());
        assert!(validate_account_key("user_name").is_ok());
        assert!(validate_account_key("user@org").is_ok());
        assert!(validate_account_key("a1-B2_c3.D4@E5").is_ok());
    }

    #[test]
    fn validate_account_key_rejects_empty() {
        assert!(validate_account_key("").is_err());
    }

    #[test]
    fn validate_account_key_rejects_path_traversal() {
        assert!(validate_account_key("..").is_err());
        assert!(validate_account_key("../../../etc").is_err());
        assert!(validate_account_key("foo/bar").is_err());
        assert!(validate_account_key("a\0b").is_err());
    }

    #[test]
    fn validate_account_key_rejects_shell_metacharacters() {
        assert!(validate_account_key("foo;bar").is_err());
        assert!(validate_account_key("$(whoami)").is_err());
        assert!(validate_account_key("a b").is_err());
        assert!(validate_account_key("foo`id`").is_err());
        assert!(validate_account_key("name|cat").is_err());
        assert!(validate_account_key("a&b").is_err());
    }
}
