use std::collections::HashSet;
use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::config::capture_inbox_dir;

static WATCHER_STARTED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboxMedia {
    Image(PathBuf),
    Video(PathBuf),
}

pub fn classify_inbox_file(path: &Path) -> Option<InboxMedia> {
    let fname = path.file_name()?.to_str()?;
    // Ignore macOS in-progress hidden temp files (e.g. `.Screen Recording ...`, `.DS_Store`)
    if fname.starts_with('.') {
        return None;
    }
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "heic" | "tiff" | "tif" => {
            Some(InboxMedia::Image(path.to_path_buf()))
        }
        "mov" | "mp4" | "m4v" => Some(InboxMedia::Video(path.to_path_buf())),
        _ => None,
    }
}

/// Configure macOS native `⌘⇧5` / `⌘⇧4` / `⌘⇧3` (`com.apple.screencapture`) to deliver
/// screenshots AND screen recordings directly to TachyonHub's Inbox instead of cluttering Desktop.
pub fn apply_macos_capture_handoff(enable: bool) -> Result<(), String> {
    if enable {
        let inbox = capture_inbox_dir();
        fs::create_dir_all(&inbox).map_err(|e| format!("Failed to create Inbox: {e}"))?;
        let inbox_str = inbox.to_string_lossy().to_string();

        // Set legacy `location` PLUS macOS 15+/27 split keys (`location-screenshot` & `location-screenrecording`)!
        run_defaults(&["write", "com.apple.screencapture", "location", &inbox_str])?;
        run_defaults(&[
            "write",
            "com.apple.screencapture",
            "location-screenshot",
            &inbox_str,
        ])?;
        run_defaults(&[
            "write",
            "com.apple.screencapture",
            "location-screenrecording",
            &inbox_str,
        ])?;
        run_defaults(&[
            "write",
            "com.apple.screencapture",
            "show-thumbnail",
            "-bool",
            "false",
        ])?;
        let _ = run_defaults(&[
            "write",
            "com.apple.screencapture",
            "target-screenshot",
            "-string",
            "file",
        ]);
        let _ = run_defaults(&[
            "write",
            "com.apple.screencapture",
            "target-screenrecording",
            "-string",
            "file",
        ]);
    } else {
        let _ = run_defaults(&["delete", "com.apple.screencapture", "location"]);
        let _ = run_defaults(&["delete", "com.apple.screencapture", "location-screenshot"]);
        let _ = run_defaults(&[
            "delete",
            "com.apple.screencapture",
            "location-screenrecording",
        ]);
        let _ = run_defaults(&["delete", "com.apple.screencapture", "show-thumbnail"]);
    }

    // Apply immediately to running macOS screencapture / screencaptureui / SystemUIServer
    let _ = Command::new("/usr/bin/killall")
        .arg("screencaptureui")
        .output();
    let _ = Command::new("/usr/bin/killall")
        .arg("SystemUIServer")
        .output();
    Ok(())
}

fn read_defaults_path(key: &str) -> Option<PathBuf> {
    let out = Command::new("/usr/bin/defaults")
        .args(["read", "com.apple.screencapture", key])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let val = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!val.is_empty()).then(|| PathBuf::from(val))
}

pub fn is_macos_capture_handoff_active() -> bool {
    let expected = capture_inbox_dir();
    read_defaults_path("location").as_ref() == Some(&expected)
        && read_defaults_path("location-screenshot").as_ref() == Some(&expected)
        && read_defaults_path("location-screenrecording").as_ref() == Some(&expected)
}

fn run_defaults(args: &[&str]) -> Result<(), String> {
    let st = Command::new("/usr/bin/defaults")
        .args(args)
        .status()
        .map_err(|e| format!("defaults failed: {e}"))?;
    if st.success() {
        Ok(())
    } else {
        Err(format!("defaults exited with {st}"))
    }
}

