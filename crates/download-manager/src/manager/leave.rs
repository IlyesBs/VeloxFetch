//! Files left to the browser: the groups (pictures, torrent files...) and file endings the user does not want VeloxFetch
//! to take over.
//!
//! Only the automatic take-over follows this. A download the user sends on purpose (the right-click menu, the
//! extension's window, the video bar) is always taken. The extension learns the rules with its ping and then never
//! touches such a download; one from before this existed still hands it over, and the app refuses it (see
//! [`DownloadManager::left_to_browser`]): that extension gives a refused download back to the browser.

use std::collections::BTreeSet;

use downloader_core::FileKind;

use super::*;

const LEAVE_KEY: &str = "browser.leave";
/// File endings typed by the user.
const MAX_EXTENSIONS: usize = 50;
const MAX_EXTENSION_LEN: usize = 12;

impl LeaveGroup {
    const fn kind(self) -> Option<FileKind> {
        Some(match self {
            LeaveGroup::Video => FileKind::Video,
            LeaveGroup::Audio => FileKind::Audio,
            LeaveGroup::Image => FileKind::Image,
            LeaveGroup::Document => FileKind::Document,
            LeaveGroup::Archive => FileKind::Archive,
            LeaveGroup::Program => FileKind::Program,
            LeaveGroup::Torrent => return None,
        })
    }

    fn extensions(self) -> &'static [&'static str] {
        match self.kind() {
            Some(kind) => downloader_core::filetype::extensions(kind),
            None => &["torrent"],
        }
    }

    /// What the server calls such a file, for one whose name has no ending.
    fn content_types(self) -> &'static [&'static str] {
        match self {
            LeaveGroup::Video => &["video/"],
            LeaveGroup::Audio => &["audio/"],
            LeaveGroup::Image => &["image/"],
            LeaveGroup::Document => &["application/pdf"],
            LeaveGroup::Archive => &["application/zip"],
            LeaveGroup::Program => &["application/x-msdownload"],
            LeaveGroup::Torrent => &["application/x-bittorrent"],
        }
    }
}

/// The ending of a file name, lower case (`None`: it has none).
fn ending(name: &str) -> Option<String> {
    let (stem, ext) = name.rsplit_once('.')?;
    (!stem.is_empty() && !ext.is_empty()).then(|| ext.to_ascii_lowercase())
}

/// `.ISO` -> `iso`; only letters and digits, so a rule can never be a pattern or a path.
fn clean_extension(typed: &str) -> Result<String, ManagerError> {
    let e = typed.trim().trim_start_matches("*.").trim_start_matches('.').to_ascii_lowercase();
    if e.is_empty() || e.len() > MAX_EXTENSION_LEN || !e.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(ManagerError::invalid("a file type is letters and digits only, like iso or srt"));
    }
    Ok(e)
}

impl DownloadManager {
    /// What the user leaves to the browser (nothing unless they chose something).
    pub fn leave_to_browser(&self) -> LeaveToBrowser {
        self.inner.store.get_setting(LEAVE_KEY).ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub async fn set_leave_to_browser(&self, req: LeaveToBrowser) -> Result<LeaveToBrowser, ManagerError> {
        let groups: BTreeSet<LeaveGroup> = req.groups.into_iter().collect();
        let mut extensions: Vec<String> = Vec::new();
        for typed in &req.extensions {
            let e = clean_extension(typed)?;
            if !extensions.contains(&e) {
                extensions.push(e);
            }
        }
        if extensions.len() > MAX_EXTENSIONS {
            return Err(ManagerError::invalid("too many file types: 50 at most"));
        }
        let saved = LeaveToBrowser { groups: groups.into_iter().collect(), extensions };
        let json = serde_json::to_string(&saved).map_err(|e| ManagerError::Internal(e.to_string()))?;
        self.put_setting(LEAVE_KEY, json).await?;
        Ok(saved)
    }

    /// The same, spelled out for the extension: every file ending, and every type for a file without one.
    pub fn leave_rules(&self) -> LeaveRules {
        let chosen = self.leave_to_browser();
        let mut extensions: BTreeSet<String> = chosen.extensions.into_iter().collect();
        let mut types = BTreeSet::new();
        for g in &chosen.groups {
            extensions.extend(g.extensions().iter().map(|e| (*e).to_string()));
            types.extend(g.content_types().iter().map(|t| (*t).to_string()));
        }
        LeaveRules { extensions: extensions.into_iter().collect(), types: types.into_iter().collect() }
    }

    /// Should a download the browser took over by itself have stayed there? By the name the browser gave it, else the
    /// last part of its link.
    pub fn left_to_browser(&self, url: &str, filename: Option<&str>) -> bool {
        let rules = self.leave_rules();
        if rules.extensions.is_empty() {
            return false;
        }
        let from_link = || {
            let url = url::Url::parse(url).ok()?;
            url.path_segments()?.next_back().and_then(ending)
        };
        let ext = match filename.filter(|n| !n.is_empty()) {
            Some(name) => ending(name),
            None => from_link(),
        };
        ext.is_some_and(|e| rules.extensions.contains(&e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ending_is_the_last_part_of_a_real_name() {
        for (name, ext) in
            [("a.JPG", Some("jpg")), ("a.tar.gz", Some("gz")), ("noending", None), (".hidden", None), ("a.", None), ("", None)]
        {
            assert_eq!(ending(name).as_deref(), ext, "{name}");
        }
    }

    #[test]
    fn a_typed_file_type_is_letters_and_digits_only() {
        for (typed, clean) in [("iso", "iso"), (" .ISO ", "iso"), ("*.srt", "srt"), ("7z", "7z")] {
            assert_eq!(clean_extension(typed).unwrap(), clean);
        }
        for bad in ["", ".", "*", "a/b", "..", "tar.gz", "a b", "é", "thirteenchars"] {
            assert!(clean_extension(bad).is_err(), "{bad}");
        }
    }
}
