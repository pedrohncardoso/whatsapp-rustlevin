use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::Utc;
use tokio::sync::{Semaphore, mpsc};
use whatsapp_rust::download::{DownloadLimits, DownloadParams, MediaType};
use whatsapp_rust::prelude::*;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{StatusPrivacySetting, StatusSendOptions, UploadOptions};

use crate::media;
use crate::models::{
    ChatMediaKind, ChatMessage, MessageReceiptStatus, StatusMediaKind, WaEvent,
    strip_device_suffix,
};
use crate::storage::{AppStorage, StoredStatusRecord};

use super::calls_communities::jid_matches_own;
use super::media::friendly_download_error;
use super::proto::*;
use super::write_batching::{StorageWriteOp, WriteBatcher};
use super::STATUS_BROADCAST_JID;

pub(super) fn extract_status_from_proto(
    status_id: &str,
    sender_jid: &str,
    from_me: bool,
    timestamp: i64,
    msg: &wa::Message,
    viewed_at: Option<i64>,
    save_thumb: bool,
) -> Option<StoredStatusRecord> {
    let id = status_id.trim();
    let sender = strip_device_suffix(sender_jid.trim());
    if id.is_empty() || sender.is_empty() || sender == STATUS_BROADCAST_JID {
        return None;
    }
    if extract_revoke_target_id(msg).is_some()
        || extract_reaction_info(msg).is_some()
        || is_enc_reaction_message(msg)
        || extract_pin_in_chat(msg).is_some()
    {
        return None;
    }

    let base = msg.get_base_message();
    if base.poll_update_message.is_set() {
        return None;
    }
    if let Some(proto) = base.protocol_message.as_option() {
        if let Some(edited) = proto.edited_message.as_option() {
            return extract_status_from_proto(
                id,
                &sender,
                from_me,
                timestamp,
                edited,
                viewed_at,
                save_thumb,
            );
        }
        return None;
    }

    let thumb_key = format!("status_{id}");

    if let Some(img) = base.image_message.as_option() {
        let thumb_path = if save_thumb {
            img.jpeg_thumbnail
                .as_deref()
                .filter(|b| !b.is_empty())
                .and_then(|b| match media::save_thumbnail(&thumb_key, b) {
                    Ok(p) => Some(p),
                    Err(e) => {
                        tracing::debug!("Falha ao salvar thumbnail de status {id}: {e}");
                        None
                    }
                })
        } else {
            None
        };
        let mimetype = img
            .mimetype
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("image/jpeg")
            .to_string();
        let body = img
            .caption
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        return Some(StoredStatusRecord {
            id: id.to_string(),
            sender_jid: sender,
            kind: StatusMediaKind::Image,
            body,
            bg_argb: None,
            mimetype: Some(mimetype),
            direct_path: extract_direct_path(img.direct_path.as_deref(), img.url.as_deref()),
            media_key: clean_opt_bytes(img.media_key.as_ref()),
            file_sha256: clean_opt_bytes(img.file_sha256.as_ref()),
            file_enc_sha256: clean_opt_bytes(img.file_enc_sha256.as_ref()),
            file_length: img.file_length,
            thumb_path,
            local_path: None,
            timestamp,
            viewed_at,
            from_me,
        });
    }

    if let Some(vid) = base
        .video_message
        .as_option()
        .or_else(|| base.ptv_message.as_option())
    {
        let thumb_path = if save_thumb {
            vid.jpeg_thumbnail
                .as_deref()
                .filter(|b| !b.is_empty())
                .and_then(|b| match media::save_thumbnail(&thumb_key, b) {
                    Ok(p) => Some(p),
                    Err(e) => {
                        tracing::debug!("Falha ao salvar thumbnail de status vídeo {id}: {e}");
                        None
                    }
                })
        } else {
            None
        };
        let mimetype = vid
            .mimetype
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("video/mp4")
            .to_string();
        let body = vid
            .caption
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        return Some(StoredStatusRecord {
            id: id.to_string(),
            sender_jid: sender,
            kind: StatusMediaKind::Video,
            body,
            bg_argb: None,
            mimetype: Some(mimetype),
            direct_path: extract_direct_path(vid.direct_path.as_deref(), vid.url.as_deref()),
            media_key: clean_opt_bytes(vid.media_key.as_ref()),
            file_sha256: clean_opt_bytes(vid.file_sha256.as_ref()),
            file_enc_sha256: clean_opt_bytes(vid.file_enc_sha256.as_ref()),
            file_length: vid.file_length,
            thumb_path,
            local_path: None,
            timestamp,
            viewed_at,
            from_me,
        });
    }

    if let Some(ext) = base.extended_text_message.as_option() {
        let text = ext.text.as_deref().map(str::trim).unwrap_or("");
        if text.is_empty() {
            return None;
        }
        return Some(StoredStatusRecord {
            id: id.to_string(),
            sender_jid: sender,
            kind: StatusMediaKind::Text,
            body: text.to_string(),
            bg_argb: ext.background_argb,
            mimetype: None,
            direct_path: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: None,
            thumb_path: None,
            local_path: None,
            timestamp,
            viewed_at,
            from_me,
        });
    }

    if let Some(conv) = base
        .conversation
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(StoredStatusRecord {
            id: id.to_string(),
            sender_jid: sender,
            kind: StatusMediaKind::Text,
            body: conv.to_string(),
            bg_argb: None,
            mimetype: None,
            direct_path: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: None,
            thumb_path: None,
            local_path: None,
            timestamp,
            viewed_at,
            from_me,
        });
    }

    None
}

