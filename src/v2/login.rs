use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::process::Stdio;
use std::thread;
use std::time::Duration;
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use chrono::Utc;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::{
    Env,
    accounts::{Account, AccountMetadata, validate_account_key},
    ensure_parent,
    launch::{LaunchLock, activate_account, active_lock_metadata, reconcile_active_account_auth},
    usage::{AppServerUsageReport, run_app_server_usage_for_home},
};
use crate::provider_env::scrub_provider_env;
use crate::{ensure_owner_only_file, resolve_real_codex_bin};

#[derive(Debug, Clone, Default)]
pub struct LoginOptions {
    pub account_label: Option<String>,
    pub replace: bool,
    pub manual_callback: bool,
    pub codex_login_args: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct LoginResult {
    pub account: String,
    pub created: bool,
    pub quarantined: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AuthIdentity {
    email: Option<String>,
    account_id: Option<String>,
    chatgpt_user_id: Option<String>,
    workspace_key: Option<String>,
    workspace_title: Option<String>,
    auth_mode: Option<String>,
    fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LoginPlan {
    plan_type: String,
    lane_key: String,
    email: Option<String>,
}

pub fn run_login(env: &Env, options: LoginOptions) -> Result<LoginResult> {
    fs::create_dir_all(&env.shared_codex_dir)?;
    fs::create_dir_all(&env.accounts_root)?;
    fs::create_dir_all(env.accounts_root.join(".recovered"))?;

    let lock_account = options.account_label.as_deref().unwrap_or("login");
    let _lock = acquire_login_lock(env, lock_account)?;
    reconcile_active_account_auth(env)?;

    let temp_home = create_temp_login_home(env)?;
    let result = run_login_capture(env, &temp_home, &options);
    let cleanup = cleanup_temp_login_home(&temp_home);
    match (result, cleanup) {
        (Ok(result), Ok(())) => Ok(result),
        (Ok(result), Err(err)) => {
            eprintln!(
                "cdxlogin: warning: temp login home was left at {}: {err}",
                temp_home.display()
            );
            Ok(result)
        }
        (Err(err), _) => Err(err),
    }
}

fn acquire_login_lock(env: &Env, account: &str) -> Result<LaunchLock> {
    let started = Instant::now();
    let timeout = Duration::from_secs(90);
    let mut printed_wait = false;
    loop {
        match LaunchLock::acquire(env, account, "cdxlogin") {
            Ok(lock) => return Ok(lock),
            Err(err) => {
                let is_usage_probe = active_lock_metadata(env)
                    .as_ref()
                    .and_then(|metadata| metadata.command.as_deref())
                    .is_some_and(|command| command == "cdxusage");
                if !is_usage_probe || started.elapsed() >= timeout {
                    return Err(err);
                }
                if !printed_wait {
                    eprintln!("cdxlogin: waiting for active usage refresh to finish...");
                    printed_wait = true;
                }
                thread::sleep(Duration::from_secs(1));
            }
        }
    }
}

fn run_login_capture(env: &Env, temp_home: &Path, options: &LoginOptions) -> Result<LoginResult> {
    if options.manual_callback {
        run_manual_callback_login(temp_home)?;
    } else {
        let real_codex = resolve_real_codex_bin()
            .ok_or_else(|| anyhow!("native codex binary not found in PATH"))?;
        let status = login_command(&real_codex, temp_home, &options.codex_login_args)
            .status()
            .with_context(|| format!("failed to run {}", real_codex.display()))?;
        if !status.success() {
            bail!("codex login exited with status {status}");
        }
    }

    let temp_auth = temp_home.join("auth.json");
    if !temp_auth.exists() {
        bail!(
            "Codex did not write auth.json. File auth override may not have been honored, or this Codex version changed auth behavior."
        );
    }
    let auth_bytes = fs::read(&temp_auth)?;
    let auth_json: Value = serde_json::from_slice(&auth_bytes)
        .with_context(|| format!("failed to parse {}", temp_auth.display()))?;
    validate_auth_json(&auth_json)?;
    let mut identity = auth_identity(&auth_json);
    let plan = verify_login_plan(temp_home)?;
    if identity.email.is_none() {
        identity.email = plan.email.clone();
    }
    let label = resolve_account_label(env, options.account_label.as_deref(), &identity, &plan)?;
    let account_root = env.accounts_root.join(&label);
    ensure_account_path_inside_root(&env.accounts_root, &account_root)?;
    let account_auth = account_root.join(".codex").join("auth.json");
    let metadata_file = account_root.join(".codex-account.json");
    let created = !account_auth.exists();

    if account_auth.exists() {
        let existing_bytes = fs::read(&account_auth)?;
        let existing_json: Value = serde_json::from_slice(&existing_bytes)
            .with_context(|| format!("failed to parse {}", account_auth.display()))?;
        let existing_identity = auth_identity(&existing_json);
        let metadata = read_login_metadata(&metadata_file);
        let is_matching_reauth = options.account_label.is_some()
            && auth_expired_reauth_matches(&existing_identity, &identity, &metadata, &plan);
        if !same_login_identity(&existing_identity, &identity)
            && !is_matching_reauth
            && !options.replace
        {
            bail!(
                "account {label} already exists with a different identity; pass --replace to overwrite it, or run cdx login without --account so cdx can derive the correct workspace label"
            );
        }
        backup_existing_auth(&account_auth)?;
    }

    ensure_parent(&account_auth)?;
    crate::atomic_write::atomic_write_bytes(&account_auth, &auth_bytes)?;
    ensure_owner_only_file(&account_auth)?;
    write_metadata(&metadata_file, &label, &identity, Some(&plan))?;

    if plan.lane_key == "free" {
        return Ok(LoginResult {
            account: label,
            created,
            quarantined: Some("free_plan".to_string()),
        });
    }

    let account = Account {
        key: label.clone(),
        root: account_root,
        auth_file: account_auth,
        metadata: AccountMetadata::default(),
    };
    activate_account(env, &account)?;
    Ok(LoginResult {
        account: label,
        created,
        quarantined: None,
    })
}

fn verify_login_plan(temp_home: &Path) -> Result<LoginPlan> {
    let report = run_app_server_usage_for_home(temp_home)
        .context("failed to verify Codex account plan after login")?;
    let plan_type = login_plan_type(&report).ok_or_else(|| {
        anyhow!("Codex account plan was not present in app-server account/rate-limit data")
    })?;
    let lane_key = normalize_plan_lane(&plan_type);
    if lane_key.is_empty() || lane_key == "unknown" {
        bail!("Codex account plan is unknown ({plan_type}); login was not saved");
    }
    Ok(LoginPlan {
        plan_type,
        lane_key,
        email: report
            .account_identity
            .and_then(|identity| identity.email)
            .map(|email| email.trim().to_ascii_lowercase())
            .filter(|email| !email.is_empty()),
    })
}

fn login_plan_type(report: &AppServerUsageReport) -> Option<String> {
    report
        .account_identity
        .as_ref()
        .and_then(|identity| nonempty_string(identity.plan_type.as_deref()))
        .or_else(|| {
            report
                .rate_limits
                .iter()
                .find_map(|limit| nonempty_string(limit.plan_type.as_deref()))
        })
}

fn nonempty_string(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

#[allow(clippy::if_same_then_else)]
fn normalize_plan_lane(value: &str) -> String {
    let raw = value.trim().to_ascii_lowercase();
    if raw.is_empty() {
        "unknown".to_string()
    } else if raw.contains("business") {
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
        raw
    }
}

fn create_temp_login_home(env: &Env) -> Result<PathBuf> {
    let dir = env
        .shared_codex_dir
        .join("tmp")
        .join(format!("cdx-login-{}", Uuid::new_v4()));
    fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(dir)
}

fn cleanup_temp_login_home(path: &Path) -> Result<()> {
    let mut last_error = None;
    for attempt in 0..8 {
        match fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => {
                last_error = Some(err);
                std::thread::sleep(Duration::from_millis(40 * (attempt + 1)));
            }
        }
    }
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => {
            let err = last_error.unwrap_or(err);
            Err(err).with_context(|| format!("failed to remove {}", path.display()))
        }
    }
}

fn login_command(real_codex: &Path, temp_home: &Path, login_args: &[String]) -> Command {
    let mut command = Command::new(real_codex);
    command.env_remove("OPENAI_API_KEY");
    command.env_remove("OPENAI_ORG_ID");
    command.env_remove("OPENAI_PROJECT_ID");
    command.env_remove("CODEX_SQLITE_HOME");
    command.env("CODEX_HOME", temp_home);
    scrub_provider_env(&mut command);
    command
        .arg("-c")
        .arg(r#"cli_auth_credentials_store="file""#)
        .arg("login")
        .args(login_args);
    command
}

fn run_manual_callback_login(temp_home: &Path) -> Result<()> {
    let auth_json = temp_home.join("auth.json");
    let prepared = manual_callback_prepare()?;
    let auth_url = prepared
        .get("auth_url")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("manual callback prepare did not return auth_url"))?;
    let state = prepared
        .get("state")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("manual callback prepare did not return state"))?;
    let code_verifier = prepared
        .get("code_verifier")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("manual callback prepare did not return code_verifier"))?;

