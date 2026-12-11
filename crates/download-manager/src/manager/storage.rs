//! Where downloads go.
//!
//! * The **default folder** can be changed by the user (from Settings). Downloads that already exist stay where
//!   they are; only new ones use the new folder.
//! * A **single download** can be sent to another folder through the confirmation dialog or the Add dialog.
//! * **Sorting by type** (optional): a new file queued for a default folder is put in a sub-folder chosen from
//!   what it is - `Video`, `Audio`, `Images`, `Documents`, `Archives`, `Programs`, `Other` (the names can be changed).
//!   A file the user sent to a folder of their own is put exactly there (also when that folder is, or once was, the
//!   default one: what was picked is noted per download, `exact`), and so is one with a sub-folder given.
//! * **A remembered folder per kind** (optional): when the user picks a folder for a download and ticks "Remember
//!   this folder for <kind>", new files of that kind queued for a default folder go there instead (exactly there,
//!   not sorted). Each kind has its own; it is checked (exists, writable, allowed) every time it is used, and a
//!   folder that is not available is skipped for the usual place, without being forgotten.
//!
//! The web view never sends a path. A folder is chosen in a **native dialog** owned by the desktop shell, which
//! hands the answer to [`DownloadManager::register_pick`]; the UI only ever holds the returned token.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use downloader_core::{FileKind, Placement};

use super::*;

const ROOT_KEY: &str = "storage.root";
const ALLOWED_KEY: &str = "storage.allowed";
const SORTABLE_KEY: &str = "storage.sortable";
const ORGANIZE_KEY: &str = "organize.enabled";
const NAMES_KEY: &str = "organize.names";
const KIND_FOLDERS_KEY: &str = "storage.kind_folders";
const EXACT_KEY: &str = "storage.exact";
/// Folders remembered (each was picked by the user in a native dialog).
const MAX_FOLDERS: usize = 32;
/// Picks kept in memory for the UI to refer to.
const MAX_PICKS: usize = 64;

pub(super) struct Storage {
    /// Where new downloads go unless told otherwise.
    pub root: PathBuf,
    /// The location the app was configured with (the "reset" target).
    pub app_default: PathBuf,
    /// Every folder that was the default at some time: a queued download is sorted inside the one it was queued for.
    pub sortable: Vec<PathBuf>,
    pub organize: bool,
    /// Downloads whose folder was picked for them: never sorted, wherever that folder is.
    exact: BTreeSet<i64>,
    /// Folder names the user changed (absent = the default name).
    pub names: BTreeMap<FileKind, String>,
    /// The folder remembered for each kind (absent = the usual place).
    pub remembered: BTreeMap<FileKind, PathBuf>,
    /// Folders a remembered folder may never be (the app's own data).
    protect: Vec<PathBuf>,
    picks: HashMap<u64, PathBuf>,
    next_pick: u64,
}

fn same_folder(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    let norm = |p: &Path| {
        let s = p.to_string_lossy().replace('\\', "/");
        let s = s.trim_end_matches('/').to_string();
        if cfg!(any(windows, target_os = "macos")) {
            s.to_lowercase()
        } else {
            s
        }
    };
    norm(a) == norm(b)
}

/// The app's own data folder (and its real path): never a download folder.
fn protected_folders(cfg: &ManagerConfig) -> Vec<PathBuf> {
    let data_dir = cfg.db_path.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut protect = vec![data_dir];
    if let Ok(c) = std::fs::canonicalize(&protect[0]) {
        protect.push(path_safety::display_path(&c));
    }
    protect
}

fn push_unique(list: &mut Vec<PathBuf>, p: PathBuf) {
    if !list.iter().any(|x| same_folder(x, &p)) {
        list.push(p);
    }
}

