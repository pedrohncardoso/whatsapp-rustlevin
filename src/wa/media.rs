use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::Utc;
use tokio::sync::{Semaphore, mpsc};
use whatsapp_rust::download::{DownloadLimits, DownloadParams, MediaType};
use whatsapp_rust::error::ErrorChainExt;
use whatsapp_rust::features::{MediaReuploadRequest, MediaRetryResult};
use whatsapp_rust::media::{AudioOptions, DocumentOptions, ImageOptions, VideoOptions};
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::types::message::MessageSource;
use whatsapp_rust::wacore_binary::JidExt;
use whatsapp_rust::waproto::protobuf::Message as ProtoMessage;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{MessageRef, UploadOptions};

use crate::media;
use crate::models::{
    ChatMediaKind, ChatMessage, ContactCardData, LocationData, MediaDownloadState,
    MessageReceiptStatus, ReplyTarget, WaEvent,
};
use crate::storage::{AppStorage, StoredMediaRecord};

use super::proto::*;
use super::write_batching::{StorageWriteOp, WriteBatcher};
use super::MEDIA_BACKFILL_BATCH_SIZE;

pub(super) struct InFlightMediaGuard {
    pub(super) set: Arc<Mutex<HashSet<(String, String)>>>,
    pub(super) key: (String, String),
}

impl Drop for InFlightMediaGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.set.lock() {
            g.remove(&self.key);
        }
    }
}

pub(super) fn spawn_media_backfill_task(
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
) {
    tokio::spawn(async move {
        let result = tokio::task::spawn_blocking(move || -> usize {
            let mut total_backfilled = 0usize;
            let mut seen_keys: HashSet<(String, String)> = HashSet::new();

            loop {
                let batch = match storage
                    .lock()
                    .ok()
                    .and_then(|s| s.list_raw_protos_missing_media(MEDIA_BACKFILL_BATCH_SIZE).ok())
                {
                    Some(b) if !b.is_empty() => b,
                    _ => break,
                };

                let mut unseen_count = 0usize;
                let mut records: Vec<StoredMediaRecord> = Vec::new();
                let mut view_once_ids: Vec<(String, String)> = Vec::new();
                for (chat_jid, message_id, raw) in batch {
                    if !seen_keys.insert((chat_jid.clone(), message_id.clone())) {
                        continue;
                    }
                    unseen_count += 1;
                    let Ok(wa_msg) = wa::Message::decode_from_slice(&raw) else {
                        continue;
                    };
                    if is_view_once_message(&wa_msg) {
                        view_once_ids.push((chat_jid.clone(), message_id.clone()));
                    }
                    if let Some(rec) = extract_media_from_proto(&chat_jid, &message_id, &wa_msg) {
                        records.push(rec);
                    }
                }

                if unseen_count == 0 {
                    break;
                }

                if (!records.is_empty() || !view_once_ids.is_empty())
                    && let Ok(store) = storage.lock()
                {
                    let count = records.len() + view_once_ids.len();
                    let ok = store
                        .run_in_transaction(|s| {
                            for rec in &records {
                                let _ = s.upsert_message_media(rec);
                            }
                            for (cjid, mid) in &view_once_ids {
                                let _ = s.set_message_view_once(cjid, mid, true);
                            }
                            Ok(())
                        })
                        .is_ok();
                    if ok {
                        total_backfilled += count;
                    }
                } else if records.is_empty() && unseen_count < MEDIA_BACKFILL_BATCH_SIZE {
                    break;
                }
            }

            // Backfill leve de enquetes, cartões de contato, localizações e view-once já salvos
            if let Ok(store) = storage.lock() {
                let chats = store.load_chats().unwrap_or_default();
                let mut polls_to_save: Vec<(String, String, String, u32, Vec<String>)> = Vec::new();
                let mut cards_to_save: Vec<(String, String, ContactCardData)> = Vec::new();
                let mut locs_to_save: Vec<(String, String, LocationData)> = Vec::new();
                let mut vo_to_save: Vec<(String, String)> = Vec::new();

                for chat in chats {
                    let msgs = store.load_messages(&chat.jid, 500).unwrap_or_default();
                    for m in msgs {
                        let needs_poll = m.body.starts_with("[Enquete]") && m.poll.is_none();
                        let needs_card =
                            m.body.starts_with("[Contato]") && m.contact_card.is_none();
                        let needs_loc =
                            m.body.starts_with("[Localização]") && m.location.is_none();
                        let needs_vo = !m.is_view_once
                            && m.media.as_ref().is_some_and(|mi| {
                                matches!(
                                    mi.kind,
                                    ChatMediaKind::Image
                                        | ChatMediaKind::Video
                                        | ChatMediaKind::Audio
                                )
                            });
                        if !needs_poll && !needs_card && !needs_loc && !needs_vo {
                            continue;
                        }
                        let Some(raw) = store.get_raw_proto(&chat.jid, &m.id).ok().flatten() else {
                            continue;
                        };
                        let Ok(wa_msg) = wa::Message::decode_from_slice(&raw) else {
                            continue;
                        };
                        if needs_poll
                            && let Some((q, sel, opts)) = extract_poll_creation(&wa_msg)
                        {
                            polls_to_save.push((chat.jid.clone(), m.id.clone(), q, sel, opts));
                        }
                        if needs_card && let Some(card) = extract_contact_card(&wa_msg) {
                            cards_to_save.push((chat.jid.clone(), m.id.clone(), card));
                        }
                        if needs_loc && let Some(loc) = extract_location(&wa_msg) {
                            locs_to_save.push((chat.jid.clone(), m.id.clone(), loc));
                        }
                        if needs_vo && is_view_once_message(&wa_msg) {
                            vo_to_save.push((chat.jid.clone(), m.id.clone()));
                        }
                    }
                }

                let rich_count = polls_to_save.len()
                    + cards_to_save.len()
                    + locs_to_save.len()
                    + vo_to_save.len();
                if rich_count > 0 {
                    let _ = store.run_in_transaction(|s| {
                        for (cjid, mid, q, sel, opts) in &polls_to_save {
                            let _ = s.upsert_poll(cjid, mid, q, *sel, opts);
                        }
                        for (cjid, mid, card) in &cards_to_save {
                            let _ = s.upsert_contact_card(cjid, mid, card);
                        }
                        for (cjid, mid, loc) in &locs_to_save {
                            let _ = s.upsert_location(cjid, mid, loc);
                        }
                        for (cjid, mid) in &vo_to_save {
                            let _ = s.set_message_view_once(cjid, mid, true);
                        }
                        Ok(())
                    });
                    total_backfilled += rich_count;
                }
            }

            total_backfilled
        })
        .await;

        match result {
            Ok(count) if count > 0 => {
                tracing::info!("Backfill de mídia concluído: {count} mensagens atualizadas");
                let _ = evt_tx.send(WaEvent::ChatsRefreshed);
            }
            Ok(_) => {
                tracing::debug!("Backfill de mídia: nenhuma mensagem pendente");
            }
            Err(e) => {
                tracing::warn!("Falha no backfill de mídia: {e}");
            }
        }
    });
}

