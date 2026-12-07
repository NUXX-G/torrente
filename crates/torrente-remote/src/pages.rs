//! HTML pages. Every value that may come from the network (torrent names, file paths,
//! verdicts, errors) goes through [`esc`]. No JavaScript, no external resources.

use std::fmt::Write;

use torrente_core::api::{QuarantineItem, Status, TorrentInfo};

pub const CSS: &str = "\
:root{color-scheme:light dark;--a:#3b6;--w:#c80;--e:#c33;--d:#888}\
body{font:15px/1.45 system-ui,sans-serif;margin:0 auto;max-width:960px;padding:12px}\
h1{font-size:20px;margin:4px 0 12px}h2{font-size:16px;margin:18px 0 8px}\
nav a{margin-right:14px}table{border-collapse:collapse;width:100%}\
td,th{padding:6px 4px;border-bottom:1px solid #8884;text-align:left;vertical-align:top}\
.n{word-break:break-word}.d{color:var(--d)}.ok{color:var(--a)}.warn{color:var(--w)}.err{color:var(--e)}\
form{display:inline}input[type=text],input[type=password],input[type=number]{padding:6px;font:inherit}\
input[type=text]{width:70%}input[type=number]{width:90px}button{font:inherit;padding:4px 10px;margin:2px}\
progress{width:110px}\
.box{border:1px solid #8886;border-radius:6px;padding:10px;margin:10px 0}";

/// HTML-escapes text (element content and quoted attribute values).
pub fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            c if c.is_control() => o.push('\u{FFFD}'),
            c => o.push(c),
        }
    }
    o
}

fn page(title: &str, body: &str) -> String {
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <meta name=\"referrer\" content=\"no-referrer\">\
         <title>{}</title><link rel=\"stylesheet\" href=\"/style.css\"></head><body>{body}</body></html>",
        esc(title)
    )
}

