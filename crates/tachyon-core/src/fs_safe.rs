//! Symlink-safe, private (`0700`/`0600`) atomic file and directory persistence helpers.

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Returns `true` for macOS root-level system symlinks (`/var -> private/var`,
/// `/tmp -> private/tmp`, `/etc -> private/etc`) when encountered strictly as
/// an ancestor directory (never as the final target).
#[cfg(target_os = "macos")]
fn is_macos_system_root_symlink(path: &Path) -> bool {
    let expected = if path == Path::new("/var") {
        "private/var"
    } else if path == Path::new("/tmp") {
        "private/tmp"
    } else if path == Path::new("/etc") {
        "private/etc"
    } else {
        return false;
    };

    match fs::read_link(path) {
        Ok(target) => target == Path::new(expected) || target == Path::new(&format!("/{expected}")),
        Err(_) => false,
    }
}

#[cfg(not(target_os = "macos"))]
fn is_macos_system_root_symlink(_path: &Path) -> bool {
    false
}

/// Ensures that `path` exists as a real directory with `0700` permissions,
/// creating any missing intermediate directories with `0700` permissions and
/// strictly refusing any symlink along the path.
pub fn ensure_private_dir(path: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err("Directory path must not be empty".to_string());
    }

    let components: Vec<Component<'_>> = path.components().collect();
    if components.is_empty() {
        return Err("Directory path must not be empty".to_string());
    }

    let mut current = PathBuf::new();
    let last_idx = components.len() - 1;

    for (idx, comp) in components.into_iter().enumerate() {
        current.push(comp.as_os_str());
        let is_final = idx == last_idx;

        match comp {
            Component::RootDir | Component::Prefix(_) | Component::CurDir => continue,
            Component::ParentDir => {
                return Err(format!(
                    "Refusing relative parent traversal in private directory path: {}",
                    path.display()
                ));
            }
            Component::Normal(_) => {}
        }

        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    if !is_final && is_macos_system_root_symlink(&current) {
                        continue;
                    }
                    return Err(format!(
                        "Refusing symlink in directory path: {}",
                        current.display()
                    ));
                }
                if !meta.file_type().is_dir() {
                    return Err(format!(
                        "Path component is not a directory: {}",
                        current.display()
                    ));
                }
                if is_final {
                    enforce_dir_mode_0700(&current)?;
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                create_dir_0700(&current)?;
                let post_meta = fs::symlink_metadata(&current).map_err(|err| {
                    format!(
                        "Failed to verify created directory {}: {err}",
                        current.display()
                    )
                })?;
                if post_meta.file_type().is_symlink() || !post_meta.file_type().is_dir() {
                    return Err(format!(
                        "Refusing symlink or non-directory at {}",
                        current.display()
                    ));
                }
                enforce_dir_mode_0700(&current)?;
            }
            Err(e) => {
                return Err(format!(
                    "Failed to inspect directory {}: {e}",
                    current.display()
                ));
            }
        }
    }

    let final_meta = fs::symlink_metadata(path)
        .map_err(|e| format!("Failed to verify target directory {}: {e}", path.display()))?;
    if final_meta.file_type().is_symlink() || !final_meta.file_type().is_dir() {
        return Err(format!(
            "Refusing symlink or non-directory target: {}",
            path.display()
        ));
    }

    Ok(())
}

/// Checks that no existing ancestor component of `path` is a symlink
/// (exempting macOS's `/var`, `/tmp`, and `/etc` root symlinks).
pub(crate) fn reject_symlink_ancestors(path: &Path) -> Result<(), String> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    if parent.as_os_str().is_empty() {
        return Ok(());
    }

    let mut current = PathBuf::new();
    for comp in parent.components() {
        current.push(comp.as_os_str());
        match comp {
            Component::RootDir | Component::Prefix(_) | Component::CurDir => continue,
            Component::ParentDir => {
                return Err(format!(
                    "Refusing relative parent traversal in path: {}",
                    path.display()
                ));
            }
            Component::Normal(_) => {}
        }

        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    if is_macos_system_root_symlink(&current) {
                        continue;
                    }
                    return Err(format!(
                        "Refusing symlinked ancestor directory: {}",
                        current.display()
                    ));
                }
                if !meta.file_type().is_dir() {
                    return Err(format!(
                        "Ancestor path is not a directory: {}",
                        current.display()
                    ));
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => break,
            Err(e) => {
                return Err(format!(
                    "Failed to inspect ancestor directory {}: {e}",
                    current.display()
                ));
            }
        }
    }

    Ok(())
}

fn create_dir_0700(path: &Path) -> Result<(), String> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }

    match builder.create(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(format!(
            "Failed to create private directory {}: {e}",
            path.display()
        )),
    }
}

