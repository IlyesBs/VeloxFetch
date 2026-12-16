//! Watched links: a link the user asked VeloxFetch to keep an eye on, downloaded again when it changes.
//!
//! * Nothing is watched until the user adds a link. Each one is checked every so often (15 minutes to a week, the
//!   user's choice), in the background, one at a time, and "Check now" checks it at once.
//! * **A file** ("get this file when a new version is published"): its version is what the server says about it, the
//!   same answer a download starts with (`ETag`, `Last-Modified`, size), and the file a "latest" link leads to. When
//!   one of them changes, the file is downloaded again.
//! * **A page** (a release or download page): the download links on it. A link that was not there before is a new
//!   version: downloaded (at most [`MAX_NEW_PER_CHECK`] per check). An optional filter keeps only the links that
//!   contain every word of it ("x64 .exe"). The links already on the page when it was added are never downloaded.
//! * By default a new version waits for the user, exactly like a browser download (the download popup); the user can
//!   let it start at once instead. Videos are not watched.
//! * The page is only read (at most [`PAGE_LIMIT`]), never run; a link found on it is checked like any other download.
//!   Links with a user name or password are refused: the list is kept in the settings, in clear.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use url::Url;

use super::*;

const LIST_KEY: &str = "watch.list";
/// The last number given (a link removed never gives its number to another).
const NEXT_KEY: &str = "watch.next";
/// Links watched at once.
pub const MAX_WATCHES: usize = 50;
/// How often a link may be checked, in minutes (the default first).
const EVERY_CHOICES: &[u32] = &[1440, 15, 60, 360, 10080];
/// What is read of a page.
const PAGE_LIMIT: usize = 2 * 1024 * 1024;
const CHECK_WAIT: Duration = Duration::from_secs(30);
/// Links of a page remembered (all of them, also those the filter leaves out: changing the filter downloads nothing).
const MAX_SEEN: usize = 2000;
/// New links downloaded from one check of a page (a page that changed completely is not a reason for 500 downloads).
const MAX_NEW_PER_CHECK: usize = 5;
const MAX_FILTER: usize = 100;
/// Parts of a page read with it (see [`page_parts`]).
const MAX_PARTS: usize = 3;
/// How often the background loop looks for links due to be checked.
const TICK: Duration = Duration::from_secs(60);
const FIRST_TICK: Duration = Duration::from_secs(20);

/// One watched link and what is known of it.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct Watch {
    id: u64,
    url: String,
    /// Decided by the first check.
    kind: Option<WatchKind>,
    every: u32,
    filter: String,
    ask: bool,
    paused: bool,
    // A file: its version.
    etag: Option<String>,
    modified: Option<String>,
    size: Option<u64>,
    /// Where the link led (host and path, never the query: a signed link differs every time).
    target: Option<String>,
    // A page: the download links already seen on it.
    seen: Vec<String>,
    checked_at: Option<i64>,
    changed_at: Option<i64>,
    error: Option<String>,
    /// New versions found since the link was added.
    found: u32,
}

#[derive(Default)]
pub(super) struct WatchState {
    list: Vec<Watch>,
    next: u64,
    checking: HashSet<u64>,
}

impl WatchState {
    pub(super) fn load(store: &SqliteStore) -> Self {
        let list: Vec<Watch> = store
            .get_setting(LIST_KEY)
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str(&s).map_err(|e| tracing::warn!(error = %e, "the watched links could not be read")).ok())
            .unwrap_or_default();
        let mut list = list;
        for w in &mut list {
            if !EVERY_CHOICES.contains(&w.every) {
                w.every = EVERY_CHOICES[0]; // a damaged entry is checked once a day
            }
        }
        let saved = store.get_setting(NEXT_KEY).ok().flatten().and_then(|n| n.parse::<u64>().ok()).unwrap_or(0);
        let next = list.iter().map(|w| w.id).max().unwrap_or(0).max(saved);
        WatchState { list, next, checking: HashSet::new() }
    }
}

/// What one check found.
enum Found {
    /// The first look: what the link is now (nothing to download).
    First,
    Same,
    /// New versions: the links to download.
    New(Vec<String>),
}

/// What a check learnt, written back to the watched link.
struct Checked {
    kind: WatchKind,
    etag: Option<String>,
    modified: Option<String>,
    size: Option<u64>,
    target: Option<String>,
    seen: Vec<String>,
}

