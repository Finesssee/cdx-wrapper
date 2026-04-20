use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Result, bail};
use base64::Engine as _;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use cdx_wrapper::ensure_owner_only_file;

use super::accounts::list_accounts;
use super::cliproxy_paths::{cli_proxy_api_auth_dir, cliproxy_auth_dir, cliproxy_snapshot_dir};
use super::dto::WorkspaceHint;
use super::lane_coord::update_metadata_map;
use super::markers::current_machine;
use super::metadata::{
    Metadata, account_is_lane_shadow, lane_is_paid, metadata_identity_key, metadata_lane_key,
    metadata_record_key, metadata_workspace_key, normalize_lane_key,
    normalized_metadata_entitlements, read_metadata, upsert_metadata_entitlement, write_metadata,
};
use super::{Env, ResolvedAccountMeta};

#[derive(Clone, Debug, Default, Deserialize)]
pub(super) struct CliproxyCodexExport {
    #[serde(default)]
    pub(super) access_token: String,
    #[serde(default)]
    pub(super) refresh_token: String,
    #[serde(default)]
    pub(super) id_token: String,
    #[serde(default)]
    pub(super) account_id: String,
    #[serde(default)]
    pub(super) auth_mode: String,
    #[serde(default)]
    pub(super) email: String,
    #[serde(default)]
    pub(super) label: String,
    #[serde(default)]
    pub(super) last_refresh: String,
    #[serde(default)]
    pub(super) disabled: bool,
    #[serde(default)]
    pub(super) source: String,
    #[serde(default)]
    pub(super) source_account: String,
    #[serde(default)]
    pub(super) source_path: String,
    #[serde(default)]
    pub(super) identity_key: String,
    #[serde(default)]
    pub(super) lane_key: String,
    #[serde(default)]
    pub(super) lane_source: String,
    #[serde(default)]
    pub(super) lane_last_confirmed_at: String,
    #[serde(default)]
    pub(super) last_known_plan_tier: String,
    #[serde(default)]
    pub(super) last_known_plan_type: String,
    #[serde(default)]
    pub(super) token_plan_hint: String,
    #[serde(default)]
    pub(super) captured_at: String,
    #[serde(default)]
    pub(super) name: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum CliproxyImportDisposition {
    New,
    Managed,
    Conflict,
    Stale,
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct CliproxyImportRow {
    pub(super) file: String,
    pub(super) source_account: String,
    pub(super) email: String,
    pub(super) disposition: CliproxyImportDisposition,
    pub(super) existing_account: Option<String>,
    pub(super) imported_account: Option<String>,
    pub(super) reason: String,
}

pub(super) fn decode_jwt_claims(token: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?;
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.as_bytes())
        .ok()?;
    serde_json::from_slice::<Value>(&decoded).ok()
}

pub(super) fn cliproxy_export_claims(export: &CliproxyCodexExport) -> Option<Value> {
    decode_jwt_claims(&export.id_token).or_else(|| decode_jwt_claims(&export.access_token))
}

pub(super) fn cliproxy_export_auth_claims(export: &CliproxyCodexExport) -> Option<Value> {
    cliproxy_export_claims(export)
        .and_then(|claims| claims.get("https://api.openai.com/auth").cloned())
}

pub(super) fn workspace_key_from_parts(id: &str, title: &str) -> String {
    let trimmed_id = id.trim();
    if !trimmed_id.is_empty() {
        format!("org:{trimmed_id}")
    } else {
        let trimmed_title = title.trim().to_ascii_lowercase();
        if trimmed_title.is_empty() {
            String::new()
        } else {
            format!("org-title:{trimmed_title}")
        }
    }
}

pub(super) fn cliproxy_export_workspace_hint(export: &CliproxyCodexExport) -> WorkspaceHint {
    let Some(auth) = cliproxy_export_auth_claims(export) else {
        return WorkspaceHint::default();
    };
    let Some(orgs) = auth.get("organizations").and_then(Value::as_array) else {
        return WorkspaceHint::default();
    };
    let selected = orgs
        .iter()
        .find(|org| org.get("is_default").and_then(Value::as_bool) == Some(true))
        .or_else(|| orgs.first());
    let Some(selected) = selected else {
        return WorkspaceHint::default();
    };
    let id = selected
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let title = selected
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    WorkspaceHint {
        key: workspace_key_from_parts(&id, &title),
        title,
    }
}

pub(super) fn cliproxy_export_user_id(export: &CliproxyCodexExport) -> String {
    cliproxy_export_auth_claims(export)
        .and_then(|auth| {
            auth.get("chatgpt_user_id")
                .or_else(|| auth.get("user_id"))
                .and_then(Value::as_str)
                .map(|value| value.trim().to_string())
        })
        .unwrap_or_default()
}

pub(super) fn account_name_fragment(value: &str) -> String {
    let mut out = String::new();
    for ch in value.trim().chars() {
        let fragment = match ch {
            'a'..='z' | '0'..='9' => ch.to_string(),
            'A'..='Z' => ch.to_ascii_lowercase().to_string(),
            '@' => "-at-".to_string(),
            '.' => "-dot-".to_string(),
            '+' => "-plus-".to_string(),
            '_' | ' ' | '/' | ':' => "-".to_string(),
            _ => "-".to_string(),
        };
        out.push_str(&fragment);
    }
    let compact = out
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    compact.trim_matches('-').to_string()
}

pub(super) fn short_workspace_suffix(workspace: &WorkspaceHint) -> String {
    let title = account_name_fragment(&workspace.title);
    let id_suffix = workspace
        .key
        .strip_prefix("org:")
        .map(|value| value.chars().take(8).collect::<String>())
        .unwrap_or_default();
    if !title.is_empty() && !id_suffix.is_empty() {
        format!("{title}-{id_suffix}")
    } else if !title.is_empty() {
        title
    } else {
        id_suffix
    }
}

pub(super) fn derived_cliproxy_source_account(
    export: &CliproxyCodexExport,
    file_name: &str,
) -> String {
    if !export.source_account.trim().is_empty() {
        return export.source_account.trim().to_string();
    }
    let email = cliproxy_export_email(export);
    let lane_key = cliproxy_export_lane_key(export);
    let workspace = cliproxy_export_workspace_hint(export);
    let file_stem = file_name
        .strip_suffix(".json")
        .unwrap_or(file_name)
        .strip_prefix("codex-")
        .unwrap_or(file_name);
    let mut parts = Vec::new();
    let base = if !email.is_empty() {
        account_name_fragment(&email)
    } else {
        account_name_fragment(file_stem)
    };
    if !base.is_empty() {
        parts.push(base);
    }
    if !lane_key.is_empty() && lane_key != "unknown" {
        parts.push(lane_key);
    }
    let workspace_suffix = short_workspace_suffix(&workspace);
    if !workspace_suffix.is_empty() {
        parts.push(workspace_suffix);
    }
    let derived = parts.join("--");
    if derived.is_empty() {
        account_name_fragment(file_stem)
    } else {
        derived
    }
}

pub(super) fn cliproxy_export_email(export: &CliproxyCodexExport) -> String {
    if !export.email.trim().is_empty() {
        export.email.trim().to_ascii_lowercase()
    } else {
        cliproxy_export_claims(export)
            .and_then(|claims| {
                claims
                    .get("email")
                    .or_else(|| {
                        claims
                            .get("https://api.openai.com/profile")
                            .and_then(Value::as_object)
                            .and_then(|profile| profile.get("email"))
                    })
                    .and_then(Value::as_str)
                    .map(|value| value.trim().to_ascii_lowercase())
            })
            .unwrap_or_default()
    }
}

pub(super) fn cliproxy_export_plan_type(export: &CliproxyCodexExport) -> String {
    if !export.last_known_plan_type.trim().is_empty() {
        export.last_known_plan_type.trim().to_string()
    } else if !export.last_known_plan_tier.trim().is_empty() {
        export.last_known_plan_tier.trim().to_string()
    } else if !export.token_plan_hint.trim().is_empty() {
        export.token_plan_hint.trim().to_string()
    } else if !export.lane_key.trim().is_empty() {
        export.lane_key.trim().to_string()
    } else {
        cliproxy_export_claims(export)
            .and_then(|claims| {
                claims
                    .get("https://api.openai.com/auth")
                    .and_then(Value::as_object)
                    .and_then(|auth| auth.get("chatgpt_plan_type"))
                    .and_then(Value::as_str)
                    .map(|value| value.trim().to_string())
            })
            .unwrap_or_default()
    }
}

pub(super) fn cliproxy_export_identity_key(export: &CliproxyCodexExport, email: &str) -> String {
    let explicit = export.identity_key.trim();
    if explicit.starts_with("user:") || explicit.starts_with("email:") {
        explicit.to_string()
    } else if !cliproxy_export_user_id(export).is_empty() {
        format!("user:{}", cliproxy_export_user_id(export))
    } else if !explicit.is_empty() {
        export.identity_key.trim().to_string()
    } else if !email.trim().is_empty() {
        format!("email:{}", email.trim().to_ascii_lowercase())
    } else if !export.account_id.trim().is_empty() {
        format!("account:{}", export.account_id.trim())
    } else {
        String::new()
    }
}

pub(super) fn cliproxy_export_lane_key(export: &CliproxyCodexExport) -> String {
    normalize_lane_key(&cliproxy_export_plan_type(export))
}

pub(super) fn cliproxy_export_confirmed_at(export: &CliproxyCodexExport) -> String {
    if !export.lane_last_confirmed_at.trim().is_empty() {
        export.lane_last_confirmed_at.trim().to_string()
    } else if !export.captured_at.trim().is_empty() {
        export.captured_at.trim().to_string()
    } else if !export.last_refresh.trim().is_empty() {
        export.last_refresh.trim().to_string()
    } else {
        Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    }
}

pub(super) fn cliproxy_export_has_required_auth(export: &CliproxyCodexExport) -> bool {
    !export.disabled
        && !export.access_token.trim().is_empty()
        && !export.refresh_token.trim().is_empty()
        && (!export.id_token.trim().is_empty() || !export.account_id.trim().is_empty())
}

pub(super) fn read_cliproxy_export_file(path: &Path) -> Result<CliproxyCodexExport> {
    Ok(serde_json::from_str::<CliproxyCodexExport>(
        &fs::read_to_string(path)?,
    )?)
}

pub(super) fn collect_cliproxy_export_paths() -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    let mut seen = std::collections::BTreeSet::new();

