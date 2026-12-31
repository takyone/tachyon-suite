//! Canonical Tachyon Suite filesystem paths and idempotent lossless legacy migration.

use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use crate::fs_safe::{create_unique_sibling_temp, ensure_private_dir};

const MAX_MIGRATION_DEPTH: usize = 32;

/// Identifies one of the four Tachyon Suite applications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TachyonApp {
    Hub,
    Notch,
    Bar,
    Mixer,
}

impl TachyonApp {
    /// All four Tachyon Suite applications in canonical order.
    pub const ALL: [Self; 4] = [Self::Hub, Self::Notch, Self::Bar, Self::Mixer];

    /// Lowercase kebab-case executable/config slug (`"tachyon-hub"`, ...).
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Hub => "tachyon-hub",
            Self::Notch => "tachyon-notch",
            Self::Bar => "tachyon-bar",
            Self::Mixer => "tachyon-mixer",
        }
    }

    /// Short per-app release tag prefix (`"hub"`, `"notch"`, `"bar"`, `"mixer"`).
    pub const fn short_name(self) -> &'static str {
        match self {
            Self::Hub => "hub",
            Self::Notch => "notch",
            Self::Bar => "bar",
            Self::Mixer => "mixer",
        }
    }

    /// Human-facing app bundle / Application Support directory name (`"TachyonHub"`, ...).
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Hub => "TachyonHub",
            Self::Notch => "TachyonNotch",
            Self::Bar => "TachyonBar",
            Self::Mixer => "TachyonMixer",
        }
    }

    /// Canonical macOS bundle identifier (`"dev.takyone.tachyon-hub"`, ...).
    pub const fn bundle_id(self) -> &'static str {
        match self {
            Self::Hub => "dev.takyone.tachyon-hub",
            Self::Notch => "dev.takyone.tachyon-notch",
            Self::Bar => "dev.takyone.tachyon-bar",
            Self::Mixer => "dev.takyone.tachyon-mixer",
        }
    }

    /// Legacy Application Support directory name (`"FeatherHub"`, ...).
    pub const fn legacy_display_name(self) -> &'static str {
        match self {
            Self::Hub => "FeatherHub",
            Self::Notch => "FeatherNotch",
            Self::Bar => "FeatherBar",
            Self::Mixer => "FeatherMixer",
        }
    }
}

/// Resolves the current user's home directory, honoring `$HOME` first.
pub fn home_dir() -> PathBuf {
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home);
    }

    #[cfg(unix)]
    if let Some(pw_home) = unix_passwd_home_dir() {
        return pw_home;
    }

    std::env::temp_dir()
}

#[cfg(unix)]
fn unix_passwd_home_dir() -> Option<PathBuf> {
    use std::ffi::{CStr, OsStr};
    use std::os::unix::ffi::OsStrExt;
    use std::ptr;

    let mut pwd = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut result: *mut libc::passwd = ptr::null_mut();
    let mut buf = vec![0u8; 4096];

    let rc = unsafe {
        libc::getpwuid_r(
            libc::geteuid(),
            pwd.as_mut_ptr(),
            buf.as_mut_ptr().cast::<libc::c_char>(),
            buf.len(),
            &mut result,
        )
    };
    if rc != 0 || result.is_null() {
        return None;
    }

    let pwd = unsafe { pwd.assume_init() };
    if pwd.pw_dir.is_null() {
        return None;
    }
    let bytes = unsafe { CStr::from_ptr(pwd.pw_dir) }.to_bytes();
    if bytes.is_empty() {
        return None;
    }
    Some(PathBuf::from(OsStr::from_bytes(bytes)))
}

/// Shared suite-level configuration directory (`~/.config/tachyon`).
pub fn suite_config_dir() -> PathBuf {
    home_dir().join(".config").join("tachyon")
}

