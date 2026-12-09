//! Drawing. Pure functions of the [`App`] state (plus mouse hit regions recorded in it).

use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Axis, Block, Borders, Cell, Chart, Clear, Dataset, GraphType, Paragraph, Row, Table,
    TableState, Tabs, Wrap,
};
use ratatui::Frame;
use torrente_core::api::{Priority, RouterState, State, TorrentInfo};
use torrente_core::config::TunnelProfile;

use crate::app::{App, Modal, Screen, Tab, HISTORY};
use crate::fmt;

pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    f.render_widget(Block::default().style(app.theme.base()), area);
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(5),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(area);
    header(f, app, rows[0]);
    match app.screen {
        Screen::Torrents => torrents_screen(f, app, rows[1]),
        Screen::Settings => settings_screen(f, app, rows[1]),
        Screen::Quarantine => quarantine_screen(f, app, rows[1]),
        Screen::Search => crate::ui_auto::search_screen(f, app, rows[1]),
        Screen::Rss => crate::ui_auto::rss_screen(f, app, rows[1]),
        Screen::Scheduler => crate::ui_auto::schedule_screen(f, app, rows[1]),
    }
    status_bar(f, app, rows[2]);
    message_line(f, app, rows[3]);
    match app.modal.clone() {
        Modal::None => {}
        Modal::Help => help(f, app),
        Modal::Add { input, error } => add_dialog(f, app, &input, error.as_deref()),
        Modal::Remove { name, .. } => remove_dialog(f, app, &name),
        Modal::Quit => quit_dialog(f, app),
        Modal::Profile { sel } => profile_dialog(f, app, sel),
        Modal::Regenerate => regenerate_dialog(f, app),
        Modal::QRelease { name, .. } => quarantine_dialog(f, app, &name, true),
        Modal::QDelete { name, .. } => quarantine_dialog(f, app, &name, false),
        Modal::RssAdd {
            url,
            include,
            field,
            error,
        } => crate::ui_auto::rss_add_dialog(f, app, &url, &include, field, error.as_deref()),
        Modal::RssRemove { url } => crate::ui_auto::rss_remove_dialog(f, app, &url),
        Modal::Network {
            name, to, offer, ..
        } => crate::ui_net::network_dialog(f, app, &name, to, offer),
        Modal::Files {
            name,
            files,
            wanted,
            sel,
            ..
        } => crate::ui_net::files_dialog(f, app, &name, &files, &wanted, sel),
        Modal::Proxy { input, error } => {
            crate::ui_net::proxy_dialog(f, app, &input, error.as_deref())
        }
    }
}

fn verdict_style(app: &App, v: &str) -> Style {
    let t = &app.theme;
    match v {
        "clean" => t.style(t.ok),
        "malicious" | "error" => t.style(t.err).add_modifier(Modifier::BOLD),
        "suspicious" => t.style(t.warn).add_modifier(Modifier::BOLD),
        _ => t.style(t.dim),
    }
}

fn verdict_text(app: &App, v: &str) -> String {
    app.i18n.t(&format!("verdict.{v}")).to_owned()
}

/// Quarantine: what is being analysed or held, file by file, and what to do with it.
fn quarantine_screen(f: &mut Frame, app: &App, area: Rect) {
    let t = &app.theme;
    let mut engines = vec![app.t("quarantine.filetype").to_owned()];
    let mut no_clam = false;
    if let Some(st) = &app.status {
        engines.extend(st.scan_engines.iter().cloned());
        no_clam = !st.scan_engines.iter().any(|e| e == "clamav");
    }
    let mut lines = vec![Line::from(vec![
        Span::styled(format!("{}: ", app.t("quarantine.engines")), t.style(t.dim)),
        Span::raw(engines.join(", ")),
    ])];
    if no_clam {
        lines.push(Line::styled(
            app.t("quarantine.no_clamav").to_owned(),
            t.style(t.warn),
        ));
    }
    lines.push(Line::raw(""));
    if app.quarantine.is_empty() {
        lines.push(Line::styled(
            app.t("quarantine.empty").to_owned(),
            t.style(t.dim),
        ));
    }
    let width = area.width.saturating_sub(4) as usize;
    for (i, item) in app.quarantine.iter().enumerate() {
        let sel = i == app.q_sel;
        let mark = if sel { "> " } else { "  " };
        let style = if sel { t.selected() } else { t.base() };
        let status = app
            .i18n
            .t(&format!("quarantine.status.{}", item.status))
            .to_owned();
        lines.push(Line::from(vec![
            Span::styled(
                fmt::ellipsis(&format!("{mark}{}", item.name), width.saturating_sub(16)),
                style,
            ),
            Span::styled(
                format!("  [{status}]"),
                verdict_style(
                    app,
                    if item.status == "held" {
                        "suspicious"
                    } else {
                        ""
                    },
                ),
            ),
        ]));
        if !sel {
            continue;
        }
        lines.push(Line::styled(
            fmt::ellipsis(
                &format!("    {}: {}", app.t("quarantine.dest"), item.destination),
                width,
            ),
            t.style(t.dim),
        ));
        if let Some(n) = &item.note {
            lines.push(Line::styled(format!("    {n}"), t.style(t.warn)));
        }
        for file in &item.files {
            let mut spans = vec![
                Span::styled(
                    format!("    {:<12}", verdict_text(app, &file.verdict)),
                    verdict_style(app, &file.verdict),
                ),
                Span::raw(fmt::ellipsis(&file.path, width.saturating_sub(30))),
                Span::styled(format!("  {}", fmt::bytes(file.size)), t.style(t.dim)),
            ];
            if file.verdict != "clean" {
                if let Some(d) = &file.detail {
                    spans.push(Span::styled(
                        format!("  {d}"),
                        verdict_style(app, &file.verdict),
                    ));
                }
            }
            lines.push(Line::from(spans));
            for (e, v, d) in file.engines.iter().filter(|(_, v, _)| v != "clean") {
                lines.push(Line::styled(
                    format!(
                        "                {e}: {}{}",
                        verdict_text(app, v),
                        d.as_deref().map(|d| format!(" ({d})")).unwrap_or_default()
                    ),
                    t.style(t.dim),
                ));
            }
            if !file.sha256.is_empty() {
                lines.push(Line::styled(
                    format!("                sha256 {}", file.sha256),
                    t.style(t.dim),
                ));
            }
        }
    }
    lines.push(Line::raw(""));
    lines.push(Line::styled(
        app.t("quarantine.keys").to_owned(),
        t.style(t.accent),
    ));
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(block(app, app.t(Screen::Quarantine.key())))
            .style(t.base()),
        area,
    );
}

