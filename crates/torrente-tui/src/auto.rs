//! Search, RSS and Scheduler screens: state and keys.
//!
//! Network work (a search, fetching a .torrent over I2P) can take a minute: it runs in a
//! background task and the result is picked up on the next refresh, so the interface never
//! freezes.

use crossterm::event::{KeyCode, KeyEvent};
use tokio::task::JoinHandle;
use torrente_core::api::{
    AddRequest, AddSource, ApiResult, FeedStatus, RssFeed, RssRule, ScheduleStatus, SearchOutcome,
    SearchResult,
};

use crate::app::{Action, App, Modal};

#[derive(Default)]
pub struct SearchState {
    pub input: String,
    pub editing: bool,
    pub running: Option<JoinHandle<ApiResult<SearchOutcome>>>,
    pub results: Vec<SearchResult>,
    pub errors: Vec<(String, String)>,
    pub sel: usize,
    /// A search has finished at least once (distinguishes "no results" from "not yet").
    pub done: bool,
}

#[derive(Default)]
pub struct RssState {
    pub feeds: Vec<FeedStatus>,
    pub feed: usize,
    pub item: usize,
}

#[derive(Default)]
pub struct ScheduleState {
    pub status: Option<ScheduleStatus>,
    pub sel: usize,
}

/// Background work whose outcome becomes a status-line message.
pub type Task = JoinHandle<Result<String, String>>;

impl App {
    fn up(&self, k: &KeyEvent) -> bool {
        k.code == KeyCode::Up || (self.vim && k.code == KeyCode::Char('k'))
    }

    fn down(&self, k: &KeyEvent) -> bool {
        k.code == KeyCode::Down || (self.vim && k.code == KeyCode::Char('j'))
    }

    /// Collects finished background work.
    pub(crate) async fn poll_tasks(&mut self) {
        if self
            .search
            .running
            .as_ref()
            .is_some_and(|h| h.is_finished())
        {
            let h = self.search.running.take().expect("task");
            match h.await {
                Ok(Ok(out)) => {
                    self.search.results = out.results;
                    self.search.errors = out.errors;
                    self.search.sel = 0;
                    self.search.done = true;
                }
                Ok(Err(e)) => self.error(e.to_string()),
                Err(e) => self.error(e.to_string()),
            }
        }
        let mut i = 0;
        while i < self.tasks.len() {
            if self.tasks[i].is_finished() {
                let h = self.tasks.remove(i);
                match h.await {
                    Ok(Ok(m)) => self.info(m),
                    Ok(Err(m)) => self.error(m),
                    Err(e) => self.error(e.to_string()),
                }
            } else {
                i += 1;
            }
        }
    }

    /// Adds a magnet or `.i2p` .torrent link in the background.
    fn spawn_add(&mut self, link: String, title: String) {
        let api = self.api.clone();
        let done = self.t("msg.added").to_owned();
        let m = self.t("search.adding").to_owned();
        self.info(format!("{m}: {title}"));
        self.tasks.push(tokio::spawn(async move {
            api.add(AddRequest {
                source: AddSource::Link(link),
                save_dir: None,
                paused: false,
                sequential: None,
                choose_files: false,
                network: Default::default(),
            })
            .await
            .map(|_| format!("{done}: {title}"))
            .map_err(|e| format!("{title}: {e}"))
        }));
    }

    // ------------------------------------------------------------ search

    pub(crate) fn key_search_input(&mut self, k: KeyEvent) -> Action {
        match k.code {
            KeyCode::Esc => self.search.editing = false,
            KeyCode::Enter => {
                let q = self.search.input.trim().to_owned();
                if q.is_empty() {
                    return Action::None;
                }
                if self.search.running.is_some() {
                    let m = self.t("search.busy").to_owned();
                    self.info(m);
                    return Action::None;
                }
                self.search.editing = false;
                let api = self.api.clone();
                self.search.running = Some(tokio::spawn(async move { api.search(&q).await }));
            }
            KeyCode::Backspace => {
                self.search.input.pop();
            }
            KeyCode::Char(c) if !c.is_control() && self.search.input.chars().count() < 200 => {
                self.search.input.push(c)
            }
            _ => {}
        }
        Action::None
    }

    pub(crate) async fn key_search(&mut self, k: KeyEvent) -> Action {
        let n = self.search.results.len();
        if self.up(&k) {
            self.search.sel = self.search.sel.saturating_sub(1);
        } else if self.down(&k) {
            self.search.sel = (self.search.sel + 1).min(n.saturating_sub(1));
        } else {
            match k.code {
                KeyCode::Char('/') | KeyCode::Char('s') | KeyCode::Char('i') => {
                    self.search.editing = true
                }
                KeyCode::Enter | KeyCode::Char('a') => {
                    if let Some(r) = self.search.results.get(self.search.sel).cloned() {
                        self.spawn_add(r.link, r.title);
                    }
                }
                _ => {}
            }
        }
        Action::None
    }

    // --------------------------------------------------------------- RSS

