//! Zero-extra-crate bilingual (`EN` / `JA`) localization engine for Tachyon Suite.
//!
//! Provides:
//! - [`LanguagePref`] (`System` / `En` / `Ja`) and macOS `NSLocale::preferredLanguages()`
//!   detection without spawning external processes.
//! - Thread-safe active language state backed by a single atomic cell plus symlink-safe
//!   atomic `0600` persistence at `~/.config/tachyon/language.json`.
//! - [`define_messages!`] for compile-time-verified bilingual message dictionaries and
//!   [`tr`] / [`tr_lang`] helpers for inline bilingual copy.
//! - [`CommonMsg`] shared UI dictionary used across `TachyonHub`, `TachyonNotch`,
//!   `TachyonBar`, and `TachyonMixer`.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use objc2_foundation::{NSDistributedNotificationCenter, NSLocale, NSString};
use serde::{Deserialize, Serialize};

/// Distributed notification name posted when the suite language preference is saved.
pub const SUITE_LANGUAGE_CHANGED_NOTIF: &str = "dev.takyone.tachyon.languageChanged";

/// Maximum accepted byte size when reading `language.json`.
const MAX_LANGUAGE_CONFIG_BYTES: u64 = 16 * 1024;

/// Bit mask marking `ACTIVE_STATE` as explicitly initialized.
const STATE_INITIALIZED_BIT: u8 = 0b1000_0000;
/// Bit mask for the encoded [`LanguagePref`] (0 = System, 1 = En, 2 = Ja).
const STATE_PREF_MASK: u8 = 0b0000_0011;
/// Bit flag for [`ResolvedLang::Ja`] (0 = En, 1 = Ja).
const STATE_RESOLVED_JA_BIT: u8 = 0b0000_0100;

/// Packed atomic state: `0` means uninitialized; otherwise stores both the active
/// [`LanguagePref`] and [`ResolvedLang`] atomically without tearing.
static ACTIVE_STATE: AtomicU8 = AtomicU8::new(0);

/// Monotonic counter for unique sibling temp file names during atomic writes.
static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// User-selected language preference persisted across all Tachyon Suite apps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LanguagePref {
    /// Follow the macOS system preferred languages list.
    #[default]
    System,
    /// Force English UI copy.
    En,
    /// Force Japanese UI copy.
    Ja,
}

impl LanguagePref {
    /// Returns the canonical lowercase persistence/UI tag (`"system"`, `"en"`, `"ja"`).
    #[inline]
    pub const fn as_tag(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::En => "en",
            Self::Ja => "ja",
        }
    }

    /// Parses a language preference tag case-insensitively.
    ///
    /// Recognizes `"ja"`/`"jp"`/`"japanese"` as [`Self::Ja`], `"en"`/`"english"` as
    /// [`Self::En`], and falls back to [`Self::System`] for all other inputs.
    pub fn from_tag(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("ja")
            || trimmed.eq_ignore_ascii_case("jp")
            || trimmed.eq_ignore_ascii_case("japanese")
        {
            Self::Ja
        } else if trimmed.eq_ignore_ascii_case("en") || trimmed.eq_ignore_ascii_case("english") {
            Self::En
        } else {
            Self::System
        }
    }

    #[inline]
    const fn to_bits(self) -> u8 {
        match self {
            Self::System => 0,
            Self::En => 1,
            Self::Ja => 2,
        }
    }

    #[inline]
    const fn from_bits(bits: u8) -> Self {
        match bits & STATE_PREF_MASK {
            1 => Self::En,
            2 => Self::Ja,
            _ => Self::System,
        }
    }
}

/// Concrete resolved display language used to look up localized strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ResolvedLang {
    /// English.
    #[default]
    En,
    /// Japanese.
    Ja,
}

impl ResolvedLang {
    /// Returns the lowercase ISO 639-1 tag (`"en"` or `"ja"`).
    #[inline]
    pub const fn as_tag(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Ja => "ja",
        }
    }
}

#[inline]
const fn encode_state(pref: LanguagePref, resolved: ResolvedLang) -> u8 {
    let resolved_bit = match resolved {
        ResolvedLang::En => 0,
        ResolvedLang::Ja => STATE_RESOLVED_JA_BIT,
    };
    STATE_INITIALIZED_BIT | resolved_bit | pref.to_bits()
}

