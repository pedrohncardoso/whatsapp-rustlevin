use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use chrono::Utc;
use tokio::sync::mpsc;
use whatsapp_rust::features::{
    ClearChatOptions, GroupDescription, GroupSubject, PollVoteCiphertext, PreviousDescription,
};
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::poll as wa_poll;
use whatsapp_rust::wacore_binary::JidExt;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::EditOptions;

use crate::models::{
    ChatMessage, GroupMemberAction, MessageReceiptStatus, WaEvent, strip_device_suffix,
};
use crate::storage::AppStorage;

use super::proto::*;
use super::sync::fetch_group_info_task;
use super::write_batching::WriteBatcher;

pub(super) async fn process_pending_poll_votes(
    client: &Client,
    storage: &Arc<Mutex<AppStorage>>,
    evt_tx: &mpsc::UnboundedSender<WaEvent>,
    votes: Vec<RawPollVote>,
) {
    for raw_vote in votes {
        let lookup = storage.lock().ok().and_then(|s| {
            let (parent_msg, raw_parent) = s
                .get_message_with_proto(&raw_vote.chat_jid, &raw_vote.poll_message_id)
                .ok()
                .flatten()?;
            let my_jids = s.get_my_jids();
            let poll_data = s
                .load_poll_for_message(&raw_vote.chat_jid, &raw_vote.poll_message_id, &my_jids)
                .ok()
                .flatten();
            Some((parent_msg, raw_parent?, poll_data))
        });
        let Some((parent_msg, raw_parent, existing_poll)) = lookup else {
            continue;
        };
        let Ok(parent_proto) = wa::Message::decode_from_slice(&raw_parent) else {
            continue;
        };
        let Some(secret) = parent_proto
            .message_context_info
            .as_option()
            .and_then(|c| c.message_secret.as_deref())
            .filter(|s| s.len() == 32)
        else {
            continue;
        };
        let option_names: Vec<String> = if let Some(p) = existing_poll {
            p.options.into_iter().map(|o| o.name).collect()
        } else if let Some((_, _, opts)) = extract_poll_creation(&parent_proto) {
            opts
        } else {
            continue;
        };
        let Some(creator_jid) = resolve_poll_creator_jid(
            client,
            &raw_vote.chat_jid,
            raw_vote.poll_from_me || parent_msg.from_me,
            raw_vote.poll_participant.as_deref(),
            &parent_msg.sender,
        ) else {
            continue;
        };
        let voter_clean = if raw_vote.from_me {
            own_sender_jid_for_chat(client, &raw_vote.chat_jid)
        } else {
            strip_device_suffix(&raw_vote.voter_jid)
        };
        let Ok(voter_jid) = voter_clean.parse::<Jid>() else {
            continue;
        };
        let hashes = match client
            .polls()
            .decrypt_vote_raw(
                PollVoteCiphertext {
                    enc_payload: &raw_vote.enc_payload,
                    enc_iv: &raw_vote.enc_iv,
                },
                secret,
                &raw_vote.poll_message_id,
                &creator_jid,
                &voter_jid,
            )
            .await
        {
            Ok(h) => h,
            Err(e) => {
                tracing::debug!(
                    "Falha ao descriptografar voto de enquete {} em {}: {e}",
                    raw_vote.poll_message_id,
                    raw_vote.chat_jid
                );
                continue;
            }
        };
        let option_hashes: Vec<([u8; 32], &str)> = option_names
            .iter()
            .map(|n| (wa_poll::compute_option_hash(n), n.as_str()))
            .collect();
        let selected_names: Vec<String> = hashes
            .iter()
            .filter_map(|h| {
                let arr: [u8; 32] = h.as_slice().try_into().ok()?;
                option_hashes
                    .iter()
                    .find(|(oh, _)| *oh == arr)
                    .map(|(_, name)| (*name).to_string())
            })
            .collect();
        let updated_poll = storage.lock().ok().and_then(|s| {
            let _ = s.upsert_poll_vote(
                &raw_vote.chat_jid,
                &raw_vote.poll_message_id,
                &voter_clean,
                &selected_names,
                raw_vote.timestamp_secs,
            );
            let my_jids = s.get_my_jids();
            s.load_poll_for_message(&raw_vote.chat_jid, &raw_vote.poll_message_id, &my_jids)
                .ok()
                .flatten()
        });
        if let Some(poll) = updated_poll {
            let _ = evt_tx.send(WaEvent::PollUpdated {
                chat_jid: raw_vote.chat_jid,
                message_id: raw_vote.poll_message_id,
                poll,
            });
        }
    }
}

