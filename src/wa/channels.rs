use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinSet;
use whatsapp_rust::download::{DownloadLimits, DownloadParams, MediaType};
use whatsapp_rust::http::HttpRequest;
use whatsapp_rust::media::{ImageOptions, VideoOptions};
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::types::message::EditAttribute;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{
    NewsletterMediaType, NewsletterMessage, NewsletterMetadata, NewsletterVerification,
    UploadOptions,
};

use crate::avatars;
use crate::formatting;
use crate::media;
use crate::models::{
    ChannelPost, ChannelSummary, ChatMediaKind, ChatMessage, MessageReceiptStatus, WaEvent,
};
use crate::storage::{AppStorage, StoredMediaRecord};

use super::media::{InFlightMediaGuard, friendly_download_error};
use super::proto::*;
use super::write_batching::{StorageWriteOp, WriteBatcher};
use super::{NEWSLETTER_TIMEOUT_SECS, PIC_LOOKUP_TIMEOUT_SECS, WA_MEDIA_HOST, WA_MMG_HOST};

pub(super) fn channel_media_fallback_label(kind: Option<ChatMediaKind>) -> &'static str {
    match kind {
        Some(ChatMediaKind::Image) => "[Imagem]",
        Some(ChatMediaKind::Video) => "[Vídeo]",
        Some(ChatMediaKind::Audio) => "[Áudio]",
        Some(ChatMediaKind::Document) => "[Documento]",
        Some(ChatMediaKind::Sticker) => "[Figurinha]",
        Some(ChatMediaKind::Album) => "[Álbum]",
        None => "",
    }
}

pub(super) fn channel_post_from_chat_message(
    msg: &ChatMessage,
    media_rec: Option<&StoredMediaRecord>,
) -> ChannelPost {
    ChannelPost {
        channel_jid: msg.chat_jid.clone(),
        id: msg.id.clone(),
        server_id: None,
        body: msg.body.clone(),
        timestamp: msg.timestamp,
        media_kind: media_rec
            .map(|m| m.kind)
            .or_else(|| msg.media.as_ref().map(|m| m.kind)),
        local_path: media_rec
            .and_then(|m| m.local_path.clone())
            .or_else(|| msg.media.as_ref().and_then(|m| m.local_path.clone())),
        thumb_path: media_rec
            .and_then(|m| m.thumb_path.clone())
            .or_else(|| msg.media.as_ref().and_then(|m| m.thumb_path.clone())),
        views_count: 0,
        reactions: Vec::new(),
        direct_path: None,
        file_sha256: None,
        file_length: None,
        mimetype: None,
        my_reaction: None,
    }
}

pub(super) fn is_valid_cached_image(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.len() > 0) && ::image::image_dimensions(path).is_ok()
}

pub(super) async fn download_channel_avatar(
    client: &Client,
    storage: &Arc<Mutex<AppStorage>>,
    evt_tx: &mpsc::UnboundedSender<WaEvent>,
    jid: &str,
    picture_url: Option<&str>,
    preview_url: Option<&str>,
) -> Option<String> {
    let cached = avatars::avatar_file_path(jid, "nl");
    if cached.exists() {
        if is_valid_cached_image(&cached) {
            let path_str = cached.to_string_lossy().to_string();
            let needs_db_sync = storage
                .lock()
                .ok()
                .and_then(|s| s.get_avatar_cache(jid).ok().flatten())
                .and_then(|e| e.file_path)
                .as_deref()
                != Some(path_str.as_str());
            if needs_db_sync && let Ok(store) = storage.lock() {
                let _ = store.set_avatar_found(jid, "nl", &path_str, Utc::now().timestamp());
            }
            return Some(path_str);
        }
        tracing::warn!("Avatar de canal corrompido/inválido em cache ({}), removendo para rebaixar", cached.display());
        let _ = std::fs::remove_file(&cached);
    }

    let mut candidates: Vec<&str> = Vec::with_capacity(2);
    if let Some(u) = picture_url.map(str::trim).filter(|s| !s.is_empty()) {
        candidates.push(u);
    }
    if let Some(u) = preview_url.map(str::trim).filter(|s| !s.is_empty())
        && !candidates.contains(&u)
    {
        candidates.push(u);
    }

    for raw_url in candidates {
        let full_url = if raw_url.starts_with('/') {
            format!("{WA_MEDIA_HOST}{raw_url}")
        } else {
            raw_url.to_string()
        };
        let resp = match tokio::time::timeout(
            Duration::from_secs(PIC_LOOKUP_TIMEOUT_SECS),
            client.http_client().execute(HttpRequest::get(&full_url)),
        )
        .await
        {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                tracing::warn!("Falha ao baixar avatar do canal {jid} ({full_url}): {e}");
                continue;
            }
            Err(_) => {
                tracing::warn!("Timeout ao baixar avatar do canal {jid} ({full_url})");
                continue;
            }
        };
        if resp.status_code != 200 || resp.body.is_empty() {
            tracing::warn!(
                "Avatar do canal {jid} retornou status={} bytes={} url={full_url}",
                resp.status_code,
                resp.body.len()
            );
            continue;
        }
        let jid_owned = jid.to_string();
        let bytes = resp.body;
        match tokio::task::spawn_blocking(move || {
            avatars::save_circular_avatar(&jid_owned, "nl", &bytes)
        })
        .await
        {
            Ok(Ok(path)) => {
                let path_str = path.to_string_lossy().to_string();
                if let Ok(store) = storage.lock() {
                    let _ = store.set_avatar_found(jid, "nl", &path_str, Utc::now().timestamp());
                }
                let _ = evt_tx.send(WaEvent::AvatarUpdated {
                    jid: jid.to_string(),
                    path: Some(path_str.clone()),
                });
                return Some(path_str);
            }
            Ok(Err(e)) => {
                tracing::warn!("Falha ao decodificar/salvar avatar do canal {jid}: {e}");
            }
            Err(e) => {
                tracing::warn!("Falha ao processar avatar do canal {jid}: {e}");
            }
        }
    }
    None
}

