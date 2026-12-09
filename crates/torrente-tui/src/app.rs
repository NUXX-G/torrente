//! Application state and input handling (no drawing here).

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use ratatui::layout::Rect;
use torrente_core::api::{
    AddRequest, AddSource, Api, Detail, Priority, PrivacyChange, QuarantineAction, QuarantineItem,
    Status, TorrentInfo,
};
use torrente_core::config::{IdentityMode, TunnelProfile};

use crate::auto::{RssState, ScheduleState, SearchState, Task};
use crate::i18n::I18n;
use crate::theme::Theme;

pub const HISTORY: usize = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Torrents,
    Search,
    Rss,
    Quarantine,
    Scheduler,
    Settings,
}

impl Screen {
    pub const ALL: [Screen; 6] = [
        Screen::Torrents,
        Screen::Search,
        Screen::Rss,
        Screen::Quarantine,
        Screen::Scheduler,
        Screen::Settings,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Screen::Torrents => "screen.torrents",
            Screen::Search => "screen.search",
            Screen::Rss => "screen.rss",
            Screen::Quarantine => "screen.quarantine",
            Screen::Scheduler => "screen.scheduler",
            Screen::Settings => "screen.settings",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Files,
    Peers,
    Trackers,
    Pieces,
    Info,
}

impl Tab {
    pub const ALL: [Tab; 5] = [
        Tab::Files,
        Tab::Peers,
        Tab::Trackers,
        Tab::Pieces,
        Tab::Info,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Tab::Files => "tab.files",
            Tab::Peers => "tab.peers",
            Tab::Trackers => "tab.trackers",
            Tab::Pieces => "tab.pieces",
            Tab::Info => "tab.info",
        }
    }

