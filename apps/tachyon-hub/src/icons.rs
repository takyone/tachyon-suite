//! Offline local icon loader for TachyonHub Services (Jobs) and Clients (Agent Profiles).
//!
//! Strictly local-file only (zero remote URL fetches, zero external network):
//! - Delegates shared raster/SVG validation, offline `/usr/bin/qlmanage` rasterization, and
//!   AppKit `NSImage` loading to `tachyon-ui::icons`.
//! - Also resolves macOS `.app` bundle icons via `NSWorkspace::iconForFile` and native `.pdf`/`.heic`
//!   files directly via `NSImage`.
//! - Caches rasterized `.svg` thumbnails under `~/.config/tachyon-hub/icons_cache/`.

use std::path::{Path, PathBuf};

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
/// and unsupported extensions). Uses `tachyon_ui::icons::validate_local_icon_path` for
/// existing standard raster/SVG files while also permitting syntax-only validation of
/// configured paths and macOS `.app` / `.pdf` / `.heic` / `.tif` assets.
pub fn validate_local_icon_path(raw: &str) -> Result<PathBuf, String> {
    if let Ok(validated) = tachyon_ui::icons::validate_local_icon_path(raw) {
        return Ok(validated);
    }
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

/// Rasterizes a local `.svg` file into a cached 128px PNG via `tachyon_ui::icons::rasterize_svg_to_cache`
/// (100% offline via `/usr/bin/qlmanage`, zero external network).
#[allow(dead_code)]
pub fn rasterize_svg_to_cache(svg_path: &Path, cache_dir: &Path) -> Result<PathBuf, String> {
    tachyon_ui::icons::rasterize_svg_to_cache(svg_path, cache_dir, 128)
}

/// Loads an `NSImage` for any validated local icon file (`.svg`, `.png`, `.jpg`, `.webp`,
/// `.icns`, `.pdf`, `.app`). Returns `None` if the path is invalid or missing.
#[allow(dead_code)]
pub fn load_local_icon_image(raw: &str) -> Option<Retained<NSImage>> {
    if let Ok(validated) = tachyon_ui::icons::validate_local_icon_path(raw) {
        return tachyon_ui::icons::load_local_icon_image(&validated, &icons_cache_dir(), 128);
    }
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

    let ns_path = NSString::from_str(&path.to_string_lossy());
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
        "default" | "tachyonhub" | "featherhub" => vec![
            PathBuf::from("/Applications/TachyonHub.app"),
            PathBuf::from(format!("{home}/Applications/TachyonHub.app")),
            PathBuf::from("/Applications/FeatherHub.app"),
        ],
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
        use std::fs;
        use std::time::UNIX_EPOCH;

        let nanos = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "tachyon_hub_svg_cache_{}_{}",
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