pub(super) fn channel_summary_from_metadata(
    meta: &NewsletterMetadata,
    avatar_path: Option<String>,
) -> ChannelSummary {
    ChannelSummary {
        jid: meta.jid.to_string(),
        name: meta.name.clone(),
        description: meta.description.clone().filter(|s| !s.trim().is_empty()),
        avatar_path,
        subscriber_count: meta.subscriber_count,
        is_muted: meta.muted.unwrap_or(false),
        is_verified: matches!(meta.verification, NewsletterVerification::Verified),
        last_message: String::new(),
        last_timestamp: 0,
        unread_count: 0,
    }
}

#[derive(Debug, Default)]
pub(super) struct ChannelMediaMeta {
    direct_path: Option<String>,
    file_sha256: Option<Vec<u8>>,
    file_length: Option<u64>,
    mimetype: Option<String>,
}

pub(super) fn extract_channel_media_meta(msg: &wa::Message) -> ChannelMediaMeta {
    let base = msg.get_base_message();
    if let Some(m) = base.image_message.as_option() {
        return ChannelMediaMeta {
            direct_path: extract_direct_path(m.direct_path.as_deref(), m.url.as_deref()),
            file_sha256: clean_opt_bytes(m.file_sha256.as_ref()),
            file_length: m.file_length,
            mimetype: m
                .mimetype
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
        };
    }
    if let Some(m) = base
        .video_message
        .as_option()
        .or_else(|| base.ptv_message.as_option())
    {
        return ChannelMediaMeta {
            direct_path: extract_direct_path(m.direct_path.as_deref(), m.url.as_deref()),
            file_sha256: clean_opt_bytes(m.file_sha256.as_ref()),
            file_length: m.file_length,
            mimetype: m
                .mimetype
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
        };
    }
    if let Some(m) = base.document_message.as_option() {
        return ChannelMediaMeta {
            direct_path: extract_direct_path(m.direct_path.as_deref(), m.url.as_deref()),
            file_sha256: clean_opt_bytes(m.file_sha256.as_ref()),
            file_length: m.file_length,
            mimetype: m
                .mimetype
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
        };
    }
    ChannelMediaMeta::default()
}

pub(super) fn toggle_channel_reaction_counts(
    reactions: &[(String, u64)],
    old_mine: Option<&str>,
    new_mine: Option<&str>,
) -> Vec<(String, u64)> {
    let old_trimmed = old_mine.map(str::trim).filter(|s| !s.is_empty());
    let new_trimmed = new_mine.map(str::trim).filter(|s| !s.is_empty());
    let mut updated: Vec<(String, u64)> = reactions.to_vec();
    if old_trimmed == new_trimmed {
        return updated;
    }
    if let Some(old_emoji) = old_trimmed {
        if let Some(pos) = updated.iter().position(|(e, _)| e == old_emoji) {
            if updated[pos].1 > 1 {
                updated[pos].1 -= 1;
            } else {
                updated.remove(pos);
            }
        }
    }
    if let Some(new_emoji) = new_trimmed {
        if let Some(entry) = updated.iter_mut().find(|(e, _)| e == new_emoji) {
            entry.1 = entry.1.saturating_add(1);
        } else {
            updated.push((new_emoji.to_string(), 1));
        }
    }
    updated
}

pub(super) fn channel_media_fallback_urls(direct_path: &str) -> Vec<String> {
    let trimmed = direct_path.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        return vec![trimmed.to_string()];
    }
    let path = if trimmed.starts_with('/') {
        trimmed.to_string()
    } else {
        format!("/{trimmed}")
    };
    vec![format!("{WA_MMG_HOST}{path}"), format!("{WA_MEDIA_HOST}{path}")]
}

pub(super) fn write_bytes_streamed_atomic(target: &Path, bytes: &[u8]) -> Result<String, String> {
    if let Some(parent) = target.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let part_name = format!(
        "{}.part",
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("channel_media.bin")
    );
    let part = target.with_file_name(part_name);
    let file = std::fs::File::create(&part)
        .map_err(|e| format!("Falha ao criar arquivo temporário: {e}"))?;
    let mut writer = std::io::BufWriter::with_capacity(256 * 1024, file);
    if let Err(e) = std::io::Write::write_all(&mut writer, bytes) {
        drop(writer);
        let _ = std::fs::remove_file(&part);
        return Err(format!("Falha ao gravar arquivo: {e}"));
    }
    if let Err(e) = std::io::Write::flush(&mut writer) {
        drop(writer);
        let _ = std::fs::remove_file(&part);
        return Err(format!("Falha ao descarregar arquivo em disco: {e}"));
    }
    drop(writer);
    if target.exists() {
        let _ = std::fs::remove_file(target);
    }
    std::fs::rename(&part, target).map_err(|e| {
        let _ = std::fs::remove_file(&part);
        format!("Falha ao salvar arquivo: {e}")
    })?;
    Ok(target.to_string_lossy().to_string())
}

