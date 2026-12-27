use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU16, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{StreamExt, TryStreamExt};
use http_client::{parse_url, ClientConfig, HttpClient, HttpError, RequestExtras, ResourceInfo, Response};
use tokio::io::AsyncWriteExt;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::adaptive::{AdaptiveConfig, AdaptiveController, AdaptiveGate, GatePermit, Sample};
use crate::disk::{self, PumpParams};
use crate::error::{DownloadError, Result};
use crate::filename::{choose_filename, sanitize_filename, web_page_instead_of_file};
use crate::integrity::{self, Checksum, PublisherLookup};
use crate::limiter::{RateLimits, Throttle, TokenBucket};
use crate::planner;
use crate::retry::{self, RetryPolicy};
use crate::scheduler::{Priority, SlotScheduler};
use crate::segment::{Segment, SegmentStatus};
use crate::store::{DownloadRecord, DownloadStatus, DownloadStore};

#[derive(Debug, Clone)]
pub struct DownloadConfig {
    /// Upper bound on parallel connections (the planner may use fewer).
    pub max_connections: usize,
    /// Per-worker write buffer. RAM ~= workers * buffer_size * (channel_capacity + 2).
    pub buffer_size: usize,
    pub channel_capacity: usize,
    /// Never create segments smaller than this.
    pub min_segment_size: u64,
    pub retry: RetryPolicy,
    /// How often progress is fsynced and committed to the state store.
    pub checkpoint_interval: Duration,
    /// Adaptive connection count. When disabled, the size-based default is used from the start.
    pub adaptive: AdaptiveConfig,
    /// When set, every file this engine creates or renames must really lie inside this folder
    /// (symbolic links and junctions resolved). Checked again right before each write, so a folder
    /// swapped for a link after the download was queued cannot redirect it.
    pub sandbox_root: Option<PathBuf>,
    /// Flag every finished file as downloaded from the internet (Windows Zone.Identifier, macOS
    /// quarantine) so the OS warns before it is run.
    pub mark_of_the_web: bool,
}

