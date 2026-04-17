use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, bail};

use super::Env;
use super::accounts::{physical_account_metas, rendered_display_name, resolved_account_metas};
use super::cliproxy_usage::{
    cliproxy_lane_key, cliproxy_picker_acct, cliproxy_state, cliproxy_window_remaining,
    load_cliproxy_usage_snapshot,
};
use super::metadata::{metadata_identity_key, metadata_lane_key};
use super::picker::{
    PickerRow, PickerState, compact_picker_label, duplicate_picker_alias, load_routing_memory,
    picker_state_rank, routing_memory_score, shorten_picker_text,
};
use super::prompt::{confirm_prompt, prompt_line};
use super::quota_cache::{quota_cache_file, quota_cache_is_fresh};
use super::quota_evidence::{evidence_rank, evidence_tag};

pub(super) fn build_picker_state(env: &Env) -> Result<PickerState> {
    let (count, last) = super::session_summary(env)?;
    let sessions_hint = if count > 0 && !last.is_empty() {
        format!("{count} sess, last {last}")
    } else {
        "no local sessions".to_string()
    };

    let quota_fresh = quota_cache_file()
        .as_deref()
        .is_some_and(quota_cache_is_fresh);

    let accounts = resolved_account_metas(env)?;
    let pressure_by_account =
        super::account_records::build_local_account_records(env, physical_account_metas(env)?)?
            .into_iter()
            .map(|row| (row.account, row.combined_pressure_score))
            .collect::<BTreeMap<_, _>>();
    let routing_memory = load_routing_memory(env);
    let proxy_snapshot = load_cliproxy_usage_snapshot(env);
    if accounts.is_empty()
        && proxy_snapshot
            .as_ref()
            .map(|snapshot| snapshot.accounts.is_empty())
            .unwrap_or(true)
    {
        bail!("no saved accounts yet");
    }

    let mut rows = Vec::new();
    let mut email_counts = BTreeMap::<String, usize>::new();
    let mut multi_lane_identities = BTreeSet::<String>::new();
    for row in &accounts {
        let identity_key = metadata_identity_key(&row.metadata);
        if identity_key.is_empty() {
            continue;
        }
        let lane_count = accounts
            .iter()
            .filter(|candidate| metadata_identity_key(&candidate.metadata) == identity_key)
            .map(|candidate| metadata_lane_key(&candidate.metadata))
            .collect::<BTreeSet<_>>()
            .len();
        if lane_count > 1 {
            multi_lane_identities.insert(identity_key);
        }
    }
    for row in &accounts {
        let account = &row.account;
        let meta = &row.metadata;
        let email_key = meta.email.trim().to_ascii_lowercase();
        if !email_key.is_empty() {
            *email_counts.entry(email_key).or_default() += 1;
        }

        let rendered_label = rendered_display_name(account, meta, &accounts);
        let summary = super::cached_quota_summary(env, account)?;
        let (state, five_remaining, seven_remaining, evidence_level, _verified_at) =
            if let Some(summary) = summary {
                (
                    summary.state,
                    summary.five_remaining.max(-1),
                    summary.seven_remaining.max(-1),
                    summary.evidence_level,
                    summary.verified_at,
                )
            } else {
                ("SAVED".to_string(), -1, -1, "saved_only".to_string(), None)
            };
        let five = if five_remaining >= 0 {
            format!("{five_remaining}%")
        } else {
            "-".to_string()
        };
        let seven = if seven_remaining >= 0 {
            format!("{seven_remaining}%")
        } else {
            "-".to_string()
        };

        let mut tags = Vec::new();
        let note_key = meta.note.trim().to_ascii_lowercase();
        if note_key == "main" {
            tags.push("main".to_string());
        }
        if note_key.contains("imported from cli-proxy-plus") {
            tags.push("ext".to_string());
        }
        if meta.favorite {
            tags.push("fav".to_string());
        }
        if let Some(tag) = evidence_tag(&evidence_level) {
            tags.push(tag.to_string());
        }

        let acct = if multi_lane_identities.contains(&metadata_identity_key(meta)) {
            shorten_picker_text(&rendered_label, 20)
        } else {
            compact_picker_label(account, &rendered_label, &meta.email)
        };

        rows.push(PickerRow {
            account: account.clone(),
            acct,
            email: meta.email.clone(),
            tag: if tags.is_empty() {
                "-".to_string()
            } else {
                tags.join(",")
            },
            state: state.clone(),
            five,
            seven,
            detail: String::new(),
            favorite: meta.favorite,
            five_remaining,
            seven_remaining,
            state_rank: picker_state_rank(&state),
            evidence_rank: evidence_rank(&evidence_level),
            learned_score: routing_memory_score(&routing_memory, account),
            live_pressure_score: -(*pressure_by_account.get(account).unwrap_or(&0) as i64),
            lane_key: metadata_lane_key(meta),
            identity_key: metadata_identity_key(meta),
            multi_lane_identity: multi_lane_identities.contains(&metadata_identity_key(meta)),
            proxy_only: false,
            smart_resume_eligible: matches!(
                evidence_level.as_str(),
                "live_verified" | "fallback_verified"
            ) && matches!(state.as_str(), "OK" | "WARN"),
        });
    }

    let mut local_keys = BTreeSet::<(String, String, String)>::new();
    for row in &accounts {
        local_keys.insert((
            row.account.clone(),
            row.metadata.email.trim().to_ascii_lowercase(),
            metadata_lane_key(&row.metadata),
        ));
    }
    if let Some(snapshot) = proxy_snapshot {
        for account in snapshot.accounts {
            let lane_key = cliproxy_lane_key(&account);
            let email_key = account.email.trim().to_ascii_lowercase();
            let dedupe_key = (account.source_account.clone(), email_key, lane_key.clone());
            let seen_locally = local_keys.contains(&dedupe_key)
                || local_keys
                    .iter()
                    .any(|(existing_account, existing_email, existing_lane)| {
                        existing_account == &account.source_account
                            || (!account.email.trim().is_empty()
                                && existing_email == &account.email.trim().to_ascii_lowercase()
                                && existing_lane == &lane_key)
                    });
            if seen_locally {
                continue;
            }
            if !account.email.trim().is_empty() {
                *email_counts
                    .entry(account.email.trim().to_ascii_lowercase())
                    .or_default() += 1;
            }

            let state = cliproxy_state(&account);
            let five_remaining = cliproxy_window_remaining(&account.quota.primary_window);
            let seven_remaining = cliproxy_window_remaining(&account.quota.secondary_window);
            rows.push(PickerRow {
                account: account.source_account.clone(),
                acct: cliproxy_picker_acct(&account),
                email: account.email.clone(),
                tag: "proxy".to_string(),
                state: state.clone(),
                five: if five_remaining >= 0 {
                    format!("{five_remaining}%")
                } else {
                    "-".to_string()
                },
                seven: if seven_remaining >= 0 {
                    format!("{seven_remaining}%")
                } else {
                    "-".to_string()
                },
                detail: "proxy-only".to_string(),
                favorite: false,
                five_remaining,
                seven_remaining,
                state_rank: picker_state_rank(&state),
                evidence_rank: evidence_rank("live_verified"),
                learned_score: routing_memory_score(&routing_memory, &account.source_account),
                live_pressure_score: 0,
                lane_key,
                identity_key: account.identity.trim().to_string(),
                multi_lane_identity: false,
                proxy_only: true,
                smart_resume_eligible: matches!(state.as_str(), "OK" | "WARN"),
            });
        }
    }

    let mut duplicate_seen = BTreeMap::<String, usize>::new();
    for row in &mut rows {
        let email_key = row.email.trim().to_ascii_lowercase();
        if !row.multi_lane_identity
            && !email_key.is_empty()
            && email_counts.get(&email_key).copied().unwrap_or_default() > 1
        {
            let ordinal = duplicate_seen
                .entry(email_key.clone())
                .and_modify(|count| *count += 1)
                .or_insert(1);
            if row.tag == "-" {
                row.tag = "dup".to_string();
            } else {
                row.tag = format!("{},dup", row.tag);
            }
            row.acct = duplicate_picker_alias(&row.email, &row.account, *ordinal);
        }
    }

    rows.sort_by(|left, right| {
        (
            left.state_rank,
            left.evidence_rank,
            -left.five_remaining,
            -left.seven_remaining,
            -left.learned_score,
            -left.live_pressure_score,
            !left.favorite,
            left.acct.to_ascii_lowercase(),
            left.account.to_ascii_lowercase(),
        )
            .cmp(&(
                right.state_rank,
                right.evidence_rank,
                -right.five_remaining,
                -right.seven_remaining,
                -right.learned_score,
                -right.live_pressure_score,
                !right.favorite,
                right.acct.to_ascii_lowercase(),
                right.account.to_ascii_lowercase(),
            ))
    });

    let free_hidden = rows.iter().filter(|row| row.state == "FREE").count();
    let has_non_free = rows.iter().any(|row| row.state != "FREE");
    let visible_rows = if has_non_free {
        rows.into_iter()
            .filter(|row| row.state != "FREE")
            .collect::<Vec<_>>()
    } else {
        rows
    };

    Ok(PickerState {
        sessions_hint,
        quota_fresh,
        free_hidden: if has_non_free { free_hidden } else { 0 },
        rows: visible_rows,
    })
}