fn quarantine_dialog(f: &mut Frame, app: &App, name: &str, release: bool) {
    let area = centered(f.area(), 70, 9);
    f.render_widget(Clear, area);
    let (title, question) = if release {
        ("quarantine.release_title", "quarantine.release_question")
    } else {
        ("quarantine.delete_title", "quarantine.delete_question")
    };
    let lines = vec![
        Line::styled(
            fmt::ellipsis(name, area.width.saturating_sub(4) as usize),
            app.theme.title(),
        ),
        Line::raw(""),
        Line::raw(app.t(question).to_owned()),
        Line::raw(""),
        Line::from(vec![
            Span::styled(
                app.t("quarantine.yes").to_owned(),
                app.theme.style(app.theme.err),
            ),
            Span::raw("   "),
            Span::raw(app.t("quit.no").to_owned()),
        ]),
    ];
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: true })
            .block(block(app, app.t(title)))
            .style(app.theme.base()),
        area,
    );
}

/// Settings: privacy choices with what each one costs, and what affects speed.
fn settings_screen(f: &mut Frame, app: &App, area: Rect) {
    let t = &app.theme;
    let label = |k: &str| Span::styled(format!("{:<22}", app.t(k)), t.style(t.dim));
    let key = |k: &str| Span::styled(format!("  [{k}]"), t.style(t.accent));
    let mut lines = vec![Line::styled(
        app.t("settings.privacy").to_owned(),
        t.title(),
    )];
    match &app.status {
        None => lines.push(Line::raw(app.t("msg.disconnected").to_owned())),
        Some(st) => {
            let pk = format!("profile.{}", st.tunnel_profile);
            let low = st.hops.0 <= 1;
            lines.push(Line::from(vec![
                label("settings.profile"),
                Span::styled(
                    format!(
                        "{} ({} {}, {} {})",
                        app.i18n.t(&pk),
                        st.hops.0,
                        app.t("status.hops"),
                        st.hops.1,
                        app.t("settings.tunnels")
                    ),
                    t.style(if low { t.warn } else { t.ok }),
                ),
                key("t"),
            ]));
            if low {
                lines.push(Line::styled(
                    format!("  {}", app.t("profile.warn_fast")),
                    t.style(t.warn),
                ));
            }
            lines.push(Line::from(vec![
                label("settings.identity"),
                Span::raw(app.i18n.t(&format!("status.{}", st.identity)).to_owned()),
                key("i"),
                if st.identity == "persistent" {
                    key("R")
                } else {
                    Span::raw("")
                },
            ]));
            lines.push(Line::styled(
                format!("  {}", app.t(&format!("settings.identity_{}", st.identity))),
                t.style(t.dim),
            ));
            lines.push(Line::from(vec![
                label("settings.encryption"),
                Span::styled(
                    app.t(if st.state_encrypted {
                        "settings.on"
                    } else {
                        "settings.off"
                    })
                    .to_owned(),
                    t.style(if st.state_encrypted { t.ok } else { t.warn }),
                ),
            ]));
            lines.push(Line::styled(
                format!("  {}", app.t("settings.encryption_help")),
                t.style(t.dim),
            ));
            if st.identity == "persistent" && !st.state_encrypted {
                lines.push(Line::styled(
                    format!("  {}", app.t("settings.persistent_plain")),
                    t.style(t.warn),
                ));
            }
        }
    }
    if let Some(st) = &app.status {
        lines.push(Line::from(vec![
            label("settings.remote"),
            match &st.remote {
                Some(a) => Span::styled(format!("http://{a}/"), t.style(t.ok)),
                None => Span::styled(app.t("settings.off").to_owned(), t.style(t.dim)),
            },
        ]));
        lines.push(Line::styled(
            format!("  {}", app.t("settings.remote_help")),
            t.style(t.dim),
        ));
        lines.extend(crate::ui_net::settings_lines(app, &st.clearnet));
    }
    lines.push(Line::raw(""));
    lines.push(Line::styled(app.t("settings.speed").to_owned(), t.title()));
    for k in [
        "settings.speed_hops",
        "settings.speed_tunnels",
        "settings.speed_share",
        "settings.speed_daemon",
    ] {
        lines.push(Line::raw(format!("• {}", app.t(k))));
    }
    lines.push(Line::raw(""));
    lines.push(Line::styled(
        app.t("settings.file_hint").to_owned(),
        t.style(t.dim),
    ));
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(block(app, app.t(Screen::Settings.key())))
            .style(t.base()),
        area,
    );
}

