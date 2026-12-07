//! Search on `.i2p` sources, as plugins ([`SearchSource`]) because sites change.
//!
//! Built-in kinds:
//! - `postman`: the public RSS feed of the postman tracker (its latest uploads), filtered
//!   locally by the query. The site's HTML pages sit behind an anti-load interstitial meant
//!   for people, and its feed rejects unknown query parameters, so Torrente neither scrapes
//!   nor works around them: the feed is the interface the site offers to programs.
//! - `rss`: any `.i2p` RSS/Atom feed, filtered locally the same way.
//!
//! Queries never leave the machine for feed sources: the whole feed is fetched and filtered
//! here, so the site does not learn what you looked for.

use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::config::{Search, SearchSourceConfig};
use crate::feed::{self, FeedItem};
use crate::web::{self, HostConnector};

/// Most results returned by one search.
pub const MAX_RESULTS: usize = 300;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchResult {
    pub source: String,
    pub title: String,
    pub category: Option<String>,
    pub size: Option<u64>,
    /// Magnet URI or `.i2p` URL of the .torrent.
    pub link: String,
    pub page: Option<String>,
    /// Unix seconds.
    pub published: Option<i64>,
}

#[async_trait]
pub trait SearchSource: Send + Sync {
    fn name(&self) -> &str;
    async fn search(
        &self,
        web: &dyn HostConnector,
        query: &str,
    ) -> Result<Vec<SearchResult>, String>;
}

/// A feed searched locally.
pub struct FeedSource {
    pub name: String,
    pub url: String,
}

impl FeedSource {
    fn result(&self, i: FeedItem) -> Option<SearchResult> {
        Some(SearchResult {
            source: self.name.clone(),
            link: i.torrent?,
            title: i.title,
            category: i.category,
            size: i.size,
            page: i.page,
            published: i.published,
        })
    }
}

#[async_trait]
impl SearchSource for FeedSource {
    fn name(&self) -> &str {
        &self.name
    }

    async fn search(
        &self,
        web: &dyn HostConnector,
        query: &str,
    ) -> Result<Vec<SearchResult>, String> {
        let page = web::get(web, &self.url, feed::MAX_FEED_BYTES).await?;
        let items = feed::parse(&page.body)?;
        Ok(items
            .into_iter()
            .filter(|i| feed::matches_query(i, query))
            .filter_map(|i| self.result(i))
            .collect())
    }
}

/// Default address of each built-in kind (used when a source has no URL).
pub fn default_url(kind: &str) -> Option<&'static str> {
    match kind {
        "postman" => Some("http://tracker2.postman.i2p/?view=RSS"),
        _ => None,
    }
}

pub const KINDS: [&str; 2] = ["postman", "rss"];

fn source(c: &SearchSourceConfig) -> Option<Arc<dyn SearchSource>> {
    let url = if c.url.trim().is_empty() {
        default_url(&c.kind)?.to_owned()
    } else {
        c.url.clone()
    };
    let name = if c.name.trim().is_empty() {
        c.kind.clone()
    } else {
        c.name.clone()
    };
    match c.kind.as_str() {
        "postman" | "rss" => Some(Arc::new(FeedSource { name, url })),
        _ => None,
    }
}

