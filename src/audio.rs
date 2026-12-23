use std::path::Path;

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct RecordedAudio {
    pub file_path: String,
    pub duration_secs: u32,
    pub waveform: Vec<u8>,
}

#[allow(dead_code)]
pub struct AudioPlayer {
    speed: f32,
    playing: bool,
    finished: bool,
    position_secs: f64,
    duration_secs: f64,
}

#[allow(dead_code)]
impl AudioPlayer {
    pub fn open(path: &Path, duration_hint_secs: Option<u32>) -> anyhow::Result<Self> {
        anyhow::ensure!(
            path.exists(),
            "arquivo de áudio não encontrado: {}",
            path.display()
        );
        Ok(Self {
            speed: 1.0,
            playing: false,
            finished: false,
            position_secs: 0.0,
            duration_secs: duration_hint_secs.unwrap_or(0) as f64,
        })
    }

    pub fn toggle_play(&mut self) {
        self.playing = !self.playing;
    }

    pub fn seek(&mut self, secs: f64) {
        let max_dur = self.duration_secs.max(0.0);
        self.position_secs = secs.clamp(0.0, max_dur);
        self.finished = false;
    }

    pub fn set_speed(&mut self, speed: f32) {
        if speed.is_finite() && speed > 0.0 {
            self.speed = speed;
        }
    }

    pub fn speed(&self) -> f32 {
        self.speed
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    pub fn position_secs(&self) -> f64 {
        self.position_secs
    }

    pub fn duration_secs(&self) -> f64 {
        self.duration_secs
    }

    pub fn stop(&mut self) {
        self.playing = false;
        self.position_secs = 0.0;
    }
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[allow(dead_code)]
pub struct VoiceRecorder {
    started_at: std::time::Instant,
}

#[allow(dead_code)]
impl VoiceRecorder {
    pub fn start() -> anyhow::Result<Self> {
        anyhow::bail!("gravação de áudio ainda não implementada")
    }

    pub fn elapsed_secs(&self) -> f64 {
        self.started_at.elapsed().as_secs_f64()
    }

    pub fn current_level(&self) -> f32 {
        0.0
    }

    pub fn recent_levels(&self) -> Vec<u8> {
        Vec::new()
    }

    pub fn finish(self) -> anyhow::Result<RecordedAudio> {
        anyhow::bail!("gravação de áudio ainda não implementada")
    }

    pub fn cancel(self) {}
}