    for auth_dir in [cliproxy_auth_dir(), cli_proxy_api_auth_dir()]
        .into_iter()
        .flatten()
    {
        if !auth_dir.exists() {
            continue;
        }
        for entry in fs::read_dir(&auth_dir)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let file_name = entry.file_name().to_string_lossy().to_string();
            if !file_name.starts_with("codex-") || !file_name.ends_with(".json") {
                continue;
            }
            let path = entry.path().canonicalize().unwrap_or_else(|_| entry.path());
            if seen.insert(path.clone()) {
                paths.push(path);
            }
        }
    }

    if let Some(snapshot_dir) = cliproxy_snapshot_dir()
        && snapshot_dir.exists()
    {
        for account_dir in fs::read_dir(snapshot_dir)? {
            let account_dir = account_dir?;
            if !account_dir.file_type()?.is_dir() {
                continue;
            }
            for entry in fs::read_dir(account_dir.path())? {
                let entry = entry?;
                if !entry.file_type()?.is_file() {
                    continue;
                }
                if entry.path().extension().and_then(|ext| ext.to_str()) != Some("json") {
                    continue;
                }
                let path = entry.path().canonicalize().unwrap_or_else(|_| entry.path());
                if seen.insert(path.clone()) {
                    paths.push(path);
                }
            }
        }
    }

    paths.sort();
    Ok(paths)
}