pub(super) fn parse_newsletter_post(channel_jid: &str, msg: &NewsletterMessage) -> Option<ChannelPost> {
    if msg.edit == EditAttribute::AdminRevoke {
        return None;
    }
    let id = msg
        .message_id
        .as_ref()
        .map(ToString::to_string)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("srv_{}", msg.server_id));
    let body = msg
        .message
        .as_ref()
        .and_then(extract_message_body)
        .unwrap_or_default();
    let media_kind = match msg.media_type.as_ref() {
        Some(NewsletterMediaType::Image) => Some(ChatMediaKind::Image),
        Some(
            NewsletterMediaType::Video
            | NewsletterMediaType::Ptv
            | NewsletterMediaType::Gif
            | NewsletterMediaType::MotionVideo,
        ) => Some(ChatMediaKind::Video),
        Some(NewsletterMediaType::Audio | NewsletterMediaType::Ptt) => Some(ChatMediaKind::Audio),
        Some(NewsletterMediaType::Document) => Some(ChatMediaKind::Document),
        Some(
            NewsletterMediaType::Sticker
            | NewsletterMediaType::OnePSticker
            | NewsletterMediaType::AvatarSticker
            | NewsletterMediaType::GenAiSticker
            | NewsletterMediaType::UserCreatedSticker,
        ) => Some(ChatMediaKind::Sticker),
        _ => msg.message.as_ref().and_then(|proto| {
            let base = proto.get_base_message();
            if base.image_message.is_set() {
                Some(ChatMediaKind::Image)
            } else if base.video_message.is_set() || base.ptv_message.is_set() {
                Some(ChatMediaKind::Video)
            } else if base.audio_message.is_set() {
                Some(ChatMediaKind::Audio)
            } else if base.document_message.is_set() {
                Some(ChatMediaKind::Document)
            } else if base.sticker_message.is_set() || base.lottie_sticker_message.is_set() {
                Some(ChatMediaKind::Sticker)
            } else {
                None
            }
        }),
    };
    if body.is_empty() && media_kind.is_none() {
        return None;
    }

    let thumb_path = msg.message.as_ref().and_then(|proto| {
        let base = proto.get_base_message();
        let bytes = base
            .image_message
            .as_option()
            .and_then(|m| m.jpeg_thumbnail.as_deref())
            .or_else(|| {
                base.video_message
                    .as_option()
                    .and_then(|m| m.jpeg_thumbnail.as_deref())
            })
            .or_else(|| {
                base.document_message
                    .as_option()
                    .and_then(|m| m.jpeg_thumbnail.as_deref())
            })
            .filter(|b| !b.is_empty())?;
        media::save_thumbnail(&format!("ch_{id}"), bytes).ok()
    });

    let media_meta = msg
        .message
        .as_ref()
        .map(extract_channel_media_meta)
        .unwrap_or_default();

    let reactions = msg
        .reactions
        .iter()
        .map(|r| (r.code.clone(), r.count))
        .collect();

    Some(ChannelPost {
        id,
        channel_jid: channel_jid.to_string(),
        server_id: Some(msg.server_id as i64),
        body,
        timestamp: msg.timestamp as i64,
        media_kind,
        local_path: None,
        thumb_path,
        views_count: msg.views_count.unwrap_or(0),
        reactions,
        direct_path: media_meta.direct_path,
        file_sha256: media_meta.file_sha256,
        file_length: media_meta.file_length,
        mimetype: media_meta.mimetype,
        my_reaction: None,
    })
}

