//! "Look inside" a ZIP: the list comes from the archive's end (a few KB, whatever its size), the chosen files are
//! fetched alone and unpacked, checked against the archive's CRC-32, never written outside their folder and never over
//! another file.

use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use download_manager::{ArchiveJobDto, ArchiveStatus, DownloadManager, ExtractFromArchive, ManagerConfig, ManagerError, PeekArchive};
use velox_integration_tests::{random_data, serve, Server};

struct Env {
    root: PathBuf,
    db: PathBuf,
}

fn env(name: &str) -> Env {
    let base = std::env::temp_dir().join(format!("velox-zip-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    Env { root: base.join("downloads"), db: base.join("state").join("velox.db") }
}

async fn manager(e: &Env) -> DownloadManager {
    let mut c = ManagerConfig::new(&e.db, &e.root);
    c.progress_interval = Duration::from_millis(40);
    DownloadManager::new(c).await.unwrap()
}

/// A ZIP of `(name, data, deflate)`; `crc_lie` flips the CRC of the files whose name contains it.
fn zip(files: &[(&str, &[u8], bool)], crc_lie: Option<&str>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data, deflate) in files {
        let mut crc = flate2::Crc::new();
        crc.update(data);
        let crc = if crc_lie.is_some_and(|l| name.contains(l)) { crc.sum() ^ 1 } else { crc.sum() };
        let body = if *deflate {
            let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
            e.write_all(data).unwrap();
            e.finish().unwrap()
        } else {
            data.to_vec()
        };
        let method: u16 = if *deflate { 8 } else { 0 };
        let offset = out.len() as u32;
        let n = name.as_bytes();
        let common = |v: &mut Vec<u8>| {
            v.extend_from_slice(&20u16.to_le_bytes());
            v.extend_from_slice(&0x0800u16.to_le_bytes());
            v.extend_from_slice(&method.to_le_bytes());
            v.extend_from_slice(&[0; 4]);
            v.extend_from_slice(&crc.to_le_bytes());
            v.extend_from_slice(&(body.len() as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&(n.len() as u16).to_le_bytes());
            v.extend_from_slice(&0u16.to_le_bytes());
        };
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        common(&mut out);
        out.extend_from_slice(n);
        out.extend_from_slice(&body);
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        common(&mut central);
        central.extend_from_slice(&[0; 10]);
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(n);
    }
    let cd_offset = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

async fn wait_job(m: &DownloadManager, id: u64) -> ArchiveJobDto {
    let t = Instant::now();
    loop {
        let j = m.list_archive_jobs().into_iter().find(|j| j.id == id).expect("the job is listed");
        if j.status != ArchiveStatus::Running {
            return j;
        }
        assert!(t.elapsed() < Duration::from_secs(30), "the job never ended: {j:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn index_of(listing: &download_manager::ArchiveListingDto, name: &str) -> u32 {
    listing.files.iter().find(|f| f.name == name).unwrap_or_else(|| panic!("{name} listed")).index
}

#[tokio::test]
async fn only_the_chosen_files_are_fetched_unpacked_and_checked() {
    let big = random_data(8 * 1024 * 1024, 71); // the part nobody wants
    let notes = b"read me first\n".repeat(2000);
    let config: Vec<u8> = (0..50_000u32).flat_map(|i| (i % 251).to_le_bytes()).collect();
    let archive = zip(
        &[
            ("dataset/huge.bin", &big, false),
            ("docs/README.txt", &notes, true),
            ("config/settings.dat", &config, true),
            ("docs/", b"", false),
        ],
        None,
    );
    let srv: Server = serve(std::sync::Arc::new(archive.clone())).await;
    let e = env("pick");
    let m = manager(&e).await;

    let before = srv.state.bytes_served.load(Ordering::Relaxed);
    let l = m.peek_archive(PeekArchive { url: srv.url("/files/dataset-2026.zip") }).await.unwrap();
    let read = srv.state.bytes_served.load(Ordering::Relaxed) - before;
    assert_eq!(l.archive, "dataset-2026.zip");
    assert_eq!(l.total_size, archive.len() as u64);
    assert_eq!(l.files.len(), 3, "folders are not listed: {:?}", l.files);
    assert!(read < 100 * 1024, "only the end was read to list it: {read} bytes of {}", archive.len());
    let huge = l.files.iter().find(|f| f.name == "dataset/huge.bin").unwrap();
    assert_eq!((huge.size, huge.why_not.as_deref()), (8 * 1024 * 1024, None));

    let before = srv.state.bytes_served.load(Ordering::Relaxed);
    let job = m
        .extract_from_archive(ExtractFromArchive {
            token: l.token,
            entries: vec![index_of(&l, "docs/README.txt"), index_of(&l, "config/settings.dat")],
        })
        .await
        .unwrap();
    let done = wait_job(&m, job.id).await;
    let fetched = srv.state.bytes_served.load(Ordering::Relaxed) - before;
    assert_eq!(done.status, ArchiveStatus::Completed, "{:?}", done.error);
    assert_eq!((done.files_done, done.files_total), (2, 2));
    assert!(fetched < 512 * 1024, "the 8 MB file was never fetched: {fetched} bytes");
    let folder = e.root.join("dataset-2026");
    assert_eq!(PathBuf::from(&done.folder), folder);
    assert_eq!(std::fs::read(folder.join("docs").join("README.txt")).unwrap(), notes);
    assert_eq!(std::fs::read(folder.join("config").join("settings.dat")).unwrap(), config);
    assert!(!folder.join("dataset").exists(), "what was not chosen is not there");
    assert!(std::fs::read_dir(&folder).unwrap().flatten().all(|d| !d.file_name().to_string_lossy().ends_with(".part")));

    // The same files again: never over the first ones.
    let again =
        m.extract_from_archive(ExtractFromArchive { token: l.token, entries: vec![index_of(&l, "docs/README.txt")] }).await.unwrap();
    let again = wait_job(&m, again.id).await;
    assert_eq!(again.status, ArchiveStatus::Completed);
    assert_eq!(PathBuf::from(&again.folder), e.root.join("dataset-2026 (1)"), "a second time goes to a new folder");
    assert_eq!(std::fs::read(folder.join("docs").join("README.txt")).unwrap(), notes, "the first copy is untouched");

    // Finished jobs can be taken off the list; their files stay.
    m.remove_archive_job(done.id).unwrap();
    assert!(m.list_archive_jobs().iter().all(|j| j.id != done.id));
    assert!(folder.join("docs").join("README.txt").exists());
}

#[tokio::test]
async fn a_damaged_file_is_not_kept_and_unsafe_names_are_never_written() {
    let good = b"fine".repeat(100);
    let bad = b"tampered".repeat(100);
    let archive = zip(
        &[("ok.txt", &good, true), ("bad.txt", &bad, true), ("../../escape.txt", b"evil", false), ("C:/Windows/x.dll", b"evil", false)],
        Some("bad"),
    );
    let srv = serve(std::sync::Arc::new(archive)).await;
    let e = env("hostile");
    let m = manager(&e).await;
    let l = m.peek_archive(PeekArchive { url: srv.url("/a.zip") }).await.unwrap();
    for name in ["../../escape.txt", "C:/Windows/x.dll"] {
        let f = l.files.iter().find(|f| f.name == name).unwrap();
        assert_eq!(f.why_not.as_deref(), Some("name"), "{name} is listed but cannot be taken");
        let r = m.extract_from_archive(ExtractFromArchive { token: l.token, entries: vec![f.index] }).await;
        assert!(matches!(r, Err(ManagerError::InvalidInput(_))), "{name}: {r:?}");
    }
    assert!(!e.root.parent().unwrap().join("escape.txt").exists());

    let job = m
        .extract_from_archive(ExtractFromArchive { token: l.token, entries: vec![index_of(&l, "ok.txt"), index_of(&l, "bad.txt")] })
        .await
        .unwrap();
    let j = wait_job(&m, job.id).await;
    assert_eq!(j.status, ArchiveStatus::Failed);
    assert_eq!(j.error_code.as_deref(), Some("damaged"), "{:?}", j.error);
    let folder = PathBuf::from(&j.folder);
    assert_eq!(std::fs::read(folder.join("ok.txt")).unwrap(), good, "the good file before it is kept");
    assert!(!folder.join("bad.txt").exists() && !folder.join("bad.txt.part").exists(), "the damaged one is not");

    // Requests the app must refuse.
    for (req, why) in [
        (ExtractFromArchive { token: l.token, entries: vec![] }, "nothing chosen"),
        (ExtractFromArchive { token: l.token, entries: vec![9999] }, "a file that is not in the list"),
        (ExtractFromArchive { token: 424_242, entries: vec![0] }, "a list it never made"),
    ] {
        assert!(matches!(m.extract_from_archive(req).await, Err(ManagerError::InvalidInput(_))), "{why}");
    }
}

#[tokio::test]
async fn what_cannot_be_looked_into_is_said_plainly() {
    let archive = zip(&[("a.txt", b"hello", false)], None);
    let srv = serve(std::sync::Arc::new(archive)).await;
    let e = env("refused");
    let m = manager(&e).await;
    let no_ranges = m.peek_archive(PeekArchive { url: srv.url("/norange/a.zip") }).await.unwrap_err();
    assert!(no_ranges.to_string().contains("cannot send part of a file"), "{no_ranges}");
    let text = serve(std::sync::Arc::new(b"just some text, certainly not an archive at all".repeat(10))).await;
    let not_zip = m.peek_archive(PeekArchive { url: text.url("/notes.zip") }).await.unwrap_err();
    assert!(not_zip.to_string().contains("not a ZIP"), "{not_zip}");
    for bad in ["file:///etc/passwd", "javascript:alert(1)", "", "https://user:pw@example.com/a.zip"] {
        assert!(matches!(m.peek_archive(PeekArchive { url: bad.into() }).await, Err(ManagerError::InvalidInput(_))), "{bad}");
    }
}

#[tokio::test]
async fn a_job_can_be_cancelled_and_leaves_no_half_file() {
    let big = random_data(6 * 1024 * 1024, 72);
    let archive = zip(&[("movie.mkv", &big, false)], None);
    let srv = serve(std::sync::Arc::new(archive)).await;
    *srv.state.chunk_delay.lock().unwrap() = Duration::from_millis(30);
    let e = env("cancel");
    let m = manager(&e).await;
    let l = m.peek_archive(PeekArchive { url: srv.url("/v.zip") }).await.unwrap();
    let job = m.extract_from_archive(ExtractFromArchive { token: l.token, entries: vec![0] }).await.unwrap();
    assert!(m.remove_archive_job(job.id).is_err(), "a running job is cancelled first");
    tokio::time::sleep(Duration::from_millis(500)).await;
    m.cancel_archive_job(job.id).unwrap();
    let j = wait_job(&m, job.id).await;
    assert_eq!(j.status, ArchiveStatus::Cancelled);
    let folder = PathBuf::from(&j.folder);
    let left: Vec<_> = std::fs::read_dir(&folder).map(|d| d.flatten().map(|x| x.file_name()).collect()).unwrap_or_default();
    assert!(left.is_empty(), "nothing half written is left: {left:?}");
}
