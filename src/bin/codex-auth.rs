use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE;
use cdx_wrapper::{default_base_home, ensure_owner_only_file, resolve_real_codex_bin};
use chrono::{DateTime, Duration, Utc};
use clap::{Parser, Subcommand};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

#[derive(Parser)]
#[command(name = "codex-auth")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    Probe(TargetArgs),
    Summary(TargetArgs),
    MirrorBase {
        account: Option<String>,
        #[arg(long)]
        json: bool,
    },
    Hot {
        #[arg(long)]
        json: bool,
    },
    Owner {
        account: Option<String>,
        #[arg(long)]
        json: bool,
    },
    BootstrapImport {
        #[arg(long)]
        force: bool,
        archive: String,
    },
}

#[derive(Parser, Clone)]
struct TargetArgs {
    accounts: Vec<String>,
    #[arg(long)]
    all: bool,
    #[arg(long)]
    active: bool,
    #[arg(long)]
    hot: bool,
    #[arg(long)]
    json: bool,
    #[arg(long)]
    force: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct AccountRow {
    account: String,
    label: String,
    email: String,
    auth_mode: Option<String>,
    last_refresh: Option<String>,
    home_dir: String,
    auth_file: String,
    active: bool,
    touched: bool,
    owner_machine: String,
    last_login_machine: String,
    last_login_at: String,
    last_bootstrap_machine: String,
    last_bootstrap_at: String,
    last_used_machine: String,
    last_used_at: String,
    auth_source: String,
    auth_lineage_id: String,
    auth_refresh_fingerprint: String,
    auth_access_fingerprint: String,
    current_machine: String,
    hot: bool,
    hot_reason: String,
    lineage_risk: String,
    fresh_here: bool,
    status: Option<String>,
    issues: Vec<String>,
    usable: Option<bool>,
    exit_code: Option<i32>,
    duration_sec: Option<f64>,
    checked_at: Option<String>,
    summary: Option<String>,
    source: Option<String>,
    stale: bool,
}

#[derive(Clone)]
struct Env {
    base_home: PathBuf,
    root: PathBuf,
    global_codex_dir: PathBuf,
    active_account_file: PathBuf,
    legacy_last_account_file: PathBuf,
    touched_account_file: PathBuf,
    cache_file: PathBuf,
    cache_max_age_seconds: i64,
    hot_window_days: i64,
    probe_workdir: PathBuf,
    probe_prompt: String,
}

#[derive(Default)]
struct CachePayload {
    entries: BTreeMap<String, AccountRow>,
    generated_at: Option<String>,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let env = Env::load();
    match cli.command {
        Commands::Probe(args) => command_probe(&env, args),
        Commands::Summary(args) => command_summary(&env, args),
        Commands::MirrorBase { account, json } => command_mirror_base(&env, account, json),
        Commands::Hot { json } => command_hot(&env, json),
        Commands::Owner { account, json } => command_owner(&env, account, json),
        Commands::BootstrapImport { force, archive } => {
            command_bootstrap_import(&env, force, &archive)
        }
    }
}

impl Env {
    fn load() -> Self {
        let base_home = default_base_home();
        let root = std::env::var("CODEX_ACCOUNT_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|_| base_home.join(".codex-accounts"));
        let global_codex_dir = base_home.join(".codex");
        let cache_file = std::env::var("CODEX_AUTH_HEALTH_CACHE_FILE")
            .map(PathBuf::from)
            .unwrap_or_else(|_| global_codex_dir.join("auth_health.json"));
        let probe_workdir = std::env::var("CODEX_AUTH_PROBE_WORKDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("/tmp/codex-empty"));

        Self {
            active_account_file: root.join(".active_account"),
            legacy_last_account_file: root.join(".last_account"),
            touched_account_file: root.join(".touched_account"),
            cache_max_age_seconds: std::env::var("CODEX_AUTH_HEALTH_CACHE_MAX_AGE_SECONDS")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(300),
            hot_window_days: std::env::var("CODEX_AUTH_HOT_WINDOW_DAYS")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(7),
            probe_prompt: std::env::var("CODEX_AUTH_PROBE_PROMPT")
                .unwrap_or_else(|_| "Reply with exactly: hello".to_string()),
            base_home,
            root,
            global_codex_dir,
            cache_file,
            probe_workdir,
        }
    }
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn read_json(path: &Path) -> Option<Value> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_json_atomic(path: &Path, value: &Value) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let serialized = serde_json::to_string_pretty(value)? + "\n";
    fs::write(&tmp, serialized)?;
    fs::rename(tmp, path)?;
    Ok(())
}

fn read_marker(paths: &[&Path]) -> String {
    for path in paths {
        if let Ok(value) = fs::read_to_string(path) {
            let trimmed = value.trim().to_string();
            if !trimmed.is_empty() {
                return trimmed;
            }
        }
    }
    String::new()
}

fn active_account(env: &Env) -> String {
    read_marker(&[&env.active_account_file, &env.legacy_last_account_file])
}

fn touched_account(env: &Env) -> String {
    read_marker(&[&env.touched_account_file])
}

fn account_home(env: &Env, account: &str) -> PathBuf {
    env.root.join(account)
}

fn auth_file(home_dir: &Path) -> PathBuf {
    home_dir.join(".codex").join("auth.json")
}

fn metadata_file(home_dir: &Path) -> PathBuf {
    home_dir.join(".codex-account.json")
}

fn decode_id_token_email(payload: &Value) -> String {
    let token = payload
        .get("tokens")
        .and_then(|value| value.get("id_token"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() < 2 {
        return String::new();
    }
    let mut body = parts[1].to_string();
    while !body.len().is_multiple_of(4) {
        body.push('=');
    }
    let decoded = URL_SAFE.decode(body.as_bytes()).ok();
    let claims = decoded
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .unwrap_or(Value::Null);
    claims
        .get("email")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn normalize_machine(value: &str) -> String {
    let re = Regex::new(r"[^a-z0-9._-]+").expect("regex");
    let mut machine = re
        .replace_all(&value.trim().to_lowercase(), "-")
        .to_string();
    while machine.contains("--") {
        machine = machine.replace("--", "-");
    }
    let machine = machine.trim_matches('-').to_string();
    if machine.is_empty() {
        "unknown-machine".to_string()
    } else {
        machine
    }
}

fn current_machine() -> String {
    if let Ok(value) = std::env::var("CDX_MACHINE_ID") {
        return normalize_machine(&value);
    }
    let host = hostname::get()
        .ok()
        .and_then(|value| value.into_string().ok())
        .unwrap_or_else(|| "unknown-machine".to_string());
    let short = host.split('.').next().unwrap_or(&host);
    normalize_machine(short)
}

fn parse_timestamp(raw: &str) -> Option<DateTime<Utc>> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|value| value.with_timezone(&Utc))
}

fn list_accounts(env: &Env) -> Vec<String> {
    let mut rows = Vec::new();
    let Ok(entries) = fs::read_dir(&env.root) else {
        return rows;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if !path.is_dir() || name.starts_with(".pending.") {
            continue;
        }
        if auth_file(&path).exists() {
            rows.push(name);
        }
    }
    rows.sort();
    rows
}

fn load_metadata(env: &Env, account: &str) -> Value {
    let home = account_home(env, account);
    read_json(&metadata_file(&home)).unwrap_or_else(|| Value::Object(Map::new()))
}

fn auth_payload(env: &Env, account: &str) -> Value {
    let home = account_home(env, account);
    read_json(&auth_file(&home)).unwrap_or_else(|| Value::Object(Map::new()))
}

fn resolve_account(env: &Env, query: &str) -> Result<String> {
    if query.trim().is_empty() {
        bail!("codex-auth: missing account");
    }
    for account in list_accounts(env) {
        if account == query {
            return Ok(account);
        }
        let meta = load_metadata(env, &account);
        if meta.get("label").and_then(Value::as_str) == Some(query) {
            return Ok(account);
        }
        if meta.get("email").and_then(Value::as_str) == Some(query) {
            return Ok(account);
        }
    }
    bail!("codex-auth: unknown account: {query}")
}

fn account_record(env: &Env, account: &str) -> AccountRow {
    let home_dir = account_home(env, account);
    let payload = auth_payload(env, account);
    let meta = load_metadata(env, account);
    AccountRow {
        account: account.to_string(),
        label: meta
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or(account)
            .to_string(),
        email: meta
            .get("email")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .unwrap_or_else(|| decode_id_token_email(&payload)),
        auth_mode: payload
            .get("auth_mode")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        last_refresh: payload
            .get("last_refresh")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        home_dir: home_dir.display().to_string(),
        auth_file: auth_file(&home_dir).display().to_string(),
        active: account == active_account(env),
        touched: account == touched_account(env),
        owner_machine: meta
            .get("owner_machine")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string(),
        last_login_machine: meta
            .get("last_login_machine")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        last_login_at: meta
            .get("last_login_at")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        last_bootstrap_machine: meta
            .get("last_bootstrap_machine")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        last_bootstrap_at: meta
            .get("last_bootstrap_at")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        last_used_machine: meta
            .get("last_used_machine")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        last_used_at: meta
            .get("last_used_at")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        auth_source: meta
            .get("auth_source")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string(),
        auth_lineage_id: meta
            .get("auth_lineage_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        auth_refresh_fingerprint: meta
            .get("auth_refresh_fingerprint")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        auth_access_fingerprint: meta
            .get("auth_access_fingerprint")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        current_machine: String::new(),
        hot: false,
        hot_reason: String::new(),
        lineage_risk: String::new(),
        fresh_here: false,
        status: None,
        issues: vec![],
        usable: None,
        exit_code: None,
        duration_sec: None,
        checked_at: None,
        summary: None,
        source: None,
        stale: false,
    }
}

fn is_recent_here(
    timestamp_text: &str,
    machine_name: &str,
    row: &AccountRow,
    hot_window_days: i64,
) -> bool {
    let Some(when) = parse_timestamp(timestamp_text) else {
        return false;
    };
    let matches_machine = [
        &row.last_used_machine,
        &row.last_login_machine,
        &row.last_bootstrap_machine,
    ]
    .iter()
    .any(|value| value.as_str() == machine_name);
    if !matches_machine {
        return false;
    }
    Utc::now() - when <= Duration::days(hot_window_days)
}

fn infer_hot(row: &AccountRow, hot_window_days: i64) -> (bool, String) {
    if row.active {
        return (true, "active".to_string());
    }
    if row.touched {
        return (true, "touched".to_string());
    }
    if let Some(checked_at) = row.checked_at.as_deref()
        && let Some(when) = parse_timestamp(checked_at)
        && Utc::now() - when <= Duration::days(hot_window_days)
    {
        return (true, "recent_probe".to_string());
    }
    if row.last_used_machine == row.current_machine
        && is_recent_here(
            &row.last_used_at,
            &row.current_machine,
            row,
            hot_window_days,
        )
    {
        return (true, "recent_use".to_string());
    }
    if row.last_login_machine == row.current_machine
        && is_recent_here(
            &row.last_login_at,
            &row.current_machine,
            row,
            hot_window_days,
        )
    {
        return (true, "recent_login".to_string());
    }
    (false, String::new())
}

fn infer_lineage_risk(row: &AccountRow) -> (String, bool) {
    let fresh_here =
        row.auth_source == "fresh_login" && row.last_login_machine == row.current_machine;
    if fresh_here {
        return ("fresh_here".to_string(), true);
    }
    if row.auth_source == "bootstrap_import"
        && !row.owner_machine.is_empty()
        && row.owner_machine != "unknown"
        && row.owner_machine != row.current_machine
    {
        return ("shared_lineage".to_string(), false);
    }
    if !row.owner_machine.is_empty()
        && row.owner_machine != "unknown"
        && row.owner_machine != row.current_machine
    {
        return ("owner_elsewhere".to_string(), false);
    }
    if row.auth_source == "bootstrap_import" {
        return ("bootstrapped_here".to_string(), false);
    }
    ("unknown_origin".to_string(), false)
}

fn annotate_row(mut row: AccountRow, env: &Env) -> AccountRow {
    row.current_machine = current_machine();
    let (hot, reason) = infer_hot(&row, env.hot_window_days);
    let (lineage_risk, fresh_here) = infer_lineage_risk(&row);
    row.hot = hot;
    row.hot_reason = reason;
    row.lineage_risk = lineage_risk;
    row.fresh_here = fresh_here;
    row
}

fn load_cache(env: &Env) -> CachePayload {
    let Some(value) = read_json(&env.cache_file) else {
        return CachePayload::default();
    };
    let mut payload = CachePayload::default();
    if let Some(generated_at) = value.get("generated_at").and_then(Value::as_str) {
        payload.generated_at = Some(generated_at.to_string());
    }
    if let Some(entries) = value.get("entries").and_then(Value::as_object) {
        for (account, row) in entries {
            if let Ok(parsed) = serde_json::from_value::<AccountRow>(row.clone()) {
                payload.entries.insert(account.to_string(), parsed);
            }
        }
    }
    payload
}

fn save_cache(env: &Env, cache: &CachePayload) -> Result<()> {
    let entries: BTreeMap<String, Value> = cache
        .entries
        .iter()
        .map(|(key, value)| Ok((key.clone(), serde_json::to_value(value)?)))
        .collect::<Result<_>>()?;
    let payload = json!({
        "generated_at": cache.generated_at,
        "entries": entries,
    });
    write_json_atomic(&env.cache_file, &payload)
}

fn cache_entry_is_fresh(env: &Env, row: &AccountRow) -> bool {
    let Some(checked_at) = row.checked_at.as_deref() else {
        return false;
    };
    let Some(when) = parse_timestamp(checked_at) else {
        return false;
    };
    Utc::now() - when <= Duration::seconds(env.cache_max_age_seconds)
}

fn real_codex_bin() -> Result<PathBuf> {
    if let Some(path) = resolve_real_codex_bin() {
        return Ok(path);
    }
    bail!("codex-auth: real codex binary not found")
}

fn classify_probe(output: &str, returncode: i32) -> (String, Vec<String>, String) {
    let lower = output.to_lowercase();
    let mut issues = Vec::new();
    if lower.contains("refresh_token_reused") {
        issues.push("refresh_token_reused".to_string());
    }
    if lower.contains("usage limit")
        || lower.contains("purchase more credits")
        || lower.contains("try again at")
    {
        issues.push("usage_limited".to_string());
    }
    if lower.contains("token_expired") || lower.contains("provided authentication token is expired")
    {
        issues.push("expired_or_unauthorized".to_string());
    }
    if lower.contains("401 unauthorized") && !lower.contains("refresh_token_reused") {
        issues.push("expired_or_unauthorized".to_string());
    }

    let status = if issues.iter().any(|issue| issue == "usage_limited") {
        "usage_limited"
    } else if issues.iter().any(|issue| issue == "refresh_token_reused") {
        "refresh_token_reused"
    } else if issues
        .iter()
        .any(|issue| issue == "expired_or_unauthorized")
        || returncode != 0
    {
        "expired_or_unauthorized"
    } else {
        "healthy"
    }
    .to_string();

    let summary = match status.as_str() {
        "refresh_token_reused" => "refresh token reused".to_string(),
        "usage_limited" => "usage limited".to_string(),
        "expired_or_unauthorized" => "expired or unauthorized".to_string(),
        _ => output
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .rev()
            .find(|line| {
                *line != "tokens used" && !Regex::new(r"^[0-9,]+$").expect("regex").is_match(line)
            })
            .unwrap_or("healthy")
            .to_string(),
    };

    (status, issues, summary)
}

fn run_probe(env: &Env, account: &str) -> Result<AccountRow> {
    let mut row = account_record(env, account);
    fs::create_dir_all(&env.probe_workdir)?;
    let codex_bin = real_codex_bin()?;
    let started = Instant::now();
    let output = Command::new(codex_bin)
        .arg("exec")
        .arg("-C")
        .arg(&env.probe_workdir)
        .arg("--skip-git-repo-check")
        .arg(&env.probe_prompt)
        .env("HOME", account_home(env, account))
        .env("REAL_HOME", &env.base_home)
        .output()
        .context("failed to run codex probe")?;
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
    .trim()
    .to_string();
    let (status, issues, summary) = classify_probe(&combined, output.status.code().unwrap_or(1));
    row.status = Some(status);
    row.issues = issues;
    row.usable = Some(output.status.success());
    row.exit_code = output.status.code();
    row.duration_sec = Some((started.elapsed().as_secs_f64() * 1000.0).round() / 1000.0);
    row.checked_at = Some(now_iso());
    row.summary = Some(summary);
    Ok(annotate_row(row, env))
}

fn render_rows(rows: &[AccountRow], as_json: bool) -> Result<()> {
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "generated_at": now_iso(),
                "accounts": rows,
            }))?
        );
        return Ok(());
    }
    for row in rows {
        let issues = if row.issues.is_empty() {
            "-".to_string()
        } else {
            row.issues.join(",")
        };
        let stale = if row.stale { " stale" } else { "" };
        println!(
            "{}\t{}{}\t{}\tissues={}\tchecked={}\t{}",
            row.account,
            row.status.clone().unwrap_or_else(|| "-".to_string()),
            stale,
            if row.email.is_empty() {
                "-"
            } else {
                &row.email
            },
            issues,
            row.checked_at.clone().unwrap_or_else(|| "-".to_string()),
            row.summary.clone().unwrap_or_else(|| "-".to_string())
        );
    }
    Ok(())
}

