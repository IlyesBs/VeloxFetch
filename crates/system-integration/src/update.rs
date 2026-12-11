//! Installing a VeloxFetch update (Phase 19) that the download manager already verified against the signed
//! manifest. Every function here checks the file's exact size and SHA-256 once more, right before it is used:
//!
//! | Installation | What happens |
//! |---|---|
//! | Windows setup (`nsis`) | the installer is started while VeloxFetch holds the file open with *read-only sharing*: nobody can change, replace or delete it between the check and the start. It shows only its progress and opens the new version (the user confirms Windows' administrator question) |
//! | Linux AppImage | the new AppImage is copied next to the running one *while it is hashed*, checked, made executable, then renamed over it in one step (never half-written); the app starts again |
//! | `.deb` / `.rpm` | the installed program itself, started as administrator (`pkexec`: the system asks for the password), checks the **signed manifest** again with the keys built into it, copies the package where only the administrator can write *while it is hashed*, and gives that copy to the system's package manager (`apply_update_cli`); the app starts again. Without `pkexec`, as below |
//! | macOS `.dmg` | opened with the system's own disk image tool, where the user finishes |
//!
//! Nothing here takes a path or an address from the UI: the caller passes the manager's verified package, and the
//! release page is a constant of the build.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The argument a relaunched copy gets: it waits for the old one to leave before it takes over.
pub const AFTER_UPDATE_ARG: &str = "--after-update";
/// `velox-desktop --apply-update <manifest> <signature> <package>`, run as administrator by `pkexec`.
pub const APPLY_UPDATE_ARG: &str = "--apply-update";
/// Where the Linux packages put the program. Only this copy, which only the administrator can change, is run as one.
const LINUX_PROGRAM: &str = "/usr/bin/velox-desktop";
const PKEXEC: &str = "/usr/bin/pkexec";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Installed {
    /// The new version takes over: the app should quit now.
    Restart,
    /// The system's installer was opened: the user finishes there.
    Opened,
}

fn err(kind: std::io::ErrorKind, msg: &str) -> std::io::Error {
    std::io::Error::new(kind, msg.to_string())
}

fn verify(r: impl Read, size: u64, sha256: &[u8; 32]) -> std::io::Result<()> {
    update_verify::check_reader(r, size, sha256).map_err(|e| err(std::io::ErrorKind::InvalidData, &e.to_string()))
}

/// How this copy of VeloxFetch was installed: `nsis`, `appimage`, `deb`, `rpm`, `dmg`; `None` for a portable
/// copy (it is told about new versions, and the release page opens).
pub fn installation_kind() -> Option<&'static str> {
    let exe = std::env::current_exe().ok()?;
    if cfg!(windows) {
        // The setup puts its uninstaller next to the program; the portable zip has none.
        return exe.parent()?.join("uninstall.exe").is_file().then_some("nsis");
    }
    if cfg!(target_os = "macos") {
        return exe.to_string_lossy().contains(".app/Contents/MacOS/").then_some("dmg");
    }
    if cfg!(target_os = "linux") {
        if appimage_path().is_some() {
            return Some("appimage");
        }
        if exe.starts_with("/usr") {
            if Path::new("/var/lib/dpkg/info/velox-fetch.list").is_file() {
                return Some("deb");
            }
            if Path::new("/usr/bin/rpm").is_file() || Path::new("/bin/rpm").is_file() {
                return Some("rpm");
            }
        }
    }
    None
}

/// The running AppImage file (set by the AppImage runtime): an absolute path to a real file, not a link.
fn appimage_path() -> Option<PathBuf> {
    let p = PathBuf::from(std::env::var_os("APPIMAGE")?);
    let meta = std::fs::symlink_metadata(&p).ok()?;
    (p.is_absolute() && meta.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("AppImage"))).then_some(p)
}

