//! Drawing of the Search, RSS and Scheduler screens and their dialogs.

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};
use ratatui::Frame;
use torrente_core::api::{clean, ScheduleAction};

use crate::app::{App, Screen};
use crate::fmt;
use crate::ui::{block, centered};

/// Rows `[start, end)` of a list of `len` rows shown in `height` lines, keeping `sel` visible.
fn window(sel: usize, len: usize, height: usize) -> std::ops::Range<usize> {
    let h = height.max(1);
    let start = (sel + 1).saturating_sub(h).min(len.saturating_sub(h));
    start..(start + h).min(len)
}

/// `s` cut or padded to exactly `width` characters (keeps the next column aligned).
fn pad(s: &str, width: usize) -> String {
    let mut out = fmt::ellipsis(s, width);
    let n = out.chars().count();
    out.extend(std::iter::repeat_n(' ', width.saturating_sub(n)));
    out
}

fn cursor(app: &App) -> &'static str {
    if app.theme.ascii {
        "_"
    } else {
        "▏"
    }
}

/// Shows the end of `s` when it does not fit (the part being typed).
fn tail(s: &str, width: usize) -> String {
    let n = s.chars().count();
    if n <= width {
        s.to_owned()
    } else {
        let skip = n - width.saturating_sub(1);
        format!("…{}", s.chars().skip(skip).collect::<String>())
    }
}

pub fn search_screen(f: &mut Frame, app: &App, area: Rect) {
    let t = &app.theme;
    let s = &app.search;
    let width = area.width.saturating_sub(4) as usize;
    let mut lines = vec![Line::from(vec![
        Span::styled(format!("{} ", app.t("search.prompt")), t.style(t.dim)),
        Span::styled(
            format!(
                "{}{}",
                tail(&s.input, width.saturating_sub(12)),
                if s.editing { cursor(app) } else { "" }
            ),
            t.style(t.accent),
        ),
    ])];
    let state = if s.running.is_some() {
        app.t("search.running")
    } else if s.editing {
        app.t("search.keys_editing")
    } else {
        app.t("search.keys")
    };
    lines.push(Line::styled(state.to_owned(), t.style(t.dim)));
    for (src, e) in &s.errors {
        lines.push(Line::styled(
            fmt::ellipsis(&format!("{}: {}", clean(src), clean(e)), width),
            t.style(t.warn),
        ));
    }
    lines.push(Line::raw(""));
    if s.done && s.results.is_empty() && s.running.is_none() {
        lines.push(Line::styled(
            app.t("search.none").to_owned(),
            t.style(t.dim),
        ));
    }
    if !s.done && s.running.is_none() {
        lines.push(Line::styled(
            app.t("search.about").to_owned(),
            t.style(t.dim),
        ));
    }
    let room = (area.height as usize).saturating_sub(lines.len() + 2);
    for i in window(s.sel, s.results.len(), room) {
        let r = &s.results[i];
        let sel = i == s.sel && !s.editing;
        let style = if sel { t.selected() } else { t.base() };
        let right = format!(
            "  {:>10}  {}",
            r.size.map(fmt::bytes).unwrap_or_else(|| "?".into()),
            fmt::ellipsis(r.category.as_deref().unwrap_or("-"), 14)
        );
        let left_w = width.saturating_sub(right.chars().count());
        lines.push(Line::from(vec![
            Span::styled(
                pad(
                    &format!("{}{}", if sel { "> " } else { "  " }, r.title),
                    left_w,
                ),
                style,
            ),
            Span::styled(right, t.style(t.dim)),
        ]));
    }
    f.render_widget(
        Paragraph::new(lines)
            .block(block(app, app.t(Screen::Search.key())))
            .style(t.base()),
        area,
    );
}

