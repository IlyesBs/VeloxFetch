//! Download once for the whole house: a file another computer at home already has comes from it instead of the
//! internet, only to a computer with the same home code, only that very version, and a copy that differs from the
//! internet's file is thrown away. Two app instances in one process stand for two computers (each answers on a port
//! of its own; questions go to the other's port instead of the home network's broadcast).

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use download_manager::{DownloadManager, ManagerConfig, NewDownload, SetHomeShare};
use downloader_core::{DownloadStatus, RetryPolicy};
use velox_integration_tests::{random_data, serve};

const MB: usize = 1024 * 1024;

fn free_udp_port() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

struct Computer {
    m: DownloadManager,
    root: PathBuf,
}

/// One computer: answers on `port`, asks `ask` (the other computers' ports).
async fn computer(name: &str, port: u16, ask: &[u16]) -> Computer {
    let base = std::env::temp_dir().join(format!("velox-home-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let root = base.join("downloads");
    let mut c = ManagerConfig::new(base.join("state").join("velox.db"), &root);
    c.progress_interval = Duration::from_millis(40);
    c.download.retry = RetryPolicy {
        max_retries: 2,
        max_throttle_retries: 2,
        base_delay: Duration::from_millis(5),
        max_delay: Duration::from_millis(20),
        max_retry_after: Duration::from_millis(50),
    };
    c.home_port = port;
    c.home_peers = Some(ask.iter().map(|p| std::net::SocketAddr::from(([127, 0, 0, 1], *p))).collect());
    Computer { m: DownloadManager::new(c).await.unwrap(), root }
}

async fn download(m: &DownloadManager, url: String) -> download_manager::DownloadDto {
    let d = m.create_download(NewDownload { url, ..Default::default() }).await.unwrap();
    let t = Instant::now();
    loop {
        let now = m.get_download(d.id).await.unwrap();
        match now.status {
            DownloadStatus::Completed => return now,
            DownloadStatus::Failed | DownloadStatus::Cancelled => panic!("download failed: {:?}", now.error),
            _ => {}
        }
        assert!(t.elapsed() < Duration::from_secs(30), "download stuck in {:?}", now.status);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn events(m: &DownloadManager, id: i64) -> Vec<String> {
    m.get_download_diagnostics(id).await.unwrap().events.into_iter().map(|e| e.text).collect()
}

/// Two computers of one home: `a` shares, `b` asks.
async fn home() -> (Computer, Computer) {
    let (pa, pb) = (free_udp_port(), free_udp_port());
    let a = computer(&format!("a{pa}"), pa, &[pb]).await;
    let b = computer(&format!("b{pb}"), pb, &[pa]).await;
    let code = a.m.new_home_code().await.unwrap().code.unwrap();
    let on =
        a.m.set_home_share(SetHomeShare { share: Some(true), computer: Some("Living room".into()), ..Default::default() }).await.unwrap();
    assert!(on.listening && !on.port_busy, "{on:?}");
    b.m.join_home(&code.to_lowercase()).await.unwrap();
    b.m.set_home_share(SetHomeShare { use_copies: Some(true), ..Default::default() }).await.unwrap();
    (a, b)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_another_computer_has_comes_from_it_not_the_internet() {
    let data = random_data(8 * MB, 31);
    let srv = serve(data.clone()).await;
    let (a, b) = home().await;
    download(&a.m, srv.url("/setup.iso")).await;
    let served = srv.state.bytes_served.load(Ordering::Relaxed);

    let d = download(&b.m, srv.url("/setup.iso")).await;
    let got = std::fs::read(b.root.join(&d.filename)).unwrap();
    assert!(got == *data, "the copy is the file");
    // Only the check and the comparison went to the internet: a few hundred KiB of 8 MiB.
    let internet = srv.state.bytes_served.load(Ordering::Relaxed) - served;
    assert!(internet < 1024 * 1024, "{internet} bytes came from the internet");
    let ev = events(&b.m, d.id).await;
    assert!(ev.iter().any(|e| e.contains("Copying the file from Living room")), "{ev:?}");
    assert!(ev.iter().any(|e| e.contains("matches the internet's file")), "{ev:?}");
    assert_eq!(b.m.home_share().saved_bytes, data.len() as u64);
    // Not counted as internet usage.
    assert!(b.m.home_share().saved_bytes > 0);

    // "Find my computers" sees the sharing one.
    let seen = b.m.find_home_computers().await.unwrap();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(seen[0].name, "Living room");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_copy_that_differs_from_the_internet_is_thrown_away() {
    let data = random_data(4 * MB, 32);
    let srv = serve(data.clone()).await;
    let (a, b) = home().await;
    let first = download(&a.m, srv.url("/tool.zip")).await;
    // Changed on the sharing computer since (same size): never kept on the other one.
    let path = a.root.join(&first.filename);
    let bad: Vec<u8> = data.iter().map(|x| x ^ 0x5a).collect();
    std::fs::write(&path, bad).unwrap();

    let d = download(&b.m, srv.url("/tool.zip")).await;
    let got = std::fs::read(b.root.join(&d.filename)).unwrap();
    assert!(got == *data, "the file is the internet's");
    let ev = events(&b.m, d.id).await;
    assert!(ev.iter().any(|e| e.contains("was not used")), "{ev:?}");
    assert_eq!(b.m.home_share().saved_bytes, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn another_home_or_another_version_gets_nothing() {
    let data = random_data(2 * MB, 33);
    let srv = serve(data.clone()).await;
    let (a, b) = home().await;
    download(&a.m, srv.url("/v.bin")).await;

    // A new version on the server: the old copy is not that file.
    *srv.state.etag.lock().unwrap() = "\"v2\"".into();
    let served = srv.state.bytes_served.load(Ordering::Relaxed);
    let d = download(&b.m, srv.url("/v.bin")).await;
    assert!(srv.state.bytes_served.load(Ordering::Relaxed) - served >= data.len() as u64);
    assert!(!events(&b.m, d.id).await.iter().any(|e| e.contains("Copying the file")));

    // A computer of another home (another code): never answered.
    b.m.new_home_code().await.unwrap();
    *srv.state.etag.lock().unwrap() = "\"v1\"".into();
    let served = srv.state.bytes_served.load(Ordering::Relaxed);
    let d = download(&b.m, srv.url("/v.bin")).await;
    assert!(srv.state.bytes_served.load(Ordering::Relaxed) - served >= data.len() as u64);
    assert!(!events(&b.m, d.id).await.iter().any(|e| e.contains("Copying the file")));
    assert!(b.m.find_home_computers().await.unwrap().is_empty());
    assert_eq!(b.m.home_share().saved_bytes, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn off_until_the_user_turns_it_on() {
    let p = free_udp_port();
    let c = computer(&format!("off{p}"), p, &[]).await;
    let s = c.m.home_share();
    assert!(!s.share && !s.use_copies && s.code.is_none() && !s.listening, "{s:?}");
    // Nothing can be turned on without a code.
    assert!(c.m.set_home_share(SetHomeShare { share: Some(true), ..Default::default() }).await.is_err());
    assert!(c.m.set_home_share(SetHomeShare { use_copies: Some(true), ..Default::default() }).await.is_err());
    assert!(c.m.join_home("not a code").await.is_err());
    // Leaving forgets the code and turns both off.
    c.m.new_home_code().await.unwrap();
    c.m.set_home_share(SetHomeShare { share: Some(true), use_copies: Some(true), ..Default::default() }).await.unwrap();
    assert!(c.m.home_share().listening);
    let s = c.m.leave_home().await.unwrap();
    assert!(!s.share && !s.use_copies && s.code.is_none() && !s.listening, "{s:?}");
}