/// Primary configuration directory for `app`.
///
/// - `TachyonApp::Hub` -> `~/.config/tachyon-hub`
/// - `TachyonApp::Notch | Bar | Mixer` -> `~/Library/Application Support/Tachyon{Notch,Bar,Mixer}`
pub fn app_config_dir(app: TachyonApp) -> PathBuf {
    match app {
        TachyonApp::Hub => home_dir().join(".config").join("tachyon-hub"),
        TachyonApp::Notch | TachyonApp::Bar | TachyonApp::Mixer => app_support_dir(app),
    }
}

/// Application Support directory for `app` (`~/Library/Application Support/Tachyon{Hub,Notch,Bar,Mixer}`).
pub fn app_support_dir(app: TachyonApp) -> PathBuf {
    home_dir()
        .join("Library")
        .join("Application Support")
        .join(app.display_name())
}

/// Private per-app cache directory (`~/Library/Caches/dev.takyone.tachyon-{hub,notch,bar,mixer}`).
pub fn app_cache_dir(app: TachyonApp) -> PathBuf {
    home_dir()
        .join("Library")
        .join("Caches")
        .join(app.bundle_id())
}

/// Canonical path to TachyonMixer's shared `config.json`.
pub fn mixer_config_path() -> PathBuf {
    app_support_dir(TachyonApp::Mixer).join("config.json")
}

/// Idempotent, lossless one-time migration helper from prioritized `legacy_dirs` into `target_dir`.
///
/// - Ensures `target_dir` exists with `0700` permissions (refusing symlinks).
/// - Walks `legacy_dirs` in priority order; for each non-skipped regular file or subdirectory
///   not already present in `target_dir`, copies recursively while strictly skipping symlinks,
///   sockets, FIFOs, device nodes, and any entry whose filename appears in `skip_names`.
/// - Preserves `0600` permissions on copied files and `0700` on copied directories.
/// - Never overwrites files already present in `target_dir`.
/// - Returns the total number of files migrated.
pub fn migrate_legacy_dir_once(
    target_dir: &Path,
    legacy_dirs: &[PathBuf],
    skip_names: &[&str],
) -> Result<usize, String> {
    ensure_private_dir(target_dir)?;

    let canonical_target = fs::canonicalize(target_dir).ok();
    let mut migrated_count = 0usize;

    for legacy_dir in legacy_dirs {
        let meta = match fs::symlink_metadata(legacy_dir) {
            Ok(meta) => meta,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            continue;
        }
        if let (Some(target_canon), Ok(legacy_canon)) =
            (&canonical_target, fs::canonicalize(legacy_dir))
            && target_canon == &legacy_canon
        {
            continue;
        }

        migrated_count += migrate_dir_recursive(legacy_dir, target_dir, skip_names, 0)?;
    }

    Ok(migrated_count)
}

fn migrate_dir_recursive(
    src_dir: &Path,
    dst_dir: &Path,
    skip_names: &[&str],
    depth: usize,
) -> Result<usize, String> {
    if depth >= MAX_MIGRATION_DEPTH {
        return Ok(0);
    }

    let mut entries: Vec<fs::DirEntry> = match fs::read_dir(src_dir) {
        Ok(rd) => rd.filter_map(Result::ok).collect(),
        Err(_) => return Ok(0),
    };
    entries.sort_by_key(|e| e.file_name());

    let mut count = 0usize;

    for entry in entries {
        let file_name = entry.file_name();
        if let Some(name_str) = file_name.to_str()
            && skip_names.contains(&name_str)
        {
            continue;
        }

        let src_path = entry.path();
        let Ok(src_meta) = fs::symlink_metadata(&src_path) else {
            continue;
        };

        // Strictly skip symlinks, FIFOs, sockets, and device nodes.
        if src_meta.file_type().is_symlink() {
            continue;
        }

        let dst_path = dst_dir.join(&file_name);

        if src_meta.file_type().is_dir() {
            match fs::symlink_metadata(&dst_path) {
                Ok(dst_meta) => {
                    if dst_meta.file_type().is_symlink() || !dst_meta.file_type().is_dir() {
                        // Never follow symlinks or clobber an existing non-directory at destination.
                        continue;
                    }
                    count += migrate_dir_recursive(&src_path, &dst_path, skip_names, depth + 1)?;
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    ensure_private_dir(&dst_path)?;
                    count += migrate_dir_recursive(&src_path, &dst_path, skip_names, depth + 1)?;
                }
                Err(_) => continue,
            }
        } else if src_meta.file_type().is_file() {
            match fs::symlink_metadata(&dst_path) {
                Ok(_) => {
                    // Never overwrite any existing target entry.
                    continue;
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    if copy_regular_file_0600_no_clobber(&src_path, &src_meta, dst_dir, &dst_path)?
                    {
                        count += 1;
                    }
                }
                Err(_) => continue,
            }
        }
    }

    Ok(count)
}