pub(super) fn friendly_download_error(err: &whatsapp_rust::download::ClientDownloadError) -> String {
    if let Some(status) = err.http_status() {
        return match status {
            404 | 410 => "Mídia expirada no servidor".to_string(),
            401 | 403 => "Acesso negado à mídia".to_string(),
            429 => "Muitas requisições, tente novamente".to_string(),
            code => format!("Erro HTTP {code} ao baixar mídia"),
        };
    }
    "Falha ao baixar mídia".to_string()
}

pub(super) async fn download_media_once(
    client: &Arc<Client>,
    params: &DownloadParams,
    kind: ChatMediaKind,
    mimetype: &str,
    message_id: &str,
    file_name: Option<&str>,
) -> Result<String, (String, Option<u16>)> {
    if matches!(kind, ChatMediaKind::Video | ChatMediaKind::Document) {
        let _ = media::ensure_cache_dirs();
        let target = if matches!(kind, ChatMediaKind::Document) {
            target_document_path(message_id, mimetype, file_name)
        } else {
            media::target_media_path(ChatMediaKind::Video, message_id, mimetype)
        };
        if let Some(parent) = target.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let part_name = format!(
            "{}.part",
            target
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("media.bin")
        );
        let part = target.with_file_name(part_name);
        let file = std::fs::File::create(&part)
            .map_err(|e| (format!("Falha ao criar arquivo temporário: {e}"), None))?;
        let writer = std::io::BufWriter::with_capacity(256 * 1024, file);

        match client
            .download_to_writer(params, writer, DownloadLimits::default())
            .await
        {
            Ok(mut writer) => {
                if let Err(e) = std::io::Write::flush(&mut writer) {
                    drop(writer);
                    let _ = std::fs::remove_file(&part);
                    return Err((format!("Falha ao descarregar arquivo em disco: {e}"), None));
                }
                drop(writer);
                if let Err(e) = std::fs::rename(&part, &target) {
                    if target.exists() {
                        let _ = std::fs::remove_file(&target);
                    }
                    if let Err(e2) = std::fs::rename(&part, &target) {
                        let _ = std::fs::remove_file(&part);
                        return Err((format!("Falha ao salvar arquivo: {e} ({e2})"), None));
                    }
                }
                Ok(target.to_string_lossy().to_string())
            }
            Err(e) => {
                let status = e.http_status();
                let msg = friendly_download_error(&e);
                let _ = std::fs::remove_file(&part);
                Err((msg, status))
            }
        }
    } else {
        let bytes = client
            .download(params, DownloadLimits::default())
            .await
            .map_err(|e| {
                let status = e.http_status();
                (friendly_download_error(&e), status)
            })?;
        let mid = message_id.to_string();
        let mime = mimetype.to_string();
        match tokio::task::spawn_blocking(move || media::save_media_bytes(kind, &mid, &mime, &bytes))
            .await
        {
            Ok(Ok(path)) => Ok(path),
            Ok(Err(e)) => Err((format!("Falha ao salvar mídia: {e}"), None)),
            Err(e) => Err((format!("Falha ao processar mídia: {e}"), None)),
        }
    }
}

