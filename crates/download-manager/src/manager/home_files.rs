//! Shared folders (Settings > Network > Download once for the whole house): besides its finished downloads, a computer
//! shares the folders the user chose (the browser's download folder, another app's...).
//!
//! * A folder is added only through the folder dialog (never a path from the page), at most [`MAX_FOLDERS`]; never a
//!   system folder, the home folder itself or one above it, or VeloxFetch's own data. Shared only while sharing is on.
//! * **Found by its link.** A browser writes on each file the link it came from (Linux: the `user.xdg.origin.url`
//!   attribute; Windows: the file's `Zone.Identifier` stream; macOS: `kMDItemWhereFroms`). When another computer
//!   downloads that link, at that size, the file is offered like a finished download; its version is not known, so
//!   nothing is assumed: the copy is compared with the internet's file at random places as always, and thrown away at
//!   the first difference.
//! * **Listed.** The user of another computer can ask for the list of the shared folders (a signed question, like the
//!   others) and copy files from it into its download folder. The list and every file are given for that computer
//!   only, for a while ([`LIST_LIFE`]).
//! * What is never shared: hidden files and folders, links (symbolic or not), files being downloaded (`.part`,
//!   `.crdownload`...), anything outside the chosen folders. At most [`MAX_SHARED_FILES`] files are looked at,
//!   [`MAX_LISTED`] are listed.

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;
use url::Url;

use super::archive::{folder_name, free_path, Failure, Job, MAX_JOBS, TELL_EVERY};
use super::home::{give_ticket, hex, home_client, is_home_address, random, same, wanted_any, Shared, Ticket};
use super::*;
use crate::zipdir;

const FOLDERS_KEY: &str = "home.folders";
/// Folders shared at once.
pub const MAX_FOLDERS: usize = 10;
/// Files looked at in the shared folders (in all), and listed for another computer.
const MAX_SHARED_FILES: usize = 20_000;
const MAX_LISTED: usize = 5_000;
/// How deep folders inside a shared folder are looked into.
const MAX_DEPTH: usize = 8;
/// The shared folders are looked at again after this long (when asked).
const INDEX_LIFE: Duration = Duration::from_secs(30);
/// A list given to a computer, and the files in it, stay valid this long after the last use.
const LIST_LIFE: Duration = Duration::from_secs(15 * 60);
const MAX_LISTS: usize = 16;
/// Lists of other computers kept for copying from.
const MAX_BROWSED: usize = 8;
/// What is read of another computer's list.
const LIST_LIMIT: usize = 4 * 1024 * 1024;
/// How long the computers have to answer "show me your files".
const LIST_WAIT: Duration = Duration::from_millis(1500);
/// Files copied in one go.
const MAX_COPY: usize = 1000;
/// Names of files still being written by a browser or another app.
const UNFINISHED: &[&str] = &["part", "crdownload", "partial", "download", "opdownload", "tmp", "!ut", "aria2"];

/// One file of a shared folder.
#[derive(Clone, Debug)]
pub(super) struct SharedFile {
    path: PathBuf,
    /// The shared folder's name, then the path inside it, with `/`.
    shown: String,
    size: u64,
    modified: i64,
}

/// What the shared folders hold, and their files by the links written on them.
#[derive(Default)]
pub(super) struct FolderIndex {
    files: Vec<SharedFile>,
    by_link: HashMap<String, usize>,
    more: bool,
}

/// A list given to one computer.
#[derive(Clone)]
pub(super) struct ListTicket {
    ip: IpAddr,
    until: Instant,
    index: Arc<FolderIndex>,
    body: Arc<Vec<u8>>,
}

/// The lists of the other computers this one read, by token.
#[derive(Default)]
pub(super) struct Browsing {
    next: u64,
    lists: BTreeMap<u64, Browsed>,
}

struct Browsed {
    at: SocketAddr,
    ticket: String,
    computer: String,
    files: Vec<HomeFileDto>,
}

