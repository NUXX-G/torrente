//! First-start assistant (SPEC §16): language, how Torrente protects privacy, the I2P router,
//! the download folder and the tunnel profile. It runs before the service starts and saves
//! nothing if the user quits.

use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use crossterm::event::{Event, EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use futures::StreamExt;
use ratatui::layout::{Constraint, Layout};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;
use torrente_core::config::{Config, Language, RouterKind, TunnelProfile};
use torrente_core::paths::Paths;

use crate::i18n::{self, I18n};
use crate::theme::{self, Theme};
use crate::TuiOptions;

/// SAM port of a router installed by the user (i2pd or Java I2P default).
pub const STANDARD_SAM_PORT: u16 = 7656;

/// What was found on this computer.
#[derive(Debug, Clone)]
pub struct RouterProbe {
    /// The bundled i2pd executable, or why it was not found.
    pub bundled: Result<PathBuf, String>,
    /// A SAM bridge answered on 127.0.0.1:7656.
    pub existing: bool,
}

pub type Probe = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = RouterProbe> + Send>> + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Language,
    Privacy,
    Router,
    Folder,
    Profile,
    Summary,
}

const STEPS: [Step; 6] = [
    Step::Language,
    Step::Privacy,
    Step::Router,
    Step::Folder,
    Step::Profile,
    Step::Summary,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RouterChoice {
    Bundled,
    Existing,
    Later,
}

const PROFILES: [TunnelProfile; 3] = [
    TunnelProfile::Max,
    TunnelProfile::Balanced,
    TunnelProfile::Fast,
];

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Continue,
    /// Look for a router again.
    Recheck,
    Done,
    Quit,
}

pub struct Wizard {
    pub cfg: Config,
    pub step: Step,
    i18n: I18n,
    theme: Theme,
    lang: usize,
    pub probe: Option<RouterProbe>,
    router: usize,
    folder: String,
    error: Option<String>,
    profile: usize,
}

impl Wizard {
    pub fn new(cfg: Config, opts: &TuiOptions) -> Wizard {
        let lang = i18n::resolve(cfg.general.language);
        let (color, ascii) = theme::detect(opts.ascii);
        let kind = match cfg.general.theme {
            torrente_core::config::Theme::Dark => theme::Kind::Dark,
            torrente_core::config::Theme::Light => theme::Kind::Light,
        };
        let folder = cfg.download_dir().display().to_string();
        let profile = PROFILES
            .iter()
            .position(|p| *p == cfg.privacy.tunnel_profile)
            .unwrap_or(0);
        Wizard {
            cfg,
            step: Step::Language,
            i18n: I18n::new(lang),
            theme: Theme::new(kind, color, ascii),
            lang: usize::from(lang == "es"),
            probe: None,
            router: 0,
            folder,
            error: None,
            profile,
        }
    }

    fn t<'a>(&'a self, key: &'a str) -> &'a str {
        self.i18n.t(key)
    }

    fn routers(&self) -> Vec<RouterChoice> {
        let mut v = Vec::new();
        if let Some(p) = &self.probe {
            if p.bundled.is_ok() {
                v.push(RouterChoice::Bundled);
            }
            if p.existing {
                v.push(RouterChoice::Existing);
            }
        }
        v.push(RouterChoice::Later);
        v
    }

    fn options(&self) -> usize {
        match self.step {
            Step::Language => 2,
            Step::Router => self.routers().len(),
            Step::Profile => PROFILES.len(),
            _ => 0,
        }
    }

    fn selected(&mut self) -> Option<&mut usize> {
        match self.step {
            Step::Language => Some(&mut self.lang),
            Step::Router => Some(&mut self.router),
            Step::Profile => Some(&mut self.profile),
            _ => None,
        }
    }

    fn go(&mut self, forward: bool) {
        let i = STEPS.iter().position(|s| *s == self.step).unwrap_or(0);
        let j = if forward {
            (i + 1).min(STEPS.len() - 1)
        } else {
            i.saturating_sub(1)
        };
        self.step = STEPS[j];
        self.error = None;
    }

    /// Router results arrived: preselect the best available option.
    pub fn set_probe(&mut self, p: RouterProbe) {
        self.probe = Some(p);
        self.router = 0;
    }