pub(super) async fn download_media_task(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    batcher: WriteBatcher,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    in_flight: Arc<Mutex<HashSet<(String, String)>>>,
    sem: Arc<Semaphore>,
    chat_jid: String,
    message_id: String,
) {
    let key = (chat_jid.clone(), message_id.clone());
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

    let Some(mut crypto) = storage
        .lock()
        .ok()
        .and_then(|s| s.get_message_media_crypto(&chat_jid, &message_id).ok().flatten())
    else {
        tracing::debug!("Download ignorado: sem metadados de mídia para {chat_jid}/{message_id}");
        return;
    };

    // Se já existe em disco, marca Ready imediatamente.
    if let Some(ref lp) = crypto.local_path
        && !lp.is_empty()
        && Path::new(lp).exists()
    {
        let _ = evt_tx.send(WaEvent::MediaStateUpdated {
            chat_jid,
            message_id,
            media: crypto.to_media_info(MediaDownloadState::Ready),
        });
        return;
    }

    let Some(media_type) = media_type_for_kind(crypto.kind) else {
        return;
    };

    if !has_valid_crypto(
        crypto.direct_path.as_deref(),
        crypto.media_key.as_deref(),
        crypto.file_sha256.as_deref(),
        crypto.file_enc_sha256.as_deref(),
    ) {
        let _ = evt_tx.send(WaEvent::MediaStateUpdated {
            chat_jid,
            message_id,
            media: crypto.to_media_info(MediaDownloadState::NeedsPhoneSync),
        });
        return;
    }

    let direct_path = crypto.direct_path.clone().unwrap_or_default();
    let media_key = crypto.media_key.clone().unwrap_or_default();
    let file_sha256 = crypto.file_sha256.clone().unwrap_or_default();
    let file_enc_sha256 = crypto.file_enc_sha256.clone().unwrap_or_default();
    let file_length = crypto.file_length.unwrap_or(0);

    let _ = evt_tx.send(WaEvent::MediaStateUpdated {
        chat_jid: chat_jid.clone(),
        message_id: message_id.clone(),
        media: crypto.to_media_info(MediaDownloadState::Downloading),
    });

    let Ok(_permit) = sem.acquire_owned().await else {
        return;
    };

    let params = match DownloadParams::encrypted(
        &direct_path,
        &media_key,
        &file_sha256,
        &file_enc_sha256,
        file_length,
        media_type,
    ) {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!("Parâmetros de mídia inválidos para {message_id}: {e}");
            let _ = evt_tx.send(WaEvent::MediaStateUpdated {
                chat_jid,
                message_id,
                media: crypto.to_media_info(MediaDownloadState::NeedsPhoneSync),
            });
            return;
        }
    };

    let mut download_res = download_media_once(
        &client,
        &params,
        crypto.kind,
        &crypto.mimetype,
        &message_id,
        crypto.file_name.as_deref(),
    )
    .await;

    // Se HTTP 404/410, tenta recuperar direct_path via media_reupload e baixar novamente.
    if let Err((_, Some(404 | 410))) = &download_res
        && let Ok(key_arr) = <[u8; 32]>::try_from(media_key.as_slice())
        && let Ok(chat_jid_parsed) = chat_jid.parse::<Jid>()
        && let Ok(mid) = MessageId::new(&message_id)
        && let Some((sender, from_me, _ts)) = storage
            .lock()
            .ok()
            .and_then(|s| s.get_message_for_pdo(&chat_jid, &message_id).ok().flatten())
    {
        let sender_jid = if !from_me && chat_jid_parsed.is_group() {
            sender.parse::<Jid>().ok()
        } else {
            None
        };
        if let Ok(msg_ref) =
            MessageRef::new(&chat_jid_parsed, mid, sender_jid.as_ref(), from_me)
        {
            let req = MediaReuploadRequest {
                target: msg_ref,
                media_key: &key_arr,
            };
            tracing::info!("Tentando media_reupload para {chat_jid}/{message_id}");
            match client.media_reupload().request(&req).await {
                Ok(MediaRetryResult::Success {
                    direct_path: new_path,
                    ..
                }) => {
                    if let Ok(store) = storage.lock() {
                        let _ =
                            store.update_message_media_direct_path(&chat_jid, &message_id, &new_path);
                    }
                    crypto.direct_path = Some(new_path.clone());
                    if let Ok(reupload_params) = DownloadParams::reupload(
                        &new_path,
                        &media_key,
                        &file_sha256,
                        file_length,
                        media_type,
                    ) {
                        download_res = download_media_once(
                            &client,
                            &reupload_params,
                            crypto.kind,
                            &crypto.mimetype,
                            &message_id,
                            crypto.file_name.as_deref(),
                        )
                        .await;
                    }
                }
                Ok(other) => {
                    tracing::warn!("media_reupload sem sucesso para {message_id}: {other:?}");
                }
                Err(e) => {
                    tracing::warn!("media_reupload falhou para {message_id}: {e}");
                }
            }
        }
    }

    match download_res {
        Ok(local_path) => {
            let needs_poster = matches!(crypto.kind, ChatMediaKind::Video)
                && crypto
                    .thumb_path
                    .as_deref()
                    .map(|p| p.is_empty() || !Path::new(p).exists())
                    .unwrap_or(true);

            let mut new_waveform: Option<Vec<u8>> = None;
            let needs_waveform = matches!(crypto.kind, ChatMediaKind::Audio)
                && crypto
                    .waveform
                    .as_deref()
                    .is_none_or(|w| w.is_empty());
            if needs_waveform {
                let apath = local_path.clone();
                if let Ok(Ok(wf)) = tokio::task::spawn_blocking(move || {
                    media::extract_audio_waveform(Path::new(&apath))
                })
                .await
                    && !wf.is_empty()
                {
                    new_waveform = Some(wf);
                }
            }

            crypto.local_path = Some(local_path.clone());
            if let Some(wf) = new_waveform.clone() {
                crypto.waveform = Some(wf);
            }

            batcher.enqueue(StorageWriteOp::MediaLocalPath {
                chat_jid: chat_jid.clone(),
                message_id: message_id.clone(),
                local_path: local_path.clone(),
                thumb_path: None,
            });
            if new_waveform.is_some()
                && let Ok(store) = storage.lock()
            {
                let _ = store.upsert_message_media(&StoredMediaRecord {
                        chat_jid: chat_jid.clone(),
                        message_id: message_id.clone(),
                        kind: crypto.kind,
                        mimetype: crypto.mimetype.clone(),
                        direct_path: crypto.direct_path.clone(),
                        media_key: crypto.media_key.clone(),
                        file_sha256: crypto.file_sha256.clone(),
                        file_enc_sha256: crypto.file_enc_sha256.clone(),
                        file_length: crypto.file_length,
                        width: crypto.width,
                        height: crypto.height,
                        duration_secs: crypto.duration_secs,
                        is_animated: crypto.is_animated,
                        is_gif: crypto.is_gif,
                        caption: crypto.caption.clone(),
                        thumb_path: crypto.thumb_path.clone(),
                        local_path: crypto.local_path.clone(),
                        download_error: None,
                        file_name: crypto.file_name.clone(),
                        waveform: crypto.waveform.clone(),
                    });
            }
            let _ = evt_tx.send(WaEvent::MediaStateUpdated {
                chat_jid: chat_jid.clone(),
                message_id: message_id.clone(),
                media: crypto.to_media_info(MediaDownloadState::Ready),
            });

            if needs_poster {
                let batcher_bg = batcher.clone();
                let evt_bg = evt_tx.clone();
                let mut crypto_bg = crypto;
                let vpath_bg = local_path;
                let chat_jid_bg = chat_jid;
                let message_id_bg = message_id;
                tokio::spawn(async move {
                    let vpath_probe = vpath_bg.clone();
                    let mid_probe = message_id_bg.clone();
                    if let Ok(Ok(Some(poster))) = tokio::task::spawn_blocking(move || {
                        media::extract_video_poster(Path::new(&vpath_probe), &mid_probe)
                    })
                    .await
                    {
                        batcher_bg.enqueue(StorageWriteOp::MediaLocalPath {
                            chat_jid: chat_jid_bg.clone(),
                            message_id: message_id_bg.clone(),
                            local_path: vpath_bg,
                            thumb_path: Some(poster.clone()),
                        });
                        crypto_bg.thumb_path = Some(poster);
                        let _ = evt_bg.send(WaEvent::MediaStateUpdated {
                            chat_jid: chat_jid_bg,
                            message_id: message_id_bg,
                            media: crypto_bg.to_media_info(MediaDownloadState::Ready),
                        });
                    }
                });
            }
        }
        Err((err_msg, _)) => {
            tracing::warn!("Download de mídia falhou ({chat_jid}/{message_id}): {err_msg}");
            batcher.enqueue(StorageWriteOp::MediaError {
                chat_jid: chat_jid.clone(),
                message_id: message_id.clone(),
                error: err_msg.clone(),
            });
            let _ = evt_tx.send(WaEvent::MediaStateUpdated {
                chat_jid,
                message_id,
                media: crypto.to_media_info(MediaDownloadState::Failed(err_msg)),
            });
        }
    }
}

