#![allow(dead_code)]

use std::path::{Path, PathBuf};

#[allow(unused_imports)]
use rfd as _;

use crate::models::ChatMediaKind;

pub const MEDIA_CACHE_DIR: &str = "media_cache";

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

#[derive(Debug, Clone)]
pub struct AnimatedFrame {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub delay_ms: u64,
}

pub fn ensure_cache_dirs() -> anyhow::Result<()> {
    let base = Path::new(MEDIA_CACHE_DIR);
    std::fs::create_dir_all(base.join("thumbs"))?;
    std::fs::create_dir_all(base.join("images"))?;
    std::fs::create_dir_all(base.join("stickers"))?;
    std::fs::create_dir_all(base.join("videos"))?;
    Ok(())
}

pub fn save_thumbnail(_message_id: &str, _bytes: &[u8]) -> anyhow::Result<String> {
    anyhow::bail!("media::save_thumbnail ainda não implementado")
}

pub fn target_media_path(kind: ChatMediaKind, message_id: &str, mimetype: &str) -> PathBuf {
    let subdir = match kind {
        ChatMediaKind::Image => "images",
        ChatMediaKind::Sticker => "stickers",
        ChatMediaKind::Video => "videos",
        ChatMediaKind::Audio => "audio",
        ChatMediaKind::Document => "docs",
        ChatMediaKind::Album => "images",
    };
    let ext = match mimetype {
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "video/mp4" => "mp4",
        "video/quicktime" => "mov",
        "video/webm" => "webm",
        _ => match kind {
            ChatMediaKind::Image | ChatMediaKind::Album => "jpg",
            ChatMediaKind::Sticker => "webp",
            ChatMediaKind::Video => "mp4",
            ChatMediaKind::Audio => "ogg",
            ChatMediaKind::Document => "bin",
        },
    };
    let safe_id: String = message_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    Path::new(MEDIA_CACHE_DIR)
        .join(subdir)
        .join(format!("{safe_id}.{ext}"))
}

pub fn save_media_bytes(
    _kind: ChatMediaKind,
    _message_id: &str,
    _mimetype: &str,
    _bytes: &[u8],
) -> anyhow::Result<String> {
    anyhow::bail!("media::save_media_bytes ainda não implementado")
}

pub fn prepare_image_for_upload(_path: &Path) -> anyhow::Result<PreparedImageUpload> {
    anyhow::bail!("media::prepare_image_for_upload ainda não implementado")
}

pub fn prepare_sticker_for_upload(_path: &Path) -> anyhow::Result<PreparedStickerUpload> {
    anyhow::bail!("media::prepare_sticker_for_upload ainda não implementado")
}

pub fn prepare_video_for_upload(_path: &Path) -> anyhow::Result<PreparedVideoUpload> {
    anyhow::bail!("media::prepare_video_for_upload ainda não implementado")
}

pub fn extract_video_poster(
    _video_path: &Path,
    _message_id: &str,
) -> anyhow::Result<Option<String>> {
    Ok(None)
}

pub fn decode_animated_webp(
    _path: &Path,
    _max_frames: usize,
) -> anyhow::Result<Vec<AnimatedFrame>> {
    anyhow::bail!("media::decode_animated_webp ainda não implementado")
}
