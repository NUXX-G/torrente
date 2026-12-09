//! The remote web interface over a raw stream: login, limits, cookies, CSRF, escaping.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt};
use torrente_core::api::*;
use torrente_core::remote::RemoteHandler;
use torrente_remote::{auth, Remote};

#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<String>>,
}

fn torrent() -> TorrentInfo {
    TorrentInfo {
        id: "ab".repeat(20),
        name: "<script>alert(1)</script> name".into(),
        state: State::Downloading,
        state_detail: None,
        size: 1 << 30,
        total_size: 1 << 30,
        have: 1 << 29,
        progress: 0.5,
        downloaded: 0,
        uploaded: 0,
        down_rate: 1000,
        up_rate: 10,
        peers: 3,
        seeds: 1,
        known_peers: 5,
        eta_secs: None,
        ratio: 0.0,
        sequential: false,
        save_dir: "/tmp".into(),
        private: false,
        added_at: 0,
        completed_at: None,
        down_limit: 0,
        up_limit: 0,
        files: 1,
        verdict: None,
        awaiting_files: false,
        no_peers_secs: None,
        network: Default::default(),
    }
}

#[async_trait]
impl Api for Fake {
    async fn status(&self) -> ApiResult<Status> {
        Ok(Status {
            version: "0.1.0".into(),
            router: RouterState::Ready,
            router_mode: "bundled".into(),
            router_error: None,
            kill_switch_engaged: false,
            tunnel_profile: "max".into(),
            hops: (3, 3),
            identity: "ephemeral".into(),
            address: None,
            down_rate: 0,
            up_rate: 0,
            down_limit: 0,
            up_limit: 0,
            torrents: 1,
            active: 1,
            peers: 3,
            latency_ms: None,
            state_encrypted: false,
            quarantine_held: 0,
            scan_engines: vec![],
            tor: None,
            session_uptime_secs: None,
            schedule: None,
            remote: None,
            clearnet: Default::default(),
        })
    }
    async fn list(&self) -> ApiResult<Vec<TorrentInfo>> {
        Ok(vec![torrent()])
    }
    async fn detail(&self, _: &str) -> ApiResult<Detail> {
        Err(ApiError::new("no"))
    }
    async fn add(&self, req: AddRequest) -> ApiResult<String> {
        if let AddSource::Link(l) = req.source {
            self.calls.lock().unwrap().push(format!("add {l}"));
        }
        Ok("id".into())
    }
    async fn pause(&self, id: &str) -> ApiResult<()> {
        self.calls.lock().unwrap().push(format!("pause {id}"));
        Ok(())
    }
    async fn resume(&self, _: &str) -> ApiResult<()> {
        Ok(())
    }
    async fn remove(&self, id: &str, delete: bool) -> ApiResult<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("remove {id} {delete}"));
        Ok(())
    }
    async fn recheck(&self, _: &str) -> ApiResult<()> {
        Ok(())
    }
    async fn announce(&self, _: &str) -> ApiResult<()> {
        Ok(())
    }
    async fn set_file_priority(&self, _: &str, _: usize, _: Priority) -> ApiResult<()> {
        Ok(())
    }
    async fn set_sequential(&self, _: &str, _: bool) -> ApiResult<()> {
        Ok(())
    }
    async fn set_global_limits(&self, d: u64, u: u64) -> ApiResult<()> {
        self.calls.lock().unwrap().push(format!("limits {d} {u}"));
        Ok(())
    }
    async fn set_torrent_limits(&self, _: &str, _: u64, _: u64) -> ApiResult<()> {
        Ok(())
    }
    async fn move_in_queue(&self, _: &str, _: bool) -> ApiResult<()> {
        Ok(())
    }
    async fn quarantine_act(&self, id: &str, a: QuarantineAction) -> ApiResult<()> {
        self.calls.lock().unwrap().push(format!("q {id} {a:?}"));
        Ok(())
    }
    async fn shutdown(&self) -> ApiResult<()> {
        Ok(())
    }
}

struct Resp {
    status: u16,
    head: String,
    body: String,
}

impl Resp {
    fn header(&self, name: &str) -> Option<String> {
        self.head.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case(name).then(|| v.trim().to_owned())
        })
    }
}

async fn call(r: &Remote, client: u8, raw: String) -> Resp {
    let (mut c, s) = duplex(1 << 20);
    let serve = r.serve(Box::new(s), [client; 32]);
    let talk = async {
        c.write_all(raw.as_bytes()).await.unwrap();
        let mut out = Vec::new();
        c.read_to_end(&mut out).await.unwrap();
        out
    };
    let (_, out) = tokio::join!(serve, talk);
    let text = String::from_utf8(out).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    Resp {
        status: head[9..12].parse().unwrap(),
        head: head.to_owned(),
        body: body.to_owned(),
    }
}

fn get(path: &str, cookie: Option<&str>) -> String {
    let c = cookie
        .map(|c| format!("Cookie: {c}\r\n"))
        .unwrap_or_default();
    format!("GET {path} HTTP/1.1\r\nHost: x.b32.i2p\r\n{c}\r\n")
}

