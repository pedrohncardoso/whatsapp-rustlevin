use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::Context;
use rodio::{OutputStream, Sink, Source};

const VIDEO_MAX_WIDTH: u32 = 960;
const VIDEO_MAX_FPS: f64 = 24.0;
const VIDEO_CHANNEL_BOUND: usize = 6;
const AUDIO_SAMPLE_RATE: u32 = 48_000;
const AUDIO_CHANNELS: u16 = 2;
const AUDIO_CHUNK_SAMPLES: usize = 2048; // 1024 stereo frames (~21.3ms)
const AUDIO_CHANNEL_BOUND: usize = 16;

#[derive(Debug, Clone)]
pub struct VideoFrameData {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub pts_secs: f64,
}

enum VideoPacket {
    Frame(VideoFrameData),
    Eof,
}

struct VideoPipeline {
    child: Child,
    stop_flag: Arc<AtomicBool>,
    rx: Option<Receiver<VideoPacket>>,
    thread: Option<JoinHandle<()>>,
}

impl VideoPipeline {
    fn stop(mut self) {
        self.stop_flag.store(true, Ordering::Release);
        // Drop receiver first so any blocked `tx.send` returns immediately.
        drop(self.rx.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

struct PcmStreamSource {
    rx: Receiver<Vec<i16>>,
    current: Vec<i16>,
    cursor: usize,
    done: bool,
}

impl PcmStreamSource {
    fn new(rx: Receiver<Vec<i16>>) -> Self {
        Self {
            rx,
            current: Vec::new(),
            cursor: 0,
            done: false,
        }
    }
}

impl Iterator for PcmStreamSource {
    type Item = i16;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if self.cursor < self.current.len() {
                let sample = self.current[self.cursor];
                self.cursor += 1;
                return Some(sample);
            }
            if self.done {
                return None;
            }
            match self.rx.recv() {
                Ok(chunk) if !chunk.is_empty() => {
                    self.current = chunk;
                    self.cursor = 0;
                }
                Ok(_) => continue,
                Err(_) => {
                    self.done = true;
                    return None;
                }
            }
        }
    }
}

impl Source for PcmStreamSource {
    fn current_frame_len(&self) -> Option<usize> {
        if self.cursor < self.current.len() {
            Some(self.current.len() - self.cursor)
        } else {
            None
        }
    }

    fn channels(&self) -> u16 {
        AUDIO_CHANNELS
    }