pub(super) fn collect_status_recipients(store: &AppStorage, my_jids: &[String]) -> Vec<Jid> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for chat in store.load_chats().unwrap_or_default() {
        let jid_str = strip_device_suffix(&chat.jid);
        if chat.is_group
            || jid_str.is_empty()
            || jid_str.ends_with("@g.us")
            || jid_str.ends_with("@newsletter")
            || jid_str.ends_with("@broadcast")
            || jid_str == STATUS_BROADCAST_JID
            || jid_matches_own(&jid_str, my_jids)
        {
            continue;
        }
        if seen.insert(jid_str.clone())
            && let Ok(parsed) = jid_str.parse::<Jid>()
        {
            out.push(parsed);
        }
    }
    out
}

pub(super) struct InFlightStatusGuard {
    set: Arc<Mutex<HashSet<String>>>,
    key: String,
}

impl Drop for InFlightStatusGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.set.lock() {
            g.remove(&self.key);
        }
    }
}

pub(super) fn spawn_status_media_prefetch(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    batcher: WriteBatcher,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    in_flight: Arc<Mutex<HashSet<String>>>,
    bg_sem: Arc<Semaphore>,
) {
    let ids = storage
        .lock()
        .ok()
        .map(|s| s.list_unviewed_media_status_ids(Utc::now().timestamp(), 6))
        .unwrap_or_default();
    for status_id in ids {
        let client_c = client.clone();
        let storage_c = storage.clone();
        let batcher_c = batcher.clone();
        let evt_c = evt_tx.clone();
        let in_flight_c = in_flight.clone();
        let sem_c = bg_sem.clone();
        tokio::spawn(async move {
            handle_download_status_media(
                client_c,
                storage_c,
                batcher_c,
                evt_c,
                in_flight_c,
                sem_c,
                status_id,
                false,
            )
            .await;
        });
    }
}

