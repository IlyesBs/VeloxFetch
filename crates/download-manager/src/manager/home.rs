//! Download once for the whole house (Settings > Home network): a file another computer at home already downloaded
//! comes from it, at the speed of the home network, instead of from the internet again.
//!
//! * Off until the user turns it on, in two parts of their own: "share my downloads" (this computer answers the
//!   others) and "get files from my other computers first" (this computer asks them). Nothing is sent or listened
//!   for while both are off.
//! * A home code, made on one computer and typed on the others, is the only way in: every message is signed with a
//!   key made from it, and a computer without it is never answered. The code is sealed on disk like the proxy
//!   password.
//! * A new download asks once, before its first byte (one broadcast on the home network, answered within
//!   [`ASK_WAIT`]): "who has this link, at this size and this version (the server's version tag)?". The question
//!   never shows the link: only a signature of it, that only a computer with the code and the same link can make.
//! * A computer that has it answers with a ticket: one file, for the computer that asked only, for a short while.
//!   The bytes come over plain HTTP ranged requests, like a server's, and the engine checks them like any (sizes,
//!   joins). Then they are compared with the internet's file at several places picked at random
//!   (`downloader_core`'s `copy_from_computer`): a copy that differs anywhere looked at is thrown away and the file
//!   comes from the internet. A checksum given by the user or the publisher is checked as always.
//! * What is shared: finished downloads, still in their place, at the size they were downloaded at, inside the
//!   download folders; and the files of the folders the user chose to share (`home_files.rs`): one a browser or
//!   another app saved is found by the link the browser wrote on it, and compared with the internet's file the same
//!   way. A computer only gets a file whose link it already has, except from those chosen folders, whose list the
//!   other computers of the home can see (and copy from) when the user asks.
//! * The home network is trusted for privacy like a shared printer: the transfer itself is not encrypted.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::AtomicUsize;
use std::sync::Weak;

use downloader_core::{ClientConfig, LocalFinder, LocalQuery, LocalSource};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio_util::sync::CancellationToken;
use url::Url;

use super::*;

const SHARE_KEY: &str = "home.share";
const USE_KEY: &str = "home.use";
const CODE_KEY: &str = "home.code";
const NAME_KEY: &str = "home.name";
const SAVED_KEY: &str = "home.saved";
const CODE_CONTEXT: &str = "home-code";
/// The port every computer listens on for questions (the same on all of them: they find each other through it).
pub const HOME_PORT: u16 = 47321;
/// How long a new download waits for an answer before it goes to the internet.
const ASK_WAIT: Duration = Duration::from_millis(1200);
/// How long "Find my computers" listens for answers.
const FIND_WAIT: Duration = Duration::from_millis(1500);
/// A ticket stays valid this long after its last use.
const TICKET_LIFE: Duration = Duration::from_secs(15 * 60);
const MAX_TICKETS: usize = 256;
/// Transfers served at once, at most.
const MAX_CONNECTIONS: usize = 32;
/// Questions answered per second, at most (a flood is ignored).
const MAX_QUESTIONS_PER_SEC: u32 = 50;
/// A question older (or newer) than this is ignored: it cannot be played again later.
const CLOCK_SKEW_SECS: i64 = 300;
const SEEN_NONCES: usize = 1024;
const MAX_PACKET: usize = 1400;
/// The request of a transfer: its size, and how long it may take to come.
const HEAD_LIMIT: usize = 8 * 1024;
const HEAD_WAIT: Duration = Duration::from_secs(5);
/// The list of finished downloads is read again after this long.
const INDEX_LIFE: Duration = Duration::from_secs(10);
pub const MAX_COMPUTER_NAME: usize = 40;
/// A home code: 15 random bytes, 24 letters and digits in groups of four.
const CODE_BYTES: usize = 15;
const CODE_LEN: usize = 24;
/// Crockford's letters: no I, L, O or U (read as 1, 1, 0 and V), nothing that looks like something else.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

type HmacSha256 = Hmac<Sha256>;

pub(super) fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::getrandom(&mut b).expect("the system's random numbers");
    b
}

pub(super) fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// A new home code, `XXXX-XXXX-XXXX-XXXX-XXXX-XXXX`.
pub(super) fn new_code() -> String {
    let bytes = random::<CODE_BYTES>();
    let mut bits = 0u32;
    let mut n = 0;
    let mut out = String::new();
    for b in bytes {
        bits = (bits << 8) | u32::from(b);
        n += 8;
        while n >= 5 {
            n -= 5;
            out.push(ALPHABET[((bits >> n) & 31) as usize] as char);
        }
    }
    group(&out)
}

fn group(code: &str) -> String {
    code.as_bytes().chunks(4).map(|c| std::str::from_utf8(c).unwrap_or_default()).collect::<Vec<_>>().join("-")
}

/// A code as typed (any case, spaces or dashes, the letters that look like digits) in its one written form, or `None`.
pub(super) fn normalize_code(input: &str) -> Option<String> {
    let mut out = String::new();
    for c in input.chars() {
        let c = match c.to_ascii_uppercase() {
            ' ' | '-' | '\t' => continue,
            'O' => '0',
            'I' | 'L' => '1',
            'U' => 'V',
            c => c,
        };
        if !c.is_ascii() || !ALPHABET.contains(&(c as u8)) {
            return None;
        }
        out.push(c);
    }
    (out.len() == CODE_LEN).then(|| group(&out))
}

/// The key every message is signed with, made from the code.
fn key_of(code: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"velox-home-v1\0");
    h.update(code.as_bytes());
    h.finalize().into()
}