fn copy_regular_file_0600_no_clobber(
    src_path: &Path,
    src_lmeta: &fs::Metadata,
    dst_dir: &Path,
    dst_path: &Path,
) -> Result<bool, String> {
    let mut src_opts = OpenOptions::new();
    src_opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        src_opts.custom_flags(libc::O_NOFOLLOW);
    }

    let mut src_file = match src_opts.open(src_path) {
        Ok(f) => f,
        Err(_) => return Ok(false),
    };
    let Ok(src_fmeta) = src_file.metadata() else {
        return Ok(false);
    };
    if !src_fmeta.file_type().is_file() {
        return Ok(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if src_lmeta.dev() != src_fmeta.dev() || src_lmeta.ino() != src_fmeta.ino() {
            return Ok(false);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = src_lmeta;
    }

    let base_name = dst_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("migrated");
    let (tmp_path, mut tmp_file) = create_unique_sibling_temp(dst_dir, base_name)?;

    let copy_res = (|| -> Result<(), String> {
        io::copy(&mut src_file, &mut tmp_file).map_err(|e| {
            format!(
                "Failed to copy {} to {}: {e}",
                src_path.display(),
                tmp_path.display()
            )
        })?;
        tmp_file
            .sync_all()
            .map_err(|e| format!("Failed to sync migrated file {}: {e}", tmp_path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tmp_file
                .set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|e| {
                    format!(
                        "Failed to set 0600 permissions on migrated file {}: {e}",
                        tmp_path.display()
                    )
                })?;
        }
        Ok(())
    })();

    drop(tmp_file);

    if let Err(err) = copy_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    // Prefer hard_link + unlink so we atomically never clobber an existing file.
    match fs::hard_link(&tmp_path, dst_path) {
        Ok(()) => {
            let _ = fs::remove_file(&tmp_path);
            Ok(true)
        }
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            let _ = fs::remove_file(&tmp_path);
            Ok(false)
        }
        Err(_) => {
            // Fallback for filesystems that disallow hard links.
            match fs::symlink_metadata(dst_path) {
                Ok(_) => {
                    let _ = fs::remove_file(&tmp_path);
                    Ok(false)
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    if let Err(err) = fs::rename(&tmp_path, dst_path) {
                        let _ = fs::remove_file(&tmp_path);
                        return Err(format!(
                            "Failed to place migrated file {}: {err}",
                            dst_path.display()
                        ));
                    }
                    Ok(true)
                }
                Err(err) => {
                    let _ = fs::remove_file(&tmp_path);
                    Err(format!(
                        "Failed to inspect destination {}: {err}",
                        dst_path.display()
                    ))
                }
            }
        }
    }
}

fn migrate_hub_config_under(home: &Path) -> PathBuf {
    let target = home.join(".config").join("tachyon-hub");
    let legacy = [
        home.join(".config").join("feather-hub"),
        home.join(".config").join("feather-cast"),
    ];
    let _ = migrate_legacy_dir_once(&target, &legacy, &["ipc.sock"]);
    target
}