fn warning_messages(row: &AccountRow) -> Vec<String> {
    let mut warnings = Vec::new();
    if matches!(
        row.lineage_risk.as_str(),
        "shared_lineage" | "owner_elsewhere" | "bootstrapped_here"
    ) {
        warnings.push(format!(
            "auth lineage risk for {}: {} (owner={}, current={})",
            row.account, row.lineage_risk, row.owner_machine, row.current_machine
        ));
    }
    if !row.fresh_here {
        warnings.push(format!(
            "{} is not freshly logged in on {}",
            row.account, row.current_machine
        ));
    }
    if let Some(status) = row.status.as_deref() {
        if matches!(
            status,
            "refresh_token_reused" | "usage_limited" | "expired_or_unauthorized"
        ) {
            warnings.push(format!("{} auth health is {}", row.account, status));
        }
        if status == "stale_unknown" {
            warnings.push(format!("{} auth health is unknown/stale", row.account));
        }
    }
    warnings
}

fn hot_accounts(env: &Env) -> Vec<String> {
    load_cache(env)
        .entries
        .into_iter()
        .filter_map(|(account, row)| {
            let row = annotate_row(row, env);
            if row.hot { Some(account) } else { None }
        })
        .collect()
}

fn target_accounts(env: &Env, args: &TargetArgs) -> Result<Vec<String>> {
    if args.hot {
        return Ok(hot_accounts(env));
    }
    if args.all {
        return Ok(list_accounts(env));
    }
    if args.active {
        let active = active_account(env);
        return Ok(if active.is_empty() {
            Vec::new()
        } else {
            vec![active]
        });
    }
    if !args.accounts.is_empty() {
        return args
            .accounts
            .iter()
            .map(|item| resolve_account(env, item))
            .collect();
    }
    let active = active_account(env);
    Ok(if active.is_empty() {
        Vec::new()
    } else {
        vec![active]
    })
}