pub(super) async fn handle_block_contact(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    jid: String,
    blocked: bool,
) {
    let clean_jid = strip_device_suffix(&jid);
    if clean_jid.ends_with("@g.us")
        || clean_jid.ends_with("@newsletter")
        || clean_jid.ends_with("@broadcast")
    {
        let _ = evt_tx.send(WaEvent::ChatActionFeedback(
            "Apenas contatos individuais podem ser bloqueados.".to_string(),
        ));
        return;
    }
    let Ok(parsed_jid) = clean_jid.parse::<Jid>() else {
        let _ = evt_tx.send(WaEvent::ChatActionFeedback(
            "Contato inválido para bloqueio.".to_string(),
        ));
        return;
    };
    let res = if blocked {
        client.blocking().block(&parsed_jid).await
    } else {
        client.blocking().unblock(&parsed_jid).await
    };
    match res {
        Ok(()) => {
            let label = if let Ok(store) = storage.lock() {
                let _ = store.set_chat_blocked(&jid, blocked);
                if clean_jid != jid {
                    let _ = store.set_chat_blocked(&clean_jid, blocked);
                }
                sanitize_feedback_name(&store, &clean_jid, "contato")
            } else {
                "contato".to_string()
            };
            let _ = evt_tx.send(WaEvent::ContactBlocked { jid, blocked });
            let _ = evt_tx.send(WaEvent::ChatsRefreshed);
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(if blocked {
                format!("{label} foi bloqueado.")
            } else {
                format!("{label} foi desbloqueado.")
            }));
        }
        Err(e) => {
            tracing::warn!(
                "Falha ao {} contato {clean_jid}: {e}",
                if blocked { "bloquear" } else { "desbloquear" }
            );
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                "Falha ao {} contato: {}",
                if blocked { "bloquear" } else { "desbloquear" },
                clean_error_for_ui(e)
            )));
        }
    }
}

pub(super) async fn handle_clear_chat(
    client_opt: Option<Arc<Client>>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    chat_jid: String,
) {
    if let Some(client) = client_opt
        && let Ok(parsed_jid) = chat_jid.parse::<Jid>()
        && let Err(e) = client
            .chat_actions()
            .clear_chat_with_options(&parsed_jid, ClearChatOptions::default(), None)
            .await
    {
        tracing::warn!("Falha best-effort ao limpar chat {chat_jid} no servidor: {e}");
    }
    if let Ok(store) = storage.lock() {
        let _ = store.clear_chat_messages(&chat_jid);
    }
    let _ = evt_tx.send(WaEvent::ChatCleared(chat_jid));
    let _ = evt_tx.send(WaEvent::ChatsRefreshed);
    let _ = evt_tx.send(WaEvent::ChatActionFeedback("Conversa limpa".to_string()));
}