pub fn rss_screen(f: &mut Frame, app: &App, area: Rect) {
    let t = &app.theme;
    let r = &app.rss;
    let parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length((r.feeds.len() as u16).clamp(1, 6) + 3),
            Constraint::Min(3),
        ])
        .split(area);
    let width = area.width.saturating_sub(4) as usize;
    let mut lines = Vec::new();
    if r.feeds.is_empty() {
        lines.push(Line::styled(app.t("rss.empty").to_owned(), t.style(t.dim)));
    }
    for (i, f) in r.feeds.iter().enumerate() {
        let sel = i == r.feed;
        let state = if !f.feed.enabled {
            (app.t("rss.disabled").to_owned(), t.dim)
        } else if let Some(e) = &f.error {
            (clean(e), t.err)
        } else if let Some(s) = f.checked_secs_ago {
            (
                format!(
                    "{} {} · {} {}",
                    app.t("rss.checked"),
                    fmt::duration(s, &app.i18n),
                    f.items.len(),
                    app.t("rss.items")
                ),
                t.ok,
            )
        } else {
            (app.t("rss.pending").to_owned(), t.warn)
        };
        let rules = if f.feed.rules.is_empty() {
            app.t("rss.no_rules").to_owned()
        } else {
            f.feed
                .rules
                .iter()
                .map(|r| format!("“{}”", r.include))
                .collect::<Vec<_>>()
                .join(", ")
        };
        lines.push(Line::from(vec![
            Span::styled(
                pad(
                    &format!("{}{}", if sel { "> " } else { "  " }, f.feed.url),
                    width / 2,
                ),
                if sel { t.selected() } else { t.base() },
            ),
            Span::styled(pad(&format!("  {}", state.0), width / 3), t.style(state.1)),
            Span::styled(
                fmt::ellipsis(&format!("  {rules}"), width / 6),
                t.style(t.dim),
            ),
        ]));
    }
    lines.push(Line::styled(
        app.t("rss.keys").to_owned(),
        t.style(t.accent),
    ));
    f.render_widget(
        Paragraph::new(lines)
            .block(block(app, app.t(Screen::Rss.key())))
            .style(t.base()),
        parts[0],
    );

    let mut lines = Vec::new();
    let items = r
        .feeds
        .get(r.feed)
        .map(|f| f.items.as_slice())
        .unwrap_or(&[]);
    let room = (parts[1].height as usize).saturating_sub(2);
    for i in window(r.item, items.len(), room) {
        let e = &items[i];
        let sel = i == r.item;
        let mark = if e.downloaded {
            if t.ascii {
                "v "
            } else {
                "↓ "
            }
        } else {
            "  "
        };
        let right = format!("  {:>10}", e.item.size.map(fmt::bytes).unwrap_or_default());
        lines.push(Line::from(vec![
            Span::styled(mark, t.style(t.ok)),
            Span::styled(
                pad(
                    &e.item.title,
                    width.saturating_sub(right.chars().count() + 2),
                ),
                if sel {
                    t.selected()
                } else if e.item.torrent.is_none() {
                    t.style(t.dim)
                } else {
                    t.base()
                },
            ),
            Span::styled(right, t.style(t.dim)),
        ]));
    }
    f.render_widget(
        Paragraph::new(lines)
            .block(block(app, app.t("rss.items_title")))
            .style(t.base()),
        parts[1],
    );
}

