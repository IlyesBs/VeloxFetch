//! Send a link from your phone (Settings > Network): a page this computer shows on the home network, opened on the
//! phone by scanning a QR code; a link pasted there is downloaded here.
//!
//! * Off until the user turns it on. While it is off nothing listens.
//! * The page's address carries a secret made for this computer ([`KEY_BYTES`] random bytes): only a phone that
//!   scanned the code (or was given the address) can open it. "New link" makes another secret, and the old address
//!   stops working at once. The secret is sealed on disk like the proxy password.
//! * Only home-network addresses are answered (private ranges, link-local, this computer), asking for this
//!   computer by its address (never a name: a web page that renamed itself to this computer gets nothing).
//!   Requests are small and quick or they are dropped, and too many wrong addresses close the page for a minute.
//! * By default a link waits for the user on this computer, exactly like one from the browser (the download
//!   popup); the user can let them start at once instead. A video page waits for its quality to be chosen, or,
//!   when links start at once, is downloaded at the best quality.
//! * The page is plain HTML, with no script, nothing fetched from anywhere else, and in the phone's language when
//!   VeloxFetch speaks it. It lists the last links sent from a phone and what became of them.
//! * Like sharing at home, the home network is trusted for privacy: the page is plain HTTP, not encrypted.

use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::AtomicUsize;
use std::sync::Weak;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

use super::home::{hex, is_home_address, random, same};
use super::*;

const ON_KEY: &str = "phone.on";
const ASK_KEY: &str = "phone.ask";
const SECRET_KEY: &str = "phone.key";
const PORT_KEY: &str = "phone.port";
const SECRET_CONTEXT: &str = "phone-key";

/// The port the page is offered on, unless another program has it (then another one, kept for next time).
pub const PHONE_PORT: u16 = 47322;
const KEY_BYTES: usize = 16;
const HEAD_LIMIT: usize = 8 * 1024;
const BODY_LIMIT: usize = 16 * 1024;
const READ_WAIT: Duration = Duration::from_secs(10);
const MAX_CONNECTIONS: usize = 16;
/// Links taken from one send, and from all sends in a minute.
const MAX_LINKS_PER_SEND: usize = 20;
const MAX_LINKS_PER_MINUTE: u32 = 60;
/// Wrong addresses in a minute before the page closes for the rest of that minute.
const MAX_WRONG_PER_MINUTE: u32 = 20;
const RECENT: usize = 10;

pub(super) struct PhoneState {
    on: bool,
    ask: bool,
    key: Option<String>,
    /// The port of the last address shown (kept so a page saved on the phone keeps working).
    port: u16,
    serving: Option<(CancellationToken, Arc<Served>)>,
    listening_port: Option<u16>,
    /// Nothing could listen at all.
    port_busy: bool,
    /// The usual port was taken by another program: the address changed (the code must be scanned again).
    port_moved: bool,
    recent: VecDeque<Recent>,
    /// Links taken in the current minute (all phones).
    rate: (u64, u32),
}

impl PhoneState {
    pub(super) fn load(store: &SqliteStore, sealer: Option<&secrets::Sealer>) -> Self {
        let get = |k: &str| store.get_setting(k).ok().flatten().filter(|v| !v.is_empty());
        let key = get(SECRET_KEY)
            .and_then(|sealed| sealer?.open(&sealed, SECRET_CONTEXT))
            .and_then(|plain| String::from_utf8(plain.to_vec()).ok())
            .filter(|k| valid_key(k));
        PhoneState {
            // Without its secret (lost with the sealing key) a new one is made when the page is turned on again.
            on: key.is_some() && get(ON_KEY).as_deref() == Some("true"),
            ask: get(ASK_KEY).as_deref() != Some("false"),
            key,
            port: get(PORT_KEY).and_then(|p| p.parse().ok()).filter(|p| *p != 0).unwrap_or(PHONE_PORT),
            serving: None,
            listening_port: None,
            port_busy: false,
            port_moved: false,
            recent: VecDeque::new(),
            rate: (0, 0),
        }
    }
}

