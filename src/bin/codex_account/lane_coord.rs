use std::fs;
use std::path::Path;

use anyhow::{Result, anyhow};
use chrono::Utc;
use serde_json::{Map, Value};

use super::markers::{current_machine, set_marker};
use super::metadata::{
    Metadata, account_is_lane_shadow, metadata_auth_source_rank, metadata_identity_strength,
    metadata_is_imported, metadata_lane_authority_rank, metadata_lane_key, metadata_record_key,
    read_metadata, upsert_metadata_entitlement, write_metadata,
};
use super::{Env, ResolvedAccountMeta, WorkspaceHint};

pub(super) fn should_inherit_sibling_scope(lane_key: &str, scoped_sibling_count: usize) -> bool {
    lane_key == "plus" || scoped_sibling_count == 1
}

pub(super) fn canonical_lane_sibling(
    env: &Env,
    account: &str,
    meta: &Metadata,
) -> Option<Metadata> {
    let email = meta.email.trim().to_ascii_lowercase();
    let lane_key = metadata_lane_key(meta);
    if email.is_empty() || lane_key.is_empty() || lane_key == "unknown" {
        return None;
    }

    let mut siblings = super::list_accounts(env)
        .ok()?
        .into_iter()
        .filter(|candidate| candidate != account)
        .filter_map(|candidate| {
            let sibling = read_metadata(&env.metadata_file(&candidate));
            (sibling.email.trim().eq_ignore_ascii_case(&email)
                && metadata_lane_key(&sibling) == lane_key)
                .then_some(sibling)
        })
        .collect::<Vec<_>>();

    if siblings.is_empty() {
        return None;
    }

    let scoped_sibling_count = siblings
        .iter()
        .filter(|sibling| !sibling.workspace_key.trim().is_empty())
        .count();
    if !should_inherit_sibling_scope(&lane_key, scoped_sibling_count) {
        return None;
    }

    siblings.sort_by(|left, right| {
        (
            !left.workspace_key.trim().is_empty(),
            metadata_identity_strength(left),
            metadata_is_imported(left),
            metadata_auth_source_rank(left),
            left.last_plan_seen_at.as_str(),
            left.lane_last_confirmed_at.as_str(),
            left.last_used_at.as_str(),
        )
            .cmp(&(
                !right.workspace_key.trim().is_empty(),
                metadata_identity_strength(right),
                metadata_is_imported(right),
                metadata_auth_source_rank(right),
                right.last_plan_seen_at.as_str(),
                right.lane_last_confirmed_at.as_str(),
                right.last_used_at.as_str(),
            ))
    });
    siblings.pop()
}

pub(super) fn inherit_canonical_lane_metadata(env: &Env, account: &str, next: &mut Metadata) {
    let lane_key = metadata_lane_key(next);
    let Some(sibling) = canonical_lane_sibling(env, account, next) else {
        return;
    };

    if (next.identity_key.trim().is_empty() || next.identity_key.trim().starts_with("email:"))
        && !sibling.identity_key.trim().is_empty()
    {
        next.identity_key = sibling.identity_key.trim().to_string();
    }
    if next.workspace_key.trim().is_empty() && !sibling.workspace_key.trim().is_empty() {
        next.workspace_key = sibling.workspace_key.trim().to_string();
        next.workspace_title = sibling.workspace_title.trim().to_string();
    }
    if next.label.trim().is_empty() && !sibling.label.trim().is_empty() {
        next.label = sibling.label.trim().to_string();
    }

    if !next.workspace_key.trim().is_empty() && !lane_key.is_empty() && lane_key != "unknown" {
        let workspace = WorkspaceHint {
            key: next.workspace_key.clone(),
            title: next.workspace_title.clone(),
        };
        let lane_source = if next.lane_source.trim().is_empty() {
            "canonical_sibling".to_string()
        } else {
            next.lane_source.clone()
        };
        let confirmed_at = if next.lane_last_confirmed_at.trim().is_empty() {
            next.last_plan_seen_at.clone()
        } else {
            next.lane_last_confirmed_at.clone()
        };
        let plan_type = if next.last_known_plan_type.trim().is_empty() {
            lane_key.clone()
        } else {
            next.last_known_plan_type.clone()
        };
        upsert_metadata_entitlement(
            next,
            &lane_key,
            &workspace,
            &lane_source,
            &confirmed_at,
            &plan_type,
        );
    }
}

