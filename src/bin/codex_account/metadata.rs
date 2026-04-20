use std::fs;
use std::path::Path;

use anyhow::{Result, anyhow};
use serde_json::{Map, Value, json};

use super::WorkspaceHint;
use super::launch::parse_rfc3339_utc;

#[derive(Clone, Debug, Default)]
pub(super) struct Metadata {
    pub(super) label: String,
    pub(super) email: String,
    pub(super) account_id: String,
    pub(super) auth_source: String,
    pub(super) imported_from: String,
    pub(super) identity_key: String,
    pub(super) workspace_key: String,
    pub(super) workspace_title: String,
    pub(super) lane_key: String,
    pub(super) lane_source: String,
    pub(super) lane_last_confirmed_at: String,
    pub(super) entitlements: Vec<MetadataEntitlement>,
    pub(super) last_known_plan_tier: String,
    pub(super) note: String,
    pub(super) favorite: bool,
    pub(super) last_used_machine: String,
    pub(super) last_used_at: String,
    pub(super) last_known_plan_type: String,
    pub(super) last_plan_seen_at: String,
    pub(super) free_plan_since: String,
    pub(super) route_blocked_reason: String,
}

#[derive(Clone, Debug, Default)]
pub(super) struct MetadataEntitlement {
    pub(super) entitlement_key: String,
    pub(super) lane_key: String,
    pub(super) workspace_key: String,
    pub(super) workspace_title: String,
    pub(super) lane_source: String,
    pub(super) lane_last_confirmed_at: String,
    pub(super) last_known_plan_type: String,
}

pub(super) fn read_metadata(path: &Path) -> Metadata {
    let Ok(contents) = fs::read_to_string(path) else {
        return Metadata::default();
    };
    let Ok(value) = serde_json::from_str::<Value>(&contents) else {
        return Metadata::default();
    };
    let mut metadata = Metadata {
        label: value
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        email: value
            .get("email")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        account_id: value
            .get("account_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        auth_source: value
            .get("auth_source")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        imported_from: value
            .get("imported_from")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        identity_key: value
            .get("identity_key")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        workspace_key: value
            .get("workspace_key")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        workspace_title: value
            .get("workspace_title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        lane_key: value
            .get("lane_key")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        lane_source: value
            .get("lane_source")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        lane_last_confirmed_at: value
            .get("lane_last_confirmed_at")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        entitlements: read_metadata_entitlements(&value),
        last_known_plan_tier: value
            .get("last_known_plan_tier")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        note: value
            .get("note")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        favorite: value
            .get("favorite")
            .and_then(Value::as_str)
            .map(|value| {
                matches!(
                    value.to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                )
            })
            .unwrap_or(false),
        last_used_machine: value
            .get("last_used_machine")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        last_used_at: value
            .get("last_used_at")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        last_known_plan_type: value
            .get("last_known_plan_type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        last_plan_seen_at: value
            .get("last_plan_seen_at")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        free_plan_since: value
            .get("free_plan_since")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        route_blocked_reason: value
            .get("route_blocked_reason")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    };
    metadata.entitlements = normalized_metadata_entitlements(&metadata);
    metadata
}

pub(super) fn read_metadata_entitlements(value: &Value) -> Vec<MetadataEntitlement> {
    value
        .get("entitlements")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let object = item.as_object()?;
            let lane_key = normalize_lane_key(
                object
                    .get("lane_key")
                    .and_then(Value::as_str)
                    .or_else(|| object.get("entitlement_key").and_then(Value::as_str))
                    .unwrap_or_default(),
            );
            if lane_key == "unknown"
                && object
                    .get("last_known_plan_type")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .is_empty()
            {
                return None;
            }
            Some(MetadataEntitlement {
                entitlement_key: object
                    .get("entitlement_key")
                    .and_then(Value::as_str)
                    .map(|value| value.trim().to_string())
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| lane_key.clone()),
                lane_key,
                workspace_key: object
                    .get("workspace_key")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                workspace_title: object
                    .get("workspace_title")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                lane_source: object
                    .get("lane_source")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                lane_last_confirmed_at: object
                    .get("lane_last_confirmed_at")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                last_known_plan_type: object
                    .get("last_known_plan_type")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            })
        })
        .collect()
}