#[derive(Serialize, Deserialize)]
struct WireList {
    files: Vec<WireFile>,
    more: bool,
}

#[derive(Serialize, Deserialize)]
struct WireFile {
    p: String,
    s: u64,
    m: i64,
}

pub(super) fn load_folders(store: &SqliteStore) -> Vec<PathBuf> {
    store
        .get_setting(FOLDERS_KEY)
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        .unwrap_or_default()
        .into_iter()
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .take(MAX_FOLDERS)
        .collect()
}

/// Why a folder cannot be shared, if it cannot: the home folder itself or one above it (it holds sign-in keys and
/// settings), or one already shared (or inside / around one).
fn refuse_folder(folder: &Path, home: Option<&Path>, shared: &[PathBuf]) -> Result<(), ManagerError> {
    if home.is_some_and(|h| h.starts_with(folder)) {
        return Err(ManagerError::invalid("share a folder inside your home folder, not all of it"));
    }
    if shared.iter().any(|s| s.starts_with(folder) || folder.starts_with(s)) {
        return Err(ManagerError::invalid("this folder is already shared"));
    }
    Ok(())
}

impl DownloadManager {
    /// Share a folder chosen in the folder dialog (its token).
    pub async fn add_home_folder(&self, token: u64) -> Result<HomeShareDto, ManagerError> {
        let folder = self.pick_path(token)?;
        let home = diagnostics::home_dir().and_then(|h| h.canonicalize().ok().or(Some(h)));
        {
            let mut h = self.inner.home.lock().unwrap();
            if h.code.is_none() {
                return Err(ManagerError::invalid("make a home code first, or enter the one from your other computer"));
            }
            if h.folders.len() >= MAX_FOLDERS {
                return Err(ManagerError::invalid("at most 10 folders can be shared"));
            }
            refuse_folder(&folder, home.as_deref(), &h.folders)?;
            h.folders.push(folder);
        }
        self.save_home_folders().await?;
        self.restart_home().await;
        Ok(self.home_share())
    }

    pub(super) async fn save_home_folders(&self) -> Result<(), ManagerError> {
        let list: Vec<String> = self.inner.home.lock().unwrap().folders.iter().map(|f| f.display().to_string()).collect();
        self.put_setting(FOLDERS_KEY, serde_json::to_string(&list).unwrap_or_default()).await
    }

    /// The files the other computers of this home share (their chosen folders), each computer once.
    pub async fn list_home_files(&self) -> Result<Vec<HomeFilesDto>, ManagerError> {
        let (code, me) = {
            let h = self.inner.home.lock().unwrap();
            (h.code.clone(), h.me.clone())
        };
        let Some(code) = code else {
            return Err(ManagerError::invalid("make a home code first, or enter the one from your other computer"));
        };
        let answers = self.ask_for_lists(&code, &me, LIST_WAIT).await.map_err(|e| ManagerError::Internal(e.to_string()))?;
        let client = home_client().map_err(|e| ManagerError::Internal(e.to_string()))?;
        let mut out = Vec::new();
        for (at, ticket, computer) in answers {
            let Ok(url) = Url::parse(&format!("http://{at}/l/{ticket}")) else { continue };
            let Some(list) = read_list(&client, &url).await else {
                tracing::info!(computer = %computer, "home network: the list of shared files could not be read");
                continue;
            };
            let files: Vec<HomeFileDto> = list
                .files
                .into_iter()
                .take(MAX_LISTED)
                .enumerate()
                .filter(|(_, f)| zipdir::safe_parts(&f.p).is_some())
                .map(|(i, f)| HomeFileDto { index: i as u32, path: f.p, size: f.s, modified: f.m })
                .collect();
            let token = {
                let mut h = self.inner.home.lock().unwrap();
                let b = &mut h.browse;
                b.next += 1;
                let token = b.next;
                b.lists.insert(token, Browsed { at, ticket, computer: computer.clone(), files: files.clone() });
                while b.lists.len() > MAX_BROWSED {
                    let Some(old) = b.lists.keys().next().copied() else { break };
                    b.lists.remove(&old);
                }
                token
            };
            out.push(HomeFilesDto { token, computer, files, more: list.more });
        }
        Ok(out)
    }