pub(super) fn collect_cliproxy_lane_candidates() -> Result<Vec<(PathBuf, CliproxyCodexExport)>> {
    let mut exports = Vec::new();
    for path in collect_cliproxy_export_paths()? {
        if let Ok(export) = read_cliproxy_export_file(&path) {
            exports.push((path, export));
        }
    }
    Ok(exports)
}

pub(super) fn next_lane_shadow_account_name(
    env: &Env,
    canonical_account: &str,
    lane_key: &str,
) -> String {
    let stem = format!("{canonical_account}--{lane_key}");
    if !env.account_home(&stem).exists() {
        return stem;
    }
    for ordinal in 2.. {
        let candidate = format!("{canonical_account}--{lane_key}-{ordinal}");
        if !env.account_home(&candidate).exists() {
            return candidate;
        }
    }
    unreachable!("ordinal loop should always find an unused lane shadow account name")
}

pub(super) fn prune_unscoped_visible_accounts(
    rows: Vec<ResolvedAccountMeta>,
) -> Vec<ResolvedAccountMeta> {
    let mut scoped_identity_groups = std::collections::BTreeMap::<(String, String), bool>::new();
    let mut scoped_email_groups = std::collections::BTreeMap::<(String, String), bool>::new();
    for row in &rows {
        let identity_key = metadata_identity_key(&row.metadata);
        let lane_key = metadata_lane_key(&row.metadata);
        let email = row.metadata.email.trim().to_ascii_lowercase();
        if identity_key.is_empty() || lane_key.is_empty() {
            continue;
        }
        let has_scope = !metadata_workspace_key(&row.metadata).is_empty();
        scoped_identity_groups
            .entry((identity_key, lane_key))
            .and_modify(|value| *value |= has_scope)
            .or_insert(has_scope);
        if !email.is_empty() {
            scoped_email_groups
                .entry((email, metadata_lane_key(&row.metadata)))
                .and_modify(|value| *value |= has_scope)
                .or_insert(has_scope);
        }
    }
    rows.into_iter()
        .filter(|row| {
            let identity_key = metadata_identity_key(&row.metadata);
            let lane_key = metadata_lane_key(&row.metadata);
            let email = row.metadata.email.trim().to_ascii_lowercase();
            if identity_key.is_empty() || lane_key.is_empty() {
                return true;
            }
            let keep_only_scoped = scoped_identity_groups
                .get(&(identity_key, lane_key))
                .copied()
                .unwrap_or(false)
                || scoped_email_groups
                    .get(&(email, metadata_lane_key(&row.metadata)))
                    .copied()
                    .unwrap_or(false);
            !keep_only_scoped || !metadata_workspace_key(&row.metadata).is_empty()
        })
        .collect()
}