impl Default for DownloadConfig {
    fn default() -> Self {
        Self {
            max_connections: crate::planner::MAX_CONNECTIONS,
            buffer_size: 64 * 1024,
            channel_capacity: 2,
            min_segment_size: 256 * 1024,
            retry: RetryPolicy::default(),
            checkpoint_interval: Duration::from_millis(500),
            adaptive: AdaptiveConfig::default(),
            sandbox_root: None,
            mark_of_the_web: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DownloadRequest {
    pub url: String,
    pub dest_dir: PathBuf,
    /// Overrides the server-provided name (still sanitized).
    pub filename: Option<String>,
    pub overwrite: bool,
    /// Must come from a source more trusted than the file's server (see `integrity`).
    pub expected_checksum: Option<Checksum>,
    /// Resume a stored download (requires a store). `url`/`dest_dir` come from the stored record.
    pub resume_id: Option<i64>,
    /// Which downloads get run slots first (needs a scheduler).
    pub priority: Priority,
    /// Optional category whose shared bandwidth limit applies (see `RateLimits`).
    pub category: Option<String>,
    /// Per-download speed limit in bytes/s. Can be changed later through `DownloadControl`.
    pub speed_limit: Option<u64>,
}

impl DownloadRequest {
    pub fn new(url: impl Into<String>, dest_dir: impl Into<PathBuf>) -> Self {
        Self {
            url: url.into(),
            dest_dir: dest_dir.into(),
            filename: None,
            overwrite: false,
            expected_checksum: None,
            resume_id: None,
            priority: Priority::Normal,
            category: None,
            speed_limit: None,
        }
    }

    pub fn resume(id: i64) -> Self {
        Self { resume_id: Some(id), ..Self::new("", "") }
    }
}

#[derive(Debug, Clone)]
pub struct DownloadOutcome {
    pub id: Option<i64>,
    pub path: PathBuf,
    pub size: u64,
    /// Most connections that were in use at the same time.
    pub connections: usize,
    pub parallel: bool,
    /// Continued from saved segments (false = started fresh, including a restart after the remote changed).
    pub resumed: bool,
    pub checksum_verified: bool,
    /// Verified with the publisher's checksum: the list's name (`SHA256SUMS`).
    pub publisher_list: Option<String>,
    /// Copied from this computer at home instead of the internet (Settings > Home network).
    pub from_computer: Option<String>,
    pub info: ResourceInfo,
}

#[derive(Debug, Clone)]
pub struct ProgressSnapshot {
    pub total: Option<u64>,
    pub downloaded: u64,
    pub segments: Vec<Segment>,
}

/// Something worth telling about a run, for the download's diagnostics (the manager turns it into text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunEventKind {
    /// The server check succeeded.
    ServerAnswered { status: u16, size: Option<u64>, ranges: bool },
    /// A request failed and will be tried again. `part`: the segment, `None` for the server check or a
    /// single-connection transfer.
    Retrying { part: Option<usize>, attempt: u32, error: String, delay: Duration },
    /// The server answered 429 / 503: fewer connections from now on.
    Throttled { connections: usize },
    /// Continuing a saved transfer from this many bytes.
    Resuming { from: u64 },
    /// The saved transfer could not be continued (the file changed, the partial file is missing...).
    StartingOver { reason: String },
    /// A new transfer: over several connections, or one.
    Planned { parallel: bool, parts: usize },
    /// The name was taken while downloading; saved under this one instead.
    Renamed { to: String },
    /// The server did not answer the quick check: it is preparing the file. Waiting for it (one request).
    WaitingForServer,
    /// The `.part` file changed since its segment hashes were saved (a crash after more writes, an outside change):
    /// its completed segments were hashed again before being trusted. `invalid` ones were emptied and are
    /// downloaded again; `unhashed` ones (saved by an older version) could not be checked.
    Reverified { checked: usize, invalid: usize, unhashed: usize, invalid_bytes: u64 },
    /// The file is being checked against a checksum: the publisher's (`publisher`: the list's name) or the user's.
    Verifying { publisher: Option<String> },
    /// The file matched that checksum.
    Verified { publisher: Option<String> },
    /// Another computer at home has this very file (Settings > Home network): copied from it instead of the internet.
    FromNetwork { computer: String },
    /// The copy from that computer matched the internet's file at `samples` places: kept.
    NetworkCopyChecked { computer: String, samples: usize },
    /// The copy from that computer could not be used (it stopped, or differs from the internet's file): thrown away,
    /// the file comes from the internet instead.
    NetworkCopyRefused { computer: String, reason: String },
}

#[derive(Debug, Clone)]
pub struct RunEvent {
    pub at: std::time::SystemTime,
    pub kind: RunEventKind,
}

/// Events kept per run; a flood of retries keeps only the newest.
/// How long one comparison of saved bytes may take (64 KiB; a server that does not answer in time is retried).
const SAMPLE_TIMEOUT: Duration = Duration::from_secs(30);

const MAX_RUN_EVENTS: usize = 40;

/// Over several networks, a request lasts about this long (see [`spread_request_size`]).
const SPREAD_REQUEST_SECS: f64 = 4.0;
const SPREAD_REQUEST_FIRST: u64 = 1024 * 1024;
const SPREAD_REQUEST_MIN: u64 = 512 * 1024;
const SPREAD_REQUEST_MAX: u64 = 16 * 1024 * 1024;

/// The size of a part's next request over several networks: `SPREAD_REQUEST_SECS` at `rate` (bytes/s), between 512 KiB
/// and 16 MiB.
fn spread_request_size(rate: f64) -> u64 {
    ((rate * SPREAD_REQUEST_SECS) as u64).clamp(SPREAD_REQUEST_MIN, SPREAD_REQUEST_MAX)
}

struct ProgressInner {
    id: AtomicI64,    // 0 = not stored
    key: AtomicU64,   // scheduler queue key, 0 = none
    total: AtomicU64, // 0 = unknown
    downloaded: AtomicU64,
    /// Every byte written this run (never decreases, unlike `downloaded` which restarts can reduce).
    received: AtomicU64,
    latency_ns: AtomicU64,
    latency_n: AtomicU64,
    segments: Mutex<Vec<Segment>>,
    // ---- diagnostics of this run
    /// Last HTTP status a server answered (0 = none yet).
    http_status: AtomicU16,
    /// Retries of the server check (segment retries are counted on the segments).
    probe_retries: AtomicU32,
    /// Segment retries already counted when this run started (saved by an earlier run).
    retry_baseline: AtomicU32,
    peak_connections: AtomicUsize,
    /// When bytes started to be transferred.
    transfer_started: Mutex<Option<Instant>>,
    events: Mutex<std::collections::VecDeque<RunEvent>>,
    /// Segment restarts this run (see `RunningHashes`).
    resets: AtomicU64,
    /// Hashes of the segments being downloaded, continued at each checkpoint (`verify::hash_progressive`).
    running: Mutex<crate::verify::RunningHashes>,
    /// Bytes received through each network, when requests are spread over several (`HttpClient::set_routes`).
    networks: Mutex<Vec<(String, u64)>>,
    /// Retries after one of several networks lost a transfer (counted in the segments' retries too).
    network_switches: AtomicU32,
    /// The computer at home the bytes come from right now (Settings > Home network), `None`: the internet.
    from_computer: Mutex<Option<String>>,
    /// `received` when a copy from another computer began (`u64::MAX`: none now), and the bytes of the ones that ended:
    /// not internet usage.
    local_base: AtomicU64,
    local_done: AtomicU64,
}

/// Cheap, cloneable, lock-light view of a running download.
#[derive(Clone)]
pub struct ProgressHandle(Arc<ProgressInner>);

impl Default for ProgressHandle {
    fn default() -> Self {
        Self(Arc::new(ProgressInner {
            id: AtomicI64::new(0),
            key: AtomicU64::new(0),
            total: AtomicU64::new(0),
            downloaded: AtomicU64::new(0),
            received: AtomicU64::new(0),
            latency_ns: AtomicU64::new(0),
            latency_n: AtomicU64::new(0),
            segments: Mutex::new(Vec::new()),
            http_status: AtomicU16::new(0),
            probe_retries: AtomicU32::new(0),
            retry_baseline: AtomicU32::new(0),
            peak_connections: AtomicUsize::new(0),
            transfer_started: Mutex::new(None),
            events: Mutex::new(std::collections::VecDeque::new()),
            resets: AtomicU64::new(0),
            running: Mutex::new(Default::default()),
            networks: Mutex::new(Vec::new()),
            network_switches: AtomicU32::new(0),
            from_computer: Mutex::new(None),
            local_base: AtomicU64::new(u64::MAX),
            local_done: AtomicU64::new(0),
        }))
    }
}

impl ProgressHandle {
    pub fn new() -> Self {
        Self::default()
    }

    /// Store id of the download once it has been saved.
    pub fn download_id(&self) -> Option<i64> {
        Some(self.0.id.load(Ordering::Relaxed)).filter(|&i| i != 0)
    }

    /// Key under which this download waits in the [`SlotScheduler`]; use it with
    /// `SlotScheduler::set_priority` to re-prioritise a queued download.
    pub fn queue_key(&self) -> Option<u64> {
        Some(self.0.key.load(Ordering::Relaxed)).filter(|&k| k != 0)
    }

    pub fn snapshot(&self) -> ProgressSnapshot {
        let t = self.0.total.load(Ordering::Relaxed);
        ProgressSnapshot {
            total: (t > 0).then_some(t),
            downloaded: self.0.downloaded.load(Ordering::Relaxed),
            segments: self.0.segments.lock().unwrap().clone(),
        }
    }

    /// Bytes of the file written so far (what `snapshot().downloaded` says, without copying the segment list).
    pub fn downloaded(&self) -> u64 {
        self.0.downloaded.load(Ordering::Relaxed)
    }

    /// Bytes actually received from the network during this run (monotonic).
    pub fn received(&self) -> u64 {
        self.0.received.load(Ordering::Relaxed)
    }

    /// The last HTTP status a server answered during this run.
    pub fn http_status(&self) -> Option<u16> {
        Some(self.0.http_status.load(Ordering::Relaxed)).filter(|&s| s != 0)
    }

    /// Automatic retries during this run (server checks and connections).
    pub fn retries(&self) -> u32 {
        let segments = self.total_retries().saturating_sub(self.0.retry_baseline.load(Ordering::Relaxed));
        segments.saturating_add(self.0.probe_retries.load(Ordering::Relaxed))
    }

    /// Most connections that were open at the same time during this run.
    pub fn peak_connections(&self) -> usize {
        self.0.peak_connections.load(Ordering::Relaxed)
    }

    /// Bytes received through each network during this run, when requests were spread over several (else empty).
    /// The computer at home the bytes come from right now (`None`: the internet). Its bytes are not internet usage.
    pub fn from_computer(&self) -> Option<String> {
        self.0.from_computer.lock().unwrap().clone()
    }

    fn set_from_computer(&self, name: Option<String>) {
        let now = self.received();
        let mut from = self.0.from_computer.lock().unwrap();
        let base = self.0.local_base.swap(if name.is_some() { now } else { u64::MAX }, Ordering::Relaxed);
        if base != u64::MAX {
            self.0.local_done.fetch_add(now.saturating_sub(base), Ordering::Relaxed);
        }
        *from = name;
    }

    /// [`received`](Self::received) without what came from other computers at home: the internet's bytes.
    pub fn internet_received(&self) -> u64 {
        let _from = self.0.from_computer.lock().unwrap(); // the two counters change together under it
        let now = self.received();
        let base = self.0.local_base.load(Ordering::Relaxed);
        let live = if base == u64::MAX { 0 } else { now.saturating_sub(base) };
        now.saturating_sub(self.0.local_done.load(Ordering::Relaxed)).saturating_sub(live)
    }

    pub fn networks(&self) -> Vec<(String, u64)> {
        self.0.networks.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn add_network_bytes(&self, network: &str, n: u64) {
        let mut nets = self.0.networks.lock().unwrap_or_else(|p| p.into_inner());
        match nets.iter_mut().find(|(name, _)| name == network) {
            Some((_, b)) => *b = b.saturating_add(n),
            None => nets.push((network.to_string(), n)),
        }
    }

    /// When bytes started to be transferred in this run (`None`: not yet).
    pub fn transfer_started(&self) -> Option<Instant> {
        *self.0.transfer_started.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// What happened during this run so far (the newest [`MAX_RUN_EVENTS`]).
    pub fn events(&self) -> Vec<RunEvent> {
        self.0.events.lock().unwrap_or_else(|p| p.into_inner()).iter().cloned().collect()
    }

    fn note_status(&self, status: u16) {
        self.0.http_status.store(status, Ordering::Relaxed);
    }

    fn note_peak(&self, n: usize) {
        self.0.peak_connections.fetch_max(n, Ordering::Relaxed);
    }

    fn note(&self, kind: RunEventKind) {
        let mut ev = self.0.events.lock().unwrap_or_else(|p| p.into_inner());
        if ev.len() >= MAX_RUN_EVENTS {
            // A flood of retries drops the oldest retry, never the run's milestones (resume, start over, re-checks).
            match ev.iter().position(|e| matches!(e.kind, RunEventKind::Retrying { .. } | RunEventKind::Throttled { .. })) {
                Some(i) => drop(ev.remove(i)),
                None => drop(ev.pop_front()),
            }
        }
        ev.push_back(RunEvent { at: std::time::SystemTime::now(), kind });
    }

    /// A request failed and is retried: count it, keep the status, tell the timeline.
    fn note_retry(&self, part: Option<usize>, attempt: u32, e: &DownloadError, delay: Duration) {
        if let Some(s) = e.http_status() {
            self.note_status(s);
        }
        self.note(RunEventKind::Retrying { part, attempt, error: e.to_string(), delay });
    }

    fn set_id(&self, id: i64) {
        self.0.id.store(id, Ordering::Relaxed);
    }

    fn set_key(&self, key: u64) {
        self.0.key.store(key, Ordering::Relaxed);
    }

    fn init(&self, total: Option<u64>, segments: Vec<Segment>) {
        self.0.total.store(total.unwrap_or(0), Ordering::Relaxed);
        self.0.downloaded.store(segments.iter().map(|s| s.downloaded).sum(), Ordering::Relaxed);
        self.0.retry_baseline.store(segments.iter().map(|s| s.retry_count).sum(), Ordering::Relaxed);
        *self.0.segments.lock().unwrap() = segments;
        // A new plan: no running hash carries over (a segment is hashed from its first byte at the next checkpoint).
        *self.0.running.lock().unwrap_or_else(|p| p.into_inner()) = Default::default();
        *self.0.transfer_started.lock().unwrap_or_else(|p| p.into_inner()) = Some(Instant::now());
    }

    fn downloaded_now(&self) -> u64 {
        self.0.downloaded.load(Ordering::Relaxed)
    }

    fn total_retries(&self) -> u32 {
        self.0.segments.lock().unwrap().iter().map(|s| s.retry_count).sum()
    }

    /// Retries that tell about the server or the connection count: not the ones after a transfer through one of
    /// several networks was lost (that network rests, the part moves to another one; the server is fine).
    fn server_retries(&self) -> u32 {
        self.total_retries().saturating_sub(self.0.network_switches.load(Ordering::Relaxed))
    }

    /// A retry because one of several networks lost its transfer (see [`server_retries`](Self::server_retries)).
    fn note_retry_kind(&self, e: &DownloadError) {
        if matches!(e, DownloadError::Http(HttpError::NetworkLost | HttpError::Quiet)) {
            self.0.network_switches.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Time-to-first-byte of a request (server response time).
    fn record_latency(&self, d: Duration) {
        self.0.latency_ns.fetch_add(d.as_nanos().min(u64::MAX as u128) as u64, Ordering::Relaxed);
        self.0.latency_n.fetch_add(1, Ordering::Relaxed);
    }

    /// Mean latency since the previous call.
    fn take_latency(&self) -> Option<Duration> {
        let n = self.0.latency_n.swap(0, Ordering::Relaxed);
        let sum = self.0.latency_ns.swap(0, Ordering::Relaxed);
        (n > 0).then(|| Duration::from_nanos(sum / n))
    }

    fn segment(&self, idx: usize) -> Option<Segment> {
        self.0.segments.lock().unwrap().get(idx).cloned()
    }

    fn add(&self, idx: usize, n: u64) {
        self.0.downloaded.fetch_add(n, Ordering::Relaxed);
        self.0.received.fetch_add(n, Ordering::Relaxed);
        if let Some(s) = self.0.segments.lock().unwrap().get_mut(idx) {
            s.downloaded += n;
        }
    }

    /// Forget a segment's progress (used when a non-resumable transfer restarts).
    fn reset_segment(&self, idx: usize) {
        self.0.resets.fetch_add(1, Ordering::SeqCst);
        if let Some(s) = self.0.segments.lock().unwrap().get_mut(idx) {
            self.0.downloaded.fetch_sub(s.downloaded, Ordering::Relaxed);
            s.downloaded = 0;
        }
    }

    fn set_status(&self, idx: usize, st: SegmentStatus) {
        if let Some(s) = self.0.segments.lock().unwrap().get_mut(idx) {
            s.status = st;
        }
    }

    fn bump_retry(&self, idx: usize) {
        if let Some(s) = self.0.segments.lock().unwrap().get_mut(idx) {
            s.retry_count += 1;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// Keep the `.part` file and saved state; the download can be resumed.
    Pause,
    /// Throw the partial data away; the download can not be resumed.
    Cancel,
}

/// Handle to control a running download.
///
/// * [`pause`](Self::pause): `download()` returns `Err(Paused)`, progress is kept, resume later.
/// * [`cancel`](Self::cancel): `download()` returns `Err(Cancelled)`, the `.part` file is deleted and
///   the record is marked `Cancelled`. Cancel wins if both are requested.
/// * [`set_speed_limit`](Self::set_speed_limit): change this download's bandwidth cap while it runs.
#[derive(Clone)]
pub struct DownloadControl {
    stop: CancellationToken,
    reason: Arc<AtomicU8>, // 0 none, 1 pause, 2 cancel
    limiter: Arc<TokenBucket>,
    /// "Finish by" (the app's deadline pacing): a second cap of its own, never saved with the record, so the user's
    /// own limit stays what they set. Unlimited unless a deadline leaves time to spare.
    pace: Arc<TokenBucket>,
    /// Priority changed while running ([`NO_PRIORITY`] = untouched). The engine folds it into every
    /// checkpoint, so its own copy of the record can't overwrite a change made from outside.
    priority: Arc<AtomicU8>,
    /// Preview mode: fetch the start and the very end first (players need both), then in order.
    preview: Arc<std::sync::atomic::AtomicBool>,
    /// The publisher's checksum, looked up while the file downloads (see [`set_publisher`](Self::set_publisher)).
    publisher: Arc<Mutex<Option<tokio::sync::watch::Receiver<PublisherLookup>>>>,
    /// Asks the other computers at home for this very file before the internet (see [`LocalFinder`]).
    local: Arc<Mutex<Option<LocalFinder>>>,
}

/// What a new download asks the other computers at home for: the link, and what the internet's server says the file
/// is now (its size and version tag). Only a copy of that very version answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalQuery {
    pub url: String,
    pub size: u64,
    /// The server's strong `ETag`, else its `Last-Modified`.
    pub validator: String,
    /// Where the link led, when it redirected: a file a browser saved knows it by this address.
    pub final_url: Option<String>,
}

/// A computer at home that has the file: where to fetch it (ranged requests, like a server), with a client of its
/// own (no proxy, no cookies, no passwords: nothing of the internet's requests goes there).
#[derive(Clone)]
pub struct LocalSource {
    pub url: Url,
    pub client: HttpClient,
    /// Its name, shown to the user.
    pub computer: String,
}

/// Looks for the file on the other computers at home (`None`: nobody has it, or it is turned off). Bounded in time by
/// whoever supplies it: the download waits for the answer.
pub type LocalFinder = Arc<dyn Fn(LocalQuery) -> futures_util::future::BoxFuture<'static, Option<LocalSource>> + Send + Sync>;

/// Places of a copy from another computer compared with the internet's file before it is kept (plus its first and
/// last bytes), and how much at each.
const NETWORK_SAMPLES: usize = 16;
const NETWORK_SAMPLE_LEN: u64 = 16 * 1024;

const NO_PRIORITY: u8 = u8::MAX;

/// How long a finished transfer waits for the publisher's checksum still being looked up (the lookup itself is
/// bounded by the caller; this only guards against one that never answers).
pub const PUBLISHER_WAIT: Duration = Duration::from_secs(20);

/// The publisher's checksum for this run, once its lookup answered: `Err` when the download was paused or cancelled
/// meanwhile.
async fn publisher_checksum(control: &DownloadControl, cancel: &CancellationToken) -> std::result::Result<Option<(Checksum, String)>, ()> {
    let Some(mut rx) = control.publisher() else { return Ok(None) };
    let answer = async {
        match tokio::time::timeout(PUBLISHER_WAIT, rx.wait_for(|l| *l != PublisherLookup::Looking)).await {
            Ok(Ok(l)) => match &*l {
                PublisherLookup::Found { checksum, list } => Some((checksum.clone(), list.clone())),
                _ => None,
            },
            _ => None,
        }
    };
    tokio::select! {
        _ = cancel.cancelled() => Err(()),
        found = answer => Ok(found),
    }
}

impl Default for DownloadControl {
    fn default() -> Self {
        Self {
            stop: CancellationToken::new(),
            reason: Arc::new(AtomicU8::new(0)),
            limiter: TokenBucket::new(None),
            pace: TokenBucket::new(None),
            priority: Arc::new(AtomicU8::new(NO_PRIORITY)),
            preview: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            publisher: Arc::new(Mutex::new(None)),
            local: Arc::new(Mutex::new(None)),
        }
    }
}

impl DownloadControl {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn pause(&self) {
        let _ = self.reason.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst);
        self.stop.cancel();
    }

    pub fn cancel(&self) {
        self.reason.store(2, Ordering::SeqCst);
        self.stop.cancel();
    }

    pub fn stop_reason(&self) -> Option<StopReason> {
        match self.reason.load(Ordering::SeqCst) {
            1 => Some(StopReason::Pause),
            2 => Some(StopReason::Cancel),
            _ => None,
        }
    }

    /// Cap this download's speed in bytes/s (`None` = unlimited). Applies immediately.
    pub fn set_speed_limit(&self, bytes_per_sec: Option<u64>) {
        self.limiter.set_rate(bytes_per_sec);
    }

    pub fn speed_limit(&self) -> Option<u64> {
        self.limiter.rate()
    }

    /// The deadline pace ("Finish by"), in bytes/s (`None` = none). Applies immediately, on top of
    /// [`set_speed_limit`](Self::set_speed_limit), and is never saved with the record.
    pub fn set_pace(&self, bytes_per_sec: Option<u64>) {
        if self.pace.rate() != bytes_per_sec {
            self.pace.set_rate(bytes_per_sec);
        }
    }

    pub fn pace(&self) -> Option<u64> {
        self.pace.rate()
    }

    /// Ask for preview order (see [`planner::preview_order`]); read when the transfer is planned or resumed.
    pub fn set_preview(&self, on: bool) {
        self.preview.store(on, Ordering::Relaxed);
    }

    pub fn preview(&self) -> bool {
        self.preview.load(Ordering::Relaxed)
    }

    /// The publisher's checksum is being looked up (by the caller, while the file downloads): before finishing a
    /// download that has no checksum of its own, the engine waits for the answer (at most [`PUBLISHER_WAIT`]) and
    /// checks the file against what was found.
    pub fn set_publisher(&self, lookup: tokio::sync::watch::Receiver<PublisherLookup>) {
        *self.publisher.lock().unwrap() = Some(lookup);
    }

    fn publisher(&self) -> Option<tokio::sync::watch::Receiver<PublisherLookup>> {
        self.publisher.lock().unwrap().clone()
    }

    /// Before a new transfer, ask the other computers at home for the file (see [`LocalFinder`]).
    pub fn set_local_finder(&self, finder: LocalFinder) {
        *self.local.lock().unwrap() = Some(finder);
    }

    fn local_finder(&self) -> Option<LocalFinder> {
        self.local.lock().unwrap().clone()
    }

    /// Record a priority change for a running download so checkpoints keep it.
    pub fn set_priority(&self, p: Priority) {
        self.priority.store(p.as_i64() as u8, Ordering::Relaxed);
    }

    /// The priority set through [`set_priority`](Self::set_priority), if any.
    pub fn priority(&self) -> Option<Priority> {
        match self.priority.load(Ordering::Relaxed) {
            NO_PRIORITY => None,
            v => Some(Priority::from_i64(v as i64)),
        }
    }

    /// Copy values that may change while running (priority, speed limit) into `rec`.
    fn sync_into(&self, rec: &mut DownloadRecord) {
        if let Some(p) = self.priority() {
            rec.priority = p;
        }
        rec.speed_limit = self.speed_limit();
    }

    fn token(&self) -> &CancellationToken {
        &self.stop
    }
}

/// Aborts the wrapped task when dropped (used for the adaptive controller).
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Periodic checkpoint task. `finish()` stops it gracefully (letting an in-flight save land before
/// the final state is written); dropping it without `finish()` aborts it, so an aborted download
/// never leaves a checkpointer behind.
struct Checkpointer {
    stop: CancellationToken,
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl Checkpointer {
    async fn finish(mut self) {
        self.stop.cancel();
        if let Some(h) = self.handle.take() {
            let _ = h.await;
        }
    }
}

impl Drop for Checkpointer {
    fn drop(&mut self) {
        if let Some(h) = &self.handle {
            h.abort();
        }
    }
}

/// Decides which folder a file goes into once its final name (and type) is known: the manager uses it
/// to sort downloads into Video / Audio / Documents / ... . `base` is the folder the download was queued
/// for; the answer must be `base` itself or a folder below it.
pub trait Placement: Send + Sync {
    /// `id`: the download's number in the list (`None` for one that is not in it).
    fn folder_for(&self, id: Option<i64>, base: &Path, filename: &str, content_type: Option<&str>) -> PathBuf;
}

#[derive(Clone)]
pub struct Downloader {
    /// Shared by every clone; replaced as a whole when the network settings change (proxy, user agent).
    /// Transfers already running keep the client they started with.
    client: Arc<std::sync::RwLock<HttpClient>>,
    cfg: DownloadConfig,
    /// Live copy of `cfg.max_connections`: transfers planned afterwards start with it, and running ones follow it
    /// (their sampler reads it every tick: fewer connections at once, or room to probe for more).
    max_connections: Arc<AtomicUsize>,
    store: Option<Arc<dyn DownloadStore>>,
    limits: Arc<RateLimits>,
    scheduler: Option<Arc<SlotScheduler>>,
    /// The folders downloads may be written under (shared with the manager; changes apply at once).
    sandbox: Option<Arc<path_safety::AllowedRoots>>,
    placement: Option<Arc<dyn Placement>>,
    /// Files being written by downloads of this downloader (see [`Downloader::claim_name`]).
    claims: Arc<Mutex<std::collections::HashSet<String>>>,
}

/// A file name reserved by a running download; released when the download task ends.
struct NameClaim {
    claims: Arc<Mutex<std::collections::HashSet<String>>>,
    key: String,
}

impl Drop for NameClaim {
    fn drop(&mut self) {
        self.claims.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.key);
    }
}

fn claim_key(p: &Path) -> String {
    let s = p.to_string_lossy().into_owned();
    // Windows and macOS file systems ignore case: `A.zip` and `a.zip` are the same file.
    if cfg!(any(windows, target_os = "macos")) {
        s.to_lowercase()
    } else {
        s
    }
}

/// `report.pdf` -> `report (n).pdf`; a name without an extension gets ` (n)` at the end.
pub fn numbered_name(name: &str, n: u32) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => format!("{stem} ({n}).{ext}"),
        _ => format!("{name} ({n})"),
    }
}

impl Downloader {
    pub fn new(client_cfg: &ClientConfig, cfg: DownloadConfig) -> Result<Self> {
        Ok(Self {
            client: Arc::new(std::sync::RwLock::new(HttpClient::new(client_cfg)?)),
            max_connections: Arc::new(AtomicUsize::new(cfg.max_connections)),
            cfg,
            store: None,
            limits: RateLimits::new(),
            scheduler: None,
            sandbox: None,
            placement: None,
            claims: Arc::default(),
        })
    }

    /// `name` in `dir`, or `name (1)`, `name (2)`...: the first one that no file, no other download (running, or
    /// paused / queued in the store) uses, reserved for the caller until the returned claim is dropped. So a
    /// second download of `setup.exe` becomes `setup (1).exe`, and two downloads of the same name running at
    /// once never share a partial file or overwrite each other. A partial file no download owns (left by a
    /// crash before its record was saved) does not take the name: it is simply started over.
    fn claim_name(&self, dir: &Path, name: &str, me: Option<i64>) -> Result<(PathBuf, String, NameClaim)> {
        let taken = |p: &Path| std::fs::symlink_metadata(p).is_ok();
        for n in 0..10_000u32 {
            let candidate = if n == 0 { name.to_string() } else { numbered_name(name, n) };
            let path = dir.join(&candidate);
            let key = claim_key(&path);
            let mut claims = self.claims.lock().unwrap_or_else(|p| p.into_inner());
            if claims.contains(&key) || taken(&path) {
                continue;
            }
            let owned_elsewhere = match &self.store {
                Some(store) => store.destination_in_use(&path, me)?,
                // Without a store, a partial file may belong to another downloader: never touch it.
                None => taken(&part_path(&path)),
            };
            if owned_elsewhere {
                continue;
            }
            claims.insert(key.clone());
            return Ok((path, candidate, NameClaim { claims: self.claims.clone(), key }));
        }
        Err(DownloadError::FileExists(dir.join(name).display().to_string()))
    }

    /// Reserve the name a stored download already has (so a new download cannot take it while this one's
    /// partial file is briefly absent, e.g. when it restarts from scratch).
    fn claim_existing(&self, path: &Path) -> NameClaim {
        let key = claim_key(path);
        self.claims.lock().unwrap_or_else(|p| p.into_inner()).insert(key.clone());
        NameClaim { claims: self.claims.clone(), key }
    }

    /// Persist progress to `store`, enabling pause/resume and crash recovery.
    pub fn with_store(mut self, store: Arc<dyn DownloadStore>) -> Self {
        self.store = Some(store);
        self
    }

    /// Share bandwidth limits (global + categories) between several downloaders.
    pub fn with_limits(mut self, limits: Arc<RateLimits>) -> Self {
        self.limits = limits;
        self
    }

    /// Only write under these folders (checked again right before every write). Replaces
    /// `DownloadConfig::sandbox_root` and can change while downloads run.
    pub fn with_sandbox(mut self, roots: Arc<path_safety::AllowedRoots>) -> Self {
        self.sandbox = Some(roots);
        self
    }

    /// Let `placement` choose the sub-folder of each new file (sorting by type).
    pub fn with_placement(mut self, placement: Arc<dyn Placement>) -> Self {
        self.placement = Some(placement);
        self
    }

    /// Use `client` for every request from now on (new network settings). Downloads already
    /// transferring finish with the client they started with; the next start / resume uses this one.
    pub fn set_client(&self, client: HttpClient) {
        // The networks requests are spread over stay the same (built again with the new settings).
        client.set_routes(&self.client().route_specs());
        *self.client.write().unwrap_or_else(|p| p.into_inner()) = client;
    }

    /// Spread ranged requests over these networks (see `HttpClient::set_routes`); the names of the unusable ones.
    pub fn set_routes(&self, specs: &[http_client::RouteSpec]) -> Vec<String> {
        self.client().set_routes(specs)
    }

    /// The networks given to [`set_routes`](Self::set_routes).
    pub fn route_specs(&self) -> Vec<http_client::RouteSpec> {
        self.client().route_specs()
    }

    /// The networks requests are spread over, and what each is doing.
    pub fn routes(&self) -> Vec<http_client::LaneStatus> {
        self.client().routes()
    }

    fn client(&self) -> HttpClient {
        self.client.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn place(&self, id: Option<i64>, base: &Path, name: &str, content_type: Option<&str>) -> PathBuf {
        match &self.placement {
            Some(p) => p.folder_for(id, base, name, content_type),
            None => base.to_path_buf(),
        }
    }

    /// Limit how many downloads run at once, granting slots by priority.
    pub fn with_scheduler(mut self, scheduler: Arc<SlotScheduler>) -> Self {
        self.scheduler = Some(scheduler);
        self
    }

    /// Change the per-download connection ceiling. Transfers already running keep the ceiling they
    /// started with; new and resumed transfers use the new value.
    pub fn set_max_connections(&self, n: usize) {
        self.max_connections.store(n.max(1), Ordering::Relaxed);
    }

    pub fn max_connections(&self) -> usize {
        self.max_connections.load(Ordering::Relaxed)
    }

    /// `(start, ceiling)` connections a parallel download of `size` bytes would get now: the same rule the
    /// download uses when it starts (the adaptive controller moves between the two while it runs).
    pub fn connection_plan(&self, size: u64) -> (usize, usize) {
        planner::connection_limits(size, self.max_connections(), self.cfg.min_segment_size)
    }

    pub fn limits(&self) -> &Arc<RateLimits> {
        &self.limits
    }

    pub fn scheduler(&self) -> Option<&Arc<SlotScheduler>> {
        self.scheduler.as_ref()
    }

    pub async fn probe(&self, url: &str) -> Result<ResourceInfo> {
        let url = parse_url(url)?;
        self.probe_with_retry(&url, &CancellationToken::new(), &RequestExtras::default(), None).await
    }

    /// One quick look at a URL with the browser's headers (no retries), to show the user what a
    /// download is before it starts. Same request the download itself would make first.
    pub async fn probe_quick(&self, url: &str, headers: &[(String, String)]) -> Result<ResourceInfo> {
        let url = parse_url(url)?;
        let extras = RequestExtras::from_pairs(headers);
        Ok(self.client().probe_with(&url, &extras).await?)
    }

    /// The bytes `start..start+len` of a URL, by one ranged request (no retries), checked like a segment's:
    /// a `206` whose `Content-Range` starts where asked. At most `len` bytes are read. For comparing a little of
    /// a partial file with what a new link sends, never for downloading.
    pub async fn sample_range(&self, url: &str, headers: &[(String, String)], start: u64, len: u64) -> Result<Vec<u8>> {
        let url = parse_url(url)?;
        self.sample_range_with(&url, &RequestExtras::from_pairs(headers), start, len).await
    }

    async fn sample_range_with(&self, url: &Url, extras: &RequestExtras, start: u64, len: u64) -> Result<Vec<u8>> {
        let end = start + len.max(1) - 1;
        let mut body = std::pin::pin!(self.client().get_range_with(url, start, end, None, extras).await?.into_stream());
        let mut out = Vec::with_capacity(len as usize);
        while (out.len() as u64) < len {
            match body.next().await {
                Some(chunk) => out.extend_from_slice(&chunk?),
                None => break,
            }
        }
        out.truncate(len as usize);
        Ok(out)
    }

    async fn probe_with_retry(
        &self,
        url: &Url,
        cancel: &CancellationToken,
        extras: &RequestExtras,
        progress: Option<&ProgressHandle>,
    ) -> Result<ResourceInfo> {
        let res = retry::with_retry(
            &self.cfg.retry,
            cancel,
            |n, e, d| {
                tracing::warn!(attempt = n, error = %e, ?d, "probe failed, retrying");
                if let Some(p) = progress {
                    p.0.probe_retries.fetch_add(1, Ordering::Relaxed);
                    p.note_retry(None, n, e, d);
                }
            },
            |_| async {
                let client = self.client();
                // A server that is slow to answer must not make Pause / Cancel wait for it.
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => Err(DownloadError::Cancelled),
                    r = client.probe_with(url, extras) => Ok(r?),
                }
            },
        )
        .await;
        if let Some(p) = progress {
            match &res {
                Ok(info) => {
                    p.note_status(info.status);
                    p.note(RunEventKind::ServerAnswered {
                        status: info.status,
                        size: info.content_length,
                        ranges: info.supports_parallel(),
                    });
                }
                Err(e) => {
                    if let Some(s) = e.http_status() {
                        p.note_status(s);
                    }
                }
            }
        }
        res
    }

    /// Cancel a download that is *not currently running* (paused, failed or interrupted): deletes
    /// its `.part` file and marks it `Cancelled`. For a running download use [`DownloadControl::cancel`].
    pub async fn cancel(&self, id: i64) -> Result<()> {
        let store = self.store.clone().ok_or_else(|| DownloadError::InvalidRequest("cancel by id requires a state store".into()))?;
        let mut rec = blocking({
            let store = store.clone();
            move || store.load(id)
        })
        .await?
        .ok_or_else(|| DownloadError::InvalidRequest(format!("unknown download id {id}")))?;
        if rec.status == DownloadStatus::Completed {
            return Err(DownloadError::InvalidRequest("download already completed".into()));
        }
        self.discard(&mut rec).await;
        Ok(())
    }

    /// Delete partial data and record the download as `Cancelled`.
    async fn discard(&self, rec: &mut DownloadRecord) {
        let _ = tokio::fs::remove_file(part_path(&rec.destination)).await;
        rec.status = DownloadStatus::Cancelled;
        rec.request_headers.clear(); // never keep a browser's cookies for a download that is over
        rec.downloaded = 0;
        rec.resumable = false;
        rec.last_error = None;
        for s in &mut rec.segments {
            s.downloaded = 0;
            s.status = SegmentStatus::Cancelled;
        }
        let _ = self.persist(rec).await;
    }

    /// Turn a stop request into the right terminal state + error (`Paused` or `Cancelled`).
    /// The file from another computer at home (see [`LocalSource`]): its ranged requests like a server's, without the
    /// internet's speed limits (no internet is used), then compared with the internet's file at several places.
    #[allow(clippy::too_many_arguments)]
    async fn copy_from_computer(
        &self,
        src: &LocalSource,
        url: &Url,
        info: &ResourceInfo,
        part: &Path,
        total: u64,
        cancel: &CancellationToken,
        progress: &ProgressHandle,
        extras: &RequestExtras,
    ) -> Result<usize> {
        tracing::info!(computer = %src.computer, "copying the file from another computer at home");
        progress.note(RunEventKind::FromNetwork { computer: src.computer.clone() });
        progress.set_from_computer(Some(src.computer.clone()));
        // A computer that stops answering is given up quickly: the internet is still there.
        let policy = RetryPolicy {
            max_retries: 2,
            max_throttle_retries: 2,
            base_delay: Duration::from_millis(250),
            max_delay: Duration::from_secs(2),
            max_retry_after: Duration::from_secs(2),
        };
        let unlimited = Throttle::new(Vec::new());
        let run = self
            .run_parallel(&src.url, &src.client, &policy, info, part, total, cancel, progress, &unlimited, &RequestExtras::default(), false)
            .await;
        progress.set_from_computer(None);
        let n = run?;
        let samples = self.compare_with_internet(url, info, part, total, extras, cancel).await?;
        tracing::info!(computer = %src.computer, samples, "the copy matches the internet's file");
        progress.note(RunEventKind::NetworkCopyChecked { computer: src.computer.clone(), samples });
        Ok(n)
    }

    /// The saved file compared with the internet's at its first and last bytes and [`NETWORK_SAMPLES`] places picked at
    /// random (nobody can know them in advance): the number of places, or `SourceChanged` at the first difference.
    async fn compare_with_internet(
        &self,
        url: &Url,
        info: &ResourceInfo,
        part: &Path,
        total: u64,
        extras: &RequestExtras,
        cancel: &CancellationToken,
    ) -> Result<usize> {
        let validator = info.etag.clone().filter(|e| !e.starts_with("W/")).or_else(|| info.last_modified.clone());
        let len = NETWORK_SAMPLE_LEN.min(total);
        let mut starts = vec![0, total - len];
        starts.extend((0..NETWORK_SAMPLES).map(|_| fastrand::u64(0..=total - len)));
        starts.sort_unstable();
        starts.dedup();
        let client = self.client();
        let (client, validator) = (&client, validator.as_deref());
        let count = starts.len();
        let checks = futures_util::stream::iter(starts.into_iter().map(|start| async move {
            let theirs = self.fetch_exact(url, client, start, start + len - 1, validator, extras).await?;
            let mut ours = vec![0u8; len as usize];
            let mut file = tokio::fs::File::open(part).await?;
            tokio::io::AsyncSeekExt::seek(&mut file, std::io::SeekFrom::Start(start)).await?;
            tokio::io::AsyncReadExt::read_exact(&mut file, &mut ours).await?;
            if ours != theirs {
                return Err(HttpError::SourceChanged(format!("the copy differs from the internet's file at byte {start}")).into());
            }
            Ok::<_, DownloadError>(())
        }))
        .buffer_unordered(JOIN_LOOKS_AT_ONCE)
        .try_collect::<Vec<()>>();
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(DownloadError::Cancelled),
            r = checks => r.map(|_| count),
        }
    }

    /// A new transfer from nothing, in place of what came from another computer (not kept: see `copy_from_computer`).
    async fn start_over(&self, rec: DownloadRecord, info: &ResourceInfo, progress: &ProgressHandle) -> Result<DownloadRecord> {
        let _ = tokio::fs::remove_file(part_path(&rec.destination)).await;
        let rec = self.plan_fresh(rec, info).await?;
        progress.init(rec.total_size, rec.segments.clone());
        Ok(rec)
    }

    async fn on_stop(&self, control: &DownloadControl, rec: &mut DownloadRecord) -> DownloadError {
        if control.stop_reason() == Some(StopReason::Cancel) {
            self.discard(rec).await;
            DownloadError::Cancelled
        } else {
            rec.status = DownloadStatus::Paused;
            rec.last_error = None;
            failpoint::hit("pause.before_persist");
            let _ = self.persist(rec).await;
            DownloadError::Paused
        }
    }

    /// Stopped before any transfer began (while queued for a slot or probing).
    async fn stopped_early(&self, control: &DownloadControl, stored: Option<DownloadRecord>) -> DownloadError {
        match stored {
            Some(mut rec) => self.on_stop(control, &mut rec).await,
            None if control.stop_reason() == Some(StopReason::Cancel) => DownloadError::Cancelled,
            None => DownloadError::Paused,
        }
    }

    /// Run (or resume) a download.
    ///
    /// Stopping it through `control` is either a **pause** (`Err(Paused)`: workers flush, state is
    /// checkpointed, resume with `DownloadRequest::resume`) or a **cancel** (`Err(Cancelled)`: the
    /// `.part` file is deleted and the record marked `Cancelled`).
    pub async fn download(&self, req: &DownloadRequest, control: DownloadControl, progress: ProgressHandle) -> Result<DownloadOutcome> {
        let cancel = control.token().clone();

        // ---- load stored state (resume) ------------------------------------------------------
        let stored = match req.resume_id {
            None => None,
            Some(id) => {
                let store = self.store.clone().ok_or_else(|| DownloadError::InvalidRequest("resume requires a state store".into()))?;
                let rec = blocking(move || store.load(id)).await?;
                let rec = rec.ok_or_else(|| DownloadError::InvalidRequest(format!("unknown download id {id}")))?;
                if rec.status == DownloadStatus::Cancelled {
                    return Err(DownloadError::InvalidRequest(format!("download {id} was cancelled; start a new one")));
                }
                Some(rec)
            }
        };
        if stored.is_some() {
            failpoint::hit("resume.after_load");
        }
        let priority = stored.as_ref().map_or(req.priority, |r| r.priority);
        let category = stored.as_ref().map_or(req.category.clone(), |r| r.category.clone());
        if control.speed_limit().is_none() {
            control.set_speed_limit(stored.as_ref().map_or(req.speed_limit, |r| r.speed_limit.or(req.speed_limit)));
        }

        // ---- wait for a run slot (priority order) --------------------------------------------
        let _slot = match &self.scheduler {
            None => None,
            Some(s) => {
                let key = req.resume_id.map_or_else(|| s.next_key(), |i| i as u64);
                progress.set_key(key);
                match s.acquire(key, priority, &cancel).await {
                    Ok(g) => Some(g),
                    Err(_) => return Err(self.stopped_early(&control, stored).await),
                }
            }
        };

        let url = parse_url(stored.as_ref().map_or(&req.url, |r| &r.url))?;
        // What the browser knew (referrer, cookies, user agent), kept with the record so a resumed
        // download authenticates the same way.
        let extras = RequestExtras::from_pairs(stored.as_ref().map_or(&[][..], |r| &r.request_headers[..]));
        // A server that prepares the file before answering (a database export...): its answer to one patient
        // request is saved directly, so the file is prepared once.
        let mut first_answer = None;
        let info = match self.probe_with_retry(&url, &cancel, &extras, Some(&progress)).await {
            Ok(i) => i,
            Err(DownloadError::Cancelled) => return Err(self.stopped_early(&control, stored).await),
            Err(DownloadError::Http(HttpError::SlowToAnswer)) => {
                tracing::info!("the server is slow to answer: waiting for it to prepare the file");
                progress.note(RunEventKind::WaitingForServer);
                match self.wait_for_answer(&url, &cancel, &extras, &progress).await {
                    Ok((info, resp)) => {
                        first_answer = Some(resp);
                        info
                    }
                    Err(DownloadError::Cancelled) => return Err(self.stopped_early(&control, stored).await),
                    Err(e) => return Err(e),
                }
            }
            Err(e) => return Err(e),
        };
        let slow_server = first_answer.is_some();

        // ---- decide: resume or fresh ---------------------------------------------------------
        // The file name this download writes, reserved until it ends.
        let mut _name_claim: Option<NameClaim> = None;
        let (mut rec, resumed) = match stored {
            // Created ahead of time (by the download manager) and never run: plan it now.
            Some(mut rec) if rec.is_unstarted() => {
                let name = if rec.filename.trim().is_empty() { choose_filename(&info, &url) } else { sanitize_filename(&rec.filename) };
                if web_page_instead_of_file(&info, &name) {
                    return Err(DownloadError::WebPageInsteadOfFile(name));
                }
                let dir = self.place(rec.id, &rec.destination, &name, info.content_type.as_deref());
                self.confine(&dir)?;
                tokio::fs::create_dir_all(&dir).await?;
                let (dest, name) = if req.overwrite {
                    (dir.join(&name), name)
                } else {
                    let (dest, name, claim) = self.claim_name(&dir, &name, rec.id)?;
                    _name_claim = Some(claim);
                    (dest, name)
                };
                self.confine(&dest)?;
                rec.filename = name;
                rec.destination = dest;
                (self.plan_fresh(rec, &info).await?, false)
            }
            Some(rec) => {
                _name_claim = Some(self.claim_existing(&rec.destination));
                let checked = match self.check_resumable(&rec, &info).await {
                    Ok(proof) => {
                        let mut rec = rec;
                        for s in &mut rec.segments {
                            s.status = if s.is_complete() { SegmentStatus::Completed } else { SegmentStatus::Pending };
                        }
                        self.reverify_if_touched(&mut rec, &progress).await?;
                        // Without a strong ETag, the saved bytes must match the server's before they are trusted.
                        match self.compare_saved_bytes(&url, &extras, &cancel, &rec, proof).await {
                            Ok(None) => Ok(rec),
                            Ok(Some(reason)) => Err((rec, reason)),
                            Err(DownloadError::Cancelled) => return Err(self.stopped_early(&control, Some(rec)).await),
                            // Could not ask (the network, a refusal): keep every saved byte and stop like any failure.
                            Err(e) => return Err(e),
                        }
                    }
                    Err(reason) => Err((rec, reason)),
                };
                match checked {
                    Ok(rec) => (rec, true),
                    Err((rec, reason)) => {
                        tracing::warn!(%reason, "cannot resume, restarting download from scratch");
                        progress.note(RunEventKind::StartingOver { reason: reason.clone() });
                        let _ = tokio::fs::remove_file(part_path(&rec.destination)).await;
                        (self.plan_fresh(rec, &info).await?, false)
                    }
                }
            }
            None => {
                let name = match &req.filename {
                    Some(n) => sanitize_filename(n),
                    None => choose_filename(&info, &url),
                };
                if web_page_instead_of_file(&info, &name) {
                    return Err(DownloadError::WebPageInsteadOfFile(name));
                }
                let dir = self.place(None, &req.dest_dir, &name, info.content_type.as_deref());
                self.confine(&dir)?;
                tokio::fs::create_dir_all(&dir).await?;
                let (dest, name) = if req.overwrite {
                    (dir.join(&name), name)
                } else {
                    let (dest, name, claim) = self.claim_name(&dir, &name, None)?;
                    _name_claim = Some(claim);
                    (dest, name)
                };
                self.confine(&dest)?;
                let rec = DownloadRecord {
                    id: None,
                    url: url.to_string(),
                    filename: name,
                    destination: dest,
                    total_size: None,
                    downloaded: 0,
                    status: DownloadStatus::Queued,
                    etag: None,
                    last_modified: None,
                    resumable: false,
                    checksum: req.expected_checksum.as_ref().map(|c| c.to_string()),
                    last_error: None,
                    segments: Vec::new(),
                    priority,
                    category: category.clone(),
                    speed_limit: None,
                    content_type: None,
                    server: None,
                    request_headers: Vec::new(),
                    part_stamp: None,
                    checksum_source: None,
                };
                (self.plan_fresh(rec, &info).await?, false)
            }
        };
        progress.note(if resumed {
            RunEventKind::Resuming { from: rec.segments.iter().map(|s| s.downloaded).sum() }
        } else {
            RunEventKind::Planned { parallel: rec.resumable, parts: rec.segments.len() }
        });
        // A resumed record's folder may have been swapped for a link since it was written.
        self.confine(&rec.destination)?;
        let expected_checksum = match (&req.expected_checksum, &rec.checksum) {
            (Some(c), _) => Some(c.clone()),
            // The publisher's checksum of an earlier run (downloaded again): looked up again, the file may have
            // a new version now.
            (None, Some(_)) if rec.checksum_source.is_some() => {
                rec.checksum = None;
                rec.checksum_source = None;
                None
            }
            (None, Some(s)) => Some(Checksum::parse(s).map_err(DownloadError::InvalidRequest)?),
            _ => None,
        };
        let part = part_path(&rec.destination);
        let parallel = rec.resumable;
        // A download with no category of its own shares the limit set for its kind of file ("video", "program", ...).
        let limit_group =
            category.clone().unwrap_or_else(|| crate::filetype::classify(&rec.filename, rec.content_type.as_deref()).key().to_string());
        let throttle = self.limits.throttle_for(Some(&limit_group), control.limiter.clone()).with(control.pace.clone());

        // ---- run ------------------------------------------------------------------------------
        progress.init(rec.total_size, rec.segments.clone());
        rec.status = DownloadStatus::Downloading;
        rec.last_error = None;
        rec.downloaded = progress.snapshot().downloaded;
        rec.speed_limit = control.speed_limit();
        self.persist(&mut rec).await?;
        if let Some(id) = rec.id {
            progress.set_id(id);
        }

        // ---- another computer at home first (Settings > Home network) ---------------------------
        // Only a new transfer of a file whose size and version the server tells (so the copy can be compared with the
        // internet's file), never one continued: saved bytes are the internet's.
        let mut from_network: Option<(usize, String)> = None;
        let version = info.etag.clone().filter(|e| !e.starts_with("W/")).or_else(|| info.last_modified.clone());
        if let (false, true, Some(size), Some(validator), Some(find)) =
            (resumed, parallel, rec.total_size.filter(|t| *t > 0), version, control.local_finder())
        {
            let found = tokio::select! {
                biased;
                _ = cancel.cancelled() => None,
                f = find(LocalQuery { url: url.to_string(), size, validator, final_url: Some(info.final_url.clone()).filter(|f| f != url.as_str()) }) => f,
            };
            if cancel.is_cancelled() {
                return Err(self.on_stop(&control, &mut rec).await);
            }
            if let Some(src) = found {
                match self.copy_from_computer(&src, &url, &info, &part, size, &cancel, &progress, &extras).await {
                    Ok(n) => from_network = Some((n, src.computer.clone())),
                    Err(DownloadError::Cancelled) => {
                        // Never continued later: what came from the other computer was not compared with the internet yet.
                        rec = self.start_over(rec, &info, &progress).await?;
                        return Err(self.on_stop(&control, &mut rec).await);
                    }
                    Err(e) => {
                        tracing::warn!(computer = %src.computer, error = %e, "the copy from another computer was not used");
                        progress.note(RunEventKind::NetworkCopyRefused { computer: src.computer.clone(), reason: e.to_string() });
                        rec = self.start_over(rec, &info, &progress).await?;
                    }
                }
            }
        }

        // Not during a copy from another computer: its bytes are saved only once compared with the internet's file.
        let checkpointer = self.store.clone().filter(|_| from_network.is_none()).map(|store| {
            let (rec, progress, part, every, control) =
                (rec.clone(), progress.clone(), part.clone(), self.cfg.checkpoint_interval, control.clone());
            let stop = CancellationToken::new();
            let stop2 = stop.clone();
            let handle = tokio::spawn(tracing::Instrument::instrument(
                async move {
                    let mut rec = rec;
                    let mut tick = tokio::time::interval(every);
                    tick.tick().await;
                    loop {
                        tokio::select! {
                            _ = stop2.cancelled() => break,
                            _ = tick.tick() => {}
                        }
                        if let Err(e) = checkpoint(&store, &mut rec, &progress, &part, &control).await {
                            tracing::warn!(error = %e, "checkpoint failed");
                        }
                    }
                },
                tracing::Span::current(),
            ));
            Checkpointer { stop, handle: Some(handle) }
        });

        let total = rec.total_size.unwrap_or(0);
        let run = if let Some((n, _)) = &from_network {
            Ok(*n)
        } else if parallel {
            self.run_parallel(
                &url,
                &self.client(),
                &self.cfg.retry,
                &info,
                &part,
                total,
                &cancel,
                &progress,
                &throttle,
                &extras,
                control.preview(),
            )
            .await
        } else {
            // No size announced: the file is made while it is sent (an export, a generated report). Like a browser,
            // wait for such a server as long as it takes, before it answers and between two pieces.
            let patient = slow_server || rec.total_size.is_none();
            // A known size: after a broken connection the transfer may continue where it stopped (see `run_sequential`).
            let size = rec
                .total_size
                .filter(|t| *t > 0)
                .map(|t| (t, info.etag.clone().filter(|e| !e.starts_with("W/")).or_else(|| info.last_modified.clone())));
            self.run_sequential(&url, &part, &cancel, &progress, &throttle, &extras, patient.then(|| first_answer.take()), size)
                .await
                .map(|_| 1)
        };
        // Stop periodic checkpoints (letting an in-flight one land) before the final, authoritative one.
        if let Some(c) = checkpointer {
            c.finish().await;
        }

        let cancelled = matches!(run, Err(DownloadError::Cancelled)) && control.stop_reason() == Some(StopReason::Cancel);
        if !cancelled {
            if let Some(store) = self.store.clone() {
                let _ = checkpoint(&store, &mut rec, &progress, &part, &control).await;
            }
        }
        control.sync_into(&mut rec);
        let connections = match run {
            Ok(n) => n,
            Err(DownloadError::Cancelled) => return Err(self.on_stop(&control, &mut rec).await),
            Err(e) => {
                rec.status = DownloadStatus::Failed;
                rec.last_error = Some(e.to_string());
                if matches!(e, DownloadError::Http(HttpError::SourceChanged(_))) {
                    // The saved part belongs to another version than the server's now: never continued. Without its
                    // validators the resume check refuses it and the download starts over (saved before anything else).
                    rec.etag = None;
                    rec.last_modified = None;
                    rec.part_stamp = None;
                }
                let _ = self.persist(&mut rec).await;
                return Err(e);
            }
        };
        // Sequential transfers report the byte count they wrote; parallel ones the planned size.
        let size = if parallel { total } else { progress.snapshot().downloaded };
        if parallel {
            // Never finalize from a segment map with a gap, an overlap or a part that is not complete.
            let segs = progress.snapshot().segments;
            let problem = crate::verify::coverage_problem(&segs, total)
                .or_else(|| segs.iter().find(|s| !s.is_complete()).map(|s| format!("segment {} is not complete", s.id)));
            if let Some(why) = problem {
                let e = DownloadError::Internal(format!("cannot finish: {why}"));
                rec.status = DownloadStatus::Failed;
                rec.last_error = Some(e.to_string());
                let _ = self.persist(&mut rec).await;
                return Err(e);
            }
        }

        // ---- verify + finalize ---------------------------------------------------------------
        rec.status = DownloadStatus::Verifying;
        let mut part = part;
        if !req.overwrite && std::fs::symlink_metadata(&rec.destination).is_ok() {
            // A file appeared under this name while downloading (another program, the user): never replace it,
            // take the next free name instead.
            let dir = rec.destination.parent().map(Path::to_path_buf).unwrap_or_default();
            let (alt, alt_name, claim) = self.claim_name(&dir, &rec.filename, rec.id)?;
            self.confine(&alt)?;
            tokio::fs::rename(&part, part_path(&alt)).await?;
            tracing::info!(from = %rec.filename, to = %alt_name, "the file name was taken meanwhile; saving under the next free name");
            progress.note(RunEventKind::Renamed { to: alt_name.clone() });
            rec.destination = alt;
            rec.filename = alt_name;
            part = part_path(&rec.destination);
            _name_claim = Some(claim);
        }
        self.persist(&mut rec).await?;
        // No checksum of its own: the publisher's, when one was found next to the file (feature #6).
        let mut publisher_list = None;
        let expected_checksum = match expected_checksum {
            Some(c) => Some(c),
            None => match publisher_checksum(&control, &cancel).await {
                Ok(Some((c, list))) => {
                    publisher_list = Some(list);
                    Some(c)
                }
                Ok(None) => None,
                Err(()) => {
                    rec.status = DownloadStatus::Downloading;
                    return Err(self.on_stop(&control, &mut rec).await);
                }
            },
        };
        if expected_checksum.is_some() {
            progress.note(RunEventKind::Verifying { publisher: publisher_list.clone() });
        }
        let verified = match self.finalize(&part, &rec, size, expected_checksum.as_ref()).await {
            Err(DownloadError::ChecksumMismatch { expected, actual }) if publisher_list.is_some() => Err(DownloadError::ChecksumMismatch {
                expected: format!("the publisher's checksum in {} ({expected})", publisher_list.as_deref().unwrap_or_default()),
                actual,
            }),
            other => other,
        };
        if let Err(e) = verified {
            rec.status = DownloadStatus::Failed;
            rec.last_error = Some(e.to_string());
            let _ = self.persist(&mut rec).await;
            return Err(e);
        }
        if expected_checksum.is_some() {
            progress.note(RunEventKind::Verified { publisher: publisher_list.clone() });
        }
        if let (Some(c), Some(list)) = (&expected_checksum, &publisher_list) {
            // Kept with the download and its history line: proven by the publisher's list.
            rec.checksum = Some(c.to_string());
            rec.checksum_source = Some(format!("publisher:{list}"));
        }
        rec.status = DownloadStatus::Completed;
        rec.request_headers.clear(); // done: the cookies are of no further use
        rec.downloaded = size;
        // The server never said the size: now it is known.
        rec.total_size.get_or_insert(size);
        self.persist(&mut rec).await?;
        if let (Some(store), Some(id)) = (self.store.clone(), rec.id) {
            blocking(move || store.complete(id)).await?;
        }
        Ok(DownloadOutcome {
            id: rec.id,
            path: rec.destination,
            size,
            connections,
            parallel,
            resumed,
            checksum_verified: expected_checksum.is_some(),
            publisher_list,
            from_computer: from_network.map(|(_, c)| c),
            info,
        })
    }

    /// Why a stored download can't be continued (`Ok`: what the server proves; see [`Self::compare_saved_bytes`]).
    async fn check_resumable(&self, rec: &DownloadRecord, info: &ResourceInfo) -> std::result::Result<crate::resume::Proof, String> {
        if rec.status == DownloadStatus::Completed {
            return Err("already completed".into());
        }
        if !rec.resumable || rec.segments.is_empty() {
            return Err("download is not resumable (sequential transfer)".into());
        }
        if !info.supports_parallel() {
            return Err("server no longer supports verified range requests".into());
        }
        if info.content_length != rec.total_size {
            return Err(format!("size changed: {:?} -> {:?}", rec.total_size, info.content_length));
        }
        // A strong ETag proves the same version; a weak one or a date only hints at it (samples decide later).
        let proof = crate::resume::validators(
            rec.etag.as_deref(),
            rec.last_modified.as_deref(),
            info.etag.as_deref(),
            info.last_modified.as_deref(),
        )
        .map_err(String::from)?;
        let part = part_path(&rec.destination);
        match tokio::fs::metadata(&part).await {
            Ok(m) if Some(m.len()) == rec.total_size => {}
            Ok(m) => return Err(format!(".part size {} != expected {:?}", m.len(), rec.total_size)),
            Err(_) => return Err(".part file missing".into()),
        }
        if let Some(why) = crate::verify::coverage_problem(&rec.segments, rec.total_size.unwrap_or(0)) {
            return Err(format!("stored segment state is inconsistent: {why}"));
        }
        Ok(proof)
    }

    /// When the server cannot prove the file unchanged (no strong ETag): compare a few small pieces of the saved
    /// bytes with what it sends at the same places. `Ok(None)`: continue; `Ok(Some(reason))`: another file, start
    /// over. `Err`: the server could not be asked (after the usual retries); the saved bytes are kept.
    async fn compare_saved_bytes(
        &self,
        url: &Url,
        extras: &RequestExtras,
        cancel: &CancellationToken,
        rec: &DownloadRecord,
        proof: crate::resume::Proof,
    ) -> Result<Option<String>> {
        use crate::resume::{Proof, BYTES_DIFFER, CHANGED, RESUME_SAMPLES};
        if proof == Proof::Proven {
            return Ok(None);
        }
        let windows = crate::resume::sample_windows(&rec.segments, RESUME_SAMPLES);
        if windows.is_empty() {
            // Nothing saved: continuing costs nothing either way, but only a hint may vouch for the plan.
            return Ok((proof == Proof::Unproven).then(|| CHANGED.to_string()));
        }
        // Never read through a folder swapped for a link since the record was written.
        self.confine(&rec.destination)?;
        let part = part_path(&rec.destination);
        let saved = blocking(move || {
            use std::io::{Read, Seek, SeekFrom};
            let mut f = std::fs::File::open(&part)?;
            windows
                .into_iter()
                .map(|(offset, len)| {
                    let mut buf = vec![0u8; len as usize];
                    f.seek(SeekFrom::Start(offset))?;
                    f.read_exact(&mut buf)?;
                    Ok((offset, buf))
                })
                .collect::<std::io::Result<Vec<_>>>()
                .map_err(DownloadError::from)
        })
        .await?;
        for (offset, bytes) in saved {
            let len = bytes.len() as u64;
            let got = retry::with_retry(
                &self.cfg.retry,
                cancel,
                |n, e, d| tracing::warn!(attempt = n, error = %e, ?d, "comparing saved bytes failed, retrying"),
                |_| async {
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => Err(DownloadError::Cancelled),
                        r = tokio::time::timeout(SAMPLE_TIMEOUT, self.sample_range_with(url, extras, offset, len)) => {
                            r.unwrap_or(Err(DownloadError::Http(HttpError::Stalled)))
                        }
                    }
                },
            )
            .await;
            match got {
                Ok(b) if b == bytes => {}
                Ok(_) | Err(DownloadError::Http(HttpError::SourceChanged(_))) => {
                    tracing::info!(offset, "saved bytes differ from the server's");
                    return Ok(Some(BYTES_DIFFER.to_string()));
                }
                Err(DownloadError::Http(HttpError::RangeNotHonored(_))) => {
                    return Ok(Some("server no longer supports verified range requests".to_string()));
                }
                Err(e) => return Err(e),
            }
        }
        tracing::info!(?proof, "saved bytes match the server's: continuing them");
        Ok(None)
    }

    /// Before trusting saved segments again: if the `.part` file is not exactly as it was when their hashes were saved
    /// (see `verify`), hash every completed one again and empty the ones that changed. The emptied state is saved
    /// before any writer starts, so a crash now just runs the check again (the stamp still differs).
    async fn reverify_if_touched(&self, rec: &mut DownloadRecord, progress: &ProgressHandle) -> Result<()> {
        let part = part_path(&rec.destination);
        let p = part.clone();
        let now = blocking(move || Ok(crate::verify::stamp(&p))).await?;
        if rec.part_stamp.is_some() && rec.part_stamp == now {
            return Ok(()); // untouched since the last checkpoint: nothing to read
        }
        let mut segs = rec.segments.clone();
        let r = blocking(move || crate::verify::reverify(&part, &mut segs).map(|r| (r, segs)).map_err(DownloadError::from)).await?;
        let (report, segs) = r;
        if report.checked == 0 && report.unhashed == 0 {
            return Ok(());
        }
        tracing::info!(checked = report.checked, invalid = report.invalid, unhashed = report.unhashed, "saved segments checked again");
        progress.note(RunEventKind::Reverified {
            checked: report.checked,
            invalid: report.invalid,
            unhashed: report.unhashed,
            invalid_bytes: report.invalid_bytes,
        });
        if report.invalid > 0 {
            rec.segments = segs;
            rec.downloaded = rec.segments.iter().map(|s| s.downloaded).sum();
            rec.part_stamp = None;
            failpoint::hit("reverify.before_save");
            self.persist(rec).await?;
        }
        Ok(())
    }

    /// Lay out a brand-new transfer (segments + preallocated `.part`) for `rec`.
    /// Fail unless `path` lies inside the sandbox folder (a no-op when none is configured).
    fn confine(&self, path: &Path) -> Result<()> {
        if let Some(roots) = &self.sandbox {
            return roots.check(path).map(drop).map_err(|e| DownloadError::InvalidRequest(e.to_string()));
        }
        match &self.cfg.sandbox_root {
            Some(root) => path_safety::ensure_within(root, path).map_err(|e| DownloadError::InvalidRequest(e.to_string())),
            None => Ok(()),
        }
    }

    async fn plan_fresh(&self, mut rec: DownloadRecord, info: &ResourceInfo) -> Result<DownloadRecord> {
        let part = part_path(&rec.destination);
        rec.etag = info.etag.clone();
        rec.last_modified = info.last_modified.clone();
        rec.content_type = info.content_type.clone();
        rec.server = info.server.clone();
        rec.total_size = info.content_length;
        rec.downloaded = 0;
        rec.part_stamp = None; // new segments: no hashes yet
        match info.content_length {
            Some(size) if info.supports_parallel() && size > 0 => {
                let (_, ceiling) = planner::connection_limits(size, self.max_connections(), self.cfg.min_segment_size);
                rec.segments = planner::plan_segments(size, ceiling, self.cfg.min_segment_size);
                rec.resumable = true;
                // A server can announce any size. What cannot fit is refused *before* it is reserved,
                // instead of filling the disk (or failing late, after hours of transfer).
                let folder = part.parent().unwrap_or_else(|| Path::new("."));
                if let Ok(free) = fs4::available_space(folder) {
                    if size > free {
                        let msg = format!("not enough free disk space: {size} bytes needed, {free} available");
                        return Err(std::io::Error::new(std::io::ErrorKind::StorageFull, msg).into());
                    }
                }
                disk::create_preallocated(&part, size).await?;
            }
            other => {
                rec.segments = vec![Segment::new(0, 0, other.map_or(0, |s| s.saturating_sub(1)))];
                rec.resumable = false;
            }
        }
        Ok(rec)
    }

    async fn finalize(&self, part: &Path, rec: &DownloadRecord, size: u64, checksum: Option<&Checksum>) -> Result<()> {
        self.confine(&rec.destination)?;
        // The part file must still be the plain file we wrote, not a link put in its place.
        if tokio::fs::symlink_metadata(part).await?.file_type().is_symlink() {
            return Err(DownloadError::InvalidRequest("the partial file was replaced by a link".into()));
        }
        let actual = tokio::fs::metadata(part).await?.len();
        if actual != size {
            return Err(DownloadError::SizeMismatch { expected: size, actual });
        }
        if let Some(c) = checksum {
            if let Err(e) = integrity::verify_file(part, c).await {
                if matches!(e, DownloadError::ChecksumMismatch { .. }) {
                    let _ = tokio::fs::remove_file(part).await; // never leave unverified data lying around
                }
                return Err(e);
            }
        }
        failpoint::hit("finalize.before_rename");
        failpoint::hit_io("finalize.rename")?;
        tokio::fs::rename(part, &rec.destination).await?;
        failpoint::hit("finalize.after_rename");
        if self.cfg.mark_of_the_web {
            if let Err(e) = path_safety::mark_downloaded(&rec.destination, &rec.url) {
                tracing::debug!(error = %e, "could not mark the file as downloaded from the internet");
            }
        }
        Ok(())
    }

    async fn persist(&self, rec: &mut DownloadRecord) -> Result<()> {
        if let Some(store) = self.store.clone() {
            let snapshot = rec.clone();
            rec.id = Some(blocking(move || store.save(&snapshot)).await?);
        }
        Ok(())
    }

    /// Multi-connection transfer. The file is cut into many more segments than connections; a gate
    /// decides how many run at once and an adaptive controller resizes it while the download runs.
    /// Returns the peak number of simultaneous connections.
    #[allow(clippy::too_many_arguments)]
    async fn run_parallel(
        &self,
        url: &Url,
        client: &HttpClient,
        policy: &RetryPolicy,
        info: &ResourceInfo,
        part: &Path,
        total: u64,
        cancel: &CancellationToken,
        progress: &ProgressHandle,
        throttle: &Throttle,
        extras: &RequestExtras,
        preview: bool,
    ) -> Result<usize> {
        // A strong ETag (else Last-Modified) makes every ranged request fail loudly if the file changes mid-download.
        let validator = info.etag.clone().filter(|e| !e.starts_with("W/")).or_else(|| info.last_modified.clone());
        let (recommended, ceiling) = planner::connection_limits(total, self.max_connections(), self.cfg.min_segment_size);
        let adaptive = self.cfg.adaptive.enabled && ceiling > 1;
        // Start small (gentle with servers that cap connections per client) and let the controller climb in big
        // steps (4 -> 16 -> 64) while it pays off; without adaptivity, use the size-based default straight away.
        // Spread over several networks: every network at its full speed from the start, 8 connections each (what a
        // network needs to be filled), never fewer than 4 each (only the server's own "too many" goes below; the
        // user's connection limit stays the ceiling).
        let networks = client.spread_networks(url);
        let spread = networks > 1;
        let (per_start, per_floor) = (8, 4);
        let floor = if spread { (per_floor * networks).min(ceiling) } else { 1 };
        let start =
            if adaptive { recommended.min(4) } else { recommended }.max(if spread { per_start * networks } else { 1 }).clamp(1, ceiling);
        let gate = AdaptiveGate::new(start);
        // Shared by the periodic sampler and by workers that see a 429/503 (which react immediately).
        let controller =
            adaptive.then(|| Arc::new(Mutex::new(AdaptiveController::new(self.cfg.adaptive.clone(), start, ceiling).with_floor(floor))));
        let _sampler = controller.clone().map(|ctl| {
            // The connection ceiling follows the user's settings while the download runs (see `set_max_connections`).
            let (max, min_segment) = (self.max_connections.clone(), self.cfg.min_segment_size);
            let ceiling = move || planner::connection_limits(total, max.load(Ordering::Relaxed), min_segment).1;
            spawn_sampler(self.cfg.adaptive.interval, ctl, gate.clone(), progress.clone(), throttle.clone(), ceiling)
        });

        let group = cancel.child_token();
        let mut set = JoinSet::new();
        let claims = Arc::new(Claims::new(progress.snapshot().segments.len()));
        // Joins between bytes written by different requests, checked before the file may finish (see `Joins`).
        let joins = Arc::new(Mutex::new(Joins::default()));
        let pending: Vec<Segment> = progress.snapshot().segments.into_iter().filter(|s| !s.is_complete()).collect();
        // Segments take connection slots in the order they are spawned (the gate is first come, first served).
        // Each segment's first connection queues in this order (`acquire_in_turn`); retries queue behind.
        for (turn, seg) in (if preview { planner::preview_order(pending) } else { pending }).into_iter().enumerate() {
            let id = seg.id;
            let first_try = std::sync::atomic::AtomicBool::new(true);
            // Spread over several networks: the size of this part's next request (about `SPREAD_REQUEST_SECS` of
            // transfer at the speed its last request had).
            let spread_size = AtomicU64::new(SPREAD_REQUEST_FIRST);
            let claims = claims.clone();
            let joins = joins.clone();
            let (client, url, part, group, progress, validator, policy, gate, throttle, controller, extras) = (
                client.clone(),
                url.clone(),
                part.to_path_buf(),
                group.clone(),
                progress.clone(),
                validator.clone(),
                policy.clone(),
                gate.clone(),
                throttle.clone(),
                controller.clone(),
                extras.clone(),
            );
            let (buffer_size, channel_capacity) = (self.cfg.buffer_size, self.cfg.channel_capacity);
            // Spawned tasks do not inherit the caller's span: pass it on, so their log lines name the download.
            set.spawn(tracing::Instrument::instrument(
                async move {
                    let res = retry::with_retry(
                        &policy,
                        &group,
                        |n, e, d| {
                            tracing::warn!(segment = id, attempt = n, error = %e, ?d, "segment failed, retrying");
                            progress.bump_retry(id);
                            progress.note_retry_kind(e);
                            progress.set_status(id, SegmentStatus::Retrying);
                            progress.note_retry(Some(id), n, e, d);
                            if retry::is_throttle(e) {
                                // 429 / 503: the server is telling us we use too many connections. No part asks
                                // again for a moment (each refused request would free its slot for the next one).
                                gate.server_refused(retry::retry_after(e));
                                if let Some(ctl) = &controller {
                                    if let Some(n) = ctl.lock().unwrap().on_throttled(Instant::now()) {
                                        tracing::info!(connections = n, "server is throttling: reducing connections");
                                        progress.note(RunEventKind::Throttled { connections: n });
                                        // Refused requests are new ones: the transfers already accepted go on.
                                        gate.set_limit_soft(n);
                                    }
                                }
                            }
                        },
                        |_| {
                            let (client, url, part, group, progress, validator, throttle, gate, extras, claims, joins) =
                                (&client, &url, &part, &group, &progress, &validator, &throttle, &gate, &extras, &claims, &joins);
                            let mut in_turn = first_try.swap(false, std::sync::atomic::Ordering::Relaxed);
                            let spread_size = &spread_size;
                            async move {
                                // A connection slot is held only while a request is actually in flight, never
                                // while backing off between retries: otherwise throttled segments would keep
                                // "occupying" slots and lowering the limit could not take effect.
                                // (Segments start in order; the gate size adapts live.)
                                // A slot kept from this part's previous request (the next short request under a speed
                                // limit): it does not queue again behind every other part. Queuing again put the start
                                // of a video that is being watched behind the middle of the file.
                                let mut kept: Option<GatePermit> = None;
                                'again: loop {
                                    let reused = match kept.take() {
                                        // Not one too many now, and nobody took the part meanwhile.
                                        Some(p) if !p.give_way() && claims.try_claim(id) => Some(p),
                                        _ => None,
                                    };
                                    if let Some(p) = &reused {
                                        p.rest().await;
                                    }
                                    let _permit = if let Some(p) = reused { p } else { loop {
                                        if !in_turn {
                                            // Part of another connection's run: wait until that one is done with it.
                                            claims.wait_free(id, group).await?;
                                        }
                                        let p = tokio::select! {
                                            _ = group.cancelled() => return Err(DownloadError::Cancelled),
                                            p = async { if in_turn { gate.acquire_in_turn(turn).await } else { gate.acquire_ranked(turn).await } } => p,
                                        };
                                        in_turn = false;
                                        if progress.segment(id).is_some_and(|s| s.is_complete()) {
                                            return Ok(());
                                        }
                                        if claims.try_claim(id) {
                                            break p;
                                        }
                                    } };
                                    let mut run = vec![Claim::new(claims, id)];
                                    // Always continue from what is actually on disk for this segment.
                                    let cur = progress.segment(id).ok_or_else(|| DownloadError::Internal("missing segment".into()))?;
                                    if cur.is_complete() {
                                        return Ok(());
                                    }
                                    let from = cur.next_offset();
                                    // Under a speed limit: a short request on a new connection instead (see
                                    // `AdaptiveGate::set_request_cap`); the rest of the part comes in the next one.
                                    let capped = gate.request_cap();
                                    // Over several networks: requests of a few seconds, so connections are handed out
                                    // again often (a network that comes back, or a faster one, gets its share within
                                    // seconds instead of after a whole part) and a slow network never holds much.
                                    let spread_cap = (spread && capped.is_none()).then(|| spread_size.load(Ordering::Relaxed));
                                    let mut end = capped.or(spread_cap).map_or(cur.end, |c| cur.end.min(from + c - 1));
                                    // Otherwise the parts right after this one that nobody has started come in the same
                                    // request (fewer requests: nothing for a server that limits them to refuse, no pause
                                    // between parts). Runs get shorter as the work left shrinks, so every connection
                                    // stays busy. Not over several networks: there a slow network holding a run would make
                                    // the end of the file wait for it while the fast ones sit idle; one part per request.
                                    if capped.is_none() && !spread {
                                        for next in claims.run_after(id, progress, gate.limit()) {
                                            run.push(Claim::new(claims, next.id));
                                            end = next.end;
                                        }
                                    }
                                    let closing;
                                    let extras = if capped.is_some() {
                                        closing = extras.closing();
                                        &closing
                                    } else {
                                        extras
                                    };
                                    progress.set_status(id, SegmentStatus::Downloading);
                                    // Overlap check: a request that continues saved bytes starts a little earlier, and those
                                    // bytes must be the ones on disk. A server that changed the file (even with no version
                                    // tag at all) is caught at every join, before anything new is written.
                                    let back = overlap_before(progress, &cur, from);
                                    if back == 0 && from > 0 {
                                        // Nothing saved before it yet: this join is checked later, by the tail of the
                                        // request that writes the bytes before it (or a final look).
                                        joins.lock().unwrap().unverified.insert(from);
                                    }
                                    // A run that ends at a part's end reads a little past it: the tail is kept (hashed) to
                                    // check the join with whatever request writes the next part. Needed when the part after
                                    // it started with nothing saved before it, or may still (it is not finished): reading
                                    // 1 KiB more now saves a separate request at the very end, which on a slow server waits
                                    // for its answer like any other.
                                    let tail_needed = capped.is_none()
                                        && end + 1 < total
                                        && (joins.lock().unwrap().unverified.contains(&(end + 1))
                                            || progress.snapshot().segments.iter().any(|s| s.start == end + 1 && !s.is_complete()));
                                    let tail_end = if tail_needed { (end + OVERLAP).min(total - 1) } else { end };
                                    let sent = Instant::now();
                                    // While it waits for the answer, a lower limit makes it give way first: it has
                                    // received nothing yet (a server that serves one request at a time keeps the
                                    // others waiting), whereas a transferring connection would lose what is on its way.
                                    // An answer already there is taken first (even a refusal: it is counted).
                                    let stream = tokio::select! {
                                        biased;
                                        r = client.get_range_with(url, from - back, tail_end, validator.as_deref(), extras) => r?,
                                        _ = _permit.until_over_limit() => {
                                            if back == 0 && from > 0 {
                                                joins.lock().unwrap().unverified.remove(&from);
                                            }
                                            progress.set_status(id, SegmentStatus::Pending);
                                            continue 'again;
                                        }
                                    };
                                    // The answer's total must be the download's: another size is another file, whose
                                    // bytes must never be written among the saved ones.
                                    if stream.total().is_some_and(|t| t != total) {
                                        return Err(HttpError::SourceChanged(format!("Content-Range total {:?}, expected {total}", stream.total())).into());
                                    }
                                    gate.server_accepted();
                                    progress.record_latency(sent.elapsed());
                                    progress.note_status(206); // `get_range_with` accepts nothing else
                                    progress.note_peak(gate.peak_active());
                                    let network = stream.network().map(str::to_owned);
                                    let mut stream = std::pin::pin!(stream.into_stream());
                                    let mut excess = None;
                                    if back > 0 {
                                        excess = check_overlap(&mut stream, part, from - back, back, id).await?;
                                    }
                                    let request_bytes = AtomicU64::new(0);
                                    let capped_since = std::sync::OnceLock::new();
                                    for (i, claim) in run.iter().enumerate() {
                                        let seg = claim.id;
                                        let s = progress.segment(seg).ok_or_else(|| DownloadError::Internal("missing segment".into()))?;
                                        if i > 0 {
                                            // Too many connections now (the limit went down): this one stops here, the rest
                                            // of its run goes back to the parts' own turn.
                                            if _permit.give_way_transferring() {
                                                break;
                                            }
                                            progress.set_status(seg, SegmentStatus::Downloading);
                                        }
                                        let start = s.next_offset();
                                        let want = if i == 0 { end.min(s.end) } else { s.end } - start + 1;
                                        let source = futures_util::stream::iter(excess.take().map(Ok)).chain(stream.as_mut());
                                        let params = PumpParams {
                                            offset: start,
                                            limit: Some(want),
                                            buffer_size,
                                            channel_capacity,
                                            throttle: Some(throttle.clone()),
                                        };
                                        // A request made before a speed limit came goes on for one short request's worth
                                        // (`AdaptiveGate::set_request_cap`), then its part continues on a new connection.
                                        // One after the other: closing every connection at once makes servers refuse.
                                        let give_way = || _permit.give_way_transferring();
                                        let enough = || {
                                            let (Some(c), None) = (gate.request_cap(), capped) else { return false };
                                            let now = request_bytes.load(Ordering::Relaxed);
                                            let since = *capped_since.get_or_init(|| now);
                                            now.saturating_sub(since) >= c
                                        };
                                        let written = |n| {
                                            progress.add(seg, n);
                                            request_bytes.fetch_add(n, Ordering::Relaxed);
                                            if let Some(net) = &network {
                                                progress.add_network_bytes(net, n);
                                            }
                                        };
                                        let got =
                                            disk::pump_keep(source, part, params, group, written, &mut excess, &give_way, &enough).await;
                                        let failed = match got {
                                            Ok((got, _)) if got >= want => None,
                                            // One connection too many for a lower limit: stopped where it was. Its own part
                                            // queues for a slot again; a later part of the run goes back to its own turn.
                                            Ok((_, true)) => {
                                                progress.set_status(seg, SegmentStatus::Pending);
                                                if i == 0 {
                                                    // Stopped to switch to short requests (not to leave): the slot stays.
                                                    if !_permit.is_leaving() {
                                                        kept = Some(_permit);
                                                    }
                                                    continue 'again;
                                                }
                                                break;
                                            }
                                            Ok((got, false)) => Some(DownloadError::ShortBody { index: seg, got, expected: want }),
                                            Err(e) => Some(e),
                                        };
                                        match failed {
                                            // This part's own failure: retried as before.
                                            Some(e) if i == 0 => return Err(e),
                                            // A later part of the run: kept as far as it got, finished in its own turn.
                                            Some(e) => {
                                                if matches!(e, DownloadError::Cancelled) {
                                                    return Err(e);
                                                }
                                                // Counted like any failed connection (diagnostics, the adaptive controller).
                                                tracing::warn!(segment = seg, error = %e, "connection lost; the part continues on its own");
                                                progress.bump_retry(seg);
                                                progress.note_retry_kind(&e);
                                                progress.note_retry(Some(seg), s.retry_count + 1, &e, Duration::ZERO);
                                                progress.set_status(seg, SegmentStatus::Pending);
                                                break;
                                            }
                                            // A short request (under a speed limit, or over several networks) got its share:
                                            // the next one goes on.
                                            None if progress.segment(seg).is_some_and(|s| !s.is_complete()) => {
                                                if spread_cap.is_some() {
                                                    let secs = sent.elapsed().as_secs_f64().max(0.05);
                                                    let rate = request_bytes.load(Ordering::Relaxed) as f64 / secs;
                                                    spread_size.store(spread_request_size(rate), Ordering::Relaxed);
                                                }
                                                progress.set_status(seg, SegmentStatus::Pending);
                                                kept = Some(_permit);
                                                continue 'again;
                                            }
                                            // Done: the connection goes on with the next part (counted once, not twice).
                                            None => progress.set_status(seg, SegmentStatus::Completed),
                                        }
                                    }
                                    let last = run.last().map(|c| c.id);
                                    if tail_end > end && last.is_some_and(|l| progress.segment(l).is_some_and(|s| s.is_complete() && s.end == end)) {
                                        let want = tail_end - end;
                                        let mut tail = bytes::BytesMut::new();
                                        if let Some(x) = excess.take() {
                                            tail.extend_from_slice(&x);
                                        }
                                        while (tail.len() as u64) < want {
                                            match tokio::time::timeout(Duration::from_secs(10), stream.next()).await {
                                                Ok(Some(Ok(c))) => tail.extend_from_slice(&c),
                                                _ => break, // no tail: that join gets a final look instead
                                            }
                                        }
                                        if tail.len() as u64 >= want {
                                            joins.lock().unwrap().tails.insert(end + 1, tail_digest(&tail[..want as usize]));
                                        }
                                    }
                                    return Ok(());
                                }
                            }
                        },
                    )
                    .await;
                    // A part another connection finished in its run is done, even if this task was stopped waiting.
                    let done = progress.segment(id).is_some_and(|s| s.is_complete());
                    progress.set_status(
                        id,
                        match &res {
                            Ok(()) => SegmentStatus::Completed,
                            _ if done => SegmentStatus::Completed,
                            Err(DownloadError::Cancelled) => SegmentStatus::Paused,
                            Err(_) => SegmentStatus::Failed,
                        },
                    );
                    res
                },
                tracing::Span::current(),
            ));
        }

        let mut first_err: Option<DownloadError> = None;
        while let Some(joined) = set.join_next().await {
            let res = joined.map_err(|e| DownloadError::Internal(e.to_string())).and_then(|r| r);
            if let Err(e) = res {
                group.cancel(); // stop siblings; they flush and exit
                                // Keep the root cause, not the Cancelled symptom of siblings.
                if first_err.is_none() || matches!(first_err, Some(DownloadError::Cancelled)) {
                    first_err = Some(e);
                }
            }
        }
        match first_err {
            Some(DownloadError::Cancelled) | None if cancel.is_cancelled() => Err(DownloadError::Cancelled),
            Some(e) => Err(e),
            None => {
                let joins = std::mem::take(&mut *joins.lock().unwrap());
                self.check_joins(url, client, part, total, validator.as_deref(), extras, joins, cancel).await?;
                Ok(gate.peak_active().max(1))
            }
        }
    }

    /// Every join between two requests' bytes that was not checked when the second request began: compared with the
    /// tail the first request read past its end; without a tail, with a small window fetched now. A difference means
    /// two versions of the file met there: `SourceChanged`, the file is not finished.
    #[allow(clippy::too_many_arguments)]
    async fn check_joins(
        &self,
        url: &Url,
        client: &HttpClient,
        part: &Path,
        total: u64,
        validator: Option<&str>,
        extras: &RequestExtras,
        joins: Joins,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let mut file = tokio::fs::File::open(part).await?;
        // Joins without a tail: (start of the window, the saved window) — fetched again below.
        let mut look = Vec::new();
        for b in joins.unverified {
            if cancel.is_cancelled() {
                return Err(DownloadError::Cancelled);
            }
            let len = OVERLAP.min(total - b);
            let start = b - OVERLAP.min(b);
            let mut saved = vec![0u8; (b + len - start) as usize];
            tokio::io::AsyncSeekExt::seek(&mut file, std::io::SeekFrom::Start(start)).await?;
            tokio::io::AsyncReadExt::read_exact(&mut file, &mut saved).await?;
            let same = match joins.tails.get(&b) {
                Some(d) => *d == tail_digest(&saved[(b - start) as usize..]),
                None => {
                    look.push((b, start, saved));
                    true
                }
            };
            if !same {
                return Err(HttpError::SourceChanged(format!("the bytes at offset {b} come from another version of the file")).into());
            }
        }
        // A final look: the bytes on both sides of each join, fetched again. Several at once: one after the other,
        // each waits for its own answer, which on a slow server added seconds per join to the very end.
        let checks = futures_util::stream::iter(look.into_iter().map(|(at, start, saved)| async move {
            let end = start + saved.len() as u64 - 1;
            let body = self.fetch_exact(url, client, start, end, validator, extras).await?;
            if body != saved {
                return Err(HttpError::SourceChanged(format!("the bytes at offset {at} come from another version of the file")).into());
            }
            Ok::<_, DownloadError>(())
        }))
        .buffer_unordered(JOIN_LOOKS_AT_ONCE)
        .try_collect::<Vec<()>>();
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(DownloadError::Cancelled),
            r = checks => r.map(|_| ()),
        }
    }

    /// Exactly the bytes `start..=end`, from one checked ranged request (retried like a segment).
    async fn fetch_exact(
        &self,
        url: &Url,
        client: &HttpClient,
        start: u64,
        end: u64,
        validator: Option<&str>,
        extras: &RequestExtras,
    ) -> Result<Vec<u8>> {
        retry::with_retry(
            &self.cfg.retry,
            &CancellationToken::new(),
            |_, _, _| {},
            |_| async {
                let mut body = std::pin::pin!(client.get_range_with(url, start, end, validator, extras).await?.into_stream());
                let want = (end - start + 1) as usize;
                let mut out = Vec::with_capacity(want);
                while out.len() < want {
                    match body.next().await {
                        Some(c) => out.extend_from_slice(&c?),
                        None => return Err(DownloadError::ShortBody { index: 0, got: out.len() as u64, expected: want as u64 }),
                    }
                }
                out.truncate(want);
                Ok(out)
            },
        )
        .await
    }

    /// Single-connection transfer. Not resumable: every attempt restarts from byte 0.
    /// One patient request to a server that prepares the file before answering (see `HttpError::SlowToAnswer`).
    async fn wait_for_answer(
        &self,
        url: &Url,
        cancel: &CancellationToken,
        extras: &RequestExtras,
        progress: &ProgressHandle,
    ) -> Result<(ResourceInfo, Response)> {
        let (info, resp) = retry::with_retry(
            &self.cfg.retry,
            cancel,
            |n, e, d| {
                tracing::warn!(attempt = n, error = %e, ?d, "waiting for the server failed, retrying");
                progress.0.probe_retries.fetch_add(1, Ordering::Relaxed);
                progress.note_retry(None, n, e, d);
            },
            |_| async {
                let client = self.client();
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => Err(DownloadError::Cancelled),
                    r = client.get_patient(url, extras) => Ok(r?),
                }
            },
        )
        .await?;
        progress.note_status(info.status);
        progress.note(RunEventKind::ServerAnswered { status: info.status, size: info.content_length, ranges: false });
        Ok((info, resp))
    }