    fn accept(&mut self) -> Outcome {
        match self.step {
            Step::Language => {
                self.cfg.general.language = if self.lang == 1 {
                    Language::Es
                } else {
                    Language::En
                };
                self.i18n = I18n::new(if self.lang == 1 { "es" } else { "en" });
            }
            Step::Router => {
                if self.probe.is_none() {
                    return Outcome::Continue;
                }
                match self.routers().get(self.router) {
                    Some(RouterChoice::Existing) => {
                        self.cfg.router.kind = RouterKind::External;
                        self.cfg.router.sam_port = STANDARD_SAM_PORT;
                        self.cfg.router.sam_udp_port = STANDARD_SAM_PORT - 1;
                    }
                    _ => {
                        let d = torrente_core::config::Router::default();
                        self.cfg.router.kind = RouterKind::Bundled;
                        self.cfg.router.sam_port = d.sam_port;
                        self.cfg.router.sam_udp_port = d.sam_udp_port;
                    }
                }
            }
            Step::Folder => {
                let path = PathBuf::from(self.folder.trim());
                if self.folder.trim().is_empty() || !path.is_absolute() {
                    self.error = Some(self.t("wizard.folder_absolute").to_owned());
                    return Outcome::Continue;
                }
                if let Err(e) = std::fs::create_dir_all(&path) {
                    self.error = Some(format!("{} {e}", self.t("wizard.folder_error")));
                    return Outcome::Continue;
                }
                self.cfg.paths.download_dir =
                    (path != Paths::default_download_dir()).then_some(path);
            }
            Step::Profile => self.cfg.privacy.tunnel_profile = PROFILES[self.profile],
            Step::Summary => {
                self.cfg.general.first_run_done = true;
                return Outcome::Done;
            }
            Step::Privacy => {}
        }
        self.go(true);
        Outcome::Continue
    }