pub(super) fn write_metadata(path: &Path, metadata: &Metadata) -> Result<()> {
    let mut root = if path.exists() {
        serde_json::from_str::<Value>(&fs::read_to_string(path).unwrap_or_default())
            .unwrap_or(Value::Object(Default::default()))
    } else {
        Value::Object(Default::default())
    };
    let object = root
        .as_object_mut()
        .ok_or_else(|| anyhow!("metadata file is not a JSON object: {}", path.display()))?;
    let entitlements = normalized_metadata_entitlements(metadata);
    object.insert("label".to_string(), Value::String(metadata.label.clone()));
    object.insert("email".to_string(), Value::String(metadata.email.clone()));
    upsert_metadata_string(object, "account_id", &metadata.account_id);
    upsert_metadata_string(object, "auth_source", &metadata.auth_source);
    upsert_metadata_string(object, "imported_from", &metadata.imported_from);
    upsert_metadata_string(object, "identity_key", &metadata.identity_key);
    upsert_metadata_string(object, "workspace_key", &metadata.workspace_key);
    upsert_metadata_string(object, "workspace_title", &metadata.workspace_title);
    upsert_metadata_string(object, "lane_key", &metadata.lane_key);
    upsert_metadata_string(object, "lane_source", &metadata.lane_source);
    upsert_metadata_string(
        object,
        "lane_last_confirmed_at",
        &metadata.lane_last_confirmed_at,
    );
    upsert_metadata_string(
        object,
        "last_known_plan_tier",
        &metadata.last_known_plan_tier,
    );
    object.insert(
        "entitlements".to_string(),
        Value::Array(
            entitlements
                .iter()
                .map(|entitlement| {
                    json!({
                        "entitlement_key": entitlement.entitlement_key,
                        "lane_key": entitlement.lane_key,
                        "workspace_key": entitlement.workspace_key,
                        "workspace_title": entitlement.workspace_title,
                        "lane_source": entitlement.lane_source,
                        "lane_last_confirmed_at": entitlement.lane_last_confirmed_at,
                        "last_known_plan_type": entitlement.last_known_plan_type,
                    })
                })
                .collect(),
        ),
    );
    object.insert("note".to_string(), Value::String(metadata.note.clone()));
    object.insert(
        "favorite".to_string(),
        Value::String(if metadata.favorite { "yes" } else { "" }.to_string()),
    );
    object.insert(
        "last_used_machine".to_string(),
        Value::String(metadata.last_used_machine.clone()),
    );
    object.insert(
        "last_used_at".to_string(),
        Value::String(metadata.last_used_at.clone()),
    );
    if !metadata.last_known_plan_type.is_empty() {
        object.insert(
            "last_known_plan_type".to_string(),
            Value::String(metadata.last_known_plan_type.clone()),
        );
    }
    if !metadata.last_plan_seen_at.is_empty() {
        object.insert(
            "last_plan_seen_at".to_string(),
            Value::String(metadata.last_plan_seen_at.clone()),
        );
    }
    upsert_metadata_string(object, "free_plan_since", &metadata.free_plan_since);
    upsert_metadata_string(
        object,
        "route_blocked_reason",
        &metadata.route_blocked_reason,
    );
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    cdx_wrapper::atomic_write::atomic_write_bytes(
        path,
        format!("{}\n", serde_json::to_string_pretty(&root)?).as_bytes(),
    )?;
    Ok(())
}

pub(super) fn upsert_metadata_string(object: &mut Map<String, Value>, key: &str, value: &str) {
    if value.trim().is_empty() {
        object.remove(key);
    } else {
        object.insert(key.to_string(), Value::String(value.to_string()));
    }
}

#[allow(clippy::if_same_then_else)]
pub(super) fn normalize_lane_key(value: &str) -> String {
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
        "unknown".to_string()
    }
}

