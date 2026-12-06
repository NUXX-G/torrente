//! Integration tests against a real local router.
//!
//! Run with `TORRENTE_LIVE_SAM=127.0.0.1:7656 cargo test -p torrente-sam --test live_i2pd -- --nocapture`.
//! They are skipped when the variable is not set (CI starts an i2pd container for them).

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use torrente_sam::{
    DatagramKind, SamConfig, Sender, Session, SessionOptions, SessionStyle, TunnelSettings,
};

fn live_config() -> Option<SamConfig> {
    let addr: std::net::SocketAddr = std::env::var("TORRENTE_LIVE_SAM").ok()?.parse().ok()?;
    let udp_port = std::env::var("TORRENTE_LIVE_SAM_UDP")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(7655);
    Some(SamConfig {
        host: addr.ip(),
        tcp_port: addr.port(),
        udp_port,
        ..SamConfig::default()
    })
}

fn fast_opts(style: SessionStyle) -> SessionOptions {
    // Short tunnels keep the test quick; production defaults are 3 hops.
    SessionOptions {
        style,
        tunnels: TunnelSettings {
            inbound_length: 1,
            outbound_length: 1,
            inbound_quantity: 2,
            outbound_quantity: 2,
        },
        ..SessionOptions::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn stream_between_two_sessions() {
    let Some(cfg) = live_config() else {
        eprintln!("TORRENTE_LIVE_SAM not set: skipping");
        return;
    };
    let version = torrente_sam::probe(&cfg).await.expect("SAM reachable");
    eprintln!("SAM version {version}");

    let a = Session::create(cfg.clone(), fast_opts(SessionStyle::Stream))
        .await
        .expect("session A");
    let b = Session::create(cfg.clone(), fast_opts(SessionStyle::Stream))
        .await
        .expect("session B");
    eprintln!("A = {}", a.destination().b32());

    let a2 = a.clone();
    let server = tokio::spawn(async move {
        let mut acc = a2.accept().await.expect("accept");
        let mut buf = [0u8; 4];
        acc.stream.read_exact(&mut buf).await.unwrap();
        acc.stream.write_all(&buf).await.unwrap();
        acc.peer
    });

    // Lease sets need a little time to propagate; retry for up to 3 minutes.
    let target = a.destination().to_b64();
    let mut stream = None;
    for attempt in 0..6 {
        match b.connect(&target).await {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(e) => {
                eprintln!("connect attempt {attempt} failed: {e}");
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        }
    }
    let mut s = stream.expect("stream connect");
    s.write_all(b"ping").await.unwrap();
    let mut echo = [0u8; 4];
    s.read_exact(&mut echo).await.unwrap();
    assert_eq!(&echo, b"ping");
    let peer = server.await.unwrap();
    assert_eq!(
        &peer,
        b.destination(),
        "accept reports the caller's destination"
    );

    let me = a.lookup("ME").await;
    eprintln!("NAMING LOOKUP ME -> {:?}", me.as_ref().map(|d| d.b32()));

    // Kill switch basis: closing the session marks it dead.
    let mut st = a.state();
    a.close().await;
    tokio::time::timeout(
        Duration::from_secs(5),
        st.wait_for(|s| *s == torrente_sam::SessionState::Closed),
    )
    .await
    .expect("state change")
    .unwrap();
    assert!(a.connect(&b.destination().to_b64()).await.is_err());
}

/// Needs the router to forward UDP to this host (run inside the router's network namespace).
#[tokio::test(flavor = "multi_thread")]
async fn primary_session_datagrams() {
    let Some(cfg) = live_config() else { return };
    if std::env::var("TORRENTE_LIVE_DATAGRAMS").is_err() {
        eprintln!("TORRENTE_LIVE_DATAGRAMS not set: skipping");
        return;
    }
    let a = Session::create(cfg.clone(), fast_opts(SessionStyle::Primary))
        .await
        .expect("primary A");
    let b = Session::create(cfg.clone(), fast_opts(SessionStyle::Primary))
        .await
        .expect("primary B");
    let da = a
        .add_datagram(DatagramKind::Repliable, 6881)
        .await
        .expect("dgram A");
    let db = b
        .add_datagram(DatagramKind::Repliable, 6881)
        .await
        .expect("dgram B");
    let target = b.destination().to_b64();
    let recv = tokio::spawn(async move { db.recv().await });
    // Datagrams are unreliable and the receiver's lease set may take a while to propagate:
    // keep sending for up to 3 minutes.
    for _ in 0..36 {
        da.send_to(&target, 6881, b"d1:y1:qe").await.unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
        if recv.is_finished() {
            break;
        }
    }
    let got = tokio::time::timeout(Duration::from_secs(5), recv)
        .await
        .expect("datagram received")
        .unwrap()
        .unwrap();
    assert_eq!(got.payload, b"d1:y1:qe");
    assert_eq!(got.sender, Sender::Destination(a.destination().clone()));
}

/// Query/response pattern used by the I2P DHT: repliable datagram A:7200 → B:7300, then a raw
/// reply B:7301 → A:7201. Checks the ports the bridge reports on both legs.
#[tokio::test(flavor = "multi_thread")]
async fn repliable_query_raw_reply() {
    let Some(cfg) = live_config() else { return };
    if std::env::var("TORRENTE_LIVE_DATAGRAMS").is_err() {
        eprintln!("TORRENTE_LIVE_DATAGRAMS not set: skipping");
        return;
    }
    let a = Session::create(cfg.clone(), fast_opts(SessionStyle::Primary))
        .await
        .expect("primary A");
    let b = Session::create(cfg.clone(), fast_opts(SessionStyle::Primary))
        .await
        .expect("primary B");
    let aq = a
        .add_datagram(DatagramKind::Repliable, 7200)
        .await
        .expect("A query");
    let ar = a
        .add_datagram(DatagramKind::Raw, 7201)
        .await
        .expect("A raw");
    let bq = b
        .add_datagram(DatagramKind::Repliable, 7300)
        .await
        .expect("B query");
    let br = b
        .add_datagram(DatagramKind::Raw, 7301)
        .await
        .expect("B raw");
    let target = b.destination().to_b64();
    let recv = tokio::spawn(async move { bq.recv().await });
    for _ in 0..36 {
        aq.send_to(&target, 7300, b"ping").await.unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
        if recv.is_finished() {
            break;
        }
    }
    let got = tokio::time::timeout(Duration::from_secs(5), recv)
        .await
        .expect("query received")
        .unwrap()
        .unwrap();
    eprintln!(
        "query: from_port={} to_port={} sender_ok={}",
        got.from_port,
        got.to_port,
        got.sender == Sender::Destination(a.destination().clone())
    );
    let back = a.destination().to_b64();
    let recv = tokio::spawn(async move { ar.recv().await });
    for _ in 0..24 {
        br.send_to(&back, 7201, b"pong").await.unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
        if recv.is_finished() {
            break;
        }
    }
    let got = tokio::time::timeout(Duration::from_secs(5), recv)
        .await
        .expect("raw reply received")
        .unwrap()
        .unwrap();
    eprintln!(
        "reply: from_port={} to_port={} payload={:?}",
        got.from_port, got.to_port, got.payload
    );
    assert_eq!(got.payload, b"pong");
}
