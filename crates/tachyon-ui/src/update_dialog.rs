//! Native AppKit (`NSAlert`) opt-in update-check dialog shared by all four
//! Tachyon Suite applications (`TachyonHub`, `TachyonNotch`, `TachyonBar`,
//! `TachyonMixer`).
//!
//! Runs the bounded GitHub Releases check strictly on a background worker thread
//! ONLY after an explicit user menu/button click, then displays the result on the
//! main thread via a one-shot `NSTimer` polling an atomic slot.

use std::sync::{Arc, Mutex};
use std::thread;

use block2::RcBlock;
use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn, NSAlertSecondButtonReturn, NSAlertStyle, NSApplication};
use objc2_foundation::{MainThreadMarker, NSString, NSTimer};
use tachyon_core::paths::TachyonApp;
use tachyon_core::updater::{
    InstallMethod, UpdateChannel, UpdateCheckResult, UpdateStatus, check_for_update_explicit,
    open_validated_release_page, run_homebrew_upgrade,
};
use tachyon_i18n::{CommonMsg, ResolvedLang, current_lang};

/// Triggers an explicit, user-initiated update check on a background thread and
/// presents a native `NSAlert` on the main thread when complete.
pub fn present_update_check_dialog(
    mtm: MainThreadMarker,
    app: TachyonApp,
    current_version: &'static str,
) {
    let slot: Arc<Mutex<Option<Result<UpdateCheckResult, String>>>> = Arc::new(Mutex::new(None));
    let worker_slot = Arc::clone(&slot);

    thread::spawn(move || {
        // GUI update checks default strictly to the Stable channel so normal users never see betas accidentally.
        let outcome =
            check_for_update_explicit(app, current_version, UpdateChannel::Stable, true);
        if let Ok(mut guard) = worker_slot.lock() {
            *guard = Some(outcome);
        }
    });

    let block = RcBlock::new(move |timer: std::ptr::NonNull<NSTimer>| {
        let ready = slot.lock().ok().and_then(|mut g| g.take());
        let Some(outcome) = ready else {
            return;
        };
        // SAFETY: `timer` is the firing main-runloop `NSTimer`.
        unsafe {
            timer.as_ref().invalidate();
        }
        if let Some(mtm) = MainThreadMarker::new() {
            show_update_outcome_alert(mtm, app, outcome);
        }
    });

    // SAFETY: Scheduled on the current main RunLoop with repeats=true; invalidated as soon as
    // the bounded background check completes.
    let _timer = unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.08, true, &block) };
    let _ = mtm;
}