#[inline]
const fn decode_pref(state: u8) -> LanguagePref {
    if state == 0 {
        LanguagePref::System
    } else {
        LanguagePref::from_bits(state)
    }
}

#[inline]
const fn decode_resolved(state: u8) -> ResolvedLang {
    if (state & STATE_RESOLVED_JA_BIT) != 0 {
        ResolvedLang::Ja
    } else {
        ResolvedLang::En
    }
}

/// Inspects an ordered list of BCP-47 language tags and returns the first recognized
/// Tachyon Suite language (`Ja` or `En`), falling back to [`ResolvedLang::En`].
///
/// Primary language subtags are matched case-insensitively on `'-'`, `'_'`, or `'@'`
/// boundaries so `"ja"`, `"ja-JP"`, `"ja_JP"`, and `"ja-Latn"` resolve to
/// [`ResolvedLang::Ja`], while unrelated prefixes like `"jav"` are skipped.
pub fn resolve_from_tags(tags: &[String]) -> ResolvedLang {
    for tag in tags {
        let primary = tag
            .trim()
            .split(['-', '_', '@'])
            .next()
            .unwrap_or_default();
        if primary.eq_ignore_ascii_case("ja") {
            return ResolvedLang::Ja;
        }
        if primary.eq_ignore_ascii_case("en") {
            return ResolvedLang::En;
        }
    }
    ResolvedLang::En
}

/// Detects the current macOS system language directly via `NSLocale::preferredLanguages()`.
pub fn detect_system_language() -> ResolvedLang {
    let langs = NSLocale::preferredLanguages();
    let count = langs.count();
    let mut tags = Vec::with_capacity(count);
    for idx in 0..count {
        tags.push(langs.objectAtIndex(idx).to_string());
    }
    resolve_from_tags(&tags)
}

/// Resolves a [`LanguagePref`] into a concrete [`ResolvedLang`].
pub fn resolve_language(pref: LanguagePref) -> ResolvedLang {
    match pref {
        LanguagePref::System => detect_system_language(),
        LanguagePref::En => ResolvedLang::En,
        LanguagePref::Ja => ResolvedLang::Ja,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
struct LanguageConfigFile {
    #[serde(default)]
    language: LanguagePref,
}

/// Returns the shared suite language configuration path (`~/.config/tachyon/language.json`).
pub fn shared_language_config_path() -> PathBuf {
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".config").join("tachyon").join("language.json")
}

/// Loads [`LanguagePref`] from `path`, defaulting to [`LanguagePref::System`] when
/// missing, malformed, oversized, non-regular, or symlinked.
pub fn load_language_pref_from(path: &Path) -> LanguagePref {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && fs::symlink_metadata(parent).is_ok_and(|meta| meta.file_type().is_symlink())
    {
        return LanguagePref::System;
    }

    let Ok(meta) = fs::symlink_metadata(path) else {
        return LanguagePref::System;
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return LanguagePref::System;
    }
    if meta.len() > MAX_LANGUAGE_CONFIG_BYTES {
        return LanguagePref::System;
    }

    let Ok(bytes) = fs::read(path) else {
        return LanguagePref::System;
    };
    if let Ok(cfg) = serde_json::from_slice::<LanguageConfigFile>(&bytes) {
        return cfg.language;
    }
    if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes)
        && let Some(raw) = value.get("language").and_then(serde_json::Value::as_str)
    {
        return LanguagePref::from_tag(raw);
    }

    LanguagePref::System
}

fn is_protected_shared_dir(path: &Path) -> bool {
    if path == Path::new("/")
        || path == Path::new("/tmp")
        || path == Path::new("/private/tmp")
        || path == Path::new("/var/tmp")
        || path == Path::new("/private/var/tmp")
        || path == std::env::temp_dir()
    {
        return true;
    }
    std::env::var_os("HOME").is_some_and(|home| Path::new(&home) == path)
}