fn read_list(store: &SqliteStore, key: &str) -> Vec<PathBuf> {
    store
        .get_setting(key)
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

impl Storage {
    pub(super) fn load(store: &SqliteStore, cfg: &ManagerConfig) -> Self {
        let app_default = cfg.download_root.clone();
        let mut root = store
            .get_setting(ROOT_KEY)
            .ok()
            .flatten()
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| app_default.clone());
        // A folder that has gone away (an unplugged drive) must not stop the app: use the default until it is back.
        if std::fs::create_dir_all(&root).is_err() {
            tracing::warn!(folder = %root.display(), "the chosen download folder is not available, using the default one");
            root = app_default.clone();
        }
        let mut sortable = read_list(store, SORTABLE_KEY);
        push_unique(&mut sortable, app_default.clone());
        push_unique(&mut sortable, root.clone());
        let organize = match store.get_setting(ORGANIZE_KEY).ok().flatten().as_deref() {
            Some("true") => true,
            Some("false") => false,
            _ => cfg.organize_default,
        };
        let mut exact: BTreeSet<i64> =
            store.get_setting(EXACT_KEY).ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        if !exact.is_empty() {
            if let Ok(records) = store.list() {
                let known: BTreeSet<i64> = records.iter().filter_map(|r| r.id).collect();
                exact.retain(|id| known.contains(id));
            }
        }
        let mut names = BTreeMap::new();
        if let Some(map) =
            store.get_setting(NAMES_KEY).ok().flatten().and_then(|s| serde_json::from_str::<BTreeMap<String, String>>(&s).ok())
        {
            for (k, v) in map {
                if let (Some(kind), Ok(())) = (FileKind::parse(&k), path_safety::check_component(&v)) {
                    names.insert(kind, v);
                }
            }
        }
        let mut remembered = BTreeMap::new();
        if let Some(map) =
            store.get_setting(KIND_FOLDERS_KEY).ok().flatten().and_then(|s| serde_json::from_str::<BTreeMap<String, String>>(&s).ok())
        {
            for (k, v) in map {
                let path = PathBuf::from(v);
                if let (Some(kind), true) = (FileKind::parse(&k), path.is_absolute()) {
                    remembered.insert(kind, path);
                }
            }
        }
        let protect = protected_folders(cfg);
        Storage { root, app_default, sortable, organize, exact, names, remembered, protect, picks: HashMap::new(), next_pick: 0 }
    }

    /// Every folder that may be written to when the app starts: the remembered ones plus the default ones.
    pub(super) fn allowed_at_start(&self, store: &SqliteStore) -> Vec<PathBuf> {
        let mut all = read_list(store, ALLOWED_KEY);
        for p in [self.app_default.clone(), self.root.clone()]
            .into_iter()
            .chain(self.sortable.iter().cloned())
            .chain(self.remembered.values().cloned())
        {
            push_unique(&mut all, p);
        }
        all
    }

    pub(super) fn folder_name(&self, kind: FileKind) -> String {
        self.names.get(&kind).cloned().unwrap_or_else(|| kind.default_folder().to_string())
    }

    /// The folder remembered for `kind`, when it can be used right now (exists, writable, still allowed).
    pub(super) fn remembered_for(&self, kind: FileKind) -> Option<PathBuf> {
        let folder = self.remembered.get(&kind)?;
        path_safety::validate_user_folder(folder, &self.protect).ok()
    }

    /// Where a new file called `name` goes when it was queued for `base`.
    pub(super) fn folder_for(&self, base: &Path, name: &str, content_type: Option<&str>) -> PathBuf {
        if !self.sortable.iter().any(|s| same_folder(s, base)) {
            // A folder the user chose for this download, or a sub-folder given: exactly there.
            return base.to_path_buf();
        }
        let kind = downloader_core::classify_file(name, content_type);
        if let Some(folder) = self.remembered_for(kind) {
            return folder;
        }
        if self.organize {
            base.join(self.folder_name(kind))
        } else {
            base.to_path_buf()
        }
    }
}

/// The engine asks this before it creates a file.
pub(super) struct Sorter(pub Arc<Mutex<Storage>>);

impl Placement for Sorter {
    fn folder_for(&self, id: Option<i64>, base: &Path, filename: &str, content_type: Option<&str>) -> PathBuf {
        let s = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if id.is_some_and(|id| s.exact.contains(&id)) {
            return base.to_path_buf();
        }
        s.folder_for(base, filename, content_type)
    }
}

impl DownloadManager {
    fn storage(&self) -> std::sync::MutexGuard<'_, Storage> {
        self.inner.storage.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The folder new downloads go to (unless told otherwise).
    pub fn download_root(&self) -> PathBuf {
        self.storage().root.clone()
    }

    /// The folder a file called `name` of type `content_type` would be saved in if queued now.
    pub(super) fn predicted_dir(&self, name: &str, content_type: Option<&str>) -> PathBuf {
        let s = self.storage();
        s.folder_for(&s.root, name, content_type)
    }

    /// The sub-folder stream downloads go into (`Video`), when sorting is on.
    pub(super) fn sorted_subfolder(&self, kind: FileKind) -> Option<String> {
        let s = self.storage();
        s.organize.then(|| s.folder_name(kind))
    }

