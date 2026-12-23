use std::collections::HashSet;
use std::path::Path;

use chrono::{Local, TimeZone, Utc};
use iced::widget::{scrollable, text_editor};
use iced::{Color, Task};

use crate::icons;
use crate::models::{
    ChatMediaKind, ChatMessage, MediaDownloadState, MessageMediaInfo, MessageReceiptStatus,
    PreviewMediaBadge, display_name_from_jid,
};

use super::state::{ChatFilter, Message, RailSection, SendPreviewKind};
use super::theme::WA_GREEN;
use super::{
    EDIT_WINDOW_SECS, MAX_ACTIVE_ANIMATED_STICKERS, MAX_INLINE_IMAGE_DECODE_SIDE,
    MAX_STICKER_DECODE_SIDE, MAX_THUMB_DECODE_SIDE, MAX_VISIBLE_STICKER_SCAN,
};

pub fn preview_badge_label(badge: PreviewMediaBadge) -> &'static str {
    match badge {
        PreviewMediaBadge::Photo => "Foto",
        PreviewMediaBadge::Video => "Vídeo",
        PreviewMediaBadge::Sticker => "Figurinha",
        PreviewMediaBadge::Audio => "Áudio",
        PreviewMediaBadge::Document => "Documento",
        PreviewMediaBadge::Poll => "Enquete",
        PreviewMediaBadge::Location => "Localização",
        PreviewMediaBadge::Contact => "Contato",
    }
}

pub(super) fn preview_badge_icon(badge: PreviewMediaBadge) -> &'static [u8] {
    match badge {
        PreviewMediaBadge::Photo => icons::PREVIEW_PHOTO,
        PreviewMediaBadge::Video => icons::PREVIEW_VIDEO,
        PreviewMediaBadge::Sticker => icons::PREVIEW_STICKER,
        PreviewMediaBadge::Audio => icons::PREVIEW_AUDIO,
        PreviewMediaBadge::Document => icons::PREVIEW_DOC,
        PreviewMediaBadge::Poll => icons::POLL,
        PreviewMediaBadge::Location => icons::MAP_PIN,
        PreviewMediaBadge::Contact => icons::USER_CARD,
    }
}

pub(super) fn section_for_chat_filter(filter: ChatFilter) -> RailSection {
    if filter == ChatFilter::Archived {
        RailSection::Archived
    } else {
        RailSection::Chats
    }
}

pub(super) fn filter_for_rail_section(section: RailSection, current: ChatFilter) -> ChatFilter {
    match section {
        RailSection::Archived => ChatFilter::Archived,
        RailSection::Chats if current == ChatFilter::Archived => ChatFilter::All,
        _ => current,
    }
}

pub(super) fn safe_display_name(name: &str, fallback_jid: &str) -> String {
    let trimmed = name.trim();
    if !trimmed.is_empty() && !trimmed.contains("@lid") {
        return trimmed.to_string();
    }
    let cleaned = fallback_jid.replace("@lid", "");
    let fallback = display_name_from_jid(&cleaned);
    if fallback.contains("@lid") || fallback.trim().is_empty() {
        "Contato".to_string()
    } else {
        fallback
    }
}

pub(super) fn format_subscriber_count(count: u64) -> String {
    if count >= 1_000_000 {
        let formatted = format!("{:.1}", count as f64 / 1_000_000.0).replace('.', ",");
        let trimmed = formatted.strip_suffix(",0").unwrap_or(&formatted);
        format!("{trimmed} mi seguidores")
    } else if count >= 1_000 {
        let formatted = format!("{:.1}", count as f64 / 1_000.0).replace('.', ",");
        let trimmed = formatted.strip_suffix(",0").unwrap_or(&formatted);
        format!("{trimmed} mil seguidores")
    } else if count == 1 {
        "1 seguidor".to_string()
    } else if count > 0 {
        format!("{count} seguidores")
    } else {
        "Canal".to_string()
    }
}

pub(super) fn format_compact_count(count: u64) -> String {
    if count >= 1_000_000 {
        format!("{:.1}M", count as f64 / 1_000_000.0)
    } else if count >= 1_000 {
        format!("{:.1}K", count as f64 / 1_000.0)
    } else {
        count.to_string()
    }
}