/// Install the verified package at `path` (`size` bytes, `sha256`) for installation `kind`. `signed`: the manifest and
/// its signature as they were received, for the part that runs as administrator (Linux packages).
/// An error of kind `PermissionDenied`: the user did not give the permission; nothing was changed.
pub fn install(kind: &str, path: &Path, size: u64, sha256: &[u8; 32], signed: Option<(&Path, &Path)>) -> std::io::Result<Installed> {
    if !path.is_absolute() {
        return Err(err(std::io::ErrorKind::InvalidInput, "not an absolute path"));
    }
    match kind {
        "nsis" => run_windows_setup(path, size, sha256).map(|()| Installed::Restart),
        "appimage" => {
            let target = appimage_path().ok_or_else(|| err(std::io::ErrorKind::NotFound, "this copy is not running as an AppImage"))?;
            replace_file(path, &target, size, sha256)?;
            relaunch(&target)?;
            Ok(Installed::Restart)
        }
        "deb" | "rpm" if can_apply_as_admin() && signed.is_some() => {
            verify(File::open(path)?, size, sha256)?;
            let (manifest, signature) = signed.ok_or_else(|| err(std::io::ErrorKind::InvalidInput, "no signed manifest"))?;
            apply_as_admin(manifest, signature, path)?;
            relaunch(Path::new(LINUX_PROGRAM))?;
            Ok(Installed::Restart)
        }
        "deb" | "rpm" | "dmg" => {
            verify(File::open(path)?, size, sha256)?;
            open_with_system(path)?;
            Ok(Installed::Opened)
        }
        _ => Err(err(std::io::ErrorKind::Unsupported, "this kind of installation cannot be updated from the app")),
    }
}

/// Can this copy be updated without the system's installer window? Only the packaged program (owned by the administrator,
/// writable by nobody else) is ever started as administrator.
fn can_apply_as_admin() -> bool {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let safe = |p: &str| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file() && m.uid() == 0 && m.mode() & 0o022 == 0);
        safe(LINUX_PROGRAM) && safe(PKEXEC) && std::env::current_exe().is_ok_and(|e| e == Path::new(LINUX_PROGRAM))
    }
    #[cfg(not(target_os = "linux"))]
    false
}

/// Ask the system to run the installed program as administrator for this update. It trusts nothing it is given: see
/// [`apply_update_cli`].
fn apply_as_admin(manifest: &Path, signature: &Path, package: &Path) -> std::io::Result<()> {
    let status = Command::new(PKEXEC)
        .arg("--disable-internal-agent") // no password question in a terminal nobody sees
        .arg(LINUX_PROGRAM)
        .arg(APPLY_UPDATE_ARG)
        .args([manifest, signature, package])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    match status.code() {
        Some(0) => Ok(()),
        // pkexec: the window was closed (126), or the permission could not be obtained (127).
        Some(126 | 127) => Err(err(std::io::ErrorKind::PermissionDenied, "the permission was not given")),
        code => Err(std::io::Error::other(format!("the update was not installed (code {code:?})"))),
    }
}

/// The part of a Linux update that runs as administrator. The files named in `args` belong to the user, so another program
/// of theirs may change them at any moment: nothing in them is believed but the publisher's signature.
///
/// 1. the manifest is read once and checked against the keys built into this program, for a newer version only;
/// 2. the package is copied into a folder only the administrator can open, hashed as it is copied;
/// 3. the copy, never the user's file, goes to the system's package manager.
#[cfg(target_os = "linux")]
pub fn apply_update_cli(
    args: &[std::ffi::OsString],
    keys: &update_verify::TrustedKeys,
    policy: &update_verify::Policy,
    current: update_verify::Version,
) -> i32 {
    use std::os::unix::fs::MetadataExt;
    let run = || -> std::io::Result<()> {
        let [manifest, signature, package] = args else {
            return Err(err(std::io::ErrorKind::InvalidInput, "three files are needed"));
        };
        // Who this process acts for (its effective user).
        if std::fs::metadata("/proc/self")?.uid() != 0 {
            return Err(err(std::io::ErrorKind::PermissionDenied, "only as administrator"));
        }
        let kind = installation_kind()
            .filter(|k| matches!(*k, "deb" | "rpm"))
            .ok_or_else(|| err(std::io::ErrorKind::Unsupported, "not installed from a package"))?;
        let found = checked_package(Path::new(manifest), Path::new(signature), keys, policy, current, kind)?;
        let dir = PathBuf::from("/var/cache/velox-fetch-update");
        let _ = std::fs::remove_dir_all(&dir);
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        }
        let copy = dir.join(&found.name);
        let done = replace_file(Path::new(package), &copy, found.size, &found.sha256).and_then(|()| install_package(kind, &copy));
        let _ = std::fs::remove_dir_all(&dir);
        done
    };
    match run() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("velox-desktop {APPLY_UPDATE_ARG}: {e}");
            1
        }
    }
}

