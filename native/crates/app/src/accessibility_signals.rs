//! platform/accessibilitySignal: the signals of accessibilitySignalService.ts with their sounds and settings,
//! `checkEnabledState`, the volume, and playback of the upstream mp3 files through NSSound, on Linux through
//! PipeWire's or PulseAudio's player.

#[cfg(unix)]
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[cfg(target_os = "macos")]
use objc2::{AnyThread, rc::Retained};
#[cfg(target_os = "macos")]
use objc2_app_kit::NSSound;
#[cfg(target_os = "macos")]
use objc2_foundation::NSString;
use serde_json::Value;

use crate::nls::localize_key;

/// Keep the two upstream keys even when the name and announcement have the same English text.
/// Resolve only when showing help or playing an enabled announcement.
type Message = fn() -> std::borrow::Cow<'static, str>;

pub struct Signal {
    pub name: Message,
    /// `SoundSource.randomOneOf`: file names under accessibilitySignal/browser/media.
    pub sounds: &'static [&'static str],
    pub settings_key: &'static str,
    pub announcement: Option<Message>,
    /// Signals with a `legacyAnnouncementSettingsKey` are the ones Help: List Signal Announcements lists.
    pub has_legacy_announcement: bool,
}

const fn signal(name: Message, sounds: &'static [&'static str], key: &'static str, announcement: Option<Message>, has_legacy_announcement: bool) -> Signal {
    Signal { name, sounds, settings_key: key, announcement, has_legacy_announcement }
}

