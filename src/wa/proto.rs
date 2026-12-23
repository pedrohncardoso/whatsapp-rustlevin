use std::path::{Path, PathBuf};

use whatsapp_rust::download::MediaType;
use whatsapp_rust::features::message_edit;
use whatsapp_rust::prelude::*;
use whatsapp_rust::waproto::protobuf::MessageField;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::media;
use crate::models::{
    ChatMediaKind, ContactCardData, LocationData, MediaDownloadState, MessageMediaInfo,
    PollMessageData, PollOptionView, ReplyTarget, display_name_from_jid, strip_device_suffix,
};
use crate::storage::{AppStorage, StoredMediaRecord};

/// Extrai texto legível de uma mensagem do WhatsApp, usando rótulos em português
/// quando o conteúdo é mídia ou formato ainda não renderizado.
pub(super) fn extract_message_body(msg: &wa::Message) -> Option<String> {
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
    if let Some(loc) = base.location_message.as_option() {
        return Some(match loc.name.as_deref().map(str::trim) {
            Some(n) if !n.is_empty() => format!("[Localização] {n}"),
            _ => "[Localização]".to_string(),
        });
    }
    if base.live_location_message.as_option().is_some() {
        return Some("[Localização]".to_string());
    }
    if let Some(contact) = base.contact_message.as_option() {
        return Some(match contact.display_name.as_deref().map(str::trim) {
            Some(n) if !n.is_empty() => format!("[Contato] {n}"),
            _ => "[Contato]".to_string(),
        });
    }
    if let Some(arr) = base.contacts_array_message.as_option() {
        return Some(match arr.display_name.as_deref().map(str::trim) {
            Some(n) if !n.is_empty() => format!("[Contato] {n}"),
            _ => "[Contato]".to_string(),
        });
    }
    if let Some(poll) = base
        .poll_creation_message
        .as_option()
        .or_else(|| base.poll_creation_message_v2.as_option())
        .or_else(|| base.poll_creation_message_v3.as_option())
    {
        return Some(match poll.name.as_deref().map(str::trim) {
            Some(q) if !q.is_empty() => format!("[Enquete] {q}"),
            _ => "[Enquete]".to_string(),
        });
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

pub(super) fn extract_quote_info(msg: &wa::Message) -> (Option<String>, Option<String>, Option<String>) {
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

pub(super) fn extract_mentioned_jids(msg: &wa::Message) -> Vec<String> {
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

pub(super) fn extract_revoke_target_id(msg: &wa::Message) -> Option<String> {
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

/// Extrai `(target_message_id, emoji, sender_timestamp_ms)` de uma `ReactionMessage`.
/// Emoji vazio significa remoção da reação anterior.
pub(super) fn extract_reaction_info(msg: &wa::Message) -> Option<(String, String, Option<i64>)> {
    let base = msg.get_base_message();
    let rx = base.reaction_message.as_option()?;
    let target_id = rx
        .key
        .as_option()
        .and_then(|k| k.id.clone())
        .filter(|id| !id.is_empty())?;
    let emoji = rx.text.as_deref().unwrap_or("").trim().to_string();
    Some((target_id, emoji, rx.sender_timestamp_ms))
}

pub(super) fn is_enc_reaction_message(msg: &wa::Message) -> bool {
    msg.get_base_message().enc_reaction_message.is_set()
}

/// Verifica se a mensagem é de visualização única (view-once v1/v2/extension ou flag no media).
pub(super) fn is_view_once_message(msg: &wa::Message) -> bool {
    let mut cur = msg;
    for _ in 0..8 {
        if cur.view_once_message.is_set()
            || cur.view_once_message_v2.is_set()
            || cur.view_once_message_v2_extension.is_set()
        {
            return true;
        }
        let next = cur
            .ephemeral_message
            .as_option()
            .and_then(|w| w.message.as_option())
            .or_else(|| cur.edited_message.as_option().and_then(|w| w.message.as_option()))
            .or_else(|| {
                cur.device_sent_message
                    .as_option()
                    .and_then(|w| w.message.as_option())
            })
            .or_else(|| {
                cur.document_with_caption_message
                    .as_option()
                    .and_then(|w| w.message.as_option())
            });
        match next {
            Some(inner) => cur = inner,
            None => break,
        }
    }
    let base = msg.get_base_message();
    base.image_message
        .as_option()
        .is_some_and(|m| m.view_once.unwrap_or(false))
        || base
            .video_message
            .as_option()
            .is_some_and(|m| m.view_once.unwrap_or(false))
        || base
            .audio_message
            .as_option()
            .is_some_and(|m| m.view_once.unwrap_or(false))
        || base
            .ptv_message
            .as_option()
            .is_some_and(|m| m.view_once.unwrap_or(false))
}

/// Extrai os dígitos do primeiro telefone encontrado em um vCard (`TEL` / `waid=`).
pub(super) fn parse_vcard_phone(vcard: &str) -> Option<String> {
    for raw_line in vcard.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((lhs, rhs)) = line.split_once(':') else {
            continue;
        };
        let prop_upper = lhs.to_ascii_uppercase();
        let is_tel = prop_upper == "TEL"
            || prop_upper.starts_with("TEL;")
            || prop_upper.ends_with(".TEL")
            || prop_upper.contains(".TEL;");
        if !is_tel {
            continue;
        }
        for param in lhs.split(';') {
            let trimmed = param.trim();
            if trimmed.len() > 5 && trimmed[..5].eq_ignore_ascii_case("waid=") {
                let d: String = trimmed[5..].chars().filter(|c| c.is_ascii_digit()).collect();
                if !d.is_empty() {
                    return Some(d);
                }
            }
        }
        let digits: String = rhs.chars().filter(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            return Some(digits);
        }
    }
    None
}

pub(super) fn parse_vcard_fn(vcard: &str) -> Option<String> {
    for raw_line in vcard.lines() {
        let line = raw_line.trim();
        if let Some((lhs, rhs)) = line.split_once(':') {
            let prop_upper = lhs.to_ascii_uppercase();
            if prop_upper == "FN" || prop_upper.starts_with("FN;") {
                let name = rhs.trim();
                if !name.is_empty() {
                    return Some(name.to_string());
                }
            }
        }
    }
    None
}

pub(super) fn extract_contact_card(msg: &wa::Message) -> Option<ContactCardData> {
    let base = msg.get_base_message();
    if let Some(c) = base.contact_message.as_option() {
        let vcard = c.vcard.as_deref().unwrap_or("");
        let display_name = c
            .display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| parse_vcard_fn(vcard))
            .unwrap_or_else(|| "Contato".to_string());
        let phone = parse_vcard_phone(vcard);
        return Some(ContactCardData {
            display_name,
            phone,
        });
    }
    if let Some(arr) = base.contacts_array_message.as_option() {
        let first = arr.contacts.first();
        let vcard = first.and_then(|c| c.vcard.as_deref()).unwrap_or("");
        let display_name = arr
            .display_name
            .as_deref()
            .or_else(|| first.and_then(|c| c.display_name.as_deref()))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| parse_vcard_fn(vcard))
            .unwrap_or_else(|| "Contato".to_string());
        let phone = parse_vcard_phone(vcard);
        return Some(ContactCardData {
            display_name,
            phone,
        });
    }
    None
}

pub(super) fn extract_location(msg: &wa::Message) -> Option<LocationData> {
    let base = msg.get_base_message();
    if let Some(loc) = base.location_message.as_option() {
        let latitude = loc.degrees_latitude?;
        let longitude = loc.degrees_longitude?;
        let name = loc
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let address = loc
            .address
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        return Some(LocationData {
            latitude,
            longitude,
            name,
            address,
        });
    }
    if let Some(live) = base.live_location_message.as_option() {
        let latitude = live.degrees_latitude?;
        let longitude = live.degrees_longitude?;
        let name = live
            .caption
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        return Some(LocationData {
            latitude,
            longitude,
            name,
            address: None,
        });
    }
    None
}

/// Extrai `(question, selectable_count, options)` de enquetes v1, v2 ou v3.
pub(super) fn extract_poll_creation(msg: &wa::Message) -> Option<(String, u32, Vec<String>)> {
    let base = msg.get_base_message();
    let poll = base
        .poll_creation_message
        .as_option()
        .or_else(|| base.poll_creation_message_v2.as_option())
        .or_else(|| base.poll_creation_message_v3.as_option())?;
    let question = poll
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let options: Vec<String> = poll
        .options
        .iter()
        .filter_map(|o| {
            o.option_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        })
        .collect();
    if options.is_empty() {
        return None;
    }
    let selectable_count = poll.selectable_options_count.unwrap_or(1);
    Some((question, selectable_count, options))
}

/// Extrai `(target_message_id, pinned)` de uma mensagem `pin_in_chat_message`.
pub(super) fn extract_pin_in_chat(msg: &wa::Message) -> Option<(String, bool)> {
    let base = msg.get_base_message();
    let pin = base.pin_in_chat_message.as_option()?;
    let target_id = pin
        .key
        .as_option()
        .and_then(|k| k.id.clone())
        .filter(|id| !id.is_empty())?;
    let pinned = match pin.r#type {
        Some(wa::message::pin_in_chat_message::Type::PIN_FOR_ALL) => true,
        Some(wa::message::pin_in_chat_message::Type::UNPIN_FOR_ALL) => false,
        _ => return None,
    };
    Some((target_id, pinned))
}

#[derive(Debug, Clone)]
pub(super) struct RawPollVote {
    pub(super) chat_jid: String,
    pub(super) poll_message_id: String,
    pub(super) poll_from_me: bool,
    pub(super) poll_participant: Option<String>,
    pub(super) voter_jid: String,
    pub(super) from_me: bool,
    pub(super) enc_payload: Vec<u8>,
    pub(super) enc_iv: Vec<u8>,
    pub(super) timestamp_secs: i64,
}

pub(super) fn extract_poll_update(
    msg: &wa::Message,
    chat_jid: &str,
    voter_jid: &str,
    from_me: bool,
    fallback_ts_secs: i64,
) -> Option<RawPollVote> {
    let base = msg.get_base_message();
    let upd = base.poll_update_message.as_option()?;
    let key = upd.poll_creation_message_key.as_option()?;
    let poll_message_id = key.id.clone().filter(|id| !id.is_empty())?;
    let vote = upd.vote.as_option()?;
    let enc_payload = vote.enc_payload.clone().filter(|v| !v.is_empty())?;
    let enc_iv = vote.enc_iv.clone().filter(|v| !v.is_empty())?;
    let timestamp_secs = upd
        .sender_timestamp_ms
        .map(|ms| ms / 1000)
        .filter(|&t| t > 0)
        .unwrap_or(fallback_ts_secs);
    Some(RawPollVote {
        chat_jid: chat_jid.to_string(),
        poll_message_id,
        poll_from_me: key.from_me.unwrap_or(false),
        poll_participant: key.participant.clone().filter(|s| !s.is_empty()),
        voter_jid: voter_jid.to_string(),
        from_me,
        enc_payload,
        enc_iv,
        timestamp_secs,
    })
}

pub(super) fn sanitize_feedback_name(store: &AppStorage, jid: &str, fallback: &str) -> String {
    if let Some(resolved) = store
        .resolve_display_name_fast(jid)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && !s.contains("@lid"))
    {
        return resolved;
    }
    if !jid.contains("@lid") {
        let name = display_name_from_jid(jid);
        if !name.is_empty() && !name.contains("@lid") {
            return name;
        }
    }
    fallback.to_string()
}