fn ensure_private_dir(dir: &Path) -> Result<(), String> {
    if dir.as_os_str().is_empty() {
        return Err("target directory path is empty".to_string());
    }

    let mut missing = Vec::new();
    let mut cursor = dir.to_path_buf();
    loop {
        match fs::symlink_metadata(&cursor) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(format!(
                        "refusing to use symlinked directory: {}",
                        cursor.display()
                    ));
                }
                if !meta.file_type().is_dir() {
                    return Err(format!(
                        "parent path is not a directory: {}",
                        cursor.display()
                    ));
                }
                break;
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                missing.push(cursor.clone());
                match cursor.parent() {
                    Some(parent) if !parent.as_os_str().is_empty() && parent != cursor => {
                        cursor = parent.to_path_buf();
                    }
                    _ => {
                        return Err(format!(
                            "cannot resolve parent directory for {}",
                            dir.display()
                        ));
                    }
                }
            }
            Err(err) => {
                return Err(format!(
                    "failed to inspect directory {}: {err}",
                    cursor.display()
                ));
            }
        }
    }

    let existed = missing.is_empty();
    for to_create in missing.into_iter().rev() {
        let mut builder = DirBuilder::new();
        builder.mode(0o700);
        match builder.create(&to_create) {
            Ok(()) => {
                fs::set_permissions(&to_create, fs::Permissions::from_mode(0o700)).map_err(
                    |err| {
                        format!(
                            "failed to set 0700 permissions on {}: {err}",
                            to_create.display()
                        )
                    },
                )?;
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                let meta = fs::symlink_metadata(&to_create).map_err(|meta_err| {
                    format!(
                        "failed to verify directory {}: {meta_err}",
                        to_create.display()
                    )
                })?;
                if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                    return Err(format!(
                        "refusing non-directory or symlink at {}",
                        to_create.display()
                    ));
                }
            }
            Err(err) => {
                return Err(format!(
                    "failed to create directory {}: {err}",
                    to_create.display()
                ));
            }
        }
    }

    if existed && !is_protected_shared_dir(dir) {
        let meta = fs::symlink_metadata(dir)
            .map_err(|err| format!("failed to inspect directory {}: {err}", dir.display()))?;
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            return Err(format!(
                "refusing to use symlinked or non-directory path: {}",
                dir.display()
            ));
        }
        if (meta.mode() & 0o777) != 0o700 {
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        }
    }

    Ok(())
}

fn verify_target_not_symlink(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "refusing to write through symlink: {}",
                    path.display()
                ));
            }
            if !meta.file_type().is_file() {
                return Err(format!(
                    "refusing to overwrite non-regular file: {}",
                    path.display()
                ));
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("failed to inspect {}: {err}", path.display())),
    }
}

/// Atomically persists `pref` to `path` as `{ "language": "system" | "en" | "ja" }`
/// with `0700` parent directory and `0600` file permissions, rejecting symlinks.
pub fn save_language_pref_to(path: &Path, pref: LanguagePref) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| format!("target path has no parent directory: {}", path.display()))?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .ok_or_else(|| format!("target path has invalid file name: {}", path.display()))?;

    ensure_private_dir(parent)?;
    verify_target_not_symlink(path)?;

    let mut payload = serde_json::to_string_pretty(&LanguageConfigFile { language: pref })
        .map_err(|err| format!("failed to serialize language config: {err}"))?;
    payload.push('\n');

    let pid = std::process::id();
    let mut created: Option<(PathBuf, fs::File)> = None;
    for _ in 0..32 {
        let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_path = parent.join(format!(".{file_name}.tmp.{pid}.{seq}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp_path)
        {
            Ok(file) => {
                created = Some((tmp_path, file));
                break;
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(format!(
                    "failed to create temp file {}: {err}",
                    tmp_path.display()
                ));
            }
        }
    }

    let (tmp_path, mut file) =
        created.ok_or_else(|| "failed to allocate unique temp file".to_string())?;

    let write_res = (|| -> Result<(), String> {
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|err| format!("failed to set 0600 mode on temp file: {err}"))?;
        file.write_all(payload.as_bytes())
            .map_err(|err| format!("failed to write temp file: {err}"))?;
        file.sync_all()
            .map_err(|err| format!("failed to flush temp file: {err}"))?;
        Ok(())
    })();

    drop(file);

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = verify_target_not_symlink(path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to replace {} atomically: {err}",
            path.display()
        ));
    }

    Ok(())
}