pub(super) async fn handle_download_channel_media(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    batcher: WriteBatcher,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    in_flight: Arc<Mutex<HashSet<(String, String)>>>,
    sem: Arc<Semaphore>,
    channel_jid: String,
    post_id: String,
    user_initiated: bool,
) {
    let key = (channel_jid.clone(), post_id.clone());
    {
        let Ok(mut guard) = in_flight.lock() else {
            return;
        };
        if !guard.insert(key.clone()) {
            return;
        }
    }
    let _guard = InFlightMediaGuard {
        set: in_flight,
        key,
    };

    let post = storage
        .lock()
        .ok()
        .and_then(|s| s.get_channel_post(&channel_jid, &post_id).ok().flatten());
    let Some(post) = post else {
        tracing::warn!("Canal {channel_jid}/{post_id}: post não encontrado no banco");
        if user_initiated {
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                "Publicação do canal não encontrada.".to_string(),
            ));
        }
        return;
    };

    let is_image = matches!(post.media_kind, Some(ChatMediaKind::Image));
    let is_video = matches!(post.media_kind, Some(ChatMediaKind::Video));
    let is_document = matches!(post.media_kind, Some(ChatMediaKind::Document));
    if let Some(ref lp) = post.local_path
        && !lp.is_empty()
    {
        let path = Path::new(lp);
        let valid = if is_image {
            is_valid_cached_image(path)
        } else {
            path.exists() && std::fs::metadata(path).is_ok_and(|m| m.len() > 0)
        };
        if valid {
            let _ = evt_tx.send(WaEvent::ChannelPostMediaReady {
                channel_jid,
                post_id,
                local_path: lp.clone(),
            });
            return;
        }
    }

    let Some(direct_path) = post
        .direct_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
    else {
        tracing::warn!("Canal {channel_jid}/{post_id}: sem direct_path para download HD");
        if user_initiated {
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                "Mídia deste canal não possui caminho de download disponível.".to_string(),
            ));
        }
        return;
    };

    let Ok(_permit) = sem.acquire_owned().await else {
        return;
    };

    let kind = post.media_kind.unwrap_or(ChatMediaKind::Image);
    let media_type = match kind {
        ChatMediaKind::Video => MediaType::Video,
        ChatMediaKind::Document => MediaType::Document,
        ChatMediaKind::Audio => MediaType::Audio,
        ChatMediaKind::Sticker | ChatMediaKind::Image | ChatMediaKind::Album => MediaType::Image,
    };
    let default_mime = match kind {
        ChatMediaKind::Video => "video/mp4",
        ChatMediaKind::Document => "application/octet-stream",
        ChatMediaKind::Audio => "audio/ogg",
        ChatMediaKind::Sticker => "image/webp",
        ChatMediaKind::Image | ChatMediaKind::Album => "image/jpeg",
    };
    let mimetype = post
        .mimetype
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_mime)
        .to_string();
    let cache_id = format!("ch_{post_id}");
    let stream_to_file = is_video || is_document;

    let mut downloaded: Option<String> = None;
    let mut last_err: Option<String> = None;

    // 1) Plaintext download via whatsapp-rust when SHA-256 digest is present
    if let Some(sha) = post.file_sha256.as_deref().filter(|b| b.len() == 32) {
        match DownloadParams::plaintext(
            &direct_path,
            sha,
            post.file_length.unwrap_or(0),
            media_type,
        ) {
            Ok(params) => {
                if stream_to_file {
                    let _ = media::ensure_cache_dirs();
                    let target = media::target_media_path(kind, &cache_id, &mimetype);
                    if let Some(parent) = target.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let part_name = format!(
                        "{}.part",
                        target
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("channel_media.bin")
                    );
                    let part = target.with_file_name(part_name);
                    match std::fs::File::create(&part) {
                        Ok(file) => {
                            let writer = std::io::BufWriter::with_capacity(256 * 1024, file);
                            match client
                                .download_to_writer(&params, writer, DownloadLimits::default())
                                .await
                            {
                                Ok(mut writer) => {
                                    if let Err(e) = std::io::Write::flush(&mut writer) {
                                        drop(writer);
                                        let _ = std::fs::remove_file(&part);
                                        let msg = format!("Falha ao descarregar arquivo: {e}");
                                        tracing::warn!("Canal {channel_jid}/{post_id}: {msg}");
                                        last_err = Some(msg);
                                    } else {
                                        drop(writer);
                                        if target.exists() {
                                            let _ = std::fs::remove_file(&target);
                                        }
                                        match std::fs::rename(&part, &target) {
                                            Ok(()) => {
                                                downloaded =
                                                    Some(target.to_string_lossy().to_string());
                                            }
                                            Err(e) => {
                                                let _ = std::fs::remove_file(&part);
                                                let msg = format!("Falha ao salvar arquivo: {e}");
                                                tracing::warn!(
                                                    "Canal {channel_jid}/{post_id}: {msg}"
                                                );
                                                last_err = Some(msg);
                                            }
                                        }
                                    }
                                }
                                Err(e) => {
                                    let _ = std::fs::remove_file(&part);
                                    tracing::warn!(
                                        "Canal {channel_jid}/{post_id}: download plaintext falhou: {e}"
                                    );
                                    last_err = Some(friendly_download_error(&e));
                                }
                            }
                        }
                        Err(e) => {
                            let msg = format!("Falha ao criar arquivo temporário: {e}");
                            tracing::warn!("Canal {channel_jid}/{post_id}: {msg}");
                            last_err = Some(msg);
                        }
                    }
                } else {
                    match client.download(&params, DownloadLimits::default()).await {
                        Ok(bytes) => {
                            let cache_id_c = cache_id.clone();
                            let mime_c = mimetype.clone();
                            let save_res = tokio::task::spawn_blocking(move || {
                                if is_image && ::image::load_from_memory(&bytes).is_err() {
                                    return Err(
                                        "Imagem recebida está corrompida ou inválida.".to_string(),
                                    );
                                }
                                media::save_media_bytes(kind, &cache_id_c, &mime_c, &bytes)
                                    .map_err(|e| format!("Falha ao salvar mídia: {e}"))
                            })
                            .await;
                            match save_res {
                                Ok(Ok(path)) => downloaded = Some(path),
                                Ok(Err(e)) => {
                                    tracing::warn!("Canal {channel_jid}/{post_id}: {e}");
                                    last_err = Some(e);
                                }
                                Err(e) => {
                                    let msg = format!("Falha ao processar mídia: {e}");
                                    tracing::warn!("Canal {channel_jid}/{post_id}: {msg}");
                                    last_err = Some(msg);
                                }
                            }
                        }
                        Err(e) => {
                            tracing::warn!(
                                "Canal {channel_jid}/{post_id}: download plaintext falhou: {e}"
                            );
                            last_err = Some(friendly_download_error(&e));
                        }
                    }
                }
            }
            Err(e) => {
                tracing::warn!(
                    "Canal {channel_jid}/{post_id}: parâmetros plaintext inválidos: {e}"
                );
                last_err = Some(format!("Parâmetros de mídia inválidos: {e}"));
            }
        }
    }

    // 2) Fallback: direct HTTP GET on mmg.whatsapp.net then pps.whatsapp.net
    if downloaded.is_none() {
        for url in channel_media_fallback_urls(&direct_path) {
            let timeout_secs = if stream_to_file { 45 } else { 20 };
            let resp = match tokio::time::timeout(
                Duration::from_secs(timeout_secs),
                client.http_client().execute(HttpRequest::get(&url)),
            )
            .await
            {
                Ok(Ok(r)) => r,
                Ok(Err(e)) => {
                    tracing::warn!(
                        "Canal {channel_jid}/{post_id}: HTTP fallback falhou ({url}): {e}"
                    );
                    last_err = Some(format!("Falha HTTP ao baixar mídia: {e}"));
                    continue;
                }
                Err(_) => {
                    tracing::warn!("Canal {channel_jid}/{post_id}: timeout HTTP ({url})");
                    last_err = Some("Tempo esgotado ao baixar mídia do canal.".to_string());
                    continue;
                }
            };
            if resp.status_code != 200 || resp.body.is_empty() {
                tracing::warn!(
                    "Canal {channel_jid}/{post_id}: HTTP fallback retornou status={} bytes={} ({url})",
                    resp.status_code,
                    resp.body.len()
                );
                last_err = Some(format!("Erro HTTP {} ao baixar mídia", resp.status_code));
                continue;
            }
            let bytes = resp.body;
            let cache_id_c = cache_id.clone();
            let mime_c = mimetype.clone();
            let save_res = tokio::task::spawn_blocking(move || {
                if stream_to_file {
                    let _ = media::ensure_cache_dirs();
                    let target = media::target_media_path(kind, &cache_id_c, &mime_c);
                    write_bytes_streamed_atomic(&target, &bytes)
                } else {
                    if is_image && ::image::load_from_memory(&bytes).is_err() {
                        return Err("Imagem recebida está corrompida ou inválida.".to_string());
                    }
                    media::save_media_bytes(kind, &cache_id_c, &mime_c, &bytes)
                        .map_err(|e| format!("Falha ao salvar mídia: {e}"))
                }
            })
            .await;
            match save_res {
                Ok(Ok(path)) => {
                    downloaded = Some(path);
                    break;
                }
                Ok(Err(e)) => {
                    tracing::warn!("Canal {channel_jid}/{post_id}: fallback save falhou: {e}");
                    last_err = Some(e);
                }
                Err(e) => {
                    let msg = format!("Falha ao gravar mídia do canal: {e}");
                    tracing::warn!("Canal {channel_jid}/{post_id}: {msg}");
                    last_err = Some(msg);
                }
            }
        }
    }

    if let Some(local_path) = downloaded {
        batcher.enqueue(StorageWriteOp::ChannelPostLocalPath {
            channel_jid: channel_jid.clone(),
            post_id: post_id.clone(),
            local_path: local_path.clone(),
        });
        let _ = evt_tx.send(WaEvent::ChannelPostMediaReady {
            channel_jid,
            post_id,
            local_path,
        });
    } else if user_initiated {
        let _ = evt_tx.send(WaEvent::ChatActionFeedback(
            last_err.unwrap_or_else(|| "Não foi possível baixar a mídia do canal.".to_string()),
        ));
    }
}

