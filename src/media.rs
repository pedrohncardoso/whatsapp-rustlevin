use std::fs::File;
use std::io::{BufReader, Cursor, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::Context;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::codecs::webp::{WebPDecoder, WebPEncoder};
use image::imageops::{self, FilterType};
use image::{
    AnimationDecoder, DynamicImage, ExtendedColorType, ImageEncoder, ImageFormat, ImageReader,
    Rgba, RgbaImage,
};

use crate::models::ChatMediaKind;

pub const MEDIA_CACHE_DIR: &str = "media_cache";
const MAX_IMAGE_SIDE: u32 = 1600;
const IMAGE_THUMB_SIDE: u32 = 200;
const STICKER_CANVAS_SIDE: u32 = 512;
const STICKER_THUMB_SIDE: u32 = 96;
const ANIMATED_WEBP_MAX_SIDE: u32 = 160;
const ANIMATED_WEBP_HARD_CAP: usize = 60;
const MIN_FRAME_DELAY_MS: u64 = 20;
const MAX_FRAME_DELAY_MS: u64 = 2000;

static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub struct PreparedImageUpload {
    pub bytes: Vec<u8>,
    pub mimetype: String,
    pub width: u32,
    pub height: u32,
    pub jpeg_thumbnail: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct PreparedStickerUpload {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub is_animated: bool,
    pub png_thumbnail: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct PreparedVideoUpload {
    pub bytes: Vec<u8>,
    pub mimetype: String,
    pub width: u32,
    pub height: u32,
    pub duration_secs: u32,
    pub jpeg_thumbnail: Vec<u8>,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct PreparedDocumentUpload {
    pub bytes: Vec<u8>,
    pub file_name: String,
    pub mimetype: String,
}

#[derive(Debug, Clone)]
pub struct AnimatedFrame {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub delay_ms: u64,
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

struct TempFileGuard {
    path: PathBuf,
}

impl TempFileGuard {
    fn new(prefix: &str, ext: &str) -> Self {
        let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let file_name = format!("{prefix}_{pid}_{seq}.{ext}");
        Self {
            path: std::env::temp_dir().join(file_name),
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn sanitize_id(message_id: &str) -> String {
    let mut safe = String::with_capacity(message_id.len());
    for c in message_id.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
            safe.push(c);
        } else {
            safe.push('_');
        }
    }
    let trimmed = safe.trim_matches('_');
    if trimmed.is_empty() {
        "item".to_string()
    } else if safe.len() > 160 {
        safe[..160].to_string()
    } else {
        safe
    }
}

fn extension_from_mimetype(kind: ChatMediaKind, mimetype: &str) -> &'static str {
    let mime = mimetype
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match mime.as_str() {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "video/mp4" => "mp4",
        "video/quicktime" => "mov",
        "video/x-matroska" => "mkv",
        "video/webm" => "webm",
        "audio/ogg" | "audio/opus" => "ogg",
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/mp4" | "audio/x-m4a" | "audio/m4a" => "m4a",
        "audio/wav" | "audio/x-wav" | "audio/wave" => "wav",
        "audio/aac" => "aac",
        "audio/flac" => "flac",
        "audio/webm" => "webm",
        "application/pdf" => "pdf",
        "application/zip" | "application/x-zip-compressed" => "zip",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => "docx",
        "application/msword" => "doc",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => "xlsx",
        "application/vnd.ms-excel" => "xls",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => "pptx",
        "application/vnd.ms-powerpoint" => "ppt",
        "text/plain" => "txt",
        "text/csv" => "csv",
        "application/vnd.rar" | "application/x-rar-compressed" => "rar",
        "application/x-7z-compressed" => "7z",
        "application/json" => "json",
        "application/xml" | "text/xml" => "xml",
        "text/html" => "html",
        "application/gzip" | "application/x-gzip" => "gz",
        "application/x-tar" => "tar",
        _ => match kind {
            ChatMediaKind::Image | ChatMediaKind::Album => "jpg",
            ChatMediaKind::Sticker => "webp",
            ChatMediaKind::Video => "mp4",
            ChatMediaKind::Audio => "ogg",
            ChatMediaKind::Document => "bin",
        },
    }
}

fn subdir_for_kind(kind: ChatMediaKind) -> &'static str {
    match kind {
        ChatMediaKind::Image | ChatMediaKind::Album => "images",
        ChatMediaKind::Sticker => "stickers",
        ChatMediaKind::Video => "videos",
        ChatMediaKind::Audio => "audio",
        ChatMediaKind::Document => "docs",
    }
}

fn atomic_write_bytes(target: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("falha ao criar diretório {}", parent.display()))?;
    }
    let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".{}.{}.{}.tmp",
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("media"),
        std::process::id(),
        seq
    );
    let tmp_path = target.with_file_name(tmp_name);
    {
        let mut f = File::create(&tmp_path)
            .with_context(|| format!("falha ao criar arquivo temporário {}", tmp_path.display()))?;
        f.write_all(bytes)
            .with_context(|| format!("falha ao escrever {}", tmp_path.display()))?;
        f.flush()?;
    }
    if let Err(err) = std::fs::rename(&tmp_path, target) {
        // On Windows, rename can fail if target already exists on some filesystems/handles.
        if target.exists() {
            let _ = std::fs::remove_file(target);
        }
        std::fs::rename(&tmp_path, target).with_context(|| {
            let _ = std::fs::remove_file(&tmp_path);
            format!(
                "falha ao mover {} para {}: {err}",
                tmp_path.display(),
                target.display()
            )
        })?;
    }
    Ok(())
}

fn ensure_cache_dirs_in(base: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(base.join("thumbs"))?;
    std::fs::create_dir_all(base.join("images"))?;
    std::fs::create_dir_all(base.join("stickers"))?;
    std::fs::create_dir_all(base.join("videos"))?;
    std::fs::create_dir_all(base.join("audio"))?;
    std::fs::create_dir_all(base.join("docs"))?;
    Ok(())
}

fn target_media_path_in(
    base: &Path,
    kind: ChatMediaKind,
    message_id: &str,
    mimetype: &str,
) -> PathBuf {
    let subdir = subdir_for_kind(kind);
    let ext = extension_from_mimetype(kind, mimetype);
    let safe_id = sanitize_id(message_id);
    base.join(subdir).join(format!("{safe_id}.{ext}"))
}

fn save_thumbnail_in(base: &Path, message_id: &str, bytes: &[u8]) -> anyhow::Result<String> {
    anyhow::ensure!(!bytes.is_empty(), "bytes da miniatura estão vazios");
    let safe_id = sanitize_id(message_id);
    let ext = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "png"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "webp"
    } else {
        "jpg"
    };
    let path = base.join("thumbs").join(format!("{safe_id}.{ext}"));
    atomic_write_bytes(&path, bytes)?;
    Ok(path.to_string_lossy().into_owned())
}