pub(super) async fn handle_delete_chat(
    client_opt: Option<Arc<Client>>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    chat_jid: String,
) {
    if let Some(client) = client_opt
        && let Ok(parsed_jid) = chat_jid.parse::<Jid>()
        && let Err(e) = client
            .chat_actions()
            .delete_chat(&parsed_jid, false, None)
            .await
    {
        tracing::warn!("Falha best-effort ao apagar chat {chat_jid} no servidor: {e}");
    }
    if let Ok(store) = storage.lock() {
        let _ = store.delete_chat_local(&chat_jid);
    }
    let _ = evt_tx.send(WaEvent::ChatDeleted(chat_jid));
    let _ = evt_tx.send(WaEvent::ChatsRefreshed);
    let _ = evt_tx.send(WaEvent::ChatActionFeedback("Conversa apagada".to_string()));
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn send_reaction_task(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    chat_jid: String,
    message_id: String,
    sender_jid: String,
    from_me: bool,
    emoji: String,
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

    match client.send_reaction_raw(jid, key, &emoji).await {
        Ok(_) => {
            let now = Utc::now().timestamp();
            let own_sender = own_sender_jid_for_chat(&client, &chat_jid);
            let reactions = if let Ok(store) = storage.lock() {
                let _ = store.upsert_message_reaction(
                    &chat_jid,
                    &message_id,
                    &own_sender,
                    &emoji,
                    now,
                );
                let my_jids = store.get_my_jids();
                store
                    .load_reactions_for_message(&chat_jid, &message_id, &my_jids)
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let _ = evt_tx.send(WaEvent::ReactionsUpdated {
                chat_jid,
                message_id,
                reactions,
            });
        }
        Err(e) => {
            let _ = evt_tx.send(WaEvent::Error(format!("Falha ao enviar reação: {e}")));
        }
    }
}

pub(super) async fn edit_message_task(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    chat_jid: String,
    message_id: String,
    new_text: String,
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

    let mut content = wa::Message::default();
    content.conversation = Some(new_text.clone());

    match client
        .edit_message_raw(jid, message_id.clone(), content, EditOptions::default())
        .await
    {
        Ok(_) => {
            let now = Utc::now().timestamp();
            if let Ok(store) = storage.lock() {
                let _ = store.update_message_edited(&chat_jid, &message_id, &new_text, now);
            }
            let _ = evt_tx.send(WaEvent::MessageEdited {
                chat_jid,
                message_id,
                new_body: new_text,
                edited_at: now,
            });
            let _ = evt_tx.send(WaEvent::ChatsRefreshed);
        }
        Err(e) => {
            let _ = evt_tx.send(WaEvent::Error(format!("Falha ao editar mensagem: {e}")));
        }
    }
}

pub(super) async fn mark_chat_read_task(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    chat_jid: String,
) {
    let Ok(jid) = chat_jid.parse::<Jid>() else {
        return;
    };
    let keys = storage
        .lock()
        .ok()
        .and_then(|s| s.get_unread_incoming_message_keys(&chat_jid, 50).ok())
        .unwrap_or_default();
    if keys.is_empty() {
        return;
    }

    if jid.is_group() {
        let mut by_sender: HashMap<String, Vec<String>> = HashMap::new();
        for (mid, sender) in keys {
            let clean = strip_device_suffix(&sender);
            if !clean.is_empty() && clean != "me" {
                by_sender.entry(clean).or_default().push(mid);
            }
        }
        for (sender, ids) in by_sender {
            let Ok(sender_jid) = sender.parse::<Jid>() else {
                continue;
            };
            let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
            if let Err(e) = client
                .mark_as_read(&jid, Some(&sender_jid), &id_refs)
                .await
            {
                tracing::debug!("Falha ao marcar grupo {chat_jid} como lido ({sender}): {e}");
            }
        }
    } else {
        let id_refs: Vec<&str> = keys.iter().map(|(id, _)| id.as_str()).collect();
        if let Err(e) = client.mark_as_read(&jid, None, &id_refs).await {
            tracing::debug!("Falha ao marcar conversa {chat_jid} como lida: {e}");
        }
    }
}

pub(super) async fn mark_audio_played_task(
    client: Arc<Client>,
    chat_jid: String,
    message_id: String,
    sender_jid: String,
) {
    let Ok(jid) = chat_jid.parse::<Jid>() else {
        return;
    };
    let sender_opt = if jid.is_group() {
        let clean = strip_device_suffix(&sender_jid);
        if clean.is_empty() || clean == "me" {
            None
        } else {
            clean.parse::<Jid>().ok()
        }
    } else {
        None
    };
    if let Err(e) = client
        .mark_as_played(&jid, sender_opt.as_ref(), &[message_id.as_str()])
        .await
    {
        tracing::debug!("Falha ao marcar áudio {message_id} como reproduzido: {e}");
    }
}

pub(super) async fn create_poll_task(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    chat_jid: String,
    question: String,
    options: Vec<String>,
    allow_multiple: bool,
) {
    let question = question.trim().to_string();
    let options: Vec<String> = options
        .into_iter()
        .map(|o| o.trim().to_string())
        .filter(|o| !o.is_empty())
        .collect();
    if question.is_empty() || options.len() < 2 {
        let _ = evt_tx.send(WaEvent::ChatActionFeedback(
            "A enquete precisa de uma pergunta e pelo menos 2 opções.".to_string(),
        ));
        return;
    }
    let Ok(jid) = chat_jid.parse::<Jid>() else {
        let _ = evt_tx.send(WaEvent::ChatActionFeedback(
            "Endereço de conversa inválido para criar enquete.".to_string(),
        ));
        return;
    };
    let selectable_count = if allow_multiple {
        options.len() as u32
    } else {
        1
    };
    match client
        .polls()
        .create(jid, &question, &options, selectable_count)
        .await
    {
        Ok(created) => {
            let send_res = created.send_result();
            let msg_id = send_res.message_id.to_string();
            let raw_bytes = send_res.message.try_encode_to_vec().ok();
            let timestamp = Utc::now().timestamp();
            let is_group = chat_jid.ends_with("@g.us");
            let body = format!("[Enquete] {question}");
            let poll_data = build_initial_poll_data(&question, selectable_count, &options);
            let msg = ChatMessage {
                id: msg_id.clone(),
                chat_jid: chat_jid.clone(),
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
                quoted_id: None,
                quoted_sender: None,
                quoted_body: None,
                media: None,
                reactions: Vec::new(),
                is_starred: false,
                is_pinned: false,
                is_view_once: false,
                poll: Some(poll_data),
                contact_card: None,
                location: None,
            };
            if let Ok(store) = storage.lock() {
                let _ = store.insert_message_with_proto(&msg, raw_bytes.as_deref());
                let _ = store.upsert_poll(&chat_jid, &msg_id, &question, selectable_count, &options);
                let _ = store.upsert_chat_on_message(
                    &chat_jid,
                    None,
                    &body,
                    timestamp,
                    false,
                    is_group,
                );
            }
            let _ = evt_tx.send(WaEvent::MessageSent(msg));
        }
        Err(e) => {
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                "Falha ao criar enquete: {}",
                clean_error_for_ui(e)
            )));
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn vote_poll_task(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    chat_jid: String,
    poll_message_id: String,
    poll_sender_jid: String,
    poll_from_me: bool,
    selected_options: Vec<String>,
) {
    let Ok(jid) = chat_jid.parse::<Jid>() else {
        let _ = evt_tx.send(WaEvent::ChatActionFeedback(
            "Endereço de conversa inválido para votar.".to_string(),
        ));
        return;
    };
    let parent_raw = storage.lock().ok().and_then(|s| {
        s.get_raw_proto(&chat_jid, &poll_message_id)
            .ok()
            .flatten()
    });
    let Some(raw_parent) = parent_raw else {
        let _ = evt_tx.send(WaEvent::ChatActionFeedback(
            "Não foi possível localizar os dados da enquete para votar.".to_string(),
        ));
        return;
    };
    let Ok(parent_proto) = wa::Message::decode_from_slice(&raw_parent) else {
        let _ = evt_tx.send(WaEvent::ChatActionFeedback(
            "Dados da enquete corrompidos.".to_string(),
        ));
        return;
    };
    let Some(secret) = parent_proto
        .message_context_info
        .as_option()
        .and_then(|c| c.message_secret.as_deref())
        .filter(|s| s.len() == 32)
    else {
        let _ = evt_tx.send(WaEvent::ChatActionFeedback(
            "Chave criptográfica da enquete não está disponível neste dispositivo.".to_string(),
        ));
        return;
    };
    let Some(creator_jid) = resolve_poll_creator_jid(
        &client,
        &chat_jid,
        poll_from_me,
        (!poll_sender_jid.is_empty() && poll_sender_jid != "me").then_some(poll_sender_jid.as_str()),
        &poll_sender_jid,
    ) else {
        let _ = evt_tx.send(WaEvent::ChatActionFeedback(
            "Não foi possível identificar o autor da enquete.".to_string(),
        ));
        return;
    };
    match client
        .polls()
        .vote_raw(jid, &poll_message_id, &creator_jid, secret, &selected_options)
        .await
    {
        Ok(_) => {
            let now = Utc::now().timestamp();
            let own_sender = own_sender_jid_for_chat(&client, &chat_jid);
            let updated = storage.lock().ok().and_then(|s| {
                let _ = s.upsert_poll_vote(
                    &chat_jid,
                    &poll_message_id,
                    &own_sender,
                    &selected_options,
                    now,
                );
                let my_jids = s.get_my_jids();
                s.load_poll_for_message(&chat_jid, &poll_message_id, &my_jids)
                    .ok()
                    .flatten()
            });
            if let Some(poll) = updated {
                let _ = evt_tx.send(WaEvent::PollUpdated {
                    chat_jid,
                    message_id: poll_message_id,
                    poll,
                });
            }
        }
        Err(e) => {
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                "Falha ao registrar voto: {}",
                clean_error_for_ui(e)
            )));
        }
    }
}