    /// Copy files from another computer's list into the download folder (a folder named after that computer). Shown
    /// with the files taken out of archives: the same list, the same Cancel.
    pub async fn copy_home_files(&self, req: CopyHomeFiles) -> Result<ArchiveJobDto, ManagerError> {
        if req.files.is_empty() {
            return Err(ManagerError::invalid("choose at least one file"));
        }
        if req.files.len() > MAX_COPY {
            return Err(ManagerError::invalid("too many files at once: 1000 at most"));
        }
        let (at, ticket, computer, chosen) = {
            let h = self.inner.home.lock().unwrap();
            let b = h.browse.lists.get(&req.token).ok_or_else(|| ManagerError::invalid("show the files of your other computers again"))?;
            let mut chosen: Vec<HomeFileDto> = Vec::new();
            for i in &req.files {
                let f = b
                    .files
                    .iter()
                    .find(|f| f.index == *i)
                    .ok_or_else(|| ManagerError::invalid("show the files of your other computers again"))?;
                if !chosen.iter().any(|c| c.index == f.index) {
                    chosen.push(f.clone());
                }
            }
            (b.at, b.ticket.clone(), b.computer.clone(), chosen)
        };
        let root = self.download_root();
        let base = free_path(&root, &folder_name(&computer));
        self.inner.roots.check(&base).map_err(|_| ManagerError::invalid("the download folder cannot be written to"))?;
        let need: u64 = chosen.iter().map(|f| f.size).sum();
        let free = {
            let r = root.clone();
            tokio::task::spawn_blocking(move || fs4::available_space(&r).ok()).await.ok().flatten()
        };
        if free.is_some_and(|f| f < need.saturating_add(64 * 1024 * 1024)) {
            return Err(ManagerError::invalid("there is not enough free space for these files"));
        }
        let cancel = CancellationToken::new();
        let dto = {
            let mut a = self.archives();
            a.next_job += 1;
            let id = a.next_job;
            let dto = ArchiveJobDto {
                id,
                archive: computer.clone(),
                host: computer.clone(),
                status: ArchiveStatus::Running,
                files_total: chosen.len() as u32,
                files_done: 0,
                bytes_done: 0,
                bytes_total: need,
                size_total: need,
                current: chosen.first().map(|f| f.path.clone()),
                folder: base.display().to_string(),
                files: Vec::new(),
                error: None,
                error_code: None,
                from_computer: Some(computer.clone()),
            };
            a.jobs.insert(id, Job { dto: dto.clone(), cancel: cancel.clone(), saved: Vec::new() });
            while a.jobs.len() > MAX_JOBS {
                let Some(old) = a.jobs.iter().find(|(_, j)| j.dto.status != ArchiveStatus::Running).map(|(k, _)| *k) else { break };
                a.jobs.remove(&old);
            }
            dto
        };
        tracing::info!(files = chosen.len(), "home network: copying files from another computer");
        self.emit(ManagerEvent::Archive { job: dto.clone() });
        let m = self.clone();
        let id = dto.id;
        tokio::spawn(async move {
            let result = m.run_home_copy(id, at, &ticket, &base, &chosen, &cancel).await;
            let dto = {
                let mut a = m.archives();
                let Some(j) = a.jobs.get_mut(&id) else { return };
                match result {
                    Ok(()) => j.dto.status = ArchiveStatus::Completed,
                    Err(_) if cancel.is_cancelled() => j.dto.status = ArchiveStatus::Cancelled,
                    Err((code, detail, _)) => {
                        j.dto.status = ArchiveStatus::Failed;
                        j.dto.error_code = Some(code.to_string());
                        j.dto.error = Some(detail);
                    }
                }
                j.dto.current = None;
                j.dto.clone()
            };
            m.emit(ManagerEvent::Archive { job: dto });
        });
        Ok(dto)
    }

