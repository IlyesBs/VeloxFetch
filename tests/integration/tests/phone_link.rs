//! Send a link from your phone: the page this computer offers on the home network, opened with the secret address the
//! phone scanned. A link sent from it waits for the user (by default) or starts at once; anything without the secret,
//! from another site, or asking for this computer by a name, gets nothing.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use download_manager::{DownloadManager, ListFilter, ManagerConfig, ManagerEvent, SetPhoneLink};
use downloader_core::{DownloadStatus, RetryPolicy};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use velox_integration_tests::{random_data, serve};

struct Pc {
    m: DownloadManager,
    root: PathBuf,
}

async fn pc(name: &str) -> Pc {
    let base = std::env::temp_dir().join(format!("velox-phone-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let root = base.join("downloads");
    let mut c = ManagerConfig::new(base.join("state").join("velox.db"), &root);
    c.progress_interval = Duration::from_millis(40);
    c.download.retry = RetryPolicy {
        max_retries: 1,
        max_throttle_retries: 1,
        base_delay: Duration::from_millis(5),
        max_delay: Duration::from_millis(20),
        max_retry_after: Duration::from_millis(50),
    };
    c.phone_port = 0;
    c.phone_hosts = Some(vec!["127.0.0.1".parse().unwrap()]);
    Pc { m: DownloadManager::new(c).await.unwrap(), root }
}

/// The page's address: (port, path).
async fn turn_on(m: &DownloadManager) -> (u16, String) {
    let s = m.set_phone_link(SetPhoneLink { on: Some(true), ..Default::default() }).await.unwrap();
    assert!(s.on && s.listening && s.ask && !s.port_busy, "{s:?}");
    let a = &s.addresses[0];
    assert!(a.url.starts_with("http://127.0.0.1:"));
    assert!(a.qr.len() >= 21);
    let url = url::Url::parse(&a.url).unwrap();
    (url.port().unwrap(), url.path().to_string())
}

/// One raw request; the answer's status line and body.
async fn request(port: u16, head: &str, body: &str) -> (String, String) {
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    s.write_all(head.as_bytes()).await.unwrap();
    s.write_all(body.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(10), s.read_to_end(&mut out)).await;
    let text = String::from_utf8_lossy(&out).to_string();
    let status = text.lines().next().unwrap_or("").to_string();
    (status, text)
}

async fn get(port: u16, path: &str) -> (String, String) {
    request(port, &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept-Language: en\r\n\r\n"), "").await
}

fn form(links: &str) -> String {
    let mut out = String::from("links=");
    for b in links.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else if b == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

async fn post(port: u16, path: &str, links: &str) -> (String, String) {
    let body = form(links);
    request(
        port,
        &format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n",
            body.len()
        ),
        &body,
    )
    .await
}

async fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let t = Instant::now();
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(t.elapsed() < Duration::from_secs(20), "waited too long for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_link_from_the_phone_waits_for_the_user_then_starts_at_once_when_they_want() {
    let data = random_data(256 * 1024, 7);
    let srv = serve(data.clone()).await;
    let pc = pc("flow").await;
    let mut events = pc.m.subscribe();
    let (port, path) = turn_on(&pc.m).await;

    // The page: a form, no script, nothing from elsewhere.
    let (status, page) = get(port, &path).await;
    assert!(status.contains("200"), "{status}");
    assert!(page.contains("<form method=\"post\"") && !page.contains("<script"));
    assert!(page.contains("Content-Security-Policy: default-src 'none'"));
    assert!(page.contains("Each link waits for you to confirm it on the computer."));

    // Asked about on this computer first (the default).
    let (status, reply) = post(port, &path, &format!("Look: {} !", srv.url("/phone.bin"))).await;
    assert!(status.contains("303"), "{status}");
    assert!(reply.contains(&format!("Location: {path}?sent=1")), "{reply}");
    let waiting = until("the waiting link", || pc.m.list_pending().into_iter().find(|p| p.from_phone)).await;
    assert!(!waiting.from_app, "asked about in the download popup, like the browser's");
    let told = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(ManagerEvent::PhoneLinks { waiting, started }) = events.recv().await {
                return (waiting, started);
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(told, (1, 0));
    let (_, page) = get(port, &format!("{path}?sent=1")).await;
    assert!(page.contains("Sent: 1") && page.contains("Waiting for you on the computer"), "{page}");

    // The user says no: the phone sees it.
    pc.m.dismiss_pending(waiting.token).unwrap();
    let (_, page) = get(port, &path).await;
    assert!(page.contains("Not downloaded"));

    // Links start at once when the user wants that.
    pc.m.set_phone_link(SetPhoneLink { ask: Some(false), ..Default::default() }).await.unwrap();
    let (status, _) = post(port, &path, &srv.url("/phone.bin")).await;
    assert!(status.contains("303"));
    let list = pc.m.list_downloads(ListFilter::default()).await.unwrap();
    assert_eq!(list.len(), 1);
    let id = list[0].id;
    let m = pc.m.clone();
    let t = Instant::now();
    loop {
        let d = m.get_download(id).await.unwrap();
        if d.status == DownloadStatus::Completed {
            assert_eq!(std::fs::read(pc.root.join(&d.filename)).unwrap(), *data);
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(20), "{:?}", d.status);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (_, page) = get(port, &path).await;
    assert!(page.contains("Done") && page.contains("Downloads start on the computer right away."));

    // The phone's language, when VeloxFetch speaks it.
    let (_, page) =
        request(port, &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept-Language: ar-EG,ar;q=0.9\r\n\r\n"), "").await;
    assert!(page.contains("dir=\"rtl\"") && page.contains("إرسال"));

    // Not a link, or too many at once: nothing taken.
    let (_, reply) = post(port, &path, "just some words").await;
    assert!(reply.contains("?error=none"), "{reply}");
    let many: Vec<String> = (0..21).map(|i| srv.url(&format!("/f{i}.bin"))).collect();
    let (_, reply) = post(port, &path, &many.join("\n")).await;
    assert!(reply.contains("?error=many"), "{reply}");
    assert_eq!(pc.m.list_downloads(ListFilter::default()).await.unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_the_secret_address_from_this_page_gets_anything() {
    let srv = serve(random_data(1024, 3)).await;
    let pc = pc("guard").await;
    let (port, path) = turn_on(&pc.m).await;

    // Without the secret, or with a wrong one.
    assert!(get(port, "/").await.0.contains("404"));
    assert!(get(port, "/p/00000000000000000000000000000000").await.0.contains("404"));
    // This computer asked for by a name (a site that renamed itself to this address) gets nothing.
    let (status, _) = request(port, &format!("GET {path} HTTP/1.1\r\nHost: evil.example:{port}\r\n\r\n"), "").await;
    assert!(status.contains("421"), "{status}");
    // A form sent from another site.
    let body = form(&srv.url("/x.bin"));
    let (status, _) = request(
        port,
        &format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://evil.example\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n",
            body.len()
        ),
        &body,
    )
    .await;
    assert!(status.contains("400"), "{status}");
    // Only GET and POST, and only a body of a known, small length.
    assert!(request(port, &format!("PUT {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"), "").await.0.contains("400"));
    let (status, _) = request(
        port,
        &format!("POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 999999\r\n\r\n"),
        "",
    )
    .await;
    assert!(status.contains("400"), "{status}");
    assert!(pc.m.list_pending().is_empty() && pc.m.list_downloads(ListFilter::default()).await.unwrap().is_empty());

    // A new address: the old one stops working at once.
    let s = pc.m.new_phone_link().await.unwrap();
    let new_url = url::Url::parse(&s.addresses[0].url).unwrap();
    assert_ne!(new_url.path(), path);
    let port2 = new_url.port().unwrap();
    assert!(get(port2, &path).await.0.contains("404"));
    assert!(get(port2, new_url.path()).await.0.contains("200"));

    // Many wrong addresses: the page closes for the rest of the minute, even to the right one.
    for _ in 0..20 {
        get(port2, "/p/ffffffffffffffffffffffffffffffff").await;
    }
    assert!(get(port2, new_url.path()).await.0.contains("429"));

    // Turned off: nothing listens.
    let off = pc.m.set_phone_link(SetPhoneLink { on: Some(false), ..Default::default() }).await.unwrap();
    assert!(!off.listening && off.addresses.is_empty());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", port2)).await.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_page_is_off_until_turned_on_and_stays_as_the_user_left_it() {
    let base_name = "restart";
    let pc1 = pc(base_name).await;
    let s = pc1.m.phone_link();
    assert!(!s.on && !s.listening && s.addresses.is_empty() && s.ask, "off by default, asking by default: {s:?}");
    let (_, path) = turn_on(&pc1.m).await;
    pc1.m.set_phone_link(SetPhoneLink { ask: Some(false), ..Default::default() }).await.unwrap();
    pc1.m.shutdown().await;
    drop(pc1);

    // Same database again (the secret is kept only with a sealing key: tests have an in-memory one per run, so a new
    // secret is made when the key is lost, and the switch reads as off until turned on again).
    let base = std::env::temp_dir().join(format!("velox-phone-{}-{base_name}", std::process::id()));
    let mut c = ManagerConfig::new(base.join("state").join("velox.db"), base.join("downloads"));
    c.phone_port = 0;
    c.phone_hosts = Some(vec!["127.0.0.1".parse().unwrap()]);
    let m = DownloadManager::new(c).await.unwrap();
    let s = m.phone_link();
    assert!(!s.ask, "the user's choice is kept");
    if s.on {
        assert!(s.listening && url::Url::parse(&s.addresses[0].url).unwrap().path() == path, "same address after a restart");
    }
}