pub(super) async fn handle_react_channel_post(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    channel_jid: String,
    server_id: i64,
    post_id: String,
    emoji: String,
) {
    let Ok(jid) = channel_jid.parse::<Jid>() else {
        tracing::warn!("JID de canal inválido ao reagir: {channel_jid}");
        return;
    };
    if server_id <= 0 {
        tracing::warn!("server_id inválido ({server_id}) ao reagir no canal {channel_jid}");
        return;
    }
    let clean_emoji = emoji.trim().to_string();
    match client
        .newsletter()
        .send_reaction_raw(&jid, server_id as u64, &clean_emoji)
        .await
    {
        Ok(_) => {
            let updated_post = storage.lock().ok().and_then(|store| {
                let mut post = store.get_channel_post(&channel_jid, &post_id).ok().flatten()?;
                let new_mine = (!clean_emoji.is_empty()).then_some(clean_emoji.as_str());
                let new_reactions = toggle_channel_reaction_counts(
                    &post.reactions,
                    post.my_reaction.as_deref(),
                    new_mine,
                );
                let _ = store.update_channel_post_reaction(
                    &channel_jid,
                    &post_id,
                    new_mine,
                    &new_reactions,
                );
                post.my_reaction = new_mine.map(ToOwned::to_owned);
                post.reactions = new_reactions;
                Some(post)
            });
            if let Some(post) = updated_post {
                let _ = evt_tx.send(WaEvent::ChannelPostUpdated { channel_jid, post });
            }
        }
        Err(e) => {
            tracing::warn!("Falha ao reagir no canal {channel_jid} (srv={server_id}): {e}");
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                "Falha ao reagir à publicação: {}",
                clean_error_for_ui(e)
            )));
        }
    }
}