fn save_media_bytes_in(
    base: &Path,
    kind: ChatMediaKind,
    message_id: &str,
    mimetype: &str,
    bytes: &[u8],
) -> anyhow::Result<String> {
    anyhow::ensure!(!bytes.is_empty(), "bytes da mídia estão vazios");
    let path = target_media_path_in(base, kind, message_id, mimetype);
    atomic_write_bytes(&path, bytes)?;
    Ok(path.to_string_lossy().into_owned())
}

pub fn ensure_cache_dirs() -> anyhow::Result<()> {
    ensure_cache_dirs_in(&crate::paths::media_cache_dir())
}

pub fn save_thumbnail(message_id: &str, bytes: &[u8]) -> anyhow::Result<String> {
    save_thumbnail_in(&crate::paths::media_cache_dir(), message_id, bytes)
}

pub fn target_media_path(kind: ChatMediaKind, message_id: &str, mimetype: &str) -> PathBuf {
    target_media_path_in(&crate::paths::media_cache_dir(), kind, message_id, mimetype)
}

pub fn save_media_bytes(
    kind: ChatMediaKind,
    message_id: &str,
    mimetype: &str,
    bytes: &[u8],
) -> anyhow::Result<String> {
    save_media_bytes_in(
        &crate::paths::media_cache_dir(),
        kind,
        message_id,
        mimetype,
        bytes,
    )
}

fn has_transparent_pixels(img: &DynamicImage) -> bool {
    if !img.color().has_alpha() {
        return false;
    }
    img.to_rgba8().pixels().any(|p| p[3] < 255)
}

fn resize_to_fit(img: &DynamicImage, max_side: u32, filter: FilterType) -> DynamicImage {
    let (w, h) = (img.width(), img.height());
    if w <= max_side && h <= max_side {
        return img.clone();
    }
    img.resize(max_side, max_side, filter)
}

fn rgba_to_rgb_on_white(rgba: &RgbaImage) -> image::RgbImage {
    let (w, h) = rgba.dimensions();
    let mut rgb = image::RgbImage::new(w, h);
    for (x, y, p) in rgba.enumerate_pixels() {
        let a = p[3] as u16;
        let inv = 255 - a;
        let r = ((p[0] as u16 * a + 255 * inv) / 255) as u8;
        let g = ((p[1] as u16 * a + 255 * inv) / 255) as u8;
        let b = ((p[2] as u16 * a + 255 * inv) / 255) as u8;
        rgb.put_pixel(x, y, image::Rgb([r, g, b]));
    }
    rgb
}

fn encode_jpeg(img: &DynamicImage, quality: u8) -> anyhow::Result<Vec<u8>> {
    let rgb = if img.color().has_alpha() {
        rgba_to_rgb_on_white(&img.to_rgba8())
    } else {
        img.to_rgb8()
    };
    let mut buf = Vec::new();
    let encoder = JpegEncoder::new_with_quality(&mut buf, quality);
    encoder
        .write_image(rgb.as_raw(), rgb.width(), rgb.height(), ExtendedColorType::Rgb8)
        .context("falha ao codificar JPEG")?;
    Ok(buf)
}