    async fn run_home_copy(
        &self,
        id: u64,
        at: SocketAddr,
        ticket: &str,
        base: &Path,
        chosen: &[HomeFileDto],
        cancel: &CancellationToken,
    ) -> Result<(), Failure> {
        let client = home_client().map_err(|e| ("network", e.to_string(), false))?;
        let mut done_before = 0u64;
        let mut told = Instant::now();
        for f in chosen {
            if cancel.is_cancelled() {
                return Err(("cancelled", String::new(), false));
            }
            // Never a path from the other computer as it is: each part made safe, inside this job's folder.
            let parts = zipdir::safe_parts(&f.path).ok_or(("write", "a file's name is not safe".to_string(), false))?;
            let (dirs, name) = parts.split_at(parts.len() - 1);
            let dir = dirs.iter().fold(base.to_path_buf(), |p, d| p.join(d));
            self.inner
                .roots
                .check(&dir)
                .map_err(|_| ("write", "a file would be written outside the download folder".to_string(), false))?;
            tokio::fs::create_dir_all(&dir).await.map_err(|e| ("write", format!("cannot create the folder: {e}"), false))?;
            let target = free_path(&dir, &name[0]);
            path_safety::ensure_within(base, &target)
                .map_err(|_| ("write", "a file would be written outside its folder".to_string(), false))?;
            if let Some(j) = self.archives().jobs.get_mut(&id) {
                j.dto.current = Some(f.path.clone());
            }
            let url = Url::parse(&format!("http://{at}/g/{ticket}/{}", f.index)).map_err(|e| ("network", e.to_string(), false))?;
            let part = part_path(&target);
            let r = self.copy_one(id, &client, &url, f.size, &part, done_before, &mut told, cancel).await;
            if let Err(e) = r {
                let _ = tokio::fs::remove_file(&part).await;
                return Err(e);
            }
            tokio::fs::rename(&part, &target).await.map_err(|e| ("write", format!("cannot save the file: {e}"), false))?;
            done_before += f.size;
            let dto = {
                let mut a = self.archives();
                let Some(j) = a.jobs.get_mut(&id) else { return Err(("cancelled", String::new(), false)) };
                j.dto.files_done += 1;
                j.dto.bytes_done = done_before;
                j.dto.files.push(target.strip_prefix(base).unwrap_or(&target).display().to_string());
                j.saved.push(target.clone());
                j.dto.clone()
            };
            self.emit(ManagerEvent::Archive { job: dto });
        }
        Ok(())
    }

    /// One file from another computer into `part`: exactly the size its list said, or nothing.
    #[allow(clippy::too_many_arguments)]
    async fn copy_one(
        &self,
        id: u64,
        client: &http_client::HttpClient,
        url: &Url,
        size: u64,
        part: &Path,
        done_before: u64,
        told: &mut Instant,
        cancel: &CancellationToken,
    ) -> Result<(), Failure> {
        let resp = client.get(url).await.map_err(|e| ("network", format!("the other computer did not send the file: {e}"), true))?;
        let mut out = tokio::fs::File::create(part).await.map_err(|e| ("write", format!("cannot write the file: {e}"), false))?;
        let mut body = std::pin::pin!(http_client::response_stream(resp));
        let mut got = 0u64;
        loop {
            let chunk = tokio::select! {
                _ = cancel.cancelled() => return Err(("cancelled", String::new(), false)),
                c = body.next() => c,
            };
            let Some(chunk) = chunk else { break };
            let chunk = chunk.map_err(|e| ("network", format!("the copy stopped: {e}"), true))?;
            got += chunk.len() as u64;
            if got > size {
                return Err(("damaged", "the other computer sent more than its list said".to_string(), false));
            }
            out.write_all(&chunk).await.map_err(|e| ("write", format!("cannot write the file: {e}"), false))?;
            if told.elapsed() >= TELL_EVERY {
                *told = Instant::now();
                let dto = {
                    let mut a = self.archives();
                    a.jobs.get_mut(&id).map(|j| {
                        j.dto.bytes_done = done_before + got;
                        j.dto.clone()
                    })
                };
                if let Some(dto) = dto {
                    self.emit(ManagerEvent::Archive { job: dto });
                }
            }
        }
        if got != size {
            return Err(("damaged", "the file changed on the other computer: show its files again".to_string(), false));
        }
        out.flush().await.map_err(|e| ("write", format!("cannot write the file: {e}"), false))?;
        out.sync_all().await.map_err(|e| ("write", format!("cannot write the file: {e}"), false))?;
        Ok(())
    }