impl DownloadManager {
    /// The watched links, in the order they were added.
    pub fn list_watches(&self) -> Vec<WatchDto> {
        let w = self.inner.watched.lock().unwrap();
        w.list.iter().map(|x| dto(x, w.checking.contains(&x.id))).collect()
    }

    /// Watch a link. Its first check starts at once (it learns what the link is now; nothing is downloaded).
    pub async fn add_watch(&self, req: AddWatch) -> Result<WatchDto, ManagerError> {
        let url = watchable(&req.url)?;
        let every = every(req.every)?;
        let filter = filter(req.filter.as_deref())?;
        let key = crate::batch::normalize(&url);
        let watch = {
            let mut w = self.inner.watched.lock().unwrap();
            if w.list.len() >= MAX_WATCHES {
                return Err(ManagerError::invalid(format!("at most {MAX_WATCHES} links can be watched")));
            }
            if w.list.iter().any(|x| Url::parse(&x.url).is_ok_and(|u| crate::batch::normalize(&u) == key)) {
                return Err(ManagerError::invalid("this link is already watched"));
            }
            w.next += 1;
            let watch = Watch { id: w.next, url: url.to_string(), every, filter, ask: req.ask.unwrap_or(true), ..Default::default() };
            w.list.push(watch.clone());
            watch
        };
        self.save_watches().await?;
        tracing::info!(id = watch.id, "a link is watched");
        let this = self.clone();
        let id = watch.id;
        tokio::spawn(async move {
            let _ = this.check_watch(id).await;
        });
        Ok(dto(&watch, false))
    }

    /// Change how a watched link is checked, or pause it.
    pub async fn edit_watch(&self, req: EditWatch) -> Result<WatchDto, ManagerError> {
        let every = req.every.map(|e| every(Some(e))).transpose()?;
        let filter = req.filter.as_deref().map(|f| filter(Some(f))).transpose()?;
        let out = {
            let mut w = self.inner.watched.lock().unwrap();
            let checking = w.checking.contains(&req.id);
            let x = w.list.iter_mut().find(|x| x.id == req.id).ok_or_else(|| ManagerError::invalid("this link is no longer watched"))?;
            if let Some(e) = every {
                x.every = e;
            }
            if let Some(f) = filter {
                x.filter = f;
            }
            if let Some(a) = req.ask {
                x.ask = a;
            }
            if let Some(p) = req.paused {
                x.paused = p;
            }
            dto(x, checking)
        };
        self.save_watches().await?;
        self.emit_watches();
        Ok(out)
    }

    /// Stop watching a link (what it downloaded stays).
    pub async fn remove_watch(&self, id: u64) -> Result<(), ManagerError> {
        {
            let mut w = self.inner.watched.lock().unwrap();
            let before = w.list.len();
            w.list.retain(|x| x.id != id);
            if w.list.len() == before {
                return Err(ManagerError::invalid("this link is no longer watched"));
            }
        }
        self.save_watches().await?;
        self.emit_watches();
        Ok(())
    }

    /// Check a watched link now; what is new is downloaded (or waits for the user).
    pub async fn check_watch(&self, id: u64) -> Result<WatchDto, ManagerError> {
        let watch = {
            let mut w = self.inner.watched.lock().unwrap();
            let x = w.list.iter().find(|x| x.id == id).cloned().ok_or_else(|| ManagerError::invalid("this link is no longer watched"))?;
            if !w.checking.insert(id) {
                return Ok(dto(&x, true)); // already being checked
            }
            x
        };
        self.emit_watches();
        let result = tokio::time::timeout(CHECK_WAIT * 2, self.look(&watch)).await.unwrap_or_else(|_| Err(TIMEOUT.into()));
        let now = finish_by::now_secs();
        let (found, out) = {
            let mut w = self.inner.watched.lock().unwrap();
            w.checking.remove(&id);
            let Some(x) = w.list.iter_mut().find(|x| x.id == id) else {
                return Err(ManagerError::invalid("this link is no longer watched"));
            };
            x.checked_at = Some(now);
            let found = match result {
                Ok((checked, found)) => {
                    x.error = None;
                    x.kind = Some(checked.kind);
                    x.etag = checked.etag;
                    x.modified = checked.modified;
                    x.size = checked.size;
                    x.target = checked.target;
                    x.seen = checked.seen;
                    if let Found::New(links) = &found {
                        x.found += 1;
                        x.changed_at = Some(now);
                        tracing::info!(id, links = links.len(), "a watched link changed");
                    }
                    found
                }
                Err(why) => {
                    tracing::info!(id, error = %why, "a watched link could not be checked");
                    x.error = Some(why);
                    Found::Same
                }
            };
            (found, dto(x, false))
        };
        self.save_watches().await?;
        if let Found::New(links) = found {
            self.take_new(&watch, &links).await;
        }
        self.emit_watches();
        Ok(out)
    }

