//! RSS / Atom feeds: parsing, the torrent link of each item, and RSS download rules.
//!
//! Feeds come from `.i2p` sites only (see [`crate::web`]). An item is downloadable when it
//! has a magnet link or a `.torrent` link on `.i2p`; anything else (internet links, other
//! schemes) is ignored, so a feed cannot make Torrente contact the internet.

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use crate::api::clean;
use crate::config::RssRule;

/// Larger feeds are refused.
pub const MAX_FEED_BYTES: usize = 4 * 1024 * 1024;
/// Most items kept from one feed.
pub const MAX_ITEMS: usize = 500;
/// Largest `.torrent` fetched from a feed or a search result.
pub const MAX_TORRENT_BYTES: usize = 10 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeedItem {
    /// Stable identifier (guid, else link, else title).
    pub id: String,
    pub title: String,
    pub category: Option<String>,
    /// Magnet URI or `.i2p` URL of the .torrent; `None` when the item has neither.
    pub torrent: Option<String>,
    /// Web page of the item (`.i2p` only).
    pub page: Option<String>,
    pub size: Option<u64>,
    /// Unix seconds.
    pub published: Option<i64>,
}

/// Whether `link` can be followed: a magnet, or http(s) on `.i2p`.
pub fn allowed_link(link: &str) -> bool {
    let l = link.trim();
    if l.len() > 8192 {
        return false;
    }
    if l.get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("magnet:"))
    {
        return true;
    }
    crate::web::i2p_url(l).is_ok()
}

fn is_magnet(l: &str) -> bool {
    l.get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("magnet:"))
}

fn short(s: &str, max: usize) -> String {
    let s = clean(s.trim());
    if s.chars().count() > max {
        s.chars().take(max).collect::<String>() + "…"
    } else {
        s
    }
}

/// Parses an RSS 0.9x/1.0/2.0 or Atom document.
pub fn parse(bytes: &[u8]) -> Result<Vec<FeedItem>, String> {
    if bytes.len() > MAX_FEED_BYTES {
        return Err("feed too large".into());
    }
    let feed = feed_rs::parser::parse(bytes).map_err(|e| format!("not a valid feed: {e}"))?;
    let mut out = Vec::new();
    for e in feed.entries.into_iter().take(MAX_ITEMS) {
        let title = e
            .title
            .as_ref()
            .map(|t| short(&t.content, 300))
            .unwrap_or_default();
        // Enclosures typed as BitTorrent first, then any enclosure or link that is a
        // magnet or ends in .torrent.
        let enclosures: Vec<(String, Option<String>, Option<u64>)> = e
            .media
            .iter()
            .flat_map(|m| &m.content)
            .filter_map(|c| {
                Some((
                    c.url.as_ref()?.to_string(),
                    c.content_type.as_ref().map(|t| t.to_string()),
                    c.size,
                ))
            })
            .collect();
        let typed = enclosures
            .iter()
            .find(|(_, t, _)| t.as_deref() == Some("application/x-bittorrent"));
        let links: Vec<&str> = e.links.iter().map(|l| l.href.as_str()).collect();
        let looks_torrent = |u: &str| {
            is_magnet(u)
                || url::Url::parse(u)
                    .is_ok_and(|p| p.path().to_ascii_lowercase().ends_with(".torrent"))
        };
        let torrent = typed
            .map(|(u, _, _)| u.clone())
            .or_else(|| {
                enclosures
                    .iter()
                    .map(|(u, _, _)| u.clone())
                    .chain(links.iter().map(|u| u.to_string()))
                    .find(|u| looks_torrent(u))
            })
            .filter(|u| allowed_link(u));
        let size = typed.and_then(|(_, _, s)| *s).filter(|s| *s > 0);
        let page = links
            .iter()
            .find(|u| !is_magnet(u) && Some(**u) != torrent.as_deref() && allowed_link(u))
            .map(|u| u.to_string());
        let id = if !e.id.is_empty() {
            e.id.clone()
        } else {
            torrent.clone().or(page.clone()).unwrap_or(title.clone())
        };
        out.push(FeedItem {
            id: short(&id, 1000),
            title,
            category: e.categories.first().map(|c| short(&c.term, 80)),
            torrent,
            page,
            size,
            published: e.published.or(e.updated).map(|d| d.timestamp()),
        });
    }
    Ok(out)
}

/// A compiled download rule.
pub struct Rule {
    include: Matcher,
    exclude: Option<Matcher>,
}

enum Matcher {
    /// Every word must appear (case-insensitive). No words = everything.
    Words(Vec<String>),
    Regex(Regex),
}

impl Matcher {
    fn new(pattern: &str, regex: bool) -> Result<Matcher, String> {
        if regex {
            // The regex crate runs in linear time; the size limits bound memory too.
            RegexBuilder::new(pattern)
                .case_insensitive(true)
                .size_limit(1 << 20)
                .dfa_size_limit(1 << 20)
                .build()
                .map(Matcher::Regex)
                .map_err(|e| format!("invalid regex {pattern:?}: {e}"))
        } else {
            Ok(Matcher::Words(
                pattern.split_whitespace().map(str::to_lowercase).collect(),
            ))
        }
    }

    fn matches(&self, text: &str) -> bool {
        match self {
            Matcher::Words(w) => {
                let t = text.to_lowercase();
                w.iter().all(|w| t.contains(w.as_str()))
            }
            Matcher::Regex(r) => r.is_match(text),
        }
    }
}