pub(super) fn clean_error_for_ui(err: impl std::fmt::Display) -> String {
    let raw = err.to_string();
    if raw.contains("@lid") {
        // Redige qualquer identificador @lid antes de mostrar feedback ao usuário.
        raw.split_whitespace()
            .map(|tok| if tok.contains("@lid") { "contato" } else { tok })
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        raw
    }
}

pub(super) fn build_initial_poll_data(question: &str, selectable_count: u32, options: &[String]) -> PollMessageData {
    PollMessageData {
        question: question.to_string(),
        selectable_count,
        options: options
            .iter()
            .map(|name| PollOptionView {
                name: name.clone(),
                votes: 0,
                voted_by_me: false,
            })
            .collect(),
        total_votes: 0,
    }
}

pub(super) fn resolve_poll_creator_jid(
    client: &Client,
    chat_jid: &str,
    poll_from_me: bool,
    poll_participant: Option<&str>,
    parent_sender: &str,
) -> Option<Jid> {
    let raw = if poll_from_me {
        own_sender_jid_for_chat(client, chat_jid)
    } else if chat_jid.ends_with("@g.us") {
        poll_participant
            .filter(|s| !s.is_empty() && *s != "me")
            .unwrap_or(parent_sender)
            .to_string()
    } else if !parent_sender.is_empty() && parent_sender != "me" {
        parent_sender.to_string()
    } else {
        chat_jid.to_string()
    };
    strip_device_suffix(&raw).parse::<Jid>().ok()
}

