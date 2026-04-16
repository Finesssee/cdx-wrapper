use std::fs;
use std::io::{self, IsTerminal, Stdout};
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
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
use serde_json::Value;

#[path = "cdx_panel/quota_cache.rs"]
mod quota_cache;
#[path = "cdx_panel/render.rs"]
mod render;
#[path = "cdx_panel/terminal.rs"]
mod terminal;
#[path = "cdx_panel/types.rs"]
mod types;

use quota_cache::autodetect_quota_cache_file;
use render::{
    app_server_popup_lines, badges, centered_rect, parse_percent, quota_popup_lines, quota_row,
    quota_state_rank, quota_style, table_layout,
};
use terminal::{init_terminal, restore_terminal};
use types::{Account, QuotaAccount, QuotaSnapshot, SortMode};

#[derive(Parser)]
#[command(name = "cdx-panel")]
struct Cli {
    #[arg(default_value = "codex-account")]
    wrapper_bin: String,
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