    /// The links a check found, downloaded or put in front of the user.
    async fn take_new(&self, watch: &Watch, links: &[String]) {
        let (mut waiting, mut started) = (0u32, 0u32);
        for link in links {
            let req = NewDownload { url: link.clone(), ..Default::default() };
            let r = if watch.ask {
                self.add_pending_from(req, BrowserContext::default(), false, pending::Via::Watch).await.map(|_| waiting += 1)
            } else {
                self.create_download(req).await.map(|_| started += 1)
            };
            if let Err(e) = r {
                tracing::info!(id = watch.id, error = %e, "the new version of a watched link was not taken");
            }
        }
        let name = Url::parse(&watch.url).map(|u| crate::intelligence::display_url(&u)).unwrap_or_default();
        self.emit(ManagerEvent::WatchFound { id: watch.id, name, waiting, started });
    }

    /// Look at the link: what it is now, and what changed since the last look.
    async fn look(&self, watch: &Watch) -> Result<(Checked, Found), String> {
        let url = Url::parse(&watch.url).map_err(|_| "invalid".to_string())?;
        let http = self.media_client();
        match watch.kind {
            Some(WatchKind::Page) => self.look_at_page(&http, &url, watch).await,
            Some(WatchKind::File) => look_at_file(&http, &url, watch).await,
            None => {
                let info = probe(&http, &url).await?;
                if is_web_page(info.content_type.as_deref()) {
                    self.look_at_page(&http, &url, watch).await
                } else {
                    let (checked, _) = file_version(&info);
                    Ok((checked, Found::First))
                }
            }
        }
    }

    async fn look_at_page(&self, http: &http_client::HttpClient, url: &Url, watch: &Watch) -> Result<(Checked, Found), String> {
        let (base, mut html) = read_page(http, url).await?;
        // Parts of the page it asks for by itself, as plain HTML (a release page's list of files): read too, from the
        // same site only, a few at most, within the same limit.
        for part in page_parts(&html, &base) {
            if html.len() >= PAGE_LIMIT {
                break;
            }
            if let Ok((_, more)) = read_page(http, &part).await {
                html.push('\n');
                html.push_str(within(&more, PAGE_LIMIT.saturating_sub(html.len())));
            }
        }
        let links = page_links(&html, &base);
        let seen: HashSet<&str> = watch.seen.iter().map(String::as_str).collect();
        let first = watch.kind.is_none();
        let new: Vec<String> = links
            .iter()
            .filter(|(key, _)| !seen.contains(key.as_str()))
            .filter(|(_, link)| matches_filter(link, &watch.filter))
            .map(|(_, link)| link.clone())
            .take(MAX_NEW_PER_CHECK)
            .collect();
        // Remembered: the links on the page now (newest first), then those seen before that are gone (a link that
        // comes back is not new).
        let mut keep: Vec<String> = links.iter().map(|(k, _)| k.clone()).collect();
        let on_page: HashSet<&str> = links.iter().map(|(k, _)| k.as_str()).collect();
        keep.extend(watch.seen.iter().filter(|k| !on_page.contains(k.as_str())).cloned());
        keep.truncate(MAX_SEEN);
        let checked = Checked { kind: WatchKind::Page, etag: None, modified: None, size: None, target: None, seen: keep };
        let found = if first {
            Found::First
        } else if new.is_empty() {
            Found::Same
        } else {
            Found::New(new)
        };
        Ok((checked, found))
    }

