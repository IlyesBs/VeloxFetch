//! "Finish by": a download given a time is held to the speed that is enough (the rest of the line stays free), goes
//! at full speed when it would be late, never changes the user's own limit, and keeps its time across a restart.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use download_manager::{DownloadManager, ManagerConfig, ManagerError, NewDownload, PaceState, SetFinishBy, SetSpeedLimit, SpeedTarget};
use downloader_core::{AdaptiveConfig, DownloadStatus, RetryPolicy};
use velox_integration_tests::{random_data, serve, Server};

const MB: usize = 1024 * 1024;
/// The slowest pace (the module's floor): a time an hour away for a few MB is paced at this.
const FLOOR: u64 = 128 * 1024;

struct Env {
    root: PathBuf,
    db: PathBuf,
}

fn env(name: &str) -> Env {
    let base = std::env::temp_dir().join(format!("velox-fb-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    Env { root: base.join("downloads"), db: base.join("state").join("velox.db") }
}

fn config(e: &Env) -> ManagerConfig {
    let mut c = ManagerConfig::new(&e.db, &e.root);
    c.max_concurrent_downloads = 3;
    c.progress_interval = Duration::from_millis(40);
    c.download.checkpoint_interval = Duration::from_millis(50);
    c.download.retry = RetryPolicy {
        max_retries: 2,
        max_throttle_retries: 2,
        base_delay: Duration::from_millis(5),
        max_delay: Duration::from_millis(20),
        max_retry_after: Duration::from_millis(50),
    };
    // The engine's own connection settings: what the limits are measured against in the app.
    c.download.adaptive = AdaptiveConfig::default();
    c
}

async fn manager(e: &Env) -> DownloadManager {
    DownloadManager::new(config(e)).await.unwrap()
}

fn new_dl(srv: &Server, path: &str) -> NewDownload {
    NewDownload { url: srv.url(path), ..Default::default() }
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64
}

async fn wait_status(m: &DownloadManager, id: i64, want: DownloadStatus) -> download_manager::DownloadDto {
    let t = Instant::now();
    loop {
        let d = m.get_download(id).await.unwrap();
        if d.status == want {
            return d;
        }
        assert!(t.elapsed() < Duration::from_secs(30), "download {id} stuck in {:?}, wanted {want:?} ({:?})", d.status, d.error);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Wait until the card says `want` (the pace is worked out every two seconds).
async fn wait_state(m: &DownloadManager, id: i64, want: PaceState) -> download_manager::FinishByDto {
    let t = Instant::now();
    loop {
        let d = m.get_download(id).await.unwrap();
        if let Some(f) = d.finish_by.clone().filter(|f| f.state == want) {
            return f;
        }
        assert!(t.elapsed() < Duration::from_secs(15), "never {want:?}: {:?} ({:?})", d.finish_by, d.status);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Bytes per second it really gets over `secs`.
async fn measured(m: &DownloadManager, id: i64, secs: f64) -> f64 {
    let a = m.get_download(id).await.unwrap().downloaded;
    tokio::time::sleep(Duration::from_secs_f64(secs)).await;
    let b = m.get_download(id).await.unwrap().downloaded;
    (b - a) as f64 / secs
}

#[tokio::test]
async fn time_to_spare_holds_it_to_the_pace_and_taking_the_time_away_lets_it_go() {
    let srv = serve(random_data(8 * MB, 41)).await;
    let e = env("pace");
    let m = manager(&e).await;
    // Started slow by the user's own limit, so it is still running when the time is set.
    let d = m.create_download(NewDownload { speed_limit: Some(64 * 1024), ..new_dl(&srv, "/a.bin") }).await.unwrap();
    wait_status(&m, d.id, DownloadStatus::Downloading).await;

    let at = now() + 3600;
    let set = m.set_finish_by(SetFinishBy { id: d.id, at: Some(at) }).await.unwrap();
    assert_eq!(set.finish_by.as_ref().map(|f| f.at), Some(at));
    // The user lifts their own limit: the pace alone holds it now.
    m.set_speed_limit(SetSpeedLimit { target: SpeedTarget::Download { id: d.id }, bytes_per_sec: None }).await.unwrap();
    let f = wait_state(&m, d.id, PaceState::OnTrack).await;
    let f = if f.pace_bps.is_some() {
        f
    } else {
        tokio::time::sleep(Duration::from_millis(2200)).await;
        m.get_download(d.id).await.unwrap().finish_by.unwrap()
    };
    assert_eq!(f.pace_bps, Some(FLOOR), "plenty of time: the slowest pace");
    assert!(f.need_bps.unwrap() < FLOOR);
    tokio::time::sleep(Duration::from_secs(1)).await; // what was already on its way when the pace came
    let speed = measured(&m, d.id, 4.0).await;
    assert!(speed < FLOOR as f64 * 1.4, "held to the pace: {speed}");
    assert!(speed > FLOOR as f64 * 0.4, "but not stopped: {speed}");
    let card = m.get_download(d.id).await.unwrap();
    assert_eq!(card.speed_limit, None, "the user's own limit is theirs: the pace never shows up as it");
    assert_eq!(card.status, DownloadStatus::Downloading);

    // Taken away: full speed at once.
    let t = Instant::now();
    let cleared = m.set_finish_by(SetFinishBy { id: d.id, at: None }).await.unwrap();
    assert!(cleared.finish_by.is_none());
    let done = wait_status(&m, d.id, DownloadStatus::Completed).await;
    assert!(t.elapsed() < Duration::from_secs(5), "not let go: {:?}", t.elapsed());
    assert!(done.finish_by.is_none(), "a finished download shows no time");
}

#[tokio::test]
async fn too_slow_for_the_time_means_full_speed_and_the_users_limit_still_holds() {
    let srv = serve(random_data(8 * MB, 42)).await;
    let e = env("behind");
    let m = manager(&e).await;
    // 8 MiB in two minutes needs ~70 KB/s; the user's own limit allows 32 KB/s: it is behind.
    let d = m.create_download(NewDownload { speed_limit: Some(32 * 1024), ..new_dl(&srv, "/b.bin") }).await.unwrap();
    wait_status(&m, d.id, DownloadStatus::Downloading).await;
    m.set_finish_by(SetFinishBy { id: d.id, at: Some(now() + 120) }).await.unwrap();
    let f = wait_state(&m, d.id, PaceState::Behind).await;
    assert_eq!(f.pace_bps, None, "behind: nothing held back by the app");
    assert!(f.need_bps.unwrap() > 32 * 1024);
    let card = m.get_download(d.id).await.unwrap();
    assert_eq!(card.speed_limit, Some(32 * 1024), "the user's limit is never changed by the app");
    // At so low a limit, its burst (32 KiB, a whole second's worth) shows in any window: measured over four.
    let speed = measured(&m, d.id, 4.0).await;
    assert!(speed < 32.0 * 1024.0 * 1.6, "and it still applies: {speed}");
    m.cancel_download(d.id).await.unwrap();
}

#[tokio::test]
async fn the_time_is_checked_kept_across_a_restart_and_forgotten_with_the_download() {
    let srv = serve(random_data(4 * MB, 43)).await;
    let e = env("keep");
    let at = now() + 7200;
    let id = {
        let m = manager(&e).await;
        let d = m.create_download(NewDownload { speed_limit: Some(32 * 1024), ..new_dl(&srv, "/c.bin") }).await.unwrap();
        wait_status(&m, d.id, DownloadStatus::Downloading).await;
        for bad in [now() - 10, now() + 10, now() + 31 * 24 * 3600] {
            let r = m.set_finish_by(SetFinishBy { id: d.id, at: Some(bad) }).await;
            assert!(matches!(r, Err(ManagerError::InvalidInput(_))), "{bad}: {r:?}");
        }
        assert!(m.get_download(d.id).await.unwrap().finish_by.is_none(), "a refused time changes nothing");
        assert!(matches!(m.set_finish_by(SetFinishBy { id: 9999, at: Some(at) }).await, Err(ManagerError::NotFound(9999))));
        m.set_finish_by(SetFinishBy { id: d.id, at: Some(at) }).await.unwrap();
        m.pause_download(d.id).await.unwrap();
        let paused = m.get_download(d.id).await.unwrap().finish_by.unwrap();
        assert_eq!((paused.at, paused.state, paused.pace_bps), (at, PaceState::Waiting, None));
        assert!(paused.need_bps.is_some_and(|n| n > 0), "what it needs from now on");
        m.shutdown().await;
        d.id
    };
    let m = manager(&e).await;
    let kept = m.get_download(id).await.unwrap();
    assert_eq!(kept.finish_by.map(|f| f.at), Some(at), "kept across a restart");
    m.delete_download(id, false).await.unwrap();
    // A finished download cannot be given a time.
    let done = m.create_download(new_dl(&srv, "/d.bin")).await.unwrap();
    wait_status(&m, done.id, DownloadStatus::Completed).await;
    assert!(matches!(m.set_finish_by(SetFinishBy { id: done.id, at: Some(at) }).await, Err(ManagerError::InvalidState { .. })));
    m.shutdown().await;
    let m = manager(&e).await;
    // The removed download's time is gone: a new download given that same number would not inherit it.
    assert!(m.list_downloads(Default::default()).await.unwrap().iter().all(|d| d.finish_by.is_none()));
}