fn profile_dialog(f: &mut Frame, app: &App, sel: usize) {
    let t = &app.theme;
    let area = centered(f.area(), 72, 13);
    f.render_widget(Clear, area);
    let mut lines = Vec::new();
    for (i, p) in TunnelProfile::ALL.iter().enumerate() {
        let name = torrente_core::service::profile_name(*p);
        let shape = match p {
            TunnelProfile::Max => "3 / 3",
            TunnelProfile::Balanced => "2 / 4",
            TunnelProfile::Fast => "1 / 5",
            TunnelProfile::Custom => "0-3 / 1-8",
        };
        let mark = if i == sel { "> " } else { "  " };
        let style = if i == sel {
            t.style(t.accent).add_modifier(Modifier::BOLD)
        } else {
            t.base()
        };
        lines.push(Line::styled(
            format!(
                "{mark}{} {:<20} {shape}",
                i + 1,
                app.i18n.t(&format!("profile.{name}"))
            ),
            style,
        ));
    }
    lines.push(Line::raw(""));
    let p = TunnelProfile::ALL[sel];
    let name = torrente_core::service::profile_name(p);
    lines.push(Line::raw(
        app.i18n.t(&format!("profile.{name}_help")).to_owned(),
    ));
    if matches!(p, TunnelProfile::Fast | TunnelProfile::Custom) {
        lines.push(Line::styled(
            app.t(if p == TunnelProfile::Fast {
                "profile.warn_fast"
            } else {
                "profile.warn_custom"
            })
            .to_owned(),
            t.style(t.warn).add_modifier(Modifier::BOLD),
        ));
    }
    lines.push(Line::raw(""));
    lines.push(Line::styled(
        app.t("profile.keys").to_owned(),
        t.style(t.dim),
    ));
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(block(app, app.t("profile.title")))
            .style(t.base()),
        area,
    );
}

fn regenerate_dialog(f: &mut Frame, app: &App) {
    let area = centered(f.area(), 64, 7);
    f.render_widget(Clear, area);
    let lines = vec![
        Line::raw(app.t("identity.regen_question").to_owned()),
        Line::raw(""),
        Line::from(vec![
            Span::styled(app.t("quit.yes").to_owned(), app.theme.style(app.theme.err)),
            Span::raw("   "),
            Span::raw(app.t("quit.no").to_owned()),
        ]),
    ];
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: true })
            .block(block(app, app.t("identity.regen_title")))
            .style(app.theme.base()),
        area,
    );
}

pub(crate) fn block<'a>(app: &App, title: &'a str) -> Block<'a> {
    Block::default()
        .borders(Borders::ALL)
        .border_set(app.theme.border())
        .border_style(app.theme.style(app.theme.dim))
        .title(Span::styled(format!(" {title} "), app.theme.title()))
}

fn header(f: &mut Frame, app: &mut App, area: Rect) {
    let mut spans = vec![Span::styled(
        format!(" {} ", app.t("app.title")),
        app.theme.title().add_modifier(Modifier::REVERSED),
    )];
    let mut x = area.x + spans[0].width() as u16;
    app.hits.screens.clear();
    for (i, s) in Screen::ALL.iter().enumerate() {
        let label = format!(" F{} {} ", i + 1, app.t(s.key()));
        let w = label.chars().count() as u16;
        let style = if *s == app.screen {
            app.theme.selected()
        } else {
            app.theme.style(app.theme.dim)
        };
        app.hits.screens.push((Rect::new(x, area.y, w, 1), *s));
        x += w;
        spans.push(Span::styled(label, style));
    }
    let help = format!(" ? {} ", app.t("help.title"));
    let used: usize = spans.iter().map(|s| s.width()).sum();
    let pad = (area.width as usize).saturating_sub(used + help.chars().count());
    spans.push(Span::raw(" ".repeat(pad)));
    spans.push(Span::styled(help, app.theme.style(app.theme.dim)));
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn state_color(app: &App, s: State) -> ratatui::style::Color {
    let t = &app.theme;
    match s {
        State::Downloading => t.down,
        State::Seeding | State::Completed => t.ok,
        State::Paused | State::Queued => t.dim,
        State::Blocked | State::Error => t.err,
        State::Checking | State::FetchingMetadata => t.warn,
    }
}

fn progress_bar(app: &App, p: f64, width: usize) -> String {
    let (full, _, empty) = app.theme.bar_chars();
    let bar_w = width.saturating_sub(5);
    let n = ((p.clamp(0.0, 1.0)) * bar_w as f64).round() as usize;
    let mut s: String = std::iter::repeat_n(full, n).collect();
    s.extend(std::iter::repeat_n(empty, bar_w - n));
    format!("{s} {:>3.0}%", p * 100.0)
}

fn torrents_screen(f: &mut Frame, app: &mut App, area: Rect) {
    let mut area = area;
    // Clear instructions when there is no I2P session.
    if let Some(st) = &app.status {
        if st.kill_switch_engaged {
            if let Some(err) = st.router_error.clone() {
                let lines = err.lines().count() as u16 + 2;
                let h = lines.min(area.height / 2).max(3);
                let parts = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([Constraint::Length(h), Constraint::Min(3)])
                    .split(area);
                let title = format!(
                    "{} {}",
                    app.t("status.killswitch"),
                    app.t("status.ks_engaged")
                );
                let p = Paragraph::new(err)
                    .style(app.theme.style(app.theme.warn))
                    .wrap(Wrap { trim: false })
                    .block(block(app, &title).border_style(app.theme.style(app.theme.err)));
                f.render_widget(p, parts[0]);
                area = parts[1];
            }
        }
    }
    let parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(45), Constraint::Percentage(55)])
        .split(area);
    torrent_list(f, app, parts[0]);
    let bottom = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Min(40),
            Constraint::Length(area.width.min(120) / 3),
        ])
        .split(parts[1]);
    detail(f, app, bottom[0]);
    graph(f, app, bottom[1]);
}