    println!("Starting Codex browser authentication in manual callback mode.");
    println!("Open this URL to authenticate:\n\n{auth_url}\n");
    println!("If your browser does not open automatically, copy the URL above.");
    println!("After login, paste the full callback URL here.");
    open_browser_url(auth_url);

    loop {
        eprint!("Paste the Codex callback URL (blank to cancel): ");
        use std::io::Write as _;
        std::io::stderr().flush()?;
        let mut callback_url = String::new();
        if std::io::stdin().read_line(&mut callback_url)? == 0 {
            bail!("login cancelled");
        }
        let callback_url = callback_url.trim();
        if callback_url.is_empty() {
            bail!("login cancelled");
        }
        match manual_callback_exchange(callback_url, state, code_verifier, &auth_json) {
            Ok(()) => return Ok(()),
            Err(err) => {
                eprintln!(
                    "That callback did not work: {err}. Double-check that you copied the full URL after login and try again."
                );
            }
        }
    }
}

fn manual_callback_prepare() -> Result<Value> {
    let output = manual_python_command()
        .arg("-c")
        .arg(MANUAL_CALLBACK_PREPARE_PY)
        .output()
        .context("failed to start python3 for manual callback prepare")?;
    if !output.status.success() {
        bail!(
            "manual callback prepare failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    serde_json::from_slice(&output.stdout).context("failed to parse manual callback prepare output")
}

fn manual_callback_exchange(
    callback_url: &str,
    expected_state: &str,
    code_verifier: &str,
    out_path: &Path,
) -> Result<()> {
    let output = manual_python_command()
        .arg("-c")
        .arg(MANUAL_CALLBACK_EXCHANGE_PY)
        .arg(callback_url)
        .arg(expected_state)
        .arg(code_verifier)
        .arg(out_path)
        .output()
        .context("failed to start python3 for manual callback exchange")?;
    if !output.status.success() {
        bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(())
}

fn manual_python_command() -> Command {
    let mut command = Command::new("python3");
    command
        .env(
            "CODEX_OAUTH_CLIENT_ID",
            env_default("CODEX_OAUTH_CLIENT_ID", "app_EMoamEEZ73f0CkXaXp7hrann"),
        )
        .env(
            "CODEX_OAUTH_AUTH_URL",
            env_default(
                "CODEX_OAUTH_AUTH_URL",
                "https://auth.openai.com/oauth/authorize",
            ),
        )
        .env(
            "CODEX_OAUTH_TOKEN_URL",
            env_default(
                "CODEX_OAUTH_TOKEN_URL",
                "https://auth.openai.com/oauth/token",
            ),
        )
        .env(
            "CODEX_OAUTH_REDIRECT_URI",
            env_default(
                "CODEX_OAUTH_REDIRECT_URI",
                "http://localhost:1455/auth/callback",
            ),
        )
        .env(
            "CODEX_OAUTH_SCOPE",
            env_default(
                "CODEX_OAUTH_SCOPE",
                "openid profile email offline_access api.connectors.read api.connectors.invoke",
            ),
        )
        .env(
            "CODEX_OAUTH_ORIGINATOR",
            env_default("CODEX_OAUTH_ORIGINATOR", "codex_cli_rs"),
        )
        .stdin(Stdio::null());
    command
}

fn env_default(key: &str, default: &str) -> String {
    std::env::var(key)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn open_browser_url(url: &str) {
    if std::env::var_os("CDX_NO_BROWSER").is_some() {
        return;
    }
    let commands: &[(&str, &[&str])] = if cfg!(target_os = "macos") {
        &[("open", &[url])]
    } else if cfg!(target_os = "windows") {
        &[("rundll32", &["url.dll,FileProtocolHandler", url])]
    } else {
        &[("xdg-open", &[url])]
    };
    for (program, args) in commands {
        if Command::new(program)
            .args(*args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
        {
            return;
        }
    }
}

const MANUAL_CALLBACK_PREPARE_PY: &str = r#"
import base64
import hashlib
import json
import os
import secrets
import urllib.parse

client_id = os.environ["CODEX_OAUTH_CLIENT_ID"].strip()
auth_url = os.environ["CODEX_OAUTH_AUTH_URL"].strip()
redirect_uri = os.environ["CODEX_OAUTH_REDIRECT_URI"].strip()
scope = os.environ["CODEX_OAUTH_SCOPE"].strip()
originator = os.environ["CODEX_OAUTH_ORIGINATOR"].strip()

verifier = base64.urlsafe_b64encode(secrets.token_bytes(48)).decode().rstrip("=")
challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).decode().rstrip("=")
state = secrets.token_urlsafe(32)

params = {
    "response_type": "code",
    "client_id": client_id,
    "redirect_uri": redirect_uri,
    "scope": scope,
    "code_challenge": challenge,
    "code_challenge_method": "S256",
    "id_token_add_organizations": "true",
    "codex_cli_simplified_flow": "true",
    "state": state,
    "originator": originator,
}

print(json.dumps({
    "auth_url": auth_url + "?" + urllib.parse.urlencode(params),
    "state": state,
    "code_verifier": verifier,
}))
"#;

const MANUAL_CALLBACK_EXCHANGE_PY: &str = r#"
import base64
import json
import os
import pathlib
import sys
import urllib.parse
import urllib.request
from datetime import datetime, timezone

callback_url = sys.argv[1].strip()
expected_state = sys.argv[2].strip()
code_verifier = sys.argv[3].strip()
out_path = pathlib.Path(sys.argv[4])

if not callback_url:
    raise SystemExit("empty callback URL")

parsed = urllib.parse.urlparse(callback_url)
query = urllib.parse.parse_qs(parsed.query)
error = (query.get("error") or [""])[0].strip()
if error:
    description = (query.get("error_description") or [""])[0].strip()
    raise SystemExit(description or error)

state = (query.get("state") or [""])[0].strip()
if not state or state != expected_state:
    raise SystemExit("state mismatch")

code = (query.get("code") or [""])[0].strip()
if not code:
    raise SystemExit("callback URL missing authorization code")

token_url = os.environ["CODEX_OAUTH_TOKEN_URL"].strip()
client_id = os.environ["CODEX_OAUTH_CLIENT_ID"].strip()
redirect_uri = os.environ["CODEX_OAUTH_REDIRECT_URI"].strip()

data = urllib.parse.urlencode({
    "grant_type": "authorization_code",
    "client_id": client_id,
    "code": code,
    "redirect_uri": redirect_uri,
    "code_verifier": code_verifier,
}).encode()

req = urllib.request.Request(
    token_url,
    data=data,
    headers={
        "Content-Type": "application/x-www-form-urlencoded",
        "Accept": "application/json",
    },
    method="POST",
)

try:
    with urllib.request.urlopen(req, timeout=60) as resp:
        body = resp.read()
except urllib.error.HTTPError as exc:
    body = exc.read().decode("utf-8", "replace").strip()
    raise SystemExit(f"token exchange failed with status {exc.code}: {body or 'empty response body'}")

payload = json.loads(body.decode("utf-8"))
id_token = str(payload.get("id_token") or "").strip()
access_token = str(payload.get("access_token") or "").strip()
refresh_token = str(payload.get("refresh_token") or "").strip()
if not access_token or not refresh_token or not id_token:
    raise SystemExit("token exchange response missing required fields")

parts = id_token.split(".")
account_id = ""
if len(parts) >= 2:
    body = parts[1] + "=" * (-len(parts[1]) % 4)
    claims = json.loads(base64.urlsafe_b64decode(body))
    auth_claims = claims.get("https://api.openai.com/auth") or {}
    account_id = str(
        auth_claims.get("chatgpt_account_id")
        or auth_claims.get("account_id")
        or ""
    ).strip()

auth_payload = {
    "OPENAI_API_KEY": None,
    "auth_mode": "chatgpt",
    "last_refresh": datetime.now(timezone.utc).replace(microsecond=0).isoformat().replace("+00:00", "Z"),
    "tokens": {
        "access_token": access_token,
        "refresh_token": refresh_token,
        "id_token": id_token,
        "account_id": account_id,
    },
}

out_path.parent.mkdir(parents=True, exist_ok=True)
tmp_path = out_path.with_suffix(".tmp")
tmp_path.write_text(json.dumps(auth_payload, indent=2) + "\n")
try:
    os.chmod(tmp_path, 0o600)
except OSError:
    pass
tmp_path.replace(out_path)
try:
    os.chmod(out_path, 0o600)
except OSError:
    pass
"#;

fn validate_auth_json(auth: &Value) -> Result<()> {
    let mode = auth
        .get("auth_mode")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let has_api_key = auth
        .get("OPENAI_API_KEY")
        .and_then(Value::as_str)
        .is_some_and(|value| !value.trim().is_empty());
    let has_tokens = auth.get("tokens").is_some_and(|tokens| !tokens.is_null());
    match mode {
        "apikey" if has_api_key => Ok(()),
        "chatgpt" if has_tokens => Ok(()),
        "" if has_api_key || has_tokens => Ok(()),
        _ => bail!("login auth.json is missing usable ChatGPT tokens or API key auth"),
    }
}

fn auth_identity(auth: &Value) -> AuthIdentity {
    let agent_identity = auth.get("agent_identity").and_then(Value::as_object);
    let mut email = agent_identity
        .and_then(|identity| identity.get("email"))
        .and_then(Value::as_str)
        .map(normalize_email);
    let mut account_id = agent_identity
        .and_then(|identity| identity.get("account_id"))
        .and_then(Value::as_str)
        .map(normalize_identity_part);
    let mut chatgpt_user_id = agent_identity
        .and_then(|identity| identity.get("chatgpt_user_id"))
        .and_then(Value::as_str)
        .map(normalize_identity_part);
    let mut workspace = agent_identity
        .map(workspace_hint_from_agent_identity)
        .unwrap_or_default();

    if email.as_deref().unwrap_or_default().is_empty()
        || account_id.as_deref().unwrap_or_default().is_empty()
        || chatgpt_user_id.as_deref().unwrap_or_default().is_empty()
        || workspace.key.is_empty()
    {
        if let Some(claims) = id_token_claims(auth) {
            if email.as_deref().unwrap_or_default().is_empty() {
                email = claims
                    .get("email")
                    .and_then(Value::as_str)
                    .map(normalize_email);
            }
            if let Some(auth_claims) = claims
                .get("https://api.openai.com/auth")
                .and_then(Value::as_object)
            {
                if account_id.as_deref().unwrap_or_default().is_empty() {
                    account_id = auth_claims
                        .get("chatgpt_account_id")
                        .or_else(|| auth_claims.get("account_id"))
                        .and_then(Value::as_str)
                        .map(normalize_identity_part);
                }
                if chatgpt_user_id.as_deref().unwrap_or_default().is_empty() {
                    chatgpt_user_id = auth_claims
                        .get("chatgpt_user_id")
                        .or_else(|| auth_claims.get("chatgpt_account_user_id"))
                        .or_else(|| auth_claims.get("user_id"))
                        .and_then(Value::as_str)
                        .map(normalize_identity_part);
                }
                if workspace.key.is_empty() {
                    workspace = workspace_hint_from_auth_claims(auth_claims);
                }
            }
        }
    }

    AuthIdentity {
        email: empty_to_none(email),
        account_id: empty_to_none(account_id),
        chatgpt_user_id: empty_to_none(chatgpt_user_id),
        workspace_key: empty_to_none(Some(workspace.key)),
        workspace_title: empty_to_none(Some(workspace.title)),
        auth_mode: auth
            .get("auth_mode")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned),
        fingerprint: auth_fingerprint(auth),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct WorkspaceHint {
    key: String,
    title: String,
}

fn workspace_hint_from_auth_claims(auth_claims: &Map<String, Value>) -> WorkspaceHint {
    let Some(orgs) = auth_claims.get("organizations").and_then(Value::as_array) else {
        return WorkspaceHint::default();
    };
    let selected = orgs
        .iter()
        .find(|org| org.get("is_default").and_then(Value::as_bool) == Some(true))
        .or_else(|| orgs.first());
    let Some(selected) = selected else {
        return WorkspaceHint::default();
    };
    let id = selected
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    let title = selected
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    WorkspaceHint {
        key: workspace_key_from_parts(id, title),
        title: title.to_string(),
    }
}

fn workspace_hint_from_agent_identity(agent_identity: &Map<String, Value>) -> WorkspaceHint {
    let key = agent_identity
        .get("workspace_key")
        .or_else(|| agent_identity.get("workspace_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    let title = agent_identity
        .get("workspace_title")
        .or_else(|| agent_identity.get("workspace_name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    WorkspaceHint {
        key: if key.starts_with("org:") || key.starts_with("org-title:") {
            key.to_string()
        } else {
            workspace_key_from_parts(key, title)
        },
        title: title.to_string(),
    }
}

fn workspace_key_from_parts(id: &str, title: &str) -> String {
    let id = id.trim();
    let title = title.trim();
    if !id.is_empty() {
        format!("org:{id}")
    } else if !title.is_empty() {
        format!("org-title:{}", title.to_ascii_lowercase())
    } else {
        String::new()
    }
}

fn id_token_claims(auth: &Value) -> Option<Value> {
    let token = auth
        .get("tokens")
        .and_then(|tokens| tokens.get("id_token"))
        .and_then(Value::as_str)?;
    let payload = token.split('.').nth(1)?;
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.as_bytes())
        .or_else(|_| {
            let mut padded = payload.to_string();
            while padded.len() % 4 != 0 {
                padded.push('=');
            }
            base64::engine::general_purpose::URL_SAFE.decode(padded.as_bytes())
        })
        .ok()?;
    serde_json::from_slice(&decoded).ok()
}

fn auth_fingerprint(auth: &Value) -> String {
    let raw = serde_json::to_vec(auth).unwrap_or_default();
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in raw {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("fnv64:{hash:016x}")
}

fn same_login_identity(left: &AuthIdentity, right: &AuthIdentity) -> bool {
    if let (Some(left_workspace), Some(right_workspace)) =
        (&left.workspace_key, &right.workspace_key)
        && left_workspace != right_workspace
    {
        return false;
    }
    if let (Some(left_account), Some(right_account)) = (&left.account_id, &right.account_id)
        && left_account != right_account
    {
        return false;
    }
    for (left_value, right_value) in [
        (&left.chatgpt_user_id, &right.chatgpt_user_id),
        (&left.email, &right.email),
        (&left.account_id, &right.account_id),
    ] {
        if left_value.is_some() || right_value.is_some() {
            return left_value == right_value;
        }
    }
    left.fingerprint == right.fingerprint
}

fn auth_expired_reauth_matches(
    existing: &AuthIdentity,
    fresh: &AuthIdentity,
    metadata: &AccountMetadata,
    plan: &LoginPlan,
) -> bool {
    if metadata.quarantine_reason != "auth_expired" {
        return false;
    }
    let existing_email = existing
        .email
        .as_deref()
        .filter(|value| !value.is_empty())
        .unwrap_or(&metadata.email);
    let fresh_email = fresh
        .email
        .as_deref()
        .or(plan.email.as_deref())
        .unwrap_or_default();
    if existing_email.is_empty() || !existing_email.eq_ignore_ascii_case(fresh_email) {
        return false;
    }
    if plan.lane_key != "free"
        && !metadata.lane_key.is_empty()
        && metadata.lane_key != plan.lane_key
    {
        return false;
    }
    if let (Some(left_user), Some(right_user)) = (&existing.chatgpt_user_id, &fresh.chatgpt_user_id)
        && left_user != right_user
    {
        return false;
    }
    let existing_workspace = existing
        .workspace_key
        .as_deref()
        .filter(|value| !value.is_empty())
        .unwrap_or(&metadata.workspace_key);
    let fresh_workspace = fresh.workspace_key.as_deref().unwrap_or_default();
    if !existing_workspace.is_empty()
        && !fresh_workspace.is_empty()
        && existing_workspace != fresh_workspace
    {
        return false;
    }
    true
}

fn read_login_metadata(path: &Path) -> AccountMetadata {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<AccountMetadata>(&text).ok())
        .unwrap_or_default()
}

fn resolve_account_label(
    env: &Env,
    requested: Option<&str>,
    identity: &AuthIdentity,
    plan: &LoginPlan,
) -> Result<String> {
    let base = resolve_label(requested, identity)?;
    if requested.is_some() {
        return Ok(base);
    }
    let existing_auth = env
        .accounts_root
        .join(&base)
        .join(".codex")
        .join("auth.json");
    if !existing_auth.exists() {
        return Ok(base);
    }
    let existing_identity = fs::read(&existing_auth)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .map(|auth| auth_identity(&auth));
    if existing_identity
        .as_ref()
        .is_some_and(|existing| same_login_identity(existing, identity))
    {
        return Ok(base);
    }
    unique_collision_label(env, &base, identity, plan)
}

fn resolve_label(requested: Option<&str>, identity: &AuthIdentity) -> Result<String> {
    if let Some(requested) = requested {
        let label = requested.trim().to_string();
        validate_strict_label(&label)?;
        return Ok(label);
    }
    let raw = identity
        .email
        .as_deref()
        .and_then(|email| email.split('@').next())
        .map(ToOwned::to_owned)
        .or_else(|| identity.account_id.as_deref().map(suffix_label))
        .or_else(|| identity.chatgpt_user_id.as_deref().map(suffix_label))
        .unwrap_or_else(|| format!("account-{}", identity.fingerprint_suffix()));
    let label = normalize_label(&raw);
    validate_strict_label(&label)?;
    Ok(label)
}

fn unique_collision_label(
    env: &Env,
    base: &str,
    identity: &AuthIdentity,
    plan: &LoginPlan,
) -> Result<String> {
    let mut suffix_parts = Vec::new();
    if !plan.lane_key.trim().is_empty() {
        suffix_parts.push(plan.lane_key.trim().to_string());
    }
    if let Some(workspace_suffix) = workspace_label_suffix(identity) {
        suffix_parts.push(workspace_suffix);
    }
    if suffix_parts.is_empty() {
        suffix_parts.push(identity.identity_suffix());
    }
    let candidate = scoped_label(base, &suffix_parts.join("-"));
    if label_available_for_identity(env, &candidate, identity) {
        return Ok(candidate);
    }
    let fallback = scoped_label(base, &identity.identity_suffix());
    if label_available_for_identity(env, &fallback, identity) {
        return Ok(fallback);
    }
    for index in 2..100 {
        let numbered = scoped_label(base, &format!("{}-{index}", identity.identity_suffix()));
        if label_available_for_identity(env, &numbered, identity) {
            return Ok(numbered);
        }
    }
    bail!("could not derive a unique account label for {base}")
}

fn scoped_label(base: &str, suffix: &str) -> String {
    let suffix = normalize_label(suffix);
    let max_base_len = 64usize.saturating_sub(2 + suffix.len()).max(1);
    let trimmed_base = base
        .chars()
        .take(max_base_len)
        .collect::<String>()
        .trim_matches(&['-', '.', '_'][..])
        .to_string();
    normalize_label(&format!("{trimmed_base}--{suffix}"))
}

fn label_available_for_identity(env: &Env, label: &str, identity: &AuthIdentity) -> bool {
    if validate_strict_label(label).is_err() {
        return false;
    }
    let auth_path = env
        .accounts_root
        .join(label)
        .join(".codex")
        .join("auth.json");
    if !auth_path.exists() {
        return true;
    }
    fs::read(auth_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .map(|auth| same_login_identity(&auth_identity(&auth), identity))
        .unwrap_or(false)
}

fn workspace_label_suffix(identity: &AuthIdentity) -> Option<String> {
    let workspace_key = identity.workspace_key.as_deref()?.trim();
    if workspace_key.is_empty() {
        return None;
    }
    let title = identity
        .workspace_title
        .as_deref()
        .map(normalize_label)
        .filter(|value| !value.is_empty());
    let id_suffix = workspace_key
        .strip_prefix("org:")
        .unwrap_or(workspace_key)
        .chars()
        .rev()
        .take(6)
        .collect::<String>()
        .chars()
        .rev()
        .collect::<String>();
    let id_suffix = normalize_label(&id_suffix);
    match (title, id_suffix.is_empty()) {
        (Some(title), false) => Some(format!("{title}-org-{id_suffix}")),
        (Some(title), true) => Some(title),
        (None, false) => Some(format!("org-{id_suffix}")),
        (None, true) => None,
    }
}

fn suffix_label(value: &str) -> String {
    let suffix = value
        .chars()
        .rev()
        .take(8)
        .collect::<String>()
        .chars()
        .rev()
        .collect::<String>();
    format!("account-{suffix}")
}

fn normalize_label(value: &str) -> String {
    let mut out = String::new();
    let mut last_was_separator = false;
    for ch in value.trim().to_ascii_lowercase().chars() {
        let mapped = if ch.is_ascii_alphanumeric() { ch } else { '-' };
        if mapped == '-' {
            if !last_was_separator {
                out.push(mapped);
            }
            last_was_separator = true;
        } else {
            out.push(mapped);
            last_was_separator = false;
        }
    }
    out.trim_matches(&['-', '.', '_'][..])
        .chars()
        .take(64)
        .collect()
}

fn validate_strict_label(label: &str) -> Result<()> {
    if label.is_empty()
        || label == "."
        || label == ".."
        || label.starts_with('.')
        || label.contains('/')
        || label.contains('\\')
        || label.chars().any(char::is_control)
        || label.len() > 64
        || !label
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_alphanumeric())
        || !label
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    {
        bail!("invalid account label: {label}");
    }
    validate_account_key(label)?;
    Ok(())
}

fn ensure_account_path_inside_root(root: &Path, account_root: &Path) -> Result<()> {
    let root = root
        .canonicalize()
        .or_else(|_| {
            fs::create_dir_all(root)?;
            root.canonicalize()
        })
        .with_context(|| format!("failed to canonicalize {}", root.display()))?;
    if let Some(parent) = account_root.parent() {
        fs::create_dir_all(parent)?;
    }
    let candidate_parent = account_root
        .parent()
        .ok_or_else(|| anyhow!("account path has no parent: {}", account_root.display()))?
        .canonicalize()?;
    if candidate_parent != root {
        bail!(
            "account path escapes account root: {}",
            account_root.display()
        );
    }
    Ok(())
}

fn backup_existing_auth(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    let backup = path.with_file_name(format!("auth.json.bak-{stamp}"));
    fs::copy(path, backup)?;
    Ok(())
}

fn write_metadata(
    path: &Path,
    label: &str,
    identity: &AuthIdentity,
    plan: Option<&LoginPlan>,
) -> Result<()> {
    let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let mut object = Map::new();
    object.insert("schema_version".to_string(), json!(1));
    object.insert("label".to_string(), json!(label));
    object.insert("created_at".to_string(), json!(now));
    object.insert("updated_at".to_string(), json!(now));
    object.insert(
        "email".to_string(),
        json!(identity.email.clone().unwrap_or_default()),
    );
    object.insert(
        "account_id".to_string(),
        json!(identity.account_id.clone().unwrap_or_default()),
    );
    object.insert("identity_key".to_string(), json!(identity_key(identity)));
    object.insert(
        "chatgpt_user_id".to_string(),
        json!(identity.chatgpt_user_id.clone().unwrap_or_default()),
    );
    object.insert(
        "workspace_key".to_string(),
        json!(identity.workspace_key.clone().unwrap_or_default()),
    );
    object.insert(
        "workspace_title".to_string(),
        json!(identity.workspace_title.clone().unwrap_or_default()),
    );
    object.insert(
        "auth_mode".to_string(),
        json!(identity.auth_mode.clone().unwrap_or_default()),
    );
    object.insert("auth_fingerprint".to_string(), json!(identity.fingerprint));
    object.insert("auth_source".to_string(), json!("fresh_login"));
    object.insert("last_login_at".to_string(), json!(now));
    object.insert("last_login_machine".to_string(), json!(current_machine()));
    if let Some(plan) = plan {
        object.insert("plan_type".to_string(), json!(plan.plan_type));
        object.insert("last_known_plan_type".to_string(), json!(plan.plan_type));
        object.insert("lane_key".to_string(), json!(plan.lane_key));
        object.insert("lane_last_confirmed_at".to_string(), json!(now));
        object.insert("last_plan_seen_at".to_string(), json!(now));
        if plan.lane_key == "free" {
            object.insert("quarantine_reason".to_string(), json!("free_plan"));
            object.insert("route_blocked_reason".to_string(), json!("free_plan"));
            object.insert("quarantined_at".to_string(), json!(now));
        }
    }
    ensure_parent(path)?;
    crate::atomic_write::atomic_write_bytes(
        path,
        format!(
            "{}\n",
            serde_json::to_string_pretty(&Value::Object(object))?
        )
        .as_bytes(),
    )?;
    Ok(())
}

fn current_machine() -> String {
    std::env::var("CDX_MACHINE_ID")
        .ok()
        .or_else(|| {
            hostname::get()
                .ok()
                .and_then(|name| name.into_string().ok())
        })
        .unwrap_or_else(|| "unknown-machine".to_string())
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

fn normalize_email(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

fn normalize_identity_part(value: &str) -> String {
    value.trim().to_string()
}

fn empty_to_none(value: Option<String>) -> Option<String> {
    value.and_then(|value| if value.is_empty() { None } else { Some(value) })
}

impl AuthIdentity {
    fn fingerprint_suffix(&self) -> String {
        self.fingerprint
            .chars()
            .rev()
            .take(8)
            .collect::<String>()
            .chars()
            .rev()
            .collect()
    }

    fn identity_suffix(&self) -> String {
        self.account_id
            .as_deref()
            .map(suffix_label)
            .or_else(|| self.chatgpt_user_id.as_deref().map(suffix_label))
            .unwrap_or_else(|| format!("account-{}", self.fingerprint_suffix()))
    }
}

fn identity_key(identity: &AuthIdentity) -> String {
    identity
        .account_id
        .as_deref()
        .map(|value| format!("account:{value}"))
        .or_else(|| {
            identity
                .chatgpt_user_id
                .as_deref()
                .map(|value| format!("user:{value}"))
        })
        .or_else(|| {
            identity
                .email
                .as_deref()
                .map(|value| format!("email:{value}"))
        })
        .unwrap_or_else(|| format!("auth:{}", identity.fingerprint_suffix()))
}

#[cfg(test)]
#[path = "login_tests.rs"]
mod login_tests;