    fn index(self) -> usize {
        Tab::ALL.iter().position(|t| *t == self).unwrap_or(0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Modal {
    None,
    Help,
    Add {
        input: String,
        error: Option<String>,
    },
    Remove {
        id: String,
        name: String,
    },
    Quit,
    /// Tunnel profile chooser; `sel` indexes `TunnelProfile::ALL`.
    Profile {
        sel: usize,
    },
    /// Confirm throwing away the persistent identity.
    Regenerate,
    /// Confirm releasing a flagged torrent from quarantine.
    QRelease {
        id: String,
        name: String,
    },
    /// Confirm deleting a quarantined torrent and its files.
    QDelete {
        id: String,
        name: String,
    },
    /// New RSS feed: address and (optional) words to download automatically.
    RssAdd {
        url: String,
        include: String,
        /// 0 = address, 1 = words.
        field: u8,
        error: Option<String>,
    },
    RssRemove {
        url: String,
    },
}

/// What the event loop must do after an input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    None,
    Refresh,
    Quit,
}

/// Screen regions recorded while drawing, for mouse hit-testing.
#[derive(Debug, Clone, Default)]
pub struct Hits {
    pub list: Rect,
    pub list_offset: usize,
    pub tabs: Vec<(Rect, Tab)>,
    pub screens: Vec<(Rect, Screen)>,
    pub files: Rect,
    pub files_offset: usize,
}

pub struct App {
    pub api: Arc<dyn Api>,
    pub i18n: I18n,
    pub theme: Theme,
    pub vim: bool,
    pub mouse: bool,
    pub screen: Screen,
    pub tab: Tab,
    pub modal: Modal,
    pub status: Option<Status>,
    pub torrents: Vec<TorrentInfo>,
    pub selected: usize,
    pub detail: Option<Detail>,
    pub file_sel: usize,
    pub history: VecDeque<(u64, u64)>,
    pub message: Option<(String, bool, Instant)>,
    pub connected: bool,
    pub hits: Hits,
    /// When true, quitting asks first (the service runs inside this process).
    pub owns_service: bool,
    pub quarantine: Vec<QuarantineItem>,
    pub q_sel: usize,
    pub search: SearchState,
    pub rss: RssState,
    pub schedule: ScheduleState,
    pub tasks: Vec<Task>,
}

impl App {
    pub fn new(api: Arc<dyn Api>, i18n: I18n, theme: Theme, vim: bool, mouse: bool) -> App {
        App {
            api,
            i18n,
            theme,
            vim,
            mouse,
            screen: Screen::Torrents,
            tab: Tab::Files,
            modal: Modal::None,
            status: None,
            torrents: Vec::new(),
            selected: 0,
            detail: None,
            file_sel: 0,
            history: VecDeque::with_capacity(HISTORY),
            quarantine: Vec::new(),
            q_sel: 0,
            search: SearchState::default(),
            rss: RssState::default(),
            schedule: ScheduleState::default(),
            tasks: Vec::new(),
            message: None,
            connected: true,
            hits: Hits::default(),
            owns_service: false,
        }
    }

    pub fn t<'a>(&'a self, key: &'a str) -> &'a str {
        self.i18n.t(key)
    }

    pub fn current(&self) -> Option<&TorrentInfo> {
        self.torrents.get(self.selected)
    }

    pub fn info(&mut self, text: impl Into<String>) {
        self.message = Some((text.into(), false, Instant::now()));
    }

    pub fn error(&mut self, text: impl Into<String>) {
        self.message = Some((text.into(), true, Instant::now()));
    }

    pub fn visible_message(&self) -> Option<(&str, bool)> {
        self.message
            .as_ref()
            .filter(|(_, err, t)| {
                t.elapsed()
                    < if *err {
                        Duration::from_secs(8)
                    } else {
                        Duration::from_secs(4)
                    }
            })
            .map(|(m, e, _)| (m.as_str(), *e))
    }

    /// Fetches status, list and the selected torrent's detail.
    pub async fn refresh(&mut self) {
        self.poll_tasks().await;
        match self.api.status().await {
            Ok(s) => {
                if self.history.len() == HISTORY {
                    self.history.pop_front();
                }
                self.history.push_back((s.down_rate, s.up_rate));
                self.status = Some(s);
                self.connected = true;
            }
            Err(_) => {
                if self.connected {
                    let m = self.t("msg.disconnected").to_owned();
                    self.error(m);
                }
                self.connected = false;
                return;
            }
        }
        if let Ok(list) = self.api.list().await {
            let keep = self.current().map(|t| t.id.clone());
            self.torrents = list;
            if let Some(id) = keep {
                if let Some(i) = self.torrents.iter().position(|t| t.id == id) {
                    self.selected = i;
                }
            }
            self.selected = self.selected.min(self.torrents.len().saturating_sub(1));
        }
        if self.screen == Screen::Quarantine {
            if let Ok(q) = self.api.quarantine().await {
                self.quarantine = q;
                self.q_sel = self.q_sel.min(self.quarantine.len().saturating_sub(1));
            }
        }
        if self.screen == Screen::Rss {
            if let Ok(f) = self.api.rss().await {
                self.rss.feeds = f;
                self.rss.feed = self.rss.feed.min(self.rss.feeds.len().saturating_sub(1));
                let items = self
                    .rss
                    .feeds
                    .get(self.rss.feed)
                    .map_or(0, |f| f.items.len());
                self.rss.item = self.rss.item.min(items.saturating_sub(1));
            }
        }
        if self.screen == Screen::Scheduler {
            if let Ok(st) = self.api.schedule().await {
                self.schedule.sel = self
                    .schedule
                    .sel
                    .min(st.config.rules.len().saturating_sub(1));
                self.schedule.status = Some(st);
            }
        }
        let id = self.current().map(|t| t.id.clone());
        self.detail = match id {
            Some(id) => self.api.detail(&id).await.ok(),
            None => None,
        };
        if let Some(d) = &self.detail {
            self.file_sel = self.file_sel.min(d.files.len().saturating_sub(1));
        }
    }

    fn select(&mut self, i: usize) {
        if !self.torrents.is_empty() {
            let new = i.min(self.torrents.len() - 1);
            if new != self.selected {
                self.selected = new;
                self.file_sel = 0;
                self.detail = None;
            }
        }
    }

    fn move_sel(&mut self, delta: isize) {
        let i = (self.selected as isize + delta).max(0) as usize;
        self.select(i);
    }

    fn next_tab(&mut self, forward: bool) {
        let n = Tab::ALL.len();
        let i = self.tab.index();
        self.tab = Tab::ALL[if forward {
            (i + 1) % n
        } else {
            (i + n - 1) % n
        }];
    }

    /// Switches to screen `n` (1-based, as on the F keys).
    fn go_screen(&mut self, n: usize) -> Action {
        self.screen = Screen::ALL[n.clamp(1, Screen::ALL.len()) - 1];
        if self.screen == Screen::Search && self.search.input.is_empty() {
            self.search.editing = true;
        }
        Action::Refresh
    }

    pub async fn handle(&mut self, ev: Event) -> Action {
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.key(k).await,
            Event::Mouse(m) if self.mouse => {
                let (x, y) = (m.column, m.row);
                match m.kind {
                    MouseEventKind::ScrollDown => {
                        self.move_sel(1);
                        Action::Refresh
                    }
                    MouseEventKind::ScrollUp => {
                        self.move_sel(-1);
                        Action::Refresh
                    }
                    MouseEventKind::Down(MouseButton::Left) => self.click(x, y),
                    _ => Action::None,
                }
            }
            Event::Paste(text) => {
                if let Modal::Add { input, .. } = &mut self.modal {
                    input.push_str(text.trim());
                }
                Action::None
            }
            Event::Resize(..) => Action::None,
            _ => Action::None,
        }
    }

    fn click(&mut self, x: u16, y: u16) -> Action {
        let inside = |r: Rect| x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height;
        if self.modal != Modal::None {
            return Action::None;
        }
        if let Some((_, s)) = self.hits.screens.iter().find(|(r, _)| inside(*r)) {
            self.screen = *s;
            return Action::None;
        }
        if let Some((_, t)) = self.hits.tabs.iter().find(|(r, _)| inside(*r)) {
            self.tab = *t;
            return Action::None;
        }
        let l = self.hits.list;
        // First row of the table is the header.
        if inside(l) && y > l.y {
            let row = (y - l.y - 1) as usize + self.hits.list_offset;
            if row < self.torrents.len() {
                self.select(row);
                return Action::Refresh;
            }
        }
        let f = self.hits.files;
        if self.tab == Tab::Files && inside(f) && y > f.y {
            self.file_sel = (y - f.y - 1) as usize + self.hits.files_offset;
        }
        Action::None
    }

    async fn key(&mut self, k: KeyEvent) -> Action {
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
            return Action::Quit;
        }
        match self.modal.clone() {
            Modal::Help => {
                self.modal = Modal::None;
                return Action::None;
            }
            Modal::Add { input, .. } => return self.key_add(k, input).await,
            Modal::Remove { id, .. } => return self.key_remove(k, &id).await,
            Modal::Profile { sel } => return self.key_profile(k, sel).await,
            Modal::Regenerate => {
                self.modal = Modal::None;
                if matches!(
                    k.code,
                    KeyCode::Char('y' | 'Y' | 's' | 'S') | KeyCode::Enter
                ) {
                    let r = self
                        .api
                        .set_privacy(PrivacyChange {
                            regenerate_identity: true,
                            ..PrivacyChange::default()
                        })
                        .await;
                    self.report(r.map(|_| "msg.identity_new"));
                }
                return Action::Refresh;
            }
            Modal::QRelease { id, .. } | Modal::QDelete { id, .. } => {
                let release = matches!(self.modal, Modal::QRelease { .. });
                self.modal = Modal::None;
                if matches!(k.code, KeyCode::Char('y' | 'Y' | 's' | 'S')) {
                    let (act, msg) = if release {
                        (QuarantineAction::Release, "msg.released")
                    } else {
                        (QuarantineAction::Delete, "msg.deleted")
                    };
                    let r = self.api.quarantine_act(&id, act).await;
                    self.report(r.map(|_| msg));
                }
                return Action::Refresh;
            }
            Modal::RssAdd {
                url,
                include,
                field,
                ..
            } => return self.key_rss_add(k, url, include, field).await,
            Modal::RssRemove { url } => {
                self.modal = Modal::None;
                if matches!(k.code, KeyCode::Char('y' | 'Y' | 's' | 'S')) {
                    let r = self.api.rss_remove_feed(&url).await;
                    self.report(r.map(|_| "rss.removed"));
                }
                return Action::Refresh;
            }
            Modal::Quit => {
                return match k.code {
                    KeyCode::Char('y' | 'Y' | 's' | 'S') | KeyCode::Enter => Action::Quit,
                    _ => {
                        self.modal = Modal::None;
                        Action::None
                    }
                }
            }
            Modal::None => {}
        }
        if self.screen == Screen::Search && self.search.editing {
            return self.key_search_input(k);
        }
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        match k.code {
            KeyCode::Char('q') => {
                if self.owns_service {
                    self.modal = Modal::Quit;
                    Action::None
                } else {
                    Action::Quit
                }
            }
            KeyCode::Char('?') | KeyCode::F(12) => {
                self.modal = Modal::Help;
                Action::None
            }
            // Alt+1..6 too: some terminals keep F1/F11 for themselves.
            KeyCode::F(n @ 1..=6) => self.go_screen(n as usize),
            KeyCode::Char(c @ '1'..='6') if k.modifiers.contains(KeyModifiers::ALT) => {
                self.go_screen(c as usize - '0' as usize)
            }
            KeyCode::Char('T') => {
                self.theme = self.theme.toggled();
                Action::None
            }
            KeyCode::Char('t') => {
                let current = self
                    .status
                    .as_ref()
                    .and_then(|s| {
                        TunnelProfile::ALL.iter().position(|p| {
                            torrente_core::service::profile_name(*p) == s.tunnel_profile
                        })
                    })
                    .unwrap_or(0);
                self.modal = Modal::Profile { sel: current };
                Action::None
            }
            KeyCode::Char('i') if self.screen == Screen::Settings => {
                let next = match self.status.as_ref().map(|s| s.identity.as_str()) {
                    Some("persistent") => IdentityMode::Ephemeral,
                    _ => IdentityMode::Persistent,
                };
                let r = self
                    .api
                    .set_privacy(PrivacyChange {
                        identity: Some(next),
                        ..PrivacyChange::default()
                    })
                    .await;
                self.report(r.map(|_| "msg.identity_changed"));
                Action::Refresh
            }
            KeyCode::Char('R') if self.screen == Screen::Settings => {
                if self
                    .status
                    .as_ref()
                    .is_some_and(|s| s.identity == "persistent")
                {
                    self.modal = Modal::Regenerate;
                } else {
                    let m = self.t("msg.identity_ephemeral").to_owned();
                    self.info(m);
                }
                Action::None
            }
            _ if self.screen == Screen::Quarantine => self.key_quarantine(k).await,
            _ if self.screen == Screen::Search => self.key_search(k).await,
            _ if self.screen == Screen::Rss => self.key_rss(k).await,
            _ if self.screen == Screen::Scheduler => self.key_schedule(k).await,
            _ if self.screen != Screen::Torrents => Action::None,
            KeyCode::Up if shift && self.tab == Tab::Files => {
                self.file_sel = self.file_sel.saturating_sub(1);
                Action::None
            }
            KeyCode::Down if shift && self.tab == Tab::Files => {
                let n = self.detail.as_ref().map(|d| d.files.len()).unwrap_or(0);
                self.file_sel = (self.file_sel + 1).min(n.saturating_sub(1));
                Action::None
            }
            KeyCode::Up => {
                self.move_sel(-1);
                Action::Refresh
            }
            KeyCode::Down => {
                self.move_sel(1);
                Action::Refresh
            }
            KeyCode::Char('k') if self.vim => {
                self.move_sel(-1);
                Action::Refresh
            }
            KeyCode::Char('j') if self.vim => {
                self.move_sel(1);
                Action::Refresh
            }
            KeyCode::PageUp => {
                self.move_sel(-10);
                Action::Refresh
            }
            KeyCode::PageDown => {
                self.move_sel(10);
                Action::Refresh
            }
            KeyCode::Home => {
                self.select(0);
                Action::Refresh
            }
            KeyCode::Char('g') if self.vim => {
                self.select(0);
                Action::Refresh
            }
            KeyCode::End => {
                self.select(usize::MAX);
                Action::Refresh
            }
            KeyCode::Char('G') if self.vim => {
                self.select(usize::MAX);
                Action::Refresh
            }
            KeyCode::Tab | KeyCode::Right => {
                self.next_tab(true);
                Action::None
            }
            KeyCode::BackTab | KeyCode::Left => {
                self.next_tab(false);
                Action::None
            }
            KeyCode::Char('l') if self.vim => {
                self.next_tab(true);
                Action::None
            }
            KeyCode::Char('h') if self.vim => {
                self.next_tab(false);
                Action::None
            }
            KeyCode::Char(c @ '1'..='5') => {
                self.tab = Tab::ALL[(c as u8 - b'1') as usize];
                Action::None
            }
            KeyCode::Char('a') => {
                self.modal = Modal::Add {
                    input: String::new(),
                    error: None,
                };
                Action::None
            }
            _ => self.key_torrent(k).await,
        }
    }