pub(super) fn import_cliproxy_lane_shadow_root(
    env: &Env,
    export: &CliproxyCodexExport,
    canonical_account: &str,
    canonical_meta: &Metadata,
    target_account: &str,
) -> Result<()> {
    let auth_path = env.auth_file(target_account);
    let meta_path = env.metadata_file(target_account);
    if auth_path.exists() {
        bail!("target auth already exists for {}", target_account);
    }
    if let Some(parent) = auth_path.parent() {
        fs::create_dir_all(parent)?;
    }
    cdx_wrapper::atomic_write::atomic_write_bytes(
        &auth_path,
        format!(
            "{}\n",
            serde_json::to_string_pretty(&cdx_auth_payload_from_cliproxy(export))?
        )
        .as_bytes(),
    )?;
    ensure_owner_only_file(&auth_path)?;

    let email = if canonical_meta.email.trim().is_empty() {
        cliproxy_export_email(export)
    } else {
        canonical_meta.email.trim().to_ascii_lowercase()
    };
    let lane_key = cliproxy_export_lane_key(export);
    let plan_type = cliproxy_export_plan_type(export);
    let confirmed_at = cliproxy_export_confirmed_at(export);
    let workspace = cliproxy_export_workspace_hint(export);
    let label = if canonical_meta.label.trim().is_empty() {
        cliproxy_account_label(export)
    } else {
        canonical_meta.label.trim().to_string()
    };
    let identity_key = if canonical_meta.identity_key.trim().is_empty() {
        format!("email:{email}")
    } else {
        canonical_meta.identity_key.trim().to_string()
    };
    let lane_source = if !export.captured_at.trim().is_empty() {
        "cliproxy_snapshot".to_string()
    } else {
        "cliproxy_lane_import".to_string()
    };
    let mut metadata = Metadata {
        label,
        email,
        account_id: export.account_id.trim().to_string(),
        auth_source: "cliproxy_import".to_string(),
        imported_from: "cli-proxy-plus".to_string(),
        identity_key,
        workspace_key: workspace.key.clone(),
        workspace_title: workspace.title.clone(),
        lane_key: lane_key.clone(),
        lane_source: lane_source.clone(),
        lane_last_confirmed_at: confirmed_at.clone(),
        entitlements: Vec::new(),
        last_known_plan_tier: lane_key.clone(),
        note: String::new(),
        favorite: false,
        last_used_machine: String::new(),
        last_used_at: String::new(),
        last_known_plan_type: plan_type.clone(),
        last_plan_seen_at: confirmed_at.clone(),
        free_plan_since: String::new(),
        route_blocked_reason: String::new(),
    };
    upsert_metadata_entitlement(
        &mut metadata,
        &lane_key,
        &workspace,
        &lane_source,
        &confirmed_at,
        &plan_type,
    );
    write_metadata(&meta_path, &metadata)?;
    update_metadata_map(&meta_path, |object| {
        object.insert("plan".to_string(), Value::String(plan_type.clone()));
        object.insert(
            "imported_from".to_string(),
            Value::String("cli-proxy-plus".to_string()),
        );
        object.insert(
            "imported_lane_from".to_string(),
            Value::String(canonical_account.to_string()),
        );
        object.insert(
            "import_source".to_string(),
            Value::String(export.source.trim().to_string()),
        );
        object.insert(
            "import_source_path".to_string(),
            Value::String(export.source_path.trim().to_string()),
        );
        object.insert(
            "source_account".to_string(),
            Value::String(canonical_account.to_string()),
        );
        if !workspace.key.is_empty() {
            object.insert(
                "workspace_key".to_string(),
                Value::String(workspace.key.clone()),
            );
        }
        if !workspace.title.is_empty() {
            object.insert(
                "workspace_title".to_string(),
                Value::String(workspace.title.clone()),
            );
        }
    })?;
    Ok(())
}