pub(super) async fn handle_forward_channel_post(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    channel_jid: String,
    post_id: String,
    target_chat_jids: Vec<String>,
) {
    if target_chat_jids.is_empty() {
        return;
    }
    let post = storage
        .lock()
        .ok()
        .and_then(|s| s.get_channel_post(&channel_jid, &post_id).ok().flatten());
    let Some(post) = post else {
        let _ = evt_tx.send(WaEvent::ChatActionFeedback(
            "Publicação do canal não encontrada.".to_string(),
        ));
        return;
    };

    let clean_text = formatting::strip_media_tag_prefix(&post.body)
        .trim()
        .to_string();
    let local_media_path = post
        .local_path
        .as_deref()
        .filter(|p| !p.is_empty() && Path::new(p).exists())
        .map(ToOwned::to_owned);

    let mut fwd_ctx = wa::ContextInfo::default();
    fwd_ctx.is_forwarded = Some(true);
    fwd_ctx.forwarding_score = Some(1);

    let mut sent_count = 0usize;

    match (post.media_kind, local_media_path) {
        (Some(ChatMediaKind::Image), Some(fp)) => {
            let fp_c = fp.clone();
            let prep = match tokio::task::spawn_blocking(move || {
                media::prepare_image_for_upload(Path::new(&fp_c))
            })
            .await
            {
                Ok(Ok(p)) => p,
                Ok(Err(e)) => {
                    tracing::warn!("Falha ao preparar imagem do canal para encaminhar: {e}");
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                        "Falha ao preparar imagem do canal: {e}"
                    )));
                    return;
                }
                Err(e) => {
                    tracing::warn!("Falha ao processar imagem do canal: {e}");
                    return;
                }
            };
            let upload = match client
                .upload(prep.bytes.clone(), MediaType::Image, UploadOptions::default())
                .await
            {
                Ok(u) => u,
                Err(e) => {
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                        "Falha ao enviar imagem encaminhada: {}",
                        clean_error_for_ui(e)
                    )));
                    return;
                }
            };
            let caption_opt = (!clean_text.is_empty()).then_some(clean_text.clone());
            for target_str in &target_chat_jids {
                let Ok(target_jid) = target_str.parse::<Jid>() else {
                    continue;
                };
                let mut opts = ImageOptions::default()
                    .with_mimetype(prep.mimetype.clone())
                    .with_context_info(Box::new(fwd_ctx.clone()));
                if let Some(ref c) = caption_opt {
                    opts = opts.with_caption(c.clone());
                }
                if !prep.jpeg_thumbnail.is_empty() {
                    opts = opts.with_jpeg_thumbnail(prep.jpeg_thumbnail.clone());
                }
                let mut proto = whatsapp_rust::media::image_message(upload.clone(), opts);
                if let Some(img) = proto.image_message.as_option_mut() {
                    img.width = Some(prep.width);
                    img.height = Some(prep.height);
                }
                if let Ok(sent) = client.send_message(target_jid, proto).await {
                    sent_count += 1;
                    let sent_id = sent.message_id.to_string();
                    let raw_bytes = sent.message.try_encode_to_vec().ok();
                    let local_path = media::save_media_bytes(
                        ChatMediaKind::Image,
                        &sent_id,
                        &prep.mimetype,
                        &prep.bytes,
                    )
                    .ok();
                    let thumb_path = (!prep.jpeg_thumbnail.is_empty())
                        .then(|| media::save_thumbnail(&sent_id, &prep.jpeg_thumbnail).ok())
                        .flatten();
                    let rec = StoredMediaRecord {
                        chat_jid: target_str.clone(),
                        message_id: sent_id.clone(),
                        kind: ChatMediaKind::Image,
                        mimetype: prep.mimetype.clone(),
                        direct_path: Some(upload.direct_path.clone()),
                        media_key: Some(upload.media_key.to_vec()),
                        file_sha256: Some(upload.file_sha256.to_vec()),
                        file_enc_sha256: Some(upload.file_enc_sha256.to_vec()),
                        file_length: Some(upload.file_length),
                        width: Some(prep.width),
                        height: Some(prep.height),
                        duration_secs: None,
                        is_animated: false,
                        is_gif: false,
                        caption: caption_opt.clone(),
                        thumb_path,
                        local_path,
                        download_error: None,
                        file_name: None,
                        waveform: None,
                    };
                    let timestamp = Utc::now().timestamp();
                    let body = media_body_label_for_rec(&rec);
                    let fwd_msg = ChatMessage {
                        id: sent_id,
                        chat_jid: target_str.clone(),
                        sender: "me".to_string(),
                        sender_name: "Você".to_string(),
                        body: body.clone(),
                        timestamp,
                        from_me: true,
                        status: MessageReceiptStatus::Sent,
                        is_forwarded: true,
                        is_deleted: false,
                        is_edited: false,
                        edited_at: None,
                        quoted_id: None,
                        quoted_sender: None,
                        quoted_body: None,
                        media: Some(stored_media_to_info(&rec)),
                        reactions: Vec::new(),
                        is_starred: false,
                        is_pinned: false,
                        is_view_once: false,
                        poll: None,
                        contact_card: None,
                        location: None,
                    };
                    if let Ok(store) = storage.lock() {
                        let _ = store.insert_message_with_proto(&fwd_msg, raw_bytes.as_deref());
                        let _ = store.upsert_message_media(&rec);
                        let _ = store.upsert_chat_on_message(
                            target_str,
                            None,
                            &body,
                            timestamp,
                            false,
                            target_str.ends_with("@g.us"),
                        );
                    }
                    let _ = evt_tx.send(WaEvent::MessageSent(fwd_msg));
                }
            }
        }
        (Some(ChatMediaKind::Video), Some(fp)) => {
            let fp_c = fp.clone();
            let prep = match tokio::task::spawn_blocking(move || {
                media::prepare_video_for_upload(Path::new(&fp_c))
            })
            .await
            {
                Ok(Ok(p)) => p,
                Ok(Err(e)) => {
                    tracing::warn!("Falha ao preparar vídeo do canal para encaminhar: {e}");
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                        "Falha ao preparar vídeo do canal: {e}"
                    )));
                    return;
                }
                Err(e) => {
                    tracing::warn!("Falha ao processar vídeo do canal: {e}");
                    return;
                }
            };
            let upload = match client
                .upload(prep.bytes.clone(), MediaType::Video, UploadOptions::default())
                .await
            {
                Ok(u) => u,
                Err(e) => {
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                        "Falha ao enviar vídeo encaminhado: {}",
                        clean_error_for_ui(e)
                    )));
                    return;
                }
            };
            let caption_opt = (!clean_text.is_empty()).then_some(clean_text.clone());
            for target_str in &target_chat_jids {
                let Ok(target_jid) = target_str.parse::<Jid>() else {
                    continue;
                };
                let mut opts = VideoOptions::default()
                    .with_mimetype(prep.mimetype.clone())
                    .with_duration_seconds(prep.duration_secs)
                    .with_context_info(Box::new(fwd_ctx.clone()));
                if let Some(ref c) = caption_opt {
                    opts = opts.with_caption(c.clone());
                }
                if !prep.jpeg_thumbnail.is_empty() {
                    opts = opts.with_jpeg_thumbnail(prep.jpeg_thumbnail.clone());
                }
                let mut proto = whatsapp_rust::media::video_message(upload.clone(), opts);
                if let Some(vid) = proto.video_message.as_option_mut() {
                    vid.width = Some(prep.width);
                    vid.height = Some(prep.height);
                }
                if let Ok(sent) = client.send_message(target_jid, proto).await {
                    sent_count += 1;
                    let sent_id = sent.message_id.to_string();
                    let raw_bytes = sent.message.try_encode_to_vec().ok();
                    let local_path = media::save_media_bytes(
                        ChatMediaKind::Video,
                        &sent_id,
                        &prep.mimetype,
                        &prep.bytes,
                    )
                    .ok();
                    let thumb_path = (!prep.jpeg_thumbnail.is_empty())
                        .then(|| media::save_thumbnail(&sent_id, &prep.jpeg_thumbnail).ok())
                        .flatten();
                    let rec = StoredMediaRecord {
                        chat_jid: target_str.clone(),
                        message_id: sent_id.clone(),
                        kind: ChatMediaKind::Video,
                        mimetype: prep.mimetype.clone(),
                        direct_path: Some(upload.direct_path.clone()),
                        media_key: Some(upload.media_key.to_vec()),
                        file_sha256: Some(upload.file_sha256.to_vec()),
                        file_enc_sha256: Some(upload.file_enc_sha256.to_vec()),
                        file_length: Some(upload.file_length),
                        width: Some(prep.width),
                        height: Some(prep.height),
                        duration_secs: Some(prep.duration_secs),
                        is_animated: false,
                        is_gif: false,
                        caption: caption_opt.clone(),
                        thumb_path,
                        local_path,
                        download_error: None,
                        file_name: None,
                        waveform: None,
                    };
                    let timestamp = Utc::now().timestamp();
                    let body = media_body_label_for_rec(&rec);
                    let fwd_msg = ChatMessage {
                        id: sent_id,
                        chat_jid: target_str.clone(),
                        sender: "me".to_string(),
                        sender_name: "Você".to_string(),
                        body: body.clone(),
                        timestamp,
                        from_me: true,
                        status: MessageReceiptStatus::Sent,
                        is_forwarded: true,
                        is_deleted: false,
                        is_edited: false,
                        edited_at: None,
                        quoted_id: None,
                        quoted_sender: None,
                        quoted_body: None,
                        media: Some(stored_media_to_info(&rec)),
                        reactions: Vec::new(),
                        is_starred: false,
                        is_pinned: false,
                        is_view_once: false,
                        poll: None,
                        contact_card: None,
                        location: None,
                    };
                    if let Ok(store) = storage.lock() {
                        let _ = store.insert_message_with_proto(&fwd_msg, raw_bytes.as_deref());
                        let _ = store.upsert_message_media(&rec);
                        let _ = store.upsert_chat_on_message(
                            target_str,
                            None,
                            &body,
                            timestamp,
                            false,
                            target_str.ends_with("@g.us"),
                        );
                    }
                    let _ = evt_tx.send(WaEvent::MessageSent(fwd_msg));
                }
            }
        }
        _ => {
            if clean_text.is_empty() {
                let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                    "Baixe a mídia antes de encaminhar esta publicação.".to_string(),
                ));
                return;
            }
            for target_str in &target_chat_jids {
                let Ok(target_jid) = target_str.parse::<Jid>() else {
                    continue;
                };
                let mut ext = wa::message::ExtendedTextMessage::default();
                ext.text = Some(clean_text.clone());
                ext.context_info = MessageField::some(fwd_ctx.clone());
                let mut proto = wa::Message::default();
                proto.extended_text_message = MessageField::some(ext);
                match client.send_message(target_jid, proto).await {
                    Ok(sent) => {
                        sent_count += 1;
                        let timestamp = Utc::now().timestamp();
                        let raw_bytes = sent.message.try_encode_to_vec().ok();
                        let fwd_msg = ChatMessage {
                            id: sent.message_id.to_string(),
                            chat_jid: target_str.clone(),
                            sender: "me".to_string(),
                            sender_name: "Você".to_string(),
                            body: clean_text.clone(),
                            timestamp,
                            from_me: true,
                            status: MessageReceiptStatus::Sent,
                            is_forwarded: true,
                            is_deleted: false,
                            is_edited: false,
                            edited_at: None,
                            quoted_id: None,
                            quoted_sender: None,
                            quoted_body: None,
                            media: None,
                            reactions: Vec::new(),
                            is_starred: false,
                            is_pinned: false,
                            is_view_once: false,
                            poll: None,
                            contact_card: None,
                            location: None,
                        };
                        if let Ok(store) = storage.lock() {
                            let _ = store.insert_message_with_proto(&fwd_msg, raw_bytes.as_deref());
                            let _ = store.upsert_chat_on_message(
                                target_str,
                                None,
                                &clean_text,
                                timestamp,
                                false,
                                target_str.ends_with("@g.us"),
                            );
                        }
                        let _ = evt_tx.send(WaEvent::MessageSent(fwd_msg));
                    }
                    Err(e) => {
                        tracing::warn!(
                            "Falha ao encaminhar post do canal para {target_str}: {e}"
                        );
                    }
                }
            }
        }
    }

    if sent_count > 0 {
        let _ = evt_tx.send(WaEvent::MessagesForwarded {
            count: 1,
            targets: sent_count,
        });
        let _ = evt_tx.send(WaEvent::ChatsRefreshed);
        let _ = evt_tx.send(WaEvent::ChatActionFeedback(if sent_count == 1 {
            "Publicação encaminhada.".to_string()
        } else {
            format!("Publicação encaminhada para {sent_count} conversas.")
        }));
    } else {
        let _ = evt_tx.send(WaEvent::ChatActionFeedback(
            "Não foi possível encaminhar a publicação.".to_string(),
        ));
    }
}