/// Extrai `(target_message_id, new_body, timestamp_ms)` de uma edição (`MESSAGE_EDIT`).
pub(super) fn extract_edit_info(msg: &wa::Message) -> Option<(String, String, Option<i64>)> {
    let base = msg.get_base_message();
    let proto = base.protocol_message.as_option()?;
    if proto.r#type != Some(wa::message::protocol_message::Type::MESSAGE_EDIT) {
        return None;
    }
    let target_id = proto
        .key
        .as_option()
        .and_then(|k| k.id.clone())
        .filter(|id| !id.is_empty())?;
    let edited = proto.edited_message.as_option()?;
    let new_body = extract_message_body(edited)?;
    Some((target_id, new_body, proto.timestamp_ms))
}

pub(super) fn own_jids_from_client(client: &Client) -> Vec<String> {
    let snap = client.persistence_manager().get_device_snapshot();
    let mut jids = Vec::new();
    for raw in [snap.pn.as_ref(), snap.lid.as_ref()].into_iter().flatten() {
        let stripped = strip_device_suffix(&raw.to_string());
        if !stripped.is_empty() && !jids.contains(&stripped) {
            jids.push(stripped);
        }
    }
    jids
}

pub(super) fn own_sender_jid_for_chat(client: &Client, chat_jid: &str) -> String {
    let snap = client.persistence_manager().get_device_snapshot();
    let chosen = if chat_jid.ends_with("@lid") || chat_jid.ends_with("@g.us") {
        snap.lid.as_ref().or(snap.pn.as_ref())
    } else {
        snap.pn.as_ref().or(snap.lid.as_ref())
    };
    chosen
        .map(|j| strip_device_suffix(&j.to_string()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "me".to_string())
}

pub(super) fn try_decrypt_secret_edit(
    store: &AppStorage,
    chat_jid: &str,
    msg: &wa::Message,
    from_me: bool,
    envelope_sender: &str,
    client: &Client,
) -> Option<(String, String, Option<i64>)> {
    let env = message_edit::extract_envelope(msg)?;
    let target_id = env.target_id()?.to_string();
    let raw_parent = store.get_raw_proto(chat_jid, &target_id).ok().flatten()?;
    let parent = wa::Message::decode_from_slice(&raw_parent).ok()?;
    let secret = parent
        .message_context_info
        .as_option()
        .and_then(|c| c.message_secret.as_deref())
        .filter(|s| s.len() == 32)?;

    let snap = client.persistence_manager().get_device_snapshot();
    let my_pn = snap.pn.as_ref().map(|j| j.to_non_ad());
    let my_lid = snap.lid.as_ref().map(|j| j.to_non_ad());
    let my_jid = if chat_jid.ends_with("@lid") || chat_jid.ends_with("@g.us") {
        my_lid.as_ref().or(my_pn.as_ref())?
    } else {
        my_pn.as_ref().or(my_lid.as_ref())?
    };
    let fallback_my = if my_pn.as_ref() == Some(my_jid) {
        my_lid.as_ref()
    } else {
        my_pn.as_ref()
    };
    let sender_parsed = strip_device_suffix(envelope_sender).parse::<Jid>().ok();
    let editor_jid = if from_me {
        my_jid.clone()
    } else {
        sender_parsed?
    };
    let orig_sender = env.original_sender_for_dispatch(from_me, &editor_jid, my_jid);
    let fb_opt = from_me.then_some(fallback_my).flatten();

    let inner = message_edit::decrypt_with_fallback(
        env.enc_payload,
        env.enc_iv,
        secret,
        &target_id,
        &orig_sender,
        &editor_jid,
        fb_opt,
        fb_opt,
    )
    .ok()?;
    let rewrapped = message_edit::rewrap_as_legacy_edit(inner)?;
    extract_edit_info(&rewrapped).map(|(tid, body, ts)| {
        let final_id = if tid.is_empty() { target_id } else { tid };
        (final_id, body, ts)
    })
}

pub(super) fn build_reply_context(reply: &ReplyTarget) -> Box<wa::ContextInfo> {
    let mut quoted = wa::Message::default();
    quoted.conversation = Some(reply.body.clone());

    let mut ctx = wa::ContextInfo::default();
    ctx.stanza_id = Some(reply.message_id.clone());
    if !reply.from_me && !reply.sender_jid.is_empty() && reply.sender_jid != "me" {
        ctx.participant = Some(reply.sender_jid.clone());
    }
    ctx.quoted_message = MessageField::some(quoted);
    Box::new(ctx)
}

pub(super) fn build_reply_proto(text: &str, reply: &ReplyTarget) -> wa::Message {
    let mut ext = wa::message::ExtendedTextMessage::default();
    ext.text = Some(text.to_string());
    ext.context_info = MessageField::some(*build_reply_context(reply));

    let mut msg_proto = wa::Message::default();
    msg_proto.extended_text_message = MessageField::some(ext);
    msg_proto
}

pub(super) fn extract_direct_path(direct_path: Option<&str>, url: Option<&str>) -> Option<String> {
    if let Some(p) = direct_path.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(p.to_string());
    }
    let u = url.map(str::trim).filter(|s| !s.is_empty())?;
    if u.starts_with('/') {
        return Some(u.to_string());
    }
    let rest = u
        .strip_prefix("https://")
        .or_else(|| u.strip_prefix("http://"))?;
    let idx = rest.find('/')?;
    let path = &rest[idx..];
    (!path.is_empty()).then(|| path.to_string())
}