    /// `slow`: the server prepares the file before answering (`Some`, with its first answer if not used yet): every
    /// request waits for it patiently.
    #[allow(clippy::too_many_arguments)]
    ///
    /// With a known `size` (total, version tag), a broken connection need not cost what was saved: the next attempt
    /// asks for the rest (a ranged request, `If-Range`), and those bytes are used only when the server proves it is the
    /// same file (206 from that exact offset, the same total and version, and the last saved KiB sent again
    /// identical). A server that cannot do that gets the old way: from byte 0, and is not asked again. A browser keeps
    /// one unbroken connection; restarting a slow download from zero after each drop made it fall far behind.
    #[allow(clippy::too_many_arguments)]
    async fn run_sequential(
        &self,
        url: &Url,
        part: &Path,
        cancel: &CancellationToken,
        progress: &ProgressHandle,
        throttle: &Throttle,
        extras: &RequestExtras,
        slow: Option<Option<Response>>,
        size: Option<(u64, Option<String>)>,
    ) -> Result<u64> {
        let patient = slow.is_some();
        let first = std::sync::Mutex::new(slow.flatten());
        let ranges = std::sync::atomic::AtomicBool::new(size.is_some());
        let res = retry::with_retry(
            &self.cfg.retry,
            cancel,
            |n, e, d| {
                tracing::warn!(attempt = n, error = %e, ?d, "transfer failed, restarting");
                progress.bump_retry(0);
                progress.set_status(0, SegmentStatus::Retrying);
                progress.note_retry(None, n, e, d);
            },
            |_| async {
                let have = progress.segment(0).map_or(0, |s| s.downloaded);
                if let Some((total, validator)) = size.as_ref().filter(|(t, _)| have > 0 && have < *t && ranges.load(Ordering::Relaxed)) {
                    match self
                        .continue_sequential(url, part, cancel, progress, throttle, extras, have, *total, validator.as_deref(), patient)
                        .await
                    {
                        Ok(n) => return Ok(have + n),
                        // A passing failure: the next attempt continues from what is saved by then.
                        Err(e) if retry::classify(&e) == retry::ErrorClass::Retryable && !(patient && is_timeout(&e)) => return Err(e),
                        Err(DownloadError::Cancelled) => return Err(DownloadError::Cancelled),
                        Err(e) => {
                            tracing::info!(error = %e, "the server cannot continue where the transfer stopped: starting again");
                            ranges.store(false, Ordering::Relaxed);
                        }
                    }
                }
                progress.reset_segment(0);
                progress.set_status(0, SegmentStatus::Downloading);
                let sent = Instant::now();
                let client = self.client();
                let pending = first.lock().unwrap_or_else(|p| p.into_inner()).take();
                let stream = if patient {
                    let resp = match pending {
                        Some(r) => r,
                        None => {
                            let r = tokio::select! {
                                biased;
                                _ = cancel.cancelled() => return Err(DownloadError::Cancelled),
                                r = client.get_patient(url, extras) => r?,
                            };
                            r.1
                        }
                    };
                    progress.note_status(resp.status().as_u16());
                    client.patient_stream(resp).boxed()
                } else {
                    let resp = client.get_with(url, extras).await?;
                    progress.note_status(resp.status().as_u16());
                    http_client::response_stream(resp).boxed()
                };
                progress.record_latency(sent.elapsed());
                progress.note_peak(1);
                path_safety::create_no_follow(part)?;
                disk::pump(
                    stream,
                    part,
                    PumpParams {
                        offset: 0,
                        limit: None,
                        buffer_size: self.cfg.buffer_size,
                        channel_capacity: self.cfg.channel_capacity,
                        throttle: Some(throttle.clone()),
                    },
                    cancel,
                    |n| progress.add(0, n),
                )
                .await
            },
        )
        .await;
        progress.set_status(
            0,
            match &res {
                Ok(_) => SegmentStatus::Completed,
                Err(DownloadError::Cancelled) => SegmentStatus::Paused,
                Err(_) => SegmentStatus::Failed,
            },
        );
        res
    }

