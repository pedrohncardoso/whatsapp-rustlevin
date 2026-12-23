use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use tokio::sync::{Notify, Semaphore, mpsc};
use tokio::task::JoinSet;
use whatsapp_rust::http::HttpRequest;
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::stanza::groups::GroupNotificationAction;
use whatsapp_rust::wacore::types::presence::ReceiptType;
use whatsapp_rust::wacore_binary::JidExt;
use whatsapp_rust::waproto::protobuf::{Message as ProtoMessage, MessageField};
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{
    AppStateResyncMode, EventDelivery, GroupOverviewResult, MessageId, MessageRef,
    ProfilePictureLookup, ProfilePictureRequest, ProfilePictureTarget, ProfilePictureType,
    RevokeType, WAPatchName,
};

use crate::avatars;
use crate::models::{
    Chat, ChatMessage, ConnectionStatus, MessageReceiptStatus, ReplyTarget, WaCommand, WaEvent,
    digits_only, display_name_from_jid, is_raw_identifier, normalize_phone_to_jid,
    strip_device_suffix,
};
use crate::storage::AppStorage;

const SESSION_DB_PATH: &str = "whatsapp_session.db";
const MESSAGES_DB_PATH: &str = "zap_messages.db";
const AVATAR_FOUND_TTL_SECS: i64 = 24 * 3600;
const AVATAR_NOT_FOUND_TTL_SECS: i64 = 6 * 3600;
const GROUP_OVERVIEW_BATCH_SIZE: usize = 50;
const PIC_LOOKUP_TIMEOUT_SECS: u64 = 4;
const AVATAR_CONCURRENCY: usize = 10;
const GROUP_AVATAR_CONCURRENCY: usize = 8;
const NEWSLETTER_TIMEOUT_SECS: u64 = 5;
const REFRESH_DEBOUNCE_MS: u64 = 350;
const REFRESH_MAX_WAIT_MS: u64 = 1200;
const EVENT_QUEUE_CAPACITY: usize = 16_384;
const WA_MEDIA_HOST: &str = "https://pps.whatsapp.net";

/// Extrai texto legível de uma mensagem do WhatsApp, usando rótulos em português
/// quando o conteúdo é mídia ou formato ainda não renderizado.
fn extract_message_body(msg: &wa::Message) -> Option<String> {
    if let Some(text) = msg.text_content() {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }

    let base = msg.get_base_message();
    if let Some(img) = base.image_message.as_option() {
        return Some(match img.caption.as_deref().map(str::trim) {
            Some(c) if !c.is_empty() => format!("[Imagem] {c}"),
            _ => "[Imagem]".to_string(),
        });
    }
    if let Some(vid) = base.video_message.as_option() {
        return Some(match vid.caption.as_deref().map(str::trim) {
            Some(c) if !c.is_empty() => format!("[Vídeo] {c}"),
            _ => "[Vídeo]".to_string(),
        });
    }
    if base.audio_message.as_option().is_some() {
        return Some("[Áudio]".to_string());
    }
    if let Some(doc) = base.document_message.as_option() {
        return Some(match doc.caption.as_deref().map(str::trim) {
            Some(c) if !c.is_empty() => format!("[Documento] {c}"),
            _ => match doc.file_name.as_deref().map(str::trim) {
                Some(name) if !name.is_empty() => format!("[Documento] {name}"),
                _ => "[Documento]".to_string(),
            },
        });
    }
    if base.sticker_message.as_option().is_some()
        || base.lottie_sticker_message.as_option().is_some()
    {
        return Some("[Figurinha]".to_string());
    }
    if let Some(ptv) = base.ptv_message.as_option() {
        return Some(match ptv.caption.as_deref().map(str::trim) {
            Some(c) if !c.is_empty() => format!("[Vídeo] {c}"),
            _ => "[Vídeo]".to_string(),
        });
    }
    if base.album_message.as_option().is_some() {
        return Some("[Álbum]".to_string());
    }
    if base.location_message.as_option().is_some()
        || base.live_location_message.as_option().is_some()
    {
        return Some("[Localização]".to_string());
    }
    if base.contact_message.as_option().is_some()
        || base.contacts_array_message.as_option().is_some()
    {
        return Some("[Contato]".to_string());
    }
    if base.poll_creation_message.as_option().is_some()
        || base.poll_creation_message_v2.as_option().is_some()
        || base.poll_creation_message_v3.as_option().is_some()
    {
        return Some("[Enquete]".to_string());
    }
    if base.group_invite_message.as_option().is_some() {
        return Some("[Convite de grupo]".to_string());
    }
    if let Some(evt) = base.event_message.as_option() {
        return Some(match evt.name.as_deref().map(str::trim) {
            Some(name) if !name.is_empty() => format!("[Evento] {name}"),
            _ => "[Evento]".to_string(),
        });
    }
    if let Some(buttons) = base.buttons_message.as_option() {
        return Some(match buttons.content_text.as_deref().map(str::trim) {
            Some(t) if !t.is_empty() => t.to_string(),
            _ => "[Mensagem interativa]".to_string(),
        });
    }
    if let Some(list) = base.list_message.as_option() {
        return Some(match list.description.as_deref().map(str::trim) {
            Some(t) if !t.is_empty() => t.to_string(),
            _ => match list.title.as_deref().map(str::trim) {
                Some(t) if !t.is_empty() => t.to_string(),
                _ => "[Lista]".to_string(),
            },
        });
    }
    if base.interactive_message.as_option().is_some()
        || base.template_message.as_option().is_some()
    {
        return Some("[Mensagem interativa]".to_string());
    }
    if let Some(proto) = base.protocol_message.as_option()
        && let Some(edited) = proto.edited_message.as_option()
    {
        return extract_message_body(edited);
    }
    None
}

fn extract_quote_info(msg: &wa::Message) -> (Option<String>, Option<String>, Option<String>) {
    let Some(ctx) = msg.context_info() else {
        return (None, None, None);
    };
    let quoted_body = ctx
        .quoted_message
        .as_option()
        .and_then(extract_message_body);
    if quoted_body.is_none() {
        return (None, None, None);
    }
    (
        ctx.stanza_id.clone(),
        ctx.participant.clone(),
        quoted_body,
    )
}

fn extract_mentioned_jids(msg: &wa::Message) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(ctx) = msg.context_info() {
        for j in &ctx.mentioned_jid {
            if !j.is_empty() && !out.contains(j) {
                out.push(j.clone());
            }
        }
        if let Some(q) = ctx.quoted_message.as_option()
            && let Some(qctx) = q.context_info()
        {
            for j in &qctx.mentioned_jid {
                if !j.is_empty() && !out.contains(j) {
                    out.push(j.clone());
                }
            }
        }
    }
    out
}

fn extract_revoke_target_id(msg: &wa::Message) -> Option<String> {
    let base = msg.get_base_message();
    let proto = base.protocol_message.as_option()?;
    if proto.r#type == Some(wa::message::protocol_message::Type::REVOKE) {
        return proto
            .key
            .as_option()
            .and_then(|k| k.id.clone())
            .filter(|id| !id.is_empty());
    }
    None
}