pub(super) fn clean_opt_bytes(b: Option<&Vec<u8>>) -> Option<Vec<u8>> {
    b.filter(|v| !v.is_empty()).cloned()
}

pub(super) fn extract_sticker_record(
    chat_jid: &str,
    message_id: &str,
    stk: &wa::message::StickerMessage,
    force_animated: bool,
) -> StoredMediaRecord {
    let thumb_path = stk
        .png_thumbnail
        .as_deref()
        .filter(|b| !b.is_empty())
        .and_then(|b| match media::save_thumbnail(message_id, b) {
            Ok(p) => Some(p),
            Err(e) => {
                tracing::debug!("Falha ao salvar thumbnail de figurinha {message_id}: {e}");
                None
            }
        });

    let mimetype = stk
        .mimetype
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("image/webp")
        .to_string();

    StoredMediaRecord {
        chat_jid: chat_jid.to_string(),
        message_id: message_id.to_string(),
        kind: ChatMediaKind::Sticker,
        mimetype,
        direct_path: extract_direct_path(stk.direct_path.as_deref(), stk.url.as_deref()),
        media_key: clean_opt_bytes(stk.media_key.as_ref()),
        file_sha256: clean_opt_bytes(stk.file_sha256.as_ref()),
        file_enc_sha256: clean_opt_bytes(stk.file_enc_sha256.as_ref()),
        file_length: stk.file_length,
        width: stk.width,
        height: stk.height,
        duration_secs: None,
        is_animated: force_animated
            || stk.is_animated.unwrap_or(false)
            || stk.is_lottie.unwrap_or(false),
        is_gif: false,
        caption: None,
        thumb_path,
        local_path: None,
        download_error: None,
        file_name: None,
        waveform: None,
    }
}