pub(super) fn normalized_metadata_entitlements(meta: &Metadata) -> Vec<MetadataEntitlement> {
    let mut by_key = std::collections::BTreeMap::<String, MetadataEntitlement>::new();
    for entitlement in &meta.entitlements {
        let lane_key = normalize_lane_key(&entitlement.lane_key);
        let entitlement_key = if entitlement.entitlement_key.trim().is_empty() {
            lane_key.clone()
        } else {
            entitlement.entitlement_key.trim().to_string()
        };
        if lane_key == "unknown"
            && entitlement.last_known_plan_type.trim().is_empty()
            && entitlement.lane_last_confirmed_at.trim().is_empty()
        {
            continue;
        }
        by_key.insert(
            entitlement_key.clone(),
            MetadataEntitlement {
                entitlement_key,
                lane_key,
                workspace_key: entitlement.workspace_key.trim().to_string(),
                workspace_title: entitlement.workspace_title.trim().to_string(),
                lane_source: entitlement.lane_source.trim().to_string(),
                lane_last_confirmed_at: entitlement.lane_last_confirmed_at.trim().to_string(),
                last_known_plan_type: entitlement.last_known_plan_type.trim().to_string(),
            },
        );
    }
    let bootstrap_lane = if !meta.lane_key.trim().is_empty() {
        normalize_lane_key(&meta.lane_key)
    } else if !meta.last_known_plan_tier.trim().is_empty() {
        normalize_lane_key(&meta.last_known_plan_tier)
    } else if !meta.last_known_plan_type.trim().is_empty() {
        normalize_lane_key(&meta.last_known_plan_type)
    } else {
        "unknown".to_string()
    };
    if bootstrap_lane != "unknown"
        || !meta.last_known_plan_type.trim().is_empty()
        || !meta.lane_last_confirmed_at.trim().is_empty()
    {
        by_key
            .entry(bootstrap_lane.clone())
            .or_insert_with(|| MetadataEntitlement {
                entitlement_key: bootstrap_lane.clone(),
                lane_key: bootstrap_lane,
                workspace_key: meta.workspace_key.trim().to_string(),
                workspace_title: meta.workspace_title.trim().to_string(),
                lane_source: meta.lane_source.trim().to_string(),
                lane_last_confirmed_at: meta.lane_last_confirmed_at.trim().to_string(),
                last_known_plan_type: meta.last_known_plan_type.trim().to_string(),
            });
    }
    by_key.into_values().collect()
}

pub(super) fn upsert_metadata_entitlement(
    meta: &mut Metadata,
    lane_key: &str,
    workspace: &WorkspaceHint,
    lane_source: &str,
    lane_last_confirmed_at: &str,
    last_known_plan_type: &str,
) {
    let normalized_lane = normalize_lane_key(lane_key);
    let mut entitlements = normalized_metadata_entitlements(meta);
    if let Some(existing) = entitlements.iter_mut().find(|entitlement| {
        entitlement.entitlement_key == normalized_lane && entitlement.workspace_key == workspace.key
    }) {
        existing.lane_key = normalized_lane.clone();
        if !workspace.key.trim().is_empty() {
            existing.workspace_key = workspace.key.trim().to_string();
        }
        if !workspace.title.trim().is_empty() {
            existing.workspace_title = workspace.title.trim().to_string();
        }
        if !lane_source.trim().is_empty() {
            existing.lane_source = lane_source.trim().to_string();
        }
        if !lane_last_confirmed_at.trim().is_empty() {
            existing.lane_last_confirmed_at = lane_last_confirmed_at.trim().to_string();
        }
        if !last_known_plan_type.trim().is_empty() {
            existing.last_known_plan_type = last_known_plan_type.trim().to_string();
        }
    } else {
        entitlements.push(MetadataEntitlement {
            entitlement_key: normalized_lane.clone(),
            lane_key: normalized_lane,
            workspace_key: workspace.key.trim().to_string(),
            workspace_title: workspace.title.trim().to_string(),
            lane_source: lane_source.trim().to_string(),
            lane_last_confirmed_at: lane_last_confirmed_at.trim().to_string(),
            last_known_plan_type: last_known_plan_type.trim().to_string(),
        });
    }
    meta.entitlements = entitlements;
}

