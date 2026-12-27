//! "Look inside" a ZIP before downloading it, and download only the files chosen in it.
//!
//! [`DownloadManager::peek_archive`] reads the archive's list of files from its last bytes (`zipdir.rs`): two small
//! ranged requests, whatever the archive's size. The list stays here, under a token; the UI only ever names files by
//! their number in it, so a page can never make the app fetch other bytes or write anywhere else.
//!
//! [`DownloadManager::extract_from_archive`] starts a job that fetches each chosen file's bytes alone (its local header,
//! then its data), unpacks them (stored or deflate) into `<name>.part` in a folder named after the archive in the
//! download folder, checks the size and the CRC-32 the archive gives, and only then renames it: never over another
//! file (`name (1).ext`). A file that does not match is not kept. The bytes pass through the user's global limit and
//! Smart throttle like any download, and finished files are marked as downloaded from the internet like any download.

use std::collections::BTreeMap;
use std::io::Write;

use futures_util::StreamExt;
use tokio_util::sync::CancellationToken;
use url::Url;

use super::*;
use crate::zipdir::{self, Entry, Tail, ZipError};

/// Lists kept for the dialog (the newest ones).
const MAX_LISTINGS: usize = 8;
/// Files fetched in one job.
const MAX_CHOSEN: usize = 10_000;
/// Finished jobs kept in the list.
pub(super) const MAX_JOBS: usize = 50;
/// A file's bytes are asked again this many times after a network error, from its start.
const TRIES: u32 = 3;
/// Progress is told this often.
pub(super) const TELL_EVERY: Duration = Duration::from_millis(250);

struct Listing {
    url: Url,
    etag: Option<String>,
    archive: String,
    entries: Vec<Entry>,
}

pub(super) struct Job {
    pub(super) dto: ArchiveJobDto,
    pub(super) cancel: CancellationToken,
    /// The saved files, in order.
    pub(super) saved: Vec<PathBuf>,
}

#[derive(Default)]
pub(super) struct ArchiveState {
    listings: BTreeMap<u64, Listing>,
    next_listing: u64,
    pub(super) jobs: BTreeMap<u64, Job>,
    pub(super) next_job: u64,
}

fn zip_error(e: ZipError) -> ManagerError {
    match e {
        ZipError::NotZip => ManagerError::invalid("this is not a ZIP archive"),
        ZipError::Split => ManagerError::invalid("this archive is split over several files: download all of them"),
        ZipError::TooBig => ManagerError::invalid("this archive has too many files to list: download the whole archive"),
        ZipError::Damaged(_) => ManagerError::invalid("this archive looks damaged: download the whole archive"),
    }
}

/// Why a file could not be taken out: a short stable code (the UI says it in the user's language), the details, and
/// whether asking again may help.
pub(super) type Failure = (&'static str, String, bool);

fn http_error(e: http_client::HttpError) -> ManagerError {
    ManagerError::invalid(format!("the server did not answer: {e}"))
}

/// The archive's name without `.zip`, as a folder name (`archive` when nothing is left).
pub(super) fn folder_name(archive: &str) -> String {
    let stem = archive.strip_suffix(".zip").or_else(|| archive.strip_suffix(".ZIP")).unwrap_or(archive);
    let clean = path_safety::sanitize_filename(stem);
    if stem.trim().is_empty() || clean.is_empty() || path_safety::check_component(&clean).is_err() {
        "archive".into()
    } else {
        clean
    }
}

/// `dir/name`, or `dir/name (1).ext`, `(2)`...: the first that is not there (as a file, a folder or a `.part`).
pub(super) fn free_path(dir: &Path, name: &str) -> PathBuf {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    let taken = |p: &Path| p.symlink_metadata().is_ok() || part_path(p).symlink_metadata().is_ok();
    let first = dir.join(name);
    if !taken(&first) {
        return first;
    }
    (1..10_000).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|p| !taken(p)).unwrap_or(first)
}