/// Broadcasts `SUITE_LANGUAGE_CHANGED_NOTIF` via `NSDistributedNotificationCenter`
/// so sibling Tachyon Suite apps can live-reload their active language.
pub fn broadcast_language_changed(pref: LanguagePref) {
    let center = NSDistributedNotificationCenter::defaultCenter();
    let name = NSString::from_str(SUITE_LANGUAGE_CHANGED_NOTIF);
    let tag = NSString::from_str(pref.as_tag());
    // SAFETY: `name` and `tag` are valid retained `NSString` references owned for
    // the duration of the synchronous Objective-C message send.
    unsafe {
        center.postNotificationName_object(&name, Some(&tag));
    }
}

/// Loads `~/.config/tachyon/language.json`, updates the active atomic language state,
/// and returns the resolved language.
pub fn init_from_disk() -> ResolvedLang {
    let pref = load_language_pref_from(&shared_language_config_path());
    set_current_pref(pref)
}

/// Returns the active [`LanguagePref`].
#[inline]
pub fn current_pref() -> LanguagePref {
    decode_pref(ACTIVE_STATE.load(Ordering::Acquire))
}

/// Returns the active [`ResolvedLang`].
///
/// If neither [`init_from_disk`] nor [`set_current_pref`] has been called yet, resolves
/// [`LanguagePref::System`] lazily on first call and caches the result atomically.
#[inline]
pub fn current_lang() -> ResolvedLang {
    let state = ACTIVE_STATE.load(Ordering::Acquire);
    if state != 0 {
        return decode_resolved(state);
    }

    let resolved = detect_system_language();
    let encoded = encode_state(LanguagePref::System, resolved);
    match ACTIVE_STATE.compare_exchange(0, encoded, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => resolved,
        Err(existing) => decode_resolved(existing),
    }
}

/// Updates the in-memory active language state and returns the resolved language.
pub fn set_current_pref(pref: LanguagePref) -> ResolvedLang {
    let resolved = resolve_language(pref);
    ACTIVE_STATE.store(encode_state(pref, resolved), Ordering::Release);
    resolved
}

/// Persists `pref` to `~/.config/tachyon/language.json`, updates in-memory atomic state,
/// broadcasts [`SUITE_LANGUAGE_CHANGED_NOTIF`], and returns the resolved language.
pub fn set_and_save_pref(pref: LanguagePref) -> Result<ResolvedLang, String> {
    save_language_pref_to(&shared_language_config_path(), pref)?;
    let resolved = set_current_pref(pref);
    broadcast_language_changed(pref);
    Ok(resolved)
}

/// Returns the English or Japanese string for an explicit [`ResolvedLang`].
#[inline]
pub const fn tr_lang(lang: ResolvedLang, en: &'static str, ja: &'static str) -> &'static str {
    match lang {
        ResolvedLang::En => en,
        ResolvedLang::Ja => ja,
    }
}

/// Inline bilingual helper returning the string for the currently active suite language.
#[inline]
pub fn tr(en: &'static str, ja: &'static str) -> &'static str {
    tr_lang(current_lang(), en, ja)
}