/// Start a zero-CPU kernel `kqueue` (`EVFILT_VNODE`) watcher on `capture_inbox_dir()`.
/// Idempotent (starts at most one thread) and only started when the user opts into macOS handoff.
pub fn start_inbox_watcher<F>(on_media: F)
where
    F: Fn(InboxMedia) + Send + Sync + 'static,
{
    if WATCHER_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let inbox = capture_inbox_dir();
    let _ = fs::create_dir_all(&inbox);
    let cb = Arc::new(on_media);

    std::thread::spawn(move || {
        let in_flight: Arc<Mutex<HashSet<PathBuf>>> = Arc::new(Mutex::new(HashSet::new()));

        // Process any capture that landed before watcher started
        scan_inbox_dir(&inbox, &in_flight, &cb);

        let Ok(c_path) = CString::new(inbox.as_os_str().as_bytes()) else {
            return;
        };
        let dir_fd = unsafe { libc::open(c_path.as_ptr(), libc::O_EVTONLY) };
        if dir_fd < 0 {
            return;
        }
        let kq = unsafe { libc::kqueue() };
        if kq < 0 {
            unsafe { libc::close(dir_fd) };
            return;
        }

        let change = libc::kevent {
            ident: dir_fd as usize,
            filter: libc::EVFILT_VNODE,
            flags: libc::EV_ADD | libc::EV_CLEAR,
            fflags: libc::NOTE_WRITE | libc::NOTE_EXTEND | libc::NOTE_RENAME,
            data: 0,
            udata: std::ptr::null_mut(),
        };

        // Register vnode filter once, then sleep inside kernel until a file arrives
        let reg = unsafe {
            libc::kevent(
                kq,
                &change as *const libc::kevent,
                1,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        };
        if reg < 0 {
            unsafe {
                libc::close(kq);
                libc::close(dir_fd);
            }
            return;
        }

        let mut event: libc::kevent = unsafe { std::mem::zeroed() };
        loop {
            let n = unsafe {
                libc::kevent(
                    kq,
                    std::ptr::null(),
                    0,
                    &mut event as *mut libc::kevent,
                    1,
                    std::ptr::null(),
                )
            };
            if n < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            if n > 0 {
                scan_inbox_dir(&inbox, &in_flight, &cb);
            }
        }

        unsafe {
            libc::close(kq);
            libc::close(dir_fd);
        }
    });
}

fn scan_inbox_dir<F>(dir: &Path, in_flight: &Arc<Mutex<HashSet<PathBuf>>>, cb: &Arc<F>)
where
    F: Fn(InboxMedia) + Send + Sync + 'static,
{
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for ent in entries.flatten() {
        let path = ent.path();
        let Some(media) = classify_inbox_file(&path) else {
            continue;
        };
        {
            let mut guard = in_flight.lock().unwrap_or_else(|e| e.into_inner());
            if !guard.insert(path.clone()) {
                continue;
            }
        }

        let in_flight_c = Arc::clone(in_flight);
        let cb_c = Arc::clone(cb);
        std::thread::spawn(move || {
            let stable = wait_until_file_stable(&path);
            if stable {
                cb_c(media);
                // Keep `path` in `in_flight` until the main thread finishes moving/unlinking it
                // so trailing `kqueue` events cannot trigger duplicate ingestion of the same capture.
                for _ in 0..30 {
                    if !path.exists() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(80));
                }
            }
            if let Ok(mut guard) = in_flight_c.lock() {
                guard.remove(&path);
            }
        });
    }
}

/// Wait until a newly written screenshot or screen recording has non-zero, stable size across
/// consecutive checks (ensures macOS finished flushing moov atom / PNG bytes).
fn wait_until_file_stable(path: &Path) -> bool {
    let mut last_size = 0u64;
    let mut stable_ticks = 0u32;

    for _ in 0..80 {
        let Ok(meta) = fs::metadata(path) else {
            return false;
        };
        let sz = meta.len();
        if sz > 0 && sz == last_size {
            stable_ticks += 1;
            if stable_ticks >= 2 {
                return true;
            }
        } else {
            last_size = sz;
            stable_ticks = 0;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    last_size > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_screenshots_and_recordings_while_ignoring_dotfiles() {
        assert_eq!(
            classify_inbox_file(Path::new("/tmp/Screenshot 2026.png")),
            Some(InboxMedia::Image(PathBuf::from("/tmp/Screenshot 2026.png")))
        );
        assert_eq!(
            classify_inbox_file(Path::new("/tmp/スクリーン収録 2026.mov")),
            Some(InboxMedia::Video(PathBuf::from("/tmp/スクリーン収録 2026.mov")))
        );
        assert_eq!(
            classify_inbox_file(Path::new("/tmp/clip.MP4")),
            Some(InboxMedia::Video(PathBuf::from("/tmp/clip.MP4")))
        );
        // macOS hides active screen recordings as dotfiles until Stop is clicked
        assert_eq!(
            classify_inbox_file(Path::new("/tmp/.Screen Recording 2026.mov")),
            None
        );
        assert_eq!(classify_inbox_file(Path::new("/tmp/.DS_Store")), None);
        assert_eq!(classify_inbox_file(Path::new("/tmp/notes.txt")), None);
    }
}
