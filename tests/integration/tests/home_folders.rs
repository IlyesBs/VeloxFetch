//! Shared folders of "Download once for the whole house": a file a browser saved in a shared folder comes to another
//! computer that downloads the same link (and is still compared with the internet's file), and the other computers can
//! see the shared folders' files and copy them. Two app instances in one process stand for two computers.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use download_manager::{ArchiveStatus, CopyHomeFiles, DownloadManager, ManagerConfig, NewDownload, SetHomeShare};
use downloader_core::{DownloadStatus, RetryPolicy};
use velox_integration_tests::{random_data, serve};

const MB: usize = 1024 * 1024;

fn free_udp_port() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

struct Computer {
    m: DownloadManager,
    root: PathBuf,
    base: PathBuf,
}

fn config(base: &Path, port: u16, ask: &[u16]) -> ManagerConfig {
    let mut c = ManagerConfig::new(base.join("state").join("velox.db"), base.join("downloads"));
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
    c
}

async fn computer(name: &str, port: u16, ask: &[u16]) -> Computer {
    let base = std::env::temp_dir().join(format!("velox-homefolders-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    Computer { m: DownloadManager::new(config(&base, port, ask)).await.unwrap(), root: base.join("downloads"), base }
}

/// Two computers of one home: `a` shares (and its folder `Browser downloads`), `b` asks.
async fn home() -> (Computer, Computer, PathBuf) {
    let (pa, pb) = (free_udp_port(), free_udp_port());
    let a = computer(&format!("a{pa}"), pa, &[pb]).await;
    let b = computer(&format!("b{pb}"), pb, &[pa]).await;
    let code = a.m.new_home_code().await.unwrap().code.unwrap();
    a.m.set_home_share(SetHomeShare { share: Some(true), computer: Some("Office".into()), ..Default::default() }).await.unwrap();
    let folder = a.base.join("Browser downloads");
    std::fs::create_dir_all(&folder).unwrap();
    let pick = a.m.register_pick(&folder).unwrap();
    let s = a.m.add_home_folder(pick.token).await.unwrap();
    assert_eq!(s.folders.len(), 1, "{s:?}");
    assert!(s.listening);
    b.m.join_home(&code).await.unwrap();
    b.m.set_home_share(SetHomeShare { use_copies: Some(true), ..Default::default() }).await.unwrap();
    (a, b, PathBuf::from(&s.folders[0]))
}

/// What Chrome writes on a file it downloaded: the link it came from.
#[cfg(target_os = "linux")]
fn browser_saved(path: &Path, link: &str) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let p = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    let n = std::ffi::CString::new("user.xdg.origin.url").unwrap();
    // SAFETY: NUL-terminated strings and a readable buffer, all alive for the call.
    unsafe { libc::setxattr(p.as_ptr(), n.as_ptr(), link.as_ptr().cast(), link.len(), 0) == 0 }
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

async fn job_done(m: &DownloadManager, id: u64) -> download_manager::ArchiveJobDto {
    let t = Instant::now();
    loop {
        let j = m.list_archive_jobs().into_iter().find(|j| j.id == id).unwrap();
        if j.status != ArchiveStatus::Running {
            return j;
        }
        assert!(t.elapsed() < Duration::from_secs(30), "copy stuck: {j:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_a_browser_saved_in_a_shared_folder_comes_to_the_computer_that_downloads_its_link() {
    let data = random_data(6 * MB, 41);
    let srv = serve(data.clone()).await;
    let (a, b, folder) = home().await;
    // The browser on `a` saved it (VeloxFetch never downloaded it there).
    let saved = folder.join("driver-setup.exe");
    std::fs::write(&saved, &*data).unwrap();
    if !browser_saved(&saved, &srv.url("/driver-setup.exe")) {
        eprintln!("this file system keeps no user attributes: skipped");
        return;
    }
    assert!(a.m.list_downloads(Default::default()).await.unwrap().is_empty());

    let served = srv.state.bytes_served.load(Ordering::Relaxed);
    let d = download(&b.m, srv.url("/driver-setup.exe")).await;
    assert!(std::fs::read(b.root.join(&d.filename)).unwrap() == *data, "the copy is the file");
    let internet = srv.state.bytes_served.load(Ordering::Relaxed) - served;
    assert!(internet < MB as u64, "{internet} bytes came from the internet");
    let ev = events(&b.m, d.id).await;
    assert!(ev.iter().any(|e| e.contains("Copying the file from Office")), "{ev:?}");
    assert!(ev.iter().any(|e| e.contains("matches the internet's file")), "{ev:?}");

    // The same link, but the file changed on `a` since (same size): compared, thrown away, the internet's is kept.
    let bad: Vec<u8> = data.iter().map(|x| x ^ 0x33).collect();
    std::fs::write(&saved, &bad).unwrap();
    assert!(browser_saved(&saved, &srv.url("/driver-setup.exe")));
    let d = download(&b.m, srv.url("/driver-setup.exe")).await;
    assert!(std::fs::read(b.root.join(&d.filename)).unwrap() == *data, "the file is the internet's");
    assert!(events(&b.m, d.id).await.iter().any(|e| e.contains("was not used")));

    // Another size than the server's: not that file, not offered.
    std::fs::write(&saved, &data[..data.len() - 1]).unwrap();
    assert!(browser_saved(&saved, &srv.url("/driver-setup.exe")));
    // (The folders were looked at with the old size: the file is checked again before it is offered.)
    let d = download(&b.m, srv.url("/driver-setup.exe")).await;
    assert!(!events(&b.m, d.id).await.iter().any(|e| e.contains("Copying the file")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_other_computers_see_the_shared_files_and_copy_them() {
    let (a, b, folder) = home().await;
    std::fs::create_dir_all(folder.join("Photos/2026")).unwrap();
    std::fs::create_dir_all(folder.join(".private")).unwrap();
    let report = random_data(3 * MB, 42);
    let photo = random_data(200 * 1024, 43);
    std::fs::write(folder.join("report.pdf"), &*report).unwrap();
    std::fs::write(folder.join("Photos/2026/beach.jpg"), &*photo).unwrap();
    std::fs::write(folder.join("empty.txt"), b"").unwrap();
    std::fs::write(folder.join(".private/keys.txt"), b"secret").unwrap();
    std::fs::write(folder.join("movie.mkv.crdownload"), b"half").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("/etc/hostname", folder.join("hostname")).unwrap();

    let lists = b.m.list_home_files().await.unwrap();
    assert_eq!(lists.len(), 1, "{lists:?}");
    let list = &lists[0];
    assert_eq!(list.computer, "Office");
    let mut paths: Vec<&str> = list.files.iter().map(|f| f.path.as_str()).collect();
    paths.sort();
    assert_eq!(paths, ["Browser downloads/Photos/2026/beach.jpg", "Browser downloads/empty.txt", "Browser downloads/report.pdf"]);
    assert!(!list.more);
    let pick = |p: &str| list.files.iter().find(|f| f.path.ends_with(p)).unwrap().index;

    let job =
        b.m.copy_home_files(CopyHomeFiles { token: list.token, files: vec![pick("report.pdf"), pick("beach.jpg"), pick("empty.txt")] })
            .await
            .unwrap();
    assert_eq!(job.from_computer.as_deref(), Some("Office"));
    let job = job_done(&b.m, job.id).await;
    assert_eq!(job.status, ArchiveStatus::Completed, "{job:?}");
    assert_eq!(job.files_done, 3);
    let base = PathBuf::from(&job.folder);
    assert!(base.starts_with(&b.root) && base.ends_with("Office"), "{base:?}");
    assert!(std::fs::read(base.join("Browser downloads/report.pdf")).unwrap() == *report);
    assert!(std::fs::read(base.join("Browser downloads/Photos/2026/beach.jpg")).unwrap() == *photo);
    assert!(std::fs::read(base.join("Browser downloads/empty.txt")).unwrap().is_empty());

    // A file changed since it was listed: not copied, said so.
    std::fs::write(folder.join("report.pdf"), b"shorter now").unwrap();
    let job = b.m.copy_home_files(CopyHomeFiles { token: list.token, files: vec![pick("report.pdf")] }).await.unwrap();
    let job = job_done(&b.m, job.id).await;
    assert_eq!(job.status, ArchiveStatus::Failed, "{job:?}");
    assert!(!PathBuf::from(&job.folder).join("Browser downloads/report.pdf").exists());

    // Nothing that was not listed, and no list that was not given.
    assert!(b.m.copy_home_files(CopyHomeFiles { token: list.token, files: vec![999] }).await.is_err());
    assert!(b.m.copy_home_files(CopyHomeFiles { token: 77, files: vec![0] }).await.is_err());
    assert!(b.m.copy_home_files(CopyHomeFiles { token: list.token, files: vec![] }).await.is_err());

    // Sharing turned off: nothing is listed any more.
    a.m.set_home_share(SetHomeShare { share: Some(false), ..Default::default() }).await.unwrap();
    assert!(b.m.list_home_files().await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn which_folders_can_be_shared_and_the_choice_is_kept() {
    let (pa, pb) = (free_udp_port(), free_udp_port());
    let a = computer(&format!("k{pa}"), pa, &[pb]).await;
    let folder = a.base.join("Shared");
    std::fs::create_dir_all(folder.join("inside")).unwrap();
    // Not before there is a home code.
    let pick = a.m.register_pick(&folder).unwrap();
    assert!(a.m.add_home_folder(pick.token).await.is_err());
    a.m.new_home_code().await.unwrap();
    let s = a.m.add_home_folder(pick.token).await.unwrap();
    assert_eq!(s.folders.len(), 1);
    // The same folder again, or one inside it: refused.
    assert!(a.m.add_home_folder(a.m.register_pick(&folder).unwrap().token).await.is_err());
    assert!(a.m.add_home_folder(a.m.register_pick(&folder.join("inside")).unwrap().token).await.is_err());
    // A token that was never given.
    assert!(a.m.add_home_folder(987_654).await.is_err());
    // At most 10.
    for i in 0..9 {
        let f = a.base.join(format!("more{i}"));
        std::fs::create_dir_all(&f).unwrap();
        a.m.add_home_folder(a.m.register_pick(&f).unwrap().token).await.unwrap();
    }
    let f = a.base.join("eleventh");
    std::fs::create_dir_all(&f).unwrap();
    assert!(a.m.add_home_folder(a.m.register_pick(&f).unwrap().token).await.is_err());
    // Removed by its exact name; one not shared cannot be.
    let first = s.folders[0].clone();
    assert!(a.m.set_home_share(SetHomeShare { remove_folder: Some("/nowhere".into()), ..Default::default() }).await.is_err());
    let s = a.m.set_home_share(SetHomeShare { remove_folder: Some(first.clone()), ..Default::default() }).await.unwrap();
    assert_eq!(s.folders.len(), 9);
    assert!(!s.folders.contains(&first));

    // Kept after a restart.
    a.m.shutdown().await;
    drop(a.m);
    let m = DownloadManager::new(config(&a.base, pa, &[pb])).await.unwrap();
    assert_eq!(m.home_share().folders, s.folders);
}