    fn sample_rate(&self) -> u32 {
        AUDIO_SAMPLE_RATE
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

struct AudioPipeline {
    child: Child,
    stop_flag: Arc<AtomicBool>,
    sink: Option<Sink>,
    thread: Option<JoinHandle<()>>,
}

impl AudioPipeline {
    fn stop(mut self) {
        self.stop_flag.store(true, Ordering::Release);
        // Stop and drop sink first so `PcmStreamSource` drops `rx`, unblocking any full `tx.send`.
        if let Some(sink) = self.sink.take() {
            sink.stop();
            drop(sink);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

#[derive(Debug, Clone)]
struct VideoProbe {
    width: u32,
    height: u32,
    fps: f64,
    duration_secs: f64,
    has_audio: bool,
}

/// Ensures `cmd` runs without popping up a console window on Windows.
fn cmd_no_window(program: &str) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

fn parse_fps(raw: &str) -> Option<f64> {
    if let Some((num_s, den_s)) = raw.split_once('/') {
        let num = num_s.parse::<f64>().ok()?;
        let den = den_s.parse::<f64>().ok()?;
        if den > 0.0 && num > 0.0 {
            let v = num / den;
            if v.is_finite() {
                return Some(v);
            }
        }
        None
    } else {
        let v = raw.parse::<f64>().ok()?;
        if v.is_finite() && v > 0.0 {
            Some(v)
        } else {
            None
        }
    }
}

fn scaled_even_dimensions(width: u32, height: u32, max_width: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (320, 240);
    }
    let scale = (max_width as f64 / width as f64).min(1.0);
    let sw = ((width as f64 * scale).round() as u32).max(2) & !1;
    let sh = ((height as f64 * scale).round() as u32).max(2) & !1;
    (sw.max(2), sh.max(2))
}

fn probe_media(path: &Path) -> anyhow::Result<VideoProbe> {
    let output = cmd_no_window("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_type,width,height,r_frame_rate,avg_frame_rate:format=duration",
            "-of",
            "compact=p=0",
            &path.to_string_lossy(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .context("falha ao executar ffprobe")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("ffprobe falhou: {}", stderr.trim());
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut width = 0u32;
    let mut height = 0u32;
    let mut fps = 0.0f64;
    let mut duration_secs = 0.0f64;
    let mut has_video = false;
    let mut has_audio = false;

    for line in stdout.lines() {
        if line.contains("codec_type=") {
            let mut codec_type = "";
            let mut s_w = 0u32;
            let mut s_h = 0u32;
            let mut s_fps = None;
            let mut avg_fps = None;
            for part in line.split('|') {
                if let Some((k, v)) = part.split_once('=') {
                    match k {
                        "codec_type" => codec_type = v,
                        "width" => s_w = v.parse::<u32>().unwrap_or(0),
                        "height" => s_h = v.parse::<u32>().unwrap_or(0),
                        "r_frame_rate" => s_fps = parse_fps(v),
                        "avg_frame_rate" => avg_fps = parse_fps(v),
                        _ => {}
                    }
                }
            }
            if codec_type == "video" && !has_video {
                has_video = true;
                width = s_w;
                height = s_h;
                fps = avg_fps.or(s_fps).unwrap_or(VIDEO_MAX_FPS);
            } else if codec_type == "audio" {
                has_audio = true;
            }
        } else {
            for part in line.split('|') {
                if let Some(("duration", v)) = part.split_once('=')
                    && let Ok(d) = v.parse::<f64>()
                    && d.is_finite()
                    && d >= 0.0
                {
                    duration_secs = d;
                }
            }
        }
    }

    anyhow::ensure!(has_video, "arquivo não contém stream de vídeo: {}", path.display());

    Ok(VideoProbe {
        width,
        height,
        fps: fps.clamp(1.0, VIDEO_MAX_FPS),
        duration_secs,
        has_audio,
    })
}

fn spawn_video_pipeline(
    path: &Path,
    out_w: u32,
    out_h: u32,
    fps: f64,
    start_secs: f64,
) -> anyhow::Result<VideoPipeline> {
    let mut cmd = cmd_no_window("ffmpeg");
    cmd.args(["-loglevel", "error"]);
    if start_secs > 0.0 {
        cmd.args(["-ss", &format!("{start_secs:.3}")]);
    }
    cmd.args([
        "-i",
        &path.to_string_lossy(),
        "-an",
        "-vf",
        &format!("scale={out_w}:{out_h}:flags=fast_bilinear"),
        "-r",
        &format!("{fps:.3}"),
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgba",
        "pipe:1",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());

    let mut child = cmd.spawn().context("falha ao iniciar ffmpeg (vídeo)")?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow::anyhow!("stdout do ffmpeg de vídeo indisponível"))?;

    let (tx, rx): (SyncSender<VideoPacket>, Receiver<VideoPacket>) =
        mpsc::sync_channel(VIDEO_CHANNEL_BOUND);
    let stop_flag = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop_flag);
    let frame_bytes = (out_w as usize) * (out_h as usize) * 4;
    let frame_duration = 1.0 / fps.max(1.0);

    let thread = thread::Builder::new()
        .name("wa-video-decoder".to_string())
        .spawn(move || {
            let mut frame_idx = 0u64;
            while !thread_stop.load(Ordering::Acquire) {
                let mut buf = vec![0u8; frame_bytes];
                match stdout.read_exact(&mut buf) {
                    Ok(()) => {
                        let pts_secs = start_secs + (frame_idx as f64) * frame_duration;
                        frame_idx += 1;
                        let packet = VideoPacket::Frame(VideoFrameData {
                            width: out_w,
                            height: out_h,
                            rgba: buf,
                            pts_secs,
                        });
                        if tx.send(packet).is_err() {
                            break;
                        }
                    }
                    Err(_) => {
                        let _ = tx.send(VideoPacket::Eof);
                        break;
                    }
                }
            }
        })
        .context("falha ao criar thread de decodificação de vídeo")?;

    Ok(VideoPipeline {
        child,
        stop_flag,
        rx: Some(rx),
        thread: Some(thread),
    })
}

fn spawn_audio_pipeline_with_handle(
    path: &Path,
    handle: &rodio::OutputStreamHandle,
    start_secs: f64,
    volume: f32,
    muted: bool,
    playing: bool,
) -> anyhow::Result<AudioPipeline> {
    let sink = Sink::try_new(handle).context("falha ao criar Sink de áudio rodio")?;

    let mut cmd = cmd_no_window("ffmpeg");
    cmd.args(["-loglevel", "error"]);
    if start_secs > 0.0 {
        cmd.args(["-ss", &format!("{start_secs:.3}")]);
    }
    cmd.args([
        "-i",
        &path.to_string_lossy(),
        "-vn",
        "-ac",
        "2",
        "-ar",
        &AUDIO_SAMPLE_RATE.to_string(),
        "-f",
        "s16le",
        "pipe:1",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());

    let mut child = cmd.spawn().context("falha ao iniciar ffmpeg (áudio)")?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow::anyhow!("stdout do ffmpeg de áudio indisponível"))?;

    let (tx, rx) = mpsc::sync_channel::<Vec<i16>>(AUDIO_CHANNEL_BOUND);
    let stop_flag = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop_flag);

    let thread = thread::Builder::new()
        .name("wa-audio-decoder".to_string())
        .spawn(move || {
            let mut byte_buf = vec![0u8; AUDIO_CHUNK_SAMPLES * 2];
            while !thread_stop.load(Ordering::Acquire) {
                match stdout.read(&mut byte_buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let aligned = n & !1;
                        if aligned == 0 {
                            continue;
                        }
                        let mut samples = Vec::with_capacity(aligned / 2);
                        for pair in byte_buf[..aligned].chunks_exact(2) {
                            samples.push(i16::from_le_bytes([pair[0], pair[1]]));
                        }
                        if tx.send(samples).is_err() {
                            break;
                        }
                    }
                }
            }
        })
        .context("falha ao criar thread de decodificação de áudio")?;

    sink.set_volume(if muted { 0.0 } else { volume });
    if !playing {
        sink.pause();
    }
    sink.append(PcmStreamSource::new(rx));

    Ok(AudioPipeline {
        child,
        stop_flag,
        sink: Some(sink),
        thread: Some(thread),
    })
}

pub struct VideoPlayer {
    path: PathBuf,
    out_width: u32,
    out_height: u32,
    fps: f64,
    playing: bool,
    muted: bool,
    volume: f32,
    anchor_pts: f64,
    anchor_instant: Option<Instant>,
    duration_secs: f64,
    has_audio: bool,
    is_gif: bool,
    eof: bool,
    force_one_frame: bool,
    pending_frame: Option<VideoFrameData>,
    video: Option<VideoPipeline>,
    audio: Option<AudioPipeline>,
    _audio_stream: Option<OutputStream>,
    audio_handle: Option<rodio::OutputStreamHandle>,
}

impl VideoPlayer {
    pub fn open(path: &Path, is_gif: bool) -> anyhow::Result<Self> {
        anyhow::ensure!(path.exists(), "arquivo de vídeo não encontrado: {}", path.display());
        let probe = probe_media(path)?;
        let (out_width, out_height) =
            scaled_even_dimensions(probe.width, probe.height, VIDEO_MAX_WIDTH);

        let (_audio_stream, audio_handle) = if probe.has_audio && !is_gif {
            match OutputStream::try_default() {
                Ok((stream, handle)) => (Some(stream), Some(handle)),
                Err(_) => (None, None),
            }
        } else {
            (None, None)
        };

        let video = Some(spawn_video_pipeline(path, out_width, out_height, probe.fps, 0.0)?);
        let audio = if let Some(handle) = audio_handle.as_ref() {
            spawn_audio_pipeline_with_handle(path, handle, 0.0, 1.0, false, true).ok()
        } else {
            None
        };
        let has_audio = audio.is_some();

        Ok(Self {
            path: path.to_path_buf(),
            out_width,
            out_height,
            fps: probe.fps,
            playing: true,
            muted: false,
            volume: 1.0,
            anchor_pts: 0.0,
            anchor_instant: Some(Instant::now()),
            duration_secs: probe.duration_secs,
            has_audio,
            is_gif,
            eof: false,
            force_one_frame: true,
            pending_frame: None,
            video,
            audio,
            _audio_stream,
            audio_handle,
        })
    }

    fn stop_pipelines(&mut self) {
        if let Some(video) = self.video.take() {
            video.stop();
        }
        if let Some(audio) = self.audio.take() {
            audio.stop();
        }
    }

    fn restart_from(&mut self, secs: f64, keep_playing: bool) {
        self.stop_pipelines();
        let target = if self.duration_secs > 0.0 {
            secs.clamp(0.0, self.duration_secs)
        } else {
            secs.max(0.0)
        };
        self.anchor_pts = target;
        self.anchor_instant = if keep_playing {
            Some(Instant::now())
        } else {
            None
        };
        self.playing = keep_playing;
        self.eof = false;
        self.pending_frame = None;
        self.force_one_frame = true;

        self.video = spawn_video_pipeline(
            &self.path,
            self.out_width,
            self.out_height,
            self.fps,
            target,
        )
        .ok();

        if self.has_audio
            && !self.is_gif
            && let Some(handle) = self.audio_handle.as_ref()
        {
            self.audio = spawn_audio_pipeline_with_handle(
                &self.path,
                handle,
                target,
                self.volume,
                self.muted,
                keep_playing,
            )
            .ok();
        }
    }

    pub fn poll_frame(&mut self) -> Option<VideoFrameData> {
        let should_emit = self.playing || self.force_one_frame;
        if !should_emit {
            return None;
        }

        let pos = self.position_secs();
        let mut latest_due: Option<VideoFrameData> = None;

        let rx = match self.video.as_ref().and_then(|v| v.rx.as_ref()) {
            Some(rx) => rx,
            None => return None,
        };

        if let Some(pending) = self.pending_frame.take() {
            if pending.pts_secs <= pos || self.force_one_frame {
                latest_due = Some(pending);
            } else {
                self.pending_frame = Some(pending);
                return None;
            }
        }

        loop {
            if self.force_one_frame && latest_due.is_some() {
                break;
            }
            match rx.try_recv() {
                Ok(VideoPacket::Frame(frame)) => {
                    if frame.pts_secs <= pos || self.force_one_frame {
                        latest_due = Some(frame);
                    } else {
                        self.pending_frame = Some(frame);
                        break;
                    }
                }
                Ok(VideoPacket::Eof) | Err(TryRecvError::Disconnected) => {
                    self.eof = true;
                    break;
                }
                Err(TryRecvError::Empty) => break,
            }
        }

        if latest_due.is_some() {
            self.force_one_frame = false;
            return latest_due;
        }

        if self.eof && self.pending_frame.is_none() {
            if self.is_gif && self.playing {
                self.restart_from(0.0, true);
            } else if self.playing {
                self.anchor_pts = if self.duration_secs > 0.0 {
                    self.duration_secs
                } else {
                    self.position_secs()
                };
                self.anchor_instant = None;
                self.playing = false;
                if let Some(sink) = self.audio.as_ref().and_then(|a| a.sink.as_ref()) {
                    sink.pause();
                }
            }
        }

        None
    }

    pub fn toggle_play(&mut self) {
        if self.playing {
            self.anchor_pts = self.position_secs();
            self.anchor_instant = None;
            self.playing = false;
            if let Some(sink) = self.audio.as_ref().and_then(|a| a.sink.as_ref()) {
                sink.pause();
            }
        } else {
            if self.eof || self.video.is_none() {
                self.restart_from(0.0, true);
                return;
            }
            self.playing = true;
            self.anchor_instant = Some(Instant::now());
            if let Some(sink) = self.audio.as_ref().and_then(|a| a.sink.as_ref()) {
                sink.play();
            }
        }
    }

    pub fn seek(&mut self, secs: f64) {
        let keep_playing = self.playing;
        self.restart_from(secs, keep_playing);
    }

    pub fn toggle_mute(&mut self) {
        self.muted = !self.muted;
        let effective = if self.muted { 0.0 } else { self.volume };
        if let Some(sink) = self.audio.as_ref().and_then(|a| a.sink.as_ref()) {
            sink.set_volume(effective);
        }
    }

    pub fn set_volume(&mut self, vol: f32) {
        self.volume = vol.clamp(0.0, 1.0);
        let effective = if self.muted { 0.0 } else { self.volume };
        if let Some(sink) = self.audio.as_ref().and_then(|a| a.sink.as_ref()) {
            sink.set_volume(effective);
        }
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
        let pos = match self.anchor_instant {
            Some(start) if self.playing => self.anchor_pts + start.elapsed().as_secs_f64(),
            _ => self.anchor_pts,
        };
        if self.duration_secs > 0.0 {
            pos.clamp(0.0, self.duration_secs)
        } else {
            pos.max(0.0)
        }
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
        self.anchor_pts = self.position_secs();
        self.anchor_instant = None;
        self.playing = false;
        self.force_one_frame = false;
        self.pending_frame = None;
        self.stop_pipelines();
    }
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "wa_video_player_test_{label}_{}_{}",
                std::process::id(),
                nanos
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn generate_test_mp4(path: &Path, with_audio: bool, color: &str, dur_secs: f64) {
        let mut cmd = cmd_no_window("ffmpeg");
        cmd.args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            &format!("color=c={color}:s=320x240:d={dur_secs}"),
        ]);
        if with_audio {
            cmd.args([
                "-f",
                "lavfi",
                "-i",
                &format!("sine=frequency=440:duration={dur_secs}"),
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
            ]);
        } else {
            cmd.args(["-c:v", "libx264", "-pix_fmt", "yuv420p"]);
        }
        let status = cmd
            .arg(path)
            .status()
            .expect("ffmpeg must be installed for video_player tests");
        assert!(status.success(), "ffmpeg failed to generate test clip");
    }

    fn wait_for_frame(player: &mut VideoPlayer, timeout: Duration) -> Option<VideoFrameData> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Some(frame) = player.poll_frame() {
                return Some(frame);
            }
            thread::sleep(Duration::from_millis(15));
        }
        None
    }

