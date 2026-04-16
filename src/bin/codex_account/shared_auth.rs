use std::fs;

use anyhow::{Context, Result};
use base64::Engine;
use serde_json::Value;

use super::Env;
use super::markers::set_marker;
use super::metadata::{
    metadata_auth_source_rank, metadata_identity_key, metadata_is_imported,
    metadata_lane_authority_rank, metadata_lane_key, metadata_workspace_key, normalize_lane_key,
    read_metadata,
};

pub(super) struct SharedAuthLoginIdentity {
    pub(super) email: String,
    pub(super) lane_key: String,
    pub(super) identity_key: String,
    pub(super) workspace_key: String,
}

pub(super) fn shared_auth_login_identity(env: &Env) -> Result<Option<SharedAuthLoginIdentity>> {
    let shared_auth_file = env.global_codex_dir.join("auth.json");
    if !shared_auth_file.exists() {
        return Ok(None);
    }
    let value: Value = serde_json::from_str(&fs::read_to_string(&shared_auth_file)?)
        .with_context(|| format!("failed to parse {}", shared_auth_file.display()))?;
    let token = value
        .get("tokens")
        .and_then(|tokens| tokens.get("id_token"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mut email = String::new();
    let mut lane_key = String::new();
    let mut identity_key = String::new();
    let mut workspace_key = String::new();
    if let Some(payload) = token.split('.').nth(1) {
        let mut padded = payload.to_string();
        while padded.len() % 4 != 0 {
            padded.push('=');
        }
        if let Ok(decoded) = base64::engine::general_purpose::URL_SAFE.decode(padded.as_bytes())
            && let Ok(claims) = serde_json::from_slice::<Value>(&decoded)
        {
            email = claims
                .get("email")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            if let Some(auth) = claims
                .get("https://api.openai.com/auth")
                .and_then(Value::as_object)
            {
                if let Some(user_id) = auth
                    .get("chatgpt_user_id")
                    .or_else(|| auth.get("chatgpt_account_user_id"))
                    .or_else(|| auth.get("user_id"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                {
                    identity_key = format!("user:{user_id}");
                }
                lane_key = auth
                    .get("chatgpt_plan_type")
                    .and_then(Value::as_str)
                    .map(normalize_lane_key)
                    .unwrap_or_default();
                if let Some(orgs) = auth.get("organizations").and_then(Value::as_array) {
                    let selected = orgs
                        .iter()
                        .find(|org| org.get("is_default").and_then(Value::as_bool) == Some(true))
                        .or_else(|| orgs.first());
                    if let Some(selected) = selected {
                        let org_id = selected
                            .get("id")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .unwrap_or_default();
                        let org_title = selected
                            .get("title")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .unwrap_or_default();
                        workspace_key = if !org_id.is_empty() {
                            format!("org:{org_id}")
                        } else if !org_title.is_empty() {
                            format!("org-title:{}", org_title.to_ascii_lowercase())
                        } else {
                            String::new()
                        };
                    }
                }
            }
        }
    }
    if email.is_empty() {
        return Ok(None);
    }
    if identity_key.is_empty() {
        identity_key = format!("email:{email}");
    }
    Ok(Some(SharedAuthLoginIdentity {
        email,
        lane_key,
        identity_key,
        workspace_key,
    }))
}

pub(super) fn reconcile_login_account(env: &Env) -> Result<Option<String>> {
    let Some(login) = shared_auth_login_identity(env)? else {
        return Ok(None);
    };
    let mut matches = super::list_accounts(env)?
        .into_iter()
        .filter_map(|account| {
            let metadata = read_metadata(&env.metadata_file(&account));
            let email = metadata.email.trim().to_ascii_lowercase();
            if email != login.email {
                return None;
            }
            Some((account, metadata))
        })
        .collect::<Vec<_>>();
    if login.lane_key == "free" {
        matches.retain(|(_, metadata)| metadata_lane_key(metadata) == "free");
    }
    if matches.is_empty() {
        return Ok(None);
    }
    matches.sort_by(|left, right| {
        let left_lane = normalize_lane_key(&left.1.lane_key);
        let right_lane = normalize_lane_key(&right.1.lane_key);
        let left_identity = metadata_identity_key(&left.1);
        let right_identity = metadata_identity_key(&right.1);
        let left_workspace = metadata_workspace_key(&left.1);
        let right_workspace = metadata_workspace_key(&right.1);
        (
            !login.identity_key.is_empty() && left_identity == login.identity_key,
            !login.workspace_key.is_empty() && left_workspace == login.workspace_key,
            !login.lane_key.is_empty() && left_lane == login.lane_key,
            metadata_auth_source_rank(&left.1),
            metadata_lane_authority_rank(&left.1),
            !metadata_is_imported(&left.1),
            !left.1.workspace_key.trim().is_empty(),
            left.1.lane_last_confirmed_at.as_str(),
            left.0.as_str(),
        )
            .cmp(&(
                !login.identity_key.is_empty() && right_identity == login.identity_key,
                !login.workspace_key.is_empty() && right_workspace == login.workspace_key,
                !login.lane_key.is_empty() && right_lane == login.lane_key,
                metadata_auth_source_rank(&right.1),
                metadata_lane_authority_rank(&right.1),
                !metadata_is_imported(&right.1),
                !right.1.workspace_key.trim().is_empty(),
                right.1.lane_last_confirmed_at.as_str(),
                right.0.as_str(),
            ))
    });
    let chosen = matches
        .into_iter()
        .last()
        .map(|(account, _)| account)
        .expect("non-empty matches");
    set_marker(&env.active_account_file, &chosen)?;
    set_marker(&env.legacy_last_account_file, &chosen)?;
    set_marker(&env.touched_account_file, &chosen)?;
    Ok(Some(chosen))
}
