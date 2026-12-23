use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use tokio::sync::{Notify, Semaphore, mpsc};
use tokio::task::JoinSet;
use whatsapp_rust::download::{DownloadLimits, DownloadParams, MediaType};
use whatsapp_rust::error::ErrorChainExt;
use whatsapp_rust::features::{
    ChatActivity, ClearChatOptions, GroupDescription, GroupSubject, MediaReuploadRequest,
    MediaRetryResult, PollVoteCiphertext, PresenceStatus, PreviousDescription, message_edit,
};
use whatsapp_rust::http::HttpRequest;
use whatsapp_rust::media::{AudioOptions, DocumentOptions, ImageOptions, VideoOptions};
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::poll as wa_poll;
use whatsapp_rust::wacore::stanza::groups::GroupNotificationAction;
use whatsapp_rust::wacore::types::call::{CallAction, ElsewhereOutcome};
use whatsapp_rust::wacore::types::message::{EditAttribute, MessageInfo, MessageSource};
use whatsapp_rust::wacore::types::presence::ReceiptType;
use whatsapp_rust::wacore_binary::JidExt;
use whatsapp_rust::waproto::protobuf::{Message as ProtoMessage, MessageField};
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{
    AppStateResyncMode, CreateCommunityOptions, EditOptions, EventDelivery, GroupOverviewResult,
    MessageId, MessageRef, NewsletterMediaType, NewsletterMessage, NewsletterMetadata,
    NewsletterVerification, ProfilePictureLookup, ProfilePictureRequest, ProfilePictureTarget,
    ProfilePictureType, RevokeType, StatusPrivacySetting, StatusSendOptions, UploadOptions,
    WAPatchName, schemas,
};

use crate::avatars;
use crate::formatting;
use crate::media;
use crate::models::{
    CallOutcome, ChannelPost, ChannelSummary, Chat, ChatActivityKind, ChatMediaKind, ChatMessage,
    CommunitySubgroup, ConnectionStatus, ContactCardData, GroupMemberAction, LocationData,
    MediaDownloadState, MessageMediaInfo, MessageReceiptStatus, PollMessageData, PollOptionView,
    ReplyTarget, StatusMediaKind, WaCommand, WaEvent, digits_only, display_name_from_jid,
    is_raw_identifier, normalize_phone_to_jid, strip_device_suffix,
};
use crate::storage::{AppStorage, StoredMediaRecord, StoredStatusRecord};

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
const MEDIA_BACKFILL_BATCH_SIZE: usize = 500;
const WA_MEDIA_HOST: &str = "https://pps.whatsapp.net";
const WA_MMG_HOST: &str = "https://mmg.whatsapp.net";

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