/// `AccessibilitySignal.allAccessibilitySignals`, in registration order.
pub const SIGNALS: &[Signal] = &[
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.positionHasError.name"), "Error at Position"),
        &["error.mp3"],
        "accessibility.signals.positionHasError",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.positionHasError"), "Error")),
        false,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.positionHasWarning.name"), "Warning at Position"),
        &["warning.mp3"],
        "accessibility.signals.positionHasWarning",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.positionHasWarning"), "Warning")),
        false,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.lineHasError.name"), "Error on Line"),
        &["error.mp3"],
        "accessibility.signals.lineHasError",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.lineHasError"), "Error on Line")),
        true,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.lineHasWarning.name"), "Warning on Line"),
        &["warning.mp3"],
        "accessibility.signals.lineHasWarning",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.lineHasWarning"), "Warning on Line")),
        true,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.lineHasFoldedArea.name"), "Folded Area on Line"),
        &["foldedAreas.mp3"],
        "accessibility.signals.lineHasFoldedArea",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.lineHasFoldedArea"), "Folded")),
        true,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.lineHasBreakpoint.name"), "Breakpoint on Line"),
        &["break.mp3"],
        "accessibility.signals.lineHasBreakpoint",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.lineHasBreakpoint"), "Breakpoint")),
        true,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.lineHasInlineSuggestion.name"), "Inline Suggestion on Line"),
        &["quickFixes.mp3"],
        "accessibility.signals.lineHasInlineSuggestion",
        None,
        false,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.nextEditSuggestion.name"), "Next Edit Suggestion on Line"),
        &["nextEditSuggestion.mp3"],
        "accessibility.signals.nextEditSuggestion",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.nextEditSuggestion"), "Next Edit Suggestion")),
        false,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.terminalQuickFix.name"), "Terminal Quick Fix"),
        &["quickFixes.mp3"],
        "accessibility.signals.terminalQuickFix",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.terminalQuickFix"), "Quick Fix")),
        true,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.onDebugBreak.name"), "Debugger Stopped on Breakpoint"),
        &["break.mp3"],
        "accessibility.signals.onDebugBreak",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.onDebugBreak"), "Breakpoint")),
        true,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.noInlayHints"), "No Inlay Hints on Line"),
        &["error.mp3"],
        "accessibility.signals.noInlayHints",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.noInlayHints"), "No Inlay Hints")),
        true,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.taskCompleted"), "Task Completed"),
        &["taskCompleted.mp3"],
        "accessibility.signals.taskCompleted",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.taskCompleted"), "Task Completed")),
        true,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.taskFailed"), "Task Failed"),
        &["taskFailed.mp3"],
        "accessibility.signals.taskFailed",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.taskFailed"), "Task Failed")),
        true,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.terminalCommandFailed"), "Terminal Command Failed"),
        &["error.mp3"],
        "accessibility.signals.terminalCommandFailed",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.terminalCommandFailed"), "Command Failed")),
        true,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.terminalCommandSucceeded"), "Terminal Command Succeeded"),
        &["terminalCommandSucceeded.mp3"],
        "accessibility.signals.terminalCommandSucceeded",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.terminalCommandSucceeded"), "Command Succeeded")),
        false,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.terminalBell"), "Terminal Bell"),
        &["terminalBell.mp3"],
        "accessibility.signals.terminalBell",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.terminalBell"), "Terminal Bell")),
        true,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.notebookCellCompleted"), "Notebook Cell Completed"),
        &["taskCompleted.mp3"],
        "accessibility.signals.notebookCellCompleted",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.notebookCellCompleted"), "Notebook Cell Completed")),
        true,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.notebookCellFailed"), "Notebook Cell Failed"),
        &["taskFailed.mp3"],
        "accessibility.signals.notebookCellFailed",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.notebookCellFailed"), "Notebook Cell Failed")),
        true,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.diffLineInserted"), "Diff Line Inserted"),
        &["diffLineInserted.mp3"],
        "accessibility.signals.diffLineInserted",
        None,
        false,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.diffLineDeleted"), "Diff Line Deleted"),
        &["diffLineDeleted.mp3"],
        "accessibility.signals.diffLineDeleted",
        None,
        false,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.diffLineModified"), "Diff Line Modified"),
        &["diffLineModified.mp3"],
        "accessibility.signals.diffLineModified",
        None,
        false,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.chatEditModifiedFile"), "assist Edit Modified File"),
        &["chatEditModifiedFile.mp3"],
        "accessibility.signals.chatEditModifiedFile",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.chatEditModifiedFile"), "File Modified from assist Edits")),
        false,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.chatRequestSent"), "Chat Request Sent"),
        &["requestSent.mp3"],
        "accessibility.signals.chatRequestSent",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.chatRequestSent"), "Chat Request Sent")),
        true,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.chatResponseReceived"), "Chat Response Received"),
        &["responseReceived1.mp3", "responseReceived2.mp3", "responseReceived3.mp3", "responseReceived4.mp3"],
        "accessibility.signals.chatResponseReceived",
        None,
        false,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.confetti"), "Confetti"),
        &["confetti.mp3"],
        "accessibility.signals.confetti",
        None,
        false,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.codeActionRequestTriggered"), "Code Action Request Triggered"),
        &["codeActionTriggered.mp3"],
        "accessibility.signals.codeActionTriggered",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.codeActionRequestTriggered"), "Code Action Request Triggered")),
        true,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.codeActionApplied"), "Code Action Applied"),
        &["codeActionApplied.mp3"],
        "accessibility.signals.codeActionApplied",
        None,
        false,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.progress"), "Progress"),
        &["progress.mp3"],
        "accessibility.signals.progress",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.progress"), "Progress")),
        true,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.clear"), "Clear"),
        &["clear.mp3"],
        "accessibility.signals.clear",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.clear"), "Clear")),
        true,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.save"), "Save"),
        &["save.mp3"],
        "accessibility.signals.save",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.save"), "Save")),
        true,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.format"), "Format"),
        &["format.mp3"],
        "accessibility.signals.format",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.format"), "Format")),
        true,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.voiceRecordingStarted"), "Voice Recording Started"),
        &["voiceRecordingStarted.mp3"],
        "accessibility.signals.voiceRecordingStarted",
        None,
        false,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.voiceModeStarted"), "Voice Mode Started"),
        &["voiceRecordingStarted.mp3"],
        "accessibility.signals.voiceModeStarted",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.voiceModeStarted"), "Voice Mode Started")),
        false,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.voiceRecordingStopped"), "Voice Recording Stopped"),
        &["voiceRecordingStopped.mp3"],
        "accessibility.signals.voiceRecordingStopped",
        None,
        false,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.voiceModeStopped"), "Voice Mode Stopped"),
        &["voiceRecordingStopped.mp3"],
        "accessibility.signals.voiceModeStopped",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.voiceModeStopped"), "Voice Mode Stopped")),
        false,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.editsKept"), "Edits Kept"),
        &["editsKept.mp3"],
        "accessibility.signals.editsKept",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.editsKept"), "Edits Kept")),
        false,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.editsUndone"), "Undo Edits"),
        &["editsUndone.mp3"],
        "accessibility.signals.editsUndone",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.editsUndone"), "Edits Undone")),
        false,
    ),
    signal(
        || localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibilitySignals.chatUserActionRequired"), "assist User Action Required"),
        &["chatUserActionRequired.mp3"],
        "accessibility.signals.chatUserActionRequired",
        Some(|| localize_key(Some("vs/platform/accessibilitySignal/browser/accessibilitySignalService#accessibility.signals.chatUserActionRequired"), "assist User Action Required")),
        false,
    ),
];

