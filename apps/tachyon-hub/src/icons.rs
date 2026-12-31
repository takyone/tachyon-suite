//! Offline local icon loader for FeatherHub Services (Jobs) and Clients (Agent Profiles).
//!
//! Strictly local-file only (zero remote URL fetches, zero new crates, zero external network):
//! - Raster / native vector files (`.png`, `.jpg`, `.jpeg`, `.webp`, `.heic`, `.icns`, `.gif`,
//!   `.tiff`, `.bmp`, `.pdf`) load directly via AppKit `NSImage`.
//! - macOS `.app` bundles resolve crisp native app icons via `NSWorkspace::iconForFile`.
//! - Local `.svg` files are rasterized offline via macOS `/usr/bin/qlmanage -t -s 128` and cached
//!   under `~/.config/feather-hub/icons_cache/<hash>.png` keyed by `(canonical_path, len, mtime)`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

use objc2::rc::Retained;
use objc2::AnyThread;
use objc2_app_kit::{NSImage, NSWorkspace};
use objc2_foundation::NSString;

use crate::config::{config_dir, expand_tilde, AgentProfile};
use crate::jobs::JobDef;

pub const ALLOWED_ICON_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "gif", "heic", "icns", "tiff", "tif", "bmp", "pdf", "svg", "app",
];

fn icons_cache_dir() -> PathBuf {
    config_dir().join("icons_cache")
}

