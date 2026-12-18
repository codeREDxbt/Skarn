//! Lightweight optional Windows notification sound cues using Win32 `PlaySoundW` / `MessageBeep`.
//!
//! Zero extra audio crate dependencies: relies strictly on `windows-sys` already in the workspace.
//! Always silenced in headless unit tests (`cfg(test)`) and on non-Windows targets.

/// Distinct notification cue semantics.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SoundCue {
    TurnComplete,
    ApprovalRequired,
    WorkflowFinished,
    Error,
}

impl SoundCue {
    #[cfg(all(windows, not(test)))]
    const fn win32_beep_type(self) -> u32 {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            MB_ICONASTERISK, MB_ICONEXCLAMATION, MB_ICONHAND, MB_OK,
        };
        match self {
            Self::TurnComplete => MB_OK,
            Self::ApprovalRequired => MB_ICONEXCLAMATION,
            Self::WorkflowFinished => MB_ICONASTERISK,
            Self::Error => MB_ICONHAND,
        }
    }

    #[cfg(all(windows, not(test)))]
    const fn win32_alias(self) -> &'static str {
        match self {
            Self::TurnComplete => "SystemAsterisk\0",
            Self::ApprovalRequired => "SystemExclamation\0",
            Self::WorkflowFinished => "SystemNotification\0",
            Self::Error => "SystemHand\0",
        }
    }
}

/// Play a subtle native OS sound cue asynchronously if `enabled` is true.
pub fn play_cue(cue: SoundCue, enabled: bool) {
    if !enabled {
        return;
    }
    #[cfg(all(windows, not(test)))]
    {
        use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ALIAS, SND_ASYNC, SND_NODEFAULT};
        use windows_sys::Win32::System::Diagnostics::Debug::MessageBeep;

        let alias_utf16: Vec<u16> = cue.win32_alias().encode_utf16().collect();
        // SAFETY: `alias_utf16` is NUL-terminated and valid for the duration of the call;
        // `SND_ASYNC` copies the alias immediately and `SND_NODEFAULT` suppresses jarring fallbacks.
        let played = unsafe {
            PlaySoundW(
                alias_utf16.as_ptr(),
                std::ptr::null_mut(),
                SND_ALIAS | SND_ASYNC | SND_NODEFAULT,
            )
        };
        if played == 0 {
            // SAFETY: `MessageBeep` takes a standard `MB_*` flag and has no pointer preconditions.
            unsafe {
                let _ = MessageBeep(cue.win32_beep_type());
            }
        }
    }
    #[cfg(not(all(windows, not(test))))]
    {
        let _ = cue;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn play_cue_is_safe_and_silent_in_headless_tests() {
        for cue in [
            SoundCue::TurnComplete,
            SoundCue::ApprovalRequired,
            SoundCue::WorkflowFinished,
            SoundCue::Error,
        ] {
            play_cue(cue, false);
            play_cue(cue, true);
        }
    }
}