    async fn key_profile(&mut self, k: KeyEvent, sel: usize) -> Action {
        let n = TunnelProfile::ALL.len();
        match k.code {
            KeyCode::Up => {
                self.modal = Modal::Profile {
                    sel: (sel + n - 1) % n,
                }
            }
            KeyCode::Down | KeyCode::Char('t') | KeyCode::Tab => {
                self.modal = Modal::Profile { sel: (sel + 1) % n }
            }
            KeyCode::Char(c @ '1'..='4') => {
                self.modal = Modal::Profile {
                    sel: (c as u8 - b'1') as usize,
                }
            }
            KeyCode::Enter => {
                self.modal = Modal::None;
                let r = self
                    .api
                    .set_privacy(PrivacyChange {
                        profile: Some(TunnelProfile::ALL[sel]),
                        ..PrivacyChange::default()
                    })
                    .await;
                self.report(r.map(|_| "msg.profile_changed"));
                return Action::Refresh;
            }
            _ => self.modal = Modal::None,
        }
        Action::None
    }

    /// Shows the outcome of an API call in the message line.
    async fn key_quarantine(&mut self, k: KeyEvent) -> Action {
        let n = self.quarantine.len();
        let up = matches!(k.code, KeyCode::Up) || (self.vim && k.code == KeyCode::Char('k'));
        let down = matches!(k.code, KeyCode::Down) || (self.vim && k.code == KeyCode::Char('j'));
        if up {
            self.q_sel = self.q_sel.saturating_sub(1);
            return Action::None;
        }
        if down {
            self.q_sel = (self.q_sel + 1).min(n.saturating_sub(1));
            return Action::None;
        }
        let Some(item) = self.quarantine.get(self.q_sel).cloned() else {
            return Action::None;
        };
        let decided = matches!(item.status.as_str(), "held" | "kept");
        match k.code {
            KeyCode::Char('r') | KeyCode::Enter => {
                if decided {
                    self.modal = Modal::QRelease {
                        id: item.id,
                        name: item.name,
                    };
                } else {
                    let m = self.t("quarantine.busy").to_owned();
                    self.info(m);
                }
                Action::None
            }
            KeyCode::Char('K') => {
                if decided {
                    let r = self
                        .api
                        .quarantine_act(&item.id, QuarantineAction::Keep)
                        .await;
                    self.report(r.map(|_| "msg.kept"));
                } else {
                    let m = self.t("quarantine.busy").to_owned();
                    self.info(m);
                }
                Action::Refresh
            }
            KeyCode::Delete | KeyCode::Char('x') => {
                self.modal = Modal::QDelete {
                    id: item.id,
                    name: item.name,
                };
                Action::None
            }
            _ => Action::None,
        }
    }