/// The package the signed manifest names for this kind of installation, if it is a newer version.
#[cfg(target_os = "linux")]
fn checked_package(
    manifest: &Path,
    signature: &Path,
    keys: &update_verify::TrustedKeys,
    policy: &update_verify::Policy,
    current: update_verify::Version,
    kind: &str,
) -> std::io::Result<update_verify::Package> {
    let bad = |e: update_verify::UpdateError| err(std::io::ErrorKind::InvalidData, &e.to_string());
    let small = |p: &Path, max: usize| -> std::io::Result<Vec<u8>> {
        let mut out = Vec::new();
        File::open(p)?.take(max as u64 + 1).read_to_end(&mut out)?;
        Ok(out) // one byte too many is refused by verify_manifest
    };
    let m = update_verify::verify_manifest(
        &small(manifest, update_verify::MAX_MANIFEST)?,
        &small(signature, update_verify::MAX_SIGNATURE)?,
        keys,
        policy,
    )
    .map_err(bad)?;
    match update_verify::decide(current, &m, None, update_verify::target_for(kind).as_deref()).map_err(bad)? {
        update_verify::Decision::Available(p) => Ok(p),
        _ => Err(err(std::io::ErrorKind::InvalidData, "not a newer version for this system")),
    }
}

/// Give the administrator's copy to the system's package manager: fixed programs, fixed arguments, a clean environment.
#[cfg(target_os = "linux")]
fn install_package(kind: &str, package: &Path) -> std::io::Result<()> {
    const DEB: &[&[&str]] = &[
        &["/usr/bin/apt-get", "-y", "-o", "DPkg::Lock::Timeout=120", "-o", "Dpkg::Options::=--force-confold", "install"],
        &["/usr/bin/dpkg", "-i"],
    ];
    // Our own signature was checked; the packages carry no GPG one.
    const RPM: &[&[&str]] = &[
        &["/usr/bin/dnf", "-y", "--nogpgcheck", "install"],
        &["/usr/bin/zypper", "--non-interactive", "--no-gpg-checks", "install"],
        &["/usr/bin/rpm", "-U"],
    ];
    let mut last = err(std::io::ErrorKind::NotFound, "no package manager found");
    for cmd in if kind == "deb" { DEB } else { RPM } {
        let [program, args @ ..] = cmd else { continue };
        if !Path::new(program).is_file() {
            continue;
        }
        let status = Command::new(program)
            .args(args)
            .arg(package)
            .env_clear()
            .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
            .env("DEBIAN_FRONTEND", "noninteractive")
            .env("LC_ALL", "C")
            .current_dir("/")
            .stdin(Stdio::null())
            .status()?;
        if status.success() {
            return Ok(());
        }
        last = std::io::Error::other(format!("{program} failed ({status})"));
    }
    Err(last)
}

