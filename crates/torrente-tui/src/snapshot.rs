//! Renders the interface off-screen: as plain text (tests) or as an SVG image (README
//! screenshots, generated from the real interface instead of hand-made pictures).

use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};
use ratatui::Terminal;

use crate::app::App;
use crate::ui;

/// Draws the app into an off-screen buffer of `w`×`h` cells.
pub fn render(app: &mut App, w: u16, h: u16) -> Buffer {
    let mut term = Terminal::new(TestBackend::new(w, h)).expect("test backend");
    term.draw(|f| ui::draw(f, app)).expect("draw");
    term.backend().buffer().clone()
}

pub fn to_text(buf: &Buffer) -> String {
    let area = buf.area;
    let mut out = String::new();
    for y in 0..area.height {
        let mut line = String::new();
        for x in 0..area.width {
            line.push_str(buf[(x, y)].symbol());
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

/// Terminal palette used for the SVG (a neutral dark scheme).
fn rgb(c: Color, default: (u8, u8, u8)) -> (u8, u8, u8) {
    match c {
        Color::Reset => default,
        Color::Black => (24, 26, 32),
        Color::Red => (224, 85, 85),
        Color::Green => (106, 190, 120),
        Color::Yellow => (220, 180, 80),
        Color::Blue => (90, 140, 230),
        Color::Magenta => (190, 120, 220),
        Color::Cyan => (90, 190, 210),
        Color::Gray => (200, 204, 212),
        Color::DarkGray => (110, 116, 128),
        Color::LightRed => (240, 110, 110),
        Color::LightGreen => (140, 220, 150),
        Color::LightYellow => (240, 210, 120),
        Color::LightBlue => (130, 170, 250),
        Color::LightMagenta => (220, 150, 240),
        Color::LightCyan => (130, 220, 235),
        Color::White => (240, 242, 245),
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Indexed(_) => default,
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// SVG of the buffer, with a window frame. Monospace text, one `<text>` per run of cells
/// sharing a style, so the file stays small and selectable.
pub fn to_svg(buf: &Buffer, title: &str) -> String {
    const CW: f32 = 8.4;
    const CH: f32 = 17.0;
    const PAD: f32 = 14.0;
    const BAR: f32 = 30.0;
    let bg_default = (17, 20, 26);
    let fg_default = (200, 204, 212);
    let area = buf.area;
    let width = area.width as f32 * CW + PAD * 2.0;
    let height = area.height as f32 * CH + PAD * 2.0 + BAR;
    let mut s = String::new();
    s.push_str(&format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width:.0}\" height=\"{height:.0}\" viewBox=\"0 0 {width:.0} {height:.0}\" role=\"img\" aria-label=\"{}\">\n",
        esc(title)
    ));
    s.push_str(&format!(
        "<rect width=\"100%\" height=\"100%\" rx=\"10\" fill=\"rgb(30,33,40)\"/>\n\
         <circle cx=\"20\" cy=\"15\" r=\"5\" fill=\"rgb(110,116,128)\"/>\
         <circle cx=\"38\" cy=\"15\" r=\"5\" fill=\"rgb(110,116,128)\"/>\
         <circle cx=\"56\" cy=\"15\" r=\"5\" fill=\"rgb(110,116,128)\"/>\n\
         <text x=\"{:.0}\" y=\"20\" fill=\"rgb(150,156,168)\" font-family=\"sans-serif\" font-size=\"12\" text-anchor=\"middle\">{}</text>\n\
         <rect x=\"{PAD}\" y=\"{BAR}\" width=\"{:.0}\" height=\"{:.0}\" fill=\"rgb{bg_default:?}\"/>\n",
        width / 2.0,
        esc(title),
        area.width as f32 * CW,
        area.height as f32 * CH
    ));
    s.push_str("<g font-family=\"'DejaVu Sans Mono','Cascadia Mono',Menlo,Consolas,monospace\" font-size=\"14\" xml:space=\"preserve\">\n");
    for y in 0..area.height {
        let ty = BAR + y as f32 * CH;
        let mut x = 0;
        while x < area.width {
            let cell = &buf[(x, y)];
            let reversed = cell.modifier.contains(Modifier::REVERSED);
            let (mut fg, mut bg) = (rgb(cell.fg, fg_default), rgb(cell.bg, bg_default));
            if reversed {
                std::mem::swap(&mut fg, &mut bg);
            }
            let bold = cell.modifier.contains(Modifier::BOLD);
            // Extend the run while the style is the same.
            let start = x;
            let mut text = String::new();
            while x < area.width {
                let c = &buf[(x, y)];
                if c.fg != cell.fg || c.bg != cell.bg || c.modifier != cell.modifier {
                    break;
                }
                text.push_str(c.symbol());
                x += 1;
            }
            let px = PAD + start as f32 * CW;
            let run = (x - start) as f32 * CW;
            if bg != bg_default {
                s.push_str(&format!(
                    "<rect x=\"{px:.1}\" y=\"{ty:.1}\" width=\"{run:.1}\" height=\"{CH}\" fill=\"rgb{bg:?}\"/>"
                ));
            }
            if !text.trim().is_empty() {
                s.push_str(&format!(
                    "<text x=\"{px:.1}\" y=\"{:.1}\" fill=\"rgb{fg:?}\"{} textLength=\"{run:.1}\" lengthAdjust=\"spacingAndGlyphs\">{}</text>",
                    ty + CH * 0.78,
                    if bold { " font-weight=\"bold\"" } else { "" },
                    esc(&text)
                ));
            }
        }
        s.push('\n');
    }
    s.push_str("</g>\n</svg>\n");
    s
}