fn command_probe(env: &Env, args: TargetArgs) -> Result<()> {
    let targets = target_accounts(env, &args)?;
    if targets.is_empty() {
        bail!("codex-auth: no target accounts");
    }
    let mut cache = load_cache(env);
    let mut rows = Vec::new();
    for account in targets {
        let row = if !args.force {
            if let Some(cached) = cache.entries.get(&account).cloned() {
                if cache_entry_is_fresh(env, &cached) {
                    let mut row = annotate_row(cached, env);
                    row.source = Some("cache".to_string());
                    row
                } else {
                    let mut row = run_probe(env, &account)?;
                    row.source = Some("live".to_string());
                    cache.entries.insert(account.clone(), row.clone());
                    row
                }
            } else {
                let mut row = run_probe(env, &account)?;
                row.source = Some("live".to_string());
                cache.entries.insert(account.clone(), row.clone());
                row
            }
        } else {
            let mut row = run_probe(env, &account)?;
            row.source = Some("live".to_string());
            cache.entries.insert(account.clone(), row.clone());
            row
        };
        rows.push(row);
    }
    cache.generated_at = Some(now_iso());
    save_cache(env, &cache)?;
    render_rows(&rows, args.json)
}

fn command_summary(env: &Env, args: TargetArgs) -> Result<()> {
    let targets = target_accounts(env, &args)?;
    if targets.is_empty() {
        bail!("codex-auth: no target accounts");
    }
    let cache = load_cache(env);
    let mut rows = Vec::new();
    for account in targets {
        let mut row = cache
            .entries
            .get(&account)
            .cloned()
            .unwrap_or_else(|| account_record(env, &account));
        row = annotate_row(row, env);
        if row.status.is_none() {
            row.status = Some("stale_unknown".to_string());
        }
        row.stale = !cache_entry_is_fresh(env, &row);
        rows.push(row);
    }
    render_rows(&rows, args.json)
}