pub(super) async fn request_old_media_from_phone_task(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    chat_jid: String,
    message_id: String,
) {
    let Some((sender, from_me, timestamp)) = storage
        .lock()
        .ok()
        .and_then(|s| s.get_message_for_pdo(&chat_jid, &message_id).ok().flatten())
    else {
        tracing::warn!("PDO ignorado: mensagem não encontrada {chat_jid}/{message_id}");
        return;
    };

    let Ok(chat_jid_parsed) = chat_jid.parse::<Jid>() else {
        let _ = evt_tx.send(WaEvent::Error(format!(
            "Endereço (JID) inválido '{chat_jid}'"
        )));
        return;
    };

    let is_group = chat_jid_parsed.is_group();
    let sender_jid = if from_me {
        let snap = client.persistence_manager().get_device_snapshot();
        snap.lid
            .as_ref()
            .or(snap.pn.as_ref())
            .map(|j| j.to_non_ad())
            .unwrap_or_else(|| chat_jid_parsed.to_non_ad())
    } else if sender == "me" || sender.is_empty() {
        chat_jid_parsed.to_non_ad()
    } else {
        sender
            .parse::<Jid>()
            .map(|j| j.to_non_ad())
            .unwrap_or_else(|_| chat_jid_parsed.to_non_ad())
    };

    let Ok(mid) = MessageId::new(&message_id) else {
        tracing::warn!("PDO ignorado: message_id inválido '{message_id}'");
        return;
    };

    let info = Arc::new(MessageInfo {
        source: MessageSource {
            chat: chat_jid_parsed.to_non_ad(),
            sender: sender_jid,
            is_from_me: from_me,
            is_group,
            ..Default::default()
        },
        id: mid.as_str().into(),
        timestamp: whatsapp_rust::wacore::time::from_secs_or_now(timestamp),
        ..Default::default()
    });

    match client.send_pdo_placeholder_resend_request(&info).await {
        Ok(()) => {
            tracing::info!("PDO placeholder resend solicitado para {chat_jid}/{message_id}");
        }
        Err(e) => {
            tracing::warn!("Falha ao solicitar mídia via PDO ({chat_jid}/{message_id}): {e}");
        }
    }
}

