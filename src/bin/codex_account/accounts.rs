use std::fs;

use anyhow::{Result, bail};

use super::Env;
use super::ResolvedAccountMeta;
use super::cliproxy_usage::{cliproxy_lane_key, find_cliproxy_usage_account};
use super::lane_coord::{dedupe_visible_account_metas, inherit_canonical_lane_metadata};
use super::metadata::{
    Metadata, metadata_identity_key, metadata_lane_key, metadata_workspace_key,
    metadata_workspace_title, read_metadata,
};

pub(super) fn list_accounts(env: &Env) -> Result<Vec<String>> {
    if !env.root.exists() {
        return Ok(Vec::new());
    }
    let mut accounts = Vec::new();
    for entry in fs::read_dir(&env.root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with(".pending.") {
            continue;
        }
        if env.auth_file(&name).exists() {
            accounts.push(name);
        }
    }
    accounts.sort();
    Ok(accounts)
}

pub(super) fn physical_account_metas(env: &Env) -> Result<Vec<ResolvedAccountMeta>> {
    let mut rows = Vec::new();
    for account in list_accounts(env)? {
        let mut metadata = read_metadata(&env.metadata_file(&account));
        inherit_canonical_lane_metadata(env, &account, &mut metadata);
        rows.push(ResolvedAccountMeta { metadata, account });
    }
    Ok(rows)
}

pub(super) fn resolved_account_metas(env: &Env) -> Result<Vec<ResolvedAccountMeta>> {
    Ok(dedupe_visible_account_metas(physical_account_metas(env)?))
}

pub(super) fn visible_account_names(env: &Env) -> Result<Vec<String>> {
    Ok(resolved_account_metas(env)?
        .into_iter()
        .map(|row| row.account)
        .collect())
}

pub(super) fn rendered_display_name(
    account: &str,
    meta: &Metadata,
    all_accounts: &[ResolvedAccountMeta],
) -> String {
    let base = if meta.label.trim().is_empty() {
        account.to_string()
    } else {
        meta.label.clone()
    };
    let identity_key = metadata_identity_key(meta);
    if identity_key.is_empty() {
        return base;
    }
    let lane_key = metadata_lane_key(meta);
    let same_identity = all_accounts
        .iter()
        .filter(|row| metadata_identity_key(&row.metadata) == identity_key)
        .collect::<Vec<_>>();
    let multi_lane = same_identity
        .iter()
        .map(|row| metadata_lane_key(&row.metadata))
        .collect::<std::collections::BTreeSet<_>>()
        .len()
        > 1;
    let same_lane_workspace_count = same_identity
        .iter()
        .filter(|row| metadata_lane_key(&row.metadata) == lane_key)
        .map(|row| metadata_workspace_key(&row.metadata))
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    if same_lane_workspace_count > 1 {
        let workspace = metadata_workspace_title(meta);
        if workspace.is_empty() {
            format!("{base} [{lane_key}]")
        } else {
            format!("{base} [{lane_key} @ {workspace}]")
        }
    } else if multi_lane {
        format!("{base} [{lane_key}]")
    } else {
        base
    }
}

pub(super) fn resolve_saved_account(env: &Env, query: &str) -> Result<String> {
    let physical_accounts = physical_account_metas(env)?;
    if let Some(exact) = physical_accounts.iter().find(|row| row.account == query) {
        return Ok(exact.account.clone());
    }
    let accounts = dedupe_visible_account_metas(physical_accounts);

    let mut candidates = Vec::new();
    for row in &accounts {
        let rendered = rendered_display_name(&row.account, &row.metadata, &accounts);
        if rendered == query {
            return Ok(row.account.clone());
        }
        if (!row.metadata.label.is_empty() && row.metadata.label == query)
            || (!row.metadata.email.is_empty() && row.metadata.email == query)
        {
            candidates.push(row.account.clone());
        }
    }

    match candidates.len() {
        0 => bail!("unknown account: {query}"),
        1 => Ok(candidates.remove(0)),
        _ => {
            let mut labels = candidates
                .iter()
                .map(|account| {
                    let meta = accounts
                        .iter()
                        .find(|row| &row.account == account)
                        .map(|row| &row.metadata)
                        .expect("candidate metadata present");
                    rendered_display_name(account, meta, &accounts)
                })
                .collect::<Vec<_>>();
            labels.sort();
            bail!(
                "account '{query}' matches multiple lanes: {}",
                labels.join(", ")
            )
        }
    }
}

pub(super) fn resolve_account_via_cliproxy(env: &Env, query: &str) -> Result<Option<String>> {
    let Some(proxy_account) = find_cliproxy_usage_account(env, query) else {
        return Ok(None);
    };

    let mut filters = Vec::new();
    if !proxy_account.source_account.trim().is_empty() {
        filters.push(proxy_account.source_account.clone());
    }
    if !proxy_account.email.trim().is_empty() {
        filters.push(proxy_account.email.clone());
    }
    if !proxy_account.label.trim().is_empty() {
        filters.push(proxy_account.label.clone());
    }
    let _ = super::auto_import_cliproxy_new_accounts(env, filters);
    let _ = super::materialize_cliproxy_lane_roots(env);

    if env.auth_file(&proxy_account.source_account).exists() {
        return Ok(Some(proxy_account.source_account));
    }

    let lane_key = cliproxy_lane_key(&proxy_account);
    if let Some(candidate) = resolved_account_metas(env)?.into_iter().find(|candidate| {
        let meta = &candidate.metadata;
        let same_email = !proxy_account.email.trim().is_empty()
            && meta.email.eq_ignore_ascii_case(&proxy_account.email);
        let same_lane =
            lane_key.is_empty() || lane_key == "unknown" || metadata_lane_key(meta) == lane_key;
        same_email && same_lane
    }) {
        return Ok(Some(candidate.account));
    }

    Ok(None)
}

pub(super) fn resolve_account(env: &Env, query: &str) -> Result<String> {
    match resolve_saved_account(env, query) {
        Ok(resolved) => Ok(resolved),
        Err(saved_err) => {
            if let Some(resolved) = resolve_account_via_cliproxy(env, query)? {
                Ok(resolved)
            } else {
                Err(saved_err)
            }
        }
    }
}

pub(super) fn display_name(env: &Env, account: &str) -> Result<String> {
    let accounts = resolved_account_metas(env)?;
    let meta = accounts
        .iter()
        .find(|row| row.account == account)
        .map(|row| row.metadata.clone())
        .unwrap_or_else(|| read_metadata(&env.metadata_file(account)));
    Ok(rendered_display_name(account, &meta, &accounts))
}
