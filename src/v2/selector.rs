use std::collections::BTreeMap;
use std::fs;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::{
    Env,
    accounts::Account,
    cliproxy::{UsageAccount, UsageSnapshot},
    ensure_parent,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Health {
    Healthy,
    Limited,
    Unknown,
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub account: Account,
    pub usage: Option<UsageAccount>,
    pub health: Health,
    pub primary_remaining: i64,
    pub weekly_remaining: i64,
    pub total_tokens: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct RoundRobinState {
    #[serde(default)]
    positions: BTreeMap<String, usize>,
}

pub fn build_candidates(accounts: Vec<Account>, snapshot: &UsageSnapshot) -> Vec<Candidate> {
    let by_source = snapshot
        .accounts
        .iter()
        .map(|row| (row.source_account.clone(), row.clone()))
        .collect::<BTreeMap<_, _>>();

    let mut out = accounts
        .into_iter()
        .map(|account| {
            let usage = by_source
                .get(&account.key)
                .cloned()
                .or_else(|| by_source.get(&account.metadata.source_account).cloned());
            let primary_remaining = usage
                .as_ref()
                .and_then(|row| row.quota.primary_window.as_ref())
                .map(|w| w.remaining_percent)
                .unwrap_or(-1);
            let weekly_remaining = usage
                .as_ref()
                .and_then(|row| row.quota.secondary_window.as_ref())
                .map(|w| w.remaining_percent)
                .unwrap_or(-1);
            let health = match usage.as_ref() {
                Some(row)
                    if row.quota.allowed
                        && !row.quota.limit_reached
                        && has_headroom(row.quota.primary_window.as_ref())
                        && has_headroom(row.quota.secondary_window.as_ref()) =>
                {
                    Health::Healthy
                }
                Some(_) => Health::Limited,
                None => Health::Unknown,
            };
            let total_tokens = usage.as_ref().map(|row| row.total_tokens).unwrap_or(0);
            Candidate {
                account,
                usage,
                health,
                primary_remaining,
                weekly_remaining,
                total_tokens,
            }
        })
        .collect::<Vec<_>>();

    out.sort_by(|a, b| a.account.key.cmp(&b.account.key));
    out
}

pub fn select_account(env: &Env, candidates: &[Candidate]) -> Result<Option<Candidate>> {
    let mut healthy = candidates
        .iter()
        .filter(|c| c.health == Health::Healthy)
        .cloned()
        .collect::<Vec<_>>();

    healthy.sort_by(|a, b| {
        b.primary_remaining
            .cmp(&a.primary_remaining)
            .then_with(|| b.weekly_remaining.cmp(&a.weekly_remaining))
            .then_with(|| a.total_tokens.cmp(&b.total_tokens))
            .then_with(|| a.account.key.cmp(&b.account.key))
    });

    if healthy.is_empty() {
        return Ok(candidates
            .iter()
            .filter(|c| c.health != Health::Limited)
            .min_by(|a, b| a.total_tokens.cmp(&b.total_tokens))
            .cloned());
    }

    let top_primary = healthy[0].primary_remaining;
    let top_weekly = healthy[0].weekly_remaining;
    let pool = healthy
        .into_iter()
        .filter(|c| c.primary_remaining == top_primary && c.weekly_remaining == top_weekly)
        .collect::<Vec<_>>();

    if pool.len() == 1 {
        return Ok(pool.into_iter().next());
    }

    let mut rr = load_rr_state(env);
    let bucket = format!("p{top_primary}-w{top_weekly}");
    let next = rr.positions.get(&bucket).copied().unwrap_or(0) % pool.len();
    rr.positions.insert(bucket, next + 1);
    save_rr_state(env, &rr)?;
    Ok(pool.get(next).cloned())
}

fn has_headroom(window: Option<&crate::v2::cliproxy::QuotaWindow>) -> bool {
    window.map(|w| w.remaining_percent > 0).unwrap_or(true)
}

fn load_rr_state(env: &Env) -> RoundRobinState {
    fs::read_to_string(&env.round_robin_state_file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_rr_state(env: &Env, state: &RoundRobinState) -> Result<()> {
    ensure_parent(&env.round_robin_state_file)?;
    fs::write(&env.round_robin_state_file, serde_json::to_string_pretty(state)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::v2::accounts::{Account, AccountMetadata};
    use crate::v2::cliproxy::{Quota, QuotaWindow};

    fn test_env(name: &str) -> Env {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock drift")
            .as_nanos();
        let base = std::env::temp_dir().join(format!("cdx-v2-selector-{name}-{nonce}"));
        Env {
            base_home: base.clone(),
            accounts_root: base.join(".codex-accounts"),
            shared_codex_dir: base.join(".codex"),
            shared_auth_file: base.join(".codex/auth.json"),
            session_index_file: base.join(".codex/session_index.jsonl"),
            state_sqlite_file: base.join(".codex/state_5.sqlite"),
            cliproxy_state_dir: base.join("cli-proxy-plus"),
            cliproxy_usage_snapshot: base.join("cli-proxy-plus/logs/codex-usage.latest.json"),
            round_robin_state_file: base.join(".codex/cache/cdx-v2-round-robin.json"),
        }
    }

    fn account(key: &str) -> Account {
        Account {
            key: key.to_string(),
            root: PathBuf::from(format!("/tmp/{key}")),
            auth_file: PathBuf::from(format!("/tmp/{key}/auth.json")),
            metadata: AccountMetadata {
                label: key.to_string(),
                ..AccountMetadata::default()
            },
        }
    }

    #[test]
    fn prefers_healthy_account_with_more_remaining_quota() {
        let env = test_env("prefers-more-quota");
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![
                UsageAccount {
                    source_account: "a".to_string(),
                    total_tokens: 100,
                    quota: Quota {
                        allowed: true,
                        limit_reached: false,
                        primary_window: Some(QuotaWindow {
                            remaining_percent: 40,
                            used_percent: 60,
                        }),
                        secondary_window: Some(QuotaWindow {
                            remaining_percent: 50,
                            used_percent: 50,
                        }),
                        ..Quota::default()
                    },
                    ..UsageAccount::default()
                },
                UsageAccount {
                    source_account: "b".to_string(),
                    total_tokens: 10,
                    quota: Quota {
                        allowed: true,
                        limit_reached: false,
                        primary_window: Some(QuotaWindow {
                            remaining_percent: 80,
                            used_percent: 20,
                        }),
                        secondary_window: Some(QuotaWindow {
                            remaining_percent: 90,
                            used_percent: 10,
                        }),
                        ..Quota::default()
                    },
                    ..UsageAccount::default()
                },
            ],
        };
        let candidates = build_candidates(vec![account("a"), account("b")], &snapshot);
        let selected = select_account(&env, &candidates)
            .expect("select")
            .expect("candidate");
        assert_eq!(selected.account.key, "b");
    }

    #[test]
    fn falls_back_to_unknown_least_used_when_no_healthy_accounts_exist() {
        let env = test_env("fallback-least-used");
        let candidates = vec![
            Candidate {
                account: account("a"),
                usage: None,
                health: Health::Unknown,
                primary_remaining: -1,
                weekly_remaining: -1,
                total_tokens: 50,
            },
            Candidate {
                account: account("b"),
                usage: None,
                health: Health::Unknown,
                primary_remaining: -1,
                weekly_remaining: -1,
                total_tokens: 5,
            },
        ];
        let selected = select_account(&env, &candidates)
            .expect("select")
            .expect("candidate");
        assert_eq!(selected.account.key, "b");
    }

    #[test]
    fn uses_metadata_source_account_when_account_key_differs() {
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![UsageAccount {
                source_account: "root-account".to_string(),
                total_tokens: 1,
                quota: Quota {
                    allowed: true,
                    limit_reached: false,
                    primary_window: Some(QuotaWindow {
                        remaining_percent: 51,
                        used_percent: 49,
                    }),
                    secondary_window: Some(QuotaWindow {
                        remaining_percent: 94,
                        used_percent: 6,
                    }),
                    ..Quota::default()
                },
                ..UsageAccount::default()
            }],
        };
        let account = Account {
            key: "root-account--team".to_string(),
            root: PathBuf::from("/tmp/root-account--team"),
            auth_file: PathBuf::from("/tmp/root-account--team/auth.json"),
            metadata: AccountMetadata {
                label: "team".to_string(),
                source_account: "root-account".to_string(),
                ..AccountMetadata::default()
            },
        };

        let candidates = build_candidates(vec![account], &snapshot);
        assert_eq!(candidates[0].health, Health::Healthy);
        assert_eq!(candidates[0].primary_remaining, 51);
    }

    #[test]
    fn marks_zero_remaining_window_as_limited() {
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![UsageAccount {
                source_account: "a".to_string(),
                total_tokens: 0,
                quota: Quota {
                    allowed: true,
                    limit_reached: false,
                    primary_window: Some(QuotaWindow {
                        remaining_percent: 0,
                        used_percent: 100,
                    }),
                    secondary_window: Some(QuotaWindow {
                        remaining_percent: 3,
                        used_percent: 97,
                    }),
                    ..Quota::default()
                },
                ..UsageAccount::default()
            }],
        };

        let candidates = build_candidates(vec![account("a")], &snapshot);
        assert_eq!(candidates[0].health, Health::Limited);
    }
}