    pub fn key(&mut self, k: KeyEvent) -> Outcome {
        if k.kind == KeyEventKind::Release {
            return Outcome::Continue;
        }
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
            return Outcome::Quit;
        }
        if self.step == Step::Folder {
            match k.code {
                KeyCode::Char(c) => {
                    self.folder.push(c);
                    self.error = None;
                    return Outcome::Continue;
                }
                KeyCode::Backspace => {
                    self.folder.pop();
                    return Outcome::Continue;
                }
                _ => {}
            }
        }
        let n = self.options();
        match k.code {
            KeyCode::Up | KeyCode::Char('k') => {
                if let Some(s) = self.selected() {
                    *s = s.saturating_sub(1);
                }
            }
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                if let Some(s) = self.selected() {
                    *s = (*s + 1).min(n.saturating_sub(1));
                }
            }
            KeyCode::Char('r') if self.step == Step::Router => return Outcome::Recheck,
            KeyCode::Char('q') if self.step == Step::Language => return Outcome::Quit,
            KeyCode::Enter => return self.accept(),
            KeyCode::Esc | KeyCode::Left | KeyCode::Backspace => self.go(false),
            _ => {}
        }
        Outcome::Continue
    }

    fn option_lines(&self, labels: &[String], sel: usize) -> Vec<Line<'static>> {
        let t = &self.theme;
        labels
            .iter()
            .enumerate()
            .map(|(i, l)| {
                if i == sel {
                    Line::styled(
                        format!("{} {l}", if t.ascii { ">" } else { "›" }),
                        t.selected(),
                    )
                } else {
                    Line::styled(format!("  {l}"), t.base())
                }
            })
            .collect()
    }

    fn body(&self) -> (String, Vec<Line<'static>>) {
        let t = &self.theme;
        let dim = |s: &str| Line::styled(s.to_owned(), t.style(t.dim));
        let plain = |s: &str| Line::raw(s.to_owned());
        match self.step {
            Step::Language => (
                "Language · Idioma".into(),
                self.option_lines(&["English".into(), "Español".into()], self.lang),
            ),
            Step::Privacy => {
                let mut v = vec![];
                for k in [
                    "wizard.privacy_1",
                    "wizard.privacy_2",
                    "wizard.privacy_3",
                    "wizard.privacy_4",
                ] {
                    v.push(Line::from(vec![
                        Span::styled(if t.ascii { "* " } else { "• " }, t.style(t.accent)),
                        Span::raw(self.t(k).to_owned()),
                    ]));
                    v.push(Line::raw(""));
                }
                (self.t("wizard.privacy_title").into(), v)
            }
            Step::Router => {
                let mut v = vec![];
                match &self.probe {
                    None => v.push(dim(self.t("wizard.router_checking"))),
                    Some(p) => {
                        match &p.bundled {
                            Ok(path) => v.push(Line::from(vec![
                                Span::styled(
                                    format!("{} ", self.t("wizard.router_found")),
                                    t.style(t.ok),
                                ),
                                Span::raw(path.display().to_string()),
                            ])),
                            Err(_) => v.push(Line::styled(
                                self.t("wizard.router_missing").to_owned(),
                                t.style(t.warn),
                            )),
                        }
                        if p.existing {
                            v.push(Line::styled(
                                self.t("wizard.router_existing_found").to_owned(),
                                t.style(t.ok),
                            ));
                        }
                        if p.bundled.is_err() && !p.existing {
                            v.push(plain(self.t("wizard.router_hint")));
                        }
                        v.push(Line::raw(""));
                        let labels: Vec<String> = self
                            .routers()
                            .iter()
                            .map(|c| {
                                self.t(match c {
                                    RouterChoice::Bundled => "wizard.router_bundled",
                                    RouterChoice::Existing => "wizard.router_existing",
                                    RouterChoice::Later => "wizard.router_later",
                                })
                                .to_owned()
                            })
                            .collect();
                        v.extend(self.option_lines(&labels, self.router));
                    }
                }
                (self.t("wizard.router_title").into(), v)
            }
            Step::Folder => {
                let mut v = vec![plain(self.t("wizard.folder_help")), Line::raw("")];
                v.push(Line::from(vec![
                    Span::styled("> ", t.style(t.accent)),
                    Span::styled(self.folder.clone(), t.base()),
                    Span::styled("_", t.style(t.accent)),
                ]));
                if let Some(e) = &self.error {
                    v.push(Line::raw(""));
                    v.push(Line::styled(e.clone(), t.style(t.err)));
                }
                (self.t("wizard.folder_title").into(), v)
            }
            Step::Profile => {
                let labels: Vec<String> = ["profile.max", "profile.balanced", "profile.fast"]
                    .iter()
                    .map(|k| self.t(k).to_owned())
                    .collect();
                let mut v = vec![plain(self.t("wizard.profile_help")), Line::raw("")];
                v.extend(self.option_lines(&labels, self.profile));
                v.push(Line::raw(""));
                let help = [
                    "profile.max_help",
                    "profile.balanced_help",
                    "profile.fast_help",
                ];
                v.push(dim(self.t(help[self.profile])));
                if PROFILES[self.profile] == TunnelProfile::Fast {
                    v.push(Line::styled(
                        self.t("profile.warn_fast").to_owned(),
                        t.style(t.warn),
                    ));
                }
                (self.t("wizard.profile_title").into(), v)
            }
            Step::Summary => {
                let router = match self.cfg.router.kind {
                    RouterKind::External => self.t("wizard.router_existing"),
                    RouterKind::Bundled => self.t("wizard.router_bundled"),
                };
                let profile = match self.cfg.privacy.tunnel_profile {
                    TunnelProfile::Balanced => "profile.balanced",
                    TunnelProfile::Fast => "profile.fast",
                    TunnelProfile::Custom => "profile.custom",
                    TunnelProfile::Max => "profile.max",
                };
                let row = |k: &str, v: String| {
                    Line::from(vec![
                        Span::styled(format!("{:<18}", self.t(k)), t.style(t.dim)),
                        Span::raw(v),
                    ])
                };
                let v = vec![
                    row("wizard.summary_router", router.to_owned()),
                    row(
                        "wizard.summary_folder",
                        self.cfg.download_dir().display().to_string(),
                    ),
                    row("wizard.summary_profile", self.t(profile).to_owned()),
                    Line::raw(""),
                    plain(self.t("wizard.summary_later")),
                    Line::raw(""),
                    Line::styled(self.t("wizard.summary_save").to_owned(), t.style(t.accent)),
                ];
                (self.t("wizard.summary_title").into(), v)
            }
        }
    }

    pub fn draw(&self, f: &mut Frame) {
        let t = &self.theme;
        let area = f.area();
        f.render_widget(Block::default().style(t.base()), area);
        let r = crate::ui::centered(area, 84, 24);
        f.render_widget(Clear, r);
        let n = STEPS.iter().position(|s| *s == self.step).unwrap_or(0) + 1;
        let title = format!(
            " Torrente · {} · {n}/{} ",
            self.t("wizard.title"),
            STEPS.len()
        );
        let block = Block::default()
            .borders(Borders::ALL)
            .border_set(t.border())
            .border_style(t.style(t.accent))
            .title(Span::styled(title, t.title()))
            .style(t.base());
        let inner = block.inner(r);
        f.render_widget(block, r);
        let [head, body, foot] = Layout::vertical([
            Constraint::Length(2),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .areas(inner.inner(ratatui::layout::Margin::new(1, 0)));
        let (heading, lines) = self.body();
        f.render_widget(Paragraph::new(Line::styled(heading, t.title())), head);
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), body);
        let mut keys = self.t("wizard.keys").to_owned();
        if self.step == Step::Router {
            keys = format!("{} · {}", self.t("wizard.recheck"), keys);
        }
        f.render_widget(Paragraph::new(Line::styled(keys, t.style(t.dim))), foot);
    }
}