fn codex_account_bin() -> PathBuf {
    if let Ok(bin) = std::env::var("CODEX_ACCOUNT_BIN") {
        return PathBuf::from(bin);
    }
    std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(|dir| dir.join("codex-account")))
        .unwrap_or_else(|| PathBuf::from("codex-account"))
}

fn command_mirror_base(env: &Env, account: Option<String>, as_json: bool) -> Result<()> {
    let account = if let Some(account) = account {
        resolve_account(env, &account)?
    } else {
        let active = active_account(env);
        if active.is_empty() {
            bail!("codex-auth: no active account to mirror");
        }
        active
    };
    let src = auth_file(&account_home(env, &account));
    if !src.exists() {
        bail!("codex-auth: missing auth file for {account}");
    }

    let cache = load_cache(env);
    let mut row = cache
        .entries
        .get(&account)
        .cloned()
        .unwrap_or_else(|| account_record(env, &account));
    row = annotate_row(row, env);
    if row.status.is_none() {
        row.status = Some("stale_unknown".to_string());
    }
    for warning in warning_messages(&row) {
        eprintln!("Warning: {warning}");
    }

    let dst = env.global_codex_dir.join("auth.json");
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    let backup = if dst.exists() {
        let backup = env.global_codex_dir.join(format!(
            "auth.json.bak-{}",
            Utc::now().format("%Y%m%d%H%M%S")
        ));
        let backup_bytes = fs::read(&dst)?;
        cdx_wrapper::atomic_write::atomic_write_bytes(&backup, &backup_bytes)?;
        ensure_owner_only_file(&backup)?;
        Some(backup)
    } else {
        None
    };
    let src_bytes = fs::read(&src)?;
    cdx_wrapper::atomic_write::atomic_write_bytes(&dst, &src_bytes)?;
    ensure_owner_only_file(&dst)?;

    let payload = json!({
        "account": account,
        "mirrored_to": dst.display().to_string(),
        "backup": backup.as_ref().map(|value| value.display().to_string()).unwrap_or_default(),
        "mirrored_at": now_iso(),
    });
    if as_json {
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else {
        println!(
            "Mirrored {} -> {}",
            payload["account"], payload["mirrored_to"]
        );
        if let Some(backup) = backup {
            println!("Backup: {}", backup.display());
        }
    }
    Ok(())
}

fn command_hot(env: &Env, as_json: bool) -> Result<()> {
    let rows: Vec<AccountRow> = hot_accounts(env)
        .into_iter()
        .map(|account| {
            load_cache(env)
                .entries
                .get(&account)
                .cloned()
                .unwrap_or_else(|| account_record(env, &account))
        })
        .map(|row| annotate_row(row, env))
        .collect();
    render_rows(&rows, as_json)
}

fn command_owner(env: &Env, account: Option<String>, as_json: bool) -> Result<()> {
    let account = if let Some(account) = account {
        resolve_account(env, &account)?
    } else {
        let active = active_account(env);
        if active.is_empty() {
            bail!("codex-auth: no target account");
        }
        active
    };
    let row = annotate_row(account_record(env, &account), env);
    let payload = json!({
        "account": row.account,
        "owner_machine": row.owner_machine,
        "current_machine": row.current_machine,
        "auth_source": row.auth_source,
        "lineage_risk": row.lineage_risk,
        "fresh_here": row.fresh_here,
        "hot": row.hot,
    });
    if as_json {
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else if let Some(map) = payload.as_object() {
        for (key, value) in map {
            println!(
                "{}: {}",
                key,
                value
                    .as_str()
                    .map(ToString::to_string)
                    .unwrap_or_else(|| value.to_string())
            );
        }
    }
    Ok(())
}

fn command_bootstrap_import(_env: &Env, force: bool, archive: &str) -> Result<()> {
    let mut command = Command::new(codex_account_bin());
    command.arg("import");
    if force {
        command.arg("--force");
    }
    command.arg(archive);
    let output = command
        .output()
        .context("failed to run codex-account import")?;
    print!("{}", String::from_utf8_lossy(&output.stdout));
    eprint!("{}", String::from_utf8_lossy(&output.stderr));
    if !output.status.success() {
        std::process::exit(output.status.code().unwrap_or(1));
    }
    eprintln!(
        "Imported auth is marked as bootstrap_import on this machine. Run cdxlogin on accounts you want truly fresh here."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_row() -> AccountRow {
        AccountRow {
            account: "test-acct".to_string(),
            label: "test".to_string(),
            email: String::new(),
            auth_mode: None,
            last_refresh: None,
            home_dir: String::new(),
            auth_file: String::new(),
            active: false,
            touched: false,
            owner_machine: "unknown".to_string(),
            last_login_machine: String::new(),
            last_login_at: String::new(),
            last_bootstrap_machine: String::new(),
            last_bootstrap_at: String::new(),
            last_used_machine: String::new(),
            last_used_at: String::new(),
            auth_source: "unknown".to_string(),
            auth_lineage_id: String::new(),
            auth_refresh_fingerprint: String::new(),
            auth_access_fingerprint: String::new(),
            current_machine: "my-machine".to_string(),
            hot: false,
            hot_reason: String::new(),
            lineage_risk: String::new(),
            fresh_here: false,
            status: None,
            issues: vec![],
            usable: None,
            exit_code: None,
            duration_sec: None,
            checked_at: None,
            summary: None,
            source: None,
            stale: false,
        }
    }

    // ── normalize_machine ───────────────────────────────────────────

    #[test]
    fn normalize_machine_empty_returns_unknown() {
        assert_eq!(normalize_machine(""), "unknown-machine");
    }

    #[test]
    fn normalize_machine_special_chars_replaced() {
        assert_eq!(normalize_machine("My Host!@#Name"), "my-host-name");
    }

    #[test]
    fn normalize_machine_already_clean() {
        assert_eq!(normalize_machine("clean-host"), "clean-host");
    }

    #[test]
    fn normalize_machine_collapses_double_dashes() {
        assert_eq!(normalize_machine("a--b---c"), "a-b-c");
    }

    #[test]
    fn normalize_machine_trims_whitespace_and_dashes() {
        assert_eq!(normalize_machine("  --host--  "), "host");
    }

    // ── decode_id_token_email ───────────────────────────────────────

    #[test]
    fn decode_id_token_email_valid_jwt() {
        // Build a JWT with email in the payload
        let claims = serde_json::json!({"email": "user@example.com"});
        let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&claims).unwrap());
        let token = format!("header.{encoded}.signature");
        let payload = serde_json::json!({"tokens": {"id_token": token}});
        assert_eq!(decode_id_token_email(&payload), "user@example.com");
    }

    #[test]
    fn decode_id_token_email_malformed_token() {
        let payload = serde_json::json!({"tokens": {"id_token": "not-a-jwt"}});
        assert_eq!(decode_id_token_email(&payload), "");
    }

    #[test]
    fn decode_id_token_email_missing_email_field() {
        let claims = serde_json::json!({"sub": "12345"});
        let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&claims).unwrap());
        let token = format!("header.{encoded}.signature");
        let payload = serde_json::json!({"tokens": {"id_token": token}});
        assert_eq!(decode_id_token_email(&payload), "");
    }

    #[test]
    fn decode_id_token_email_no_tokens_key() {
        let payload = serde_json::json!({});
        assert_eq!(decode_id_token_email(&payload), "");
    }

    // ── classify_probe ──────────────────────────────────────────────

    #[test]
    fn classify_probe_healthy_output() {
        let (status, issues, summary) = classify_probe("hello\ntokens used\n1,234", 0);
        assert_eq!(status, "healthy");
        assert!(issues.is_empty());
        assert_eq!(summary, "hello");
    }

    #[test]
    fn classify_probe_refresh_token_reused() {
        let (status, issues, _) = classify_probe("Error: refresh_token_reused", 1);
        assert_eq!(status, "refresh_token_reused");
        assert!(issues.contains(&"refresh_token_reused".to_string()));
    }

    #[test]
    fn classify_probe_usage_limited() {
        let (status, issues, summary) = classify_probe("usage limit exceeded", 1);
        assert_eq!(status, "usage_limited");
        assert!(issues.contains(&"usage_limited".to_string()));
        assert_eq!(summary, "usage limited");
    }

    #[test]
    fn classify_probe_expired() {
        let (status, issues, summary) = classify_probe("token_expired", 1);
        assert_eq!(status, "expired_or_unauthorized");
        assert!(issues.contains(&"expired_or_unauthorized".to_string()));
        assert_eq!(summary, "expired or unauthorized");
    }

    #[test]
    fn classify_probe_combined_issues() {
        let (status, issues, _) = classify_probe("refresh_token_reused and usage limit", 1);
        assert_eq!(status, "usage_limited");
        assert!(issues.contains(&"refresh_token_reused".to_string()));
        assert!(issues.contains(&"usage_limited".to_string()));
    }

    #[test]
    fn classify_probe_nonzero_exit_no_keywords() {
        let (status, _, _) = classify_probe("something failed", 1);
        assert_eq!(status, "expired_or_unauthorized");
    }

    // ── infer_hot ───────────────────────────────────────────────────

    #[test]
    fn infer_hot_active_account() {
        let mut row = default_row();
        row.active = true;
        let (hot, reason) = infer_hot(&row, 7);
        assert!(hot);
        assert_eq!(reason, "active");
    }

    #[test]
    fn infer_hot_touched_account() {
        let mut row = default_row();
        row.touched = true;
        let (hot, reason) = infer_hot(&row, 7);
        assert!(hot);
        assert_eq!(reason, "touched");
    }

    #[test]
    fn infer_hot_recent_probe() {
        let mut row = default_row();
        row.checked_at = Some(Utc::now().to_rfc3339());
        let (hot, reason) = infer_hot(&row, 7);
        assert!(hot);
        assert_eq!(reason, "recent_probe");
    }

    #[test]
    fn infer_hot_not_hot() {
        let row = default_row();
        let (hot, reason) = infer_hot(&row, 7);
        assert!(!hot);
        assert_eq!(reason, "");
    }

    // ── infer_lineage_risk ──────────────────────────────────────────

    #[test]
    fn infer_lineage_risk_fresh_here() {
        let mut row = default_row();
        row.auth_source = "fresh_login".to_string();
        row.last_login_machine = "my-machine".to_string();
        let (risk, fresh) = infer_lineage_risk(&row);
        assert_eq!(risk, "fresh_here");
        assert!(fresh);
    }

    #[test]
    fn infer_lineage_risk_shared_lineage() {
        let mut row = default_row();
        row.auth_source = "bootstrap_import".to_string();
        row.owner_machine = "other-machine".to_string();
        let (risk, fresh) = infer_lineage_risk(&row);
        assert_eq!(risk, "shared_lineage");
        assert!(!fresh);
    }

    #[test]
    fn infer_lineage_risk_owner_elsewhere() {
        let mut row = default_row();
        row.auth_source = "some_other".to_string();
        row.owner_machine = "other-machine".to_string();
        let (risk, fresh) = infer_lineage_risk(&row);
        assert_eq!(risk, "owner_elsewhere");
        assert!(!fresh);
    }

    #[test]
    fn infer_lineage_risk_bootstrapped() {
        let mut row = default_row();
        row.auth_source = "bootstrap_import".to_string();
        row.owner_machine = "my-machine".to_string();
        let (risk, fresh) = infer_lineage_risk(&row);
        assert_eq!(risk, "bootstrapped_here");
        assert!(!fresh);
    }

    #[test]
    fn infer_lineage_risk_unknown_origin() {
        let row = default_row();
        let (risk, fresh) = infer_lineage_risk(&row);
        assert_eq!(risk, "unknown_origin");
        assert!(!fresh);
    }

    // ── warning_messages ────────────────────────────────────────────

    #[test]
    fn warning_messages_shared_lineage_warns() {
        let mut row = default_row();
        row.lineage_risk = "shared_lineage".to_string();
        let warnings = warning_messages(&row);
        assert!(warnings.iter().any(|w| w.contains("auth lineage risk")));
    }

    #[test]
    fn warning_messages_not_fresh_warns() {
        let row = default_row(); // fresh_here is false by default
        let warnings = warning_messages(&row);
        assert!(warnings.iter().any(|w| w.contains("not freshly logged in")));
    }

    #[test]
    fn warning_messages_unhealthy_status() {
        let mut row = default_row();
        row.fresh_here = true;
        row.status = Some("usage_limited".to_string());
        let warnings = warning_messages(&row);
        assert!(warnings.iter().any(|w| w.contains("usage_limited")));
    }

    #[test]
    fn warning_messages_stale_unknown() {
        let mut row = default_row();
        row.fresh_here = true;
        row.status = Some("stale_unknown".to_string());
        let warnings = warning_messages(&row);
        assert!(warnings.iter().any(|w| w.contains("unknown/stale")));
    }

    #[test]
    fn warning_messages_fresh_healthy_no_risk_has_no_warnings() {
        let mut row = default_row();
        row.fresh_here = true;
        row.lineage_risk = "fresh_here".to_string();
        row.status = Some("healthy".to_string());
        let warnings = warning_messages(&row);
        assert!(warnings.is_empty());
    }

    // ── cache_entry_is_fresh ────────────────────────────────────────

    #[test]
    fn cache_entry_is_fresh_recent_check() {
        let env = Env {
            base_home: PathBuf::from("/tmp"),
            root: PathBuf::from("/tmp"),
            global_codex_dir: PathBuf::from("/tmp"),
            active_account_file: PathBuf::from("/tmp/none"),
            legacy_last_account_file: PathBuf::from("/tmp/none"),
            touched_account_file: PathBuf::from("/tmp/none"),
            cache_file: PathBuf::from("/tmp/none"),
            cache_max_age_seconds: 300,
            hot_window_days: 7,
            probe_workdir: PathBuf::from("/tmp"),
            probe_prompt: String::new(),
        };
        let mut row = default_row();
        row.checked_at = Some(Utc::now().to_rfc3339());
        assert!(cache_entry_is_fresh(&env, &row));
    }

    #[test]
    fn cache_entry_is_fresh_old_check() {
        let env = Env {
            base_home: PathBuf::from("/tmp"),
            root: PathBuf::from("/tmp"),
            global_codex_dir: PathBuf::from("/tmp"),
            active_account_file: PathBuf::from("/tmp/none"),
            legacy_last_account_file: PathBuf::from("/tmp/none"),
            touched_account_file: PathBuf::from("/tmp/none"),
            cache_file: PathBuf::from("/tmp/none"),
            cache_max_age_seconds: 300,
            hot_window_days: 7,
            probe_workdir: PathBuf::from("/tmp"),
            probe_prompt: String::new(),
        };
        let mut row = default_row();
        row.checked_at = Some("2020-01-01T00:00:00Z".to_string());
        assert!(!cache_entry_is_fresh(&env, &row));
    }

    #[test]
    fn cache_entry_is_fresh_no_checked_at() {
        let env = Env {
            base_home: PathBuf::from("/tmp"),
            root: PathBuf::from("/tmp"),
            global_codex_dir: PathBuf::from("/tmp"),
            active_account_file: PathBuf::from("/tmp/none"),
            legacy_last_account_file: PathBuf::from("/tmp/none"),
            touched_account_file: PathBuf::from("/tmp/none"),
            cache_file: PathBuf::from("/tmp/none"),
            cache_max_age_seconds: 300,
            hot_window_days: 7,
            probe_workdir: PathBuf::from("/tmp"),
            probe_prompt: String::new(),
        };
        let row = default_row();
        assert!(!cache_entry_is_fresh(&env, &row));
    }
}