pub(super) fn pick_account_interactive(env: &Env) -> Result<String> {
    let state = build_picker_state(env)?;
    loop {
        eprintln!("Choose a Codex account");
        eprintln!("  {}", state.sessions_hint);
        if state.quota_fresh {
            eprintln!("  STOP asks for confirmation before use.");
        } else {
            eprintln!("  Quota cache is stale — showing saved or unverified account states.");
        }
        if state.free_hidden > 0 {
            eprintln!("  FREE hidden: {}", state.free_hidden);
        }
        eprintln!();
        eprintln!("  #   acct                 st     5h    7d    tag");
        eprintln!("  --- -------------------- ------ ----- ----- ------------");
        for (idx, row) in state.rows.iter().enumerate() {
            eprintln!(
                "  {:<3} {:<20} {:<6} {:>5} {:>5} {}",
                format!("{})", idx + 1),
                row.acct,
                row.state,
                row.five,
                row.seven,
                row.tag
            );
        }
        eprintln!();
        let choice = prompt_line("Enter number: ")?;
        let Ok(choice) = choice.parse::<usize>() else {
            eprintln!("Please enter a number.");
            continue;
        };
        if choice == 0 || choice > state.rows.len() {
            eprintln!("Choice out of range.");
            continue;
        }

        let selected = &state.rows[choice - 1];
        let selected_email = if selected.email.trim().is_empty() {
            "-".to_string()
        } else {
            selected.email.clone()
        };
        let mut summary = format!("  selected: {} | {}", selected.acct, selected_email);
        if selected.tag != "-" {
            summary.push_str(&format!(" | {}", selected.tag));
        }
        if !selected.detail.is_empty() {
            summary.push_str(&format!(" | {}", selected.detail));
        }
        eprintln!("{summary}");

        if state.quota_fresh
            && selected.state == "STOP"
            && !confirm_prompt(&format!(
                "That account is STOP (5h {} / 7d {}). Use it anyway?",
                selected.five, selected.seven
            ))?
        {
            continue;
        }
        return resolve_picker_row_account(env, selected);
    }
}

pub(super) fn resolve_picker_row_account(env: &Env, row: &PickerRow) -> Result<String> {
    if !row.proxy_only {
        return Ok(row.account.clone());
    }

    let filters = [row.account.clone(), row.email.clone()]
        .into_iter()
        .filter(|value| !value.trim().is_empty())
        .collect::<Vec<_>>();
    let _ = super::auto_import_cliproxy_new_accounts(env, filters);
    let _ = super::materialize_cliproxy_lane_roots(env);

    if env.auth_file(&row.account).exists() {
        return Ok(row.account.clone());
    }

    if let Some(candidate) = resolved_account_metas(env)?.into_iter().find(|candidate| {
        let meta = &candidate.metadata;
        let same_lane = row.lane_key.is_empty()
            || row.lane_key == "unknown"
            || metadata_lane_key(meta) == row.lane_key;
        let same_email =
            !row.email.trim().is_empty() && meta.email.eq_ignore_ascii_case(&row.email);
        same_lane && same_email
    }) {
        return Ok(candidate.account);
    }

    bail!(
        "selected proxy account '{}' is visible in cli-proxy-plus, but cdx-wrapper could not materialize a local auth root for it yet",
        row.account
    );
}