/// Runs the assistant. `Ok(Some(cfg))`: finished (the caller saves `cfg`); `Ok(None)`: the
/// user quit.
pub async fn run(cfg: Config, opts: &TuiOptions, probe: Probe) -> io::Result<Option<Config>> {
    let mut w = Wizard::new(cfg, opts);
    let mut terminal = ratatui::init();
    let mut events = EventStream::new();
    let result = loop {
        if w.step == Step::Router && w.probe.is_none() {
            terminal.draw(|f| w.draw(f))?;
            let p = probe().await;
            w.set_probe(p);
        }
        terminal.draw(|f| w.draw(f))?;
        let Some(ev) = events.next().await else {
            break Ok(None);
        };
        match ev {
            Ok(Event::Key(k)) => match w.key(k) {
                Outcome::Continue => {}
                Outcome::Recheck => w.probe = None,
                Outcome::Done => break Ok(Some(w.cfg)),
                Outcome::Quit => break Ok(None),
            },
            Ok(Event::Paste(s)) if w.step == Step::Folder => {
                w.folder.push_str(s.trim_end_matches(['\r', '\n']));
            }
            Ok(_) => {}
            Err(e) => break Err(e),
        }
    };
    ratatui::restore();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    fn opts() -> TuiOptions {
        TuiOptions::from_config(&Config::default(), true)
    }

    fn render(w: &Wizard) -> String {
        let mut term = Terminal::new(TestBackend::new(90, 26)).unwrap();
        term.draw(|f| w.draw(f)).unwrap();
        let buf = term.backend().buffer().clone();
        buf.content().iter().map(|c| c.symbol()).collect()
    }

    #[test]
    fn walks_through_and_saves_choices() {
        let dir = std::env::temp_dir().join(format!("torrente-wizard-{}", std::process::id()));
        let mut w = Wizard::new(Config::default(), &opts());
        assert!(render(&w).contains("Español"));
        // Language: Español.
        w.key(key(KeyCode::Down));
        assert_eq!(w.key(key(KeyCode::Enter)), Outcome::Continue);
        assert_eq!(w.step, Step::Privacy);
        assert!(render(&w).contains("I2P"));
        w.key(key(KeyCode::Enter));
        assert_eq!(w.step, Step::Router);
        // Enter while checking does nothing.
        w.key(key(KeyCode::Enter));
        assert_eq!(w.step, Step::Router);
        w.set_probe(RouterProbe {
            bundled: Err("missing".into()),
            existing: true,
        });
        assert_eq!(w.key(key(KeyCode::Char('r'))), Outcome::Recheck);
        // Existing router is offered first when no bundled i2pd exists.
        w.key(key(KeyCode::Enter));
        assert_eq!(w.cfg.router.kind, RouterKind::External);
        assert_eq!(w.cfg.router.sam_port, STANDARD_SAM_PORT);
        // Folder: relative paths are refused; typing replaces the suggestion.
        assert_eq!(w.step, Step::Folder);
        for _ in 0..300 {
            w.key(key(KeyCode::Backspace));
        }
        w.key(key(KeyCode::Char('x')));
        w.key(key(KeyCode::Enter));
        assert_eq!(w.step, Step::Folder);
        assert!(w.error.is_some());
        w.key(key(KeyCode::Backspace));
        for c in dir.display().to_string().chars() {
            w.key(key(KeyCode::Char(c)));
        }
        w.key(key(KeyCode::Enter));
        assert_eq!(w.step, Step::Profile);
        assert!(dir.is_dir());
        // Profile: Fast shows its warning; choose Balanced.
        w.key(key(KeyCode::Down));
        w.key(key(KeyCode::Down));
        let warn = w
            .i18n
            .t("profile.warn_fast")
            .split_whitespace()
            .next()
            .unwrap()
            .to_owned();
        assert!(render(&w).contains(&warn));
        w.key(key(KeyCode::Up));
        w.key(key(KeyCode::Enter));
        assert_eq!(w.step, Step::Summary);
        assert_eq!(w.cfg.privacy.tunnel_profile, TunnelProfile::Balanced);
        assert_eq!(w.key(key(KeyCode::Enter)), Outcome::Done);
        assert!(w.cfg.general.first_run_done);
        assert_eq!(w.cfg.general.language, Language::Es);
        assert_eq!(w.cfg.paths.download_dir.as_deref(), Some(dir.as_path()));
        assert!(w.cfg.validate().is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bundled_router_is_the_default_and_quitting_saves_nothing() {
        let mut w = Wizard::new(Config::default(), &opts());
        w.key(key(KeyCode::Enter));
        w.key(key(KeyCode::Enter));
        w.set_probe(RouterProbe {
            bundled: Ok(PathBuf::from("/opt/i2pd")),
            existing: true,
        });
        let s = render(&w);
        assert!(s.contains("/opt/i2pd"));
        w.key(key(KeyCode::Enter));
        assert_eq!(w.cfg.router.kind, RouterKind::Bundled);
        assert_eq!(w.cfg.router.sam_port, 17656);
        // Esc goes back; Ctrl+C quits.
        w.key(key(KeyCode::Esc));
        assert_eq!(w.step, Step::Router);
        assert_eq!(
            w.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Outcome::Quit
        );
    }
}
