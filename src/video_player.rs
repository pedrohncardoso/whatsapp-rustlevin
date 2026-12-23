#![allow(dead_code)]

use std::path::Path;

#[allow(unused_imports)]
use rodio as _;

#[derive(Debug, Clone)]
pub struct VideoFrameData {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub pts_secs: f64,
}

pub struct VideoPlayer {
    playing: bool,
    muted: bool,
    volume: f32,
    position_secs: f64,
    duration_secs: f64,
    has_audio: bool,
    is_gif: bool,
}

impl VideoPlayer {
    pub fn open(_path: &Path, _is_gif: bool) -> anyhow::Result<Self> {
        anyhow::bail!("video_player::VideoPlayer::open ainda não implementado")
    }

    pub fn poll_frame(&mut self) -> Option<VideoFrameData> {
        None
    }

    pub fn toggle_play(&mut self) {
        self.playing = !self.playing;
    }

    pub fn seek(&mut self, secs: f64) {
        self.position_secs = secs.clamp(0.0, self.duration_secs.max(0.0));
    }

    pub fn toggle_mute(&mut self) {
        self.muted = !self.muted;
    }

    pub fn set_volume(&mut self, vol: f32) {
        self.volume = vol.clamp(0.0, 1.0);
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn is_muted(&self) -> bool {
        self.muted
    }

    pub fn volume(&self) -> f32 {
        self.volume
    }

    pub fn position_secs(&self) -> f64 {
        self.position_secs
    }

    pub fn duration_secs(&self) -> f64 {
        self.duration_secs
    }

    pub fn has_audio(&self) -> bool {
        self.has_audio
    }

    pub fn is_gif(&self) -> bool {
        self.is_gif
    }

    pub fn stop(&mut self) {
        self.playing = false;
    }
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}
