//! Drawing for the normal network and the file chooser: the offer after a while without
//! peers on I2P, the move between networks, the proxy address and the list of files.

use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};
use ratatui::Frame;
use torrente_core::api::{ClearnetStatus, Net};

use crate::app::App;
use crate::fmt;
use crate::ui::{block, centered};

/// Short name of a torrent's network for the list.
pub(crate) fn net_label(app: &App, n: Net) -> String {
    app.t(match n {
        Net::I2p => "net.i2p",
        Net::Clear => "net.clear",
    })
    .to_owned()
}

/// What the route in use means for the user's address, in one or two sentences.
fn route_explanation(app: &App, c: &ClearnetStatus) -> String {
    match c.route.as_str() {
        "proxy" => app
            .t("net.route_proxy")
            .replace("{proxy}", c.proxy.as_deref().unwrap_or("?")),
        "tor" => app.t("net.route_tor").to_owned(),
        _ => match &c.bind_address {
            Some(b) => app.t("net.route_bound").replace("{bind}", b),
            None => app.t("net.route_direct").to_owned(),
        },
    }
}

pub(crate) fn network_dialog(f: &mut Frame, app: &App, name: &str, to: Net, offer: bool) {
    let t = &app.theme;
    let area = centered(f.area(), 78, if to == Net::Clear { 19 } else { 10 });
    f.render_widget(Clear, area);
    let w = area.width.saturating_sub(4) as usize;
    let mut lines = vec![
        Line::styled(fmt::ellipsis(name, w), t.title()),
        Line::raw(""),
    ];
    let title;
    match to {
        Net::Clear => {
            title = if offer {
                "net.offer_title"
            } else {
                "net.to_clear_title"
            };
            if offer {
                let secs = app
                    .torrents
                    .iter()
                    .find(|x| x.name == name)
                    .and_then(|x| x.no_peers_secs)
                    .unwrap_or(60);
                lines.push(Line::raw(
                    app.t("net.offer_text")
                        .replace("{time}", &fmt::duration(secs, &app.i18n)),
                ));
                lines.push(Line::raw(""));
            }
            lines.push(Line::raw(app.t("net.clear_what").to_owned()));
            lines.push(Line::raw(""));
            let c = app
                .status
                .as_ref()
                .map(|s| s.clearnet.clone())
                .unwrap_or_default();
            let direct = c.route == "direct";
            lines.push(Line::styled(
                route_explanation(app, &c),
                t.style(if direct && c.bind_address.is_none() {
                    t.warn
                } else {
                    t.ok
                })
                .add_modifier(Modifier::BOLD),
            ));
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                app.t("net.separate").to_owned(),
                t.style(t.dim),
            ));
            lines.push(Line::raw(""));
            lines.push(Line::from(vec![
                Span::styled(app.t("net.yes_clear").to_owned(), t.style(t.accent)),
                Span::raw("   "),
                Span::raw(
                    app.t(if offer { "net.no_wait" } else { "quit.no" })
                        .to_owned(),
                ),
            ]));
        }
        Net::I2p => {
            title = "net.to_i2p_title";
            lines.push(Line::raw(app.t("net.to_i2p_text").to_owned()));
            lines.push(Line::raw(""));
            lines.push(Line::from(vec![
                Span::styled(app.t("net.yes_i2p").to_owned(), t.style(t.accent)),
                Span::raw("   "),
                Span::raw(app.t("quit.no").to_owned()),
            ]));
        }
    }
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(block(app, app.t(title)))
            .style(t.base()),
        area,
    );
}