pub fn signal_by_key(settings_key: &str) -> &'static Signal {
    SIGNALS.iter().find(|signal| signal.settings_key == settings_key).unwrap_or_else(|| panic!("unknown signal {settings_key}"))
}

#[derive(Clone, Copy, PartialEq)]
pub enum Modality {
    Sound,
    Announcement,
}

/// `checkEnabledState` on the signal's setting (`{ sound, announcement }`, both `off` when unset).
pub fn is_enabled(setting: &Value, modality: Modality, screen_reader_attached: bool, user_gesture: bool) -> bool {
    let field = match modality {
        Modality::Sound => "sound",
        Modality::Announcement => "announcement",
    };
    match setting[field].as_str().unwrap_or("off") {
        "on" | "always" => true,
        "auto" => screen_reader_attached,
        "userGesture" => user_gesture,
        _ => false,
    }
}

/// `getVolumeInPercent`: `accessibility.signalOptions.volume` clamped to 0..100, 50 when not a number.
pub fn volume_percent(setting: &Value) -> f64 {
    setting.as_f64().map_or(50., |volume| volume.clamp(0., 100.))
}

/// `AccessibilitySignalService.playSound`: one NSSound per file, kept and replayed from the start as the service
/// keeps its `HTMLAudioElement`s.
pub struct SoundPlayer {
    media: PathBuf,
    #[cfg(target_os = "macos")]
    sounds: HashMap<&'static str, Retained<NSSound>>,
    #[cfg(target_os = "linux")]
    players: HashMap<&'static str, std::process::Child>,
    /// The files MCI opened, each under its own alias.
    #[cfg(target_os = "windows")]
    opened: std::collections::HashSet<&'static str>,
}

impl SoundPlayer {
    pub fn new(app_root: &Path) -> Self {
        SoundPlayer {
            media: app_root.join("src/vs/platform/accessibilitySignal/browser/media"),
            #[cfg(target_os = "macos")]
            sounds: HashMap::new(),
            #[cfg(target_os = "linux")]
            players: HashMap::new(),
            #[cfg(target_os = "windows")]
            opened: std::collections::HashSet::new(),
        }
    }

    #[cfg(target_os = "linux")]
    pub fn play(&mut self, file_name: &'static str, volume_percent: f64) {
        use std::process::Command;
        // A replayed sound starts over, as the macOS player's stop and rewind; the kill and wait also reap a player that ended.
        if let Some(mut previous) = self.players.remove(file_name) {
            let _ = previous.kill();
            let _ = previous.wait();
        }
        let path = self.media.join(file_name);
        let volume = volume_percent / 100.;
        // Both decode mp3 through libsndfile 1.1 or later; paplay's volume is linear up to 65536.
        let player = Command::new("pw-play").arg(format!("--volume={volume}")).arg(&path).spawn().or_else(|_| Command::new("paplay").arg(format!("--volume={}", (volume * 65536.) as u32)).arg(&path).spawn());
        match player {
            Ok(player) => {
                self.players.insert(file_name, player);
            }
            Err(error) => eprintln!("Error while playing sound: {error} ({})", path.display()),
        }
    }