pub(super) fn metadata_workspace_key(meta: &Metadata) -> String {
    meta.workspace_key.trim().to_string()
}

pub(super) fn metadata_workspace_title(meta: &Metadata) -> String {
    meta.workspace_title.trim().to_string()
}

pub(super) fn metadata_is_imported(meta: &Metadata) -> bool {
    !meta.imported_from.trim().is_empty()
        || matches!(
            meta.auth_source.trim().to_ascii_lowercase().as_str(),
            "cliproxy_import" | "bootstrap_import"
        )
}

pub(super) fn metadata_identity_strength(meta: &Metadata) -> i32 {
    let identity = meta.identity_key.trim();
    if identity.is_empty() {
        0
    } else if identity.starts_with("email:") {
        1
    } else {
        2
    }
}

pub(super) fn metadata_auth_source_rank(meta: &Metadata) -> i32 {
    match meta.auth_source.trim().to_ascii_lowercase().as_str() {
        "fresh_login" | "native_login" => 4,
        "cliproxy_import" | "bootstrap_import" => 0,
        _ => 2,
    }
}

pub(super) fn metadata_identity_key(meta: &Metadata) -> String {
    if !meta.identity_key.trim().is_empty() {
        meta.identity_key.trim().to_string()
    } else if !meta.account_id.trim().is_empty() {
        format!("account:{}", meta.account_id.trim())
    } else if !meta.email.trim().is_empty() {
        format!("email:{}", meta.email.trim().to_ascii_lowercase())
    } else {
        String::new()
    }
}

pub(super) fn metadata_lane_key(meta: &Metadata) -> String {
    let explicit_lane = normalize_lane_key(&meta.lane_key);
    if !meta.lane_key.trim().is_empty() && explicit_lane != "unknown" {
        explicit_lane
    } else if let Some(entitlement) =
        normalized_metadata_entitlements(meta)
            .into_iter()
            .max_by(|left, right| {
                metadata_entitlement_rank(left).cmp(&metadata_entitlement_rank(right))
            })
    {
        entitlement.lane_key
    } else if !meta.last_known_plan_tier.trim().is_empty() {
        normalize_lane_key(&meta.last_known_plan_tier)
    } else if !meta.last_known_plan_type.trim().is_empty() {
        normalize_lane_key(&meta.last_known_plan_type)
    } else {
        "unknown".to_string()
    }
}

pub(super) fn metadata_entitlement_rank(
    entitlement: &MetadataEntitlement,
) -> (i32, i32, i32, &str, &str) {
    let lane_rank = match entitlement.lane_key.as_str() {
        "business" => 6,
        "team" => 5,
        "plus" => 4,
        "pro" => 3,
        "free" => 2,
        "unknown" => 1,
        _ => 0,
    };
    let workspace_rank = (!entitlement.workspace_key.trim().is_empty()) as i32;
    let source_rank = match entitlement.lane_source.trim() {
        "app_server" => 4,
        "cliproxy_snapshot" => 3,
        "cliproxy_lane_import" => 2,
        "quota_cache" => 1,
        _ => 0,
    };
    (
        lane_rank,
        workspace_rank,
        source_rank,
        entitlement.lane_last_confirmed_at.as_str(),
        entitlement.entitlement_key.as_str(),
    )
}

pub(super) fn lane_is_paid(lane_key: &str) -> bool {
    matches!(
        normalize_lane_key(lane_key).as_str(),
        "business" | "team" | "plus" | "pro"
    )
}

pub(super) fn lane_source_is_authoritative_paid(source: &str) -> bool {
    matches!(source.trim(), "app_server" | "auth_claim")
}