/// Validates that `raw` points to a local filesystem icon path (rejecting remote URLs
/// and unsupported extensions). Does not require the path to exist yet during pure validation,
/// though `load_local_icon_image` checks existence on disk.
pub fn validate_local_icon_path(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Icon path must not be empty".to_string());
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err("Icon path contains forbidden control characters".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    for blocked in ["http://", "https://", "data:", "file://", "ftp://", "javascript:"] {
        if lower.starts_with(blocked) {
            return Err(format!(
                "Remote or URI icon paths are not allowed ('{blocked}'); pick a local file instead"
            ));
        }
    }
    let expanded = expand_tilde(trimmed);
    let ext = expanded
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if !ALLOWED_ICON_EXTENSIONS.contains(&ext.as_str()) {
        return Err(format!(
            "Unsupported icon extension '.{ext}' (supported: svg, png, jpg, webp, icns, pdf, app)"
        ));
    }
    Ok(expanded)
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Rasterizes a local `.svg` file into a cached 128px PNG using macOS `/usr/bin/qlmanage`
/// (100% offline, zero external network). Returns the cached PNG path on success.
pub fn rasterize_svg_to_cache(svg_path: &Path, cache_dir: &Path) -> Result<PathBuf, String> {
    let meta = fs::metadata(svg_path)
        .map_err(|e| format!("SVG file unreadable ({}): {e}", svg_path.display()))?;
    if !meta.is_file() {
        return Err(format!("SVG path is not a regular file: {}", svg_path.display()));
    }
    let canonical = fs::canonicalize(svg_path).unwrap_or_else(|_| svg_path.to_path_buf());
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let key = format!("{}|{}|{}", canonical.to_string_lossy(), meta.len(), mtime);
    let hash = fnv1a_64(key.as_bytes());
    let target = cache_dir.join(format!("svg_{hash:016x}.png"));

    if target.is_file() {
        return Ok(target);
    }

    fs::create_dir_all(cache_dir)
        .map_err(|e| format!("Failed creating icon cache dir {}: {e}", cache_dir.display()))?;
    let _ = fs::set_permissions(cache_dir, fs::Permissions::from_mode(0o700));

    let work_dir = cache_dir.join(format!(".tmp_{}_{:016x}", std::process::id(), hash));
    let _ = fs::remove_dir_all(&work_dir);
    fs::create_dir_all(&work_dir)
        .map_err(|e| format!("Failed creating SVG temp dir: {e}"))?;

    let status = Command::new("/usr/bin/qlmanage")
        .args(["-t", "-s", "128", "-o"])
        .arg(&work_dir)
        .arg(&canonical)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();

    let produced = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .map(|name| work_dir.join(format!("{name}.png")));

    let res = match (status, produced) {
        (Ok(st), Some(p)) if st.success() && p.is_file() => {
            fs::rename(&p, &target)
                .or_else(|_| fs::copy(&p, &target).map(|_| ()))
                .map_err(|e| format!("Failed caching rasterized SVG PNG: {e}"))?;
            Ok(target)
        }
        (Ok(st), _) => Err(format!("qlmanage failed with status {st}")),
        (Err(e), _) => Err(format!("Failed running /usr/bin/qlmanage: {e}")),
    };

    let _ = fs::remove_dir_all(&work_dir);
    res
}

/// Loads an `NSImage` for any validated local icon file (`.svg`, `.png`, `.jpg`, `.webp`,
/// `.icns`, `.pdf`, `.app`). Returns `None` if the path is invalid or missing.
#[allow(dead_code)]
pub fn load_local_icon_image(raw: &str) -> Option<Retained<NSImage>> {
    let path = validate_local_icon_path(raw).ok()?;
    if !path.exists() {
        return None;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    if ext == "app" {
        let ws = NSWorkspace::sharedWorkspace();
        let ns_path = NSString::from_str(&path.to_string_lossy());
        return Some(ws.iconForFile(&ns_path));
    }

    let load_path = if ext == "svg" {
        rasterize_svg_to_cache(&path, &icons_cache_dir()).ok()?
    } else {
        path
    };

    let ns_path = NSString::from_str(&load_path.to_string_lossy());
    NSImage::initWithContentsOfFile(NSImage::alloc(), &ns_path)
}

/// Best-effort native macOS `.app` icon lookup for well-known local AI agent clients.
#[allow(dead_code)]
pub fn default_client_app_icon(profile_name: &str) -> Option<Retained<NSImage>> {
    let home = std::env::var("HOME").unwrap_or_default();
    let candidates: Vec<PathBuf> = match profile_name.trim().to_ascii_lowercase().as_str() {
        "antigravity" | "agy" => vec![
            PathBuf::from("/Applications/Antigravity.app"),
            PathBuf::from(format!("{home}/Applications/Antigravity.app")),
        ],
        "claude-code" | "claude" => vec![
            PathBuf::from("/Applications/Claude.app"),
            PathBuf::from(format!("{home}/Applications/Claude.app")),
        ],
        "codex" => vec![
            PathBuf::from("/Applications/Codex.app"),
            PathBuf::from(format!("{home}/Applications/Codex.app")),
        ],
        "cursor" => vec![
            PathBuf::from("/Applications/Cursor.app"),
            PathBuf::from(format!("{home}/Applications/Cursor.app")),
        ],
        "agentmixer" => vec![
            PathBuf::from(format!("{home}/Applications/agentmixer.app")),
            PathBuf::from("/Applications/agentmixer.app"),
        ],
        "default" | "featherhub" => vec![PathBuf::from("/Applications/FeatherHub.app")],
        _ => Vec::new(),
    };

    let ws = NSWorkspace::sharedWorkspace();
    for app_path in candidates {
        if app_path.exists() {
            let ns_path = NSString::from_str(&app_path.to_string_lossy());
            return Some(ws.iconForFile(&ns_path));
        }
    }
    None
}

/// Loads the visual icon for an `AgentProfile` (Client): custom `icon_path` -> auto `.app` icon.
#[allow(dead_code)]
pub fn load_client_icon(profile: &AgentProfile) -> Option<Retained<NSImage>> {
    if let Some(ref p) = profile.icon_path {
        if let Some(img) = load_local_icon_image(p) {
            return Some(img);
        }
    }
    default_client_app_icon(&profile.name)
}

/// Loads the visual icon for a `JobDef` (Service/Job) when `icon_path` is configured.
#[allow(dead_code)]
pub fn load_job_icon(job: &JobDef) -> Option<Retained<NSImage>> {
    let raw = job.icon_path.as_deref()?;
    load_local_icon_image(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_local_icon_path_allows_local_images_and_rejects_remote_uris() {
        assert!(validate_local_icon_path("~/icons/github.svg").is_ok());
        assert!(validate_local_icon_path("/tmp/notion.png").is_ok());
        assert!(validate_local_icon_path("/Applications/Claude.app").is_ok());
        assert!(validate_local_icon_path("https://example.com/icon.png").is_err());
        assert!(validate_local_icon_path("http://127.0.0.1/a.svg").is_err());
        assert!(validate_local_icon_path("data:image/svg+xml;base64,abc").is_err());
        assert!(validate_local_icon_path("/tmp/script.sh").is_err());
        assert!(validate_local_icon_path("").is_err());
    }

    #[test]
    fn rasterize_svg_to_cache_produces_and_reuses_png() {
        let nanos = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "feather_hub_svg_cache_{}_{}",
            std::process::id(),
            nanos
        ));
        let cache = dir.join("cache");
        fs::create_dir_all(&dir).unwrap();
        let svg = dir.join("service.svg");
        fs::write(
            &svg,
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect width="64" height="64" rx="14" fill="#38bdf8"/></svg>"##,
        )
        .unwrap();

        let png1 = rasterize_svg_to_cache(&svg, &cache).expect("rasterize svg via qlmanage");
        assert!(png1.is_file());
        let bytes = fs::read(&png1).unwrap();
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

        // Second call returns the exact cached PNG path immediately
        let png2 = rasterize_svg_to_cache(&svg, &cache).expect("cache hit");
        assert_eq!(png1, png2);

        let _ = fs::remove_dir_all(&dir);
    }
}