pub(super) async fn handle_download_status_media(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    batcher: WriteBatcher,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    in_flight: Arc<Mutex<HashSet<String>>>,
    sem: Arc<Semaphore>,
    status_id: String,
    user_initiated: bool,
) {
    {
        let Ok(mut guard) = in_flight.lock() else {
            return;
        };
        if !guard.insert(status_id.clone()) {
            return;
        }
    }
    let _guard = InFlightStatusGuard {
        set: in_flight,
        key: status_id.clone(),
    };

    let crypto = storage
        .lock()
        .ok()
        .and_then(|s| s.get_status_crypto(&status_id).ok().flatten());
    let Some(crypto) = crypto else {
        tracing::warn!("Status {status_id}: metadados de mídia indisponíveis no banco");
        if user_initiated {
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                "Mídia deste status não está mais disponível.".to_string(),
            ));
        }
        return;
    };

    if let Some(ref lp) = crypto.local_path
        && !lp.is_empty()
        && Path::new(lp).exists()
    {
        let _ = evt_tx.send(WaEvent::StatusMediaReady {
            status_id,
            local_path: Some(lp.clone()),
            thumb_path: crypto.thumb_path,
        });
        return;
    }

    let (Some(direct_path), Some(media_key), Some(file_sha256), Some(file_enc_sha256)) = (
        crypto.direct_path.clone(),
        crypto.media_key.clone(),
        crypto.file_sha256.clone(),
        crypto.file_enc_sha256.clone(),
    ) else {
        tracing::warn!("Status {status_id}: metadados criptográficos incompletos para download");
        let _ = evt_tx.send(WaEvent::StatusMediaReady {
            status_id,
            local_path: None,
            thumb_path: crypto.thumb_path,
        });
        return;
    };

    let Ok(_permit) = sem.acquire_owned().await else {
        return;
    };

    let media_type = match crypto.kind {
        ChatMediaKind::Video => MediaType::Video,
        _ => MediaType::Image,
    };
    let mimetype = if crypto.mimetype.trim().is_empty() {
        match media_type {
            MediaType::Video => "video/mp4",
            _ => "image/jpeg",
        }
    } else {
        crypto.mimetype.as_str()
    };
    let params = match DownloadParams::encrypted(
        &direct_path,
        &media_key,
        &file_sha256,
        &file_enc_sha256,
        crypto.file_length.unwrap_or(0),
        media_type,
    ) {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!("Status {status_id}: parâmetros de mídia inválidos: {e}");
            if user_initiated {
                let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                    "Parâmetros de mídia do status inválidos: {}",
                    clean_error_for_ui(e)
                )));
            }
            return;
        }
    };

    let cache_id = format!("status_{status_id}");
    let downloaded: Result<String, String> = if matches!(crypto.kind, ChatMediaKind::Video) {
        let _ = media::ensure_cache_dirs();
        let target = media::target_media_path(ChatMediaKind::Video, &cache_id, mimetype);
        if let Some(parent) = target.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let part_name = format!(
            "{}.part",
            target
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("status.mp4")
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
                            tracing::warn!("Status {status_id}: falha ao descarregar vídeo: {e}");
                            Err(format!("Falha ao salvar vídeo do status: {e}"))
                        } else {
                            drop(writer);
                            if target.exists() {
                                let _ = std::fs::remove_file(&target);
                            }
                            match std::fs::rename(&part, &target) {
                                Ok(()) => Ok(target.to_string_lossy().to_string()),
                                Err(e) => {
                                    let _ = std::fs::remove_file(&part);
                                    tracing::warn!(
                                        "Status {status_id}: falha ao renomear vídeo: {e}"
                                    );
                                    Err(format!("Falha ao salvar vídeo do status: {e}"))
                                }
                            }
                        }
                    }
                    Err(e) => {
                        let _ = std::fs::remove_file(&part);
                        tracing::warn!("Status {status_id}: falha ao baixar vídeo: {e}");
                        Err(friendly_download_error(&e))
                    }
                }
            }
            Err(e) => {
                tracing::warn!("Status {status_id}: falha ao criar arquivo temporário: {e}");
                Err(format!("Falha ao criar arquivo temporário: {e}"))
            }
        }
    } else {
        match client.download(&params, DownloadLimits::default()).await {
            Ok(bytes) => {
                let mime_owned = mimetype.to_string();
                match tokio::task::spawn_blocking(move || {
                    media::save_media_bytes(ChatMediaKind::Image, &cache_id, &mime_owned, &bytes)
                })
                .await
                {
                    Ok(Ok(path)) => Ok(path),
                    Ok(Err(e)) => {
                        tracing::warn!("Status {status_id}: falha ao salvar imagem: {e}");
                        Err(format!("Falha ao salvar imagem do status: {e}"))
                    }
                    Err(e) => {
                        tracing::warn!("Status {status_id}: falha ao gravar imagem: {e}");
                        Err(format!("Falha ao gravar imagem do status: {e}"))
                    }
                }
            }
            Err(e) => {
                tracing::warn!("Status {status_id}: falha ao baixar imagem: {e}");
                Err(friendly_download_error(&e))
            }
        }
    };

    match downloaded {
        Ok(local_path) => {
            batcher.enqueue(StorageWriteOp::StatusMediaPaths {
                status_id: status_id.clone(),
                local_path: Some(local_path.clone()),
                thumb_path: None,
            });
            let _ = evt_tx.send(WaEvent::StatusMediaReady {
                status_id,
                local_path: Some(local_path),
                thumb_path: crypto.thumb_path,
            });
        }
        Err(msg) => {
            tracing::warn!("Status {status_id}: download falhou: {msg}");
            if user_initiated {
                let _ = evt_tx.send(WaEvent::ChatActionFeedback(msg));
            }
        }
    }
}