fn post(path: &str, cookie: Option<&str>, body: &str) -> String {
    let c = cookie
        .map(|c| format!("Cookie: {c}\r\n"))
        .unwrap_or_default();
    format!(
        "POST {path} HTTP/1.1\r\nHost: x.b32.i2p\r\n{c}Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn login_csrf_and_actions() {
    let api = Arc::new(Fake::default());
    let phc = auth::hash("correct horse battery").unwrap();
    let r = Remote::new(api.clone(), Arc::new(move || Some(phc.clone())), 3);

    // Login page with the security headers.
    let p = call(&r, 1, get("/", None)).await;
    assert_eq!(p.status, 200);
    assert!(p.body.contains("type=\"password\""));
    let csp = p.header("content-security-policy").unwrap();
    assert!(csp.contains("default-src 'none'") && csp.contains("frame-ancestors 'none'"));
    assert_eq!(p.header("cache-control").as_deref(), Some("no-store"));
    assert_eq!(p.header("referrer-policy").as_deref(), Some("no-referrer"));
    assert!(!p.body.contains("<script"), "no JavaScript");

    // Without a session nothing works.
    assert_eq!(call(&r, 1, post("/t/ab/pause", None, "")).await.status, 403);
    assert_eq!(call(&r, 1, get("/quarantine", None)).await.status, 303);

    // Wrong passwords: three per client, then locked (even with the right one).
    for _ in 0..3 {
        assert_eq!(
            call(&r, 1, post("/login", None, "password=nope"))
                .await
                .status,
            401
        );
    }
    let locked = call(
        &r,
        1,
        post("/login", None, "password=correct+horse+battery"),
    )
    .await;
    assert_eq!(locked.status, 429);

    // Another client logs in.
    let ok = call(
        &r,
        2,
        post("/login", None, "password=correct+horse+battery"),
    )
    .await;
    assert_eq!(ok.status, 303);
    let set = ok.header("set-cookie").unwrap();
    assert!(
        set.contains("HttpOnly") && set.contains("SameSite=Strict"),
        "{set}"
    );
    let cookie = set.split(';').next().unwrap().to_owned();

    // Dashboard: names are escaped; the CSRF token is in the forms.
    let d = call(&r, 2, get("/", Some(&cookie))).await;
    assert_eq!(d.status, 200);
    assert!(d
        .body
        .contains("&lt;script&gt;alert(1)&lt;/script&gt; name"));
    assert!(!d.body.contains("<script>"));
    let csrf = d
        .body
        .split("name=\"csrf\" value=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_owned();
    let id = "ab".repeat(20);

    // Forms need the token.
    let bad = call(
        &r,
        2,
        post(&format!("/t/{id}/pause"), Some(&cookie), "csrf=wrong"),
    )
    .await;
    assert_eq!(bad.status, 403);
    let good = call(
        &r,
        2,
        post(
            &format!("/t/{id}/pause"),
            Some(&cookie),
            &format!("csrf={csrf}"),
        ),
    )
    .await;
    assert_eq!(good.status, 303);
    call(
        &r,
        2,
        post(
            "/limits",
            Some(&cookie),
            &format!("csrf={csrf}&down=100&up=20"),
        ),
    )
    .await;
    call(
        &r,
        2,
        post(
            "/add",
            Some(&cookie),
            &format!("csrf={csrf}&link=http%3A%2F%2Fsite.i2p%2Fa.torrent"),
        ),
    )
    .await;

    // Releasing from quarantine needs the explicit confirmation.
    let q = format!("/q/{id}/release");
    let no = call(&r, 2, post(&q, Some(&cookie), &format!("csrf={csrf}"))).await;
    assert_eq!(no.status, 400);
    let yes = call(
        &r,
        2,
        post(&q, Some(&cookie), &format!("csrf={csrf}&confirm=yes")),
    )
    .await;
    assert_eq!(yes.status, 303);

    let calls = api.calls.lock().unwrap().clone();
    assert_eq!(
        calls,
        [
            format!("pause {id}"),
            "limits 102400 20480".into(),
            "add http://site.i2p/a.torrent".into(),
            format!("q {id} Release"),
        ]
    );

    // A password change logs everyone out.
    r.reset();
    assert_eq!(
        call(&r, 2, get("/quarantine", Some(&cookie))).await.status,
        303
    );

    // Logout clears the cookie.
    let ok = call(
        &r,
        3,
        post("/login", None, "password=correct+horse+battery"),
    )
    .await;
    let cookie = ok
        .header("set-cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let d = call(&r, 3, get("/", Some(&cookie))).await;
    let csrf = d
        .body
        .split("name=\"csrf\" value=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_owned();
    let out = call(
        &r,
        3,
        post("/logout", Some(&cookie), &format!("csrf={csrf}")),
    )
    .await;
    assert!(out.header("set-cookie").unwrap().contains("Max-Age=0"));
    assert_eq!(
        call(&r, 3, get("/quarantine", Some(&cookie))).await.status,
        303
    );

    // Garbage is refused without a panic.
    let g = call(&r, 4, "\u{0}\u{1}garbage\r\n\r\n".into()).await;
    assert_eq!(g.status, 400);
}