pub(super) fn format_bytes_human(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub(super) fn extract_mention_query(text_before_cursor: &str) -> Option<(usize, String)> {
    let at_pos = text_before_cursor.rfind('@')?;
    let query = &text_before_cursor[at_pos + 1..];
    if query.chars().any(char::is_whitespace) {
        return None;
    }
    if at_pos > 0 {
        let prev = text_before_cursor[..at_pos].chars().next_back()?;
        if !prev.is_whitespace() && !matches!(prev, '(' | '[' | '{' | '"' | '\'' | '\n') {
            return None;
        }
    }
    Some((at_pos, query.to_string()))
}

pub(super) fn extract_text_before_cursor(content: &text_editor::Content) -> String {
    let pos = content.cursor().position;
    let mut out = String::new();
    for (idx, line) in content.lines().enumerate() {
        if idx < pos.line {
            out.push_str(line.text.as_ref());
            out.push('\n');
        } else if idx == pos.line {
            let prefix: String = line.text.chars().take(pos.column).collect();
            out.push_str(&prefix);
            break;
        }
    }
    out
}

pub(super) fn is_album_eligible(msg: &ChatMessage) -> bool {
    if msg.is_deleted
        || msg.is_view_once
        || msg.quoted_id.is_some()
        || msg.quoted_body.is_some()
        || msg.poll.is_some()
        || msg.contact_card.is_some()
        || msg.location.is_some()
    {
        return false;
    }
    let Some(ref media) = msg.media else {
        return false;
    };
    if media.kind != ChatMediaKind::Image {
        return false;
    }
    let has_caption = media
        .caption
        .as_deref()
        .map(str::trim)
        .is_some_and(|c| !c.is_empty());
    if has_caption {
        return false;
    }
    let body_trimmed = msg.body.trim();
    body_trimmed.is_empty()
        || body_trimmed.eq_ignore_ascii_case("[imagem]")
        || body_trimmed.eq_ignore_ascii_case("imagem")
        || body_trimmed.eq_ignore_ascii_case("foto")
        || body_trimmed.eq_ignore_ascii_case("[foto]")
}

#[derive(Debug)]
pub(super) enum MessageDisplayItem<'a> {
    Single(&'a ChatMessage),
    Album(Vec<&'a ChatMessage>),
}

pub(super) fn group_messages_for_display<'a>(messages: &[&'a ChatMessage]) -> Vec<MessageDisplayItem<'a>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < messages.len() {
        if is_album_eligible(messages[i]) {
            let sender = messages[i].sender.as_str();
            let from_me = messages[i].from_me;
            let mut end = i + 1;
            while end < messages.len()
                && is_album_eligible(messages[end])
                && messages[end].sender == sender
                && messages[end].from_me == from_me
                && (messages[end].timestamp - messages[end - 1].timestamp).abs() <= 60
            {
                end += 1;
            }
            let run_len = end - i;
            if run_len >= 3 {
                out.push(MessageDisplayItem::Album(messages[i..end].to_vec()));
                i = end;
                continue;
            }
        }
        out.push(MessageDisplayItem::Single(messages[i]));
        i += 1;
    }
    out
}

pub(super) fn compute_quote_jump_offset(messages: &[ChatMessage], target_id: &str) -> Option<f32> {
    let idx = messages.iter().position(|m| m.id == target_id)?;
    if messages.len() <= 1 {
        return Some(0.0);
    }
    let dist_from_bottom = (messages.len() - 1 - idx) as f32 / (messages.len() - 1) as f32;
    Some(dist_from_bottom.clamp(0.0, 1.0))
}