pub(super) fn materialize_cliproxy_lane_roots(env: &Env) -> Result<Vec<String>> {
    if cliproxy_auth_dir().is_none() && cli_proxy_api_auth_dir().is_none() {
        return Ok(Vec::new());
    }
    let exports = collect_cliproxy_lane_candidates()?;
    let mut existing = existing_accounts_by_identity(env)?;
    let mut imported = Vec::new();

    for (path, export) in exports {
        if !cliproxy_export_has_required_auth(&export) {
            continue;
        }
        let lane_key = cliproxy_export_lane_key(&export);
        if lane_key.is_empty() || lane_key == "unknown" || lane_key == "free" {
            continue;
        }
        let email = cliproxy_export_email(&export);
        if email.is_empty() {
            continue;
        }

        let file_name = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("codex-export.json");
        let source_account = derived_cliproxy_source_account(&export, file_name);
        let workspace = cliproxy_export_workspace_hint(&export);
        let canonical = if env.auth_file(&source_account).exists() {
            Some(source_account.clone())
        } else {
            existing
                .iter()
                .find(|(_, meta)| {
                    meta.email.eq_ignore_ascii_case(&email)
                        && metadata_workspace_key(meta) == workspace.key
                })
                .map(|(account, _)| account.clone())
                .or_else(|| {
                    existing
                        .iter()
                        .find(|(_, meta)| {
                            meta.email.eq_ignore_ascii_case(&email)
                                && metadata_workspace_key(meta).is_empty()
                        })
                        .map(|(account, _)| account.clone())
                })
        };
        let Some(canonical_account) = canonical else {
            continue;
        };
        let canonical_meta = read_metadata(&env.metadata_file(&canonical_account));
        let identity_key = metadata_identity_key(&canonical_meta);
        let canonical_lane = metadata_lane_key(&canonical_meta);
        let canonical_auth_source = canonical_meta.auth_source.trim().to_ascii_lowercase();
        let declared_lanes = normalized_metadata_entitlements(&canonical_meta)
            .into_iter()
            .map(|entitlement| entitlement.lane_key)
            .collect::<std::collections::BTreeSet<_>>();
        if identity_key.is_empty() || canonical_lane == lane_key {
            continue;
        }
        if matches!(
            canonical_auth_source.as_str(),
            "fresh_login" | "native_login"
        ) {
            continue;
        }
        if declared_lanes.len() <= 1 {
            continue;
        }
        if matches!(canonical_lane.as_str(), "unknown" | "free")
            || canonical_meta.route_blocked_reason.trim() == "free_plan"
        {
            continue;
        }
        if existing.iter().any(|(_, meta)| {
            metadata_identity_key(meta) == identity_key
                && metadata_lane_key(meta) == lane_key
                && metadata_workspace_key(meta) == workspace.key
        }) {
            continue;
        }

        let target_account = next_lane_shadow_account_name(env, &canonical_account, &lane_key);
        import_cliproxy_lane_shadow_root(
            env,
            &export,
            &canonical_account,
            &canonical_meta,
            &target_account,
        )?;
        existing.push((
            target_account.clone(),
            read_metadata(&env.metadata_file(&target_account)),
        ));
        imported.push(target_account);
    }

    Ok(imported)
}

pub(super) fn cliproxy_matches_filters(export: &CliproxyCodexExport, filters: &[String]) -> bool {
    if filters.is_empty() {
        return true;
    }
    let email = cliproxy_export_email(export);
    let source_account = if export.source_account.trim().is_empty() {
        String::new()
    } else {
        export.source_account.to_ascii_lowercase()
    };
    filters.iter().all(|filter| {
        let needle = filter.trim().to_ascii_lowercase();
        !needle.is_empty()
            && (source_account.contains(&needle)
                || email.contains(&needle)
                || export.label.to_ascii_lowercase().contains(&needle))
    })
}

pub(super) fn cliproxy_account_label(export: &CliproxyCodexExport) -> String {
    let label = export.label.trim();
    if !label.is_empty() {
        label.to_string()
    } else {
        let email = cliproxy_export_email(export);
        if !email.is_empty() {
            email
        } else if !export.source_account.trim().is_empty() {
            export.source_account.trim().to_string()
        } else {
            "unknown".to_string()
        }
    }
}

pub(super) fn cdx_auth_payload_from_cliproxy(export: &CliproxyCodexExport) -> Value {
    let token_id_value = if export.id_token.trim().is_empty() {
        export.access_token.trim()
    } else {
        export.id_token.trim()
    };
    json!({
        "OPENAI_API_KEY": Value::Null,
        "auth_mode": if export.auth_mode.trim().is_empty() { "chatgpt" } else { export.auth_mode.trim() },
        "last_refresh": export.last_refresh.trim(),
        "tokens": {
            "access_token": export.access_token.trim(),
            "refresh_token": export.refresh_token.trim(),
            "id_token": token_id_value,
            "account_id": export.account_id.trim(),
        }
    })
}

pub(super) fn existing_accounts_by_identity(env: &Env) -> Result<Vec<(String, Metadata)>> {
    let mut rows = Vec::new();
    for account in list_accounts(env)? {
        rows.push((account.clone(), read_metadata(&env.metadata_file(&account))));
    }
    Ok(rows)
}

pub(super) fn cliproxy_export_record_key(export: &CliproxyCodexExport, email: &str) -> String {
    let identity_key = cliproxy_export_identity_key(export, email);
    let lane_key = cliproxy_export_lane_key(export);
    let workspace = cliproxy_export_workspace_hint(export);
    if identity_key.is_empty() {
        String::new()
    } else if workspace.key.is_empty() {
        format!("{identity_key}::{lane_key}")
    } else {
        format!("{identity_key}::{}::{lane_key}", workspace.key)
    }
}