fn valid_key(k: &str) -> bool {
    k.len() == KEY_BYTES * 2 && k.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A link sent from a phone, and what became of it.
#[derive(Clone)]
struct Recent {
    link: String,
    what: Sent,
}

#[derive(Clone, Debug, PartialEq)]
enum Sent {
    /// Waiting for the user on this computer (the token of the waiting download).
    Waiting(u64),
    Download(i64),
    Video(u64),
    /// The user said no on this computer.
    Declined,
    /// Not taken, and why (the message the app shows).
    Refused(String),
}

/// What the page's tasks share.
struct Served {
    key: String,
    manager: Weak<Inner>,
    connections: AtomicUsize,
    /// Wrong addresses: the minute, and how many.
    wrong: Mutex<(u64, u32)>,
}

fn minute() -> u64 {
    (finish_by::now_secs().max(0) as u64) / 60
}

impl DownloadManager {
    /// Settings > Network > Send links from your phone.
    pub fn phone_link(&self) -> PhoneLinkDto {
        let p = self.inner.phone.lock().unwrap();
        let addresses = match (p.listening_port, &p.key) {
            (Some(port), Some(key)) => page_hosts(&self.inner.cfg)
                .into_iter()
                .map(|ip| {
                    let url = format!("http://{ip}:{port}/p/{key}");
                    PhoneAddressDto { qr: qr_rows(&url), url }
                })
                .collect(),
            _ => Vec::new(),
        };
        PhoneLinkDto {
            on: p.on,
            ask: p.ask,
            listening: p.serving.is_some(),
            port: p.listening_port,
            port_busy: p.port_busy,
            port_moved: p.port_moved,
            addresses,
            key_kept: self.inner.sealer.is_some(),
        }
    }

    pub async fn set_phone_link(&self, req: SetPhoneLink) -> Result<PhoneLinkDto, ManagerError> {
        {
            let mut p = self.inner.phone.lock().unwrap();
            if let Some(on) = req.on {
                p.on = on;
                if on && p.key.is_none() {
                    p.key = Some(hex(&random::<KEY_BYTES>()));
                }
            }
            if let Some(ask) = req.ask {
                p.ask = ask;
            }
        }
        self.save_phone().await?;
        if req.on.is_some() {
            self.restart_phone().await;
        }
        Ok(self.phone_link())
    }

    /// Another secret: the address the phone has stops working (scan the new code).
    pub async fn new_phone_link(&self) -> Result<PhoneLinkDto, ManagerError> {
        self.inner.phone.lock().unwrap().key = Some(hex(&random::<KEY_BYTES>()));
        self.save_phone().await?;
        self.restart_phone().await;
        Ok(self.phone_link())
    }

    async fn save_phone(&self) -> Result<(), ManagerError> {
        let (on, ask, key) = {
            let p = self.inner.phone.lock().unwrap();
            (p.on, p.ask, p.key.clone())
        };
        // Without a sealing key the secret is kept in memory only (a new one, to scan again, after a restart).
        let sealed = key.and_then(|k| self.inner.sealer.as_ref().map(|s| s.seal(k.as_bytes(), SECRET_CONTEXT))).unwrap_or_default();
        self.put_setting(ON_KEY, on.to_string()).await?;
        self.put_setting(ASK_KEY, ask.to_string()).await?;
        self.put_setting(SECRET_KEY, sealed).await?;
        Ok(())
    }

    /// Offer the page while it is on (with the secret of now); stop otherwise.
    pub(super) async fn restart_phone(&self) {
        let (old, key, saved) = {
            let mut p = self.inner.phone.lock().unwrap();
            p.port_busy = false;
            p.port_moved = false;
            p.listening_port = None;
            (p.serving.take(), p.on.then(|| p.key.clone()).flatten(), p.port)
        };
        if let Some((stop, _)) = old {
            stop.cancel();
            tokio::task::yield_now().await;
        }
        let Some(key) = key else { return };
        // Tests ask for any free port (0); the app for the one the phone knows.
        let want = if self.inner.cfg.phone_port == 0 { 0 } else { saved };
        let mut listener = None;
        for _ in 0..20 {
            match TcpListener::bind((Ipv4Addr::UNSPECIFIED, want)).await {
                Ok(l) => {
                    listener = Some(l);
                    break;
                }
                // The old listener may still be letting go of it.
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
        let mut moved = false;
        if listener.is_none() && want != 0 {
            listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).await.ok();
            moved = listener.is_some();
        }
        let Some(listener) = listener else {
            tracing::warn!("send links from your phone: could not listen on the home network");
            self.inner.phone.lock().unwrap().port_busy = true;
            return;
        };
        let port = listener.local_addr().map_or(0, |a| a.port());
        if moved {
            tracing::warn!(port, "send links from your phone: the usual port is used by another program; using another one");
            let _ = self.put_setting(PORT_KEY, port.to_string()).await;
        }
        let served =
            Arc::new(Served { key, manager: Arc::downgrade(&self.inner), connections: AtomicUsize::new(0), wrong: Mutex::new((0, 0)) });
        let stop = CancellationToken::new();
        tokio::spawn(serve(listener, served.clone(), stop.clone()));
        tracing::info!("send links from your phone: the page is open on the home network");
        let mut p = self.inner.phone.lock().unwrap();
        if p.on {
            p.serving = Some((stop, served));
            p.listening_port = Some(port);
            p.port_moved = moved;
            if moved {
                p.port = port;
            }
        } else {
            stop.cancel();
        }
    }

    pub(super) fn stop_phone(&self) {
        if let Some((stop, _)) = self.inner.phone.lock().unwrap().serving.take() {
            stop.cancel();
        }
    }

    /// A waiting download the user answered on this computer: what it became, for the phone's list.
    pub(super) fn phone_followed(&self, token: u64, became: Option<Became>) {
        let mut p = self.inner.phone.lock().unwrap();
        for r in p.recent.iter_mut().filter(|r| r.what == Sent::Waiting(token)) {
            r.what = match became {
                Some(Became::Download(id)) => Sent::Download(id),
                Some(Became::Video(id)) => Sent::Video(id),
                None => Sent::Declined,
            };
        }
    }

    /// The links in what the phone sent (the text of a share may have words around them): each downloaded, or put
    /// in front of the user. Returns how many were taken.
    async fn take_links(&self, text: &str) -> Result<usize, PageError> {
        let links = links_in(text);
        if links.is_empty() {
            return Err(PageError::NoLink);
        }
        if links.len() > MAX_LINKS_PER_SEND {
            return Err(PageError::TooMany);
        }
        let ask = {
            let mut p = self.inner.phone.lock().unwrap();
            let now = minute();
            if p.rate.0 != now {
                p.rate = (now, 0);
            }
            if p.rate.1 + links.len() as u32 > MAX_LINKS_PER_MINUTE {
                return Err(PageError::Busy);
            }
            p.rate.1 += links.len() as u32;
            p.ask
        };
        let (mut waiting, mut started) = (0u32, 0u32);
        for link in &links {
            let what = self.take_link(link, ask).await;
            match what {
                Sent::Waiting(_) => waiting += 1,
                Sent::Download(_) | Sent::Video(_) => started += 1,
                _ => {}
            }
            let shown = validate::url(link).map_or_else(|_| link.chars().take(200).collect(), |u| crate::intelligence::display_url(&u));
            let mut p = self.inner.phone.lock().unwrap();
            p.recent.push_front(Recent { link: shown, what });
            p.recent.truncate(RECENT);
        }
        tracing::info!(waiting, started, "links sent from a phone");
        self.emit(ManagerEvent::PhoneLinks { waiting, started });
        Ok(links.len())
    }

    async fn take_link(&self, link: &str, ask: bool) -> Sent {
        let url = match validate::url(link) {
            Ok(u) => u,
            Err(e) => return Sent::Refused(e.to_string()),
        };
        let stream = crate::is_stream_link(&url);
        let video = stream || media_engine::is_site_page(&url);
        let r = match (video, ask) {
            (true, true) => {
                self.add_pending_media_from(link, BrowserContext::default(), !stream, true).await.map(|p| Sent::Waiting(p.token))
            }
            (true, false) => {
                self.start_media(MediaRequest { url: link.to_string(), ..Default::default() }).await.map(|j| Sent::Video(j.id))
            }
            (false, true) => self
                .add_pending_from(
                    NewDownload { url: link.to_string(), ..Default::default() },
                    BrowserContext::default(),
                    false,
                    pending::Via::Phone,
                )
                .await
                .map(|p| Sent::Waiting(p.token)),
            (false, false) => {
                self.create_download(NewDownload { url: link.to_string(), ..Default::default() }).await.map(|d| Sent::Download(d.id))
            }
        };
        r.unwrap_or_else(|e| Sent::Refused(e.to_string()))
    }

    /// What the phone's page lists: the last links sent, newest first, each with where it is now.
    async fn recent_lines(&self) -> Vec<(String, Status)> {
        let recent: Vec<Recent> = self.inner.phone.lock().unwrap().recent.iter().cloned().collect();
        let pending: Vec<u64> = self.list_pending().iter().map(|p| p.token).collect();
        let media = self.list_media();
        let mut out = Vec::new();
        for r in recent {
            let status = match &r.what {
                Sent::Waiting(t) if pending.contains(t) => Status::Waiting,
                Sent::Waiting(_) | Sent::Declined => Status::Declined,
                Sent::Refused(why) => Status::Refused(why.clone()),
                Sent::Download(id) => match self.get_download(*id).await {
                    Ok(d) => match d.status {
                        DownloadStatus::Queued => Status::Queued,
                        DownloadStatus::Downloading => {
                            Status::Downloading(d.total_size.filter(|t| *t > 0).map(|t| (d.downloaded.min(t) * 100 / t) as u8))
                        }
                        DownloadStatus::Paused => Status::Paused,
                        DownloadStatus::Verifying => Status::Checking,
                        DownloadStatus::Completed => Status::Done,
                        DownloadStatus::Failed => Status::Failed,
                        DownloadStatus::Cancelled => Status::Cancelled,
                    },
                    Err(_) => Status::Gone,
                },
                Sent::Video(id) => match media.iter().find(|j| j.id == *id) {
                    Some(j) => match j.status {
                        MediaStatus::Queued => Status::Queued,
                        MediaStatus::Preparing | MediaStatus::Downloading | MediaStatus::Combining => {
                            Status::Downloading(j.percent.map(|p| p.clamp(0.0, 100.0) as u8))
                        }
                        MediaStatus::Paused => Status::Paused,
                        MediaStatus::Completed => Status::Done,
                        MediaStatus::Failed => Status::Failed,
                        MediaStatus::Cancelled => Status::Cancelled,
                    },
                    None => Status::Gone,
                },
            };
            out.push((r.link, status));
        }
        out
    }
}

/// What a waiting download became once the user answered.
pub(super) enum Became {
    Download(i64),
    Video(u64),
}

#[derive(Debug, PartialEq)]
enum PageError {
    NoLink,
    TooMany,
    Busy,
}

impl PageError {
    fn code(&self) -> &'static str {
        match self {
            PageError::NoLink => "none",
            PageError::TooMany => "many",
            PageError::Busy => "busy",
        }
    }
}

#[derive(Debug, PartialEq)]
enum Status {
    Waiting,
    Queued,
    Downloading(Option<u8>),
    Paused,
    Checking,
    Done,
    Failed,
    Cancelled,
    Declined,
    Refused(String),
    Gone,
}

/// The links in a text: words that start with `http://` or `https://` (any case), each once, in order.
fn links_in(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        let lower = word.to_ascii_lowercase();
        let Some(at) = lower.find("http://").or_else(|| lower.find("https://")) else { continue };
        // A link in brackets or quotes, or ending a sentence.
        let link = word[at..].trim_end_matches(['.', ',', ';', ')', ']', '>', '"', '\'', '!', '?']);
        if !link.is_empty() && !out.iter().any(|l| l == link) {
            out.push(link.to_string());
        }
    }
    out
}