pub(super) async fn update_group_subject_task(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    batcher: WriteBatcher,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    group_jid_str: String,
    subject: String,
) {
    let trimmed = subject.trim();
    if trimmed.is_empty() {
        let _ = evt_tx.send(WaEvent::ChatActionFeedback(
            "O nome do grupo não pode ficar vazio.".to_string(),
        ));
        return;
    }
    let Ok(group_jid) = group_jid_str.parse::<Jid>() else {
        let _ = evt_tx.send(WaEvent::ChatActionFeedback(
            "Identificador de grupo inválido.".to_string(),
        ));
        return;
    };
    let validated = match GroupSubject::new(trimmed) {
        Ok(s) => s,
        Err(e) => {
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                "Nome de grupo inválido: {}",
                clean_error_for_ui(e)
            )));
            return;
        }
    };
    match client.groups().set_subject(group_jid, validated).await {
        Ok(()) => {
            if let Ok(store) = storage.lock() {
                let _ = store.update_chat_name_if_better(&group_jid_str, trimmed, true);
            }
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                "Nome do grupo atualizado.".to_string(),
            ));
            fetch_group_info_task(client, storage, batcher, evt_tx, group_jid_str).await;
        }
        Err(e) => {
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                "Falha ao atualizar nome do grupo: {}",
                clean_error_for_ui(e)
            )));
        }
    }
}

