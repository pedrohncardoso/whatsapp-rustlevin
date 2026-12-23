use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use chrono::Utc;
use tokio::sync::{Notify, Semaphore, mpsc};
use whatsapp_rust::features::{ChatActivity, GroupDescription, PresenceStatus};
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::stanza::groups::GroupNotificationAction;
use whatsapp_rust::wacore::types::call::{CallAction, ElsewhereOutcome};
use whatsapp_rust::wacore::types::presence::ReceiptType;
use whatsapp_rust::wacore_binary::JidExt;
use whatsapp_rust::waproto::protobuf::Message as ProtoMessage;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::pair_code::PairCodeOptions;
use whatsapp_rust::{
    CreateCommunityOptions, EventDelivery, MessageId, MessageRef, ProfilePictureLookup,
    ProfilePictureRequest, ProfilePictureTarget, ProfilePictureType, RevokeType, SendOptions,
    SendRequest, schemas,
};

use crate::avatars;
use crate::models::{
    CallOutcome, Chat, ChatActivityKind, ChatMediaKind, ChatMessage, ConnectionStatus,
    ContactCardData, LocationData, MessageReceiptStatus, WaCommand, WaEvent, digits_only,
    display_name_from_jid, normalize_phone_to_jid, strip_device_suffix,
};
use crate::storage::{AppStorage, StoredMediaRecord, StoredStatusRecord};

use super::actions::*;
use super::calls_communities::*;
use super::channels::*;
use super::media::*;
use super::proto::*;
use super::status::*;
use super::sync::*;
use super::write_batching::{StorageWriteOp, WriteBatcher};
use super::{EVENT_QUEUE_CAPACITY, STATUS_BROADCAST_JID};

/// Inicia o worker assíncrono do WhatsApp em uma thread Tokio dedicada.
/// Devolve o remetente de comandos (UI -> WA) e o receptor de eventos (WA -> UI).
pub fn spawn_worker(
    shared_storage: Option<Arc<Mutex<AppStorage>>>,
) -> (
    mpsc::UnboundedSender<WaCommand>,
    mpsc::UnboundedReceiver<WaEvent>,
) {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (evt_tx, evt_rx) = mpsc::unbounded_channel();

    std::thread::Builder::new()
        .name("wa-worker".to_string())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = evt_tx.send(WaEvent::Error(format!(
                        "Falha ao iniciar runtime async: {e}"
                    )));
                    let _ = evt_tx.send(WaEvent::StatusChanged(ConnectionStatus::Disconnected(
                        e.to_string(),
                    )));
                    return;
                }
            };

            rt.block_on(async move {
                run_worker_loop(shared_storage, cmd_rx, evt_tx).await;
            });
        })
        .expect("falha ao criar thread do worker WhatsApp");

    (cmd_tx, evt_rx)
}