/// This computer's addresses on its home networks, the likeliest first (a router's usual ranges before the
/// others), without the virtual networks of containers and virtual machines.
fn page_hosts(cfg: &ManagerConfig) -> Vec<IpAddr> {
    if let Some(hosts) = &cfg.phone_hosts {
        return hosts.clone();
    }
    let nets = sysinfo::Networks::new_with_refreshed_list();
    let mut out: Vec<Ipv4Addr> = Vec::new();
    for (name, n) in &nets {
        let lname = name.to_ascii_lowercase();
        if ["docker", "br-", "veth", "virbr", "vethernet", "vmnet", "vboxnet", "virtualbox", "lo", "tailscale", "zt", "utun", "tun", "wg"]
            .iter()
            .any(|p| lname.starts_with(p))
        {
            continue;
        }
        for ip in n.ip_networks() {
            if let IpAddr::V4(a) = ip.addr {
                if a.is_private() && !out.contains(&a) {
                    out.push(a);
                }
            }
        }
    }
    out.sort_by_key(|a| match a.octets() {
        [192, 168, ..] => 0,
        [10, ..] => 1,
        _ => 2,
    });
    out.into_iter().map(IpAddr::V4).collect()
}

/// A QR code of the address, row by row (`1` dark, `0` light), for the settings page to draw.
fn qr_rows(text: &str) -> Vec<String> {
    let Ok(code) = qrcode::QrCode::with_error_correction_level(text.as_bytes(), qrcode::EcLevel::M) else { return Vec::new() };
    let w = code.width();
    let colors = code.to_colors();
    colors.chunks(w).map(|row| row.iter().map(|c| if *c == qrcode::Color::Dark { '1' } else { '0' }).collect()).collect()
}