fn torrent_list(f: &mut Frame, app: &mut App, area: Rect) {
    let title = format!("{} ({})", app.t("screen.torrents"), app.torrents.len());
    let b = block(app, &title);
    let inner = b.inner(area);
    f.render_widget(b, area);
    if app.torrents.is_empty() {
        let p = Paragraph::new(app.t("empty.list"))
            .style(app.theme.style(app.theme.dim))
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: true });
        f.render_widget(p, inner);
        app.hits.list = Rect::default();
        return;
    }
    let w = inner.width;
    let wide = w >= 110;
    let medium = w >= 84;
    let mut cols: Vec<(&str, Constraint)> = vec![("col.name", Constraint::Fill(1))];
    cols.push(("col.size", Constraint::Length(9)));
    cols.push(("col.progress", Constraint::Length(14)));
    cols.push(("col.down", Constraint::Length(10)));
    if medium {
        cols.push(("col.up", Constraint::Length(10)));
    }
    cols.push(("col.peers", Constraint::Length(7)));
    if wide {
        cols.push(("col.ratio", Constraint::Length(6)));
    }
    if medium {
        cols.push(("col.eta", Constraint::Length(9)));
    }
    if medium {
        cols.push(("col.net", Constraint::Length(8)));
    }
    cols.push(("col.state", Constraint::Length(12)));
    if wide {
        cols.push(("col.scan", Constraint::Length(8)));
    }
    let header = Row::new(cols.iter().map(|(k, _)| Cell::from(app.t(k).to_owned()))).style(
        app.theme
            .style(app.theme.accent)
            .add_modifier(Modifier::BOLD),
    );
    let rows: Vec<Row> = app
        .torrents
        .iter()
        .map(|t| torrent_row(app, t, &cols))
        .collect();
    let mut state = TableState::default().with_selected(Some(app.selected));
    let table = Table::new(rows, cols.iter().map(|(_, c)| *c))
        .header(header)
        .row_highlight_style(app.theme.selected())
        .column_spacing(1);
    f.render_stateful_widget(table, inner, &mut state);
    app.hits.list = inner;
    app.hits.list_offset = state.offset();
}

fn torrent_row<'a>(app: &App, t: &TorrentInfo, cols: &[(&str, Constraint)]) -> Row<'a> {
    let cells = cols.iter().map(|(k, _)| {
        let text = match *k {
            "col.name" => t.name.clone(),
            "col.size" => fmt::bytes(t.size),
            "col.progress" => progress_bar(app, t.progress, 14),
            "col.down" => fmt::rate(t.down_rate),
            "col.up" => fmt::rate(t.up_rate),
            "col.peers" => format!("{}/{}", t.peers, t.known_peers),
            "col.ratio" => format!("{:.2}", t.ratio),
            "col.eta" => fmt::eta(t.eta_secs, &app.i18n),
            "col.net" => crate::ui_net::net_label(app, t.network),
            "col.state" => {
                let mut s = app.t(t.state.key()).to_owned();
                if t.state == State::Checking {
                    if let Some(d) = &t.state_detail {
                        s = format!("{s} {d}");
                    }
                }
                s
            }
            "col.scan" => t
                .verdict
                .as_deref()
                .map(|v| app.i18n.t(&format!("verdict.{v}")).to_owned())
                .unwrap_or_else(|| "—".into()),
            _ => String::new(),
        };
        let style = match *k {
            "col.state" => app.theme.style(state_color(app, t.state)),
            "col.down" => app.theme.style(app.theme.down),
            "col.up" => app.theme.style(app.theme.up),
            "col.progress" if t.progress >= 1.0 => app.theme.style(app.theme.ok),
            "col.net" if t.network == torrente_core::api::Net::Clear => {
                app.theme.style(app.theme.warn)
            }
            _ => app.theme.base(),
        };
        Cell::from(text).style(style)
    });
    Row::new(cells.collect::<Vec<_>>())
}