pub(super) fn open_url_in_browser(url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err(format!("URL inválida: {trimmed}"));
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || matches!(c, '"' | '\r' | '\n'))
    {
        return Err("URL contém caracteres inválidos.".to_string());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("cmd")
            .args(["/C", "start", "", trimmed])
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(trimmed)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(trimmed)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

pub(super) fn filter_mention_candidates(
    participants: &[(String, String)],
    query: &str,
) -> Vec<(String, String)> {
    let q = query.trim().to_lowercase();
    participants
        .iter()
        .filter(|(_, name)| !name.trim().is_empty() && !name.contains("@lid"))
        .filter(|(_, name)| q.is_empty() || name.to_lowercase().contains(&q))
        .take(6)
        .cloned()
        .collect()
}

pub(super) fn collect_media_decode_targets(media: &MessageMediaInfo, out: &mut Vec<(String, u32)>) {
    let local_side = if media.kind == ChatMediaKind::Sticker {
        MAX_STICKER_DECODE_SIDE
    } else {
        MAX_INLINE_IMAGE_DECODE_SIDE
    };
    if media.download_state == MediaDownloadState::Ready
        && matches!(media.kind, ChatMediaKind::Image | ChatMediaKind::Sticker)
        && let Some(ref lp) = media.local_path
        && !lp.is_empty()
    {
        out.push((lp.clone(), local_side));
    }
    if let Some(ref tp) = media.thumb_path
        && !tp.is_empty()
    {
        out.push((tp.clone(), MAX_THUMB_DECODE_SIDE));
    }
}

pub(super) fn decode_media_to_rgba(path: &str, max_side: u32) -> Result<(u32, u32, Vec<u8>), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read {path}: {e}"))?;
    let img = ::image::load_from_memory(&bytes).map_err(|e| format!("decode {path}: {e}"))?;
    let img = if img.width().max(img.height()) > max_side {
        img.resize(max_side, max_side, ::image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    Ok((w, h, rgba.into_raw()))
}

pub(super) fn decode_circular_avatar_to_rgba(path: &str, size: u32) -> Result<(u32, u32, Vec<u8>), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read avatar {path}: {e}"))?;
    let img =
        ::image::load_from_memory(&bytes).map_err(|e| format!("decode avatar {path}: {e}"))?;
    let circular = crate::avatars::make_circular_avatar(img, size);
    let (w, h) = circular.dimensions();
    Ok((w, h, circular.into_raw()))
}

pub(super) fn select_active_animated_sticker_paths(msgs: &[ChatMessage]) -> HashSet<String> {
    let mut out = HashSet::new();
    for m in msgs.iter().rev().take(MAX_VISIBLE_STICKER_SCAN) {
        if m.is_deleted {
            continue;
        }
        let Some(media) = m.media.as_ref() else {
            continue;
        };
        if media.kind == ChatMediaKind::Sticker
            && media.is_animated
            && media.download_state == MediaDownloadState::Ready
            && let Some(ref lp) = media.local_path
            && !lp.is_empty()
        {
            out.insert(lp.clone());
            if out.len() >= MAX_ACTIVE_ANIMATED_STICKERS {
                break;
            }
        }
    }
    out
}

pub(super) fn chat_scroll_id() -> iced::widget::Id {
    iced::widget::Id::new(super::CHAT_SCROLL_ID)
}

pub(super) fn sidebar_search_id() -> iced::widget::Id {
    iced::widget::Id::new(super::SIDEBAR_SEARCH_ID)
}

pub(super) fn chat_search_id() -> iced::widget::Id {
    iced::widget::Id::new(super::CHAT_SEARCH_ID)
}

pub(super) fn in_chat_search_matches(messages: &[ChatMessage], query: &str) -> Vec<String> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    messages
        .iter()
        .filter(|m| {
            !m.is_deleted
                && (m.body.to_lowercase().contains(&needle)
                    || m.sender_name.to_lowercase().contains(&needle)
                    || m.media
                        .as_ref()
                        .and_then(|mi| mi.caption.as_deref())
                        .is_some_and(|c| c.to_lowercase().contains(&needle)))
        })
        .map(|m| m.id.clone())
        .collect()
}

pub(super) fn next_lightbox_zoom(current: f32) -> f32 {
    if current < 1.25 {
        1.5
    } else if current < 1.75 {
        2.0
    } else {
        1.0
    }
}

pub(super) fn zoom_out_lightbox(current: f32) -> f32 {
    if current > 1.75 {
        1.5
    } else {
        1.0
    }
}