async fn run_worker_loop(
    shared_storage: Option<Arc<Mutex<AppStorage>>>,
    mut cmd_rx: mpsc::UnboundedReceiver<WaCommand>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
) {
    let storage = match shared_storage {
        Some(s) => s,
        None => match AppStorage::open(crate::paths::messages_db_path()) {
            Ok(s) => Arc::new(Mutex::new(s)),
            Err(e) => {
                let _ = evt_tx.send(WaEvent::Error(format!(
                    "Falha ao abrir banco de mensagens: {e}"
                )));
                let _ = evt_tx.send(WaEvent::StatusChanged(ConnectionStatus::Disconnected(
                    e.to_string(),
                )));
                return;
            }
        },
    };

    let active_client: Arc<Mutex<Option<Arc<Client>>>> = Arc::new(Mutex::new(None));
    let pairing_client: Arc<Mutex<Option<Arc<Client>>>> = Arc::new(Mutex::new(None));
    let sync_in_flight = Arc::new(AtomicBool::new(false));
    let in_flight_media: Arc<Mutex<HashSet<(String, String)>>> =
        Arc::new(Mutex::new(HashSet::new()));
    let in_flight_status_media: Arc<Mutex<HashSet<String>>> =
        Arc::new(Mutex::new(HashSet::new()));
    let in_flight_channel_media: Arc<Mutex<HashSet<(String, String)>>> =
        Arc::new(Mutex::new(HashSet::new()));
    let user_media_sem = Arc::new(Semaphore::new(6));
    let bg_media_sem = Arc::new(Semaphore::new(6));
    let write_batcher = WriteBatcher::spawn(storage.clone());

    // Backfill em background de mídias antigas que já possuem raw_proto em zap_messages.db
    spawn_media_backfill_task(storage.clone(), evt_tx.clone());

    let mut current_bot = start_bot(
        storage.clone(),
        write_batcher.clone(),
        evt_tx.clone(),
        active_client.clone(),
        pairing_client.clone(),
        sync_in_flight.clone(),
        in_flight_status_media.clone(),
        bg_media_sem.clone(),
    )
    .await;

    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            WaCommand::SendText {
                chat_jid,
                text,
                reply_to,
            } => {
                let text = text.trim().to_string();
                if text.is_empty() {
                    continue;
                }

                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let Some(client) = client_opt else {
                    let _ = evt_tx.send(WaEvent::Error(
                        "Ainda não conectado ao WhatsApp. Escaneie o QR Code primeiro.".to_string(),
                    ));
                    continue;
                };

                let jid: Jid = match chat_jid.parse() {
                    Ok(j) => j,
                    Err(e) => {
                        let _ = evt_tx.send(WaEvent::Error(format!(
                            "Endereço (JID) inválido '{chat_jid}': {e}"
                        )));
                        continue;
                    }
                };

                let ephemeral_exp = storage
                    .lock()
                    .ok()
                    .map(|s| s.get_chat_ephemeral_expiration(&chat_jid))
                    .unwrap_or(0);

                let send_res = if let Some(ref reply) = reply_to {
                    let proto = build_reply_proto(&text, reply);
                    if ephemeral_exp > 0 {
                        client
                            .send(
                                SendRequest::new(&jid, proto).with_options(
                                    SendOptions::default().with_ephemeral_expiration(ephemeral_exp),
                                ),
                            )
                            .await
                    } else {
                        client.send_message(jid, proto).await
                    }
                } else if ephemeral_exp > 0 {
                    let mut proto = wa::Message::default();
                    proto.conversation = Some(text.clone());
                    client
                        .send(
                            SendRequest::new(&jid, proto).with_options(
                                SendOptions::default().with_ephemeral_expiration(ephemeral_exp),
                            ),
                        )
                        .await
                } else {
                    client.send_text(jid, text.clone()).await
                };

                match send_res {
                    Ok(sent) => {
                        let timestamp = Utc::now().timestamp();
                        let is_group = chat_jid.ends_with("@g.us");
                        let raw_bytes = sent.message.try_encode_to_vec().ok();
                        let msg = ChatMessage {
                            id: sent.message_id.to_string(),
                            chat_jid: chat_jid.clone(),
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
                            quoted_id: reply_to.as_ref().map(|r| r.message_id.clone()),
                            quoted_sender: reply_to.as_ref().map(|r| r.sender_name.clone()),
                            quoted_body: reply_to.as_ref().map(|r| r.body.clone()),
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
                                &chat_jid,
                                None,
                                &text,
                                timestamp,
                                false,
                                is_group,
                            );
                        }
                        let _ = evt_tx.send(WaEvent::MessageSent(msg));
                    }
                    Err(e) => {
                        let _ = evt_tx.send(WaEvent::Error(format!(
                            "Falha ao enviar mensagem: {e}"
                        )));
                    }
                }
            }
            WaCommand::ForwardMessages {
                source_chat_jid,
                message_ids,
                target_chat_jids,
            } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let Some(client) = client_opt else {
                    let _ = evt_tx.send(WaEvent::Error(
                        "Conecte-se ao WhatsApp para encaminhar mensagens.".to_string(),
                    ));
                    continue;
                };

                // Carrega em ordem cronológica
                let mut items: Vec<(ChatMessage, Option<Vec<u8>>)> = Vec::new();
                if let Ok(store) = storage.lock() {
                    for msg_id in &message_ids {
                        if let Ok(Some((m, raw))) =
                            store.get_message_with_proto(&source_chat_jid, msg_id)
                            && !m.is_deleted
                        {
                            items.push((m, raw));
                        }
                    }
                }
                items.sort_by(|a, b| a.0.timestamp.cmp(&b.0.timestamp).then(a.0.id.cmp(&b.0.id)));

                let mut sent_count = 0usize;
                for (orig_msg, raw_proto) in &items {
                    let wa_msg = raw_proto
                        .as_deref()
                        .and_then(|b| wa::Message::decode_from_slice(b).ok())
                        .map(|m| {
                            if is_lottie_wrapped(&m)
                                && let Some(stk) = m.get_base_message().sticker_message.as_option()
                            {
                                let mut unwrapped_stk = stk.clone();
                                unwrapped_stk.is_animated = Some(true);
                                let mut out = wa::Message::default();
                                out.sticker_message = MessageField::some(unwrapped_stk);
                                return out;
                            }
                            m
                        })
                        .unwrap_or_else(|| wa::Message::text(&orig_msg.body));

                    let orig_media_crypto = storage.lock().ok().and_then(|s| {
                        s.get_message_media_crypto(&source_chat_jid, &orig_msg.id)
                            .ok()
                            .flatten()
                    });

                    for target_str in &target_chat_jids {
                        let Ok(target_jid) = target_str.parse::<Jid>() else {
                            let _ = evt_tx.send(WaEvent::Error(format!(
                                "Destino inválido para encaminhamento: {target_str}"
                            )));
                            continue;
                        };
                        match client.forward_message(target_jid, &wa_msg).await {
                            Ok(sent) => {
                                sent_count += 1;
                                let timestamp = Utc::now().timestamp();
                                let is_group = target_str.ends_with("@g.us");
                                let new_id = sent.message_id.to_string();
                                let raw_bytes = sent.message.try_encode_to_vec().ok();

                                let fwd_media_rec = orig_media_crypto
                                    .as_ref()
                                    .map(|c| {
                                        let valid_local = c
                                            .local_path
                                            .as_deref()
                                            .filter(|p| !p.is_empty() && Path::new(p).exists())
                                            .map(ToOwned::to_owned);
                                        let valid_thumb = c
                                            .thumb_path
                                            .as_deref()
                                            .filter(|p| !p.is_empty() && Path::new(p).exists())
                                            .map(ToOwned::to_owned);
                                        StoredMediaRecord {
                                            chat_jid: target_str.clone(),
                                            message_id: new_id.clone(),
                                            kind: c.kind,
                                            mimetype: c.mimetype.clone(),
                                            direct_path: c.direct_path.clone(),
                                            media_key: c.media_key.clone(),
                                            file_sha256: c.file_sha256.clone(),
                                            file_enc_sha256: c.file_enc_sha256.clone(),
                                            file_length: c.file_length,
                                            width: c.width,
                                            height: c.height,
                                            duration_secs: c.duration_secs,
                                            is_animated: c.is_animated,
                                            is_gif: c.is_gif,
                                            caption: c.caption.clone(),
                                            thumb_path: valid_thumb,
                                            local_path: valid_local,
                                            download_error: None,
                                            file_name: c.file_name.clone(),
                                            waveform: c.waveform.clone(),
                                        }
                                    })
                                    .or_else(|| {
                                        extract_media_from_proto(target_str, &new_id, &sent.message)
                                            .or_else(|| {
                                                extract_media_from_proto(
                                                    target_str, &new_id, &wa_msg,
                                                )
                                            })
                                    });
                                let fwd_media_info =
                                    fwd_media_rec.as_ref().map(stored_media_to_info);

                                let fwd_msg = ChatMessage {
                                    id: new_id,
                                    chat_jid: target_str.clone(),
                                    sender: "me".to_string(),
                                    sender_name: "Você".to_string(),
                                    body: orig_msg.body.clone(),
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
                                    media: fwd_media_info,
                                    reactions: Vec::new(),
                                    is_starred: false,
                                    is_pinned: false,
                                    is_view_once: false,
                                    poll: None,
                                    contact_card: None,
                                    location: None,
                                };
                                if let Ok(store) = storage.lock() {
                                    let _ = store.insert_message_with_proto(
                                        &fwd_msg,
                                        raw_bytes.as_deref(),
                                    );
                                    if let Some(ref rec) = fwd_media_rec {
                                        let _ = store.upsert_message_media(rec);
                                    }
                                    let _ = store.upsert_chat_on_message(
                                        target_str,
                                        None,
                                        &orig_msg.body,
                                        timestamp,
                                        false,
                                        is_group,
                                    );
                                }
                                let _ = evt_tx.send(WaEvent::MessageSent(fwd_msg));
                            }
                            Err(e) => {
                                let _ = evt_tx.send(WaEvent::Error(format!(
                                    "Falha ao encaminhar mensagem: {e}"
                                )));
                            }
                        }
                    }
                }

                if sent_count > 0 {
                    let _ = evt_tx.send(WaEvent::MessagesForwarded {
                        count: items.len(),
                        targets: target_chat_jids.len(),
                    });
                    let _ = evt_tx.send(WaEvent::ChatsRefreshed);
                }
            }
            WaCommand::DeleteMessagesForMe {
                chat_jid,
                message_ids,
            } => {
                if let Some(client) = active_client.lock().ok().and_then(|g| g.clone())
                    && let Ok(chat_jid_parsed) = chat_jid.parse::<Jid>()
                {
                    let to_sync: Vec<ChatMessage> = storage
                        .lock()
                        .ok()
                        .map(|store| {
                            message_ids
                                .iter()
                                .filter_map(|id| {
                                    store
                                        .get_message_with_proto(&chat_jid, id)
                                        .ok()
                                        .flatten()
                                        .map(|(m, _)| m)
                                })
                                .collect()
                        })
                        .unwrap_or_default();

                    for msg in &to_sync {
                        let Ok(mid) = MessageId::new(&msg.id) else {
                            continue;
                        };
                        let sender_jid = if !msg.from_me && chat_jid_parsed.is_group() {
                            msg.sender.parse::<Jid>().ok()
                        } else {
                            None
                        };
                        if let Ok(msg_ref) = MessageRef::new(
                            &chat_jid_parsed,
                            mid,
                            sender_jid.as_ref(),
                            msg.from_me,
                        ) && let Err(e) = client
                            .chat_actions()
                            .delete_message_for_me(&msg_ref, false, Some(msg.timestamp))
                            .await
                        {
                            tracing::warn!(
                                "Falha ao sincronizar exclusão 'para mim' ({}): {e}",
                                msg.id
                            );
                        }
                    }
                }

                if let Ok(store) = storage.lock() {
                    let _ = store.delete_messages_for_me(&chat_jid, &message_ids);
                }
                let _ = evt_tx.send(WaEvent::MessagesDeletedForMe {
                    chat_jid,
                    message_ids,
                });
                let _ = evt_tx.send(WaEvent::ChatsRefreshed);
            }
            WaCommand::RevokeMessagesForEveryone {
                chat_jid,
                message_ids,
            } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let Some(client) = client_opt else {
                    let _ = evt_tx.send(WaEvent::Error(
                        "Conecte-se ao WhatsApp para apagar mensagens para todos.".to_string(),
                    ));
                    continue;
                };
                let Ok(jid) = chat_jid.parse::<Jid>() else {
                    let _ = evt_tx.send(WaEvent::Error(format!(
                        "Endereço (JID) inválido '{chat_jid}'"
                    )));
                    continue;
                };

                for msg_id in &message_ids {
                    let from_me = storage
                        .lock()
                        .ok()
                        .and_then(|s| s.get_message_with_proto(&chat_jid, msg_id).ok().flatten())
                        .map(|(m, _)| m.from_me)
                        .unwrap_or(false);

                    if !from_me {
                        let _ = evt_tx.send(WaEvent::Error(
                            "Só é possível apagar para todos mensagens enviadas por você."
                                .to_string(),
                        ));
                        continue;
                    }

                    match client
                        .revoke_message_raw(jid.clone(), msg_id.clone(), RevokeType::Sender)
                        .await
                    {
                        Ok(_) => {
                            if let Ok(store) = storage.lock() {
                                let _ = store.mark_message_revoked(&chat_jid, msg_id, true);
                            }
                            let _ = evt_tx.send(WaEvent::MessageRevoked {
                                chat_jid: chat_jid.clone(),
                                message_id: msg_id.clone(),
                                by_me: true,
                            });
                        }
                        Err(e) => {
                            let _ = evt_tx.send(WaEvent::Error(format!(
                                "Falha ao apagar para todos: {e}"
                            )));
                        }
                    }
                }
                let _ = evt_tx.send(WaEvent::ChatsRefreshed);
            }
            WaCommand::StartNewChat { phone } => {
                let Some(jid) = normalize_phone_to_jid(&phone) else {
                    let _ = evt_tx.send(WaEvent::Error(
                        "Número inválido. Informe com DDI e DDD (ex: 5511999999999).".to_string(),
                    ));
                    continue;
                };

                let is_group = jid.ends_with("@g.us");
                let phone_number = jid
                    .strip_suffix("@s.whatsapp.net")
                    .map(digits_only)
                    .filter(|s| !s.is_empty());
                let chat = Chat {
                    jid: jid.clone(),
                    name: display_name_from_jid(&jid),
                    phone_number,
                    avatar_path: None,
                    last_message: String::new(),
                    last_sender_name: None,
                    last_from_me: false,
                    last_message_status: MessageReceiptStatus::Sent,
                    last_timestamp: Utc::now().timestamp(),
                    unread_count: 0,
                    is_group,
                    is_pinned: false,
                    is_muted: false,
                    is_favorite: false,
                    is_archived: false,
                    pinned_message_id: None,
                    has_unviewed_status: false,
                    is_blocked: false,
                    draft: None,
                    ephemeral_expiration: 0,
                };
                if let Ok(store) = storage.lock() {
                    let _ = store.upsert_chat(&chat);
                    let _ = store.resolve_and_refresh_all_chat_names();
                }
                let _ = evt_tx.send(WaEvent::ChatOpened(chat));
                let _ = evt_tx.send(WaEvent::ChatsRefreshed);
            }
            WaCommand::FetchGroupAvatars { chat_jid } => {
                if let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) {
                    let storage_grp = storage.clone();
                    let batcher_grp = write_batcher.clone();
                    let evt_grp = evt_tx.clone();
                    tokio::spawn(async move {
                        fetch_group_participant_avatars(
                            client,
                            storage_grp,
                            batcher_grp,
                            evt_grp,
                            chat_jid,
                        )
                        .await;
                    });
                }
            }
            WaCommand::FetchContactProfile { jid, common_gid } => {
                if let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) {
                    let storage_p = storage.clone();
                    let batcher_p = write_batcher.clone();
                    let evt_p = evt_tx.clone();
                    tokio::spawn(async move {
                        fetch_contact_profile_task(
                            client,
                            storage_p,
                            batcher_p,
                            evt_p,
                            jid,
                            common_gid,
                        )
                        .await;
                    });
                }
            }
            WaCommand::FetchGroupInfo { group_jid } => {
                if let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) {
                    let storage_g = storage.clone();
                    let batcher_g = write_batcher.clone();
                    let evt_g = evt_tx.clone();
                    tokio::spawn(async move {
                        fetch_group_info_task(client, storage_g, batcher_g, evt_g, group_jid).await;
                    });
                }
            }
            WaCommand::FetchFullPhoto {
                jid,
                is_group,
                common_gid,
            } => {
                if let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) {
                    let evt_f = evt_tx.clone();
                    tokio::spawn(async move {
                        fetch_full_photo_task(client, evt_f, jid, is_group, common_gid).await;
                    });
                }
            }
            WaCommand::DownloadMedia {
                chat_jid,
                message_id,
            } => {
                let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) else {
                    continue;
                };
                let storage_dl = storage.clone();
                let batcher_dl = write_batcher.clone();
                let evt_dl = evt_tx.clone();
                let in_flight = in_flight_media.clone();
                let is_user_priority = storage
                    .lock()
                    .ok()
                    .and_then(|s| s.get_message_media_crypto(&chat_jid, &message_id).ok().flatten())
                    .is_some_and(|c| matches!(c.kind, ChatMediaKind::Video | ChatMediaKind::Document));
                let sem = if is_user_priority {
                    user_media_sem.clone()
                } else {
                    bg_media_sem.clone()
                };
                tokio::spawn(async move {
                    download_media_task(
                        client,
                        storage_dl,
                        batcher_dl,
                        evt_dl,
                        in_flight,
                        sem,
                        chat_jid,
                        message_id,
                    )
                    .await;
                });
            }
            WaCommand::RequestOldMediaFromPhone {
                chat_jid,
                message_id,
            } => {
                let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) else {
                    let _ = evt_tx.send(WaEvent::Error(
                        "Conecte-se ao WhatsApp para solicitar mídia do celular.".to_string(),
                    ));
                    continue;
                };
                let storage_pdo = storage.clone();
                let evt_pdo = evt_tx.clone();
                tokio::spawn(async move {
                    request_old_media_from_phone_task(
                        client,
                        storage_pdo,
                        evt_pdo,
                        chat_jid,
                        message_id,
                    )
                    .await;
                });
            }
            WaCommand::FetchOlderHistory { chat_jid, count } => {
                let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) else {
                    let _ = evt_tx.send(WaEvent::OlderHistoryLoaded {
                        chat_jid,
                        requested: false,
                    });
                    continue;
                };
                let storage_hist = storage.clone();
                let evt_hist = evt_tx.clone();
                tokio::spawn(async move {
                    fetch_older_history_task(client, storage_hist, evt_hist, chat_jid, count).await;
                });
            }
            WaCommand::SendImage {
                chat_jid,
                file_path,
                caption,
                reply_to,
            } => {
                let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) else {
                    let _ = evt_tx.send(WaEvent::Error(
                        "Ainda não conectado ao WhatsApp. Escaneie o QR Code primeiro.".to_string(),
                    ));
                    continue;
                };
                let storage_img = storage.clone();
                let evt_img = evt_tx.clone();
                tokio::spawn(async move {
                    send_image_task(
                        client,
                        storage_img,
                        evt_img,
                        chat_jid,
                        file_path,
                        caption,
                        reply_to,
                    )
                    .await;
                });
            }
            WaCommand::SendVideo {
                chat_jid,
                file_path,
                caption,
                gif_playback,
                reply_to,
            } => {
                let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) else {
                    let _ = evt_tx.send(WaEvent::Error(
                        "Ainda não conectado ao WhatsApp. Escaneie o QR Code primeiro.".to_string(),
                    ));
                    continue;
                };
                let storage_vid = storage.clone();
                let evt_vid = evt_tx.clone();
                tokio::spawn(async move {
                    send_video_task(
                        client,
                        storage_vid,
                        evt_vid,
                        chat_jid,
                        file_path,
                        caption,
                        gif_playback,
                        reply_to,
                    )
                    .await;
                });
            }
            WaCommand::SendSticker {
                chat_jid,
                file_path,
                reply_to,
            } => {
                let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) else {
                    let _ = evt_tx.send(WaEvent::Error(
                        "Ainda não conectado ao WhatsApp. Escaneie o QR Code primeiro.".to_string(),
                    ));
                    continue;
                };
                let storage_stk = storage.clone();
                let evt_stk = evt_tx.clone();
                tokio::spawn(async move {
                    send_sticker_task(
                        client,
                        storage_stk,
                        evt_stk,
                        chat_jid,
                        file_path,
                        reply_to,
                    )
                    .await;
                });
            }
            WaCommand::SendAudio {
                chat_jid,
                file_path,
                duration_secs,
                waveform,
                ptt,
                reply_to,
            } => {
                let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) else {
                    let _ = evt_tx.send(WaEvent::Error(
                        "Ainda não conectado ao WhatsApp. Escaneie o QR Code primeiro.".to_string(),
                    ));
                    continue;
                };
                let storage_aud = storage.clone();
                let evt_aud = evt_tx.clone();
                tokio::spawn(async move {
                    send_audio_task(
                        client,
                        storage_aud,
                        evt_aud,
                        chat_jid,
                        file_path,
                        duration_secs,
                        waveform,
                        ptt,
                        reply_to,
                    )
                    .await;
                });
            }
            WaCommand::SendDocument {
                chat_jid,
                file_path,
                caption,
                reply_to,
            } => {
                let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) else {
                    let _ = evt_tx.send(WaEvent::Error(
                        "Ainda não conectado ao WhatsApp. Escaneie o QR Code primeiro.".to_string(),
                    ));
                    continue;
                };
                let storage_doc = storage.clone();
                let evt_doc = evt_tx.clone();
                tokio::spawn(async move {
                    send_document_task(
                        client,
                        storage_doc,
                        evt_doc,
                        chat_jid,
                        file_path,
                        caption,
                        reply_to,
                    )
                    .await;
                });
            }
            WaCommand::SendReaction {
                chat_jid,
                message_id,
                sender_jid,
                from_me,
                emoji,
            } => {
                let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) else {
                    let _ = evt_tx.send(WaEvent::Error(
                        "Ainda não conectado ao WhatsApp. Escaneie o QR Code primeiro.".to_string(),
                    ));
                    continue;
                };
                let storage_rx = storage.clone();
                let evt_rx = evt_tx.clone();
                tokio::spawn(async move {
                    send_reaction_task(
                        client, storage_rx, evt_rx, chat_jid, message_id, sender_jid, from_me,
                        emoji,
                    )
                    .await;
                });
            }
            WaCommand::EditMessage {
                chat_jid,
                message_id,
                new_text,
            } => {
                let trimmed = new_text.trim().to_string();
                if trimmed.is_empty() {
                    continue;
                }
                let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) else {
                    let _ = evt_tx.send(WaEvent::Error(
                        "Ainda não conectado ao WhatsApp. Escaneie o QR Code primeiro.".to_string(),
                    ));
                    continue;
                };
                let storage_ed = storage.clone();
                let evt_ed = evt_tx.clone();
                tokio::spawn(async move {
                    edit_message_task(client, storage_ed, evt_ed, chat_jid, message_id, trimmed)
                        .await;
                });
            }
            WaCommand::MarkChatRead { chat_jid } => {
                let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) else {
                    continue;
                };
                let storage_rd = storage.clone();
                tokio::spawn(async move {
                    mark_chat_read_task(client, storage_rd, chat_jid).await;
                });
            }
            WaCommand::MarkAudioPlayed {
                chat_jid,
                message_id,
                sender_jid,
            } => {
                let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) else {
                    continue;
                };
                tokio::spawn(async move {
                    mark_audio_played_task(client, chat_jid, message_id, sender_jid).await;
                });
            }
            WaCommand::SubscribePresence { jid } => {
                let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) else {
                    continue;
                };
                tokio::spawn(async move {
                    let clean = strip_device_suffix(&jid);
                    if let Ok(parsed) = clean.parse::<Jid>() {
                        if let Err(e) = client.presence().subscribe(parsed).await {
                            tracing::debug!("Falha ao assinar presença de {clean}: {e}");
                        }
                    }
                });
            }
            WaCommand::SendChatState { chat_jid, state } => {
                let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) else {
                    continue;
                };
                tokio::spawn(async move {
                    let Ok(jid) = chat_jid.parse::<Jid>() else {
                        return;
                    };
                    let res = match state {
                        ChatActivityKind::Composing => client.chatstate().send_composing(&jid).await,
                        ChatActivityKind::Recording => client.chatstate().send_recording(&jid).await,
                        ChatActivityKind::Paused => client.chatstate().send_paused(&jid).await,
                    };
                    if let Err(e) = res {
                        tracing::debug!("Falha ao enviar chatstate {state:?} para {chat_jid}: {e}");
                    }
                });
            }
            WaCommand::PinChat { chat_jid, pinned } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let storage_c = storage.clone();
                let evt_c = evt_tx.clone();
                tokio::spawn(async move {
                    if let Ok(store) = storage_c.lock() {
                        let _ = store.set_chat_pinned(&chat_jid, pinned);
                    }
                    let _ = evt_c.send(WaEvent::ChatsRefreshed);
                    let Some(client) = client_opt else {
                        let _ = evt_c.send(WaEvent::ChatActionFeedback(
                            if pinned {
                                "Conversa fixada localmente."
                            } else {
                                "Conversa desafixada localmente."
                            }
                            .to_string(),
                        ));
                        return;
                    };
                    if let Ok(jid) = chat_jid.parse::<Jid>() {
                        let res = if pinned {
                            client.chat_actions().pin_chat(&jid).await
                        } else {
                            client.chat_actions().unpin_chat(&jid).await
                        };
                        if let Err(e) = res {
                            let _ = evt_c.send(WaEvent::ChatActionFeedback(format!(
                                "Falha ao sincronizar fixação da conversa: {}",
                                clean_error_for_ui(e)
                            )));
                        }
                    }
                });
            }
            WaCommand::MuteChat { chat_jid, muted } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let storage_c = storage.clone();
                let evt_c = evt_tx.clone();
                tokio::spawn(async move {
                    if let Ok(store) = storage_c.lock() {
                        let _ = store.set_chat_muted(&chat_jid, muted);
                    }
                    let _ = evt_c.send(WaEvent::ChatsRefreshed);
                    let Some(client) = client_opt else {
                        let _ = evt_c.send(WaEvent::ChatActionFeedback(
                            if muted {
                                "Conversa silenciada localmente."
                            } else {
                                "Notificações reativadas localmente."
                            }
                            .to_string(),
                        ));
                        return;
                    };
                    if let Ok(jid) = chat_jid.parse::<Jid>() {
                        let res = if muted {
                            client.chat_actions().mute_chat(&jid).await
                        } else {
                            client.chat_actions().unmute_chat(&jid).await
                        };
                        if let Err(e) = res {
                            let _ = evt_c.send(WaEvent::ChatActionFeedback(format!(
                                "Falha ao sincronizar silenciamento: {}",
                                clean_error_for_ui(e)
                            )));
                        }
                    }
                });
            }
            WaCommand::ArchiveChat { chat_jid, archived } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let storage_c = storage.clone();
                let evt_c = evt_tx.clone();
                tokio::spawn(async move {
                    if let Ok(store) = storage_c.lock() {
                        let _ = store.set_chat_archived(&chat_jid, archived);
                    }
                    let _ = evt_c.send(WaEvent::ChatsRefreshed);
                    let Some(client) = client_opt else {
                        let _ = evt_c.send(WaEvent::ChatActionFeedback(
                            if archived {
                                "Conversa arquivada localmente."
                            } else {
                                "Conversa desarquivada localmente."
                            }
                            .to_string(),
                        ));
                        return;
                    };
                    if let Ok(jid) = chat_jid.parse::<Jid>() {
                        let res = if archived {
                            client.chat_actions().archive_chat(&jid, None).await
                        } else {
                            client.chat_actions().unarchive_chat(&jid, None).await
                        };
                        if let Err(e) = res {
                            let _ = evt_c.send(WaEvent::ChatActionFeedback(format!(
                                "Falha ao sincronizar arquivamento: {}",
                                clean_error_for_ui(e)
                            )));
                        }
                    }
                });
            }
            WaCommand::FavoriteChat { chat_jid, favorite } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let storage_c = storage.clone();
                let evt_c = evt_tx.clone();
                tokio::spawn(async move {
                    let fav_ids: Vec<String> = if let Ok(store) = storage_c.lock() {
                        let _ = store.set_chat_favorite(&chat_jid, favorite);
                        store
                            .load_chats()
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|c| c.is_favorite)
                            .map(|c| c.jid)
                            .collect()
                    } else {
                        Vec::new()
                    };
                    let _ = evt_c.send(WaEvent::ChatsRefreshed);
                    let Some(client) = client_opt else {
                        let _ = evt_c.send(WaEvent::ChatActionFeedback(
                            if favorite {
                                "Conversa adicionada aos favoritos localmente."
                            } else {
                                "Conversa removida dos favoritos localmente."
                            }
                            .to_string(),
                        ));
                        return;
                    };
                    let mut value = wa::SyncActionValue::default();
                    let mut fav_action = wa::sync_action_value::FavoritesAction::default();
                    fav_action.favorites = fav_ids
                        .into_iter()
                        .map(|id| {
                            let mut f =
                                wa::sync_action_value::favorites_action::Favorite::default();
                            f.id = Some(id);
                            f
                        })
                        .collect();
                    value.favorites_action = MessageField::some(fav_action);
                    value.timestamp = Some(Utc::now().timestamp_millis());
                    if let Err(e) = client
                        .send_app_state_action(&schemas::FAVORITES, &[], &value)
                        .await
                    {
                        let _ = evt_c.send(WaEvent::ChatActionFeedback(format!(
                            "Falha ao sincronizar favoritos: {}",
                            clean_error_for_ui(e)
                        )));
                    }
                });
            }
            WaCommand::MarkChatUnread { chat_jid, unread } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let storage_c = storage.clone();
                let evt_c = evt_tx.clone();
                tokio::spawn(async move {
                    if let Ok(store) = storage_c.lock() {
                        let _ = store.set_chat_unread(&chat_jid, if unread { 1 } else { 0 });
                    }
                    let _ = evt_c.send(WaEvent::ChatsRefreshed);
                    let Some(client) = client_opt else {
                        return;
                    };
                    if let Ok(jid) = chat_jid.parse::<Jid>()
                        && let Err(e) = client
                            .chat_actions()
                            .mark_chat_as_read(&jid, !unread, None)
                            .await
                    {
                        let _ = evt_c.send(WaEvent::ChatActionFeedback(format!(
                            "Falha ao sincronizar status de leitura: {}",
                            clean_error_for_ui(e)
                        )));
                    }
                });
            }
            WaCommand::StarMessage {
                chat_jid,
                message_id,
                sender_jid,
                from_me,
                starred,
            } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let storage_c = storage.clone();
                let evt_c = evt_tx.clone();
                tokio::spawn(async move {
                    if let Ok(store) = storage_c.lock() {
                        let _ = store.set_message_starred(&chat_jid, &message_id, starred);
                    }
                    let _ = evt_c.send(WaEvent::MessageStarred {
                        chat_jid: chat_jid.clone(),
                        message_id: message_id.clone(),
                        starred,
                    });
                    let Some(client) = client_opt else {
                        return;
                    };
                    let Ok(jid) = chat_jid.parse::<Jid>() else {
                        return;
                    };
                    let Ok(typed_id) = MessageId::new(&message_id) else {
                        return;
                    };
                    let sender_parsed: Option<Jid> =
                        if !from_me && !sender_jid.is_empty() && sender_jid != "me" {
                            strip_device_suffix(&sender_jid).parse::<Jid>().ok()
                        } else {
                            None
                        };
                    let target = match MessageRef::new(&jid, typed_id, sender_parsed.as_ref(), from_me)
                    {
                        Ok(t) => t,
                        Err(e) => {
                            tracing::debug!(
                                "Referência inválida ao favoritar mensagem {chat_jid}/{message_id}: {e}"
                            );
                            return;
                        }
                    };
                    let res = if starred {
                        client.chat_actions().star_message(&target).await
                    } else {
                        client.chat_actions().unstar_message(&target).await
                    };
                    if let Err(e) = res {
                        let _ = evt_c.send(WaEvent::ChatActionFeedback(format!(
                            "Falha ao sincronizar mensagem favoritada: {}",
                            clean_error_for_ui(e)
                        )));
                    }
                });
            }
            WaCommand::PinMessage {
                chat_jid,
                message_id,
                sender_jid,
                from_me,
                pinned,
            } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let storage_c = storage.clone();
                let evt_c = evt_tx.clone();
                tokio::spawn(async move {
                    let new_pinned = pinned.then(|| message_id.clone());
                    if let Ok(store) = storage_c.lock() {
                        let _ = store.set_chat_pinned_message(&chat_jid, new_pinned.as_deref());
                    }
                    let _ = evt_c.send(WaEvent::MessagePinned {
                        chat_jid: chat_jid.clone(),
                        message_id: new_pinned,
                    });
                    let _ = evt_c.send(WaEvent::ChatsRefreshed);
                    let Some(client) = client_opt else {
                        return;
                    };
                    let Ok(jid) = chat_jid.parse::<Jid>() else {
                        return;
                    };
                    let mut key = wa::MessageKey::default();
                    key.remote_jid = Some(chat_jid.clone());
                    key.id = Some(message_id.clone());
                    key.from_me = Some(from_me);
                    if jid.is_group() {
                        key.participant = if from_me {
                            let own = own_sender_jid_for_chat(&client, &chat_jid);
                            (own != "me").then_some(own)
                        } else {
                            let clean = strip_device_suffix(&sender_jid);
                            (!clean.is_empty() && clean != "me").then_some(clean)
                        };
                    }
                    let mut pin = wa::message::PinInChatMessage::default();
                    pin.key = MessageField::some(key);
                    pin.r#type = Some(if pinned {
                        wa::message::pin_in_chat_message::Type::PIN_FOR_ALL
                    } else {
                        wa::message::pin_in_chat_message::Type::UNPIN_FOR_ALL
                    });
                    pin.sender_timestamp_ms = Some(Utc::now().timestamp_millis());
                    let mut proto = wa::Message::default();
                    proto.pin_in_chat_message = MessageField::some(pin);
                    if let Err(e) = client.send_message(jid, proto).await {
                        tracing::debug!(
                            "Falha ao sincronizar pin_in_chat em {chat_jid}/{message_id}: {e}"
                        );
                    }
                });
            }
            WaCommand::CreatePoll {
                chat_jid,
                question,
                options,
                allow_multiple,
            } => {
                let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) else {
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                        "Ainda não conectado ao WhatsApp. Escaneie o QR Code primeiro.".to_string(),
                    ));
                    continue;
                };
                let storage_p = storage.clone();
                let evt_p = evt_tx.clone();
                tokio::spawn(async move {
                    create_poll_task(
                        client,
                        storage_p,
                        evt_p,
                        chat_jid,
                        question,
                        options,
                        allow_multiple,
                    )
                    .await;
                });
            }
            WaCommand::VotePoll {
                chat_jid,
                poll_message_id,
                poll_sender_jid,
                poll_from_me,
                selected_options,
            } => {
                let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) else {
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                        "Ainda não conectado ao WhatsApp. Escaneie o QR Code primeiro.".to_string(),
                    ));
                    continue;
                };
                let storage_p = storage.clone();
                let evt_p = evt_tx.clone();
                tokio::spawn(async move {
                    vote_poll_task(
                        client,
                        storage_p,
                        evt_p,
                        chat_jid,
                        poll_message_id,
                        poll_sender_jid,
                        poll_from_me,
                        selected_options,
                    )
                    .await;
                });
            }
            WaCommand::UpdateGroupSubject { group_jid, subject } => {
                let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) else {
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                        "Ainda não conectado ao WhatsApp.".to_string(),
                    ));
                    continue;
                };
                let storage_g = storage.clone();
                let batcher_g = write_batcher.clone();
                let evt_g = evt_tx.clone();
                tokio::spawn(async move {
                    update_group_subject_task(
                        client, storage_g, batcher_g, evt_g, group_jid, subject,
                    )
                    .await;
                });
            }
            WaCommand::UpdateGroupDescription {
                group_jid,
                description,
            } => {
                let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) else {
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                        "Ainda não conectado ao WhatsApp.".to_string(),
                    ));
                    continue;
                };
                let storage_g = storage.clone();
                let batcher_g = write_batcher.clone();
                let evt_g = evt_tx.clone();
                tokio::spawn(async move {
                    update_group_description_task(
                        client,
                        storage_g,
                        batcher_g,
                        evt_g,
                        group_jid,
                        description,
                    )
                    .await;
                });
            }
            WaCommand::GetGroupInviteLink { group_jid } => {
                let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) else {
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                        "Ainda não conectado ao WhatsApp.".to_string(),
                    ));
                    continue;
                };
                let evt_g = evt_tx.clone();
                tokio::spawn(async move {
                    let Ok(jid) = group_jid.parse::<Jid>() else {
                        let _ = evt_g.send(WaEvent::ChatActionFeedback(
                            "Identificador de grupo inválido.".to_string(),
                        ));
                        return;
                    };
                    match client.groups().get_invite_link(jid, false).await {
                        Ok(link) => {
                            let _ = evt_g.send(WaEvent::GroupInviteLinkLoaded { group_jid, link });
                        }
                        Err(e) => {
                            let _ = evt_g.send(WaEvent::ChatActionFeedback(format!(
                                "Falha ao obter link de convite: {}",
                                clean_error_for_ui(e)
                            )));
                        }
                    }
                });
            }
            WaCommand::UpdateGroupParticipant {
                group_jid,
                participant_jid,
                action,
            } => {
                let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) else {
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                        "Ainda não conectado ao WhatsApp.".to_string(),
                    ));
                    continue;
                };
                let storage_g = storage.clone();
                let batcher_g = write_batcher.clone();
                let evt_g = evt_tx.clone();
                tokio::spawn(async move {
                    update_group_participant_task(
                        client,
                        storage_g,
                        batcher_g,
                        evt_g,
                        group_jid,
                        participant_jid,
                        action,
                    )
                    .await;
                });
            }
            WaCommand::LeaveGroup { group_jid } => {
                let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) else {
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                        "Ainda não conectado ao WhatsApp.".to_string(),
                    ));
                    continue;
                };
                let evt_g = evt_tx.clone();
                tokio::spawn(async move {
                    let Ok(jid) = group_jid.parse::<Jid>() else {
                        let _ = evt_g.send(WaEvent::ChatActionFeedback(
                            "Identificador de grupo inválido.".to_string(),
                        ));
                        return;
                    };
                    match client.groups().leave(jid).await {
                        Ok(()) => {
                            let _ = evt_g.send(WaEvent::ChatActionFeedback(
                                "Você saiu do grupo.".to_string(),
                            ));
                            let _ = evt_g.send(WaEvent::ChatsRefreshed);
                        }
                        Err(e) => {
                            let _ = evt_g.send(WaEvent::ChatActionFeedback(format!(
                                "Falha ao sair do grupo: {}",
                                clean_error_for_ui(e)
                            )));
                        }
                    }
                });
            }
            WaCommand::Reconnect => {
                if let Some(handle) = current_bot.take() {
                    let _ = handle.shutdown().await;
                }
                if let Ok(mut guard) = active_client.lock() {
                    *guard = None;
                }
                current_bot = start_bot(
                    storage.clone(),
                    write_batcher.clone(),
                    evt_tx.clone(),
                    active_client.clone(),
                    pairing_client.clone(),
                    sync_in_flight.clone(),
                    in_flight_status_media.clone(),
                    bg_media_sem.clone(),
                )
                .await;
            }
            WaCommand::RefreshCalls => {
                let _ = evt_tx.send(WaEvent::CallsUpdated);
            }
            WaCommand::RefreshStatuses => {
                let _ = evt_tx.send(WaEvent::StatusesUpdated);
            }
            WaCommand::MarkStatusViewed {
                status_id,
                sender_jid,
            } => {
                let now = Utc::now().timestamp();
                write_batcher.enqueue(StorageWriteOp::StatusViewed {
                    status_id: status_id.clone(),
                    viewed_at: now,
                });
                let _ = evt_tx.send(WaEvent::StatusesUpdated);
                let _ = evt_tx.send(WaEvent::ChatsRefreshed);

                if let Some(client) = active_client.lock().ok().and_then(|g| g.clone())
                    && let Ok(status_jid) = STATUS_BROADCAST_JID.parse::<Jid>()
                {
                    let sender_parsed = strip_device_suffix(&sender_jid).parse::<Jid>().ok();
                    let sid = status_id.clone();
                    tokio::spawn(async move {
                        let _ = client
                            .mark_as_read(&status_jid, sender_parsed.as_ref(), &[sid.as_str()])
                            .await;
                    });
                }
            }
            WaCommand::DownloadStatusMedia { status_id } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let Some(client) = client_opt else {
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                        "Conecte-se ao WhatsApp para baixar mídias de status.".to_string(),
                    ));
                    continue;
                };
                let storage_c = storage.clone();
                let batcher_c = write_batcher.clone();
                let evt_c = evt_tx.clone();
                let in_flight_c = in_flight_status_media.clone();
                let sem_c = user_media_sem.clone();
                tokio::spawn(async move {
                    handle_download_status_media(
                        client,
                        storage_c,
                        batcher_c,
                        evt_c,
                        in_flight_c,
                        sem_c,
                        status_id,
                        true,
                    )
                    .await;
                });
            }
            WaCommand::PostTextStatus { text, bg_argb } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let Some(client) = client_opt else {
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                        "Conecte-se ao WhatsApp para publicar status.".to_string(),
                    ));
                    continue;
                };
                let storage_c = storage.clone();
                let evt_c = evt_tx.clone();
                tokio::spawn(async move {
                    handle_post_text_status(client, storage_c, evt_c, text, bg_argb).await;
                });
            }
            WaCommand::PostMediaStatus {
                file_path,
                is_video,
                caption,
            } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let Some(client) = client_opt else {
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                        "Conecte-se ao WhatsApp para publicar status.".to_string(),
                    ));
                    continue;
                };
                let storage_c = storage.clone();
                let evt_c = evt_tx.clone();
                tokio::spawn(async move {
                    handle_post_media_status(client, storage_c, evt_c, file_path, is_video, caption)
                        .await;
                });
            }
            WaCommand::RefreshChannels => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                if let Some(client) = client_opt {
                    let storage_c = storage.clone();
                    let evt_c = evt_tx.clone();
                    tokio::spawn(async move {
                        refresh_channels(&client, &storage_c, &evt_c).await;
                    });
                } else {
                    let _ = evt_tx.send(WaEvent::ChannelsUpdated);
                }
            }
            WaCommand::LoadChannelPosts { channel_jid } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let Some(client) = client_opt else {
                    let posts = storage
                        .lock()
                        .ok()
                        .and_then(|s| s.load_channel_posts(&channel_jid, 50).ok())
                        .unwrap_or_default();
                    let _ = evt_tx.send(WaEvent::ChannelPostsLoaded { channel_jid, posts });
                    continue;
                };
                let storage_c = storage.clone();
                let batcher_c = write_batcher.clone();
                let evt_c = evt_tx.clone();
                let in_flight_c = in_flight_channel_media.clone();
                let sem_c = bg_media_sem.clone();
                tokio::spawn(async move {
                    handle_load_channel_posts(
                        client,
                        storage_c,
                        batcher_c,
                        evt_c,
                        in_flight_c,
                        sem_c,
                        channel_jid,
                    )
                    .await;
                });
            }
            WaCommand::ToggleChannelMute { channel_jid, muted } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let Some(client) = client_opt else {
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                        "Conecte-se ao WhatsApp para silenciar canais.".to_string(),
                    ));
                    continue;
                };
                let Ok(jid) = channel_jid.parse::<Jid>() else {
                    continue;
                };
                let storage_c = storage.clone();
                let evt_c = evt_tx.clone();
                tokio::spawn(async move {
                    match client.newsletter().set_admin_mute(&jid, muted).await {
                        Ok(()) => {
                            if let Ok(store) = storage_c.lock() {
                                let _ = store.set_channel_muted(&channel_jid, muted);
                            }
                            let _ = evt_c.send(WaEvent::ChannelsUpdated);
                            let _ = evt_c.send(WaEvent::ChatActionFeedback(if muted {
                                "Canal silenciado.".to_string()
                            } else {
                                "Notificações do canal ativadas.".to_string()
                            }));
                        }
                        Err(e) => {
                            let _ = evt_c.send(WaEvent::ChatActionFeedback(format!(
                                "Falha ao atualizar silenciamento do canal: {}",
                                clean_error_for_ui(e)
                            )));
                        }
                    }
                });
            }
            WaCommand::LeaveChannel { channel_jid } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let Some(client) = client_opt else {
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                        "Conecte-se ao WhatsApp para deixar de seguir canais.".to_string(),
                    ));
                    continue;
                };
                let Ok(jid) = channel_jid.parse::<Jid>() else {
                    continue;
                };
                let storage_c = storage.clone();
                let evt_c = evt_tx.clone();
                tokio::spawn(async move {
                    match client.newsletter().leave(&jid).await {
                        Ok(()) => {
                            if let Ok(store) = storage_c.lock() {
                                let _ = store.delete_channel(&channel_jid);
                            }
                            let _ = evt_c.send(WaEvent::ChannelsUpdated);
                            let _ = evt_c.send(WaEvent::ChatActionFeedback(
                                "Você deixou de seguir o canal.".to_string(),
                            ));
                        }
                        Err(e) => {
                            let _ = evt_c.send(WaEvent::ChatActionFeedback(format!(
                                "Falha ao sair do canal: {}",
                                clean_error_for_ui(e)
                            )));
                        }
                    }
                });
            }
            WaCommand::FollowChannel { jid_or_code } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let Some(client) = client_opt else {
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                        "Conecte-se ao WhatsApp para seguir canais.".to_string(),
                    ));
                    continue;
                };
                let storage_c = storage.clone();
                let evt_c = evt_tx.clone();
                tokio::spawn(async move {
                    handle_follow_channel(client, storage_c, evt_c, jid_or_code).await;
                });
            }
            WaCommand::RefreshCommunities => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                if let Some(client) = client_opt {
                    let storage_c = storage.clone();
                    let evt_c = evt_tx.clone();
                    tokio::spawn(async move {
                        refresh_communities(&client, &storage_c, &evt_c).await;
                    });
                } else {
                    let _ = evt_tx.send(WaEvent::CommunitiesUpdated);
                }
            }
            WaCommand::JoinCommunitySubgroup {
                community_jid,
                subgroup_jid,
            } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let Some(client) = client_opt else {
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                        "Conecte-se ao WhatsApp para entrar no grupo.".to_string(),
                    ));
                    continue;
                };
                let (Ok(comm_jid), Ok(sub_jid)) =
                    (community_jid.parse::<Jid>(), subgroup_jid.parse::<Jid>())
                else {
                    continue;
                };
                let storage_c = storage.clone();
                let evt_c = evt_tx.clone();
                tokio::spawn(async move {
                    match client.community().join_subgroup(comm_jid, sub_jid).await {
                        Ok(meta) => {
                            let _ = evt_c.send(WaEvent::ChatActionFeedback(format!(
                                "Você entrou no grupo \"{}\".",
                                meta.subject.as_deref().unwrap_or("grupo")
                            )));
                            refresh_communities(&client, &storage_c, &evt_c).await;
                        }
                        Err(e) => {
                            let _ = evt_c.send(WaEvent::ChatActionFeedback(format!(
                                "Não foi possível entrar no grupo: {}",
                                clean_error_for_ui(e)
                            )));
                        }
                    }
                });
            }
            WaCommand::CreateCommunity { name, description } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let Some(client) = client_opt else {
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                        "Conecte-se ao WhatsApp para criar uma comunidade.".to_string(),
                    ));
                    continue;
                };
                let storage_c = storage.clone();
                let evt_c = evt_tx.clone();
                tokio::spawn(async move {
                    let mut opts = match CreateCommunityOptions::new(name.trim()) {
                        Ok(o) => o,
                        Err(e) => {
                            let _ = evt_c.send(WaEvent::ChatActionFeedback(format!(
                                "Nome de comunidade inválido: {}",
                                clean_error_for_ui(e)
                            )));
                            return;
                        }
                    };
                    if let Some(desc_str) =
                        description.as_deref().map(str::trim).filter(|s| !s.is_empty())
                        && let Ok(desc) = GroupDescription::new(desc_str)
                    {
                        opts = opts.with_description(desc);
                    }
                    match client.community().create(opts).await {
                        Ok(res) => {
                            let _ = evt_c.send(WaEvent::ChatActionFeedback(format!(
                                "Comunidade \"{}\" criada.",
                                res.metadata.subject.as_deref().unwrap_or("Nova comunidade")
                            )));
                            refresh_communities(&client, &storage_c, &evt_c).await;
                        }
                        Err(e) => {
                            let _ = evt_c.send(WaEvent::ChatActionFeedback(format!(
                                "Falha ao criar comunidade: {}",
                                clean_error_for_ui(e)
                            )));
                        }
                    }
                });
            }
            WaCommand::StartCall { peer_jid, is_video } => {
                let kind = if is_video { "vídeo" } else { "voz" };
                let label = storage
                    .lock()
                    .ok()
                    .map(|s| sanitize_feedback_name(&s, &peer_jid, "contato"))
                    .unwrap_or_else(|| "contato".to_string());
                let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                    "Chamadas de {kind} com {label} ainda não estão disponíveis neste cliente (streaming VoIP não habilitado)."
                )));
            }
            WaCommand::CreateCallLink { is_video } => {
                let kind = if is_video { "vídeo" } else { "voz" };
                let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                    "Criação de links de chamada de {kind} ainda não está disponível neste cliente (requer recurso VoIP)."
                )));
            }
            WaCommand::BlockContact { jid, blocked } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let Some(client) = client_opt else {
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                        "Conecte-se ao WhatsApp para bloquear contatos.".to_string(),
                    ));
                    continue;
                };
                let storage_c = storage.clone();
                let evt_c = evt_tx.clone();
                tokio::spawn(async move {
                    handle_block_contact(client, storage_c, evt_c, jid, blocked).await;
                });
            }
            WaCommand::ClearChat { chat_jid } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let storage_c = storage.clone();
                let evt_c = evt_tx.clone();
                tokio::spawn(async move {
                    handle_clear_chat(client_opt, storage_c, evt_c, chat_jid).await;
                });
            }
            WaCommand::DeleteChat { chat_jid } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let storage_c = storage.clone();
                let evt_c = evt_tx.clone();
                tokio::spawn(async move {
                    handle_delete_chat(client_opt, storage_c, evt_c, chat_jid).await;
                });
            }
            WaCommand::DownloadChannelMedia {
                channel_jid,
                post_id,
            } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let Some(client) = client_opt else {
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                        "Conecte-se ao WhatsApp para baixar mídias do canal.".to_string(),
                    ));
                    continue;
                };
                let storage_c = storage.clone();
                let batcher_c = write_batcher.clone();
                let evt_c = evt_tx.clone();
                let in_flight_c = in_flight_channel_media.clone();
                let sem_c = user_media_sem.clone();
                tokio::spawn(async move {
                    handle_download_channel_media(
                        client,
                        storage_c,
                        batcher_c,
                        evt_c,
                        in_flight_c,
                        sem_c,
                        channel_jid,
                        post_id,
                        true,
                    )
                    .await;
                });
            }
            WaCommand::ReactChannelPost {
                channel_jid,
                server_id,
                post_id,
                emoji,
            } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let Some(client) = client_opt else {
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                        "Conecte-se ao WhatsApp para reagir a publicações.".to_string(),
                    ));
                    continue;
                };
                let storage_c = storage.clone();
                let evt_c = evt_tx.clone();
                tokio::spawn(async move {
                    handle_react_channel_post(
                        client,
                        storage_c,
                        evt_c,
                        channel_jid,
                        server_id,
                        post_id,
                        emoji,
                    )
                    .await;
                });
            }
            WaCommand::ForwardChannelPost {
                channel_jid,
                post_id,
                target_chat_jids,
            } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let Some(client) = client_opt else {
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                        "Conecte-se ao WhatsApp para encaminhar publicações.".to_string(),
                    ));
                    continue;
                };
                let storage_c = storage.clone();
                let evt_c = evt_tx.clone();
                tokio::spawn(async move {
                    handle_forward_channel_post(
                        client,
                        storage_c,
                        evt_c,
                        channel_jid,
                        post_id,
                        target_chat_jids,
                    )
                    .await;
                });
            }
            WaCommand::ReplyToStatus {
                status_id,
                sender_jid,
                status_body,
                reply_text,
            } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let Some(client) = client_opt else {
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                        "Conecte-se ao WhatsApp para responder a status.".to_string(),
                    ));
                    continue;
                };
                let storage_c = storage.clone();
                let evt_c = evt_tx.clone();
                tokio::spawn(async move {
                    handle_reply_to_status(
                        client,
                        storage_c,
                        evt_c,
                        status_id,
                        sender_jid,
                        status_body,
                        reply_text,
                    )
                    .await;
                });
            }
            WaCommand::ReactToStatus {
                status_id,
                sender_jid,
                emoji,
            } => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                let Some(client) = client_opt else {
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                        "Conecte-se ao WhatsApp para reagir a status.".to_string(),
                    ));
                    continue;
                };
                let storage_c = storage.clone();
                let evt_c = evt_tx.clone();
                tokio::spawn(async move {
                    handle_react_to_status(client, storage_c, evt_c, status_id, sender_jid, emoji)
                        .await;
                });
            }
            WaCommand::RequestPairCode { phone_number } => {
                let digits = digits_only(&phone_number);
                if digits.len() < 8 {
                    let _ = evt_tx.send(WaEvent::PairCodeError(
                        "Informe um número completo com código do país (ex: 5511999999999)."
                            .to_string(),
                    ));
                    continue;
                }
                let client_opt = pairing_client
                    .lock()
                    .ok()
                    .and_then(|g| g.clone())
                    .or_else(|| active_client.lock().ok().and_then(|g| g.clone()));
                let Some(client) = client_opt else {
                    let _ = evt_tx.send(WaEvent::PairCodeError(
                        "Cliente WhatsApp ainda está iniciando. Tente em alguns segundos."
                            .to_string(),
                    ));
                    continue;
                };
                if client.is_logged_in() {
                    let _ = evt_tx.send(WaEvent::PairCodeError(
                        "Esta conta já está conectada.".to_string(),
                    ));
                    continue;
                }
                let evt_c = evt_tx.clone();
                tokio::spawn(async move {
                    let opts = PairCodeOptions {
                        phone_number: digits,
                        show_push_notification: true,
                        custom_code: None,
                        ..Default::default()
                    };
                    match client.pair_with_code(opts).await {
                        Ok(code) => {
                            let _ = evt_c.send(WaEvent::PairCodeGenerated(code));
                        }
                        Err(e) => {
                            let _ = evt_c.send(WaEvent::PairCodeError(clean_error_for_ui(e)));
                        }
                    }
                });
            }
            WaCommand::CancelPairCode => {
                if let Some(client) = pairing_client
                    .lock()
                    .ok()
                    .and_then(|g| g.clone())
                    .or_else(|| active_client.lock().ok().and_then(|g| g.clone()))
                {
                    tokio::spawn(async move {
                        let _ = client.cancel_pair_code().await;
                    });
                }
            }
            WaCommand::SetDisappearingTimer {
                chat_jid,
                duration_secs,
            } => {
                let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) else {
                    let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                        "Conecte-se ao WhatsApp para alterar mensagens temporárias.".to_string(),
                    ));
                    continue;
                };
                let storage_c = storage.clone();
                let evt_c = evt_tx.clone();
                tokio::spawn(async move {
                    set_disappearing_timer_task(client, storage_c, evt_c, chat_jid, duration_secs)
                        .await;
                });
            }
            WaCommand::Logout => {
                let client_opt = active_client.lock().ok().and_then(|g| g.clone());
                if let Some(client) = client_opt {
                    let _ = client.logout().await;
                }
                if let Some(handle) = current_bot.take() {
                    let _ = handle.shutdown().await;
                }
                if let Ok(mut guard) = active_client.lock() {
                    *guard = None;
                }
                if let Ok(mut guard) = pairing_client.lock() {
                    *guard = None;
                }
                write_batcher.flush().await;
                if let Ok(store) = storage.lock() {
                    let _ = store.clear_all();
                }
                avatars::clear_avatar_cache();
                let session_db = crate::paths::session_db_path();
                let session_str = session_db.to_string_lossy();
                let _ = std::fs::remove_file(&session_db);
                let _ = std::fs::remove_file(format!("{session_str}-wal"));
                let _ = std::fs::remove_file(format!("{session_str}-shm"));
                let _ = evt_tx.send(WaEvent::StatusChanged(ConnectionStatus::LoggedOut));
            }
        }
    }

    if let Some(handle) = current_bot.take() {
        let _ = handle.shutdown().await;
    }
}

