//! Shared offline local icon validator and AppKit `NSImage` loader.
//!
//! Strictly local-file only (zero remote fetches):
//! - Rejects remote or unsafe URI schemes (`http://`, `https://`, `file://`,
//!   `data:`, `javascript:`, `ftp://`).
//! - Expands leading `~` against `$HOME`.
//! - Verifies that the target exists on disk as a local regular file with an
//!   allowed image extension (`png`, `jpg`, `jpeg`, `webp`, `icns`, `svg`,
//!   `tiff`, `bmp`, `gif`).
//! - Loads raster files directly via `NSImage` and rasterizes `.svg` files
//!   offline via macOS `/usr/bin/qlmanage -t -s <px>` into `cache_dir`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::UNIX_EPOCH;

use objc2::rc::Retained;
use objc2::AnyThread;
use objc2_app_kit::NSImage;
use objc2_foundation::NSString;

/// Local image extensions permitted by [`validate_local_icon_path`].
pub const ALLOWED_ICON_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "icns", "svg", "tiff", "bmp", "gif",
];

const BLOCKED_SCHEMES: &[&str] = &[
    "http://",
    "https://",
    "file://",
    "data:",
    "javascript:",
    "ftp://",
];

/// Expands a leading `~` or `~/` path segment using `$HOME`.
pub fn expand_tilde(raw: &str) -> PathBuf {
    if raw == "~"
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home);
    } else if let Some(rest) = raw.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(raw)
}

/// Validates that `raw` refers to an existing local regular image file.
///
/// Rejects empty strings, control characters, remote/unsafe schemes
/// (`http://`, `https://`, `file://`, `data:`, `javascript:`, `ftp://`),
/// unsupported extensions, missing paths, and non-regular files (such as
/// directories).
pub fn validate_local_icon_path(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Icon path must not be empty".to_string());
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err("Icon path contains forbidden control characters".to_string());
    }

    let lower = trimmed.to_ascii_lowercase();
    for blocked in BLOCKED_SCHEMES {
        if lower.starts_with(blocked) {
            return Err(format!(
                "Remote or unsafe URI scheme '{blocked}' is not allowed; choose a local image file"
            ));
        }
    }
    if lower.contains("://") {
        return Err("URI schemes are not allowed; choose a local image file".to_string());
    }

    let expanded = expand_tilde(trimmed);
    let ext = expanded
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    if !ALLOWED_ICON_EXTENSIONS.contains(&ext.as_str()) {
        return Err(format!(
            "Unsupported icon extension '.{ext}' (allowed: png, jpg, jpeg, webp, icns, svg, tiff, bmp, gif)"
        ));
    }

    let meta = fs::metadata(&expanded)
        .map_err(|e| format!("Icon file does not exist or is unreadable ({}): {e}", expanded.display()))?;
    if !meta.is_file() {
        return Err(format!(
            "Icon path is not a local regular file: {}",
            expanded.display()
        ));
    }

    Ok(expanded)
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Rasterizes a local `.svg` file offline into a cached PNG using macOS
/// `/usr/bin/qlmanage -t -s <px>`.
///
/// The cache key incorporates canonical path, byte length, mtime, and `target_px`
/// so repeated loads reuse the cached PNG without re-invoking Quick Look.
pub fn rasterize_svg_to_cache(
    svg_path: &Path,
    cache_dir: &Path,
    target_px: u32,
) -> Result<PathBuf, String> {
    let px = target_px.clamp(16, 1024);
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
    let key = format!("{}|{}|{}|{}", canonical.to_string_lossy(), meta.len(), mtime, px);
    let hash = fnv1a_64(key.as_bytes());
    let target = cache_dir.join(format!("svg_{px}_{hash:016x}.png"));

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

    let size_arg = px.to_string();
    let status = Command::new("/usr/bin/qlmanage")
        .args(["-t", "-s", &size_arg, "-o"])
        .arg(&work_dir)
        .arg(&canonical)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    let produced = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .map(|name| work_dir.join(format!("{name}.png")));

    let result = match (status, produced) {
        (Ok(st), Some(p)) if st.success() && p.is_file() => {
            fs::rename(&p, &target)
                .or_else(|_| fs::copy(&p, &target).map(|_| ()))
                .map_err(|e| format!("Failed caching rasterized SVG PNG: {e}"))?;
            Ok(target)
        }
        (Ok(st), _) => Err(format!("qlmanage exited with status {st}")),
        (Err(e), _) => Err(format!("Failed running /usr/bin/qlmanage: {e}")),
    };

    let _ = fs::remove_dir_all(&work_dir);
    result
}