pub(super) async fn fetch_older_history_task(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    chat_jid: String,
    count: i32,
) {
    let Ok(chat_jid_parsed) = chat_jid.parse::<Jid>() else {
        let _ = evt_tx.send(WaEvent::OlderHistoryLoaded {
            chat_jid,
            requested: false,
        });
        return;
    };

    let Some((oldest_id, from_me, ts)) = storage
        .lock()
        .ok()
        .and_then(|s| s.get_oldest_message_key(&chat_jid).ok().flatten())
    else {
        let _ = evt_tx.send(WaEvent::OlderHistoryLoaded {
            chat_jid,
            requested: false,
        });
        return;
    };

    match client
        .fetch_message_history(&chat_jid_parsed, &oldest_id, from_me, ts * 1000, count)
        .await
    {
        Ok(req_id) => {
            tracing::info!(
                "Histórico mais antigo solicitado para {chat_jid} (count={count}, req_id={req_id})"
            );
            let _ = evt_tx.send(WaEvent::OlderHistoryLoaded {
                chat_jid,
                requested: true,
            });
        }
        Err(e) => {
            tracing::warn!("Falha ao solicitar histórico antigo de {chat_jid}: {e}");
            let _ = evt_tx.send(WaEvent::OlderHistoryLoaded {
                chat_jid,
                requested: false,
            });
        }
    }
}

pub(super) fn persist_and_emit_sent_media(
    storage: &Arc<Mutex<AppStorage>>,
    evt_tx: &mpsc::UnboundedSender<WaEvent>,
    chat_jid: &str,
    sent_id: String,
    raw_bytes: Option<&[u8]>,
    rec: StoredMediaRecord,
    reply_to: Option<&ReplyTarget>,
) {
    let timestamp = Utc::now().timestamp();
    let is_group = chat_jid.ends_with("@g.us");
    let body = media_body_label_for_rec(&rec);
    let media_info = stored_media_to_info(&rec);
    let msg = ChatMessage {
        id: sent_id,
        chat_jid: chat_jid.to_string(),
        sender: "me".to_string(),
        sender_name: "Você".to_string(),
        body: body.clone(),
        timestamp,
        from_me: true,
        status: MessageReceiptStatus::Sent,
        is_forwarded: false,
        is_deleted: false,
        is_edited: false,
        edited_at: None,
        quoted_id: reply_to.map(|r| r.message_id.clone()),
        quoted_sender: reply_to.map(|r| r.sender_name.clone()),
        quoted_body: reply_to.map(|r| r.body.clone()),
        media: Some(media_info),
        reactions: Vec::new(),
        is_starred: false,
        is_pinned: false,
        is_view_once: false,
        poll: None,
        contact_card: None,
        location: None,
    };
    if let Ok(store) = storage.lock() {
        let _ = store.insert_message_with_proto(&msg, raw_bytes);
        let _ = store.upsert_message_media(&rec);
        let _ = store.upsert_chat_on_message(chat_jid, None, &body, timestamp, false, is_group);
    }
    let _ = evt_tx.send(WaEvent::MessageSent(msg));
}

pub(super) async fn send_image_task(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    chat_jid: String,
    file_path: String,
    caption: Option<String>,
    reply_to: Option<ReplyTarget>,
) {
    let jid: Jid = match chat_jid.parse() {
        Ok(j) => j,
        Err(e) => {
            let _ = evt_tx.send(WaEvent::Error(format!(
                "Endereço (JID) inválido '{chat_jid}': {e}"
            )));
            return;
        }
    };

    let fp = file_path.clone();
    let prep = match tokio::task::spawn_blocking(move || media::prepare_image_for_upload(Path::new(&fp)))
        .await
    {
        Ok(Ok(p)) => p,
        Ok(Err(e)) => {
            let _ = evt_tx.send(WaEvent::Error(format!("Falha ao preparar imagem: {e}")));
            return;
        }
        Err(e) => {
            let _ = evt_tx.send(WaEvent::Error(format!("Falha ao processar imagem: {e}")));
            return;
        }
    };

    let upload = match client
        .upload(prep.bytes.clone(), MediaType::Image, UploadOptions::default())
        .await
    {
        Ok(u) => u,
        Err(e) => {
            let _ = evt_tx.send(WaEvent::Error(format!("Falha ao enviar imagem: {e}")));
            return;
        }
    };

    let clean_caption = caption
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let mut opts = ImageOptions::default().with_mimetype(prep.mimetype.clone());
    if let Some(ref c) = clean_caption {
        opts = opts.with_caption(c.clone());
    }
    if !prep.jpeg_thumbnail.is_empty() {
        opts = opts.with_jpeg_thumbnail(prep.jpeg_thumbnail.clone());
    }
    if let Some(ref reply) = reply_to {
        opts = opts.with_context_info(build_reply_context(reply));
    }

    let mut proto = whatsapp_rust::media::image_message(upload.clone(), opts);
    if let Some(img) = proto.image_message.as_option_mut() {
        img.width = Some(prep.width);
        img.height = Some(prep.height);
    }

    match client.send_message(jid, proto).await {
        Ok(sent) => {
            let sent_id = sent.message_id.to_string();
            let raw_bytes = sent.message.try_encode_to_vec().ok();
            let local_path = media::save_media_bytes(
                ChatMediaKind::Image,
                &sent_id,
                &prep.mimetype,
                &prep.bytes,
            )
            .ok();
            let thumb_path = if !prep.jpeg_thumbnail.is_empty() {
                media::save_thumbnail(&sent_id, &prep.jpeg_thumbnail).ok()
            } else {
                None
            };
            let rec = StoredMediaRecord {
                chat_jid: chat_jid.clone(),
                message_id: sent_id.clone(),
                kind: ChatMediaKind::Image,
                mimetype: prep.mimetype,
                direct_path: Some(upload.direct_path),
                media_key: Some(upload.media_key.to_vec()),
                file_sha256: Some(upload.file_sha256.to_vec()),
                file_enc_sha256: Some(upload.file_enc_sha256.to_vec()),
                file_length: Some(upload.file_length),
                width: Some(prep.width),
                height: Some(prep.height),
                duration_secs: None,
                is_animated: false,
                is_gif: false,
                caption: clean_caption,
                thumb_path,
                local_path,
                download_error: None,
                file_name: None,
                waveform: None,
            };
            persist_and_emit_sent_media(
                &storage,
                &evt_tx,
                &chat_jid,
                sent_id,
                raw_bytes.as_deref(),
                rec,
                reply_to.as_ref(),
            );
        }
        Err(e) => {
            let _ = evt_tx.send(WaEvent::Error(format!("Falha ao enviar imagem: {e}")));
        }
    }
}

