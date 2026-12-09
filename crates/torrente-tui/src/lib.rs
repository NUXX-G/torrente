//! Terminal interface (ratatui + crossterm): Linux, Windows and macOS terminals.
#![forbid(unsafe_code)]

pub mod app;
mod auto;
pub mod fmt;
pub mod i18n;
pub mod snapshot;
pub mod theme;
pub mod ui;
mod ui_auto;
mod ui_net;
pub mod wizard;

use std::io;
use std::sync::Arc;
use std::time::Duration;

use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    EventStream,
};
use crossterm::execute;
use futures::StreamExt;
use torrente_core::api::Api;
use torrente_core::config;

use crate::app::{Action, App};

#[derive(Debug, Clone)]
pub struct TuiOptions {
    pub language: config::Language,
    pub theme: config::Theme,
    pub vim: bool,
    pub ascii: bool,
    pub mouse: bool,
    /// The service runs inside this process: quitting stops it (asks first).
    pub owns_service: bool,
    /// Screen shown first.
    pub start_screen: app::Screen,
}

impl TuiOptions {
    pub fn from_config(cfg: &config::Config, owns_service: bool) -> Self {
        TuiOptions {
            language: cfg.general.language,
            theme: cfg.general.theme,
            vim: cfg.general.vim_keys,
            ascii: cfg.general.ascii,
            mouse: cfg.general.mouse,
            owns_service,
            start_screen: app::Screen::Torrents,
        }
    }
}

/// Builds the application state (also used to render screenshots).
pub fn new_app(api: Arc<dyn Api>, opts: &TuiOptions) -> App {
    let i18n = i18n::I18n::new(i18n::resolve(opts.language));
    let (color, ascii) = theme::detect(opts.ascii);
    let kind = match opts.theme {
        config::Theme::Dark => theme::Kind::Dark,
        config::Theme::Light => theme::Kind::Light,
    };
    let mut app = App::new(
        api,
        i18n,
        theme::Theme::new(kind, color, ascii),
        opts.vim,
        opts.mouse,
    );
    app.owns_service = opts.owns_service;
    app.screen = opts.start_screen;
    app
}

/// Runs the interface until the user quits.
pub async fn run(api: Arc<dyn Api>, opts: TuiOptions) -> io::Result<()> {
    let mut app = new_app(api, &opts);
    let mut terminal = ratatui::init();
    let _restore = Restore { mouse: opts.mouse };
    let mut out = io::stdout();
    if opts.mouse {
        let _ = execute!(out, EnableMouseCapture);
    }
    let _ = execute!(out, EnableBracketedPaste);
    event_loop(&mut terminal, &mut app).await
}

/// Puts the terminal back as it was, also when the interface is ended from outside (the
/// future dropped on a signal).
struct Restore {
    mouse: bool,
}

impl Drop for Restore {
    fn drop(&mut self) {
        let mut out = io::stdout();
        if self.mouse {
            let _ = execute!(out, DisableMouseCapture);
        }
        let _ = execute!(out, DisableBracketedPaste);
        ratatui::restore();
    }
}

async fn event_loop(terminal: &mut ratatui::DefaultTerminal, app: &mut App) -> io::Result<()> {
    let mut events = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    app.refresh().await;
    loop {
        terminal.draw(|f| ui::draw(f, app))?;
        tokio::select! {
            ev = events.next() => {
                let Some(ev) = ev else { return Ok(()) };
                match app.handle(ev?).await {
                    Action::Quit => return Ok(()),
                    Action::Refresh => app.refresh().await,
                    Action::None => {}
                }
            }
            _ = tick.tick() => app.refresh().await,
        }
    }
}