    #[test]
    fn scaled_dimensions_always_even_and_bounded() {
        assert_eq!(scaled_even_dimensions(1920, 1080, 960), (960, 540));
        assert_eq!(scaled_even_dimensions(321, 241, 960), (320, 240));
        assert_eq!(scaled_even_dimensions(0, 0, 960), (320, 240));
    }

    #[test]
    fn video_player_controls_seek_audio_and_clean_stop() {
        let tmp = TempDir::new("av");
        let mp4 = tmp.path.join("test.mp4");
        generate_test_mp4(&mp4, true, "blue", 1.0);

        let mut player = VideoPlayer::open(&mp4, false).unwrap();
        assert!(player.is_playing());
        assert!(!player.is_gif());
        assert!(player.duration_secs() >= 0.8 && player.duration_secs() <= 1.5);
        // Probe always detects audio; runtime audio may be disabled if machine has no output device.
        let probe = probe_media(&mp4).unwrap();
        assert!(probe.has_audio);

        let frame = wait_for_frame(&mut player, Duration::from_secs(3))
            .expect("expected at least one decoded RGBA frame");
        assert_eq!(frame.width, 320);
        assert_eq!(frame.height, 240);
        assert_eq!(frame.rgba.len(), 320 * 240 * 4);
        // Synthetic blue frame should have B > R.
        assert!(frame.rgba[2] > frame.rgba[0], "expected blue pixel");

        player.toggle_mute();
        assert!(player.is_muted());
        player.toggle_mute();
        assert!(!player.is_muted());

        player.set_volume(0.35);
        assert!((player.volume() - 0.35).abs() < f32::EPSILON);
        player.set_volume(2.0);
        assert_eq!(player.volume(), 1.0);
        player.set_volume(-1.0);
        assert_eq!(player.volume(), 0.0);

        player.toggle_play();
        assert!(!player.is_playing());

        player.seek(0.4);
        assert!((player.position_secs() - 0.4).abs() < 0.05);
        let seek_frame = wait_for_frame(&mut player, Duration::from_secs(3))
            .expect("expected preview frame after seek while paused");
        assert_eq!(seek_frame.rgba.len(), 320 * 240 * 4);

        player.stop();
        assert!(!player.is_playing());
        assert!(player.video.is_none());
        assert!(player.audio.is_none());
    }

    #[test]
    fn gif_mode_has_no_audio_and_loops() {
        let tmp = TempDir::new("gif");
        let mp4 = tmp.path.join("gif.mp4");
        generate_test_mp4(&mp4, false, "red", 0.35);

        let mut player = VideoPlayer::open(&mp4, true).unwrap();
        assert!(player.is_gif());
        assert!(!player.has_audio());
        assert!(player.is_playing());

        let frame = wait_for_frame(&mut player, Duration::from_secs(3))
            .expect("expected initial gif frame");
        assert_eq!(frame.width, 320);
        assert_eq!(frame.height, 240);

        // Wait past EOF so looping triggers; player must remain playing.
        let deadline = Instant::now() + Duration::from_millis(800);
        while Instant::now() < deadline {
            let _ = player.poll_frame();
            thread::sleep(Duration::from_millis(25));
        }
        assert!(player.is_playing(), "GIF mode should stay playing and loop");

        player.stop();
        assert!(player.video.is_none());
        assert!(player.audio.is_none());
    }
}