pub(super) async fn update_group_description_task(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    batcher: WriteBatcher,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    group_jid_str: String,
    description: String,
) {
    let Ok(group_jid) = group_jid_str.parse::<Jid>() else {
        let _ = evt_tx.send(WaEvent::ChatActionFeedback(
            "Identificador de grupo inválido.".to_string(),
        ));
        return;
    };
    let trimmed = description.trim();
    let desc_opt = if trimmed.is_empty() {
        None
    } else {
        match GroupDescription::new(trimmed) {
            Ok(d) => Some(d),
            Err(e) => {
                let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                    "Descrição de grupo inválida: {}",
                    clean_error_for_ui(e)
                )));
                return;
            }
        }
    };
    match client
        .groups()
        .set_description(group_jid, desc_opt, PreviousDescription::Resolve)
        .await
    {
        Ok(()) => {
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(
                "Descrição do grupo atualizada.".to_string(),
            ));
            fetch_group_info_task(client, storage, batcher, evt_tx, group_jid_str).await;
        }
        Err(e) => {
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                "Falha ao atualizar descrição do grupo: {}",
                clean_error_for_ui(e)
            )));
        }
    }
}

pub(super) async fn update_group_participant_task(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    batcher: WriteBatcher,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    group_jid_str: String,
    participant_jid_str: String,
    action: GroupMemberAction,
) {
    let Ok(group_jid) = group_jid_str.parse::<Jid>() else {
        let _ = evt_tx.send(WaEvent::ChatActionFeedback(
            "Identificador de grupo inválido.".to_string(),
        ));
        return;
    };
    let clean_p = strip_device_suffix(&participant_jid_str);
    let Ok(participant_jid) = clean_p.parse::<Jid>() else {
        let _ = evt_tx.send(WaEvent::ChatActionFeedback(
            "Participante inválido.".to_string(),
        ));
        return;
    };
    let display = storage
        .lock()
        .ok()
        .map(|s| sanitize_feedback_name(&s, &clean_p, "participante"))
        .unwrap_or_else(|| "participante".to_string());
    let list = [participant_jid];
    let res = match action {
        GroupMemberAction::Promote => client.groups().promote_participants(group_jid, &list).await,
        GroupMemberAction::Demote => client.groups().demote_participants(group_jid, &list).await,
        GroupMemberAction::Remove => client.groups().remove_participants(group_jid, &list).await,
    };
    match res {
        Ok(outcomes) => {
            let failed = outcomes.iter().find(|r| !r.is_ok());
            if let Some(f) = failed {
                let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                    "Não foi possível concluir a ação para {display} (código {}).",
                    f.error.as_deref().unwrap_or("desconhecido")
                )));
            } else {
                let msg = match action {
                    GroupMemberAction::Promote => format!("{display} agora é admin do grupo."),
                    GroupMemberAction::Demote => format!("{display} não é mais admin do grupo."),
                    GroupMemberAction::Remove => format!("{display} foi removido do grupo."),
                };
                let _ = evt_tx.send(WaEvent::ChatActionFeedback(msg));
            }
            fetch_group_info_task(client, storage, batcher, evt_tx, group_jid_str).await;
        }
        Err(e) => {
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                "Falha ao atualizar membro ({display}): {}",
                clean_error_for_ui(e)
            )));
        }
    }
}