    /// The rest of a single-connection transfer, from `have` (see [`run_sequential`](Self::run_sequential)): bytes
    /// written after `have`.
    #[allow(clippy::too_many_arguments)]
    async fn continue_sequential(
        &self,
        url: &Url,
        part: &Path,
        cancel: &CancellationToken,
        progress: &ProgressHandle,
        throttle: &Throttle,
        extras: &RequestExtras,
        have: u64,
        total: u64,
        validator: Option<&str>,
        patient: bool,
    ) -> Result<u64> {
        let back = have.min(OVERLAP);
        let client = self.client();
        let sent = Instant::now();
        // A server that prepares the file before answering takes as long to answer this one.
        let stream = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(DownloadError::Cancelled),
            r = async {
                if patient {
                    client.get_range_patient(url, have - back, total - 1, validator, extras).await
                } else {
                    client.get_range_with(url, have - back, total - 1, validator, extras).await
                }
            } => r?,
        };
        if stream.total() != Some(total) {
            return Err(HttpError::SourceChanged(format!("Content-Range total {:?}, expected {total}", stream.total())).into());
        }
        progress.note_status(206);
        progress.record_latency(sent.elapsed());
        progress.set_status(0, SegmentStatus::Downloading);
        let network = stream.network().map(str::to_owned);
        let mut stream = std::pin::pin!(if patient { client.patient_range_stream(stream).boxed() } else { stream.into_stream().boxed() });
        let excess = check_overlap(&mut stream, part, have - back, back, 0).await?;
        let want = total - have;
        let source = futures_util::stream::iter(excess.map(Ok)).chain(stream.as_mut());
        let params = PumpParams {
            offset: have,
            limit: Some(want),
            buffer_size: self.cfg.buffer_size,
            channel_capacity: self.cfg.channel_capacity,
            throttle: Some(throttle.clone()),
        };
        let got = disk::pump(source, part, params, cancel, |n| {
            progress.add(0, n);
            if let Some(net) = &network {
                progress.add_network_bytes(net, n);
            }
        })
        .await?;
        if got < want {
            return Err(DownloadError::ShortBody { index: 0, got, expected: want });
        }
        Ok(got)
    }
}