fn sign(key: &[u8; 32], parts: &[&str]) -> String {
    let mut m = <HmacSha256 as Mac>::new_from_slice(key).expect("any key length");
    for p in parts {
        m.update(&(p.len() as u64).to_be_bytes());
        m.update(p.as_bytes());
    }
    hex(&m.finalize().into_bytes())
}

pub(super) fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The household's name on the wire: computers with another code ignore the message at once.
fn household(key: &[u8; 32]) -> String {
    sign(key, &["household"])[..16].to_string()
}

/// What a question asks for: this link, at this size, in this version. Only a computer with the code and the same
/// link can make it.
fn wanted(key: &[u8; 32], url: &str, size: u64, version: &str) -> String {
    sign(key, &["file", url, &size.to_string(), version])
}

/// The same question without the version: a file a browser saved knows its link and size, never the server's version
/// (the copy is compared with the internet's file all the same).
pub(super) fn wanted_any(key: &[u8; 32], url: &str, size: u64) -> String {
    sign(key, &["file-any", url, &size.to_string()])
}

/// A finished download's version, as the engine compares it (a strong `ETag`, else `Last-Modified`).
fn version_of(rec: &DownloadRecord) -> Option<String> {
    rec.etag.clone().filter(|e| !e.starts_with("W/")).or_else(|| rec.last_modified.clone())
}

/// One message between computers (JSON over UDP). `t`: `q` a question for a file, `p` "who is there", `a` an answer.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct Packet {
    t: String,
    v: u8,
    /// The household ([`household`]).
    h: String,
    /// The question's own random number, repeated in its answers.
    n: String,
    /// The app that asks ([`instance`]).
    #[serde(default)]
    i: String,
    #[serde(default)]
    ts: i64,
    /// The file ([`wanted`]).
    #[serde(default)]
    w: String,
    /// The answering computer's name.
    #[serde(default)]
    c: String,
    /// Where its transfers are served, and the ticket for this file.
    #[serde(default)]
    p: u16,
    #[serde(default)]
    k: String,
    #[serde(default)]
    s: bool,
    /// The file without its version ([`wanted_any`]), by the link asked for and by where it led. Older versions of the
    /// app send neither (and sign without them).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    x: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    y: String,
    /// The signature of everything above.
    m: String,
}

impl Packet {
    fn signature(&self, key: &[u8; 32]) -> String {
        let (v, ts, p, s) = (self.v.to_string(), self.ts.to_string(), self.p.to_string(), u8::from(self.s).to_string());
        let mut parts = vec![&*self.t, &v, &self.h, &self.n, &self.i, &ts, &self.w, &self.c, &p, &self.k, &s];
        if !self.x.is_empty() || !self.y.is_empty() {
            parts.extend([&*self.x, &*self.y]);
        }
        sign(key, &parts)
    }

    fn signed(mut self, key: &[u8; 32]) -> Vec<u8> {
        self.m = self.signature(key);
        serde_json::to_vec(&self).unwrap_or_default()
    }

    fn read(buf: &[u8], key: &[u8; 32], hid: &str) -> Option<Self> {
        let p: Packet = serde_json::from_slice(buf).ok()?;
        (p.v == 1 && same(&p.h, hid) && same(&p.m, &p.signature(key))).then_some(p)
    }
}

/// What the user chose, and what runs.
pub(super) struct HomeState {
    share: bool,
    use_copies: bool,
    pub(super) code: Option<String>,
    name: String,
    saved: u64,
    /// Answering the others while sharing is on (stopped by its token).
    serving: Option<(CancellationToken, Arc<Shared>)>,
    port_busy: bool,
    /// This run of the app: its own questions (heard back through the broadcast) are never answered.
    pub(super) me: String,
    /// The folders shared besides the downloads (`home_files.rs`).
    pub(super) folders: Vec<PathBuf>,
    /// The file lists of the other computers last read, for copying from them (`home_files.rs`).
    pub(super) browse: home_files::Browsing,
}

impl HomeState {
    pub(super) fn load(store: &SqliteStore, sealer: Option<&secrets::Sealer>) -> Self {
        let get = |k: &str| store.get_setting(k).ok().flatten().filter(|v| !v.is_empty());
        let code = get(CODE_KEY)
            .and_then(|sealed| sealer?.open(&sealed, CODE_CONTEXT))
            .and_then(|plain| String::from_utf8(plain.to_vec()).ok())
            .and_then(|c| normalize_code(&c));
        let name = get(NAME_KEY).filter(|n| valid_name(n).is_ok()).unwrap_or_else(default_name);
        // Without its code (lost with the sealing key) nothing can be shared or asked: shown as off.
        let on = |k| code.is_some() && get(k).as_deref() == Some("true");
        HomeState {
            share: on(SHARE_KEY),
            use_copies: on(USE_KEY),
            code,
            name,
            saved: get(SAVED_KEY).and_then(|v| v.parse().ok()).unwrap_or(0),
            serving: None,
            port_busy: false,
            me: hex(&random::<8>()),
            folders: home_files::load_folders(store),
            browse: Default::default(),
        }
    }
}

/// The computer's own name, as a start for the name the others see.
fn default_name() -> String {
    let raw = std::env::var("COMPUTERNAME")
        .ok()
        .or_else(|| std::env::var("HOSTNAME").ok())
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .unwrap_or_default();
    let name: String = raw.trim().chars().filter(|c| !c.is_control()).take(MAX_COMPUTER_NAME).collect();
    if name.is_empty() {
        "My computer".to_string()
    } else {
        name
    }
}

pub(super) fn valid_name(n: &str) -> Result<(), ManagerError> {
    let n = n.trim();
    if n.is_empty() || n.chars().count() > MAX_COMPUTER_NAME || n.chars().any(char::is_control) {
        return Err(ManagerError::invalid("give this computer a name of 1 to 40 characters"));
    }
    Ok(())
}