/// Copy `from` over `target` atomically, checking the bytes as they are copied: what lands is exactly what was
/// checked. The copy is made in the target's folder (same file system), then renamed over it.
pub fn replace_file(from: &Path, target: &Path, size: u64, sha256: &[u8; 32]) -> std::io::Result<()> {
    let dir = target.parent().ok_or_else(|| err(std::io::ErrorKind::InvalidInput, "no folder"))?;
    let name = target.file_name().ok_or_else(|| err(std::io::ErrorKind::InvalidInput, "no file name"))?;
    let tmp = dir.join(format!(".{}.update-{}", name.to_string_lossy(), std::process::id()));
    let result = (|| {
        let src = File::open(from)?;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o700);
        }
        let mut out = opts.open(&tmp)?;
        // Hash what is written: a reader that tees into the new file.
        struct Tee<'a, R: Read> {
            src: R,
            out: &'a mut File,
            err: Option<std::io::Error>,
        }
        impl<R: Read> Read for Tee<'_, R> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = self.src.read(buf)?;
                if let Err(e) = self.out.write_all(&buf[..n]) {
                    self.err = Some(std::io::Error::new(e.kind(), e.to_string()));
                    return Err(e);
                }
                Ok(n)
            }
        }
        let mut tee = Tee { src: src.take(size + 1), out: &mut out, err: None };
        verify(&mut tee, size, sha256)?;
        if let Some(e) = tee.err {
            return Err(e);
        }
        out.sync_all()?;
        drop(out);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
        }
        std::fs::rename(&tmp, target)?;
        #[cfg(unix)]
        if let Ok(d) = File::open(dir) {
            let _ = d.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Start the new copy; it waits for this one to quit (`AFTER_UPDATE_ARG`).
fn relaunch(program: &Path) -> std::io::Result<()> {
    Command::new(program).arg(AFTER_UPDATE_ARG).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map(|_| ())
}

fn open_with_system(path: &Path) -> std::io::Result<()> {
    let mut cmd = if cfg!(target_os = "macos") {
        let mut c = Command::new("/usr/bin/open");
        c.arg(path);
        c
    } else if cfg!(target_os = "linux") {
        let mut c = Command::new("xdg-open");
        c.arg(path);
        c
    } else {
        return Err(err(std::io::ErrorKind::Unsupported, "unsupported platform"));
    };
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map(|_| ())
}

/// Open the release page (a constant of the build, `https://` only) in the default browser.
pub fn open_release_page(url: &str) -> std::io::Result<()> {
    let safe = url.starts_with("https://")
        && url.len() < 512
        && url.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\'' | b'`' | b'^' | b'&' | b'|' | b'<' | b'>'));
    if !safe {
        return Err(err(std::io::ErrorKind::InvalidInput, "not a release page address"));
    }
    let mut cmd = if cfg!(windows) {
        let root = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let mut c = Command::new(root.join("explorer.exe"));
        c.arg(url);
        c
    } else if cfg!(target_os = "macos") {
        let mut c = Command::new("/usr/bin/open");
        c.arg(url);
        c
    } else {
        let mut c = Command::new("xdg-open");
        c.arg(url);
        c
    };
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map(|_| ())
}

#[cfg(windows)]
fn run_windows_setup(path: &Path, size: u64, sha256: &[u8; 32]) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW};
    const FILE_SHARE_READ: u32 = 0x1;
    const SW_SHOWNORMAL: i32 = 1;
    // Held for the whole check-and-start: others may read the file (the installer itself), never write, rename
    // or delete it.
    let held = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(path)?;
    verify(&held, size, sha256)?;
    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let file = wide(path.as_os_str());
    let verb = wide(std::ffi::OsStr::new("open"));
    // Tauri's setup: only a progress window (/P), an update of what is there (/UPDATE), then the new version opens (/R).
    let params = wide(std::ffi::OsStr::new("/P /R /UPDATE"));
    // SAFETY: a zeroed SHELLEXECUTEINFOW is valid (null pointers, no flags); the strings outlive the call.
    let ok = unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOASYNC;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = params.as_ptr();
        info.nShow = SW_SHOWNORMAL;
        ShellExecuteExW(&mut info)
    };
    const ERROR_CANCELLED: i32 = 1223;
    let started = match ok {
        0 => Err(match std::io::Error::last_os_error() {
            // "No" to Windows' question.
            e if e.raw_os_error() == Some(ERROR_CANCELLED) => err(std::io::ErrorKind::PermissionDenied, "the permission was not given"),
            e => e,
        }),
        _ => Ok(()),
    };
    drop(held);
    started
}