    async fn save_watches(&self) -> Result<(), ManagerError> {
        let (json, next) = {
            let w = self.inner.watched.lock().unwrap();
            (serde_json::to_string(&w.list).map_err(|e| ManagerError::invalid(e.to_string()))?, w.next)
        };
        self.put_setting(NEXT_KEY, next.to_string()).await?;
        self.put_setting(LIST_KEY, json).await
    }

    fn emit_watches(&self) {
        self.emit(ManagerEvent::Watches { watches: self.list_watches() });
    }

    /// Checks the watched links that are due, one at a time, while the app runs.
    pub(super) fn spawn_watch_checks(&self) {
        let mgr = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(FIRST_TICK).await;
            loop {
                if mgr.inner.shutting_down.load(Ordering::Relaxed) {
                    return;
                }
                let due: Vec<u64> = {
                    let now = finish_by::now_secs();
                    let w = mgr.inner.watched.lock().unwrap();
                    w.list.iter().filter(|x| is_due(x, now)).map(|x| x.id).collect()
                };
                for id in due {
                    if mgr.inner.shutting_down.load(Ordering::Relaxed) {
                        return;
                    }
                    let _ = mgr.check_watch(id).await;
                }
                tokio::time::sleep(TICK).await;
            }
        });
    }
}

fn dto(x: &Watch, checking: bool) -> WatchDto {
    let shown = Url::parse(&x.url).ok();
    WatchDto {
        id: x.id,
        url: shown.as_ref().map(crate::intelligence::display_url).unwrap_or_default(),
        host: shown.as_ref().and_then(|u| u.host_str()).unwrap_or("").to_string(),
        kind: x.kind,
        every: x.every,
        filter: x.filter.clone(),
        ask: x.ask,
        paused: x.paused,
        checking,
        checked_at: x.checked_at,
        changed_at: x.changed_at,
        next_at: (!x.paused).then(|| x.checked_at.map_or(0, |c| c + i64::from(x.every) * 60)),
        error: x.error.clone(),
        found: x.found,
        links: (x.kind == Some(WatchKind::Page)).then_some(x.seen.len() as u32),
        size: x.size,
    }
}

fn is_due(x: &Watch, now: i64) -> bool {
    !x.paused && x.checked_at.is_none_or(|c| now >= c + i64::from(x.every) * 60)
}

/// A link that can be watched: a web link (not a video), without a user name or password.
fn watchable(s: &str) -> Result<Url, ManagerError> {
    let url = validate::url_without_credentials(s.trim())?;
    if crate::is_stream_link(&url) || media_engine::is_site_page(&url) {
        return Err(ManagerError::invalid("videos cannot be watched: download them from the video's page"));
    }
    Ok(url)
}

fn every(e: Option<u32>) -> Result<u32, ManagerError> {
    match e {
        None => Ok(EVERY_CHOICES[0]),
        Some(e) if EVERY_CHOICES.contains(&e) => Ok(e),
        Some(_) => Err(ManagerError::invalid("check every 15 minutes, hour, 6 hours, day or week")),
    }
}

fn filter(f: Option<&str>) -> Result<String, ManagerError> {
    let f = f.unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
    if f.chars().count() > MAX_FILTER {
        return Err(ManagerError::invalid(format!("the filter is too long (at most {MAX_FILTER} characters)")));
    }
    Ok(f)
}

/// Every word of the filter is in the link (any case). An empty filter keeps everything.
fn matches_filter(link: &str, filter: &str) -> bool {
    let link = link.to_lowercase();
    filter.split_whitespace().all(|w| link.contains(&w.to_lowercase()))
}

fn is_web_page(content_type: Option<&str>) -> bool {
    content_type.is_some_and(|c| {
        let c = c.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        c == "text/html" || c == "application/xhtml+xml"
    })
}

/// Why a check failed, as a short code the page says in the user's language: `status <code>`, [`TIMEOUT`],
/// `unreachable`, `not_page` (a page that no longer is one), `now_page` (a file link that leads to a page now),
/// `unreadable`, `invalid`.
fn why(e: http_client::HttpError) -> String {
    match e {
        http_client::HttpError::Status { status, .. } => format!("status {status}"),
        http_client::HttpError::SlowToAnswer => TIMEOUT.into(),
        e => {
            tracing::debug!(error = %e, "a watched link could not be reached");
            "unreachable".into()
        }
    }
}

const TIMEOUT: &str = "timeout";