/// What the responder shares with its tasks.
pub(super) struct Shared {
    me: String,
    pub(super) key: [u8; 32],
    hid: String,
    name: String,
    port: std::sync::atomic::AtomicU16,
    manager: Weak<Inner>,
    tickets: Mutex<HashMap<String, Ticket>>,
    nonces: Mutex<VecDeque<String>>,
    rate: Mutex<(i64, u32)>,
    connections: AtomicUsize,
    index: Mutex<Option<(Instant, HashMap<String, i64>)>>,
    /// The shared folders, and what is in them (`home_files.rs`).
    pub(super) folders: Vec<PathBuf>,
    pub(super) folder_index: Mutex<Option<(Instant, Arc<home_files::FolderIndex>)>>,
    /// File lists given to a computer: what it may copy, for a while.
    pub(super) lists: Mutex<HashMap<String, home_files::ListTicket>>,
}

/// One file, for one computer, for a while.
#[derive(Clone)]
pub(super) struct Ticket {
    pub(super) path: PathBuf,
    pub(super) size: u64,
    /// What `If-Range` must say; empty for a file of a shared folder (its version is not known: the copy is compared
    /// with the internet's file instead).
    pub(super) version: String,
    pub(super) ip: IpAddr,
    pub(super) until: Instant,
}

impl DownloadManager {
    /// Settings > Home network.
    pub fn home_share(&self) -> HomeShareDto {
        let h = self.inner.home.lock().unwrap();
        HomeShareDto {
            share: h.share,
            use_copies: h.use_copies,
            code: h.code.clone(),
            computer: h.name.clone(),
            listening: h.serving.is_some(),
            port_busy: h.port_busy,
            saved_bytes: h.saved,
            code_kept: self.inner.sealer.is_some(),
            folders: h.folders.iter().map(|f| f.display().to_string()).collect(),
        }
    }

    pub async fn set_home_share(&self, req: SetHomeShare) -> Result<HomeShareDto, ManagerError> {
        if let Some(n) = &req.computer {
            valid_name(n)?;
        }
        {
            let mut h = self.inner.home.lock().unwrap();
            if h.code.is_none() && (req.share == Some(true) || req.use_copies == Some(true)) {
                return Err(ManagerError::invalid("make a home code first, or enter the one from your other computer"));
            }
            if let Some(v) = req.share {
                h.share = v;
            }
            if let Some(v) = req.use_copies {
                h.use_copies = v;
            }
            if let Some(n) = req.computer {
                h.name = n.trim().to_string();
            }
            if let Some(f) = &req.remove_folder {
                let before = h.folders.len();
                h.folders.retain(|x| x.display().to_string() != *f);
                if h.folders.len() == before {
                    return Err(ManagerError::invalid("this folder is not shared"));
                }
            }
        }
        if req.remove_folder.is_some() {
            self.save_home_folders().await?;
        }
        self.save_home().await?;
        self.restart_home().await;
        Ok(self.home_share())
    }

    /// A new code for this home: the other computers need it typed in again (the old one stops working).
    pub async fn new_home_code(&self) -> Result<HomeShareDto, ManagerError> {
        self.inner.home.lock().unwrap().code = Some(new_code());
        self.save_home().await?;
        self.restart_home().await;
        Ok(self.home_share())
    }

    /// The code made on another computer of this home.
    pub async fn join_home(&self, code: &str) -> Result<HomeShareDto, ManagerError> {
        let code =
            normalize_code(code).ok_or_else(|| ManagerError::invalid("this home code is not right: check it on the other computer"))?;
        self.inner.home.lock().unwrap().code = Some(code);
        self.save_home().await?;
        self.restart_home().await;
        Ok(self.home_share())
    }

    /// This computer leaves the home: the code is forgotten, and both parts are turned off.
    pub async fn leave_home(&self) -> Result<HomeShareDto, ManagerError> {
        {
            let mut h = self.inner.home.lock().unwrap();
            h.code = None;
            h.share = false;
            h.use_copies = false;
        }
        self.save_home().await?;
        self.restart_home().await;
        Ok(self.home_share())
    }

    /// The computers of this home that answer now (each once).
    pub async fn find_home_computers(&self) -> Result<Vec<HomeComputerDto>, ManagerError> {
        let (code, me) = {
            let h = self.inner.home.lock().unwrap();
            (h.code.clone(), h.me.clone())
        };
        let Some(code) = code else {
            return Err(ManagerError::invalid("make a home code first, or enter the one from your other computer"));
        };
        let key = key_of(&code);
        let hid = household(&key);
        let packet =
            Packet { t: "p".into(), v: 1, h: hid.clone(), n: hex(&random::<16>()), i: me, ts: finish_by::now_secs(), ..Packet::default() };
        let nonce = packet.n.clone();
        let mut found: Vec<(IpAddr, HomeComputerDto)> = Vec::new();
        let sock = self.ask_socket(&packet.signed(&key)).await.map_err(|e| ManagerError::Internal(e.to_string()))?;
        let deadline = tokio::time::Instant::now() + FIND_WAIT;
        let mut buf = vec![0u8; MAX_PACKET];
        while let Ok(Ok((n, from))) = tokio::time::timeout_at(deadline, sock.recv_from(&mut buf)).await {
            if !is_home_address(from.ip()) {
                continue;
            }
            let Some(a) = Packet::read(&buf[..n], &key, &hid).filter(|a| a.t == "a" && same(&a.n, &nonce)) else { continue };
            if valid_name(&a.c).is_ok() && !found.iter().any(|(ip, _)| *ip == from.ip()) {
                found.push((from.ip(), HomeComputerDto { name: a.c.trim().to_string(), sharing: a.s }));
            }
        }
        Ok(found.into_iter().map(|(_, c)| c).collect())
    }