#[cfg(not(windows))]
fn run_windows_setup(_path: &Path, _size: u64, _sha256: &[u8; 32]) -> std::io::Result<()> {
    Err(err(std::io::ErrorKind::Unsupported, "a Windows setup is only run on Windows"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("velox-si-update-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_file_is_replaced_only_by_exactly_the_checked_bytes() {
        let d = temp("replace");
        let (new, target) = (d.join("new.AppImage"), d.join("VeloxFetch.AppImage"));
        std::fs::write(&new, b"new version").unwrap();
        std::fs::write(&target, b"old version").unwrap();
        let sha: [u8; 32] = Sha256::digest(b"new version").into();
        // A wrong checksum or size: the old file stays, and no temporary file is left.
        assert!(replace_file(&new, &target, 11, &[0u8; 32]).is_err());
        assert!(replace_file(&new, &target, 10, &sha).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"old version");
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 2);
        replace_file(&new, &target, 11, &sha).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new version");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o755);
        }
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 2);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn packages_are_checked_before_they_are_opened() {
        let d = temp("open");
        let p = d.join("a.deb");
        std::fs::write(&p, b"package").unwrap();
        // A mismatch never reaches the system installer.
        let e = install("deb", &p, 7, &[1u8; 32], None).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::InvalidData);
        assert!(install("deb", Path::new("relative.deb"), 7, &[1u8; 32], None).is_err());
        assert!(install("exe", &p, 7, &[1u8; 32], None).is_err());
        if !cfg!(windows) {
            assert_eq!(install("nsis", &p, 7, &[1u8; 32], None).unwrap_err().kind(), std::io::ErrorKind::Unsupported);
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// What runs as administrator believes the signature only: another key, an older version, another system or a changed
    /// byte, and nothing is installed.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_administrator_part_takes_only_a_signed_newer_package() {
        use ed25519_dalek::{Signer, SigningKey};
        use update_verify::{Policy, TrustedKeys, Version};
        let d = temp("admin");
        let key = SigningKey::from_bytes(&[7u8; 32]);
        let public = key.verifying_key().to_bytes();
        let keys = TrustedKeys::parse(&format!("{} {}", update_verify::KEY_PREFIX, update_verify::to_hex(&public))).unwrap();
        let policy = Policy { product: "VeloxFetch".into(), url_prefix: "https://example.com/r/".into(), allow_loopback_http: false };
        let target = update_verify::target_for("deb").unwrap();
        let (m, s) = (d.join("latest.json"), d.join("latest.json.sig"));
        let publish = |version: &str, target: &str, by: &SigningKey| {
            let sha = "0".repeat(64);
            let doc = format!(
                r#"{{"schema":1,"product":"VeloxFetch","version":"{version}","released":5,"packages":[{{"target":"{target}","name":"a.deb","url":"https://example.com/r/v{version}/a.deb","size":7,"sha256":"{sha}"}}]}}"#
            );
            let mut msg = update_verify::SIGNING_CONTEXT.to_vec();
            msg.extend_from_slice(doc.as_bytes());
            let id = update_verify::to_hex(&update_verify::key_id(&public));
            std::fs::write(&m, &doc).unwrap();
            std::fs::write(&s, format!("{} {id} {}", update_verify::SIG_PREFIX, update_verify::to_hex(&by.sign(&msg).to_bytes()))).unwrap();
        };
        let check = || checked_package(&m, &s, &keys, &policy, Version(2, 0, 0), "deb");
        publish("2.1.0", &target, &key);
        assert_eq!(check().unwrap().name, "a.deb");
        publish("2.0.0", &target, &key);
        assert!(check().is_err(), "the same version");
        publish("1.9.0", &target, &key);
        assert!(check().is_err(), "an older version");
        publish("2.1.0", &target.replace("deb", "rpm"), &key);
        assert!(check().is_err(), "another kind of package");
        publish("2.1.0", &target, &SigningKey::from_bytes(&[8u8; 32]));
        assert!(check().is_err(), "another key");
        publish("2.1.0", &target, &key);
        let changed = std::fs::read_to_string(&m).unwrap().replace("\"size\":7", "\"size\":8");
        std::fs::write(&m, changed).unwrap();
        assert!(check().is_err(), "a changed byte");
        std::fs::write(&m, vec![b'x'; update_verify::MAX_MANIFEST + 10]).unwrap();
        assert!(check().is_err(), "too large");
        // Not the administrator (as tests never are), or not three files: refused at once.
        assert_eq!(apply_update_cli(&[m.clone().into(), s.clone().into(), m.clone().into()], &keys, &policy, Version(2, 0, 0)), 1);
        assert_eq!(apply_update_cli(&[], &keys, &policy, Version(2, 0, 0)), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn only_a_plain_https_release_page_is_opened() {
        for bad in ["http://example.com", "file:///etc/passwd", "https://a b", "https://x\"y", "https://a&calc", "javascript:alert(1)"] {
            assert!(open_release_page(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_test_run_is_not_an_installed_copy() {
        // Test binaries live in target/: never mistaken for an installation that could replace itself.
        if std::env::var_os("APPIMAGE").is_none() {
            assert_eq!(installation_kind(), None);
        }
    }
}