pub(super) async fn refresh_channels(
    client: &Arc<Client>,
    storage: &Arc<Mutex<AppStorage>>,
    evt_tx: &mpsc::UnboundedSender<WaEvent>,
) {
    let list_res = tokio::time::timeout(
        Duration::from_secs(NEWSLETTER_TIMEOUT_SECS + 3),
        client.newsletter().list_subscribed(),
    )
    .await;
    let mut channels = match list_res {
        Ok(Ok(list)) => list,
        Ok(Err(e)) => {
            tracing::warn!("Falha ao listar canais inscritos: {e}");
            let _ = evt_tx.send(WaEvent::ChannelsUpdated);
            return;
        }
        Err(_) => {
            tracing::warn!("Timeout ao listar canais inscritos");
            let _ = evt_tx.send(WaEvent::ChannelsUpdated);
            return;
        }
    };

    let sem = Arc::new(Semaphore::new(4));
    let mut join_set = JoinSet::new();
    for (idx, meta) in channels.iter().enumerate() {
        let needs_enrich = meta.subscriber_count == 0
            || meta.picture_url.is_none()
            || meta.description.as_deref().is_none_or(|d| d.trim().is_empty());
        if !needs_enrich {
            continue;
        }
        let client_c = client.clone();
        let sem_c = sem.clone();
        let jid = meta.jid.clone();
        join_set.spawn(async move {
            let Ok(_permit) = sem_c.acquire_owned().await else {
                return (idx, None);
            };
            let res = tokio::time::timeout(
                Duration::from_secs(6),
                client_c.newsletter().get_metadata(&jid),
            )
            .await;
            match res {
                Ok(Ok(rich)) => (idx, Some(rich)),
                Ok(Err(e)) => {
                    tracing::warn!("Falha ao enriquecer metadados do canal {jid}: {e}");
                    (idx, None)
                }
                Err(_) => {
                    tracing::warn!("Timeout ao enriquecer metadados do canal {jid}");
                    (idx, None)
                }
            }
        });
    }
    while let Some(Ok((idx, Some(rich)))) = join_set.join_next().await {
        if let Some(meta) = channels.get_mut(idx) {
            if rich.subscriber_count > 0 {
                meta.subscriber_count = rich.subscriber_count;
            }
            if meta.description.as_deref().is_none_or(|d| d.trim().is_empty())
                && rich.description.as_deref().is_some_and(|d| !d.trim().is_empty())
            {
                meta.description = rich.description;
            }
            if matches!(rich.verification, NewsletterVerification::Verified) {
                meta.verification = rich.verification;
            }
            if meta.picture_url.is_none() && rich.picture_url.is_some() {
                meta.picture_url = rich.picture_url;
            }
            if meta.preview_url.is_none() && rich.preview_url.is_some() {
                meta.preview_url = rich.preview_url;
            }
            if meta.name.trim().is_empty() && !rich.name.trim().is_empty() {
                meta.name = rich.name;
            }
        }
    }

    let mut summaries = Vec::with_capacity(channels.len());
    for meta in channels {
        let jid_str = meta.jid.to_string();
        let avatar_path = download_channel_avatar(
            client,
            storage,
            evt_tx,
            &jid_str,
            meta.picture_url.as_deref(),
            meta.preview_url.as_deref(),
        )
        .await;
        summaries.push(channel_summary_from_metadata(&meta, avatar_path));
    }

    if let Ok(store) = storage.lock() {
        let _ = store.run_in_transaction(|s| {
            for ch in &summaries {
                let _ = s.upsert_channel(ch);
            }
            Ok(())
        });
    }
    let _ = evt_tx.send(WaEvent::ChannelsUpdated);
}