    pub(crate) fn report(&mut self, r: torrente_core::api::ApiResult<&str>) {
        match r {
            Ok(key) => {
                let m = self.t(key).to_owned();
                self.info(m);
            }
            Err(e) => self.error(e.to_string()),
        }
    }

    /// Keys acting on the selected torrent.
    async fn key_torrent(&mut self, k: KeyEvent) -> Action {
        let Some(t) = self.current().cloned() else {
            return Action::None;
        };
        let res = match k.code {
            KeyCode::Char('p') | KeyCode::Char(' ') => {
                let paused = t.state == torrente_core::api::State::Paused;
                let r = if paused {
                    self.api.resume(&t.id).await
                } else {
                    self.api.pause(&t.id).await
                };
                r.map(|_| if paused { "msg.resumed" } else { "msg.paused" })
            }
            KeyCode::Char('d') | KeyCode::Delete => {
                self.modal = Modal::Remove {
                    id: t.id.clone(),
                    name: t.name.clone(),
                };
                return Action::None;
            }
            KeyCode::Char('r') => self.api.recheck(&t.id).await.map(|_| "msg.recheck"),
            KeyCode::Char('s') => {
                let on = !t.sequential;
                self.api.set_sequential(&t.id, on).await.map(|_| {
                    if on {
                        "msg.seq_on"
                    } else {
                        "msg.seq_off"
                    }
                })
            }
            KeyCode::Char('u') => self.api.announce(&t.id).await.map(|_| ""),
            KeyCode::Char('+') => self.api.move_in_queue(&t.id, true).await.map(|_| ""),
            KeyCode::Char('-') => self.api.move_in_queue(&t.id, false).await.map(|_| ""),
            KeyCode::Char('f') if self.tab == Tab::Files => {
                let Some(f) = self
                    .detail
                    .as_ref()
                    .and_then(|d| d.files.get(self.file_sel))
                else {
                    return Action::None;
                };
                let next = match f.priority {
                    Priority::Normal => Priority::High,
                    Priority::High => Priority::Skip,
                    Priority::Skip => Priority::Normal,
                };
                self.api
                    .set_file_priority(&t.id, self.file_sel, next)
                    .await
                    .map(|_| "")
            }
            KeyCode::Char('m') => {
                self.tab = Tab::Info;
                Ok("msg.copied")
            }
            _ => return Action::None,
        };
        match res {
            Ok(key) if !key.is_empty() => {
                let m = self.t(key).to_owned();
                self.info(m);
            }
            Ok(_) => {}
            Err(e) => self.error(format!("{}: {e}", self.t("msg.error"))),
        }
        Action::Refresh
    }