pub(super) async fn handle_post_text_status(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    text: String,
    bg_argb: u32,
) {
    let trimmed = text.trim().to_string();
    if trimmed.is_empty() {
        return;
    }
    let my_jids = own_jids_from_client(&client);
    let my_sender = my_jids
        .first()
        .cloned()
        .unwrap_or_else(|| "me".to_string());
    let recipients = storage
        .lock()
        .ok()
        .map(|s| collect_status_recipients(&s, &my_jids))
        .unwrap_or_default();
    if recipients.is_empty() {
        let _ = evt_tx.send(WaEvent::ChatActionFeedback(
            "Nenhum contato encontrado para compartilhar seu status.".to_string(),
        ));
        return;
    }
    let opts = StatusSendOptions::default().with_privacy(StatusPrivacySetting::Contacts);
    match client
        .status()
        .send_text(
            &trimmed,
            bg_argb,
            wa::message::extended_text_message::FontType::SYSTEM,
            &recipients,
            opts,
        )
        .await
    {
        Ok(sent) => {
            let now = Utc::now().timestamp();
            let rec = StoredStatusRecord {
                id: sent.message_id.to_string(),
                sender_jid: my_sender,
                kind: StatusMediaKind::Text,
                body: trimmed,
                bg_argb: Some(bg_argb),
                mimetype: None,
                direct_path: None,
                media_key: None,
                file_sha256: None,
                file_enc_sha256: None,
                file_length: None,
                thumb_path: None,
                local_path: None,
                timestamp: now,
                viewed_at: Some(now),
                from_me: true,
            };
            if let Ok(store) = storage.lock() {
                let _ = store.upsert_status_update(&rec);
            }
            let _ = evt_tx.send(WaEvent::StatusesUpdated);
            let _ = evt_tx.send(WaEvent::ChatActionFeedback("Status publicado.".to_string()));
        }
        Err(e) => {
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                "Falha ao publicar status: {}",
                clean_error_for_ui(e)
            )));
        }
    }
}

