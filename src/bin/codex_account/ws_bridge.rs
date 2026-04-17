use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, ToSocketAddrs};
use std::path::PathBuf;
use std::process::{ChildStdin, ExitCode, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;

use anyhow::{Context, Result, anyhow, bail};
use cdx_wrapper::app_server::{
    AppServerInstanceLedger, instance_path, now_rfc3339, write_instance,
};
use serde_json::{Value, json};
use tungstenite::accept_hdr;
use tungstenite::handshake::server::{ErrorResponse, Request as WsRequest, Response as WsResponse};
use tungstenite::http::{HeaderValue, StatusCode};
use tungstenite::{Error as WsError, Message as WsMessage};

use super::Env;
use super::env_command::codex_env_command;
use super::exit_code;

#[derive(Clone, Debug)]
pub(crate) enum AppServerWsAuth {
    CapabilityToken { token: String },
}

#[derive(Clone, Debug)]
pub(crate) struct AppServerWsBridgeConfig {
    pub(crate) listen_url: String,
    pub(crate) bind_target: String,
    pub(crate) auth: AppServerWsAuth,
}

pub(super) fn run_app_server_command(
    env: &Env,
    account: &str,
    remember_active: bool,
    args: &[OsString],
) -> Result<ExitCode> {
    super::launch::prepare_account_launch(env, account, remember_active)?;
    let probe = super::refresh_app_server_probe(env, account).ok();
    let ws_bridge = app_server_ws_bridge_config(args)?;
    let transport = if ws_bridge.is_some() {
        "ws".to_string()
    } else {
        super::app_server_transport(args)
    };
    let listen_url = super::app_server_listen_url(args);
    let instance_id = format!(
        "{}-{}",
        account,
        chrono::Utc::now().format("%Y%m%dT%H%M%SZ")
    );
    let ledger = Arc::new(Mutex::new(super::initial_instance_ledger(
        env,
        account,
        &instance_id,
        &transport,
        listen_url.clone(),
        probe.as_ref(),
    )?));
    if ws_bridge.is_some() {
        let mut guard = ledger.lock().expect("app-server ledger lock poisoned");
        guard.pid = Some(std::process::id());
        guard.coverage = "listener".to_string();
        guard.updated_at = now_rfc3339();
    }
    super::persist_instance_ledger(env, &ledger)?;

    let code = if let Some(ws_bridge) = ws_bridge.as_ref() {
        run_websocket_app_server(env, account, args, &ledger, ws_bridge)?
    } else if transport == "stdio" {
        run_stdio_app_server(env, account, args, &ledger)?
    } else {
        run_passthrough_app_server(env, account, args, &ledger)?
    };

    {
        let mut guard = ledger.lock().expect("app-server ledger lock poisoned");
        guard.updated_at = now_rfc3339();
        guard.exited_at = Some(now_rfc3339());
    }
    super::persist_instance_ledger(env, &ledger)?;
    super::launch::finish_account_launch(env, account)?;
    let _ = super::refresh_app_server_probe(env, account);
    Ok(code)
}

pub(super) fn run_websocket_app_server(
    env: &Env,
    account: &str,
    args: &[OsString],
    parent_ledger: &Arc<Mutex<AppServerInstanceLedger>>,
    config: &AppServerWsBridgeConfig,
) -> Result<ExitCode> {
    let listener = TcpListener::bind(&config.bind_target)
        .with_context(|| format!("failed to bind websocket listener at {}", config.listen_url))?;
    let listener_instance_id = parent_ledger
        .lock()
        .expect("app-server ledger lock poisoned")
        .instance_id
        .clone();
    let connection_counter = AtomicU64::new(1);

    loop {
        let (stream, _) = listener.accept()?;
        let connection_id = connection_counter.fetch_add(1, Ordering::Relaxed);
        let connection_instance_id = format!("{listener_instance_id}-conn-{connection_id}");
        let connection_ledger = Arc::new(Mutex::new(super::initial_instance_ledger(
            env,
            account,
            &connection_instance_id,
            "ws",
            Some(config.listen_url.clone()),
            None,
        )?));
        {
            let mut guard = connection_ledger
                .lock()
                .expect("app-server ledger lock poisoned");
            guard.coverage = "telemetry".to_string();
        }
        super::persist_instance_ledger(env, &connection_ledger)?;

        let env_for_client = env.clone();
        let account_for_client = account.to_string();
        let args_for_client = args.to_vec();
        let config_for_client = config.clone();
        let ledger_for_client = Arc::clone(&connection_ledger);
        thread::spawn(move || {
            let result = handle_websocket_connection(
                &env_for_client,
                &account_for_client,
                &args_for_client,
                &config_for_client,
                &ledger_for_client,
                stream,
            );
            let mut guard = ledger_for_client
                .lock()
                .expect("app-server ledger lock poisoned");
            guard.updated_at = now_rfc3339();
            guard.exited_at = Some(now_rfc3339());
            if let Err(err) = result {
                guard.coverage = "err".to_string();
                let _ = err;
            }
            drop(guard);
            let _ = super::persist_instance_ledger(&env_for_client, &ledger_for_client);
        });
    }
}

pub(super) fn run_stdio_app_server(
    env: &Env,
    account: &str,
    args: &[OsString],
    ledger: &Arc<Mutex<AppServerInstanceLedger>>,
) -> Result<ExitCode> {
    let mut child = codex_env_command(env, account)?
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to start codex app-server for {account}"))?;

    {
        let mut guard = ledger.lock().expect("app-server ledger lock poisoned");
        guard.pid = Some(child.id());
        guard.updated_at = now_rfc3339();
    }
    super::persist_instance_ledger(env, ledger)?;

    let mut child_stdin = child
        .stdin
        .take()
        .ok_or_else(|| anyhow!("missing child stdin"))?;
    let child_stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow!("missing child stdout"))?;
    let child_stderr = child
        .stderr
        .take()
        .ok_or_else(|| anyhow!("missing child stderr"))?;
    let ledger_for_stdout = Arc::clone(ledger);
    let base_home = env.base_home.clone();

    let stdout_thread = thread::spawn(move || -> Result<()> {
        let mut reader = BufReader::new(child_stdout);
        let mut line = String::new();
        let stdout = std::io::stdout();
        let mut handle = stdout.lock();
        loop {
            line.clear();
            let read = reader.read_line(&mut line)?;
            if read == 0 {
                break;
            }
            if let Ok(message) = serde_json::from_str::<Value>(line.trim_end()) {
                super::update_ledger_from_server_message(&ledger_for_stdout, &message);
                let path = instance_path(
                    &base_home,
                    &ledger_for_stdout
                        .lock()
                        .expect("app-server ledger lock poisoned")
                        .instance_id,
                );
                let snapshot = ledger_for_stdout
                    .lock()
                    .expect("app-server ledger lock poisoned")
                    .clone();
                let _ = write_instance(&path, &snapshot);
            }
            handle.write_all(line.as_bytes())?;
            handle.flush()?;
        }
        Ok(())
    });

    let stderr_thread = thread::spawn(move || -> Result<()> {
        let mut reader = BufReader::new(child_stderr);
        let mut line = String::new();
        let stderr = std::io::stderr();
        let mut handle = stderr.lock();
        loop {
            line.clear();
            let read = reader.read_line(&mut line)?;
            if read == 0 {
                break;
            }
            handle.write_all(line.as_bytes())?;
            handle.flush()?;
        }
        Ok(())
    });

    let stdin_result = std::io::copy(&mut std::io::stdin().lock(), &mut child_stdin);
    drop(child_stdin);
    let status = child.wait()?;
    let _ = stdin_result;
    let _ = stdout_thread.join();
    let _ = stderr_thread.join();
    Ok(exit_code(status.code()))
}