    /// "Show me your files", to every computer of the home: the ones that share folders answer with where to read their
    /// list (address, list ticket, name), each once.
    async fn ask_for_lists(&self, code: &str, me: &str, wait: Duration) -> std::io::Result<Vec<(SocketAddr, String, String)>> {
        let (key, hid, packet, nonce) = home::list_question(code, me);
        let sock = self.ask_socket(&packet).await?;
        let deadline = tokio::time::Instant::now() + wait;
        let mut buf = vec![0u8; 1400];
        let mut out: Vec<(SocketAddr, String, String)> = Vec::new();
        while let Ok(Ok((n, from))) = tokio::time::timeout_at(deadline, sock.recv_from(&mut buf)).await {
            if !is_home_address(from.ip()) {
                continue;
            }
            let Some((port, ticket, name)) = home::read_list_answer(&buf[..n], &key, &hid, &nonce) else { continue };
            // Where the answer came from, never an address written in it.
            if !out.iter().any(|(a, _, _)| a.ip() == from.ip()) {
                out.push((SocketAddr::new(from.ip(), port), ticket, name));
            }
        }
        Ok(out)
    }
}

async fn read_list(client: &http_client::HttpClient, url: &Url) -> Option<WireList> {
    let read = async {
        let resp = client.get(url).await.ok()?;
        let mut body = std::pin::pin!(http_client::response_stream(resp));
        let mut buf = Vec::new();
        while let Some(chunk) = body.next().await {
            let chunk = chunk.ok()?;
            if buf.len() + chunk.len() > LIST_LIMIT {
                return None;
            }
            buf.extend_from_slice(&chunk);
        }
        serde_json::from_slice::<WireList>(&buf).ok()
    };
    tokio::time::timeout(Duration::from_secs(10), read).await.ok().flatten()
}

// ------------------------------------------------------------------------------------------------- the sharing side

/// What the shared folders hold now (looked at again after [`INDEX_LIFE`]).
async fn folder_index(shared: &Shared) -> Option<Arc<FolderIndex>> {
    if shared.folders.is_empty() {
        return None;
    }
    if let Some((at, idx)) = shared.folder_index.lock().unwrap().as_ref() {
        if at.elapsed() < INDEX_LIFE {
            return Some(idx.clone());
        }
    }
    let (folders, key) = (shared.folders.clone(), shared.key);
    let idx = Arc::new(tokio::task::spawn_blocking(move || index_folders(&folders, &key)).await.ok()?);
    *shared.folder_index.lock().unwrap() = Some((Instant::now(), idx.clone()));
    Some(idx)
}