fn detail(f: &mut Frame, app: &mut App, area: Rect) {
    let name = app
        .current()
        .map(|t| t.name.clone())
        .unwrap_or_else(|| app.t("empty.detail").to_owned());
    let b = block(app, &name);
    let inner = b.inner(area);
    f.render_widget(b, area);
    if inner.height < 2 {
        return;
    }
    let parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(1)])
        .split(inner);
    // Tabs, recording each title's position for clicks.
    let titles: Vec<String> = Tab::ALL.iter().map(|t| app.t(t.key()).to_owned()).collect();
    app.hits.tabs.clear();
    let mut x = parts[0].x;
    for (i, title) in titles.iter().enumerate() {
        let w = title.chars().count() as u16 + 2;
        app.hits
            .tabs
            .push((Rect::new(x, parts[0].y, w, 1), Tab::ALL[i]));
        x += w + 1;
    }
    let selected = Tab::ALL.iter().position(|t| *t == app.tab).unwrap_or(0);
    let tabs = Tabs::new(titles)
        .select(selected)
        .style(app.theme.style(app.theme.dim))
        .highlight_style(app.theme.selected())
        .divider(if app.theme.ascii { "|" } else { "│" });
    f.render_widget(tabs, parts[0]);
    let body = parts[1];
    let Some(d) = app.detail.clone() else {
        let p = Paragraph::new(app.t("empty.detail")).style(app.theme.style(app.theme.dim));
        f.render_widget(p, body);
        return;
    };
    match app.tab {
        Tab::Files => {
            let header = Row::new(vec![
                app.t("col.file").to_owned(),
                app.t("col.size").to_owned(),
                app.t("col.done").to_owned(),
                app.t("col.priority").to_owned(),
            ])
            .style(app.theme.style(app.theme.accent));
            let rows: Vec<Row> = d
                .files
                .iter()
                .map(|fi| {
                    let pct = if fi.size > 0 {
                        fi.done as f64 / fi.size as f64
                    } else {
                        1.0
                    };
                    let (pk, pc) = match fi.priority {
                        Priority::Skip => ("prio.skip", app.theme.dim),
                        Priority::Normal => ("prio.normal", app.theme.fg),
                        Priority::High => ("prio.high", app.theme.warn),
                    };
                    Row::new(vec![
                        Cell::from(fi.path.display().to_string()),
                        Cell::from(fmt::bytes(fi.size)),
                        Cell::from(format!("{:>5.1}%", pct * 100.0)),
                        Cell::from(app.t(pk).to_owned()).style(app.theme.style(pc)),
                    ])
                })
                .collect();
            let mut st = TableState::default().with_selected(Some(app.file_sel));
            let table = Table::new(
                rows,
                [
                    Constraint::Min(20),
                    Constraint::Length(10),
                    Constraint::Length(7),
                    Constraint::Length(9),
                ],
            )
            .header(header)
            .row_highlight_style(app.theme.selected());
            f.render_stateful_widget(table, body, &mut st);
            app.hits.files = body;
            app.hits.files_offset = st.offset();
        }
        Tab::Peers => {
            if d.peers.is_empty() {
                let p = Paragraph::new(app.t("empty.peers")).style(app.theme.style(app.theme.dim));
                f.render_widget(p, body);
                return;
            }
            let header = Row::new(
                [
                    "col.address",
                    "col.source",
                    "col.progress",
                    "col.down",
                    "col.up",
                    "col.rtt",
                    "col.flags",
                ]
                .iter()
                .map(|k| app.t(k).to_owned())
                .collect::<Vec<_>>(),
            )
            .style(app.theme.style(app.theme.accent));
            let rows: Vec<Row> = d
                .peers
                .iter()
                .map(|p| {
                    Row::new(vec![
                        Cell::from(format!(
                            "{}{}",
                            if p.outgoing { "→ " } else { "← " },
                            p.addr
                        )),
                        Cell::from(p.source.clone()),
                        Cell::from(format!("{:>3.0}%", p.progress * 100.0)),
                        Cell::from(fmt::rate(p.down_rate)).style(app.theme.style(app.theme.down)),
                        Cell::from(fmt::rate(p.up_rate)).style(app.theme.style(app.theme.up)),
                        Cell::from(format!("{} ms", p.rtt_ms)),
                        Cell::from(p.flags.clone()),
                    ])
                })
                .collect();
            let table = Table::new(
                rows,
                [
                    Constraint::Min(18),
                    Constraint::Length(8),
                    Constraint::Length(5),
                    Constraint::Length(11),
                    Constraint::Length(11),
                    Constraint::Length(8),
                    Constraint::Length(7),
                ],
            )
            .header(header);
            f.render_widget(table, body);
        }
        Tab::Trackers => {
            let header = Row::new(
                [
                    "col.tracker",
                    "col.status",
                    "col.seeds",
                    "col.leechers",
                    "col.next",
                ]
                .iter()
                .map(|k| app.t(k).to_owned())
                .collect::<Vec<_>>(),
            )
            .style(app.theme.style(app.theme.accent));
            let rows: Vec<Row> = d
                .trackers
                .iter()
                .map(|t| {
                    let color = if t.status.starts_with("ok") {
                        app.theme.ok
                    } else if t.status.starts_with("error") {
                        app.theme.err
                    } else {
                        app.theme.dim
                    };
                    Row::new(vec![
                        Cell::from(t.url.clone()),
                        Cell::from(t.status.clone()).style(app.theme.style(color)),
                        Cell::from(
                            t.seeders
                                .map(|n| n.to_string())
                                .unwrap_or_else(|| "—".into()),
                        ),
                        Cell::from(
                            t.leechers
                                .map(|n| n.to_string())
                                .unwrap_or_else(|| "—".into()),
                        ),
                        Cell::from(
                            t.next_announce_secs
                                .map(|s| fmt::duration(s, &app.i18n))
                                .unwrap_or_else(|| "…".into()),
                        ),
                    ])
                })
                .collect();
            let table = Table::new(
                rows,
                [
                    Constraint::Min(24),
                    Constraint::Min(14),
                    Constraint::Length(8),
                    Constraint::Length(8),
                    Constraint::Length(9),
                ],
            )
            .header(header);
            f.render_widget(table, body);
        }
        Tab::Pieces => pieces(f, app, body, &d.have, d.num_pieces),
        Tab::Info => {
            let t = &d.info;
            let yes_no = |b: bool| app.t(if b { "info.yes" } else { "info.no" }).to_owned();
            let label_w = [
                "info.hash",
                "info.saved_in",
                "info.pieces",
                "info.network",
                "info.sequential",
                "info.downloaded",
                "info.uploaded",
                "info.wasted",
                "info.limits",
                "info.added",
                "info.completed",
                "info.comment",
                "info.magnet",
            ]
            .iter()
            .map(|k| app.t(k).chars().count())
            .max()
            .unwrap_or(10)
                + 2;
            let kv = |k: &str, v: String| {
                Line::from(vec![
                    Span::styled(
                        format!("{:<label_w$}", app.t(k)),
                        app.theme.style(app.theme.dim),
                    ),
                    Span::raw(v),
                ])
            };
            let mut lines = vec![
                kv("info.hash", t.id.clone()),
                kv("info.saved_in", t.save_dir.display().to_string()),
                kv(
                    "info.pieces",
                    format!("{} × {}", d.num_pieces, fmt::bytes(d.piece_length)),
                ),
                kv("info.network", crate::ui_net::net_label(app, t.network)),
                kv("info.sequential", yes_no(t.sequential)),
                kv("info.downloaded", fmt::bytes(t.downloaded)),
                kv("info.uploaded", fmt::bytes(t.uploaded)),
                kv(
                    "info.wasted",
                    format!("{} ({})", fmt::bytes(d.wasted), d.hash_fails),
                ),
                kv(
                    "info.limits",
                    format!(
                        "{} {}  {} {}",
                        app.theme.arrows().0,
                        fmt::limit(t.down_limit, &app.i18n),
                        app.theme.arrows().1,
                        fmt::limit(t.up_limit, &app.i18n)
                    ),
                ),
                kv("info.added", fmt::date(t.added_at)),
            ];
            if let Some(c) = t.completed_at {
                lines.push(kv("info.completed", fmt::date(c)));
            }
            if t.private {
                lines.push(Line::styled(
                    app.t("info.private").to_owned(),
                    app.theme.style(app.theme.warn),
                ));
            }
            if let Some(c) = &d.comment {
                lines.push(kv("info.comment", c.clone()));
            }
            lines.push(kv("info.magnet", d.magnet.clone()));
            f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), body);
        }
    }
}

