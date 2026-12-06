//! Colour themes and graceful degradation (no colour, ASCII only).

use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Dark,
    Light,
}

#[derive(Debug, Clone)]
pub struct Theme {
    pub kind: Kind,
    pub color: bool,
    pub ascii: bool,
    pub fg: Color,
    pub dim: Color,
    pub accent: Color,
    pub ok: Color,
    pub warn: Color,
    pub err: Color,
    pub down: Color,
    pub up: Color,
    pub sel_bg: Color,
    pub sel_fg: Color,
    pub bar_bg: Color,
}

impl Theme {
    pub fn new(kind: Kind, color: bool, ascii: bool) -> Theme {
        let mut t = match kind {
            Kind::Dark => Theme {
                kind,
                color,
                ascii,
                fg: Color::Gray,
                dim: Color::DarkGray,
                accent: Color::Cyan,
                ok: Color::Green,
                warn: Color::Yellow,
                err: Color::LightRed,
                down: Color::LightCyan,
                up: Color::LightMagenta,
                sel_bg: Color::Rgb(40, 52, 70),
                sel_fg: Color::White,
                bar_bg: Color::Rgb(24, 28, 36),
            },
            Kind::Light => Theme {
                kind,
                color,
                ascii,
                fg: Color::Black,
                dim: Color::Gray,
                accent: Color::Blue,
                ok: Color::Green,
                warn: Color::Rgb(160, 100, 0),
                err: Color::Red,
                down: Color::Blue,
                up: Color::Magenta,
                sel_bg: Color::Rgb(205, 220, 240),
                sel_fg: Color::Black,
                bar_bg: Color::Rgb(230, 232, 236),
            },
        };
        if !color {
            for c in [
                &mut t.fg,
                &mut t.dim,
                &mut t.accent,
                &mut t.ok,
                &mut t.warn,
                &mut t.err,
                &mut t.down,
                &mut t.up,
                &mut t.sel_bg,
                &mut t.sel_fg,
                &mut t.bar_bg,
            ] {
                *c = Color::Reset;
            }
        }
        t
    }

    pub fn toggled(&self) -> Theme {
        let k = if self.kind == Kind::Dark {
            Kind::Light
        } else {
            Kind::Dark
        };
        Theme::new(k, self.color, self.ascii)
    }

    pub fn base(&self) -> Style {
        Style::default().fg(self.fg)
    }

    pub fn style(&self, c: Color) -> Style {
        Style::default().fg(c)
    }

    pub fn selected(&self) -> Style {
        if self.color {
            Style::default()
                .bg(self.sel_bg)
                .fg(self.sel_fg)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().add_modifier(Modifier::REVERSED)
        }
    }

    pub fn title(&self) -> Style {
        Style::default()
            .fg(self.accent)
            .add_modifier(Modifier::BOLD)
    }

    pub fn border(&self) -> symbols::border::Set<'static> {
        if self.ascii {
            symbols::border::Set {
                top_left: "+",
                top_right: "+",
                bottom_left: "+",
                bottom_right: "+",
                vertical_left: "|",
                vertical_right: "|",
                horizontal_top: "-",
                horizontal_bottom: "-",
            }
        } else {
            symbols::border::ROUNDED
        }
    }

    pub fn marker(&self) -> symbols::Marker {
        if self.ascii {
            symbols::Marker::Dot
        } else {
            symbols::Marker::Braille
        }
    }

    /// Characters for a full, partial and empty cell of a bar.
    pub fn bar_chars(&self) -> (char, char, char) {
        if self.ascii {
            ('#', '+', '.')
        } else {
            ('█', '▒', '░')
        }
    }

    pub fn arrows(&self) -> (&'static str, &'static str) {
        if self.ascii {
            ("v", "^")
        } else {
            ("↓", "↑")
        }
    }
}

/// Decides colour/Unicode support from the environment.
pub fn detect(force_ascii: bool) -> (bool, bool) {
    let no_color = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
    let term = std::env::var("TERM").unwrap_or_default();
    let dumb = term == "dumb";
    // The Linux virtual console lacks most box-drawing and Braille glyphs.
    let limited_glyphs = term == "linux" || dumb;
    let color = !no_color && !dumb;
    let ascii = force_ascii || limited_glyphs;
    (color, ascii)
}