fn is_timeout(e: &DownloadError) -> bool {
    matches!(e, DownloadError::Http(h) if h.is_timeout())
}

/// Longest run of parts one request carries.
const MAX_RUN: usize = 16;

/// Which parts a connection has taken (its own, plus the ones after it that its request carries: its run).
struct Claims {
    taken: Vec<std::sync::atomic::AtomicBool>,
    freed: tokio::sync::Notify,
}

impl Claims {
    fn new(n: usize) -> Self {
        Self { taken: (0..n).map(|_| std::sync::atomic::AtomicBool::new(false)).collect(), freed: tokio::sync::Notify::new() }
    }

    fn try_claim(&self, id: usize) -> bool {
        self.taken.get(id).is_some_and(|t| !t.swap(true, Ordering::SeqCst))
    }

    fn release(&self, id: usize) {
        if let Some(t) = self.taken.get(id) {
            t.store(false, Ordering::SeqCst);
        }
        self.freed.notify_waiters();
    }

    fn is_taken(&self, id: usize) -> bool {
        self.taken.get(id).is_some_and(|t| t.load(Ordering::SeqCst))
    }

    async fn wait_free(&self, id: usize, cancel: &CancellationToken) -> Result<()> {
        loop {
            // Created before the check: a release in between still wakes it.
            let freed = self.freed.notified();
            if !self.is_taken(id) {
                return Ok(());
            }
            tokio::select! {
                _ = cancel.cancelled() => return Err(DownloadError::Cancelled),
                _ = freed => {}
            }
        }
    }