pub(super) fn extract_video_record(
    chat_jid: &str,
    message_id: &str,
    vid: &wa::message::VideoMessage,
) -> StoredMediaRecord {
    let thumb_path = vid
        .jpeg_thumbnail
        .as_deref()
        .filter(|b| !b.is_empty())
        .and_then(|b| match media::save_thumbnail(message_id, b) {
            Ok(p) => Some(p),
            Err(e) => {
                tracing::debug!("Falha ao salvar thumbnail de vídeo {message_id}: {e}");
                None
            }
        });

    let mimetype = vid
        .mimetype
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("video/mp4")
        .to_string();

    let caption = vid
        .caption
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    StoredMediaRecord {
        chat_jid: chat_jid.to_string(),
        message_id: message_id.to_string(),
        kind: ChatMediaKind::Video,
        mimetype,
        direct_path: extract_direct_path(vid.direct_path.as_deref(), vid.url.as_deref()),
        media_key: clean_opt_bytes(vid.media_key.as_ref()),
        file_sha256: clean_opt_bytes(vid.file_sha256.as_ref()),
        file_enc_sha256: clean_opt_bytes(vid.file_enc_sha256.as_ref()),
        file_length: vid.file_length,
        width: vid.width,
        height: vid.height,
        duration_secs: vid.seconds,
        is_animated: false,
        is_gif: vid.gif_playback.unwrap_or(false),
        caption,
        thumb_path,
        local_path: None,
        download_error: None,
        file_name: None,
        waveform: None,
    }
}