pub(super) fn classify_cliproxy_export(
    env: &Env,
    existing: &[(String, Metadata)],
    export: &CliproxyCodexExport,
    file_name: &str,
) -> CliproxyImportRow {
    let email = cliproxy_export_email(export);
    let source_account = derived_cliproxy_source_account(export, file_name);
    let identity_key = cliproxy_export_identity_key(export, &email);
    let record_key = cliproxy_export_record_key(export, &email);
    let workspace = cliproxy_export_workspace_hint(export);
    let export_lane = cliproxy_export_lane_key(export);

    if export.disabled
        || export.access_token.trim().is_empty()
        || export.refresh_token.trim().is_empty()
        || (export.id_token.trim().is_empty() && export.account_id.trim().is_empty())
        || source_account.is_empty()
    {
        return CliproxyImportRow {
            file: file_name.to_string(),
            source_account,
            email,
            disposition: CliproxyImportDisposition::Stale,
            existing_account: None,
            imported_account: None,
            reason: "missing required auth fields or disabled export".to_string(),
        };
    }

    if export_lane == "free"
        && !email.is_empty()
        && existing.iter().any(|(_, meta)| {
            meta.email.eq_ignore_ascii_case(&email)
                && matches!(
                    meta.auth_source.trim().to_ascii_lowercase().as_str(),
                    "fresh_login" | "native_login"
                )
                && lane_is_paid(&metadata_lane_key(meta))
        })
    {
        return CliproxyImportRow {
            file: file_name.to_string(),
            source_account,
            email,
            disposition: CliproxyImportDisposition::Stale,
            existing_account: None,
            imported_account: None,
            reason: "stale free export superseded by fresh paid account".to_string(),
        };
    }

    if account_is_lane_shadow(&source_account)
        && !email.is_empty()
        && existing.iter().any(|(_, meta)| {
            meta.email.eq_ignore_ascii_case(&email)
                && matches!(
                    meta.auth_source.trim().to_ascii_lowercase().as_str(),
                    "fresh_login" | "native_login"
                )
                && lane_is_paid(&metadata_lane_key(meta))
        })
    {
        return CliproxyImportRow {
            file: file_name.to_string(),
            source_account,
            email,
            disposition: CliproxyImportDisposition::Stale,
            existing_account: None,
            imported_account: None,
            reason: "stale lane-shadow export superseded by fresh paid account".to_string(),
        };
    }

    if env.auth_file(&source_account).exists() {
        let existing_meta = read_metadata(&env.metadata_file(&source_account));
        let existing_identity = metadata_identity_key(&existing_meta);
        if (!record_key.is_empty() && metadata_record_key(&existing_meta) == record_key)
            || (!identity_key.is_empty()
                && existing_identity == identity_key
                && metadata_workspace_key(&existing_meta) == workspace.key
                && metadata_lane_key(&existing_meta) == export_lane)
            || (!email.is_empty()
                && existing_meta.email.eq_ignore_ascii_case(&email)
                && metadata_workspace_key(&existing_meta) == workspace.key
                && metadata_lane_key(&existing_meta) == export_lane)
        {
            return CliproxyImportRow {
                file: file_name.to_string(),
                source_account,
                email,
                disposition: CliproxyImportDisposition::Managed,
                existing_account: Some(export.source_account.trim().to_string()),
                imported_account: None,
                reason: "already managed by cdx".to_string(),
            };
        }
        return CliproxyImportRow {
            file: file_name.to_string(),
            source_account,
            email,
            disposition: CliproxyImportDisposition::Conflict,
            existing_account: Some(export.source_account.trim().to_string()),
            imported_account: None,
            reason: "source_account path already exists with different identity".to_string(),
        };
    }

    if !record_key.is_empty()
        && let Some((account, _)) = existing
            .iter()
            .find(|(_, meta)| metadata_record_key(meta) == record_key)
    {
        return CliproxyImportRow {
            file: file_name.to_string(),
            source_account,
            email,
            disposition: CliproxyImportDisposition::Managed,
            existing_account: Some(account.clone()),
            imported_account: None,
            reason: "matching identity, workspace, and lane already managed by cdx".to_string(),
        };
    }

    if !identity_key.is_empty()
        && let Some((account, _)) = existing.iter().find(|(_, meta)| {
            metadata_identity_key(meta) == identity_key
                && metadata_workspace_key(meta) == workspace.key
                && metadata_lane_key(meta) == export_lane
        })
    {
        return CliproxyImportRow {
            file: file_name.to_string(),
            source_account,
            email,
            disposition: CliproxyImportDisposition::Managed,
            existing_account: Some(account.clone()),
            imported_account: None,
            reason: "matching identity/workspace lane already managed by cdx".to_string(),
        };
    }

    if !email.is_empty()
        && let Some((account, meta)) = existing.iter().find(|(_, meta)| {
            meta.email.eq_ignore_ascii_case(&email)
                && metadata_workspace_key(meta) == workspace.key
                && metadata_lane_key(meta) == export_lane
        })
    {
        let conflicting_account_id = !export.account_id.trim().is_empty()
            && !meta.account_id.trim().is_empty()
            && meta.account_id.trim() != export.account_id.trim()
            && !identity_key.starts_with("user:")
            && workspace.key.is_empty();
        if conflicting_account_id {
            return CliproxyImportRow {
                file: file_name.to_string(),
                source_account,
                email,
                disposition: CliproxyImportDisposition::Conflict,
                existing_account: Some(account.clone()),
                imported_account: None,
                reason: "matching email/lane has different account_id in cdx".to_string(),
            };
        }
        return CliproxyImportRow {
            file: file_name.to_string(),
            source_account,
            email,
            disposition: CliproxyImportDisposition::Managed,
            existing_account: Some(account.clone()),
            imported_account: None,
            reason: if metadata_record_key(meta) == record_key {
                "matching email already managed by cdx".to_string()
            } else {
                "matching email/workspace lane already managed by cdx".to_string()
            },
        };
    }

    CliproxyImportRow {
        file: file_name.to_string(),
        source_account,
        email,
        disposition: CliproxyImportDisposition::New,
        existing_account: None,
        imported_account: None,
        reason: "new cliproxy codex export".to_string(),
    }
}