    /// MCI's `mpegvideo` device decodes mp3 through Media Foundation; `setaudio` takes the volume in 0..1000.
    #[cfg(target_os = "windows")]
    pub fn play(&mut self, file_name: &'static str, volume_percent: f64) {
        let alias = file_name.replace(['.', '-'], "_");
        if !self.opened.contains(file_name) {
            let path = self.media.join(file_name);
            if let Err(error) = mci(&format!("open \"{}\" type mpegvideo alias {alias}", path.display())) {
                eprintln!("Error while playing sound: MCI error {error} ({})", path.display());
                return;
            }
            self.opened.insert(file_name);
        }
        let volume = (volume_percent * 10.).round() as u32;
        if let Err(error) = mci(&format!("setaudio {alias} volume to {volume}")).and_then(|()| mci(&format!("play {alias} from 0"))) {
            eprintln!("Error while playing sound: MCI error {error} ({file_name})");
        }
    }

    #[cfg(target_os = "macos")]
    pub fn play(&mut self, file_name: &'static str, volume_percent: f64) {
        if !self.sounds.contains_key(file_name) {
            let path = NSString::from_str(&self.media.join(file_name).to_string_lossy());
            let Some(sound) = NSSound::initWithContentsOfFile_byReference(NSSound::alloc(), &path, true) else {
                eprintln!("Error while playing sound: cannot read {file_name}");
                return;
            };
            self.sounds.insert(file_name, sound);
        }
        let sound = &self.sounds[file_name];
        sound.stop();
        sound.setCurrentTime(0.);
        sound.setVolume((volume_percent / 100.) as f32);
        sound.play();
    }
}

#[cfg(target_os = "windows")]
fn mci(command: &str) -> Result<(), u32> {
    let command: Vec<u16> = command.encode_utf16().chain([0]).collect();
    // SAFETY: `command` is a NUL-terminated string alive for the call; no return string or callback window.
    let error = unsafe { windows_sys::Win32::Media::Multimedia::mciSendStringW(command.as_ptr(), std::ptr::null_mut(), 0, std::ptr::null_mut()) };
    if error == 0 { Ok(()) } else { Err(error) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn enabled_states_follow_check_enabled_state() {
        let setting = json!({ "sound": "auto", "announcement": "userGesture" });
        assert!(!is_enabled(&setting, Modality::Sound, false, false));
        assert!(is_enabled(&setting, Modality::Sound, true, false));
        assert!(!is_enabled(&setting, Modality::Announcement, true, false));
        assert!(is_enabled(&setting, Modality::Announcement, false, true));
        assert!(is_enabled(&json!({ "sound": "always" }), Modality::Sound, false, false));
        assert!(is_enabled(&json!({ "sound": "on" }), Modality::Sound, false, false));
        assert!(!is_enabled(&json!({ "sound": "never" }), Modality::Sound, true, true));
        assert!(!is_enabled(&json!({}), Modality::Announcement, true, true));
    }

    #[test]
    fn volume_is_clamped_with_a_default() {
        assert_eq!(volume_percent(&json!(70)), 70.);
        assert_eq!(volume_percent(&json!(140)), 100.);
        assert_eq!(volume_percent(&json!(-3)), 0.);
        assert_eq!(volume_percent(&Value::Null), 50.);
    }

    #[test]
    fn every_sound_file_exists_upstream() {
        let media = Path::new(env!("VSCODE_SRC")).join("src/vs/platform/accessibilitySignal/browser/media");
        for signal in SIGNALS {
            for sound in signal.sounds {
                assert!(media.join(sound).is_file(), "{sound}");
            }
        }
    }
}