async fn start_bot(
    storage: Arc<Mutex<AppStorage>>,
    write_batcher: WriteBatcher,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    active_client: Arc<Mutex<Option<Arc<Client>>>>,
    pairing_client: Arc<Mutex<Option<Arc<Client>>>>,
    sync_in_flight: Arc<AtomicBool>,
    in_flight_status_media: Arc<Mutex<HashSet<String>>>,
    bg_media_sem: Arc<Semaphore>,
) -> Option<BotHandle> {
    let _ = evt_tx.send(WaEvent::StatusChanged(ConnectionStatus::Connecting));
    let session_db = crate::paths::session_db_path();
    let session_str = session_db.to_string_lossy().into_owned();
    tracing::info!("Abrindo banco de sessão do WhatsApp: {session_str}");

    let backend = match SqliteStore::open(&session_str).await {
        Ok(b) => {
            tracing::info!("Banco de sessão aberto com sucesso");
            b
        }
        Err(e) => {
            tracing::error!("Falha ao abrir banco de sessão do WhatsApp: {e}");
            let _ = evt_tx.send(WaEvent::Error(format!(
                "Falha ao abrir banco de sessão do WhatsApp: {e}"
            )));
            let _ = evt_tx.send(WaEvent::StatusChanged(ConnectionStatus::Disconnected(
                e.to_string(),
            )));
            return None;
        }
    };

    let evt_qr = evt_tx.clone();
    let evt_conn = evt_tx.clone();
    let client_conn = active_client.clone();
    let pairing_conn = pairing_client.clone();
    let pairing_logout = pairing_client.clone();
    let storage_conn = storage.clone();
    let sync_flag_conn = sync_in_flight.clone();
    let evt_logout = evt_tx.clone();
    let client_logout = active_client.clone();
    let evt_events = evt_tx.clone();
    let storage_events = storage.clone();
    let in_flight_status_conn = in_flight_status_media.clone();
    let bg_sem_conn = bg_media_sem.clone();
    let batcher_conn = write_batcher.clone();
    let batcher_events = write_batcher;
    let in_flight_status_events = in_flight_status_media;
    let bg_sem_events = bg_media_sem;

    let refresh_notify = Arc::new(Notify::new());
    let contact_update_count = Arc::new(AtomicUsize::new(0));
    spawn_refresh_debouncer(
        storage.clone(),
        evt_tx.clone(),
        refresh_notify.clone(),
        contact_update_count.clone(),
    );
    let refresh_notify_conn = refresh_notify.clone();
    let refresh_notify_events = refresh_notify.clone();
    let contact_count_events = contact_update_count.clone();

    let bot_res = Bot::builder()
        .with_backend(backend)
        .with_event_delivery(EventDelivery::Ordered {
            capacity: EVENT_QUEUE_CAPACITY,
        })
        .on_qr_code(move |code, _timeout| {
            let evt = evt_qr.clone();
            async move {
                let _ = evt.send(WaEvent::StatusChanged(ConnectionStatus::AwaitingQr));
                let _ = evt.send(WaEvent::QrCode(code));
            }
        })
        .on_connected(move |client| {
            let evt = evt_conn.clone();
            let slot = client_conn.clone();
            let p_slot = pairing_conn.clone();
            let storage = storage_conn.clone();
            let sync_flag = sync_flag_conn.clone();
            let refresh_notify = refresh_notify_conn.clone();
            let in_flight_status = in_flight_status_conn.clone();
            let bg_sem = bg_sem_conn.clone();
            let batcher = batcher_conn.clone();
            async move {
                tracing::info!("WhatsApp conectado com sucesso");
                if let Ok(mut guard) = slot.lock() {
                    *guard = Some(client.clone());
                }
                if let Ok(mut pguard) = p_slot.lock() {
                    *pguard = None;
                }
                let my_jids = own_jids_from_client(&client);
                if !my_jids.is_empty()
                    && let Ok(store) = storage.lock()
                {
                    let _ = store.set_my_jids(&my_jids);
                }
                let _ = evt.send(WaEvent::StatusChanged(ConnectionStatus::Connected));
                spawn_status_media_prefetch(
                    client.clone(),
                    storage.clone(),
                    batcher.clone(),
                    evt.clone(),
                    in_flight_status,
                    bg_sem,
                );
                {
                    let client_bl = client.clone();
                    let storage_bl = storage.clone();
                    let evt_bl = evt.clone();
                    tokio::spawn(async move {
                        sync_blocklist(client_bl, storage_bl, evt_bl).await;
                    });
                }

                if sync_flag
                    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
                {
                    let client_tabs = client.clone();
                    let storage_tabs = storage.clone();
                    let evt_tabs = evt.clone();
                    tokio::spawn(async move {
                        sync_metadata_and_avatars(
                            client,
                            storage,
                            batcher,
                            evt,
                            refresh_notify,
                        )
                        .await;
                        sync_flag.store(false, Ordering::SeqCst);
                    });
                    tokio::spawn(async move {
                        sync_channels_and_communities(client_tabs, storage_tabs, evt_tabs).await;
                    });
                }
            }
        })
        .on_logged_out(move |_info| {
            let evt = evt_logout.clone();
            let slot = client_logout.clone();
            let p_slot = pairing_logout.clone();
            async move {
                if let Ok(mut guard) = slot.lock() {
                    *guard = None;
                }
                if let Ok(mut pguard) = p_slot.lock() {
                    *pguard = None;
                }
                let _ = evt.send(WaEvent::StatusChanged(ConnectionStatus::LoggedOut));
            }
        })
        .on_event(move |event, client| {
            let evt = evt_events.clone();
            let storage = storage_events.clone();
            let refresh_notify = refresh_notify_events.clone();
            let contact_count = contact_count_events.clone();
            let in_flight_status = in_flight_status_events.clone();
            let bg_sem = bg_sem_events.clone();
            let batcher = batcher_events.clone();
            async move {
                match &*event {
                    Event::Messages(batch) => {
                        let mut ui_events = Vec::new();
                        let mut any_saved = false;
                        let mut any_status_saved = false;
                        let mut lids_to_resolve: Vec<String> = Vec::new();
                        let mut pending_poll_votes: Vec<RawPollVote> = Vec::new();

                        if let Ok(store) = storage.lock() {
                            let _ = store.run_in_transaction(|s| {
                                for inbound in batch.iter() {
                                    let info = &inbound.info;
                                    let chat_jid = info.source.chat.to_string();
                                    let from_me = info.source.is_from_me;

                                    if chat_jid == STATUS_BROADCAST_JID {
                                        let sender_raw = if from_me {
                                            own_sender_jid_for_chat(&client, &chat_jid)
                                        } else {
                                            info.source.sender.to_string()
                                        };
                                        let msg_id = info.id.to_string();
                                        let ts = info.timestamp.as_secs();
                                        if let Some(rec) = extract_status_from_proto(
                                            &msg_id,
                                            &sender_raw,
                                            from_me,
                                            ts,
                                            &inbound.message,
                                            from_me.then_some(ts),
                                            true,
                                        ) && s.upsert_status_update(&rec).is_ok()
                                        {
                                            any_status_saved = true;
                                        }
                                        continue;
                                    }

                                    // Verifica se é configuração de mensagens temporárias
                                    if let Some(duration_secs) =
                                        extract_ephemeral_setting(&inbound.message)
                                    {
                                        let _ = s.set_chat_ephemeral_expiration(
                                            &chat_jid,
                                            duration_secs,
                                        );
                                        ui_events.push(WaEvent::DisappearingTimerUpdated {
                                            chat_jid,
                                            duration_secs,
                                        });
                                        continue;
                                    }

                                    // Sincroniza timer de mensagens temporárias quando vier no contextInfo
                                    if let Some(exp) = extract_context_expiration(&inbound.message)
                                        && s.get_chat_ephemeral_expiration(&chat_jid) == 0
                                    {
                                        let _ = s.set_chat_ephemeral_expiration(&chat_jid, exp);
                                        ui_events.push(WaEvent::DisappearingTimerUpdated {
                                            chat_jid: chat_jid.clone(),
                                            duration_secs: exp,
                                        });
                                    }

                                    // Verifica se é uma revogação ("apagada para todos")
                                    if let Some(target_id) =
                                        extract_revoke_target_id(&inbound.message)
                                    {
                                        let _ = s.mark_message_revoked(
                                            &chat_jid,
                                            &target_id,
                                            from_me,
                                        );
                                        ui_events.push(WaEvent::MessageRevoked {
                                            chat_jid,
                                            message_id: target_id,
                                            by_me: from_me,
                                        });
                                        any_saved = true;
                                        continue;
                                    }

                                    // Verifica se é uma reação com emoji (plaintext)
                                    if let Some((target_id, emoji, sender_ts_ms)) =
                                        extract_reaction_info(&inbound.message)
                                    {
                                        let ts_secs = sender_ts_ms
                                            .map(|ms| ms / 1000)
                                            .filter(|&t| t > 0)
                                            .unwrap_or_else(|| info.timestamp.as_secs());
                                        let rx_sender = if from_me {
                                            own_sender_jid_for_chat(&client, &chat_jid)
                                        } else {
                                            strip_device_suffix(&info.source.sender.to_string())
                                        };
                                        let _ = s.upsert_message_reaction(
                                            &chat_jid,
                                            &target_id,
                                            &rx_sender,
                                            &emoji,
                                            ts_secs,
                                        );
                                        let my_jids = s.get_my_jids();
                                        let reactions = s
                                            .load_reactions_for_message(
                                                &chat_jid,
                                                &target_id,
                                                &my_jids,
                                            )
                                            .unwrap_or_default();
                                        ui_events.push(WaEvent::ReactionsUpdated {
                                            chat_jid,
                                            message_id: target_id,
                                            reactions,
                                        });
                                        continue;
                                    }

                                    // Ignora reações criptografadas (nunca insere bolha em branco)
                                    if is_enc_reaction_message(&inbound.message) {
                                        continue;
                                    }

                                    // Mensagem fixada/desafixada no chat (sem bolha em branco)
                                    if let Some((target_id, pinned)) =
                                        extract_pin_in_chat(&inbound.message)
                                    {
                                        let new_pinned = pinned.then_some(target_id);
                                        let _ = s.set_chat_pinned_message(
                                            &chat_jid,
                                            new_pinned.as_deref(),
                                        );
                                        ui_events.push(WaEvent::MessagePinned {
                                            chat_jid,
                                            message_id: new_pinned,
                                        });
                                        any_saved = true;
                                        continue;
                                    }

                                    // Voto de enquete (descriptografado fora do lock do SQLite)
                                    let voter_raw = if from_me {
                                        own_sender_jid_for_chat(&client, &chat_jid)
                                    } else {
                                        info.source.sender.to_string()
                                    };
                                    if let Some(raw_vote) = extract_poll_update(
                                        &inbound.message,
                                        &chat_jid,
                                        &voter_raw,
                                        from_me,
                                        info.timestamp.as_secs(),
                                    ) {
                                        pending_poll_votes.push(raw_vote);
                                        continue;
                                    }

                                    // Verifica se é uma edição de mensagem (plaintext ou E2E secret_encrypted_message)
                                    let sender_raw = info.source.sender.to_string();
                                    if let Some((target_id, new_body, edit_ts_ms)) =
                                        extract_edit_info(&inbound.message).or_else(|| {
                                            try_decrypt_secret_edit(
                                                s,
                                                &chat_jid,
                                                &inbound.message,
                                                from_me,
                                                &sender_raw,
                                                &client,
                                            )
                                        })
                                    {
                                        let edit_ts = edit_ts_ms
                                            .map(|ms| ms / 1000)
                                            .filter(|&t| t > 0)
                                            .unwrap_or_else(|| info.timestamp.as_secs());
                                        if s.update_message_edited(
                                            &chat_jid,
                                            &target_id,
                                            &new_body,
                                            edit_ts,
                                        )
                                        .unwrap_or(false)
                                        {
                                            ui_events.push(WaEvent::MessageEdited {
                                                chat_jid,
                                                message_id: target_id,
                                                new_body,
                                                edited_at: edit_ts,
                                            });
                                            any_saved = true;
                                        }
                                        continue;
                                    }

                                    let Some(body) = extract_message_body(&inbound.message) else {
                                        continue;
                                    };

                                    let sender = info.source.sender.to_string();
                                    if sender.ends_with("@lid") && !lids_to_resolve.contains(&sender)
                                    {
                                        lids_to_resolve.push(sender.clone());
                                    }
                                    for mj in extract_mentioned_jids(&inbound.message) {
                                        if mj.ends_with("@lid") && !lids_to_resolve.contains(&mj) {
                                            lids_to_resolve.push(mj);
                                        }
                                    }
                                    let is_group = info.source.is_group;
                                    let push_name = info.push_name.trim();
                                    let sender_name = if from_me {
                                        "Você".to_string()
                                    } else if !push_name.is_empty() {
                                        push_name.to_string()
                                    } else {
                                        display_name_from_jid(&sender)
                                    };
                                    let chat_name = if !is_group && !from_me && !push_name.is_empty()
                                    {
                                        Some(push_name.to_string())
                                    } else {
                                        None
                                    };
                                    let timestamp = info.timestamp.as_secs();
                                    let is_forwarded = inbound.message.is_forwarded();
                                    let (quoted_id, quoted_sender, quoted_body) =
                                        extract_quote_info(&inbound.message);
                                    let raw_bytes = inbound.message.try_encode_to_vec().ok();
                                    let msg_id = info.id.to_string();
                                    let media_rec = extract_media_from_proto(
                                        &chat_jid,
                                        &msg_id,
                                        &inbound.message,
                                    );
                                    let media_info = media_rec.as_ref().map(stored_media_to_info);
                                    let had_missing_media = media_rec.is_some()
                                        && match s.get_message_media_crypto(&chat_jid, &msg_id) {
                                            Ok(Some(c)) => {
                                                c.direct_path.is_none() || c.media_key.is_none()
                                            }
                                            Ok(None) => s
                                                .get_message_with_proto(&chat_jid, &msg_id)
                                                .ok()
                                                .flatten()
                                                .is_some(),
                                            Err(_) => false,
                                        };

                                    let is_view_once = is_view_once_message(&inbound.message);
                                    let poll_creation = extract_poll_creation(&inbound.message);
                                    let poll_data = poll_creation.as_ref().map(|(q, sel, opts)| {
                                        build_initial_poll_data(q, *sel, opts)
                                    });
                                    let contact_card = extract_contact_card(&inbound.message);
                                    let location = extract_location(&inbound.message);

                                    let msg = ChatMessage {
                                        id: msg_id.clone(),
                                        chat_jid: chat_jid.clone(),
                                        sender: sender.clone(),
                                        sender_name,
                                        body: body.clone(),
                                        timestamp,
                                        from_me,
                                        status: if from_me {
                                            MessageReceiptStatus::Sent
                                        } else {
                                            MessageReceiptStatus::Delivered
                                        },
                                        is_forwarded,
                                        is_deleted: false,
                                        is_edited: false,
                                        edited_at: None,
                                        quoted_id,
                                        quoted_sender,
                                        quoted_body,
                                        media: media_info.clone(),
                                        reactions: Vec::new(),
                                        is_starred: false,
                                        is_pinned: false,
                                        is_view_once,
                                        poll: poll_data,
                                        contact_card: contact_card.clone(),
                                        location: location.clone(),
                                    };

                                    let _ = s.insert_message_with_proto(&msg, raw_bytes.as_deref());
                                    if is_view_once {
                                        let _ = s.set_message_view_once(&chat_jid, &msg_id, true);
                                    }
                                    if let Some(ref rec) = media_rec {
                                        let _ = s.upsert_message_media(rec);
                                    }
                                    if chat_jid.ends_with("@newsletter") {
                                        let post = channel_post_from_chat_message(
                                            &msg,
                                            media_rec.as_ref(),
                                        );
                                        let _ = s.upsert_channel_post(&post);
                                        let preview = if !post.body.trim().is_empty() {
                                            post.body.as_str()
                                        } else {
                                            channel_media_fallback_label(post.media_kind)
                                        };
                                        let _ = s.update_channel_last_message(
                                            &chat_jid, preview, timestamp,
                                        );
                                        ui_events.push(WaEvent::ChannelsUpdated);
                                    }
                                    if let Some((q, sel, opts)) = poll_creation {
                                        let _ = s.upsert_poll(&chat_jid, &msg_id, &q, sel, &opts);
                                    }
                                    if let Some(ref card) = contact_card {
                                        let _ = s.upsert_contact_card(&chat_jid, &msg_id, card);
                                    }
                                    if let Some(ref loc) = location {
                                        let _ = s.upsert_location(&chat_jid, &msg_id, loc);
                                    }
                                    if !from_me && !push_name.is_empty() {
                                        let sender_phone = sender
                                            .strip_suffix("@s.whatsapp.net")
                                            .map(digits_only)
                                            .filter(|d| !d.is_empty());
                                        let sender_lid = sender
                                            .strip_suffix("@lid")
                                            .map(digits_only)
                                            .filter(|d| !d.is_empty());
                                        let _ = s.upsert_contact(
                                            &sender,
                                            None,
                                            None,
                                            Some(push_name),
                                            sender_phone.as_deref(),
                                            sender_lid.as_deref(),
                                        );
                                        if !is_group && chat_jid != sender {
                                            let chat_phone = chat_jid
                                                .strip_suffix("@s.whatsapp.net")
                                                .map(digits_only)
                                                .filter(|d| !d.is_empty());
                                            let chat_lid = chat_jid
                                                .strip_suffix("@lid")
                                                .map(digits_only)
                                                .filter(|d| !d.is_empty());
                                            let _ = s.upsert_contact(
                                                &chat_jid,
                                                None,
                                                None,
                                                Some(push_name),
                                                chat_phone.as_deref(),
                                                chat_lid.as_deref(),
                                            );
                                        }
                                    }
                                    let _ = s.upsert_chat_on_message(
                                        &chat_jid,
                                        chat_name.as_deref(),
                                        &body,
                                        timestamp,
                                        !from_me,
                                        is_group,
                                    );
                                    if !from_me && !is_group {
                                        let upgraded = s
                                            .upgrade_chat_outgoing_status_up_to(
                                                &chat_jid,
                                                timestamp,
                                                MessageReceiptStatus::Delivered,
                                            )
                                            .unwrap_or(0);
                                        if upgraded > 0 {
                                            ui_events.push(WaEvent::ChatMessagesStatusUpgraded {
                                                chat_jid: chat_jid.clone(),
                                                up_to_timestamp: timestamp,
                                                min_status: MessageReceiptStatus::Delivered,
                                            });
                                        }
                                    }
                                    ui_events.push(WaEvent::IncomingMessage {
                                        message: msg,
                                        chat_name,
                                        is_group,
                                    });
                                    if (info.unavailable_request_id.is_some() || had_missing_media)
                                        && let Some(m_info) = media_info
                                    {
                                        ui_events.push(WaEvent::MediaStateUpdated {
                                            chat_jid: chat_jid.clone(),
                                            message_id: msg_id,
                                            media: m_info,
                                        });
                                    }
                                    any_saved = true;
                                }
                                Ok(())
                            });
                        }

                        // Resolve LIDs de remetentes/menções recém-chegados em background
                        if !lids_to_resolve.is_empty() {
                            let mut resolved = Vec::new();
                            for lid_str in lids_to_resolve {
                                if let Ok(lid_jid) = lid_str.parse::<Jid>()
                                    && let Ok(Some(entry)) = client.get_lid_pn_entry(&lid_jid).await
                                {
                                    resolved.push((
                                        lid_str,
                                        entry.phone_number.to_string(),
                                        entry.lid.to_string(),
                                    ));
                                }
                            }
                            if !resolved.is_empty()
                                && let Ok(store) = storage.lock()
                            {
                                let _ = store.run_in_transaction(|s| {
                                    for (lid_str, pn, lid) in &resolved {
                                        let _ = s.upsert_contact(
                                            lid_str,
                                            None,
                                            None,
                                            None,
                                            Some(pn),
                                            Some(lid),
                                        );
                                    }
                                    Ok(())
                                });
                            }
                        }

                        for ev in ui_events {
                            let _ = evt.send(ev);
                        }
                        if !pending_poll_votes.is_empty() {
                            process_pending_poll_votes(
                                &client,
                                &storage,
                                &evt,
                                pending_poll_votes,
                            )
                            .await;
                        }
                        if any_status_saved {
                            let _ = evt.send(WaEvent::StatusesUpdated);
                            let _ = evt.send(WaEvent::ChatsRefreshed);
                            spawn_status_media_prefetch(
                                client.clone(),
                                storage.clone(),
                                batcher.clone(),
                                evt.clone(),
                                in_flight_status.clone(),
                                bg_sem.clone(),
                            );
                        }
                        if any_saved {
                            refresh_notify.notify_one();
                        }
                    }
                    Event::PinUpdate(ev) => {
                        let pinned = ev.action.pinned.unwrap_or(false);
                        if let Ok(store) = storage.lock() {
                            let _ = store.set_chat_pinned(&ev.jid.to_string(), pinned);
                        }
                        refresh_notify.notify_one();
                    }
                    Event::MuteUpdate(ev) => {
                        let muted = ev.action.muted.unwrap_or(false);
                        if let Ok(store) = storage.lock() {
                            let _ = store.set_chat_muted(&ev.jid.to_string(), muted);
                        }
                        refresh_notify.notify_one();
                    }
                    Event::ArchiveUpdate(ev) => {
                        let archived = ev.action.archived.unwrap_or(false);
                        if let Ok(store) = storage.lock() {
                            let _ = store.set_chat_archived(&ev.jid.to_string(), archived);
                        }
                        refresh_notify.notify_one();
                    }
                    Event::MarkChatAsReadUpdate(ev) => {
                        let read = ev.action.read.unwrap_or(true);
                        if let Ok(store) = storage.lock() {
                            let _ = store.set_chat_unread(&ev.jid.to_string(), if read { 0 } else { 1 });
                        }
                        refresh_notify.notify_one();
                    }
                    Event::StarUpdate(ev) => {
                        let starred = ev.action.starred.unwrap_or(false);
                        let chat_jid = ev.chat_jid.to_string();
                        if let Ok(store) = storage.lock() {
                            let _ = store.set_message_starred(&chat_jid, &ev.message_id, starred);
                        }
                        let _ = evt.send(WaEvent::MessageStarred {
                            chat_jid,
                            message_id: ev.message_id.clone(),
                            starred,
                        });
                    }
                    Event::FavoritesUpdate(ev) => {
                        let ids: Vec<String> = ev
                            .action
                            .favorites
                            .iter()
                            .filter_map(|f| f.id.clone())
                            .collect();
                        if let Ok(store) = storage.lock() {
                            let _ = store.set_favorite_chats(&ids);
                        }
                        refresh_notify.notify_one();
                    }
                    Event::DeleteMessageForMeUpdate(ev) => {
                        let chat_jid = ev.chat_jid.to_string();
                        let ids = vec![ev.message_id.clone()];
                        if let Ok(store) = storage.lock() {
                            let _ = store.delete_messages_for_me(&chat_jid, &ids);
                        }
                        let _ = evt.send(WaEvent::MessagesDeletedForMe {
                            chat_jid,
                            message_ids: ids,
                        });
                        let _ = evt.send(WaEvent::ChatsRefreshed);
                    }
                    Event::ContactUpdate(cu) => {
                        let jid_str = cu.jid.to_string();
                        let full_name = cu
                            .action
                            .full_name
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        let first_name = cu
                            .action
                            .first_name
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        let lid_jid = cu
                            .action
                            .lid_jid
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        let pn_jid = cu
                            .action
                            .pn_jid
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty());

                        let phone_digits = pn_jid
                            .map(digits_only)
                            .filter(|s| !s.is_empty())
                            .or_else(|| {
                                if cu.jid.is_pn() {
                                    let d = digits_only(&jid_str);
                                    (!d.is_empty()).then_some(d)
                                } else {
                                    None
                                }
                            });
                        let lid_digits = lid_jid
                            .map(digits_only)
                            .filter(|s| !s.is_empty())
                            .or_else(|| {
                                if cu.jid.is_lid() {
                                    let d = digits_only(&jid_str);
                                    (!d.is_empty()).then_some(d)
                                } else {
                                    None
                                }
                            });

                        if let Ok(store) = storage.lock() {
                            let _ = store.run_in_transaction(|s| {
                                s.upsert_contact(
                                    &jid_str,
                                    full_name,
                                    first_name,
                                    None,
                                    phone_digits.as_deref(),
                                    lid_digits.as_deref(),
                                )?;
                                if let Some(lid) = lid_jid
                                    && lid != jid_str
                                {
                                    s.upsert_contact(
                                        lid,
                                        full_name,
                                        first_name,
                                        None,
                                        phone_digits.as_deref(),
                                        lid_digits.as_deref(),
                                    )?;
                                }
                                if let Some(pn) = pn_jid
                                    && pn != jid_str
                                {
                                    s.upsert_contact(
                                        pn,
                                        full_name,
                                        first_name,
                                        None,
                                        phone_digits.as_deref(),
                                        lid_digits.as_deref(),
                                    )?;
                                }
                                Ok(())
                            });
                        }
                        contact_count.fetch_add(1, Ordering::Relaxed);
                        refresh_notify.notify_one();
                    }
                    Event::GroupUpdate(gu) => {
                        if let GroupNotificationAction::Subject { subject, .. } = &*gu.action {
                            let trimmed = subject.trim();
                            if !trimmed.is_empty() {
                                let group_jid = gu.group_jid.to_string();
                                if let Ok(store) = storage.lock() {
                                    let _ = store.upsert_contact(
                                        &group_jid,
                                        Some(trimmed),
                                        None,
                                        None,
                                        None,
                                        None,
                                    );
                                    let _ =
                                        store.update_chat_name_if_better(&group_jid, trimmed, true);
                                }
                                let _ = evt.send(WaEvent::ChatsRefreshed);
                            }
                        }
                    }
                    Event::ServerAck(ack) => {
                        if ack.class.as_deref() == Some("message") && !ack.id.is_empty()
                            && let Ok(store) = storage.lock()
                            && let Ok(Some((chat_jid, new_status))) =
                                store.update_message_status_min(&ack.id, MessageReceiptStatus::Sent)
                        {
                            let _ = evt.send(WaEvent::MessageStatusUpdated {
                                chat_jid,
                                message_id: ack.id.clone(),
                                status: new_status,
                            });
                        }
                    }
                    Event::Receipt(receipt) => {
                        let chat_jid_str = receipt.source.chat.to_non_ad().to_string();
                        if matches!(receipt.r#type, ReceiptType::ReadSelf) {
                            if let Ok(store) = storage.lock() {
                                let _ = store.mark_chat_read(&chat_jid_str);
                            }
                            refresh_notify.notify_one();
                        } else {
                            let mapped_status = match receipt.r#type {
                                ReceiptType::Sent => Some(MessageReceiptStatus::Sent),
                                ReceiptType::Delivered => Some(MessageReceiptStatus::Delivered),
                                ReceiptType::Read => Some(MessageReceiptStatus::Read),
                                ReceiptType::Played => Some(MessageReceiptStatus::Played),
                                _ => None,
                            };
                            if let Some(status) = mapped_status {
                                let recipient_jid = {
                                    let s = receipt.source.sender.to_non_ad().to_string();
                                    if s.is_empty() || s.ends_with("@g.us") {
                                        chat_jid_str.clone()
                                    } else {
                                        s
                                    }
                                };
                                if recipient_jid.ends_with("@lid")
                                    && let Ok(lid_jid) = recipient_jid.parse::<Jid>()
                                    && let Ok(Some(entry)) = client.get_lid_pn_entry(&lid_jid).await
                                    && let Ok(store) = storage.lock()
                                {
                                    let _ = store.upsert_contact(
                                        &recipient_jid,
                                        None,
                                        None,
                                        None,
                                        Some(entry.phone_number.as_ref()),
                                        Some(entry.lid.as_ref()),
                                    );
                                }

                                let ts = receipt.timestamp.as_secs();
                                let mut updates = Vec::new();
                                let mut cascades: Vec<(String, i64, MessageReceiptStatus)> =
                                    Vec::new();
                                if let Ok(store) = storage.lock() {
                                    let _ = store.run_in_transaction(|s| {
                                        for mid in &receipt.message_ids {
                                            let mid_str = mid.to_string();
                                            if let Ok(Some((canon_chat, new_status))) = s
                                                .record_message_receipt(
                                                    &chat_jid_str,
                                                    &mid_str,
                                                    &recipient_jid,
                                                    status,
                                                    ts,
                                                )
                                            {
                                                if !canon_chat.ends_with("@g.us")
                                                    && new_status >= MessageReceiptStatus::Delivered
                                                {
                                                    let cascade_status =
                                                        if new_status.is_read_or_played() {
                                                            MessageReceiptStatus::Read
                                                        } else {
                                                            MessageReceiptStatus::Delivered
                                                        };
                                                    let msg_ts = s
                                                        .get_message_timestamp(&mid_str)
                                                        .ok()
                                                        .flatten()
                                                        .unwrap_or(ts);
                                                    let upgraded = s
                                                        .upgrade_chat_outgoing_status_up_to(
                                                            &canon_chat,
                                                            msg_ts,
                                                            cascade_status,
                                                        )
                                                        .unwrap_or(0);
                                                    if upgraded > 0 {
                                                        cascades.push((
                                                            canon_chat.clone(),
                                                            msg_ts,
                                                            cascade_status,
                                                        ));
                                                    }
                                                }
                                                updates.push((canon_chat, mid_str, new_status));
                                            }
                                        }
                                        Ok(())
                                    });
                                }
                                let any_updated = !updates.is_empty() || !cascades.is_empty();
                                for (canon_chat, mid_str, new_status) in updates {
                                    let _ = evt.send(WaEvent::MessageStatusUpdated {
                                        chat_jid: canon_chat,
                                        message_id: mid_str,
                                        status: new_status,
                                    });
                                }
                                for (canon_chat, up_to_timestamp, min_status) in cascades {
                                    let _ = evt.send(WaEvent::ChatMessagesStatusUpgraded {
                                        chat_jid: canon_chat,
                                        up_to_timestamp,
                                        min_status,
                                    });
                                }
                                if any_updated {
                                    refresh_notify.notify_one();
                                }
                            }
                        }
                    }
                    Event::PictureUpdate(pu) => {
                        let jid_str = pu.jid.to_string();
                        if pu.removed {
                            avatars::remove_cached_avatars_for_jid(&jid_str);
                            avatars::remove_full_avatars_for_jid(&jid_str);
                            if let Ok(store) = storage.lock() {
                                let _ = store.clear_avatar(&jid_str);
                            }
                            let _ = evt.send(WaEvent::AvatarUpdated {
                                jid: jid_str,
                                path: None,
                            });
                        } else {
                            let target_jid = pu.jid.clone();
                            let storage_pic = storage.clone();
                            let evt_pic = evt.clone();
                            tokio::spawn(async move {
                                let target = if target_jid.is_group() {
                                    ProfilePictureTarget::Group(&target_jid)
                                } else {
                                    ProfilePictureTarget::Contact(&target_jid)
                                };
                                let req = ProfilePictureRequest::new(
                                    target,
                                    ProfilePictureType::Preview,
                                );
                                if let Ok(ProfilePictureLookup::Found(pic)) =
                                    client.pictures().lookup(req).await
                                {
                                    let _ = download_and_save_avatar(
                                        &client,
                                        &jid_str,
                                        &pic.id,
                                        &pic.url,
                                        &storage_pic,
                                        &batcher,
                                        &evt_pic,
                                    )
                                    .await;
                                }
                            });
                        }
                    }
                    Event::HistorySync(lazy) => {
                        if let Some(history) = lazy.get() {
                            let mut synced_chats = Vec::new();
                            let mut synced_messages: Vec<(
                                ChatMessage,
                                Option<Vec<u8>>,
                                Option<StoredMediaRecord>,
                            )> = Vec::new();
                            let mut synced_receipts: Vec<(String, String, String, MessageReceiptStatus, i64)> =
                                Vec::new();
                            let mut synced_reactions: Vec<(String, String, String, String, i64)> =
                                Vec::new();
                            let mut synced_edits: Vec<(String, String, String, i64)> = Vec::new();
                            let mut synced_pinned: Vec<(String, Option<String>)> = Vec::new();
                            let mut synced_polls: Vec<(String, String, String, u32, Vec<String>)> =
                                Vec::new();
                            let mut synced_poll_votes: Vec<RawPollVote> = Vec::new();
                            let mut synced_cards: Vec<(String, String, ContactCardData)> =
                                Vec::new();
                            let mut synced_locs: Vec<(String, String, LocationData)> = Vec::new();
                            let mut synced_statuses: Vec<StoredStatusRecord> = Vec::new();
                            let mut synced_call_logs: Vec<ParsedCallLog> = Vec::new();
                            let mut any_channel_post_saved = false;
                            let my_jids_hist = own_jids_from_client(&client);
                            let mut synced_contacts: Vec<(
                                String,
                                Option<String>,
                                Option<String>,
                                Option<String>,
                                Option<String>,
                            )> = Vec::new();

                            for p in &history.pushnames {
                                let Some(id) = p.id.as_deref().filter(|s| !s.trim().is_empty())
                                else {
                                    continue;
                                };
                                let Some(pname) =
                                    p.pushname.as_deref().filter(|s| !s.trim().is_empty())
                                else {
                                    continue;
                                };
                                let phone = id
                                    .strip_suffix("@s.whatsapp.net")
                                    .map(digits_only)
                                    .filter(|s| !s.is_empty());
                                let lid = id
                                    .strip_suffix("@lid")
                                    .map(digits_only)
                                    .filter(|s| !s.is_empty());
                                synced_contacts.push((
                                    id.to_string(),
                                    None,
                                    Some(pname.trim().to_string()),
                                    phone,
                                    lid,
                                ));
                            }

                            for conv in &history.conversations {
                                let chat_jid = conv.id.clone();
                                if chat_jid.is_empty() {
                                    continue;
                                }
                                if chat_jid == STATUS_BROADCAST_JID {
                                    for hist_msg in &conv.messages {
                                        let Some(web_msg) = hist_msg.message.as_option() else {
                                            continue;
                                        };
                                        let Some(key) = web_msg.key.as_option() else {
                                            continue;
                                        };
                                        let Some(proto_msg) = web_msg.message.as_option() else {
                                            continue;
                                        };
                                        let Some(msg_id) =
                                            key.id.as_deref().filter(|s| !s.is_empty())
                                        else {
                                            continue;
                                        };
                                        let from_me_st = key.from_me.unwrap_or(false);
                                        let sender_st = if from_me_st {
                                            own_sender_jid_for_chat(&client, STATUS_BROADCAST_JID)
                                        } else {
                                            key.participant
                                                .clone()
                                                .or_else(|| web_msg.participant.clone())
                                                .unwrap_or_default()
                                        };
                                        let ts = web_msg.message_timestamp.unwrap_or(0) as i64;
                                        if let Some(rec) = extract_status_from_proto(
                                            msg_id,
                                            &sender_st,
                                            from_me_st,
                                            ts,
                                            proto_msg,
                                            from_me_st.then_some(ts),
                                            true,
                                        ) {
                                            synced_statuses.push(rec);
                                        }
                                    }
                                    continue;
                                }
                                let is_group = chat_jid.ends_with("@g.us");
                                let mut last_message = String::new();
                                let mut last_ts = conv
                                    .last_msg_timestamp
                                    .or(conv.conversation_timestamp)
                                    .unwrap_or(0)
                                    as i64;

                                for hist_msg in &conv.messages {
                                    let Some(web_msg) = hist_msg.message.as_option() else {
                                        continue;
                                    };
                                    let Some(key) = web_msg.key.as_option() else {
                                        continue;
                                    };
                                    let Some(proto_msg) = web_msg.message.as_option() else {
                                        continue;
                                    };
                                    let msg_ts = web_msg.message_timestamp.unwrap_or(0) as i64;
                                    if let Some((target_id, emoji, sender_ts_ms)) =
                                        extract_reaction_info(proto_msg)
                                    {
                                        let from_me_rx = key.from_me.unwrap_or(false);
                                        let rx_sender = if from_me_rx {
                                            own_sender_jid_for_chat(&client, &chat_jid)
                                        } else {
                                            key.participant
                                                .clone()
                                                .or_else(|| web_msg.participant.clone())
                                                .unwrap_or_else(|| chat_jid.clone())
                                        };
                                        let ts_secs = sender_ts_ms
                                            .map(|ms| ms / 1000)
                                            .filter(|&t| t > 0)
                                            .unwrap_or(msg_ts);
                                        synced_reactions.push((
                                            chat_jid.clone(),
                                            target_id,
                                            strip_device_suffix(&rx_sender),
                                            emoji,
                                            ts_secs,
                                        ));
                                        continue;
                                    }
                                    if is_enc_reaction_message(proto_msg) {
                                        continue;
                                    }
                                    if let Some((target_id, pinned)) =
                                        extract_pin_in_chat(proto_msg)
                                    {
                                        synced_pinned
                                            .push((chat_jid.clone(), pinned.then_some(target_id)));
                                        continue;
                                    }
                                    let vote_from_me = key.from_me.unwrap_or(false);
                                    let vote_sender = if vote_from_me {
                                        own_sender_jid_for_chat(&client, &chat_jid)
                                    } else {
                                        key.participant
                                            .clone()
                                            .or_else(|| web_msg.participant.clone())
                                            .unwrap_or_else(|| chat_jid.clone())
                                    };
                                    if let Some(raw_vote) = extract_poll_update(
                                        proto_msg,
                                        &chat_jid,
                                        &vote_sender,
                                        vote_from_me,
                                        msg_ts,
                                    ) {
                                        synced_poll_votes.push(raw_vote);
                                        continue;
                                    }
                                    if let Some((target_id, new_body, edit_ts_ms)) =
                                        extract_edit_info(proto_msg)
                                    {
                                        let edit_ts = edit_ts_ms
                                            .map(|ms| ms / 1000)
                                            .filter(|&t| t > 0)
                                            .unwrap_or(msg_ts);
                                        synced_edits.push((
                                            chat_jid.clone(),
                                            target_id,
                                            new_body,
                                            edit_ts,
                                        ));
                                        continue;
                                    }
                                    let Some(body) = extract_message_body(proto_msg) else {
                                        continue;
                                    };
                                    let Some(id) = key.id.as_ref().filter(|s| !s.is_empty())
                                    else {
                                        continue;
                                    };
                                    for wrx in &web_msg.reactions {
                                        let Some(wkey) = wrx.key.as_option() else {
                                            continue;
                                        };
                                        let rx_from_me = wkey.from_me.unwrap_or(false);
                                        let rx_sender = if rx_from_me {
                                            own_sender_jid_for_chat(&client, &chat_jid)
                                        } else {
                                            wkey.participant
                                                .clone()
                                                .or_else(|| wkey.remote_jid.clone())
                                                .unwrap_or_else(|| chat_jid.clone())
                                        };
                                        let emoji =
                                            wrx.text.as_deref().unwrap_or("").trim().to_string();
                                        let ts_secs = wrx
                                            .sender_timestamp_ms
                                            .map(|ms| ms / 1000)
                                            .filter(|&t| t > 0)
                                            .unwrap_or(msg_ts);
                                        synced_reactions.push((
                                            chat_jid.clone(),
                                            id.clone(),
                                            strip_device_suffix(&rx_sender),
                                            emoji,
                                            ts_secs,
                                        ));
                                    }
                                    let from_me = key.from_me.unwrap_or(false);
                                    let sender = key
                                        .participant
                                        .clone()
                                        .or_else(|| web_msg.participant.clone())
                                        .unwrap_or_else(|| {
                                            if from_me {
                                                "me".to_string()
                                            } else {
                                                chat_jid.clone()
                                            }
                                        });
                                    let sender_push = web_msg
                                        .push_name
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty());
                                    if !from_me && let Some(pname) = sender_push {
                                        let sphone = sender
                                            .strip_suffix("@s.whatsapp.net")
                                            .map(digits_only)
                                            .filter(|s| !s.is_empty());
                                        let slid = sender
                                            .strip_suffix("@lid")
                                            .map(digits_only)
                                            .filter(|s| !s.is_empty());
                                        synced_contacts.push((
                                            sender.clone(),
                                            None,
                                            Some(pname.to_string()),
                                            sphone,
                                            slid,
                                        ));
                                    }
                                    let sender_name = if from_me {
                                        "Você".to_string()
                                    } else {
                                        sender_push
                                            .map(ToOwned::to_owned)
                                            .unwrap_or_else(|| display_name_from_jid(&sender))
                                    };
                                    let ts = web_msg.message_timestamp.unwrap_or(0) as i64;
                                    if ts >= last_ts {
                                        last_ts = ts;
                                        last_message = body.clone();
                                    }
                                    let is_forwarded = proto_msg.is_forwarded();
                                    let (quoted_id, quoted_sender, quoted_body) =
                                        extract_quote_info(proto_msg);
                                    let raw_bytes = proto_msg.try_encode_to_vec().ok();
                                    let status = match web_msg.status {
                                        Some(wa::web_message_info::Status::PENDING) => {
                                            MessageReceiptStatus::Pending
                                        }
                                        Some(wa::web_message_info::Status::SERVER_ACK) => {
                                            MessageReceiptStatus::Sent
                                        }
                                        Some(wa::web_message_info::Status::DELIVERY_ACK) => {
                                            MessageReceiptStatus::Delivered
                                        }
                                        Some(wa::web_message_info::Status::READ) => {
                                            MessageReceiptStatus::Read
                                        }
                                        Some(wa::web_message_info::Status::PLAYED) => {
                                            MessageReceiptStatus::Played
                                        }
                                        _ => {
                                            if from_me {
                                                MessageReceiptStatus::Sent
                                            } else {
                                                MessageReceiptStatus::Delivered
                                            }
                                        }
                                    };

                                    for ur in &web_msg.user_receipt {
                                        let rjid = strip_device_suffix(&ur.user_jid);
                                        if rjid.is_empty() {
                                            continue;
                                        }
                                        if let Some(d_ts) =
                                            ur.receipt_timestamp.filter(|&t| t > 0)
                                        {
                                            synced_receipts.push((
                                                chat_jid.clone(),
                                                id.clone(),
                                                rjid.clone(),
                                                MessageReceiptStatus::Delivered,
                                                d_ts,
                                            ));
                                        }
                                        if let Some(r_ts) = ur.read_timestamp.filter(|&t| t > 0) {
                                            synced_receipts.push((
                                                chat_jid.clone(),
                                                id.clone(),
                                                rjid.clone(),
                                                MessageReceiptStatus::Read,
                                                r_ts,
                                            ));
                                        }
                                        if let Some(p_ts) = ur.played_timestamp.filter(|&t| t > 0) {
                                            synced_receipts.push((
                                                chat_jid.clone(),
                                                id.clone(),
                                                rjid,
                                                MessageReceiptStatus::Played,
                                                p_ts,
                                            ));
                                        }
                                    }

                                    let media_rec =
                                        extract_media_from_proto(&chat_jid, id, proto_msg);
                                    let media_info = media_rec.as_ref().map(stored_media_to_info);
                                    let is_view_once = is_view_once_message(proto_msg);
                                    let poll_creation = extract_poll_creation(proto_msg);
                                    let poll_data = poll_creation.as_ref().map(|(q, sel, opts)| {
                                        build_initial_poll_data(q, *sel, opts)
                                    });
                                    if let Some((q, sel, opts)) = poll_creation {
                                        synced_polls.push((
                                            chat_jid.clone(),
                                            id.clone(),
                                            q,
                                            sel,
                                            opts,
                                        ));
                                    }
                                    let contact_card = extract_contact_card(proto_msg);
                                    if let Some(ref card) = contact_card {
                                        synced_cards.push((
                                            chat_jid.clone(),
                                            id.clone(),
                                            card.clone(),
                                        ));
                                    }
                                    let location = extract_location(proto_msg);
                                    if let Some(ref loc) = location {
                                        synced_locs.push((
                                            chat_jid.clone(),
                                            id.clone(),
                                            loc.clone(),
                                        ));
                                    }

                                    synced_messages.push((
                                        ChatMessage {
                                            id: id.clone(),
                                            chat_jid: chat_jid.clone(),
                                            sender,
                                            sender_name,
                                            body,
                                            timestamp: ts,
                                            from_me,
                                            status,
                                            is_forwarded,
                                            is_deleted: false,
                                            is_edited: false,
                                            edited_at: None,
                                            quoted_id,
                                            quoted_sender,
                                            quoted_body,
                                            media: media_info,
                                            reactions: Vec::new(),
                                            is_starred: false,
                                            is_pinned: false,
                                            is_view_once,
                                            poll: poll_data,
                                            contact_card,
                                            location,
                                        },
                                        raw_bytes,
                                        media_rec,
                                    ));
                                }

                                let conv_name = conv
                                    .name
                                    .as_deref()
                                    .or(conv.display_name.as_deref())
                                    .map(str::trim)
                                    .filter(|n| !n.is_empty());
                                let conv_phone = conv
                                    .pn_jid
                                    .as_deref()
                                    .map(digits_only)
                                    .filter(|s| !s.is_empty())
                                    .or_else(|| {
                                        chat_jid
                                            .strip_suffix("@s.whatsapp.net")
                                            .map(digits_only)
                                            .filter(|s| !s.is_empty())
                                    });
                                let conv_lid = conv
                                    .lid_jid
                                    .as_deref()
                                    .map(digits_only)
                                    .filter(|s| !s.is_empty())
                                    .or_else(|| {
                                        chat_jid
                                            .strip_suffix("@lid")
                                            .map(digits_only)
                                            .filter(|s| !s.is_empty())
                                    });

                                if conv_name.is_some()
                                    || conv_phone.is_some()
                                    || conv_lid.is_some()
                                {
                                    synced_contacts.push((
                                        chat_jid.clone(),
                                        conv_name.map(ToOwned::to_owned),
                                        None,
                                        conv_phone.clone(),
                                        conv_lid,
                                    ));
                                }

                                let name = conv_name
                                    .map(ToOwned::to_owned)
                                    .unwrap_or_else(|| display_name_from_jid(&chat_jid));

                                synced_chats.push(Chat {
                                    jid: chat_jid,
                                    name,
                                    phone_number: conv_phone,
                                    avatar_path: None,
                                    last_message,
                                    last_sender_name: None,
                                    last_from_me: false,
                                    last_message_status: MessageReceiptStatus::Sent,
                                    last_timestamp: last_ts,
                                    unread_count: conv.unread_count.unwrap_or(0),
                                    is_group,
                                    is_pinned: conv.pinned.unwrap_or(0) > 0,
                                    is_muted: conv.mute_end_time.unwrap_or(0) > 0,
                                    is_favorite: false,
                                    is_archived: false,
                                    pinned_message_id: None,
                                    has_unviewed_status: false,
                                    is_blocked: false,
                    draft: None,
                    ephemeral_expiration: 0,
                                });
                            }

                            for web_msg in &history.status_v3_messages {
                                let Some(key) = web_msg.key.as_option() else {
                                    continue;
                                };
                                let Some(proto_msg) = web_msg.message.as_option() else {
                                    continue;
                                };
                                let Some(msg_id) = key.id.as_deref().filter(|s| !s.is_empty())
                                else {
                                    continue;
                                };
                                let from_me_st = key.from_me.unwrap_or(false);
                                let sender_st = if from_me_st {
                                    own_sender_jid_for_chat(&client, STATUS_BROADCAST_JID)
                                } else {
                                    key.participant
                                        .clone()
                                        .or_else(|| web_msg.participant.clone())
                                        .unwrap_or_default()
                                };
                                let ts = web_msg.message_timestamp.unwrap_or(0) as i64;
                                if let Some(rec) = extract_status_from_proto(
                                    msg_id,
                                    &sender_st,
                                    from_me_st,
                                    ts,
                                    proto_msg,
                                    from_me_st.then_some(ts),
                                    true,
                                ) {
                                    synced_statuses.push(rec);
                                }
                            }

                            for call_rec in &history.call_log_records {
                                if let Some(parsed) = parse_call_log_record(
                                    call_rec,
                                    None,
                                    None,
                                    None,
                                    &my_jids_hist,
                                ) {
                                    synced_call_logs.push(parsed);
                                }
                            }

                            if let Ok(store) = storage.lock() {
                                let _ = store.run_in_transaction(|s| {
                                    for (jid, full, push, phone, lid) in &synced_contacts {
                                        let _ = s.upsert_contact(
                                            jid,
                                            full.as_deref(),
                                            None,
                                            push.as_deref(),
                                            phone.as_deref(),
                                            lid.as_deref(),
                                        );
                                    }
                                    for chat in &synced_chats {
                                        let _ = s.upsert_chat(chat);
                                    }
                                    for (msg, raw, media_rec) in &synced_messages {
                                        let _ = s.insert_message_with_proto(msg, raw.as_deref());
                                        if let Some(rec) = media_rec {
                                            let _ = s.upsert_message_media(rec);
                                        }
                                        if msg.chat_jid.ends_with("@newsletter") {
                                            let post = channel_post_from_chat_message(
                                                msg,
                                                media_rec.as_ref(),
                                            );
                                            let _ = s.upsert_channel_post(&post);
                                            let preview = if !post.body.trim().is_empty() {
                                                post.body.as_str()
                                            } else {
                                                channel_media_fallback_label(post.media_kind)
                                            };
                                            let _ = s.update_channel_last_message(
                                                &post.channel_jid,
                                                preview,
                                                post.timestamp,
                                            );
                                            any_channel_post_saved = true;
                                        }
                                    }
                                    for (cjid, mid, rjid, st, rts) in &synced_receipts {
                                        let _ = s.record_message_receipt(cjid, mid, rjid, *st, *rts);
                                    }
                                    for (cjid, tid, new_body, edit_ts) in &synced_edits {
                                        let _ = s.update_message_edited(
                                            cjid, tid, new_body, *edit_ts,
                                        );
                                    }
                                    for (cjid, tid, sender_jid, emoji, rts) in &synced_reactions {
                                        let _ = s.upsert_message_reaction(
                                            cjid, tid, sender_jid, emoji, *rts,
                                        );
                                    }
                                    for (cjid, mid, q, sel, opts) in &synced_polls {
                                        let _ = s.upsert_poll(cjid, mid, q, *sel, opts);
                                    }
                                    for (cjid, mid, card) in &synced_cards {
                                        let _ = s.upsert_contact_card(cjid, mid, card);
                                    }
                                    for (cjid, mid, loc) in &synced_locs {
                                        let _ = s.upsert_location(cjid, mid, loc);
                                    }
                                    for (cjid, target_opt) in &synced_pinned {
                                        let _ = s.set_chat_pinned_message(
                                            cjid,
                                            target_opt.as_deref(),
                                        );
                                    }
                                    for st_rec in &synced_statuses {
                                        let _ = s.upsert_status_update(st_rec);
                                    }
                                    for call_log in &synced_call_logs {
                                        persist_call_log(s, call_log);
                                    }
                                    Ok(())
                                });
                            }

                            for (cjid, target_opt) in synced_pinned {
                                let _ = evt.send(WaEvent::MessagePinned {
                                    chat_jid: cjid,
                                    message_id: target_opt,
                                });
                            }
                            if !synced_poll_votes.is_empty() {
                                process_pending_poll_votes(
                                    &client,
                                    &storage,
                                    &evt,
                                    synced_poll_votes,
                                )
                                .await;
                            }

                            if any_channel_post_saved {
                                let _ = evt.send(WaEvent::ChannelsUpdated);
                            }
                            if !synced_statuses.is_empty() {
                                let _ = evt.send(WaEvent::StatusesUpdated);
                                let _ = evt.send(WaEvent::ChatsRefreshed);
                                spawn_status_media_prefetch(
                                    client.clone(),
                                    storage.clone(),
                                    batcher.clone(),
                                    evt.clone(),
                                    in_flight_status.clone(),
                                    bg_sem.clone(),
                                );
                            }
                            if !synced_call_logs.is_empty() {
                                let _ = evt.send(WaEvent::CallsUpdated);
                            }
                            if !synced_chats.is_empty()
                                || !synced_messages.is_empty()
                                || !synced_contacts.is_empty()
                                || !synced_reactions.is_empty()
                                || !synced_edits.is_empty()
                            {
                                refresh_notify.notify_one();
                            }
                            if !synced_chats.is_empty() || !synced_messages.is_empty() {
                                let _ = evt.send(WaEvent::HistorySynced);
                            }
                        }
                    }
                    Event::Presence(p) => {
                        let jid = strip_device_suffix(&p.from.to_non_ad_string());
                        if !jid.is_empty() {
                            let online = matches!(p.status, PresenceStatus::Available);
                            let last_seen = p.last_seen.map(|t| t.as_secs()).filter(|&ts| ts > 0);
                            let _ = evt.send(WaEvent::PresenceUpdated {
                                jid,
                                online,
                                last_seen,
                            });
                        }
                    }
                    Event::ChatPresence(cp) => {
                        let chat_jid = strip_device_suffix(&cp.source.chat.to_non_ad_string());
                        if !chat_jid.is_empty() {
                            let state = match cp.state {
                                ChatActivity::Typing => ChatActivityKind::Composing,
                                ChatActivity::RecordingAudio => ChatActivityKind::Recording,
                                ChatActivity::Idle => ChatActivityKind::Paused,
                                _ => ChatActivityKind::Paused,
                            };
                            let sender_name = if cp.source.is_group {
                                let sender_jid =
                                    strip_device_suffix(&cp.source.sender.to_non_ad_string());
                                if sender_jid.is_empty() {
                                    None
                                } else {
                                    storage
                                        .lock()
                                        .ok()
                                        .and_then(|s| s.resolve_display_name_fast(&sender_jid))
                                        .filter(|name| {
                                            !name.trim().is_empty()
                                                && name != "Contato"
                                                && !name.contains("@lid")
                                        })
                                }
                            } else {
                                None
                            };
                            let _ = evt.send(WaEvent::ChatStateUpdated {
                                chat_jid,
                                sender_name,
                                state,
                            });
                        }
                    }
                    Event::Disconnected(info) => {
                        tracing::warn!("WhatsApp desconectado: {:?}", info.reason);
                        let _ = evt.send(WaEvent::StatusChanged(ConnectionStatus::Disconnected(
                            format!("{:?}", info.reason),
                        )));
                    }
                    Event::ConnectFailure(info) => {
                        tracing::warn!("Falha ao conectar no WhatsApp: {:?}", info.reason);
                        let _ = evt.send(WaEvent::StatusChanged(ConnectionStatus::Disconnected(
                            format!("{:?}", info.reason),
                        )));
                        let _ = evt.send(WaEvent::Error(format!(
                            "Falha ao conectar: {:?}",
                            info.reason
                        )));
                    }
                    Event::StreamError(info) => {
                        tracing::warn!("Erro de stream do WhatsApp: {}", info.code);
                        let _ = evt.send(WaEvent::Error(format!(
                            "Erro de conexão: {}",
                            info.code
                        )));
                    }
                    Event::StreamReplaced(_) => {
                        tracing::warn!("Sessão do WhatsApp substituída por outra conexão");
                        let _ = evt.send(WaEvent::StatusChanged(ConnectionStatus::Disconnected(
                            "Sessão substituída".to_string(),
                        )));
                    }
                    Event::CallLogSync(sync) => {
                        let my_jids = own_jids_from_client(&client);
                        let creator = sync.call_creator_jid.to_string();
                        if let Some(parsed) = parse_call_log_record(
                            &sync.record,
                            Some(&sync.call_id),
                            Some(&creator),
                            Some(sync.from_me),
                            &my_jids,
                        ) && storage.lock().ok().is_some_and(|s| persist_call_log(&s, &parsed))
                        {
                            let _ = evt.send(WaEvent::CallsUpdated);
                        }
                    }
                    Event::CallLogHistory(hist) => {
                        let my_jids = own_jids_from_client(&client);
                        let creator_str = hist.call_creator_jid.as_ref().map(ToString::to_string);
                        if let Some(parsed) = parse_call_log_record(
                            &hist.record,
                            None,
                            creator_str.as_deref(),
                            hist.from_me,
                            &my_jids,
                        ) && storage.lock().ok().is_some_and(|s| persist_call_log(&s, &parsed))
                        {
                            let _ = evt.send(WaEvent::CallsUpdated);
                        }
                    }
                    Event::IncomingCall(call) => {
                        let my_jids = own_jids_from_client(&client);
                        let ts = call
                            .timestamp
                            .map(|t| t.as_secs())
                            .filter(|&t| t > 0)
                            .unwrap_or_else(|| Utc::now().timestamp());
                        match &call.action {
                            CallAction::Offer {
                                call_id,
                                call_creator,
                                is_video,
                                group_jid,
                                ..
                            } => {
                                let is_group = group_jid.is_some();
                                let peer_jid = strip_device_suffix(
                                    &group_jid
                                        .as_ref()
                                        .unwrap_or(call_creator)
                                        .to_string(),
                                );
                                if call.call_ended {
                                    let outcome = match call.terminate_reason.as_deref() {
                                        Some("accepted_elsewhere") => CallOutcome::Connected,
                                        Some("rejected_elsewhere") | Some("reject") => {
                                            CallOutcome::Rejected
                                        }
                                        _ => CallOutcome::Missed,
                                    };
                                    if let Ok(store) = storage.lock() {
                                        let _ = store.upsert_call_log(
                                            call_id,
                                            &peer_jid,
                                            is_group,
                                            *is_video,
                                            false,
                                            outcome,
                                            ts,
                                            0,
                                        );
                                    }
                                    let _ = evt.send(WaEvent::CallsUpdated);
                                } else if !call.offline {
                                    let caller_name = storage
                                        .lock()
                                        .ok()
                                        .map(|s| {
                                            let resolved = sanitize_feedback_name(&s, &peer_jid, "");
                                            if !resolved.is_empty() {
                                                resolved
                                            } else if let Some(n) = call
                                                .notify
                                                .as_deref()
                                                .map(str::trim)
                                                .filter(|s| !s.is_empty() && !s.contains("@lid"))
                                            {
                                                n.to_string()
                                            } else {
                                                "Contato".to_string()
                                            }
                                        })
                                        .unwrap_or_else(|| "Contato".to_string());
                                    let _ = evt.send(WaEvent::IncomingCall {
                                        call_id: call_id.clone(),
                                        caller_name,
                                        peer_jid,
                                        is_video: *is_video,
                                    });
                                }
                            }
                            CallAction::Terminate {
                                call_id,
                                call_creator,
                                reason,
                                duration,
                                ..
                            } => {
                                let creator = strip_device_suffix(&call_creator.to_string());
                                let from_me = jid_matches_own(&creator, &my_jids);
                                let peer_jid = if from_me {
                                    strip_device_suffix(&call.from.to_string())
                                } else {
                                    creator
                                };
                                let dur = duration.unwrap_or(0);
                                let outcome = if dur > 0
                                    || reason.as_deref() == Some("accepted_elsewhere")
                                {
                                    CallOutcome::Connected
                                } else if matches!(
                                    reason.as_deref(),
                                    Some("rejected_elsewhere") | Some("reject")
                                ) {
                                    CallOutcome::Rejected
                                } else if from_me {
                                    CallOutcome::Cancelled
                                } else {
                                    CallOutcome::Missed
                                };
                                if let Ok(store) = storage.lock() {
                                    let _ = store.upsert_call_log(
                                        call_id, &peer_jid, false, false, from_me, outcome, ts, dur,
                                    );
                                }
                                let _ = evt.send(WaEvent::CallsUpdated);
                            }
                            _ => {}
                        }
                    }
                    Event::MissedCall(missed) => {
                        let peer_jid = strip_device_suffix(&missed.from.to_string());
                        if let Ok(store) = storage.lock() {
                            let _ = store.upsert_call_log(
                                &missed.call_id,
                                &peer_jid,
                                false,
                                false,
                                false,
                                CallOutcome::Missed,
                                missed.timestamp.as_secs(),
                                0,
                            );
                        }
                        let _ = evt.send(WaEvent::CallsUpdated);
                    }
                    Event::CallEndedElsewhere(ended) => {
                        let peer_jid = strip_device_suffix(&ended.from.to_string());
                        let outcome = match ended.outcome {
                            ElsewhereOutcome::Accepted => CallOutcome::Connected,
                            ElsewhereOutcome::Rejected => CallOutcome::Rejected,
                            _ => CallOutcome::Unavailable,
                        };
                        if let Ok(store) = storage.lock() {
                            let _ = store.upsert_call_log(
                                &ended.call_id,
                                &peer_jid,
                                false,
                                false,
                                false,
                                outcome,
                                ended.timestamp.as_secs(),
                                0,
                            );
                        }
                        let _ = evt.send(WaEvent::CallsUpdated);
                    }
                    Event::ClientOutdated(_) => {
                        tracing::warn!("Cliente WhatsApp desatualizado");
                        let _ = evt.send(WaEvent::Error(
                            "Versão do cliente WhatsApp desatualizada.".to_string(),
                        ));
                    }
                    _ => {}
                }
            }
        })
        .build()
        .await;

    match bot_res {
        Ok(bot) => {
            tracing::info!("Cliente WhatsApp construído; iniciando conexão...");
            if let Ok(mut guard) = active_client.lock() {
                *guard = Some(bot.client());
            }
            if let Ok(mut pguard) = pairing_client.lock() {
                *pguard = Some(bot.client());
            }
            Some(bot.spawn())
        }
        Err(e) => {
            tracing::error!("Falha ao inicializar cliente WhatsApp: {e}");
            let _ = evt_tx.send(WaEvent::Error(format!(
                "Falha ao inicializar cliente WhatsApp: {e}"
            )));
            let _ = evt_tx.send(WaEvent::StatusChanged(ConnectionStatus::Disconnected(
                e.to_string(),
            )));
            None
        }
    }
}