/// Piece map: every cell summarises a group of pieces.
fn pieces(f: &mut Frame, app: &App, area: Rect, have: &[u8], num: u32) {
    if num == 0 || area.width == 0 || area.height == 0 {
        return;
    }
    let cells = (area.width as usize * area.height as usize)
        .min(num as usize)
        .max(1);
    let per = (num as usize).div_ceil(cells);
    let (full, part, empty) = app.theme.bar_chars();
    let has = |i: usize| have.get(i / 8).is_some_and(|b| b & (0x80 >> (i % 8)) != 0);
    let mut lines = Vec::new();
    let mut line = Vec::new();
    for c in 0..(num as usize).div_ceil(per) {
        let (a, b) = (c * per, ((c + 1) * per).min(num as usize));
        let n = (a..b).filter(|&i| has(i)).count();
        let (ch, color) = if n == b - a {
            (full, app.theme.ok)
        } else if n > 0 {
            (part, app.theme.warn)
        } else {
            (empty, app.theme.dim)
        };
        line.push(Span::styled(ch.to_string(), app.theme.style(color)));
        if line.len() == area.width as usize {
            lines.push(Line::from(std::mem::take(&mut line)));
        }
    }
    if !line.is_empty() {
        lines.push(Line::from(line));
    }
    f.render_widget(Paragraph::new(lines), area);
}