pub(super) fn is_lottie_wrapped(msg: &wa::Message) -> bool {
    let mut cur = msg;
    for _ in 0..8 {
        if cur.lottie_sticker_message.is_set() {
            return true;
        }
        let next = cur
            .ephemeral_message
            .as_option()
            .and_then(|w| w.message.as_option())
            .or_else(|| cur.view_once_message.as_option().and_then(|w| w.message.as_option()))
            .or_else(|| {
                cur.view_once_message_v2
                    .as_option()
                    .and_then(|w| w.message.as_option())
            })
            .or_else(|| {
                cur.view_once_message_v2_extension
                    .as_option()
                    .and_then(|w| w.message.as_option())
            })
            .or_else(|| cur.edited_message.as_option().and_then(|w| w.message.as_option()));
        match next {
            Some(inner) => cur = inner,
            None => break,
        }
    }
    false
}

pub(super) fn extract_audio_record(
    chat_jid: &str,
    message_id: &str,
    aud: &wa::message::AudioMessage,
) -> StoredMediaRecord {
    let mimetype = aud
        .mimetype
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("audio/ogg; codecs=opus")
        .to_string();

    StoredMediaRecord {
        chat_jid: chat_jid.to_string(),
        message_id: message_id.to_string(),
        kind: ChatMediaKind::Audio,
        mimetype,
        direct_path: extract_direct_path(aud.direct_path.as_deref(), aud.url.as_deref()),
        media_key: clean_opt_bytes(aud.media_key.as_ref()),
        file_sha256: clean_opt_bytes(aud.file_sha256.as_ref()),
        file_enc_sha256: clean_opt_bytes(aud.file_enc_sha256.as_ref()),
        file_length: aud.file_length,
        width: None,
        height: None,
        duration_secs: aud.seconds,
        is_animated: false,
        is_gif: false,
        caption: None,
        thumb_path: None,
        local_path: None,
        download_error: None,
        file_name: None,
        waveform: clean_opt_bytes(aud.waveform.as_ref()),
    }
}

pub(super) fn extract_document_record(
    chat_jid: &str,
    message_id: &str,
    doc: &wa::message::DocumentMessage,
) -> StoredMediaRecord {
    let thumb_path = doc
        .jpeg_thumbnail
        .as_deref()
        .filter(|b| !b.is_empty())
        .and_then(|b| match media::save_thumbnail(message_id, b) {
            Ok(p) => Some(p),
            Err(e) => {
                tracing::debug!("Falha ao salvar thumbnail de documento {message_id}: {e}");
                None
            }
        });

    let mimetype = doc
        .mimetype
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("application/octet-stream")
        .to_string();

    let caption = doc
        .caption
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let file_name = doc
        .file_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    StoredMediaRecord {
        chat_jid: chat_jid.to_string(),
        message_id: message_id.to_string(),
        kind: ChatMediaKind::Document,
        mimetype,
        direct_path: extract_direct_path(doc.direct_path.as_deref(), doc.url.as_deref()),
        media_key: clean_opt_bytes(doc.media_key.as_ref()),
        file_sha256: clean_opt_bytes(doc.file_sha256.as_ref()),
        file_enc_sha256: clean_opt_bytes(doc.file_enc_sha256.as_ref()),
        file_length: doc.file_length,
        width: doc.thumbnail_width,
        height: doc.thumbnail_height,
        duration_secs: None,
        is_animated: false,
        is_gif: false,
        caption,
        thumb_path,
        local_path: None,
        download_error: None,
        file_name,
        waveform: None,
    }
}