pub(super) async fn set_disappearing_timer_task(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    chat_jid: String,
    duration_secs: u32,
) {
    let Ok(jid) = chat_jid.parse::<Jid>() else {
        let _ = evt_tx.send(WaEvent::ChatActionFeedback(
            "Conversa inválida para mensagens temporárias.".to_string(),
        ));
        return;
    };

    let res = if chat_jid.ends_with("@g.us") {
        client
            .groups()
            .set_ephemeral(jid, duration_secs)
            .await
            .map_err(|e| clean_error_for_ui(e))
    } else {
        let mut pm = wa::message::ProtocolMessage::default();
        pm.r#type = Some(wa::message::protocol_message::Type::EPHEMERAL_SETTING.into());
        pm.ephemeral_expiration = Some(duration_secs);
        let mut proto = wa::Message::default();
        proto.protocol_message = whatsapp_rust::waproto::protobuf::MessageField::some(pm);
        client
            .send_message(jid, proto)
            .await
            .map(|_| ())
            .map_err(|e| clean_error_for_ui(e))
    };

    match res {
        Ok(()) => {
            if let Ok(store) = storage.lock() {
                let _ = store.set_chat_ephemeral_expiration(&chat_jid, duration_secs);
            }
            let _ = evt_tx.send(WaEvent::DisappearingTimerUpdated {
                chat_jid,
                duration_secs,
            });
            let label = crate::models::format_disappearing_label(duration_secs);
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                "Mensagens temporárias: {label}."
            )));
        }
        Err(msg) => {
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                "Falha ao ajustar mensagens temporárias: {msg}"
            )));
        }
    }
}
