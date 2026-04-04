use std::fs;
use std::path::PathBuf;

use anyhow::Result;
use serde::Deserialize;

use super::Env;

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
}

#[derive(Clone, Debug)]
pub struct Account {
    pub key: String,
    pub root: PathBuf,
    pub auth_file: PathBuf,
    pub metadata: AccountMetadata,
}

pub fn discover(env: &Env) -> Result<Vec<Account>> {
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
    accounts.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(accounts)
}

fn read_metadata(path: &PathBuf) -> AccountMetadata {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<AccountMetadata>(&text).ok())
        .unwrap_or_default()
}