fn show_update_outcome_alert(
    mtm: MainThreadMarker,
    app: TachyonApp,
    outcome: Result<UpdateCheckResult, String>,
) {
    let lang = current_lang();
    let ns_app = NSApplication::sharedApplication(mtm);
    #[allow(deprecated)]
    ns_app.activateIgnoringOtherApps(true);

    let alert = NSAlert::new(mtm);
    match outcome {
        Ok(res) => match res.status {
            UpdateStatus::UpdateAvailable => {
                let cur = res.current_version.as_deref().unwrap_or("?");
                let latest = res.latest_version.as_deref().unwrap_or("?");
                let title = format!("{} — {}", app.display_name(), CommonMsg::UpdateAvailableTitle.text(lang));
                let mut body = match lang {
                    ResolvedLang::En => format!(
                        "Current: v{}\nLatest: v{}\nInstall method: {}\n\nUpgrade command:\n{}",
                        cur,
                        latest,
                        res.install_method.label_en(),
                        res.upgrade_command
                    ),
                    ResolvedLang::Ja => format!(
                        "現在のバージョン: v{}\n最新バージョン: v{}\n導入方式: {}\n\n更新コマンド:\n{}",
                        cur,
                        latest,
                        res.install_method.label_ja(),
                        res.upgrade_command
                    ),
                };
                if let Some(notes) = res.notes_summary.as_deref() {
                    body.push_str("\n\n");
                    body.push_str(notes);
                }

                alert.setAlertStyle(NSAlertStyle::Informational);
                alert.setMessageText(&NSString::from_str(&title));
                alert.setInformativeText(&NSString::from_str(&body));

                let is_brew = matches!(res.install_method, InstallMethod::HomebrewCask { .. });
                if is_brew {
                    alert.addButtonWithTitle(&NSString::from_str(
                        CommonMsg::UpdateViaHomebrewBtn.text(lang),
                    ));
                    alert.addButtonWithTitle(&NSString::from_str(
                        CommonMsg::OpenReleasePageBtn.text(lang),
                    ));
                    alert.addButtonWithTitle(&NSString::from_str(CommonMsg::Close.text(lang)));
                } else {
                    alert.addButtonWithTitle(&NSString::from_str(
                        CommonMsg::OpenReleasePageBtn.text(lang),
                    ));
                    alert.addButtonWithTitle(&NSString::from_str(CommonMsg::Close.text(lang)));
                }

                let resp = alert.runModal();
                if is_brew && resp == NSAlertFirstButtonReturn {
                    trigger_homebrew_upgrade_dialog(mtm, app);
                } else if (is_brew && resp == NSAlertSecondButtonReturn)
                    || (!is_brew && resp == NSAlertFirstButtonReturn)
                {
                    let _ = open_validated_release_page(&res.release_url);
                }
            }
            UpdateStatus::UpToDate => {
                let title = format!("{} — {}", app.display_name(), CommonMsg::UpToDateTitle.text(lang));
                let cur = res.current_version.as_deref().unwrap_or("?");
                let latest = res.latest_version.as_deref().unwrap_or(cur);
                let body = match lang {
                    ResolvedLang::En => format!(
                        "{} v{} is up to date (latest release: v{}).\nInstall method: {}",
                        app.display_name(),
                        cur,
                        latest,
                        res.install_method.label_en(),
                    ),
                    ResolvedLang::Ja => format!(
                        "{} v{} は最新です（最新リリース: v{}）。\n導入方式: {}",
                        app.display_name(),
                        cur,
                        latest,
                        res.install_method.label_ja(),
                    ),
                };
                alert.setAlertStyle(NSAlertStyle::Informational);
                alert.setMessageText(&NSString::from_str(&title));
                alert.setInformativeText(&NSString::from_str(&body));
                alert.addButtonWithTitle(&NSString::from_str(CommonMsg::Close.text(lang)));
                alert.addButtonWithTitle(&NSString::from_str(
                    CommonMsg::OpenReleasePageBtn.text(lang),
                ));
                let resp = alert.runModal();
                if resp == NSAlertSecondButtonReturn {
                    let _ = open_validated_release_page(&res.release_url);
                }
            }
            UpdateStatus::NoReleasePublished => {
                let title = format!(
                    "{} — {}",
                    app.display_name(),
                    CommonMsg::NoReleaseYetTitle.text(lang)
                );
                let cur = res.current_version.as_deref().unwrap_or("?");
                let body = match lang {
                    ResolvedLang::En => format!(
                        "You are running {} v{} ({}).\nNo tagged GitHub Release has been published yet.",
                        app.display_name(),
                        cur,
                        res.install_method.label_en(),
                    ),
                    ResolvedLang::Ja => format!(
                        "現在は {} v{}（{}）を実行しています。\nGitHub Releases にはまだ公開リリースがありません。",
                        app.display_name(),
                        cur,
                        res.install_method.label_ja(),
                    ),
                };
                alert.setAlertStyle(NSAlertStyle::Informational);
                alert.setMessageText(&NSString::from_str(&title));
                alert.setInformativeText(&NSString::from_str(&body));
                alert.addButtonWithTitle(&NSString::from_str(CommonMsg::Close.text(lang)));
                alert.addButtonWithTitle(&NSString::from_str(
                    CommonMsg::OpenReleasePageBtn.text(lang),
                ));
                let resp = alert.runModal();
                if resp == NSAlertSecondButtonReturn {
                    let _ = open_validated_release_page(&res.release_url);
                }
            }
            UpdateStatus::NotInstalled => {
                let title = format!(
                    "{} — {}",
                    app.display_name(),
                    CommonMsg::NoReleaseYetTitle.text(lang)
                );
                let latest = res.latest_version.as_deref().unwrap_or("?");
                let body = match lang {
                    ResolvedLang::En => format!(
                        "{} is not installed in /Applications (latest release: v{}).\nInstall command:\n{}",
                        app.display_name(),
                        latest,
                        res.upgrade_command,
                    ),
                    ResolvedLang::Ja => format!(
                        "{} は /Applications に見つかりません（最新リリース: v{}）。\nインストールコマンド:\n{}",
                        app.display_name(),
                        latest,
                        res.upgrade_command,
                    ),
                };
                alert.setAlertStyle(NSAlertStyle::Informational);
                alert.setMessageText(&NSString::from_str(&title));
                alert.setInformativeText(&NSString::from_str(&body));
                alert.addButtonWithTitle(&NSString::from_str(CommonMsg::Close.text(lang)));
                alert.addButtonWithTitle(&NSString::from_str(
                    CommonMsg::OpenReleasePageBtn.text(lang),
                ));
                let resp = alert.runModal();
                if resp == NSAlertSecondButtonReturn {
                    let _ = open_validated_release_page(&res.release_url);
                }
            }
        },
        Err(err) => {
            let title = format!(
                "{} — {}",
                app.display_name(),
                CommonMsg::UpdateCheckFailedTitle.text(lang)
            );
            alert.setAlertStyle(NSAlertStyle::Warning);
            alert.setMessageText(&NSString::from_str(&title));
            alert.setInformativeText(&NSString::from_str(&err));
            alert.addButtonWithTitle(&NSString::from_str(CommonMsg::Close.text(lang)));
            let _ = alert.runModal();
        }
    }
}