fn graph(f: &mut Frame, app: &App, area: Rect) {
    let (da, ua) = app.theme.arrows();
    let (d, u) = app.history.back().copied().unwrap_or((0, 0));
    let title = format!(
        "{} {da}{} {ua}{}",
        app.t("graph.title"),
        fmt::rate(d),
        fmt::rate(u)
    );
    let down: Vec<(f64, f64)> = app
        .history
        .iter()
        .enumerate()
        .map(|(i, (d, _))| (i as f64, *d as f64))
        .collect();
    let up: Vec<(f64, f64)> = app
        .history
        .iter()
        .enumerate()
        .map(|(i, (_, u))| (i as f64, *u as f64))
        .collect();
    let max = app
        .history
        .iter()
        .map(|(d, u)| (*d).max(*u))
        .max()
        .unwrap_or(0)
        .max(1024) as f64
        * 1.2;
    let chart = Chart::new(vec![
        Dataset::default()
            .name(app.t("graph.down").to_owned())
            .marker(app.theme.marker())
            .graph_type(GraphType::Line)
            .style(app.theme.style(app.theme.down))
            .data(&down),
        Dataset::default()
            .name(app.t("graph.up").to_owned())
            .marker(app.theme.marker())
            .graph_type(GraphType::Line)
            .style(app.theme.style(app.theme.up))
            .data(&up),
    ])
    .block(block(app, &title))
    .x_axis(Axis::default().bounds([0.0, HISTORY as f64]))
    .y_axis(
        Axis::default()
            .bounds([0.0, max])
            .labels(vec![Span::raw("0"), Span::raw(fmt::rate(max as u64))])
            .style(app.theme.style(app.theme.dim)),
    );
    f.render_widget(chart, area);
}

fn status_bar(f: &mut Frame, app: &App, area: Rect) {
    let t = &app.theme;
    let sep = Span::styled(if t.ascii { " | " } else { " │ " }, t.style(t.dim));
    let mut spans = Vec::new();
    match &app.status {
        None => spans.push(Span::styled(
            app.t("msg.disconnected").to_owned(),
            t.style(t.err),
        )),
        Some(st) => {
            let rc = match st.router {
                RouterState::Ready => t.ok,
                RouterState::Starting | RouterState::Integrating | RouterState::Degraded => t.warn,
                RouterState::Down => t.err,
            };
            spans.push(Span::styled(
                format!("{}: ", app.t("status.router")),
                t.style(t.dim),
            ));
            spans.push(Span::styled(app.t(st.router.key()).to_owned(), t.style(rc)));
            spans.push(sep.clone());
            // Alert early: it must stay visible on narrow terminals.
            if st.quarantine_held > 0 {
                spans.push(Span::styled(
                    format!(
                        "{} {} {}",
                        if t.ascii { "!" } else { "⚠" },
                        st.quarantine_held,
                        app.t("status.quarantine")
                    ),
                    t.style(t.warn).add_modifier(Modifier::BOLD),
                ));
                spans.push(sep.clone());
            }

            if let Some(sched) = &st.schedule {
                spans.push(Span::styled(
                    format!("{}: ", app.t("status.schedule")),
                    t.style(t.dim),
                ));
                spans.push(Span::styled(sched.clone(), t.style(t.warn)));
                spans.push(sep.clone());
            }

            let pk = format!("profile.{}", st.tunnel_profile);
            spans.push(Span::styled(
                format!("{}: ", app.t("status.profile")),
                t.style(t.dim),
            ));
            spans.push(Span::raw(format!(
                "{} ({} {})",
                app.i18n.t(&pk),
                st.hops.0,
                app.t("status.hops")
            )));
            spans.push(sep.clone());
            spans.push(Span::styled(
                format!("{}: ", app.t("status.identity")),
                t.style(t.dim),
            ));
            spans.push(Span::raw(
                app.i18n.t(&format!("status.{}", st.identity)).to_owned(),
            ));
            spans.push(sep.clone());
            spans.push(Span::styled(
                format!("{}: ", app.t("status.killswitch")),
                t.style(t.dim),
            ));
            if st.kill_switch_engaged {
                spans.push(Span::styled(
                    app.t("status.ks_engaged").to_owned(),
                    t.style(t.err).add_modifier(Modifier::BOLD),
                ));
            } else {
                spans.push(Span::styled(
                    app.t("status.ks_armed").to_owned(),
                    t.style(t.ok),
                ));
            }
            spans.push(sep.clone());
            let c = &st.clearnet;
            if c.active || c.torrents > 0 {
                spans.push(Span::styled(
                    format!("{}: ", app.t("status.clearnet")),
                    t.style(t.dim),
                ));
                let route = app
                    .i18n
                    .t(&format!("clearnet.route_{}", c.route))
                    .to_owned();
                let (text, color) = if !c.active {
                    (app.t("clearnet.closed").to_owned(), t.dim)
                } else if !c.online {
                    (format!("{route} · {}", app.t("status.ks_engaged")), t.err)
                } else if c.route == "direct" && c.bind_address.is_none() {
                    (format!("{route} · {}", app.t("status.ip_visible")), t.warn)
                } else {
                    (route, t.ok)
                };
                spans.push(Span::styled(text, t.style(color)));
                spans.push(sep.clone());
            }
            let (da, ua) = t.arrows();
            spans.push(Span::styled(
                format!(
                    "{da} {} ({})",
                    fmt::rate(st.down_rate),
                    fmt::limit(st.down_limit, &app.i18n)
                ),
                t.style(t.down),
            ));
            spans.push(Span::raw("  "));
            spans.push(Span::styled(
                format!(
                    "{ua} {} ({})",
                    fmt::rate(st.up_rate),
                    fmt::limit(st.up_limit, &app.i18n)
                ),
                t.style(t.up),
            ));
            spans.push(sep.clone());
            spans.push(Span::styled(
                format!("{}: ", app.t("status.peers")),
                t.style(t.dim),
            ));
            spans.push(Span::raw(st.peers.to_string()));
            if let Some(ms) = st.latency_ms {
                spans.push(Span::raw("  "));
                spans.push(Span::styled(
                    format!("{}: ", app.t("status.latency")),
                    t.style(t.dim),
                ));
                spans.push(Span::raw(fmt::latency(ms)));
            }
            if let Some(tor) = &st.tor {
                spans.push(sep.clone());
                spans.push(Span::styled(
                    format!("{}: ", app.t("status.tor")),
                    t.style(t.dim),
                ));
                spans.push(Span::raw(tor.clone()));
            }
        }
    }
    let style = if t.color {
        Style::default().bg(t.bar_bg)
    } else {
        Style::default().add_modifier(Modifier::REVERSED)
    };
    f.render_widget(Paragraph::new(Line::from(spans)).style(style), area);
}