/// Loads a validated local image file as an AppKit `NSImage`.
///
/// Raster formats load directly from disk; `.svg` files are rasterized offline
/// via `/usr/bin/qlmanage -t -s <target_px>` into `cache_dir`.
pub fn load_local_icon_image(
    path: &Path,
    cache_dir: &Path,
    target_px: u32,
) -> Option<Retained<NSImage>> {
    let raw = path.to_str()?;
    let validated = validate_local_icon_path(raw).ok()?;
    let ext = validated
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let load_path = if ext == "svg" {
        rasterize_svg_to_cache(&validated, cache_dir, target_px).ok()?
    } else {
        validated
    };

    let ns_path = NSString::from_str(&load_path.to_string_lossy());
    NSImage::initWithContentsOfFile(NSImage::alloc(), &ns_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("{prefix}_{}_{}", std::process::id(), nanos));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn validate_local_icon_path_rejects_remote_and_unsafe_schemes() {
        let blocked = [
            "https://example.com/icon.png",
            "HTTPS://EXAMPLE.COM/icon.svg",
            "http://127.0.0.1/icon.png",
            "file:///tmp/icon.png",
            "data:image/png;base64,iVBORw0KGgo=",
            "javascript:alert(1)",
            "ftp://files.example.com/icon.png",
            "",
            "   ",
            "/tmp/icon\n.png",
        ];
        for candidate in blocked {
            assert!(
                validate_local_icon_path(candidate).is_err(),
                "expected rejection for '{candidate}'"
            );
        }
    }

    #[test]
    fn validate_local_icon_path_rejects_unsupported_extensions_and_directories() {
        let dir = unique_temp_dir("tachyon_ui_icon_reject");

        let sh_file = dir.join("script.sh");
        fs::write(&sh_file, "#!/bin/sh\n").unwrap();
        assert!(validate_local_icon_path(sh_file.to_str().unwrap()).is_err());

        let html_file = dir.join("page.html");
        fs::write(&html_file, "<html></html>").unwrap();
        assert!(validate_local_icon_path(html_file.to_str().unwrap()).is_err());

        let no_ext = dir.join("plainicon");
        fs::write(&no_ext, "bytes").unwrap();
        assert!(validate_local_icon_path(no_ext.to_str().unwrap()).is_err());

        // Directory masquerading with `.png` suffix must be rejected
        let fake_png_dir = dir.join("folder.png");
        fs::create_dir_all(&fake_png_dir).unwrap();
        assert!(validate_local_icon_path(fake_png_dir.to_str().unwrap()).is_err());

        // Non-existent `.png` file must be rejected
        let missing = dir.join("missing.png");
        assert!(validate_local_icon_path(missing.to_str().unwrap()).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_local_icon_path_accepts_existing_local_png_and_svg_temp_files() {
        let dir = unique_temp_dir("tachyon_ui_icon_accept");

        let png_path = dir.join("badge.png");
        fs::write(&png_path, b"\x89PNG\r\n\x1a\n").unwrap();
        let validated_png =
            validate_local_icon_path(png_path.to_str().unwrap()).expect("accept local .png");
        assert_eq!(validated_png, png_path);

        let svg_path = dir.join("glyph.SVG");
        fs::write(
            &svg_path,
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><circle cx="16" cy="16" r="14" fill="#38bdf8"/></svg>"##,
        )
        .unwrap();
        let validated_svg =
            validate_local_icon_path(svg_path.to_str().unwrap()).expect("accept local .svg");
        assert_eq!(validated_svg, svg_path);

        for ext in ALLOWED_ICON_EXTENSIONS {
            let p = dir.join(format!("sample.{ext}"));
            fs::write(&p, b"data").unwrap();
            assert!(
                validate_local_icon_path(p.to_str().unwrap()).is_ok(),
                "expected acceptance for .{ext}"
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn expand_tilde_resolves_home_prefix() {
        if let Some(home) = std::env::var_os("HOME") {
            let home_pb = PathBuf::from(home);
            assert_eq!(expand_tilde("~"), home_pb);
            assert_eq!(expand_tilde("~/icons/logo.png"), home_pb.join("icons/logo.png"));
        }
        assert_eq!(expand_tilde("/tmp/logo.png"), PathBuf::from("/tmp/logo.png"));
    }

    #[test]
    fn rasterize_svg_to_cache_renders_and_reuses_cached_png() {
        let dir = unique_temp_dir("tachyon_ui_svg_cache");
        let cache = dir.join("cache");
        let svg_path = dir.join("service.svg");
        fs::write(
            &svg_path,
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect width="64" height="64" rx="14" fill="#38bdf8"/></svg>"##,
        )
        .unwrap();

        let png1 = rasterize_svg_to_cache(&svg_path, &cache, 64).expect("rasterize svg offline");
        assert!(png1.is_file());
        let bytes = fs::read(&png1).unwrap();
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

        let png2 = rasterize_svg_to_cache(&svg_path, &cache, 64).expect("cache hit");
        assert_eq!(png1, png2);

        let _ = fs::remove_dir_all(&dir);
    }
}