fn migrate_app_support_under(home: &Path, app: TachyonApp) -> PathBuf {
    let support = home.join("Library").join("Application Support");
    let target = support.join(app.display_name());
    let legacy = [support.join(app.legacy_display_name())];
    // Security-scoped bookmarks (`controlcenter.bookmark`) are bound to the originating
    // Bundle ID and cannot be reused after renaming `FeatherBar` -> `TachyonBar`.
    let _ = migrate_legacy_dir_once(&target, &legacy, &["ipc.sock", "controlcenter.bookmark"]);
    target
}

/// Ensures `~/.config/tachyon-hub` exists (`0700`) and migrates legacy `~/.config/feather-hub`
/// (priority 1) then `~/.config/feather-cast` (priority 2) without overwriting existing files.
pub fn ensure_hub_config_migrated() -> PathBuf {
    migrate_hub_config_under(&home_dir())
}

/// Ensures `~/Library/Application Support/Tachyon{Hub,Notch,Bar,Mixer}` exists (`0700`)
/// and migrates legacy `~/Library/Application Support/Feather{Hub,Notch,Bar,Mixer}`,
/// skipping `ipc.sock`.
pub fn ensure_app_support_migrated(app: TachyonApp) -> PathBuf {
    migrate_app_support_under(&home_dir(), app)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            // Keep paths short (<104 bytes) so macOS UnixListener::bind stays under SUN_LEN.
            let base = if cfg!(unix) && Path::new("/tmp").exists() {
                PathBuf::from("/tmp")
            } else {
                std::env::temp_dir()
            };
            let path = base.join(format!("tc-{label}-{}-{id}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create test root");
            Self { path }
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn app_metadata_and_paths_follow_canonical_naming() {
        assert_eq!(TachyonApp::Hub.slug(), "tachyon-hub");
        assert_eq!(TachyonApp::Notch.slug(), "tachyon-notch");
        assert_eq!(TachyonApp::Bar.slug(), "tachyon-bar");
        assert_eq!(TachyonApp::Mixer.slug(), "tachyon-mixer");

        assert_eq!(TachyonApp::Hub.display_name(), "TachyonHub");
        assert_eq!(TachyonApp::Notch.display_name(), "TachyonNotch");
        assert_eq!(TachyonApp::Bar.display_name(), "TachyonBar");
        assert_eq!(TachyonApp::Mixer.display_name(), "TachyonMixer");

        assert_eq!(TachyonApp::Hub.bundle_id(), "dev.takyone.tachyon-hub");
        assert_eq!(TachyonApp::Notch.bundle_id(), "dev.takyone.tachyon-notch");
        assert_eq!(TachyonApp::Bar.bundle_id(), "dev.takyone.tachyon-bar");
        assert_eq!(TachyonApp::Mixer.bundle_id(), "dev.takyone.tachyon-mixer");

        assert!(suite_config_dir().ends_with(".config/tachyon"));
        assert!(app_config_dir(TachyonApp::Hub).ends_with(".config/tachyon-hub"));
        assert!(
            app_config_dir(TachyonApp::Notch)
                .ends_with("Library/Application Support/TachyonNotch")
        );
        assert!(
            app_config_dir(TachyonApp::Bar).ends_with("Library/Application Support/TachyonBar")
        );
        assert!(
            app_config_dir(TachyonApp::Mixer)
                .ends_with("Library/Application Support/TachyonMixer")
        );
        assert!(
            app_support_dir(TachyonApp::Hub).ends_with("Library/Application Support/TachyonHub")
        );
        assert!(
            app_cache_dir(TachyonApp::Notch).ends_with("Library/Caches/dev.takyone.tachyon-notch")
        );
        assert!(
            mixer_config_path().ends_with("Library/Application Support/TachyonMixer/config.json")
        );
    }

    #[test]
    fn migrate_legacy_dir_once_priority_nested_skip_symlink_no_overwrite_and_idempotent() {
        let root = TestDir::new("migration");
        let target = root.path.join("tachyon-hub");
        let legacy_primary = root.path.join("feather-hub");
        let legacy_secondary = root.path.join("feather-cast");

        // Pre-populate an existing target file that must NEVER be overwritten.
        ensure_private_dir(&target).unwrap();
        fs::write(target.join("already.json"), b"keep-me").unwrap();

        // Populate primary legacy directory.
        fs::create_dir_all(legacy_primary.join("providers")).unwrap();
        fs::write(legacy_primary.join("config.json"), b"from-feather-hub").unwrap();
        fs::write(legacy_primary.join("already.json"), b"clobber-attempt").unwrap();
        fs::write(
            legacy_primary.join("providers").join("primary.json"),
            b"p1",
        )
        .unwrap();
        // Skipped by name (`ipc.sock`) even if a plain file or a live unix socket.
        fs::write(legacy_primary.join("ipc.sock"), b"stale-socket-file").unwrap();

        // Real Unix domain socket with a different name to verify socket type skipping too.
        let sock_path = legacy_primary.join("other.sock");
        let _listener = UnixListener::bind(&sock_path).expect("bind test unix socket");

        // Symlinked file & symlinked directory must be strictly skipped.
        let outside_secret = root.path.join("outside.txt");
        fs::write(&outside_secret, b"secret").unwrap();
        symlink(&outside_secret, legacy_primary.join("evil-link.json")).unwrap();
        let outside_dir = root.path.join("outside_dir");
        fs::create_dir(&outside_dir).unwrap();
        fs::write(outside_dir.join("nested.txt"), b"nope").unwrap();
        symlink(&outside_dir, legacy_primary.join("evil-dir")).unwrap();

        // Populate secondary legacy directory (lower priority).
        fs::create_dir_all(legacy_secondary.join("providers")).unwrap();
        fs::create_dir_all(legacy_secondary.join("scripts").join("deep")).unwrap();
        fs::write(legacy_secondary.join("config.json"), b"from-feather-cast").unwrap();
        fs::write(legacy_secondary.join("frecency.json"), b"legacy-frecency").unwrap();
        fs::write(
            legacy_secondary.join("providers").join("secondary.json"),
            b"p2",
        )
        .unwrap();
        fs::write(
            legacy_secondary
                .join("scripts")
                .join("deep")
                .join("run.sh"),
            b"echo ok",
        )
        .unwrap();

        // Also include a symlinked legacy root directory in the list — must be skipped.
        let sym_legacy = root.path.join("sym-legacy");
        symlink(&outside_dir, &sym_legacy).unwrap();

        let legacy_dirs = vec![legacy_primary.clone(), legacy_secondary.clone(), sym_legacy];
        let count_first = migrate_legacy_dir_once(&target, &legacy_dirs, &["ipc.sock"])
            .expect("first migration succeeds");

        // Migrated: config.json (primary), providers/primary.json, frecency.json,
        // providers/secondary.json, scripts/deep/run.sh = 5 files.
        assert_eq!(count_first, 5);

        // Existing target file was NOT overwritten.
        assert_eq!(fs::read(target.join("already.json")).unwrap(), b"keep-me");
        // Priority order respected (`feather-hub` beat `feather-cast`).
        assert_eq!(
            fs::read(target.join("config.json")).unwrap(),
            b"from-feather-hub"
        );
        // Non-conflicting files from secondary legacy dir were merged cleanly.
        assert_eq!(
            fs::read(target.join("frecency.json")).unwrap(),
            b"legacy-frecency"
        );
        assert_eq!(
            fs::read(target.join("providers").join("primary.json")).unwrap(),
            b"p1"
        );
        assert_eq!(
            fs::read(target.join("providers").join("secondary.json")).unwrap(),
            b"p2"
        );
        assert_eq!(
            fs::read(target.join("scripts").join("deep").join("run.sh")).unwrap(),
            b"echo ok"
        );

        // Skipped items must not exist in target.
        assert!(!target.join("ipc.sock").exists());
        assert!(!target.join("other.sock").exists());
        assert!(fs::symlink_metadata(target.join("evil-link.json")).is_err());
        assert!(fs::symlink_metadata(target.join("evil-dir")).is_err());
        assert!(!target.join("nested.txt").exists());

        // Permissions preserved: 0600 on migrated files, 0700 on migrated dirs.
        assert_eq!(
            fs::symlink_metadata(target.join("config.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            fs::symlink_metadata(target.join("scripts").join("deep"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );

        // Idempotent second run migrates 0 files and preserves everything.
        let count_second = migrate_legacy_dir_once(&target, &legacy_dirs, &["ipc.sock"])
            .expect("second migration succeeds");
        assert_eq!(count_second, 0);
        assert_eq!(
            fs::read(target.join("config.json")).unwrap(),
            b"from-feather-hub"
        );
    }

    #[test]
    fn migrate_legacy_dir_once_rejects_symlinked_target_dir() {
        let root = TestDir::new("sym-target");
        let real_target = root.path.join("real");
        fs::create_dir(&real_target).unwrap();
        let sym_target = root.path.join("sym-target");
        symlink(&real_target, &sym_target).unwrap();

        let err = migrate_legacy_dir_once(&sym_target, &[], &[]).unwrap_err();
        assert!(err.to_lowercase().contains("symlink"));
    }

    #[test]
    fn migrate_legacy_dir_once_skips_fifos() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let root = TestDir::new("fifo-skip");
        let legacy = root.path.join("legacy");
        let target = root.path.join("target");
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join("ok.json"), b"{}").unwrap();

        let fifo_path = legacy.join("pipe.fifo");
        let c_fifo = CString::new(fifo_path.as_os_str().as_bytes()).unwrap();
        let rc = unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) };
        assert_eq!(rc, 0, "mkfifo should succeed");

        let migrated = migrate_legacy_dir_once(&target, &[legacy], &[]).unwrap();
        assert_eq!(migrated, 1);
        assert!(target.join("ok.json").is_file());
        assert!(fs::symlink_metadata(target.join("pipe.fifo")).is_err());
    }

    #[test]
    fn hub_and_app_support_migration_helpers_preserve_priority_and_skip_ipc_sock() {
        let fake_home = TestDir::new("fake-home");

        // Hub: feather-hub takes priority over feather-cast.
        let legacy_hub = fake_home.path.join(".config").join("feather-hub");
        let legacy_cast = fake_home.path.join(".config").join("feather-cast");
        fs::create_dir_all(&legacy_hub).unwrap();
        fs::create_dir_all(&legacy_cast).unwrap();
        fs::write(legacy_hub.join("config.json"), b"hub-v2").unwrap();
        fs::write(legacy_cast.join("config.json"), b"cast-v1").unwrap();
        fs::write(legacy_cast.join("frecency.json"), b"cast-frecency").unwrap();

        let hub_target = migrate_hub_config_under(&fake_home.path);
        assert_eq!(hub_target, fake_home.path.join(".config").join("tachyon-hub"));
        assert_eq!(fs::read(hub_target.join("config.json")).unwrap(), b"hub-v2");
        assert_eq!(
            fs::read(hub_target.join("frecency.json")).unwrap(),
            b"cast-frecency"
        );

        // App support: FeatherHub -> TachyonHub skips ipc.sock.
        let legacy_support = fake_home
            .path
            .join("Library")
            .join("Application Support")
            .join("FeatherHub");
        fs::create_dir_all(&legacy_support).unwrap();
        fs::write(legacy_support.join("ipc.sock"), b"stale").unwrap();
        fs::write(legacy_support.join("state.json"), b"ok").unwrap();

        let support_target = migrate_app_support_under(&fake_home.path, TachyonApp::Hub);
        assert_eq!(
            support_target,
            fake_home
                .path
                .join("Library")
                .join("Application Support")
                .join("TachyonHub")
        );
        assert_eq!(fs::read(support_target.join("state.json")).unwrap(), b"ok");
        assert!(fs::symlink_metadata(support_target.join("ipc.sock")).is_err());
    }
}