fn message_line(f: &mut Frame, app: &App, area: Rect) {
    let (text, style) = match app.visible_message() {
        Some((m, true)) => (m.to_owned(), app.theme.style(app.theme.err)),
        Some((m, false)) => (m.to_owned(), app.theme.style(app.theme.ok)),
        None => (
            app.t(if app.screen == Screen::Torrents {
                "hint.keys"
            } else {
                "hint.other"
            })
            .to_owned(),
            app.theme.style(app.theme.dim),
        ),
    };
    f.render_widget(
        Paragraph::new(fmt::ellipsis(&text, area.width as usize)).style(style),
        area,
    );
}

pub(crate) fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width.saturating_sub(2));
    let h = h.min(area.height.saturating_sub(2));
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

fn help(f: &mut Frame, app: &App) {
    let mut keys = vec![
        "help.nav",
        "help.detail",
        "help.files_up",
        "help.add",
        "help.pause",
        "help.remove",
        "help.recheck",
        "help.seq",
        "help.prio",
        "help.queue",
        "help.announce",
        "help.network",
        "help.screens",
        "help.quarantine",
        "help.search",
        "help.rss",
        "help.schedule",
        "help.profile",
        "help.theme",
        "help.mouse",
        "help.quit",
    ];
    if app.vim {
        keys.insert(1, "help.vim");
    }
    let mut lines: Vec<Line> = keys
        .iter()
        .map(|k| Line::raw(app.t(k).to_owned()))
        .collect();
    lines.push(Line::raw(""));
    lines.push(Line::styled(
        app.t("help.close").to_owned(),
        app.theme.style(app.theme.dim),
    ));
    let area = centered(f.area(), 74, lines.len() as u16 + 2);
    f.render_widget(Clear, area);
    f.render_widget(
        Paragraph::new(lines)
            .block(block(app, app.t("help.title")))
            .style(app.theme.base()),
        area,
    );
}

fn add_dialog(f: &mut Frame, app: &App, input: &str, error: Option<&str>) {
    let area = centered(f.area(), 80, 8);
    f.render_widget(Clear, area);
    let cursor = if app.theme.ascii { "_" } else { "▏" };
    let mut lines = vec![
        Line::raw(app.t("add.prompt").to_owned()),
        Line::styled(
            format!(
                "> {}{cursor}",
                fmt::ellipsis(input, area.width.saturating_sub(6) as usize)
            ),
            app.theme.style(app.theme.accent),
        ),
        Line::raw(""),
    ];
    match error {
        Some(e) => lines.push(Line::styled(e.to_owned(), app.theme.style(app.theme.err))),
        None => lines.push(Line::styled(
            app.t("add.hint").to_owned(),
            app.theme.style(app.theme.dim),
        )),
    }
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(block(app, app.t("add.title")))
            .style(app.theme.base()),
        area,
    );
}

fn remove_dialog(f: &mut Frame, app: &App, name: &str) {
    let area = centered(f.area(), 70, 8);
    f.render_widget(Clear, area);
    let lines = vec![
        Line::raw(app.t("remove.question").to_owned()),
        Line::styled(fmt::ellipsis(name, 64), app.theme.title()),
        Line::raw(""),
        Line::raw(app.t("remove.keep").to_owned()),
        Line::styled(
            app.t("remove.delete").to_owned(),
            app.theme.style(app.theme.err),
        ),
        Line::styled(
            app.t("remove.cancel").to_owned(),
            app.theme.style(app.theme.dim),
        ),
    ];
    f.render_widget(
        Paragraph::new(lines)
            .block(block(app, app.t("remove.title")))
            .style(app.theme.base()),
        area,
    );
}

fn quit_dialog(f: &mut Frame, app: &App) {
    let area = centered(f.area(), 64, 6);
    f.render_widget(Clear, area);
    let lines = vec![
        Line::raw(app.t("quit.question").to_owned()),
        Line::raw(""),
        Line::from(vec![
            Span::styled(app.t("quit.yes").to_owned(), app.theme.style(app.theme.err)),
            Span::raw("   "),
            Span::raw(app.t("quit.no").to_owned()),
        ]),
    ];
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: true })
            .block(block(app, app.t("quit.title")))
            .style(app.theme.base()),
        area,
    );
}