    /// Take the untouched parts right after `id` for its request: as many as the work left shared by twice the
    /// connections allows (at most [`MAX_RUN`]), so the last parts still spread over every connection.
    fn run_after(&self, id: usize, progress: &ProgressHandle, connections: usize) -> Vec<Segment> {
        let segments = progress.snapshot().segments;
        let free = segments.iter().filter(|s| !s.is_complete() && !self.is_taken(s.id)).count();
        let len = (free / (2 * connections.max(1))).clamp(0, MAX_RUN - 1);
        let mut run = Vec::new();
        let mut prev_end = segments.get(id).map(|s| s.end);
        for s in segments.iter().skip(id + 1).take(len) {
            if s.downloaded > 0 || prev_end.map(|e| e + 1) != Some(s.start) || !self.try_claim(s.id) {
                break;
            }
            prev_end = Some(s.end);
            run.push(s.clone());
        }
        run
    }
}

/// A taken part, given back when the connection is done with it (finished or not).
struct Claim<'a> {
    claims: &'a Claims,
    id: usize,
}

impl<'a> Claim<'a> {
    fn new(claims: &'a Claims, id: usize) -> Self {
        Self { claims, id }
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.claims.release(self.id);
    }
}

/// Under a speed limit a download keeps this much more connection capacity than the limit needs (connections
/// vary), and at least [`MIN_CAPPED_CONNECTIONS`].
const CAPPED_HEADROOM: f64 = 1.5;
const MIN_CAPPED_CONNECTIONS: usize = 2;
/// Under a speed limit, one request lasts about this long (then a new connection: see `AdaptiveGate::set_request_cap`).
const REQUEST_SECS: f64 = 4.0;
const MIN_CAPPED_REQUEST: u64 = 128 * 1024;
const MAX_CAPPED_REQUEST: u64 = 16 * 1024 * 1024;

