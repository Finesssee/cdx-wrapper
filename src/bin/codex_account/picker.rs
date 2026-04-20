use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use anyhow::Result;
use cdx_wrapper::app_server::now_rfc3339;
use cdx_wrapper::ensure_owner_only_file;
use serde::{Deserialize, Serialize};

use super::Env;

#[derive(Clone, Debug)]
pub(super) struct PickerRow {
    pub(super) account: String,
    pub(super) acct: String,
    pub(super) email: String,
    pub(super) tag: String,
    pub(super) state: String,
    pub(super) five: String,
    pub(super) seven: String,
    pub(super) detail: String,
    pub(super) favorite: bool,
    pub(super) five_remaining: i64,
    pub(super) seven_remaining: i64,
    pub(super) state_rank: i32,
    pub(super) evidence_rank: i32,
    pub(super) learned_score: i64,
    pub(super) live_pressure_score: i64,
    pub(super) lane_key: String,
    pub(super) identity_key: String,
    pub(super) multi_lane_identity: bool,
    pub(super) proxy_only: bool,
    pub(super) smart_resume_eligible: bool,
}

#[derive(Clone, Debug)]
pub(super) struct PickerState {
    pub(super) sessions_hint: String,
    pub(super) quota_fresh: bool,
    pub(super) free_hidden: usize,
    pub(super) rows: Vec<PickerRow>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct RoutingMemory {
    #[serde(default)]
    pub(super) accounts: BTreeMap<String, RoutingAccountMemory>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct RoutingAccountMemory {
    #[serde(default)]
    pub(super) launch_count: u64,
    #[serde(default)]
    pub(super) success_count: u64,
    #[serde(default)]
    pub(super) failure_count: u64,
    #[serde(default)]
    pub(super) trust_score_milli: i64,
    #[serde(default)]
    pub(super) last_selected_at: String,
    #[serde(default)]
    pub(super) last_success_at: String,
    #[serde(default)]
    pub(super) last_failure_at: String,
}

pub(super) fn shorten_picker_text(value: &str, limit: usize) -> String {
    let text = value.trim();
    if text.chars().count() <= limit {
        return text.to_string();
    }
    if limit <= 3 {
        return text.chars().take(limit).collect();
    }
    let prefix: String = text.chars().take(limit - 3).collect();
    format!("{prefix}...")
}

pub(super) fn compact_picker_label(account: &str, label: &str, email: &str) -> String {
    let label = label.trim();
    let email = email.trim().to_ascii_lowercase();
    if !label.is_empty() && !label.contains('@') && label.chars().count() <= 12 {
        return label.to_string();
    }

    let local = email
        .split_once('@')
        .map(|(local, _)| local)
        .filter(|local| !local.is_empty())
        .unwrap_or(if !label.is_empty() { label } else { account });

    let parts = local
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|part| {
            !part.is_empty()
                && !matches!(*part, "chatgpt" | "com" | "gmail" | "southernwind" | "xyz")
        })
        .collect::<Vec<_>>();

    let mut candidate =
        parts
            .first()
            .copied()
            .unwrap_or(if !local.is_empty() { local } else { account });
    if matches!(candidate, "dot" | "at")
        && let Some(next) = parts.get(1)
    {
        candidate = next;
    }
    shorten_picker_text(candidate, 12)
}

pub(super) fn routing_memory_path(env: &Env) -> PathBuf {
    env.global_cache_dir.join("cdx-routing-memory.json")
}

pub(super) fn load_routing_memory(env: &Env) -> RoutingMemory {
    let path = routing_memory_path(env);
    let Ok(contents) = fs::read_to_string(path) else {
        return RoutingMemory::default();
    };
    serde_json::from_str(&contents).unwrap_or_default()
}

pub(super) fn save_routing_memory(env: &Env, memory: &RoutingMemory) -> Result<()> {
    let path = routing_memory_path(env);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let rendered = format!("{}\n", serde_json::to_string_pretty(memory)?);
    cdx_wrapper::atomic_write::atomic_write_bytes(&path, rendered.as_bytes())?;
    ensure_owner_only_file(&path)?;
    Ok(())
}

pub(super) fn routing_memory_score(memory: &RoutingMemory, account: &str) -> i64 {
    memory
        .accounts
        .get(account)
        .map(|entry| entry.trust_score_milli)
        .unwrap_or_default()
}

pub(super) fn render_routing_score_summary(
    trust_score_milli: i64,
    live_pressure_score: i64,
    launches: u64,
    successes: u64,
    failures: u64,
) -> String {
    format!(
        "learned:{trust_score_milli} pressure:{live_pressure_score} launches:{launches} ok:{successes} fail:{failures}"
    )
}

pub(super) fn touch_routing_memory_on_launch(env: &Env, account: &str) -> Result<()> {
    let mut memory = load_routing_memory(env);
    let entry = memory.accounts.entry(account.to_string()).or_default();
    entry.launch_count += 1;
    entry.last_selected_at = now_rfc3339();
    save_routing_memory(env, &memory)
}

pub(super) fn update_routing_memory_for_exit_code(
    env: &Env,
    account: &str,
    code: Option<i32>,
) -> Result<()> {
    let Some(code) = code else {
        return Ok(());
    };
    if code == 130 {
        return Ok(());
    }

    let mut memory = load_routing_memory(env);
    let entry = memory.accounts.entry(account.to_string()).or_default();
    let now = now_rfc3339();
    if code == 0 {
        entry.success_count += 1;
        entry.last_success_at = now;
        entry.trust_score_milli = (entry.trust_score_milli + 120).clamp(-1000, 1000);
    } else {
        entry.failure_count += 1;
        entry.last_failure_at = now;
        entry.trust_score_milli = (entry.trust_score_milli - 180).clamp(-1000, 1000);
    }
    save_routing_memory(env, &memory)
}

pub(super) fn duplicate_picker_alias(email: &str, account: &str, ordinal: usize) -> String {
    let local = email
        .split_once('@')
        .map(|(local, _)| local)
        .unwrap_or(account)
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();
    let letters = local
        .chars()
        .filter(|ch| ch.is_ascii_alphabetic())
        .collect::<String>();
    let digits = local
        .chars()
        .filter(|ch| ch.is_ascii_digit())
        .collect::<String>();
    let consonants = letters
        .chars()
        .filter(|ch| !"aeiou".contains(*ch))
        .collect::<String>();
    let mut stem = if consonants.len() >= 3 {
        consonants.chars().take(3).collect::<String>()
    } else if letters.len() >= 3 {
        letters.chars().take(3).collect::<String>()
    } else {
        "dup".to_string()
    };
    if let Some(last_digit) = digits.chars().last() {
        stem.push(last_digit);
    }
    let suffix = char::from_u32(('a' as u32) + ordinal.saturating_sub(1) as u32).unwrap_or('z');
    shorten_picker_text(&format!("{stem}{suffix}"), 12)
}

pub(super) fn picker_state_rank(state: &str) -> i32 {
    match state {
        "OK" => 0,
        "WARN" => 1,
        "SAVED" => 2,
        "-" => 2,
        "STOP" => 3,
        _ => 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routing_memory_defaults_empty() {
        let mem = RoutingMemory::default();
        assert!(mem.accounts.is_empty());
    }

    #[test]
    fn routing_memory_roundtrips_json() {
        let mut mem = RoutingMemory::default();
        mem.accounts.insert(
            "acct-1".to_string(),
            RoutingAccountMemory {
                launch_count: 3,
                success_count: 2,
                failure_count: 1,
                trust_score_milli: 1500,
                last_selected_at: "2026-01-02T03:04:05Z".to_string(),
                ..Default::default()
            },
        );
        let json = serde_json::to_string(&mem).unwrap();
        let parsed: RoutingMemory = serde_json::from_str(&json).unwrap();
        let row = parsed.accounts.get("acct-1").unwrap();
        assert_eq!(row.launch_count, 3);
        assert_eq!(row.success_count, 2);
        assert_eq!(row.failure_count, 1);
        assert_eq!(row.trust_score_milli, 1500);
        assert_eq!(row.last_success_at, "");
    }

    #[test]
    fn routing_account_memory_tolerates_missing_fields() {
        let parsed: RoutingAccountMemory = serde_json::from_str("{}").unwrap();
        assert_eq!(parsed.launch_count, 0);
        assert_eq!(parsed.trust_score_milli, 0);
        assert_eq!(parsed.last_failure_at, "");
    }
}