/// The page's connections, one request each.
async fn serve(listener: TcpListener, served: Arc<Served>, stop: CancellationToken) {
    loop {
        let (stream, from) = tokio::select! {
            _ = stop.cancelled() => return,
            r = listener.accept() => match r {
                Ok(r) => r,
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            },
        };
        if !is_home_address(from.ip()) {
            continue; // dropped: never answered outside the home network
        }
        if served.connections.fetch_add(1, Ordering::Relaxed) >= MAX_CONNECTIONS {
            served.connections.fetch_sub(1, Ordering::Relaxed);
            continue;
        }
        let (served, stop) = (served.clone(), stop.clone());
        tokio::spawn(async move {
            tokio::select! {
                _ = stop.cancelled() => {}
                _ = tokio::time::timeout(READ_WAIT * 2, serve_one(stream, &served)) => {}
            }
            served.connections.fetch_sub(1, Ordering::Relaxed);
        });
    }
}

/// A request to the page, read.
#[derive(Debug, PartialEq)]
pub(super) struct PageRequest {
    pub post: bool,
    pub path: String,
    pub query: String,
    pub host: String,
    pub origin: Option<String>,
    pub content_type: String,
    pub content_length: usize,
    pub language: String,
}

/// The request's head, if it is a request the page answers at all (`GET` or `POST`, a path, a `Host`).
pub(super) fn parse_head(head: &str) -> Option<PageRequest> {
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, target) = (first.next()?, first.next()?);
    let post = match method {
        "GET" => false,
        "POST" => true,
        _ => return None,
    };
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut req = PageRequest {
        post,
        path: path.to_string(),
        query: query.to_string(),
        host: String::new(),
        origin: None,
        content_type: String::new(),
        content_length: 0,
        language: String::new(),
    };
    for line in lines {
        let Some((name, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "host" => req.host = value.to_string(),
            "origin" => req.origin = Some(value.to_string()),
            "content-type" => req.content_type = value.to_ascii_lowercase(),
            "content-length" => req.content_length = value.parse().ok()?,
            "accept-language" => req.language = value.to_string(),
            "transfer-encoding" => return None, // only plain bodies of a known length
            _ => {}
        }
    }
    (!req.host.is_empty()).then_some(req)
}

/// The `Host` asked for is this computer by its address (an IP, with or without the port), never a name.
pub(super) fn host_is_address(host: &str) -> bool {
    if host.parse::<std::net::SocketAddr>().is_ok() || host.parse::<IpAddr>().is_ok() {
        return true;
    }
    host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).is_some_and(|h| h.parse::<std::net::Ipv6Addr>().is_ok())
}

/// A field of a form (`application/x-www-form-urlencoded`).
fn form_field(body: &str, name: &str) -> Option<String> {
    body.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        (k == name).then(|| http_client::percent_decode(&v.replace('+', " ")).unwrap_or_default())
    })
}

fn query_field<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| pair.split_once('=').filter(|(k, _)| *k == name).map(|(_, v)| v))
}