pub(super) fn import_cliproxy_export(
    env: &Env,
    export: &CliproxyCodexExport,
    account: &str,
) -> Result<()> {
    let auth_path = env.auth_file(account);
    let meta_path = env.metadata_file(account);
    if auth_path.exists() {
        bail!("target auth already exists for {}", account);
    }
    if let Some(parent) = auth_path.parent() {
        fs::create_dir_all(parent)?;
    }
    cdx_wrapper::atomic_write::atomic_write_bytes(
        &auth_path,
        format!(
            "{}\n",
            serde_json::to_string_pretty(&cdx_auth_payload_from_cliproxy(export))?
        )
        .as_bytes(),
    )?;
    ensure_owner_only_file(&auth_path)?;

    let email = cliproxy_export_email(export);
    let plan_type = cliproxy_export_plan_type(export);
    let lane_key = cliproxy_export_lane_key(export);
    let identity_key = cliproxy_export_identity_key(export, &email);
    let workspace = cliproxy_export_workspace_hint(export);
    let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let mut metadata = Metadata {
        label: cliproxy_account_label(export),
        email,
        account_id: export.account_id.trim().to_string(),
        auth_source: "cliproxy_import".to_string(),
        imported_from: "cli-proxy-plus".to_string(),
        identity_key,
        workspace_key: workspace.key.clone(),
        workspace_title: workspace.title.clone(),
        lane_key: lane_key.clone(),
        lane_source: if export.lane_source.trim().is_empty() {
            "cliproxy_import".to_string()
        } else {
            export.lane_source.trim().to_string()
        },
        lane_last_confirmed_at: if export.lane_last_confirmed_at.trim().is_empty() {
            now.clone()
        } else {
            export.lane_last_confirmed_at.trim().to_string()
        },
        last_known_plan_tier: lane_key.clone(),
        note: "imported from cli-proxy-plus".to_string(),
        favorite: false,
        last_used_machine: String::new(),
        last_used_at: String::new(),
        last_known_plan_type: plan_type.clone(),
        last_plan_seen_at: now.clone(),
        free_plan_since: String::new(),
        route_blocked_reason: String::new(),
        entitlements: Vec::new(),
    };
    if !lane_key.is_empty() && lane_key != "unknown" {
        let lane_source = metadata.lane_source.clone();
        let lane_last_confirmed_at = metadata.lane_last_confirmed_at.clone();
        upsert_metadata_entitlement(
            &mut metadata,
            &lane_key,
            &workspace,
            &lane_source,
            &lane_last_confirmed_at,
            &plan_type,
        );
    }
    write_metadata(&meta_path, &metadata)?;
    update_metadata_map(&meta_path, |object| {
        object.insert(
            "name".to_string(),
            Value::String(export.name.trim().to_string()),
        );
        object.insert("plan".to_string(), Value::String(plan_type.clone()));
        object.insert(
            "auth_source".to_string(),
            Value::String("cliproxy_import".to_string()),
        );
        object.insert(
            "imported_from".to_string(),
            Value::String("cli-proxy-plus".to_string()),
        );
        object.insert("imported_at".to_string(), Value::String(now.clone()));
        object.insert(
            "owner_machine".to_string(),
            Value::String(current_machine()),
        );
        object.insert(
            "source_account".to_string(),
            Value::String(account.to_string()),
        );
        object.insert(
            "import_source".to_string(),
            Value::String(export.source.trim().to_string()),
        );
        object.insert(
            "import_source_path".to_string(),
            Value::String(export.source_path.trim().to_string()),
        );
        if !workspace.key.is_empty() {
            object.insert(
                "workspace_key".to_string(),
                Value::String(workspace.key.clone()),
            );
        }
        if !workspace.title.is_empty() {
            object.insert(
                "workspace_title".to_string(),
                Value::String(workspace.title.clone()),
            );
        }
    })?;
    Ok(())
}