pub(super) fn run_passthrough_app_server(
    env: &Env,
    account: &str,
    args: &[OsString],
    ledger: &Arc<Mutex<AppServerInstanceLedger>>,
) -> Result<ExitCode> {
    {
        let mut guard = ledger.lock().expect("app-server ledger lock poisoned");
        guard.coverage = "launch-only".to_string();
    }
    super::persist_instance_ledger(env, ledger)?;
    let status = codex_env_command(env, account)?.args(args).status()?;
    Ok(exit_code(status.code()))
}

#[allow(clippy::result_large_err)]
fn handle_websocket_connection(
    env: &Env,
    account: &str,
    args: &[OsString],
    config: &AppServerWsBridgeConfig,
    ledger: &Arc<Mutex<AppServerInstanceLedger>>,
    stream: std::net::TcpStream,
) -> Result<()> {
    let mut websocket = accept_hdr(stream, |request: &WsRequest, response: WsResponse| {
        authorize_websocket_request(request, response, &config.auth)
    })
    .map_err(|err| anyhow!("failed to complete websocket handshake: {err}"))?;
    websocket.get_mut().set_nonblocking(true)?;

    let child_args = rewrite_app_server_args_for_stdio(args);
    let mut child = codex_env_command(env, account)?
        .args(&child_args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to start codex app-server for {account}"))?;

    {
        let mut guard = ledger.lock().expect("app-server ledger lock poisoned");
        guard.pid = Some(child.id());
        guard.updated_at = now_rfc3339();
    }
    super::persist_instance_ledger(env, ledger)?;

    let mut child_stdin = child
        .stdin
        .take()
        .ok_or_else(|| anyhow!("missing child stdin"))?;
    let child_stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow!("missing child stdout"))?;
    let child_stderr = child
        .stderr
        .take()
        .ok_or_else(|| anyhow!("missing child stderr"))?;
    let (stdout_tx, stdout_rx) = mpsc::channel::<String>();
    let stdout_thread = thread::spawn(move || -> Result<()> {
        let mut reader = BufReader::new(child_stdout);
        let mut line = String::new();
        loop {
            line.clear();
            let read = reader.read_line(&mut line)?;
            if read == 0 {
                break;
            }
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if stdout_tx.send(trimmed.to_string()).is_err() {
                break;
            }
        }
        Ok(())
    });

    let stderr_thread = thread::spawn(move || -> Result<()> {
        let mut reader = BufReader::new(child_stderr);
        let mut line = String::new();
        let stderr = std::io::stderr();
        let mut handle = stderr.lock();
        loop {
            line.clear();
            let read = reader.read_line(&mut line)?;
            if read == 0 {
                break;
            }
            handle.write_all(line.as_bytes())?;
            handle.flush()?;
        }
        Ok(())
    });

    let mut child_exited = false;
    let mut pending_requests = std::collections::BTreeMap::<String, String>::new();
    let mut sideband_seeded = false;
    loop {
        loop {
            match stdout_rx.try_recv() {
                Ok(message) => {
                    let mut forward_to_client = true;
                    if let Ok(value) = serde_json::from_str::<Value>(&message) {
                        if value.get("method").is_some() && value.get("id").is_none() {
                            super::update_ledger_from_server_message(ledger, &value);
                            super::persist_instance_ledger(env, ledger)?;
                        } else if let Some(method) = update_ledger_from_server_response(
                            ledger,
                            &value,
                            &mut pending_requests,
                        ) {
                            super::persist_instance_ledger(env, ledger)?;
                            if method == "initialize" && !sideband_seeded {
                                send_sideband_request(
                                    &mut child_stdin,
                                    &mut pending_requests,
                                    "cdx-wrapper:account/read",
                                    "account/read",
                                    json!({ "refreshToken": false }),
                                )?;
                                send_sideband_request(
                                    &mut child_stdin,
                                    &mut pending_requests,
                                    "cdx-wrapper:rateLimits/read",
                                    "account/rateLimits/read",
                                    json!({}),
                                )?;
                                send_sideband_request(
                                    &mut child_stdin,
                                    &mut pending_requests,
                                    "cdx-wrapper:thread/list",
                                    "thread/list",
                                    json!({
                                        "limit": 50,
                                        "archived": false,
                                        "sourceKinds": ["appServer"]
                                    }),
                                )?;
                                sideband_seeded = true;
                            }
                            if request_id_key(value.get("id"))
                                .is_some_and(|id| id.starts_with("s:cdx-wrapper:"))
                            {
                                forward_to_client = false;
                            }
                        }
                    }
                    if forward_to_client {
                        websocket
                            .send(WsMessage::Text(message))
                            .map_err(|err| anyhow!("failed to send websocket frame: {err}"))?;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    child_exited = true;
                    break;
                }
            }
        }

        match websocket.read() {
            Ok(WsMessage::Text(text)) => {
                if let Ok(message) = serde_json::from_str::<Value>(&text) {
                    register_pending_request(&mut pending_requests, &message);
                }
                child_stdin.write_all(text.as_bytes())?;
                child_stdin.write_all(b"\n")?;
                child_stdin.flush()?;
            }
            Ok(WsMessage::Binary(_)) => {
                let _ = websocket.close(None);
                break;
            }
            Ok(WsMessage::Ping(payload)) => {
                websocket
                    .send(WsMessage::Pong(payload))
                    .map_err(|err| anyhow!("failed to send websocket pong: {err}"))?;
            }
            Ok(WsMessage::Pong(_)) => {}
            Ok(WsMessage::Close(frame)) => {
                let _ = websocket.close(frame);
                break;
            }
            Ok(WsMessage::Frame(_)) => {}
            Err(WsError::ConnectionClosed | WsError::AlreadyClosed) => break,
            Err(WsError::Io(err)) if err.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(err) => return Err(anyhow!("websocket bridge error: {err}")),
        }

        if child_exited {
            break;
        }
        if let Some(_status) = child.try_wait()? {
            break;
        }
        thread::sleep(std::time::Duration::from_millis(10));
    }

    drop(child_stdin);
    let _ = child.kill();
    let _ = child.wait();
    let _ = stdout_thread.join();
    let _ = stderr_thread.join();
    Ok(())
}

fn send_sideband_request(
    child_stdin: &mut ChildStdin,
    pending_requests: &mut std::collections::BTreeMap<String, String>,
    id: &str,
    method: &str,
    params: Value,
) -> Result<()> {
    let payload = json!({
        "id": id,
        "method": method,
        "params": params,
    });
    pending_requests.insert(format!("s:{id}"), method.to_string());
    child_stdin.write_all(serde_json::to_string(&payload)?.as_bytes())?;
    child_stdin.write_all(b"\n")?;
    child_stdin.flush()?;
    Ok(())
}

pub(super) fn app_server_ws_bridge_config(
    args: &[OsString],
) -> Result<Option<AppServerWsBridgeConfig>> {
    let Some(listen_url) = super::app_server_listen_url(args) else {
        return Ok(None);
    };
    if !listen_url.starts_with("ws://") {
        return Ok(None);
    }

    let endpoint = listen_url.trim_start_matches("ws://");
    let host_port = if let Some((host_port, suffix)) = endpoint.split_once('/') {
        if suffix.is_empty() {
            host_port
        } else {
            bail!("cdx-wrapper websocket bridge only supports ws://host:port listeners");
        }
    } else {
        endpoint
    };
    if host_port.is_empty() {
        bail!("missing websocket bind target in {listen_url}");
    }
    let bind_target = host_port.to_string();

    let resolved_addrs: Vec<_> = host_port
        .to_socket_addrs()
        .with_context(|| format!("failed to resolve websocket listener {listen_url}"))?
        .collect();
    if resolved_addrs.is_empty() {
        bail!("failed to resolve websocket listener {listen_url}");
    }
    let mut ws_auth: Option<String> = None;
    let mut ws_token_file: Option<PathBuf> = None;
    let mut iter = args.iter().peekable();
    while let Some(arg) = iter.next() {
        let text = arg.to_string_lossy();
        if let Some(value) = text.strip_prefix("--ws-auth=") {
            ws_auth = Some(value.to_string());
            continue;
        }
        if text == "--ws-auth" {
            ws_auth = iter.next().map(|value| value.to_string_lossy().to_string());
            continue;
        }
        if let Some(value) = text.strip_prefix("--ws-token-file=") {
            ws_token_file = Some(PathBuf::from(value));
            continue;
        }
        if text == "--ws-token-file" {
            ws_token_file = iter.next().map(PathBuf::from);
        }
    }

    let auth = match ws_auth.as_deref() {
        None => bail!(
            "cdx-wrapper websocket bridge requires --ws-auth capability-token for websocket listeners"
        ),
        Some("capability-token") => {
            let token_path = ws_token_file
                .ok_or_else(|| anyhow!("--ws-auth capability-token requires --ws-token-file"))?;
            let token = fs::read_to_string(&token_path)
                .with_context(|| format!("failed to read {}", token_path.display()))?;
            let token = token.trim().to_string();
            if token.is_empty() {
                bail!("websocket capability token file is empty");
            }
            AppServerWsAuth::CapabilityToken { token }
        }
        Some("signed-bearer-token") => {
            bail!(
                "cdx-wrapper websocket bridge does not support --ws-auth signed-bearer-token yet"
            );
        }
        Some(mode) => bail!("unsupported websocket auth mode: {mode}"),
    };

    Ok(Some(AppServerWsBridgeConfig {
        listen_url,
        bind_target,
        auth,
    }))
}

pub(super) fn rewrite_app_server_args_for_stdio(args: &[OsString]) -> Vec<OsString> {
    let mut rewritten = Vec::new();
    let mut iter = args.iter().peekable();
    while let Some(arg) = iter.next() {
        let text = arg.to_string_lossy();
        if text == "--listen" {
            let _ = iter.next();
            rewritten.push(OsString::from("--listen"));
            rewritten.push(OsString::from("stdio://"));
            continue;
        }
        if text.starts_with("--listen=") {
            rewritten.push(OsString::from("--listen=stdio://"));
            continue;
        }
        if text == "--ws-auth"
            || text == "--ws-token-file"
            || text == "--ws-shared-secret-file"
            || text == "--ws-issuer"
            || text == "--ws-audience"
            || text == "--ws-max-clock-skew-seconds"
        {
            let _ = iter.next();
            continue;
        }
        if text.starts_with("--ws-auth=")
            || text.starts_with("--ws-token-file=")
            || text.starts_with("--ws-shared-secret-file=")
            || text.starts_with("--ws-issuer=")
            || text.starts_with("--ws-audience=")
            || text.starts_with("--ws-max-clock-skew-seconds=")
        {
            continue;
        }
        rewritten.push(arg.clone());
    }
    rewritten
}

#[allow(clippy::result_large_err)]
fn authorize_websocket_request(
    request: &WsRequest,
    response: WsResponse,
    auth: &AppServerWsAuth,
) -> std::result::Result<WsResponse, ErrorResponse> {
    match auth {
        AppServerWsAuth::CapabilityToken { token } => {
            let provided = request
                .headers()
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.strip_prefix("Bearer "))
                .map(str::trim);
            if provided == Some(token.as_str()) {
                Ok(response)
            } else {
                let mut response =
                    ErrorResponse::new(Some("missing or invalid bearer token".to_string()));
                *response.status_mut() = StatusCode::UNAUTHORIZED;
                response.headers_mut().insert(
                    "content-type",
                    HeaderValue::from_static("text/plain; charset=utf-8"),
                );
                Err(response)
            }
        }
    }
}