fn index_folders(folders: &[PathBuf], key: &[u8; 32]) -> FolderIndex {
    let mut idx = FolderIndex::default();
    for folder in folders {
        let top = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Shared".into());
        let mut stack = vec![(folder.clone(), top, 0usize)];
        while let Some((dir, shown, depth)) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            let mut entries: Vec<_> = entries.flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            for e in entries {
                let name = e.file_name().to_string_lossy().into_owned();
                if hidden(&name, &e) {
                    continue;
                }
                // Never followed or shared: links of any kind (the type of the entry itself, not of what it points to).
                let Ok(ft) = e.file_type() else { continue };
                if ft.is_symlink() {
                    continue;
                }
                let inner = format!("{shown}/{name}");
                if ft.is_dir() {
                    if depth + 1 < MAX_DEPTH {
                        stack.push((e.path(), inner, depth + 1));
                    }
                    continue;
                }
                if !ft.is_file() || unfinished(&name) {
                    continue;
                }
                if idx.files.len() >= MAX_SHARED_FILES {
                    idx.more = true;
                    return idx;
                }
                let Ok(meta) = e.metadata() else { continue };
                let path = e.path();
                let size = meta.len();
                let modified =
                    meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64);
                let n = idx.files.len();
                if size > 0 {
                    for link in origin_links(&path) {
                        idx.by_link.insert(wanted_any(key, &link, size), n);
                    }
                }
                idx.files.push(SharedFile { path, shown: inner, size, modified });
            }
        }
    }
    idx
}

/// Hidden: a name starting with a dot, or (Windows) marked hidden or system.
fn hidden(name: &str, _e: &std::fs::DirEntry) -> bool {
    if name.starts_with('.') {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const HIDDEN: u32 = 0x2;
        const SYSTEM: u32 = 0x4;
        if _e.metadata().is_ok_and(|m| m.file_attributes() & (HIDDEN | SYSTEM) != 0) {
            return true;
        }
    }
    false
}

fn unfinished(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| UNFINISHED.contains(&ext.to_ascii_lowercase().as_str()))
}

/// The links a browser wrote on a file (where it was downloaded from): web links only.
pub(super) fn origin_links(path: &Path) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in raw_origins(path) {
        let Ok(u) = Url::parse(raw.trim()) else { continue };
        if matches!(u.scheme(), "http" | "https") && !out.contains(&u.to_string()) {
            out.push(u.to_string());
        }
    }
    out.truncate(4);
    out
}

#[cfg(target_os = "linux")]
fn raw_origins(path: &Path) -> Vec<String> {
    read_xattr(path, "user.xdg.origin.url").and_then(|b| String::from_utf8(b).ok()).into_iter().collect()
}

#[cfg(target_os = "macos")]
fn raw_origins(path: &Path) -> Vec<String> {
    // A property list: the file's link first, then the page it was on.
    let Some(bytes) = read_xattr(path, "com.apple.metadata:kMDItemWhereFroms") else { return Vec::new() };
    let Ok(value) = plist::Value::from_reader(std::io::Cursor::new(bytes)) else { return Vec::new() };
    value.as_array().map(|a| a.iter().filter_map(|v| v.as_string().map(str::to_string)).take(1).collect()).unwrap_or_default()
}

#[cfg(windows)]
fn raw_origins(path: &Path) -> Vec<String> {
    // The "downloaded from the internet" mark: `HostUrl=` is the file's link (`ReferrerUrl=` the page: not used).
    let mut stream = path.as_os_str().to_os_string();
    stream.push(":Zone.Identifier");
    let Ok(text) = std::fs::read(PathBuf::from(stream)) else { return Vec::new() };
    if text.len() > 64 * 1024 {
        return Vec::new();
    }
    String::from_utf8_lossy(&text).lines().filter_map(|l| l.trim().strip_prefix("HostUrl=").map(str::to_string)).collect()
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn raw_origins(_path: &Path) -> Vec<String> {
    Vec::new()
}

/// An extended attribute of the file itself (never of what a link points to), at most 64 KiB.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn read_xattr(path: &Path, name: &str) -> Option<Vec<u8>> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let p = CString::new(path.as_os_str().as_bytes()).ok()?;
    let n = CString::new(name).ok()?;
    let mut buf = vec![0u8; 64 * 1024];
    // SAFETY: both strings are NUL-terminated and live for the call; the buffer is writable for its whole length.
    #[cfg(target_os = "linux")]
    let len = unsafe { libc::lgetxattr(p.as_ptr(), n.as_ptr(), buf.as_mut_ptr().cast(), buf.len()) };
    // SAFETY: as above; position 0, and XATTR_NOFOLLOW: the attribute of a link itself, never of its target.
    #[cfg(target_os = "macos")]
    let len = unsafe { libc::getxattr(p.as_ptr(), n.as_ptr(), buf.as_mut_ptr().cast(), buf.len(), 0, libc::XATTR_NOFOLLOW) };
    if len <= 0 {
        return None;
    }
    buf.truncate(len as usize);
    Some(buf)
}