pub(super) async fn handle_post_media_status(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    file_path: String,
    is_video: bool,
    caption: Option<String>,
) {
    let my_jids = own_jids_from_client(&client);
    let my_sender = my_jids
        .first()
        .cloned()
        .unwrap_or_else(|| "me".to_string());
    let recipients = storage
        .lock()
        .ok()
        .map(|s| collect_status_recipients(&s, &my_jids))
        .unwrap_or_default();
    if recipients.is_empty() {
        let _ = evt_tx.send(WaEvent::ChatActionFeedback(
            "Nenhum contato encontrado para compartilhar seu status.".to_string(),
        ));
        return;
    }

    let clean_caption = caption
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let opts = StatusSendOptions::default().with_privacy(StatusPrivacySetting::Contacts);
    let fp = file_path.clone();

    if is_video {
        let prep = match tokio::task::spawn_blocking(move || {
            media::prepare_video_for_upload(Path::new(&fp))
        })
        .await
        {
            Ok(Ok(p)) => p,
            Ok(Err(e)) => {
                let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                    "Falha ao preparar vídeo: {e}"
                )));
                return;
            }
            Err(e) => {
                let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                    "Falha ao processar vídeo: {e}"
                )));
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
                    "Falha ao enviar vídeo: {}",
                    clean_error_for_ui(e)
                )));
                return;
            }
        };
        match client
            .status()
            .send_video(
                upload,
                prep.jpeg_thumbnail.clone(),
                prep.duration_secs,
                clean_caption.as_deref(),
                &recipients,
                opts,
            )
            .await
        {
            Ok(sent) => {
                let id = sent.message_id.to_string();
                let now = Utc::now().timestamp();
                let thumb_path = if !prep.jpeg_thumbnail.is_empty() {
                    media::save_thumbnail(&format!("status_{id}"), &prep.jpeg_thumbnail).ok()
                } else {
                    None
                };
                let rec = StoredStatusRecord {
                    id,
                    sender_jid: my_sender,
                    kind: StatusMediaKind::Video,
                    body: clean_caption.unwrap_or_default(),
                    bg_argb: None,
                    mimetype: Some(prep.mimetype),
                    direct_path: None,
                    media_key: None,
                    file_sha256: None,
                    file_enc_sha256: None,
                    file_length: Some(prep.bytes.len() as u64),
                    thumb_path,
                    local_path: Some(file_path),
                    timestamp: now,
                    viewed_at: Some(now),
                    from_me: true,
                };
                if let Ok(store) = storage.lock() {
                    let _ = store.upsert_status_update(&rec);
                }
                let _ = evt_tx.send(WaEvent::StatusesUpdated);
                let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                    "Status de vídeo publicado.".to_string(),
                ));
            }
            Err(e) => {
                let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                    "Falha ao publicar status de vídeo: {}",
                    clean_error_for_ui(e)
                )));
            }
        }
    } else {
        let prep = match tokio::task::spawn_blocking(move || {
            media::prepare_image_for_upload(Path::new(&fp))
        })
        .await
        {
            Ok(Ok(p)) => p,
            Ok(Err(e)) => {
                let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                    "Falha ao preparar imagem: {e}"
                )));
                return;
            }
            Err(e) => {
                let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                    "Falha ao processar imagem: {e}"
                )));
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
                    "Falha ao enviar imagem: {}",
                    clean_error_for_ui(e)
                )));
                return;
            }
        };
        match client
            .status()
            .send_image(
                upload,
                prep.jpeg_thumbnail.clone(),
                clean_caption.as_deref(),
                &recipients,
                opts,
            )
            .await
        {
            Ok(sent) => {
                let id = sent.message_id.to_string();
                let now = Utc::now().timestamp();
                let thumb_path = if !prep.jpeg_thumbnail.is_empty() {
                    media::save_thumbnail(&format!("status_{id}"), &prep.jpeg_thumbnail).ok()
                } else {
                    None
                };
                let rec = StoredStatusRecord {
                    id,
                    sender_jid: my_sender,
                    kind: StatusMediaKind::Image,
                    body: clean_caption.unwrap_or_default(),
                    bg_argb: None,
                    mimetype: Some(prep.mimetype),
                    direct_path: None,
                    media_key: None,
                    file_sha256: None,
                    file_enc_sha256: None,
                    file_length: Some(prep.bytes.len() as u64),
                    thumb_path,
                    local_path: Some(file_path),
                    timestamp: now,
                    viewed_at: Some(now),
                    from_me: true,
                };
                if let Ok(store) = storage.lock() {
                    let _ = store.upsert_status_update(&rec);
                }
                let _ = evt_tx.send(WaEvent::StatusesUpdated);
                let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                    "Status de imagem publicado.".to_string(),
                ));
            }
            Err(e) => {
                let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                    "Falha ao publicar status de imagem: {}",
                    clean_error_for_ui(e)
                )));
            }
        }
    }
}