/// How many connections a download held to `cap` (bytes/s) needs, when one connection gets `per_connection` and it
/// runs `free` while nothing holds it back; `None`: the cap is above what it gets anyway, nothing to trim. Every extra
/// connection only fills the system's receive buffers ahead of the limit: bytes then come in bursts and seconds late,
/// the line stays busy long after the limit was set (what a game must not see), and the limit is overshot meanwhile.
fn capped_connections(cap: u64, per_connection: f64, free: usize) -> Option<usize> {
    if per_connection < 1.0 || cap as f64 >= per_connection * free as f64 * 0.8 {
        return None;
    }
    let need = (cap as f64 * CAPPED_HEADROOM / per_connection).ceil() as usize;
    Some(need.clamp(MIN_CAPPED_CONNECTIONS.min(free), free))
}

/// Samples throughput / errors / latency every interval and resizes the connection gate.
fn spawn_sampler(
    interval: Duration,
    ctl: Arc<Mutex<AdaptiveController>>,
    gate: Arc<AdaptiveGate>,
    progress: ProgressHandle,
    throttle: Throttle,
    ceiling: impl Fn() -> usize + Send + 'static,
) -> AbortOnDrop {
    AbortOnDrop(tokio::spawn(tracing::Instrument::instrument(
        async move {
            let mut tick = tokio::time::interval(interval);
            tick.tick().await;
            let (mut last_at, mut last_bytes, mut last_errors) = (Instant::now(), progress.downloaded_now(), progress.server_retries());
            let mut last_waits = throttle.waits();
            // What one connection gets while no limit holds the download (bytes/s; 0 = not known yet).
            let mut per_connection = 0.0;
            loop {
                tick.tick().await;
                let now = Instant::now();
                let (bytes, errors) = (progress.downloaded_now(), progress.server_retries());
                let secs = now.duration_since(last_at).as_secs_f64().max(1e-3);
                let sample = Sample {
                    throughput: bytes.saturating_sub(last_bytes) as f64 / secs,
                    errors: errors.saturating_sub(last_errors),
                    latency: progress.take_latency(),
                    // A limit made a connection wait (a shared one holds each download far below its value), or
                    // the speed runs at the tightest limit.
                    limited: throttle.waits() > last_waits || throttle.is_holding(bytes.saturating_sub(last_bytes) as f64 / secs),
                };
                last_waits = throttle.waits();
                (last_at, last_bytes, last_errors) = (now, bytes, errors);
                let active = gate.active();
                if !sample.limited && sample.throughput > 0.0 && active > 0 {
                    let one = sample.throughput / active as f64;
                    per_connection = if per_connection < 1.0 { one } else { per_connection + 0.3 * (one - per_connection) };
                }
                let (decision, free, lowered) = {
                    let mut c = ctl.lock().unwrap();
                    let lowered = c.set_ceiling(ceiling());
                    (c.observe(sample).or(lowered), c.limit(), lowered)
                };
                if let Some(n) = decision {
                    tracing::debug!(connections = n, throughput = sample.throughput, errors = sample.errors, "adaptive resize");
                }
                // Under a speed limit, only the connections the limit needs; all of them again once it lifts. Started
                // under the limit (a game already running), what one connection gets is not known yet: two, until they
                // fall short of the limit and it is measured.
                let capped = throttle.min_rate().and_then(|cap| {
                    if per_connection < 1.0 {
                        sample.limited.then_some(MIN_CAPPED_CONNECTIONS.min(free))
                    } else {
                        capped_connections(cap, per_connection, free)
                    }
                });
                let want = capped.unwrap_or(free);
                if gate.limit() != want {
                    // A speed limit or the user's settings stop the connections over it at once; the download's own
                    // judgement (no gain, a dip, errors) only stops new requests and the ones still waiting.
                    if capped.is_some() || lowered.is_some() {
                        gate.set_limit(want);
                    } else {
                        gate.set_limit_soft(want);
                    }
                }
                // Each capped connection's request: about REQUEST_SECS of its share of the limit.
                gate.set_request_cap(
                    capped
                        .zip(throttle.min_rate())
                        .map(|(n, cap)| (cap as f64 / n as f64 * REQUEST_SECS) as u64)
                        .map(|b| b.clamp(MIN_CAPPED_REQUEST, MAX_CAPPED_REQUEST)),
                );
            }
        },
        tracing::Span::current(),
    )))
}