pub(super) fn choose_visible_account_meta(group: Vec<ResolvedAccountMeta>) -> ResolvedAccountMeta {
    group
        .into_iter()
        .max_by(|left, right| {
            (
                metadata_auth_source_rank(&left.metadata),
                metadata_lane_authority_rank(&left.metadata),
                !account_is_lane_shadow(&left.account),
                !left.metadata.email.trim().is_empty(),
                !left.metadata.last_used_at.trim().is_empty(),
                left.metadata.lane_last_confirmed_at.as_str(),
                left.metadata.last_plan_seen_at.as_str(),
                left.metadata.last_used_at.as_str(),
                std::cmp::Reverse(left.account.len()),
                std::cmp::Reverse(left.account.as_str()),
            )
                .cmp(&(
                    metadata_auth_source_rank(&right.metadata),
                    metadata_lane_authority_rank(&right.metadata),
                    !account_is_lane_shadow(&right.account),
                    !right.metadata.email.trim().is_empty(),
                    !right.metadata.last_used_at.trim().is_empty(),
                    right.metadata.lane_last_confirmed_at.as_str(),
                    right.metadata.last_plan_seen_at.as_str(),
                    right.metadata.last_used_at.as_str(),
                    std::cmp::Reverse(right.account.len()),
                    std::cmp::Reverse(right.account.as_str()),
                ))
        })
        .expect("visible account group should not be empty")
}

pub(super) fn dedupe_visible_account_metas(
    rows: Vec<ResolvedAccountMeta>,
) -> Vec<ResolvedAccountMeta> {
    let mut grouped = std::collections::BTreeMap::<String, Vec<ResolvedAccountMeta>>::new();
    let mut visible = Vec::new();

    for row in rows {
        let key = metadata_record_key(&row.metadata);
        if key.is_empty() {
            visible.push(row);
        } else {
            grouped.entry(key).or_default().push(row);
        }
    }

    visible.extend(grouped.into_values().map(choose_visible_account_meta));
    visible.sort_by(|left, right| left.account.cmp(&right.account));
    super::prune_unscoped_visible_accounts(visible)
}

pub(super) fn update_metadata_map<F>(path: &Path, apply: F) -> Result<()>
where
    F: FnOnce(&mut Map<String, Value>),
{
    let mut root = if path.exists() {
        serde_json::from_str::<Value>(&fs::read_to_string(path).unwrap_or_default())
            .unwrap_or(Value::Object(Default::default()))
    } else {
        Value::Object(Default::default())
    };
    let object = root
        .as_object_mut()
        .ok_or_else(|| anyhow!("metadata file is not a JSON object: {}", path.display()))?;
    apply(object);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    cdx_wrapper::atomic_write::atomic_write_bytes(
        path,
        format!("{}\n", serde_json::to_string_pretty(&root)?).as_bytes(),
    )?;
    Ok(())
}

pub(super) fn set_metadata_value(
    env: &Env,
    account: &str,
    field: &str,
    value: Value,
) -> Result<()> {
    let resolved = super::resolve_account(env, account)?;
    let path = env.metadata_file(&resolved);
    update_metadata_map(&path, |object| {
        object.insert(field.to_string(), value);
    })?;
    set_marker(&env.touched_account_file, &resolved)?;
    Ok(())
}

pub(super) fn mark_account_used(env: &Env, account: &str) -> Result<()> {
    let path = env.metadata_file(account);
    let mut metadata = read_metadata(&path);
    if metadata.label.is_empty() {
        metadata.label = account.to_string();
    }
    metadata.last_used_machine = current_machine();
    metadata.last_used_at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    write_metadata(&path, &metadata)
}

pub(super) fn mark_account_fresh_login(env: &Env, account: &str) -> Result<()> {
    let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let machine = current_machine();
    update_metadata_map(&env.metadata_file(account), |object| {
        object.insert(
            "auth_source".to_string(),
            Value::String("fresh_login".to_string()),
        );
        object.remove("imported_from");
        object.remove("imported_at");
        object.remove("import_source");
        object.remove("import_source_path");
        object.remove("source_account");
        object.insert(
            "last_login_machine".to_string(),
            Value::String(machine.clone()),
        );
        object.insert("last_login_at".to_string(), Value::String(now.clone()));
    })
}
