use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Controla a pausa automática de reprodutores externos do Windows (Spotify, YouTube, etc.)
/// via Windows SMTC (`GlobalSystemMediaTransportControlsSessionManager`) ao ouvir ou gravar áudio.
#[derive(Clone, Default)]
pub struct SystemMediaPauser {
    paused_by_us: Arc<AtomicBool>,
}

impl SystemMediaPauser {
    pub fn new() -> Self {
        Self {
            paused_by_us: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Se `enabled` for `true` e houver alguma mídia tocando no Windows, solicita pausa
    /// em background e lembra de retomar depois.
    pub fn pause_external_if_playing(&self, enabled: bool) {
        if !enabled {
            return;
        }
        let flag = self.paused_by_us.clone();
        std::thread::spawn(move || {
            if try_pause_windows_media() {
                flag.store(true, Ordering::SeqCst);
            }
        });
    }

    /// Se nós mesmos pausamos a mídia externa anteriormente, solicita retomada em background.
    pub fn resume_if_paused_by_us(&self) {
        if !self.paused_by_us.swap(false, Ordering::SeqCst) {
            return;
        }
        std::thread::spawn(try_resume_windows_media);
    }

    #[cfg(test)]
    pub fn was_paused_by_us(&self) -> bool {
        self.paused_by_us.load(Ordering::SeqCst)
    }
}

#[cfg(windows)]
fn try_pause_windows_media() -> bool {
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSessionManager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus,
    };

    let Ok(op) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync() else {
        return false;
    };
    let Ok(manager) = op.get() else {
        return false;
    };
    let Ok(session) = manager.GetCurrentSession() else {
        return false;
    };
    let Ok(info) = session.GetPlaybackInfo() else {
        return false;
    };
    let Ok(status) = info.PlaybackStatus() else {
        return false;
    };
    if status != GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing {
        return false;
    }
    let Ok(pause_op) = session.TryPauseAsync() else {
        return false;
    };
    let paused = pause_op.get().unwrap_or(false);
    if paused {
        tracing::debug!("Mídia externa do Windows pausada via SMTC");
    }
    paused
}

#[cfg(windows)]
fn try_resume_windows_media() {
    use windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager;

    let Ok(op) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync() else {
        return;
    };
    let Ok(manager) = op.get() else {
        return;
    };
    let Ok(session) = manager.GetCurrentSession() else {
        return;
    };
    if let Ok(play_op) = session.TryPlayAsync() {
        let _ = play_op.get();
        tracing::debug!("Mídia externa do Windows retomada via SMTC");
    }
}

#[cfg(not(windows))]
fn try_pause_windows_media() -> bool {
    false
}

#[cfg(not(windows))]
fn try_resume_windows_media() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_media_pauser_never_marks_paused() {
        let pauser = SystemMediaPauser::new();
        pauser.pause_external_if_playing(false);
        assert!(!pauser.was_paused_by_us());
        pauser.resume_if_paused_by_us();
        assert!(!pauser.was_paused_by_us());
    }
}