    async fn save_home(&self) -> Result<(), ManagerError> {
        let (share, use_copies, code, name) = {
            let h = self.inner.home.lock().unwrap();
            (h.share, h.use_copies, h.code.clone(), h.name.clone())
        };
        // Without a sealing key the code is kept in memory only (typed again after a restart).
        let sealed = code.and_then(|c| self.inner.sealer.as_ref().map(|s| s.seal(c.as_bytes(), CODE_CONTEXT))).unwrap_or_default();
        self.put_setting(SHARE_KEY, share.to_string()).await?;
        self.put_setting(USE_KEY, use_copies.to_string()).await?;
        self.put_setting(CODE_KEY, sealed).await?;
        self.put_setting(NAME_KEY, name).await?;
        Ok(())
    }

    /// Answer the others while sharing is on (with the code and the name of now); stop otherwise.
    pub(super) async fn restart_home(&self) {
        let (old, want) = {
            let mut h = self.inner.home.lock().unwrap();
            h.port_busy = false;
            (h.serving.take(), h.share.then(|| h.code.clone().map(|c| (c, h.name.clone()))).flatten())
        };
        if let Some((stop, _)) = old {
            stop.cancel();
            // The port is free again once the old listener's task has ended.
            tokio::task::yield_now().await;
        }
        let Some((code, name)) = want else { return };
        let key = key_of(&code);
        let me = self.inner.home.lock().unwrap().me.clone();
        let shared = Arc::new(Shared {
            me,
            hid: household(&key),
            key,
            name,
            port: Default::default(),
            manager: Arc::downgrade(&self.inner),
            tickets: Mutex::default(),
            nonces: Mutex::default(),
            rate: Mutex::default(),
            connections: AtomicUsize::new(0),
            index: Mutex::new(None),
            folders: self.inner.home.lock().unwrap().folders.clone(),
            folder_index: Mutex::new(None),
            lists: Mutex::default(),
        });
        let mut udp = None;
        for _ in 0..20 {
            match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, self.inner.cfg.home_port)).await {
                Ok(s) => {
                    udp = Some(s);
                    break;
                }
                // The old listener may still be letting go of it.
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
        let (Some(udp), Ok(tcp)) = (udp, TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).await) else {
            tracing::warn!(port = self.inner.cfg.home_port, "home network: the port is used by another program; not sharing");
            self.inner.home.lock().unwrap().port_busy = true;
            return;
        };
        shared.port.store(tcp.local_addr().map_or(0, |a| a.port()), Ordering::Relaxed);
        let stop = CancellationToken::new();
        tokio::spawn(answer_questions(udp, shared.clone(), stop.clone()));
        tokio::spawn(serve_files(tcp, shared.clone(), stop.clone()));
        tracing::info!("home network: sharing finished downloads with the other computers of this home");
        let mut h = self.inner.home.lock().unwrap();
        if h.share {
            h.serving = Some((stop, shared));
        } else {
            stop.cancel();
        }
    }

    pub(super) fn stop_home(&self) {
        if let Some((stop, _)) = self.inner.home.lock().unwrap().serving.take() {
            stop.cancel();
        }
    }

    /// For a download about to start: ask the other computers first, when the user wants it.
    pub(super) fn home_finder(&self) -> Option<LocalFinder> {
        let (on, code, me) = {
            let h = self.inner.home.lock().unwrap();
            (h.use_copies, h.code.clone(), h.me.clone())
        };
        let code = code.filter(|_| on)?;
        let this = self.clone();
        Some(Arc::new(move |q: LocalQuery| {
            let (this, code, me) = (this.clone(), code.clone(), me.clone());
            Box::pin(async move { this.ask_home(&code, &me, q).await })
        }))
    }

    async fn ask_home(&self, code: &str, me: &str, q: LocalQuery) -> Option<LocalSource> {
        let key = key_of(code);
        let hid = household(&key);
        let packet = Packet {
            t: "q".into(),
            v: 1,
            h: hid.clone(),
            n: hex(&random::<16>()),
            i: me.to_string(),
            ts: finish_by::now_secs(),
            w: wanted(&key, &q.url, q.size, &q.validator),
            x: wanted_any(&key, &q.url, q.size),
            y: q.final_url.as_deref().map(|f| wanted_any(&key, f, q.size)).unwrap_or_default(),
            ..Packet::default()
        };
        let nonce = packet.n.clone();
        let sock = self.ask_socket(&packet.signed(&key)).await.ok()?;
        let deadline = tokio::time::Instant::now() + ASK_WAIT;
        let mut buf = vec![0u8; MAX_PACKET];
        while let Ok(Ok((n, from))) = tokio::time::timeout_at(deadline, sock.recv_from(&mut buf)).await {
            if !is_home_address(from.ip()) {
                continue;
            }
            let Some(a) = Packet::read(&buf[..n], &key, &hid).filter(|a| a.t == "a" && same(&a.n, &nonce)) else { continue };
            if a.p == 0 || a.k.len() != 32 || !a.k.bytes().all(|b| b.is_ascii_hexdigit()) || valid_name(&a.c).is_err() {
                continue;
            }
            // Where the answer came from, never an address written in it.
            let Ok(url) = Url::parse(&format!("http://{}/f/{}", SocketAddr::new(from.ip(), a.p), a.k)) else { continue };
            let Ok(client) = home_client() else { return None };
            tracing::info!(computer = %a.c.trim(), "home network: another computer has this file");
            return Some(LocalSource { url, client, computer: a.c.trim().to_string() });
        }
        None
    }

    /// A socket that sent `packet` to every computer of the home network (or to the test's own addresses).
    pub(super) async fn ask_socket(&self, packet: &[u8]) -> std::io::Result<UdpSocket> {
        let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
        sock.set_broadcast(true)?;
        let port = self.inner.cfg.home_port;
        let targets: Vec<SocketAddr> = match &self.inner.cfg.home_peers {
            Some(peers) => peers.clone(),
            None => {
                let mut t = vec![SocketAddr::from((Ipv4Addr::BROADCAST, port))];
                let nets = tokio::task::spawn_blocking(broadcast_addresses);
                if let Ok(Ok(nets)) = tokio::time::timeout(Duration::from_secs(2), nets).await {
                    t.extend(nets.into_iter().map(|a| SocketAddr::from((a, port))));
                }
                t
            }
        };
        let mut sent = false;
        for t in targets {
            sent |= sock.send_to(packet, t).await.is_ok();
        }
        if sent {
            Ok(sock)
        } else {
            Err(std::io::Error::new(std::io::ErrorKind::NetworkUnreachable, "no home network to ask"))
        }
    }

    /// A download that came from another computer at home: its size is internet not used.
    /// The name the other computers (and the phone's page) see.
    pub(super) fn home_computer_name(&self) -> String {
        self.inner.home.lock().unwrap().name.clone()
    }

    pub(super) async fn note_home_copy(&self, size: u64) {
        let saved = {
            let mut h = self.inner.home.lock().unwrap();
            h.saved = h.saved.saturating_add(size);
            h.saved
        };
        let _ = self.put_setting(SAVED_KEY, saved.to_string()).await;
    }
}