/// Extrai metadados de mídia (imagem, figurinha, vídeo/PTV, áudio, documento) e salva thumbnail embutida.
pub(super) fn extract_media_from_proto(
    chat_jid: &str,
    message_id: &str,
    msg: &wa::Message,
) -> Option<StoredMediaRecord> {
    let force_lottie = is_lottie_wrapped(msg);
    let base = msg.get_base_message();

    if let Some(img) = base.image_message.as_option() {
        let thumb_path = img
            .jpeg_thumbnail
            .as_deref()
            .filter(|b| !b.is_empty())
            .and_then(|b| match media::save_thumbnail(message_id, b) {
                Ok(p) => Some(p),
                Err(e) => {
                    tracing::debug!("Falha ao salvar thumbnail de imagem {message_id}: {e}");
                    None
                }
            });

        let mimetype = img
            .mimetype
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("image/jpeg")
            .to_string();

        let caption = img
            .caption
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        return Some(StoredMediaRecord {
            chat_jid: chat_jid.to_string(),
            message_id: message_id.to_string(),
            kind: ChatMediaKind::Image,
            mimetype,
            direct_path: extract_direct_path(img.direct_path.as_deref(), img.url.as_deref()),
            media_key: clean_opt_bytes(img.media_key.as_ref()),
            file_sha256: clean_opt_bytes(img.file_sha256.as_ref()),
            file_enc_sha256: clean_opt_bytes(img.file_enc_sha256.as_ref()),
            file_length: img.file_length,
            width: img.width,
            height: img.height,
            duration_secs: None,
            is_animated: false,
            is_gif: false,
            caption,
            thumb_path,
            local_path: None,
            download_error: None,
            file_name: None,
            waveform: None,
        });
    }

    if let Some(stk) = base.sticker_message.as_option() {
        return Some(extract_sticker_record(
            chat_jid,
            message_id,
            stk,
            force_lottie,
        ));
    }

    if let Some(lottie) = base.lottie_sticker_message.as_option()
        && let Some(inner) = lottie.message.as_option()
        && let Some(stk) = inner.get_base_message().sticker_message.as_option()
    {
        return Some(extract_sticker_record(chat_jid, message_id, stk, true));
    }

    if let Some(vid) = base.video_message.as_option() {
        return Some(extract_video_record(chat_jid, message_id, vid));
    }

    if let Some(ptv) = base.ptv_message.as_option() {
        return Some(extract_video_record(chat_jid, message_id, ptv));
    }

    if let Some(aud) = base.audio_message.as_option() {
        return Some(extract_audio_record(chat_jid, message_id, aud));
    }

    if let Some(doc) = base.document_message.as_option() {
        return Some(extract_document_record(chat_jid, message_id, doc));
    }

    None
}

pub(super) fn has_valid_crypto(
    direct_path: Option<&str>,
    media_key: Option<&[u8]>,
    file_sha256: Option<&[u8]>,
    file_enc_sha256: Option<&[u8]>,
) -> bool {
    direct_path.is_some_and(|p| !p.trim().is_empty())
        && media_key.is_some_and(|k| k.len() == 32)
        && file_sha256.is_some_and(|h| h.len() == 32)
        && file_enc_sha256.is_some_and(|h| h.len() == 32)
}

pub(super) fn stored_media_to_info(rec: &StoredMediaRecord) -> MessageMediaInfo {
    let local_exists = rec
        .local_path
        .as_deref()
        .is_some_and(|p| !p.is_empty() && Path::new(p).exists());
    let state = if local_exists {
        MediaDownloadState::Ready
    } else if let Some(ref err) = rec.download_error
        && !err.is_empty()
    {
        MediaDownloadState::Failed(err.clone())
    } else if has_valid_crypto(
        rec.direct_path.as_deref(),
        rec.media_key.as_deref(),
        rec.file_sha256.as_deref(),
        rec.file_enc_sha256.as_deref(),
    ) {
        MediaDownloadState::NotDownloaded
    } else {
        MediaDownloadState::NeedsPhoneSync
    };

    let thumb_path = rec
        .thumb_path
        .as_deref()
        .filter(|p| !p.is_empty() && Path::new(p).exists())
        .map(ToOwned::to_owned);
    let local_path = if local_exists {
        rec.local_path.clone()
    } else {
        None
    };

    MessageMediaInfo {
        kind: rec.kind,
        mimetype: rec.mimetype.clone(),
        width: rec.width,
        height: rec.height,
        duration_secs: rec.duration_secs,
        file_length: rec.file_length,
        is_animated: rec.is_animated,
        is_gif: rec.is_gif,
        thumb_path,
        local_path,
        download_state: state,
        caption: rec.caption.clone(),
        file_name: rec.file_name.clone(),
        waveform: rec.waveform.clone(),
    }
}

pub(super) fn media_type_for_kind(kind: ChatMediaKind) -> Option<MediaType> {
    match kind {
        ChatMediaKind::Image => Some(MediaType::Image),
        ChatMediaKind::Sticker => Some(MediaType::Sticker),
        ChatMediaKind::Video => Some(MediaType::Video),
        ChatMediaKind::Audio => Some(MediaType::Audio),
        ChatMediaKind::Document => Some(MediaType::Document),
        _ => None,
    }
}

