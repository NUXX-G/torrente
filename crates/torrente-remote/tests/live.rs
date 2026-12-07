//! Remote control over a real router: `TORRENTE_LIVE_SAM=127.0.0.1:7656 cargo test -p
//! torrente-remote --test live -- --nocapture`. Skipped when the variable is not set.

use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use torrente_core::api::{Api, RemoteChange};
use torrente_core::config::{Config, TunnelProfile};
use torrente_core::paths::Paths;
use torrente_core::service::{stopped, Service, ServiceOptions};
use torrente_remote::{auth, Remote};
use torrente_sam::{SamConfig, Session, SessionOptions, SessionStyle, TunnelSettings};

#[tokio::test(flavor = "multi_thread")]
async fn served_only_over_i2p() {
    let Some(addr) = std::env::var("TORRENTE_LIVE_SAM")
        .ok()
        .and_then(|s| s.parse::<std::net::SocketAddr>().ok())
    else {
        eprintln!("TORRENTE_LIVE_SAM not set: skipping");
        return;
    };
    let sam = SamConfig {
        host: addr.ip(),
        tcp_port: addr.port(),
        ..SamConfig::default()
    };
    let d = tempfile::tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.privacy.tunnel_profile = TunnelProfile::Fast;
    cfg.bittorrent.dht = false;
    cfg.bittorrent.udp_trackers = false;
    cfg.remote.enabled = true;
    cfg.remote.password_hash = Some(auth::hash("correct horse battery").unwrap());
    let svc = Service::start(
        Paths::under(d.path()),
        cfg,
        ServiceOptions {
            sam_override: Some(sam.clone()),
            ..ServiceOptions::default()
        },
    )
    .await
    .unwrap();
    let weak = Arc::downgrade(&svc);
    svc.set_remote_handler(Arc::new(Remote::new(
        svc.clone(),
        Arc::new(move || weak.upgrade()?.config().remote.password_hash),
        5,
    )));

    let mut address = None;
    for _ in 0..360 {
        if let Some(a) = svc.status().await.unwrap().remote {
            address = Some(a);
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let address = address.expect("remote address within 3 minutes");
    eprintln!("remote control at {address}");
    assert!(address.ends_with(".b32.i2p"));
    let bt = svc.status().await.unwrap().address.unwrap_or_default();
    assert_ne!(address, bt, "its own destination, not the BitTorrent one");

    // A phone's I2P browser is just another destination.
    let client = Session::create(
        sam,
        SessionOptions {
            style: SessionStyle::Stream,
            tunnels: TunnelSettings {
                inbound_length: 1,
                outbound_length: 1,
                inbound_quantity: 2,
                outbound_quantity: 2,
            },
            ..SessionOptions::default()
        },
    )
    .await
    .unwrap();
    let mut page = String::new();
    for attempt in 0..6 {
        match client.connect(&address).await {
            Ok(mut s) => {
                s.write_all(format!("GET / HTTP/1.1\r\nHost: {address}\r\n\r\n").as_bytes())
                    .await
                    .unwrap();
                let mut out = Vec::new();
                let _ =
                    tokio::time::timeout(Duration::from_secs(90), s.read_to_end(&mut out)).await;
                page = String::from_utf8_lossy(&out).to_string();
                break;
            }
            Err(e) => {
                eprintln!("connect attempt {attempt}: {e}");
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        }
    }
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    assert!(page.contains("type=\"password\""));
    assert!(page.contains("Content-Security-Policy"));

    // Disabling stops the service.
    svc.set_remote(RemoteChange {
        enabled: Some(false),
        ..RemoteChange::default()
    })
    .await
    .unwrap();
    for _ in 0..40 {
        if svc.status().await.unwrap().remote.is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert_eq!(svc.status().await.unwrap().remote, None);

    client.close().await;
    svc.shutdown().await.unwrap();
    stopped(&svc).await;
}