pub(super) async fn send_sticker_task(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    chat_jid: String,
    file_path: String,
    reply_to: Option<ReplyTarget>,
) {
    let jid: Jid = match chat_jid.parse() {
        Ok(j) => j,
        Err(e) => {
            let _ = evt_tx.send(WaEvent::Error(format!(
                "Endereço (JID) inválido '{chat_jid}': {e}"
            )));
            return;
        }
    };

    let fp = file_path.clone();
    let prep =
        match tokio::task::spawn_blocking(move || media::prepare_sticker_for_upload(Path::new(&fp)))
            .await
        {
            Ok(Ok(p)) => p,
            Ok(Err(e)) => {
                let _ = evt_tx.send(WaEvent::Error(format!(
                    "Falha ao preparar figurinha: {e}"
                )));
                return;
            }
            Err(e) => {
                let _ = evt_tx.send(WaEvent::Error(format!(
                    "Falha ao processar figurinha: {e}"
                )));
                return;
            }
        };

    let upload = match client
        .upload(
            prep.bytes.clone(),
            MediaType::Sticker,
            UploadOptions::default(),
        )
        .await
    {
        Ok(u) => u,
        Err(e) => {
            let _ = evt_tx.send(WaEvent::Error(format!("Falha ao enviar figurinha: {e}")));
            return;
        }
    };

    let mut stk = wa::message::StickerMessage::default();
    stk.url = Some(upload.url.clone());
    stk.direct_path = Some(upload.direct_path.clone());
    stk.media_key = Some(upload.media_key.to_vec());
    stk.file_sha256 = Some(upload.file_sha256.to_vec());
    stk.file_enc_sha256 = Some(upload.file_enc_sha256.to_vec());
    stk.file_length = Some(upload.file_length);
    stk.media_key_timestamp = Some(upload.media_key_timestamp);
    stk.mimetype = Some("image/webp".to_string());
    stk.width = Some(prep.width);
    stk.height = Some(prep.height);
    stk.is_animated = Some(prep.is_animated);
    if !prep.png_thumbnail.is_empty() {
        stk.png_thumbnail = Some(prep.png_thumbnail.clone());
    }
    if let Some(ref reply) = reply_to {
        stk.context_info = MessageField::some(*build_reply_context(reply));
    }

    let mut proto = wa::Message::default();
    proto.sticker_message = MessageField::some(stk);

    match client.send_message(jid, proto).await {
        Ok(sent) => {
            let sent_id = sent.message_id.to_string();
            let raw_bytes = sent.message.try_encode_to_vec().ok();
            let local_path = media::save_media_bytes(
                ChatMediaKind::Sticker,
                &sent_id,
                "image/webp",
                &prep.bytes,
            )
            .ok();
            let thumb_path = if !prep.png_thumbnail.is_empty() {
                media::save_thumbnail(&sent_id, &prep.png_thumbnail).ok()
            } else {
                None
            };
            let rec = StoredMediaRecord {
                chat_jid: chat_jid.clone(),
                message_id: sent_id.clone(),
                kind: ChatMediaKind::Sticker,
                mimetype: "image/webp".to_string(),
                direct_path: Some(upload.direct_path),
                media_key: Some(upload.media_key.to_vec()),
                file_sha256: Some(upload.file_sha256.to_vec()),
                file_enc_sha256: Some(upload.file_enc_sha256.to_vec()),
                file_length: Some(upload.file_length),
                width: Some(prep.width),
                height: Some(prep.height),
                duration_secs: None,
                is_animated: prep.is_animated,
                is_gif: false,
                caption: None,
                thumb_path,
                local_path,
                download_error: None,
                file_name: None,
                waveform: None,
            };
            persist_and_emit_sent_media(
                &storage,
                &evt_tx,
                &chat_jid,
                sent_id,
                raw_bytes.as_deref(),
                rec,
                reply_to.as_ref(),
            );
        }
        Err(e) => {
            let _ = evt_tx.send(WaEvent::Error(format!("Falha ao enviar figurinha: {e}")));
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn send_video_task(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    chat_jid: String,
    file_path: String,
    caption: Option<String>,
    gif_playback: bool,
    reply_to: Option<ReplyTarget>,
) {
    let jid: Jid = match chat_jid.parse() {
        Ok(j) => j,
        Err(e) => {
            let _ = evt_tx.send(WaEvent::Error(format!(
                "Endereço (JID) inválido '{chat_jid}': {e}"
            )));
            return;
        }
    };

    let fp = file_path.clone();
    let prep =
        match tokio::task::spawn_blocking(move || media::prepare_video_for_upload(Path::new(&fp)))
            .await
        {
            Ok(Ok(p)) => p,
            Ok(Err(e)) => {
                let _ = evt_tx.send(WaEvent::Error(format!("Falha ao preparar vídeo: {e}")));
                return;
            }
            Err(e) => {
                let _ = evt_tx.send(WaEvent::Error(format!("Falha ao processar vídeo: {e}")));
                return;
            }
        };

    let upload = match client
        .upload(prep.bytes.clone(), MediaType::Video, UploadOptions::default())
        .await
    {
        Ok(u) => u,
        Err(e) => {
            let _ = evt_tx.send(WaEvent::Error(format!("Falha ao enviar vídeo: {e}")));
            return;
        }
    };

    let clean_caption = caption
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let mut opts = VideoOptions::default()
        .with_mimetype(prep.mimetype.clone())
        .with_duration_seconds(prep.duration_secs)
        .with_gif_playback(gif_playback);
    if let Some(ref c) = clean_caption {
        opts = opts.with_caption(c.clone());
    }
    if !prep.jpeg_thumbnail.is_empty() {
        opts = opts.with_jpeg_thumbnail(prep.jpeg_thumbnail.clone());
    }
    if let Some(ref reply) = reply_to {
        opts = opts.with_context_info(build_reply_context(reply));
    }

    let mut proto = whatsapp_rust::media::video_message(upload.clone(), opts);
    if let Some(vid) = proto.video_message.as_option_mut() {
        vid.width = Some(prep.width);
        vid.height = Some(prep.height);
    }

    match client.send_message(jid, proto).await {
        Ok(sent) => {
            let sent_id = sent.message_id.to_string();
            let raw_bytes = sent.message.try_encode_to_vec().ok();
            let local_path = media::save_media_bytes(
                ChatMediaKind::Video,
                &sent_id,
                &prep.mimetype,
                &prep.bytes,
            )
            .ok();
            let thumb_path = if !prep.jpeg_thumbnail.is_empty() {
                media::save_thumbnail(&sent_id, &prep.jpeg_thumbnail).ok()
            } else {
                None
            };
            let rec = StoredMediaRecord {
                chat_jid: chat_jid.clone(),
                message_id: sent_id.clone(),
                kind: ChatMediaKind::Video,
                mimetype: prep.mimetype,
                direct_path: Some(upload.direct_path),
                media_key: Some(upload.media_key.to_vec()),
                file_sha256: Some(upload.file_sha256.to_vec()),
                file_enc_sha256: Some(upload.file_enc_sha256.to_vec()),
                file_length: Some(upload.file_length),
                width: Some(prep.width),
                height: Some(prep.height),
                duration_secs: Some(prep.duration_secs),
                is_animated: false,
                is_gif: gif_playback,
                caption: clean_caption,
                thumb_path,
                local_path,
                download_error: None,
                file_name: None,
                waveform: None,
            };
            persist_and_emit_sent_media(
                &storage,
                &evt_tx,
                &chat_jid,
                sent_id,
                raw_bytes.as_deref(),
                rec,
                reply_to.as_ref(),
            );
        }
        Err(e) => {
            let _ = evt_tx.send(WaEvent::Error(format!("Falha ao enviar vídeo: {e}")));
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn send_audio_task(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    chat_jid: String,
    file_path: String,
    duration_secs: u32,
    waveform: Vec<u8>,
    ptt: bool,
    reply_to: Option<ReplyTarget>,
) {
    let jid: Jid = match chat_jid.parse() {
        Ok(j) => j,
        Err(e) => {
            let _ = evt_tx.send(WaEvent::Error(format!(
                "Endereço (JID) inválido '{chat_jid}': {e}"
            )));
            return;
        }
    };

    let fp = file_path.clone();
    let wf_in = waveform;
    let prep = match tokio::task::spawn_blocking(move || -> anyhow::Result<(Vec<u8>, String, Vec<u8>)> {
        let p = Path::new(&fp);
        let bytes = std::fs::read(p)?;
        anyhow::ensure!(!bytes.is_empty(), "arquivo de áudio está vazio");
        let mimetype = infer_audio_mimetype(p);
        let wf = if wf_in.is_empty() {
            media::extract_audio_waveform(p).unwrap_or_default()
        } else {
            wf_in
        };
        Ok((bytes, mimetype, wf))
    })
    .await
    {
        Ok(Ok(res)) => res,
        Ok(Err(e)) => {
            let _ = evt_tx.send(WaEvent::Error(format!("Falha ao preparar áudio: {e}")));
            return;
        }
        Err(e) => {
            let _ = evt_tx.send(WaEvent::Error(format!("Falha ao processar áudio: {e}")));
            return;
        }
    };
    let (bytes, mimetype, final_waveform) = prep;

    let upload = match client
        .upload(bytes.clone(), MediaType::Audio, UploadOptions::default())
        .await
    {
        Ok(u) => u,
        Err(e) => {
            let _ = evt_tx.send(WaEvent::Error(format!("Falha ao enviar áudio: {e}")));
            return;
        }
    };

    let mut opts = AudioOptions::default()
        .with_ptt(ptt)
        .with_duration_seconds(duration_secs)
        .with_mimetype(mimetype.clone());
    if !final_waveform.is_empty() {
        opts = opts.with_waveform(final_waveform.clone());
    }
    if let Some(ref reply) = reply_to {
        opts = opts.with_context_info(build_reply_context(reply));
    }

    let proto = whatsapp_rust::media::audio_message(upload.clone(), opts);
    match client.send_message(jid, proto).await {
        Ok(sent) => {
            let sent_id = sent.message_id.to_string();
            let raw_bytes = sent.message.try_encode_to_vec().ok();
            let local_path = media::save_media_bytes(
                ChatMediaKind::Audio,
                &sent_id,
                &mimetype,
                &bytes,
            )
            .ok();
            let rec = StoredMediaRecord {
                chat_jid: chat_jid.clone(),
                message_id: sent_id.clone(),
                kind: ChatMediaKind::Audio,
                mimetype,
                direct_path: Some(upload.direct_path),
                media_key: Some(upload.media_key.to_vec()),
                file_sha256: Some(upload.file_sha256.to_vec()),
                file_enc_sha256: Some(upload.file_enc_sha256.to_vec()),
                file_length: Some(upload.file_length),
                width: None,
                height: None,
                duration_secs: Some(duration_secs),
                is_animated: false,
                is_gif: false,
                caption: None,
                thumb_path: None,
                local_path,
                download_error: None,
                file_name: None,
                waveform: (!final_waveform.is_empty()).then_some(final_waveform),
            };
            persist_and_emit_sent_media(
                &storage,
                &evt_tx,
                &chat_jid,
                sent_id,
                raw_bytes.as_deref(),
                rec,
                reply_to.as_ref(),
            );
        }
        Err(e) => {
            let _ = evt_tx.send(WaEvent::Error(format!("Falha ao enviar áudio: {e}")));
        }
    }
}

pub(super) async fn send_document_task(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    chat_jid: String,
    file_path: String,
    caption: Option<String>,
    reply_to: Option<ReplyTarget>,
) {
    let jid: Jid = match chat_jid.parse() {
        Ok(j) => j,
        Err(e) => {
            let _ = evt_tx.send(WaEvent::Error(format!(
                "Endereço (JID) inválido '{chat_jid}': {e}"
            )));
            return;
        }
    };

    let fp = file_path.clone();
    let prep = match tokio::task::spawn_blocking(move || {
        media::prepare_document_for_upload(Path::new(&fp))
    })
    .await
    {
        Ok(Ok(p)) => p,
        Ok(Err(e)) => {
            let _ = evt_tx.send(WaEvent::Error(format!("Falha ao preparar documento: {e}")));
            return;
        }
        Err(e) => {
            let _ = evt_tx.send(WaEvent::Error(format!("Falha ao processar documento: {e}")));
            return;
        }
    };

    let upload = match client
        .upload(
            prep.bytes.clone(),
            MediaType::Document,
            UploadOptions::default(),
        )
        .await
    {
        Ok(u) => u,
        Err(e) => {
            let _ = evt_tx.send(WaEvent::Error(format!("Falha ao enviar documento: {e}")));
            return;
        }
    };

    let clean_caption = caption
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let mut opts = DocumentOptions::default()
        .with_file_name(prep.file_name.clone())
        .with_mimetype(prep.mimetype.clone());
    if let Some(ref c) = clean_caption {
        opts = opts.with_caption(c.clone());
    }
    if let Some(ref reply) = reply_to {
        opts = opts.with_context_info(build_reply_context(reply));
    }

    let proto = whatsapp_rust::media::document_message(upload.clone(), opts);
    match client.send_message(jid, proto).await {
        Ok(sent) => {
            let sent_id = sent.message_id.to_string();
            let raw_bytes = sent.message.try_encode_to_vec().ok();
            let local_path = {
                let target = target_document_path(&sent_id, &prep.mimetype, Some(&prep.file_name));
                if let Some(parent) = target.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if std::fs::write(&target, &prep.bytes).is_ok() {
                    Some(target.to_string_lossy().into_owned())
                } else {
                    media::save_media_bytes(
                        ChatMediaKind::Document,
                        &sent_id,
                        &prep.mimetype,
                        &prep.bytes,
                    )
                    .ok()
                }
            };
            let rec = StoredMediaRecord {
                chat_jid: chat_jid.clone(),
                message_id: sent_id.clone(),
                kind: ChatMediaKind::Document,
                mimetype: prep.mimetype,
                direct_path: Some(upload.direct_path),
                media_key: Some(upload.media_key.to_vec()),
                file_sha256: Some(upload.file_sha256.to_vec()),
                file_enc_sha256: Some(upload.file_enc_sha256.to_vec()),
                file_length: Some(upload.file_length),
                width: None,
                height: None,
                duration_secs: None,
                is_animated: false,
                is_gif: false,
                caption: clean_caption,
                thumb_path: None,
                local_path,
                download_error: None,
                file_name: Some(prep.file_name),
                waveform: None,
            };
            persist_and_emit_sent_media(
                &storage,
                &evt_tx,
                &chat_jid,
                sent_id,
                raw_bytes.as_deref(),
                rec,
                reply_to.as_ref(),
            );
        }
        Err(e) => {
            let _ = evt_tx.send(WaEvent::Error(format!("Falha ao enviar documento: {e}")));
        }
    }
}