/// Durable checkpoint. Order matters for crash safety: snapshot the counters, fsync the
/// data those counters describe, and only then commit the counters. A crash can therefore
/// lose progress, but the database never claims bytes the disk doesn't have.
/// Joins of one parallel run that still need checking, and the tails read past requests' ends (offset → digest).
#[derive(Default)]
struct Joins {
    unverified: std::collections::BTreeSet<u64>,
    tails: std::collections::HashMap<u64, [u8; 32]>,
}

fn tail_digest(b: &[u8]) -> [u8; 32] {
    use sha2::Digest;
    sha2::Sha256::digest(b).into()
}

/// Bytes re-fetched before a request's start to check the join (see `overlap_before`).
pub const OVERLAP: u64 = 1024;
/// Final looks at joins (see `check_joins`) asked for at the same time: few, short requests.
const JOIN_LOOKS_AT_ONCE: usize = 4;

/// How many bytes before `from` are already saved and final, to fetch again and compare: the segment's own written
/// prefix (written by an earlier, finished request), else the end of the complete segment just before it.
fn overlap_before(progress: &ProgressHandle, cur: &Segment, from: u64) -> u64 {
    if from == 0 {
        return 0;
    }
    if cur.downloaded > 0 {
        return cur.downloaded.min(OVERLAP);
    }
    // `Completed` is set only once its writer has flushed (counters move as bytes are handed to the file, a little
    // earlier): only then are its last bytes certainly readable.
    let prev = progress.snapshot().segments.into_iter().find(|s| s.end + 1 == from);
    prev.filter(|s| s.is_complete() && s.status == SegmentStatus::Completed).map_or(0, |s| s.len().min(OVERLAP))
}

/// Read the first `len` bytes of a ranged answer (they repeat saved bytes at `at`) and compare them with the
/// `.part` file. Equal: returns what came after them, to write. Different: `SourceChanged`, nothing is written.
async fn check_overlap<S>(stream: &mut std::pin::Pin<&mut S>, part: &Path, at: u64, len: u64, seg: usize) -> Result<Option<bytes::Bytes>>
where
    S: futures_util::Stream<Item = std::result::Result<bytes::Bytes, HttpError>>,
{
    let mut got = bytes::BytesMut::with_capacity(len as usize);
    while (got.len() as u64) < len {
        match stream.next().await {
            Some(chunk) => got.extend_from_slice(&chunk?),
            None => return Err(DownloadError::ShortBody { index: seg, got: got.len() as u64, expected: len }),
        }
    }
    let rest = got.split_off(len as usize);
    let read_saved = || async {
        let mut saved = vec![0u8; len as usize];
        let mut f = tokio::fs::File::open(part).await?;
        tokio::io::AsyncSeekExt::seek(&mut f, std::io::SeekFrom::Start(at)).await?;
        tokio::io::AsyncReadExt::read_exact(&mut f, &mut saved).await?;
        Ok::<_, DownloadError>(saved)
    };
    let mut same = got[..] == read_saved().await?[..];
    // Belt and braces: a writer's very last bytes on their way to the file. Look again (disk only) before deciding.
    for wait in [50, 200, 750] {
        if same {
            break;
        }
        tokio::time::sleep(Duration::from_millis(wait)).await;
        same = got[..] == read_saved().await?[..];
    }
    if !same {
        return Err(HttpError::SourceChanged(format!("the {len} bytes before offset {} differ from the saved ones", at + len)).into());
    }
    Ok((!rest.is_empty()).then(|| rest.freeze()))
}

async fn checkpoint(
    store: &Arc<dyn DownloadStore>,
    rec: &mut DownloadRecord,
    progress: &ProgressHandle,
    part: &Path,
    control: &DownloadControl,
) -> Result<()> {
    // Taken before the sync: every byte counted here is then on disk, so the hashes below describe durable bytes.
    let snap = progress.snapshot();
    // After the snapshot: a restart it already shows is seen here, and running hashes are dropped (one after it is
    // seen at the next checkpoint).
    let resets = progress.0.resets.load(Ordering::SeqCst);
    if let Ok(mut f) = tokio::fs::OpenOptions::new().write(true).open(part).await {
        f.flush().await?;
        failpoint::hit_io("disk.fsync")?;
        f.sync_data().await?;
    }
    failpoint::hit("checkpoint.after_fsync"); // data is durable, the counters are not yet
    let mut segments = snap.segments;
    if rec.resumable {
        // Segments completed since the last checkpoint are hashed now, from synced bytes, and saved in the same write
        // as their counters (see `verify`). The stamp is taken after: a clean stop's last checkpoint runs once every
        // writer has stopped, so its stamp is exact.
        crate::verify::carry_hashes(&rec.segments, &mut segments);
        let (p, mut hashed) = (part.to_path_buf(), segments.clone());
        let mut running = std::mem::take(&mut *progress.0.running.lock().unwrap_or_else(|p| p.into_inner()));
        running.note_resets(resets);
        let (result, stamp, running) = blocking(move || {
            let r = crate::verify::hash_progressive(&p, &mut hashed, &mut running).map(|_| hashed);
            Ok((r, crate::verify::stamp(&p), running))
        })
        .await?;
        *progress.0.running.lock().unwrap_or_else(|p| p.into_inner()) = running;
        match result {
            Ok(h) => {
                segments = h;
                rec.part_stamp = stamp;
            }
            Err(e) => {
                // Saved without the new hashes and without a stamp: checked again before being trusted.
                tracing::warn!(error = %e, "could not hash completed segments; they will be checked again on resume");
                rec.part_stamp = None;
            }
        }
    }
    rec.downloaded = snap.downloaded;
    rec.segments = segments;
    control.sync_into(rec);
    let (store, snapshot) = (store.clone(), rec.clone());
    rec.id = Some(blocking(move || store.save(&snapshot)).await?);
    Ok(())
}

async fn blocking<T, F>(f: F) -> Result<T>
where
    F: FnOnce() -> Result<T> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f).await.map_err(|e| DownloadError::Internal(e.to_string()))?
}

pub fn part_path(dest: &Path) -> PathBuf {
    let mut s = dest.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

#[cfg(test)]
mod capped_tests {
    use super::capped_connections;

    #[test]
    fn a_limit_keeps_only_the_connections_it_needs() {
        let kb = 1024.0;
        // 32 connections of ~100 KB/s each (3.2 MB/s); a 800 KB/s cap needs 12 with headroom, a 100 KB/s one the minimum.
        assert_eq!(capped_connections(800 * 1024, 100.0 * kb, 32), Some(12));
        assert_eq!(capped_connections(100 * 1024, 100.0 * kb, 32), Some(2));
        assert_eq!(capped_connections(3 * 1024 * 1024, 100.0 * kb, 32), None, "near what it gets anyway: untouched");
        assert_eq!(capped_connections(800 * 1024, 0.0, 32), None, "not measured yet: untouched");
        assert_eq!(capped_connections(10 * 1024, 100.0 * kb, 1), Some(1), "never more than it had");
    }
}

#[cfg(test)]
mod event_tests {
    use super::*;

    #[tokio::test]
    async fn the_publishers_checksum_is_waited_for_but_a_pause_wins() {
        let ck = Checksum::parse(&format!("sha256:{}", "a".repeat(64))).unwrap();
        // No lookup: nothing to wait for.
        let c = DownloadControl::new();
        assert_eq!(publisher_checksum(&c, c.token()).await, Ok(None));
        // Found while waiting.
        let (tx, rx) = tokio::sync::watch::channel(PublisherLookup::Looking);
        c.set_publisher(rx);
        let later = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            tx.send(PublisherLookup::Found {
                checksum: Checksum::parse(&format!("sha256:{}", "a".repeat(64))).unwrap(),
                list: "SHA256SUMS".into(),
            })
            .unwrap();
        });
        assert_eq!(publisher_checksum(&c, c.token()).await, Ok(Some((ck, "SHA256SUMS".to_string()))));
        later.await.unwrap();
        // Nothing found.
        let c = DownloadControl::new();
        let (tx, rx) = tokio::sync::watch::channel(PublisherLookup::Looking);
        c.set_publisher(rx);
        tx.send(PublisherLookup::None).unwrap();
        assert_eq!(publisher_checksum(&c, c.token()).await, Ok(None));
        // Paused while still looking: stops at once.
        let c = DownloadControl::new();
        let (_tx, rx) = tokio::sync::watch::channel(PublisherLookup::Looking);
        c.set_publisher(rx);
        c.pause();
        let t = Instant::now();
        assert_eq!(publisher_checksum(&c, c.token()).await, Err(()));
        assert!(t.elapsed() < Duration::from_secs(1));
        // The lookup went away without answering: no checksum, no wait.
        let c = DownloadControl::new();
        let (tx, rx) = tokio::sync::watch::channel(PublisherLookup::Looking);
        c.set_publisher(rx);
        drop(tx);
        assert_eq!(publisher_checksum(&c, c.token()).await, Ok(None));
    }

    #[test]
    fn a_flood_of_retries_never_pushes_out_the_runs_milestones() {
        let p = ProgressHandle::new();
        p.note(RunEventKind::Reverified { checked: 3, invalid: 1, unhashed: 0, invalid_bytes: 10 });
        p.note(RunEventKind::Resuming { from: 5 });
        for n in 0..200 {
            p.note(RunEventKind::Retrying { part: Some(1), attempt: n, error: "reset".into(), delay: Duration::ZERO });
        }
        let ev = p.events();
        assert_eq!(ev.len(), MAX_RUN_EVENTS);
        assert!(matches!(ev[0].kind, RunEventKind::Reverified { .. }) && matches!(ev[1].kind, RunEventKind::Resuming { .. }));
        assert!(matches!(&ev[MAX_RUN_EVENTS - 1].kind, RunEventKind::Retrying { attempt: 199, .. }), "the newest retries are kept");
    }

    #[test]
    fn requests_over_several_networks_last_a_few_seconds() {
        assert_eq!(spread_request_size(100_000.0), SPREAD_REQUEST_MIN, "a slow connection: the smallest");
        assert_eq!(spread_request_size(1_000_000.0), 4_000_000);
        assert_eq!(spread_request_size(1e9), SPREAD_REQUEST_MAX, "a very fast one: the largest");
        assert_eq!(spread_request_size(0.0), SPREAD_REQUEST_MIN);
    }

    #[test]
    fn a_network_that_lost_a_transfer_is_not_counted_against_the_server() {
        let p = ProgressHandle::new();
        p.init(Some(100), vec![Segment::new(0, 0, 49), Segment::new(1, 50, 99)]);
        for e in [
            DownloadError::Http(HttpError::NetworkLost),
            DownloadError::Http(HttpError::NetworkLost),
            DownloadError::Http(HttpError::Quiet),
            DownloadError::Http(HttpError::Stalled),
        ] {
            p.bump_retry(0);
            p.note_retry_kind(&e);
        }
        assert_eq!(p.total_retries(), 4, "every retry is shown in the diagnostics");
        assert_eq!(
            p.server_retries(),
            1,
            "only the server's own count for the connection count (a quiet connection is not the server's fault)"
        );
    }
}