pub(super) async fn handle_load_channel_posts(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    batcher: WriteBatcher,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    in_flight_channel_media: Arc<Mutex<HashSet<(String, String)>>>,
    bg_media_sem: Arc<Semaphore>,
    channel_jid: String,
) {
    let Ok(jid) = channel_jid.parse::<Jid>() else {
        tracing::warn!("JID de canal inválido ao carregar posts: {channel_jid}");
        return;
    };
    let fetched = tokio::time::timeout(
        Duration::from_secs(NEWSLETTER_TIMEOUT_SECS + 3),
        client.newsletter().get_messages(jid, 50, None),
    )
    .await;
    let messages = match fetched {
        Ok(Ok(msgs)) => msgs,
        Ok(Err(e)) => {
            tracing::warn!("Falha ao buscar posts do canal {channel_jid}: {e}");
            let cached = storage
                .lock()
                .ok()
                .and_then(|s| s.load_channel_posts(&channel_jid, 50).ok())
                .unwrap_or_default();
            let _ = evt_tx.send(WaEvent::ChannelPostsLoaded {
                channel_jid,
                posts: cached,
            });
            return;
        }
        Err(_) => {
            tracing::warn!("Timeout ao buscar posts do canal {channel_jid}");
            let cached = storage
                .lock()
                .ok()
                .and_then(|s| s.load_channel_posts(&channel_jid, 50).ok())
                .unwrap_or_default();
            let _ = evt_tx.send(WaEvent::ChannelPostsLoaded {
                channel_jid,
                posts: cached,
            });
            return;
        }
    };

    let mut posts = Vec::new();
    for msg in &messages {
        if let Some(post) = parse_newsletter_post(&channel_jid, msg) {
            posts.push(post);
        }
    }
    if let Ok(store) = storage.lock() {
        let _ = store.run_in_transaction(|s| {
            for post in &posts {
                let _ = s.upsert_channel_post(post);
            }
            if let Some(newest) = posts.iter().max_by_key(|p| p.timestamp) {
                let preview = if !newest.body.trim().is_empty() {
                    newest.body.as_str()
                } else {
                    channel_media_fallback_label(newest.media_kind)
                };
                let _ = s.update_channel_last_message(&channel_jid, preview, newest.timestamp);
            }
            Ok(())
        });
    }
    let loaded = storage
        .lock()
        .ok()
        .and_then(|s| s.load_channel_posts(&channel_jid, 50).ok())
        .unwrap_or(posts);
    let mut prefetch_ids: Vec<(i64, String)> = loaded
        .iter()
        .filter(|p| {
            matches!(p.media_kind, Some(ChatMediaKind::Image))
                && p.direct_path
                    .as_deref()
                    .is_some_and(|dp| !dp.trim().is_empty())
                && !p
                    .local_path
                    .as_deref()
                    .is_some_and(|lp| !lp.is_empty() && is_valid_cached_image(Path::new(lp)))
        })
        .map(|p| (p.timestamp, p.id.clone()))
        .collect();
    prefetch_ids.sort_by(|a, b| b.0.cmp(&a.0));
    prefetch_ids.truncate(10);

    let _ = evt_tx.send(WaEvent::ChannelsUpdated);
    let _ = evt_tx.send(WaEvent::ChannelPostsLoaded {
        channel_jid: channel_jid.clone(),
        posts: loaded,
    });

    for (_ts, post_id) in prefetch_ids {
        let client_c = client.clone();
        let storage_c = storage.clone();
        let batcher_c = batcher.clone();
        let evt_c = evt_tx.clone();
        let in_flight_c = in_flight_channel_media.clone();
        let sem_c = bg_media_sem.clone();
        let ch_jid_c = channel_jid.clone();
        tokio::spawn(async move {
            handle_download_channel_media(
                client_c,
                storage_c,
                batcher_c,
                evt_c,
                in_flight_c,
                sem_c,
                ch_jid_c,
                post_id,
                false,
            )
            .await;
        });
    }
}

pub(super) async fn handle_follow_channel(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    jid_or_code: String,
) {
    let raw = jid_or_code.trim();
    if raw.is_empty() {
        return;
    }
    let target_jid = if raw.ends_with("@newsletter") {
        match raw.parse::<Jid>() {
            Ok(j) => j,
            Err(e) => {
                let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                    "Endereço de canal inválido: {}",
                    clean_error_for_ui(e)
                )));
                return;
            }
        }
    } else {
        let code = raw
            .split("whatsapp.com/channel/")
            .nth(1)
            .unwrap_or(raw)
            .split(['?', '#', '/'])
            .next()
            .unwrap_or(raw)
            .trim();
        if code.is_empty() {
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                "Informe um código de convite ou JID de canal válido.".to_string(),
            ));
            return;
        }
        match client.newsletter().get_metadata_by_invite(code).await {
            Ok(meta) => meta.jid,
            Err(e) => {
                let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                    "Não foi possível localizar o canal: {}",
                    clean_error_for_ui(e)
                )));
                return;
            }
        }
    };

    match client.newsletter().join(&target_jid).await {
        Ok(meta) => {
            let jid_str = meta.jid.to_string();
            let avatar_path = download_channel_avatar(
                &client,
                &storage,
                &evt_tx,
                &jid_str,
                meta.picture_url.as_deref(),
                meta.preview_url.as_deref(),
            )
            .await;
            let summary = channel_summary_from_metadata(&meta, avatar_path);
            let name = summary.name.clone();
            if let Ok(store) = storage.lock() {
                let _ = store.upsert_channel(&summary);
            }
            let _ = evt_tx.send(WaEvent::ChannelsUpdated);
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                "Você começou a seguir \"{name}\"."
            )));
        }
        Err(e) => {
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                "Não foi possível seguir o canal: {}",
                clean_error_for_ui(e)
            )));
        }
    }
}