async fn probe(http: &http_client::HttpClient, url: &Url) -> Result<http_client::ResourceInfo, String> {
    tokio::time::timeout(CHECK_WAIT, http.probe(url)).await.map_err(|_| TIMEOUT.to_string())?.map_err(why)
}

/// The version of a file, as the server describes it.
fn file_version(info: &http_client::ResourceInfo) -> (Checked, ()) {
    let target = Url::parse(&info.final_url).ok().map(|u| format!("{}{}", u.host_str().unwrap_or(""), u.path()));
    let etag = info.etag.as_deref().map(|e| e.trim_start_matches("W/").to_string());
    (Checked { kind: WatchKind::File, etag, modified: info.last_modified.clone(), size: info.content_length, target, seen: Vec::new() }, ())
}

/// A new version of a file: it leads somewhere else, or the server describes it differently (its strongest sign
/// first: a sign the server gives only now, or no longer gives, is not a change).
fn file_changed(old: &Watch, new: &Checked) -> bool {
    fn differ<T: PartialEq>(a: &Option<T>, b: &Option<T>) -> Option<bool> {
        match (a, b) {
            (Some(a), Some(b)) => Some(a != b),
            _ => None,
        }
    }
    differ(&old.target, &new.target) == Some(true)
        || differ(&old.etag, &new.etag)
            .or_else(|| differ(&old.modified, &new.modified))
            .or_else(|| differ(&old.size, &new.size))
            .unwrap_or(false)
}

async fn look_at_file(http: &http_client::HttpClient, url: &Url, watch: &Watch) -> Result<(Checked, Found), String> {
    let info = probe(http, url).await?;
    if is_web_page(info.content_type.as_deref()) {
        return Err("now_page".into());
    }
    let (checked, _) = file_version(&info);
    let found = if file_changed(watch, &checked) { Found::New(vec![watch.url.clone()]) } else { Found::Same };
    Ok((checked, found))
}

/// The page (at most [`PAGE_LIMIT`]) and the address it was read from, after redirects.
async fn read_page(http: &http_client::HttpClient, url: &Url) -> Result<(Url, String), String> {
    use futures_util::StreamExt;
    let read = async {
        let resp = http.get(url).await.map_err(why)?;
        let ctype = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).map(str::to_string);
        if !is_web_page(ctype.as_deref()) {
            return Err("not_page".to_string());
        }
        let base = resp.url().clone();
        let mut body = Vec::new();
        let mut stream = std::pin::pin!(http_client::response_stream(resp));
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| "unreadable".to_string())?;
            let room = PAGE_LIMIT - body.len();
            body.extend_from_slice(&chunk[..chunk.len().min(room)]);
            if body.len() >= PAGE_LIMIT {
                break; // the rest of a very long page is not read
            }
        }
        Ok((base, String::from_utf8_lossy(&body).into_owned()))
    };
    tokio::time::timeout(CHECK_WAIT, read).await.map_err(|_| TIMEOUT.to_string())?
}

/// The start of `s`, at most `room` bytes (never cutting a character).
fn within(s: &str, room: usize) -> &str {
    let mut n = room.min(s.len());
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    &s[..n]
}

/// The parts a page includes by address (`<include-fragment src="...">`, as release pages list their files): on the
/// page's own site (same scheme, host and port), at most [`MAX_PARTS`].
fn page_parts(html: &str, base: &Url) -> Vec<Url> {
    let lower = html.to_ascii_lowercase();
    let mut out: Vec<Url> = Vec::new();
    let mut at = 0;
    while let Some(i) = lower[at..].find("<include-fragment") {
        let start = at + i;
        let end = lower[start..].find('>').map_or(lower.len(), |e| start + e);
        at = end;
        let tag = &html[start..end];
        let Some(j) = tag.to_ascii_lowercase().find(" src=") else { continue };
        let value = &tag[j + 5..];
        let raw = match value.chars().next() {
            Some(q @ ('"' | '\'')) => value[1..].split(q).next().unwrap_or(""),
            _ => value.split(char::is_whitespace).next().unwrap_or(""),
        };
        let raw = raw.trim().replace("&amp;", "&");
        if raw.is_empty() || raw.len() > 4096 {
            continue;
        }
        let Ok(mut part) = base.join(&raw) else { continue };
        part.set_fragment(None);
        if part.origin() != base.origin() || part == *base || out.contains(&part) {
            continue;
        }
        out.push(part);
        if out.len() >= MAX_PARTS {
            break;
        }
    }
    out
}