    pub fn get_storage(&self) -> StorageDto {
        let s = self.storage();
        StorageDto {
            root: s.root.to_string_lossy().into_owned(),
            default_root: s.app_default.to_string_lossy().into_owned(),
            is_default: same_folder(&s.root, &s.app_default),
            organize: s.organize,
            folders: FileKind::ALL
                .into_iter()
                .map(|kind| FolderNameDto {
                    kind,
                    folder: s.folder_name(kind),
                    default_folder: kind.default_folder().to_string(),
                    remembered: s.remembered.get(&kind).map(|p| p.to_string_lossy().into_owned()),
                    remembered_available: s.remembered_for(kind).is_some(),
                })
                .collect(),
        }
    }

    pub(super) async fn put_setting(&self, key: &'static str, value: String) -> Result<(), ManagerError> {
        let store = self.inner.store.clone();
        blocking(move || store.set_setting(key, &value)).await?;
        Ok(())
    }

    async fn persist_folders(&self) -> Result<(), ManagerError> {
        let (root, sortable) = {
            let s = self.storage();
            (s.root.to_string_lossy().into_owned(), s.sortable.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>())
        };
        let allowed: Vec<String> = self.inner.roots.list().iter().map(|p| p.to_string_lossy().into_owned()).collect();
        self.put_setting(ROOT_KEY, root).await?;
        self.put_setting(SORTABLE_KEY, serde_json::to_string(&sortable).unwrap_or_else(|_| "[]".into())).await?;
        self.put_setting(ALLOWED_KEY, serde_json::to_string(&allowed).unwrap_or_else(|_| "[]".into())).await?;
        Ok(())
    }

    /// The desktop shell calls this with the folder the user picked in the native dialog. The folder is
    /// validated (exists, writable, not a system / program / autostart folder, not the app's own data) and
    /// a token is returned; the UI uses the token, never the path.
    pub fn register_pick(&self, path: &Path) -> Result<PickedFolder, ManagerError> {
        let folder = path_safety::validate_user_folder(path, &protected_folders(&self.inner.cfg)).map_err(ManagerError::invalid)?;
        let mut s = self.storage();
        if s.picks.len() >= MAX_PICKS {
            if let Some(oldest) = s.picks.keys().min().copied() {
                s.picks.remove(&oldest);
            }
        }
        s.next_pick += 1;
        let token = s.next_pick;
        s.picks.insert(token, folder.clone());
        Ok(PickedFolder { token, path: folder.to_string_lossy().into_owned() })
    }

    /// The folder behind a token from [`register_pick`](Self::register_pick).
    pub(super) fn pick_path(&self, token: u64) -> Result<PathBuf, ManagerError> {
        self.storage()
            .picks
            .get(&token)
            .cloned()
            .ok_or_else(|| ManagerError::invalid("that folder choice is no longer valid: choose the folder again"))
    }

    /// Remember a picked folder as one downloads may be written to (checked again before every write).
    pub(super) async fn allow_folder(&self, folder: &Path) -> Result<(), ManagerError> {
        let known = self.inner.roots.list().iter().any(|r| same_folder(r, folder));
        if !known {
            if self.inner.roots.list().len() >= MAX_FOLDERS {
                // Forget the oldest one-off folder (never the default or remembered ones).
                let keep: Vec<PathBuf> = {
                    let s = self.storage();
                    self.inner
                        .roots
                        .list()
                        .into_iter()
                        .filter(|r| s.sortable.iter().chain(s.remembered.values()).any(|d| same_folder(d, r)))
                        .collect()
                };
                let mut all = self.inner.roots.list();
                if let Some(pos) = all.iter().position(|r| !keep.iter().any(|k| same_folder(k, r))) {
                    all.remove(pos);
                    self.inner.roots.set(all);
                }
            }
            self.inner.roots.add(folder.to_path_buf());
            self.persist_folders().await?;
        }
        Ok(())
    }

    /// This download's folder was picked for it (`true`), or it goes to the usual place (`false`). Noted before it can
    /// start; a choice that cannot be stored still holds until the app closes (it is logged).
    pub(super) async fn note_exact(&self, id: i64, exact: bool) {
        let json = {
            let mut s = self.storage();
            let changed = if exact { s.exact.insert(id) } else { s.exact.remove(&id) };
            if !changed {
                return;
            }
            serde_json::to_string(&s.exact).unwrap_or_else(|_| "[]".into())
        };
        if let Err(e) = self.put_setting(EXACT_KEY, json).await {
            tracing::warn!(error = %e, "could not note that this download's folder was picked");
        }
    }

    /// Make the picked folder the default for new downloads.
    pub async fn use_folder_as_default(&self, token: u64) -> Result<StorageDto, ManagerError> {
        let folder = self.pick_path(token)?;
        self.allow_folder(&folder).await?;
        {
            let mut s = self.storage();
            s.root = folder.clone();
            push_unique(&mut s.sortable, folder);
            if s.sortable.len() > MAX_FOLDERS {
                s.sortable.remove(0);
            }
        }
        self.persist_folders().await?;
        Ok(self.get_storage())
    }