pub(super) fn run_import_cliproxy(
    env: &Env,
    apply: bool,
    json_output: bool,
    account_filters: Vec<String>,
) -> Result<ExitCode> {
    let (auth_dirs, rows) = collect_cliproxy_import_rows(env, apply, &account_filters)?;

    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "apply": apply,
                "auth_dirs": auth_dirs,
                "rows": rows,
            }))?
        );
        return Ok(ExitCode::SUCCESS);
    }

    println!(
        "{} Codex auth exports from {}",
        if apply {
            "Imported/reconciled"
        } else {
            "Scanned"
        },
        auth_dirs
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );
    for row in &rows {
        let target = row
            .imported_account
            .as_ref()
            .or(row.existing_account.as_ref())
            .cloned()
            .unwrap_or_else(|| "-".to_string());
        println!(
            "{:9} {:35} {:30} {}",
            format!("{:?}", row.disposition).to_ascii_lowercase(),
            row.source_account,
            target,
            row.reason
        );
    }
    if !apply {
        println!("Run with --apply to import rows classified as new.");
    }
    Ok(ExitCode::SUCCESS)
}

pub(super) fn collect_cliproxy_import_rows(
    env: &Env,
    apply: bool,
    account_filters: &[String],
) -> Result<(Vec<PathBuf>, Vec<CliproxyImportRow>)> {
    let mut auth_dirs = Vec::new();
    if let Some(path) = cliproxy_auth_dir() {
        auth_dirs.push(path);
    }
    if let Some(path) = cli_proxy_api_auth_dir() {
        auth_dirs.push(path);
    }
    if auth_dirs.is_empty() {
        bail!(
            "Codex auth export dirs not found; set CLIPROXY_HOME or ensure ~/.cli-proxy-api exists"
        );
    }
    let mut rows = Vec::new();
    let mut existing = existing_accounts_by_identity(env)?;

    for path in collect_cliproxy_export_paths()? {
        let file_name = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("codex-export.json")
            .to_string();
        let export = match serde_json::from_str::<CliproxyCodexExport>(&fs::read_to_string(&path)?)
        {
            Ok(export) => export,
            Err(_) => {
                rows.push(CliproxyImportRow {
                    file: file_name,
                    source_account: String::new(),
                    email: String::new(),
                    disposition: CliproxyImportDisposition::Stale,
                    existing_account: None,
                    imported_account: None,
                    reason: "invalid cliproxy codex export".to_string(),
                });
                continue;
            }
        };
        if !cliproxy_matches_filters(&export, account_filters) {
            continue;
        }
        let mut row = classify_cliproxy_export(env, &existing, &export, &file_name);
        if apply && row.disposition == CliproxyImportDisposition::New {
            import_cliproxy_export(env, &export, &row.source_account)?;
            row.imported_account = Some(row.source_account.clone());
            existing.push((
                row.source_account.clone(),
                read_metadata(&env.metadata_file(&row.source_account)),
            ));
        }
        rows.push(row);
    }

    rows.sort_by(|left, right| {
        left.source_account
            .cmp(&right.source_account)
            .then_with(|| left.file.cmp(&right.file))
    });

    Ok((auth_dirs, rows))
}

pub(super) fn auto_import_cliproxy_new_accounts(
    env: &Env,
    account_filters: Vec<String>,
) -> Result<Vec<CliproxyImportRow>> {
    let (_, rows) = collect_cliproxy_import_rows(env, true, &account_filters)?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_disposition_serializes_snake_case() {
        assert_eq!(
            serde_json::to_string(&CliproxyImportDisposition::New).unwrap(),
            "\"new\""
        );
        assert_eq!(
            serde_json::to_string(&CliproxyImportDisposition::Managed).unwrap(),
            "\"managed\""
        );
        assert_eq!(
            serde_json::to_string(&CliproxyImportDisposition::Conflict).unwrap(),
            "\"conflict\""
        );
        assert_eq!(
            serde_json::to_string(&CliproxyImportDisposition::Stale).unwrap(),
            "\"stale\""
        );
    }

    #[test]
    fn codex_export_tolerates_missing_fields() {
        let parsed: CliproxyCodexExport = serde_json::from_str("{}").unwrap();
        assert_eq!(parsed.access_token, "");
        assert!(!parsed.disabled);
    }

    #[test]
    fn codex_export_reads_expected_fields() {
        let json = r#"{
            "access_token": "tok",
            "email": "a@b.co",
            "disabled": true,
            "identity_key": "id-1",
            "lane_key": "paid",
            "captured_at": "2026-03-01T00:00:00Z"
        }"#;
        let parsed: CliproxyCodexExport = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.access_token, "tok");
        assert_eq!(parsed.email, "a@b.co");
        assert!(parsed.disabled);
        assert_eq!(parsed.identity_key, "id-1");
        assert_eq!(parsed.lane_key, "paid");
    }
}