    async fn key_add(&mut self, k: KeyEvent, mut input: String) -> Action {
        match k.code {
            KeyCode::Esc => {
                self.modal = Modal::None;
                return Action::None;
            }
            KeyCode::Enter => {
                match self.add(input.trim()).await {
                    Ok(name) => {
                        self.modal = Modal::None;
                        self.info(format!("{}: {name}", self.t("add.added")));
                        return Action::Refresh;
                    }
                    Err(e) => {
                        self.modal = Modal::Add {
                            input,
                            error: Some(e),
                        };
                    }
                }
                return Action::None;
            }
            KeyCode::Backspace => {
                input.pop();
            }
            KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => input.clear(),
            KeyCode::Char(c) => input.push(c),
            _ => {}
        }
        self.modal = Modal::Add { input, error: None };
        Action::None
    }

    async fn add(&self, input: &str) -> Result<String, String> {
        let input = input.trim_matches('"');
        let source = if input.starts_with("magnet:") {
            AddSource::Magnet(input.to_owned())
        } else if !input.is_empty() {
            let p = Path::new(input);
            if !p.is_file() {
                return Err(self.t("add.not_found").to_owned());
            }
            let bytes = std::fs::read(p).map_err(|e| e.to_string())?;
            AddSource::Torrent(bytes)
        } else {
            return Err(self.t("add.invalid").to_owned());
        };
        self.api
            .add(AddRequest {
                source,
                save_dir: None,
                paused: false,
                sequential: None,
                choose_files: false,
                network: Default::default(),
            })
            .await
            .map_err(|e| e.0)
    }

    async fn key_remove(&mut self, k: KeyEvent, id: &str) -> Action {
        let delete = match k.code {
            KeyCode::Char('r') | KeyCode::Enter => false,
            KeyCode::Char('D') => true,
            _ => {
                self.modal = Modal::None;
                return Action::None;
            }
        };
        self.modal = Modal::None;
        match self.api.remove(id, delete).await {
            Ok(()) => {
                let m = self.t("remove.done").to_owned();
                self.info(m);
            }
            Err(e) => self.error(format!("{}: {e}", self.t("msg.error"))),
        }
        Action::Refresh
    }
}