    /// Go back to the folder the app was installed with.
    pub async fn reset_default_folder(&self) -> Result<StorageDto, ManagerError> {
        let root = self.storage().app_default.clone();
        tokio::fs::create_dir_all(&root).await.map_err(|e| ManagerError::Internal(format!("cannot create the folder: {e}")))?;
        self.storage().root = root;
        self.persist_folders().await?;
        Ok(self.get_storage())
    }

    pub async fn set_organize(&self, on: bool) -> Result<StorageDto, ManagerError> {
        self.storage().organize = on;
        self.put_setting(ORGANIZE_KEY, if on { "true" } else { "false" }.to_string()).await?;
        Ok(self.get_storage())
    }

    /// Rename the type folders. `names` maps a kind (`video`, `audio`, `image`, `document`, `archive`,
    /// `program`, `other`) to a folder name; an empty name means the default one. Names are checked strictly
    /// (one plain name each, no path, no reserved names) and must differ from each other.
    pub async fn set_folder_names(&self, req: SetFolderNames) -> Result<StorageDto, ManagerError> {
        let mut names: BTreeMap<FileKind, String> = BTreeMap::new();
        for (key, value) in &req.names {
            let kind = FileKind::parse(key)
                .ok_or_else(|| ManagerError::invalid(format!("unknown kind `{}`", key.chars().take(20).collect::<String>())))?;
            let value = value.trim();
            if value.is_empty() {
                continue;
            }
            validate::check_component(value, "folder name")?;
            names.insert(kind, value.to_string());
        }
        // No two kinds may share a folder.
        let mut seen: Vec<String> = Vec::new();
        for kind in FileKind::ALL {
            let n = names.get(&kind).cloned().unwrap_or_else(|| kind.default_folder().to_string()).to_lowercase();
            if seen.contains(&n) {
                return Err(ManagerError::invalid(format!("two kinds of file would share the folder `{n}`")));
            }
            seen.push(n);
        }
        let json: BTreeMap<&str, &String> = names.iter().map(|(k, v)| (k.key(), v)).collect();
        self.put_setting(NAMES_KEY, serde_json::to_string(&json).unwrap_or_else(|_| "{}".into())).await?;
        self.storage().names = names;
        Ok(self.get_storage())
    }

    /// The folder remembered for `kind`, when it can be used right now.
    pub(super) fn remembered_folder(&self, kind: FileKind) -> Option<PathBuf> {
        let candidate = self.storage().remembered.get(&kind).cloned()?;
        path_safety::validate_user_folder(&candidate, &protected_folders(&self.inner.cfg)).ok()
    }

    /// New files of `kind` go to `folder` from now on (it was picked by the user in the native dialog).
    /// Only that kind changes.
    pub(super) async fn remember_folder(&self, kind: FileKind, folder: &Path) -> Result<(), ManagerError> {
        self.allow_folder(folder).await?;
        self.storage().remembered.insert(kind, folder.to_path_buf());
        self.persist_remembered().await
    }

    /// After a download was accepted with "Remember this folder for ...": the download goes on even if the
    /// choice cannot be stored (it is logged).
    pub(super) async fn remember_for_kind(&self, kind: FileKind, folder: &Path) {
        if let Err(e) = self.remember_folder(kind, folder).await {
            tracing::warn!(kind = kind.key(), error = %e, "could not remember the folder");
        }
    }

    /// Settings: remember the folder behind a token for `kind`.
    pub async fn remember_picked_folder(&self, kind: FileKind, token: u64) -> Result<StorageDto, ManagerError> {
        let folder = self.pick_path(token)?;
        self.remember_folder(kind, &folder).await?;
        Ok(self.get_storage())
    }

    /// Settings: files of `kind` go back to the usual place.
    pub async fn forget_kind_folder(&self, kind: FileKind) -> Result<StorageDto, ManagerError> {
        let removed = self.storage().remembered.remove(&kind).is_some();
        if removed {
            self.persist_remembered().await?;
        }
        Ok(self.get_storage())
    }

    async fn persist_remembered(&self) -> Result<(), ManagerError> {
        let json: BTreeMap<&str, String> =
            self.storage().remembered.iter().map(|(k, v)| (k.key(), v.to_string_lossy().into_owned())).collect();
        self.put_setting(KIND_FOLDERS_KEY, serde_json::to_string(&json).unwrap_or_else(|_| "{}".into())).await
    }
}
