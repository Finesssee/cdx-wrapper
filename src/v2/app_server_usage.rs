use std::collections::BTreeMap;
use std::fs;

use serde::Deserialize;

use crate::app_server::load_instances;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppServerUsage {
    pub live_sockets: u64,
    pub listeners: u64,
    pub managed_instances: u64,
    pub managed_tokens: u64,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct AppServerUsageReport {
    #[serde(default)]
    accounts: Vec<AppServerUsageRow>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct AppServerUsageRow {
    #[serde(default)]
    account: String,
    #[serde(default, rename = "managed_live_socket_count")]
    live_sockets: u64,
    #[serde(default, rename = "managed_listener_count")]
    listeners: u64,
    #[serde(default, rename = "managed_instance_count")]
    managed_instances: u64,
    #[serde(default, rename = "managed_total_tokens")]
    managed_tokens: u64,
}

pub fn load() -> BTreeMap<String, AppServerUsage> {
    load_report()
        .map(|report| {
            report
                .accounts
                .into_iter()
                .filter(|row| !row.account.trim().is_empty())
                .map(|row| {
                    (
                        row.account,
                        AppServerUsage {
                            live_sockets: row.live_sockets,
                            listeners: row.listeners,
                            managed_instances: row.managed_instances,
                            managed_tokens: row.managed_tokens,
                        },
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

fn load_report() -> Option<AppServerUsageReport> {
    if let Ok(path) = std::env::var("CDX_APP_SERVER_USAGE_JSON")
        && !path.trim().is_empty()
    {
        let text = fs::read_to_string(path).ok()?;
        return serde_json::from_str(&text).ok();
    }

    let base_home = std::env::var("REAL_HOME")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| std::env::var("HOME").ok())
        .map(std::path::PathBuf::from)?;
    let ledgers = load_instances(&base_home).ok()?;
    let mut accounts = BTreeMap::<String, AppServerUsageRow>::new();

    for ledger in ledgers {
        let account = ledger.source_account.trim().to_string();
        if account.is_empty() || !ledger.managed || ledger.exited_at.is_some() {
            continue;
        }
        let row = accounts
            .entry(account.clone())
            .or_insert_with(|| AppServerUsageRow {
                account: account.clone(),
                ..AppServerUsageRow::default()
            });
        if ledger.transport == "ws" && ledger.coverage != "listener" {
            row.live_sockets += 1;
        } else {
            row.managed_instances += 1;
        }
        if ledger.coverage == "listener" {
            row.listeners += 1;
        }
        row.managed_tokens = row.managed_tokens.saturating_add(ledger.total_tokens);
    }

    Some(AppServerUsageReport {
        accounts: accounts.into_values().collect(),
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::app_server::{AppServerInstanceLedger, write_instance};

    #[test]
    fn loads_usage_rows_from_json_override() {
        let _guard = crate::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock drift")
            .as_nanos();
        let path = std::env::temp_dir().join(format!("cdx-app-server-usage-{nonce}.json"));
        fs::write(
            &path,
            r#"{
              "accounts": [
                {
                  "account": "demo--plus",
                  "managed_live_socket_count": 2,
                  "managed_listener_count": 1,
                  "managed_instance_count": 3,
                  "managed_total_tokens": 99
                }
              ]
            }"#,
        )
        .expect("write usage override");
        let prior_usage_json = std::env::var_os("CDX_APP_SERVER_USAGE_JSON");
        unsafe {
            std::env::set_var("CDX_APP_SERVER_USAGE_JSON", &path);
        }

        let usage = load();

        match prior_usage_json {
            Some(value) => unsafe {
                std::env::set_var("CDX_APP_SERVER_USAGE_JSON", value);
            },
            None => unsafe {
                std::env::remove_var("CDX_APP_SERVER_USAGE_JSON");
            },
        }
        let _ = fs::remove_file(&path);

        assert_eq!(
            usage.get("demo--plus"),
            Some(&AppServerUsage {
                live_sockets: 2,
                listeners: 1,
                managed_instances: 3,
                managed_tokens: 99,
            })
        );
    }

    #[test]
    fn loads_usage_rows_directly_from_managed_instance_ledgers() {
        let _guard = crate::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock drift")
            .as_nanos();
        let base = std::env::temp_dir().join(format!("cdx-app-server-ledgers-{nonce}"));

        write_instance(
            &crate::app_server::instance_path(&base, "demo-listener"),
            &AppServerInstanceLedger {
                source_account: "demo--team".to_string(),
                managed: true,
                transport: "ws".to_string(),
                coverage: "listener".to_string(),
                total_tokens: 10,
                ..AppServerInstanceLedger::default()
            },
        )
        .expect("write listener ledger");
        write_instance(
            &crate::app_server::instance_path(&base, "demo-socket"),
            &AppServerInstanceLedger {
                source_account: "demo--team".to_string(),
                managed: true,
                transport: "ws".to_string(),
                coverage: "telemetry".to_string(),
                total_tokens: 25,
                ..AppServerInstanceLedger::default()
            },
        )
        .expect("write socket ledger");
        write_instance(
            &crate::app_server::instance_path(&base, "demo-stdio"),
            &AppServerInstanceLedger {
                source_account: "demo--team".to_string(),
                managed: true,
                transport: "stdio".to_string(),
                coverage: "launch-only".to_string(),
                total_tokens: 40,
                ..AppServerInstanceLedger::default()
            },
        )
        .expect("write stdio ledger");
        write_instance(
            &crate::app_server::instance_path(&base, "ignored-exited"),
            &AppServerInstanceLedger {
                source_account: "demo--team".to_string(),
                managed: true,
                transport: "ws".to_string(),
                coverage: "telemetry".to_string(),
                total_tokens: 999,
                exited_at: Some("2026-04-08T00:00:00Z".to_string()),
                ..AppServerInstanceLedger::default()
            },
        )
        .expect("write exited ledger");

        let prior_real_home = std::env::var_os("REAL_HOME");
        let prior_home = std::env::var_os("HOME");
        unsafe {
            std::env::set_var("REAL_HOME", PathBuf::from(&base));
            std::env::set_var("HOME", PathBuf::from(&base));
        }

        let usage = load();

        match prior_real_home {
            Some(value) => unsafe { std::env::set_var("REAL_HOME", value) },
            None => unsafe { std::env::remove_var("REAL_HOME") },
        }
        match prior_home {
            Some(value) => unsafe { std::env::set_var("HOME", value) },
            None => unsafe { std::env::remove_var("HOME") },
        }
        let _ = fs::remove_dir_all(&base);

        assert_eq!(
            usage.get("demo--team"),
            Some(&AppServerUsage {
                live_sockets: 1,
                listeners: 1,
                managed_instances: 2,
                managed_tokens: 75,
            })
        );
    }
}