pub(super) fn format_own_identity_phone(jid: &str) -> Option<String> {
    if jid.ends_with("@lid") || jid.is_empty() {
        return None;
    }
    let bare = jid.split('@').next().unwrap_or(jid);
    let digits: String = bare
        .split(':')
        .next()
        .unwrap_or(bare)
        .chars()
        .filter(|c| c.is_ascii_digit())
        .collect();
    if digits.len() < 8 {
        return None;
    }
    Some(crate::models::format_phone_number(&digits))
}

pub(super) fn snap_chat_to_bottom() -> Task<Message> {
    // With `.anchor_bottom()` (Anchor::End), RelativeOffset::START (y = 0.0)
    // maps to offset 0 from the bottom edge (i.e., the newest messages).
    iced::widget::operation::snap_to(chat_scroll_id(), scrollable::RelativeOffset::START)
}

pub(super) fn message_status_for_event(from_me: bool) -> MessageReceiptStatus {
    if from_me {
        MessageReceiptStatus::Sent
    } else {
        MessageReceiptStatus::Delivered
    }
}

pub(super) fn format_clock_time(ts: i64) -> String {
    if ts <= 0 {
        return String::new();
    }
    match Local.timestamp_opt(ts, 0).single() {
        Some(dt) => dt.format("%H:%M").to_string(),
        None => String::new(),
    }
}

pub(super) fn is_invisible_preview_char(c: char) -> bool {
    c.is_whitespace()
        || c.is_control()
        || matches!(
            c,
            '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{FEFF}'
                | '\u{00AD}'
                | '\u{034F}'
                | '\u{3164}'
                | '\u{FFA0}'
                | '\u{2800}'
        )
}

pub(super) fn sanitize_group_sender_prefix(raw: Option<&str>) -> Option<String> {
    let s = raw?;
    if s.contains("@lid") {
        return None;
    }
    let stripped: String = s
        .chars()
        .filter(|&c| {
            !matches!(
                c,
                '\u{200B}'..='\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2060}'..='\u{206F}'
                    | '\u{FEFF}'
                    | '\u{00AD}'
                    | '\u{034F}'
                    | '\u{3164}'
                    | '\u{FFA0}'
                    | '\u{2800}'
            ) && !c.is_control()
        })
        .collect();
    let collapsed = collapse_preview_whitespace(&stripped);
    if collapsed.is_empty() || !collapsed.chars().any(|c| !is_invisible_preview_char(c)) {
        None
    } else {
        Some(collapsed)
    }
}

pub(super) fn collapse_preview_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() && !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    if prev_ws {
        out.pop();
    }
    out
}

pub(super) fn sanitize_quoted_sender(raw: Option<&str>) -> String {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return "Mensagem".to_string();
    };
    if s.contains("@lid") {
        "Contato".to_string()
    } else if s.ends_with("@s.whatsapp.net") {
        let formatted = crate::models::format_phone_number(s);
        if formatted.is_empty() {
            "Contato".to_string()
        } else {
            formatted
        }
    } else {
        s.to_string()
    }
}

pub(super) fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}…")
    } else {
        collected
    }
}

pub(super) fn proportional_media_size(
    width: Option<u32>,
    height: Option<u32>,
    max_w: f32,
    max_h: f32,
) -> (f32, f32) {
    let (Some(w), Some(h)) = (width, height) else {
        return (max_w.min(240.0), max_h.min(180.0));
    };
    if w == 0 || h == 0 {
        return (max_w.min(240.0), max_h.min(180.0));
    }
    let wf = w as f32;
    let hf = h as f32;
    let scale = (max_w / wf).min(max_h / hf).min(1.0);
    let dw = (wf * scale).clamp(140.0_f32.min(max_w), max_w);
    let dh = (hf * scale).clamp(96.0_f32.min(max_h), max_h);
    (dw, dh)
}

pub(super) fn file_name_from_path(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "midia".to_string())
}

pub(super) fn classify_picked_media_kind(path: &str, sticker: bool) -> (SendPreviewKind, bool) {
    if sticker {
        return (SendPreviewKind::Sticker, false);
    }
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "mp4" | "mov" | "webm" | "mkv" | "avi" => (SendPreviewKind::Video, false),
        "gif" => (SendPreviewKind::Video, true),
        _ => (SendPreviewKind::Image, false),
    }
}

pub(super) fn is_previewable_image_path(path: &str) -> bool {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "webp")
}

