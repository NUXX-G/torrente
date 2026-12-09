//! Peer search on the normal network's DHT (BEP 5), through the `mainline` crate. Only on
//! the direct route (UDP), only while some torrent uses the normal network: the node and its
//! socket are dropped as soon as it is not needed.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use tokio::sync::watch;

use crate::metainfo::InfoHash;
use crate::transport::PeerAddr;

/// Finds peers for an info-hash and optionally announces us.
#[async_trait]
pub trait PeerSearch: Send + Sync + 'static {
    /// Peers for `info_hash`; with `announce_port`, also announces that we have it there.
    async fn get_peers(&self, info_hash: InfoHash, announce_port: Option<u16>) -> Vec<PeerAddr>;
}

const MAX_PEERS: usize = 300;
const LOOKUP_TIME: Duration = Duration::from_secs(25);

/// A DHT node on the normal network.
pub struct ClearDht {
    dht: mainline::async_dht::AsyncDht,
    online: watch::Receiver<bool>,
}

impl ClearDht {
    /// Starts a node bound to `bind` (all interfaces when `None`) on a random port.
    pub async fn new(
        bind: Option<Ipv4Addr>,
        online: watch::Receiver<bool>,
    ) -> io::Result<ClearDht> {
        let dht = tokio::task::spawn_blocking(move || {
            let mut b = mainline::Dht::builder();
            if let Some(ip) = bind {
                b.bind_address(ip);
            }
            b.build()
        })
        .await
        .map_err(io::Error::other)??;
        Ok(ClearDht {
            dht: dht.as_async(),
            online,
        })
    }
}

#[async_trait]
impl PeerSearch for ClearDht {
    async fn get_peers(&self, info_hash: InfoHash, announce_port: Option<u16>) -> Vec<PeerAddr> {
        if !*self.online.borrow() {
            return Vec::new();
        }
        let id = mainline::Id::from(info_hash.0);
        let mut found: Vec<SocketAddr> = Vec::new();
        let mut stream = self.dht.get_peers(id);
        let collect = async {
            while let Some(batch) = stream.next().await {
                for p in batch {
                    let a = SocketAddr::V4(p);
                    if p.port() != 0 && !found.contains(&a) {
                        found.push(a);
                    }
                }
                if found.len() >= MAX_PEERS || !*self.online.borrow() {
                    break;
                }
            }
        };
        let _ = tokio::time::timeout(LOOKUP_TIME, collect).await;
        if let Some(port) = announce_port.filter(|_| *self.online.borrow()) {
            let _ = tokio::time::timeout(LOOKUP_TIME, self.dht.announce_peer(id, Some(port))).await;
        }
        found.into_iter().map(PeerAddr::Ip).collect()
    }
}