pub(super) fn media_body_label(kind: ChatMediaKind, caption: Option<&str>) -> String {
    let cap = caption.map(str::trim).filter(|s| !s.is_empty());
    match (kind, cap) {
        (ChatMediaKind::Image, Some(c)) => format!("[Imagem] {c}"),
        (ChatMediaKind::Image, None) => "[Imagem]".to_string(),
        (ChatMediaKind::Video, Some(c)) => format!("[Vídeo] {c}"),
        (ChatMediaKind::Video, None) => "[Vídeo]".to_string(),
        (ChatMediaKind::Audio, _) => "[Áudio]".to_string(),
        (ChatMediaKind::Document, Some(c)) => format!("[Documento] {c}"),
        (ChatMediaKind::Document, None) => "[Documento]".to_string(),
        (ChatMediaKind::Sticker, _) => "[Figurinha]".to_string(),
        _ => format!("[{}]", kind.label_pt()),
    }
}

pub(super) fn media_body_label_for_rec(rec: &StoredMediaRecord) -> String {
    match rec.kind {
        ChatMediaKind::Document => {
            if let Some(c) = rec.caption.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                format!("[Documento] {c}")
            } else if let Some(name) = rec
                .file_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                format!("[Documento] {name}")
            } else {
                "[Documento]".to_string()
            }
        }
        _ => media_body_label(rec.kind, rec.caption.as_deref()),
    }
}

pub(super) fn sanitize_file_name(name: &str) -> String {
    let base = Path::new(name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("documento");
    let mut safe = String::with_capacity(base.len());
    for c in base.chars() {
        if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
            safe.push(c);
        } else {
            safe.push('_');
        }
    }
    let trimmed = safe.trim().trim_matches('.');
    if trimmed.is_empty() {
        "documento".to_string()
    } else if trimmed.chars().count() > 120 {
        trimmed.chars().take(120).collect()
    } else {
        trimmed.to_string()
    }
}

pub(super) fn target_document_path(message_id: &str, mimetype: &str, file_name: Option<&str>) -> PathBuf {
    if let Some(raw_name) = file_name.map(str::trim).filter(|s| !s.is_empty()) {
        let safe_name = sanitize_file_name(raw_name);
        let safe_id: String = message_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .take(80)
            .collect();
        let prefix = safe_id.trim_matches('_');
        let prefix = if prefix.is_empty() { "doc" } else { prefix };
        return Path::new(media::MEDIA_CACHE_DIR)
            .join("docs")
            .join(format!("{prefix}_{safe_name}"));
    }
    media::target_media_path(ChatMediaKind::Document, message_id, mimetype)
}

pub(super) fn infer_audio_mimetype(path: &Path) -> String {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "mp3" => "audio/mpeg",
        "m4a" | "mp4" => "audio/mp4",
        "wav" => "audio/wav",
        "aac" => "audio/aac",
        _ => "audio/ogg; codecs=opus",
    }
    .to_string()
}

/// Detecta alteração de mensagens temporárias (`ProtocolMessageType::EPHEMERAL_SETTING`).
/// Retorna `Some(segundos)` (onde `0` significa desativado).
pub(super) fn extract_ephemeral_setting(msg: &wa::Message) -> Option<u32> {
    let base = msg.get_base_message();
    let proto = base.protocol_message.as_option()?;
    let ty = proto.r#type?;
    if ty == wa::message::protocol_message::Type::EPHEMERAL_SETTING.into() {
        return Some(proto.ephemeral_expiration.unwrap_or(0));
    }
    None
}

/// Extrai a duração de expiração (em segundos) do `context_info` de mensagens recebidas.
pub(super) fn extract_context_expiration(msg: &wa::Message) -> Option<u32> {
    let base = msg.get_base_message();
    let exp = base
        .extended_text_message
        .as_option()
        .and_then(|m| m.context_info.as_option())
        .and_then(|c| c.expiration)
        .or_else(|| {
            base.image_message
                .as_option()
                .and_then(|m| m.context_info.as_option())
                .and_then(|c| c.expiration)
        })
        .or_else(|| {
            base.video_message
                .as_option()
                .and_then(|m| m.context_info.as_option())
                .and_then(|c| c.expiration)
        })
        .or_else(|| {
            base.audio_message
                .as_option()
                .and_then(|m| m.context_info.as_option())
                .and_then(|c| c.expiration)
        })
        .or_else(|| {
            base.document_message
                .as_option()
                .and_then(|m| m.context_info.as_option())
                .and_then(|c| c.expiration)
        })?;
    (exp > 0).then_some(exp)
}