pub(super) fn classify_dropped_file_kind(path: &str) -> (SendPreviewKind, bool) {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" | "png" | "webp" | "bmp" => (SendPreviewKind::Image, false),
        "mp4" | "mov" | "webm" | "mkv" | "avi" => (SendPreviewKind::Video, false),
        "gif" => (SendPreviewKind::Video, true),
        _ => (SendPreviewKind::Document, false),
    }
}

pub(super) fn can_edit_message(msg: &ChatMessage, now_ts: i64) -> bool {
    msg.from_me
        && !msg.is_deleted
        && msg.media.is_none()
        && now_ts.saturating_sub(msg.timestamp) <= EDIT_WINDOW_SECS
}

pub(super) fn next_audio_speed(current: f32) -> f32 {
    if current < 1.25 {
        1.5
    } else if current < 1.75 {
        2.0
    } else {
        1.0
    }
}

pub(super) fn format_audio_speed_label(speed: f32) -> &'static str {
    if speed >= 1.75 {
        "2x"
    } else if speed >= 1.25 {
        "1.5x"
    } else {
        "1x"
    }
}

pub(super) fn waveform_bars_for_audio(waveform: Option<&[u8]>, seed: &str, count: usize) -> Vec<u8> {
    if count == 0 {
        return Vec::new();
    }
    if let Some(raw) = waveform
        && !raw.is_empty()
    {
        return (0..count)
            .map(|i| {
                let start = i * raw.len() / count;
                let end = ((i + 1) * raw.len() / count).max(start + 1).min(raw.len());
                let max_val = raw[start..end].iter().copied().max().unwrap_or(0);
                max_val.clamp(12, 100)
            })
            .collect();
    }
    let mut state = seed.bytes().fold(0x9E37_79B9_7F4A_7C15_u64, |acc, b| {
        acc.wrapping_mul(6364136223846793005).wrapping_add(b as u64 + 1)
    });
    (0..count)
        .map(|i| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let pseudo = ((state >> 33) % 72) as f32;
            let wave = ((i as f32 / count as f32) * std::f32::consts::PI).sin() * 20.0;
            (18.0 + pseudo + wave).clamp(16.0, 96.0) as u8
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct DocBadgeInfo {
    pub(super) label: String,
    pub(super) color: Color,
}

pub(super) fn document_badge_info(file_name: &str) -> DocBadgeInfo {
    let ext = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    let color = match ext.as_str() {
        "pdf" => Color::from_rgb(0.898, 0.282, 0.282),
        "zip" | "rar" | "7z" | "tar" | "gz" => Color::from_rgb(0.925, 0.659, 0.176),
        "doc" | "docx" | "odt" | "rtf" => Color::from_rgb(0.235, 0.565, 0.910),
        "xls" | "xlsx" | "csv" | "ods" => WA_GREEN,
        "txt" | "md" | "log" | "json" | "xml" => Color::from_rgb(0.420, 0.490, 0.565),
        "ppt" | "pptx" => Color::from_rgb(0.910, 0.451, 0.235),
        _ => Color::from_rgb(0.455, 0.482, 0.506),
    };
    let label = if ext.is_empty() {
        "ARQ".to_string()
    } else {
        ext.chars().take(4).collect::<String>().to_ascii_uppercase()
    };
    DocBadgeInfo { label, color }
}

pub(super) fn open_document_with_os(path: &str) -> Result<(), String> {
    if !Path::new(path).exists() {
        return Err(format!("arquivo não encontrado: {path}"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("cmd")
            .args(["/C", "start", "", path])
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

pub(super) fn read_clipboard_image_to_temp_png() -> Option<String> {
    let mut clipboard = arboard::Clipboard::new().ok()?;
    let img = clipboard.get_image().ok()?;
    let rgba = ::image::RgbaImage::from_raw(
        img.width as u32,
        img.height as u32,
        img.bytes.into_owned(),
    )?;
    let ts = Utc::now().timestamp_millis();
    let path = std::env::temp_dir().join(format!("zaprust_paste_{ts}.png"));
    rgba.save_with_format(&path, ::image::ImageFormat::Png).ok()?;
    Some(path.to_string_lossy().to_string())
}