/// A ticket for a file of the shared folders that a browser saved from one of these links, at the size asked for.
pub(super) async fn offer_from_folders(shared: &Arc<Shared>, wants: &[&str], ip: IpAddr) -> Option<String> {
    let idx = folder_index(shared).await?;
    let n = wants.iter().filter(|w| !w.is_empty()).find_map(|w| idx.by_link.iter().find(|(k, _)| same(k, w)).map(|(_, n)| *n))?;
    let f = idx.files.get(n)?;
    still_there(f).await?;
    tracing::info!("home network: offering a file of a shared folder to another computer");
    give_ticket(shared, Ticket { path: f.path.clone(), size: f.size, version: String::new(), ip, until: Instant::now() + LIST_LIFE })
}

/// Still a plain file at its size (it may have changed since the folders were looked at).
async fn still_there(f: &SharedFile) -> Option<()> {
    let meta = tokio::fs::symlink_metadata(&f.path).await.ok()?;
    (meta.is_file() && meta.len() == f.size).then_some(())
}

/// A list of the shared folders for this computer: its ticket (the list is read with it, then its files).
pub(super) async fn list_ticket(shared: &Arc<Shared>, ip: IpAddr) -> Option<String> {
    let index = folder_index(shared).await?;
    let wire = WireList {
        files: index.files.iter().take(MAX_LISTED).map(|f| WireFile { p: f.shown.clone(), s: f.size, m: f.modified }).collect(),
        more: index.more || index.files.len() > MAX_LISTED,
    };
    let body = Arc::new(serde_json::to_vec(&wire).ok()?);
    let ticket = hex(&random::<16>());
    let mut lists = shared.lists.lock().unwrap();
    lists.retain(|_, l| l.until > Instant::now());
    if lists.len() >= MAX_LISTS {
        return None;
    }
    lists.insert(ticket.clone(), ListTicket { ip, until: Instant::now() + LIST_LIFE, index, body });
    tracing::info!("home network: another computer asked for the list of the shared folders");
    Some(ticket)
}

/// A list ticket, for the computer it was given to only, while it lasts (each use makes it last longer).
fn list_for(shared: &Shared, ticket: &str, ip: IpAddr) -> Option<ListTicket> {
    let mut lists = shared.lists.lock().unwrap();
    let l = lists.get_mut(ticket).filter(|l| l.ip == ip && l.until > Instant::now())?;
    l.until = Instant::now() + LIST_LIFE;
    Some(l.clone())
}

pub(super) fn list_body(shared: &Shared, ticket: &str, ip: IpAddr) -> Option<Arc<Vec<u8>>> {
    list_for(shared, ticket, ip).map(|l| l.body)
}