fn enforce_dir_mode_0700(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = fs::symlink_metadata(path)
            .map_err(|e| format!("Failed to inspect directory {}: {e}", path.display()))?;
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            return Err(format!(
                "Refusing to set permissions on symlink or non-directory: {}",
                path.display()
            ));
        }
        if (meta.permissions().mode() & 0o777) != 0o700 {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(|e| {
                format!(
                    "Failed to enforce 0700 permissions on {}: {e}",
                    path.display()
                )
            })?;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

/// Atomically writes `bytes` to `path` with strict `0600` permissions.
///
/// Ensures the parent directory exists with `0700` permissions (refusing symlinks),
/// rejects symlinks or non-regular files at `path`, creates a unique sibling temp file
/// via `create_new(true)` + `mode(0o600)` (zero `O_CREAT` race), writes all bytes,
/// calls `sync_all()`, and atomically renames the temp file into place while cleaning
/// up the temp file on any error.
pub fn write_private_file_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| format!("Invalid target path (missing parent): {}", path.display()))?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .ok_or_else(|| format!("Invalid target path (missing file name): {}", path.display()))?;

    ensure_private_dir(parent)?;
    reject_non_regular_or_symlink_target(path)?;

    let (tmp_path, mut tmp_file) = create_unique_sibling_temp(parent, file_name)?;

    let write_res = (|| -> Result<(), String> {
        tmp_file
            .write_all(bytes)
            .map_err(|e| format!("Failed to write temp file {}: {e}", tmp_path.display()))?;
        tmp_file
            .sync_all()
            .map_err(|e| format!("Failed to sync temp file {}: {e}", tmp_path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tmp_file
                .set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|e| {
                    format!(
                        "Failed to enforce 0600 permissions on temp file {}: {e}",
                        tmp_path.display()
                    )
                })?;
        }
        Ok(())
    })();

    drop(tmp_file);

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = reject_non_regular_or_symlink_target(path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(e) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "Failed to atomically replace {}: {e}",
            path.display()
        ));
    }

    Ok(())
}

fn reject_non_regular_or_symlink_target(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "Refusing to overwrite symlinked file: {}",
                    path.display()
                ));
            }
            if !meta.file_type().is_file() {
                return Err(format!(
                    "Refusing to overwrite non-regular file: {}",
                    path.display()
                ));
            }
            Ok(())
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Failed to inspect {}: {e}", path.display())),
    }
}

pub(crate) fn create_unique_sibling_temp(
    parent: &Path,
    file_name: &str,
) -> Result<(PathBuf, File), String> {
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(".{file_name}.tachyon.tmp.{pid}.{seq}");
        let tmp_path = parent.join(tmp_name);

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
            opts.custom_flags(libc::O_NOFOLLOW);
        }

        match opts.open(&tmp_path) {
            Ok(file) => return Ok((tmp_path, file)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(format!(
                    "Failed to create sibling temp file {}: {e}",
                    tmp_path.display()
                ));
            }
        }
    }

    Err(format!(
        "Failed to allocate a unique temporary file in {}",
        parent.display()
    ))
}