pub(super) fn metadata_has_newer_paid_authority(
    meta: &Metadata,
    quota_verified_at: Option<&str>,
) -> bool {
    let quota_verified_at = quota_verified_at.and_then(parse_rfc3339_utc);

    let mut paid_authority_times = Vec::new();
    if lane_is_paid(&meta.last_known_plan_type)
        && lane_source_is_authoritative_paid(&meta.lane_source)
    {
        if let Some(verified_at) = parse_rfc3339_utc(&meta.last_plan_seen_at)
            .or_else(|| parse_rfc3339_utc(&meta.lane_last_confirmed_at))
        {
            paid_authority_times.push(verified_at);
        }
    }
    for entitlement in normalized_metadata_entitlements(meta) {
        if lane_is_paid(&entitlement.lane_key)
            && lane_source_is_authoritative_paid(&entitlement.lane_source)
            && let Some(verified_at) = parse_rfc3339_utc(&entitlement.lane_last_confirmed_at)
        {
            paid_authority_times.push(verified_at);
        }
    }

    if paid_authority_times.is_empty() {
        return false;
    }

    match quota_verified_at {
        Some(quota_verified_at) => paid_authority_times
            .into_iter()
            .any(|verified_at| verified_at >= quota_verified_at),
        None => true,
    }
}

pub(super) fn metadata_record_key(meta: &Metadata) -> String {
    let identity_key = metadata_identity_key(meta);
    let workspace_key = metadata_workspace_key(meta);
    let lane_key = metadata_lane_key(meta);
    if identity_key.is_empty() {
        String::new()
    } else if workspace_key.is_empty() {
        format!("{identity_key}::{lane_key}")
    } else {
        format!("{identity_key}::{workspace_key}::{lane_key}")
    }
}

pub(super) fn account_is_lane_shadow(account: &str) -> bool {
    account.contains("--")
}

pub(super) fn metadata_lane_authority_rank(meta: &Metadata) -> i32 {
    let explicit_lane = normalize_lane_key(&meta.lane_key);
    if !meta.lane_key.trim().is_empty() && explicit_lane != "unknown" {
        3
    } else if normalized_metadata_entitlements(meta)
        .iter()
        .any(|entitlement| entitlement.lane_key != "unknown")
    {
        2
    } else if !meta.last_known_plan_tier.trim().is_empty()
        || !meta.last_known_plan_type.trim().is_empty()
    {
        1
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_default_is_empty() {
        let meta = Metadata::default();
        assert!(meta.label.is_empty());
        assert!(meta.email.is_empty());
        assert!(meta.entitlements.is_empty());
        assert!(!meta.favorite);
    }

    #[test]
    fn metadata_entitlement_default_is_empty() {
        let ent = MetadataEntitlement::default();
        assert!(ent.entitlement_key.is_empty());
        assert!(ent.lane_key.is_empty());
        assert!(ent.last_known_plan_type.is_empty());
    }

    #[test]
    fn metadata_holds_entitlements_by_value() {
        let mut meta = Metadata::default();
        meta.entitlements.push(MetadataEntitlement {
            entitlement_key: "codex-paid".to_string(),
            lane_key: "paid".to_string(),
            ..Default::default()
        });
        assert_eq!(meta.entitlements.len(), 1);
        assert_eq!(meta.entitlements[0].entitlement_key, "codex-paid");
    }

    #[test]
    fn lane_is_paid_recognizes_paid_tiers() {
        assert!(lane_is_paid("plus"));
        assert!(lane_is_paid("pro"));
        assert!(lane_is_paid("team"));
        assert!(lane_is_paid("business"));
        assert!(!lane_is_paid("free"));
        assert!(!lane_is_paid("unknown"));
        assert!(!lane_is_paid(""));
    }

    #[test]
    fn normalize_lane_key_lowercases_and_trims() {
        assert_eq!(normalize_lane_key("  Pro  "), "plus");
        assert_eq!(normalize_lane_key("Team"), "team");
        assert_eq!(normalize_lane_key(""), "unknown");
    }

    #[test]
    fn account_is_lane_shadow_matches_double_dash() {
        assert!(account_is_lane_shadow("a--b"));
        assert!(!account_is_lane_shadow("a-b"));
        assert!(!account_is_lane_shadow("ab"));
    }

    #[test]
    fn metadata_record_key_combines_identity_and_lane() {
        let meta = Metadata {
            identity_key: "id-abc".to_string(),
            lane_key: "business".to_string(),
            ..Default::default()
        };
        assert_eq!(metadata_record_key(&meta), "id-abc::business");
    }
}