/// Extrai `(target_message_id, emoji, sender_timestamp_ms)` de uma `ReactionMessage`.
/// Emoji vazio significa remoção da reação anterior.
fn extract_reaction_info(msg: &wa::Message) -> Option<(String, String, Option<i64>)> {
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

fn is_enc_reaction_message(msg: &wa::Message) -> bool {
    msg.get_base_message().enc_reaction_message.is_set()
}

/// Verifica se a mensagem é de visualização única (view-once v1/v2/extension ou flag no media).
fn is_view_once_message(msg: &wa::Message) -> bool {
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
fn parse_vcard_phone(vcard: &str) -> Option<String> {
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

fn parse_vcard_fn(vcard: &str) -> Option<String> {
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

fn extract_contact_card(msg: &wa::Message) -> Option<ContactCardData> {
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

fn extract_location(msg: &wa::Message) -> Option<LocationData> {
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
fn extract_poll_creation(msg: &wa::Message) -> Option<(String, u32, Vec<String>)> {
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
fn extract_pin_in_chat(msg: &wa::Message) -> Option<(String, bool)> {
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
struct RawPollVote {
    chat_jid: String,
    poll_message_id: String,
    poll_from_me: bool,
    poll_participant: Option<String>,
    voter_jid: String,
    from_me: bool,
    enc_payload: Vec<u8>,
    enc_iv: Vec<u8>,
    timestamp_secs: i64,
}

fn extract_poll_update(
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

fn sanitize_feedback_name(store: &AppStorage, jid: &str, fallback: &str) -> String {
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

fn clean_error_for_ui(err: impl std::fmt::Display) -> String {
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

const COMMUNITY_SUBGROUP_CONCURRENCY: usize = 4;
const COMMUNITY_SYNC_TIMEOUT_SECS: u64 = 6;
const STATUS_BROADCAST_JID: &str = "status@broadcast";

fn map_call_result_to_outcome(result: Option<wa::call_log_record::CallResult>) -> CallOutcome {
    use wa::call_log_record::CallResult;
    match result {
        Some(CallResult::CONNECTED | CallResult::ACCEPTEDELSEWHERE | CallResult::ONGOING) => {
            CallOutcome::Connected
        }
        Some(CallResult::REJECTED) => CallOutcome::Rejected,
        Some(CallResult::CANCELLED) => CallOutcome::Cancelled,
        Some(CallResult::MISSED | CallResult::ABANDONED) => CallOutcome::Missed,
        _ => CallOutcome::Unavailable,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedCallLog {
    call_id: String,
    peer_jid: String,
    is_group: bool,
    is_video: bool,
    from_me: bool,
    outcome: CallOutcome,
    start_time: i64,
    duration_secs: u32,
}

fn jid_matches_own(candidate: &str, my_jids: &[String]) -> bool {
    let clean = strip_device_suffix(candidate);
    if clean.is_empty() {
        return false;
    }
    let cand_user = clean.split('@').next().unwrap_or(&clean);
    my_jids.iter().any(|own| {
        let own_clean = strip_device_suffix(own);
        own_clean == clean || (!cand_user.is_empty() && own_clean.split('@').next() == Some(cand_user))
    })
}

fn parse_call_log_record(
    record: &wa::CallLogRecord,
    call_id_override: Option<&str>,
    creator_override: Option<&str>,
    from_me_override: Option<bool>,
    my_jids: &[String],
) -> Option<ParsedCallLog> {
    let call_id = call_id_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| record.call_id.as_deref().map(str::trim).filter(|s| !s.is_empty()))?
        .to_string();

    let creator = creator_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            record
                .call_creator_jid
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(strip_device_suffix);

    let from_me = from_me_override
        .or_else(|| creator.as_deref().map(|c| jid_matches_own(c, my_jids)))
        .unwrap_or(false);

    let group_jid = record
        .group_jid
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(strip_device_suffix);

    let is_group = group_jid.is_some();

    let first_non_own_participant = record
        .participants
        .iter()
        .filter_map(|p| p.user_jid.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(strip_device_suffix)
        .find(|j| !jid_matches_own(j, my_jids));

    let peer_jid = if let Some(gjid) = group_jid {
        gjid
    } else if !from_me {
        creator
            .filter(|c| !jid_matches_own(c, my_jids))
            .or(first_non_own_participant)?
    } else {
        first_non_own_participant.or(creator)?
    };

    if peer_jid.is_empty() {
        return None;
    }

    let is_video = record.is_video.unwrap_or(false);
    let outcome = map_call_result_to_outcome(record.call_result);
    let start_time = record
        .start_time
        .filter(|&t| t > 0)
        .unwrap_or_else(|| Utc::now().timestamp());
    let duration_secs = record.duration.unwrap_or(0).max(0).min(u32::MAX as i64) as u32;

    Some(ParsedCallLog {
        call_id,
        peer_jid,
        is_group,
        is_video,
        from_me,
        outcome,
        start_time,
        duration_secs,
    })
}

fn persist_call_log(store: &AppStorage, parsed: &ParsedCallLog) -> bool {
    store
        .upsert_call_log(
            &parsed.call_id,
            &parsed.peer_jid,
            parsed.is_group,
            parsed.is_video,
            parsed.from_me,
            parsed.outcome,
            parsed.start_time,
            parsed.duration_secs,
        )
        .is_ok()
}

fn extract_status_from_proto(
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

fn collect_status_recipients(store: &AppStorage, my_jids: &[String]) -> Vec<Jid> {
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

struct InFlightStatusGuard {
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

fn spawn_status_media_prefetch(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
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
        let evt_c = evt_tx.clone();
        let in_flight_c = in_flight.clone();
        let sem_c = bg_sem.clone();
        tokio::spawn(async move {
            handle_download_status_media(
                client_c,
                storage_c,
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

async fn handle_download_status_media(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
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
            if let Ok(store) = storage.lock() {
                let _ = store.update_status_media_paths(&status_id, Some(&local_path), None);
            }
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

async fn handle_post_text_status(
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

async fn handle_post_media_status(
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

fn channel_media_fallback_label(kind: Option<ChatMediaKind>) -> &'static str {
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

fn channel_post_from_chat_message(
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

fn is_valid_cached_image(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.len() > 0) && ::image::image_dimensions(path).is_ok()
}

async fn download_channel_avatar(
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

fn channel_summary_from_metadata(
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
struct ChannelMediaMeta {
    direct_path: Option<String>,
    file_sha256: Option<Vec<u8>>,
    file_length: Option<u64>,
    mimetype: Option<String>,
}

fn extract_channel_media_meta(msg: &wa::Message) -> ChannelMediaMeta {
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

fn toggle_channel_reaction_counts(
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

fn channel_media_fallback_urls(direct_path: &str) -> Vec<String> {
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

fn write_bytes_streamed_atomic(target: &Path, bytes: &[u8]) -> Result<String, String> {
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

fn parse_newsletter_post(channel_jid: &str, msg: &NewsletterMessage) -> Option<ChannelPost> {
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

async fn handle_download_channel_media(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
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
        if let Ok(store) = storage.lock() {
            let _ = store.update_channel_post_local_path(&channel_jid, &post_id, &local_path);
        }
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

async fn handle_react_channel_post(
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

async fn handle_forward_channel_post(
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

async fn sync_blocklist(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
) {
    let entries = match tokio::time::timeout(
        Duration::from_secs(10),
        client.blocking().get_blocklist(),
    )
    .await
    {
        Ok(Ok(list)) => list,
        Ok(Err(e)) => {
            tracing::warn!("Falha ao sincronizar lista de bloqueados: {e}");
            return;
        }
        Err(_) => {
            tracing::warn!("Timeout ao sincronizar lista de bloqueados");
            return;
        }
    };
    if entries.is_empty() {
        return;
    }
    let mut blocked_jids: Vec<String> = Vec::with_capacity(entries.len() * 2);
    for entry in entries {
        let bare = entry.jid.to_non_ad();
        blocked_jids.push(bare.to_string());
        if let Ok(Some(mapping)) = client.get_lid_pn_entry(&bare).await {
            if bare.is_lid() {
                blocked_jids.push(Jid::pn(&*mapping.phone_number).to_string());
            } else if bare.is_pn() {
                blocked_jids.push(Jid::lid(&*mapping.lid).to_string());
            }
        }
    }
    if let Ok(store) = storage.lock() {
        for jid in &blocked_jids {
            let _ = store.set_chat_blocked(jid, true);
        }
    }
    let _ = evt_tx.send(WaEvent::ChatsRefreshed);
}

async fn handle_block_contact(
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

async fn handle_clear_chat(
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

async fn handle_delete_chat(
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

async fn handle_reply_to_status(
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

async fn handle_react_to_status(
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

async fn refresh_channels(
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

async fn handle_load_channel_posts(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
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
        let evt_c = evt_tx.clone();
        let in_flight_c = in_flight_channel_media.clone();
        let sem_c = bg_media_sem.clone();
        let ch_jid_c = channel_jid.clone();
        tokio::spawn(async move {
            handle_download_channel_media(
                client_c,
                storage_c,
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

async fn handle_follow_channel(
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

async fn refresh_communities(
    client: &Arc<Client>,
    storage: &Arc<Mutex<AppStorage>>,
    evt_tx: &mpsc::UnboundedSender<WaEvent>,
) {
    let list_res = tokio::time::timeout(
        Duration::from_secs(COMMUNITY_SYNC_TIMEOUT_SECS + 4),
        client.community().list_participating(),
    )
    .await;
    let Ok(Ok(communities)) = list_res else {
        let _ = evt_tx.send(WaEvent::CommunitiesUpdated);
        return;
    };

    let joined_group_jids: HashSet<String> = storage
        .lock()
        .ok()
        .map(|s| {
            s.load_chats()
                .unwrap_or_default()
                .into_iter()
                .filter(|c| c.is_group)
                .map(|c| strip_device_suffix(&c.jid))
                .collect()
        })
        .unwrap_or_default();

    let sem = Arc::new(Semaphore::new(COMMUNITY_SUBGROUP_CONCURRENCY));
    let mut join_set = JoinSet::new();
    for ov in communities {
        let c = client.clone();
        let sem_c = sem.clone();
        let joined_ref = joined_group_jids.clone();
        join_set.spawn(async move {
            let _permit = sem_c.acquire().await.ok();
            let jid_str = ov.id.to_string();
            let name = ov
                .subject
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "Comunidade".to_string());
            let subgroups = tokio::time::timeout(
                Duration::from_secs(COMMUNITY_SYNC_TIMEOUT_SECS),
                c.community().get_subgroups(&ov.id),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .map(|list| {
                list.into_iter()
                    .map(|sg| {
                        let sg_jid = strip_device_suffix(&sg.id.to_string());
                        CommunitySubgroup {
                            joined: sg.is_default_sub_group || joined_ref.contains(&sg_jid),
                            jid: sg_jid,
                            name: if sg.subject.trim().is_empty() {
                                "Subgrupo".to_string()
                            } else {
                                sg.subject
                            },
                            avatar_path: None,
                            is_announcement: sg.is_default_sub_group,
                            participant_count: sg.participant_count.unwrap_or(0) as usize,
                        }
                    })
                    .collect::<Vec<_>>()
            });
            (jid_str, name, subgroups)
        });
    }

    let mut results = Vec::new();
    while let Some(Ok(item)) = join_set.join_next().await {
        results.push(item);
    }

    if let Ok(store) = storage.lock() {
        let _ = store.run_in_transaction(|s| {
            for (jid_str, name, subgroups_opt) in &results {
                let _ = s.upsert_community(jid_str, name, None, None);
                if let Some(subgroups) = subgroups_opt {
                    let _ = s.replace_community_subgroups(jid_str, subgroups);
                }
            }
            Ok(())
        });
    }
    let _ = evt_tx.send(WaEvent::CommunitiesUpdated);
}

async fn sync_channels_and_communities(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
) {
    tokio::join!(
        refresh_channels(&client, &storage, &evt_tx),
        refresh_communities(&client, &storage, &evt_tx),
    );
}

fn build_initial_poll_data(question: &str, selectable_count: u32, options: &[String]) -> PollMessageData {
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

fn resolve_poll_creator_jid(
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

async fn process_pending_poll_votes(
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

/// Extrai `(target_message_id, new_body, timestamp_ms)` de uma edição (`MESSAGE_EDIT`).
fn extract_edit_info(msg: &wa::Message) -> Option<(String, String, Option<i64>)> {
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

fn own_jids_from_client(client: &Client) -> Vec<String> {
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

fn own_sender_jid_for_chat(client: &Client, chat_jid: &str) -> String {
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

fn try_decrypt_secret_edit(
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

fn build_reply_context(reply: &ReplyTarget) -> Box<wa::ContextInfo> {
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

fn build_reply_proto(text: &str, reply: &ReplyTarget) -> wa::Message {
    let mut ext = wa::message::ExtendedTextMessage::default();
    ext.text = Some(text.to_string());
    ext.context_info = MessageField::some(*build_reply_context(reply));

    let mut msg_proto = wa::Message::default();
    msg_proto.extended_text_message = MessageField::some(ext);
    msg_proto
}

fn extract_direct_path(direct_path: Option<&str>, url: Option<&str>) -> Option<String> {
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

fn clean_opt_bytes(b: Option<&Vec<u8>>) -> Option<Vec<u8>> {
    b.filter(|v| !v.is_empty()).cloned()
}

fn extract_sticker_record(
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

fn extract_video_record(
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

fn is_lottie_wrapped(msg: &wa::Message) -> bool {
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

fn extract_audio_record(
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

fn extract_document_record(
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
fn extract_media_from_proto(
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

fn has_valid_crypto(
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

fn stored_media_to_info(rec: &StoredMediaRecord) -> MessageMediaInfo {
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

fn media_type_for_kind(kind: ChatMediaKind) -> Option<MediaType> {
    match kind {
        ChatMediaKind::Image => Some(MediaType::Image),
        ChatMediaKind::Sticker => Some(MediaType::Sticker),
        ChatMediaKind::Video => Some(MediaType::Video),
        ChatMediaKind::Audio => Some(MediaType::Audio),
        ChatMediaKind::Document => Some(MediaType::Document),
        _ => None,
    }
}

fn media_body_label(kind: ChatMediaKind, caption: Option<&str>) -> String {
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

fn media_body_label_for_rec(rec: &StoredMediaRecord) -> String {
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

fn sanitize_file_name(name: &str) -> String {
    let base = Path::new(name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("documento");
    let mut safe = String::with_capacity(base.len());
    for c in base.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
            safe.push(c);
        } else if c.is_alphanumeric() {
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

fn target_document_path(message_id: &str, mimetype: &str, file_name: Option<&str>) -> PathBuf {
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

fn infer_audio_mimetype(path: &Path) -> String {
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

struct InFlightMediaGuard {
    set: Arc<Mutex<HashSet<(String, String)>>>,
    key: (String, String),
}

impl Drop for InFlightMediaGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.set.lock() {
            g.remove(&self.key);
        }
    }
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
    let in_flight_media: Arc<Mutex<HashSet<(String, String)>>> =
        Arc::new(Mutex::new(HashSet::new()));
    let in_flight_status_media: Arc<Mutex<HashSet<String>>> =
        Arc::new(Mutex::new(HashSet::new()));
    let in_flight_channel_media: Arc<Mutex<HashSet<(String, String)>>> =
        Arc::new(Mutex::new(HashSet::new()));
    let user_media_sem = Arc::new(Semaphore::new(6));
    let bg_media_sem = Arc::new(Semaphore::new(6));

    // Backfill em background de mídias antigas que já possuem raw_proto em zap_messages.db
    spawn_media_backfill_task(storage.clone(), evt_tx.clone());

    let mut current_bot = start_bot(
        storage.clone(),
        evt_tx.clone(),
        active_client.clone(),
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
            WaCommand::DownloadMedia {
                chat_jid,
                message_id,
            } => {
                let Some(client) = active_client.lock().ok().and_then(|g| g.clone()) else {
                    continue;
                };
                let storage_dl = storage.clone();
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
                let evt_g = evt_tx.clone();
                tokio::spawn(async move {
                    update_group_subject_task(client, storage_g, evt_g, group_jid, subject).await;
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
                let evt_g = evt_tx.clone();
                tokio::spawn(async move {
                    update_group_description_task(client, storage_g, evt_g, group_jid, description)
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
                let evt_g = evt_tx.clone();
                tokio::spawn(async move {
                    update_group_participant_task(
                        client,
                        storage_g,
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
                    evt_tx.clone(),
                    active_client.clone(),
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
                if let Ok(store) = storage.lock() {
                    let _ = store.mark_status_viewed(&status_id, now);
                }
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
                let evt_c = evt_tx.clone();
                let in_flight_c = in_flight_status_media.clone();
                let sem_c = user_media_sem.clone();
                tokio::spawn(async move {
                    handle_download_status_media(
                        client,
                        storage_c,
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
                let evt_c = evt_tx.clone();
                let in_flight_c = in_flight_channel_media.clone();
                let sem_c = bg_media_sem.clone();
                tokio::spawn(async move {
                    handle_load_channel_posts(
                        client,
                        storage_c,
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
                let evt_c = evt_tx.clone();
                let in_flight_c = in_flight_channel_media.clone();
                let sem_c = user_media_sem.clone();
                tokio::spawn(async move {
                    handle_download_channel_media(
                        client,
                        storage_c,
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
    in_flight_status_media: Arc<Mutex<HashSet<String>>>,
    bg_media_sem: Arc<Semaphore>,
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
    let in_flight_status_conn = in_flight_status_media.clone();
    let bg_sem_conn = bg_media_sem.clone();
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
            let storage = storage_conn.clone();
            let sync_flag = sync_flag_conn.clone();
            let refresh_notify = refresh_notify_conn.clone();
            let in_flight_status = in_flight_status_conn.clone();
            let bg_sem = bg_sem_conn.clone();
            async move {
                tracing::info!("WhatsApp conectado com sucesso");
                if let Ok(mut guard) = slot.lock() {
                    *guard = Some(client.clone());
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
                        sync_metadata_and_avatars(client, storage, evt, refresh_notify).await;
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
            let in_flight_status = in_flight_status_events.clone();
            let bg_sem = bg_sem_events.clone();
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

fn spawn_media_backfill_task(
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

fn friendly_download_error(err: &whatsapp_rust::download::ClientDownloadError) -> String {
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

async fn download_media_once(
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

async fn download_media_task(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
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

            if let Ok(store) = storage.lock() {
                let _ = store.update_message_media_local_path(
                    &chat_jid,
                    &message_id,
                    &local_path,
                    None,
                );
                if new_waveform.is_some() {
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
            }
            let _ = evt_tx.send(WaEvent::MediaStateUpdated {
                chat_jid: chat_jid.clone(),
                message_id: message_id.clone(),
                media: crypto.to_media_info(MediaDownloadState::Ready),
            });

            if needs_poster {
                let storage_bg = storage.clone();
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
                        if let Ok(store) = storage_bg.lock() {
                            let _ = store.update_message_media_local_path(
                                &chat_jid_bg,
                                &message_id_bg,
                                &vpath_bg,
                                Some(&poster),
                            );
                        }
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
            if let Ok(store) = storage.lock() {
                let _ = store.update_message_media_error(&chat_jid, &message_id, Some(&err_msg));
            }
            let _ = evt_tx.send(WaEvent::MediaStateUpdated {
                chat_jid,
                message_id,
                media: crypto.to_media_info(MediaDownloadState::Failed(err_msg)),
            });
        }
    }
}

async fn request_old_media_from_phone_task(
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

async fn fetch_older_history_task(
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

fn persist_and_emit_sent_media(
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

async fn send_image_task(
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

async fn send_sticker_task(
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
async fn send_video_task(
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
async fn send_audio_task(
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

async fn send_document_task(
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

#[allow(clippy::too_many_arguments)]
async fn send_reaction_task(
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

async fn edit_message_task(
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

async fn mark_chat_read_task(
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

async fn mark_audio_played_task(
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

async fn create_poll_task(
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
async fn vote_poll_task(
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

async fn update_group_subject_task(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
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
            fetch_group_info_task(client, storage, evt_tx, group_jid_str).await;
        }
        Err(e) => {
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                "Falha ao atualizar nome do grupo: {}",
                clean_error_for_ui(e)
            )));
        }
    }
}

async fn update_group_description_task(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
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
            fetch_group_info_task(client, storage, evt_tx, group_jid_str).await;
        }
        Err(e) => {
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                "Falha ao atualizar descrição do grupo: {}",
                clean_error_for_ui(e)
            )));
        }
    }
}

async fn update_group_participant_task(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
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
            fetch_group_info_task(client, storage, evt_tx, group_jid_str).await;
        }
        Err(e) => {
            let _ = evt_tx.send(WaEvent::ChatActionFeedback(format!(
                "Falha ao atualizar membro ({display}): {}",
                clean_error_for_ui(e)
            )));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_direct_path_prefers_explicit_then_url_path() {
        assert_eq!(
            extract_direct_path(Some("/v/t62/abc"), Some("https://mmg.whatsapp.net/other")),
            Some("/v/t62/abc".to_string())
        );
        assert_eq!(
            extract_direct_path(None, Some("https://mmg.whatsapp.net/v/t62/xyz?token=1")),
            Some("/v/t62/xyz?token=1".to_string())
        );
        assert_eq!(extract_direct_path(Some(""), Some("")), None);
    }

    #[test]
    fn extract_media_from_proto_covers_image_sticker_lottie_video_ptv() {
        let key32 = vec![1u8; 32];
        let sha32 = vec![2u8; 32];
        let enc32 = vec![3u8; 32];

        // Image
        let mut img = wa::message::ImageMessage::default();
        img.url = Some("https://mmg.whatsapp.net/v/t62/img".into());
        img.mimetype = Some("image/jpeg".into());
        img.media_key = Some(key32.clone());
        img.file_sha256 = Some(sha32.clone());
        img.file_enc_sha256 = Some(enc32.clone());
        img.file_length = Some(1234);
        img.width = Some(800);
        img.height = Some(600);
        img.caption = Some("legenda".into());
        let mut msg = wa::Message::default();
        msg.image_message = MessageField::some(img);
        let rec = extract_media_from_proto("c@s.whatsapp.net", "m1", &msg).unwrap();
        assert_eq!(rec.kind, ChatMediaKind::Image);
        assert_eq!(rec.direct_path.as_deref(), Some("/v/t62/img"));
        assert_eq!(rec.caption.as_deref(), Some("legenda"));
        assert_eq!(rec.width, Some(800));
        assert_eq!(rec.height, Some(600));
        assert_eq!(
            stored_media_to_info(&rec).download_state,
            MediaDownloadState::NotDownloaded
        );

        // Sticker
        let mut stk = wa::message::StickerMessage::default();
        stk.direct_path = Some("/v/t62/stk".into());
        stk.is_animated = Some(false);
        let mut msg = wa::Message::default();
        msg.sticker_message = MessageField::some(stk.clone());
        let rec = extract_media_from_proto("c@s.whatsapp.net", "m2", &msg).unwrap();
        assert_eq!(rec.kind, ChatMediaKind::Sticker);
        assert!(!rec.is_animated);
        assert_eq!(
            stored_media_to_info(&rec).download_state,
            MediaDownloadState::NeedsPhoneSync
        );

        // Lottie sticker wrapping sticker_message
        let mut inner = wa::Message::default();
        inner.sticker_message = MessageField::some(stk);
        let mut lottie = wa::message::FutureProofMessage::default();
        lottie.message = MessageField::some(inner);
        let mut msg = wa::Message::default();
        msg.lottie_sticker_message = MessageField::some(lottie);
        let rec = extract_media_from_proto("c@s.whatsapp.net", "m3", &msg).unwrap();
        assert_eq!(rec.kind, ChatMediaKind::Sticker);
        assert!(rec.is_animated);

        // Video
        let mut vid = wa::message::VideoMessage::default();
        vid.direct_path = Some("/v/t62/vid".into());
        vid.seconds = Some(15);
        vid.gif_playback = Some(true);
        vid.caption = Some("clip".into());
        let mut msg = wa::Message::default();
        msg.video_message = MessageField::some(vid.clone());
        let rec = extract_media_from_proto("c@s.whatsapp.net", "m4", &msg).unwrap();
        assert_eq!(rec.kind, ChatMediaKind::Video);
        assert_eq!(rec.duration_secs, Some(15));
        assert!(rec.is_gif);
        assert_eq!(rec.caption.as_deref(), Some("clip"));

        // PTV
        let mut msg = wa::Message::default();
        msg.ptv_message = MessageField::some(vid);
        let rec = extract_media_from_proto("c@s.whatsapp.net", "m5", &msg).unwrap();
        assert_eq!(rec.kind, ChatMediaKind::Video);
        assert_eq!(rec.duration_secs, Some(15));

        // Non-media
        let msg = wa::Message::text("olá");
        assert!(extract_media_from_proto("c@s.whatsapp.net", "m6", &msg).is_none());
    }

    #[test]
    fn media_body_label_matches_portuguese_prefixes() {
        assert_eq!(media_body_label(ChatMediaKind::Image, None), "[Imagem]");
        assert_eq!(
            media_body_label(ChatMediaKind::Image, Some("oi")),
            "[Imagem] oi"
        );
        assert_eq!(media_body_label(ChatMediaKind::Sticker, None), "[Figurinha]");
        assert_eq!(
            media_body_label(ChatMediaKind::Video, Some("  ")),
            "[Vídeo]"
        );
        assert_eq!(
            media_body_label(ChatMediaKind::Video, Some("gol")),
            "[Vídeo] gol"
        );
        assert_eq!(media_body_label(ChatMediaKind::Audio, None), "[Áudio]");
        assert_eq!(
            media_body_label(ChatMediaKind::Document, Some("contrato")),
            "[Documento] contrato"
        );
        assert_eq!(
            media_body_label(ChatMediaKind::Document, None),
            "[Documento]"
        );
    }

    #[test]
    fn extract_media_from_proto_covers_audio_and_document() {
        let key32 = vec![10u8; 32];
        let sha32 = vec![20u8; 32];
        let enc32 = vec![30u8; 32];
        let wave = vec![5u8, 40, 80, 100, 20];

        // Audio
        let mut aud = wa::message::AudioMessage::default();
        aud.direct_path = Some("/v/t62/aud".into());
        aud.mimetype = Some("audio/ogg; codecs=opus".into());
        aud.media_key = Some(key32.clone());
        aud.file_sha256 = Some(sha32.clone());
        aud.file_enc_sha256 = Some(enc32.clone());
        aud.file_length = Some(9876);
        aud.seconds = Some(17);
        aud.waveform = Some(wave.clone());
        let mut msg = wa::Message::default();
        msg.audio_message = MessageField::some(aud);
        let rec = extract_media_from_proto("c@s.whatsapp.net", "ma1", &msg).unwrap();
        assert_eq!(rec.kind, ChatMediaKind::Audio);
        assert_eq!(rec.mimetype, "audio/ogg; codecs=opus");
        assert_eq!(rec.duration_secs, Some(17));
        assert_eq!(rec.file_length, Some(9876));
        assert_eq!(rec.waveform.as_deref(), Some(wave.as_slice()));
        let info = stored_media_to_info(&rec);
        assert_eq!(info.download_state, MediaDownloadState::NotDownloaded);
        assert_eq!(info.waveform.as_deref(), Some(wave.as_slice()));

        // Document (wrapped in document_with_caption_message)
        let mut doc = wa::message::DocumentMessage::default();
        doc.url = Some("https://mmg.whatsapp.net/v/t62/doc".into());
        doc.mimetype = Some("application/pdf".into());
        doc.file_name = Some("contrato_final.pdf".into());
        doc.caption = Some("Segue o PDF".into());
        doc.media_key = Some(key32);
        doc.file_sha256 = Some(sha32);
        doc.file_enc_sha256 = Some(enc32);
        doc.file_length = Some(54321);
        let mut inner = wa::Message::default();
        inner.document_message = MessageField::some(doc);
        let mut wrapper = wa::message::FutureProofMessage::default();
        wrapper.message = MessageField::some(inner);
        let mut msg = wa::Message::default();
        msg.document_with_caption_message = MessageField::some(wrapper);
        let rec = extract_media_from_proto("c@s.whatsapp.net", "md1", &msg).unwrap();
        assert_eq!(rec.kind, ChatMediaKind::Document);
        assert_eq!(rec.direct_path.as_deref(), Some("/v/t62/doc"));
        assert_eq!(rec.mimetype, "application/pdf");
        assert_eq!(rec.file_name.as_deref(), Some("contrato_final.pdf"));
        assert_eq!(rec.caption.as_deref(), Some("Segue o PDF"));
        assert_eq!(rec.file_length, Some(54321));
        assert_eq!(
            media_body_label_for_rec(&rec),
            "[Documento] Segue o PDF"
        );
        let info = stored_media_to_info(&rec);
        assert_eq!(info.file_name.as_deref(), Some("contrato_final.pdf"));
        assert_eq!(info.download_state, MediaDownloadState::NotDownloaded);
    }

    #[test]
    fn extract_reaction_and_edit_info() {
        // Reaction set
        let mut rkey = wa::MessageKey::default();
        rkey.id = Some("TARGET_1".into());
        let mut rx = wa::message::ReactionMessage::default();
        rx.key = MessageField::some(rkey.clone());
        rx.text = Some("👍".into());
        rx.sender_timestamp_ms = Some(1_700_000_123_000);
        let mut msg = wa::Message::default();
        msg.reaction_message = MessageField::some(rx);
        assert_eq!(
            extract_reaction_info(&msg),
            Some(("TARGET_1".to_string(), "👍".to_string(), Some(1_700_000_123_000)))
        );

        // Reaction removal (empty emoji)
        let mut rx_rm = wa::message::ReactionMessage::default();
        rx_rm.key = MessageField::some(rkey.clone());
        rx_rm.text = Some("".into());
        let mut msg_rm = wa::Message::default();
        msg_rm.reaction_message = MessageField::some(rx_rm);
        assert_eq!(
            extract_reaction_info(&msg_rm),
            Some(("TARGET_1".to_string(), String::new(), None))
        );

        // Enc reaction detected safely
        let mut enc_rx = wa::message::EncReactionMessage::default();
        enc_rx.target_message_key = MessageField::some(rkey.clone());
        let mut msg_enc = wa::Message::default();
        msg_enc.enc_reaction_message = MessageField::some(enc_rx);
        assert!(is_enc_reaction_message(&msg_enc));
        assert!(extract_reaction_info(&msg_enc).is_none());

        // Message edit
        let mut edited = wa::Message::default();
        edited.conversation = Some("texto editado".into());
        let mut pm = wa::message::ProtocolMessage::default();
        pm.r#type = Some(wa::message::protocol_message::Type::MESSAGE_EDIT);
        pm.key = MessageField::some(rkey);
        pm.edited_message = MessageField::some(edited);
        pm.timestamp_ms = Some(1_700_000_500_000);
        let mut msg_edit = wa::Message::default();
        msg_edit.protocol_message = MessageField::some(pm);
        assert_eq!(
            extract_edit_info(&msg_edit),
            Some((
                "TARGET_1".to_string(),
                "texto editado".to_string(),
                Some(1_700_000_500_000)
            ))
        );

        // Revoke is NOT an edit
        let mut revoke_pm = wa::message::ProtocolMessage::default();
        revoke_pm.r#type = Some(wa::message::protocol_message::Type::REVOKE);
        let mut msg_revoke = wa::Message::default();
        msg_revoke.protocol_message = MessageField::some(revoke_pm);
        assert!(extract_edit_info(&msg_revoke).is_none());
    }

    #[test]
    fn sanitize_and_target_document_path_stay_safe() {
        let p = target_document_path("MSG/1", "application/pdf", Some("../../evil/relatório:2026.pdf"));
        assert!(p.starts_with(Path::new(media::MEDIA_CACHE_DIR).join("docs")));
        let fname = p.file_name().unwrap().to_string_lossy();
        assert!(fname.contains("relatório_2026.pdf"));
        assert!(!fname.contains(".."));
    }

    #[test]
    fn parse_vcard_phone_and_contact_card() {
        let vcard_waid = "BEGIN:VCARD\nVERSION:3.0\nFN:Maria Silva\nTEL;type=CELL;waid=5511998887777:+55 11 99888-7777\nEND:VCARD";
        assert_eq!(parse_vcard_phone(vcard_waid).as_deref(), Some("5511998887777"));

        let vcard_plain = "BEGIN:VCARD\r\nVERSION:3.0\r\nitem1.TEL:+55 (21) 91234-5678\r\nEND:VCARD";
        assert_eq!(parse_vcard_phone(vcard_plain).as_deref(), Some("5521912345678"));

        assert_eq!(parse_vcard_phone("BEGIN:VCARD\nFN:Sem Tel\nEND:VCARD"), None);

        let mut c = wa::message::ContactMessage::default();
        c.display_name = Some("Maria Silva".into());
        c.vcard = Some(vcard_waid.into());
        let mut msg = wa::Message::default();
        msg.contact_message = MessageField::some(c);
        let card = extract_contact_card(&msg).unwrap();
        assert_eq!(card.display_name, "Maria Silva");
        assert_eq!(card.phone.as_deref(), Some("5511998887777"));
        assert_eq!(extract_message_body(&msg).as_deref(), Some("[Contato] Maria Silva"));
    }

    #[test]
    fn extract_poll_creation_supports_v1_v2_v3() {
        let make_poll = |name: &str, opts: &[&str], sel: u32| {
            let mut p = wa::message::PollCreationMessage::default();
            p.name = Some(name.into());
            p.selectable_options_count = Some(sel);
            p.options = opts
                .iter()
                .map(|o| {
                    let mut opt = wa::message::poll_creation_message::Option::default();
                    opt.option_name = Some((*o).into());
                    opt
                })
                .collect();
            p
        };

        let mut v1 = wa::Message::default();
        v1.poll_creation_message = MessageField::some(make_poll("Almoço?", &["Pizza", "Sushi"], 2));
        assert_eq!(
            extract_poll_creation(&v1),
            Some((
                "Almoço?".to_string(),
                2,
                vec!["Pizza".to_string(), "Sushi".to_string()]
            ))
        );
        assert_eq!(extract_message_body(&v1).as_deref(), Some("[Enquete] Almoço?"));

        let mut v2 = wa::Message::default();
        v2.poll_creation_message_v2 = MessageField::some(make_poll("Dia?", &["Seg", "Ter"], 1));
        assert_eq!(
            extract_poll_creation(&v2),
            Some(("Dia?".to_string(), 1, vec!["Seg".to_string(), "Ter".to_string()]))
        );

        let mut v3 = wa::Message::default();
        v3.poll_creation_message_v3 =
            MessageField::some(make_poll("Horário?", &["10h", "14h", "18h"], 1));
        assert_eq!(
            extract_poll_creation(&v3),
            Some((
                "Horário?".to_string(),
                1,
                vec!["10h".to_string(), "14h".to_string(), "18h".to_string()]
            ))
        );
        assert_eq!(extract_message_body(&v3).as_deref(), Some("[Enquete] Horário?"));
    }

    #[test]
    fn extract_location_and_view_once_detection() {
        let mut loc = wa::message::LocationMessage::default();
        loc.degrees_latitude = Some(-23.55052);
        loc.degrees_longitude = Some(-46.633308);
        loc.name = Some("Praça da Sé".into());
        loc.address = Some("São Paulo, SP".into());
        let mut msg = wa::Message::default();
        msg.location_message = MessageField::some(loc);
        let parsed = extract_location(&msg).unwrap();
        assert!((parsed.latitude - (-23.55052)).abs() < 1e-6);
        assert!((parsed.longitude - (-46.633308)).abs() < 1e-6);
        assert_eq!(parsed.name.as_deref(), Some("Praça da Sé"));
        assert_eq!(parsed.address.as_deref(), Some("São Paulo, SP"));
        assert_eq!(extract_message_body(&msg).as_deref(), Some("[Localização] Praça da Sé"));

        // Plain message is not view-once
        assert!(!is_view_once_message(&msg));

        // view_once_message wrapper
        let mut inner = wa::Message::default();
        inner.image_message = MessageField::some(wa::message::ImageMessage::default());
        let mut vo1 = wa::message::FutureProofMessage::default();
        vo1.message = MessageField::some(inner.clone());
        let mut m1 = wa::Message::default();
        m1.view_once_message = MessageField::some(vo1);
        assert!(is_view_once_message(&m1));

        // view_once_message_v2 wrapper
        let mut vo2 = wa::message::FutureProofMessage::default();
        vo2.message = MessageField::some(inner.clone());
        let mut m2 = wa::Message::default();
        m2.view_once_message_v2 = MessageField::some(vo2);
        assert!(is_view_once_message(&m2));

        // view_once_message_v2_extension wrapper
        let mut vo2e = wa::message::FutureProofMessage::default();
        vo2e.message = MessageField::some(inner);
        let mut m3 = wa::Message::default();
        m3.view_once_message_v2_extension = MessageField::some(vo2e);
        assert!(is_view_once_message(&m3));

        // Flag on inner ImageMessage
        let mut img = wa::message::ImageMessage::default();
        img.view_once = Some(true);
        let mut m4 = wa::Message::default();
        m4.image_message = MessageField::some(img);
        assert!(is_view_once_message(&m4));
    }

    #[test]
    fn call_result_maps_to_expected_call_outcome() {
        use wa::call_log_record::CallResult;
        assert_eq!(
            map_call_result_to_outcome(Some(CallResult::CONNECTED)),
            CallOutcome::Connected
        );
        assert_eq!(
            map_call_result_to_outcome(Some(CallResult::ACCEPTEDELSEWHERE)),
            CallOutcome::Connected
        );
        assert_eq!(
            map_call_result_to_outcome(Some(CallResult::ONGOING)),
            CallOutcome::Connected
        );
        assert_eq!(
            map_call_result_to_outcome(Some(CallResult::REJECTED)),
            CallOutcome::Rejected
        );
        assert_eq!(
            map_call_result_to_outcome(Some(CallResult::CANCELLED)),
            CallOutcome::Cancelled
        );
        assert_eq!(
            map_call_result_to_outcome(Some(CallResult::MISSED)),
            CallOutcome::Missed
        );
        assert_eq!(
            map_call_result_to_outcome(Some(CallResult::ABANDONED)),
            CallOutcome::Missed
        );
        assert_eq!(
            map_call_result_to_outcome(Some(CallResult::UNAVAILABLE)),
            CallOutcome::Unavailable
        );
        assert_eq!(
            map_call_result_to_outcome(Some(CallResult::FAILED)),
            CallOutcome::Unavailable
        );
        assert_eq!(map_call_result_to_outcome(None), CallOutcome::Unavailable);
    }

    #[test]
    fn parse_call_log_record_resolves_peer_and_direction() {
        let my_jids = vec![
            "5511999990000@s.whatsapp.net".to_string(),
            "111222333@lid".to_string(),
        ];

        // Incoming DM call
        let mut inc = wa::CallLogRecord::default();
        inc.call_id = Some("c1".into());
        inc.call_creator_jid = Some("5511888881111@s.whatsapp.net".into());
        inc.is_video = Some(true);
        inc.call_result = Some(wa::call_log_record::CallResult::MISSED);
        inc.start_time = Some(1_700_000_100);
        inc.duration = Some(0);
        let parsed = parse_call_log_record(&inc, None, None, None, &my_jids).unwrap();
        assert_eq!(parsed.call_id, "c1");
        assert_eq!(parsed.peer_jid, "5511888881111@s.whatsapp.net");
        assert!(!parsed.from_me);
        assert!(!parsed.is_group);
        assert!(parsed.is_video);
        assert_eq!(parsed.outcome, CallOutcome::Missed);

        // Outgoing DM call picks first non-own participant
        let mut out = wa::CallLogRecord::default();
        out.call_id = Some("c2".into());
        out.call_creator_jid = Some("111222333@lid".into());
        out.call_result = Some(wa::call_log_record::CallResult::CONNECTED);
        out.start_time = Some(1_700_000_200);
        out.duration = Some(42);
        let mut p_me = wa::call_log_record::ParticipantInfo::default();
        p_me.user_jid = Some("5511999990000@s.whatsapp.net".into());
        let mut p_peer = wa::call_log_record::ParticipantInfo::default();
        p_peer.user_jid = Some("5521777772222:1@s.whatsapp.net".into());
        out.participants = vec![p_me, p_peer];
        let parsed_out = parse_call_log_record(&out, None, None, None, &my_jids).unwrap();
        assert!(parsed_out.from_me);
        assert_eq!(parsed_out.peer_jid, "5521777772222@s.whatsapp.net");
        assert_eq!(parsed_out.duration_secs, 42);
        assert_eq!(parsed_out.outcome, CallOutcome::Connected);

        // Group call uses group_jid
        let mut grp = wa::CallLogRecord::default();
        grp.group_jid = Some("120363000000@g.us".into());
        grp.call_result = Some(wa::call_log_record::CallResult::CANCELLED);
        let parsed_grp =
            parse_call_log_record(&grp, Some("c3"), Some("5511999990000@s.whatsapp.net"), Some(true), &my_jids)
                .unwrap();
        assert!(parsed_grp.is_group);
        assert_eq!(parsed_grp.peer_jid, "120363000000@g.us");
        assert_eq!(parsed_grp.outcome, CallOutcome::Cancelled);
    }

    #[test]
    fn extract_status_text_image_video_and_skips_noise() {
        // Text status with bg_argb
        let mut ext = wa::message::ExtendedTextMessage::default();
        ext.text = Some("  Bom dia!  ".into());
        ext.background_argb = Some(0xFF1E_6E4F);
        let mut text_msg = wa::Message::default();
        text_msg.extended_text_message = MessageField::some(ext);
        let st_text = extract_status_from_proto(
            "st1",
            "5511888881111:2@s.whatsapp.net",
            false,
            1_700_000_000,
            &text_msg,
            None,
            false,
        )
        .unwrap();
        assert_eq!(st_text.kind, StatusMediaKind::Text);
        assert_eq!(st_text.body, "Bom dia!");
        assert_eq!(st_text.bg_argb, Some(0xFF1E_6E4F));
        assert_eq!(st_text.sender_jid, "5511888881111@s.whatsapp.net");

        // Image status with caption & crypto
        let mut img = wa::message::ImageMessage::default();
        img.caption = Some("Olha essa foto".into());
        img.mimetype = Some("image/jpeg".into());
        img.direct_path = Some("/v/t62/img".into());
        img.media_key = Some(vec![7u8; 32]);
        img.file_sha256 = Some(vec![8u8; 32]);
        img.file_enc_sha256 = Some(vec![9u8; 32]);
        img.file_length = Some(1234);
        let mut img_msg = wa::Message::default();
        img_msg.image_message = MessageField::some(img);
        let st_img = extract_status_from_proto(
            "st2",
            "5511888881111@s.whatsapp.net",
            false,
            1_700_000_010,
            &img_msg,
            None,
            false,
        )
        .unwrap();
        assert_eq!(st_img.kind, StatusMediaKind::Image);
        assert_eq!(st_img.body, "Olha essa foto");
        assert_eq!(st_img.direct_path.as_deref(), Some("/v/t62/img"));
        assert_eq!(st_img.media_key.as_deref(), Some(&[7u8; 32][..]));

        // Video status
        let mut vid = wa::message::VideoMessage::default();
        vid.caption = Some("Clipe curto".into());
        vid.mimetype = Some("video/mp4".into());
        vid.direct_path = Some("/v/t62/vid".into());
        let mut vid_msg = wa::Message::default();
        vid_msg.video_message = MessageField::some(vid);
        let st_vid = extract_status_from_proto(
            "st3",
            "5511888881111@s.whatsapp.net",
            false,
            1_700_000_020,
            &vid_msg,
            None,
            false,
        )
        .unwrap();
        assert_eq!(st_vid.kind, StatusMediaKind::Video);
        assert_eq!(st_vid.body, "Clipe curto");
        assert_eq!(st_vid.mimetype.as_deref(), Some("video/mp4"));

        // Skip revoke
        let mut rev_proto = wa::message::ProtocolMessage::default();
        rev_proto.r#type = Some(wa::message::protocol_message::Type::REVOKE);
        let mut rev_key = wa::MessageKey::default();
        rev_key.id = Some("st1".into());
        rev_proto.key = MessageField::some(rev_key);
        let mut rev_msg = wa::Message::default();
        rev_msg.protocol_message = MessageField::some(rev_proto);
        assert!(
            extract_status_from_proto("st4", "5511888881111@s.whatsapp.net", false, 1, &rev_msg, None, false)
                .is_none()
        );

        // Skip reaction
        let mut rx = wa::message::ReactionMessage::default();
        let mut rx_key = wa::MessageKey::default();
        rx_key.id = Some("st1".into());
        rx.key = MessageField::some(rx_key);
        rx.text = Some("🔥".into());
        let mut rx_msg = wa::Message::default();
        rx_msg.reaction_message = MessageField::some(rx);
        assert!(
            extract_status_from_proto("st5", "5511888881111@s.whatsapp.net", false, 1, &rx_msg, None, false)
                .is_none()
        );

        // Skip empty
        let empty = wa::Message::default();
        assert!(
            extract_status_from_proto("st6", "5511888881111@s.whatsapp.net", false, 1, &empty, None, false)
                .is_none()
        );
    }

    #[test]
    fn parse_newsletter_post_extracts_hd_media_metadata() {
        let sha_img = vec![11u8; 32];
        let mut img = wa::message::ImageMessage::default();
        img.caption = Some("Foto HD".into());
        img.direct_path = Some("/v/t62/ch_img".into());
        img.file_sha256 = Some(sha_img.clone());
        img.file_length = Some(245_760);
        img.mimetype = Some("image/jpeg".into());
        let mut img_proto = wa::Message::default();
        img_proto.image_message = MessageField::some(img);
        let nl_img = NewsletterMessage::builder()
            .message_id(MessageId::new("NL_IMG_1").unwrap())
            .server_id(101)
            .timestamp(1_700_000_100)
            .message_type(whatsapp_rust::NewsletterMessageType::Media)
            .edit(EditAttribute::Empty)
            .is_sender(false)
            .is_wamo_sub(false)
            .message(img_proto)
            .media_type(NewsletterMediaType::Image)
            .build();
        let parsed_img = parse_newsletter_post("120363000@newsletter", &nl_img).unwrap();
        assert_eq!(parsed_img.media_kind, Some(ChatMediaKind::Image));
        assert_eq!(parsed_img.direct_path.as_deref(), Some("/v/t62/ch_img"));
        assert_eq!(parsed_img.file_sha256.as_deref(), Some(sha_img.as_slice()));
        assert_eq!(parsed_img.file_length, Some(245_760));
        assert_eq!(parsed_img.mimetype.as_deref(), Some("image/jpeg"));

        // Video using url fallback (relative path preserved)
        let sha_vid = vec![22u8; 32];
        let mut vid = wa::message::VideoMessage::default();
        vid.caption = Some("Vídeo canal".into());
        vid.url = Some("https://mmg.whatsapp.net/v/t62/ch_vid?ccb=11-4".into());
        vid.file_sha256 = Some(sha_vid.clone());
        vid.file_length = Some(1_048_576);
        vid.mimetype = Some("video/mp4".into());
        let mut vid_proto = wa::Message::default();
        vid_proto.video_message = MessageField::some(vid);
        let nl_vid = NewsletterMessage::builder()
            .message_id(MessageId::new("NL_VID_1").unwrap())
            .server_id(102)
            .timestamp(1_700_000_200)
            .message_type(whatsapp_rust::NewsletterMessageType::Media)
            .edit(EditAttribute::Empty)
            .is_sender(false)
            .is_wamo_sub(false)
            .message(vid_proto)
            .media_type(NewsletterMediaType::Video)
            .build();
        let parsed_vid = parse_newsletter_post("120363000@newsletter", &nl_vid).unwrap();
        assert_eq!(parsed_vid.media_kind, Some(ChatMediaKind::Video));
        assert_eq!(
            parsed_vid.direct_path.as_deref(),
            Some("/v/t62/ch_vid?ccb=11-4")
        );
        assert_eq!(parsed_vid.file_sha256.as_deref(), Some(sha_vid.as_slice()));
        assert_eq!(parsed_vid.file_length, Some(1_048_576));
        assert_eq!(parsed_vid.mimetype.as_deref(), Some("video/mp4"));

        // Document
        let sha_doc = vec![33u8; 32];
        let mut doc = wa::message::DocumentMessage::default();
        doc.direct_path = Some("/v/t62/ch_doc".into());
        doc.file_sha256 = Some(sha_doc.clone());
        doc.file_length = Some(99_000);
        doc.mimetype = Some("application/pdf".into());
        let mut doc_proto = wa::Message::default();
        doc_proto.document_message = MessageField::some(doc);
        let nl_doc = NewsletterMessage::builder()
            .message_id(MessageId::new("NL_DOC_1").unwrap())
            .server_id(103)
            .timestamp(1_700_000_300)
            .message_type(whatsapp_rust::NewsletterMessageType::Media)
            .edit(EditAttribute::Empty)
            .is_sender(false)
            .is_wamo_sub(false)
            .message(doc_proto)
            .media_type(NewsletterMediaType::Document)
            .build();
        let parsed_doc = parse_newsletter_post("120363000@newsletter", &nl_doc).unwrap();
        assert_eq!(parsed_doc.media_kind, Some(ChatMediaKind::Document));
        assert_eq!(parsed_doc.direct_path.as_deref(), Some("/v/t62/ch_doc"));
        assert_eq!(parsed_doc.file_sha256.as_deref(), Some(sha_doc.as_slice()));
        assert_eq!(parsed_doc.file_length, Some(99_000));
        assert_eq!(parsed_doc.mimetype.as_deref(), Some("application/pdf"));
    }

    #[test]
    fn toggle_channel_reaction_counts_updates_cleanly() {
        let base = vec![("👍".to_string(), 3), ("❤️".to_string(), 1)];

        // Add new reaction
        let added = toggle_channel_reaction_counts(&base, None, Some("🔥"));
        assert_eq!(
            added,
            vec![
                ("👍".to_string(), 3),
                ("❤️".to_string(), 1),
                ("🔥".to_string(), 1)
            ]
        );

        // Switch reaction from count 1 -> removes old entry, increments existing
        let switched = toggle_channel_reaction_counts(&base, Some("❤️"), Some("👍"));
        assert_eq!(switched, vec![("👍".to_string(), 4)]);

        // Remove reaction with count > 1
        let dec = toggle_channel_reaction_counts(&base, Some("👍"), None);
        assert_eq!(dec, vec![("👍".to_string(), 2), ("❤️".to_string(), 1)]);

        // No-op when same emoji
        let same = toggle_channel_reaction_counts(&base, Some("👍"), Some("👍"));
        assert_eq!(same, base);

        // Remove missing reaction is safe
        let missing = toggle_channel_reaction_counts(&base, Some("😂"), None);
        assert_eq!(missing, base);
    }
}