/// Writes what it is given to the file, counting it and its CRC-32, and refuses more than the archive said the file
/// holds (an archive that lies about a size cannot fill the disk).
struct Out {
    file: std::fs::File,
    written: u64,
    limit: u64,
    crc: flate2::Crc,
}

impl Write for Out {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.written + buf.len() as u64 > self.limit {
            return Err(std::io::Error::other("the file is bigger than the archive says"));
        }
        let n = self.file.write(buf)?;
        self.crc.update(&buf[..n]);
        self.written += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

enum Sink {
    Stored(Out),
    Deflate(flate2::write::DeflateDecoder<Out>),
}

impl Sink {
    fn new(method: u16, out: Out) -> Self {
        if method == 8 {
            Sink::Deflate(flate2::write::DeflateDecoder::new(out))
        } else {
            Sink::Stored(out)
        }
    }

    fn write_all(&mut self, b: &[u8]) -> std::io::Result<()> {
        match self {
            Sink::Stored(o) => o.write_all(b),
            Sink::Deflate(d) => d.write_all(b),
        }
    }

    fn finish(self) -> std::io::Result<Out> {
        match self {
            Sink::Stored(o) => Ok(o),
            Sink::Deflate(d) => d.finish(),
        }
    }
}

impl DownloadManager {
    pub(super) fn archives(&self) -> std::sync::MutexGuard<'_, ArchiveState> {
        self.inner.archives.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Bytes `start..=end` of the archive, whole (at most `cap`), through the user's limits.
    async fn archive_bytes(&self, url: &Url, etag: Option<&str>, start: u64, end: u64, cap: u64) -> Result<Vec<u8>, ManagerError> {
        if end < start || end - start + 1 > cap {
            return Err(ManagerError::invalid("this archive looks damaged: download the whole archive"));
        }
        let http = self.media_client();
        let r = http.get_range_with(url, start, end, etag, &Default::default()).await.map_err(http_error)?;
        let mut body = Box::pin(r.into_stream());
        let mut out = Vec::with_capacity((end - start + 1) as usize);
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(http_error)?;
            self.count_received(chunk.len() as u64);
            out.extend_from_slice(&chunk);
            if out.len() as u64 > end - start + 1 {
                return Err(ManagerError::invalid("the server sent more than was asked"));
            }
        }
        if out.len() as u64 != end - start + 1 {
            return Err(ManagerError::invalid("the server sent less than was asked"));
        }
        Ok(out)
    }