/// An address of a home network (private ranges, link-local, this computer): the only ones ever answered or
/// listened to, so a computer with an address on the internet never gets an answer, even with the code.
pub(super) fn is_home_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => a.is_private() || a.is_loopback() || a.is_link_local(),
        IpAddr::V6(a) => {
            let first = a.segments()[0];
            a.is_loopback() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

/// The broadcast address of each home network this computer is on (private IPv4 ranges only).
fn broadcast_addresses() -> Vec<Ipv4Addr> {
    let nets = sysinfo::Networks::new_with_refreshed_list();
    let mut out = Vec::new();
    for (_, n) in &nets {
        for ip in n.ip_networks() {
            if let IpAddr::V4(a) = ip.addr {
                if a.is_private() && (1..31).contains(&ip.prefix) {
                    let mask = u32::MAX << (32 - u32::from(ip.prefix));
                    let b = Ipv4Addr::from((u32::from(a) & mask) | !mask);
                    if !out.contains(&b) {
                        out.push(b);
                    }
                }
            }
        }
    }
    out
}

/// Questions from the other computers, answered while sharing is on.
async fn answer_questions(sock: UdpSocket, shared: Arc<Shared>, stop: CancellationToken) {
    let mut buf = vec![0u8; MAX_PACKET];
    loop {
        let (n, from) = tokio::select! {
            _ = stop.cancelled() => return,
            r = sock.recv_from(&mut buf) => match r {
                Ok(r) => r,
                Err(_) => continue,
            },
        };
        if let Some(reply) = answer(&shared, &buf[..n], from.ip()).await {
            let _ = sock.send_to(&reply, from).await;
        }
    }
}

/// The answer to one message, if it gets one: a signed question of this household, new, not from this app.
async fn answer(shared: &Arc<Shared>, buf: &[u8], from: IpAddr) -> Option<Vec<u8>> {
    if !is_home_address(from) {
        return None;
    }
    let q = Packet::read(buf, &shared.key, &shared.hid)?;
    if !matches!(q.t.as_str(), "q" | "p" | "l")
        || q.i == shared.me
        || q.n.len() != 32
        || (finish_by::now_secs() - q.ts).abs() > CLOCK_SKEW_SECS
    {
        return None;
    }
    {
        let now = finish_by::now_secs();
        let mut rate = shared.rate.lock().unwrap();
        if rate.0 != now {
            *rate = (now, 0);
        }
        rate.1 += 1;
        if rate.1 > MAX_QUESTIONS_PER_SEC {
            return None;
        }
        let mut seen = shared.nonces.lock().unwrap();
        if seen.contains(&q.n) {
            return None; // the same question again (played back): never answered twice
        }
        seen.push_back(q.n.clone());
        if seen.len() > SEEN_NONCES {
            seen.pop_front();
        }
    }
    let mut a = Packet { t: "a".into(), v: 1, h: shared.hid.clone(), n: q.n.clone(), c: shared.name.clone(), s: true, ..Packet::default() };
    if q.t == "q" {
        let ticket = match offer(shared, &q.w, from).await {
            Some(t) => t,
            None => home_files::offer_from_folders(shared, &[&q.x, &q.y], from).await?,
        };
        a.p = shared.port.load(Ordering::Relaxed);
        a.k = ticket;
    }
    if q.t == "l" {
        // The list of the shared folders, asked for by the user of the other computer.
        a.k = home_files::list_ticket(shared, from).await?;
        a.p = shared.port.load(Ordering::Relaxed);
    }
    Some(a.signed(&shared.key))
}

/// A ticket for the finished download asked for (`want`), when this computer has it as it was downloaded.
async fn offer(shared: &Arc<Shared>, want: &str, ip: IpAddr) -> Option<String> {
    let inner = shared.manager.upgrade()?;
    let fresh = shared.index.lock().unwrap().as_ref().is_some_and(|(at, _)| at.elapsed() < INDEX_LIFE);
    if !fresh {
        let store = inner.store.clone();
        let key = shared.key;
        let index = tokio::task::spawn_blocking(move || {
            let mut index = HashMap::new();
            for rec in store.list().unwrap_or_default() {
                if rec.status != DownloadStatus::Completed {
                    continue;
                }
                if let (Some(id), Some(size), Some(version)) = (rec.id, rec.total_size.filter(|s| *s > 0), version_of(&rec)) {
                    index.insert(wanted(&key, &rec.url, size, &version), id);
                }
            }
            index
        })
        .await
        .ok()?;
        *shared.index.lock().unwrap() = Some((Instant::now(), index));
    }
    let id = shared.index.lock().unwrap().as_ref()?.1.iter().find(|(w, _)| same(w, want)).map(|(_, id)| *id)?;
    let store = inner.store.clone();
    let rec = tokio::task::spawn_blocking(move || store.load(id)).await.ok()?.ok()??;
    let (size, version) = (rec.total_size?, version_of(&rec)?);
    if rec.status != DownloadStatus::Completed || inner.roots.check(&rec.destination).is_err() {
        return None;
    }
    // Still there, as it was downloaded (a plain file, never a link, at its size).
    let meta = tokio::fs::symlink_metadata(&rec.destination).await.ok()?;
    if !meta.is_file() || meta.len() != size {
        return None;
    }
    tracing::info!("home network: offering a finished download to another computer");
    give_ticket(shared, Ticket { path: rec.destination, size, version, ip, until: Instant::now() + TICKET_LIFE })
}

/// "Show me your files": the signed question, and what its answers must carry (key, household, its number).
pub(super) fn list_question(code: &str, me: &str) -> ([u8; 32], String, Vec<u8>, String) {
    let key = key_of(code);
    let hid = household(&key);
    let packet = Packet {
        t: "l".into(),
        v: 1,
        h: hid.clone(),
        n: hex(&random::<16>()),
        i: me.to_string(),
        ts: finish_by::now_secs(),
        ..Packet::default()
    };
    let nonce = packet.n.clone();
    (key, hid.clone(), packet.signed(&key), nonce)
}

/// An answer to that question: the port of the computer's transfers, the list ticket, its name.
pub(super) fn read_list_answer(buf: &[u8], key: &[u8; 32], hid: &str, nonce: &str) -> Option<(u16, String, String)> {
    let a = Packet::read(buf, key, hid).filter(|a| a.t == "a" && same(&a.n, nonce))?;
    if a.p == 0 || a.k.len() != 32 || !a.k.bytes().all(|b| b.is_ascii_hexdigit()) || valid_name(&a.c).is_err() {
        return None;
    }
    Some((a.p, a.k, a.c.trim().to_string()))
}

/// A new ticket for one file, unless too many are out.
pub(super) fn give_ticket(shared: &Shared, t: Ticket) -> Option<String> {
    let ticket = hex(&random::<16>());
    let mut tickets = shared.tickets.lock().unwrap();
    tickets.retain(|_, t| t.until > Instant::now());
    if tickets.len() >= MAX_TICKETS {
        return None;
    }
    tickets.insert(ticket.clone(), t);
    Some(ticket)
}

/// The client that talks to the other computers: no proxy, no cookies, no passwords (nothing of the internet's
/// requests goes there), and quick to give up on a computer that does not answer.
pub(super) fn home_client() -> Result<http_client::HttpClient, http_client::HttpError> {
    let cfg = ClientConfig {
        no_proxy: true,
        proxy: None,
        proxy_auth: None,
        cookies: false,
        headers: Vec::new(),
        basic_auth: None,
        connect_timeout: Duration::from_secs(3),
        ..ClientConfig::default()
    };
    http_client::HttpClient::new(&cfg)
}

/// The transfers: ranged `GET /f/<ticket>` requests, one per connection.
async fn serve_files(listener: TcpListener, shared: Arc<Shared>, stop: CancellationToken) {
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
            continue; // dropped: never served outside the home network
        }
        if shared.connections.fetch_add(1, Ordering::Relaxed) >= MAX_CONNECTIONS {
            shared.connections.fetch_sub(1, Ordering::Relaxed);
            continue; // dropped: the other computer tries again, or goes to the internet
        }
        let (shared, stop) = (shared.clone(), stop.clone());
        tokio::spawn(async move {
            tokio::select! {
                _ = stop.cancelled() => {}
                _ = serve_one(stream, from.ip(), &shared) => {}
            }
            shared.connections.fetch_sub(1, Ordering::Relaxed);
        });
    }
}