fn register_pending_request(
    pending_requests: &mut std::collections::BTreeMap<String, String>,
    message: &Value,
) {
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        return;
    };
    let Some(id) = request_id_key(message.get("id")) else {
        return;
    };
    pending_requests.insert(id, method.to_string());
}

fn request_id_key(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(format!("s:{text}")),
        Value::Number(number) => {
            if let Some(value) = number.as_u64() {
                Some(format!("n:{value}"))
            } else {
                number.as_i64().map(|value| format!("i:{value}"))
            }
        }
        _ => None,
    }
}

pub(super) fn update_ledger_from_server_response(
    ledger: &Arc<Mutex<AppServerInstanceLedger>>,
    message: &Value,
    pending_requests: &mut std::collections::BTreeMap<String, String>,
) -> Option<String> {
    let id = request_id_key(message.get("id"))?;
    let method = pending_requests.remove(&id)?;
    if message.get("error").is_some() {
        return Some(method);
    }
    let result = message.get("result").cloned().unwrap_or(Value::Null);
    let mut guard = ledger.lock().expect("app-server ledger lock poisoned");
    match method.as_str() {
        "account/read" => {
            if let Some(account) = super::parse_account_snapshot(result.get("account")) {
                guard.account = Some(account);
            }
        }
        "account/rateLimits/read" => {
            guard.rate_limits = super::parse_rate_limits_snapshot(result.get("rateLimits"));
            guard.rate_limits_by_limit_id =
                super::parse_rate_limits_map(result.get("rateLimitsByLimitId"));
        }
        "thread/list" => {
            guard.threads = super::parse_thread_list(result.get("data"));
            guard.thread_count = guard.threads.len() as u64;
            guard.total_tokens = guard.threads.iter().map(|thread| thread.total_tokens).sum();
        }
        _ => {}
    }
    guard.updated_at = now_rfc3339();
    Some(method)
}