fn build_reply_proto(text: &str, reply: &ReplyTarget) -> wa::Message {
    let mut quoted = wa::Message::default();
    quoted.conversation = Some(reply.body.clone());

    let mut ctx = wa::ContextInfo::default();
    ctx.stanza_id = Some(reply.message_id.clone());
    if !reply.from_me && !reply.sender_jid.is_empty() && reply.sender_jid != "me" {
        ctx.participant = Some(reply.sender_jid.clone());
    }
    ctx.quoted_message = MessageField::some(quoted);

    let mut ext = wa::message::ExtendedTextMessage::default();
    ext.text = Some(text.to_string());
    ext.context_info = MessageField::some(ctx);

    let mut msg_proto = wa::Message::default();
    msg_proto.extended_text_message = MessageField::some(ext);
    msg_proto
}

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
        None => match AppStorage::open(MESSAGES_DB_PATH) {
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
    let sync_in_flight = Arc::new(AtomicBool::new(false));
    let mut current_bot = start_bot(
        storage.clone(),
        evt_tx.clone(),
        active_client.clone(),
        sync_in_flight.clone(),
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

                let send_res = if let Some(ref reply) = reply_to {
                    let proto = build_reply_proto(&text, reply);
                    client.send_message(jid, proto).await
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
                            quoted_id: reply_to.as_ref().map(|r| r.message_id.clone()),
                            quoted_sender: reply_to.as_ref().map(|r| r.sender_name.clone()),
                            quoted_body: reply_to.as_ref().map(|r| r.body.clone()),
                            media: None,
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
                        .unwrap_or_else(|| wa::Message::text(&orig_msg.body));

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
                                let raw_bytes = sent.message.try_encode_to_vec().ok();
                                let fwd_msg = ChatMessage {
                                    id: sent.message_id.to_string(),
                                    chat_jid: target_str.clone(),
                                    sender: "me".to_string(),
                                    sender_name: "Você".to_string(),
                                    body: orig_msg.body.clone(),
                                    timestamp,
                                    from_me: true,
                                    status: MessageReceiptStatus::Sent,
                                    is_forwarded: true,
                                    is_deleted: false,
                                    quoted_id: None,
                                    quoted_sender: None,
                                    quoted_body: None,
                                    media: None,
                                };
                                if let Ok(store) = storage.lock() {
                                    let _ = store.insert_message_with_proto(
                                        &fwd_msg,
                                        raw_bytes.as_deref(),
                                    );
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
                    let evt_grp = evt_tx.clone();
                    tokio::spawn(async move {
                        fetch_group_participant_avatars(client, storage_grp, evt_grp, chat_jid)
                            .await;
                    });
                }
            }
            WaCommand::FetchContactProfile { jid, common_gid } => {
                if let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) {
                    let storage_p = storage.clone();
                    let evt_p = evt_tx.clone();
                    tokio::spawn(async move {
                        fetch_contact_profile_task(client, storage_p, evt_p, jid, common_gid).await;
                    });
                }
            }
            WaCommand::FetchGroupInfo { group_jid } => {
                if let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) {
                    let storage_g = storage.clone();
                    let evt_g = evt_tx.clone();
                    tokio::spawn(async move {
                        fetch_group_info_task(client, storage_g, evt_g, group_jid).await;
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
            WaCommand::DownloadMedia { .. }
            | WaCommand::RequestOldMediaFromPhone { .. }
            | WaCommand::FetchOlderHistory { .. }
            | WaCommand::SendImage { .. }
            | WaCommand::SendVideo { .. }
            | WaCommand::SendSticker { .. } => {}
            WaCommand::Reconnect => {
                if let Some(handle) = current_bot.take() {
                    let _ = handle.shutdown().await;
                }
                if let Ok(mut guard) = active_client.lock() {
                    *guard = None;
                }
                current_bot = start_bot(
                    storage.clone(),
                    evt_tx.clone(),
                    active_client.clone(),
                    sync_in_flight.clone(),
                )
                .await;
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
                if let Ok(store) = storage.lock() {
                    let _ = store.clear_all();
                }
                avatars::clear_avatar_cache();
                let _ = std::fs::remove_file(SESSION_DB_PATH);
                let _ = std::fs::remove_file(format!("{SESSION_DB_PATH}-wal"));
                let _ = std::fs::remove_file(format!("{SESSION_DB_PATH}-shm"));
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
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    active_client: Arc<Mutex<Option<Arc<Client>>>>,
    sync_in_flight: Arc<AtomicBool>,
) -> Option<BotHandle> {
    let _ = evt_tx.send(WaEvent::StatusChanged(ConnectionStatus::Connecting));
    tracing::info!("Abrindo banco de sessão do WhatsApp: {SESSION_DB_PATH}");

    let backend = match SqliteStore::open(SESSION_DB_PATH).await {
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
    let storage_conn = storage.clone();
    let sync_flag_conn = sync_in_flight.clone();
    let evt_logout = evt_tx.clone();
    let client_logout = active_client.clone();
    let evt_events = evt_tx.clone();
    let storage_events = storage.clone();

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
            let storage = storage_conn.clone();
            let sync_flag = sync_flag_conn.clone();
            let refresh_notify = refresh_notify_conn.clone();
            async move {
                tracing::info!("WhatsApp conectado com sucesso");
                if let Ok(mut guard) = slot.lock() {
                    *guard = Some(client.clone());
                }
                let _ = evt.send(WaEvent::StatusChanged(ConnectionStatus::Connected));

                if sync_flag
                    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
                {
                    tokio::spawn(async move {
                        sync_metadata_and_avatars(client, storage, evt, refresh_notify).await;
                        sync_flag.store(false, Ordering::SeqCst);
                    });
                }
            }
        })
        .on_logged_out(move |_info| {
            let evt = evt_logout.clone();
            let slot = client_logout.clone();
            async move {
                if let Ok(mut guard) = slot.lock() {
                    *guard = None;
                }
                let _ = evt.send(WaEvent::StatusChanged(ConnectionStatus::LoggedOut));
            }
        })
        .on_event(move |event, client| {
            let evt = evt_events.clone();
            let storage = storage_events.clone();
            let refresh_notify = refresh_notify_events.clone();
            let contact_count = contact_count_events.clone();
            async move {
                match &*event {
                    Event::Messages(batch) => {
                        let mut ui_events = Vec::new();
                        let mut any_saved = false;
                        let mut lids_to_resolve: Vec<String> = Vec::new();

                        if let Ok(store) = storage.lock() {
                            let _ = store.run_in_transaction(|s| {
                                for inbound in batch.iter() {
                                    let info = &inbound.info;
                                    let chat_jid = info.source.chat.to_string();
                                    let from_me = info.source.is_from_me;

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

                                    let msg = ChatMessage {
                                        id: info.id.to_string(),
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
                                        quoted_id,
                                        quoted_sender,
                                        quoted_body,
                                        media: None,
                                    };

                                    let _ = s.insert_message_with_proto(&msg, raw_bytes.as_deref());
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
                                        Some(&entry.phone_number.to_string()),
                                        Some(&entry.lid.to_string()),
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
                            let mut synced_messages: Vec<(ChatMessage, Option<Vec<u8>>)> =
                                Vec::new();
                            let mut synced_receipts: Vec<(String, String, String, MessageReceiptStatus, i64)> =
                                Vec::new();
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
                                if chat_jid.is_empty() || chat_jid == "status@broadcast" {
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
                                    let Some(body) = extract_message_body(proto_msg) else {
                                        continue;
                                    };
                                    let Some(id) = key.id.as_ref().filter(|s| !s.is_empty())
                                    else {
                                        continue;
                                    };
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
                                            quoted_id,
                                            quoted_sender,
                                            quoted_body,
                                            media: None,
                                        },
                                        raw_bytes,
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
                                });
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
                                    for (msg, raw) in &synced_messages {
                                        let _ = s.insert_message_with_proto(msg, raw.as_deref());
                                    }
                                    for (cjid, mid, rjid, st, rts) in &synced_receipts {
                                        let _ = s.record_message_receipt(cjid, mid, rjid, *st, *rts);
                                    }
                                    Ok(())
                                });
                            }

                            if !synced_chats.is_empty()
                                || !synced_messages.is_empty()
                                || !synced_contacts.is_empty()
                            {
                                refresh_notify.notify_one();
                            }
                            if !synced_chats.is_empty() || !synced_messages.is_empty() {
                                let _ = evt.send(WaEvent::HistorySynced);
                            }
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

fn spawn_refresh_debouncer(
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    refresh_notify: Arc<Notify>,
    contact_update_count: Arc<AtomicUsize>,
) {
    tokio::spawn(async move {
        let mut last_logged_contacts = 0usize;
        loop {
            refresh_notify.notified().await;
            let first = Instant::now();
            let max_deadline = first + Duration::from_millis(REFRESH_MAX_WAIT_MS);
            loop {
                let remaining = max_deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let wait = remaining.min(Duration::from_millis(REFRESH_DEBOUNCE_MS));
                match tokio::time::timeout(wait, refresh_notify.notified()).await {
                    Ok(()) => continue,
                    Err(_) => break,
                }
            }

            let mut renamed = 0usize;
            let mut previews = 0usize;
            if let Ok(store) = storage.lock() {
                renamed = store.resolve_and_refresh_all_chat_names().unwrap_or(0);
                previews = store.backfill_missing_previews().unwrap_or(0);
            }
            let total_contacts = contact_update_count.load(Ordering::Relaxed);
            if total_contacts != last_logged_contacts {
                tracing::info!(
                    "Contatos atualizados via AppState (total recebido: {total_contacts}, nomes atualizados: {renamed})"
                );
                last_logged_contacts = total_contacts;
            } else if renamed > 0 || previews > 0 {
                tracing::info!(
                    "Metadados atualizados: {renamed} nomes resolvidos, {previews} previews preenchidos"
                );
            }
            let _ = evt_tx.send(WaEvent::ChatsRefreshed);
        }
    });
}

async fn sync_metadata_and_avatars(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    refresh_notify: Arc<Notify>,
) {
    // Fase A: backfill local imediato usando mensagens já salvas
    if let Ok(store) = storage.lock() {
        let _ = store.backfill_push_names_from_messages();
        let _ = store.backfill_missing_previews();
        let _ = store.resolve_and_refresh_all_chat_names();
        let _ = store.repair_and_backfill_receipt_statuses();
    }
    let _ = evt_tx.send(WaEvent::ChatsRefreshed);

    // Fase B: nomes reais dos grupos participantes (+ fallback fetch_overviews/fetch_metadata)
    match client.groups().list_participating().await {
        Ok(groups) => {
            let mut updated = 0usize;
            if let Ok(store) = storage.lock() {
                let _ = store.run_in_transaction(|s| {
                    for g in &groups {
                        let gid = g.id.to_string();
                        if let Some(count) = g.participant_count
                            && count > 0
                        {
                            let _ = s.upsert_group_participant_count(&gid, count as usize);
                        }
                        if let Some(subject) = g
                            .subject
                            .as_deref()
                            .map(str::trim)
                            .filter(|name| !name.is_empty())
                        {
                            let _ =
                                s.upsert_contact(&gid, Some(subject), None, None, None, None);
                            if s.update_chat_name_if_better(&gid, subject, true)
                                .unwrap_or(false)
                            {
                                updated += 1;
                            }
                        }
                    }
                    Ok(())
                });
                let reconciled = store.reconcile_group_message_statuses().unwrap_or(0);
                if reconciled > 0 {
                    tracing::info!("Status de {reconciled} mensagens de grupo reconciliados");
                }
            }
            tracing::info!(
                "Grupos sincronizados: {} encontrados, {} nomes atualizados",
                groups.len(),
                updated
            );
            refresh_notify.notify_one();
        }
        Err(e) => {
            tracing::warn!("Falha ao listar grupos participantes: {e}");
        }
    }

    // Fallback para grupos ainda sem nome real no banco local
    let unnamed_groups: Vec<Jid> = storage
        .lock()
        .ok()
        .and_then(|s| s.load_chats().ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|c| c.is_group && is_raw_identifier(&c.name, &c.jid))
        .filter_map(|c| c.jid.parse::<Jid>().ok())
        .collect();

    if !unnamed_groups.is_empty() {
        let mut fallback_updated = 0usize;
        for chunk in unnamed_groups.chunks(GROUP_OVERVIEW_BATCH_SIZE) {
            match client.groups().fetch_overviews(chunk).await {
                Ok(results) => {
                    let mut truncated = Vec::new();
                    if let Ok(store) = storage.lock() {
                        let _ = store.run_in_transaction(|s| {
                            for res in results {
                                match res {
                                    GroupOverviewResult::Found(overview) => {
                                        let gid = overview.id.to_string();
                                        if let Some(count) = overview.participant_count
                                            && count > 0
                                        {
                                            let _ = s.upsert_group_participant_count(
                                                &gid,
                                                count as usize,
                                            );
                                        }
                                        if let Some(subject) = overview
                                            .subject
                                            .as_deref()
                                            .map(str::trim)
                                            .filter(|name| !name.is_empty())
                                        {
                                            let _ = s.upsert_contact(
                                                &gid,
                                                Some(subject),
                                                None,
                                                None,
                                                None,
                                                None,
                                            );
                                            if s.update_chat_name_if_better(&gid, subject, true)
                                                .unwrap_or(false)
                                            {
                                                fallback_updated += 1;
                                            }
                                        }
                                    }
                                    GroupOverviewResult::Truncated { id, .. } => {
                                        truncated.push(id);
                                    }
                                    _ => {}
                                }
                            }
                            Ok(())
                        });
                    }
                    for gid in truncated {
                        if let Ok(meta) = client.groups().fetch_metadata(&gid).await
                            && let Some(subject) = meta
                                .subject
                                .as_deref()
                                .map(str::trim)
                                .filter(|name| !name.is_empty())
                        {
                            let gid_str = gid.to_string();
                            if let Ok(store) = storage.lock() {
                                let _ = store.upsert_contact(
                                    &gid_str,
                                    Some(subject),
                                    None,
                                    None,
                                    None,
                                    None,
                                );
                                if store
                                    .update_chat_name_if_better(&gid_str, subject, true)
                                    .unwrap_or(false)
                                {
                                    fallback_updated += 1;
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!("Falha no fallback fetch_overviews de grupos: {e}");
                }
            }
        }
        if fallback_updated > 0 {
            tracing::info!("Fallback de grupos resolveu {fallback_updated} nomes");
            refresh_notify.notify_one();
        }
    }

    // Fase B2: nomes e fotos de canais (@newsletter)
    let newsletter_jids: Vec<Jid> = storage
        .lock()
        .ok()
        .and_then(|s| s.load_chats().ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|c| c.jid.ends_with("@newsletter"))
        .filter_map(|c| c.jid.parse::<Jid>().ok())
        .collect();

    if !newsletter_jids.is_empty() {
        let mut newsletter_resolved = 0usize;
        let mut seen_newsletters = std::collections::HashSet::new();

        if let Ok(Ok(subs)) = tokio::time::timeout(
            Duration::from_secs(NEWSLETTER_TIMEOUT_SECS),
            client.newsletter().list_subscribed(),
        )
        .await
        {
            for meta in subs {
                let jid_str = meta.jid.to_string();
                let name = meta.name.trim();
                seen_newsletters.insert(jid_str.clone());
                if !name.is_empty() {
                    if let Ok(store) = storage.lock() {
                        let _ = store.upsert_contact(&jid_str, Some(name), None, None, None, None);
                        if store
                            .update_chat_name_if_better(&jid_str, name, true)
                            .unwrap_or(false)
                        {
                            newsletter_resolved += 1;
                        }
                    }
                }
                if let Some(url) = meta
                    .preview_url
                    .as_deref()
                    .or(meta.picture_url.as_deref())
                    .filter(|u| !u.is_empty())
                {
                    let needs_pic = storage
                        .lock()
                        .ok()
                        .and_then(|s| s.get_avatar_cache(&jid_str).ok().flatten())
                        .and_then(|e| e.file_path)
                        .map(|p| !Path::new(&p).exists())
                        .unwrap_or(true);
                    if needs_pic {
                        let _ = download_and_save_avatar(
                            &client, &jid_str, "nl", url, &storage, &evt_tx,
                        )
                        .await;
                    }
                }
            }
        }

        for jid in newsletter_jids {
            let jid_str = jid.to_string();
            if seen_newsletters.contains(&jid_str) {
                continue;
            }
            match tokio::time::timeout(
                Duration::from_secs(NEWSLETTER_TIMEOUT_SECS),
                client.newsletter().get_metadata(&jid),
            )
            .await
            {
                Ok(Ok(meta)) => {
                    let name = meta.name.trim();
                    if !name.is_empty() {
                        if let Ok(store) = storage.lock() {
                            let _ =
                                store.upsert_contact(&jid_str, Some(name), None, None, None, None);
                            if store
                                .update_chat_name_if_better(&jid_str, name, true)
                                .unwrap_or(false)
                            {
                                newsletter_resolved += 1;
                            }
                        }
                    }
                    if let Some(url) = meta
                        .preview_url
                        .as_deref()
                        .or(meta.picture_url.as_deref())
                        .filter(|u| !u.is_empty())
                    {
                        let _ = download_and_save_avatar(
                            &client, &jid_str, "nl", url, &storage, &evt_tx,
                        )
                        .await;
                    }
                }
                Ok(Err(e)) => {
                    tracing::warn!("Falha ao obter metadados do canal {jid_str}: {e}");
                }
                Err(_) => {
                    tracing::warn!("Timeout ao obter metadados do canal {jid_str}");
                }
            }
        }

        if newsletter_resolved > 0 {
            tracing::info!("Canais (@newsletter) resolvidos: {newsletter_resolved}");
            refresh_notify.notify_one();
        }
    }

    // Fase C: resolução LID <-> PN para TODAS conversas, remetentes de grupo e menções @<código>
    let lid_jids: Vec<String> = storage
        .lock()
        .ok()
        .and_then(|s| s.list_unresolved_lid_jids().ok())
        .unwrap_or_default();

    let mut lid_resolved = 0usize;
    let mut resolved_pairs: Vec<(String, String, String)> = Vec::new();
    for lid_str in &lid_jids {
        let Ok(lid_jid) = lid_str.parse::<Jid>() else {
            continue;
        };
        if let Ok(Some(entry)) = client.get_lid_pn_entry(&lid_jid).await {
            resolved_pairs.push((
                lid_str.clone(),
                entry.phone_number.to_string(),
                entry.lid.to_string(),
            ));
        }
    }
    if !resolved_pairs.is_empty()
        && let Ok(store) = storage.lock()
    {
        let _ = store.run_in_transaction(|s| {
            for (lid_str, pn, lid) in &resolved_pairs {
                let _ = s.upsert_contact(lid_str, None, None, None, Some(pn), Some(lid));
                let _ = s.update_chat_phone(lid_str, pn);
                lid_resolved += 1;
            }
            Ok(())
        });
    }
    if lid_resolved > 0 {
        tracing::info!(
            "LID->PN resolvidos localmente: {lid_resolved} (de {} pendentes)",
            lid_jids.len()
        );
        refresh_notify.notify_one();
    }

    // Inicia download paralelo de fotos (chats + participantes recentes de grupos)
    // sem bloquear na ressincronização de AppState.
    let pic_client = client.clone();
    let pic_storage = storage.clone();
    let pic_evt = evt_tx.clone();
    let pics_task = tokio::spawn(async move {
        sync_profile_pictures(pic_client, pic_storage, pic_evt).await;
    });

    // Fase D: ressincronização individual de cada coleção do AppState para que um
    // MAC mismatch em RegularHigh (muito grande) não impeça CriticalUnblockLow / RegularLow.
    let saved_count = storage
        .lock()
        .ok()
        .map(|s| s.saved_contact_count())
        .unwrap_or(0);
    let contacts_done = storage
        .lock()
        .ok()
        .and_then(|s| s.get_meta("contacts_resynced_v2").ok().flatten())
        .as_deref()
        == Some("1")
        && saved_count >= 5;
    let flags_done = storage
        .lock()
        .ok()
        .and_then(|s| s.get_meta("chat_flags_resynced_v2").ok().flatten())
        .as_deref()
        == Some("1");

    if !contacts_done {
        tracing::info!("Sincronizando AppState (contatos): CriticalUnblockLow");
        match client
            .resync_app_state([WAPatchName::CriticalUnblockLow], AppStateResyncMode::Snapshot)
            .await
        {
            Ok(report) if report.all_synced() => {
                if let Ok(store) = storage.lock() {
                    let _ = store.set_meta("contacts_resynced_v2", "1");
                }
                tracing::info!("AppState CriticalUnblockLow sincronizado");
                refresh_notify.notify_one();
            }
            Ok(report) => {
                tracing::warn!(
                    "AppState CriticalUnblockLow incompleto (fatal={:?}, retryable={:?})",
                    report.fatal,
                    report.retryable
                );
            }
            Err(e) => {
                tracing::warn!("Falha ao ressincronizar CriticalUnblockLow: {e}");
            }
        }
    }

    if !flags_done {
        tracing::info!("Sincronizando AppState (flags): RegularLow");
        match client
            .resync_app_state([WAPatchName::RegularLow], AppStateResyncMode::Snapshot)
            .await
        {
            Ok(report) if report.all_synced() => {
                if let Ok(store) = storage.lock() {
                    let _ = store.set_meta("chat_flags_resynced_v2", "1");
                }
                tracing::info!("AppState RegularLow sincronizado");
                refresh_notify.notify_one();
            }
            Ok(report) => {
                tracing::warn!(
                    "AppState RegularLow incompleto (fatal={:?}, retryable={:?})",
                    report.fatal,
                    report.retryable
                );
            }
            Err(e) => {
                tracing::warn!("Falha ao ressincronizar RegularLow: {e}");
            }
        }

        tracing::info!("Sincronizando AppState (incremental): RegularHigh");
        match client
            .resync_app_state([WAPatchName::RegularHigh], AppStateResyncMode::Incremental)
            .await
        {
            Ok(report) if report.all_synced() => {
                tracing::info!("AppState RegularHigh sincronizado (incremental)");
                refresh_notify.notify_one();
            }
            Ok(report) => {
                tracing::warn!(
                    "AppState RegularHigh incompleto (fatal={:?}, retryable={:?})",
                    report.fatal,
                    report.retryable
                );
            }
            Err(e) => {
                tracing::warn!("Falha ao ressincronizar RegularHigh (incremental): {e}");
            }
        }
    }

    // Fase E: fallback de nomes/PN via usync `get_user_info` para contatos e remetentes @lid sem nome
    let mut unresolved_jids: Vec<(String, Jid)> = storage
        .lock()
        .ok()
        .and_then(|s| s.load_chats().ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|c| !c.is_group && is_raw_identifier(&c.name, &c.jid))
        .filter_map(|c| c.jid.parse::<Jid>().ok().map(|j| (c.jid, j)))
        .take(30)
        .collect();

    if let Ok(store) = storage.lock()
        && let Ok(extra_lids) = store.list_unresolved_lid_jids()
    {
        for lid_str in extra_lids.into_iter().take(40) {
            if !unresolved_jids.iter().any(|(s, _)| s == &lid_str)
                && let Ok(j) = lid_str.parse::<Jid>()
            {
                unresolved_jids.push((lid_str, j));
            }
        }
    }

    let unresolved_contacts = unresolved_jids;

    if !unresolved_contacts.is_empty() {
        let jids: Vec<Jid> = unresolved_contacts.iter().map(|(_, j)| j.clone()).collect();
        match client.contacts().get_user_info(&jids).await {
            Ok(infos) => {
                let mut updated = 0usize;
                if let Ok(store) = storage.lock() {
                    let _ = store.run_in_transaction(|s| {
                        for (orig_jid, info) in infos {
                            let orig_str = orig_jid.to_string();
                            let verified = info
                                .verified_name
                                .as_ref()
                                .and_then(|v| v.name.as_deref())
                                .map(str::trim)
                                .filter(|name| !name.is_empty());
                            let pn = info
                                .pn_jid
                                .as_ref()
                                .map(|j| digits_only(&j.to_string()))
                                .filter(|d| !d.is_empty());
                            let lid = info
                                .lid
                                .as_ref()
                                .map(|j| digits_only(&j.to_string()))
                                .filter(|d| !d.is_empty());
                            if verified.is_some() || pn.is_some() || lid.is_some() {
                                let _ = s.upsert_contact(
                                    &orig_str,
                                    verified,
                                    None,
                                    None,
                                    pn.as_deref(),
                                    lid.as_deref(),
                                );
                                if let Some(ref p) = pn {
                                    let _ = s.update_chat_phone(&orig_str, p);
                                }
                                updated += 1;
                            }
                        }
                        Ok(())
                    });
                }
                if updated > 0 {
                    tracing::info!("usync get_user_info atualizou {updated} contatos");
                    refresh_notify.notify_one();
                }
            }
            Err(e) => {
                tracing::warn!("Falha ao consultar get_user_info: {e}");
            }
        }
    }

    let _ = pics_task.await;
}

struct AvatarTargetItem {
    jid: String,
    phone_number: Option<String>,
    is_group: bool,
    common_gid: Option<String>,
}

async fn sync_profile_pictures(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
) {
    let (chats, group_senders) = storage
        .lock()
        .ok()
        .map(|s| {
            (
                s.load_chats().unwrap_or_default(),
                s.list_recent_group_senders(15, 25).unwrap_or_default(),
            )
        })
        .unwrap_or_default();
    let now = Utc::now().timestamp();

    let mut seen: HashSet<String> = HashSet::new();
    let mut queue: Vec<AvatarTargetItem> = Vec::new();

    // Prioridade 1: conversas (já ordenadas por fixadas + mais recentes)
    for chat in chats {
        if chat.jid.ends_with("@newsletter")
            || chat.jid.ends_with("@broadcast")
            || chat.jid == "status@broadcast"
        {
            continue;
        }
        if !seen.insert(chat.jid.clone()) {
            continue;
        }
        if is_avatar_cache_fresh(&storage, &chat.jid, now) {
            continue;
        }
        queue.push(AvatarTargetItem {
            jid: chat.jid,
            phone_number: chat.phone_number,
            is_group: chat.is_group,
            common_gid: None,
        });
    }

    // Prioridade 2: participantes recentes de grupos (mesmo quem não está na agenda!)
    for (group_jid, sender_jid) in group_senders {
        if sender_jid == "me"
            || sender_jid.ends_with("@g.us")
            || sender_jid.ends_with("@newsletter")
            || sender_jid.ends_with("@broadcast")
        {
            continue;
        }
        if !seen.insert(sender_jid.clone()) {
            continue;
        }
        if is_avatar_cache_fresh(&storage, &sender_jid, now) {
            continue;
        }
        queue.push(AvatarTargetItem {
            jid: sender_jid,
            phone_number: None,
            is_group: false,
            common_gid: Some(group_jid),
        });
    }

    let total_queue = queue.len();
    tracing::info!(
        "Iniciando sincronização paralela de avatares ({AVATAR_CONCURRENCY}x) para {total_queue} alvos"
    );

    let sem = Arc::new(Semaphore::new(AVATAR_CONCURRENCY));
    let rate_limited = Arc::new(AtomicBool::new(false));
    let downloaded = Arc::new(AtomicUsize::new(0));
    let unchanged = Arc::new(AtomicUsize::new(0));
    let not_found = Arc::new(AtomicUsize::new(0));
    let failed = Arc::new(AtomicUsize::new(0));

    let mut set = JoinSet::new();
    for item in queue {
        let client = client.clone();
        let storage = storage.clone();
        let evt_tx = evt_tx.clone();
        let sem = sem.clone();
        let rate_limited = rate_limited.clone();
        let downloaded = downloaded.clone();
        let unchanged = unchanged.clone();
        let not_found = not_found.clone();
        let failed = failed.clone();

        set.spawn(async move {
            let Ok(_permit) = sem.acquire_owned().await else {
                return;
            };
            if rate_limited.load(Ordering::Relaxed) {
                return;
            }
            match lookup_and_download_avatar(&client, &storage, &evt_tx, item).await {
                AvatarFetchOutcome::Downloaded => {
                    downloaded.fetch_add(1, Ordering::Relaxed);
                }
                AvatarFetchOutcome::Unchanged => {
                    unchanged.fetch_add(1, Ordering::Relaxed);
                }
                AvatarFetchOutcome::NotFound => {
                    not_found.fetch_add(1, Ordering::Relaxed);
                }
                AvatarFetchOutcome::RateLimited => {
                    rate_limited.store(true, Ordering::Relaxed);
                    failed.fetch_add(1, Ordering::Relaxed);
                }
                AvatarFetchOutcome::Failed => {
                    failed.fetch_add(1, Ordering::Relaxed);
                }
            }
        });
    }

    while set.join_next().await.is_some() {}

    tracing::info!(
        "Avatares sincronizados: {} baixados, {} sem mudança, {} sem foto/privado, {} falhas",
        downloaded.load(Ordering::Relaxed),
        unchanged.load(Ordering::Relaxed),
        not_found.load(Ordering::Relaxed),
        failed.load(Ordering::Relaxed),
    );
}

async fn fetch_group_participant_avatars(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    group_jid_str: String,
) {
    let senders: Vec<String> = storage
        .lock()
        .ok()
        .and_then(|s| s.list_senders_for_group(&group_jid_str, 30).ok())
        .unwrap_or_default();

    if senders.is_empty() {
        return;
    }

    // Primeiro resolve LID->PN dos remetentes do grupo (instantâneo via cache local)
    let mut resolved = Vec::new();
    for sender in &senders {
        if sender.ends_with("@lid")
            && let Ok(lid_jid) = sender.parse::<Jid>()
            && let Ok(Some(entry)) = client.get_lid_pn_entry(&lid_jid).await
        {
            resolved.push((
                sender.clone(),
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
                let _ = s.upsert_contact(lid_str, None, None, None, Some(pn), Some(lid));
            }
            Ok(())
        });
        let _ = evt_tx.send(WaEvent::ChatsRefreshed);
    }

    let now = Utc::now().timestamp();
    let mut pending = Vec::new();
    for sender in senders {
        if is_avatar_cache_fresh(&storage, &sender, now) {
            continue;
        }
        pending.push(AvatarTargetItem {
            jid: sender,
            phone_number: None,
            is_group: false,
            common_gid: Some(group_jid_str.clone()),
        });
    }

    if pending.is_empty() {
        return;
    }

    let sem = Arc::new(Semaphore::new(GROUP_AVATAR_CONCURRENCY));
    let rate_limited = Arc::new(AtomicBool::new(false));
    let mut set = JoinSet::new();

    for item in pending {
        let client = client.clone();
        let storage = storage.clone();
        let evt_tx = evt_tx.clone();
        let sem = sem.clone();
        let rate_limited = rate_limited.clone();

        set.spawn(async move {
            let Ok(_permit) = sem.acquire_owned().await else {
                return;
            };
            if rate_limited.load(Ordering::Relaxed) {
                return;
            }
            if matches!(
                lookup_and_download_avatar(&client, &storage, &evt_tx, item).await,
                AvatarFetchOutcome::RateLimited
            ) {
                rate_limited.store(true, Ordering::Relaxed);
            }
        });
    }

    while set.join_next().await.is_some() {}
}

enum AvatarFetchOutcome {
    Downloaded,
    Unchanged,
    NotFound,
    RateLimited,
    Failed,
}

fn is_avatar_cache_fresh(storage: &Arc<Mutex<AppStorage>>, jid: &str, now: i64) -> bool {
    let cache = storage
        .lock()
        .ok()
        .and_then(|s| s.get_avatar_cache(jid).ok().flatten());
    let Some(entry) = cache else {
        return false;
    };
    let file_exists = entry
        .file_path
        .as_deref()
        .map(|p| Path::new(p).exists())
        .unwrap_or(false);
    if file_exists && (now - entry.checked_at) < AVATAR_FOUND_TTL_SECS {
        return true;
    }
    if entry.not_found && (now - entry.checked_at) < AVATAR_NOT_FOUND_TTL_SECS {
        return true;
    }
    false
}

async fn lookup_and_download_avatar(
    client: &Arc<Client>,
    storage: &Arc<Mutex<AppStorage>>,
    evt_tx: &mpsc::UnboundedSender<WaEvent>,
    item: AvatarTargetItem,
) -> AvatarFetchOutcome {
    let Ok(parsed_jid) = item.jid.parse::<Jid>() else {
        return AvatarFetchOutcome::Failed;
    };
    let target_jid = parsed_jid.to_non_ad();

    let existing_id = storage.lock().ok().and_then(|s| {
        let entry = s.get_avatar_cache(&item.jid).ok().flatten()?;
        let exists = entry
            .file_path
            .as_deref()
            .map(|p| Path::new(p).exists())
            .unwrap_or(false);
        if exists { entry.picture_id } else { None }
    });

    let common_gid_parsed = item.common_gid.as_deref().and_then(|g| g.parse::<Jid>().ok());
    let timeout_dur = Duration::from_secs(PIC_LOOKUP_TIMEOUT_SECS);
    let target = if item.is_group {
        ProfilePictureTarget::Group(&target_jid)
    } else {
        ProfilePictureTarget::Contact(&target_jid)
    };
    let req = ProfilePictureRequest::new(target, ProfilePictureType::Preview)
        .existing_id(existing_id.as_deref())
        .common_gid(common_gid_parsed.as_ref())
        .timeout(Some(timeout_dur));

    let mut result = match tokio::time::timeout(
        timeout_dur + Duration::from_secs(1),
        client.pictures().lookup(req),
    )
    .await
    {
        Ok(r) => Some(r),
        Err(_) => {
            tracing::warn!("Timeout ao consultar foto de {}", item.jid);
            None
        }
    };

    if matches!(
        result,
        Some(Ok(
            ProfilePictureLookup::NotFound | ProfilePictureLookup::NotAuthorized
        ))
    ) {
        if item.is_group {
            let comm_req = ProfilePictureRequest::new(
                ProfilePictureTarget::Community(&target_jid),
                ProfilePictureType::Preview,
            )
            .existing_id(existing_id.as_deref())
            .timeout(Some(timeout_dur));
            if let Ok(r) = tokio::time::timeout(
                timeout_dur + Duration::from_secs(1),
                client.pictures().lookup(comm_req),
            )
            .await
            {
                result = Some(r);
            }
        } else if item.jid.ends_with("@lid") {
            let mut pn_opt = item.phone_number.clone();
            if pn_opt.is_none()
                && let Ok(Some(entry)) = client.get_lid_pn_entry(&target_jid).await
            {
                pn_opt = Some(entry.phone_number.to_string());
            }
            if let Some(ref pn) = pn_opt {
                let pn_jid = Jid::pn(pn.as_str());
                let retry_req = ProfilePictureRequest::new(
                    ProfilePictureTarget::Contact(&pn_jid),
                    ProfilePictureType::Preview,
                )
                .existing_id(existing_id.as_deref())
                .common_gid(common_gid_parsed.as_ref())
                .timeout(Some(timeout_dur));
                if let Ok(r) = tokio::time::timeout(
                    timeout_dur + Duration::from_secs(1),
                    client.pictures().lookup(retry_req),
                )
                .await
                {
                    result = Some(r);
                }
            }
        }
    }

    let checked_at = Utc::now().timestamp();
    match result {
        Some(Ok(ProfilePictureLookup::Found(pic))) => {
            if download_and_save_avatar(client, &item.jid, &pic.id, &pic.url, storage, evt_tx).await
            {
                AvatarFetchOutcome::Downloaded
            } else {
                AvatarFetchOutcome::Failed
            }
        }
        Some(Ok(ProfilePictureLookup::Unchanged)) => {
            if let Ok(store) = storage.lock() {
                let _ = store.touch_avatar_checked(&item.jid, checked_at);
            }
            AvatarFetchOutcome::Unchanged
        }
        Some(Ok(ProfilePictureLookup::NotFound | ProfilePictureLookup::NotAuthorized)) => {
            if let Ok(store) = storage.lock() {
                let _ = store.set_avatar_not_found(&item.jid, checked_at);
            }
            AvatarFetchOutcome::NotFound
        }
        Some(Ok(_)) => AvatarFetchOutcome::Failed,
        Some(Err(err)) => {
            let err_str = err.to_string();
            tracing::warn!("Falha ao consultar foto de {}: {err_str}", item.jid);
            if err_str.contains("429") || err_str.to_lowercase().contains("rate") {
                AvatarFetchOutcome::RateLimited
            } else {
                AvatarFetchOutcome::Failed
            }
        }
        None => AvatarFetchOutcome::Failed,
    }
}

async fn download_and_save_avatar(
    client: &Client,
    jid: &str,
    pic_id: &str,
    url: &str,
    storage: &Arc<Mutex<AppStorage>>,
    evt_tx: &mpsc::UnboundedSender<WaEvent>,
) -> bool {
    let full_url = if url.starts_with('/') {
        format!("{WA_MEDIA_HOST}{url}")
    } else {
        url.to_string()
    };

    let resp = match client
        .http_client()
        .execute(HttpRequest::get(&full_url))
        .await
    {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("Falha ao baixar avatar de {jid}: {e}");
            return false;
        }
    };

    if resp.status_code != 200 || resp.body.is_empty() {
        tracing::warn!(
            "Download de avatar de {jid} retornou status={} bytes={} url={full_url}",
            resp.status_code,
            resp.body.len()
        );
        return false;
    }

    let jid_owned = jid.to_string();
    let pic_id_owned = pic_id.to_string();
    let body = resp.body;

    let saved_path = tokio::task::spawn_blocking(move || {
        avatars::save_circular_avatar(&jid_owned, &pic_id_owned, &body)
    })
    .await;

    let Ok(Ok(path)) = saved_path else {
        tracing::warn!("Falha ao processar imagem de avatar de {jid}");
        return false;
    };

    let path_str = path.to_string_lossy().to_string();
    let aliases = if let Ok(store) = storage.lock() {
        let _ = store.set_avatar_found(jid, pic_id, &path_str, Utc::now().timestamp());
        store.contact_aliases_for_jid(jid)
    } else {
        vec![jid.to_string()]
    };
    let _ = evt_tx.send(WaEvent::AvatarUpdated {
        jid: jid.to_string(),
        path: Some(path_str.clone()),
    });
    let _ = evt_tx.send(WaEvent::SenderAvatarUpdated {
        jids: aliases,
        path: path_str,
    });
    true
}

async fn fetch_contact_profile_task(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    jid_str: String,
    common_gid: Option<String>,
) {
    let clean_jid_str = strip_device_suffix(&jid_str);
    let Ok(parsed_jid) = clean_jid_str.parse::<Jid>() else {
        return;
    };
    let target_jid = parsed_jid.to_non_ad();

    // Resolve LID -> PN localmente primeiro
    if target_jid.is_lid()
        && let Ok(Some(entry)) = client.get_lid_pn_entry(&target_jid).await
        && let Ok(store) = storage.lock()
    {
        let _ = store.upsert_contact(
            &clean_jid_str,
            None,
            None,
            None,
            Some(&entry.phone_number.to_string()),
            Some(&entry.lid.to_string()),
        );
    }

    let mut verified_name: Option<String> = None;
    if !target_jid.is_group()
        && !clean_jid_str.ends_with("@newsletter")
        && let Ok(Ok(infos)) = tokio::time::timeout(
            Duration::from_secs(5),
            client.contacts().get_user_info(std::slice::from_ref(&target_jid)),
        )
        .await
    {
        for (orig, info) in infos {
            let orig_str = orig.to_non_ad().to_string();
            let vname = info
                .verified_name
                .as_ref()
                .and_then(|v| v.name.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            if vname.is_some() {
                verified_name = vname.clone();
            }
            let pn = info
                .pn_jid
                .as_ref()
                .map(|j| digits_only(&j.to_string()))
                .filter(|d| !d.is_empty());
            let lid = info
                .lid
                .as_ref()
                .map(|j| digits_only(&j.to_string()))
                .filter(|d| !d.is_empty());
            let about = info
                .status
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());

            if let Ok(store) = storage.lock() {
                if vname.is_some() || pn.is_some() || lid.is_some() {
                    let _ = store.upsert_contact(
                        &orig_str,
                        vname.as_deref(),
                        None,
                        None,
                        pn.as_deref(),
                        lid.as_deref(),
                    );
                    if orig_str != clean_jid_str {
                        let _ = store.upsert_contact(
                            &clean_jid_str,
                            vname.as_deref(),
                            None,
                            None,
                            pn.as_deref(),
                            lid.as_deref(),
                        );
                    }
                }
                if let Some(ab) = about {
                    let _ = store.update_contact_about(&clean_jid_str, ab);
                    if orig_str != clean_jid_str {
                        let _ = store.update_contact_about(&orig_str, ab);
                    }
                }
            }
        }
    }

    // Garante avatar circular em cache se ainda não houver
    let needs_avatar = storage
        .lock()
        .ok()
        .and_then(|s| s.get_avatar_cache(&clean_jid_str).ok().flatten())
        .and_then(|e| e.file_path)
        .map(|p| !Path::new(&p).exists())
        .unwrap_or(true);
    if needs_avatar && !clean_jid_str.ends_with("@newsletter") {
        let _ = lookup_and_download_avatar(
            &client,
            &storage,
            &evt_tx,
            AvatarTargetItem {
                jid: clean_jid_str.clone(),
                phone_number: None,
                is_group: false,
                common_gid: common_gid.clone(),
            },
        )
        .await;
    }

    if let Ok(store) = storage.lock()
        && let Ok(mut profile) = store.load_contact_profile(&clean_jid_str, common_gid.as_deref())
    {
        profile.verified_name = verified_name;
        let _ = evt_tx.send(WaEvent::ContactProfileLoaded(profile));
    }
}

async fn fetch_group_info_task(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    group_jid_str: String,
) {
    let Ok(group_jid) = group_jid_str.parse::<Jid>() else {
        return;
    };

    let meta_res = tokio::time::timeout(
        Duration::from_secs(8),
        client.groups().fetch_metadata(&group_jid),
    )
    .await;

    let mut avatar_targets: Vec<String> = Vec::new();
    match meta_res {
        Ok(Ok(meta)) => {
            if let Some(subject) = meta
                .subject
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                && let Ok(store) = storage.lock()
            {
                let _ = store.upsert_contact(&group_jid_str, Some(subject), None, None, None, None);
                let _ = store.update_chat_name_if_better(&group_jid_str, subject, true);
            }

            let mut participants = Vec::with_capacity(meta.participants.len());
            for p in &meta.participants {
                let pjid = p.jid.to_non_ad().to_string();
                let mut phone = p
                    .phone_number
                    .as_ref()
                    .map(|j| digits_only(&j.to_string()))
                    .filter(|s| !s.is_empty());
                let mut lid = p
                    .lid
                    .as_ref()
                    .map(|j| digits_only(&j.to_string()))
                    .filter(|s| !s.is_empty());
                if phone.is_none()
                    && p.jid.is_lid()
                    && let Ok(Some(entry)) = client.get_lid_pn_entry(&p.jid.to_non_ad()).await
                {
                    phone = Some(digits_only(&entry.phone_number.to_string()));
                    if lid.is_none() {
                        lid = Some(digits_only(&entry.lid.to_string()));
                    }
                }
                avatar_targets.push(pjid.clone());
                participants.push((pjid, phone, lid, p.is_admin(), p.is_super_admin()));
            }

            if let Ok(store) = storage.lock() {
                let _ = store.save_group_metadata(
                    &group_jid_str,
                    meta.description.as_deref(),
                    meta.creation_time.map(|t| t as i64),
                    &participants,
                );
                let _ = store.resolve_and_refresh_all_chat_names();
            }
        }
        Ok(Err(e)) => {
            tracing::warn!("Falha ao obter metadados do grupo {group_jid_str}: {e}");
        }
        Err(_) => {
            tracing::warn!("Timeout ao obter metadados do grupo {group_jid_str}");
        }
    }

    if let Ok(store) = storage.lock() {
        let _ = store.reconcile_group_message_statuses();
        if let Ok(info) = store.load_group_info(&group_jid_str) {
            let _ = evt_tx.send(WaEvent::GroupInfoLoaded(info));
        }
    }
    let _ = evt_tx.send(WaEvent::ChatsRefreshed);

    // Busca avatares faltantes dos primeiros 40 participantes em paralelo
    let now = Utc::now().timestamp();
    let pending: Vec<AvatarTargetItem> = avatar_targets
        .into_iter()
        .filter(|j| !is_avatar_cache_fresh(&storage, j, now))
        .take(40)
        .map(|jid| AvatarTargetItem {
            jid,
            phone_number: None,
            is_group: false,
            common_gid: Some(group_jid_str.clone()),
        })
        .collect();

    if !pending.is_empty() {
        let sem = Arc::new(Semaphore::new(GROUP_AVATAR_CONCURRENCY));
        let rate_limited = Arc::new(AtomicBool::new(false));
        let mut set = JoinSet::new();
        for item in pending {
            let client = client.clone();
            let storage = storage.clone();
            let evt_tx = evt_tx.clone();
            let sem = sem.clone();
            let rate_limited = rate_limited.clone();
            set.spawn(async move {
                let Ok(_permit) = sem.acquire_owned().await else {
                    return;
                };
                if rate_limited.load(Ordering::Relaxed) {
                    return;
                }
                if matches!(
                    lookup_and_download_avatar(&client, &storage, &evt_tx, item).await,
                    AvatarFetchOutcome::RateLimited
                ) {
                    rate_limited.store(true, Ordering::Relaxed);
                }
            });
        }
        while set.join_next().await.is_some() {}
    }
}

async fn fetch_full_photo_task(
    client: Arc<Client>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    jid_str: String,
    is_group: bool,
    common_gid: Option<String>,
) {
    let clean_jid = strip_device_suffix(&jid_str);
    if let Some(existing) = avatars::find_existing_full_avatar(&clean_jid) {
        let _ = evt_tx.send(WaEvent::FullPhotoLoaded {
            jid: clean_jid.clone(),
            path: Some(existing),
        });
    }

    let Ok(parsed_jid) = clean_jid.parse::<Jid>() else {
        let _ = evt_tx.send(WaEvent::FullPhotoLoaded {
            jid: clean_jid,
            path: None,
        });
        return;
    };
    let target_jid = parsed_jid.to_non_ad();

    if clean_jid.ends_with("@newsletter") {
        if let Ok(Ok(meta)) = tokio::time::timeout(
            Duration::from_secs(NEWSLETTER_TIMEOUT_SECS),
            client.newsletter().get_metadata(&target_jid),
        )
        .await
            && let Some(url) = meta
                .picture_url
                .as_deref()
                .or(meta.preview_url.as_deref())
                .filter(|u| !u.is_empty())
        {
            let full_url = if url.starts_with('/') {
                format!("{WA_MEDIA_HOST}{url}")
            } else {
                url.to_string()
            };
            if let Ok(resp) = client.http_client().execute(HttpRequest::get(&full_url)).await
                && resp.status_code == 200
                && !resp.body.is_empty()
            {
                let jid_owned = clean_jid.clone();
                let bytes = resp.body;
                if let Ok(Ok(path)) = tokio::task::spawn_blocking(move || {
                    avatars::save_full_avatar(&jid_owned, "nl_full", &bytes)
                })
                .await
                {
                    let _ = evt_tx.send(WaEvent::FullPhotoLoaded {
                        jid: clean_jid,
                        path: Some(path.to_string_lossy().to_string()),
                    });
                    return;
                }
            }
        }
        let _ = evt_tx.send(WaEvent::FullPhotoLoaded {
            jid: clean_jid,
            path: None,
        });
        return;
    }

    let common_gid_parsed = common_gid.as_deref().and_then(|g| g.parse::<Jid>().ok());
    let timeout_dur = Duration::from_secs(6);
    let target = if is_group {
        ProfilePictureTarget::Group(&target_jid)
    } else {
        ProfilePictureTarget::Contact(&target_jid)
    };
    let req = ProfilePictureRequest::new(target, ProfilePictureType::Full)
        .common_gid(common_gid_parsed.as_ref())
        .timeout(Some(timeout_dur));

    let mut result = tokio::time::timeout(
        timeout_dur + Duration::from_secs(1),
        client.pictures().lookup(req),
    )
    .await
    .ok();

    if matches!(
        result,
        Some(Ok(
            ProfilePictureLookup::NotFound | ProfilePictureLookup::NotAuthorized
        ))
    ) {
        if is_group {
            let comm_req = ProfilePictureRequest::new(
                ProfilePictureTarget::Community(&target_jid),
                ProfilePictureType::Full,
            )
            .timeout(Some(timeout_dur));
            if let Ok(r) = tokio::time::timeout(
                timeout_dur + Duration::from_secs(1),
                client.pictures().lookup(comm_req),
            )
            .await
            {
                result = Some(r);
            }
        } else if clean_jid.ends_with("@lid")
            && let Ok(Some(entry)) = client.get_lid_pn_entry(&target_jid).await
        {
            let pn_jid = Jid::pn(entry.phone_number.to_string());
            let retry_req = ProfilePictureRequest::new(
                ProfilePictureTarget::Contact(&pn_jid),
                ProfilePictureType::Full,
            )
            .common_gid(common_gid_parsed.as_ref())
            .timeout(Some(timeout_dur));
            if let Ok(r) = tokio::time::timeout(
                timeout_dur + Duration::from_secs(1),
                client.pictures().lookup(retry_req),
            )
            .await
            {
                result = Some(r);
            }
        }
    }

    if let Some(Ok(ProfilePictureLookup::Found(pic))) = result {
        let full_url = if pic.url.starts_with('/') {
            format!("{WA_MEDIA_HOST}{}", pic.url)
        } else {
            pic.url
        };
        if let Ok(resp) = client.http_client().execute(HttpRequest::get(&full_url)).await
            && resp.status_code == 200
            && !resp.body.is_empty()
        {
            let jid_owned = clean_jid.clone();
            let pic_id = pic.id;
            let bytes = resp.body;
            if let Ok(Ok(path)) = tokio::task::spawn_blocking(move || {
                avatars::save_full_avatar(&jid_owned, &pic_id, &bytes)
            })
            .await
            {
                let _ = evt_tx.send(WaEvent::FullPhotoLoaded {
                    jid: clean_jid,
                    path: Some(path.to_string_lossy().to_string()),
                });
                return;
            }
        }
    }

    let fallback = avatars::find_existing_full_avatar(&clean_jid);
    let _ = evt_tx.send(WaEvent::FullPhotoLoaded {
        jid: clean_jid,
        path: fallback,
    });
}
