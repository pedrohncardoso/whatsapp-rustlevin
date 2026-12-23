use std::collections::VecDeque;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Context;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rodio::{OutputStream, OutputStreamHandle, Sink, Source};

const AUDIO_SAMPLE_RATE: u32 = 48_000;
const AUDIO_CHANNELS: u16 = 2;
const AUDIO_CHUNK_SAMPLES: usize = 2048; // 1024 stereo frames (~21.3ms)
const AUDIO_CHANNEL_BOUND: usize = 16;
const WAVEFORM_BARS: usize = 64;
const RECENT_LEVELS_CAP: usize = 64;
const MAX_RECORD_SECS: usize = 10 * 60; // 10 minutes
const MIN_SPEED: f32 = 0.5;
const MAX_SPEED: f32 = 2.0;

static VOICE_FILE_SEQ: AtomicU64 = AtomicU64::new(1);

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct RecordedAudio {
    pub file_path: String,
    pub duration_secs: u32,
    pub waveform: Vec<u8>,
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

/// Computes `num_bars` RMS waveform amplitudes scaled `0..=100` from mono PCM `f32` samples.
pub(crate) fn compute_waveform_bars(samples: &[f32], num_bars: usize) -> Vec<u8> {
    if num_bars == 0 {
        return Vec::new();
    }
    if samples.is_empty() {
        return vec![0u8; num_bars];
    }

    let len = samples.len();
    let mut rms_values = Vec::with_capacity(num_bars);
    let mut max_rms = 0.0f32;

    for i in 0..num_bars {
        let start = i * len / num_bars;
        let end = ((i + 1) * len / num_bars).max(start + 1).min(len);
        let slice = &samples[start..end];
        let sum_sq: f64 = slice
            .iter()
            .map(|&s| {
                let v = if s.is_finite() { s as f64 } else { 0.0 };
                v * v
            })
            .sum();
        let rms = (sum_sq / slice.len() as f64).sqrt() as f32;
        if rms > max_rms {
            max_rms = rms;
        }
        rms_values.push(rms);
    }

    if max_rms <= 1e-6 {
        return vec![0u8; num_bars];
    }

    rms_values
        .into_iter()
        .map(|rms| {
            let scaled = (rms / max_rms * 100.0).round().clamp(0.0, 100.0) as u8;
            scaled
        })
        .collect()
}

fn probe_audio_duration(path: &Path) -> Option<f64> {
    let output = cmd_no_window("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
            &path.to_string_lossy(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let secs = stdout.trim().parse::<f64>().ok()?;
    if secs.is_finite() && secs > 0.0 {
        Some(secs)
    } else {
        None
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
    eof_flag: Arc<AtomicBool>,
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

fn spawn_audio_pipeline(
    path: &Path,
    handle: &OutputStreamHandle,
    start_secs: f64,
    speed: f32,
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
    let eof_flag = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop_flag);
    let thread_eof = Arc::clone(&eof_flag);

    let thread = thread::Builder::new()
        .name("wa-voice-player".to_string())
        .spawn(move || {
            let mut byte_buf = vec![0u8; AUDIO_CHUNK_SAMPLES * 2];
            while !thread_stop.load(Ordering::Acquire) {
                match stdout.read(&mut byte_buf) {
                    Ok(0) => {
                        thread_eof.store(true, Ordering::Release);
                        break;
                    }
                    Err(_) => break,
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

    sink.set_speed(speed);
    if !playing {
        sink.pause();
    }
    sink.append(PcmStreamSource::new(rx));

    Ok(AudioPipeline {
        child,
        stop_flag,
        eof_flag,
        sink: Some(sink),
        thread: Some(thread),
    })
}

#[allow(dead_code)]
pub struct AudioPlayer {
    path: PathBuf,
    speed: f32,
    playing: bool,
    anchor_pos: f64,
    anchor_instant: Option<Instant>,
    duration_secs: f64,
    pipeline: Option<AudioPipeline>,
    _audio_stream: Option<OutputStream>,
    audio_handle: Option<OutputStreamHandle>,
}

#[allow(dead_code)]
impl AudioPlayer {
    pub fn open(path: &Path, duration_hint_secs: Option<u32>) -> anyhow::Result<Self> {
        anyhow::ensure!(
            path.exists(),
            "arquivo de áudio não encontrado: {}",
            path.display()
        );

        let duration_secs = probe_audio_duration(path)
            .or_else(|| duration_hint_secs.map(|d| d as f64))
            .unwrap_or(0.0);

        let (_audio_stream, audio_handle) = match OutputStream::try_default() {
            Ok((stream, handle)) => (Some(stream), Some(handle)),
            Err(err) => {
                tracing::warn!("Saída de áudio indisponível: {err}");
                (None, None)
            }
        };

        Ok(Self {
            path: path.to_path_buf(),
            speed: 1.0,
            playing: false,
            anchor_pos: 0.0,
            anchor_instant: None,
            duration_secs,
            pipeline: None,
            _audio_stream,
            audio_handle,
        })
    }

    fn stop_pipeline(&mut self) {
        if let Some(pipeline) = self.pipeline.take() {
            pipeline.stop();
        }
    }

    fn start_pipeline_at(&mut self, start_secs: f64, playing: bool) {
        self.stop_pipeline();
        if let Some(handle) = self.audio_handle.as_ref() {
            match spawn_audio_pipeline(&self.path, handle, start_secs, self.speed, playing) {
                Ok(pipeline) => self.pipeline = Some(pipeline),
                Err(err) => tracing::warn!("Falha ao iniciar reprodução de áudio: {err}"),
            }
        }
    }

    pub fn toggle_play(&mut self) {
        if self.playing {
            self.anchor_pos = self.position_secs();
            self.anchor_instant = None;
            self.playing = false;
            if let Some(sink) = self.pipeline.as_ref().and_then(|p| p.sink.as_ref()) {
                sink.pause();
            }
        } else {
            if self.is_finished() {
                self.anchor_pos = 0.0;
                self.stop_pipeline();
            }
            self.playing = true;
            if let Some(sink) = self.pipeline.as_ref().and_then(|p| p.sink.as_ref()) {
                sink.set_speed(self.speed);
                sink.play();
            } else {
                let start = self.anchor_pos;
                self.start_pipeline_at(start, true);
            }
            self.anchor_instant = Some(Instant::now());
        }
    }

    pub fn seek(&mut self, secs: f64) {
        let target = if self.duration_secs > 0.0 {
            secs.clamp(0.0, self.duration_secs)
        } else {
            secs.max(0.0)
        };
        let keep_playing = self.playing;
        self.anchor_pos = target;
        self.stop_pipeline();
        if keep_playing {
            self.start_pipeline_at(target, true);
            self.anchor_instant = Some(Instant::now());
        } else {
            self.anchor_instant = None;
        }
    }

    pub fn set_speed(&mut self, speed: f32) {
        if !speed.is_finite() {
            return;
        }
        let clamped = speed.clamp(MIN_SPEED, MAX_SPEED);
        if self.playing {
            self.anchor_pos = self.position_secs();
            self.anchor_instant = Some(Instant::now());
        }
        self.speed = clamped;
        if let Some(sink) = self.pipeline.as_ref().and_then(|p| p.sink.as_ref()) {
            sink.set_speed(clamped);
        }
    }

    pub fn speed(&self) -> f32 {
        self.speed
    }

    pub fn is_playing(&self) -> bool {
        self.playing && !self.is_finished()
    }

    pub fn is_finished(&self) -> bool {
        if self.duration_secs > 0.0 && self.position_secs() >= self.duration_secs {
            return true;
        }
        if let Some(pipeline) = self.pipeline.as_ref()
            && pipeline.eof_flag.load(Ordering::Acquire)
            && pipeline.sink.as_ref().is_none_or(|s| s.empty())
        {
            return true;
        }
        false
    }

    pub fn position_secs(&self) -> f64 {
        let pos = match self.anchor_instant {
            Some(start) if self.playing => {
                self.anchor_pos + start.elapsed().as_secs_f64() * (self.speed as f64)
            }
            _ => self.anchor_pos,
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

    pub fn stop(&mut self) {
        self.playing = false;
        self.anchor_instant = None;
        self.anchor_pos = 0.0;
        self.stop_pipeline();
    }
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn push_mono_chunk(
    mono: &[f32],
    samples: &Arc<Mutex<Vec<f32>>>,
    max_samples: usize,
    current_level: &Arc<AtomicU32>,
    recent_levels: &Arc<Mutex<VecDeque<u8>>>,
) {
    if mono.is_empty() {
        return;
    }

    let mut sum_sq = 0.0f64;
    let mut peak = 0.0f32;
    for &s in mono {
        let v = if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 };
        sum_sq += (v as f64) * (v as f64);
        let abs = v.abs();
        if abs > peak {
            peak = abs;
        }
    }
    let rms = (sum_sq / mono.len() as f64).sqrt().clamp(0.0, 1.0) as f32;
    current_level.store(rms.to_bits(), Ordering::Relaxed);

    let level_u8 = (peak * 100.0).round().clamp(0.0, 100.0) as u8;
    if let Ok(mut ring) = recent_levels.lock() {
        if ring.len() >= RECENT_LEVELS_CAP {
            ring.pop_front();
        }
        ring.push_back(level_u8);
    }

    if let Ok(mut buf) = samples.lock() {
        if buf.len() < max_samples {
            let remaining = max_samples - buf.len();
            let to_copy = mono.len().min(remaining);
            buf.extend_from_slice(&mono[..to_copy]);
        }
    }
}

#[allow(dead_code)]
pub struct VoiceRecorder {
    _stream: cpal::Stream,
    started_at: Instant,
    sample_rate: u32,
    samples: Arc<Mutex<Vec<f32>>>,
    current_level: Arc<AtomicU32>,
    recent_levels: Arc<Mutex<VecDeque<u8>>>,
}

#[allow(dead_code)]
impl VoiceRecorder {
    pub fn start() -> anyhow::Result<Self> {
        let host = cpal::default_host();
        let device = host
            .default_input_device()
            .ok_or_else(|| anyhow::anyhow!("nenhum microfone encontrado"))?;
        let supported_config = device
            .default_input_config()
            .context("falha ao obter configuração padrão do microfone")?;
        let sample_format = supported_config.sample_format();
        let config: cpal::StreamConfig = supported_config.into();

        let sample_rate = config.sample_rate.0.max(8_000);
        let channels = (config.channels as usize).max(1);
        let max_samples = (sample_rate as usize).saturating_mul(MAX_RECORD_SECS);

        let samples = Arc::new(Mutex::new(Vec::with_capacity(sample_rate as usize * 10)));
        let current_level = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let recent_levels = Arc::new(Mutex::new(VecDeque::with_capacity(RECENT_LEVELS_CAP)));

        let err_fn = |err| {
            tracing::warn!("Erro no stream de captura de áudio: {err}");
        };

        let samples_cb = Arc::clone(&samples);
        let level_cb = Arc::clone(&current_level);
        let ring_cb = Arc::clone(&recent_levels);

        let stream = match sample_format {
            cpal::SampleFormat::F32 => device.build_input_stream(
                &config,
                move |data: &[f32], _| {
                    let mono: Vec<f32> = data
                        .chunks_exact(channels)
                        .map(|frame| frame.iter().copied().sum::<f32>() / channels as f32)
                        .collect();
                    push_mono_chunk(&mono, &samples_cb, max_samples, &level_cb, &ring_cb);
                },
                err_fn,
                None,
            )?,
            cpal::SampleFormat::I16 => device.build_input_stream(
                &config,
                move |data: &[i16], _| {
                    let mono: Vec<f32> = data
                        .chunks_exact(channels)
                        .map(|frame| {
                            frame.iter().map(|&s| s as f32 / 32_768.0).sum::<f32>()
                                / channels as f32
                        })
                        .collect();
                    push_mono_chunk(&mono, &samples_cb, max_samples, &level_cb, &ring_cb);
                },
                err_fn,
                None,
            )?,
            cpal::SampleFormat::U16 => device.build_input_stream(
                &config,
                move |data: &[u16], _| {
                    let mono: Vec<f32> = data
                        .chunks_exact(channels)
                        .map(|frame| {
                            frame
                                .iter()
                                .map(|&s| (s as f32 - 32_768.0) / 32_768.0)
                                .sum::<f32>()
                                / channels as f32
                        })
                        .collect();
                    push_mono_chunk(&mono, &samples_cb, max_samples, &level_cb, &ring_cb);
                },
                err_fn,
                None,
            )?,
            other => anyhow::bail!("formato de amostra do microfone não suportado: {other:?}"),
        };

        stream
            .play()
            .context("falha ao iniciar gravação do microfone")?;

        Ok(Self {
            _stream: stream,
            started_at: Instant::now(),
            sample_rate,
            samples,
            current_level,
            recent_levels,
        })
    }

    pub fn elapsed_secs(&self) -> f64 {
        self.started_at.elapsed().as_secs_f64()
    }

    pub fn current_level(&self) -> f32 {
        f32::from_bits(self.current_level.load(Ordering::Relaxed))
    }

    pub fn recent_levels(&self) -> Vec<u8> {
        self.recent_levels
            .lock()
            .map(|r| r.iter().copied().collect())
            .unwrap_or_default()
    }

    pub fn finish(self) -> anyhow::Result<RecordedAudio> {
        let VoiceRecorder {
            _stream,
            started_at: _,
            sample_rate,
            samples,
            current_level: _,
            recent_levels: _,
        } = self;

        // Stop capturing immediately before encoding.
        drop(_stream);

        let captured = samples
            .lock()
            .map(|mut guard| std::mem::take(&mut *guard))
            .map_err(|_| anyhow::anyhow!("falha ao acessar buffer de áudio gravado"))?;

        let min_samples = (sample_rate as usize / 10).max(1);
        anyhow::ensure!(
            captured.len() >= min_samples,
            "gravação de áudio vazia ou muito curta"
        );

        let duration_secs = (captured.len() as f64 / sample_rate as f64)
            .round()
            .max(1.0) as u32;
        let waveform = compute_waveform_bars(&captured, WAVEFORM_BARS);

        crate::media::ensure_cache_dirs()?;
        let ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let seq = VOICE_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let out_path = Path::new(crate::media::MEDIA_CACHE_DIR)
            .join("audio")
            .join(format!("voice_{ts_ms}_{seq}.ogg"));

        let mut child = cmd_no_window("ffmpeg")
            .args([
                "-y",
                "-loglevel",
                "error",
                "-f",
                "f32le",
                "-ar",
                &sample_rate.to_string(),
                "-ac",
                "1",
                "-i",
                "pipe:0",
                "-c:a",
                "libopus",
                "-b:a",
                "32k",
                "-ar",
                "48000",
                "-ac",
                "1",
                &out_path.to_string_lossy(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .context("falha ao iniciar ffmpeg para codificar áudio Opus")?;

        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow::anyhow!("stdin do ffmpeg indisponível"))?;

        let writer = thread::Builder::new()
            .name("wa-voice-encode".to_string())
            .spawn(move || {
                let mut byte_buf = Vec::with_capacity(4096 * 4);
                for chunk in captured.chunks(4096) {
                    byte_buf.clear();
                    for &s in chunk {
                        let v = if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 };
                        byte_buf.extend_from_slice(&v.to_le_bytes());
                    }
                    if stdin.write_all(&byte_buf).is_err() {
                        break;
                    }
                }
                let _ = stdin.flush();
            })
            .context("falha ao criar thread de escrita para ffmpeg")?;

        let output = child
            .wait_with_output()
            .context("falha ao aguardar ffmpeg codificar áudio")?;
        let _ = writer.join();

        if !output.status.success() {
            let _ = std::fs::remove_file(&out_path);
            let stderr = String::from_utf8_lossy(&output.stderr);
            anyhow::bail!("ffmpeg falhou ao codificar Opus: {}", stderr.trim());
        }

        let meta = std::fs::metadata(&out_path)
            .with_context(|| format!("arquivo de áudio não gerado: {}", out_path.display()))?;
        anyhow::ensure!(
            meta.len() > 0,
            "arquivo de áudio gerado está vazio: {}",
            out_path.display()
        );

        Ok(RecordedAudio {
            file_path: out_path.to_string_lossy().into_owned(),
            duration_secs,
            waveform,
        })
    }

    pub fn cancel(self) {
        // Dropping `self` stops and frees the underlying `cpal::Stream` without writing to disk.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                "wa_audio_test_{label}_{}_{}",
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

    fn generate_test_ogg(path: &Path, dur_secs: f64) {
        let status = cmd_no_window("ffmpeg")
            .args([
                "-y",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                &format!("sine=frequency=440:duration={dur_secs}"),
                "-c:a",
                "libopus",
                "-b:a",
                "32k",
                "-ar",
                "48000",
                "-ac",
                "1",
                &path.to_string_lossy(),
            ])
            .status()
            .expect("ffmpeg must be installed for audio tests");
        assert!(status.success(), "ffmpeg failed to generate test ogg");
    }

    #[test]
    fn compute_waveform_bars_handles_silence_and_sine() {
        assert_eq!(compute_waveform_bars(&[], 64), vec![0u8; 64]);

        let silence = vec![0.0f32; 8000];
        assert_eq!(compute_waveform_bars(&silence, 64), vec![0u8; 64]);

        let mut sine = Vec::with_capacity(8000);
        for i in 0..8000 {
            let env = (i as f32 / 8000.0).min(1.0);
            let s = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 8000.0).sin() * env;
            sine.push(s);
        }
        let bars = compute_waveform_bars(&sine, 64);
        assert_eq!(bars.len(), 64);
        assert!(bars.iter().all(|&b| b <= 100));
        assert!(bars.last().copied().unwrap_or(0) > 85);
        assert!(bars.first().copied().unwrap_or(100) < bars.last().copied().unwrap_or(0));
    }

    #[test]
    fn audio_player_controls_and_cleanup() {
        let tmp = TempDir::new("player");
        let ogg_path = tmp.path.join("sample.ogg");
        generate_test_ogg(&ogg_path, 1.0);

        let mut player = AudioPlayer::open(&ogg_path, None).unwrap();
        let dur = player.duration_secs();
        assert!((0.8..=1.3).contains(&dur), "unexpected duration: {dur}");
        assert!(!player.is_playing());
        assert_eq!(player.speed(), 1.0);
        assert_eq!(player.position_secs(), 0.0);

        // Toggle play on
        player.toggle_play();
        assert!(player.is_playing());

        // Speed clamp & scaling
        player.set_speed(1.5);
        assert!((player.speed() - 1.5).abs() < f32::EPSILON);
        player.set_speed(5.0);
        assert!((player.speed() - 2.0).abs() < f32::EPSILON);
        player.set_speed(0.1);
        assert!((player.speed() - 0.5).abs() < f32::EPSILON);
        player.set_speed(1.5);

        // Seek while playing preserves playing & speed
        player.seek(0.4);
        assert!(player.is_playing());
        assert!((player.speed() - 1.5).abs() < f32::EPSILON);
        assert!(
            player.position_secs() >= 0.39,
            "expected position >= 0.39 after seek, got {}",
            player.position_secs()
        );

        // Brief playback advances clock
        thread::sleep(Duration::from_millis(80));
        let pos_after = player.position_secs();
        assert!(
            pos_after > 0.4,
            "expected playback position to advance past 0.4, got {pos_after}"
        );

        // Seek clamps to bounds
        player.seek(-5.0);
        assert!(
            player.position_secs() < 0.1,
            "expected seek(-5.0) to clamp near 0.0, got {}",
            player.position_secs()
        );
        player.seek(999.0);
        assert!((player.position_secs() - dur).abs() < 1e-6);

        // Toggle pause preserves anchored position
        player.toggle_play();
        assert!(!player.is_playing());
        player.seek(-5.0);
        assert_eq!(player.position_secs(), 0.0);

        // Stop tears down pipeline and resets position
        player.stop();
        assert!(!player.is_playing());
        assert_eq!(player.position_secs(), 0.0);
        assert!(player.pipeline.is_none());

        // Dropping player should also be clean
        drop(player);
    }

    #[test]
    fn audio_player_open_missing_file_errors() {
        let missing = Path::new("non_existent_audio_file_123456.ogg");
        assert!(AudioPlayer::open(missing, Some(5)).is_err());
    }
}