/// The enabled sources of the configuration.
pub fn sources(cfg: &Search) -> Vec<Arc<dyn SearchSource>> {
    cfg.sources
        .iter()
        .filter(|s| s.enabled)
        .filter_map(source)
        .collect()
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SearchOutcome {
    pub results: Vec<SearchResult>,
    /// (source, error) for sources that failed.
    pub errors: Vec<(String, String)>,
}

/// Runs `query` on every source at once.
pub async fn search_all(
    web: Arc<dyn HostConnector>,
    sources: Vec<Arc<dyn SearchSource>>,
    query: &str,
) -> SearchOutcome {
    let query = query.trim().to_owned();
    let mut tasks = tokio::task::JoinSet::new();
    for s in sources {
        let web = web.clone();
        let q = query.clone();
        tasks.spawn(async move {
            let name = s.name().to_owned();
            (name, s.search(web.as_ref(), &q).await)
        });
    }
    let mut out = SearchOutcome::default();
    while let Some(r) = tasks.join_next().await {
        match r {
            Ok((_, Ok(mut v))) => out.results.append(&mut v),
            Ok((name, Err(e))) => out.errors.push((name, e)),
            Err(e) => out.errors.push(("?".into(), e.to_string())),
        }
    }
    out.results
        .sort_by_key(|r| std::cmp::Reverse(r.published.unwrap_or(0)));
    out.results.dedup_by(|a, b| a.link == b.link);
    out.results.truncate(MAX_RESULTS);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;
    use std::sync::Mutex;
    use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt};
    use torrente_bt::transport::BoxStream;

    struct OneFeed {
        body: String,
        requested: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl HostConnector for OneFeed {
        async fn connect_host(&self, host: &str) -> io::Result<BoxStream> {
            if host == "down.i2p" {
                return Err(io::Error::other("unreachable"));
            }
            self.requested.lock().unwrap().push(host.to_owned());
            let (client, mut server) = duplex(64 * 1024);
            let body = self.body.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let _ = server.read(&mut buf).await.unwrap();
                let resp = format!(
                    "HTTP/1.1 200 OK
Content-Length: {}

{}",
                    body.len(),
                    body
                );
                server.write_all(resp.as_bytes()).await.unwrap();
            });
            Ok(Box::new(client))
        }
    }

    #[tokio::test]
    async fn feed_sources_filter_locally_and_report_failures() {
        let body = r#"<?xml version="1.0"?><rss version="2.0"><channel><title>x</title>
<item><title>Debian 13 netinst</title><guid>1</guid><pubDate>Mon, 07 Dec 2026 00:30:07 +0000</pubDate>
<enclosure url="http://a.i2p/d?id=1" length="10" type="application/x-bittorrent"/></item>
<item><title>Debian 12 netinst</title><guid>2</guid><pubDate>Mon, 07 Dec 2025 00:30:07 +0000</pubDate>
<enclosure url="magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567" type="application/x-bittorrent"/></item>
<item><title>Something else</title><guid>3</guid>
<enclosure url="http://a.i2p/d?id=3" type="application/x-bittorrent"/></item>
<item><title>Debian page only</title><guid>4</guid><link>http://a.i2p/page</link></item>
</channel></rss>"#;
        let web = Arc::new(OneFeed {
            body: body.into(),
            requested: Mutex::new(Vec::new()),
        });
        let cfg = Search {
            sources: vec![
                SearchSourceConfig {
                    name: "A".into(),
                    kind: "rss".into(),
                    url: "http://a.i2p/rss".into(),
                    enabled: true,
                },
                SearchSourceConfig {
                    name: "Down".into(),
                    kind: "rss".into(),
                    url: "http://down.i2p/rss".into(),
                    enabled: true,
                },
                SearchSourceConfig {
                    name: "Off".into(),
                    kind: "rss".into(),
                    url: "http://off.i2p/rss".into(),
                    enabled: false,
                },
                SearchSourceConfig {
                    name: "Unknown kind".into(),
                    kind: "html-scraper".into(),
                    url: "http://x.i2p/".into(),
                    enabled: true,
                },
            ],
        };
        let out = search_all(web.clone(), sources(&cfg), "debian NETINST").await;
        let titles: Vec<&str> = out.results.iter().map(|r| r.title.as_str()).collect();
        // Newest first; items without a torrent link are not results.
        assert_eq!(titles, ["Debian 13 netinst", "Debian 12 netinst"]);
        assert_eq!(out.errors.len(), 1);
        assert_eq!(out.errors[0].0, "Down");
        let hosts = web.requested.lock().unwrap().clone();
        assert!(!hosts.contains(&"off.i2p".to_string()));
    }

    #[test]
    fn postman_defaults_to_its_feed() {
        let s = sources(&Search {
            sources: vec![SearchSourceConfig {
                name: "Postman".into(),
                kind: "postman".into(),
                url: String::new(),
                enabled: true,
            }],
        });
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].name(), "Postman");
    }

    /// `TORRENTE_LIVE_SAM=127.0.0.1:7656 cargo test -p torrente-core --lib -- --ignored
    /// live_postman --nocapture`: the real postman feed over I2P, parsed and searched.
    #[tokio::test]
    #[ignore]
    async fn live_postman() {
        let addr: std::net::SocketAddr =
            std::env::var("TORRENTE_LIVE_SAM").unwrap().parse().unwrap();
        let web = Arc::new(crate::web::SamWeb::new());
        web.enable(
            torrente_sam::SamConfig {
                host: addr.ip(),
                tcp_port: addr.port(),
                ..torrente_sam::SamConfig::default()
            },
            torrente_sam::TunnelSettings {
                inbound_length: 1,
                outbound_length: 1,
                inbound_quantity: 2,
                outbound_quantity: 2,
            },
        );
        let srcs = sources(&Search::default());
        // An empty-ish query matches everything: every item of the feed.
        let out = search_all(web.clone(), srcs, " ").await;
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        assert!(!out.results.is_empty());
        for r in &out.results {
            assert!(crate::feed::allowed_link(&r.link), "{}", r.link);
            assert!(!r.title.is_empty());
        }
        eprintln!(
            "{} results; first has size {:?}, category {:?}, link on {}",
            out.results.len(),
            out.results[0].size,
            out.results[0].category,
            url::Url::parse(&out.results[0].link)
                .unwrap()
                .host_str()
                .unwrap()
        );
        web.disable().await;
    }
}