/// The download links of a page, in page order, once each: (the link as remembered, the link).
/// Only `href`s of web links to a file VeloxFetch recognises (not streams); relative links are read against the page.
fn page_links(html: &str, base: &Url) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let lower = html.to_ascii_lowercase();
    let mut at = 0;
    while let Some(i) = lower[at..].find("href") {
        let start = at + i + 4;
        at = start;
        let rest = &html[start..];
        let trimmed = rest.trim_start();
        let Some(after_eq) = trimmed.strip_prefix('=') else { continue };
        let value = after_eq.trim_start();
        let raw = match value.chars().next() {
            Some(q @ ('"' | '\'')) => value[1..].split(q).next().unwrap_or(""),
            Some(_) => value.split(|c: char| c.is_whitespace() || c == '>').next().unwrap_or(""),
            None => "",
        };
        let raw = raw.trim().replace("&amp;", "&").replace("&#38;", "&");
        if raw.is_empty() || raw.len() > 4096 {
            continue;
        }
        let Ok(mut link) = base.join(&raw) else { continue };
        link.set_fragment(None);
        if !matches!(link.scheme(), "http" | "https") || !link.username().is_empty() || link.password().is_some() {
            continue;
        }
        if !crate::batch::looks_like_file(&link) || crate::is_stream_link(&link) {
            continue;
        }
        let key = crate::batch::normalize(&link);
        if seen.insert(key.clone()) {
            out.push((key, link.to_string()));
            if out.len() >= MAX_SEEN {
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Url {
        Url::parse("https://example.com/releases/").unwrap()
    }

    #[test]
    fn links_on_a_page() {
        let html = r#"<a href="app-1.2.exe">x</a> <A HREF='/dl/app-1.2.zip?x=1&amp;y=2#top'>z</A>
            <a href=https://cdn.example.org/app.dmg>m</a> <a href="notes.html">n</a> <a href="javascript:alert(1)">j</a>
            <a href="ftp://example.com/a.zip">f</a> <a href="https://u:p@example.com/a.zip">c</a> <a href="app-1.2.exe">again</a>
            <a href="live.m3u8">s</a> <link href="style.css"> <a href = "spaced.7z">s</a>"#;
        let links: Vec<String> = page_links(html, &base()).into_iter().map(|(_, l)| l).collect();
        assert_eq!(
            links,
            [
                "https://example.com/releases/app-1.2.exe",
                "https://example.com/dl/app-1.2.zip?x=1&y=2",
                "https://cdn.example.org/app.dmg",
                "https://example.com/releases/spaced.7z",
            ]
        );
    }

    #[test]
    fn a_long_page_or_odd_text_is_safe() {
        assert!(page_links("href", &base()).is_empty());
        assert!(page_links("href=", &base()).is_empty());
        assert!(page_links("href=\"", &base()).is_empty());
        assert!(page_links("<a href='é.zip'>ü</a>href = 'ü.zip", &base()).len() == 2);
        let many: String = (0..3000).map(|i| format!("<a href=\"f{i}.zip\">")).collect();
        assert_eq!(page_links(&many, &base()).len(), MAX_SEEN);
    }

    #[test]
    fn parts_of_a_page_from_its_own_site() {
        let html = r#"<include-fragment loading="lazy" src="https://example.com/o/r/releases/expanded_assets/v1.2"></include-fragment>
            <INCLUDE-FRAGMENT src='/o/r/releases/expanded_assets/v1.1'> <include-fragment src="https://evil.example/x">
            <include-fragment src="http://example.com/plain"> <include-fragment> <include-fragment src="/a"> <include-fragment src="/b">"#;
        let parts: Vec<String> = page_parts(html, &base()).into_iter().map(String::from).collect();
        assert_eq!(
            parts,
            [
                "https://example.com/o/r/releases/expanded_assets/v1.2",
                "https://example.com/o/r/releases/expanded_assets/v1.1",
                "https://example.com/a",
            ]
        );
        assert!(page_parts("<include-fragment src=", &base()).is_empty());
        assert!(page_parts("<include-fragment src=\"\">", &base()).is_empty());
        assert!(page_parts("<include-fragment src=\"/releases/\">", &base()).is_empty(), "never the page itself");
        assert_eq!(within("aé", 2), "a");
        assert_eq!(within("aé", 3), "aé");
        assert_eq!(within("aé", 99), "aé");
    }

    #[test]
    fn the_filter_needs_every_word() {
        assert!(matches_filter("https://x/app-x64-setup.EXE", "x64 .exe"));
        assert!(!matches_filter("https://x/app-arm64-setup.exe", "x64 .exe"));
        assert!(matches_filter("https://x/anything", ""));
        assert_eq!(filter(Some("  x64   .exe ")).unwrap(), "x64 .exe");
        assert!(filter(Some(&"a".repeat(101))).is_err());
    }

    #[test]
    fn a_file_changes_when_its_strongest_sign_does() {
        let old = Watch {
            etag: Some("\"a\"".into()),
            modified: Some("Mon".into()),
            size: Some(10),
            target: Some("h/app-1.zip".into()),
            ..Default::default()
        };
        let same = Checked {
            kind: WatchKind::File,
            etag: Some("\"a\"".into()),
            modified: Some("Tue".into()),
            size: Some(11),
            target: Some("h/app-1.zip".into()),
            seen: vec![],
        };
        // the ETag decides when both have one
        assert!(!file_changed(&old, &same));
        assert!(file_changed(&old, &Checked { etag: Some("\"b\"".into()), ..same_as(&same) }));
        // a "latest" link that leads to another file
        assert!(file_changed(&old, &Checked { target: Some("h/app-2.zip".into()), ..same_as(&same) }));
        // no ETag any more: the date decides
        assert!(file_changed(&old, &Checked { etag: None, ..same_as(&same) }));
        assert!(!file_changed(&old, &Checked { etag: None, modified: Some("Mon".into()), ..same_as(&same) }));
        // nothing but the size
        let bare = Watch { size: Some(10), ..Default::default() };
        assert!(file_changed(&bare, &Checked { etag: None, modified: None, size: Some(12), target: None, ..same_as(&same) }));
        assert!(!file_changed(&bare, &Checked { etag: None, modified: None, size: None, target: None, ..same_as(&same) }));
    }

    fn same_as(c: &Checked) -> Checked {
        Checked { kind: c.kind, etag: c.etag.clone(), modified: c.modified.clone(), size: c.size, target: c.target.clone(), seen: vec![] }
    }

    #[test]
    fn due_and_choices() {
        let w = Watch { every: 60, checked_at: Some(1000), ..Default::default() };
        assert!(!is_due(&w, 1000 + 3599));
        assert!(is_due(&w, 1000 + 3600));
        assert!(!is_due(&Watch { paused: true, ..w.clone() }, 99999));
        assert!(is_due(&Watch { checked_at: None, ..w }, 0));
        assert_eq!(every(None).unwrap(), 1440);
        assert!(every(Some(5)).is_err());
        assert!(every(Some(15)).is_ok());
    }

    #[test]
    fn what_can_be_watched() {
        assert!(watchable("https://example.com/app.zip").is_ok());
        assert!(watchable("https://user:pw@example.com/app.zip").is_err());
        assert!(watchable("https://example.com/live.m3u8").is_err());
        assert!(watchable("https://www.youtube.com/watch?v=abc").is_err());
        assert!(watchable("file:///etc/passwd").is_err());
        assert!(is_web_page(Some("text/html; charset=utf-8")));
        assert!(!is_web_page(Some("application/zip")));
        assert!(!is_web_page(None));
    }

    #[test]
    fn the_list_survives_a_round_trip() {
        let w = Watch { id: 3, url: "https://e.com/a.zip".into(), every: 60, ask: true, seen: vec!["x".into()], ..Default::default() };
        let back: Vec<Watch> = serde_json::from_str(&serde_json::to_string(&vec![w.clone()]).unwrap()).unwrap();
        assert_eq!(back, vec![w]);
        // an older or damaged entry keeps what it can
        let partial: Vec<Watch> = serde_json::from_str(r#"[{"id":1,"url":"https://e.com/a.zip"}]"#).unwrap();
        assert_eq!(partial[0].url, "https://e.com/a.zip");
        assert!(!partial[0].paused && partial[0].seen.is_empty());
    }
}