/// Reads a regular file into memory, verifying via `symlink_metadata`, `O_NOFOLLOW`,
/// and post-open inode matching that `path` is a real regular file (not a symlink,
/// directory, FIFO, or socket) and does not exceed `max_bytes`.
pub fn read_regular_file_capped(path: &Path, max_bytes: usize) -> Result<Vec<u8>, String> {
    reject_symlink_ancestors(path)?;

    let lmeta = fs::symlink_metadata(path)
        .map_err(|e| format!("Failed to inspect file {}: {e}", path.display()))?;

    if lmeta.file_type().is_symlink() {
        return Err(format!("Refusing to read symlink: {}", path.display()));
    }
    if !lmeta.file_type().is_file() {
        return Err(format!("Path is not a regular file: {}", path.display()));
    }
    if lmeta.len() > max_bytes as u64 {
        return Err(format!(
            "File {} exceeds maximum allowed size ({} > {max_bytes} bytes)",
            path.display(),
            lmeta.len()
        ));
    }

    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }

    let file = opts
        .open(path)
        .map_err(|e| format!("Failed to open file {}: {e}", path.display()))?;
    let fmeta = file
        .metadata()
        .map_err(|e| format!("Failed to stat opened file {}: {e}", path.display()))?;

    if !fmeta.file_type().is_file() {
        return Err(format!(
            "Opened path is not a regular file: {}",
            path.display()
        ));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if lmeta.dev() != fmeta.dev() || lmeta.ino() != fmeta.ino() {
            return Err(format!(
                "File {} changed unexpectedly during open; aborting",
                path.display()
            ));
        }
    }

    if fmeta.len() > max_bytes as u64 {
        return Err(format!(
            "File {} exceeds maximum allowed size ({} > {max_bytes} bytes)",
            path.display(),
            fmeta.len()
        ));
    }

    let initial_cap = usize::try_from(fmeta.len())
        .unwrap_or(0)
        .min(max_bytes)
        .min(64 * 1024);
    let mut buf = Vec::with_capacity(initial_cap);
    let limit = (max_bytes as u64).saturating_add(1);
    file.take(limit)
        .read_to_end(&mut buf)
        .map_err(|e| format!("Failed to read file {}: {e}", path.display()))?;

    if buf.len() > max_bytes {
        return Err(format!(
            "File {} grew beyond maximum allowed size ({max_bytes} bytes)",
            path.display()
        ));
    }

    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "tachyon-core-fs-safe-{label}-{}-{id}",
                std::process::id()
            ));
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
    fn write_private_file_atomic_sets_0600_and_0700_parent() {
        let root = TestDir::new("atomic-perms");
        let nested_dir = root.path.join("a").join("b");
        let target = nested_dir.join("config.json");

        write_private_file_atomic(&target, br#"{"ok":true}"#).expect("atomic write succeeds");

        let dir_mode = fs::symlink_metadata(&nested_dir)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        let file_mode = fs::symlink_metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700, "parent directory must be 0700");
        assert_eq!(file_mode, 0o600, "written file must be 0600");

        let read_back = read_regular_file_capped(&target, 1024).expect("read back");
        assert_eq!(read_back, br#"{"ok":true}"#);

        // Overwrite atomically and ensure no leftover temp files remain.
        write_private_file_atomic(&target, br#"{"ok":2}"#).expect("second atomic write");
        assert_eq!(
            read_regular_file_capped(&target, 1024).unwrap(),
            br#"{"ok":2}"#
        );
        let entries: Vec<_> = fs::read_dir(&nested_dir)
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        assert_eq!(entries.len(), 1, "no temporary files should remain");
    }

    #[test]
    fn write_private_file_atomic_rejects_symlink_file_and_parent() {
        let root = TestDir::new("symlink-reject");
        let real_file = root.path.join("real.json");
        fs::write(&real_file, b"original").unwrap();

        let sym_file = root.path.join("link.json");
        symlink(&real_file, &sym_file).unwrap();

        let err = write_private_file_atomic(&sym_file, b"overwrite").unwrap_err();
        assert!(
            err.to_lowercase().contains("symlink"),
            "expected symlink error, got: {err}"
        );
        assert_eq!(fs::read(&real_file).unwrap(), b"original");

        let real_dir = root.path.join("real_dir");
        fs::create_dir(&real_dir).unwrap();
        let sym_dir = root.path.join("sym_dir");
        symlink(&real_dir, &sym_dir).unwrap();

        let err_parent =
            write_private_file_atomic(&sym_dir.join("secret.json"), b"data").unwrap_err();
        assert!(
            err_parent.to_lowercase().contains("symlink"),
            "expected parent symlink error, got: {err_parent}"
        );

        let err_dir = ensure_private_dir(&sym_dir).unwrap_err();
        assert!(err_dir.to_lowercase().contains("symlink"));

        let err_nested = ensure_private_dir(&sym_dir.join("sub")).unwrap_err();
        assert!(err_nested.to_lowercase().contains("symlink"));
    }

    #[test]
    fn read_regular_file_capped_rejects_symlinks_dirs_and_oversized_files() {
        let root = TestDir::new("read-capped");
        let file = root.path.join("payload.bin");
        fs::write(&file, vec![b'x'; 32]).unwrap();

        assert_eq!(read_regular_file_capped(&file, 32).unwrap().len(), 32);

        let err_oversized = read_regular_file_capped(&file, 31).unwrap_err();
        assert!(
            err_oversized.contains("exceeds maximum"),
            "unexpected error: {err_oversized}"
        );

        let link = root.path.join("payload.link");
        symlink(&file, &link).unwrap();
        let err_sym = read_regular_file_capped(&link, 1024).unwrap_err();
        assert!(
            err_sym.to_lowercase().contains("symlink"),
            "unexpected error: {err_sym}"
        );

        let sub = root.path.join("subdir");
        fs::create_dir(&sub).unwrap();
        let err_dir = read_regular_file_capped(&sub, 1024).unwrap_err();
        assert!(
            err_dir.contains("not a regular file"),
            "unexpected error: {err_dir}"
        );
    }

    #[test]
    fn ensure_private_dir_tightens_existing_loose_directory() {
        let root = TestDir::new("tighten-dir");
        let loose = root.path.join("loose");
        fs::create_dir(&loose).unwrap();
        fs::set_permissions(&loose, fs::Permissions::from_mode(0o755)).unwrap();

        ensure_private_dir(&loose).expect("tighten permissions");
        let mode = fs::symlink_metadata(&loose).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[test]
    fn read_regular_file_capped_rejects_fifo_and_symlink_ancestor() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let root = TestDir::new("fifo-and-ancestor");
        let fifo = root.path.join("blocked.fifo");
        let c_fifo = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        let rc = unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) };
        assert_eq!(rc, 0, "mkfifo should succeed");

        let err_fifo = read_regular_file_capped(&fifo, 1024).unwrap_err();
        assert!(
            err_fifo.contains("not a regular file"),
            "FIFO must be rejected without blocking: {err_fifo}"
        );

        let real_dir = root.path.join("real");
        fs::create_dir(&real_dir).unwrap();
        fs::write(real_dir.join("data.txt"), b"hello").unwrap();
        let sym_dir = root.path.join("sym");
        symlink(&real_dir, &sym_dir).unwrap();

        let err_anc = read_regular_file_capped(&sym_dir.join("data.txt"), 1024).unwrap_err();
        assert!(
            err_anc.to_lowercase().contains("symlink"),
            "symlink ancestor must be rejected: {err_anc}"
        );
    }
}
