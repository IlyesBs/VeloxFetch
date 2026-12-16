//! Watched links: a file downloaded again when the server has a new version of it, a page whose new download links are
//! downloaded (never the ones already there), and the list kept across a restart.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use download_manager::{AddWatch, DownloadManager, EditWatch, ListFilter, ManagerConfig, ManagerEvent, WatchDto, WatchKind};
use downloader_core::{DownloadStatus, RetryPolicy};
use velox_integration_tests::{random_data, serve, Server};

struct Pc {
    m: DownloadManager,
    root: PathBuf,
    base: PathBuf,
}

fn config(base: &std::path::Path) -> ManagerConfig {
    let mut c = ManagerConfig::new(base.join("state").join("velox.db"), base.join("downloads"));
    c.progress_interval = Duration::from_millis(40);
    c.download.retry = RetryPolicy {
        max_retries: 1,
        max_throttle_retries: 1,
        base_delay: Duration::from_millis(5),
        max_delay: Duration::from_millis(20),
        max_retry_after: Duration::from_millis(50),
    };
    c
}

async fn pc(name: &str) -> Pc {
    let base = std::env::temp_dir().join(format!("velox-watched-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    Pc { m: DownloadManager::new(config(&base)).await.unwrap(), root: base.join("downloads"), base }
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

/// The first check of a link just added (it runs by itself).
async fn first_check(m: &DownloadManager, id: u64) -> WatchDto {
    until("the first check", || m.list_watches().into_iter().find(|w| w.id == id && w.checked_at.is_some() && !w.checking)).await
}

async fn completed(pc: &Pc, id: i64) -> Vec<u8> {
    let t = Instant::now();
    loop {
        let d = pc.m.get_download(id).await.unwrap();
        if d.status == DownloadStatus::Completed {
            return std::fs::read(pc.root.join(&d.filename)).unwrap();
        }
        assert!(t.elapsed() < Duration::from_secs(20), "{:?}", d.status);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn page(srv: &Server, files: &[&str]) {
    let links: String = files.iter().map(|f| format!("<li><a href=\"/files/{f}\">{f}</a></li>\n")).collect();
    srv.put(
        "/releases.html",
        format!("<!doctype html><html><body><h1>Releases</h1><ul>\n{links}<a href=\"notes.html\">notes</a></ul></body></html>"),
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_is_downloaded_again_when_the_server_has_a_new_version() {
    let v1 = random_data(200 * 1024, 1);
    let srv = serve(v1.clone()).await;
    let pc = pc("file").await;
    let mut events = pc.m.subscribe();

    let w = pc.m.add_watch(AddWatch { url: srv.url("/app.zip"), every: Some(60), ask: Some(false), ..Default::default() }).await.unwrap();
    assert_eq!((w.every, w.ask, w.kind), (60, false, None));
    // The first look only learns the version: nothing is downloaded.
    let w = first_check(&pc.m, w.id).await;
    assert_eq!(w.kind, Some(WatchKind::File), "{w:?}");
    assert_eq!((w.found, w.size, w.error.as_deref()), (0, Some(200 * 1024), None));
    assert!(w.next_at.unwrap() >= w.checked_at.unwrap() + 3600);
    // Nothing changed.
    let w = pc.m.check_watch(w.id).await.unwrap();
    assert_eq!(w.found, 0);
    assert!(pc.m.list_downloads(ListFilter::default()).await.unwrap().is_empty());

    // A new version: downloaded at once (the user chose so).
    let v2 = random_data(230 * 1024, 2);
    srv.set_data(v2.clone());
    *srv.state.etag.lock().unwrap() = "\"v2\"".into();
    let w = pc.m.check_watch(w.id).await.unwrap();
    assert_eq!(w.found, 1);
    assert!(w.changed_at.is_some());
    let list = pc.m.list_downloads(ListFilter::default()).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(completed(&pc, list[0].id).await, *v2);
    let told = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(ManagerEvent::WatchFound { waiting, started, name, .. }) = events.recv().await {
                return (waiting, started, name);
            }
        }
    })
    .await
    .unwrap();
    assert_eq!((told.0, told.1), (0, 1));
    assert!(told.2.contains("/app.zip"), "{}", told.2);

    // Checked again: the same version, nothing more.
    let w = pc.m.check_watch(w.id).await.unwrap();
    assert_eq!(w.found, 1);
    assert_eq!(pc.m.list_downloads(ListFilter::default()).await.unwrap().len(), 1);

    // Another version, with the previous one still in the folder: downloaded too, next to it.
    let v3 = random_data(210 * 1024, 5);
    srv.set_data(v3.clone());
    *srv.state.etag.lock().unwrap() = "\"v3\"".into();
    assert_eq!(pc.m.check_watch(w.id).await.unwrap().found, 2);
    let list = pc.m.list_downloads(ListFilter::default()).await.unwrap();
    assert_eq!(list.len(), 2);
    let newest = list.iter().map(|d| d.id).max().unwrap();
    assert_eq!(completed(&pc, newest).await, *v3);
    let older = list.iter().map(|d| d.id).min().unwrap();
    assert_eq!(completed(&pc, older).await, *v2, "the previous version is kept");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_link_on_a_page_waits_for_the_user_and_the_old_ones_are_never_downloaded() {
    let srv = serve(random_data(64 * 1024, 3)).await;
    let pc = pc("page").await;
    page(&srv, &["app-1.0-x64.zip", "app-1.0-arm64.zip"]);

    let w =
        pc.m.add_watch(AddWatch { url: srv.url("/releases.html"), filter: Some("  x64  ".into()), ..Default::default() }).await.unwrap();
    assert!(w.ask, "a new version waits for the user by default");
    assert_eq!(w.every, 1440, "checked once a day by default");
    let w = first_check(&pc.m, w.id).await;
    assert_eq!((w.kind, w.links, w.filter.as_str()), (Some(WatchKind::Page), Some(2), "x64"), "{w:?}");
    assert!(pc.m.list_pending().is_empty(), "the links already there are not new");

    // Version 1.1 is published: only the link the filter keeps waits, in the download popup.
    page(&srv, &["app-1.1-x64.zip", "app-1.1-arm64.zip", "app-1.0-x64.zip", "app-1.0-arm64.zip"]);
    let w = pc.m.check_watch(w.id).await.unwrap();
    assert_eq!((w.found, w.links), (1, Some(4)));
    let waiting = until("the new version", || pc.m.list_pending().into_iter().next()).await;
    assert!(waiting.from_watch && !waiting.from_phone && !waiting.from_app, "{waiting:?}");
    assert!(waiting.url.ends_with("/files/app-1.1-x64.zip"), "{}", waiting.url);
    assert_eq!(pc.m.list_pending().len(), 1);
    pc.m.dismiss_pending(waiting.token).unwrap();

    // Nothing new; a filter taken away downloads nothing that was already seen; a link that comes back is not new.
    let w = pc.m.check_watch(w.id).await.unwrap();
    assert_eq!(w.found, 1);
    pc.m.edit_watch(EditWatch { id: w.id, filter: Some(String::new()), ..Default::default() }).await.unwrap();
    page(&srv, &["app-1.1-x64.zip"]);
    pc.m.check_watch(w.id).await.unwrap();
    page(&srv, &["app-1.1-x64.zip", "app-1.1-arm64.zip"]);
    let w = pc.m.check_watch(w.id).await.unwrap();
    assert_eq!(w.found, 1);
    assert!(pc.m.list_pending().is_empty());

    // A page that changed completely is not a reason for dozens of downloads.
    let many: Vec<String> = (0..12).map(|i| format!("big-{i}.zip")).collect();
    page(&srv, &many.iter().map(String::as_str).collect::<Vec<_>>());
    let w = pc.m.check_watch(w.id).await.unwrap();
    assert_eq!(w.found, 2);
    until("the new versions", || (pc.m.list_pending().len() == 5).then_some(())).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_web_links_are_watched_and_the_list_is_kept() {
    let srv = serve(random_data(4096, 4)).await;
    let pc = pc("keep").await;
    let add = |url: String| pc.m.add_watch(AddWatch { url, ..Default::default() });

    assert!(add("https://user:secret@example.com/app.zip".into()).await.is_err(), "a password would be kept in clear");
    assert!(add("https://www.youtube.com/watch?v=abcdefghijk".into()).await.is_err());
    assert!(add("file:///etc/passwd".into()).await.is_err());
    assert!(pc.m.add_watch(AddWatch { url: srv.url("/a.zip"), every: Some(5), ..Default::default() }).await.is_err());
    assert!(pc.m.add_watch(AddWatch { url: srv.url("/a.zip"), filter: Some("x".repeat(101)), ..Default::default() }).await.is_err());

    let a = add(srv.url("/a.zip")).await.unwrap();
    assert!(add(srv.url("/a.zip")).await.is_err(), "already watched");
    let gone = add(srv.url("/404/missing.zip")).await.unwrap();
    first_check(&pc.m, a.id).await;
    let gone = first_check(&pc.m, gone.id).await;
    assert_eq!(gone.error.as_deref(), Some("status 404"), "{gone:?}");
    assert_eq!(gone.kind, None);
    let a = pc.m.edit_watch(EditWatch { id: a.id, paused: Some(true), every: Some(10080), ..Default::default() }).await.unwrap();
    assert!(a.paused && a.next_at.is_none() && a.every == 10080);
    assert!(pc.m.edit_watch(EditWatch { id: 999, paused: Some(true), ..Default::default() }).await.is_err());

    // After a restart: the same list, the same versions (a check finds nothing new).
    pc.m.shutdown().await;
    drop(pc.m);
    let m = DownloadManager::new(config(&pc.base)).await.unwrap();
    let list = m.list_watches();
    assert_eq!(list.len(), 2);
    let a = list.iter().find(|w| w.id == a.id).unwrap().clone();
    assert!(a.paused && a.every == 10080 && a.kind == Some(WatchKind::File));
    assert_eq!(m.check_watch(a.id).await.unwrap().found, 0);
    m.remove_watch(gone.id).await.unwrap();
    assert!(m.remove_watch(gone.id).await.is_err());
    assert_eq!(m.list_watches().len(), 1);
    // A new link gets a new number.
    let b = m.add_watch(AddWatch { url: srv.url("/b.zip"), ..Default::default() }).await.unwrap();
    assert!(b.id > a.id && b.id != gone.id);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_release_page_that_lists_its_files_apart_is_read_with_that_list() {
    let srv = serve(random_data(8 * 1024, 6)).await;
    let pc = pc("parts").await;
    let assets = |files: &[&str]| files.iter().map(|f| format!("<a href=\"/dl/{f}\">{f}</a>")).collect::<String>();
    srv.put(
        "/o/r/releases.html",
        format!(
            "<h1>Releases</h1><include-fragment loading=\"lazy\" src=\"{}\"></include-fragment><include-fragment src=\"http://elsewhere.invalid/x.html\">",
            srv.url("/o/r/assets.html")
        ),
    );
    srv.put("/o/r/assets.html", assets(&["tool-1.0.tar.gz"]));
    let w = pc.m.add_watch(AddWatch { url: srv.url("/o/r/releases.html"), ..Default::default() }).await.unwrap();
    let w = first_check(&pc.m, w.id).await;
    assert_eq!((w.kind, w.links, w.error.as_deref()), (Some(WatchKind::Page), Some(1), None), "{w:?}");
    srv.put("/o/r/assets.html", assets(&["tool-1.1.tar.gz", "tool-1.0.tar.gz"]));
    assert_eq!(pc.m.check_watch(w.id).await.unwrap().found, 1);
    let waiting = until("the new version", || pc.m.list_pending().into_iter().next()).await;
    assert!(waiting.url.ends_with("/dl/tool-1.1.tar.gz") && waiting.from_watch, "{waiting:?}");
}
