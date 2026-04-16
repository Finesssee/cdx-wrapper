use std::fs;
use std::io::{self, IsTerminal, Stdout};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use cdx_wrapper::default_base_home;
use chrono::{DateTime, Local};
use clap::Parser;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind};
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use crossterm::{ExecutableCommand, cursor};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Clear, Paragraph, Row, Table, TableState};
use ratatui::{Frame, Terminal};
use serde::Deserialize;
use serde_json::Value;

#[derive(Parser)]
#[command(name = "cdx-panel")]
struct Cli {
    #[arg(default_value = "codex-account")]
    wrapper_bin: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct Account {
    account: String,
    label: String,
    email: String,
    note: String,
    favorite: bool,
    active: bool,
    touched: bool,
    sessions: Option<i64>,
    last_session: Option<String>,
    #[serde(default)]
    quota_state: String,
    #[serde(default)]
    quota_5h: String,
    #[serde(default)]
    quota_7d: String,
    #[serde(default)]
    quota_detail: String,
    #[serde(default)]
    quota_5h_reset: String,
    #[serde(default)]
    quota_7d_reset: String,
    #[serde(default)]
    quota_alert: bool,
    #[serde(default)]
    quota_totals_summary: String,
    #[serde(default)]
    app_server_live_sockets: u64,
    #[serde(default)]
    app_server_listeners: u64,
    #[serde(default)]
    app_server_managed_instances: u64,
    #[serde(default)]
    app_server_unmanaged_total: u64,
    #[serde(default)]
    app_server_summary: String,
    #[serde(default)]
    recent_hot_activity: u64,
    #[serde(default)]
    recent_warm_activity: u64,
    #[serde(default)]
    recent_activity_summary: String,
    #[serde(default)]
    active_hot_sessions: u64,
    #[serde(default)]
    active_warm_sessions: u64,
    #[serde(default)]
    pinned_sessions: u64,
    #[serde(default)]
    session_pressure_summary: String,
    #[serde(default)]
    live_codex_processes: u64,
    #[serde(default)]
    process_pressure_summary: String,
    #[serde(default)]
    combined_pressure_score: u64,
    #[serde(default)]
    combined_pressure_summary: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct QuotaSnapshot {
    #[serde(default)]
    accounts: Vec<QuotaAccount>,
    #[serde(default)]
    quota_totals: Value,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct QuotaAccount {
    #[serde(default)]
    email: String,
    #[serde(default)]
    quota: Value,
    #[serde(default)]
    alerts: Vec<Value>,
}

#[derive(Clone, Debug)]
enum Mode {
    Normal,
    Help,
    Prompt(PromptState),
    Confirm(ConfirmState),
    Popup(PopupState),
}

#[derive(Clone, Debug)]
struct PromptState {
    title: String,
    buffer: String,
    action: PromptAction,
}

#[derive(Clone, Debug)]
enum PromptAction {
    Filter,
    ResumeId { account: String },
    Rename { account: String },
    Note { account: String },
    Clone { account: String },
    Export { account: String },
    Import,
}

#[derive(Clone, Debug)]
struct ConfirmState {
    message: String,
    action: ConfirmAction,
}

#[derive(Clone, Debug)]
enum ConfirmAction {
    Logout { account: String },
    Remove { account: String },
}

#[derive(Clone, Debug)]
struct PopupState {
    title: String,
    lines: Vec<String>,
}

struct App {
    wrapper_bin: String,
    quota_cache_file: Option<PathBuf>,
    quota_cache_max_age_seconds: u64,
    accounts: Vec<Account>,
    filtered_indices: Vec<usize>,
    selected_account: String,
    filter_query: String,
    message: String,
    sort_mode: SortMode,
    quota_snapshot: Option<QuotaSnapshot>,
    quota_loaded_at: Option<SystemTime>,
    mode: Mode,
    should_quit: bool,
    show_free: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SortMode {
    Urgency,
    Label,
    FiveHour,
    SevenDay,
}

impl SortMode {
    fn next(self) -> Self {
        match self {
            Self::Urgency => Self::Label,
            Self::Label => Self::FiveHour,
            Self::FiveHour => Self::SevenDay,
            Self::SevenDay => Self::Urgency,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Urgency => "urgency",
            Self::Label => "label",
            Self::FiveHour => "5h",
            Self::SevenDay => "7d",
        }
    }
}

fn main() -> ExitCode {
    match real_main() {
        Ok(code) => ExitCode::from(code as u8),
        Err(err) => {
            eprintln!("{err:?}");
            ExitCode::from(1)
        }
    }
}

fn real_main() -> Result<i32> {
    let cli = Cli::parse();
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        bail!("cdx panel needs an interactive terminal.");
    }
    let mut app = App::new(cli.wrapper_bin)?;
    app.load_initial_state()?;
    let mut terminal = init_terminal()?;
    let result = app.run(&mut terminal);
    restore_terminal(&mut terminal)?;
    result.map(|_| 0)
}

impl App {
    fn new(wrapper_bin: String) -> Result<Self> {
        let quota_cache_file = std::env::var("CODEX_USAGE_CACHE_FILE")
            .ok()
            .map(PathBuf::from);
        let quota_cache_file = quota_cache_file.or_else(autodetect_quota_cache_file);
        let quota_cache_max_age_seconds = std::env::var("CODEX_USAGE_CACHE_MAX_AGE_SECONDS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(75);
        Ok(Self {
            wrapper_bin,
            quota_cache_file,
            quota_cache_max_age_seconds,
            accounts: Vec::new(),
            filtered_indices: Vec::new(),
            selected_account: String::new(),
            filter_query: String::new(),
            message: String::new(),
            sort_mode: SortMode::Urgency,
            quota_snapshot: None,
            quota_loaded_at: None,
            mode: Mode::Normal,
            should_quit: false,
            show_free: false,
        })
    }

    fn run(&mut self, terminal: &mut Terminal<CrosstermBackend<Stdout>>) -> Result<()> {
        while !self.should_quit {
            terminal.draw(|frame| self.draw(frame))?;
            if event::poll(Duration::from_millis(250))?
                && let Event::Key(key) = event::read()?
                && key.kind == KeyEventKind::Press
            {
                self.handle_key(key)?;
            }
        }
        Ok(())
    }

    fn load_initial_state(&mut self) -> Result<()> {
        self.refresh_accounts()?;
        let (snapshot, loaded_at) = self.load_quota_snapshot_from_cache();
        self.quota_snapshot = snapshot;
        self.quota_loaded_at = loaded_at;
        if self.quota_snapshot.is_none() {
            self.message = "Quota cache not loaded yet. Press G for live refresh.".to_string();
        } else if !self.cache_is_fresh() {
            self.message = "Quota cache is stale. Press G for live refresh.".to_string();
        }
        self.apply_quota();
        self.rebuild_filters();
        Ok(())
    }

    fn refresh_accounts(&mut self) -> Result<()> {
        self.accounts = self.load_accounts()?;
        if self.selected_account.is_empty() {
            self.selected_account = self
                .accounts
                .iter()
                .find(|row| row.active)
                .map(|row| row.account.clone())
                .or_else(|| self.accounts.first().map(|row| row.account.clone()))
                .unwrap_or_default();
        }
        Ok(())
    }

    fn load_accounts(&self) -> Result<Vec<Account>> {
        let output = self.run_capture(["list", "--json"])?;
        let mut rows: Vec<Account> = serde_json::from_str(&output)
            .with_context(|| "failed to parse codex-account list --json output")?;
        for row in &mut rows {
            row.quota_state = "-".to_string();
            row.quota_5h = "-".to_string();
            row.quota_7d = "-".to_string();
            row.quota_detail.clear();
            row.quota_5h_reset = "-".to_string();
            row.quota_7d_reset = "-".to_string();
            row.quota_alert = false;
            row.quota_totals_summary.clear();
        }
        Ok(rows)
    }

    fn load_quota_snapshot_live(&self) -> Result<QuotaSnapshot> {
        let output = self.run_capture(["quota", "--all", "--json"])?;
        Ok(serde_json::from_str(&output)?)
    }

    fn load_quota_snapshot_from_cache(&self) -> (Option<QuotaSnapshot>, Option<SystemTime>) {
        let Some(cache_path) = &self.quota_cache_file else {
            return (None, None);
        };
        let text = match fs::read_to_string(cache_path) {
            Ok(text) => text,
            Err(_) => return (None, None),
        };
        let snapshot = serde_json::from_str::<QuotaSnapshot>(&text).ok();
        let loaded_at = fs::metadata(cache_path)
            .and_then(|meta| meta.modified())
            .ok();
        (snapshot, loaded_at)
    }

    fn cache_is_fresh(&self) -> bool {
        let Some(loaded_at) = self.quota_loaded_at else {
            return false;
        };
        loaded_at
            .elapsed()
            .map(|age| age.as_secs() <= self.quota_cache_max_age_seconds)
            .unwrap_or(false)
    }

    fn apply_quota(&mut self) {
        let snapshot = self.quota_snapshot.clone();
        let mut quota_index = std::collections::BTreeMap::<String, QuotaAccount>::new();
        let quota_totals = snapshot
            .as_ref()
            .map(|row| row.quota_totals.clone())
            .unwrap_or(Value::Null);
        if let Some(snapshot) = &snapshot {
            for row in &snapshot.accounts {
                if !row.email.trim().is_empty() {
                    quota_index.insert(row.email.trim().to_string(), row.clone());
                }
            }
        }

        let available = quota_totals
            .get("available_now")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let alerts = quota_totals
            .get("alert_accounts")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let limited = quota_totals
            .get("limited")
            .and_then(Value::as_i64)
            .unwrap_or(0);

        for row in &mut self.accounts {
            let quota_match = quota_index.get(row.email.trim());
            let (state, five_left, seven_left, detail, reset5, reset7) =
                quota_row(quota_match.cloned());
            row.quota_state = state;
            row.quota_5h = five_left;
            row.quota_7d = seven_left;
            row.quota_detail = detail;
            row.quota_5h_reset = reset5;
            row.quota_7d_reset = reset7;
            row.quota_alert = matches!(row.quota_state.as_str(), "WARN" | "STOP" | "ERR" | "FREE");
            if !quota_totals.is_null() {
                row.quota_totals_summary =
                    format!("quota ok:{available} alert:{alerts} stop:{limited}");
            }
        }
        self.sort_accounts();
    }

    fn sort_accounts(&mut self) {
        self.accounts.sort_by(|left, right| {
            let left_label = left.label.to_ascii_lowercase();
            let right_label = right.label.to_ascii_lowercase();
            let left_favorite = if left.favorite { 0 } else { 1 };
            let right_favorite = if right.favorite { 0 } else { 1 };
            let left_active = if left.active { 0 } else { 1 };
            let right_active = if right.active { 0 } else { 1 };
            let left_touched = if left.touched { 0 } else { 1 };
            let right_touched = if right.touched { 0 } else { 1 };
            let left_urgency = quota_state_rank(&left.quota_state);
            let right_urgency = quota_state_rank(&right.quota_state);
            let left_five = parse_percent(&left.quota_5h).max(0);
            let right_five = parse_percent(&right.quota_5h).max(0);
            let left_seven = parse_percent(&left.quota_7d).max(0);
            let right_seven = parse_percent(&right.quota_7d).max(0);

            match self.sort_mode {
                SortMode::FiveHour => (
                    left_five,
                    left_urgency,
                    std::cmp::Reverse(left.combined_pressure_score),
                    left_favorite,
                    left_active,
                    left_touched,
                    left_label,
                )
                    .cmp(&(
                        right_five,
                        right_urgency,
                        std::cmp::Reverse(right.combined_pressure_score),
                        right_favorite,
                        right_active,
                        right_touched,
                        right_label,
                    )),
                SortMode::SevenDay => (
                    left_seven,
                    left_urgency,
                    std::cmp::Reverse(left.combined_pressure_score),
                    left_favorite,
                    left_active,
                    left_touched,
                    left_label,
                )
                    .cmp(&(
                        right_seven,
                        right_urgency,
                        std::cmp::Reverse(right.combined_pressure_score),
                        right_favorite,
                        right_active,
                        right_touched,
                        right_label,
                    )),
                SortMode::Label => (
                    left_favorite,
                    left_active,
                    left_touched,
                    left_urgency,
                    std::cmp::Reverse(left.combined_pressure_score),
                    left_five,
                    left_label,
                )
                    .cmp(&(
                        right_favorite,
                        right_active,
                        right_touched,
                        right_urgency,
                        std::cmp::Reverse(right.combined_pressure_score),
                        right_five,
                        right_label,
                    )),
                SortMode::Urgency => (
                    left_urgency,
                    std::cmp::Reverse(left.combined_pressure_score),
                    left_five,
                    left_favorite,
                    left_active,
                    left_touched,
                    left_label,
                )
                    .cmp(&(
                        right_urgency,
                        std::cmp::Reverse(right.combined_pressure_score),
                        right_five,
                        right_favorite,
                        right_active,
                        right_touched,
                        right_label,
                    )),
            }
        });
    }

    fn free_hidden_count(&self) -> usize {
        self.accounts
            .iter()
            .filter(|row| row.quota_state == "FREE")
            .count()
    }

    fn rebuild_filters(&mut self) {
        let query = self.filter_query.to_ascii_lowercase();
        self.filtered_indices = self
            .accounts
            .iter()
            .enumerate()
            .filter_map(|(idx, row)| {
                if !self.show_free && row.quota_state == "FREE" {
                    return None;
                }
                if query.is_empty() {
                    return Some(idx);
                }
                let haystack = format!("{} {} {} {}", row.label, row.email, row.note, row.account)
                    .to_ascii_lowercase();
                if haystack.contains(&query) {
                    Some(idx)
                } else {
                    None
                }
            })
            .collect();
        if self.filtered_indices.is_empty() {
            self.filtered_indices = (0..self.accounts.len()).collect();
            self.filter_query.clear();
            self.message = "No filter matches. Showing all accounts.".to_string();
        }
        if !self
            .filtered_indices
            .iter()
            .any(|idx| self.accounts[*idx].account == self.selected_account)
            && let Some(idx) = self.filtered_indices.first()
        {
            self.selected_account = self.accounts[*idx].account.clone();
        }
    }

    fn selected_filtered_pos(&self) -> usize {
        self.filtered_indices
            .iter()
            .position(|idx| self.accounts[*idx].account == self.selected_account)
            .unwrap_or(0)
    }

    fn selected_account(&self) -> Option<&Account> {
        self.filtered_indices
            .get(self.selected_filtered_pos())
            .and_then(|idx| self.accounts.get(*idx))
    }

    fn move_selection(&mut self, delta: isize) {
        if self.filtered_indices.is_empty() {
            return;
        }
        let len = self.filtered_indices.len() as isize;
        let current = self.selected_filtered_pos() as isize;
        let next = (current + delta).rem_euclid(len) as usize;
        if let Some(idx) = self.filtered_indices.get(next) {
            self.selected_account = self.accounts[*idx].account.clone();
        }
    }

    fn handle_key(&mut self, key: KeyEvent) -> Result<()> {
        match &mut self.mode {
            Mode::Help => {
                self.mode = Mode::Normal;
                return Ok(());
            }
            Mode::Popup(_) => {
                self.mode = Mode::Normal;
                return Ok(());
            }
            Mode::Confirm(confirm) => {
                match key.code {
                    KeyCode::Char('y') | KeyCode::Char('Y') => {
                        let action = confirm.action.clone();
                        self.mode = Mode::Normal;
                        self.perform_confirm_action(action)?;
                    }
                    KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Enter => {
                        self.mode = Mode::Normal;
                    }
                    _ => {}
                }
                return Ok(());
            }
            Mode::Prompt(prompt) => {
                match key.code {
                    KeyCode::Esc => {
                        self.mode = Mode::Normal;
                        self.message = "Cancelled.".to_string();
                    }
                    KeyCode::Enter => {
                        let action = prompt.action.clone();
                        let value = prompt.buffer.trim().to_string();
                        self.mode = Mode::Normal;
                        self.perform_prompt_action(action, value)?;
                    }
                    KeyCode::Backspace => {
                        prompt.buffer.pop();
                    }
                    KeyCode::Char(ch) => prompt.buffer.push(ch),
                    _ => {}
                }
                return Ok(());
            }
            Mode::Normal => {}
        }

        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.should_quit = true,
            KeyCode::Char('?') => self.mode = Mode::Help,
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(1),
            KeyCode::Char('/') => {
                self.mode = Mode::Prompt(PromptState {
                    title: "Filter".to_string(),
                    buffer: self.filter_query.clone(),
                    action: PromptAction::Filter,
                })
            }
            KeyCode::Char('C') => {
                self.filter_query.clear();
                self.rebuild_filters();
                self.message = "Filter cleared.".to_string();
            }
            KeyCode::Char('S') => {
                self.sort_mode = self.sort_mode.next();
                self.apply_quota();
                self.rebuild_filters();
                self.message = format!("Sort mode: {}", self.sort_mode.label());
            }
            KeyCode::Char('F') => {
                self.show_free = !self.show_free;
                self.rebuild_filters();
                let hidden = self.free_hidden_count();
                self.message = if self.show_free {
                    format!("Showing {hidden} free-plan account(s).")
                } else {
                    format!("Hiding {hidden} free-plan account(s).")
                };
            }
            KeyCode::Char('g') => {
                let (snapshot, loaded_at) = self.load_quota_snapshot_from_cache();
                self.quota_snapshot = snapshot;
                self.quota_loaded_at = loaded_at;
                if self.quota_snapshot.is_none() {
                    self.message = "Quota cache not available yet.".to_string();
                } else if !self.cache_is_fresh() {
                    self.message =
                        "Reloaded stale quota cache. Press G for live refresh.".to_string();
                } else {
                    self.message = "Reloaded quota cache.".to_string();
                }
                self.apply_quota();
                self.rebuild_filters();
            }
            KeyCode::Char('G') => match self.load_quota_snapshot_live() {
                Ok(snapshot) => {
                    self.quota_snapshot = Some(snapshot);
                    self.quota_loaded_at = Some(SystemTime::now());
                    self.apply_quota();
                    self.rebuild_filters();
                    self.message = "Live quota refresh complete.".to_string();
                }
                Err(err) => self.message = format!("Live quota refresh failed: {err}"),
            },
            KeyCode::Char('a') => self.pause_for_command(["audit"], true)?,
            KeyCode::Char('d') => self.pause_for_command(["doctor"], true)?,
            KeyCode::Char('l') => self.pause_for_command(["login"], true)?,
            KeyCode::Enter => {
                if let Some(account) = self.selected_account() {
                    let label = account.label.clone();
                    self.launch_command([label.as_str()])?;
                }
            }
            KeyCode::Char('r') => {
                if let Some(account) = self.selected_account() {
                    let label = account.label.clone();
                    self.launch_command(["resume", label.as_str(), "--last"])?;
                }
            }
            KeyCode::Char('R') => {
                if let Some(account) = self.selected_account() {
                    self.mode = Mode::Prompt(PromptState {
                        title: format!("Session id for {}", account.label),
                        buffer: String::new(),
                        action: PromptAction::ResumeId {
                            account: account.label.clone(),
                        },
                    });
                }
            }
            KeyCode::Char('s') => {
                if let Some(account) = self.selected_account() {
                    let label = account.label.clone();
                    self.pause_for_command(["status", label.as_str()], true)?;
                }
            }
            KeyCode::Char('u') => {
                if let Some(account) = self.selected_account() {
                    self.mode = Mode::Popup(PopupState {
                        title: format!("quota · {}", account.label),
                        lines: quota_popup_lines(account),
                    });
                }
            }
            KeyCode::Char('A') => {
                if let Some(account) = self.selected_account() {
                    self.mode = Mode::Popup(PopupState {
                        title: format!("app-server · {}", account.label),
                        lines: app_server_popup_lines(account),
                    });
                }
            }
            KeyCode::Char('w') => {
                self.pause_for_command(["usage", "--live", "1"], false)?;
            }
            KeyCode::Char('t') => {
                if let Some(account) = self.selected_account() {
                    let label = account.label.clone();
                    self.pause_for_command(["sessions", label.as_str()], true)?;
                }
            }
            KeyCode::Char('e') => {
                if let Some(account) = self.selected_account() {
                    self.mode = Mode::Prompt(PromptState {
                        title: format!("Rename {} to", account.label),
                        buffer: String::new(),
                        action: PromptAction::Rename {
                            account: account.label.clone(),
                        },
                    });
                }
            }
            KeyCode::Char('n') => {
                if let Some(account) = self.selected_account() {
                    self.mode = Mode::Prompt(PromptState {
                        title: format!("Note for {}", account.label),
                        buffer: account.note.clone(),
                        action: PromptAction::Note {
                            account: account.label.clone(),
                        },
                    });
                }
            }
            KeyCode::Char('*') => {
                if let Some(account) = self.selected_account() {
                    let (ok, msg) =
                        self.run_quick(["favorite", account.label.as_str(), "toggle"])?;
                    self.message = if ok {
                        msg
                    } else {
                        format!("favorite failed: {msg}")
                    };
                    self.refresh_accounts()?;
                    self.apply_quota();
                    self.rebuild_filters();
                }
            }
            KeyCode::Char('o') => {
                if let Some(account) = self.selected_account() {
                    self.mode = Mode::Confirm(ConfirmState {
                        message: format!("Log out {}?", account.label),
                        action: ConfirmAction::Logout {
                            account: account.label.clone(),
                        },
                    });
                }
            }
            KeyCode::Char('x') => {
                if let Some(account) = self.selected_account() {
                    self.mode = Mode::Confirm(ConfirmState {
                        message: format!("Remove {}?", account.label),
                        action: ConfirmAction::Remove {
                            account: account.label.clone(),
                        },
                    });
                }
            }
            KeyCode::Char('c') => {
                if let Some(account) = self.selected_account() {
                    self.mode = Mode::Prompt(PromptState {
                        title: format!("Clone {} to", account.label),
                        buffer: String::new(),
                        action: PromptAction::Clone {
                            account: account.label.clone(),
                        },
                    });
                }
            }
            KeyCode::Char('E') => {
                if let Some(account) = self.selected_account() {
                    self.mode = Mode::Prompt(PromptState {
                        title: format!("Export {} to", account.label),
                        buffer: format!("cdx-{}.tar.gz", account.label),
                        action: PromptAction::Export {
                            account: account.label.clone(),
                        },
                    });
                }
            }
            KeyCode::Char('I') => {
                self.mode = Mode::Prompt(PromptState {
                    title: "Import archive path".to_string(),
                    buffer: String::new(),
                    action: PromptAction::Import,
                });
            }
            _ => self.message = "Use arrows or j/k. ? opens help.".to_string(),
        }
        Ok(())
    }

    fn perform_prompt_action(&mut self, action: PromptAction, value: String) -> Result<()> {
        match action {
            PromptAction::Filter => {
                self.filter_query = value;
                self.rebuild_filters();
            }
            PromptAction::ResumeId { account } => {
                if value.is_empty() {
                    self.message = "Resume cancelled.".to_string();
                } else {
                    self.launch_command(["resume", account.as_str(), value.as_str()])?;
                }
            }
            PromptAction::Rename { account } => {
                if value.is_empty() {
                    self.message = "Rename cancelled.".to_string();
                } else {
                    self.pause_for_command(["rename", account.as_str(), value.as_str()], true)?;
                    self.refresh_accounts()?;
                    self.apply_quota();
                    self.rebuild_filters();
                }
            }
            PromptAction::Note { account } => {
                self.pause_for_command(["note", account.as_str(), value.as_str()], true)?;
                self.refresh_accounts()?;
                self.apply_quota();
                self.rebuild_filters();
            }
            PromptAction::Clone { account } => {
                if value.is_empty() {
                    self.message = "Clone cancelled.".to_string();
                } else {
                    self.pause_for_command(["clone", account.as_str(), value.as_str()], true)?;
                    self.refresh_accounts()?;
                    self.apply_quota();
                    self.rebuild_filters();
                }
            }
            PromptAction::Export { account } => {
                if value.is_empty() {
                    self.message = "Export cancelled.".to_string();
                } else {
                    self.pause_for_command(["export", account.as_str(), value.as_str()], true)?;
                }
            }
            PromptAction::Import => {
                if value.is_empty() {
                    self.message = "Import cancelled.".to_string();
                } else {
                    self.pause_for_command(["import", value.as_str()], true)?;
                    self.refresh_accounts()?;
                    self.apply_quota();
                    self.rebuild_filters();
                }
            }
        }
        Ok(())
    }

    fn perform_confirm_action(&mut self, action: ConfirmAction) -> Result<()> {
        match action {
            ConfirmAction::Logout { account } => {
                self.pause_for_command(["logout", "--force", account.as_str()], true)?;
                self.refresh_accounts()?;
                self.apply_quota();
                self.rebuild_filters();
            }
            ConfirmAction::Remove { account } => {
                self.pause_for_command(["remove", "--force", account.as_str()], true)?;
                self.refresh_accounts()?;
                self.apply_quota();
                self.rebuild_filters();
            }
        }
        Ok(())
    }

    fn run_capture<const N: usize>(&self, args: [&str; N]) -> Result<String> {
        let result = Command::new(&self.wrapper_bin)
            .args(args)
            .output()
            .with_context(|| format!("failed to run {}", self.wrapper_bin))?;
        if !result.status.success() {
            bail!("{}", String::from_utf8_lossy(&result.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&result.stdout).to_string())
    }

    fn run_quick<const N: usize>(&self, args: [&str; N]) -> Result<(bool, String)> {
        let result = Command::new(&self.wrapper_bin)
            .args(args)
            .output()
            .with_context(|| format!("failed to run {}", self.wrapper_bin))?;
        let stdout = String::from_utf8_lossy(&result.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&result.stderr).trim().to_string();
        let text = if !stdout.is_empty() {
            stdout
        } else if !stderr.is_empty() {
            stderr
        } else if result.status.success() {
            "Done.".to_string()
        } else {
            format!("Command failed ({})", result.status.code().unwrap_or(1))
        };
        let last_line = text.lines().last().unwrap_or("Done.").to_string();
        Ok((result.status.success(), last_line))
    }

    fn pause_for_command<const N: usize>(
        &mut self,
        args: [&str; N],
        wait_for_enter: bool,
    ) -> Result<()> {
        disable_raw_mode()?;
        let mut stdout = io::stdout();
        stdout.execute(cursor::Show)?;
        stdout.execute(LeaveAlternateScreen)?;
        let result = Command::new(&self.wrapper_bin)
            .args(args)
            .status()
            .with_context(|| format!("failed to run {}", self.wrapper_bin));
        if wait_for_enter {
            let mut line = String::new();
            println!("\nPress Enter to return to cdx panel...");
            let _ = io::stdin().read_line(&mut line);
        }
        stdout.execute(EnterAlternateScreen)?;
        stdout.execute(cursor::Hide)?;
        enable_raw_mode()?;
        match result {
            Ok(status) if status.success() => {}
            Ok(status) => self.message = format!("Command failed ({})", status.code().unwrap_or(1)),
            Err(err) => self.message = err.to_string(),
        }
        Ok(())
    }

    fn launch_command<const N: usize>(&mut self, args: [&str; N]) -> Result<()> {
        disable_raw_mode()?;
        let mut stdout = io::stdout();
        stdout.execute(cursor::Show)?;
        stdout.execute(LeaveAlternateScreen)?;
        let status = Command::new(&self.wrapper_bin)
            .args(args)
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .status()
            .with_context(|| format!("failed to launch {}", self.wrapper_bin))?;
        self.should_quit = true;
        if !status.success() {
            return Ok(());
        }
        Ok(())
    }

    fn draw(&self, frame: &mut Frame) {
        let area = frame.area();
        frame.render_widget(
            Block::default().style(Style::default().bg(Color::Reset)),
            area,
        );
        let vertical = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(5),
            Constraint::Length(1),
        ]);
        let [
            title_area,
            summary_area,
            subtitle_area,
            quota_area,
            table_area,
            footer_area,
        ] = vertical.areas(area);
        frame.render_widget(
            Paragraph::new(Line::from(vec![Span::styled(
                "cdx panel",
                Style::default().add_modifier(Modifier::BOLD),
            )])),
            title_area,
        );
        frame.render_widget(Paragraph::new(self.active_summary()), summary_area);
        let subtitle = if !self.filter_query.is_empty() {
            format!("/ filter: {}", self.filter_query)
        } else {
            "Enter launch  r resume  R resume-id  u quota  A app-server  w usage  * favorite  F free  / filter  ? help  q quit"
                .to_string()
        };
        frame.render_widget(
            Paragraph::new(subtitle).style(Style::default().fg(Color::DarkGray)),
            subtitle_area,
        );
        let quota_status = self.quota_status_line();
        frame.render_widget(
            Paragraph::new(quota_status).style(Style::default().fg(Color::DarkGray)),
            quota_area,
        );

        match &self.mode {
            Mode::Help => self.render_help(frame, table_area),
            _ => self.render_table(frame, table_area),
        }

        frame.render_widget(
            Paragraph::new(self.message.clone()).style(Style::default().fg(Color::DarkGray)),
            footer_area,
        );

        match &self.mode {
            Mode::Prompt(prompt) => self.render_prompt(frame, prompt),
            Mode::Confirm(confirm) => self.render_confirm(frame, confirm),
            Mode::Popup(popup) => self.render_popup(frame, popup),
            Mode::Normal | Mode::Help => {}
        }
    }

    fn render_help(&self, frame: &mut Frame, area: Rect) {
        let lines = vec![
            "Enter launch selected account",
            "r resume selected account   R resume selected account into a pasted session id",
            "w live usage board",
            "s status   u quota   A app-server   t sessions   l login new account",
            "e rename   n note       * favorite toggle",
            "o logout   x remove     c clone",
            "E export   I import archive",
            "/ filter   C clear filter",
            "a audit    d doctor     g reload cache   G live quota refresh",
            "S cycle sort: urgency(with pressure) -> label -> 5h -> 7d",
            "F toggle free-plan accounts (hidden by default)",
            "? toggle help           q quit",
        ];
        let paragraph = Paragraph::new(lines.join("\n"))
            .block(Block::default().borders(Borders::ALL).title("help"));
        frame.render_widget(paragraph, area);
    }

    fn render_table(&self, frame: &mut Frame, area: Rect) {
        let layout = table_layout(area.width);
        let rows = self
            .filtered_indices
            .iter()
            .map(|idx| &self.accounts[*idx])
            .map(|account| {
                let mut detail_parts = Vec::new();
                if !account.combined_pressure_summary.trim().is_empty() {
                    detail_parts.push(account.combined_pressure_summary.clone());
                }
                if !account.process_pressure_summary.trim().is_empty() {
                    detail_parts.push(account.process_pressure_summary.clone());
                }
                if !account.session_pressure_summary.trim().is_empty() {
                    detail_parts.push(account.session_pressure_summary.clone());
                }
                if !account.recent_activity_summary.trim().is_empty() {
                    detail_parts.push(account.recent_activity_summary.clone());
                }
                if !account.app_server_summary.trim().is_empty() {
                    detail_parts.push(account.app_server_summary.clone());
                }
                if !account.note.trim().is_empty() {
                    detail_parts.push(account.note.clone());
                }
                if !account.quota_detail.trim().is_empty() {
                    detail_parts.push(account.quota_detail.clone());
                }
                let note_value = detail_parts.join(" | ");
                let style = quota_style(account);
                Row::new(vec![
                    Cell::from(account.label.clone()),
                    Cell::from(account.email.clone()),
                    Cell::from(account.quota_state.clone()),
                    Cell::from(account.quota_5h.clone()),
                    Cell::from(account.quota_5h_reset.clone()),
                    Cell::from(account.quota_7d.clone()),
                    Cell::from(account.quota_7d_reset.clone()),
                    Cell::from(badges(account)),
                    Cell::from(account.sessions.unwrap_or(0).to_string()),
                    Cell::from(account.last_session.clone().unwrap_or_default()),
                    Cell::from(note_value),
                ])
                .style(style)
            })
            .collect::<Vec<_>>();
        let widths = [
            Constraint::Length(layout.label_w),
            Constraint::Length(layout.email_w),
            Constraint::Length(5),
            Constraint::Length(4),
            Constraint::Length(5),
            Constraint::Length(4),
            Constraint::Length(layout.reset7_w),
            Constraint::Length(layout.flags_w),
            Constraint::Length(4),
            Constraint::Length(layout.last_w),
            Constraint::Min(10),
        ];
        let header = Row::new(vec![
            "label",
            "email",
            "quota",
            "5h",
            "5r",
            "7d",
            "7r",
            "flags",
            "sess",
            "last session",
            "note",
        ])
        .style(Style::default().add_modifier(Modifier::BOLD));
        let mut state = TableState::default();
        state.select(Some(self.selected_filtered_pos()));
        let table = Table::new(rows, widths)
            .header(header)
            .block(Block::default().borders(Borders::ALL))
            .row_highlight_style(
                Style::default()
                    .bg(Color::DarkGray)
                    .add_modifier(Modifier::REVERSED),
            );
        frame.render_stateful_widget(table, area, &mut state);
    }

    fn render_prompt(&self, frame: &mut Frame, prompt: &PromptState) {
        let area = centered_rect(70, 5, frame.area());
        frame.render_widget(Clear, area);
        let block = Block::default()
            .borders(Borders::ALL)
            .title(prompt.title.clone());
        let text = format!("{}_", prompt.buffer);
        frame.render_widget(Paragraph::new(text).block(block), area);
    }

    fn render_confirm(&self, frame: &mut Frame, confirm: &ConfirmState) {
        let area = centered_rect(60, 5, frame.area());
        frame.render_widget(Clear, area);
        let block = Block::default().borders(Borders::ALL).title("confirm");
        let text = format!("{} [y/N]", confirm.message);
        frame.render_widget(Paragraph::new(text).block(block), area);
    }

    fn render_popup(&self, frame: &mut Frame, popup: &PopupState) {
        let area = centered_rect(
            70,
            (popup.lines.len() as u16 + 4).clamp(6, 18),
            frame.area(),
        );
        frame.render_widget(Clear, area);
        let block = Block::default()
            .borders(Borders::ALL)
            .title(popup.title.clone());
        frame.render_widget(Paragraph::new(popup.lines.join("\n")).block(block), area);
    }

    fn active_summary(&self) -> String {
        let active = self
            .accounts
            .iter()
            .find(|row| row.active)
            .map(|row| row.label.clone())
            .unwrap_or_default();
        let touched = self
            .accounts
            .iter()
            .find(|row| row.touched)
            .map(|row| row.label.clone())
            .unwrap_or_default();
        let mut bits = Vec::new();
        if !active.is_empty() {
            bits.push(format!("active: {active}"));
        }
        if !touched.is_empty() {
            bits.push(format!("touched: {touched}"));
        }
        bits.push("sessions: shared".to_string());
        let live_sockets: u64 = self
            .accounts
            .iter()
            .map(|row| row.app_server_live_sockets)
            .sum();
        let listeners: u64 = self
            .accounts
            .iter()
            .map(|row| row.app_server_listeners)
            .sum();
        if live_sockets > 0 || listeners > 0 {
            bits.push(format!("app-server ws:{live_sockets} listen:{listeners}"));
        }
        bits.join("  |  ")
    }

    fn quota_status_line(&self) -> String {
        let mut quota_status = "quota: not loaded".to_string();
        if let Some(loaded_at) = self.quota_loaded_at {
            let dt: DateTime<Local> = DateTime::from(loaded_at);
            quota_status = format!("quota cache: {}", dt.format("%H:%M:%S"));
            if !self.cache_is_fresh() {
                quota_status.push_str(" (stale)");
            }
            if let Some(summary) = self.accounts.iter().find_map(|row| {
                (!row.quota_totals_summary.is_empty()).then_some(row.quota_totals_summary.clone())
            }) {
                quota_status = format!("{quota_status}  |  {summary}");
            }
        }
        let free_count = self.free_hidden_count();
        let free_suffix = if free_count > 0 && !self.show_free {
            format!("  |  free hidden: {free_count}")
        } else {
            String::new()
        };
        let raw_unmanaged = self
            .accounts
            .iter()
            .map(|row| row.app_server_unmanaged_total)
            .max()
            .unwrap_or(0);
        let app_server_suffix = if raw_unmanaged > 0 {
            format!("  |  raw app-server: {raw_unmanaged}")
        } else {
            String::new()
        };
        format!(
            "{quota_status}  |  sort: {}{}{}",
            self.sort_mode.label(),
            free_suffix,
            app_server_suffix
        )
    }
}

fn cliproxy_repo_home() -> Option<PathBuf> {
    let base_home = default_base_home();
    let candidates = [
        std::env::var("CLIPROXY_REPO_HOME").ok().map(PathBuf::from),
        std::env::var("CLIPROXY_HOME").ok().map(PathBuf::from),
        Some(base_home.join("Developer").join("cli-proxy-plus")),
        Some(base_home.join("cli-proxy-plus")),
    ];
    for candidate in candidates.into_iter().flatten() {
        if candidate.join("codex-usage").exists() {
            return Some(candidate.canonicalize().unwrap_or(candidate));
        }
    }
    None
}

fn cliproxy_state_home() -> Option<PathBuf> {
    let base_home = default_base_home();
    let candidates = [
        std::env::var("CLIPROXY_STATE_HOME").ok().map(PathBuf::from),
        std::env::var("CLIPROXY_HOME").ok().map(PathBuf::from),
        Some(base_home.join("cli-proxy-plus")),
        Some(base_home.join("Developer").join("cli-proxy-plus")),
    ];
    for candidate in candidates.into_iter().flatten() {
        if candidate.join("logs").exists() || candidate.join("auths").exists() {
            return Some(candidate.canonicalize().unwrap_or(candidate));
        }
    }
    None
}

fn quota_cache_candidate_score(path: &Path) -> (usize, usize, usize) {
    let Ok(contents) = fs::read_to_string(path) else {
        return (0, 0, 0);
    };
    let Ok(value) = serde_json::from_str::<Value>(&contents) else {
        return (0, 0, 0);
    };
    let Some(rows) = value.get("accounts").and_then(Value::as_array) else {
        return (0, 0, 0);
    };
    let lane_rows = rows
        .iter()
        .filter(|row| row.get("lane_key").and_then(Value::as_str).is_some())
        .count();
    let record_rows = rows
        .iter()
        .filter(|row| row.get("record_key").and_then(Value::as_str).is_some())
        .count();
    (lane_rows, record_rows, rows.len())
}

fn autodetect_quota_cache_file() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(state_home) = cliproxy_state_home() {
        candidates.push(state_home.join("logs").join("codex-usage.latest.json"));
    }
    if let Some(repo_home) = cliproxy_repo_home() {
        candidates.push(repo_home.join("logs").join("codex-usage.latest.json"));
    }
    candidates.sort();
    candidates.dedup();
    candidates
        .into_iter()
        .filter(|path| path.exists())
        .max_by(|left, right| {
            quota_cache_candidate_score(left)
                .cmp(&quota_cache_candidate_score(right))
                .then_with(|| {
                    left.metadata()
                        .and_then(|meta| meta.modified())
                        .ok()
                        .cmp(&right.metadata().and_then(|meta| meta.modified()).ok())
                })
        })
}

#[derive(Clone, Copy)]
struct TableLayout {
    label_w: u16,
    email_w: u16,
    flags_w: u16,
    last_w: u16,
    reset7_w: u16,
}

fn table_layout(width: u16) -> TableLayout {
    if width >= 165 {
        TableLayout {
            label_w: 14,
            email_w: 27,
            flags_w: 14,
            last_w: 16,
            reset7_w: 12,
        }
    } else if width >= 145 {
        TableLayout {
            label_w: 12,
            email_w: 24,
            flags_w: 12,
            last_w: 14,
            reset7_w: 11,
        }
    } else if width >= 125 {
        TableLayout {
            label_w: 10,
            email_w: 20,
            flags_w: 10,
            last_w: 12,
            reset7_w: 10,
        }
    } else {
        TableLayout {
            label_w: 8,
            email_w: 16,
            flags_w: 8,
            last_w: 10,
            reset7_w: 9,
        }
    }
}

fn badges(account: &Account) -> String {
    let mut items = Vec::new();
    if account.combined_pressure_score >= 10_000 {
        items.push("hot");
    } else if account.combined_pressure_score > 0 {
        items.push("busy");
    }
    if account.favorite {
        items.push("fav");
    }
    if account.active {
        items.push("active");
    }
    if account.touched {
        items.push("touched");
    }
    items.join(",")
}

fn render_percent(value: Option<i64>) -> String {
    value
        .map(|value| format!("{value}%"))
        .unwrap_or_else(|| "-".to_string())
}

fn quota_row(
    account_quota: Option<QuotaAccount>,
) -> (String, String, String, String, String, String) {
    let Some(account_quota) = account_quota else {
        return (
            "-".to_string(),
            "-".to_string(),
            "-".to_string(),
            String::new(),
            "-".to_string(),
            "-".to_string(),
        );
    };
    let quota = account_quota.quota;
    let alerts = account_quota
        .alerts
        .into_iter()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect::<Vec<_>>();
    if quota.get("error").is_some() && !quota.get("error").unwrap_or(&Value::Null).is_null() {
        return (
            "ERR".to_string(),
            "-".to_string(),
            "-".to_string(),
            "quota error".to_string(),
            "-".to_string(),
            "-".to_string(),
        );
    }

    let primary = quota.get("primary_window").cloned().unwrap_or(Value::Null);
    let secondary = quota
        .get("secondary_window")
        .cloned()
        .unwrap_or(Value::Null);
    let primary_left = render_percent(primary.get("remaining_percent").and_then(Value::as_i64));
    let secondary_left = render_percent(secondary.get("remaining_percent").and_then(Value::as_i64));
    let reset5 = format_reset(primary.get("reset_at"), false);
    let reset7 = format_reset(secondary.get("reset_at"), true);

    let plan_type = quota
        .get("plan_type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let state = if plan_type == "free" {
        "FREE"
    } else if alerts.iter().any(|item| item == "weekly-exhausted")
        || quota.get("allowed").and_then(Value::as_bool) == Some(false)
        || quota.get("limit_reached").and_then(Value::as_bool) == Some(true)
    {
        "STOP"
    } else if !alerts.is_empty() {
        "WARN"
    } else {
        "OK"
    };
    let detail = if state == "FREE" {
        "free plan".to_string()
    } else if state == "STOP" {
        if alerts.is_empty() {
            "blocked".to_string()
        } else {
            alerts.join(",")
        }
    } else if state == "WARN" {
        alerts.join(",")
    } else {
        plan_type.to_string()
    };
    (
        state.to_string(),
        primary_left,
        secondary_left,
        detail,
        reset5,
        reset7,
    )
}

fn format_reset(value: Option<&Value>, weekly: bool) -> String {
    let raw = value
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if raw.is_empty() {
        return "-".to_string();
    }
    let normalized = raw.replace('Z', "+00:00");
    match DateTime::parse_from_rfc3339(&normalized) {
        Ok(parsed) => {
            let local = parsed.with_timezone(&Local);
            if weekly {
                local.format("%b %d %H:%M").to_string()
            } else {
                local.format("%H:%M").to_string()
            }
        }
        Err(_) => raw,
    }
}

fn quota_state_rank(state: &str) -> i64 {
    match state {
        "STOP" => 0,
        "FREE" => 1,
        "ERR" => 2,
        "WARN" => 3,
        "OK" => 4,
        "-" => 5,
        _ => 6,
    }
}

fn parse_percent(text: &str) -> i64 {
    let value = text.trim().trim_end_matches('%');
    if value.is_empty() || value == "-" {
        -1
    } else {
        value.parse::<i64>().unwrap_or(-1)
    }
}

fn quota_style(account: &Account) -> Style {
    let mut style = match account.quota_state.as_str() {
        "OK" => Style::default().fg(Color::Green),
        "WARN" => Style::default().fg(Color::Yellow),
        "STOP" | "ERR" => Style::default().fg(Color::Red),
        "FREE" => Style::default().fg(Color::DarkGray),
        _ => Style::default(),
    };
    if account.combined_pressure_score >= 10_000 {
        style = style.bg(Color::Red).fg(Color::White);
    } else if account.combined_pressure_score > 0 {
        style = style.fg(Color::Cyan);
    }
    if account.quota_alert {
        style = style.add_modifier(Modifier::BOLD);
    }
    style
}

fn quota_popup_lines(account: &Account) -> Vec<String> {
    vec![
        format!("label: {}", account.label),
        format!("email: {}", account.email),
        format!("state: {}", account.quota_state),
        format!("5h left: {}", account.quota_5h),
        format!("5h reset: {}", account.quota_5h_reset),
        format!("7d left: {}", account.quota_7d),
        format!("7d reset: {}", account.quota_7d_reset),
        format!(
            "detail: {}",
            if account.quota_detail.is_empty() {
                "-"
            } else {
                &account.quota_detail
            }
        ),
    ]
}

fn app_server_popup_lines(account: &Account) -> Vec<String> {
    vec![
        format!("label: {}", account.label),
        format!("email: {}", account.email),
        format!(
            "combined pressure: {}",
            if account.combined_pressure_summary.is_empty() {
                "-"
            } else {
                &account.combined_pressure_summary
            }
        ),
        format!(
            "combined pressure score: {}",
            account.combined_pressure_score
        ),
        format!(
            "live codex processes: {}",
            if account.process_pressure_summary.is_empty() {
                "-"
            } else {
                &account.process_pressure_summary
            }
        ),
        format!("live process count: {}", account.live_codex_processes),
        format!(
            "session pressure: {}",
            if account.session_pressure_summary.is_empty() {
                "-"
            } else {
                &account.session_pressure_summary
            }
        ),
        format!("active hot sessions: {}", account.active_hot_sessions),
        format!("active warm sessions: {}", account.active_warm_sessions),
        format!("pinned sessions: {}", account.pinned_sessions),
        format!(
            "recent activity: {}",
            if account.recent_activity_summary.is_empty() {
                "-"
            } else {
                &account.recent_activity_summary
            }
        ),
        format!("recent hot events: {}", account.recent_hot_activity),
        format!("recent warm events: {}", account.recent_warm_activity),
        format!(
            "summary: {}",
            if account.app_server_summary.is_empty() {
                "-"
            } else {
                &account.app_server_summary
            }
        ),
        format!("live sockets: {}", account.app_server_live_sockets),
        format!("listeners: {}", account.app_server_listeners),
        format!(
            "managed instances: {}",
            account.app_server_managed_instances
        ),
        format!(
            "raw discovered total: {}",
            account.app_server_unmanaged_total
        ),
    ]
}

fn centered_rect(width_percent: u16, height: u16, area: Rect) -> Rect {
    let popup_width = area.width.saturating_mul(width_percent).saturating_div(100);
    let popup_height = height.min(area.height.saturating_sub(2).max(3));
    Rect {
        x: area.x + area.width.saturating_sub(popup_width) / 2,
        y: area.y + area.height.saturating_sub(popup_height) / 2,
        width: popup_width.max(20).min(area.width),
        height: popup_height,
    }
}

fn init_terminal() -> Result<Terminal<CrosstermBackend<Stdout>>> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    stdout.execute(EnterAlternateScreen)?;
    stdout.execute(cursor::Hide)?;
    let backend = CrosstermBackend::new(stdout);
    let terminal = Terminal::new(backend)?;
    Ok(terminal)
}

fn restore_terminal(terminal: &mut Terminal<CrosstermBackend<Stdout>>) -> Result<()> {
    disable_raw_mode()?;
    terminal.backend_mut().execute(cursor::Show)?;
    terminal.backend_mut().execute(LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    Ok(())
}