async fn serve_one(mut stream: TcpStream, served: &Served) {
    let mut buf = Vec::new();
    let read = tokio::time::timeout(READ_WAIT, async {
        let mut chunk = [0u8; 2048];
        loop {
            if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                return Some(end + 4);
            }
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 || buf.len() + n > HEAD_LIMIT + BODY_LIMIT {
                return None;
            }
            buf.extend_from_slice(&chunk[..n]);
            if buf.len() > HEAD_LIMIT && !buf[..HEAD_LIMIT].windows(4).any(|w| w == b"\r\n\r\n") {
                return None;
            }
        }
    })
    .await;
    let Ok(Some(head_end)) = read else { return };
    let Some(req) = parse_head(&String::from_utf8_lossy(&buf[..head_end])) else {
        let _ = stream.write_all(&plain("400 Bad Request")).await;
        return;
    };
    if !host_is_address(&req.host) {
        let _ = stream.write_all(&plain("421 Misdirected Request")).await;
        return;
    }
    let now = minute();
    let locked = {
        let w = served.wrong.lock().unwrap();
        w.0 == now && w.1 >= MAX_WRONG_PER_MINUTE
    };
    if locked {
        let _ = stream.write_all(&plain("429 Too Many Requests")).await;
        return;
    }
    let page = format!("/p/{}", served.key);
    if !(req.path.len() == page.len() && same(&req.path, &page)) {
        if req.path != "/favicon.ico" {
            let mut w = served.wrong.lock().unwrap();
            if w.0 != now {
                *w = (now, 0);
            }
            w.1 += 1;
        }
        let _ = stream.write_all(&plain("404 Not Found")).await;
        return;
    }
    let Some(inner) = served.manager.upgrade() else { return };
    let manager = DownloadManager { inner };
    let lang = Lang::of(&req.language);
    if req.post {
        // A form from this page only: never another site's (its Origin would say so), never a large body.
        let from_here = req.origin.as_deref().is_none_or(|o| o == format!("http://{}", req.host));
        if !from_here || !req.content_type.starts_with("application/x-www-form-urlencoded") || req.content_length > BODY_LIMIT {
            let _ = stream.write_all(&plain("400 Bad Request")).await;
            return;
        }
        let mut body = buf[head_end..].to_vec();
        let got = tokio::time::timeout(READ_WAIT, async {
            let mut chunk = [0u8; 2048];
            while body.len() < req.content_length {
                let n = stream.read(&mut chunk).await.ok()?;
                if n == 0 {
                    return None;
                }
                body.extend_from_slice(&chunk[..n]);
            }
            Some(())
        })
        .await;
        if !matches!(got, Ok(Some(()))) || body.len() > req.content_length {
            let _ = stream.write_all(&plain("400 Bad Request")).await;
            return;
        }
        let text = form_field(&String::from_utf8_lossy(&body), "links").unwrap_or_default();
        let to = match manager.take_links(&text).await {
            Ok(n) => format!("{page}?sent={n}"),
            Err(e) => format!("{page}?error={}", e.code()),
        };
        // After a send, the page is loaded again (reloading it never sends twice).
        let reply = format!(
            "HTTP/1.1 303 See Other\r\nLocation: {to}\r\nContent-Length: 0\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n"
        );
        let _ = stream.write_all(reply.as_bytes()).await;
        return;
    }
    let banner = if let Some(n) = query_field(&req.query, "sent").and_then(|n| n.parse::<usize>().ok()) {
        Some((false, lang.t(T::Sent).replace("{n}", &n.min(MAX_LINKS_PER_SEND).to_string())))
    } else {
        match query_field(&req.query, "error") {
            Some("none") => Some((true, lang.t(T::NoLink).to_string())),
            Some("many") => Some((true, lang.t(T::TooMany).replace("{n}", &MAX_LINKS_PER_SEND.to_string()))),
            Some("busy") => Some((true, lang.t(T::Busy).to_string())),
            _ => None,
        }
    };
    let ask = manager.inner.phone.lock().unwrap().ask;
    let html = render_page(lang, &manager.home_computer_name(), ask, banner, &manager.recent_lines().await, &page);
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nContent-Security-Policy: {CSP}\r\nConnection: close\r\n\r\n",
        html.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(html.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// The page runs nothing and loads nothing: its own styles, and its form sent to itself.
pub(super) const CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'";

fn plain(status: &str) -> Vec<u8> {
    format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes()
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn render_page(lang: Lang, computer: &str, ask: bool, banner: Option<(bool, String)>, recent: &[(String, Status)], page: &str) -> String {
    let t = |k| lang.t(k);
    let mut html = String::new();
    html.push_str(&format!(
        "<!DOCTYPE html><html lang=\"{}\" dir=\"{}\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><meta name=\"color-scheme\" content=\"light dark\"><meta name=\"referrer\" content=\"no-referrer\"><title>{}</title><style>{STYLE}</style></head><body><main>",
        lang.code(),
        if lang == Lang::Ar { "rtl" } else { "ltr" },
        escape(&t(T::Title).replace("{computer}", computer)),
    ));
    html.push_str(&format!("<h1>{}</h1>", escape(&t(T::Title).replace("{computer}", computer))));
    if let Some((bad, text)) = banner {
        html.push_str(&format!("<p class=\"note {}\" role=\"status\">{}</p>", if bad { "bad" } else { "good" }, escape(&text)));
    }
    html.push_str(&format!(
        "<form method=\"post\" action=\"{page}\"><label for=\"links\">{}</label><textarea id=\"links\" name=\"links\" rows=\"4\" required autofocus placeholder=\"https://\"></textarea><button type=\"submit\">{}</button></form>",
        escape(t(T::Paste)),
        escape(t(T::Send)),
    ));
    html.push_str(&format!("<p class=\"hint\">{}</p>", escape(t(if ask { T::AskNote } else { T::StartNote }))));
    if !recent.is_empty() {
        html.push_str(&format!("<h2>{}</h2><ul>", escape(t(T::Recent))));
        for (link, status) in recent {
            let (class, text) = match status {
                Status::Waiting => ("wait", t(T::Waiting).to_string()),
                Status::Queued => ("wait", t(T::Queued).to_string()),
                Status::Downloading(Some(p)) => ("run", format!("{} {p} %", t(T::Downloading))),
                Status::Downloading(None) => ("run", t(T::Downloading).to_string()),
                Status::Paused => ("wait", t(T::Paused).to_string()),
                Status::Checking => ("run", t(T::Checking).to_string()),
                Status::Done => ("good", t(T::Done).to_string()),
                Status::Failed => ("bad", t(T::Failed).to_string()),
                Status::Cancelled => ("off", t(T::Cancelled).to_string()),
                Status::Declined => ("off", t(T::Declined).to_string()),
                Status::Refused(why) => ("bad", format!("{}: {why}", t(T::Refused))),
                Status::Gone => ("off", t(T::Gone).to_string()),
            };
            html.push_str(&format!(
                "<li><span class=\"link\" dir=\"ltr\">{}</span><span class=\"st {class}\">{}</span></li>",
                escape(link),
                escape(&text)
            ));
        }
        html.push_str(&format!("</ul><p><a class=\"again\" href=\"{page}\">{}</a></p>", escape(t(T::Refresh))));
    }
    html.push_str(&format!("<p class=\"hint\">{}</p></main></body></html>", escape(t(T::Tip))));
    html
}

const STYLE: &str = "*{box-sizing:border-box}body{margin:0;font:16px/1.45 system-ui,-apple-system,'Segoe UI',Roboto,sans-serif;background:#f4f5f8;color:#16181d}main{max-width:560px;margin:0 auto;padding:20px 16px 32px}h1{font-size:1.3rem;margin:.2em 0 .8em}h2{font-size:1rem;margin:1.6em 0 .5em}label{display:block;font-weight:600;margin-bottom:6px}textarea{width:100%;font:inherit;padding:12px;border-radius:10px;border:1px solid #c5c9d3;background:#fff;color:inherit;resize:vertical}button{margin-top:10px;width:100%;font:inherit;font-weight:600;padding:13px;border:0;border-radius:10px;background:#3b6cf6;color:#fff}.hint{color:#5c6270;font-size:.9rem}.note{padding:10px 12px;border-radius:10px}.note.good{background:#dcf5e5;color:#11592d}.note.bad{background:#fde2e1;color:#8a1c17}ul{list-style:none;padding:0;margin:0}li{display:flex;flex-direction:column;gap:2px;padding:10px 0;border-bottom:1px solid #dde0e6}.link{overflow-wrap:anywhere;font-size:.9rem}.st{font-size:.85rem;font-weight:600}.st.good{color:#178a43}.st.bad{color:#c0322b}.st.run{color:#3b6cf6}.st.wait{color:#a26a00}.st.off{color:#6b7180}.again{color:#3b6cf6}@media (prefers-color-scheme:dark){body{background:#111318;color:#e8eaef}textarea{background:#1b1e25;border-color:#353a46}.hint{color:#9aa1b0}li{border-color:#2a2e38}.note.good{background:#163a25;color:#a6e9bf}.note.bad{background:#41201f;color:#ffb4ae}.st.good{color:#5fd38c}.st.bad{color:#ff8a80}.st.run,.again{color:#7d9dff}.st.wait{color:#f0b54a}.st.off{color:#9aa1b0}}";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Lang {
    En,
    Fr,
    Ar,
    Es,
    PtBr,
    De,
    Ru,
    Tr,
}

#[derive(Clone, Copy)]
enum T {
    Title,
    Paste,
    Send,
    AskNote,
    StartNote,
    Sent,
    NoLink,
    TooMany,
    Busy,
    Recent,
    Refresh,
    Waiting,
    Queued,
    Downloading,
    Paused,
    Checking,
    Done,
    Failed,
    Cancelled,
    Declined,
    Refused,
    Gone,
    Tip,
}

impl Lang {
    /// The phone's first language VeloxFetch speaks (`Accept-Language`), else English.
    fn of(accept: &str) -> Lang {
        for part in accept.split(',') {
            let tag = part.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
            let main = tag.split(['-', '_']).next().unwrap_or("");
            let lang = match main {
                "en" => Lang::En,
                "fr" => Lang::Fr,
                "ar" => Lang::Ar,
                "es" => Lang::Es,
                "pt" => Lang::PtBr,
                "de" => Lang::De,
                "ru" => Lang::Ru,
                "tr" => Lang::Tr,
                _ => continue,
            };
            return lang;
        }
        Lang::En
    }

    fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Fr => "fr",
            Lang::Ar => "ar",
            Lang::Es => "es",
            Lang::PtBr => "pt-BR",
            Lang::De => "de",
            Lang::Ru => "ru",
            Lang::Tr => "tr",
        }
    }

    fn t(self, k: T) -> &'static str {
        let row: [&'static str; 8] = match k {
            T::Title => [
                "Send to {computer}",
                "Envoyer à {computer}",
                "إرسال إلى {computer}",
                "Enviar a {computer}",
                "Enviar para {computer}",
                "An {computer} senden",
                "Отправить на {computer}",
                "{computer} bilgisayarına gönder",
            ],
            T::Paste => [
                "Paste one or more links",
                "Collez un ou plusieurs liens",
                "الصق رابطًا أو أكثر",
                "Pega uno o varios enlaces",
                "Cole um ou mais links",
                "Einen oder mehrere Links einfügen",
                "Вставьте одну или несколько ссылок",
                "Bir veya daha fazla bağlantı yapıştırın",
            ],
            T::Send => ["Send", "Envoyer", "إرسال", "Enviar", "Enviar", "Senden", "Отправить", "Gönder"],
            T::AskNote => [
                "Each link waits for you to confirm it on the computer.",
                "Chaque lien attend votre confirmation sur l'ordinateur.",
                "ينتظر كل رابط تأكيدك على الكمبيوتر.",
                "Cada enlace espera a que lo confirmes en el ordenador.",
                "Cada link espera você confirmar no computador.",
                "Jeder Link wartet, bis du ihn am Computer bestätigst.",
                "Каждая ссылка ждёт вашего подтверждения на компьютере.",
                "Her bağlantı, bilgisayarda onaylamanızı bekler.",
            ],
            T::StartNote => [
                "Downloads start on the computer right away.",
                "Les téléchargements démarrent tout de suite sur l'ordinateur.",
                "تبدأ التنزيلات على الكمبيوتر فورًا.",
                "Las descargas empiezan en el ordenador enseguida.",
                "Os downloads começam no computador na hora.",
                "Downloads starten sofort auf dem Computer.",
                "Загрузки сразу начинаются на компьютере.",
                "İndirmeler bilgisayarda hemen başlar.",
            ],
            T::Sent => [
                "Sent: {n}",
                "Envoyé : {n}",
                "تم الإرسال: {n}",
                "Enviado: {n}",
                "Enviado: {n}",
                "Gesendet: {n}",
                "Отправлено: {n}",
                "Gönderildi: {n}",
            ],
            T::NoLink => [
                "No link found: paste a link that starts with http:// or https://",
                "Aucun lien trouvé : collez un lien qui commence par http:// ou https://",
                "لم يُعثر على رابط: الصق رابطًا يبدأ بـ http:// أو https://",
                "No se encontró ningún enlace: pega uno que empiece por http:// o https://",
                "Nenhum link encontrado: cole um link que comece com http:// ou https://",
                "Kein Link gefunden: Füge einen Link ein, der mit http:// oder https:// beginnt",
                "Ссылка не найдена: вставьте ссылку, которая начинается с http:// или https://",
                "Bağlantı bulunamadı: http:// veya https:// ile başlayan bir bağlantı yapıştırın",
            ],
            T::TooMany => [
                "At most {n} links at a time",
                "{n} liens au maximum à la fois",
                "{n} روابط كحد أقصى في المرة الواحدة",
                "Como máximo {n} enlaces a la vez",
                "No máximo {n} links por vez",
                "Höchstens {n} Links auf einmal",
                "Не больше {n} ссылок за раз",
                "Bir seferde en fazla {n} bağlantı",
            ],
            T::Busy => [
                "Too many links in a short time: wait a minute and try again",
                "Trop de liens en peu de temps : attendez une minute et réessayez",
                "روابط كثيرة في وقت قصير: انتظر دقيقة وحاول مرة أخرى",
                "Demasiados enlaces en poco tiempo: espera un minuto y vuelve a intentarlo",
                "Links demais em pouco tempo: espere um minuto e tente de novo",
                "Zu viele Links in kurzer Zeit: Warte eine Minute und versuche es erneut",
                "Слишком много ссылок за короткое время: подождите минуту и попробуйте снова",
                "Kısa sürede çok fazla bağlantı: bir dakika bekleyip tekrar deneyin",
            ],
            T::Recent => [
                "Sent from your phone",
                "Envoyés depuis votre téléphone",
                "أُرسلت من هاتفك",
                "Enviados desde tu teléfono",
                "Enviados do seu celular",
                "Von deinem Handy gesendet",
                "Отправлено с телефона",
                "Telefonunuzdan gönderilenler",
            ],
            T::Refresh => ["Refresh", "Actualiser", "تحديث", "Actualizar", "Atualizar", "Aktualisieren", "Обновить", "Yenile"],
            T::Waiting => [
                "Waiting for you on the computer",
                "En attente de vous sur l'ordinateur",
                "بانتظارك على الكمبيوتر",
                "Esperándote en el ordenador",
                "Esperando você no computador",
                "Wartet auf dich am Computer",
                "Ждёт вас на компьютере",
                "Bilgisayarda sizi bekliyor",
            ],
            T::Queued => {
                ["In the queue", "Dans la file", "في قائمة الانتظار", "En la cola", "Na fila", "In der Warteschlange", "В очереди", "Sırada"]
            }
            T::Downloading => {
                ["Downloading", "Téléchargement", "جارٍ التنزيل", "Descargando", "Baixando", "Wird geladen", "Загрузка", "İndiriliyor"]
            }
            T::Paused => ["Paused", "En pause", "متوقف مؤقتًا", "En pausa", "Pausado", "Pausiert", "Приостановлено", "Duraklatıldı"],
            T::Checking => {
                ["Checking", "Vérification", "جارٍ التحقق", "Comprobando", "Verificando", "Wird geprüft", "Проверка", "Denetleniyor"]
            }
            T::Done => ["Done", "Terminé", "اكتمل", "Listo", "Concluído", "Fertig", "Готово", "Tamamlandı"],
            T::Failed => ["Failed", "Échec", "فشل", "Error", "Falhou", "Fehlgeschlagen", "Ошибка", "Başarısız"],
            T::Cancelled => ["Cancelled", "Annulé", "أُلغي", "Cancelado", "Cancelado", "Abgebrochen", "Отменено", "İptal edildi"],
            T::Declined => [
                "Not downloaded",
                "Non téléchargé",
                "لم يُنزَّل",
                "No descargado",
                "Não baixado",
                "Nicht heruntergeladen",
                "Не загружено",
                "İndirilmedi",
            ],
            T::Refused => {
                ["Not accepted", "Refusé", "غير مقبول", "No aceptado", "Não aceito", "Nicht angenommen", "Не принято", "Kabul edilmedi"]
            }
            T::Gone => [
                "Removed from the list",
                "Retiré de la liste",
                "أُزيل من القائمة",
                "Quitado de la lista",
                "Removido da lista",
                "Aus der Liste entfernt",
                "Удалено из списка",
                "Listeden kaldırıldı",
            ],
            T::Tip => [
                "Tip: add this page to your home screen to send links in one tap.",
                "Astuce : ajoutez cette page à votre écran d'accueil pour envoyer des liens d'un geste.",
                "نصيحة: أضف هذه الصفحة إلى شاشتك الرئيسية لإرسال الروابط بلمسة واحدة.",
                "Consejo: añade esta página a tu pantalla de inicio para enviar enlaces con un toque.",
                "Dica: adicione esta página à tela inicial para enviar links com um toque.",
                "Tipp: Füge diese Seite zum Startbildschirm hinzu, um Links mit einem Tippen zu senden.",
                "Совет: добавьте эту страницу на главный экран, чтобы отправлять ссылки одним касанием.",
                "İpucu: Bağlantıları tek dokunuşla göndermek için bu sayfayı ana ekranınıza ekleyin.",
            ],
        };
        row[self as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_found_in_what_a_phone_shares() {
        assert_eq!(links_in("Look at this: https://example.com/a.zip!"), vec!["https://example.com/a.zip"]);
        assert_eq!(
            links_in("HTTPS://A.example/x\nhttp://b.example/y (http://b.example/y)"),
            vec!["HTTPS://A.example/x", "http://b.example/y"]
        );
        assert!(links_in("no link here, ftp://x.example/y").is_empty());
        assert_eq!(links_in("<https://example.com/f.iso>"), vec!["https://example.com/f.iso"]);
    }

    #[test]
    fn requests_are_read_strictly() {
        let r = parse_head("POST /p/abc?x=1 HTTP/1.1\r\nHost: 192.168.1.5:47322\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 12\r\nAccept-Language: fr-FR,fr;q=0.9\r\n\r\n").unwrap();
        assert!(r.post);
        assert_eq!((r.path.as_str(), r.query.as_str(), r.content_length), ("/p/abc", "x=1", 12));
        assert_eq!(Lang::of(&r.language), Lang::Fr);
        assert!(parse_head("PUT /p/abc HTTP/1.1\r\nHost: 192.168.1.5\r\n\r\n").is_none());
        assert!(parse_head("GET /p/abc HTTP/1.1\r\n\r\n").is_none(), "a Host is needed");
        assert!(parse_head("POST /p/abc HTTP/1.1\r\nHost: 192.168.1.5\r\nTransfer-Encoding: chunked\r\n\r\n").is_none());
        assert!(parse_head("POST /p/abc HTTP/1.1\r\nHost: 192.168.1.5\r\nContent-Length: lots\r\n\r\n").is_none());
    }

    #[test]
    fn only_this_computer_by_its_address_is_answered() {
        assert!(host_is_address("192.168.1.5:47322"));
        assert!(host_is_address("10.0.0.2"));
        assert!(host_is_address("[fe80::1]:47322"));
        assert!(host_is_address("[fd00::5]"));
        assert!(!host_is_address("evil.example:47322"));
        assert!(!host_is_address("my-pc.local"));
        assert!(!host_is_address(""));
    }

    #[test]
    fn a_form_is_read_as_typed() {
        assert_eq!(form_field("links=https%3A%2F%2Fa.example%2Fx+y&z=1", "links").as_deref(), Some("https://a.example/x y"));
        assert_eq!(form_field("a=1", "links"), None);
        assert_eq!(query_field("sent=3&x=1", "sent"), Some("3"));
    }

    #[test]
    fn the_page_shows_nothing_as_markup() {
        let html = render_page(
            Lang::En,
            "<b>pc</b>",
            true,
            Some((true, "x".into())),
            &[("https://a.example/<script>".into(), Status::Refused("bad \"url\"".into()))],
            "/p/0123",
        );
        assert!(!html.contains("<script>") && !html.contains("<b>pc"));
        assert!(html.contains("&lt;b&gt;pc&lt;/b&gt;") && html.contains("&quot;url&quot;"));
        assert!(!html.contains("<script") && !html.contains(" src=") && !html.contains("http-equiv"));
        let ar = render_page(Lang::Ar, "pc", false, None, &[], "/p/0123");
        assert!(ar.contains("dir=\"rtl\""));
    }

    #[test]
    fn every_language_has_every_text() {
        for lang in [Lang::En, Lang::Fr, Lang::Ar, Lang::Es, Lang::PtBr, Lang::De, Lang::Ru, Lang::Tr] {
            for k in [T::Title, T::Sent, T::TooMany] {
                let s = lang.t(k);
                assert!(s.contains("{computer}") || s.contains("{n}"), "{lang:?}: {s}");
            }
        }
        assert_eq!(Lang::of("pt-BR,pt;q=0.9"), Lang::PtBr);
        assert_eq!(Lang::of("ja,ar;q=0.5"), Lang::Ar);
        assert_eq!(Lang::of("ja"), Lang::En);
    }

    #[test]
    fn the_qr_code_is_square() {
        let rows = qr_rows("http://192.168.1.20:47322/p/0123456789abcdef0123456789abcdef");
        assert!(rows.len() >= 21);
        assert!(rows.iter().all(|r| r.len() == rows.len() && r.bytes().all(|b| b == b'0' || b == b'1')));
    }

    #[test]
    fn secrets() {
        let k = hex(&random::<KEY_BYTES>());
        assert!(valid_key(&k));
        assert!(!valid_key(&k[1..]));
        assert!(!valid_key(&"g".repeat(KEY_BYTES * 2)));
        assert!(!valid_key(&"A".repeat(KEY_BYTES * 2)));
    }
}