/// Declares a compile-time-verified bilingual message enum.
///
/// Every variant maps to an `(en, ja)` pair of `&'static str` literals (or consts) and
/// receives:
/// - `pub const ALL: &'static [Self]`
/// - `pub const fn text(self, lang: ResolvedLang) -> &'static str`
/// - `pub fn t(self) -> &'static str`
///
/// # Example
/// ```rust
/// tachyon_i18n::define_messages! {
///     pub enum BarMsg {
///         ShowHidden => ("Show Hidden Icons", "非表示アイコンを表示"),
///         HideNewByDefault => ("Hide New Icons by Default", "新規アイコンを自動で隠す"),
///     }
/// }
///
/// assert_eq!(
///     BarMsg::ShowHidden.text(tachyon_i18n::ResolvedLang::En),
///     "Show Hidden Icons"
/// );
/// assert_eq!(
///     BarMsg::ShowHidden.text(tachyon_i18n::ResolvedLang::Ja),
///     "非表示アイコンを表示"
/// );
/// ```
#[macro_export]
macro_rules! define_messages {
    (
        $(
            $(#[$enum_meta:meta])*
            $vis:vis enum $name:ident {
                $(
                    $(#[$variant_meta:meta])*
                    $variant:ident => ($en:expr, $ja:expr)
                ),* $(,)?
            }
        )+
    ) => {
        $(
            $(#[$enum_meta])*
            #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
            $vis enum $name {
                $(
                    $(#[$variant_meta])*
                    $variant,
                )*
            }

            #[allow(dead_code)]
            impl $name {
                /// All message variants declared in this dictionary.
                pub const ALL: &'static [Self] = &[$(Self::$variant),*];

                /// Returns the localized static string for an explicit resolved language.
                pub const fn text(self, lang: $crate::ResolvedLang) -> &'static str {
                    match self {
                        $(
                            Self::$variant => match lang {
                                $crate::ResolvedLang::En => $en,
                                $crate::ResolvedLang::Ja => $ja,
                            },
                        )*
                    }
                }

                /// Returns the localized static string for the currently active language.
                #[inline]
                pub fn t(self) -> &'static str {
                    self.text($crate::current_lang())
                }
            }
        )+
    };
}

define_messages! {
    /// Shared bilingual UI copy used across `TachyonHub`, `TachyonNotch`,
    /// `TachyonBar`, and `TachyonMixer`.
    pub enum CommonMsg {
        Settings => ("Settings", "設定"),
        Language => ("Language", "言語"),
        LanguageSystem => ("System", "システム"),
        LanguageEn => ("English", "English"),
        LanguageJa => ("日本語", "日本語"),
        Permissions => ("Permissions", "権限"),
        PermissionGranted => ("Granted", "許可済み"),
        PermissionNeeded => ("Needed", "許可が必要"),
        Accessibility => ("Accessibility", "アクセシビリティ"),
        ScreenRecording => ("Screen Recording", "画面収録"),
        Automation => ("Automation", "オートメーション"),
        OpenSystemSettings => ("Open System Settings", "システム設定を開く"),
        AboutTitle => ("About Tachyon Suite", "Tachyon Suite について"),
        SupportSponsor => ("Sponsor on GitHub", "GitHub で支援する"),
        OpenGitHub => ("Open GitHub", "GitHub を開く"),
        VibeCodingNote => (
            "Personal Mac utilities built with 100% vibe coding — local-first and open source.",
            "100% バイブコーディングで作っている個人用 Mac ユーティリティです。ローカル完結・オープンソースで公開しています。"
        ),
        Quit => ("Quit", "終了"),
        Save => ("Save", "保存"),
        Cancel => ("Cancel", "キャンセル"),
        Reset => ("Reset", "リセット"),
        Close => ("Close", "閉じる"),
        Enable => ("Enable", "有効にする"),
        Disable => ("Disable", "無効にする"),
        Refresh => ("Refresh", "更新"),
        CheckForUpdates => ("Check for Updates…", "アップデートを確認…"),
        UpdateAvailableTitle => ("Update Available", "新しいバージョンがあります"),
        UpToDateTitle => ("You're Up to Date", "最新バージョンです"),
        NoReleaseYetTitle => ("No Published Release Yet", "公開リリースはまだありません"),
        UpdateCheckFailedTitle => ("Update Check Failed", "アップデートの確認に失敗しました"),
        UpdateViaHomebrewBtn => ("Update via Homebrew", "Homebrew で更新"),
        OpenReleasePageBtn => ("Open Release Page", "リリースページを開く"),
        UpdateDoneTitle => ("Update Complete", "アップデートが完了しました"),
        UpdateFailedTitle => ("Update Failed", "アップデートに失敗しました"),
    }
}

/// Returns `(tag, localized_label)` tuples for the 3-way language picker UI
/// (`System`, `English`, `日本語`) using the currently active language.
pub fn language_picker_options() -> [(&'static str, &'static str); 3] {
    [
        (LanguagePref::System.as_tag(), CommonMsg::LanguageSystem.t()),
        (LanguagePref::En.as_tag(), CommonMsg::LanguageEn.t()),
        (LanguagePref::Ja.as_tag(), CommonMsg::LanguageJa.t()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::sync::Mutex;

    static STATE_TEST_LOCK: Mutex<()> = Mutex::new(());

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "tachyon-i18n-test-{label}-{}-{seq}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp test dir");
            Self { path }
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn language_pref_tag_roundtrip_and_aliases() {
        assert_eq!(LanguagePref::default(), LanguagePref::System);
        assert_eq!(LanguagePref::System.as_tag(), "system");
        assert_eq!(LanguagePref::En.as_tag(), "en");
        assert_eq!(LanguagePref::Ja.as_tag(), "ja");

        assert_eq!(
            serde_json::to_string(&LanguagePref::System).expect("serialize system"),
            "\"system\""
        );
        assert_eq!(
            serde_json::to_string(&LanguagePref::En).expect("serialize en"),
            "\"en\""
        );
        assert_eq!(
            serde_json::to_string(&LanguagePref::Ja).expect("serialize ja"),
            "\"ja\""
        );
        assert_eq!(
            serde_json::from_str::<LanguagePref>("\"ja\"").expect("deserialize ja"),
            LanguagePref::Ja
        );
        assert_eq!(
            serde_json::from_str::<LanguagePref>("\"en\"").expect("deserialize en"),
            LanguagePref::En
        );
        assert_eq!(
            serde_json::from_str::<LanguagePref>("\"system\"").expect("deserialize system"),
            LanguagePref::System
        );

        for raw in ["ja", "JA", " jp ", "Japanese", "JAPANESE"] {
            assert_eq!(LanguagePref::from_tag(raw), LanguagePref::Ja, "raw={raw}");
        }
        for raw in ["en", "EN", " english ", "English"] {
            assert_eq!(LanguagePref::from_tag(raw), LanguagePref::En, "raw={raw}");
        }
        for raw in ["system", "", "fr", "auto", "unknown"] {
            assert_eq!(
                LanguagePref::from_tag(raw),
                LanguagePref::System,
                "raw={raw}"
            );
        }
    }

    #[test]
    fn resolve_from_tags_respects_priority_and_bcp47_boundaries() {
        let tags = |items: &[&str]| items.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();

        assert_eq!(resolve_from_tags(&tags(&["ja-JP", "en-US"])), ResolvedLang::Ja);
        assert_eq!(resolve_from_tags(&tags(&["en-US", "ja-JP"])), ResolvedLang::En);
        assert_eq!(resolve_from_tags(&tags(&["fr-FR", "ja"])), ResolvedLang::Ja);
        assert_eq!(resolve_from_tags(&tags(&[])), ResolvedLang::En);

        // Additional BCP-47 / POSIX variants and boundary checks
        assert_eq!(resolve_from_tags(&tags(&["ja_JP"])), ResolvedLang::Ja);
        assert_eq!(resolve_from_tags(&tags(&["ja-Latn"])), ResolvedLang::Ja);
        assert_eq!(resolve_from_tags(&tags(&["JA-jp"])), ResolvedLang::Ja);
        assert_eq!(
            resolve_from_tags(&tags(&["ja@calendar=japanese"])),
            ResolvedLang::Ja
        );
        assert_eq!(
            resolve_from_tags(&tags(&["jav-ID", "en-GB"])),
            ResolvedLang::En
        );
        assert_eq!(
            resolve_from_tags(&tags(&["de-DE", "ko-KR"])),
            ResolvedLang::En
        );
    }

    #[test]
    fn detect_system_language_runs_in_process() {
        let detected = detect_system_language();
        assert!(matches!(detected, ResolvedLang::En | ResolvedLang::Ja));
        assert_eq!(resolve_language(LanguagePref::En), ResolvedLang::En);
        assert_eq!(resolve_language(LanguagePref::Ja), ResolvedLang::Ja);
        assert_eq!(resolve_language(LanguagePref::System), detected);
    }

    #[test]
    fn define_messages_macro_generates_bilingual_strings_and_tracks_active_pref() {
        mod isolated {
            crate::define_messages! {
                pub enum BarMsg {
                    ShowHidden => ("Show Hidden Icons", "非表示アイコンを表示"),
                    HideNewByDefault => ("Hide New Icons by Default", "新規アイコンを自動で隠す"),
                }
            }
        }

        assert_eq!(isolated::BarMsg::ALL.len(), 2);
        assert_eq!(
            isolated::BarMsg::ShowHidden.text(ResolvedLang::En),
            "Show Hidden Icons"
        );
        assert_eq!(
            isolated::BarMsg::ShowHidden.text(ResolvedLang::Ja),
            "非表示アイコンを表示"
        );
        assert_eq!(
            isolated::BarMsg::HideNewByDefault.text(ResolvedLang::En),
            "Hide New Icons by Default"
        );
        assert_eq!(
            isolated::BarMsg::HideNewByDefault.text(ResolvedLang::Ja),
            "新規アイコンを自動で隠す"
        );

        let _guard = STATE_TEST_LOCK.lock().expect("acquire state test lock");
        let prev = current_pref();

        assert_eq!(set_current_pref(LanguagePref::En), ResolvedLang::En);
        assert_eq!(current_pref(), LanguagePref::En);
        assert_eq!(current_lang(), ResolvedLang::En);
        assert_eq!(isolated::BarMsg::ShowHidden.t(), "Show Hidden Icons");
        assert_eq!(tr("Hello", "こんにちは"), "Hello");

        assert_eq!(set_current_pref(LanguagePref::Ja), ResolvedLang::Ja);
        assert_eq!(current_pref(), LanguagePref::Ja);
        assert_eq!(current_lang(), ResolvedLang::Ja);
        assert_eq!(isolated::BarMsg::ShowHidden.t(), "非表示アイコンを表示");
        assert_eq!(tr("Hello", "こんにちは"), "こんにちは");

        let _ = set_current_pref(prev);
    }

    #[test]
    fn save_and_load_roundtrip_enforces_0600_and_0700_modes() {
        let dir = TempDirGuard::new("roundtrip");
        let nested_dir = dir.path.join("nested").join("tachyon");
        let config_path = nested_dir.join("language.json");

        // Missing file defaults cleanly to System.
        assert_eq!(load_language_pref_from(&config_path), LanguagePref::System);

        for pref in [LanguagePref::Ja, LanguagePref::En, LanguagePref::System] {
            save_language_pref_to(&config_path, pref).expect("save language pref");

            let dir_mode = fs::symlink_metadata(&nested_dir)
                .expect("stat nested dir")
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700, "parent directory must be 0700");

            let file_mode = fs::symlink_metadata(&config_path)
                .expect("stat config file")
                .mode()
                & 0o777;
            assert_eq!(file_mode, 0o600, "language.json must be 0600");

            let raw = fs::read_to_string(&config_path).expect("read json");
            let parsed: serde_json::Value =
                serde_json::from_str(&raw).expect("valid json payload");
            assert_eq!(parsed["language"].as_str(), Some(pref.as_tag()));

            assert_eq!(load_language_pref_from(&config_path), pref);
        }
    }

    #[test]
    fn save_and_load_reject_symlinks() {
        let dir = TempDirGuard::new("symlinks");
        let real_target = dir.path.join("real.json");
        fs::write(&real_target, r#"{"language":"ja"}"#).expect("write real target");

        // 1. Direct file symlink must be rejected on both write and read.
        let file_link = dir.path.join("linked_language.json");
        symlink(&real_target, &file_link).expect("create file symlink");
        assert!(
            save_language_pref_to(&file_link, LanguagePref::En).is_err(),
            "save must reject file symlink"
        );
        assert_eq!(
            load_language_pref_from(&file_link),
            LanguagePref::System,
            "load must ignore file symlink"
        );

        // 2. Dangling symlink must also be rejected on write.
        let dangling_link = dir.path.join("dangling.json");
        symlink(dir.path.join("does_not_exist.json"), &dangling_link)
            .expect("create dangling symlink");
        assert!(
            save_language_pref_to(&dangling_link, LanguagePref::Ja).is_err(),
            "save must reject dangling symlink"
        );

        // 3. Symlinked parent directory must be rejected on write and read.
        let real_dir = dir.path.join("real_dir");
        fs::create_dir(&real_dir).expect("create real dir");
        fs::write(real_dir.join("language.json"), r#"{"language":"ja"}"#)
            .expect("write inside real dir");
        let link_dir = dir.path.join("link_dir");
        symlink(&real_dir, &link_dir).expect("create dir symlink");
        let via_link_dir = link_dir.join("language.json");
        assert!(
            save_language_pref_to(&via_link_dir, LanguagePref::En).is_err(),
            "save must reject symlinked parent dir"
        );
        assert_eq!(
            load_language_pref_from(&via_link_dir),
            LanguagePref::System,
            "load must ignore file inside symlinked parent dir"
        );

        // 4. Nested path under a symlinked directory must also be rejected.
        let nested_under_link = link_dir.join("sub").join("language.json");
        assert!(
            save_language_pref_to(&nested_under_link, LanguagePref::En).is_err(),
            "save must reject path beneath symlinked ancestor"
        );
    }

    #[test]
    fn common_msg_all_variants_non_empty_in_en_and_ja() {
        assert_eq!(CommonMsg::ALL.len(), 33);
        for &msg in CommonMsg::ALL {
            let en = msg.text(ResolvedLang::En);
            let ja = msg.text(ResolvedLang::Ja);
            assert!(!en.trim().is_empty(), "{msg:?} EN text must be non-empty");
            assert!(!ja.trim().is_empty(), "{msg:?} JA text must be non-empty");
        }
    }

    #[test]
    fn shared_config_path_ends_with_canonical_suffix() {
        let path = shared_language_config_path();
        assert!(path.ends_with(Path::new(".config").join("tachyon").join("language.json")));
    }

    #[test]
    fn language_picker_options_match_active_language() {
        let _guard = STATE_TEST_LOCK.lock().expect("acquire state test lock");
        let prev = current_pref();

        set_current_pref(LanguagePref::En);
        assert_eq!(
            language_picker_options(),
            [
                ("system", "System"),
                ("en", "English"),
                ("ja", "日本語"),
            ]
        );

        set_current_pref(LanguagePref::Ja);
        assert_eq!(
            language_picker_options(),
            [
                ("system", "システム"),
                ("en", "English"),
                ("ja", "日本語"),
            ]
        );

        let _ = set_current_pref(prev);
    }

    #[test]
    fn load_handles_malformed_case_insensitive_oversized_and_directory_inputs() {
        let dir = TempDirGuard::new("edge-load");

        // Directory instead of regular file -> System default.
        assert_eq!(load_language_pref_from(&dir.path), LanguagePref::System);

        // Malformed JSON -> System default.
        let malformed = dir.path.join("bad.json");
        fs::write(&malformed, "{not valid json").expect("write malformed");
        assert_eq!(load_language_pref_from(&malformed), LanguagePref::System);

        // Hand-edited uppercase alias -> still parsed cleanly via fallback.
        let uppercase = dir.path.join("upper.json");
        fs::write(&uppercase, r#"{"language":"Japanese"}"#).expect("write uppercase");
        assert_eq!(load_language_pref_from(&uppercase), LanguagePref::Ja);

        // Oversized file -> ignored safely.
        let huge = dir.path.join("huge.json");
        let mut payload = String::from(r#"{"language":"ja","pad":""#);
        payload.push_str(&"x".repeat((MAX_LANGUAGE_CONFIG_BYTES as usize) + 64));
        payload.push_str("\"}");
        fs::write(&huge, payload).expect("write huge");
        assert_eq!(load_language_pref_from(&huge), LanguagePref::System);
    }

    #[test]
    fn tr_lang_works_in_const_context() {
        const EN_STR: &str = tr_lang(ResolvedLang::En, "Open", "開く");
        const JA_STR: &str = tr_lang(ResolvedLang::Ja, "Open", "開く");
        assert_eq!(EN_STR, "Open");
        assert_eq!(JA_STR, "開く");
        assert_eq!(ResolvedLang::En.as_tag(), "en");
        assert_eq!(ResolvedLang::Ja.as_tag(), "ja");
    }
}
