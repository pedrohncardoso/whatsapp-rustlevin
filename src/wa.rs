use std::sync::{Arc, Mutex};

use chrono::Utc;
use tokio::sync::mpsc;
use whatsapp_rust::prelude::*;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::models::{
    Chat, ChatMessage, ConnectionStatus, WaCommand, WaEvent, display_name_from_jid,
    normalize_phone_to_jid,
};
use crate::storage::AppStorage;

const SESSION_DB_PATH: &str = "whatsapp_session.db";
const MESSAGES_DB_PATH: &str = "zap_messages.db";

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
    if base.sticker_message.as_option().is_some() {
        return Some("[Figurinha]".to_string());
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
    None
}

/// Inicia o worker assíncrono do WhatsApp em uma thread Tokio dedicada.
/// Devolve o remetente de comandos (UI -> WA) e o receptor de eventos (WA -> UI).
pub fn spawn_worker() -> (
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
                    return;
                }
            };

            rt.block_on(async move {
                run_worker_loop(cmd_rx, evt_tx).await;
            });
        })
        .expect("falha ao criar thread do worker WhatsApp");

    (cmd_tx, evt_rx)
}

async fn run_worker_loop(
    mut cmd_rx: mpsc::UnboundedReceiver<WaCommand>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
) {
    let storage = match AppStorage::open(MESSAGES_DB_PATH) {
        Ok(s) => Arc::new(Mutex::new(s)),
        Err(e) => {
            let _ = evt_tx.send(WaEvent::Error(format!(
                "Falha ao abrir banco de mensagens: {e}"
            )));
            return;
        }
    };

    let active_client: Arc<Mutex<Option<Arc<Client>>>> = Arc::new(Mutex::new(None));
    let mut current_bot = start_bot(storage.clone(), evt_tx.clone(), active_client.clone()).await;

    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            WaCommand::SendText { chat_jid, text } => {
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

                match client.send_text(jid, text.clone()).await {
                    Ok(sent) => {
                        let timestamp = Utc::now().timestamp();
                        let is_group = chat_jid.ends_with("@g.us");
                        let msg = ChatMessage {
                            id: sent.message_id.to_string(),
                            chat_jid: chat_jid.clone(),
                            sender: "me".to_string(),
                            sender_name: "Você".to_string(),
                            body: text.clone(),
                            timestamp,
                            from_me: true,
                        };
                        if let Ok(store) = storage.lock() {
                            let _ = store.insert_message(&msg);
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
            WaCommand::StartNewChat { phone } => {
                let Some(jid) = normalize_phone_to_jid(&phone) else {
                    let _ = evt_tx.send(WaEvent::Error(
                        "Número inválido. Informe com DDI e DDD (ex: 5511999999999).".to_string(),
                    ));
                    continue;
                };

                let is_group = jid.ends_with("@g.us");
                let chat = Chat {
                    jid: jid.clone(),
                    name: display_name_from_jid(&jid),
                    last_message: String::new(),
                    last_timestamp: Utc::now().timestamp(),
                    unread_count: 0,
                    is_group,
                };
                if let Ok(store) = storage.lock() {
                    let _ = store.upsert_chat(&chat);
                }
                let _ = evt_tx.send(WaEvent::ChatOpened(chat));
            }
            WaCommand::Reconnect => {
                if let Some(handle) = current_bot.take() {
                    let _ = handle.shutdown().await;
                }
                if let Ok(mut guard) = active_client.lock() {
                    *guard = None;
                }
                current_bot =
                    start_bot(storage.clone(), evt_tx.clone(), active_client.clone()).await;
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
) -> Option<BotHandle> {
    let _ = evt_tx.send(WaEvent::StatusChanged(ConnectionStatus::Connecting));

    let backend = match SqliteStore::open(SESSION_DB_PATH).await {
        Ok(b) => b,
        Err(e) => {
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
    let evt_logout = evt_tx.clone();
    let client_logout = active_client.clone();
    let evt_events = evt_tx.clone();
    let storage_events = storage.clone();

    let bot_res = Bot::builder()
        .with_backend(backend)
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
            async move {
                if let Ok(mut guard) = slot.lock() {
                    *guard = Some(client);
                }
                let _ = evt.send(WaEvent::StatusChanged(ConnectionStatus::Connected));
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
        .on_event(move |event, _client| {
            let evt = evt_events.clone();
            let storage = storage_events.clone();
            async move {
                match &*event {
                    Event::Messages(batch) => {
                        for inbound in batch.iter() {
                            let Some(body) = extract_message_body(&inbound.message) else {
                                continue;
                            };

                            let info = &inbound.info;
                            let chat_jid = info.source.chat.to_string();
                            let sender = info.source.sender.to_string();
                            let from_me = info.source.is_from_me;
                            let is_group = info.source.is_group;
                            let push_name = info.push_name.trim();
                            let sender_name = if from_me {
                                "Você".to_string()
                            } else if !push_name.is_empty() {
                                push_name.to_string()
                            } else {
                                display_name_from_jid(&sender)
                            };
                            let chat_name = if !is_group && !from_me && !push_name.is_empty() {
                                Some(push_name.to_string())
                            } else {
                                None
                            };
                            let timestamp = info.timestamp.as_secs();

                            let msg = ChatMessage {
                                id: info.id.to_string(),
                                chat_jid: chat_jid.clone(),
                                sender,
                                sender_name,
                                body: body.clone(),
                                timestamp,
                                from_me,
                            };

                            if let Ok(store) = storage.lock() {
                                let _ = store.insert_message(&msg);
                                let _ = store.upsert_chat_on_message(
                                    &chat_jid,
                                    chat_name.as_deref(),
                                    &body,
                                    timestamp,
                                    !from_me,
                                    is_group,
                                );
                            }

                            let _ = evt.send(WaEvent::IncomingMessage {
                                message: msg,
                                chat_name,
                                is_group,
                            });
                        }
                    }
                    Event::HistorySync(lazy) => {
                        if let Some(history) = lazy.get() {
                            let mut synced_chats = Vec::new();
                            let mut synced_messages = Vec::new();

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
                                    let sender_name = if from_me {
                                        "Você".to_string()
                                    } else {
                                        web_msg
                                            .push_name
                                            .as_deref()
                                            .filter(|s| !s.trim().is_empty())
                                            .map(ToOwned::to_owned)
                                            .unwrap_or_else(|| display_name_from_jid(&sender))
                                    };
                                    let ts = web_msg.message_timestamp.unwrap_or(0) as i64;
                                    if ts >= last_ts {
                                        last_ts = ts;
                                        last_message = body.clone();
                                    }

                                    synced_messages.push(ChatMessage {
                                        id: id.clone(),
                                        chat_jid: chat_jid.clone(),
                                        sender,
                                        sender_name,
                                        body,
                                        timestamp: ts,
                                        from_me,
                                    });
                                }

                                let name = conv
                                    .name
                                    .as_deref()
                                    .filter(|n| !n.trim().is_empty())
                                    .map(ToOwned::to_owned)
                                    .unwrap_or_else(|| display_name_from_jid(&chat_jid));

                                synced_chats.push(Chat {
                                    jid: chat_jid,
                                    name,
                                    last_message,
                                    last_timestamp: last_ts,
                                    unread_count: conv.unread_count.unwrap_or(0),
                                    is_group,
                                });
                            }

                            if let Ok(store) = storage.lock() {
                                for chat in &synced_chats {
                                    let _ = store.upsert_chat(chat);
                                }
                                for msg in &synced_messages {
                                    let _ = store.insert_message(msg);
                                }
                            }

                            if !synced_chats.is_empty() || !synced_messages.is_empty() {
                                let _ = evt.send(WaEvent::HistorySynced {
                                    chats: synced_chats,
                                    messages: synced_messages,
                                });
                            }
                        }
                    }
                    Event::Disconnected(info) => {
                        let _ = evt.send(WaEvent::StatusChanged(ConnectionStatus::Disconnected(
                            format!("{:?}", info.reason),
                        )));
                    }
                    _ => {}
                }
            }
        })
        .build()
        .await;

    match bot_res {
        Ok(bot) => {
            if let Ok(mut guard) = active_client.lock() {
                *guard = Some(bot.client());
            }
            Some(bot.spawn())
        }
        Err(e) => {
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