fn trigger_homebrew_upgrade_dialog(mtm: MainThreadMarker, app: TachyonApp) {
    let slot: Arc<Mutex<Option<Result<String, String>>>> = Arc::new(Mutex::new(None));
    let worker_slot = Arc::clone(&slot);
    thread::spawn(move || {
        let res = run_homebrew_upgrade(&[app], UpdateChannel::Stable);
        if let Ok(mut guard) = worker_slot.lock() {
            *guard = Some(res);
        }
    });

    let block = RcBlock::new(move |timer: std::ptr::NonNull<NSTimer>| {
        let ready = slot.lock().ok().and_then(|mut g| g.take());
        let Some(outcome) = ready else {
            return;
        };
        unsafe {
            timer.as_ref().invalidate();
        }
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let lang = current_lang();
        let alert = NSAlert::new(mtm);
        match outcome {
            Ok(msg) => {
                let title = format!(
                    "{} — {}",
                    app.display_name(),
                    CommonMsg::UpdateDoneTitle.text(lang)
                );
                let body = match lang {
                    ResolvedLang::En => format!("{msg}\n\nRestart {} to use the new version.", app.display_name()),
                    ResolvedLang::Ja => format!("{msg}\n\n新しいバージョンを反映するため {} を再起動してください。", app.display_name()),
                };
                alert.setAlertStyle(NSAlertStyle::Informational);
                alert.setMessageText(&NSString::from_str(&title));
                alert.setInformativeText(&NSString::from_str(&body));
            }
            Err(err) => {
                let title = format!(
                    "{} — {}",
                    app.display_name(),
                    CommonMsg::UpdateFailedTitle.text(lang)
                );
                alert.setAlertStyle(NSAlertStyle::Warning);
                alert.setMessageText(&NSString::from_str(&title));
                alert.setInformativeText(&NSString::from_str(&err));
            }
        }
        alert.addButtonWithTitle(&NSString::from_str(CommonMsg::Close.text(lang)));
        let _ = alert.runModal();
    });

    let _timer = unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.12, true, &block) };
    let _ = mtm;
}