fn bytes(n: u64) -> String {
    const U: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

fn hidden(csrf: &str) -> String {
    format!(
        "<input type=\"hidden\" name=\"csrf\" value=\"{}\">",
        esc(csrf)
    )
}

fn button(action: &str, label: &str, csrf: &str, extra: &str) -> String {
    format!(
        "<form method=\"post\" action=\"{}\">{}{extra}<button>{}</button></form>",
        esc(action),
        hidden(csrf),
        esc(label)
    )
}

pub fn login(error: Option<&str>) -> String {
    let err = error
        .map(|e| format!("<p class=\"err\">{}</p>", esc(e)))
        .unwrap_or_default();
    page(
        "Torrente",
        &format!(
            "<h1>Torrente</h1>{err}<form method=\"post\" action=\"/login\">\
             <input type=\"password\" name=\"password\" autocomplete=\"current-password\" \
             placeholder=\"Password\" autofocus> <button>Log in</button></form>\
             <p class=\"d\">Remote control over I2P. Failed attempts are limited.</p>"
        ),
    )
}

pub fn message(text: &str) -> String {
    page(
        "Torrente",
        &format!(
            "<h1>Torrente</h1><p>{}</p><p><a href=\"/\">Back</a></p>",
            esc(text)
        ),
    )
}

fn nav(csrf: &str) -> String {
    format!(
        "<nav><a href=\"/\">Torrents</a><a href=\"/quarantine\">Quarantine</a>{}</nav>",
        button("/logout", "Log out", csrf, "")
    )
}

pub fn dashboard(status: Option<&Status>, list: &[TorrentInfo], csrf: &str) -> String {
    let mut b = format!("<h1>Torrente</h1>{}", nav(csrf));
    if let Some(s) = status {
        let (cls, ks) = if s.kill_switch_engaged {
            ("err", "kill switch: traffic stopped")
        } else {
            ("ok", "I2P connected")
        };
        let _ = write!(
            b,
            "<div class=\"box\"><span class=\"{cls}\">{ks}</span> · ↓ {}/s · ↑ {}/s · {} peers{}",
            bytes(s.down_rate),
            bytes(s.up_rate),
            s.peers,
            if s.quarantine_held > 0 {
                format!(
                    " · <a class=\"warn\" href=\"/quarantine\">{} held in quarantine</a>",
                    s.quarantine_held
                )
            } else {
                String::new()
            }
        );
        let _ = write!(
            b,
            "<br><form method=\"post\" action=\"/limits\">{}Limits KiB/s (0 = none): \
             ↓ <input type=\"number\" min=\"0\" name=\"down\" value=\"{}\"> \
             ↑ <input type=\"number\" min=\"0\" name=\"up\" value=\"{}\"> <button>Apply</button></form></div>",
            hidden(csrf),
            s.down_limit / 1024,
            s.up_limit / 1024
        );
    }
    let _ = write!(
        b,
        "<form method=\"post\" action=\"/add\">{}<input type=\"text\" name=\"link\" \
         placeholder=\"magnet:… or http://….i2p/….torrent\"> <button>Add</button></form>",
        hidden(csrf)
    );
    b.push_str("<h2>Torrents</h2>");
    if list.is_empty() {
        b.push_str("<p class=\"d\">No torrents.</p>");
    } else {
        b.push_str("<table><tr><th>Name</th><th>Progress</th><th>Speed</th><th></th></tr>");
        for t in list {
            let pct = (t.progress * 100.0).clamp(0.0, 100.0);
            let paused = matches!(t.state, torrente_core::api::State::Paused);
            let id = esc(&t.id);
            let _ = write!(
                b,
                "<tr><td class=\"n\">{}<br><span class=\"d\">{} · {} · {}</span></td>\
                 <td>{pct:.1}%<br><progress max=\"100\" value=\"{pct:.0}\"></progress></td>\
                 <td>↓ {}/s<br>↑ {}/s</td><td>{}{}</td></tr>",
                esc(&t.name),
                esc(t.state.key().trim_start_matches("state.")),
                bytes(t.size),
                esc(t.verdict.as_deref().unwrap_or("-")),
                bytes(t.down_rate),
                bytes(t.up_rate),
                if paused {
                    button(&format!("/t/{id}/resume"), "Resume", csrf, "")
                } else {
                    button(&format!("/t/{id}/pause"), "Pause", csrf, "")
                },
                button(
                    &format!("/t/{id}/remove"),
                    "Remove",
                    csrf,
                    "<label class=\"d\"><input type=\"checkbox\" name=\"delete\" value=\"yes\">files</label>"
                ),
            );
        }
        b.push_str("</table>");
    }
    page("Torrente", &b)
}

pub fn quarantine(items: &[QuarantineItem], csrf: &str) -> String {
    let mut b = format!("<h1>Quarantine</h1>{}", nav(csrf));
    if items.is_empty() {
        b.push_str("<p class=\"d\">Nothing in quarantine.</p>");
    }
    for q in items {
        let id = esc(&q.id);
        let _ = write!(
            b,
            "<div class=\"box\"><b class=\"n\">{}</b> <span class=\"{}\">[{}]</span>\
             <br><span class=\"d\">→ {}</span><table>",
            esc(&q.name),
            if q.status == "held" { "err" } else { "d" },
            esc(&q.status),
            esc(&q.destination)
        );
        for f in &q.files {
            let cls = match f.verdict.as_str() {
                "clean" => "ok",
                "malicious" | "suspicious" => "err",
                _ => "warn",
            };
            let _ = write!(
                b,
                "<tr><td class=\"n\">{}</td><td class=\"{cls}\">{}</td><td class=\"d\">{}</td></tr>",
                esc(&f.path),
                esc(&f.verdict),
                esc(f.detail.as_deref().unwrap_or(""))
            );
        }
        b.push_str("</table>");
        if matches!(q.status.as_str(), "held" | "kept") {
            b.push_str(&button(
                &format!("/q/{id}/release"),
                "Release",
                csrf,
                "<label><input type=\"checkbox\" name=\"confirm\" value=\"yes\"> \
                 I understand some files were flagged</label> ",
            ));
            b.push_str(&button(&format!("/q/{id}/keep"), "Keep", csrf, ""));
        }
        b.push_str(&button(&format!("/q/{id}/delete"), "Delete", csrf, ""));
        b.push_str("</div>");
    }
    page("Torrente · Quarantine", &b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_everything_dangerous() {
        assert_eq!(
            esc("<script>\"x\"&'y'\u{1b}"),
            "&lt;script&gt;&quot;x&quot;&amp;&#39;y&#39;\u{FFFD}"
        );
        let p = message("<img src=x onerror=alert(1)>");
        assert!(!p.contains("<img"));
    }
}