    pub(crate) async fn key_rss(&mut self, k: KeyEvent) -> Action {
        let feeds = self.rss.feeds.len();
        let items = self
            .rss
            .feeds
            .get(self.rss.feed)
            .map_or(0, |f| f.items.len());
        let left = k.code == KeyCode::Left || (self.vim && k.code == KeyCode::Char('h'));
        let right = k.code == KeyCode::Right || (self.vim && k.code == KeyCode::Char('l'));
        if self.up(&k) {
            self.rss.item = self.rss.item.saturating_sub(1);
            return Action::None;
        }
        if self.down(&k) {
            self.rss.item = (self.rss.item + 1).min(items.saturating_sub(1));
            return Action::None;
        }
        if left || right {
            self.rss.feed = if left {
                self.rss.feed.saturating_sub(1)
            } else {
                (self.rss.feed + 1).min(feeds.saturating_sub(1))
            };
            self.rss.item = 0;
            return Action::None;
        }
        if k.code == KeyCode::Char('n') {
            self.modal = Modal::RssAdd {
                url: String::new(),
                include: String::new(),
                field: 0,
                error: None,
            };
            return Action::None;
        }
        let Some(f) = self.rss.feeds.get(self.rss.feed).cloned() else {
            return Action::None;
        };
        match k.code {
            KeyCode::Char('c') => {
                let r = self.api.rss_check(Some(f.feed.url.clone())).await;
                self.report(r.map(|_| "rss.checking"));
                Action::Refresh
            }
            KeyCode::Char('C') => {
                let r = self.api.rss_check(None).await;
                self.report(r.map(|_| "rss.checking"));
                Action::Refresh
            }
            KeyCode::Char('e') => {
                let feed = RssFeed {
                    enabled: !f.feed.enabled,
                    ..f.feed
                };
                let r = self.api.rss_set_feed(feed).await;
                self.report(r.map(|_| "msg.saved"));
                Action::Refresh
            }
            KeyCode::Delete | KeyCode::Char('x') => {
                self.modal = Modal::RssRemove { url: f.feed.url };
                Action::None
            }
            KeyCode::Enter | KeyCode::Char('a') => {
                if let Some(item) = f.items.get(self.rss.item).map(|e| e.item.clone()) {
                    match item.torrent {
                        Some(link) => self.spawn_add(link, item.title),
                        None => {
                            let m = self.t("rss.no_link").to_owned();
                            self.error(m);
                        }
                    }
                }
                Action::None
            }
            _ => Action::None,
        }
    }

    pub(crate) async fn key_rss_add(
        &mut self,
        k: KeyEvent,
        mut url: String,
        mut include: String,
        field: u8,
    ) -> Action {
        let field_text = if field == 0 { &mut url } else { &mut include };
        match k.code {
            KeyCode::Esc => {
                self.modal = Modal::None;
                return Action::None;
            }
            KeyCode::Tab | KeyCode::Up | KeyCode::Down => {
                self.modal = Modal::RssAdd {
                    url,
                    include,
                    field: 1 - field.min(1),
                    error: None,
                };
                return Action::None;
            }
            KeyCode::Backspace => {
                field_text.pop();
            }
            KeyCode::Char(c) if !c.is_control() && field_text.chars().count() < 500 => {
                field_text.push(c)
            }
            KeyCode::Enter => {
                let rules = if include.trim().is_empty() {
                    Vec::new()
                } else {
                    vec![RssRule {
                        name: include.trim().to_owned(),
                        include: include.trim().to_owned(),
                        ..RssRule::default()
                    }]
                };
                let feed = RssFeed {
                    url: url.trim().to_owned(),
                    rules,
                    ..RssFeed::default()
                };
                return match self.api.rss_set_feed(feed).await {
                    Ok(()) => {
                        self.modal = Modal::None;
                        let m = self.t("rss.added").to_owned();
                        self.info(m);
                        Action::Refresh
                    }
                    Err(e) => {
                        self.modal = Modal::RssAdd {
                            url,
                            include,
                            field,
                            error: Some(e.to_string()),
                        };
                        Action::None
                    }
                };
            }
            _ => {}
        }
        self.modal = Modal::RssAdd {
            url,
            include,
            field,
            error: None,
        };
        Action::None
    }

    // --------------------------------------------------------- scheduler

    pub(crate) async fn key_schedule(&mut self, k: KeyEvent) -> Action {
        let Some(st) = self.schedule.status.clone() else {
            return Action::None;
        };
        let n = st.config.rules.len();
        if self.up(&k) {
            self.schedule.sel = self.schedule.sel.saturating_sub(1);
            return Action::None;
        }
        if self.down(&k) {
            self.schedule.sel = (self.schedule.sel + 1).min(n.saturating_sub(1));
            return Action::None;
        }
        let mut cfg = st.config;
        match k.code {
            KeyCode::Char('e') => cfg.enabled = !cfg.enabled,
            KeyCode::Delete | KeyCode::Char('x') if self.schedule.sel < n => {
                cfg.rules.remove(self.schedule.sel);
            }
            _ => return Action::None,
        }
        let r = self.api.set_schedule(cfg).await;
        self.report(r.map(|_| "msg.saved"));
        Action::Refresh
    }
}