pub fn schedule_screen(f: &mut Frame, app: &App, area: Rect) {
    let t = &app.theme;
    let mut lines = Vec::new();
    match &app.schedule.status {
        None => lines.push(Line::raw(app.t("msg.disconnected").to_owned())),
        Some(st) => {
            let on = st.config.enabled;
            lines.push(Line::from(vec![
                Span::styled(format!("{}: ", app.t("schedule.state")), t.style(t.dim)),
                Span::styled(
                    app.t(if on { "settings.on" } else { "settings.off" })
                        .to_owned(),
                    t.style(if on { t.ok } else { t.dim }),
                ),
            ]));
            lines.push(Line::raw(""));
            if st.config.rules.is_empty() {
                lines.push(Line::styled(
                    app.t("schedule.empty").to_owned(),
                    t.style(t.dim),
                ));
            }
            for (i, r) in st.config.rules.iter().enumerate() {
                let sel = i == app.schedule.sel;
                let days = if r.days.is_empty() {
                    app.t("schedule.every_day").to_owned()
                } else {
                    r.days
                        .iter()
                        .map(|d| app.i18n.t(&format!("day.{d}")).to_owned())
                        .collect::<Vec<_>>()
                        .join(",")
                };
                let what = match r.action {
                    ScheduleAction::Pause => app.t("schedule.pause").to_owned(),
                    ScheduleAction::Limit => format!(
                        "{} ↓ {} ↑ {}",
                        app.t("schedule.limit"),
                        fmt::limit(u64::from(r.download_kbps) * 1024, &app.i18n),
                        fmt::limit(u64::from(r.upload_kbps) * 1024, &app.i18n)
                    ),
                };
                let active = on && st.active == Some(i);
                lines.push(Line::from(vec![
                    Span::styled(
                        format!(
                            "{}{}–{}  {days}: {what}",
                            if sel { "> " } else { "  " },
                            r.start,
                            r.end
                        ),
                        if sel { t.selected() } else { t.base() },
                    ),
                    Span::styled(
                        if active {
                            format!("  ← {}", app.t("schedule.now"))
                        } else {
                            String::new()
                        },
                        t.style(t.ok),
                    ),
                ]));
            }
        }
    }
    lines.push(Line::raw(""));
    lines.push(Line::styled(
        app.t("schedule.keys").to_owned(),
        t.style(t.accent),
    ));
    lines.push(Line::styled(
        app.t("schedule.cli").to_owned(),
        t.style(t.dim),
    ));
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(block(app, app.t(Screen::Scheduler.key())))
            .style(t.base()),
        area,
    );
}

pub fn rss_add_dialog(
    f: &mut Frame,
    app: &App,
    url: &str,
    include: &str,
    field: u8,
    error: Option<&str>,
) {
    let t = &app.theme;
    let area = centered(f.area(), 80, 11);
    f.render_widget(Clear, area);
    let w = area.width.saturating_sub(6) as usize;
    let input = |text: &str, active: bool| {
        Line::styled(
            format!(
                "> {}{}",
                tail(text, w),
                if active { cursor(app) } else { "" }
            ),
            if active { t.style(t.accent) } else { t.base() },
        )
    };
    let mut lines = vec![
        Line::raw(app.t("rss.add_url").to_owned()),
        input(url, field == 0),
        Line::raw(app.t("rss.add_include").to_owned()),
        input(include, field == 1),
        Line::raw(""),
    ];
    match error {
        Some(e) => lines.push(Line::styled(e.to_owned(), t.style(t.err))),
        None => lines.push(Line::styled(
            app.t("rss.add_hint").to_owned(),
            t.style(t.dim),
        )),
    }
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(block(app, app.t("rss.add_title")))
            .style(t.base()),
        area,
    );
}

pub fn rss_remove_dialog(f: &mut Frame, app: &App, url: &str) {
    let area = centered(f.area(), 70, 7);
    f.render_widget(Clear, area);
    let lines = vec![
        Line::styled(
            fmt::ellipsis(url, area.width.saturating_sub(4) as usize),
            app.theme.title(),
        ),
        Line::raw(""),
        Line::raw(app.t("rss.remove_question").to_owned()),
        Line::styled(
            app.t("rss.remove_keys").to_owned(),
            app.theme.style(app.theme.dim),
        ),
    ];
    f.render_widget(
        Paragraph::new(lines)
            .block(block(app, app.t("rss.remove_title")))
            .style(app.theme.base()),
        area,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_keeps_the_selection_visible() {
        assert_eq!(window(0, 100, 10), 0..10);
        assert_eq!(window(9, 100, 10), 0..10);
        assert_eq!(window(10, 100, 10), 1..11);
        assert_eq!(window(99, 100, 10), 90..100);
        assert_eq!(window(0, 3, 10), 0..3);
        assert_eq!(window(0, 0, 0), 0..0);
        assert_eq!(tail("abcdef", 4), "…def");
    }
}