/// A transfer request, read: the ticket, the range asked for (`None`: all of it), and the version it must be.
#[derive(Debug, PartialEq)]
pub(super) struct Request {
    pub what: What,
    pub ticket: String,
    pub range: Option<(u64, Option<u64>)>,
    pub if_range: Option<String>,
}

/// What a request is for.
#[derive(Debug, PartialEq, Clone, Copy)]
pub(super) enum What {
    /// `/f/<ticket>`: the one file of a ticket.
    File,
    /// `/l/<ticket>`: the list of the shared folders given with a list ticket.
    List,
    /// `/g/<ticket>/<n>`: file `n` of that list.
    Listed(u32),
}

/// The request's head, if it is a transfer request at all.
pub(super) fn parse_request(head: &str) -> Option<Request> {
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, path) = (first.next()?, first.next()?);
    if method != "GET" {
        return None;
    }
    let (what, ticket) = if let Some(t) = path.strip_prefix("/f/") {
        (What::File, t.to_string())
    } else if let Some(t) = path.strip_prefix("/l/") {
        (What::List, t.to_string())
    } else {
        let (t, n) = path.strip_prefix("/g/")?.split_once('/')?;
        if n.is_empty() || n.len() > 6 || !n.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        (What::Listed(n.parse().ok()?), t.to_string())
    };
    if ticket.len() != 32 || !ticket.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let (mut range, mut if_range) = (None, None);
    for line in lines {
        let Some((name, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "range" => {
                let (a, b) = value.strip_prefix("bytes=")?.split_once('-')?;
                let start = a.trim().parse().ok()?;
                let end = if b.trim().is_empty() { None } else { Some(b.trim().parse().ok()?) };
                range = Some((start, end));
            }
            "if-range" => if_range = Some(value.to_string()),
            _ => {}
        }
    }
    Some(Request { what, ticket, range, if_range })
}