pub(crate) fn files_dialog(
    f: &mut Frame,
    app: &App,
    name: &str,
    files: &[(String, u64)],
    wanted: &[bool],
    sel: usize,
) {
    let t = &app.theme;
    let full = f.area();
    let h = (files.len() as u16 + 7)
        .min(full.height.saturating_sub(2))
        .max(9);
    let area = centered(full, 90, h);
    f.render_widget(Clear, area);
    let w = area.width.saturating_sub(4) as usize;
    let rows = area.height.saturating_sub(7) as usize;
    let start = if rows == 0 {
        0
    } else {
        sel.saturating_sub(rows - 1)
            .min(files.len().saturating_sub(rows))
    };
    let (on, off) = if t.ascii {
        ("[x]", "[ ]")
    } else {
        ("[✓]", "[ ]")
    };
    let mut lines = vec![Line::styled(fmt::ellipsis(name, w), t.title())];
    for (i, (path, size)) in files.iter().enumerate().skip(start).take(rows) {
        let mark = if wanted.get(i).copied().unwrap_or(false) {
            on
        } else {
            off
        };
        let size = fmt::bytes(*size);
        let room = w.saturating_sub(size.chars().count() + 6);
        let text = format!(
            "{mark} {:<room$} {size}",
            fmt::ellipsis(path, room),
            room = room
        );
        let style = if i == sel {
            t.selected()
        } else if wanted.get(i).copied().unwrap_or(false) {
            t.base()
        } else {
            t.style(t.dim)
        };
        lines.push(Line::styled(text, style));
    }
    lines.push(Line::raw(""));
    let n = wanted.iter().filter(|w| **w).count();
    let bytes: u64 = files
        .iter()
        .zip(wanted)
        .filter(|(_, w)| **w)
        .map(|((_, s), _)| *s)
        .sum();
    lines.push(Line::raw(
        app.t("files.summary")
            .replace("{n}", &n.to_string())
            .replace("{total}", &files.len().to_string())
            .replace("{size}", &fmt::bytes(bytes)),
    ));
    lines.push(Line::styled(app.t("files.keys").to_owned(), t.style(t.dim)));
    f.render_widget(
        Paragraph::new(lines)
            .block(block(app, app.t("files.title")))
            .style(t.base()),
        area,
    );
}

pub(crate) fn proxy_dialog(f: &mut Frame, app: &App, input: &str, error: Option<&str>) {
    let t = &app.theme;
    let area = centered(f.area(), 80, 9);
    f.render_widget(Clear, area);
    let cursor = if t.ascii { "_" } else { "▏" };
    let mut lines = vec![
        Line::raw(app.t("proxy.prompt").to_owned()),
        Line::styled(
            format!(
                "> {}{cursor}",
                fmt::ellipsis(input, area.width.saturating_sub(6) as usize)
            ),
            t.style(t.accent),
        ),
        Line::raw(""),
    ];
    match error {
        Some(e) => lines.push(Line::styled(e.to_owned(), t.style(t.err))),
        None => lines.push(Line::styled(app.t("proxy.hint").to_owned(), t.style(t.dim))),
    }
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(block(app, app.t("proxy.title")))
            .style(t.base()),
        area,
    );
}

/// Lines of the settings screen about the normal network.
pub(crate) fn settings_lines<'a>(app: &'a App, c: &ClearnetStatus) -> Vec<Line<'a>> {
    let t = &app.theme;
    let label = |k: &str| Span::styled(format!("{:<22}", app.t(k)), t.style(t.dim));
    let key = |k: &str| Span::styled(format!("  [{k}]"), t.style(t.accent));
    let mut lines = vec![
        Line::raw(""),
        Line::styled(app.t("clearnet.title").to_owned(), t.title()),
    ];
    let route = app
        .i18n
        .t(&format!("clearnet.route_{}", c.route))
        .to_owned();
    let mut detail = String::new();
    if c.route == "proxy" {
        if let Some(p) = &c.proxy {
            detail = format!(" ({p})");
        }
    } else if c.route == "direct" {
        if let Some(b) = &c.bind_address {
            detail = format!(" ({} {b})", app.t("clearnet.only_via"));
        }
    }
    lines.push(Line::from(vec![
        label("clearnet.route"),
        Span::styled(
            format!("{route}{detail}"),
            t.style(if c.route == "direct" && c.bind_address.is_none() {
                t.warn
            } else {
                t.ok
            }),
        ),
        key("c"),
        key("x"),
    ]));
    lines.push(Line::styled(
        format!("  {}", route_explanation(app, c)),
        t.style(t.dim),
    ));
    lines.push(Line::from(vec![
        label("clearnet.offer"),
        Span::raw(if c.offer_after_secs == 0 {
            app.t("clearnet.offer_never").to_owned()
        } else {
            app.t("clearnet.offer_after")
                .replace("{time}", &fmt::duration(c.offer_after_secs, &app.i18n))
        }),
        key("o"),
    ]));
    let state = if !c.active {
        app.t("clearnet.closed").to_owned()
    } else if !c.online {
        app.t("clearnet.blocked").to_owned()
    } else {
        match c.listen_port {
            Some(p) => app
                .t("clearnet.open_port")
                .replace("{port}", &p.to_string()),
            None => app.t("clearnet.open").to_owned(),
        }
    };
    lines.push(Line::from(vec![
        label("clearnet.state"),
        Span::styled(
            state,
            if c.active && !c.online {
                t.style(t.err)
            } else {
                t.base()
            },
        ),
    ]));
    if let Some(e) = &c.error {
        lines.push(Line::styled(format!("  {e}"), t.style(t.err)));
    }
    lines.push(Line::styled(
        format!("  {}", app.t("clearnet.help")),
        t.style(t.dim),
    ));
    lines
}
