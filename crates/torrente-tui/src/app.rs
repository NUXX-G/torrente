//! Application state and input handling (no drawing here).

use std::collections::{HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use ratatui::layout::Rect;
use torrente_core::api::{
    AddRequest, AddSource, Api, Detail, Net, Priority, PrivacyChange, QuarantineAction,
    QuarantineItem, Status, TorrentInfo,
};
use torrente_core::config::{ClearnetRoute, IdentityMode, TunnelProfile};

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
    /// Move a torrent to the other network: offered after a while without peers on I2P
    /// (`offer`), or asked for with the n key.
    Network {
        id: String,
        name: String,
        to: Net,
        offer: bool,
    },
    /// Pick the files to download before the torrent starts.
    Files {
        id: String,
        name: String,
        files: Vec<(String, u64)>,
        wanted: Vec<bool>,
        sel: usize,
    },
    /// Address of the SOCKS5 proxy for the normal network.
    Proxy {
        input: String,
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
    /// Torrents already offered the normal network (the offer comes once).
    pub offered: HashSet<String>,
    /// Torrents whose file chooser was already shown.
    pub asked_files: HashSet<String>,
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
            offered: HashSet::new(),
            asked_files: HashSet::new(),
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
        self.prompt_pending().await;
    }

    /// Opens, once per torrent, the dialogs that need the user: the file chooser, and the
    /// offer of the normal network after a while without peers on I2P.
    async fn prompt_pending(&mut self) {
        if self.modal != Modal::None || (self.screen == Screen::Search && self.search.editing) {
            return;
        }
        let waiting: Vec<(String, String)> = self
            .torrents
            .iter()
            .filter(|t| t.awaiting_files && !self.asked_files.contains(&t.id))
            .map(|t| (t.id.clone(), t.name.clone()))
            .collect();
        for (id, name) in waiting {
            if self.open_file_chooser(&id, &name).await {
                return;
            }
        }
        let after = self
            .status
            .as_ref()
            .map_or(0, |s| s.clearnet.offer_after_secs);
        if after == 0 {
            return;
        }
        let lonely = self.torrents.iter().find(|t| {
            t.network == Net::I2p
                && t.progress < 1.0
                && t.no_peers_secs.is_some_and(|s| s >= after)
                && !self.offered.contains(&t.id)
        });
        if let Some(t) = lonely {
            let (id, name) = (t.id.clone(), t.name.clone());
            self.offered.insert(id.clone());
            self.modal = Modal::Network {
                id,
                name,
                to: Net::Clear,
                offer: true,
            };
        }
    }

    /// Shows the file chooser once the file list is known (magnets: after the metadata).
    async fn open_file_chooser(&mut self, id: &str, name: &str) -> bool {
        let Ok(d) = self.api.detail(id).await else {
            return false;
        };
        if d.files.is_empty() {
            return false;
        }
        self.asked_files.insert(id.to_owned());
        let files: Vec<(String, u64)> = d
            .files
            .iter()
            .map(|f| (f.path.display().to_string(), f.size))
            .collect();
        self.modal = Modal::Files {
            id: id.to_owned(),
            name: name.to_owned(),
            wanted: vec![true; files.len()],
            files,
            sel: 0,
        };
        true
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
            Event::Paste(text) => self.paste(&text).await,
            Event::Resize(..) => Action::None,
            _ => Action::None,
        }
    }

    /// Pasted text, or a file dropped on the terminal (terminals paste its path): a magnet,
    /// a .torrent file or an .i2p link is added at once.
    async fn paste(&mut self, text: &str) -> Action {
        let text = text.trim();
        match &mut self.modal {
            Modal::Add { input, .. } | Modal::Proxy { input, .. } => {
                input.push_str(text);
                return Action::None;
            }
            Modal::None => {}
            _ => return Action::None,
        }
        if self.screen == Screen::Search && self.search.editing {
            self.search.input.push_str(text);
            return Action::None;
        }
        let item = clean_dropped(text);
        if !addable(&item) {
            return Action::None;
        }
        match self.add(&item).await {
            Ok(name) => {
                self.info(format!("{}: {name}", self.t("add.added")));
                Action::Refresh
            }
            Err(e) => {
                self.modal = Modal::Add {
                    input: item,
                    error: Some(e),
                };
                Action::None
            }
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
            Modal::Network { id, to, offer, .. } => {
                self.modal = Modal::None;
                if matches!(
                    k.code,
                    KeyCode::Char('y' | 'Y' | 's' | 'S') | KeyCode::Enter
                ) {
                    let r = self.api.set_network(&id, to).await;
                    self.report(r.map(|_| match to {
                        Net::Clear => "net.moved_clear",
                        Net::I2p => "net.moved_i2p",
                    }));
                    return Action::Refresh;
                }
                if offer {
                    let m = self.t("net.keep_waiting").to_owned();
                    self.info(m);
                }
                return Action::None;
            }
            Modal::Files { .. } => return self.key_files(k).await,
            Modal::Proxy { input, .. } => return self.key_proxy(k, input).await,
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
            KeyCode::Char('c') if self.screen == Screen::Settings => self.cycle_route().await,
            KeyCode::Char('o') if self.screen == Screen::Settings => {
                self.update_clearnet(|c| {
                    c.offer_after_secs = if c.offer_after_secs == 0 { 60 } else { 0 };
                })
                .await;
                Action::Refresh
            }
            KeyCode::Char('x') if self.screen == Screen::Settings => {
                self.modal = Modal::Proxy {
                    input: String::new(),
                    error: None,
                };
                Action::None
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
            KeyCode::Char('n') => {
                let to = match t.network {
                    Net::I2p => Net::Clear,
                    Net::Clear => Net::I2p,
                };
                self.modal = Modal::Network {
                    id: t.id.clone(),
                    name: t.name.clone(),
                    to,
                    offer: false,
                };
                return Action::None;
            }
            KeyCode::Enter | KeyCode::Char('c') if t.awaiting_files => {
                if !self.open_file_chooser(&t.id, &t.name).await {
                    let m = self.t("files.waiting_metadata").to_owned();
                    self.info(m);
                }
                return Action::None;
            }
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

    async fn key_files(&mut self, k: KeyEvent) -> Action {
        let Modal::Files {
            id,
            name,
            files,
            mut wanted,
            mut sel,
        } = self.modal.clone()
        else {
            return Action::None;
        };
        let last = files.len().saturating_sub(1);
        match k.code {
            KeyCode::Up => sel = sel.saturating_sub(1),
            KeyCode::Char('k') if self.vim => sel = sel.saturating_sub(1),
            KeyCode::Down => sel = (sel + 1).min(last),
            KeyCode::Char('j') if self.vim => sel = (sel + 1).min(last),
            KeyCode::PageUp => sel = sel.saturating_sub(10),
            KeyCode::PageDown => sel = (sel + 10).min(last),
            KeyCode::Home => sel = 0,
            KeyCode::End => sel = last,
            KeyCode::Char(' ') => {
                if let Some(w) = wanted.get_mut(sel) {
                    *w = !*w;
                }
            }
            KeyCode::Char('a') => wanted.iter_mut().for_each(|w| *w = true),
            KeyCode::Char('n') => wanted.iter_mut().for_each(|w| *w = false),
            KeyCode::Esc => {
                self.modal = Modal::None;
                let m = self.t("files.later").to_owned();
                self.info(m);
                return Action::None;
            }
            KeyCode::Enter => {
                if !wanted.iter().any(|w| *w) {
                    let m = self.t("files.none").to_owned();
                    self.error(m);
                } else {
                    self.modal = Modal::None;
                    let r = self.api.choose_files(&id, wanted).await;
                    self.report(r.map(|_| "files.started"));
                    return Action::Refresh;
                }
            }
            _ => {}
        }
        self.modal = Modal::Files {
            id,
            name,
            files,
            wanted,
            sel,
        };
        Action::None
    }

    async fn key_proxy(&mut self, k: KeyEvent, mut input: String) -> Action {
        match k.code {
            KeyCode::Esc => {
                self.modal = Modal::None;
                return Action::None;
            }
            KeyCode::Enter => {
                let addr = input.trim().to_owned();
                let r = self
                    .apply_clearnet(|c| {
                        c.proxy = (!addr.is_empty()).then(|| addr.clone());
                        c.route = if addr.is_empty() {
                            ClearnetRoute::Direct
                        } else {
                            ClearnetRoute::Proxy
                        };
                    })
                    .await;
                match r {
                    Ok(()) => {
                        self.modal = Modal::None;
                        let m = self.t("clearnet.saved").to_owned();
                        self.info(m);
                        return Action::Refresh;
                    }
                    Err(e) => {
                        self.modal = Modal::Proxy {
                            input,
                            error: Some(e),
                        };
                        return Action::None;
                    }
                }
            }
            KeyCode::Backspace => {
                input.pop();
            }
            KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => input.clear(),
            KeyCode::Char(c) => input.push(c),
            _ => {}
        }
        self.modal = Modal::Proxy { input, error: None };
        Action::None
    }

    /// Direct → proxy → Tor → direct. The proxy needs an address first.
    async fn cycle_route(&mut self) -> Action {
        let Ok(cfg) = self.api.clearnet_config().await else {
            return Action::None;
        };
        let next = match cfg.route {
            ClearnetRoute::Direct => ClearnetRoute::Proxy,
            ClearnetRoute::Proxy => ClearnetRoute::Tor,
            ClearnetRoute::Tor => ClearnetRoute::Direct,
        };
        if next == ClearnetRoute::Proxy && cfg.proxy.as_deref().is_none_or(str::is_empty) {
            self.modal = Modal::Proxy {
                input: String::new(),
                error: None,
            };
            return Action::None;
        }
        self.update_clearnet(|c| c.route = next).await;
        Action::Refresh
    }

    async fn update_clearnet(&mut self, change: impl FnOnce(&mut torrente_core::config::Clearnet)) {
        let r = self.apply_clearnet(change).await;
        match r {
            Ok(()) => {
                let m = self.t("clearnet.saved").to_owned();
                self.info(m);
            }
            Err(e) => self.error(e),
        }
    }

    async fn apply_clearnet(
        &self,
        change: impl FnOnce(&mut torrente_core::config::Clearnet),
    ) -> Result<(), String> {
        let mut cfg = self.api.clearnet_config().await.map_err(|e| e.0)?;
        change(&mut cfg);
        self.api.set_clearnet(cfg).await.map_err(|e| e.0)
    }

    async fn add(&self, input: &str) -> Result<String, String> {
        let input = clean_dropped(input);
        let input = input.as_str();
        let source = if input
            .get(..7)
            .is_some_and(|p| p.eq_ignore_ascii_case("magnet:"))
        {
            AddSource::Magnet(input.to_owned())
        } else if is_link(input) {
            AddSource::Link(input.to_owned())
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
                choose_files: true,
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

/// A dropped file arrives as its path, sometimes quoted (`"C:\a b.torrent"`, `'/a b'`) or
/// as a `file://` URL; pasted text is trimmed.
pub(crate) fn clean_dropped(text: &str) -> String {
    let t = text.trim();
    let t = t.strip_prefix("& ").unwrap_or(t); // PowerShell drops `& 'path'`
    let t = t
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| t.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(t);
    if let Some(rest) = t.strip_prefix("file://") {
        let path = rest
            .strip_prefix('/')
            .filter(|r| r.get(1..2) == Some(":"))
            .unwrap_or(rest);
        return percent_decode(path);
    }
    t.to_owned()
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn is_link(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    l.starts_with("http://") || l.starts_with("https://")
}

/// Whether pasted text is something to add: a magnet, a .torrent file or a web link.
pub(crate) fn addable(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    if s.contains('\n') {
        return false;
    }
    l.starts_with("magnet:?") || is_link(s) || (l.ends_with(".torrent") && Path::new(s).is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_paths_and_links() {
        assert_eq!(
            clean_dropped("  \"C:\\a b\\x.torrent\" "),
            "C:\\a b\\x.torrent"
        );
        assert_eq!(
            clean_dropped("'/home/u/a b.torrent'"),
            "/home/u/a b.torrent"
        );
        assert_eq!(clean_dropped("& 'C:\\x.torrent'"), "C:\\x.torrent");
        assert_eq!(
            clean_dropped("file:///home/u/a%20b.torrent"),
            "/home/u/a b.torrent"
        );
        assert_eq!(clean_dropped("file:///C:/t/x.torrent"), "C:/t/x.torrent");
        assert!(addable("magnet:?xt=urn:btih:abc"));
        assert!(addable("http://tracker2.postman.i2p/x.torrent"));
        assert!(!addable("hello world"));
        assert!(!addable("missing.torrent"));
        assert!(!addable("magnet:?a\nmagnet:?b"));
    }
}