async fn serve_one(mut stream: TcpStream, from: IpAddr, shared: &Shared) {
    let mut head = Vec::new();
    let read = tokio::time::timeout(HEAD_WAIT, async {
        let mut buf = [0u8; 1024];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = stream.read(&mut buf).await.ok()?;
            if n == 0 || head.len() + n > HEAD_LIMIT {
                return None;
            }
            head.extend_from_slice(&buf[..n]);
        }
        Some(())
    })
    .await;
    let reply = |status: &str| format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    let Some(req) = matches!(read, Ok(Some(()))).then(|| parse_request(&String::from_utf8_lossy(&head))).flatten() else {
        let _ = stream.write_all(reply("400 Bad Request").as_bytes()).await;
        return;
    };
    let ticket = match req.what {
        What::File => {
            let mut tickets = shared.tickets.lock().unwrap();
            match tickets.get_mut(&req.ticket) {
                // For the computer it was given to only.
                Some(t) if t.ip == from && t.until > Instant::now() => {
                    t.until = Instant::now() + TICKET_LIFE;
                    Some(t.clone())
                }
                _ => None,
            }
        }
        What::List => {
            let body = home_files::list_body(shared, &req.ticket, from);
            let head = match &body {
                Some(b) => {
                    format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", b.len())
                }
                None => reply("404 Not Found"),
            };
            if stream.write_all(head.as_bytes()).await.is_ok() {
                if let Some(b) = body {
                    let _ = stream.write_all(&b).await;
                }
            }
            let _ = stream.shutdown().await;
            return;
        }
        What::Listed(n) => home_files::listed_file(shared, &req.ticket, n, from).await,
    };
    let Some(t) = ticket else {
        let _ = stream.write_all(reply("404 Not Found").as_bytes()).await;
        return;
    };
    if t.size == 0 {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
        return;
    }
    if !t.version.is_empty() && req.if_range.as_deref().is_some_and(|v| v != t.version) {
        let _ = stream.write_all(reply("412 Precondition Failed").as_bytes()).await;
        return;
    }
    let (start, end) = match req.range {
        None => (0, t.size - 1),
        Some((s, e)) => (s, e.unwrap_or(t.size - 1).min(t.size - 1)),
    };
    if start > end {
        let _ = stream
            .write_all(
                format!(
                    "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    t.size
                )
                .as_bytes(),
            )
            .await;
        return;
    }
    // Opened again for each request: a file changed since (another size) is not sent.
    let Ok(mut file) = tokio::fs::File::open(&t.path).await else {
        let _ = stream.write_all(reply("404 Not Found").as_bytes()).await;
        return;
    };
    if file.metadata().await.map(|m| m.len()).ok() != Some(t.size) || file.seek(std::io::SeekFrom::Start(start)).await.is_err() {
        let _ = stream.write_all(reply("404 Not Found").as_bytes()).await;
        return;
    }
    let len = end - start + 1;
    let status = if req.range.is_some() {
        format!("206 Partial Content\r\nContent-Range: bytes {start}-{end}/{}", t.size)
    } else {
        "200 OK".to_string()
    };
    let head = format!("HTTP/1.1 {status}\r\nContent-Length: {len}\r\nAccept-Ranges: bytes\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n");
    if stream.write_all(head.as_bytes()).await.is_err() {
        return;
    }
    let _ = tokio::io::copy(&mut file.take(len), &mut stream).await;
    let _ = stream.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_code_reads_back_as_itself() {
        for _ in 0..50 {
            let c = new_code();
            assert_eq!(c.len(), CODE_LEN + 5);
            assert_eq!(normalize_code(&c).as_deref(), Some(c.as_str()));
            assert_eq!(normalize_code(&c.to_lowercase().replace('-', " ")).as_deref(), Some(c.as_str()));
        }
        assert_ne!(new_code(), new_code());
    }

    #[test]
    fn a_code_typed_with_look_alike_letters_is_the_same_code() {
        let c = "0123-4567-89AB-CDEF-GHJK-MNPQ";
        assert_eq!(normalize_code("o123-4567-89ab-cdef-ghjk-mnpq").as_deref(), Some(c));
        assert_eq!(normalize_code("0I23 4567 89AB CDEF GHJK MNPQ").as_deref(), Some("0123-4567-89AB-CDEF-GHJK-MNPQ"));
        assert_eq!(normalize_code("0123-4567"), None);
        assert_eq!(normalize_code("0123-4567-89AB-CDEF-GHJK-MNP*"), None);
        assert_eq!(normalize_code("0123-4567-89AB-CDEF-GHJK-MNPQ-R"), None);
    }

    #[test]
    fn only_the_same_code_reads_a_message() {
        let (k1, k2) = (key_of(&new_code()), key_of(&new_code()));
        let p = Packet {
            t: "q".into(),
            v: 1,
            h: household(&k1),
            n: hex(&random::<16>()),
            w: wanted(&k1, "https://x/a", 5, "\"e\""),
            ..Packet::default()
        };
        let bytes = p.signed(&k1);
        assert!(Packet::read(&bytes, &k1, &household(&k1)).is_some());
        assert!(Packet::read(&bytes, &k2, &household(&k2)).is_none());
        assert!(Packet::read(&bytes, &k2, &household(&k1)).is_none(), "signed with another key");
        // Anything changed on the way: refused.
        let changed = String::from_utf8(bytes).unwrap().replace("\"v\":1", "\"v\":1,\"x\":0").replace("\"ts\":0", "\"ts\":1");
        assert!(Packet::read(changed.as_bytes(), &k1, &household(&k1)).is_none());
    }

    #[test]
    fn a_question_names_one_link_size_and_version() {
        let k = key_of(&new_code());
        let w = wanted(&k, "https://x/a.iso", 100, "\"v1\"");
        assert_eq!(w, wanted(&k, "https://x/a.iso", 100, "\"v1\""));
        assert_ne!(w, wanted(&k, "https://x/a.iso", 101, "\"v1\""));
        assert_ne!(w, wanted(&k, "https://x/a.iso", 100, "\"v2\""));
        assert_ne!(w, wanted(&k, "https://x/b.iso", 100, "\"v1\""));
        assert!(!w.contains("x/a"), "the link itself is never sent");
    }

    #[test]
    fn a_question_without_the_version_is_signed_and_older_apps_still_understand_each_other() {
        let k = key_of(&new_code());
        let hid = household(&k);
        let any = wanted_any(&k, "https://x/a.iso", 100);
        assert_ne!(any, wanted_any(&k, "https://x/a.iso", 101));
        assert_ne!(any, wanted(&k, "https://x/a.iso", 100, ""));
        // An older app's question (no x / y): read as before.
        let old = Packet { t: "q".into(), v: 1, h: hid.clone(), n: "n".repeat(32), w: "w".into(), ..Packet::default() };
        let bytes = old.clone().signed(&k);
        assert!(!String::from_utf8_lossy(&bytes).contains("\"x\""), "nothing new on the wire for an older app");
        assert!(Packet::read(&bytes, &k, &hid).is_some());
        // A new question: x and y are signed too.
        let new = Packet { x: any.clone(), ..old };
        let bytes = new.signed(&k);
        let read = Packet::read(&bytes, &k, &hid).unwrap();
        assert_eq!(read.x, any);
        let tampered = String::from_utf8(bytes).unwrap().replace(&any, &"0".repeat(any.len()));
        assert!(Packet::read(tampered.as_bytes(), &k, &hid).is_none());
    }

    #[test]
    fn transfer_requests_are_read_strictly() {
        let t = "0123456789abcdef0123456789abcdef";
        let r = parse_request(&format!("GET /f/{t} HTTP/1.1\r\nHost: x\r\nRange: bytes=10-99\r\nIf-Range: \"e\"\r\n\r\n")).unwrap();
        assert_eq!(r, Request { what: What::File, ticket: t.into(), range: Some((10, Some(99))), if_range: Some("\"e\"".into()) });
        // The list of the shared folders, and one file of it.
        assert_eq!(parse_request(&format!("GET /l/{t} HTTP/1.1\r\n\r\n")).unwrap().what, What::List);
        assert_eq!(parse_request(&format!("GET /g/{t}/42 HTTP/1.1\r\n\r\n")).unwrap().what, What::Listed(42));
        assert!(parse_request(&format!("GET /g/{t}/ HTTP/1.1\r\n\r\n")).is_none());
        assert!(parse_request(&format!("GET /g/{t}/-1 HTTP/1.1\r\n\r\n")).is_none());
        assert!(parse_request(&format!("GET /g/{t}/1234567 HTTP/1.1\r\n\r\n")).is_none());
        assert!(parse_request(&format!("GET /g/{t}/../x HTTP/1.1\r\n\r\n")).is_none());
        assert!(parse_request(&format!("GET /g/{t} HTTP/1.1\r\n\r\n")).is_none());
        assert!(parse_request(&format!("GET /x/{t} HTTP/1.1\r\n\r\n")).is_none());
        assert_eq!(parse_request(&format!("GET /f/{t} HTTP/1.1\r\nrange: bytes=5-\r\n\r\n")).unwrap().range, Some((5, None)));
        assert_eq!(parse_request(&format!("GET /f/{t} HTTP/1.1\r\n\r\n")).unwrap().range, None);
        assert!(parse_request(&format!("POST /f/{t} HTTP/1.1\r\n\r\n")).is_none());
        assert!(parse_request("GET /f/../../etc/passwd HTTP/1.1\r\n\r\n").is_none());
        assert!(parse_request("GET /f/xyz HTTP/1.1\r\n\r\n").is_none());
        assert!(parse_request(&format!("GET /f/{t} HTTP/1.1\r\nRange: bytes=a-b\r\n\r\n")).is_none());
    }

    #[test]
    fn only_home_network_addresses_are_answered() {
        for a in ["192.168.1.20", "10.0.0.5", "172.16.3.4", "127.0.0.1", "169.254.1.1", "fd00::1", "fe80::1", "::1"] {
            assert!(is_home_address(a.parse().unwrap()), "{a}");
        }
        for a in ["8.8.8.8", "1.1.1.1", "172.32.0.1", "2001:db8::1", "2606:4700::1111"] {
            assert!(!is_home_address(a.parse().unwrap()), "{a}");
        }
    }

    #[test]
    fn computer_names() {
        assert!(valid_name("Living room PC").is_ok());
        assert!(valid_name("  ").is_err());
        assert!(valid_name(&"x".repeat(41)).is_err());
        assert!(valid_name("a\nb").is_err());
        assert!(valid_name(&default_name()).is_ok());
    }
}