impl Rule {
    pub fn new(r: &RssRule) -> Result<Rule, String> {
        let exclude = if r.exclude.trim().is_empty() {
            None
        } else {
            Some(Matcher::new(&r.exclude, r.regex)?)
        };
        Ok(Rule {
            include: Matcher::new(&r.include, r.regex)?,
            exclude,
        })
    }

    pub fn matches(&self, item: &FeedItem) -> bool {
        self.include.matches(&item.title)
            && !self
                .exclude
                .as_ref()
                .is_some_and(|x| x.matches(&item.title))
    }
}

/// Words of `query` all present in the title or category (search sources that are feeds).
pub fn matches_query(item: &FeedItem, query: &str) -> bool {
    let hay = format!(
        "{} {}",
        item.title.to_lowercase(),
        item.category.as_deref().unwrap_or("").to_lowercase()
    );
    query
        .split_whitespace()
        .all(|w| hay.contains(&w.to_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Same shape as a PaTracker feed: RSS 0.92, an external DTD (never fetched), enclosures
    /// typed as BitTorrent.
    const RSS092: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE xml PUBLIC "-//W3C//DTD XHTML 1.0 Strict//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd">
<rss version="0.92">
<channel>
<title>Example tracker</title>
<link>http://tracker.example.i2p</link>
<description>test</description>
<item>
<title>Debian 13 netinst amd64</title>
<category>Software</category>
<description>An installer.</description>
<pubDate>Mon, 07 Dec 2026 00:30:07 +0000</pubDate>
<link>http://tracker.example.i2p/index.php?view=TorrentDetail&amp;id=7</link>
<enclosure url="http://tracker.example.i2p/index.php?action=Download&amp;id=7" length="1234" file="" type="application/x-bittorrent" />
</item>
<item>
<title>Internet only</title>
<link>http://example.com/page</link>
<enclosure url="http://example.com/x.torrent" length="1" type="application/x-bittorrent" />
</item>
<item>
<title>Some magnet &#x1b;[31m</title>
<link>magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567</link>
</item>
</channel>
</rss>"#;

    #[test]
    fn parses_items_and_only_keeps_i2p_or_magnet_links() {
        let items = parse(RSS092.as_bytes()).unwrap();
        assert_eq!(items.len(), 3);
        let a = &items[0];
        assert_eq!(a.title, "Debian 13 netinst amd64");
        assert_eq!(a.category.as_deref(), Some("Software"));
        assert_eq!(
            a.torrent.as_deref(),
            Some("http://tracker.example.i2p/index.php?action=Download&id=7")
        );
        assert_eq!(
            a.page.as_deref(),
            Some("http://tracker.example.i2p/index.php?view=TorrentDetail&id=7")
        );
        assert_eq!(a.size, Some(1234));
        assert!(a.published.is_some());
        // Internet links are dropped.
        assert_eq!(items[1].torrent, None);
        assert_eq!(items[1].page, None);
        // Magnets are kept; terminal escapes in titles are neutralised.
        assert!(items[2].torrent.as_deref().unwrap().starts_with("magnet:"));
        assert!(!items[2].title.contains('\u{1b}'));
    }

    #[test]
    fn atom_feeds_parse() {
        let atom = r#"<?xml version="1.0" encoding="utf-8"?>
<feed xmlns="http://www.w3.org/2005/Atom"><title>t</title><id>urn:x</id><updated>2026-01-01T00:00:00Z</updated>
<entry><title>Album 2026</title><id>urn:1</id><updated>2026-01-01T00:00:00Z</updated>
<link href="http://site.i2p/files/album.torrent"/></entry></feed>"#;
        let items = parse(atom.as_bytes()).unwrap();
        assert_eq!(items[0].id, "urn:1");
        assert_eq!(
            items[0].torrent.as_deref(),
            Some("http://site.i2p/files/album.torrent")
        );
    }

    #[test]
    fn garbage_and_huge_feeds_are_refused() {
        assert!(parse(b"<html>no</html>").is_err());
        assert!(parse(&vec![b' '; MAX_FEED_BYTES + 1]).is_err());
    }

    #[test]
    fn rules_include_exclude_text_and_regex() {
        let item = |t: &str| FeedItem {
            id: t.into(),
            title: t.into(),
            category: None,
            torrent: None,
            page: None,
            size: None,
            published: None,
        };
        let r = Rule::new(&RssRule {
            include: "debian netinst".into(),
            exclude: "arm64".into(),
            ..RssRule::default()
        })
        .unwrap();
        assert!(r.matches(&item("Debian 13 NETINST amd64")));
        assert!(!r.matches(&item("Debian 13 netinst arm64")));
        assert!(!r.matches(&item("Debian 13 DVD")));

        let r = Rule::new(&RssRule {
            include: r"^show s\d+e\d+".into(),
            regex: true,
            ..RssRule::default()
        })
        .unwrap();
        assert!(r.matches(&item("Show S01E02 720p")));
        assert!(!r.matches(&item("Other Show S01E02")));
        assert!(Rule::new(&RssRule {
            include: "(".into(),
            regex: true,
            ..RssRule::default()
        })
        .is_err());

        let everything = Rule::new(&RssRule::default()).unwrap();
        assert!(everything.matches(&item("anything")));
        assert!(matches_query(&item("Debian 13 netinst"), "NETINST debian"));
        assert!(!matches_query(&item("Debian 13 netinst"), "ubuntu"));
    }
}