    /// The list of files in a ZIP, read from its end (nothing else is downloaded).
    pub async fn peek_archive(&self, req: PeekArchive) -> Result<ArchiveListingDto, ManagerError> {
        let (url, credentials) = validate::split_credentials(validate::url(req.url.trim())?);
        if credentials.is_some() {
            return Err(ManagerError::invalid("links with a user name or password are not supported here"));
        }
        let http = self.media_client();
        let info = tokio::time::timeout(Duration::from_secs(30), http.probe(&url))
            .await
            .map_err(|_| ManagerError::invalid("the server did not answer in time"))?
            .map_err(http_error)?;
        let total = info.content_length.filter(|_| info.range_verified).ok_or_else(|| {
            ManagerError::invalid("this server cannot send part of a file, so the archive cannot be looked into: download it whole")
        })?;
        let etag = info.etag.clone().filter(|e| http_client::is_strong_etag(e));
        let final_url = Url::parse(&info.final_url).unwrap_or(url);
        let start = total.saturating_sub(zipdir::TAIL_LEN);
        let tail = self.archive_bytes(&final_url, etag.as_deref(), start, total.saturating_sub(1), zipdir::TAIL_LEN).await?;
        let dir = match zipdir::parse_tail(&tail, start, total).map_err(zip_error)? {
            Tail::Found(d) => d,
            Tail::Zip64At(at) => {
                let rec = self.archive_bytes(&final_url, etag.as_deref(), at, at + 55, 56).await?;
                zipdir::parse_zip64_end(&rec, at).map_err(zip_error)?
            }
        };
        let entries = if dir.entries == 0 {
            Vec::new()
        } else {
            let buf = self.archive_bytes(&final_url, etag.as_deref(), dir.offset, dir.offset + dir.size - 1, zipdir::MAX_DIRECTORY).await?;
            zipdir::parse_directory(&buf, dir.entries, total).map_err(zip_error)?
        };
        let archive = downloader_core::filename::choose_filename(&info, &final_url);
        let files: Vec<ArchiveEntryDto> = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| !e.dir)
            .map(|(i, e)| ArchiveEntryDto {
                index: i as u32,
                name: e.name.clone(),
                size: e.size,
                compressed: e.compressed,
                kind: downloader_core::classify_file(&e.name, None),
                why_not: if e.encrypted {
                    Some("encrypted".into())
                } else if !matches!(e.method, 0 | 8) {
                    Some("method".into())
                } else if zipdir::safe_parts(&e.name).is_none() {
                    Some("name".into())
                } else {
                    None
                },
            })
            .collect();
        let token = {
            let mut a = self.archives();
            a.next_listing += 1;
            let token = a.next_listing;
            a.listings.insert(token, Listing { url: final_url, etag, archive: archive.clone(), entries });
            while a.listings.len() > MAX_LISTINGS {
                a.listings.pop_first();
            }
            token
        };
        Ok(ArchiveListingDto { token, archive, total_size: total, files })
    }

    /// Download only the chosen files of a listed archive (by their number in the list).
    pub async fn extract_from_archive(&self, req: ExtractFromArchive) -> Result<ArchiveJobDto, ManagerError> {
        if req.entries.is_empty() {
            return Err(ManagerError::invalid("choose at least one file"));
        }
        if req.entries.len() > MAX_CHOSEN {
            return Err(ManagerError::invalid("too many files at once: 10000 at most"));
        }
        let (url, etag, archive, chosen) = {
            let a = self.archives();
            let l = a.listings.get(&req.token).ok_or_else(|| ManagerError::invalid("look inside the archive again"))?;
            let mut chosen = Vec::new();
            let mut seen = std::collections::BTreeSet::new();
            for &i in &req.entries {
                let e = l.entries.get(i as usize).ok_or_else(|| ManagerError::invalid("look inside the archive again"))?;
                if !e.supported() || zipdir::safe_parts(&e.name).is_none() {
                    return Err(ManagerError::invalid("one of these files cannot be taken out alone: download the whole archive"));
                }
                if seen.insert(i) {
                    chosen.push(e.clone());
                }
            }
            (l.url.clone(), l.etag.clone(), l.archive.clone(), chosen)
        };
        // The folder: the archive's name, in the download folder (never a path from the archive or the page).
        let root = self.download_root();
        let base = free_path(&root, &folder_name(&archive));
        self.inner.roots.check(&base).map_err(|_| ManagerError::invalid("the download folder cannot be written to"))?;
        let need: u64 = chosen.iter().map(|e| e.size).sum();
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
                archive: archive.clone(),
                host: url.host_str().unwrap_or_default().to_string(),
                status: ArchiveStatus::Running,
                files_total: chosen.len() as u32,
                files_done: 0,
                bytes_done: 0,
                bytes_total: chosen.iter().map(|e| e.compressed).sum(),
                size_total: need,
                current: chosen.first().map(|e| e.name.clone()),
                folder: base.display().to_string(),
                files: Vec::new(),
                error: None,
                error_code: None,
                from_computer: None,
            };
            a.jobs.insert(id, Job { dto: dto.clone(), cancel: cancel.clone(), saved: Vec::new() });
            // Forget the oldest finished jobs.
            while a.jobs.len() > MAX_JOBS {
                let Some(old) = a.jobs.iter().find(|(_, j)| j.dto.status != ArchiveStatus::Running).map(|(k, _)| *k) else { break };
                a.jobs.remove(&old);
            }
            dto
        };
        self.emit(ManagerEvent::Archive { job: dto.clone() });
        let m = self.clone();
        let id = dto.id;
        tokio::spawn(async move {
            let result = m.run_archive_job(id, &url, etag.as_deref(), &base, &chosen, &cancel).await;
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

    async fn run_archive_job(
        &self,
        id: u64,
        url: &Url,
        etag: Option<&str>,
        base: &Path,
        chosen: &[Entry],
        cancel: &CancellationToken,
    ) -> Result<(), Failure> {
        let throttle = self.inner.limits.throttle_for(None, downloader_core::limiter::TokenBucket::new(None));
        let mut told = Instant::now();
        let mut done_before = 0u64;
        for e in chosen {
            let parts = zipdir::safe_parts(&e.name).ok_or(("write", "a file's name is not safe".to_string(), false))?;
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
            {
                let mut a = self.archives();
                if let Some(j) = a.jobs.get_mut(&id) {
                    j.dto.current = Some(e.name.clone());
                }
            }
            let mut last: Failure = ("network", String::new(), true);
            let mut ok = false;
            for _ in 0..TRIES {
                if cancel.is_cancelled() {
                    return Err(("cancelled", String::new(), false));
                }
                match self.fetch_entry(id, url, etag, e, &target, &throttle, cancel, done_before, &mut told).await {
                    Ok(()) => {
                        ok = true;
                        break;
                    }
                    Err(f) => {
                        let _ = tokio::fs::remove_file(part_path(&target)).await;
                        let retry = f.2;
                        last = f;
                        if !retry {
                            break;
                        }
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                }
            }
            if !ok {
                return Err(last);
            }
            done_before += e.compressed;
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

    /// One file of the archive into `target`. `Err((message, worth trying again))`.
    #[allow(clippy::too_many_arguments)]
    async fn fetch_entry(
        &self,
        id: u64,
        url: &Url,
        etag: Option<&str>,
        e: &Entry,
        target: &Path,
        throttle: &downloader_core::limiter::Throttle,
        cancel: &CancellationToken,
        done_before: u64,
        told: &mut Instant,
    ) -> Result<(), Failure> {
        let net = |m: ManagerError| ("network", m.to_string(), true);
        let header = self
            .archive_bytes(url, etag, e.local_offset, e.local_offset + zipdir::LOCAL_HEADER_LEN - 1, zipdir::LOCAL_HEADER_LEN)
            .await
            .map_err(net)?;
        let start = zipdir::data_offset(&header, e.local_offset).map_err(|z| ("damaged", z.to_string(), false))?;
        let part = part_path(target);
        let file = path_safety::create_no_follow(&part).map_err(|io| ("write", format!("cannot write the file: {io}"), false))?;
        let mut sink = Sink::new(e.method, Out { file, written: 0, limit: e.size, crc: flate2::Crc::new() });
        if e.compressed > 0 {
            let http = self.media_client();
            let r = http
                .get_range_with(url, start, start + e.compressed - 1, etag, &Default::default())
                .await
                .map_err(|h| ("network", h.to_string(), true))?;
            let mut body = Box::pin(r.into_stream());
            let mut got = 0u64;
            loop {
                let chunk = tokio::select! {
                    _ = cancel.cancelled() => return Err(("cancelled", String::new(), false)),
                    c = body.next() => c,
                };
                let Some(chunk) = chunk else { break };
                let chunk = chunk.map_err(|h| ("network", h.to_string(), true))?;
                if throttle.take(chunk.len(), cancel).await.is_err() {
                    return Err(("cancelled", String::new(), false));
                }
                self.count_received(chunk.len() as u64);
                got += chunk.len() as u64;
                if got > e.compressed {
                    return Err(("network", "the server sent more than was asked".into(), true));
                }
                sink.write_all(&chunk)
                    .map_err(|io| ("damaged", format!("this file of the archive is damaged or does not fit: {io}"), false))?;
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
            if got != e.compressed {
                return Err(("network", "the server sent less than was asked".into(), true));
            }
        }
        let out = sink.finish().map_err(|io| ("damaged", format!("this file of the archive is damaged: {io}"), false))?;
        if out.written != e.size || out.crc.sum() != e.crc {
            return Err(("damaged", "a file arrived damaged (its checksum does not match the archive's): it was not kept".into(), false));
        }
        out.file.sync_all().map_err(|io| ("write", format!("cannot write the file: {io}"), false))?;
        drop(out);
        let final_path = if target.symlink_metadata().is_ok() {
            free_path(target.parent().unwrap_or(target), &target.file_name().unwrap_or_default().to_string_lossy())
        } else {
            target.to_path_buf()
        };
        std::fs::rename(&part, &final_path).map_err(|io| ("write", format!("cannot write the file: {io}"), false))?;
        let _ = path_safety::mark_downloaded(&final_path, url.as_str());
        Ok(())
    }

    /// Every archive job (newest last).
    pub fn list_archive_jobs(&self) -> Vec<ArchiveJobDto> {
        self.archives().jobs.values().map(|j| j.dto.clone()).collect()
    }

    /// Stop a running job: the files already saved stay, the one being fetched is deleted.
    pub fn cancel_archive_job(&self, id: u64) -> Result<(), ManagerError> {
        let a = self.archives();
        let j = a.jobs.get(&id).ok_or_else(|| ManagerError::invalid("no such archive download"))?;
        j.cancel.cancel();
        Ok(())
    }

    /// Take a finished job off the list (its files stay on the disk).
    pub fn remove_archive_job(&self, id: u64) -> Result<(), ManagerError> {
        {
            let mut a = self.archives();
            let j = a.jobs.get(&id).ok_or_else(|| ManagerError::invalid("no such archive download"))?;
            if j.dto.status == ArchiveStatus::Running {
                return Err(ManagerError::invalid("cancel it first"));
            }
            a.jobs.remove(&id);
        }
        self.emit(ManagerEvent::ArchiveRemoved { id });
        Ok(())
    }

    /// For "Show in folder": the one file saved, else the job's folder.
    pub(super) fn archive_target(&self, id: u64) -> Result<(PathBuf, bool), ManagerError> {
        let a = self.archives();
        let j = a.jobs.get(&id).ok_or_else(|| ManagerError::invalid("no such archive download"))?;
        Ok(match j.saved.as_slice() {
            [one] if j.dto.status == ArchiveStatus::Completed => (one.clone(), true),
            _ => (PathBuf::from(&j.dto.folder), false),
        })
    }

    /// Stop every running job (the app is closing): their `.part` files are deleted.
    pub(super) fn cancel_archive_jobs(&self) {
        for j in self.archives().jobs.values() {
            j.cancel.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_is_the_archive_name_made_safe() {
        assert_eq!(folder_name("dataset-2026.zip"), "dataset-2026");
        assert_eq!(folder_name("MODS.ZIP"), "MODS");
        assert_eq!(folder_name(".zip"), "archive");
        assert!(!folder_name("../../evil.zip").contains('/'));
    }

    #[test]
    fn a_name_that_is_taken_gets_a_number() {
        let dir = std::env::temp_dir().join(format!("velox-free-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        std::fs::write(dir.join("a (1).txt.part"), b"x").unwrap();
        assert_eq!(free_path(&dir, "a.txt"), dir.join("a (2).txt"));
        assert_eq!(free_path(&dir, "b.txt"), dir.join("b.txt"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn more_than_the_archive_says_is_never_written() {
        let path = std::env::temp_dir().join(format!("velox-out-{}", std::process::id()));
        let file = std::fs::File::create(&path).unwrap();
        let mut out = Out { file, written: 0, limit: 4, crc: flate2::Crc::new() };
        assert!(out.write_all(b"abcd").is_ok());
        assert!(out.write_all(b"e").is_err());
        let _ = std::fs::remove_file(&path);
    }
}