/// File `n` of a list given to this computer, as a one-file ticket to serve.
pub(super) async fn listed_file(shared: &Shared, ticket: &str, n: u32, ip: IpAddr) -> Option<Ticket> {
    let l = list_for(shared, ticket, ip)?;
    if n as usize >= MAX_LISTED {
        return None;
    }
    let f = l.index.files.get(n as usize)?;
    still_there(f).await?;
    Some(Ticket { path: f.path.clone(), size: f.size, version: String::new(), ip, until: l.until })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_home_folder_and_folders_already_shared_are_refused() {
        let home = Path::new("/home/me");
        assert!(refuse_folder(Path::new("/home/me"), Some(home), &[]).is_err());
        assert!(refuse_folder(Path::new("/home"), Some(home), &[]).is_err());
        assert!(refuse_folder(Path::new("/home/me/Downloads"), Some(home), &[]).is_ok());
        let shared = [PathBuf::from("/home/me/Downloads")];
        assert!(refuse_folder(Path::new("/home/me/Downloads"), Some(home), &shared).is_err());
        assert!(refuse_folder(Path::new("/home/me/Downloads/iso"), Some(home), &shared).is_err());
        assert!(refuse_folder(Path::new("/home/me/Videos"), Some(home), &shared).is_ok());
    }

    #[test]
    fn files_still_being_written_and_hidden_files_are_not_shared() {
        for n in ["a.part", "b.CRDOWNLOAD", "c.tmp", "d.partial", "e.download", "f.!ut"] {
            assert!(unfinished(n), "{n}");
        }
        for n in ["a.zip", "part", "notes.txt", "archive.tar.gz"] {
            assert!(!unfinished(n), "{n}");
        }
    }

    #[test]
    fn the_folders_are_listed_without_hidden_files_links_or_unfinished_ones() {
        let base = std::env::temp_dir().join(format!("velox-home-files-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let shared = base.join("Shared");
        std::fs::create_dir_all(shared.join("sub/deeper")).unwrap();
        std::fs::create_dir_all(shared.join(".secret")).unwrap();
        std::fs::write(shared.join("a.zip"), b"aaaa").unwrap();
        std::fs::write(shared.join("sub/b.iso"), b"bb").unwrap();
        std::fs::write(shared.join("sub/deeper/c.txt"), b"c").unwrap();
        std::fs::write(shared.join(".hidden"), b"x").unwrap();
        std::fs::write(shared.join(".secret/key"), b"x").unwrap();
        std::fs::write(shared.join("big.iso.crdownload"), b"x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/passwd", shared.join("passwd")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc", shared.join("etc")).unwrap();
        let idx = index_folders(&[shared], &[7u8; 32]);
        let mut shown: Vec<&str> = idx.files.iter().map(|f| f.shown.as_str()).collect();
        shown.sort();
        assert_eq!(shown, ["Shared/a.zip", "Shared/sub/b.iso", "Shared/sub/deeper/c.txt"]);
        assert!(!idx.more);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_is_found_by_the_link_its_browser_wrote_on_it() {
        use std::os::unix::ffi::OsStrExt;
        let base = std::env::temp_dir().join(format!("velox-home-files-origin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let f = base.join("tool.zip");
        std::fs::write(&f, b"0123456789").unwrap();
        let p = std::ffi::CString::new(f.as_os_str().as_bytes()).unwrap();
        let n = std::ffi::CString::new("user.xdg.origin.url").unwrap();
        let v = b"https://example.com/dl/tool.zip";
        // SAFETY: NUL-terminated strings and a readable buffer, all alive for the call.
        let r = unsafe { libc::setxattr(p.as_ptr(), n.as_ptr(), v.as_ptr().cast(), v.len(), 0) };
        if r != 0 {
            eprintln!("this file system keeps no user attributes: skipped");
            return;
        }
        assert_eq!(origin_links(&f), ["https://example.com/dl/tool.zip"]);
        let key = [9u8; 32];
        let idx = index_folders(std::slice::from_ref(&base), &key);
        assert_eq!(idx.by_link.get(&wanted_any(&key, "https://example.com/dl/tool.zip", 10)), Some(&0));
        assert!(!idx.by_link.contains_key(&wanted_any(&key, "https://example.com/dl/tool.zip", 11)), "the size counts");
        let _ = std::fs::remove_dir_all(&base);
    }
}