fn encode_png_rgba(rgba: &RgbaImage) -> anyhow::Result<Vec<u8>> {
    let mut buf = Vec::new();
    let encoder = PngEncoder::new(&mut buf);
    encoder
        .write_image(
            rgba.as_raw(),
            rgba.width(),
            rgba.height(),
            ExtendedColorType::Rgba8,
        )
        .context("falha ao codificar PNG")?;
    Ok(buf)
}

fn encode_webp_with_ffmpeg_or_lossless(rgba: &RgbaImage) -> anyhow::Result<Vec<u8>> {
    let png_bytes = encode_png_rgba(rgba)?;
    let in_guard = TempFileGuard::new("wa_sticker_in", "png");
    let out_guard = TempFileGuard::new("wa_sticker_out", "webp");

    if std::fs::write(in_guard.path(), &png_bytes).is_ok() {
        let status = cmd_no_window("ffmpeg")
            .args([
                "-y",
                "-loglevel",
                "error",
                "-i",
                &in_guard.path().to_string_lossy(),
                "-c:v",
                "libwebp",
                "-lossless",
                "0",
                "-quality",
                "80",
                "-compression_level",
                "4",
                "-preset",
                "picture",
                "-an",
                &out_guard.path().to_string_lossy(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();

        if let Ok(s) = status
            && s.success()
            && let Ok(bytes) = std::fs::read(out_guard.path())
            && bytes.len() >= 12
            && &bytes[0..4] == b"RIFF"
            && &bytes[8..12] == b"WEBP"
        {
            return Ok(bytes);
        }
    }

    // Fallback to pure-Rust lossless WebP encoder in `image` crate (supports Rgba8).
    let mut buf = Vec::new();
    let encoder = WebPEncoder::new_lossless(&mut buf);
    encoder
        .encode(
            rgba.as_raw(),
            rgba.width(),
            rgba.height(),
            ExtendedColorType::Rgba8,
        )
        .context("falha ao codificar sticker WebP")?;
    Ok(buf)
}

pub fn prepare_image_for_upload(path: &Path) -> anyhow::Result<PreparedImageUpload> {
    let decoded = ImageReader::open(path)
        .with_context(|| format!("falha ao abrir imagem {}", path.display()))?
        .with_guessed_format()
        .with_context(|| format!("formato inválido para {}", path.display()))?
        .decode()
        .with_context(|| format!("falha ao decodificar imagem {}", path.display()))?;

    let resized = resize_to_fit(&decoded, MAX_IMAGE_SIDE, FilterType::Lanczos3);
    let width = resized.width();
    let height = resized.height();

    let (bytes, mimetype) = if has_transparent_pixels(&resized) {
        let png = encode_png_rgba(&resized.to_rgba8())?;
        (png, "image/png".to_string())
    } else {
        let jpg = encode_jpeg(&resized, 85)?;
        (jpg, "image/jpeg".to_string())
    };

    let thumb = resize_to_fit(&resized, IMAGE_THUMB_SIDE, FilterType::Triangle);
    let jpeg_thumbnail = encode_jpeg(&thumb, 72)?;

    Ok(PreparedImageUpload {
        bytes,
        mimetype,
        width,
        height,
        jpeg_thumbnail,
    })
}

pub fn prepare_sticker_for_upload(path: &Path) -> anyhow::Result<PreparedStickerUpload> {
    let raw = std::fs::read(path)
        .with_context(|| format!("falha ao ler figurinha {}", path.display()))?;

    let is_webp = image::guess_format(&raw).ok() == Some(ImageFormat::WebP)
        || path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("webp"));

    if is_webp
        && let Ok(decoder) = WebPDecoder::new(Cursor::new(&raw))
    {
        let has_anim = decoder.has_animation();
        let (w, h) = image::ImageDecoder::dimensions(&decoder);

        if has_anim {
            let mut frames = decoder.into_frames();
            let first_rgba = frames
                .next()
                .transpose()
                .context("falha ao decodificar primeiro frame do WebP animado")?
                .map(|f| f.into_buffer())
                .ok_or_else(|| anyhow::anyhow!("WebP animado sem frames"))?;
            drop(frames);
            let thumb_img = resize_to_fit(
                &DynamicImage::ImageRgba8(first_rgba),
                STICKER_THUMB_SIDE,
                FilterType::Triangle,
            );
            let png_thumbnail = encode_png_rgba(&thumb_img.to_rgba8())?;
            return Ok(PreparedStickerUpload {
                bytes: raw,
                width: w,
                height: h,
                is_animated: true,
                png_thumbnail,
            });
        }

        if w == STICKER_CANVAS_SIDE && h == STICKER_CANVAS_SIDE {
            let img = image::load_from_memory_with_format(&raw, ImageFormat::WebP)
                .context("falha ao decodificar WebP estático")?;
            let thumb_img = resize_to_fit(&img, STICKER_THUMB_SIDE, FilterType::Triangle);
            let png_thumbnail = encode_png_rgba(&thumb_img.to_rgba8())?;
            return Ok(PreparedStickerUpload {
                bytes: raw,
                width: w,
                height: h,
                is_animated: false,
                png_thumbnail,
            });
        }
    }

    let decoded = image::load_from_memory(&raw)
        .with_context(|| format!("falha ao decodificar imagem de figurinha {}", path.display()))?;
    let fitted = resize_to_fit(&decoded, STICKER_CANVAS_SIDE, FilterType::Lanczos3).to_rgba8();

    let mut canvas = RgbaImage::from_pixel(
        STICKER_CANVAS_SIDE,
        STICKER_CANVAS_SIDE,
        Rgba([0, 0, 0, 0]),
    );
    let offset_x = (STICKER_CANVAS_SIDE.saturating_sub(fitted.width())) / 2;
    let offset_y = (STICKER_CANVAS_SIDE.saturating_sub(fitted.height())) / 2;
    imageops::overlay(&mut canvas, &fitted, offset_x as i64, offset_y as i64);

    let bytes = encode_webp_with_ffmpeg_or_lossless(&canvas)?;
    let thumb_img = resize_to_fit(
        &DynamicImage::ImageRgba8(canvas),
        STICKER_THUMB_SIDE,
        FilterType::Triangle,
    );
    let png_thumbnail = encode_png_rgba(&thumb_img.to_rgba8())?;

    Ok(PreparedStickerUpload {
        bytes,
        width: STICKER_CANVAS_SIDE,
        height: STICKER_CANVAS_SIDE,
        is_animated: false,
        png_thumbnail,
    })
}

#[derive(Debug, Default)]
struct VideoProbeInfo {
    width: u32,
    height: u32,
    duration_secs: f64,
    video_codec: Option<String>,
    audio_codec: Option<String>,
    format_name: Option<String>,
}

fn probe_video_file(path: &Path) -> anyhow::Result<VideoProbeInfo> {
    let output = cmd_no_window("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_type,codec_name,width,height:format=format_name,duration",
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
    let mut info = VideoProbeInfo::default();
    for line in stdout.lines() {
        let mut fields = line.split('|');
        let kind = fields.next().unwrap_or("");
        if kind.starts_with("codec_type=") || line.contains("codec_type=") {
            let mut codec_type = "";
            let mut codec_name = None;
            let mut width = None;
            let mut height = None;
            for part in line.split('|') {
                if let Some((k, v)) = part.split_once('=') {
                    match k {
                        "codec_type" => codec_type = v,
                        "codec_name" => codec_name = Some(v.to_ascii_lowercase()),
                        "width" => width = v.parse::<u32>().ok(),
                        "height" => height = v.parse::<u32>().ok(),
                        _ => {}
                    }
                }
            }
            match codec_type {
                "video" if info.video_codec.is_none() => {
                    info.video_codec = codec_name;
                    if let Some(w) = width {
                        info.width = w;
                    }
                    if let Some(h) = height {
                        info.height = h;
                    }
                }
                "audio" if info.audio_codec.is_none() => {
                    info.audio_codec = codec_name;
                }
                _ => {}
            }
        } else {
            for part in line.split('|') {
                if let Some((k, v)) = part.split_once('=') {
                    match k {
                        "format_name" => info.format_name = Some(v.to_ascii_lowercase()),
                        "duration" => {
                            if let Ok(d) = v.parse::<f64>()
                                && d.is_finite()
                                && d >= 0.0
                            {
                                info.duration_secs = d;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    Ok(info)
}

fn extract_poster_bytes(video_path: &Path, seek_secs: f64, max_width: u32) -> Option<Vec<u8>> {
    let seek_arg = format!("{seek_secs:.3}");
    let scale_arg = format!("scale='min({max_width},iw)':-2");
    let output = cmd_no_window("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-ss",
            &seek_arg,
            "-i",
            &video_path.to_string_lossy(),
            "-vf",
            &scale_arg,
            "-frames:v",
            "1",
            "-q:v",
            "4",
            "-f",
            "image2pipe",
            "-vcodec",
            "mjpeg",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;

    if output.status.success() && output.stdout.len() > 32 && output.stdout.starts_with(&[0xFF, 0xD8]) {
        Some(output.stdout)
    } else {
        None
    }
}

pub fn prepare_video_for_upload(path: &Path) -> anyhow::Result<PreparedVideoUpload> {
    anyhow::ensure!(path.exists(), "vídeo não encontrado: {}", path.display());
    let probe = probe_video_file(path)?;

    let is_mp4_ext = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("mp4"));
    let is_mp4_fmt = probe
        .format_name
        .as_deref()
        .is_some_and(|f| f.contains("mp4"));
    let is_h264 = probe.video_codec.as_deref() == Some("h264");
    let is_aac_or_silent = matches!(probe.audio_codec.as_deref(), None | Some("aac"));

    let (bytes, final_probe) = if is_mp4_ext && is_mp4_fmt && is_h264 && is_aac_or_silent {
        let data = std::fs::read(path)
            .with_context(|| format!("falha ao ler vídeo {}", path.display()))?;
        (data, probe)
    } else {
        let out_guard = TempFileGuard::new("wa_video_transcode", "mp4");
        let mut cmd = cmd_no_window("ffmpeg");
        cmd.args([
            "-y",
            "-loglevel",
            "error",
            "-i",
            &path.to_string_lossy(),
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-crf",
            "23",
            "-pix_fmt",
            "yuv420p",
            "-vf",
            "scale='trunc(iw/2)*2':'trunc(ih/2)*2'",
        ]);
        if probe.audio_codec.is_some() {
            cmd.args(["-c:a", "aac", "-b:a", "128k"]);
        } else {
            cmd.arg("-an");
        }
        cmd.args([
            "-movflags",
            "+faststart",
            &out_guard.path().to_string_lossy(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

        let output = cmd.output().context("falha ao executar ffmpeg para vídeo")?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            anyhow::bail!("ffmpeg falhou ao converter vídeo: {}", stderr.trim());
        }
        let data = std::fs::read(out_guard.path()).context("falha ao ler vídeo convertido")?;
        let final_probe = probe_video_file(out_guard.path()).unwrap_or(probe);
        (data, final_probe)
    };

    let poster_source = if final_probe.duration_secs >= 0.5 {
        0.5
    } else {
        0.0
    };
    let jpeg_thumbnail = extract_poster_bytes(path, poster_source, 320)
        .or_else(|| {
            if poster_source > 0.0 {
                extract_poster_bytes(path, 0.0, 320)
            } else {
                None
            }
        })
        .unwrap_or_default();

    Ok(PreparedVideoUpload {
        bytes,
        mimetype: "video/mp4".to_string(),
        width: final_probe.width,
        height: final_probe.height,
        duration_secs: final_probe.duration_secs.round().max(0.0) as u32,
        jpeg_thumbnail,
    })
}

fn extract_video_poster_in(
    base: &Path,
    video_path: &Path,
    message_id: &str,
) -> anyhow::Result<Option<String>> {
    if !video_path.exists() {
        return Ok(None);
    }
    let bytes = extract_poster_bytes(video_path, 0.5, 480)
        .or_else(|| extract_poster_bytes(video_path, 0.0, 480));
    match bytes {
        Some(jpg) => {
            let saved = save_thumbnail_in(base, message_id, &jpg)?;
            Ok(Some(saved))
        }
        None => Ok(None),
    }
}

pub fn extract_video_poster(
    video_path: &Path,
    message_id: &str,
) -> anyhow::Result<Option<String>> {
    extract_video_poster_in(&crate::paths::media_cache_dir(), video_path, message_id)
}

pub fn decode_animated_webp(
    path: &Path,
    max_frames: usize,
) -> anyhow::Result<Vec<AnimatedFrame>> {
    let cap = max_frames.clamp(1, ANIMATED_WEBP_HARD_CAP);
    let file = File::open(path)
        .with_context(|| format!("falha ao abrir WebP {}", path.display()))?;
    let decoder = WebPDecoder::new(BufReader::new(file))
        .with_context(|| format!("falha ao inicializar decodificador WebP {}", path.display()))?;

    if !decoder.has_animation() {
        let mut raw_buf = vec![0u8; image::ImageDecoder::total_bytes(&decoder) as usize];
        let (w, h) = image::ImageDecoder::dimensions(&decoder);
        let color = image::ImageDecoder::color_type(&decoder);
        image::ImageDecoder::read_image(decoder, &mut raw_buf)
            .with_context(|| format!("falha ao ler WebP estático {}", path.display()))?;
        let dyn_img = match color {
            image::ColorType::Rgba8 => RgbaImage::from_raw(w, h, raw_buf)
                .map(DynamicImage::ImageRgba8)
                .ok_or_else(|| anyhow::anyhow!("buffer RGBA inválido para WebP"))?,
            image::ColorType::Rgb8 => image::RgbImage::from_raw(w, h, raw_buf)
                .map(DynamicImage::ImageRgb8)
                .ok_or_else(|| anyhow::anyhow!("buffer RGB inválido para WebP"))?,
            _ => anyhow::bail!("color type WebP não suportado: {color:?}"),
        };
        let scaled = resize_to_fit(&dyn_img, ANIMATED_WEBP_MAX_SIDE, FilterType::Triangle).to_rgba8();
        let (sw, sh) = scaled.dimensions();
        return Ok(vec![AnimatedFrame {
            rgba: scaled.into_raw(),
            width: sw,
            height: sh,
            delay_ms: 1000,
        }]);
    }

    let mut out = Vec::new();
    for frame_res in decoder.into_frames().take(cap) {
        let frame = frame_res.context("falha ao decodificar frame do WebP animado")?;
        let (num, den) = frame.delay().numer_denom_ms();
        let raw_ms = if den == 0 {
            100
        } else {
            (num as f64 / den as f64).round() as u64
        };
        let delay_ms = raw_ms.clamp(MIN_FRAME_DELAY_MS, MAX_FRAME_DELAY_MS);
        let buf = frame.into_buffer();
        let scaled = if buf.width() > ANIMATED_WEBP_MAX_SIDE || buf.height() > ANIMATED_WEBP_MAX_SIDE
        {
            DynamicImage::ImageRgba8(buf)
                .resize(
                    ANIMATED_WEBP_MAX_SIDE,
                    ANIMATED_WEBP_MAX_SIDE,
                    FilterType::Triangle,
                )
                .to_rgba8()
        } else {
            buf
        };
        let (sw, sh) = scaled.dimensions();
        out.push(AnimatedFrame {
            rgba: scaled.into_raw(),
            width: sw,
            height: sh,
            delay_ms,
        });
    }

    anyhow::ensure!(!out.is_empty(), "WebP animado não contém frames decodificáveis");
    Ok(out)
}

const MAX_DOCUMENT_BYTES: u64 = 100 * 1024 * 1024; // 100 MB
const WAVEFORM_BARS: usize = 64;

fn mimetype_from_extension(ext: &str) -> &'static str {
    match ext.to_ascii_lowercase().as_str() {
        "pdf" => "application/pdf",
        "txt" | "log" | "md" => "text/plain",
        "csv" => "text/csv",
        "json" => "application/json",
        "xml" => "application/xml",
        "html" | "htm" => "text/html",
        "zip" => "application/zip",
        "rar" => "application/vnd.rar",
        "7z" => "application/x-7z-compressed",
        "gz" => "application/gzip",
        "tar" => "application/x-tar",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "odt" => "application/vnd.oasis.opendocument.text",
        "ods" => "application/vnd.oasis.opendocument.spreadsheet",
        "odp" => "application/vnd.oasis.opendocument.presentation",
        "rtf" => "application/rtf",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "mp3" => "audio/mpeg",
        "ogg" | "opus" => "audio/ogg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "aac" => "audio/aac",
        "flac" => "audio/flac",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "avi" => "video/x-msvideo",
        "apk" => "application/vnd.android.package-archive",
        _ => "application/octet-stream",
    }
}

#[allow(dead_code)]
pub fn prepare_document_for_upload(path: &Path) -> anyhow::Result<PreparedDocumentUpload> {
    anyhow::ensure!(path.exists(), "documento não encontrado: {}", path.display());
    let meta = std::fs::metadata(path)
        .with_context(|| format!("falha ao ler metadados de {}", path.display()))?;
    anyhow::ensure!(
        meta.is_file(),
        "caminho de documento não é um arquivo: {}",
        path.display()
    );
    anyhow::ensure!(
        meta.len() <= MAX_DOCUMENT_BYTES,
        "documento excede o limite máximo de 100 MB: {} ({} bytes)",
        path.display(),
        meta.len()
    );

    let bytes = std::fs::read(path)
        .with_context(|| format!("falha ao ler documento {}", path.display()))?;
    anyhow::ensure!(
        bytes.len() as u64 <= MAX_DOCUMENT_BYTES,
        "documento excede o limite máximo de 100 MB"
    );

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("documento")
        .to_string();

    let mimetype = path
        .extension()
        .and_then(|e| e.to_str())
        .map(mimetype_from_extension)
        .unwrap_or("application/octet-stream")
        .to_string();

    Ok(PreparedDocumentUpload {
        bytes,
        file_name,
        mimetype,
    })
}

#[allow(dead_code)]
pub fn extract_audio_waveform(path: &Path) -> anyhow::Result<Vec<u8>> {
    anyhow::ensure!(
        path.exists(),
        "arquivo de áudio não encontrado: {}",
        path.display()
    );

    let output = cmd_no_window("ffmpeg")
        .args([
            "-v",
            "error",
            "-i",
            &path.to_string_lossy(),
            "-vn",
            "-ac",
            "1",
            "-ar",
            "8000",
            "-f",
            "f32le",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .context("falha ao executar ffmpeg para extrair waveform")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("ffmpeg falhou ao extrair waveform: {}", stderr.trim());
    }

    let samples: Vec<f32> = output
        .stdout
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect();

    Ok(crate::audio::compute_waveform_bars(&samples, WAVEFORM_BARS))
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
                "wa_media_test_{label}_{}_{}",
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

    #[test]
    fn sanitize_and_target_path_prevent_traversal_and_dedupe_ext() {
        let base = Path::new("cache_root");
        let p1 = target_media_path_in(base, ChatMediaKind::Image, "../../evil\\id:123", "image/jpeg");
        assert_eq!(p1, base.join("images").join("______evil_id_123.jpg"));

        let p2 = target_media_path_in(
            base,
            ChatMediaKind::Video,
            "msg_42",
            "video/quicktime; codecs=hvc1",
        );
        assert_eq!(p2, base.join("videos").join("msg_42.mov"));

        let p3 = target_media_path_in(base, ChatMediaKind::Video, "msg_99", "video/x-matroska");
        assert_eq!(p3, base.join("videos").join("msg_99.mkv"));

        let p4 = target_media_path_in(base, ChatMediaKind::Sticker, "stk/1", "image/webp");
        assert_eq!(p4, base.join("stickers").join("stk_1.webp"));

        let p5 = target_media_path_in(base, ChatMediaKind::Image, "...", "image/png");
        assert_eq!(p5, base.join("images").join("item.png"));
    }

    #[test]
    fn save_thumbnail_and_media_bytes_in_tempdir() {
        let tmp = TempDir::new("save");
        ensure_cache_dirs_in(&tmp.path).unwrap();

        let png_sig = b"\x89PNG\r\n\x1a\npayload";
        let thumb_png = save_thumbnail_in(&tmp.path, "abc/../1", png_sig).unwrap();
        assert!(thumb_png.ends_with(".png"));
        assert_eq!(std::fs::read(&thumb_png).unwrap(), png_sig);

        let jpg_sig = b"\xff\xd8\xff\xe0jpeg";
        let thumb_jpg = save_thumbnail_in(&tmp.path, "abc2", jpg_sig).unwrap();
        assert!(thumb_jpg.ends_with(".jpg"));
        assert_eq!(std::fs::read(&thumb_jpg).unwrap(), jpg_sig);

        let saved_vid = save_media_bytes_in(
            &tmp.path,
            ChatMediaKind::Video,
            "vid_01",
            "video/mp4",
            b"fake-mp4-bytes",
        )
        .unwrap();
        assert!(saved_vid.ends_with("vid_01.mp4"));
        assert_eq!(std::fs::read(&saved_vid).unwrap(), b"fake-mp4-bytes");
    }

    #[test]
    fn prepare_image_resizes_and_generates_thumbnail() {
        let tmp = TempDir::new("img");
        let src = tmp.path.join("big.png");
        let img = image::RgbImage::from_fn(2400, 1200, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])
        });
        DynamicImage::ImageRgb8(img).save(&src).unwrap();

        let prep = prepare_image_for_upload(&src).unwrap();
        assert_eq!(prep.mimetype, "image/jpeg");
        assert_eq!(prep.width, 1600);
        assert_eq!(prep.height, 800);
        assert!(prep.bytes.starts_with(&[0xFF, 0xD8]));
        assert!(prep.jpeg_thumbnail.starts_with(&[0xFF, 0xD8]));

        let thumb = image::load_from_memory(&prep.jpeg_thumbnail).unwrap();
        assert!(thumb.width() <= 200 && thumb.height() <= 200);
    }

    #[test]
    fn prepare_sticker_pads_transparent_png_to_512_webp() {
        let tmp = TempDir::new("stk");
        let src = tmp.path.join("rect.png");
        let rgba = RgbaImage::from_fn(300, 150, |x, _| {
            if x < 150 {
                Rgba([255, 64, 64, 255])
            } else {
                Rgba([0, 0, 0, 0])
            }
        });
        rgba.save(&src).unwrap();

        let prep = prepare_sticker_for_upload(&src).unwrap();
        assert_eq!(prep.width, 512);
        assert_eq!(prep.height, 512);
        assert!(!prep.is_animated);
        assert!(prep.bytes.len() >= 12 && &prep.bytes[0..4] == b"RIFF" && &prep.bytes[8..12] == b"WEBP");
        assert!(prep.png_thumbnail.starts_with(b"\x89PNG\r\n\x1a\n"));

        let decoded = image::load_from_memory_with_format(&prep.bytes, ImageFormat::WebP).unwrap();
        assert_eq!(decoded.width(), 512);
        assert_eq!(decoded.height(), 512);
        // Top padding area should remain transparent.
        let top_pixel = decoded.to_rgba8().get_pixel(256, 10).0;
        assert!(top_pixel[3] < 16, "expected transparent top padding, got {top_pixel:?}");
    }

    #[test]
    fn decode_animated_webp_static_fallback_and_invalid_error() {
        let tmp = TempDir::new("webp");
        let static_webp = tmp.path.join("static.webp");
        let rgba = RgbaImage::from_pixel(320, 240, Rgba([20, 180, 90, 255]));
        let mut buf = Vec::new();
        WebPEncoder::new_lossless(&mut buf)
            .encode(rgba.as_raw(), 320, 240, ExtendedColorType::Rgba8)
            .unwrap();
        std::fs::write(&static_webp, &buf).unwrap();

        let frames = decode_animated_webp(&static_webp, 60).unwrap();
        assert_eq!(frames.len(), 1);
        assert!(frames[0].width <= 160 && frames[0].height <= 160);
        assert_eq!(
            frames[0].rgba.len(),
            (frames[0].width * frames[0].height * 4) as usize
        );

        let bad = tmp.path.join("bad.webp");
        std::fs::write(&bad, b"not a webp").unwrap();
        assert!(decode_animated_webp(&bad, 10).is_err());
    }

    #[test]
    fn prepare_and_extract_poster_from_synthetic_video() {
        let tmp = TempDir::new("vid");
        let src = tmp.path.join("clip.mp4");
        let status = cmd_no_window("ffmpeg")
            .args([
                "-y",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=green:s=320x240:d=0.8",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=0.8",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                &src.to_string_lossy(),
            ])
            .status()
            .expect("ffmpeg must be installed");
        assert!(status.success());

        let prep = prepare_video_for_upload(&src).unwrap();
        assert_eq!(prep.mimetype, "video/mp4");
        assert_eq!(prep.width, 320);
        assert_eq!(prep.height, 240);
        assert!(!prep.bytes.is_empty());
        assert!(prep.jpeg_thumbnail.starts_with(&[0xFF, 0xD8]));

        let poster = extract_video_poster_in(&tmp.path, &src, "msg_v1").unwrap();
        let poster_path = poster.expect("expected poster path");
        assert!(Path::new(&poster_path).exists());
        assert!(std::fs::read(&poster_path).unwrap().starts_with(&[0xFF, 0xD8]));
    }

    #[test]
    fn target_media_path_handles_audio_and_document_extensions() {
        let base = Path::new("cache_root");
        assert_eq!(
            target_media_path_in(base, ChatMediaKind::Audio, "a1", "audio/ogg; codecs=opus"),
            base.join("audio").join("a1.ogg")
        );
        assert_eq!(
            target_media_path_in(base, ChatMediaKind::Audio, "a2", "audio/mpeg"),
            base.join("audio").join("a2.mp3")
        );
        assert_eq!(
            target_media_path_in(base, ChatMediaKind::Audio, "a3", "audio/mp4"),
            base.join("audio").join("a3.m4a")
        );
        assert_eq!(
            target_media_path_in(base, ChatMediaKind::Audio, "a4", "audio/wav"),
            base.join("audio").join("a4.wav")
        );
        assert_eq!(
            target_media_path_in(base, ChatMediaKind::Audio, "a5", "audio/aac"),
            base.join("audio").join("a5.aac")
        );

        assert_eq!(
            target_media_path_in(base, ChatMediaKind::Document, "d1", "application/pdf"),
            base.join("docs").join("d1.pdf")
        );
        assert_eq!(
            target_media_path_in(base, ChatMediaKind::Document, "d2", "application/zip"),
            base.join("docs").join("d2.zip")
        );
        assert_eq!(
            target_media_path_in(
                base,
                ChatMediaKind::Document,
                "d3",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
            ),
            base.join("docs").join("d3.docx")
        );
        assert_eq!(
            target_media_path_in(
                base,
                ChatMediaKind::Document,
                "d4",
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
            ),
            base.join("docs").join("d4.xlsx")
        );
        assert_eq!(
            target_media_path_in(base, ChatMediaKind::Document, "d5", "text/plain"),
            base.join("docs").join("d5.txt")
        );
        assert_eq!(
            target_media_path_in(base, ChatMediaKind::Document, "d6", "unknown/type"),
            base.join("docs").join("d6.bin")
        );
    }

    #[test]
    fn ensure_cache_dirs_creates_audio_and_docs() {
        let tmp = TempDir::new("dirs");
        ensure_cache_dirs_in(&tmp.path).unwrap();
        assert!(tmp.path.join("thumbs").is_dir());
        assert!(tmp.path.join("images").is_dir());
        assert!(tmp.path.join("stickers").is_dir());
        assert!(tmp.path.join("videos").is_dir());
        assert!(tmp.path.join("audio").is_dir());
        assert!(tmp.path.join("docs").is_dir());
    }

    #[test]
    fn prepare_document_for_upload_pdf_and_txt() {
        let tmp = TempDir::new("doc");
        let pdf_path = tmp.path.join("relatorio.pdf");
        std::fs::write(&pdf_path, b"%PDF-1.4 fake content").unwrap();
        let pdf = prepare_document_for_upload(&pdf_path).unwrap();
        assert_eq!(pdf.file_name, "relatorio.pdf");
        assert_eq!(pdf.mimetype, "application/pdf");
        assert_eq!(pdf.bytes, b"%PDF-1.4 fake content");

        let txt_path = tmp.path.join("notas.txt");
        std::fs::write(&txt_path, b"ola mundo").unwrap();
        let txt = prepare_document_for_upload(&txt_path).unwrap();
        assert_eq!(txt.file_name, "notas.txt");
        assert_eq!(txt.mimetype, "text/plain");
        assert_eq!(txt.bytes, b"ola mundo");

        let unknown_path = tmp.path.join("dados.xyz");
        std::fs::write(&unknown_path, b"\x01\x02\x03").unwrap();
        let unknown = prepare_document_for_upload(&unknown_path).unwrap();
        assert_eq!(unknown.mimetype, "application/octet-stream");
    }

    #[test]
    fn extract_audio_waveform_returns_64_bars_with_peaks() {
        let tmp = TempDir::new("waveform");
        let ogg = tmp.path.join("tone.ogg");
        let status = cmd_no_window("ffmpeg")
            .args([
                "-y",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=523:duration=1.0",
                "-c:a",
                "libopus",
                "-b:a",
                "32k",
                "-ar",
                "48000",
                "-ac",
                "1",
                &ogg.to_string_lossy(),
            ])
            .status()
            .expect("ffmpeg must be installed");
        assert!(status.success());

        let bars = extract_audio_waveform(&ogg).unwrap();
        assert_eq!(bars.len(), 64);
        assert!(bars.iter().all(|&b| b <= 100));
        assert!(bars.iter().any(|&b| b > 0), "expected non-zero waveform peaks");
    }
}