pub(super) async fn handle_reply_to_status(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    status_id: String,
    sender_jid: String,
    status_body: String,
    reply_text: String,
) {
    let text = reply_text.trim().to_string();
    if text.is_empty() {
        return;
    }
    let clean_sender = strip_device_suffix(&sender_jid);
    let Ok(dest_jid) = clean_sender.parse::<Jid>() else {
        let _ = evt_tx.send(WaEvent::ChatActionFeedback(
            "Autor do status inválido para resposta.".to_string(),
        ));
        return;
    };

    let mut quoted = wa::Message::default();
    quoted.conversation = Some(status_body.clone());
    let mut ctx = wa::ContextInfo::default();
    ctx.stanza_id = Some(status_id.clone());
    ctx.remote_jid = Some("status@broadcast".to_string());
    ctx.participant = Some(clean_sender.clone());
    ctx.quoted_message = MessageField::some(quoted);

    let mut ext = wa::message::ExtendedTextMessage::default();
    ext.text = Some(text.clone());
    ext.context_info = MessageField::some(ctx);
    let mut proto = wa::Message::default();
    proto.extended_text_message = MessageField::some(ext);

    match client.send_message(dest_jid, proto).await {
        Ok(sent) => {
            let timestamp = Utc::now().timestamp();
            let raw_bytes = sent.message.try_encode_to_vec().ok();
            let sender_label = storage
                .lock()
                .ok()
                .map(|s| sanitize_feedback_name(&s, &clean_sender, "Contato"))
                .unwrap_or_else(|| "Contato".to_string());
            let msg = ChatMessage {
                id: sent.message_id.to_string(),
                chat_jid: clean_sender.clone(),
                sender: "me".to_string(),
                sender_name: "Você".to_string(),
                body: text.clone(),
                timestamp,
                from_me: true,
                status: MessageReceiptStatus::Sent,
                is_forwarded: false,
                is_deleted: false,
                is_edited: false,
                edited_at: None,
                quoted_id: Some(status_id),
                quoted_sender: Some(sender_label),
                quoted_body: Some(status_body),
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
                let _ = store.insert_message_with_proto(&msg, raw_bytes.as_deref());
                let _ = store.upsert_chat_on_message(
                    &clean_sender,
                    None,
                    &text,
                    timestamp,
                    false,
                    false,
                );
            }
            let _ = evt_tx.send(WaEvent::MessageSent(msg));
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                "Resposta enviada ao status".to_string(),
            ));
        }
        Err(e) => {
            tracing::warn!("Falha ao responder status {status_id}: {e}");
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                "Falha ao responder ao status: {}",
                clean_error_for_ui(e)
            )));
        }
    }
}

pub(super) async fn handle_react_to_status(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    status_id: String,
    sender_jid: String,
    emoji: String,
) {
    let Ok(status_jid) = "status@broadcast".parse::<Jid>() else {
        return;
    };
    let clean_sender = strip_device_suffix(&sender_jid);
    let clean_emoji = emoji.trim().to_string();
    let mut key = wa::MessageKey::default();
    key.remote_jid = Some("status@broadcast".to_string());
    key.from_me = Some(false);
    key.id = Some(status_id.clone());
    key.participant = Some(clean_sender.clone());

    let label = storage
        .lock()
        .ok()
        .map(|s| sanitize_feedback_name(&s, &clean_sender, "contato"))
        .unwrap_or_else(|| "contato".to_string());

    match client
        .send_reaction_raw(status_jid, key, &clean_emoji)
        .await
    {
        Ok(_) => {
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(if clean_emoji.is_empty() {
                format!("Reação removida do status de {label}")
            } else {
                format!("Reagiu com {clean_emoji} ao status de {label}")
            }));
        }
        Err(e) => {
            tracing::warn!("Falha ao reagir ao status {status_id}: {e}");
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                "Falha ao reagir ao status de {label}: {}",
                clean_error_for_ui(e)
            )));
        }
    }
}
